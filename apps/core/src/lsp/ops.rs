use super::{
    client::RpcError,
    position::to_lsp_position,
    render::Source,
    server::{DocumentError, Server},
    uri::uri_to_path,
};
use crate::{exec, tools::code_mode::Cancellation};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const READY_WAIT: Duration = Duration::from_secs(30);
const RETRY_WAIT: Duration = Duration::from_secs(10);
const ATTEMPTS: usize = 3;
const MAX_SOURCE_FILES: usize = 200;
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub enum OpError {
    Unsupported(&'static str),
    Position,
    Document(String),
    Rpc(RpcError),
    Rejected(crate::tools::registry::Failure),
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "the language server does not support {what}"),
            Self::Position => f.write_str("the position is outside the document"),
            Self::Document(reason) => f.write_str(reason),
            Self::Rpc(error) => error.fmt(f),
            Self::Rejected(failure) => write!(f, "{failure:?}"),
        }
    }
}

impl From<DocumentError> for OpError {
    fn from(error: DocumentError) -> Self {
        match error {
            DocumentError::Rpc(error) => Self::Rpc(error),
            other => Self::Document(other.to_string()),
        }
    }
}

impl From<RpcError> for OpError {
    fn from(error: RpcError) -> Self {
        Self::Rpc(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigate {
    Definition,
    Declaration,
    Implementation,
    TypeDefinition,
}

impl Navigate {
    fn method(self) -> &'static str {
        match self {
            Self::Definition => "textDocument/definition",
            Self::Declaration => "textDocument/declaration",
            Self::Implementation => "textDocument/implementation",
            Self::TypeDefinition => "textDocument/typeDefinition",
        }
    }

    pub fn provider(self) -> &'static str {
        match self {
            Self::Definition => "definitionProvider",
            Self::Declaration => "declarationProvider",
            Self::Implementation => "implementationProvider",
            Self::TypeDefinition => "typeDefinitionProvider",
        }
    }
}

#[derive(Debug)]
pub struct Answer {
    pub result: Value,
    pub text: Arc<str>,
}

async fn with_retry<T, F, Fut>(
    server: &Arc<Server>,
    cancel: &Cancellation,
    mut attempt: F,
) -> Result<T, OpError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, OpError>>,
{
    server.wait_ready(READY_WAIT, cancel).await;
    let mut last = None;
    for _ in 0..ATTEMPTS {
        match attempt().await {
            Err(OpError::Rpc(error)) if error.is_retryable() => {
                server.wait_ready(RETRY_WAIT, cancel).await;
                last = Some(OpError::Rpc(error));
            }
            other => return other,
        }
    }
    Err(last.unwrap_or(OpError::Document("request was retried too often".into())))
}

pub async fn at_position(
    server: &Arc<Server>,
    path: &Path,
    position: Position,
    method: &str,
    extra: Value,
    cancel: &Cancellation,
) -> Result<Answer, OpError> {
    with_retry(server, cancel, || async {
        let turn = server.begin(path).await?;
        let (line, character) = to_lsp_position(
            &turn.text,
            position.line.saturating_sub(1),
            position.column.saturating_sub(1),
            server.encoding(),
        )
        .ok_or(OpError::Position)?;
        let mut params = json!({
            "textDocument": { "uri": turn.uri },
            "position": { "line": line, "character": character }
        });
        if let (Some(target), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            target.extend(extra.clone());
        }
        let text = turn.text.clone();
        let pending = turn.send(method, params).await?;
        drop(turn);
        let result = pending.wait(super::server::REQUEST_TIMEOUT, cancel).await?;
        Ok(Answer { result, text })
    })
    .await
}

pub async fn navigate(
    server: &Arc<Server>,
    kind: Navigate,
    path: &Path,
    position: Position,
    cancel: &Cancellation,
) -> Result<Answer, OpError> {
    if !server.supports(kind.provider()) {
        return Err(OpError::Unsupported(kind.provider()));
    }
    at_position(server, path, position, kind.method(), json!({}), cancel).await
}

pub async fn references(
    server: &Arc<Server>,
    path: &Path,
    position: Position,
    include_declaration: bool,
    cancel: &Cancellation,
) -> Result<Answer, OpError> {
    if !server.supports("referencesProvider") {
        return Err(OpError::Unsupported("references"));
    }
    at_position(
        server,
        path,
        position,
        "textDocument/references",
        json!({ "context": { "includeDeclaration": include_declaration } }),
        cancel,
    )
    .await
}

pub async fn hover(
    server: &Arc<Server>,
    path: &Path,
    position: Position,
    cancel: &Cancellation,
) -> Result<Answer, OpError> {
    if !server.supports("hoverProvider") {
        return Err(OpError::Unsupported("hover"));
    }
    at_position(
        server,
        path,
        position,
        "textDocument/hover",
        json!({}),
        cancel,
    )
    .await
}

pub async fn document_symbols(
    server: &Arc<Server>,
    path: &Path,
    cancel: &Cancellation,
) -> Result<Answer, OpError> {
    if !server.supports("documentSymbolProvider") {
        return Err(OpError::Unsupported("document symbols"));
    }
    with_retry(server, cancel, || async {
        let turn = server.begin(path).await?;
        let text = turn.text.clone();
        let pending = turn
            .send(
                "textDocument/documentSymbol",
                json!({ "textDocument": { "uri": turn.uri } }),
            )
            .await?;
        drop(turn);
        let result = pending.wait(super::server::REQUEST_TIMEOUT, cancel).await?;
        Ok(Answer { result, text })
    })
    .await
}

pub async fn workspace_symbols(
    server: &Arc<Server>,
    query: &str,
    cancel: &Cancellation,
) -> Result<Value, OpError> {
    if !server.supports("workspaceSymbolProvider") {
        return Err(OpError::Unsupported("workspace symbols"));
    }
    with_retry(server, cancel, || async {
        Ok(server
            .request("workspace/symbol", json!({ "query": query }), cancel)
            .await?)
    })
    .await
}

pub async fn call_hierarchy(
    server: &Arc<Server>,
    path: &Path,
    position: Position,
    outgoing: bool,
    cancel: &Cancellation,
) -> Result<Value, OpError> {
    if !server.supports("callHierarchyProvider") {
        return Err(OpError::Unsupported("call hierarchy"));
    }
    let prepared = at_position(
        server,
        path,
        position,
        "textDocument/prepareCallHierarchy",
        json!({}),
        cancel,
    )
    .await?;
    let Some(item) = prepared
        .result
        .as_array()
        .and_then(|items| items.first())
        .cloned()
    else {
        return Ok(Value::Array(Vec::new()));
    };
    let method = if outgoing {
        "callHierarchy/outgoingCalls"
    } else {
        "callHierarchy/incomingCalls"
    };
    Ok(server
        .request(method, json!({ "item": item }), cancel)
        .await?)
}

pub async fn prepare_rename(
    server: &Arc<Server>,
    path: &Path,
    position: Position,
    cancel: &Cancellation,
) -> Result<Option<Value>, OpError> {
    let provider = server.capabilities().get("renameProvider");
    let prepares = provider
        .and_then(|provider| provider.get("prepareProvider"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !prepares {
        return Ok(None);
    }
    match at_position(
        server,
        path,
        position,
        "textDocument/prepareRename",
        json!({}),
        cancel,
    )
    .await
    {
        Ok(answer) if answer.result.is_null() => Err(OpError::Document(
            "nothing renameable at this position".into(),
        )),
        Ok(answer) => Ok(Some(answer.result)),
        Err(OpError::Rpc(RpcError::Server { message, .. })) => Err(OpError::Document(message)),
        Err(error) => Err(error),
    }
}

pub async fn rename(
    server: &Arc<Server>,
    path: &Path,
    position: Position,
    new_name: &str,
    cancel: &Cancellation,
) -> Result<Value, OpError> {
    if !server.supports("renameProvider") {
        return Err(OpError::Unsupported("rename"));
    }
    let answer = at_position(
        server,
        path,
        position,
        "textDocument/rename",
        json!({ "newName": new_name }),
        cancel,
    )
    .await?;
    Ok(answer.result)
}

pub async fn code_actions(
    server: &Arc<Server>,
    path: &Path,
    start: Position,
    end: Position,
    only: &[String],
    cancel: &Cancellation,
) -> Result<Value, OpError> {
    if !server.supports("codeActionProvider") {
        return Err(OpError::Unsupported("code actions"));
    }
    with_retry(server, cancel, || async {
        let turn = server.begin(path).await?;
        let encoding = server.encoding();
        let convert = |position: Position| {
            to_lsp_position(
                &turn.text,
                position.line.saturating_sub(1),
                position.column.saturating_sub(1),
                encoding,
            )
            .ok_or(OpError::Position)
        };
        let (start_line, start_character) = convert(start)?;
        let (end_line, end_character) = convert(end)?;
        let overlapping: Vec<Value> = server
            .diagnostics_for(path)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| diagnostic_overlaps(item, start_line, end_line))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut context = json!({ "diagnostics": overlapping });
        if !only.is_empty() {
            context["only"] = json!(only);
        }
        let pending = turn
            .send(
                "textDocument/codeAction",
                json!({
                    "textDocument": { "uri": turn.uri },
                    "range": {
                        "start": { "line": start_line, "character": start_character },
                        "end": { "line": end_line, "character": end_character }
                    },
                    "context": context
                }),
            )
            .await?;
        drop(turn);
        Ok(pending.wait(super::server::REQUEST_TIMEOUT, cancel).await?)
    })
    .await
}

fn diagnostic_overlaps(item: &Value, start_line: u32, end_line: u32) -> bool {
    let line = |side: &str| {
        item.get("range")
            .and_then(|range| range.get(side))
            .and_then(|position| position.get("line"))
            .and_then(Value::as_u64)
    };
    match (line("start"), line("end")) {
        (Some(first), Some(last)) => first <= u64::from(end_line) && last >= u64::from(start_line),
        _ => false,
    }
}

pub async fn resolve_code_action(
    server: &Arc<Server>,
    action: &Value,
    cancel: &Cancellation,
) -> Result<Value, OpError> {
    let resolves = server
        .capabilities()
        .get("codeActionProvider")
        .and_then(|provider| provider.get("resolveProvider"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if action.get("edit").is_some() || action.get("command").is_none() && !resolves {
        return Ok(action.clone());
    }
    if !resolves {
        return Ok(action.clone());
    }
    Ok(server
        .request("codeAction/resolve", action.clone(), cancel)
        .await?)
}

pub async fn execute_command(
    server: &Arc<Server>,
    command: &Value,
    cancel: &Cancellation,
) -> Result<Value, OpError> {
    let name = command
        .get("command")
        .and_then(Value::as_str)
        .ok_or_else(|| OpError::Document("code action command has no name".into()))?;
    let known = server
        .capabilities()
        .get("executeCommandProvider")
        .and_then(|provider| provider.get("commands"))
        .and_then(Value::as_array)
        .is_some_and(|commands| {
            commands
                .iter()
                .any(|candidate| candidate.as_str() == Some(name))
        });
    if !known {
        return Err(OpError::Document(format!(
            "the server does not advertise command `{name}`"
        )));
    }
    Ok(server
        .request(
            "workspace/executeCommand",
            json!({ "command": name, "arguments": command.get("arguments").cloned().unwrap_or(Value::Null) }),
            cancel,
        )
        .await?)
}

pub struct Diagnosed {
    pub files: Vec<(PathBuf, Arc<Vec<Value>>)>,
    pub settled: bool,
}

pub async fn diagnostics(
    server: &Arc<Server>,
    path: Option<&Path>,
    wait: Duration,
    cancel: &Cancellation,
) -> Result<Diagnosed, OpError> {
    let Some(path) = path else {
        return Ok(Diagnosed {
            files: server.all_diagnostics(),
            settled: true,
        });
    };
    let turn = server.begin(path).await?;
    let (uri, marker, version) = (turn.uri.clone(), turn.marker, i64::from(turn.version));
    drop(turn);
    let settled = if server.pulls_diagnostics() {
        server.pull_diagnostics(&uri, cancel).await?;
        true
    } else {
        server
            .wait_for_diagnostics(&uri, marker, version, wait, cancel)
            .await
    };
    let items = server.diagnostics_for(path).unwrap_or_default();
    Ok(Diagnosed {
        files: vec![(path.to_path_buf(), items)],
        settled,
    })
}

pub struct FileSource {
    root: PathBuf,
    texts: HashMap<PathBuf, Arc<str>>,
}

impl FileSource {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            texts: HashMap::new(),
        }
    }

    pub fn insert(&mut self, path: PathBuf, text: Arc<str>) {
        self.texts.insert(path, text);
    }

    pub async fn preload(&mut self, result: &Value, windows: bool) {
        let mut paths = Vec::new();
        collect_paths(result, windows, &mut paths);
        paths.sort();
        paths.dedup();
        for path in paths.into_iter().take(MAX_SOURCE_FILES) {
            if self.texts.contains_key(&path) {
                continue;
            }
            let Ok(bytes) = exec::fs::read(&path).await else {
                continue;
            };
            if bytes.len() > MAX_SOURCE_BYTES {
                continue;
            }
            if let Ok(text) = String::from_utf8(bytes) {
                self.texts.insert(path, Arc::from(text));
            }
        }
    }
}

fn collect_paths(value: &Value, windows: bool, out: &mut Vec<PathBuf>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                if matches!(key.as_str(), "uri" | "targetUri")
                    && let Some(path) = value.as_str().and_then(|uri| uri_to_path(uri, windows))
                {
                    out.push(path);
                } else {
                    collect_paths(value, windows, out);
                }
            }
        }
        Value::Array(items) => items
            .iter()
            .for_each(|item| collect_paths(item, windows, out)),
        _ => {}
    }
}

impl Source for FileSource {
    fn line(&self, path: &Path, line: u32) -> Option<String> {
        super::position::line_text(self.texts.get(path)?, line).map(str::to_owned)
    }

    fn display(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }
}
