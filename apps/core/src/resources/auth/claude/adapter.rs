use super::{Error, Source};
use crate::{
    resources::{
        acp::{self, Connected, Host, Spawn, client::Incoming},
        credential,
        downstream::{IsolatedWorkspace, YCODING_MCP_SERVER_NAME},
    },
    tools::context::{Context, policy::LeafPolicy},
};
use agent_client_protocol::{UntypedMessage, schema::ProtocolVersion, v1::schema};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const FAILED: Error =
    Error::ClaudeAgent("Claude Agent ACP could not open a verified Claude Code session");
pub(super) const PREFIX: &str = "mcp__ycoding__";

#[derive(Clone)]
pub(super) struct Adapter {
    executable: PathBuf,
    claude: PathBuf,
    environment: BTreeMap<String, String>,
}

pub(super) struct Binding {
    pub directory: PathBuf,
    pub executable: PathBuf,
    pub version: String,
}

pub(super) struct Discovery {
    pub options: Value,
    pub efforts: BTreeMap<String, Vec<String>>,
}

pub(super) struct Session {
    connection: Connected,
    id: schema::SessionId,
    authorized_tools: BTreeSet<String>,
}

impl Adapter {
    pub fn locate(env: &BTreeMap<String, String>) -> Result<Self, &'static str> {
        if !cfg!(unix) {
            return Err("Claude Code model execution requires macOS or Linux");
        }
        let executable = super::executable_on_path(
            env.get("YCODING_CLAUDE_AGENT_ACP")
                .map(String::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("claude-agent-acp"),
            env,
        )
        .ok_or("Standalone claude-agent-acp is unavailable")?;
        let claude = super::executable_on_path(
            env.get("YCODING_CLAUDE_EXECUTABLE")
                .map(String::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("claude"),
            env,
        )
        .ok_or("Claude Code is unavailable")?;
        let environment = [
            "HOME",
            "PATH",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
            "SSL_CERT_FILE",
            "NODE_EXTRA_CA_CERTS",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_RUNTIME_DIR",
        ]
        .into_iter()
        .filter_map(|key| {
            env.get(key)
                .cloned()
                .or_else(|| std::env::var(key).ok())
                .map(|value| (key.to_owned(), value))
        })
        .collect();
        Ok(Self {
            executable,
            claude,
            environment,
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub async fn bind(
        &self,
        source: &Source,
        selected: &credential::Info,
    ) -> Result<Binding, Error> {
        let (directory, executable, receipt) = source.cli_binding(selected, &self.claude).await?;
        let (major, minor, patch) = receipt.version();
        if (major, minor, patch) < (2, 1, 328) {
            return Err(Error::ClaudeAgent(
                "Claude Agent ACP requires Claude Code 2.1.328 or newer",
            ));
        }
        Ok(Binding {
            directory,
            executable,
            version: format!("{major}.{minor}.{patch}"),
        })
    }

    async fn spawn(&self, binding: &Binding, output_tokens: Option<&str>) -> Result<Spawn, Error> {
        let workspace = crate::exec::spawn_blocking(|| IsolatedWorkspace::new("ycoding-claude-"))
            .await
            .ok()
            .and_then(Result::ok)
            .map(Arc::new)
            .ok_or(FAILED)?;
        let cwd = workspace.path().to_path_buf();
        let lifetime: Option<Arc<dyn Send + Sync>> = Some(workspace);
        let mut environment = self.environment.clone();
        for removed in [
            "CLAUDE_CODE_SIMPLE",
            "CLAUDE_CODE_EFFORT_LEVEL",
            "MCP_TOOL_TIMEOUT",
        ] {
            environment.remove(removed);
        }
        for (key, value) in [
            ("CLAUDE_AGENT_ACP_PROTOCOL", "v1"),
            (
                "CLAUDE_CONFIG_DIR",
                binding.directory.to_str().ok_or(FAILED)?,
            ),
            (
                "CLAUDE_CODE_EXECUTABLE",
                binding.executable.to_str().ok_or(FAILED)?,
            ),
            ("CLAUDE_CODE_ENTRYPOINT", "ycoding"),
            ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
            ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK", "1"),
            ("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1"),
            ("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1"),
            ("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1"),
            ("CLAUDE_CODE_ENABLE_AWAY_SUMMARY", "0"),
            ("DISABLE_AUTO_COMPACT", "1"),
            ("ENABLE_TOOL_SEARCH", "false"),
            ("MAX_MCP_OUTPUT_TOKENS", "200000"),
            ("CLAUDE_CODE_POLISHED_DEWDROP", "drop"),
            ("CLAUDE_CODE_THINKING_DISPLAY", "summarized"),
        ] {
            environment.insert(key.to_owned(), value.to_owned());
        }
        if let Some(tokens) = output_tokens {
            environment.insert("CLAUDE_CODE_MAX_OUTPUT_TOKENS".into(), tokens.to_owned());
        }
        Ok(Spawn {
            executable: self.executable.clone(),
            args: Vec::new(),
            cwd,
            environment,
            lifetime,
        })
    }

    pub async fn discover_with_efforts(
        &self,
        binding: &Binding,
        select: impl FnOnce(&Value) -> Vec<String>,
    ) -> Result<Discovery, Error> {
        let spawn = self.spawn(binding, None).await?;
        let request = session_request(&spawn.cwd, None, None, None, false, false, Vec::new());
        let mut rejection = None;
        let inspected = acp::discover_claude(
            &spawn,
            request,
            |initialization, session, auth_before, auth_after| {
                if let Err(error) = verify(initialization.clone()) {
                    rejection = Some(error);
                    return Err(acp::Error::Protocol);
                }
                if !auth_before.is_some_and(subscription) || !auth_after.is_some_and(subscription) {
                    rejection = Some(Error::ClaudeCliNonSubscription);
                    return Err(acp::Error::Entitlement);
                }
                let options =
                    serde_json::to_value(session.config_options.as_deref().unwrap_or_default())
                        .map_err(|_| acp::Error::Protocol)?;
                Ok(select(&options))
            },
        )
        .await
        .map_err(|error| {
            if let Some(rejection) = rejection {
                return rejection;
            }
            match error {
                acp::Error::AuthenticationRequired => Error::ClaudeCliUnauthenticated,
                acp::Error::Entitlement => Error::ClaudeAgent(
                    "Claude Agent ACP could not verify subscription status during model discovery",
                ),
                acp::Error::Startup => {
                    Error::ClaudeAgent("Claude Agent ACP could not start for model discovery")
                }
                acp::Error::Protocol => Error::ClaudeAgent(
                    "Claude Agent ACP did not complete the model discovery protocol",
                ),
                acp::Error::Cleanup => {
                    Error::ClaudeAgent("Claude Agent ACP did not shut down after model discovery")
                }
                _ => FAILED,
            }
        })?;
        let options = serde_json::to_value(inspected.session.config_options.unwrap_or_default())
            .map_err(|_| FAILED)?;
        Ok(Discovery {
            options,
            efforts: inspected.efforts,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open(
        &self,
        binding: &Binding,
        model: &str,
        model_option: Option<&str>,
        effort: Option<&str>,
        system: Option<&str>,
        system_preset: bool,
        allow_tools: bool,
        output_tokens: Option<&str>,
        mcp: Vec<schema::McpServer>,
        authorized_tools: BTreeSet<String>,
        launch: (&Context, LeafPolicy, PathBuf),
    ) -> Result<Session, Error> {
        let (context, policy, runtime) = launch;
        let spawn = self.spawn(binding, output_tokens).await?;
        let request = session_request(
            &spawn.cwd,
            Some(model),
            effort,
            system,
            system_preset,
            allow_tools,
            mcp,
        );
        let host = Host::new(spawn, runtime, policy);
        let connection = host.connect(context).await.map_err(|error| match error {
            acp::Error::Permission => {
                Error::ClaudeAgent("Claude Agent ACP launch was rejected by YCoding policy")
            }
            _ => FAILED,
        })?;
        let setup = crate::exec::timeout(Duration::from_secs(30), async {
            let initialized = connection
                .client
                .initialize(
                    schema::InitializeRequest::new(ProtocolVersion::V1).client_info(
                        schema::Implementation::new("ycoding", env!("CARGO_PKG_VERSION")),
                    ),
                )
                .await
                .map_err(|_| FAILED)?;
            verify(initialized)?;
            let response = connection
                .client
                .new_session(request)
                .await
                .map_err(|error| authentication_required(&error).unwrap_or(FAILED))?;
            let id = response.session_id;
            let config = response.config_options.unwrap_or_default();
            let auth = send_request(&connection, "auth/status", json!({})).await?;
            if !subscription(&auth) {
                return Err(Error::ClaudeCliNonSubscription);
            }
            let target_model = resolve_model_config_value(&config, model, model_option);
            let options = vec![
                ("mode".to_owned(), "default".to_owned()),
                ("model".to_owned(), target_model),
            ];
            let updated = connection
                .client
                .configure(&id, &options, Some(config))
                .await
                .map_err(|_| {
                    Error::ClaudeAgent("Claude Code did not confirm the selected mode or model")
                })?;
            if let Some(effort) = effort
                && updated
                    .iter()
                    .any(|option| option.id.0.as_ref() == "effort")
            {
                let _ = connection
                    .client
                    .configure(
                        &id,
                        &[("effort".to_owned(), effort.to_owned())],
                        Some(updated),
                    )
                    .await
                    .map_err(|_| {
                        Error::ClaudeAgent("Claude Code did not confirm the selected effort")
                    })?;
            }
            let titled = send_request(
                &connection,
                "session/set_title",
                json!({"sessionId": &id, "title": "YCoding"}),
            )
            .await?;
            if titled["title"] != "YCoding" {
                return Err(FAILED);
            }
            Ok(id)
        })
        .await;
        match setup {
            Ok(Ok(id)) => Ok(Session {
                connection,
                id,
                authorized_tools,
            }),
            Ok(Err(error)) => {
                let _ = connection.shutdown().await;
                Err(error)
            }
            Err(_) => {
                let _ = connection.shutdown().await;
                Err(Error::ClaudeAgent(
                    "Claude Agent ACP did not open its session in time",
                ))
            }
        }
    }
}

pub(super) fn authentication_required(error: &agent_client_protocol::Error) -> Option<Error> {
    (error.code == agent_client_protocol::ErrorCode::AUTH_REQUIRED)
        .then_some(Error::ClaudeCliUnauthenticated)
}

fn verify(initialized: schema::InitializeResponse) -> Result<(), Error> {
    let receipt = serde_json::to_value(initialized).map_err(|_| FAILED)?;
    let adapter = &receipt["agentInfo"];
    if adapter["name"] != "@agentclientprotocol/claude-agent-acp"
        || !adapter["version"]
            .as_str()
            .and_then(version)
            .is_some_and(|version| version >= (0, 114, 0))
        || !receipt
            .pointer("/agentCapabilities/sessionCapabilities/systemPrompt/mode/override")
            .is_some_and(Value::is_object)
    {
        return Err(Error::ClaudeAgent(
            "Claude Agent ACP 0.114.0 or newer with system prompt override support is required",
        ));
    }
    Ok(())
}

fn session_request(
    directory: &Path,
    model: Option<&str>,
    effort: Option<&str>,
    system: Option<&str>,
    system_preset: bool,
    allow_tools: bool,
    mcp: Vec<schema::McpServer>,
) -> schema::NewSessionRequest {
    let mut options = json!({
        "tools":[], "skills":[], "settingSources":[], "strictMcpConfig":true,
        "allowDangerouslySkipPermissions":false, "persistSession":false, "promptSuggestions":false,
        "settings":{"disableAllHooks":true},
        "thinking":{"type":"adaptive","display":"summarized"},
        "extraArgs":{"disable-slash-commands":null}, "verbatimPrompts":true
    });
    if let Some(model) = model {
        options["model"] = json!(model);
    }
    if let Some(effort) = effort {
        options["effort"] = json!(effort);
    }
    if mcp.is_empty() || !allow_tools {
        options["disallowedTools"] = json!(["*"]);
    } else {
        options["allowedTools"] = json!([format!("{PREFIX}*")]);
    }
    let mut meta = json!({"claudeCode":{"options":options,"emitRawSDKMessages":[
        {"type":"stream_event"},{"type":"assistant"},{"type":"system"},{"type":"result"}
    ]}});
    if model.is_some() && system_preset {
        let mut preset = json!({
            "type": "preset",
            "preset": "claude_code",
            "snapshot": false
        });
        if let Some(append) = system.filter(|text| !text.is_empty()) {
            preset["append"] = json!(append);
        }
        meta["systemPrompt"] = preset;
    }
    let request = schema::NewSessionRequest::new(directory)
        .mcp_servers(mcp)
        .meta(meta.as_object().cloned());
    if model.is_some()
        && !system_preset
        && let Some(text) = system
    {
        request.system_prompt(
            schema::SystemPrompt::new(vec![schema::ContentBlock::from(text)])
                .mode(schema::SystemPromptMode::Override),
        )
    } else {
        request
    }
}

async fn send_request(connection: &Connected, method: &str, params: Value) -> Result<Value, Error> {
    connection
        .client
        .connection
        .send_request(UntypedMessage::new(method, params).map_err(|_| FAILED)?)
        .block_task()
        .await
        .map_err(|error| authentication_required(&error).unwrap_or(FAILED))
}

impl Session {
    pub fn set_authorized_tools(&mut self, authorized_tools: BTreeSet<String>) {
        self.authorized_tools = authorized_tools;
    }

    pub fn prompt(
        &self,
        prompt: String,
    ) -> impl Future<Output = agent_client_protocol::Result<schema::PromptResponse>> + Send + 'static
    {
        self.connection
            .client
            .connection
            .send_request(schema::PromptRequest::new(
                self.id.clone(),
                vec![schema::ContentBlock::from(prompt)],
            ))
            .block_task()
    }

    pub async fn next(&mut self) -> Result<Option<Value>, Error> {
        let event = self.connection.client.incoming.recv().await.ok_or(FAILED)?;
        match event {
            Incoming::Notification(message) if message.method == "_claude/sdkMessage" => {
                let session_id = serde_json::to_value(&self.id).map_err(|_| FAILED)?;
                if message.params["sessionId"] != session_id {
                    return Err(FAILED);
                }
                message
                    .params
                    .get("message")
                    .cloned()
                    .map(Some)
                    .ok_or(FAILED)
            }
            Incoming::Notification(message) if message.method == "auth/status_update" => {
                if !subscription(&message.params) {
                    return Err(Error::ClaudeCliNonSubscription);
                }
                Ok(None)
            }
            Incoming::Request(message, reply) if message.method == "session/request_permission" => {
                respond_permission_request(
                    &self.id,
                    &message.params,
                    Some(&self.authorized_tools),
                    reply,
                )?;
                Ok(None)
            }
            Incoming::Request(_, reply) => {
                (*reply)
                    .respond_with_error(agent_client_protocol::Error::method_not_found())
                    .map_err(|_| FAILED)?;
                Ok(None)
            }
            Incoming::Notification(_) => Ok(None),
        }
    }

    pub async fn close(self, interrupt: bool) -> Result<(), Error> {
        let Self {
            mut connection, id, ..
        } = self;
        if interrupt {
            let _ = connection
                .client
                .connection
                .send_notification(schema::CancelNotification::new(id.clone()));
            while let Ok(incoming) = connection.client.incoming.try_recv() {
                cancel_incoming_request(incoming);
            }
        }
        if let Ok(message) = UntypedMessage::new("session/close", json!({"sessionId": &id})) {
            use futures_util::FutureExt;
            let mut close_request = std::pin::pin!(
                connection
                    .client
                    .connection
                    .send_request(message)
                    .block_task()
                    .fuse()
            );
            let _ = crate::exec::timeout(Duration::from_secs(2), async {
                loop {
                    enum Event {
                        Closed,
                        Incoming(Option<Incoming>),
                    }
                    let event = {
                        let mut incoming = std::pin::pin!(
                            async {
                                if interrupt {
                                    connection.client.incoming.recv().await
                                } else {
                                    std::future::pending().await
                                }
                            }
                            .fuse()
                        );
                        futures_util::select_biased! {
                            _ = close_request.as_mut() => Event::Closed,
                            event = incoming => Event::Incoming(event),
                        }
                    };
                    match event {
                        Event::Closed => break,
                        Event::Incoming(Some(incoming)) => cancel_incoming_request(incoming),
                        Event::Incoming(None) => {
                            let _ = close_request.as_mut().await;
                            break;
                        }
                    }
                }
            })
            .await;
        }
        connection.shutdown().await.map_err(|_| FAILED)
    }
}

fn cancel_incoming_request(incoming: Incoming) {
    if let Incoming::Request(message, reply) = incoming {
        if message.method == "session/request_permission" {
            let _ = (*reply).respond(json!({"outcome":{"outcome":"cancelled"}}));
        } else {
            let _ = (*reply).respond_with_error(agent_client_protocol::Error::request_cancelled());
        }
    }
}

fn permission_outcome(
    session_id: &schema::SessionId,
    params: &Value,
    authorized_tools: Option<&BTreeSet<String>>,
) -> Result<Value, agent_client_protocol::Error> {
    let expected = serde_json::to_value(session_id)
        .map_err(|_| agent_client_protocol::Error::internal_error())?;
    if params["sessionId"] != expected {
        return Err(agent_client_protocol::Error::invalid_params());
    }
    let call = &params["toolCall"];
    let claude_meta = call.pointer("/_meta/claudeCode");
    let server_name = claude_meta
        .and_then(|meta| meta.get("mcpServer"))
        .and_then(|server| server.get("name"))
        .and_then(Value::as_str);
    let tool_name = claude_meta
        .and_then(|meta| meta.get("toolName"))
        .and_then(Value::as_str);
    let is_ycoding_mcp = match server_name {
        Some(name) => name == YCODING_MCP_SERVER_NAME,
        None => tool_name.is_some_and(|name| name.starts_with(PREFIX)),
    };
    let is_authorized = match authorized_tools {
        None => true,
        Some(allowed) => tool_name.is_some_and(|name| {
            allowed.contains(name)
                || name
                    .strip_prefix(PREFIX)
                    .is_some_and(|stripped| allowed.contains(stripped))
                || (!name.starts_with(PREFIX) && allowed.contains(&format!("{PREFIX}{name}")))
        }),
    };
    let allow = is_ycoding_mcp && is_authorized;
    let option_id = params["options"].as_array().and_then(|options| {
        if allow {
            options
                .iter()
                .find(|option| option["kind"] == "allow_once")
                .and_then(|option| option["optionId"].as_str())
        } else {
            options
                .iter()
                .find(|option| option["kind"] == "reject_once")
                .or_else(|| {
                    options
                        .iter()
                        .find(|option| option["kind"] == "reject_always")
                })
                .and_then(|option| option["optionId"].as_str())
        }
    });
    Ok(match option_id {
        Some(option_id) => json!({
            "outcome": { "outcome": "selected", "optionId": option_id }
        }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    })
}

fn respond_permission_request(
    session_id: &schema::SessionId,
    params: &Value,
    authorized_tools: Option<&BTreeSet<String>>,
    reply: Box<agent_client_protocol::v1::Responder<Value>>,
) -> Result<(), Error> {
    match permission_outcome(session_id, params, authorized_tools) {
        Ok(outcome) => (*reply).respond(outcome),
        Err(error) => (*reply).respond_with_error(error),
    }
    .map_err(|_| FAILED)
}

fn subscription(auth: &Value) -> bool {
    auth["state"] == "authenticated"
        && auth["accounts"].as_array().is_some_and(|accounts| {
            accounts.len() == 1
                && accounts[0]["active"] == true
                && accounts[0]
                    .pointer("/_meta/claudeCode/kind")
                    .and_then(Value::as_str)
                    == Some("account")
                && accounts[0]
                    .pointer("/_meta/claudeCode/plan")
                    .and_then(Value::as_str)
                    .is_some_and(|plan| !plan.trim().is_empty() && plan != "Claude API")
        })
}

fn version(value: &str) -> Option<(u32, u32, u32)> {
    let core = match value.find(['-', '+']) {
        Some(index) => {
            if index + 1 >= value.len() {
                return None;
            }
            &value[..index]
        }
        None => value,
    };
    let mut parts = core.split('.');
    let mut next = || {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse::<u32>().ok()
    };
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

pub(super) fn description_label(description: &str) -> Option<&str> {
    let head = description.trim().split(" · ").next()?.trim();
    let label = head.strip_prefix("Claude ").unwrap_or(head).trim();
    (!label.is_empty()).then_some(label)
}

fn model_select_options(
    config: &[schema::SessionConfigOption],
) -> Vec<&schema::SessionConfigSelectOption> {
    config
        .iter()
        .find(|option| option.id.0.as_ref() == "model")
        .and_then(|option| match &option.kind {
            schema::SessionConfigKind::Select(select) => Some(match &select.options {
                schema::SessionConfigSelectOptions::Ungrouped(items) => items.iter().collect(),
                schema::SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| group.options.iter())
                    .collect(),
                _ => Vec::new(),
            }),
            _ => None,
        })
        .unwrap_or_default()
}

fn model_id_label(model: &str) -> Option<String> {
    let rest = model.strip_prefix("claude-")?;
    let tokens: Vec<&str> = rest
        .split('-')
        .take_while(|token| !(token.len() == 8 && token.bytes().all(|byte| byte.is_ascii_digit())))
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (index, token) in tokens.iter().enumerate() {
        if index > 0 {
            let prev = tokens[index - 1];
            let numeric_pair = prev.bytes().all(|byte| byte.is_ascii_digit())
                && token.bytes().all(|byte| byte.is_ascii_digit());
            out.push(if numeric_pair { '.' } else { ' ' });
        }
        out.push_str(token);
    }
    Some(out.to_ascii_lowercase())
}

pub(super) fn resolve_model_config_value(
    config: &[schema::SessionConfigOption],
    model: &str,
    model_option: Option<&str>,
) -> String {
    let options = model_select_options(config);
    if options.iter().any(|item| item.value.0.as_ref() == model) {
        return model.to_owned();
    }
    if let Some(hint) = model_option
        && options.iter().any(|item| item.value.0.as_ref() == hint)
    {
        return hint.to_owned();
    }
    let Some(expected) = model_id_label(model) else {
        return model.to_owned();
    };
    let matches_label = |item: &schema::SessionConfigSelectOption| {
        let name = item
            .name
            .strip_prefix("Claude ")
            .unwrap_or(&item.name)
            .trim();
        if item.value.0.as_ref() != "default" && name.eq_ignore_ascii_case(&expected) {
            return true;
        }
        item.description
            .as_deref()
            .and_then(description_label)
            .is_some_and(|label| label.eq_ignore_ascii_case(&expected))
    };
    let mut non_default = options
        .iter()
        .copied()
        .filter(|item| item.value.0.as_ref() != "default")
        .filter(|item| matches_label(item));
    if let Some(matched) = non_default.next()
        && non_default.next().is_none()
    {
        return matched.value.0.as_ref().to_owned();
    }
    let mut default_matches = options
        .iter()
        .copied()
        .filter(|item| item.value.0.as_ref() == "default")
        .filter(|item| matches_label(item));
    if let Some(matched) = default_matches.next()
        && default_matches.next().is_none()
    {
        return matched.value.0.as_ref().to_owned();
    }
    model.to_owned()
}

#[cfg(test)]
mod tests {
    use super::{
        PREFIX, permission_outcome, resolve_model_config_value, schema, session_request, version,
    };
    use serde_json::json;
    use std::{collections::BTreeSet, path::Path};

    #[test]
    fn resolve_model_config_value_maps_aliases_and_rejects_unmatched_defaults() {
        let alias_config: Vec<schema::SessionConfigOption> = serde_json::from_value(json!([
            {
                "id": "model",
                "name": "Model",
                "type": "select",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default (recommended)", "description": "Opus 4.6 · Most capable for complex work"},
                    {"value": "sonnet", "name": "Sonnet", "description": "Sonnet 4.6 · Best for everyday tasks"},
                    {"value": "haiku", "name": "Haiku", "description": "Haiku 4.5 · Fastest for quick answers"}
                ]
            }
        ]))
        .unwrap();
        assert_eq!(
            resolve_model_config_value(&alias_config, "claude-sonnet-4-6", Some("sonnet")),
            "sonnet"
        );
        assert_eq!(
            resolve_model_config_value(&alias_config, "claude-sonnet-4-6", None),
            "sonnet"
        );
        assert_eq!(
            resolve_model_config_value(&alias_config, "claude-opus-4-6", None),
            "default"
        );
        assert_eq!(
            resolve_model_config_value(&alias_config, "claude-haiku-4-5-20251001", None),
            "haiku"
        );
        assert_eq!(
            resolve_model_config_value(&alias_config, "claude-unknown-9-9", None),
            "claude-unknown-9-9"
        );

        let bare_default: Vec<schema::SessionConfigOption> = serde_json::from_value(json!([
            {
                "id": "model",
                "name": "Model",
                "type": "select",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default"},
                    {"value": "claude-haiku-5-5", "name": "Claude Haiku 5.5"}
                ]
            }
        ]))
        .unwrap();
        assert_eq!(
            resolve_model_config_value(&bare_default, "claude-haiku-5-5", None),
            "claude-haiku-5-5"
        );
        assert_eq!(
            resolve_model_config_value(&bare_default, "claude-opus-4-6", None),
            "claude-opus-4-6"
        );
    }

    #[test]
    fn permission_outcome_enforces_strict_ycoding_mcp_allowlist_and_rejects_all_native_tools() {
        let session = schema::SessionId::new("ses_claude");
        let options = json!([
            {"optionId": "allow", "kind": "allow_once"},
            {"optionId": "reject", "kind": "reject_once"}
        ]);
        let authorized = BTreeSet::from(["mcp__ycoding__read".to_owned()]);
        let ycoding_read = json!({
            "sessionId": "ses_claude",
            "toolCall": {
                "toolCallId": "toolu_1",
                "rawInput": {"path": "README.md"},
                "_meta": {"claudeCode": {"toolName": "mcp__ycoding__read", "mcpServer": {"name": "ycoding"}}}
            },
            "options": options
        });
        assert_eq!(
            permission_outcome(&session, &ycoding_read, Some(&authorized)).unwrap(),
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
        );
        assert_eq!(
            permission_outcome(&session, &ycoding_read, None).unwrap(),
            json!({"outcome": {"outcome": "selected", "optionId": "allow"}})
        );
        let unauthorized_ycoding = json!({
            "sessionId": "ses_claude",
            "toolCall": {
                "toolCallId": "toolu_unauth",
                "_meta": {"claudeCode": {"toolName": "mcp__ycoding__shell", "mcpServer": {"name": "ycoding"}}}
            },
            "options": options
        });
        assert_eq!(
            permission_outcome(&session, &unauthorized_ycoding, Some(&authorized)).unwrap(),
            json!({"outcome": {"outcome": "selected", "optionId": "reject"}})
        );
        let foreign_mcp = json!({
            "sessionId": "ses_claude",
            "toolCall": {
                "toolCallId": "toolu_foreign",
                "_meta": {"claudeCode": {"toolName": "mcp__ycoding__read", "mcpServer": {"name": "foreign"}}}
            },
            "options": options
        });
        assert_eq!(
            permission_outcome(&session, &foreign_mcp, Some(&authorized)).unwrap(),
            json!({"outcome": {"outcome": "selected", "optionId": "reject"}})
        );
        for native_tool in ["Bash", "Read", "Edit", "Write", "Agent", "Skill"] {
            let native_call = json!({
                "sessionId": "ses_claude",
                "toolCall": {
                    "toolCallId": format!("toolu_{native_tool}"),
                    "title": native_tool,
                    "_meta": {"claudeCode": {"toolName": native_tool}}
                },
                "options": options
            });
            assert_eq!(
                permission_outcome(&session, &native_call, Some(&authorized)).unwrap(),
                json!({"outcome": {"outcome": "selected", "optionId": "reject"}}),
                "native tool {native_tool} must be rejected"
            );
            assert_eq!(
                permission_outcome(&session, &native_call, None).unwrap(),
                json!({"outcome": {"outcome": "selected", "optionId": "reject"}}),
                "native tool {native_tool} must be rejected even without catalog"
            );
        }
        let wrong_session = json!({
            "sessionId": "ses_other",
            "toolCall": {"toolCallId": "toolu_3"},
            "options": options
        });
        assert!(permission_outcome(&session, &wrong_session, Some(&authorized)).is_err());

        let allow_always_only = json!({
            "sessionId": "ses_claude",
            "toolCall": {
                "toolCallId": "toolu_always_only",
                "_meta": {"claudeCode": {"toolName": "mcp__ycoding__read", "mcpServer": {"name": "ycoding"}}}
            },
            "options": [
                {"optionId": "always", "kind": "allow_always"},
                {"optionId": "reject", "kind": "reject_once"}
            ]
        });
        assert_eq!(
            permission_outcome(&session, &allow_always_only, Some(&authorized)).unwrap(),
            json!({"outcome": {"outcome": "cancelled"}})
        );
    }

    #[compio::test]
    async fn cancel_incoming_request_answers_pending_permission_with_cancelled() {
        use crate::resources::acp::client::Client;
        use agent_client_protocol::ByteStreams;
        use futures_channel::mpsc;
        use futures_util::{
            AsyncBufReadExt, Stream,
            io::{AsyncRead, AsyncWrite, BufReader},
        };
        use std::{
            io,
            pin::Pin,
            task::{Context, Poll},
        };

        struct ChanReader {
            rx: mpsc::UnboundedReceiver<Vec<u8>>,
            buf: Vec<u8>,
            pos: usize,
        }
        impl AsyncRead for ChanReader {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                out: &mut [u8],
            ) -> Poll<io::Result<usize>> {
                loop {
                    if self.pos < self.buf.len() {
                        let available = &self.buf[self.pos..];
                        let n = available.len().min(out.len());
                        out[..n].copy_from_slice(&available[..n]);
                        self.pos += n;
                        if self.pos == self.buf.len() {
                            self.buf.clear();
                            self.pos = 0;
                        }
                        return Poll::Ready(Ok(n));
                    }
                    match Pin::new(&mut self.rx).poll_next(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(None) => return Poll::Ready(Ok(0)),
                        Poll::Ready(Some(chunk)) => {
                            self.buf = chunk;
                            self.pos = 0;
                        }
                    }
                }
            }
        }
        struct ChanWriter(mpsc::UnboundedSender<Vec<u8>>);
        impl AsyncWrite for ChanWriter {
            fn poll_write(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                self.0
                    .unbounded_send(buf.to_vec())
                    .map(|()| buf.len())
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
                    .into()
            }
            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                self.0.close_channel();
                Poll::Ready(Ok(()))
            }
        }

        let (to_client, from_peer) = mpsc::unbounded();
        let (to_peer, from_client) = mpsc::unbounded();
        let mut client = Client::open(ByteStreams::new(
            ChanWriter(to_peer),
            ChanReader {
                rx: from_peer,
                buf: Vec::new(),
                pos: 0,
            },
        ))
        .await
        .unwrap();
        let mut p_in = BufReader::new(ChanReader {
            rx: from_client,
            buf: Vec::new(),
            pos: 0,
        });
        to_client
            .unbounded_send(
                format!(
                    "{}\n",
                    json!({
                        "jsonrpc": "2.0",
                        "id": 77,
                        "method": "session/request_permission",
                        "params": {
                            "sessionId": "ses_cancel",
                            "toolCall": {"toolCallId": "toolu_pending"},
                            "options": [{"optionId": "allow", "kind": "allow_once"}]
                        }
                    })
                )
                .into_bytes(),
            )
            .unwrap();
        let incoming = client.incoming.recv().await.unwrap();
        super::cancel_incoming_request(incoming);
        let mut line = String::new();
        assert_ne!(p_in.read_line(&mut line).await.unwrap(), 0);
        let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            reply,
            json!({"jsonrpc": "2.0", "id": 77, "result": {"outcome": {"outcome": "cancelled"}}})
        );
        client.close().await.unwrap();
    }

    #[test]
    fn session_request_always_disables_native_tools_and_defaults_to_override_system_prompt() {
        let dir = Path::new("/tmp/ycoding-claude-fixture");
        let mcp = vec![schema::McpServer::Stdio(schema::McpServerStdio::new(
            "ycoding",
            "/bin/echo",
        ))];
        let with_tools = serde_json::to_value(session_request(
            dir,
            Some("claude-sonnet-4-6"),
            Some("medium"),
            Some("YCoding system prompt"),
            false,
            true,
            mcp.clone(),
        ))
        .unwrap();
        let opts = &with_tools["_meta"]["claudeCode"]["options"];
        assert_eq!(opts["tools"], json!([]));
        assert_eq!(opts["skills"], json!([]));
        assert_eq!(opts["settingSources"], json!([]));
        assert_eq!(opts["strictMcpConfig"], json!(true));
        assert_eq!(opts["allowDangerouslySkipPermissions"], json!(false));
        assert_eq!(opts["persistSession"], json!(false));
        assert_eq!(opts["promptSuggestions"], json!(false));
        assert_eq!(opts["settings"]["disableAllHooks"], json!(true));
        assert_eq!(opts["verbatimPrompts"], json!(true));
        assert_eq!(opts["allowedTools"], json!([format!("{PREFIX}*")]));
        assert!(opts.get("disallowedTools").is_none());
        assert_eq!(with_tools["systemPrompt"]["mode"], json!("override"));
        assert!(with_tools["_meta"].get("systemPrompt").is_none());

        let without_tools = serde_json::to_value(session_request(
            dir,
            Some("claude-sonnet-4-6"),
            None,
            Some("YCoding system prompt"),
            false,
            false,
            mcp,
        ))
        .unwrap();
        let no_tool_opts = &without_tools["_meta"]["claudeCode"]["options"];
        assert_eq!(no_tool_opts["tools"], json!([]));
        assert_eq!(no_tool_opts["disallowedTools"], json!(["*"]));
        assert!(no_tool_opts.get("allowedTools").is_none());
    }

    #[test]
    fn version_accepts_semver_prerelease_and_build_metadata() {
        assert_eq!(version("0.114.0"), Some((0, 114, 0)));
        assert_eq!(version("0.114.0-rc.1"), Some((0, 114, 0)));
        assert_eq!(version("0.114.0+meta.1"), Some((0, 114, 0)));
        assert_eq!(version("0.114.0-alpha.1+build.2"), Some((0, 114, 0)));
        for invalid in [
            "",
            "0.114",
            "0.114.0.1",
            "0.114.0-",
            "0.114.0+",
            "0.114.-rc.1",
            "0.114.0x",
            "-0.114.0",
            "0.114.0.1-rc.1",
        ] {
            assert_eq!(version(invalid), None, "{invalid}");
        }
    }
}
