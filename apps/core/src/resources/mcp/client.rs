use super::{
    configuration, output_schema,
    protocol::{
        ClientConfig, ClientJsonRpcMessage, DiscoverResult, ErrorCode, ErrorData,
        JsonRpcNotification, JsonRpcRequest, RequestId, SubscriptionFilter,
    },
    session::{
        ClientHandler, ClientInitializeError, ClientLifecycleMode, ClientPeer, ClientSession,
        ServiceError, Transport, serve_client,
    },
    skills,
    stdio::Stdio,
    transport::{Pinned, Renewal, StreamableHttpTransport, StreamableHttpTransportConfig},
};
use crate::{
    exec::{CancellationToken, JoinSet, TaskHandle, fs, sleep, spawn, timeout_at},
    platform::process,
};
use async_broadcast as broadcast;
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fmt,
    future::Future,
    path::Path,
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, LosslessString, mcp::ServerConfig, mcp_skill, parse_json,
    stringify_json,
};

pub const SUPPORTED_VERSIONS: [&str; 5] = [
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];

pub const MODERN_VERSION: &str = "2026-07-28";
const PROBE_ID: &str = "ycoding-server-discover";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_DRAIN: Duration = Duration::from_millis(500);
const INPUT_ROUNDS: usize = 10;
const ASKING_METHODS: [&str; 3] = ["tools/call", "prompts/get", "resources/read"];
const RELATED_TASK: &str = "io.modelcontextprotocol/related-task";
const MAX_SSE_EVENT_SIZE: usize = 16 * 1024 * 1024;
const MAX_LEGACY_ENTRIES: usize = 1024;

struct LegacyCache {
    entries: BTreeSet<String>,
    order: VecDeque<String>,
}

impl LegacyCache {
    const fn new() -> Self {
        Self {
            entries: BTreeSet::new(),
            order: VecDeque::new(),
        }
    }

    fn contains(&self, key: &str) -> bool {
        self.entries.contains(key)
    }

    fn insert(&mut self, key: String) {
        if self.entries.contains(&key) {
            return;
        }
        while self.entries.len() >= MAX_LEGACY_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                self.entries.clear();
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key);
    }

    fn remove(&mut self, key: &str) {
        if self.entries.remove(key) {
            self.order.retain(|existing| existing != key);
        }
    }
}

static LEGACY: Mutex<LegacyCache> = Mutex::new(LegacyCache::new());

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Connect(String),
    NeedsAuth(String),
    Timeout,
    Cancelled,
    Closed,
    Disconnected,
    Rpc { code: i64, message: String },
    InvalidResult(&'static str),
    UnsupportedSchema(String),
    OutputSchema,
    Skill(mcp_skill::Reason),
    NotFound(String),
    Storage,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(message) => f.write_str(message),
            Self::NeedsAuth(server) => write!(f, "MCP server requires authentication: {server}"),
            Self::Timeout => f.write_str("MCP request timed out"),
            Self::Cancelled => f.write_str("MCP request cancelled"),
            Self::Closed => f.write_str("Connection closed"),
            Self::Disconnected => {
                f.write_str("The server disconnected while it was waiting for an answer")
            }
            Self::Rpc { code, message } => write!(f, "MCP error {code}: {message}"),
            Self::InvalidResult(field) => write!(f, "Invalid MCP result: {field}"),
            Self::UnsupportedSchema(keyword) => {
                write!(f, "Unsupported MCP outputSchema keyword: {keyword}")
            }
            Self::OutputSchema => {
                f.write_str("Structured content does not match the tool's output schema")
            }
            Self::Skill(reason) => write!(f, "MCP skill verification failed: {reason:?}"),
            Self::NotFound(server) => write!(f, "MCP server not found: {server}"),
            Self::Storage => f.write_str("MCP credential storage failed"),
        }
    }
}
impl std::error::Error for Error {}

type ElicitationFuture = Pin<Box<dyn Future<Output = Result<Value, Error>> + Send>>;
pub type ElicitationHandler =
    Arc<dyn Fn(String, Value, watch::Receiver<bool>) -> ElicitationFuture + Send + Sync>;

#[derive(Clone, Default)]
pub struct Hooks {
    pub initialize: bool,
    pub single_use_tool_grants: bool,
    pub event_source: crate::event_feed::EventSource,
    pub elicitation: Option<ElicitationHandler>,
    pub credentials: Option<crate::resources::credential::Service>,
    pub integrations: Option<crate::resources::auth::integration::Registry>,
}

#[derive(Clone, Debug)]
pub struct Notification {
    pub method: String,
    pub params: Value,
}

pub(super) type ResourceGeneration =
    async_lock::Mutex<Option<ycoding_schema::mcp::ResourceCatalog>>;

struct Active {
    asker: Option<ElicitationHandler>,
    ended: CancellationToken,
}

#[derive(Clone, Default)]
struct Calls(Arc<Mutex<HashMap<RequestId, Active>>>);

impl Calls {
    fn begin(&self, id: RequestId, asker: Option<ElicitationHandler>) -> Call {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id.clone(),
                Active {
                    asker,
                    ended: CancellationToken::new(),
                },
            );
        Call {
            calls: self.clone(),
            id,
        }
    }

    fn end(&self, id: &RequestId) {
        let call = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        if let Some(call) = call {
            call.ended.cancel();
        }
    }

    fn bind(
        &self,
        request: &JsonRpcRequest,
    ) -> Result<(Option<ElicitationHandler>, CancellationToken), &'static str> {
        let meta = request.meta();
        if meta.is_some_and(|meta| meta.contains_key(RELATED_TASK)) {
            return Err("unknown_related_task");
        }
        let declared = meta
            .and_then(|meta| meta.get("relatedRequestId"))
            .map(|id| serde_json::from_value::<RequestId>(id.clone()))
            .transpose()
            .map_err(|_| "unknown_request")?;
        if request
            .related
            .as_ref()
            .zip(declared.as_ref())
            .is_some_and(|(stream, named)| stream != named)
        {
            return Err("contradictory_related_request");
        }
        let named = request.related.clone().or(declared);
        let calls = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let call = match named {
            Some(id) => calls.get(&id).ok_or("unknown_request")?,
            None => {
                let mut active = calls.values();
                match (active.next(), active.next()) {
                    (Some(call), None) => call,
                    (None, _) => return Err("no_active_call"),
                    _ => return Err("several_active_calls"),
                }
            }
        };
        Ok((call.asker.clone(), call.ended.clone()))
    }
}

struct Call {
    calls: Calls,
    id: RequestId,
}

impl Drop for Call {
    fn drop(&mut self) {
        self.calls.end(&self.id);
    }
}

#[derive(Clone)]
struct Handler {
    calls: Calls,
    server: String,
    root: String,
    info: ClientConfig,
    hooks: Hooks,
    notifications: broadcast::Sender<Notification>,
    resource_generation: Arc<arc_swap::ArcSwapOption<ResourceGeneration>>,
}

impl Handler {
    async fn answer(
        &self,
        value: &Value,
        asker: Option<&ElicitationHandler>,
        cancelled: impl Future<Output = ()>,
    ) -> Result<Value, ErrorData> {
        match value["method"].as_str() {
            Some("ping") => Ok(json!({})),
            Some("roots/list") => Ok(json!({"roots":[{"uri":self.root}]})),
            Some("elicitation/create") => {
                let Some(fallback) = &self.hooks.elicitation else {
                    return Err(ErrorData::new(
                        ErrorCode::METHOD_NOT_FOUND,
                        "Elicitation is unavailable",
                        None,
                    ));
                };
                let handler = asker.unwrap_or(fallback);
                let mut params = value["params"].clone();
                if let Some(properties) = params
                    .get_mut("requestedSchema")
                    .and_then(|schema| schema.get_mut("properties"))
                    .and_then(Value::as_object_mut)
                {
                    for schema in properties.values_mut() {
                        if schema.get("default").is_some_and(|default| {
                            !output_schema::compile(schema)
                                .is_ok_and(|validator| validator.is_valid(default))
                        }) && let Some(schema) = schema.as_object_mut()
                        {
                            schema.remove("default");
                        }
                    }
                }
                if params["mode"] != "url"
                    && params["requestedSchema"]["properties"]
                        .as_object()
                        .is_some_and(serde_json::Map::is_empty)
                {
                    return Ok(json!({"action":"accept","content":{}}));
                }
                let (cancel, signal) = watch::channel(false);
                let mut result = {
                    let mut handle_fut =
                        std::pin::pin!(handler(self.server.clone(), params.clone(), signal).fuse());
                    let mut cancelled_fut = std::pin::pin!(cancelled.fuse());
                    futures_util::select! {
                        result = handle_fut => result.map_err(|_| ErrorData::new(ErrorCode(-32603), "Elicitation failed", None))?,
                        _ = cancelled_fut => {
                            let _ = cancel.send_replace(true);
                            return Err(ErrorData::new(ErrorCode(-32000), "Elicitation cancelled", None));
                        }
                    }
                };
                if params["mode"] == "url" {
                    result = json!({"action":result["action"]});
                }
                if result["action"] == "accept"
                    && params["mode"] != "url"
                    && let (Some(properties), Some(content)) = (
                        params["requestedSchema"]["properties"].as_object(),
                        result["content"].as_object_mut(),
                    )
                {
                    for (key, schema) in properties {
                        if !content.contains_key(key)
                            && let Some(default) = schema.get("default")
                        {
                            content.insert(key.clone(), default.clone());
                        }
                    }
                }
                Ok(result)
            }
            _ => Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                "Method not found",
                None,
            )),
        }
    }
}

impl ClientHandler for Handler {
    fn handle_request(
        &self,
        request: JsonRpcRequest,
        cancelled: CancellationToken,
    ) -> impl Future<Output = Result<Value, ErrorData>> + Send + 'static {
        let handler = self.clone();
        let bound = (request.method == "elicitation/create" && self.hooks.elicitation.is_some())
            .then(|| self.calls.bind(&request))
            .transpose();
        async move {
            let bound = match bound {
                Ok(bound) => bound,
                Err(cause) => {
                    tracing::warn!(server = %handler.server, cause, "MCP elicitation declined");
                    return Ok(json!({"action":"decline"}));
                }
            };
            let value = json!({
                "method": request.method,
                "params": request.params.unwrap_or(Value::Null),
            });
            let Some((asker, ended)) = bound else {
                return handler.answer(&value, None, cancelled.cancelled()).await;
            };
            handler
                .answer(&value, asker.as_ref(), async {
                    let mut cancelled = std::pin::pin!(cancelled.cancelled().fuse());
                    let mut ended = std::pin::pin!(ended.cancelled().fuse());
                    futures_util::select! {
                        () = cancelled => {},
                        () = ended => {},
                    }
                })
                .await
        }
    }
    fn handle_response(&self, id: &RequestId) {
        self.calls.end(id);
    }
    async fn handle_notification(&self, notification: JsonRpcNotification) {
        if notification.method == "notifications/resources/list_changed" {
            self.resource_generation
                .store(Some(Arc::new(ResourceGeneration::new(None))));
        }
        let _ = self.notifications.try_broadcast(Notification {
            method: notification.method,
            params: notification.params.unwrap_or(Value::Null),
        });
    }
    fn client_config(&self) -> ClientConfig {
        self.info.clone()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Text(String),
    Media { data: String, mime_type: String },
}
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub is_error: bool,
    pub structured: Option<Value>,
    pub content: Vec<Content>,
}

pub struct Connection {
    server: String,
    peer: ClientPeer,
    running: Mutex<Option<ClientSession>>,
    cancellations: Arc<Mutex<JoinSet<()>>>,
    listener: Mutex<Option<TaskHandle<()>>>,
    notifications: broadcast::Sender<Notification>,
    _notifications_inactive: broadcast::InactiveReceiver<Notification>,
    handler: Handler,
    renewal: Arc<AtomicBool>,
    pub(super) credential_revoked: CancellationToken,
    app_session_expired: Arc<AtomicBool>,
    pub instructions: Option<String>,
    pub skills: Option<mcp_skill::Capability>,
    capabilities: Value,
    protocol_version: String,
    process_id: Option<u32>,
    catalog_timeout: Duration,
    execution_timeout: Duration,
    resource_methods: Mutex<(bool, bool)>,
    output_schemas: Mutex<BTreeMap<String, output_schema::Cached>>,
}

#[derive(Default)]
pub(super) struct Catalog {
    pub items: Vec<Value>,
    pub first_page_meta: Option<Value>,
}

impl Connection {
    pub async fn connect(
        server: &str,
        config: &ServerConfig,
        directory: &Path,
        version: &str,
        environment: &BTreeMap<String, String>,
        hooks: Hooks,
    ) -> Result<Self, Error> {
        let known = format!(
            "{}\0{}",
            directory.display(),
            stringify_json(&config.encode())
        );
        let connection = Box::pin(Self::open(
            server,
            config,
            directory,
            version,
            environment,
            hooks,
            &known,
        ))
        .await;
        let mut legacy = LEGACY.lock().map_err(|_| Error::Closed)?;
        match &connection {
            Ok(connection) if connection.protocol_version != MODERN_VERSION => {
                legacy.insert(known);
            }
            Ok(_) => {}
            Err(_) => {
                legacy.remove(&known);
            }
        }
        connection
    }

    async fn open(
        server: &str,
        config: &ServerConfig,
        directory: &Path,
        version: &str,
        environment: &BTreeMap<String, String>,
        hooks: Hooks,
        known: &str,
    ) -> Result<Self, Error> {
        let (mut notifications, notifications_rx) = broadcast::broadcast(256);
        notifications.set_overflow(true);
        let notifications_inactive = notifications_rx.deactivate();
        let mut capabilities = json!({
            "roots": {},
            "extensions": {
                (mcp_skill::EXTENSION_ID): {},
                "io.modelcontextprotocol/ui": {
                    "mimeTypes": ["text/html;profile=mcp-app"]
                }
            }
        });
        let initialize = hooks.initialize;
        if hooks.elicitation.is_some() {
            capabilities["elicitation"] = json!({"form":{"applyDefaults":true},"url":{}});
        }
        let info: ClientConfig = serde_json::from_value(json!({
            "protocolVersion":SUPPORTED_VERSIONS[0],"capabilities":capabilities,
            "clientInfo":{"name":"ycoding","version":version}
        }))
        .map_err(|_| Error::Connect("Invalid MCP client capabilities".into()))?;
        let handler = Handler {
            calls: Calls::default(),
            server: server.into(),
            root: url::Url::from_file_path(directory)
                .map_err(|_| Error::Connect("Invalid Location directory".into()))?
                .into(),
            info,
            hooks,
            notifications: notifications.clone(),
            resource_generation: Arc::default(),
        };
        let timeout = match config {
            ServerConfig::Local(config) => config.timeout.as_ref(),
            ServerConfig::Remote(config) => config.timeout.as_ref(),
        };
        let configured_startup = timeout
            .and_then(|timeout| timeout.startup)
            .map(|value| Duration::from_millis(value.get() as u64));
        let startup = configured_startup.unwrap_or(Duration::from_secs(30));
        let catalog_timeout = Duration::from_millis(
            timeout
                .and_then(|timeout| timeout.catalog)
                .map_or(30_000, |value| value.get() as u64),
        );
        let legacy = initialize || LEGACY.lock().map_err(|_| Error::Closed)?.contains(known);
        let modern = || ClientLifecycleMode::Discover {
            preferred_versions: vec![MODERN_VERSION.to_owned()],
        };
        let mut process_id = None;
        let renewal = Arc::new(AtomicBool::new(false));
        let credential_revoked = CancellationToken::new();
        let app_session_expired = Arc::new(AtomicBool::new(false));
        let running = match config {
            ServerConfig::Local(config) => {
                let cwd = configuration::working_directory(
                    directory,
                    config.cwd.as_ref().and_then(LosslessString::as_str),
                );
                let metadata = fs::metadata(&cwd).await.map_err(|error| {
                    Error::Connect(
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        ) {
                            format!("Working directory does not exist: {}", cwd.display())
                        } else {
                            error.to_string()
                        },
                    )
                })?;
                if !metadata.is_dir() {
                    return Err(Error::Connect(format!(
                        "Working directory is not a directory: {}",
                        cwd.display()
                    )));
                }
                let program = config
                    .command
                    .first()
                    .and_then(LosslessString::as_str)
                    .ok_or_else(|| Error::Connect("Missing MCP command".into()))?;
                let args = config
                    .command
                    .iter()
                    .skip(1)
                    .map(|argument| {
                        argument
                            .to_utf8()
                            .map_err(|_| Error::Connect("Invalid MCP command argument".into()))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut env = environment.clone();
                if program == "ycoding" {
                    env.insert("BUN_BE_BUN".into(), "1".into());
                }
                if let Some(environment) = &config.environment {
                    for (key, value) in environment.iter() {
                        env.insert(
                            key.to_utf8()
                                .map_err(|_| Error::Connect("Invalid MCP environment".into()))?,
                            LosslessString::decode(value)
                                .map_err(|_| Error::Connect("Invalid MCP environment".into()))?
                                .to_utf8()
                                .map_err(|_| Error::Connect("Invalid MCP environment".into()))?,
                        );
                    }
                }
                let spawn = || {
                    let mut command = process::Command::new(program, args.clone());
                    command.cwd = Some(cwd.clone());
                    command.env = env.clone();
                    Stdio::spawn(command)
                };
                let mut transport = spawn()
                    .await
                    .map_err(|error| Error::Connect(error.to_string()))?;
                let replay = if legacy {
                    None
                } else {
                    let probed = {
                        let process = transport.control();
                        let mut probing = std::pin::pin!(
                            probe(
                                &mut transport,
                                configured_startup.unwrap_or(PROBE_TIMEOUT),
                                &handler.info
                            )
                            .fuse()
                        );
                        let mut gone = std::pin::pin!(failed_and_drained(&process).fuse());
                        let probed = futures_util::select_biased! {
                            probed = probing => probed,
                            () = gone => Probe::Gone,
                        };
                        probed
                    };
                    match probed {
                        Probe::Modern(result) => Some(result),
                        Probe::Legacy => None,
                        Probe::Unsupported(message) => {
                            let _ = transport.close().await;
                            return Err(Error::Connect(message));
                        }
                        Probe::Gone => {
                            let _ = transport.close().await;
                            transport = spawn()
                                .await
                                .map_err(|error| Error::Connect(error.to_string()))?;
                            None
                        }
                    }
                };
                process_id = Some(transport.pid());
                let process = transport.control();
                let lifecycle = if replay.is_some() {
                    modern()
                } else {
                    ClientLifecycleMode::Initialize
                };
                let transport = Pinned::new(transport, notifications.clone(), replay);
                let served = {
                    let mut serving = std::pin::pin!(
                        crate::exec::timeout(
                            startup,
                            serve_client(handler.clone(), transport, lifecycle),
                        )
                        .fuse()
                    );
                    let mut gone = std::pin::pin!(failed_and_drained(&process).fuse());
                    let served = futures_util::select_biased! {
                        served = serving => Some(served),
                        () = gone => None,
                    };
                    served
                };
                match served {
                    Some(served) => match served.map_err(|_| Error::Timeout)? {
                        Ok(running) => running,
                        Err(error) => {
                            let ended = matches!(
                                error,
                                ClientInitializeError::ConnectionClosed(_)
                                    | ClientInitializeError::Transport { .. }
                            );
                            let reason = if ended {
                                exit_reason(&process).await
                            } else {
                                None
                            };
                            return Err(Error::Connect(
                                reason.unwrap_or_else(|| error.to_string()),
                            ));
                        }
                    },
                    None => {
                        let _ = process.reap_group(EXIT_DRAIN).await;
                        return Err(Error::Connect(
                            exit_reason(&process)
                                .await
                                .unwrap_or_else(|| "Connection closed".into()),
                        ));
                    }
                }
            }
            ServerConfig::Remote(config) => {
                let uri = config
                    .url
                    .to_utf8()
                    .map_err(|_| Error::Connect("Invalid MCP URL".into()))?;
                let parsed = url::Url::parse(&uri)
                    .map_err(|_| Error::Connect(format!("Invalid MCP URL for \"{server}\"")))?;
                if !["http", "https"].contains(&parsed.scheme()) {
                    return Err(Error::Connect("Unsupported MCP URL scheme".into()));
                }
                let mut transport_config = StreamableHttpTransportConfig::with_uri(uri);
                if handler.hooks.single_use_tool_grants {
                    transport_config.reinit_on_expired_session = false;
                }
                transport_config.retry_config = Arc::new(super::transport::SdkRetry);
                transport_config.max_sse_event_size = MAX_SSE_EVENT_SIZE;
                if let Some(headers) = &config.headers {
                    for (name, value) in headers.iter() {
                        transport_config.custom_headers.insert(
                            http::header::HeaderName::from_bytes(
                                name.to_utf8()
                                    .map_err(|_| Error::Connect("Invalid MCP header name".into()))?
                                    .as_bytes(),
                            )
                            .map_err(|_| Error::Connect("Invalid MCP header name".into()))?,
                            http::header::HeaderValue::from_str(
                                &LosslessString::decode(value)
                                    .map_err(|_| Error::Connect("Invalid MCP header value".into()))?
                                    .to_utf8()
                                    .map_err(|_| {
                                        Error::Connect("Invalid MCP header value".into())
                                    })?,
                            )
                            .map_err(|_| Error::Connect("Invalid MCP header value".into()))?,
                        );
                    }
                }
                let enabled = !matches!(config.oauth, Some(ycoding_schema::mcp::OAuth::Disabled));
                let http = Renewal::new(
                    super::http::Http::new(
                        server,
                        config,
                        handler.hooks.credentials.as_ref(),
                        credential_revoked.clone(),
                    )
                    .await
                    .map_err(|_| Error::Storage)?,
                    renewal.clone(),
                    app_session_expired.clone(),
                );
                let transport = || {
                    Pinned::new(
                        StreamableHttpTransport::with_client(
                            http.clone(),
                            transport_config.clone(),
                        ),
                        notifications.clone(),
                        None,
                    )
                };
                let initialize = || async {
                    crate::exec::timeout(
                        startup,
                        Box::pin(serve_client(
                            handler.clone(),
                            transport(),
                            ClientLifecycleMode::Initialize,
                        )),
                    )
                    .await
                };
                let served = if legacy {
                    initialize().await
                } else {
                    match crate::exec::timeout(
                        startup,
                        Box::pin(serve_client(handler.clone(), transport(), modern())),
                    )
                    .await
                    {
                        Ok(Err(error)) if legacy_answer(&error) => initialize().await,
                        served => served,
                    }
                };
                served.map_err(|_| Error::Timeout)?.map_err(|error| {
                    if enabled && error.auth_challenge().is_some() {
                        Error::NeedsAuth(server.into())
                    } else {
                        Error::Connect(error.to_string())
                    }
                })?
            }
        };
        let info = running
            .peer_info()
            .ok_or_else(|| Error::Connect("Missing MCP initialization result".into()))?;
        let protocol_version = info.protocol_version.to_string();
        if protocol_version != MODERN_VERSION
            && !SUPPORTED_VERSIONS.contains(&protocol_version.as_str())
        {
            running.cancel().await.map_err(|_| Error::Closed)?;
            return Err(Error::Connect(format!(
                "Server's protocol version is not supported: {protocol_version}"
            )));
        }
        let capabilities = serde_json::to_value(&info.capabilities)
            .map_err(|_| Error::InvalidResult("capabilities"))?;
        let skill_capability = skills::capability(
            &parse_json(&capabilities.to_string())
                .map_err(|_| Error::InvalidResult("capabilities"))?,
        );
        let resources = capabilities["resources"].is_object();
        let listener = if protocol_version == MODERN_VERSION {
            listen(
                running.peer(),
                &capabilities,
                catalog_timeout,
                notifications.clone(),
            )
            .await
        } else {
            None
        };
        Ok(Self {
            server: server.into(),
            peer: running.peer().clone(),
            running: Mutex::new(Some(running)),
            cancellations: Arc::new(Mutex::new(JoinSet::new())),
            listener: Mutex::new(listener),
            notifications,
            _notifications_inactive: notifications_inactive,
            handler,
            renewal,
            credential_revoked,
            app_session_expired,
            instructions: info
                .instructions
                .as_deref()
                .map(crate::resources::discovery::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            skills: skill_capability,
            capabilities,
            protocol_version,
            process_id,
            catalog_timeout,
            execution_timeout: Duration::from_millis(
                timeout
                    .and_then(|timeout| timeout.execution)
                    .map_or(12 * 60 * 60 * 1000, |value| value.get() as u64),
            ),
            resource_methods: Mutex::new((resources, resources)),
            output_schemas: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn protocol_version(&self) -> &str {
        &self.protocol_version
    }
    pub fn process_id(&self) -> Option<u32> {
        self.process_id
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Notification> {
        self.notifications.new_receiver()
    }
    pub fn is_closed(&self) -> bool {
        self.peer.is_transport_closed()
    }

    pub(super) fn server_info(&self) -> Result<Option<Value>, Error> {
        self.peer
            .peer_info()
            .map(|info| {
                let raw = serde_json::to_value(&info.server_info)
                    .map_err(|_| Error::InvalidResult("serverInfo"))?;
                Ok(Value::Object(
                    [
                        "name",
                        "title",
                        "version",
                        "description",
                        "icons",
                        "websiteUrl",
                    ]
                    .into_iter()
                    .map(|field| (field.into(), raw[field].clone()))
                    .collect(),
                ))
            })
            .transpose()
    }

    pub(super) fn server_capabilities(&self) -> &Value {
        &self.capabilities
    }
    pub(super) fn app_available(&self) -> bool {
        self.capabilities["resources"].is_object()
            && !self.is_closed()
            && !self.credential_revoked.is_cancelled()
            && !self.renewal.load(Ordering::SeqCst)
            && !self.app_session_expired.load(Ordering::Acquire)
    }
    pub(crate) fn list_changed(&self, kind: &str) -> bool {
        self.capabilities[kind]["listChanged"] == true
    }

    pub(super) fn resource_generation(&self) -> Option<Arc<ResourceGeneration>> {
        if self.process_id.is_none()
            || self.protocol_version == MODERN_VERSION
            || !self.list_changed("resources")
        {
            return None;
        }
        self.handler.resource_generation.load_full()
    }

    pub async fn close(&self) -> Result<(), Error> {
        let listener = self.listener.lock().map_err(|_| Error::Closed)?.take();
        if let Some(mut listener) = listener {
            listener.abort();
            if listener.await.is_err_and(|error| !error.is_cancelled()) {
                return Err(Error::Closed);
            }
        }
        let mut cancellations =
            std::mem::take(&mut *self.cancellations.lock().map_err(|_| Error::Closed)?);
        while let Some(result) = cancellations.join_next().await {
            result.map_err(|_| Error::Closed)?;
        }
        let running = self.running.lock().map_err(|_| Error::Closed)?.take();
        if let Some(running) = running {
            running.cancel().await.map_err(|_| Error::Closed)?;
        }
        Ok(())
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        signal: Option<watch::Receiver<bool>>,
        asker: Option<&ElicitationHandler>,
    ) -> Result<Value, Error> {
        let mut params = params;
        let ended = self.peer.ended();
        for round in 0..=INPUT_ROUNDS {
            if round > 0 && ended.is_cancelled() {
                return Err(Error::Disconnected);
            }
            let (id, result) = match self
                .send_request(
                    method,
                    params.clone(),
                    false,
                    timeout,
                    signal.clone(),
                    asker,
                )
                .await
            {
                Err(error @ Error::NeedsAuth(_)) => return Err(error),
                Err(_) if self.renewal.load(Ordering::SeqCst) => {
                    let _ = self.close().await;
                    return Err(Error::Closed);
                }
                result => result?,
            };
            if result["resultType"] != "input_required" {
                self.validate_complete(method, &result)?;
                return Ok(result);
            }
            if !ASKING_METHODS.contains(&method)
                || result
                    .get("inputRequests")
                    .is_some_and(|requests| !requests.is_object())
            {
                return Err(Error::InvalidResult("inputRequests"));
            }
            if method == "tools/call" && self.handler.hooks.single_use_tool_grants {
                return Err(Error::InvalidResult(
                    "tool continuation requires fresh authorization",
                ));
            }
            if round == INPUT_ROUNDS {
                return Err(Error::InvalidResult("input_required"));
            }
            let mut responses = serde_json::Map::new();
            for (key, input) in result["inputRequests"].as_object().into_iter().flatten() {
                if ended.is_cancelled() {
                    return Err(Error::Disconnected);
                }
                if input["method"] == "elicitation/create"
                    && names_another(&input["params"]["_meta"], &id)
                {
                    tracing::warn!(
                        server = %self.server,
                        cause = "contradictory_related_request",
                        "MCP elicitation declined"
                    );
                    responses.insert(key.clone(), json!({"action":"decline"}));
                    continue;
                }
                let answer = self
                    .handler
                    .answer(input, asker, cancelled_or_ended(signal.clone(), &ended))
                    .await;
                if ended.is_cancelled() {
                    return Err(Error::Disconnected);
                }
                let answer = answer.map_err(|error| Error::Rpc {
                    code: error.code.0 as i64,
                    message: error.message.into_owned(),
                })?;
                responses.insert(key.clone(), answer);
            }
            let state = result
                .get("requestState")
                .map(|state| {
                    state
                        .as_str()
                        .map(|_| state.clone())
                        .ok_or(Error::InvalidResult("requestState"))
                })
                .transpose()?;
            if responses.is_empty() && state.is_none() {
                return Err(Error::InvalidResult("inputRequests"));
            }
            if responses.is_empty() {
                let mut sleep_fut = std::pin::pin!(sleep(Duration::from_millis(250)).fuse());
                let mut stop_fut =
                    std::pin::pin!(cancelled_or_ended(signal.clone(), &ended).fuse());
                futures_util::select! {
                    _ = sleep_fut => {},
                    _ = stop_fut => return Err(match ended.is_cancelled() {
                        true => Error::Disconnected,
                        false => Error::Cancelled,
                    }),
                }
            }
            let Some(fields) = params.as_object_mut() else {
                return Err(Error::InvalidResult("params"));
            };
            fields.remove("inputResponses");
            fields.remove("requestState");
            if !responses.is_empty() {
                fields.insert("inputResponses".into(), Value::Object(responses));
            }
            if let Some(state) = state {
                fields.insert("requestState".into(), state);
            }
        }
        Err(Error::InvalidResult("input_required"))
    }

    async fn send_request(
        &self,
        method: &str,
        params: Value,
        app_read: bool,
        timeout: Duration,
        signal: Option<watch::Receiver<bool>>,
        asker: Option<&ElicitationHandler>,
    ) -> Result<(RequestId, Value), Error> {
        if signal.as_ref().is_some_and(|signal| *signal.borrow()) {
            return Err(Error::Cancelled);
        }
        if self.credential_revoked.is_cancelled() {
            return Err(Error::NeedsAuth(self.server.clone()));
        }
        let id = self.peer.alloc_id();
        let _call = (!app_read && ASKING_METHODS.contains(&method))
            .then(|| self.handler.calls.begin(id.clone(), asker.cloned()));
        let handle = self
            .peer
            .send_cancellable_request(id.clone(), method, Some(params), app_read, Some(timeout))
            .await
            .map_err(service_error)?;
        let mut guard = CancelOnDrop {
            peer: self.peer.clone(),
            id: Some(handle.id.clone()),
            tasks: self.cancellations.clone(),
        };
        let response = {
            let mut resp_fut = std::pin::pin!(handle.await_response().fuse());
            let mut cancel_fut = std::pin::pin!(cancelled(signal).fuse());
            futures_util::select_biased! {
                () = self.credential_revoked.cancelled().fuse() => Err(Error::NeedsAuth(self.server.clone())),
                result = resp_fut => result.map_err(service_error),
                _ = cancel_fut => Err(Error::Cancelled),
            }
        };
        if !matches!(response, Err(Error::Cancelled)) {
            guard.id = None;
        }
        response.map(|result| (id, result))
    }

    fn validate_complete(&self, method: &str, result: &Value) -> Result<(), Error> {
        let modern = self.protocol_version == MODERN_VERSION;
        let skills = matches!(method, mcp_skill::LIST_METHOD | mcp_skill::GET_METHOD);
        let cacheable = skills
            || matches!(
                method,
                "tools/list"
                    | "prompts/list"
                    | "resources/list"
                    | "resources/templates/list"
                    | "resources/read"
                    | mcp_skill::DIRECTORY_READ_METHOD
            );
        let scope = match result["cacheScope"].as_str() {
            Some("public" | "private") => true,
            Some(_) => !modern,
            None => false,
        };
        if !self.complete_app_response(result)
            || (skills || modern && cacheable) && (!result["ttlMs"].is_u64() || !scope)
        {
            return Err(Error::InvalidResult(if cacheable {
                "resultType/ttlMs/cacheScope"
            } else {
                "resultType"
            }));
        }
        Ok(())
    }

    async fn list(
        &self,
        method: &str,
        key: &'static str,
        params: Value,
        timeout: Duration,
    ) -> Result<Catalog, Error> {
        let mut collected = Catalog::default();
        let mut cursors = BTreeSet::new();
        let mut params = params;
        loop {
            let result = self
                .request(method, params.clone(), timeout, None, None)
                .await?;
            if cursors.is_empty() {
                collected.first_page_meta = result
                    .get("_meta")
                    .filter(|value| !value.is_null())
                    .cloned();
            }
            collected.items.extend(
                result[key]
                    .as_array()
                    .ok_or(Error::InvalidResult(key))?
                    .iter()
                    .cloned(),
            );
            let Some(cursor) = result.get("nextCursor") else {
                return Ok(collected);
            };
            let cursor = cursor.as_str().ok_or(Error::InvalidResult("nextCursor"))?;
            if !cursors.insert(cursor.to_string()) {
                return Err(Error::Connect("MCP list returned duplicate cursor".into()));
            }
            params["cursor"] = json!(cursor);
        }
    }

    pub async fn tools(&self) -> Result<Vec<Value>, Error> {
        Ok(self.tool_catalog().await?.items)
    }

    pub(crate) async fn valid_tools(&self) -> Result<(Vec<Value>, usize), Error> {
        if self.capabilities.get("tools").is_none() {
            return Ok((Vec::new(), 0));
        }
        let listed = self
            .list("tools/list", "tools", json!({}), self.catalog_timeout)
            .await?;
        let total = listed.items.len();
        let items = listed
            .items
            .into_iter()
            .filter(|tool| {
                tool["name"].as_str().is_some_and(|name| !name.is_empty())
                    && tool["inputSchema"].is_object()
            })
            .collect::<Vec<_>>();
        let skipped = total - items.len();
        Ok((items, skipped))
    }

    pub(super) async fn tool_catalog(&self) -> Result<Catalog, Error> {
        if self.capabilities.get("tools").is_none() {
            return Ok(Catalog::default());
        }
        let tools = self
            .list("tools/list", "tools", json!({}), self.catalog_timeout)
            .await?;
        let mut schemas = BTreeMap::new();
        let previous = self
            .output_schemas
            .lock()
            .map_err(|_| Error::Closed)?
            .clone();
        for tool in &tools.items {
            let name = tool["name"]
                .as_str()
                .ok_or(Error::InvalidResult("tool.name"))?
                .to_string();
            if !tool["inputSchema"].is_object() {
                return Err(Error::InvalidResult("tool.inputSchema"));
            }
            if let Some(schema) = tool.get("outputSchema") {
                let cached = output_schema::cached(schema, previous.get(&name));
                schemas.insert(name, cached);
            }
        }
        *self.output_schemas.lock().map_err(|_| Error::Closed)? = schemas;
        Ok(tools)
    }
    pub async fn prompts(&self) -> Result<Vec<Value>, Error> {
        if self.capabilities.get("prompts").is_none() {
            return Ok(Vec::new());
        }
        let prompts = self
            .list("prompts/list", "prompts", json!({}), self.catalog_timeout)
            .await?
            .items;
        if prompts.iter().any(|prompt| !prompt["name"].is_string()) {
            return Err(Error::InvalidResult("prompt.name"));
        }
        Ok(prompts)
    }
    pub async fn resources(&self) -> Result<Vec<Value>, Error> {
        self.resource_list(false, &["name", "uri", "description", "mimeType"])
            .await
    }
    pub async fn resource_templates(&self) -> Result<Vec<Value>, Error> {
        self.resource_list(true, &["name", "uriTemplate", "description", "mimeType"])
            .await
    }
    pub(super) async fn native_resources(&self) -> Result<(Vec<Value>, Vec<Value>), Error> {
        futures_util::try_join!(
            self.resource_list(
                false,
                &[
                    "name",
                    "uri",
                    "description",
                    "mimeType",
                    "title",
                    "size",
                    "annotations",
                    "icons",
                    "_meta"
                ]
            ),
            self.resource_list(
                true,
                &[
                    "name",
                    "uriTemplate",
                    "description",
                    "mimeType",
                    "title",
                    "annotations"
                ]
            ),
        )
    }
    async fn resource_list(&self, templates: bool, fields: &[&str]) -> Result<Vec<Value>, Error> {
        let unsupported = {
            let supported = self.resource_methods.lock().map_err(|_| Error::Closed)?;
            if templates {
                !supported.1
            } else {
                !supported.0
            }
        };
        if unsupported {
            return Ok(Vec::new());
        }
        match self
            .list(
                if templates {
                    "resources/templates/list"
                } else {
                    "resources/list"
                },
                if templates {
                    "resourceTemplates"
                } else {
                    "resources"
                },
                json!({}),
                self.catalog_timeout,
            )
            .await
            .map(|catalog| catalog.items)
        {
            Err(Error::Rpc { code: -32601, .. }) => {
                let mut supported = self.resource_methods.lock().map_err(|_| Error::Closed)?;
                if templates {
                    supported.1 = false
                } else {
                    supported.0 = false
                }
                Ok(Vec::new())
            }
            result => result.map(|items| items.iter().map(|item| project(item, fields)).collect()),
        }
    }
    pub async fn read_resource(
        &self,
        uri: &str,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<Option<Value>, Error> {
        if !self.capabilities["resources"].is_object() {
            return Ok(None);
        }
        let mut result = self
            .request(
                "resources/read",
                json!({"uri":uri}),
                self.execution_timeout,
                signal,
                None,
            )
            .await?;
        let contents = result["contents"]
            .as_array_mut()
            .ok_or(Error::InvalidResult("contents"))?;
        for part in contents {
            if !part["uri"].is_string() {
                return Err(Error::InvalidResult("contents.uri"));
            }
            if part.get("text").is_some() && part.get("blob").is_some() {
                return Err(Error::InvalidResult("contents.text/blob"));
            }
            let (kind, keys) = if part["text"].is_string() {
                ("text", ["uri", "text", "mimeType"])
            } else if part["blob"].is_string() {
                ("blob", ["uri", "blob", "mimeType"])
            } else {
                return Err(Error::InvalidResult("contents.text/blob"));
            };
            let mut projected = project(part, &keys);
            projected["type"] = json!(kind);
            *part = projected;
        }
        Ok(Some(result))
    }
    pub(super) async fn read_app_resource(&self, uri: &str) -> Option<super::app::AppResource> {
        let (_, result) = self
            .send_request(
                "resources/read",
                json!({"uri":uri}),
                true,
                self.catalog_timeout.min(Duration::from_secs(10)),
                None,
                None,
            )
            .await
            .ok()?;
        self.complete_app_response(&result)
            .then(|| super::app::resource(&result, uri))?
    }

    pub(super) fn complete_app_response(&self, result: &Value) -> bool {
        match result.get("resultType") {
            Some(value) => value == "complete",
            None => self.protocol_version != MODERN_VERSION,
        }
    }
    pub async fn prompt(
        &self,
        name: &str,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<Value, Error> {
        let result = self
            .request(
                "prompts/get",
                json!({"name":name,"arguments":args}),
                self.execution_timeout,
                signal,
                None,
            )
            .await?;
        let messages = result["messages"]
            .as_array()
            .ok_or(Error::InvalidResult("messages"))?;
        if messages.iter().any(|message| {
            !matches!(message["role"].as_str(), Some("user" | "assistant"))
                || !message["content"].is_object()
        }) {
            return Err(Error::InvalidResult("messages.role/content"));
        }
        Ok(result)
    }
    pub(super) async fn call_tool_asking(
        &self,
        name: &str,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
        asker: Option<&ElicitationHandler>,
    ) -> Result<ToolResult, Error> {
        tool_result(&self.call_tool_response(name, args, signal, asker).await?)
    }
    pub async fn call_tool(
        &self,
        name: &str,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
    ) -> Result<ToolResult, Error> {
        tool_result(&self.call_tool_response(name, args, signal, None).await?)
    }
    pub(super) async fn call_tool_response(
        &self,
        name: &str,
        args: Value,
        signal: Option<watch::Receiver<bool>>,
        asker: Option<&ElicitationHandler>,
    ) -> Result<Value, Error> {
        let schema = self
            .output_schemas
            .lock()
            .map_err(|_| Error::Closed)?
            .get(name)
            .cloned();
        let result = self
            .request(
                "tools/call",
                json!({"name":name,"arguments":args}),
                self.execution_timeout,
                signal,
                asker,
            )
            .await?;
        if let Some(schema) = schema
            && result["isError"] != true
        {
            if let Some(structured) = result.get("structuredContent") {
                if let Some(validator) = schema.validator {
                    output_schema::validate(&validator, structured)?;
                }
            } else {
                return Err(Error::Rpc {
                    code: -32600,
                    message: format!(
                        "Tool {name} has an output schema but did not return structured content"
                    ),
                });
            }
        }
        Ok(result)
    }
    pub async fn skill_entries(&self) -> Result<Vec<mcp_skill::Entry>, Error> {
        if self.skills.is_none() {
            return Ok(Vec::new());
        }
        Ok(self
            .list(
                mcp_skill::LIST_METHOD,
                "skills",
                json!({}),
                self.catalog_timeout,
            )
            .await?
            .items
            .iter()
            .filter_map(|raw| {
                parse_json(&raw.to_string())
                    .ok()
                    .and_then(|raw| skills::entry(&self.server.clone().into(), &raw).ok())
            })
            .collect())
    }
    pub async fn skill_entry(&self, uri: &str) -> Result<mcp_skill::Entry, Error> {
        if self.skills.is_none() {
            return Err(Error::Skill(mcp_skill::Reason::ExtensionUnsupported));
        }
        let result = self
            .request(
                mcp_skill::GET_METHOD,
                json!({"uri":uri}),
                self.execution_timeout,
                None,
                None,
            )
            .await?;
        if result["skill"]["uri"]
            .as_str()
            .is_some_and(|actual| actual != uri)
        {
            return Err(Error::Skill(mcp_skill::Reason::UriMismatch));
        }
        skills::entry(
            &self.server.clone().into(),
            &parse_json(&result["skill"].to_string())
                .map_err(|_| Error::Skill(mcp_skill::Reason::DecodeError))?,
        )
        .map_err(Error::Skill)
    }
    pub async fn read_resource_directory(&self, uri: &str) -> Result<Option<Vec<Value>>, Error> {
        if self
            .skills
            .as_ref()
            .is_none_or(|capability| capability.directory_read != Some(true))
        {
            return Ok(None);
        }
        self.list(
            mcp_skill::DIRECTORY_READ_METHOD,
            "resources",
            json!({"uri":uri}),
            self.execution_timeout,
        )
        .await
        .map(|entries| {
            Some(
                entries
                    .items
                    .iter()
                    .map(|entry| project(entry, &["uri", "name", "mimeType"]))
                    .collect(),
            )
        })
    }
    pub async fn read_skill_resource(
        &self,
        entry: &mcp_skill::Entry,
        uri: &str,
    ) -> Result<mcp_skill::File, Error> {
        let uri = LosslessString::from(uri);
        skills::authorize_read(&self.server.clone().into(), entry, &uri).map_err(Error::Skill)?;
        let result = self
            .read_resource(
                uri.as_str()
                    .ok_or(Error::Skill(mcp_skill::Reason::MalformedUri))?,
                None,
            )
            .await?
            .ok_or(Error::Skill(mcp_skill::Reason::ExtensionUnsupported))?;
        let entry = entry.clone();
        crate::exec::spawn_blocking(move || {
            let mut matching = result["contents"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|part| part["uri"].as_str() == uri.as_str());
            let part = matching
                .next()
                .ok_or(Error::Skill(mcp_skill::Reason::UnlistedResource))?;
            if matching.next().is_some() {
                return Err(Error::Skill(mcp_skill::Reason::DecodeError));
            }
            let raw_text = part["text"].as_str();
            let raw_blob = part["blob"].as_str();
            let decoded;
            let bytes = match (raw_text, raw_blob) {
                (Some(text), None) => text.as_bytes(),
                (None, Some(blob)) => {
                    decoded = openssl::base64::decode_block(blob)
                        .map_err(|_| Error::Skill(mcp_skill::Reason::DecodeError))?;
                    if openssl::base64::encode_block(&decoded) != blob {
                        return Err(Error::Skill(mcp_skill::Reason::DecodeError));
                    }
                    &decoded[..]
                }
                _ => return Err(Error::Skill(mcp_skill::Reason::DecodeError)),
            };
            skills::file(&skills::FileInput {
                entry: &entry,
                uri: &uri,
                size: bytes.len(),
                digest: skills::digest(bytes),
                mime_type: part["mimeType"].as_str().map(LosslessString::from).as_ref(),
                text: raw_text.map(LosslessString::from).as_ref(),
                blob: raw_blob.map(LosslessString::from).as_ref(),
            })
            .map_err(Error::Skill)
        })
        .await
        .map_err(|_| Error::Closed)?
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Ok(listener) = self.listener.get_mut()
            && let Some(mut listener) = listener.take()
        {
            listener.abort();
        }
    }
}

enum Probe {
    Modern(Value),
    Legacy,
    Unsupported(String),
    Gone,
}

async fn failed_and_drained(process: &process::Control) {
    if process
        .exited()
        .await
        .is_some_and(|status| status.success())
    {
        std::future::pending::<()>().await;
    }
    sleep(EXIT_DRAIN).await;
}

async fn exit_reason(process: &process::Control) -> Option<String> {
    let status = crate::exec::timeout(EXIT_DRAIN, process.exited())
        .await
        .ok()??;
    let ended = match status.code() {
        Some(code) => format!("exited with code {code}"),
        None => {
            #[cfg(unix)]
            let signal = std::os::unix::process::ExitStatusExt::signal(&status)
                .filter(|signal| ![9, 15].contains(signal))?;
            #[cfg(not(unix))]
            let signal = 0;
            format!("was ended by signal {signal}")
        }
    };
    Some(format!(
        "The server {ended} before it was ready. Run its command in a terminal to see why."
    ))
}

async fn probe(transport: &mut Stdio, timeout: Duration, info: &ClientConfig) -> Probe {
    let info = serde_json::to_value(info).unwrap_or_default();
    let Ok(request) = serde_json::from_value::<ClientJsonRpcMessage>(
        json!({"jsonrpc":"2.0","id":PROBE_ID,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":MODERN_VERSION,"io.modelcontextprotocol/clientInfo":info["clientInfo"],"io.modelcontextprotocol/clientCapabilities":info["capabilities"]}}}),
    ) else {
        return Probe::Legacy;
    };
    if transport.send(request).await.is_err() {
        return Probe::Gone;
    }
    let deadline = Instant::now() + timeout;
    loop {
        let Ok(Some(message)) = timeout_at(deadline, transport.receive()).await else {
            return Probe::Gone;
        };
        let Ok(message) = serde_json::to_value(message) else {
            continue;
        };
        if message["id"] != PROBE_ID {
            continue;
        }
        if let Some(result) = message.get("result") {
            if result.get("supportedVersions").is_none() && result.get("resultType").is_none() {
                return Probe::Legacy;
            }
            let Ok(discovery) = serde_json::from_value::<DiscoverResult>(result.clone()) else {
                return Probe::Unsupported("Invalid MCP discovery result".into());
            };
            if !discovery.capabilities.is_object() || discovery.supported_versions.is_empty() {
                return Probe::Unsupported("Invalid MCP discovery result".into());
            }
            return if discovery
                .supported_versions
                .iter()
                .any(|v| v == MODERN_VERSION)
            {
                Probe::Modern(result.clone())
            } else if legacy_only(&discovery.supported_versions) {
                Probe::Legacy
            } else {
                Probe::Unsupported("Unsupported protocol version in MCP discovery".into())
            };
        }
        let error = &message["error"];
        if matches!(error["code"].as_i64(), Some(-32020 | -32021)) {
            return Probe::Unsupported(
                "MCP discovery rejected routing or client capabilities".into(),
            );
        }
        return if error["code"] == -32022
            && error["data"]["supported"]
                .as_array()
                .is_some_and(|versions| {
                    versions
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|version| version >= MODERN_VERSION)
                })
        {
            Probe::Unsupported(error["message"].as_str().unwrap_or_default().into())
        } else {
            Probe::Legacy
        };
    }
}

fn legacy_only(versions: &[String]) -> bool {
    versions
        .iter()
        .any(|version| SUPPORTED_VERSIONS.contains(&version.as_str()))
        && versions
            .iter()
            .all(|version| version.as_str() < MODERN_VERSION)
}

fn legacy_answer(error: &ClientInitializeError) -> bool {
    match error {
        ClientInitializeError::JsonRpcError(data) => !matches!(
            data.code,
            ErrorCode::MISSING_REQUIRED_CLIENT_CAPABILITY | ErrorCode::HEADER_MISMATCH
        ),
        ClientInitializeError::ExpectedInitResult(Some(raw)) => {
            raw.get("supportedVersions").is_none() && raw.get("resultType").is_none()
        }
        ClientInitializeError::ExpectedInitResult(None) => true,
        ClientInitializeError::NoCompatibleProtocolVersion {
            server_supported, ..
        } => legacy_only(server_supported),
        _ => false,
    }
}

async fn listen(
    peer: &ClientPeer,
    capabilities: &Value,
    timeout: Duration,
    notifications: broadcast::Sender<Notification>,
) -> Option<TaskHandle<()>> {
    let filter = ["tools", "prompts", "resources"]
        .into_iter()
        .filter(|kind| capabilities[kind]["listChanged"] == true)
        .map(|kind| (format!("{kind}ListChanged"), json!(true)))
        .collect::<serde_json::Map<_, _>>();
    if filter.is_empty() {
        return None;
    }
    let filter = serde_json::from_value::<SubscriptionFilter>(Value::Object(filter)).ok()?;
    let mut subscription = crate::exec::timeout(timeout, peer.listen(filter))
        .await
        .ok()?
        .ok()?;
    Some(spawn(async move {
        while let Ok(Some(notification)) = subscription.next().await {
            let _ = notifications.try_broadcast(Notification {
                method: notification.method,
                params: notification.params.unwrap_or(Value::Null),
            });
        }
    }))
}

struct CancelOnDrop {
    peer: ClientPeer,
    id: Option<RequestId>,
    tasks: Arc<Mutex<JoinSet<()>>>,
}
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(id) = self.id.take()
            && let Ok(mut tasks) = self.tasks.lock()
        {
            while tasks.try_join_next().is_some() {}
            let peer = self.peer.clone();
            tasks.spawn(async move {
                let _ = peer
                    .send_cancelled(id, Some("Request cancelled".into()))
                    .await;
            });
        }
    }
}

fn names_another(meta: &Value, id: &RequestId) -> bool {
    meta.get(RELATED_TASK).is_some()
        || meta.get("relatedRequestId").is_some_and(|named| {
            serde_json::from_value::<RequestId>(named.clone())
                .ok()
                .as_ref()
                != Some(id)
        })
}

async fn cancelled_or_ended(signal: Option<watch::Receiver<bool>>, ended: &CancellationToken) {
    let mut signal = std::pin::pin!(cancelled(signal).fuse());
    let mut ended = std::pin::pin!(ended.cancelled().fuse());
    futures_util::select! {
        () = signal => {},
        () = ended => {},
    }
}

async fn cancelled(signal: Option<watch::Receiver<bool>>) {
    let Some(mut signal) = signal else {
        std::future::pending::<()>().await;
        return;
    };
    loop {
        if *signal.borrow_and_update() {
            return;
        }
        if signal.changed().await.is_err() {
            if *signal.borrow_and_update() {
                return;
            }
            std::future::pending::<()>().await;
            return;
        }
    }
}

fn service_error(error: ServiceError) -> Error {
    match error {
        ServiceError::Timeout { .. } => Error::Timeout,
        ServiceError::McpError(error) => Error::Rpc {
            code: error.code.0 as i64,
            message: error.message.into_owned(),
        },
        ServiceError::TransportClosed => Error::Closed,
        error => Error::Connect(error.to_string()),
    }
}

fn project(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|key| Some((key.to_string(), value.get(*key)?.clone())))
            .collect(),
    )
}

pub fn tool_result(result: &Value) -> Result<ToolResult, Error> {
    let mut content = Vec::new();
    for part in result["content"]
        .as_array()
        .ok_or(Error::InvalidResult("content"))?
    {
        let text = |key| {
            part[key]
                .as_str()
                .map(str::to_string)
                .ok_or(Error::InvalidResult("content part"))
        };
        match part["type"].as_str() {
            Some("text") => content.push(Content::Text(text("text")?)),
            Some("image" | "audio") => content.push(Content::Media {
                data: text("data")?,
                mime_type: text("mimeType")?,
            }),
            Some("resource_link") => content.push(Content::Text(text("uri")?)),
            Some("resource") => {
                let resource = &part["resource"];
                if let Some(text) = resource["text"].as_str() {
                    content.push(Content::Text(text.into()));
                    continue;
                }
                if let (Some(blob), Some(mime_type)) =
                    (resource["blob"].as_str(), resource["mimeType"].as_str())
                {
                    content.push(Content::Media {
                        data: blob.into(),
                        mime_type: mime_type.into(),
                    });
                    continue;
                }
                content.push(Content::Text(
                    resource["uri"]
                        .as_str()
                        .ok_or(Error::InvalidResult("resource.uri"))?
                        .into(),
                ));
            }
            _ => return Err(Error::InvalidResult("content.type")),
        }
    }
    Ok(ToolResult {
        is_error: result["isError"] == true,
        structured: result.get("structuredContent").cloned(),
        content,
    })
}

pub fn native_arguments(raw: &str) -> Option<Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .filter(Value::is_object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_cache_caps_entries_and_evicts_oldest() {
        let mut cache = LegacyCache::new();
        for i in 0..(MAX_LEGACY_ENTRIES + 50) {
            cache.insert(format!("server-{i}"));
        }
        assert_eq!(cache.entries.len(), MAX_LEGACY_ENTRIES);
        assert_eq!(cache.order.len(), MAX_LEGACY_ENTRIES);
        assert!(!cache.contains("server-0"));
        assert!(!cache.contains("server-49"));
        assert!(cache.contains("server-50"));
        assert!(cache.contains(&format!("server-{}", MAX_LEGACY_ENTRIES + 49)));
    }
}
