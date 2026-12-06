#[cfg(unix)]
mod skills;

use crate::resources::downstream::ToolResultPayload;
#[cfg(unix)]
use rmcp::{
    RoleServer, ServerHandler, ServiceExt,
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
        CustomRequest, CustomResult, DiscoverResult, ErrorCode, ErrorData, ExtensionCapabilities,
        Implementation, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult,
        PaginatedRequestParams, ProgressNotificationParam, ProtocolVersion,
        ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, ResourceContents,
        ServerCapabilities, ServerConfig, Tool,
    },
    service::{Peer, RequestContext},
};
#[cfg(unix)]
use std::{
    collections::{BTreeMap, HashSet},
    os::unix::fs::DirBuilderExt,
    pin::Pin,
    sync::{Arc, Mutex, RwLock},
    task::{Context, Poll},
    time::Duration,
};
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::sync::{mpsc, oneshot};
#[cfg(unix)]
use tokio::{
    io::{AsyncRead, AsyncReadExt, ReadBuf},
    net::UnixListener,
    sync::watch,
    task::JoinHandle,
};
use ycoding_ai::llm::ToolDefinition;

pub struct Relay {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub struct Proposal {
    pub id: String,
    pub native_tool_use_id: Option<String>,
    pub name: String,
    pub arguments: serde_json::Value,
    pub cancelled: tokio_util::sync::CancellationToken,
    pub(crate) reply: oneshot::Sender<ToolResultPayload>,
}

impl Proposal {
    pub fn reply_value(self, value: serde_json::Value) -> Result<(), serde_json::Value> {
        self.reply
            .send(ToolResultPayload::value(value))
            .map_err(|payload| match payload {
                ToolResultPayload::Success { value, .. } => value,
                ToolResultPayload::Error(message) => serde_json::Value::String(message),
            })
    }

    pub fn reply_error(self, message: impl Into<String>) -> Result<(), String> {
        self.reply
            .send(ToolResultPayload::error(message))
            .map_err(|payload| match payload {
                ToolResultPayload::Error(message) => message,
                ToolResultPayload::Success { value, .. } => value.to_string(),
            })
    }
}

pub struct Bridge {
    relay: Relay,
    proposals: mpsc::Receiver<Proposal>,
    #[cfg(unix)]
    catalog: Arc<RwLock<Arc<Catalog>>>,
    #[cfg(unix)]
    peers: Arc<Mutex<BTreeMap<u64, Peer<RoleServer>>>>,
    #[cfg(unix)]
    style: skills::ProviderStyle,
    #[cfg(unix)]
    task: JoinHandle<()>,
    #[cfg(unix)]
    directory: PathBuf,
}

#[cfg(unix)]
struct Catalog {
    tools: BTreeMap<String, Tool>,
    validators: BTreeMap<String, jsonschema::Validator>,
    output_validators: BTreeMap<String, jsonschema::Validator>,
    skills: skills::SkillCatalog,
    digest: [u8; 32],
}

#[cfg(unix)]
impl Catalog {
    fn build(
        definitions: &[(Option<&str>, &ToolDefinition)],
        style: skills::ProviderStyle,
    ) -> io::Result<Self> {
        let claude_hints = style == skills::ProviderStyle::Claude;
        let mut tools = BTreeMap::new();
        let mut validators = BTreeMap::new();
        let mut output_validators = BTreeMap::new();
        let mut skill_tools = Vec::with_capacity(definitions.len());
        for (logical_name, definition) in definitions {
            let name = definition
                .name
                .as_str()
                .ok_or_else(|| io::Error::other("Invalid tool name"))?
                .to_owned();
            let description = definition
                .description
                .as_str()
                .ok_or_else(|| io::Error::other("Invalid tool description"))?
                .to_owned();
            let schema: serde_json::Value =
                serde_json::from_str(&ycoding_schema::stringify_json(&definition.input_schema))
                    .map_err(io::Error::other)?;
            let schema_map = schema
                .as_object()
                .ok_or_else(|| io::Error::other("Tool schema must be an object"))?
                .clone();
            let validator = jsonschema::options()
                .offline()
                .build(&schema)
                .map_err(io::Error::other)?;
            validators.insert(name.clone(), validator);
            let mut tool = Tool::new(name.clone(), description.clone(), schema_map);
            tool.annotations = Some(crate::resources::downstream::annotate_tool(
                logical_name.unwrap_or(&name),
                definition,
            ));
            if claude_hints {
                let mut meta = rmcp::model::MetaObject::new();
                meta.insert("anthropic/alwaysLoad".into(), serde_json::Value::Bool(true));
                meta.insert(
                    "anthropic/maxResultSizeChars".into(),
                    serde_json::json!(500_000),
                );
                tool.meta = Some(meta);
            }
            if let Some(output) = &definition.output_schema {
                let output: serde_json::Value =
                    serde_json::from_str(&ycoding_schema::stringify_json(output))
                        .map_err(io::Error::other)?;
                let output = output
                    .as_object()
                    .ok_or_else(|| io::Error::other("Tool output schema must be an object"))?
                    .clone();
                let validator = jsonschema::options()
                    .offline()
                    .build(&serde_json::Value::Object(output.clone()))
                    .map_err(io::Error::other)?;
                output_validators.insert(name.clone(), validator);
                tool.output_schema = Some(Arc::new(output));
            }
            if name.is_empty() || tools.insert(name.clone(), tool).is_some() {
                return Err(io::Error::other("Duplicate or empty tool name"));
            }
            skill_tools.push(skills::ToolEntry {
                logical_name: logical_name.unwrap_or(&name).to_owned(),
                mcp_name: name,
                description,
                input_schema: schema,
                has_output_schema: definition.output_schema.is_some(),
            });
        }
        let skills = skills::SkillCatalog::build(&skill_tools, style);
        let mut hasher = ring::digest::Context::new(&ring::digest::SHA256);
        let style_tag = match style {
            skills::ProviderStyle::Acp => 0u8,
            skills::ProviderStyle::Claude => 1u8,
            skills::ProviderStyle::AntigravityHeadless => 2u8,
        };
        hasher.update(&[style_tag]);
        for (name, tool) in &tools {
            let serialized = serde_json::to_vec(tool).map_err(io::Error::other)?;
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update(&(serialized.len() as u64).to_le_bytes());
            hasher.update(&serialized);
        }
        if let Some(instructions) = skills.instructions() {
            hasher.update(&(instructions.len() as u64).to_le_bytes());
            hasher.update(instructions.as_bytes());
        }
        for (uri, digest) in skills.resource_digests() {
            hasher.update(&(uri.len() as u64).to_le_bytes());
            hasher.update(uri.as_bytes());
            hasher.update(&(digest.len() as u64).to_le_bytes());
            hasher.update(digest.as_bytes());
        }
        let finished = hasher.finish();
        let mut digest = [0u8; 32];
        digest.copy_from_slice(finished.as_ref());
        Ok(Self {
            tools,
            validators,
            output_validators,
            skills,
            digest,
        })
    }
}

#[cfg(unix)]
#[derive(Clone)]
struct Handler {
    catalog: Arc<RwLock<Arc<Catalog>>>,
    peers: Arc<Mutex<BTreeMap<u64, Peer<RoleServer>>>>,
    proposals: mpsc::Sender<Proposal>,
    active: Arc<Mutex<HashSet<String>>>,
    native: Arc<Mutex<BTreeMap<String, NativeCall>>>,
}

#[cfg(unix)]
impl Handler {
    fn catalog(&self) -> Arc<Catalog> {
        self.catalog
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

#[cfg(unix)]
struct NativeCall {
    name: String,
    arguments: serde_json::Value,
    result: watch::Receiver<Option<ToolResultPayload>>,
}

#[cfg(unix)]
struct PeerRegistration {
    id: u64,
    peers: Arc<Mutex<BTreeMap<u64, Peer<RoleServer>>>>,
}

#[cfg(unix)]
impl Drop for PeerRegistration {
    fn drop(&mut self) {
        self.peers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
    }
}

#[cfg(unix)]
struct AbortOnDrop(JoinHandle<()>);

#[cfg(unix)]
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(unix)]
struct LimitedRead<R> {
    reader: R,
    line_bytes: usize,
}

#[cfg(unix)]
impl<R: AsyncRead + Unpin> AsyncRead for LimitedRead<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let start = buf.filled().len();
        match Pin::new(&mut self.reader).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let mut exceeded = false;
                for byte in &buf.filled()[start..] {
                    if *byte == b'\n' {
                        self.line_bytes = 0;
                    } else {
                        self.line_bytes += 1;
                    }
                    if self.line_bytes > 8 * 1024 * 1024 {
                        exceeded = true;
                        break;
                    }
                }
                if exceeded {
                    buf.set_filled(start);
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "MCP message exceeds limit",
                    )));
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

#[cfg(unix)]
struct Active {
    id: String,
    active: Arc<Mutex<HashSet<String>>>,
}

#[cfg(unix)]
impl Drop for Active {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
    }
}

#[cfg(unix)]
fn server_implementation() -> Implementation {
    Implementation::new("ycoding", env!("CARGO_PKG_VERSION"))
}

#[cfg(unix)]
fn reject_cursor(params: Option<&PaginatedRequestParams>) -> Result<(), ErrorData> {
    if params.and_then(|params| params.cursor.as_deref()).is_some() {
        return Err(ErrorData::invalid_params("Invalid pagination cursor", None));
    }
    Ok(())
}

#[cfg(unix)]
fn custom_result(mut payload: serde_json::Map<String, serde_json::Value>) -> CustomResult {
    payload.insert(
        "resultType".into(),
        serde_json::Value::String("complete".into()),
    );
    payload.insert("ttlMs".into(), serde_json::json!(0));
    payload.insert(
        "cacheScope".into(),
        serde_json::Value::String("private".into()),
    );
    CustomResult::new(serde_json::Value::Object(payload))
}

#[cfg(unix)]
fn validate_optional_cursor_params(params: Option<&serde_json::Value>) -> Result<(), ErrorData> {
    let Some(params) = params else {
        return Ok(());
    };
    let object = params
        .as_object()
        .ok_or_else(|| ErrorData::invalid_params("Request params must be an object", None))?;
    for (key, value) in object {
        if key != "cursor" || !value.is_null() {
            return Err(ErrorData::invalid_params(
                "Invalid request parameters",
                None,
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn required_uri_param(
    params: Option<&serde_json::Value>,
    allow_cursor: bool,
) -> Result<&str, ErrorData> {
    let object = params
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| ErrorData::invalid_params("Request params must be an object", None))?;
    for (key, value) in object {
        match key.as_str() {
            "uri" => {}
            "cursor" if allow_cursor && value.is_null() => {}
            _ => {
                return Err(ErrorData::invalid_params(
                    "Invalid request parameters",
                    None,
                ));
            }
        }
    }
    object
        .get("uri")
        .and_then(serde_json::Value::as_str)
        .filter(|uri| !uri.is_empty())
        .ok_or_else(|| ErrorData::invalid_params("Missing required uri parameter", None))
}

#[cfg(unix)]
impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        let mut extensions = ExtensionCapabilities::new();
        let mut skills_ext = serde_json::Map::new();
        skills_ext.insert("directoryRead".into(), serde_json::Value::Bool(true));
        extensions.insert(
            ycoding_schema::mcp_skill::EXTENSION_ID.to_owned(),
            skills_ext,
        );
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .enable_resources()
            .enable_resources_list_changed()
            .enable_extensions_with(extensions)
            .build();
        let config = ServerConfig::new(capabilities)
            .with_protocol_version(ProtocolVersion::V_2026_07_28)
            .with_server_info(server_implementation());
        let catalog = self.catalog();
        match catalog.skills.instructions() {
            Some(instructions) => config.with_instructions(instructions),
            None => config,
        }
    }

    async fn discover(&self, _: RequestContext<RoleServer>) -> Result<DiscoverResult, ErrorData> {
        Ok(DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        )
        .with_ttl_ms(0)
        .with_cache_scope(CacheScope::Private))
    }

    async fn list_tools(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        reject_cursor(params.as_ref())?;
        let catalog = self.catalog();
        Ok(ListToolsResult::with_all_items(
            catalog.tools.values().cloned().collect(),
        ))
    }

    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        reject_cursor(params.as_ref())?;
        let catalog = self.catalog();
        Ok(ListResourcesResult::with_all_items(
            catalog.skills.list_resources(),
        ))
    }

    async fn list_resource_templates(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        reject_cursor(params.as_ref())?;
        Ok(ListResourceTemplatesResult::with_all_items(Vec::new()))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let catalog = self.catalog();
        let Some(file) = catalog.skills.read_resource(&request.uri) else {
            return Err(ErrorData::resource_not_found(
                "Unknown resource",
                Some(serde_json::json!({ "uri": request.uri })),
            ));
        };
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(file.content.clone(), file.uri.clone())
                .with_mime_type(file.mime_type),
        ])
        .into())
    }

    async fn on_custom_request(
        &self,
        request: CustomRequest,
        _: RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        let catalog = self.catalog();
        match request.method.as_str() {
            ycoding_schema::mcp_skill::LIST_METHOD => {
                validate_optional_cursor_params(request.params.as_ref())?;
                let mut payload = serde_json::Map::new();
                payload.insert(
                    "skills".into(),
                    serde_json::Value::Array(catalog.skills.list_skills()),
                );
                Ok(custom_result(payload))
            }
            ycoding_schema::mcp_skill::GET_METHOD => {
                let uri = required_uri_param(request.params.as_ref(), false)?;
                let skill = catalog.skills.get_skill(uri).ok_or_else(|| {
                    ErrorData::invalid_params(
                        "Unknown skill",
                        Some(serde_json::json!({ "uri": uri })),
                    )
                })?;
                let mut payload = serde_json::Map::new();
                payload.insert("skill".into(), skill);
                Ok(custom_result(payload))
            }
            ycoding_schema::mcp_skill::DIRECTORY_READ_METHOD => {
                let uri = required_uri_param(request.params.as_ref(), true)?;
                let resources = catalog.skills.read_directory(uri).ok_or_else(|| {
                    ErrorData::invalid_params(
                        "Unknown resource directory",
                        Some(serde_json::json!({ "uri": uri })),
                    )
                })?;
                let mut payload = serde_json::Map::new();
                payload.insert("resources".into(), serde_json::Value::Array(resources));
                Ok(custom_result(payload))
            }
            _ => Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                request.method,
                None,
            )),
        }
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let catalog = self.catalog();
        if !catalog.tools.contains_key(request.name.as_ref()) {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        let arguments = serde_json::Value::Object(request.arguments.unwrap_or_default());
        if !catalog.validators[request.name.as_ref()].is_valid(&arguments) {
            return Err(ErrorData::invalid_params(
                "Tool arguments do not match the schema",
                None,
            ));
        }
        let native_tool_use_id = match context.meta.0.0.get("claudecode/toolUseId") {
            None => None,
            Some(serde_json::Value::String(id))
                if !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control) =>
            {
                Some(id.clone())
            }
            Some(_) => {
                return Err(ErrorData::invalid_params(
                    "Invalid native tool use ID",
                    None,
                ));
            }
        };
        let id = serde_json::to_string(&context.id)
            .map_err(|_| ErrorData::internal_error("Invalid request ID", None))?;
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if active.len() >= 64 || !active.insert(id.clone()) {
                return Err(ErrorData::invalid_params(
                    "Duplicate or excessive concurrent request",
                    None,
                ));
            }
        }
        let _active = Active {
            id: id.clone(),
            active: self.active.clone(),
        };
        let name = request.name.into_owned();
        let mut result = {
            let mut native = self
                .native
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let existing = native_tool_use_id.as_ref().and_then(|id| native.get(id));
            if let Some(existing) = existing {
                if existing.name != name || existing.arguments != arguments {
                    return Err(ErrorData::invalid_params(
                        "Conflicting native tool use ID",
                        None,
                    ));
                }
                existing.result.clone()
            } else {
                if native_tool_use_id.is_some() && native.len() >= 4096 {
                    return Err(ErrorData::internal_error(
                        "Native tool use ID limit reached",
                        None,
                    ));
                }
                let (reply, incoming) = oneshot::channel();
                let cancellation = context.ct.clone();
                self.proposals
                    .try_send(Proposal {
                        id,
                        native_tool_use_id: native_tool_use_id.clone(),
                        name: name.clone(),
                        arguments: arguments.clone(),
                        cancelled: cancellation.clone(),
                        reply,
                    })
                    .map_err(|_| ErrorData::internal_error("Tool dispatcher unavailable", None))?;
                let (outgoing, result) = watch::channel(None);
                let dispatcher = self.proposals.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        biased;
                        value = incoming => if let Ok(value) = value { outgoing.send_replace(Some(value)); },
                        _ = dispatcher.closed() => cancellation.cancel(),
                    }
                });
                if let Some(native_id) = native_tool_use_id {
                    native.insert(
                        native_id,
                        NativeCall {
                            name: name.clone(),
                            arguments,
                            result: result.clone(),
                        },
                    );
                }
                result
            }
        };
        let _keepalive = context.meta.get_progress_token().map(|token| {
            let peer = context.peer.clone();
            let cancelled = context.ct.clone();
            AbortOnDrop(tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(15));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                interval.tick().await;
                let mut step = 0.0_f64;
                loop {
                    tokio::select! {
                        _ = cancelled.cancelled() => break,
                        _ = interval.tick() => {
                            step += 1.0;
                            if peer
                                .notify_progress(ProgressNotificationParam::new(token.clone(), step))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }))
        });
        tokio::select! {
            _ = context.ct.cancelled() => Err(ErrorData::internal_error("Tool call cancelled", None)),
            changed = result.wait_for(|value| value.is_some()) => match changed.ok().and_then(|value| value.clone()) {
                Some(ToolResultPayload::Success {
                    value,
                    structured,
                    media,
                }) => {
                    let mut content: Vec<ContentBlock> = media
                        .into_iter()
                        .map(|block| ContentBlock::image(block.data, block.mime_type))
                        .collect();
                    let human_text = value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string());
                    if let Some(validator) = catalog.output_validators.get(&name) {
                        let candidate =
                            structured.or_else(|| value.is_object().then(|| value.clone()));
                        let Some(structured_value) = candidate
                            .filter(|candidate| candidate.is_object() && validator.is_valid(candidate))
                        else {
                            return Ok(CallToolResult::error(vec![ContentBlock::text(
                                "Tool result does not match its output schema",
                            )])
                            .into());
                        };
                        let text = if !human_text.is_empty() && !value.is_object() {
                            human_text
                        } else {
                            structured_value.to_string()
                        };
                        content.insert(0, ContentBlock::text(text));
                        let mut response = CallToolResult::success(content);
                        response.structured_content = Some(structured_value);
                        Ok(response.into())
                    } else {
                        if !human_text.is_empty() || content.is_empty() {
                            content.insert(0, ContentBlock::text(human_text));
                        }
                        Ok(CallToolResult::success(content).into())
                    }
                }
                Some(ToolResultPayload::Error(message)) => Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into()),
                None => Err(ErrorData::internal_error("Tool call cancelled", None)),
            }
        }
    }
}

impl Bridge {
    #[cfg(unix)]
    pub fn open(definitions: &[ToolDefinition], runtime: &Path) -> io::Result<Self> {
        let named = definitions
            .iter()
            .map(|definition| (None, definition))
            .collect::<Vec<_>>();
        Self::open_with_options(&named, runtime, skills::ProviderStyle::Acp)
    }

    #[cfg(unix)]
    pub fn open_for_claude(definitions: &[ToolDefinition], runtime: &Path) -> io::Result<Self> {
        let named = definitions
            .iter()
            .map(|definition| (None, definition))
            .collect::<Vec<_>>();
        Self::open_with_options(&named, runtime, skills::ProviderStyle::Claude)
    }

    #[cfg(unix)]
    pub fn open_for_claude_with_names(
        definitions: &[(String, ToolDefinition)],
        runtime: &Path,
    ) -> io::Result<Self> {
        Self::open_with_names(definitions, runtime, true)
    }

    #[cfg(unix)]
    pub fn open_for_antigravity_headless_with_names(
        definitions: &[(String, ToolDefinition)],
        runtime: &Path,
    ) -> io::Result<Self> {
        let named = definitions
            .iter()
            .map(|(logical_name, definition)| (Some(logical_name.as_str()), definition))
            .collect::<Vec<_>>();
        Self::open_with_options(&named, runtime, skills::ProviderStyle::AntigravityHeadless)
    }

    #[cfg(unix)]
    pub fn open_with_names(
        definitions: &[(String, ToolDefinition)],
        runtime: &Path,
        claude_hints: bool,
    ) -> io::Result<Self> {
        let named = definitions
            .iter()
            .map(|(logical_name, definition)| (Some(logical_name.as_str()), definition))
            .collect::<Vec<_>>();
        let style = if claude_hints {
            skills::ProviderStyle::Claude
        } else {
            skills::ProviderStyle::Acp
        };
        Self::open_with_options(&named, runtime, style)
    }

    #[cfg(unix)]
    pub async fn update_tools(&self, definitions: &[(String, ToolDefinition)]) -> io::Result<bool> {
        let named = definitions
            .iter()
            .map(|(logical_name, definition)| (Some(logical_name.as_str()), definition))
            .collect::<Vec<_>>();
        let next = Arc::new(Catalog::build(&named, self.style)?);
        {
            let mut guard = self
                .catalog
                .write()
                .unwrap_or_else(|error| error.into_inner());
            if guard.digest == next.digest && guard.tools == next.tools {
                return Ok(false);
            }
            *guard = next;
        }
        let peers: Vec<Peer<RoleServer>> = self
            .peers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        for peer in peers {
            let _ = peer.notify_tool_list_changed().await;
            let _ = peer.notify_resource_list_changed().await;
        }
        Ok(true)
    }

    #[cfg(unix)]
    fn open_with_options(
        definitions: &[(Option<&str>, &ToolDefinition)],
        runtime: &Path,
        style: skills::ProviderStyle,
    ) -> io::Result<Self> {
        let catalog = Arc::new(RwLock::new(Arc::new(Catalog::build(definitions, style)?)));
        let random = crate::platform::random::<32>()?;
        let capability = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let directory_id = crate::platform::random::<8>()?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let base_dir = {
            let candidate = std::env::temp_dir();
            // macOS limits sockaddr_un.sun_path to 104 bytes; fall back to /tmp
            // when a deeply nested TMPDIR would exceed that socket path budget.
            if candidate
                .join(format!("yc-mcp-{directory_id}"))
                .join("bridge.sock")
                .as_os_str()
                .len()
                >= 96
            {
                PathBuf::from("/tmp")
            } else {
                candidate
            }
        };
        let directory = base_dir.join(format!("yc-mcp-{directory_id}"));
        std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let socket = directory.join("bridge.sock");
        let listener = match UnixListener::bind(&socket) {
            Ok(listener) => listener,
            Err(error) => {
                let _ = std::fs::remove_dir(&directory);
                return Err(error);
            }
        };
        let (sender, proposals) = mpsc::channel(64);
        let peers = Arc::new(Mutex::new(BTreeMap::new()));
        let handler = Handler {
            catalog: catalog.clone(),
            peers: peers.clone(),
            proposals: sender,
            active: Arc::new(Mutex::new(HashSet::new())),
            native: Arc::new(Mutex::new(BTreeMap::new())),
        };
        let secret = capability.clone();
        let task = tokio::spawn(async move {
            let mut next_peer_id = 0u64;
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut supplied = [0u8; 64];
                if !matches!(
                    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut supplied))
                        .await,
                    Ok(Ok(_))
                ) || supplied
                    .iter()
                    .zip(secret.as_bytes())
                    .fold(0u8, |difference, (a, b)| difference | (a ^ b))
                    != 0
                {
                    continue;
                }
                let (read, write) = stream.into_split();
                let read = LimitedRead {
                    reader: read,
                    line_bytes: 0,
                };
                if let Ok(service) = handler.clone().serve((read, write)).await {
                    let peer_id = next_peer_id;
                    next_peer_id = next_peer_id.wrapping_add(1);
                    handler
                        .peers
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(peer_id, service.peer().clone());
                    let _registration = PeerRegistration {
                        id: peer_id,
                        peers: handler.peers.clone(),
                    };
                    let _ = service.waiting().await;
                }
            }
        });
        Ok(Self {
            relay: Relay {
                command: runtime.to_owned(),
                args: vec!["--ycoding-internal-provider-mcp-v1".into()],
                env: vec![
                    (
                        "YCODING_PROVIDER_MCP_SOCKET".into(),
                        socket.to_string_lossy().into_owned(),
                    ),
                    ("YCODING_PROVIDER_MCP_CAPABILITY".into(), capability),
                ],
            },
            proposals,
            catalog,
            peers,
            style,
            task,
            directory,
        })
    }

    #[cfg(not(unix))]
    pub fn open_for_antigravity_headless_with_names(
        _: &[(String, ToolDefinition)],
        runtime: &Path,
    ) -> io::Result<Self> {
        Self::open(&[], runtime)
    }

    #[cfg(not(unix))]
    pub fn open(_: &[ToolDefinition], _: &Path) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The provider MCP relay requires Unix sockets",
        ))
    }

    #[cfg(not(unix))]
    pub fn open_for_claude(definitions: &[ToolDefinition], runtime: &Path) -> io::Result<Self> {
        Self::open(definitions, runtime)
    }

    #[cfg(not(unix))]
    pub fn open_for_claude_with_names(
        _: &[(String, ToolDefinition)],
        runtime: &Path,
    ) -> io::Result<Self> {
        Self::open(&[], runtime)
    }

    #[cfg(not(unix))]
    pub fn open_with_names(
        _: &[(String, ToolDefinition)],
        runtime: &Path,
        _: bool,
    ) -> io::Result<Self> {
        Self::open(&[], runtime)
    }

    #[cfg(not(unix))]
    pub async fn update_tools(&self, _: &[(String, ToolDefinition)]) -> io::Result<bool> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The provider MCP relay requires Unix sockets",
        ))
    }

    pub fn relay(&self) -> &Relay {
        &self.relay
    }
    pub async fn next(&mut self) -> Option<Proposal> {
        while let Some(proposal) = self.proposals.recv().await {
            if !proposal.cancelled.is_cancelled() {
                return Some(proposal);
            }
        }
        None
    }
}

#[cfg(unix)]
impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(self.directory.join("bridge.sock"));
        let _ = std::fs::remove_dir(&self.directory);
    }
}

#[cfg(all(test, not(unix)))]
#[test]
fn provider_relay_requires_unix_sockets() {
    assert!(matches!(
        Bridge::open(&[], Path::new("ycoding-runtime")),
        Err(error) if error.kind() == io::ErrorKind::Unsupported
    ));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::resources::downstream::{
        ANTIGRAVITY_DOWNSTREAM_CONTRACT, DOWNSTREAM_CONTRACT, MediaBlock,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use ycoding_ai::llm::ToolDefinition;
    use ycoding_schema::parse_json;

    fn tool(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: "Synthetic test tool".into(),
            input_schema: parse_json(r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}"#).unwrap(),
            output_schema: Some(parse_json(r#"{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}"#).unwrap()),
            cache: None,
            metadata: None,
            native: None,
        }
    }

    #[tokio::test]
    async fn bridge_rejects_duplicate_declarations() {
        assert!(
            Bridge::open(
                &[tool("read"), tool("read")],
                std::path::Path::new("/synthetic/runtime")
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn bridge_rejects_oversized_messages() {
        let bytes = vec![b'x'; 8 * 1024 * 1024 + 1];
        let mut input = LimitedRead {
            reader: bytes.as_slice(),
            line_bytes: 0,
        };
        let mut output = Vec::new();
        assert_eq!(
            input.read_to_end(&mut output).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn relay_reconnects_to_the_same_bridge_after_stdio_eof() {
        let bridge = Bridge::open(&[tool("read")], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        for _ in 0..2 {
            let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
            stream.write_all(capability.as_bytes()).await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);
            write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n").await.unwrap();
            let mut line = String::new();
            assert_ne!(
                read.read_line(&mut line).await.unwrap(),
                0,
                "relay exited before MCP initialization"
            );
            assert!(
                serde_json::from_str::<serde_json::Value>(&line)
                    .unwrap()
                    .get("result")
                    .is_some()
            );
            write.shutdown().await.unwrap();
            line.clear();
            assert_eq!(read.read_line(&mut line).await.unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn bridge_authenticates_lists_and_correlates_calls() {
        let mut plain = tool("plain");
        plain.output_schema = None;
        let mut bridge =
            Bridge::open(&[tool("read"), plain], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut rejected = tokio::net::UnixStream::connect(socket).await.unwrap();
        rejected.write_all(&[b'0'; 64]).await.unwrap();
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        let mut line = String::new();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n").await.unwrap();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 1);
        assert!(response.get("result").is_some());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n").await.unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(
            response["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "read")
        );
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"synthetic\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n").await.unwrap();
        let proposal = bridge.next().await.unwrap();
        assert_eq!(proposal.name, "read");
        assert_eq!(proposal.native_tool_use_id.as_deref(), Some("toolu_test"));
        assert_eq!(proposal.arguments["value"], "synthetic");
        proposal
            .reply
            .send(ToolResultPayload::value(serde_json::json!({"ok":true})))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 3);
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                response["result"]["content"][0]["text"].as_str().unwrap()
            )
            .unwrap(),
            serde_json::json!({"ok": true})
        );
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"synthetic\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"different\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n").await.unwrap();
        for _ in 0..2 {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            match response["id"].as_i64().unwrap() {
                4 => assert_eq!(
                    response["result"]["structuredContent"],
                    serde_json::json!({"ok": true})
                ),
                5 => assert!(response.get("error").is_some()),
                _ => panic!("unexpected response"),
            }
        }
        assert!(bridge.proposals.try_recv().is_err());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{\"name\":\"plain\",\"arguments\":{\"value\":\"plain\"}}}\n").await.unwrap();
        bridge
            .next()
            .await
            .unwrap()
            .reply
            .send(ToolResultPayload::text("plain result"))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["result"]["content"][0]["text"], "plain result");
        assert!(response["result"].get("structuredContent").is_none());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{}}}\n{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{\"name\":\"unknown\",\"arguments\":{}}}\n").await.unwrap();
        for _ in 0..2 {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert!(matches!(response["id"].as_i64(), Some(7 | 8)));
            assert!(response.get("error").is_some());
        }
        assert!(bridge.proposals.try_recv().is_err());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"bad-output\"}}}\n").await.unwrap();
        let invalid = bridge.next().await.unwrap();
        invalid
            .reply
            .send(ToolResultPayload::text("not an object"))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 9);
        assert_eq!(response["result"]["isError"], true);
        assert!(response["result"].get("structuredContent").is_none());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"pending\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_cancelled\"}}}\n").await.unwrap();
        let pending = bridge.next().await.unwrap();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":6,\"reason\":\"test\"}}\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), pending.cancelled.cancelled())
            .await
            .unwrap();
        pending
            .reply
            .send(ToolResultPayload::value(serde_json::json!({"ok": true})))
            .unwrap();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"pending\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_cancelled\"}}}\n").await.unwrap();
        loop {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            if response["id"] == 11 {
                assert_eq!(
                    response["result"]["structuredContent"],
                    serde_json::json!({"ok": true})
                );
                break;
            }
            assert_eq!(response["id"], 6);
        }
        assert!(bridge.proposals.try_recv().is_err());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"shutdown\"}}}\n").await.unwrap();
        let mut pending = bridge.next().await.unwrap();
        drop(bridge);
        tokio::time::timeout(Duration::from_secs(2), pending.reply.closed())
            .await
            .unwrap();
    }

    fn modern_meta() -> serde_json::Value {
        serde_json::json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": {"name": "test-acp", "version": "1"}
        })
    }

    async fn rpc(
        read: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
        write: &mut tokio::net::unix::OwnedWriteHalf,
        request: serde_json::Value,
    ) -> serde_json::Value {
        write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        assert_ne!(read.read_line(&mut line).await.unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }

    #[tokio::test]
    async fn bridge_supports_mcp_2026_07_28_discover_and_stateless_lifecycle() {
        let mut no_args = tool("status");
        no_args.input_schema =
            parse_json(r#"{"type":"object","properties":{},"additionalProperties":false}"#)
                .unwrap();
        no_args.output_schema = None;
        let mut bridge = Bridge::open(
            &[tool("read"), tool("subagent"), no_args],
            Path::new("/synthetic/runtime"),
        )
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        let discover = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": "ycoding-server-discover",
                "method": "server/discover",
                "params": {
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientCapabilities": {"roots": {}},
                        "io.modelcontextprotocol/clientInfo": {"name": "ycoding", "version": "1.0.0"}
                    }
                }
            }),
        )
        .await;
        assert_eq!(discover["id"], "ycoding-server-discover");
        serde_json::from_value::<rmcp::model::ServerJsonRpcMessage>(discover.clone()).unwrap();
        serde_json::from_value::<rmcp::model::DiscoverResult>(discover["result"].clone()).unwrap();
        let result = &discover["result"];
        assert_eq!(result["resultType"], "complete");
        assert_eq!(result["ttlMs"], 0);
        assert_eq!(result["cacheScope"], "private");
        assert!(
            result["supportedVersions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|version| version == "2026-07-28")
        );
        assert_eq!(
            result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "ycoding"
        );
        assert_eq!(result["capabilities"]["tools"]["listChanged"], true);
        assert_eq!(result["capabilities"]["resources"]["listChanged"], true);
        assert_eq!(
            result["capabilities"]["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
            true
        );
        let instructions = result["instructions"].as_str().unwrap();
        assert!(instructions.contains("ycoding"));
        assert!(instructions.contains("skill://ycoding-tools/SKILL.md"));

        let missing_meta = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list",
                "params": {}
            }),
        )
        .await;
        assert_eq!(missing_meta["error"]["code"], -32602);

        let unsupported = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list",
                "params": {
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2099-01-01",
                        "io.modelcontextprotocol/clientCapabilities": {}
                    }
                }
            }),
        )
        .await;
        assert_eq!(unsupported["error"]["code"], -32022);

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(listed["result"]["resultType"], "complete");
        assert_eq!(listed["result"]["ttlMs"], 0);
        assert_eq!(listed["result"]["cacheScope"], "private");
        let names = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, ["read", "status", "subagent"]);

        let bad_cursor = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/list",
                "params": {"cursor": "bogus", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(bad_cursor["error"]["code"], -32602);

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 6,
                        "method": "tools/call",
                        "params": {"name": "status", "_meta": modern_meta()}
                    })
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        assert_eq!(proposal.name, "status");
        assert_eq!(proposal.arguments, serde_json::json!({}));
        proposal
            .reply
            .send(ToolResultPayload::text("healthy"))
            .unwrap();
        let mut line = String::new();
        read.read_line(&mut line).await.unwrap();
        let called: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(called["id"], 6);
        assert_eq!(called["result"]["resultType"], "complete");
        assert_eq!(called["result"]["content"][0]["text"], "healthy");
    }

    #[tokio::test]
    async fn bridge_exposes_sep_2640_skills_and_verifies_integrity_and_frontmatter() {
        let mut execute = tool("execute");
        execute.description = "Run JavaScript code mode over YCoding tools.".into();
        let mut subagent = tool("subagent");
        subagent.description = "Launch a YCoding child Session.".into();
        let bridge = Bridge::open(
            &[tool("read"), execute, subagent],
            Path::new("/synthetic/runtime"),
        )
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "skills/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(listed["result"]["resultType"], "complete");
        assert_eq!(listed["result"]["ttlMs"], 0);
        assert_eq!(listed["result"]["cacheScope"], "private");
        let skills = listed["result"]["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1);
        let raw_entry = parse_json(&skills[0].to_string()).unwrap();
        let entry = crate::resources::mcp::skills::entry(&"ycoding".into(), &raw_entry).unwrap();
        assert_eq!(entry.uri.as_str(), Some("skill://ycoding-tools/SKILL.md"));
        assert_eq!(entry.frontmatter.name.as_str(), Some("ycoding-tools"));

        let fetched = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "skills/get",
                "params": {"uri": "skill://ycoding-tools/SKILL.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(fetched["result"]["resultType"], "complete");
        assert_eq!(fetched["result"]["ttlMs"], 0);
        assert_eq!(fetched["result"]["cacheScope"], "private");
        assert_eq!(fetched["result"]["skill"], skills[0]);

        let unknown_skill = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "skills/get",
                "params": {"uri": "skill://missing/SKILL.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(unknown_skill["error"]["code"], -32602);

        let resources = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "resources/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(resources["result"]["resultType"], "complete");
        assert_eq!(resources["result"]["ttlMs"], 0);
        assert_eq!(resources["result"]["cacheScope"], "private");
        let uris = resources["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["uri"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            uris,
            [
                "skill://ycoding-tools/SKILL.md",
                "skill://ycoding-tools/references/TOOLS.md",
            ]
        );

        let templates = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "resources/templates/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(templates["result"]["resultType"], "complete");
        assert_eq!(
            templates["result"]["resourceTemplates"],
            serde_json::json!([])
        );

        let root_dir = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "resources/directory/read",
                "params": {"uri": "skill://ycoding-tools", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(root_dir["result"]["resultType"], "complete");
        assert_eq!(root_dir["result"]["ttlMs"], 0);
        assert_eq!(root_dir["result"]["cacheScope"], "private");
        let entries = root_dir["result"]["resources"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|item| {
            item["uri"] == "skill://ycoding-tools/SKILL.md"
                && item["name"] == "SKILL.md"
                && item["mimeType"] == "text/markdown"
        }));
        assert!(entries.iter().any(|item| {
            item["uri"] == "skill://ycoding-tools/references"
                && item["name"] == "references"
                && item["mimeType"] == "inode/directory"
        }));

        let refs_dir = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "resources/directory/read",
                "params": {"uri": "skill://ycoding-tools/references", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(refs_dir["result"]["resultType"], "complete");
        assert_eq!(
            refs_dir["result"]["resources"][0]["uri"],
            "skill://ycoding-tools/references/TOOLS.md"
        );

        let bad_dir = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "resources/directory/read",
                "params": {"uri": "skill://ycoding-tools/../secret", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(bad_dir["error"]["code"], -32602);

        for (id, uri) in [
            (9, "skill://ycoding-tools/SKILL.md"),
            (10, "skill://ycoding-tools/references/TOOLS.md"),
        ] {
            let read_res = rpc(
                &mut read,
                &mut write,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "resources/read",
                    "params": {"uri": uri, "_meta": modern_meta()}
                }),
            )
            .await;
            assert_eq!(read_res["result"]["resultType"], "complete");
            assert_eq!(read_res["result"]["ttlMs"], 0);
            assert_eq!(read_res["result"]["cacheScope"], "private");
            let part = &read_res["result"]["contents"][0];
            assert_eq!(part["uri"], uri);
            assert_eq!(part["mimeType"], "text/markdown");
            let text = part["text"].as_str().unwrap();
            let lossless_uri = ycoding_schema::LosslessString::from(uri);
            let lossless_text = ycoding_schema::LosslessString::from(text);
            let lossless_mime = ycoding_schema::LosslessString::from("text/markdown");
            crate::resources::mcp::skills::authorize_read(&"ycoding".into(), &entry, &lossless_uri)
                .unwrap();
            crate::resources::mcp::skills::file(&crate::resources::mcp::skills::FileInput {
                entry: &entry,
                uri: &lossless_uri,
                size: text.len(),
                digest: crate::resources::mcp::skills::digest(text.as_bytes()),
                mime_type: Some(&lossless_mime),
                text: Some(&lossless_text),
                blob: None,
            })
            .unwrap();
            if uri.ends_with("/SKILL.md") {
                let parsed = crate::resources::discovery::markdown::parse(text).unwrap();
                let frontmatter = parsed.data.json().unwrap();
                crate::resources::mcp::skills::frontmatter(&entry, &frontmatter).unwrap();
                assert!(text.contains(ANTIGRAVITY_DOWNSTREAM_CONTRACT));
                assert!(text.contains("mcp_ycoding_read"));
                assert!(text.contains("mcp_ycoding_execute"));
                assert!(text.contains("mcp_ycoding_subagent"));
                assert!(text.contains("call_mcp_tool"));
                assert!(text.contains("references/TOOLS.md"));
                assert!(!text.contains("mcp_ycoding_browser"));
            } else {
                assert!(text.contains("value"));
                assert!(text.contains("required"));
                assert!(text.contains("structuredContent"));
            }
        }

        let missing_resource = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "resources/read",
                "params": {"uri": "skill://ycoding-tools/missing.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(missing_resource["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn bridge_with_no_tools_publishes_empty_skill_catalog() {
        let bridge = Bridge::open(&[], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "skills/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(listed["result"]["resultType"], "complete");
        assert_eq!(listed["result"]["skills"], serde_json::json!([]));

        let resources = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "resources/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(resources["result"]["resources"], serde_json::json!([]));

        let fetched = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "skills/get",
                "params": {"uri": "skill://ycoding-tools/SKILL.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(fetched["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn claude_bridge_skill_maps_aliased_mcp_names_to_ycoding_tools() {
        let mut first = tool("tool_0");
        first.description = "read: Read a file from the workspace.".into();
        let mut second = tool("tool_1");
        second.description = "subagent: Launch a YCoding child Session.".into();
        let bridge = Bridge::open_for_claude_with_names(
            &[("read".to_owned(), first), ("subagent".to_owned(), second)],
            Path::new("/synthetic/runtime"),
        )
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        let init = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "claude-code", "version": "1"}
                }
            }),
        )
        .await;
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(init["result"]["serverInfo"]["name"], "ycoding");
        assert_eq!(
            init["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
            true
        );

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "skills/list"}),
        )
        .await;
        assert_eq!(listed["result"]["skills"].as_array().unwrap().len(), 1);

        let skill_md = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "resources/read",
                "params": {"uri": "skill://ycoding-tools/SKILL.md"}
            }),
        )
        .await;
        let text = skill_md["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(text.contains(DOWNSTREAM_CONTRACT));
        assert!(text.contains("mcp__ycoding__tool_0"));
        assert!(text.contains("mcp__ycoding__tool_1"));
        assert!(text.contains("`read`"));
        assert!(text.contains("`subagent`"));

        let tools = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
        )
        .await;
        assert!(tools["result"].get("resultType").is_none());
        assert!(tools["result"].get("ttlMs").is_none());
        assert!(tools["result"].get("cacheScope").is_none());
        assert_eq!(
            tools["result"]["tools"][0]["_meta"]["anthropic/alwaysLoad"],
            true
        );
    }

    async fn read_json_line(
        read: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    ) -> serde_json::Value {
        let mut line = String::new();
        let bytes = tokio::time::timeout(Duration::from_secs(2), read.read_line(&mut line))
            .await
            .expect("timed out waiting for MCP message")
            .unwrap();
        assert_ne!(bytes, 0, "unexpected EOF on MCP bridge");
        serde_json::from_str(&line).unwrap()
    }

    async fn wait_for_peer_count(bridge: &Bridge, expected: usize) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if bridge
                    .peers
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .len()
                    == expected
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("timed out waiting for MCP peer registration");
    }

    #[tokio::test]
    async fn bridge_update_tools_refreshes_catalog_and_notifies_peers() {
        let bridge = Bridge::open_with_names(
            &[("read".to_owned(), tool("read"))],
            Path::new("/synthetic/runtime"),
            false,
        )
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        let init = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "test-client", "version": "1"}
                }
            }),
        )
        .await;
        assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
        assert_eq!(
            init["result"]["capabilities"]["resources"]["listChanged"],
            true
        );

        write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();
        let initial = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await;
        let initial_names = initial["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(initial_names, ["read"]);

        wait_for_peer_count(&bridge, 1).await;

        assert!(
            !bridge
                .update_tools(&[("read".to_owned(), tool("read"))])
                .await
                .unwrap()
        );

        assert!(
            bridge
                .update_tools(&[
                    ("shell".to_owned(), tool("shell")),
                    ("glob".to_owned(), tool("glob")),
                ])
                .await
                .unwrap()
        );

        let mut notification_methods = HashSet::new();
        for _ in 0..2 {
            let notice = read_json_line(&mut read).await;
            notification_methods.insert(notice["method"].as_str().unwrap().to_owned());
        }
        assert!(notification_methods.contains("notifications/tools/list_changed"));
        assert!(notification_methods.contains("notifications/resources/list_changed"));

        let updated = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        )
        .await;
        let updated_names = updated["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(updated_names, ["glob", "shell"]);

        let skills = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "skills/list"}),
        )
        .await;
        assert_eq!(skills["result"]["skills"].as_array().unwrap().len(), 1);
        let skill_md = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "resources/read",
                "params": {"uri": "skill://ycoding-tools/SKILL.md"}
            }),
        )
        .await;
        let skill_text = skill_md["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(skill_text.contains("mcp_ycoding_glob"));
        assert!(skill_text.contains("mcp_ycoding_shell"));
        assert!(!skill_text.contains("mcp_ycoding_read"));

        assert!(bridge.update_tools(&[]).await.unwrap());
        let mut empty_methods = HashSet::new();
        for _ in 0..2 {
            let notice = read_json_line(&mut read).await;
            empty_methods.insert(notice["method"].as_str().unwrap().to_owned());
        }
        assert!(empty_methods.contains("notifications/tools/list_changed"));
        assert!(empty_methods.contains("notifications/resources/list_changed"));

        let empty_tools = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 6, "method": "tools/list"}),
        )
        .await;
        assert_eq!(empty_tools["result"]["tools"], serde_json::json!([]));
        let empty_skills = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 7, "method": "skills/list"}),
        )
        .await;
        assert_eq!(empty_skills["result"]["skills"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn bridge_output_schema_returns_structured_content_and_json_text() {
        let mut bridge = Bridge::open(&[tool("read")], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "read",
                            "arguments": {"value": "readme"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::value(serde_json::json!({"ok": true})))
            .unwrap();
        let response = read_json_line(&mut read).await;
        assert_eq!(response["id"], 1);
        assert_ne!(response["result"]["isError"], true);
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true})
        );
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(content[0]["text"].as_str().unwrap())
                .unwrap(),
            serde_json::json!({"ok": true})
        );
    }

    #[tokio::test]
    async fn bridge_multimodal_tool_result_emits_image_and_text_blocks() {
        let mut plain = tool("browser");
        plain.output_schema = None;
        let structured = tool("structured");
        let mut bridge =
            Bridge::open(&[plain, structured], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "browser",
                            "arguments": {"value": "screenshot"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::with_media(
                serde_json::json!("Captured screenshot"),
                vec![MediaBlock {
                    mime_type: "image/png".to_owned(),
                    data: "iVBORw0KGgo=".to_owned(),
                }],
            ))
            .unwrap();
        let response = read_json_line(&mut read).await;
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "Captured screenshot");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["data"], "iVBORw0KGgo=");
        assert_eq!(content[1]["mimeType"], "image/png");

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/call",
                        "params": {
                            "name": "browser",
                            "arguments": {"value": "image-only"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::with_media(
                serde_json::json!(""),
                vec![MediaBlock {
                    mime_type: "image/jpeg".to_owned(),
                    data: "/9j/4AAQ".to_owned(),
                }],
            ))
            .unwrap();
        let response = read_json_line(&mut read).await;
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["data"], "/9j/4AAQ");
        assert_eq!(content[0]["mimeType"], "image/jpeg");

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "tools/call",
                        "params": {
                            "name": "structured",
                            "arguments": {"value": "with-image"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::with_media(
                serde_json::json!({"ok": true}),
                vec![MediaBlock {
                    mime_type: "image/png".to_owned(),
                    data: "iVBORw0KGgo=".to_owned(),
                }],
            ))
            .unwrap();
        let response = read_json_line(&mut read).await;
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true})
        );
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(content[0]["text"].as_str().unwrap())
                .unwrap(),
            serde_json::json!({"ok": true})
        );
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["data"], "iVBORw0KGgo=");
        assert_eq!(content[1]["mimeType"], "image/png");
    }

    #[tokio::test]
    async fn bridge_tool_annotations_reflect_read_and_shell_semantics() {
        for claude_hints in [false, true] {
            let bridge = Bridge::open_with_names(
                &[
                    ("read".to_owned(), tool("read_alias")),
                    ("shell".to_owned(), tool("shell_alias")),
                ],
                Path::new("/synthetic/runtime"),
                claude_hints,
            )
            .unwrap();
            let socket = &bridge.relay.env[0].1;
            let capability = &bridge.relay.env[1].1;
            let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
            stream.write_all(capability.as_bytes()).await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);

            let listed = rpc(
                &mut read,
                &mut write,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/list",
                    "params": {"_meta": modern_meta()}
                }),
            )
            .await;
            let tools = listed["result"]["tools"].as_array().unwrap();
            let read_tool = tools
                .iter()
                .find(|item| item["name"] == "read_alias")
                .unwrap();
            let shell_tool = tools
                .iter()
                .find(|item| item["name"] == "shell_alias")
                .unwrap();

            assert_eq!(read_tool["annotations"]["readOnlyHint"], true);
            assert_eq!(read_tool["annotations"]["destructiveHint"], false);
            assert_eq!(read_tool["annotations"]["idempotentHint"], true);
            assert_eq!(read_tool["annotations"]["openWorldHint"], false);

            assert_eq!(shell_tool["annotations"]["readOnlyHint"], false);
            assert_eq!(shell_tool["annotations"]["destructiveHint"], true);
            assert_eq!(shell_tool["annotations"]["openWorldHint"], false);

            if claude_hints {
                assert_eq!(read_tool["_meta"]["anthropic/alwaysLoad"], true);
                assert_eq!(read_tool["_meta"]["anthropic/maxResultSizeChars"], 500_000);
                assert_eq!(shell_tool["_meta"]["anthropic/alwaysLoad"], true);
                assert_eq!(shell_tool["_meta"]["anthropic/maxResultSizeChars"], 500_000);
            } else {
                assert!(read_tool.get("_meta").is_none());
                assert!(shell_tool.get("_meta").is_none());
            }
        }
    }

    #[tokio::test]
    async fn bridge_settles_parallel_concurrent_tool_calls_simultaneously() {
        let mut plain = tool("read");
        plain.output_schema = None;
        let mut bridge = Bridge::open(&[plain], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);

        let _ = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "parallel-client", "version": "1"}
                }
            }),
        )
        .await;
        write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();

        let total = 40usize;
        let mut batch = String::new();
        for index in 0..total {
            batch.push_str(&format!(
                "{}\n",
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 100 + index,
                    "method": "tools/call",
                    "params": {
                        "name": "read",
                        "arguments": {"value": format!("call-{index}")}
                    }
                })
            ));
        }
        write.write_all(batch.as_bytes()).await.unwrap();

        let mut pending = Vec::with_capacity(total);
        for _ in 0..total {
            let proposal = tokio::time::timeout(Duration::from_secs(2), bridge.next())
                .await
                .expect("timed out waiting for parallel proposal")
                .unwrap();
            pending.push(proposal);
        }
        assert_eq!(pending.len(), total);

        for proposal in pending.into_iter().rev() {
            let label = proposal.arguments["value"].as_str().unwrap().to_owned();
            proposal
                .reply
                .send(ToolResultPayload::text(format!("reply-{label}")))
                .unwrap();
        }

        let mut settled = BTreeMap::new();
        for _ in 0..total {
            let response = read_json_line(&mut read).await;
            let id = response["id"].as_u64().unwrap() as usize;
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned();
            settled.insert(id, text);
        }
        assert_eq!(settled.len(), total);
        for index in 0..total {
            assert_eq!(
                settled.get(&(100 + index)).map(String::as_str),
                Some(format!("reply-call-{index}").as_str())
            );
        }
    }
}
