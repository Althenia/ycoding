use super::{
    catalog::{Origin, ServerSpec, language_id},
    client::{Closed, Connection, Peer, PeerFuture, PendingResponse, RpcError, method_not_found},
    edit,
    position::Encoding,
    uri::{path_to_uri, uri_to_path},
};
use crate::{
    exec,
    platform::{
        filesystem::{ignore, watcher},
        process, sandbox,
    },
    resources::config::Configuration,
    session::autonomy::ExecutionMode,
    tools::code_mode::Cancellation,
};
use async_lock::{Mutex as AsyncMutex, MutexGuardArc};
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_schema::permission;

pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_OPEN_DOCUMENTS: usize = 128;
const MAX_OPEN_BYTES: usize = 64 * 1024 * 1024;
const MAX_DIAGNOSTIC_FILES: usize = 2000;
const MAX_DIAGNOSTICS_PER_FILE: usize = 500;
const DIAGNOSTIC_QUIET: Duration = Duration::from_millis(200);
const EDIT_LIMITS: edit::Limits = edit::Limits {
    max_operations: 500,
    max_edits: 20_000,
};

#[derive(Debug, Clone)]
pub enum StartError {
    Missing(String),
    Unconfined(String),
    Spawn(String),
    Initialize(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(reason) => write!(f, "language server is not installed: {reason}"),
            Self::Unconfined(reason) => {
                write!(
                    f,
                    "language server cannot be confined by the sandbox: {reason}"
                )
            }
            Self::Spawn(reason) => write!(f, "language server failed to start: {reason}"),
            Self::Initialize(reason) => write!(f, "language server failed to initialize: {reason}"),
        }
    }
}

#[derive(Debug)]
pub enum DocumentError {
    Io(String),
    TooLarge(usize),
    NotText,
    Rpc(RpcError),
}

impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(reason) => write!(f, "cannot read document: {reason}"),
            Self::TooLarge(bytes) => {
                write!(
                    f,
                    "document of {bytes} bytes exceeds the {MAX_DOCUMENT_BYTES} byte limit"
                )
            }
            Self::NotText => f.write_str("document is not valid UTF-8 text"),
            Self::Rpc(error) => error.fmt(f),
        }
    }
}

impl From<RpcError> for DocumentError {
    fn from(error: RpcError) -> Self {
        Self::Rpc(error)
    }
}

pub type EditFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

pub trait EditApplier: Send + Sync {
    fn apply(&self, operations: Vec<edit::Operation>) -> EditFuture<'_>;
}

pub struct Launch {
    pub spec: ServerSpec,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub root: PathBuf,
    pub location: PathBuf,
    pub execution: ExecutionMode,
    pub restrictions: Vec<permission::Rule>,
    pub configuration: Arc<Configuration>,
    pub watcher: Option<Arc<watcher::Service>>,
}

pub enum Event {
    Changed,
    Closed(Arc<Closed>),
}

struct Document {
    uri: String,
    version: i32,
    text: Arc<str>,
    used: u64,
}

#[derive(Default)]
struct Documents {
    open: HashMap<PathBuf, Document>,
    bytes: usize,
    clock: u64,
}

struct Published {
    items: Arc<Vec<Value>>,
    version: Option<i64>,
    generation: u64,
}

#[derive(Default)]
struct Diagnostics {
    files: HashMap<String, Published>,
    generation: u64,
}

#[derive(Default)]
struct Activity {
    progress: HashMap<String, String>,
    quiescent: Option<bool>,
    health: Option<String>,
    watching: Option<exec::TaskHandle<()>>,
}

struct Negotiated {
    capabilities: Value,
    encoding: Encoding,
    name: Option<String>,
}

pub struct Server {
    pub id: String,
    pub root: PathBuf,
    pub origin: Origin,
    pub command: String,
    pub pid: u32,
    pub started: Instant,
    spec: ServerSpec,
    connection: OnceLock<Arc<Connection>>,
    negotiated: OnceLock<Negotiated>,
    documents: Arc<AsyncMutex<Documents>>,
    diagnostics: Mutex<Diagnostics>,
    diagnostics_changed: watch::Sender<u64>,
    activity: Mutex<Activity>,
    readiness: watch::Sender<bool>,
    lease_gate: Arc<AsyncMutex<()>>,
    lease: Mutex<Option<Arc<dyn EditApplier>>>,
    events: Arc<dyn Fn(Event) + Send + Sync>,
    watcher: Option<Arc<watcher::Service>>,
    shutdown: AtomicBool,
}

fn clip(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    pub async fn start(
        launch: Launch,
        events: Arc<dyn Fn(Event) + Send + Sync>,
    ) -> Result<Arc<Self>, StartError> {
        let mut command = process::Command::new(
            launch.program.to_string_lossy().into_owned(),
            launch.args.iter().cloned(),
        );
        command.cwd = Some(launch.root.clone());
        command.env = launch.spec.env.clone();
        let describe = command.describe();
        let execution = launch.execution;
        let location = launch.location.clone();
        let configuration = launch.configuration.clone();
        let restrictions = launch.restrictions.clone();
        let command = crate::exec::spawn_blocking(move || {
            sandbox::prepare_with_restrictions(
                command,
                execution,
                &location,
                &configuration,
                &restrictions,
            )
        })
        .await
        .map_err(|_| StartError::Unconfined("Sandbox preparation worker failed".into()))?
        .map_err(|error| StartError::Unconfined(error.to_string()))?;
        let process = process::spawn(command)
            .await
            .map_err(|error| StartError::Spawn(error.to_string()))?;
        let pid = process.pid();
        let (diagnostics_changed, _) = watch::channel(0);
        let (readiness, _) = watch::channel(true);
        let server = Arc::new(Self {
            id: launch.spec.id.clone(),
            root: launch.root.clone(),
            origin: launch.spec.origin,
            command: describe,
            pid,
            started: Instant::now(),
            spec: launch.spec.clone(),
            connection: OnceLock::new(),
            negotiated: OnceLock::new(),
            documents: Arc::new(AsyncMutex::new(Documents::default())),
            diagnostics: Mutex::new(Diagnostics::default()),
            diagnostics_changed,
            activity: Mutex::new(Activity::default()),
            readiness,
            lease_gate: Arc::new(AsyncMutex::new(())),
            lease: Mutex::new(None),
            events,
            watcher: launch.watcher.clone(),
            shutdown: AtomicBool::new(false),
        });
        let weak: Weak<Self> = Arc::downgrade(&server);
        let peer: Weak<dyn Peer> = weak;
        let connection = Connection::spawn(process, peer)
            .map_err(|error| StartError::Spawn(error.to_string()))?;
        let _ = server.connection.set(connection);
        match server.initialize().await {
            Ok(()) => Ok(server),
            Err(error) => {
                server.connection().kill_now();
                Err(error)
            }
        }
    }

    fn connection(&self) -> &Arc<Connection> {
        self.connection.get().expect("connection is set at start")
    }

    fn negotiated(&self) -> &Negotiated {
        self.negotiated.get().expect("negotiated at start")
    }

    pub fn encoding(&self) -> Encoding {
        self.negotiated().encoding
    }

    pub fn capabilities(&self) -> &Value {
        &self.negotiated().capabilities
    }

    pub fn server_name(&self) -> Option<&str> {
        self.negotiated().name.as_deref()
    }

    pub fn is_alive(&self) -> bool {
        !self.connection().is_closed() && !self.shutdown.load(Ordering::Acquire)
    }

    pub fn supports(&self, provider: &str) -> bool {
        match self.capabilities().get(provider) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(_) => true,
        }
    }

    pub fn language_id(&self, path: &Path) -> String {
        language_id(&self.spec, path)
    }

    pub fn matches(&self, path: &Path) -> bool {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let extension = path
            .extension()
            .map(|extension| format!(".{}", extension.to_string_lossy().to_ascii_lowercase()));
        self.spec.file_names.contains(&name)
            || extension.is_some_and(|extension| self.spec.extensions.contains(&extension))
    }

    fn client_capabilities() -> Value {
        let symbol_kinds: Vec<u32> = (1..=26).collect();
        json!({
            "general": { "positionEncodings": ["utf-8", "utf-16", "utf-32"] },
            "workspace": {
                "applyEdit": true,
                "workspaceEdit": {
                    "documentChanges": true,
                    "resourceOperations": ["create", "rename", "delete"],
                    "failureHandling": "abort"
                },
                "didChangeWatchedFiles": { "dynamicRegistration": true },
                "symbol": { "symbolKind": { "valueSet": symbol_kinds } },
                "executeCommand": { "dynamicRegistration": false },
                "workspaceFolders": true,
                "configuration": true
            },
            "textDocument": {
                "synchronization": { "dynamicRegistration": false, "didSave": false },
                "publishDiagnostics": {
                    "relatedInformation": true,
                    "versionSupport": true,
                    "codeDescriptionSupport": true,
                    "dataSupport": true
                },
                "diagnostic": { "dynamicRegistration": false, "relatedDocumentSupport": false },
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "definition": { "linkSupport": true },
                "declaration": { "linkSupport": true },
                "typeDefinition": { "linkSupport": true },
                "implementation": { "linkSupport": true },
                "references": {},
                "documentSymbol": {
                    "hierarchicalDocumentSymbolSupport": true,
                    "symbolKind": { "valueSet": symbol_kinds }
                },
                "callHierarchy": {},
                "rename": { "prepareSupport": true },
                "codeAction": {
                    "isPreferredSupport": true,
                    "disabledSupport": true,
                    "dataSupport": true,
                    "resolveSupport": { "properties": ["edit"] },
                    "codeActionLiteralSupport": {
                        "codeActionKind": { "valueSet": [
                            "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                            "refactor.rewrite", "source", "source.organizeImports", "source.fixAll"
                        ] }
                    }
                }
            },
            "window": { "workDoneProgress": true, "showMessage": {}, "showDocument": { "support": false } },
            "experimental": { "serverStatusNotification": true }
        })
    }

    async fn initialize(self: &Arc<Self>) -> Result<(), StartError> {
        let root_uri = path_to_uri(&self.root, cfg!(windows)).ok_or_else(|| {
            StartError::Initialize("workspace root is not an absolute path".into())
        })?;
        let name = self
            .root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workspace".into());
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "ycoding", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root_uri,
            "rootPath": self.root.to_string_lossy(),
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": Self::client_capabilities(),
            "trace": "off"
        });
        if !self.spec.initialization.is_null() {
            params["initializationOptions"] = self.spec.initialization.clone();
        }
        let result = self
            .connection()
            .request(
                "initialize",
                params,
                INITIALIZE_TIMEOUT,
                &Cancellation::default(),
            )
            .await
            .map_err(|error| {
                let stderr = self.connection().stderr_tail();
                StartError::Initialize(if stderr.is_empty() {
                    error.to_string()
                } else {
                    format!("{error}; stderr: {}", clip(&stderr, 400))
                })
            })?;
        let capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);
        let encoding = capabilities
            .get("positionEncoding")
            .and_then(Value::as_str)
            .and_then(Encoding::parse)
            .unwrap_or(Encoding::Utf16);
        let info = result.get("serverInfo");
        let label = info
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
            .map(|name| {
                match info
                    .and_then(|info| info.get("version"))
                    .and_then(Value::as_str)
                {
                    Some(version) => format!("{name} {version}"),
                    None => name.to_owned(),
                }
            });
        let _ = self.negotiated.set(Negotiated {
            capabilities,
            encoding,
            name: label,
        });
        self.connection()
            .notify("initialized", json!({}))
            .await
            .map_err(|error| StartError::Initialize(error.to_string()))?;
        Ok(())
    }

    pub async fn shutdown(&self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        lock(&self.activity).watching.take();
        let connection = self.connection().clone();
        connection.shutdown(SHUTDOWN_GRACE).await;
    }

    fn changed(&self) {
        (self.events)(Event::Changed);
    }

    pub fn ready(&self) -> bool {
        *self.readiness.borrow()
    }

    pub async fn wait_ready(&self, timeout: Duration, cancel: &Cancellation) {
        let mut receiver = self.readiness.subscribe();
        futures_util::select! {
            _ = receiver.wait_for(|ready| *ready).fuse() => {}
            _ = exec::sleep(timeout).fuse() => {}
            _ = cancel.cancelled().fuse() => {}
        }
    }

    fn refresh_readiness(&self, activity: &Activity) {
        let ready = activity.progress.is_empty() && activity.quiescent != Some(false);
        let _ = self.readiness.send_replace(ready);
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        cancel: &Cancellation,
    ) -> Result<Value, RpcError> {
        self.connection()
            .request(method, params, REQUEST_TIMEOUT, cancel)
            .await
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        self.connection().notify(method, params).await
    }

    pub async fn begin(self: &Arc<Self>, path: &Path) -> Result<Turn, DocumentError> {
        let guard = self.documents.lock_arc().await;
        let mut turn = Turn {
            server: self.clone(),
            guard,
            uri: String::new(),
            text: Arc::from(""),
            version: 0,
            marker: 0,
        };
        turn.synchronize(path).await?;
        Ok(turn)
    }

    pub async fn close_document(&self, path: &Path) {
        let mut documents = self.documents.lock().await;
        if let Some(document) = documents.open.remove(path) {
            documents.bytes = documents.bytes.saturating_sub(document.text.len());
            let _ = self
                .notify(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": document.uri } }),
                )
                .await;
        }
    }

    pub async fn open_documents(&self) -> usize {
        self.documents.lock().await.open.len()
    }

    pub fn diagnostic_marker(&self) -> u64 {
        lock(&self.diagnostics).generation
    }

    pub fn diagnostics_for(&self, path: &Path) -> Option<Arc<Vec<Value>>> {
        let uri = path_to_uri(path, cfg!(windows))?;
        lock(&self.diagnostics)
            .files
            .get(&uri)
            .map(|published| published.items.clone())
    }

    pub fn changed_since(&self, marker: u64) -> Vec<(PathBuf, Arc<Vec<Value>>)> {
        let diagnostics = lock(&self.diagnostics);
        diagnostics
            .files
            .iter()
            .filter(|(_, published)| published.generation > marker && !published.items.is_empty())
            .filter_map(|(uri, published)| {
                Some((uri_to_path(uri, cfg!(windows))?, published.items.clone()))
            })
            .collect()
    }

    pub fn all_diagnostics(&self) -> Vec<(PathBuf, Arc<Vec<Value>>)> {
        let diagnostics = lock(&self.diagnostics);
        let mut files: Vec<_> = diagnostics
            .files
            .iter()
            .filter(|(_, published)| !published.items.is_empty())
            .filter_map(|(uri, published)| {
                Some((uri_to_path(uri, cfg!(windows))?, published.items.clone()))
            })
            .collect();
        files.sort_by(|left, right| left.0.cmp(&right.0));
        files
    }

    fn record_diagnostics(&self, uri: String, version: Option<i64>, items: Vec<Value>) {
        let mut diagnostics = lock(&self.diagnostics);
        diagnostics.generation += 1;
        let generation = diagnostics.generation;
        let mut items = items;
        items.truncate(MAX_DIAGNOSTICS_PER_FILE);
        diagnostics.files.insert(
            uri,
            Published {
                items: Arc::new(items),
                version,
                generation,
            },
        );
        if diagnostics.files.len() > MAX_DIAGNOSTIC_FILES {
            let oldest = diagnostics
                .files
                .iter()
                .min_by_key(|(_, published)| published.generation)
                .map(|(uri, _)| uri.clone());
            if let Some(oldest) = oldest {
                diagnostics.files.remove(&oldest);
            }
        }
        drop(diagnostics);
        let _ = self.diagnostics_changed.send_replace(generation);
        self.changed();
    }

    pub fn pulls_diagnostics(&self) -> bool {
        self.supports("diagnosticProvider")
    }

    pub async fn pull_diagnostics(&self, uri: &str, cancel: &Cancellation) -> Result<(), RpcError> {
        let result = self
            .request(
                "textDocument/diagnostic",
                json!({ "textDocument": { "uri": uri } }),
                cancel,
            )
            .await?;
        if result.get("kind").and_then(Value::as_str) == Some("full") {
            let items = result
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            self.record_diagnostics(uri.to_owned(), None, items);
        }
        Ok(())
    }

    pub async fn wait_for_diagnostics(
        &self,
        uri: &str,
        marker: u64,
        version: i64,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> bool {
        let receiver = self.diagnostics_changed.subscribe();
        let deadline = Instant::now() + timeout;
        let fresh = |this: &Self| {
            lock(&this.diagnostics)
                .files
                .get(uri)
                .is_some_and(|published| {
                    published.generation > marker && published.version.is_none_or(|v| v >= version)
                })
        };
        let arrived = futures_util::select! {
            _ = async {
                loop {
                    if fresh(self) {
                        return;
                    }
                    if receiver.changed().await.is_err() {
                        return;
                    }
                }
            }.fuse() => fresh(self),
            _ = exec::sleep(timeout).fuse() => false,
            _ = cancel.cancelled().fuse() => false,
        };
        if !arrived {
            return false;
        }
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return true;
            }
            let quiet = DIAGNOSTIC_QUIET.min(remaining);
            let settled = futures_util::select! {
                changed = receiver.changed().fuse() => changed.is_err(),
                _ = exec::sleep(quiet).fuse() => true,
                _ = cancel.cancelled().fuse() => true,
            };
            if settled {
                return true;
            }
        }
    }

    pub async fn lease(self: &Arc<Self>, applier: Arc<dyn EditApplier>) -> Lease {
        let gate = self.lease_gate.lock_arc().await;
        *lock(&self.lease) = Some(applier);
        Lease {
            server: self.clone(),
            _gate: gate,
        }
    }

    pub fn activity_summary(&self) -> (Vec<String>, Option<String>) {
        let activity = lock(&self.activity);
        let mut busy: Vec<String> = activity.progress.values().cloned().collect();
        busy.sort();
        (busy, activity.health.clone())
    }

    pub fn diagnostic_counts(&self) -> [usize; 4] {
        let mut counts = [0usize; 4];
        for published in lock(&self.diagnostics).files.values() {
            for item in published.items.iter() {
                let index = item
                    .get("severity")
                    .and_then(Value::as_u64)
                    .map_or(0, |severity| (severity.clamp(1, 4) - 1) as usize);
                counts[index] += 1;
            }
        }
        counts
    }

    pub fn capability_names(&self) -> Vec<&'static str> {
        const NAMES: [(&str, &str); 13] = [
            ("definitionProvider", "definition"),
            ("declarationProvider", "declaration"),
            ("implementationProvider", "implementation"),
            ("typeDefinitionProvider", "type_definition"),
            ("referencesProvider", "references"),
            ("hoverProvider", "hover"),
            ("documentSymbolProvider", "document_symbols"),
            ("workspaceSymbolProvider", "workspace_symbols"),
            ("callHierarchyProvider", "call_hierarchy"),
            ("diagnosticProvider", "pull_diagnostics"),
            ("renameProvider", "rename"),
            ("codeActionProvider", "code_actions"),
            ("executeCommandProvider", "commands"),
        ];
        NAMES
            .iter()
            .filter(|(provider, _)| self.supports(provider))
            .map(|(_, name)| *name)
            .collect()
    }

    fn start_watching(self: &Arc<Self>) {
        let Some(service) = self.watcher.clone() else {
            return;
        };
        let mut activity = lock(&self.activity);
        if self.shutdown.load(Ordering::Acquire)
            || activity
                .watching
                .as_ref()
                .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let root = self.root.clone();
        activity.watching = Some(exec::spawn(async move {
            let Ok(Ok(mut subscription)) = exec::spawn_blocking(move || {
                service.subscribe(watcher::Input {
                    path: root,
                    kind: watcher::Kind::Directory,
                    ignore: ignore::patterns(),
                })
            })
            .await
            else {
                tracing::warn!(target: "lsp", "language server file watch unavailable");
                return;
            };
            while let Ok(update) = subscription.recv().await {
                let Some(server) = weak.upgrade() else { return };
                if server.shutdown.load(Ordering::Acquire) {
                    return;
                }
                server.file_changed(update).await;
            }
        }));
    }

    async fn file_changed(self: &Arc<Self>, update: watcher::Update) {
        let Some(uri) = path_to_uri(&update.path, cfg!(windows)) else {
            return;
        };
        let kind = match update.kind {
            watcher::UpdateKind::Create => 1,
            watcher::UpdateKind::Update => 2,
            watcher::UpdateKind::Delete => 3,
        };
        let _ = self
            .notify(
                "workspace/didChangeWatchedFiles",
                json!({ "changes": [{ "uri": uri, "type": kind }] }),
            )
            .await;
        let open = self.documents.lock().await.open.contains_key(&update.path);
        if !open {
            return;
        }
        if kind == 3 {
            self.close_document(&update.path).await;
        } else {
            let _ = self.begin(&update.path).await;
        }
    }

    async fn apply_edit(&self, params: Option<Value>) -> Value {
        let refuse = |reason: &str| json!({ "applied": false, "failureReason": reason });
        let applier = lock(&self.lease).clone();
        let Some(applier) = applier else {
            return refuse(
                "workspace edits are only accepted while an authorized tool call is running",
            );
        };
        let Some(edit_value) = params.as_ref().and_then(|params| params.get("edit")) else {
            return refuse("missing edit");
        };
        match edit::parse_workspace_edit(edit_value, cfg!(windows), EDIT_LIMITS) {
            Ok(operations) => match applier.apply(operations).await {
                Ok(()) => json!({ "applied": true }),
                Err(reason) => refuse(&clip(&reason, 300)),
            },
            Err(error) => refuse(&error.to_string()),
        }
    }

    fn configuration_items(&self, params: Option<Value>) -> Value {
        let items = params
            .as_ref()
            .and_then(|params| params.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Value::Array(
            items
                .iter()
                .map(|item| {
                    let section = item.get("section").and_then(Value::as_str).unwrap_or("");
                    section
                        .split('.')
                        .filter(|part| !part.is_empty())
                        .try_fold(&self.spec.initialization, |value, part| value.get(part))
                        .cloned()
                        .unwrap_or(Value::Null)
                })
                .collect(),
        )
    }

    fn register(self: &Arc<Self>, params: Option<Value>) {
        let registrations = params
            .as_ref()
            .and_then(|params| params.get("registrations"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let watches = registrations.iter().any(|registration| {
            registration.get("method").and_then(Value::as_str)
                == Some("workspace/didChangeWatchedFiles")
        });
        if watches {
            self.start_watching();
        }
    }

    fn progress(&self, params: Option<Value>) {
        let Some(params) = params else { return };
        let token = match params.get("token") {
            Some(Value::String(token)) => token.clone(),
            Some(Value::Number(token)) => token.to_string(),
            _ => return,
        };
        let value = params.get("value");
        let kind = value
            .and_then(|value| value.get("kind"))
            .and_then(Value::as_str);
        let mut activity = lock(&self.activity);
        match kind {
            Some("begin") => {
                let title = value
                    .and_then(|value| value.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("working");
                activity.progress.insert(token, clip(title, 120));
            }
            Some("end") => {
                activity.progress.remove(&token);
            }
            _ => return,
        }
        self.refresh_readiness(&activity);
        drop(activity);
        self.changed();
    }

    fn server_status(&self, params: Option<Value>) {
        let Some(params) = params else { return };
        let mut activity = lock(&self.activity);
        activity.quiescent = params.get("quiescent").and_then(Value::as_bool);
        activity.health = params
            .get("health")
            .and_then(Value::as_str)
            .map(|health| clip(health, 32));
        self.refresh_readiness(&activity);
        drop(activity);
        self.changed();
    }
}

impl Peer for Server {
    fn request(self: Arc<Self>, method: String, params: Option<Value>) -> PeerFuture {
        Box::pin(async move {
            let server = self;
            match method.as_str() {
                "workspace/configuration" => Ok(server.configuration_items(params)),
                "workspace/workspaceFolders" => {
                    let uri = path_to_uri(&server.root, cfg!(windows));
                    Ok(
                        json!([{ "uri": uri, "name": server.root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default() }]),
                    )
                }
                "client/registerCapability" => {
                    server.register(params);
                    Ok(Value::Null)
                }
                "client/unregisterCapability"
                | "window/workDoneProgress/create"
                | "window/showMessageRequest"
                | "workspace/diagnostic/refresh"
                | "workspace/codeLens/refresh"
                | "workspace/semanticTokens/refresh"
                | "workspace/inlayHint/refresh"
                | "workspace/inlineValue/refresh" => Ok(Value::Null),
                "window/showDocument" => Ok(json!({ "success": false })),
                "workspace/applyEdit" => Ok(server.apply_edit(params).await),
                _ => Err(method_not_found(&method)),
            }
        })
    }

    fn notification(&self, method: String, params: Option<Value>) {
        match method.as_str() {
            "textDocument/publishDiagnostics" => {
                let Some(params) = params else { return };
                let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                    return;
                };
                let items = params
                    .get("diagnostics")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let version = params.get("version").and_then(Value::as_i64);
                self.record_diagnostics(uri.to_owned(), version, items);
            }
            "$/progress" => self.progress(params),
            "experimental/serverStatus" => self.server_status(params),
            "window/logMessage" | "window/showMessage" => {
                if let Some(message) = params
                    .as_ref()
                    .and_then(|params| params.get("message"))
                    .and_then(Value::as_str)
                {
                    tracing::debug!(target: "lsp", server = %self.id, message = %clip(message, 300), "language server message");
                }
            }
            _ => {}
        }
    }

    fn closed(&self, closed: &Closed) {
        self.shutdown.store(true, Ordering::Release);
        lock(&self.activity).watching.take();
        let _ = self.readiness.send_replace(true);
        self.diagnostics_changed.send_modify(|_| {});
        (self.events)(Event::Closed(Arc::new(closed.clone())));
    }
}

pub struct Lease {
    server: Arc<Server>,
    _gate: MutexGuardArc<()>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        *lock(&self.server.lease) = None;
    }
}

pub struct Turn {
    server: Arc<Server>,
    guard: MutexGuardArc<Documents>,
    pub uri: String,
    pub text: Arc<str>,
    pub version: i32,
    pub marker: u64,
}

impl Turn {
    pub fn server(&self) -> &Arc<Server> {
        &self.server
    }

    async fn synchronize(&mut self, path: &Path) -> Result<(), DocumentError> {
        let bytes = exec::fs::read(path)
            .await
            .map_err(|error| DocumentError::Io(error.kind().to_string()))?;
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(DocumentError::TooLarge(bytes.len()));
        }
        let text = String::from_utf8(bytes).map_err(|_| DocumentError::NotText)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let uri = path_to_uri(path, cfg!(windows))
            .ok_or_else(|| DocumentError::Io("path is not absolute".into()))?;
        self.marker = self.server.diagnostic_marker();
        let documents = &mut *self.guard;
        documents.clock += 1;
        let clock = documents.clock;
        let sync_kind = match self.server.capabilities().get("textDocumentSync") {
            Some(Value::Number(kind)) => kind.as_u64().unwrap_or(1),
            Some(Value::Object(options)) => {
                options.get("change").and_then(Value::as_u64).unwrap_or(1)
            }
            _ => 1,
        };
        let existing = documents.open.get_mut(path);
        let version = match existing {
            Some(document) if &*document.text == text => {
                document.used = clock;
                self.text = document.text.clone();
                self.version = document.version;
                self.uri = uri;
                return Ok(());
            }
            Some(document) => {
                let next = document.version + 1;
                let shared: Arc<str> = Arc::from(text);
                let previous = document.text.len();
                document.version = next;
                document.text = shared.clone();
                document.used = clock;
                documents.bytes = documents.bytes - previous + shared.len();
                if sync_kind == 0 {
                    self.server
                        .notify(
                            "textDocument/didClose",
                            json!({ "textDocument": { "uri": uri } }),
                        )
                        .await?;
                    self.server
                        .notify(
                            "textDocument/didOpen",
                            json!({ "textDocument": {
                                "uri": uri, "languageId": self.server.language_id(path),
                                "version": next, "text": &*shared
                            } }),
                        )
                        .await?;
                } else {
                    self.server
                        .notify(
                            "textDocument/didChange",
                            json!({
                                "textDocument": { "uri": uri, "version": next },
                                "contentChanges": [{ "text": &*shared }]
                            }),
                        )
                        .await?;
                }
                self.text = shared;
                next
            }
            None => {
                let shared: Arc<str> = Arc::from(text);
                self.server
                    .notify(
                        "textDocument/didOpen",
                        json!({ "textDocument": {
                            "uri": uri, "languageId": self.server.language_id(path),
                            "version": 1, "text": &*shared
                        } }),
                    )
                    .await?;
                documents.bytes += shared.len();
                documents.open.insert(
                    path.to_path_buf(),
                    Document {
                        uri: uri.clone(),
                        version: 1,
                        text: shared.clone(),
                        used: clock,
                    },
                );
                self.text = shared;
                1
            }
        };
        self.version = version;
        self.uri = uri;
        self.evict(path).await;
        Ok(())
    }

    async fn evict(&mut self, keep: &Path) {
        while self.guard.open.len() > MAX_OPEN_DOCUMENTS || self.guard.bytes > MAX_OPEN_BYTES {
            let Some(oldest) = self
                .guard
                .open
                .iter()
                .filter(|(path, _)| path.as_path() != keep)
                .min_by_key(|(_, document)| document.used)
                .map(|(path, _)| path.clone())
            else {
                return;
            };
            if let Some(document) = self.guard.open.remove(&oldest) {
                self.guard.bytes = self.guard.bytes.saturating_sub(document.text.len());
                let _ = self
                    .server
                    .notify(
                        "textDocument/didClose",
                        json!({ "textDocument": { "uri": document.uri } }),
                    )
                    .await;
            }
        }
    }

    pub async fn send(&self, method: &str, params: Value) -> Result<PendingResponse, RpcError> {
        self.server.connection().send_request(method, params).await
    }
}
