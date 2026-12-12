use super::{
    filesystem::{Paths, path_text},
    native::definition,
};
use crate::{
    exec,
    lsp::{
        catalog::{Catalog, Origin},
        edit::{self, Operation},
        ops::{self, FileSource, Navigate, OpError, Position},
        position::Encoding,
        render::{self, Options, Rendered},
        server::{EditApplier, EditFuture, Server},
        service::{Candidate, Scope, Service},
    },
    platform::filesystem::mutation,
    resources::config::Configuration,
    session::autonomy::ExecutionMode,
    tools::{
        context::{Context, policy::LeafPolicy},
        registry::{ExternalSupport, Failure, Tool, ToolFuture},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{
    JsonValue, ObjectEncoder,
    llm::{ToolContent, ToolTextContent},
    parse_json, session,
};

const START_TIMEOUT: Duration = Duration::from_secs(30);
const DIAGNOSTICS_WAIT: Duration = Duration::from_secs(10);
const FEEDBACK_START: Duration = Duration::from_secs(5);
const FEEDBACK_WAIT: Duration = Duration::from_secs(3);
const FEEDBACK_BUDGET: Duration = Duration::from_secs(8);
const FEEDBACK_FILES: usize = 5;
const FEEDBACK_ITEMS: usize = 8;
const FEEDBACK_OTHER_FILES: usize = 3;
const REPORTED_LIMIT: usize = 512;
const DEFAULT_LIMIT: usize = 50;
const EDIT_LIMITS: edit::Limits = edit::Limits {
    max_operations: 500,
    max_edits: 20_000,
};

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Definition,
    Declaration,
    Implementation,
    TypeDefinition,
    References,
    Hover,
    DocumentSymbols,
    WorkspaceSymbols,
    IncomingCalls,
    OutgoingCalls,
    Diagnostics,
    Rename,
    CodeActions,
    Status,
    Restart,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::Declaration => "declaration",
            Self::Implementation => "implementation",
            Self::TypeDefinition => "type_definition",
            Self::References => "references",
            Self::Hover => "hover",
            Self::DocumentSymbols => "document_symbols",
            Self::WorkspaceSymbols => "workspace_symbols",
            Self::IncomingCalls => "incoming_calls",
            Self::OutgoingCalls => "outgoing_calls",
            Self::Diagnostics => "diagnostics",
            Self::Rename => "rename",
            Self::CodeActions => "code_actions",
            Self::Status => "status",
            Self::Restart => "restart",
        }
    }

    fn needs_position(self) -> bool {
        matches!(
            self,
            Self::Definition
                | Self::Declaration
                | Self::Implementation
                | Self::TypeDefinition
                | Self::References
                | Self::Hover
                | Self::IncomingCalls
                | Self::OutgoingCalls
                | Self::Rename
                | Self::CodeActions
        )
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Input {
    action: Action,
    path: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
    end_line: Option<u32>,
    end_column: Option<u32>,
    query: Option<String>,
    new_name: Option<String>,
    include_declaration: Option<bool>,
    kinds: Option<Vec<String>>,
    apply: Option<String>,
    dry_run: Option<bool>,
    limit: Option<usize>,
}

fn decode(input: &JsonValue) -> Result<Input, Failure> {
    let value: Value = serde_json::from_str(&ycoding_schema::stringify_json(input))
        .map_err(|error| Failure::message(format!("Invalid tool input: {error}")))?;
    serde_json::from_value(value)
        .map_err(|error| Failure::message(format!("Invalid tool input: {error}")))
}

fn encode(value: &Value) -> JsonValue {
    parse_json(&value.to_string()).unwrap_or_else(|_| ObjectEncoder::new().finish())
}

fn reply(value: Value, text: String) -> ToolOutput {
    ToolOutput {
        structured: encode(&value),
        content: vec![ToolContent::Text(ToolTextContent { text: text.into() })],
    }
}

fn unavailable(action: Action, path: Option<&str>, notes: &[String]) -> ToolOutput {
    let subject = path.map_or_else(String::new, |path| format!(" for {path}"));
    let detail = if notes.is_empty() {
        "no language server is configured for this file type".to_owned()
    } else {
        notes.join("\n")
    };
    reply(
        json!({ "action": action.name(), "available": false, "path": path }),
        format!(
            "No language server could answer{subject}.\n{detail}\nUse grep, glob and read instead."
        ),
    )
}

pub struct Hub {
    pub service: Arc<Service>,
    pub catalog: Arc<Catalog>,
    pub configuration: Arc<Configuration>,
    pub paths: Arc<Paths>,
    pub files: Arc<mutation::Service>,
    pub policy: Arc<LeafPolicy>,
    pub execution: Arc<dyn Fn(&session::Id) -> ExecutionMode + Send + Sync>,
    pub notify: Arc<dyn Fn() + Send + Sync>,
    pub reported: Mutex<HashMap<(String, PathBuf), HashMap<String, usize>>>,
}

pub struct Lsp {
    pub hub: Arc<Hub>,
}

impl Tool for Lsp {
    fn definition(&self, name: &str) -> ToolDefinition {
        definition(name, include_str!("lsp.tool.json"))
    }
    fn permission(&self) -> Option<&str> {
        Some("lsp")
    }
    fn external_support(&self) -> ExternalSupport {
        ExternalSupport::Session
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move { self.hub.clone().run(decode(&input)?, context).await })
    }
}

struct Resolved {
    canonical: PathBuf,
    display: String,
}

struct Job {
    hub: Arc<Hub>,
    context: Context,
    encoding: Encoding,
}

impl EditApplier for Job {
    fn apply(&self, operations: Vec<Operation>) -> EditFuture<'_> {
        Box::pin(async move {
            self.hub
                .apply(&self.context, operations, self.encoding, false)
                .await
                .map(|_| ())
                .map_err(|failure| match failure {
                    Failure::Tool { message, .. } => message,
                    Failure::Cancelled => "cancelled".to_owned(),
                    Failure::Defect(message) => message,
                })
        })
    }
}

#[derive(Debug)]
struct Change {
    file: String,
    operation: &'static str,
    edits: usize,
}

enum Step {
    Write {
        target: mutation::Target,
        expected: Vec<u8>,
        bytes: Vec<u8>,
    },
    Create {
        target: mutation::Target,
        overwrite: bool,
        ignore: bool,
    },
    Rename {
        from: mutation::Target,
        to: mutation::Target,
        overwrite: bool,
        ignore: bool,
    },
    Delete {
        target: mutation::Target,
        ignore: bool,
    },
}

fn options(encoding: Encoding, limit: usize) -> Options {
    Options {
        encoding,
        limit,
        windows: cfg!(windows),
    }
}

impl Hub {
    fn scope(&self, context: &Context) -> Result<Scope, Failure> {
        let restrictions = self
            .policy
            .permissions
            .sandbox_restrictions(&context.session_id, Some(&context.agent))
            .map_err(|error| {
                Failure::message(format!("Unable to resolve sandbox authority: {error:?}"))
            })?;
        Ok(Scope {
            location: self.paths.directory.clone(),
            catalog: self.catalog.clone(),
            configuration: self.configuration.clone(),
            execution: (self.execution)(&context.session_id),
            restrictions,
            notify: self.notify.clone(),
        })
    }

    async fn resolve(
        &self,
        context: &Context,
        path: &str,
        display_only: bool,
    ) -> Result<Resolved, Failure> {
        let paths = self.paths.clone();
        let input = path.to_owned();
        let target = exec::spawn_blocking(move || paths.resolve(&input, false))
            .await
            .map_err(|_| Failure::message(format!("Unable to resolve {path}")))?
            .map_err(|_| Failure::message(format!("Unable to resolve {path}")))?;
        let canonical = target.mutation.canonical.clone();
        let display = target.mutation.resource.clone();
        if !display_only {
            target.authorize_external(&self.policy, context).await?;
            for action in ["lsp", "read"] {
                self.policy
                    .assert(
                        context,
                        action,
                        vec![display.clone().into()],
                        vec!["*".into()],
                        None,
                    )
                    .await
                    .map_err(|error| match error {
                        Failure::Cancelled | Failure::Defect(_) => error,
                        _ => {
                            Failure::message(format!("Permission denied for {action} on {display}"))
                        }
                    })?;
            }
        }
        Ok(Resolved { canonical, display })
    }

    async fn servers_for(
        &self,
        context: &Context,
        scope: &Scope,
        file: &Path,
        start: Duration,
    ) -> Result<(Vec<Arc<Server>>, Vec<String>), Failure> {
        let plan = self.service.plan(scope, file);
        let mut notes: Vec<String> = plan
            .missing
            .iter()
            .map(|(id, reason)| format!("{id}: {reason}"))
            .collect();
        let mut servers = Vec::new();
        for candidate in plan.candidates {
            if !self.authorize_server(context, &candidate).await? {
                notes.push(format!(
                    "{}: starting this language server was not authorized",
                    candidate.id()
                ));
                continue;
            }
            match self.service.acquire(scope, &candidate, start).await {
                Ok(server) => servers.push(server),
                Err(error) => notes.push(format!("{}: {error}", candidate.id())),
            }
        }
        Ok((servers, notes))
    }

    async fn authorize_server(
        &self,
        context: &Context,
        candidate: &Candidate,
    ) -> Result<bool, Failure> {
        let origin = match candidate.origin() {
            Origin::Builtin => "builtin",
            Origin::Global => "global",
            Origin::Project => "project",
        };
        let resource = format!("{origin}:{}", candidate.command_line);
        let metadata = match ObjectEncoder::new()
            .field("server", candidate.id())
            .field("origin", origin)
            .field("root", path_text(&candidate.root).as_str())
            .finish()
        {
            JsonValue::Object(object) => Some(object),
            _ => None,
        };
        Ok(self
            .policy
            .assert_with(
                context,
                "lsp_server",
                vec![resource.clone().into()],
                vec![resource.into()],
                metadata,
            )
            .await?
            .is_ok())
    }

    async fn run(self: Arc<Self>, input: Input, context: Context) -> Result<ToolOutput, Failure> {
        let action = input.action;
        if context.cancellation.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        let scope = self.scope(&context)?;
        if scope.catalog.servers.is_empty() && !matches!(action, Action::Status | Action::Restart) {
            return Ok(unavailable(
                action,
                input.path.as_deref(),
                &["language servers are disabled by the `lsp` configuration".to_owned()],
            ));
        }
        match action {
            Action::Status => self.status(&context, &scope).await,
            Action::Restart => {
                self.policy
                    .assert(&context, "lsp", vec!["*".into()], vec!["*".into()], None)
                    .await?;
                self.service.reset(&scope.location).await;
                Ok(reply(
                    json!({ "action": "restart", "available": true }),
                    "Language servers for this Location were discarded; the next lsp call starts them again.".into(),
                ))
            }
            Action::WorkspaceSymbols => self.workspace_symbols(&input, &context, &scope).await,
            _ => self.document_action(&input, &context, &scope).await,
        }
    }

    async fn status(&self, context: &Context, scope: &Scope) -> Result<ToolOutput, Failure> {
        self.policy
            .assert(context, "lsp", vec!["*".into()], vec!["*".into()], None)
            .await?;
        let statuses = self.service.status(Some(&scope.location)).await;
        let rows: Vec<Value> = statuses
            .iter()
            .map(|status| {
                json!({
                    "id": status.id,
                    "root": path_text(&status.root),
                    "origin": format!("{:?}", status.origin).to_lowercase(),
                    "state": status.state,
                    "command": status.command,
                    "detail": status.detail,
                    "pid": status.pid,
                    "server": status.server,
                    "uptimeSeconds": status.uptime_secs,
                    "openDocuments": status.open_documents,
                    "diagnostics": {
                        "errors": status.diagnostics[0], "warnings": status.diagnostics[1],
                        "info": status.diagnostics[2], "hints": status.diagnostics[3]
                    },
                    "busy": status.busy,
                    "health": status.health,
                    "capabilities": status.capabilities
                })
            })
            .collect();
        let mut lines = Vec::new();
        for status in &statuses {
            let root = status
                .root
                .strip_prefix(&scope.location)
                .map(|relative| {
                    if relative.as_os_str().is_empty() {
                        ".".into()
                    } else {
                        relative.to_string_lossy().into_owned()
                    }
                })
                .unwrap_or_else(|_| path_text(&status.root));
            let mut line = format!(
                "{} [{}] {} ({})",
                status.id, status.state, root, status.command
            );
            if let Some(name) = &status.server {
                line.push_str(&format!(" {name}"));
            }
            if status.state == "ready" || status.state == "indexing" {
                line.push_str(&format!(
                    "; {} errors, {} warnings, {} open documents",
                    status.diagnostics[0], status.diagnostics[1], status.open_documents
                ));
            }
            if !status.busy.is_empty() {
                line.push_str(&format!("; busy: {}", status.busy.join(", ")));
            }
            if let Some(detail) = &status.detail {
                line.push_str(&format!("; {detail}"));
            }
            lines.push(line);
        }
        let text = if lines.is_empty() {
            let known: Vec<_> = scope
                .catalog
                .servers
                .iter()
                .map(|spec| spec.id.as_str())
                .collect();
            format!(
                "No language server is running for this Location. Servers start on first use. Enabled: {}.",
                known.join(", ")
            )
        } else {
            lines.join("\n")
        };
        Ok(reply(
            json!({ "action": "status", "available": true, "servers": rows }),
            text,
        ))
    }

    async fn workspace_symbols(
        &self,
        input: &Input,
        context: &Context,
        scope: &Scope,
    ) -> Result<ToolOutput, Failure> {
        let query = input.query.clone().ok_or_else(|| {
            Failure::message("Invalid tool input: query is required for workspace_symbols")
        })?;
        let (servers, notes) = match &input.path {
            Some(path) => {
                let resolved = self.resolve(context, path, false).await?;
                self.servers_for(context, scope, &resolved.canonical, START_TIMEOUT)
                    .await?
            }
            None => {
                self.policy
                    .assert(context, "lsp", vec!["*".into()], vec!["*".into()], None)
                    .await?;
                (self.service.running(&scope.location), Vec::new())
            }
        };
        if servers.is_empty() {
            let mut notes = notes;
            if input.path.is_none() {
                notes.push(
                    "no language server is running yet; pass `path` of a source file to start one"
                        .into(),
                );
            }
            return Ok(unavailable(input.action, input.path.as_deref(), &notes));
        }
        let limit = input.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, 500);
        let mut texts = Vec::new();
        let mut results = Vec::new();
        let mut errors = notes;
        for server in servers {
            match ops::workspace_symbols(&server, &query, &context.cancellation).await {
                Ok(result) => {
                    let mut source = FileSource::new(scope.location.clone());
                    source.preload(&result, cfg!(windows)).await;
                    let rendered = render::workspace_symbols(
                        &result,
                        &source,
                        &options(server.encoding(), limit),
                    );
                    texts.push(rendered.text.clone());
                    results.push(json!({ "server": server.id, "result": rendered.structured }));
                }
                Err(OpError::Unsupported(_)) => {}
                Err(error) => errors.push(format!("{}: {error}", server.id)),
            }
        }
        if results.is_empty() {
            return Ok(unavailable(input.action, input.path.as_deref(), &errors));
        }
        Ok(reply(
            json!({ "action": "workspace_symbols", "available": true, "result": results }),
            texts.join("\n"),
        ))
    }

    async fn document_action(
        self: &Arc<Self>,
        input: &Input,
        context: &Context,
        scope: &Scope,
    ) -> Result<ToolOutput, Failure> {
        let action = input.action;
        let Some(path) = input.path.as_deref() else {
            if action == Action::Diagnostics {
                return self.workspace_diagnostics(input, context, scope).await;
            }
            return Err(Failure::message(format!(
                "Invalid tool input: path is required for {}",
                action.name()
            )));
        };
        let position = if action.needs_position() {
            let line = input.line.ok_or_else(|| {
                Failure::message(format!(
                    "Invalid tool input: line is required for {}",
                    action.name()
                ))
            })?;
            let column = input.column.ok_or_else(|| {
                Failure::message(format!(
                    "Invalid tool input: column is required for {}",
                    action.name()
                ))
            })?;
            Some(Position { line, column })
        } else {
            None
        };
        let resolved = self.resolve(context, path, false).await?;
        let metadata = exec::fs::metadata(&resolved.canonical).await;
        if !metadata.is_ok_and(|metadata| metadata.is_file()) {
            return Err(Failure::message(format!(
                "{} is not a file",
                resolved.display
            )));
        }
        let (servers, notes) = self
            .servers_for(context, scope, &resolved.canonical, START_TIMEOUT)
            .await?;
        if servers.is_empty() {
            return Ok(unavailable(action, Some(&resolved.display), &notes));
        }
        let limit = input.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, 500);
        let cancel = &context.cancellation;
        let mut errors = notes;
        for server in &servers {
            let encoding = server.encoding();
            let opts = options(encoding, limit);
            let outcome: Result<(Rendered, Option<ToolOutput>), OpError> = match action {
                Action::Definition
                | Action::Declaration
                | Action::Implementation
                | Action::TypeDefinition => {
                    let kind = match action {
                        Action::Definition => Navigate::Definition,
                        Action::Declaration => Navigate::Declaration,
                        Action::Implementation => Navigate::Implementation,
                        _ => Navigate::TypeDefinition,
                    };
                    match ops::navigate(
                        server,
                        kind,
                        &resolved.canonical,
                        position.expect("position"),
                        cancel,
                    )
                    .await
                    {
                        Ok(answer) => {
                            let mut source = FileSource::new(scope.location.clone());
                            source.insert(resolved.canonical.clone(), answer.text.clone());
                            source.preload(&answer.result, cfg!(windows)).await;
                            Ok((render::locations(&answer.result, &source, &opts), None))
                        }
                        Err(error) => Err(error),
                    }
                }
                Action::References => {
                    match ops::references(
                        server,
                        &resolved.canonical,
                        position.expect("position"),
                        input.include_declaration.unwrap_or(true),
                        cancel,
                    )
                    .await
                    {
                        Ok(answer) => {
                            let mut source = FileSource::new(scope.location.clone());
                            source.insert(resolved.canonical.clone(), answer.text.clone());
                            source.preload(&answer.result, cfg!(windows)).await;
                            Ok((render::locations(&answer.result, &source, &opts), None))
                        }
                        Err(error) => Err(error),
                    }
                }
                Action::Hover => ops::hover(
                    server,
                    &resolved.canonical,
                    position.expect("position"),
                    cancel,
                )
                .await
                .map(|answer| (render::hover(&answer.result), None)),
                Action::DocumentSymbols => {
                    match ops::document_symbols(server, &resolved.canonical, cancel).await {
                        Ok(answer) => {
                            let mut source = FileSource::new(scope.location.clone());
                            source.insert(resolved.canonical.clone(), answer.text.clone());
                            source.preload(&answer.result, cfg!(windows)).await;
                            Ok((
                                render::document_symbols(
                                    &answer.result,
                                    &source,
                                    &resolved.canonical,
                                    &opts,
                                ),
                                None,
                            ))
                        }
                        Err(error) => Err(error),
                    }
                }
                Action::IncomingCalls | Action::OutgoingCalls => {
                    let outgoing = action == Action::OutgoingCalls;
                    match ops::call_hierarchy(
                        server,
                        &resolved.canonical,
                        position.expect("position"),
                        outgoing,
                        cancel,
                    )
                    .await
                    {
                        Ok(result) => {
                            let mut source = FileSource::new(scope.location.clone());
                            source.preload(&result, cfg!(windows)).await;
                            Ok((render::call_items(&result, outgoing, &source, &opts), None))
                        }
                        Err(error) => Err(error),
                    }
                }
                Action::Diagnostics => match ops::diagnostics(
                    server,
                    Some(&resolved.canonical),
                    DIAGNOSTICS_WAIT,
                    cancel,
                )
                .await
                {
                    Ok(done) => {
                        let mut source = FileSource::new(scope.location.clone());
                        let files: Vec<(PathBuf, Vec<Value>)> = done
                            .files
                            .iter()
                            .map(|(path, items)| (path.clone(), items.as_ref().clone()))
                            .collect();
                        source.preload(&json!(null), false).await;
                        for (file, _) in &files {
                            if let Ok(text) = exec::fs::read_to_string(file).await {
                                source.insert(file.clone(), Arc::from(text));
                            }
                        }
                        Ok((render::diagnostics(&files, &source, &opts), None))
                    }
                    Err(error) => Err(error),
                },
                Action::Rename => {
                    self.rename(
                        input,
                        context,
                        scope,
                        server,
                        &resolved,
                        position.expect("position"),
                    )
                    .await
                }
                Action::CodeActions => {
                    self.code_actions(
                        input,
                        context,
                        scope,
                        server,
                        &resolved,
                        position.expect("position"),
                    )
                    .await
                }
                Action::WorkspaceSymbols | Action::Status | Action::Restart => {
                    unreachable!("handled before")
                }
            };
            match outcome {
                Ok((rendered, Some(output))) => {
                    let _ = rendered;
                    return Ok(output);
                }
                Ok((rendered, None)) => {
                    return Ok(reply(
                        json!({
                            "action": action.name(), "available": true, "path": resolved.display,
                            "server": server.id, "result": rendered.structured
                        }),
                        rendered.text,
                    ));
                }
                Err(OpError::Unsupported(what)) => {
                    errors.push(format!("{}: does not support {what}", server.id));
                }
                Err(OpError::Rejected(failure)) => return Err(failure),
                Err(OpError::Rpc(crate::lsp::client::RpcError::Cancelled)) => {
                    return Err(Failure::Cancelled);
                }
                Err(error) => errors.push(format!("{}: {error}", server.id)),
            }
        }
        Ok(unavailable(action, Some(&resolved.display), &errors))
    }

    async fn workspace_diagnostics(
        &self,
        input: &Input,
        context: &Context,
        scope: &Scope,
    ) -> Result<ToolOutput, Failure> {
        self.policy
            .assert(context, "lsp", vec!["*".into()], vec!["*".into()], None)
            .await?;
        let servers = self.service.running(&scope.location);
        if servers.is_empty() {
            return Ok(unavailable(
                input.action,
                None,
                &[
                    "no language server is running yet; pass `path` of a source file to start one"
                        .to_owned(),
                ],
            ));
        }
        let limit = input.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, 500);
        let mut files: Vec<(PathBuf, Vec<Value>)> = Vec::new();
        let mut readable = HashSet::new();
        for server in &servers {
            for (file, items) in server.all_diagnostics() {
                let relative = file
                    .strip_prefix(&scope.location)
                    .map(|path| path.to_string_lossy().replace('\\', "/"));
                if let Ok(relative) = &relative
                    && self
                        .policy
                        .assert_with(
                            context,
                            "read",
                            vec![relative.clone().into()],
                            vec!["*".into()],
                            None,
                        )
                        .await?
                        .is_err()
                {
                    continue;
                }
                if readable.insert(file.clone()) {
                    files.push((file, items.as_ref().clone()));
                }
            }
        }
        let mut source = FileSource::new(scope.location.clone());
        for (file, _) in files.iter().take(200) {
            if let Ok(text) = exec::fs::read_to_string(file).await {
                source.insert(file.clone(), Arc::from(text));
            }
        }
        let encoding = servers
            .first()
            .map_or(Encoding::Utf16, |server| server.encoding());
        let rendered = render::diagnostics(&files, &source, &options(encoding, limit));
        Ok(reply(
            json!({ "action": "diagnostics", "available": true, "result": rendered.structured }),
            rendered.text,
        ))
    }

    async fn rename(
        self: &Arc<Self>,
        input: &Input,
        context: &Context,
        scope: &Scope,
        server: &Arc<Server>,
        resolved: &Resolved,
        position: Position,
    ) -> Result<(Rendered, Option<ToolOutput>), OpError> {
        let new_name = input
            .new_name
            .clone()
            .ok_or_else(|| OpError::Document("new_name is required for rename".into()))?;
        let cancel = &context.cancellation;
        ops::prepare_rename(server, &resolved.canonical, position, cancel).await?;
        let edit_value =
            ops::rename(server, &resolved.canonical, position, &new_name, cancel).await?;
        if edit_value.is_null() {
            return Err(OpError::Document(
                "the server produced no edits for this rename".into(),
            ));
        }
        let operations = edit::parse_workspace_edit(&edit_value, cfg!(windows), EDIT_LIMITS)
            .map_err(|error| OpError::Document(error.to_string()))?;
        let dry_run = input.dry_run.unwrap_or(false);
        let changes = self
            .apply(context, operations, server.encoding(), dry_run)
            .await
            .map_err(OpError::Rejected)?;
        let output = self
            .summarize(
                "rename",
                &resolved.display,
                &server.id,
                &format!("Rename to `{new_name}`"),
                &changes,
                dry_run,
                context,
                scope,
            )
            .await;
        Ok((empty_rendered(), Some(output)))
    }

    async fn code_actions(
        self: &Arc<Self>,
        input: &Input,
        context: &Context,
        scope: &Scope,
        server: &Arc<Server>,
        resolved: &Resolved,
        start: Position,
    ) -> Result<(Rendered, Option<ToolOutput>), OpError> {
        let end = Position {
            line: input.end_line.unwrap_or(start.line),
            column: input.end_column.unwrap_or(start.column),
        };
        let cancel = &context.cancellation;
        let kinds = input.kinds.clone().unwrap_or_default();
        let actions =
            ops::code_actions(server, &resolved.canonical, start, end, &kinds, cancel).await?;
        let Some(title) = input.apply.as_deref() else {
            return Ok((render::code_actions(&actions), None));
        };
        let chosen = actions
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item.get("title").and_then(Value::as_str) == Some(title))
            })
            .cloned()
            .ok_or_else(|| {
                OpError::Document(format!("no listed code action is titled `{title}`"))
            })?;
        if let Some(reason) = chosen
            .get("disabled")
            .and_then(|disabled| disabled.get("reason"))
            .and_then(Value::as_str)
        {
            return Err(OpError::Document(format!(
                "code action is disabled: {reason}"
            )));
        }
        let chosen = ops::resolve_code_action(server, &chosen, cancel).await?;
        let dry_run = input.dry_run.unwrap_or(false);
        let mut changes = Vec::new();
        let encoding = server.encoding();
        if let Some(edit_value) = chosen.get("edit") {
            let operations = edit::parse_workspace_edit(edit_value, cfg!(windows), EDIT_LIMITS)
                .map_err(|error| OpError::Document(error.to_string()))?;
            changes = self
                .apply(context, operations, encoding, dry_run)
                .await
                .map_err(OpError::Rejected)?;
        }
        let command = match chosen.get("command") {
            Some(Value::Object(_)) => chosen.get("command").cloned(),
            Some(Value::String(_)) => Some(chosen.clone()),
            _ => None,
        };
        if let Some(command) = command
            && !dry_run
        {
            let name = command
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let resource = format!("{}:{name}", server.id);
            self.policy
                .assert(
                    context,
                    "lsp_command",
                    vec![resource.clone().into()],
                    vec![resource.into()],
                    None,
                )
                .await
                .map_err(OpError::Rejected)?;
            let job: Arc<dyn EditApplier> = Arc::new(Job {
                hub: self.clone(),
                context: context.clone(),
                encoding,
            });
            let _lease = server.lease(job).await;
            ops::execute_command(server, &command, cancel).await?;
        }
        let output = self
            .summarize(
                "code_actions",
                &resolved.display,
                &server.id,
                &format!("Code action `{title}`"),
                &changes,
                dry_run,
                context,
                scope,
            )
            .await;
        Ok((empty_rendered(), Some(output)))
    }

    #[allow(clippy::too_many_arguments)]
    async fn summarize(
        &self,
        action: &str,
        path: &str,
        server: &str,
        label: &str,
        changes: &[Change],
        dry_run: bool,
        context: &Context,
        scope: &Scope,
    ) -> ToolOutput {
        let total: usize = changes.iter().map(|change| change.edits).sum();
        let mut lines = vec![format!(
            "{label}: {} {total} edits across {} files{}",
            if dry_run { "would change" } else { "changed" },
            changes.len(),
            if dry_run {
                " (dry run, nothing written)"
            } else {
                ""
            }
        )];
        for change in changes {
            lines.push(if change.edits > 0 {
                format!("  {} ({} edits)", change.file, change.edits)
            } else {
                format!("  {} ({})", change.file, change.operation)
            });
        }
        if !dry_run {
            let touched: Vec<PathBuf> = changes
                .iter()
                .filter(|change| change.operation == "edit")
                .map(|change| self.paths.directory.join(&change.file))
                .collect();
            if let Some(feedback) = self.feedback(context, &touched, Some(scope)).await {
                lines.push(feedback);
            }
        }
        reply(
            json!({
                "action": action, "available": true, "path": path, "server": server, "applied": !dry_run,
                "changes": changes.iter().map(|change| json!({"file": change.file, "operation": change.operation, "edits": change.edits})).collect::<Vec<_>>()
            }),
            lines.join("\n"),
        )
    }

    async fn apply(
        &self,
        context: &Context,
        operations: Vec<Operation>,
        encoding: Encoding,
        dry_run: bool,
    ) -> Result<Vec<Change>, Failure> {
        let mut authorized = HashSet::new();
        let mut files: HashMap<PathBuf, Option<Vec<u8>>> = HashMap::new();
        let mut steps = Vec::new();
        let mut changes: Vec<Change> = Vec::new();
        for operation in operations {
            match operation {
                Operation::Edits { path, edits, .. } => {
                    let target = self
                        .target(context, &path, &mut authorized, dry_run)
                        .await?;
                    let key = target.canonical.clone();
                    let base = match files.get(&key) {
                        Some(Some(bytes)) => bytes.clone(),
                        Some(None) => {
                            return Err(Failure::message(format!(
                                "{} was deleted earlier in the same edit",
                                target.resource
                            )));
                        }
                        None => exec::fs::read(&key).await.map_err(|_| {
                            Failure::message(format!("Unable to read {}", target.resource))
                        })?,
                    };
                    let bom = base.starts_with(&[0xef, 0xbb, 0xbf]);
                    let body = &base[if bom { 3 } else { 0 }..];
                    let text = std::str::from_utf8(body).map_err(|_| {
                        Failure::message(format!("{} is not UTF-8 text", target.resource))
                    })?;
                    let updated =
                        edit::apply_text_edits(text, &edits, encoding).map_err(|error| {
                            Failure::message(format!("{}: {error}", target.resource))
                        })?;
                    let mut bytes = if bom {
                        vec![0xef, 0xbb, 0xbf]
                    } else {
                        Vec::new()
                    };
                    bytes.extend_from_slice(updated.as_bytes());
                    if bytes == base {
                        files.insert(key, Some(base));
                        continue;
                    }
                    files.insert(key, Some(bytes.clone()));
                    changes.push(Change {
                        file: target.resource.clone(),
                        operation: "edit",
                        edits: edits.len(),
                    });
                    steps.push(Step::Write {
                        target,
                        expected: base,
                        bytes,
                    });
                }
                Operation::Create {
                    path,
                    overwrite,
                    ignore_if_exists,
                } => {
                    let target = self
                        .target(context, &path, &mut authorized, dry_run)
                        .await?;
                    changes.push(Change {
                        file: target.resource.clone(),
                        operation: "create",
                        edits: 0,
                    });
                    files.insert(target.canonical.clone(), Some(Vec::new()));
                    steps.push(Step::Create {
                        target,
                        overwrite,
                        ignore: ignore_if_exists,
                    });
                }
                Operation::Rename {
                    from,
                    to,
                    overwrite,
                    ignore_if_exists,
                } => {
                    let source = self
                        .target(context, &from, &mut authorized, dry_run)
                        .await?;
                    let destination = self.target(context, &to, &mut authorized, dry_run).await?;
                    let moved = match files.remove(&source.canonical) {
                        Some(Some(bytes)) => bytes,
                        _ => exec::fs::read(&source.canonical).await.unwrap_or_default(),
                    };
                    files.insert(source.canonical.clone(), None);
                    files.insert(destination.canonical.clone(), Some(moved));
                    changes.push(Change {
                        file: format!("{} -> {}", source.resource, destination.resource),
                        operation: "rename",
                        edits: 0,
                    });
                    steps.push(Step::Rename {
                        from: source,
                        to: destination,
                        overwrite,
                        ignore: ignore_if_exists,
                    });
                }
                Operation::Delete {
                    path,
                    recursive,
                    ignore_if_not_exists,
                } => {
                    if recursive {
                        return Err(Failure::message(
                            "Recursive deletion requested by the language server is not supported",
                        ));
                    }
                    let target = self
                        .target(context, &path, &mut authorized, dry_run)
                        .await?;
                    files.insert(target.canonical.clone(), None);
                    changes.push(Change {
                        file: target.resource.clone(),
                        operation: "delete",
                        edits: 0,
                    });
                    steps.push(Step::Delete {
                        target,
                        ignore: ignore_if_not_exists,
                    });
                }
            }
        }
        if dry_run {
            return Ok(changes);
        }
        for step in steps {
            self.execute(context, step).await?;
        }
        Ok(changes)
    }

    async fn target(
        &self,
        context: &Context,
        path: &Path,
        authorized: &mut HashSet<PathBuf>,
        dry_run: bool,
    ) -> Result<mutation::Target, Failure> {
        let paths = self.paths.clone();
        let text = path_text(path);
        let resolved = exec::spawn_blocking(move || paths.resolve(&text, false))
            .await
            .map_err(|_| Failure::message(format!("Unable to resolve {}", path.display())))?
            .map_err(|_| Failure::message(format!("Unable to resolve {}", path.display())))?;
        if !dry_run && authorized.insert(resolved.mutation.canonical.clone()) {
            resolved.authorize_external(&self.policy, context).await?;
            self.policy
                .assert(
                    context,
                    "edit",
                    vec![resolved.mutation.resource.clone().into()],
                    vec!["*".into()],
                    None,
                )
                .await
                .map_err(|error| match error {
                    Failure::Cancelled | Failure::Defect(_) => error,
                    _ => Failure::message(format!(
                        "Permission denied to edit {}",
                        resolved.mutation.resource
                    )),
                })?;
        }
        Ok(resolved.mutation)
    }

    async fn execute(&self, context: &Context, step: Step) -> Result<(), Failure> {
        let metadata = match ObjectEncoder::new().field("operation", "lsp").finish() {
            JsonValue::Object(object) => object,
            _ => unreachable!(),
        };
        let reserve = |target: &mutation::Target| {
            self.policy.reserve(
                context,
                "file_mutation",
                vec![path_text(&target.canonical).into()],
                Some(metadata.clone()),
            )
        };
        let files = self.files.clone();
        match step {
            Step::Write {
                target,
                expected,
                bytes,
            } => {
                let reservation = reserve(&target).await?;
                let name = target.resource.clone();
                let result = exec::spawn_blocking(move || {
                    files.write_if_unchanged(&target, &expected, &bytes)
                })
                .await;
                reservation.release();
                result
                    .map_err(|_| Failure::message(format!("Unable to edit {name}")))?
                    .map_err(|error| match error {
                        mutation::Error::StaleContent(_) => Failure::message(format!(
                            "{name} changed after the language server computed its edit. Run the operation again."
                        )),
                        _ => Failure::message(format!("Unable to edit {name}")),
                    })?;
            }
            Step::Create {
                target,
                overwrite,
                ignore,
            } => {
                let reservation = reserve(&target).await?;
                let name = target.resource.clone();
                let result = exec::spawn_blocking(move || {
                    if target.canonical.exists() {
                        return if overwrite {
                            files.write(&target, b"")
                        } else if ignore {
                            return Ok(());
                        } else {
                            Err(mutation::Error::TargetExists(target.canonical.clone()))
                        }
                        .map(|_| ());
                    }
                    files.create(&target, b"").map(|_| ())
                })
                .await;
                reservation.release();
                result
                    .map_err(|_| Failure::message(format!("Unable to create {name}")))?
                    .map_err(|_| Failure::message(format!("Unable to create {name}")))?;
            }
            Step::Rename {
                from,
                to,
                overwrite,
                ignore,
            } => {
                let first = reserve(&from).await?;
                let second = reserve(&to).await?;
                let name = format!("{} -> {}", from.resource, to.resource);
                let result = exec::spawn_blocking(move || {
                    if to.canonical.exists() {
                        if ignore {
                            return Ok(());
                        }
                        if !overwrite {
                            return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
                        }
                    }
                    if let Some(parent) = to.canonical.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::rename(&from.canonical, &to.canonical)
                })
                .await;
                first.release();
                second.release();
                result
                    .map_err(|_| Failure::message(format!("Unable to rename {name}")))?
                    .map_err(|_| Failure::message(format!("Unable to rename {name}")))?;
            }
            Step::Delete { target, ignore } => {
                let reservation = reserve(&target).await?;
                let name = target.resource.clone();
                let result = exec::spawn_blocking(move || {
                    if ignore && !target.canonical.exists() {
                        return Ok(());
                    }
                    files.remove(&target).map(|_| ())
                })
                .await;
                reservation.release();
                result
                    .map_err(|_| Failure::message(format!("Unable to delete {name}")))?
                    .map_err(|_| Failure::message(format!("Unable to delete {name}")))?;
            }
        }
        Ok(())
    }

    pub async fn feedback(
        &self,
        context: &Context,
        changed: &[PathBuf],
        scope: Option<&Scope>,
    ) -> Option<String> {
        if changed.is_empty() || self.catalog.servers.is_empty() {
            return None;
        }
        let scope = match scope {
            Some(scope) => scope.clone(),
            None => self.scope(context).ok()?,
        };
        let budget = exec::timeout(
            FEEDBACK_BUDGET,
            self.collect_feedback(context, &scope, changed),
        )
        .await;
        budget.ok().flatten()
    }

    async fn collect_feedback(
        &self,
        context: &Context,
        scope: &Scope,
        changed: &[PathBuf],
    ) -> Option<String> {
        let session = context.session_id.as_lossless().to_utf8().ok()?;
        let cancel = &context.cancellation;
        let mut sections = Vec::new();
        let mut covered: HashSet<PathBuf> = HashSet::new();
        let mut markers: Vec<(Arc<Server>, u64)> = Vec::new();
        for file in changed.iter().take(FEEDBACK_FILES) {
            let Ok((servers, _)) = self.servers_for(context, scope, file, FEEDBACK_START).await
            else {
                continue;
            };
            for server in servers {
                if !markers.iter().any(|(known, _)| Arc::ptr_eq(known, &server)) {
                    markers.push((server.clone(), server.diagnostic_marker()));
                }
                let Ok(done) = ops::diagnostics(&server, Some(file), FEEDBACK_WAIT, cancel).await
                else {
                    continue;
                };
                covered.insert(file.clone());
                for (path, items) in done.files {
                    let new =
                        self.new_since_reported(&session, &path, &items, |severity| severity <= 2);
                    if new.is_empty() {
                        continue;
                    }
                    sections.push(self.format_feedback(&scope.location, &path, &new));
                }
            }
        }
        for (server, marker) in markers {
            let mut shown = 0;
            for (path, items) in server.changed_since(marker) {
                if covered.contains(&path) || shown >= FEEDBACK_OTHER_FILES {
                    continue;
                }
                let new =
                    self.new_since_reported(&session, &path, &items, |severity| severity == 1);
                if new.is_empty() {
                    continue;
                }
                shown += 1;
                sections.push(self.format_feedback(&scope.location, &path, &new));
            }
        }
        if sections.is_empty() {
            return None;
        }
        Some(format!(
            "LSP diagnostics (new since the last report):\n{}",
            sections.join("\n")
        ))
    }

    fn format_feedback(&self, location: &Path, path: &Path, items: &[Value]) -> String {
        let display = path
            .strip_prefix(location)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let mut lines = vec![format!("{display}:")];
        for item in items.iter().take(FEEDBACK_ITEMS) {
            let severity = match item.get("severity").and_then(Value::as_u64) {
                Some(2) => "warning",
                Some(3) => "info",
                Some(4) => "hint",
                _ => "error",
            };
            let line = item
                .pointer("/range/start/line")
                .and_then(Value::as_u64)
                .map_or(0, |line| line + 1);
            let message = item.get("message").and_then(Value::as_str).unwrap_or("");
            let first = message.lines().next().unwrap_or("");
            let code = match item.get("code") {
                Some(Value::String(code)) => format!(" [{code}]"),
                Some(Value::Number(code)) => format!(" [{code}]"),
                _ => String::new(),
            };
            lines.push(format!(
                "  {severity} line {line}{code}: {}",
                first.chars().take(300).collect::<String>()
            ));
        }
        if items.len() > FEEDBACK_ITEMS {
            lines.push(format!("  ... {} more", items.len() - FEEDBACK_ITEMS));
        }
        lines.join("\n")
    }

    fn new_since_reported(
        &self,
        session: &str,
        path: &Path,
        items: &[Value],
        wanted: impl Fn(u64) -> bool,
    ) -> Vec<Value> {
        let key = |item: &Value| {
            format!(
                "{}|{}|{}",
                item.get("severity").and_then(Value::as_u64).unwrap_or(1),
                item.get("code").map(Value::to_string).unwrap_or_default(),
                item.get("message").and_then(Value::as_str).unwrap_or("")
            )
        };
        let mut current: HashMap<String, usize> = HashMap::new();
        for item in items {
            *current.entry(key(item)).or_default() += 1;
        }
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        if reported.len() >= REPORTED_LIMIT {
            reported.clear();
        }
        let previous = reported
            .insert((session.to_owned(), path.to_path_buf()), current)
            .unwrap_or_default();
        let mut remaining = previous;
        items
            .iter()
            .filter(|item| wanted(item.get("severity").and_then(Value::as_u64).unwrap_or(1)))
            .filter(|item| match remaining.get_mut(&key(item)) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            })
            .cloned()
            .collect()
    }
}

fn empty_rendered() -> Rendered {
    Rendered {
        text: String::new(),
        structured: Value::Null,
        truncated: false,
    }
}

pub async fn append_feedback(
    hub: &Option<Arc<Hub>>,
    context: &Context,
    changed: Vec<PathBuf>,
    output: &mut ToolOutput,
) {
    let Some(hub) = hub else { return };
    if let Some(feedback) = hub.feedback(context, &changed, None).await {
        output.content.push(ToolContent::Text(ToolTextContent {
            text: feedback.into(),
        }));
    }
}
