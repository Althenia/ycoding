use super::{Error, Source};
use crate::{
    resources::{
        acp::{self, Connected, Host, Spawn, client::Incoming},
        credential,
    },
    tools::context::{Context, policy::LeafPolicy},
};
use agent_client_protocol::{UntypedMessage, schema::ProtocolVersion, v1::schema};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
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

pub(super) struct Session {
    connection: Connected,
    id: schema::SessionId,
}

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Result<Self, Error> {
        let directory = std::env::temp_dir().canonicalize().map_err(|_| FAILED)?;
        let path =
            directory.join(crate::platform::identifier("ycoding-claude-").map_err(|_| FAILED)?);
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path).map_err(|_| FAILED)?;
        Ok(Self(path))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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

    fn spawn(&self, binding: &Binding, output_tokens: Option<&str>) -> Result<Spawn, Error> {
        let workspace = Arc::new(Workspace::new()?);
        let mut environment = self.environment.clone();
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
            ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK", "1"),
            ("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1"),
            ("ENABLE_TOOL_SEARCH", "false"),
        ] {
            environment.insert(key.to_owned(), value.to_owned());
        }
        if let Some(tokens) = output_tokens {
            environment.insert("CLAUDE_CODE_MAX_OUTPUT_TOKENS".into(), tokens.to_owned());
        }
        Ok(Spawn {
            executable: self.executable.clone(),
            args: Vec::new(),
            cwd: workspace.0.clone(),
            environment,
            lifetime: Some(workspace),
        })
    }

    pub async fn discover(&self, binding: &Binding) -> Result<Value, Error> {
        let spawn = self.spawn(binding, None)?;
        let request = session_request(&spawn.cwd, None, None, Vec::new());
        let inspected = acp::discover(&spawn, request, true).await.map_err(
            |error| match error {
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
            },
        )?;
        verify(inspected.initialization)?;
        if !inspected.auth_before.as_ref().is_some_and(subscription)
            || !inspected.auth_after.as_ref().is_some_and(subscription)
        {
            return Err(Error::ClaudeCliNonSubscription);
        }
        serde_json::to_value(inspected.session.config_options.unwrap_or_default())
            .map_err(|_| FAILED)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open(
        &self,
        binding: &Binding,
        model: &str,
        effort: Option<&str>,
        system: Option<&str>,
        output_tokens: Option<&str>,
        mcp: Vec<schema::McpServer>,
        launch: (&Context, LeafPolicy, PathBuf),
    ) -> Result<Session, Error> {
        let (context, policy, runtime) = launch;
        let spawn = self.spawn(binding, output_tokens)?;
        let request = session_request(&spawn.cwd, Some(model), system, mcp);
        let host = Host::new(spawn, runtime, policy);
        let connection = host.connect(context).await.map_err(|error| match error {
            acp::Error::Permission => {
                Error::ClaudeAgent("Claude Agent ACP launch was rejected by YCoding policy")
            }
            _ => FAILED,
        })?;
        let setup = tokio::time::timeout(Duration::from_secs(30), async {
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
            let mut options = vec![
                ("mode".to_owned(), "default".to_owned()),
                ("model".to_owned(), model.to_owned()),
            ];
            if let Some(effort) = effort {
                options.push(("effort".to_owned(), effort.to_owned()));
            }
            let _ = connection
                .client
                .configure(&id, &options, Some(config))
                .await
                .map_err(|_| {
                    Error::ClaudeAgent(
                        "Claude Code did not confirm the selected mode, model or effort",
                    )
                })?;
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
            Ok(Ok(id)) => Ok(Session { connection, id }),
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
    system: Option<&str>,
    mcp: Vec<schema::McpServer>,
) -> schema::NewSessionRequest {
    let mut options = json!({
        "tools":[], "skills":[], "settingSources":[], "strictMcpConfig":true,
        "allowDangerouslySkipPermissions":false, "persistSession":false, "promptSuggestions":false,
        "settings":{"disableAllHooks":true,"disableClaudeAiConnectors":true,"fallbackModel":[]},
        "extraArgs":{"disable-slash-commands":null}, "verbatimPrompts":true
    });
    if let Some(model) = model {
        options["settings"]["availableModels"] = json!([model]);
    }
    if mcp.is_empty() {
        options["disallowedTools"] = json!(["*"]);
    } else {
        options["allowedTools"] = json!([format!("{PREFIX}*")]);
    }
    let meta = json!({"claudeCode":{"options":options,"emitRawSDKMessages":[
        {"type":"stream_event"},{"type":"assistant"},{"type":"system"},{"type":"result"}
    ]}});
    let request = schema::NewSessionRequest::new(directory)
        .mcp_servers(mcp)
        .meta(meta.as_object().cloned());
    if model.is_some() {
        request.system_prompt(
            schema::SystemPrompt::new(vec![schema::ContentBlock::from(system.unwrap_or(""))])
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
    async fn request(&self, method: &str, params: Value) -> Result<Value, Error> {
        send_request(&self.connection, method, params).await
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
        if interrupt {
            let _ = self
                .connection
                .client
                .connection
                .send_notification(schema::CancelNotification::new(self.id.clone()));
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.request("session/close", json!({"sessionId":self.id})),
        )
        .await;
        self.connection.shutdown().await.map_err(|_| FAILED)
    }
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

#[cfg(test)]
mod tests {
    use super::version;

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
