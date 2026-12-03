use super::{Error, Source, adapter::Binding};
use crate::{
    resources::{
        acp::{client::LimitedRead, process::Process},
        credential,
    },
    tools::context::{Context, policy::LeafPolicy},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{ChildStdin, ChildStdout, Command},
};

const FAILED: Error =
    Error::ClaudeAgent("Claude Agent SDK could not open a verified Claude Code session");
const PROTOCOL: Error = Error::ClaudeAgent("Claude Agent SDK bridge returned an invalid response");
const STARTUP: Duration = Duration::from_secs(30);
const MAX_FRAME: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Adapter {
    executable: PathBuf,
    claude: PathBuf,
    environment: BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Open<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<&'a str>,
    pub tools: &'a [Value],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<&'a str>,
}

pub(super) struct Session {
    process: Process,
    input: ChildStdin,
    output: Lines<BufReader<LimitedRead<ChildStdout>>>,
    id: String,
    _workspace: Workspace,
    _reservation: Option<crate::process::guardrails::Reservation>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Frame {
    Event {
        message: Value,
    },
    Tool {
        id: String,
        name: String,
        arguments: Value,
    },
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
    pub fn locate(env: &BTreeMap<String, String>) -> Result<Option<Self>, &'static str> {
        if !cfg!(unix) {
            return Err("Claude Code model execution requires macOS or Linux");
        }
        let locate = |key, default| {
            super::executable_on_path(
                env.get(key)
                    .map(String::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or(default),
                env,
            )
        };
        let Some(executable) = locate("YCODING_CLAUDE_AGENT_BRIDGE", "ycoding-claude-agent-bridge")
        else {
            return if env.contains_key("YCODING_CLAUDE_AGENT_BRIDGE") {
                Err("Claude Agent SDK bridge is unavailable")
            } else {
                Ok(None)
            };
        };
        let claude =
            locate("YCODING_CLAUDE_EXECUTABLE", "claude").ok_or("Claude Code is unavailable")?;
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
        Ok(Some(Self {
            executable,
            claude,
            environment,
        }))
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
                "Claude Agent SDK requires Claude Code 2.1.328 or newer",
            ));
        }
        Ok(Binding {
            directory,
            executable,
            version: format!("{major}.{minor}.{patch}"),
        })
    }

    async fn start(
        &self,
        binding: &Binding,
        options: Open<'_>,
        launch: Option<(&Context, &LeafPolicy)>,
    ) -> Result<(Session, Value), Error> {
        let reservation = if let Some((context, policy)) = launch {
            let resources = vec![
                self.executable.to_string_lossy().into_owned().into(),
                binding.executable.to_string_lossy().into_owned().into(),
            ];
            let denied = || {
                Error::ClaudeAgent("Claude Agent SDK bridge launch was rejected by YCoding policy")
            };
            policy
                .assert(context, "shell", resources.clone(), resources.clone(), None)
                .await
                .map_err(|_| denied())?;
            Some(
                policy
                    .reserve(context, "shell", resources, None)
                    .await
                    .map_err(|_| denied())?,
            )
        } else {
            None
        };
        let workspace = Workspace::new()?;
        let mut command = Command::new(&self.executable);
        command
            .current_dir(&workspace.0)
            .env_clear()
            .envs(&self.environment)
            .env("CLAUDE_CONFIG_DIR", &binding.directory)
            .env("CLAUDE_AGENT_SDK_CLIENT_APP", "ycoding")
            .env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
            .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK", "1")
            .env("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1")
            .env("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1")
            .env("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1")
            .env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1")
            .env("CLAUDE_CODE_ENABLE_AWAY_SUMMARY", "0")
            .env("DISABLE_AUTO_COMPACT", "1")
            .env("ENABLE_TOOL_SEARCH", "false");
        let (process, input, output) = Process::spawn(&mut command).await.map_err(|_| FAILED)?;
        let mut session = Session {
            process,
            input,
            output: BufReader::new(LimitedRead::new(output)).lines(),
            id: String::new(),
            _workspace: workspace,
            _reservation: reservation,
        };
        let result = tokio::time::timeout(STARTUP, async {
            let mut request = serde_json::to_value(&options).map_err(|_| PROTOCOL)?;
            request["type"] = json!("open");
            request["executable"] = json!(binding.executable);
            session.send(request).await?;
            let ready = session.read().await?;
            if ready["type"] != "ready" || ready["version"] != binding.version {
                return Err(PROTOCOL);
            }
            if !subscription(&ready["account"]) {
                return Err(Error::ClaudeCliNonSubscription);
            }
            if options.model.is_some_and(|model| ready["model"] != model)
                || options
                    .effort
                    .is_some_and(|effort| !ready["effort"].is_null() && ready["effort"] != effort)
            {
                return Err(Error::ClaudeAgent(
                    "Claude Agent SDK did not confirm the selected model or effort",
                ));
            }
            let id = ready["sessionId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .ok_or(PROTOCOL)?;
            if options.resume.is_some_and(|resume| resume != id) {
                return Err(PROTOCOL);
            }
            session.id = id.to_owned();
            Ok(ready)
        })
        .await
        .unwrap_or(Err(Error::ClaudeAgent(
            "Claude Agent SDK bridge did not initialize in time",
        )));
        match result {
            Ok(ready) => Ok((session, ready)),
            Err(error) => {
                let _ = session.close(true).await;
                Err(error)
            }
        }
    }

    pub async fn discover(&self, binding: &Binding) -> Result<Value, Error> {
        let (session, ready) = self
            .start(
                binding,
                Open {
                    model: None,
                    effort: None,
                    system: None,
                    output_tokens: None,
                    tools: &[],
                    resume: None,
                },
                None,
            )
            .await?;
        session.close(false).await?;
        if !ready["models"].is_array() {
            return Err(PROTOCOL);
        }
        Ok(ready["models"].clone())
    }

    pub async fn open(
        &self,
        binding: &Binding,
        options: Open<'_>,
        context: &Context,
        policy: &LeafPolicy,
    ) -> Result<Session, Error> {
        self.start(binding, options, Some((context, policy)))
            .await
            .map(|(session, _)| session)
    }
}

impl Session {
    async fn send(&mut self, value: Value) -> Result<(), Error> {
        let mut line = serde_json::to_vec(&value).map_err(|_| PROTOCOL)?;
        if line.len() > MAX_FRAME {
            return Err(PROTOCOL);
        }
        line.push(b'\n');
        tokio::time::timeout(Duration::from_secs(10), async {
            self.input.write_all(&line).await.map_err(|_| PROTOCOL)?;
            self.input.flush().await.map_err(|_| PROTOCOL)
        })
        .await
        .map_err(|_| PROTOCOL)?
    }

    async fn read(&mut self) -> Result<Value, Error> {
        let line = self
            .output
            .next_line()
            .await
            .map_err(|_| PROTOCOL)?
            .ok_or(PROTOCOL)?;
        let value: Value = serde_json::from_str(&line).map_err(|_| PROTOCOL)?;
        if value["type"] == "error" {
            return Err(if value["kind"] == "authentication" {
                Error::ClaudeCliUnauthenticated
            } else {
                PROTOCOL
            });
        }
        Ok(value)
    }

    pub async fn prompt(&mut self, text: String) -> Result<(), Error> {
        self.send(json!({ "type": "prompt", "text": text })).await
    }

    pub async fn tool_result(&mut self, id: &str, text: &str, error: bool) -> Result<(), Error> {
        self.send(json!({ "type": "tool_result", "id": id, "text": text, "error": error }))
            .await
    }

    pub async fn next(&mut self) -> Result<Frame, Error> {
        let frame: Frame = serde_json::from_value(self.read().await?).map_err(|_| PROTOCOL)?;
        if let Frame::Event { message } = &frame {
            if message["session_id"].as_str() != Some(self.id.as_str()) {
                return Err(PROTOCOL);
            }
        }
        Ok(frame)
    }

    pub async fn close(mut self, interrupt: bool) -> Result<(), Error> {
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            self.send(json!({"type": "close", "interrupt": interrupt}))
                .await?;
            while self
                .output
                .next_line()
                .await
                .map_err(|_| PROTOCOL)?
                .is_some()
            {}
            Ok::<_, Error>(())
        })
        .await;
        drop(self.input);
        self.process.shutdown().await.map_err(|_| FAILED)
    }
}

fn subscription(account: &Value) -> bool {
    account["apiProvider"] == "firstParty"
        && matches!(account["apiKeySource"].as_str(), None | Some("none"))
        && matches!(account["tokenSource"].as_str(), None | Some("claude.ai"))
        && account["subscriptionType"].as_str().is_some_and(|plan| {
            let plan = plan.trim();
            !plan.is_empty()
                && !matches!(
                    plan.to_ascii_lowercase().as_str(),
                    "free"
                        | "claude free"
                        | "none"
                        | "unknown"
                        | "claude api"
                        | "api"
                        | "usage-based"
                )
        })
}
