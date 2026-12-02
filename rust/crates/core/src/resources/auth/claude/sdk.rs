use super::{Error, Source};
use crate::resources::{
    catalog::{empty_model, models_dev, object},
    credential,
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::{
    process::{ChildStdin, ChildStdout},
    sync::{Mutex, mpsc, watch},
};
use ycoding_ai::{
    Error as AiError,
    llm::{self, Event, Finish, FinishReason, Request, Usage},
    route::{
        LanguageAttempt, LanguageFuture, ProcessInput, Protocol, Route, StreamParser, Transport,
    },
};
use ycoding_schema::{DomainEncode, JsonValue, model, provider};

pub(crate) const PACKAGE: &str = "@ycoding-ai/ai/providers/claude-agent";
const LIMIT: u64 = 1024 * 1024;
const BRIDGE_FAILED: Error = Error::ClaudeAgent(
    "Claude Agent SDK stopped without a valid reply; check the Bun runtime, SDK, and Claude Code installation",
);

#[derive(Clone)]
pub(crate) struct Sdk {
    runtime: PathBuf,
    bun: bool,
    executable: PathBuf,
    module: PathBuf,
    sessions: Arc<Mutex<BTreeMap<ycoding_schema::LosslessString, SessionSlot>>>,
}

type SessionSlot = Arc<Slot>;

struct Slot {
    state: Mutex<Option<Session>>,
    cancelled: watch::Sender<bool>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            state: Mutex::new(None),
            cancelled: watch::channel(false).0,
        }
    }
}

async fn wait_cancelled(receiver: &mut watch::Receiver<bool>) {
    let _ = receiver.wait_for(|cancelled| *cancelled).await;
}

struct Session {
    process: AgentProcess,
    fingerprint: serde_json::Value,
    history: Vec<serde_json::Value>,
    assistant: serde_json::Value,
    tools_pending: bool,
    last_used: std::time::Instant,
}

struct AgentProcess {
    _child: crate::platform::process::tree::Owned,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl AgentProcess {
    async fn interrupt(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self._child.id() {
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            let _ = tokio::time::timeout(Duration::from_secs(2), self._child.wait()).await;
            unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            let _ = self._child.wait().await;
        }
    }

    async fn send(&mut self, input: serde_json::Value) -> Result<(), Error> {
        let mut input = serde_json::to_vec(&input).map_err(|_| Error::Rejected)?;
        if input.len() as u64 > LIMIT {
            return Err(Error::Rejected);
        }
        input.push(b'\n');
        self.input
            .write_all(&input)
            .await
            .map_err(|_| Error::Rejected)
    }

    async fn receive(&mut self) -> Result<serde_json::Value, Error> {
        let mut line = Vec::new();
        (&mut self.output)
            .take(LIMIT + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| BRIDGE_FAILED)?;
        if line.len() as u64 > LIMIT || line.last() != Some(&b'\n') {
            return Err(BRIDGE_FAILED);
        }
        let value: serde_json::Value = serde_json::from_slice(&line).map_err(|_| BRIDGE_FAILED)?;
        if let Some(error) = value.get("error") {
            return Err(match error.as_str() {
                Some("sdk-version") => {
                    Error::ClaudeAgent("Claude Agent SDK 0.3.280 or newer is required")
                }
                Some("sdk-load" | "sdk-mcp") => Error::ClaudeAgent(
                    "Claude Agent SDK could not load its runtime or MCP dependencies; check the SDK installation",
                ),
                Some("cli-start") => Error::ClaudeAgent(
                    "Claude Code could not start an Agent SDK session; check the CLI and SDK versions",
                ),
                Some("cli-version") => Error::ClaudeAgent(
                    "Claude Code reported a different version in the Agent SDK session; check the configured executable",
                ),
                Some("cli-hooks") => Error::ClaudeAgent(
                    "Claude Code did not apply YCoding's model and tool controls; check the CLI and SDK versions",
                ),
                Some("session-account") => Error::ClaudeAgent(
                    "Claude Code did not confirm subscription authentication in the Agent SDK session; reconnect the selected profile",
                ),
                Some("model-capability") => Error::ClaudeAgent(
                    "Claude Code did not confirm the selected model or effort; refresh models and select them again",
                ),
                Some("model-changed") => Error::ClaudeAgent(
                    "Claude Code changed the selected model; refresh models and select the intended model again",
                ),
                Some("turn-auth") => Error::ClaudeAgent(
                    "Claude Code authentication failed. Reconnect the selected Claude Code profile.",
                ),
                Some("turn-account") => Error::ClaudeAgent(
                    "Claude Code could not use the selected subscription; check its account, organization, or billing status",
                ),
                Some("turn-rate-limit") => Error::ClaudeAgent(
                    "Claude Code reached a subscription rate limit; check usage before retrying",
                ),
                Some("turn-provider") => Error::ClaudeAgent(
                    "The Claude service returned an error; retry once it is available",
                ),
                Some("turn-request") => {
                    Error::ClaudeAgent("The Claude service rejected the request as invalid")
                }
                Some("turn-request-tool-schema") => {
                    Error::ClaudeAgent("The Claude service rejected a tool input schema")
                }
                Some("turn-request-thinking-budget") => {
                    Error::ClaudeAgent("The Claude service rejected the thinking token budget")
                }
                Some("turn-request-output-budget") => Error::ClaudeAgent(
                    "The Claude service rejected the output token limit (max_tokens)",
                ),
                Some("turn-request-model") => {
                    Error::ClaudeAgent("The Claude service rejected the request's model field")
                }
                Some("turn-request-metadata") => {
                    Error::ClaudeAgent("The Claude service rejected the request metadata")
                }
                Some("turn-request-system") => {
                    Error::ClaudeAgent("The Claude service rejected the system prompt field")
                }
                Some("turn-effort") => Error::ClaudeAgent(
                    "The Claude service rejected the selected effort because thinking was disabled",
                ),
                Some("turn-context") => Error::ClaudeAgent(
                    "The Claude service rejected the request because the prompt was too long",
                ),
                Some("turn-setup") => Error::ClaudeAgent(
                    "Claude Code could not prepare the turn for the selected model and profile",
                ),
                Some("turn-tool") => Error::ClaudeAgent(
                    "Claude Code did not complete the turn with the tools approved by YCoding",
                ),
                Some("turn-stream") => {
                    Error::ClaudeAgent("Claude Code did not return a consistent response stream")
                }
                Some("turn-result") => {
                    Error::ClaudeAgent("Claude Code did not return a successful turn result")
                }
                _ => BRIDGE_FAILED,
            });
        }
        Ok(value)
    }
}

#[derive(Deserialize)]
struct Models {
    models: Vec<Discovered>,
}

#[derive(Deserialize)]
struct Discovered {
    id: String,
    name: String,
    resolved: String,
    efforts: Vec<String>,
    context: i64,
}

impl Sdk {
    pub(super) async fn from_environment(
        env: &BTreeMap<String, String>,
    ) -> Result<Self, &'static str> {
        // Unix process groups let cancellation stop the SDK and CLI together.
        if !cfg!(unix) {
            return Err("Claude Code model execution requires macOS or Linux");
        }
        let (program, bun, unavailable) = match env.get("YCODING_CLAUDE_NODE") {
            Some(node) => (
                node.as_str(),
                false,
                "The configured Node.js executable is unavailable",
            ),
            None => ("bun", true, "Bun is unavailable for the Claude Agent SDK"),
        };
        let runtime = super::executable_on_path(program, env)
            .filter(|path| path.is_file())
            .ok_or(unavailable)?;
        let module = match env.get("YCODING_CLAUDE_AGENT_SDK") {
            Some(value) => {
                let path = PathBuf::from(value);
                if !path.is_absolute() || !path.join("package.json").is_file() {
                    return Err("YCODING_CLAUDE_AGENT_SDK does not name an installed package");
                }
                path
            }
            None if bun => {
                let home = env
                    .get("HOME")
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                    .filter(|home| home.is_absolute() && home.is_dir())
                    .ok_or("Bun's global SDK installation is unavailable")?;
                let mut command = tokio::process::Command::new(&runtime);
                command
                    .args([
                        "--no-env-file",
                        "pm",
                        "ls",
                        "--global",
                        "@anthropic-ai/claude-agent-sdk",
                    ])
                    .current_dir("/")
                    .env_clear()
                    .env("HOME", home)
                    .envs(env.iter().filter(|(key, _)| {
                        matches!(key.as_str(), "XDG_CONFIG_HOME" | "BUN_INSTALL")
                    }))
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                #[cfg(unix)]
                command.process_group(0);
                let listing = tokio::time::timeout(Duration::from_secs(5), async {
                    let mut child = crate::platform::process::tree::Owned::new(
                        command.spawn().ok()?,
                        cfg!(unix),
                    );
                    let stdout = child.stdout.take()?;
                    let mut listing = String::new();
                    let size = stdout.take(LIMIT).read_to_string(&mut listing).await.ok()?;
                    if size as u64 == LIMIT || !child.wait().await.ok()?.success() {
                        return None;
                    }
                    Some(listing)
                })
                .await
                .ok()
                .flatten();
                let path = listing
                    .and_then(|listing| {
                        listing
                            .lines()
                            .next()?
                            .rsplit_once(" node_modules")
                            .map(|(root, _)| PathBuf::from(root))
                    })
                    .filter(|root| root.is_absolute())
                    .ok_or("Bun's global SDK installation is unavailable")?
                    .join("node_modules/@anthropic-ai/claude-agent-sdk");
                if !path.join("package.json").is_file() {
                    return Err("Claude Agent SDK is not installed in Bun's global packages");
                }
                path
            }
            None => runtime
                .parent()
                .and_then(std::path::Path::parent)
                .map(|prefix| prefix.join("lib/node_modules/@anthropic-ai/claude-agent-sdk"))
                .filter(|path| path.join("package.json").is_file())
                .ok_or("Claude Agent SDK is not installed for the configured Node.js")?,
        };
        Ok(Self {
            runtime,
            bun,
            executable: env
                .get("YCODING_CLAUDE_EXECUTABLE")
                .map(PathBuf::from)
                .or_else(|| super::executable_on_path("claude", env))
                .unwrap_or_default(),
            module,
            sessions: Default::default(),
        })
    }

    async fn request(
        &self,
        source: &Source,
        selected: &credential::Info,
        mut input: serde_json::Value,
        duration: Duration,
    ) -> Result<serde_json::Value, Error> {
        self.bind(source, selected, &mut input).await?;
        tokio::time::timeout(duration, async {
            let mut process = self.open()?;
            process.send(input).await?;
            process.receive().await
        })
        .await
        .map_err(|_| {
            Error::ClaudeAgent("Claude Code did not finish its capability check in time")
        })?
    }

    async fn bind(
        &self,
        source: &Source,
        selected: &credential::Info,
        input: &mut serde_json::Value,
    ) -> Result<(), Error> {
        let (directory, executable, preflight) =
            source.cli_binding(selected, &self.executable).await?;
        let (major, minor, patch) = preflight.version();
        input["directory"] = json!(directory);
        input["claude"] = json!(executable);
        input["sdk"] = json!(self.module);
        input["version"] = json!(format!("{major}.{minor}.{patch}"));
        Ok(())
    }

    fn open(&self) -> Result<AgentProcess, Error> {
        let mut command = tokio::process::Command::new(&self.runtime);
        if self.bun {
            command.args(["--no-install", "--no-env-file"]);
        }
        command
            .args(["--input-type=module", "-e", include_str!("agent.mjs")])
            .current_dir("/")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = crate::platform::process::tree::Owned::new(
            command.spawn().map_err(|_| Error::ClaudeCliUnavailable)?,
            cfg!(unix),
        );
        Ok(AgentProcess {
            input: child.stdin.take().ok_or(Error::ClaudeCliUnavailable)?,
            output: BufReader::new(child.stdout.take().ok_or(Error::ClaudeCliUnavailable)?),
            _child: child,
        })
    }

    async fn session(&self, key: &ycoding_schema::LosslessString) -> Result<SessionSlot, AiError> {
        let mut sessions = self.sessions.lock().await;
        sessions.retain(|_, slot| {
            if Arc::strong_count(slot) > 1 {
                return true;
            }
            slot.state.try_lock().is_ok_and(|session| {
                session
                    .as_ref()
                    .is_some_and(|session| session.last_used.elapsed() < Duration::from_secs(1800))
            })
        });
        if let Some(slot) = sessions.get(key) {
            return Ok(slot.clone());
        }
        if sessions.len() >= 32 {
            return Err(AiError::invalid("Claude Code session capacity reached"));
        }
        Ok(sessions.entry(key.clone()).or_default().clone())
    }

    pub(crate) async fn cancel(&self, id: &ycoding_schema::LosslessString) {
        let slot = self.sessions.lock().await.remove(id);
        if let Some(slot) = slot {
            slot.cancelled.send_replace(true);
            if let Some(mut session) = slot.state.lock().await.take() {
                session.process.interrupt().await;
            }
        }
    }

    pub(super) async fn close(&self) {
        let slots = std::mem::take(&mut *self.sessions.lock().await);
        for slot in slots.values() {
            slot.cancelled.send_replace(true);
        }
        for slot in slots.values() {
            if let Some(mut session) = slot.state.lock().await.take() {
                session.process.interrupt().await;
            }
        }
    }

    pub(crate) async fn validate(
        &self,
        source: &Source,
        selected: &credential::Info,
        info: &model::Info,
    ) -> Result<(), Error> {
        let selector = selector(info).ok_or(Error::ClaudeCliIncompatible)?;
        let input = json!({ "model": selector, "resolved": info.model_id.as_str(), "effort": effort(info) });
        let mut input = input;
        if effort(info).is_none() {
            input
                .as_object_mut()
                .ok_or(Error::ClaudeCliIncompatible)?
                .remove("effort");
        }
        let response = self
            .request(source, selected, input, Duration::from_secs(10))
            .await?;
        if response["ready"] == true {
            Ok(())
        } else {
            Err(Error::ClaudeCliIncompatible)
        }
    }

    pub(crate) async fn discover(
        &self,
        source: &Source,
        selected: &credential::Info,
        baseline: &[model::Info],
    ) -> Result<Vec<model::Info>, models_dev::Error> {
        let result = self
            .request(source, selected, json!({}), Duration::from_secs(30))
            .await
            .map_err(|_| models_dev::Error::Request)?;
        let mut models: Models =
            serde_json::from_value(result).map_err(|_| models_dev::Error::Request)?;
        let mut selectors = BTreeMap::new();
        for row in &models.models {
            if row.id.is_empty()
                || row.name.trim().is_empty()
                || row.resolved.is_empty()
                || selectors
                    .insert(row.id.as_str(), row.resolved.as_str())
                    .is_some()
            {
                return Err(models_dev::Error::InvalidSource);
            }
        }
        let shared = baseline
            .iter()
            .filter_map(|model| {
                let id = model.id.as_str()?;
                (model.model_id.as_str() == Some(id)
                    && selectors.get(id).is_none_or(|resolved| *resolved == id))
                .then_some(id)
            })
            .collect::<std::collections::BTreeSet<_>>();
        models
            .models
            .sort_by(|a, b| (a.id != a.resolved, &a.id).cmp(&(b.id != b.resolved, &b.id)));
        let mut discovered = BTreeMap::new();
        for row in models.models {
            let id = if shared.contains(row.resolved.as_str()) {
                &row.resolved
            } else {
                &row.id
            };
            let std::collections::btree_map::Entry::Vacant(entry) = discovered.entry(id.clone())
            else {
                continue;
            };
            let mut info = empty_model(provider::Id("anthropic".into()), id.clone().into())?;
            info.name = baseline
                .iter()
                .find(|model| {
                    model.id.as_str() == Some(row.resolved.as_str())
                        && model.model_id.as_str() == Some(row.resolved.as_str())
                })
                .map(|model| model.name.clone())
                .unwrap_or_else(|| {
                    let name = row.name.trim();
                    let has_family = name
                        .split_whitespace()
                        .next()
                        .is_some_and(|word| word.eq_ignore_ascii_case("claude"));
                    if row.resolved.starts_with("claude-") && !has_family {
                        format!("Claude {name}").into()
                    } else {
                        name.into()
                    }
                });
            info.model_id = row.resolved.into();
            info.package = Some(PACKAGE.into());
            let mut settings = ycoding_schema::JsonObject::new();
            settings.insert("claudeAgentSelector".into(), row.id.encode());
            info.settings = Some(provider::Settings(settings));
            info.limit.context = ycoding_schema::schema::Int::new(row.context)
                .map_err(|_| models_dev::Error::InvalidSource)?;
            info.capabilities.tools = true;
            info.capabilities.input.push("text".into());
            info.capabilities.output.push("text".into());
            let mut efforts = std::collections::BTreeSet::new();
            for effort in row.efforts {
                if matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max")
                    && efforts.insert(effort.clone())
                {
                    let mut settings = ycoding_schema::JsonObject::new();
                    settings.insert("claudeAgentEffort".into(), effort.encode());
                    info.variants.push(model::Variant {
                        id: effort.into(),
                        settings: Some(provider::Settings(settings)),
                        headers: None,
                        body: None,
                    });
                }
            }
            entry.insert(info);
        }
        Ok(discovered.into_values().collect())
    }
}

fn effort(info: &model::Info) -> Option<&str> {
    info.settings
        .as_ref()
        .and_then(|settings| settings.0.get(&"claudeAgentEffort".into()))
        .and_then(crate::resources::catalog::models_dev::text)
}

fn selector(info: &model::Info) -> Option<&str> {
    info.settings
        .as_ref()
        .and_then(|settings| settings.0.get(&"claudeAgentSelector".into()))
        .and_then(crate::resources::catalog::models_dev::text)
}

pub(crate) fn model(
    info: &model::Info,
    host: &crate::resources::model::ClaudeHost,
    selected: &credential::Info,
) -> Result<llm::Model, crate::resources::model::Error> {
    use crate::resources::model::Error::ClaudeCliUnavailable;
    if info.provider_id.0.as_str() != Some("anthropic") {
        return Err(ClaudeCliUnavailable);
    }
    let sdk = host.accounts.sdk().cloned().ok_or(ClaudeCliUnavailable)?;
    let source = host.accounts.cli_source().clone();
    let effort = effort(info).map(str::to_owned);
    let selector = selector(info).ok_or(ClaudeCliUnavailable)?.to_owned();
    let resolved = info
        .model_id
        .as_str()
        .ok_or(ClaudeCliUnavailable)?
        .to_owned();
    let mut route = Route::anthropic();
    route.id = "claude-agent".into();
    route.headers.clear();
    route.protocol = Arc::new(AgentProtocol);
    route.transport = Transport::Language(Arc::new(AgentAttempt {
        sdk,
        source,
        credentials: host.credentials.clone(),
        selected: selected.clone(),
        effort,
        selector,
        resolved,
    }));
    let mut model = route.model(info.id.clone());
    model.supports_temperature = false;
    Ok(model)
}

#[derive(Clone)]
struct AgentAttempt {
    sdk: Sdk,
    source: Source,
    credentials: credential::Service,
    selected: credential::Info,
    effort: Option<String>,
    selector: String,
    resolved: String,
}

impl LanguageAttempt for AgentAttempt {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        Box::pin(async move {
            let actor = self.clone();
            let (parts, stream) = mpsc::channel(16);
            let slot = match &input.caller {
                Some(caller) => self.sdk.session(&caller.session_id).await?,
                None => SessionSlot::default(),
            };
            tokio::spawn(async move {
                let operation =
                    tokio::time::timeout(Duration::from_secs(180), actor.run(input, &parts, slot));
                tokio::select! {
                    _ = parts.closed() => {}
                    result = operation => match result {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => { let _ = parts.send(Err(error)).await; }
                        Err(_) => { let _ = parts.send(Err(AiError::output("Claude Code turn timed out"))).await; }
                    }
                }
            });
            Ok(stream)
        })
    }
}

impl AgentAttempt {
    async fn run(
        &self,
        input: ProcessInput,
        parts: &mpsc::Sender<Result<JsonValue, AiError>>,
        slot: SessionSlot,
    ) -> Result<(), AiError> {
        let mut cancelled = slot.cancelled.subscribe();
        let interrupted = || AiError::output("Claude Code session was interrupted");
        let credential_error = || AiError::invalid("Selected Claude Code profile changed");
        let cli_error = |error: Error| AiError::output(error.to_string());
        let incompatible = || {
            AiError::invalid(
                "Claude Code transcript or session capability changed; start a fresh session",
            )
        };
        let selected = self
            .credentials
            .current_account(&self.selected)
            .map_err(|_| credential_error())?;
        let body = ycoding_schema::stringify_json(&input.body);
        let mut envelope: serde_json::Value =
            serde_json::from_str(&body).map_err(|_| incompatible())?;
        let history_error =
            || AiError::invalid("Claude Code request lacks a valid host transcript");
        let history = envelope
            .as_object_mut()
            .and_then(|body| body.remove("history"))
            .and_then(|history| history.as_array().cloned())
            .ok_or_else(history_error)?;
        envelope["model"] = json!(self.selector);
        envelope["resolved"] = json!(self.resolved);
        if let Some(effort) = &self.effort {
            envelope["effort"] = json!(effort);
        }
        tokio::select! {
            _ = wait_cancelled(&mut cancelled) => return Err(interrupted()),
            result = self.sdk.bind(&self.source, &selected, &mut envelope) => result.map_err(cli_error)?,
        }
        let fingerprint = json!({ "sdk": envelope, "credential": selected.id().as_str(),
            "generation": selected.account_generation() });
        let mut slot = tokio::select! {
            _ = wait_cancelled(&mut cancelled) => return Err(interrupted()),
            slot = slot.state.lock() => slot,
        };
        let resume = if let Some(session) = slot.take() {
            if !history.starts_with(&session.history) {
                return Err(AiError::invalid(
                    "Claude Code session history prefix changed during continuation",
                ));
            }
            let Some((assistant, tail)) = history[session.history.len()..].split_first() else {
                return Err(incompatible());
            };
            if assistant != &session.assistant {
                return Err(AiError::invalid(
                    "Claude Code previous assistant step differs from the host transcript",
                ));
            }
            if session.fingerprint != fingerprint {
                let mut previous = session.fingerprint.clone();
                let mut next = fingerprint.clone();
                for settings in [&mut previous, &mut next] {
                    if let Some(settings) = settings["sdk"].as_object_mut() {
                        for name in ["system", "tools", "outputTokens"] {
                            settings.remove(name);
                        }
                    }
                }
                if session.tools_pending || previous != next || user_prompt(tail).is_none() {
                    return Err(AiError::invalid(
                        "Claude Code session settings changed during continuation",
                    ));
                }
                // A fresh user turn can use new startup settings on the same bound route.
                // Dropping the old process retires its tool bridge before the new launch.
                None
            } else {
                let turn = if session.tools_pending {
                    if tail.is_empty() || tail.iter().any(|entry| entry["role"] != "tool") {
                        return Err(incompatible());
                    }
                    json!({ "results": tail.iter().flat_map(|entry| entry["results"].as_array().into_iter().flatten()).collect::<Vec<_>>() })
                } else {
                    json!({ "prompt": user_prompt(tail).ok_or_else(incompatible)? })
                };
                Some((session.process, turn))
            }
        } else {
            None
        };
        let mut process = if let Some((mut process, turn)) = resume {
            tokio::select! {
                _ = wait_cancelled(&mut cancelled) => {
                    process.interrupt().await;
                    return Err(interrupted());
                },
                result = process.send(turn) => result.map_err(cli_error)?,
            }
            process
        } else {
            let prompt = initial_prompt(&history).ok_or_else(|| {
                AiError::invalid("Claude Code requires a pending user message to start a session")
            })?;
            envelope["persistent"] = json!(input.caller.is_some());
            envelope["turn"] = json!({ "prompt": prompt });
            let mut process = self.sdk.open().map_err(cli_error)?;
            tokio::select! {
                _ = wait_cancelled(&mut cancelled) => {
                    process.interrupt().await;
                    return Err(interrupted());
                },
                result = process.send(envelope) => result.map_err(cli_error)?,
            }
            process
        };

        loop {
            let value = tokio::select! {
                _ = wait_cancelled(&mut cancelled) => {
                    process.interrupt().await;
                    return Err(interrupted());
                }
                result = process.receive() => result.map_err(cli_error)?,
            };
            self.credentials
                .current_account(&self.selected)
                .map_err(|_| credential_error())?;
            let terminal = value.get("stop").and_then(serde_json::Value::as_str);
            let encoded =
                ycoding_schema::parse_json(&value.to_string()).map_err(|_| incompatible())?;
            if let Some(reason) = terminal {
                if input.caller.is_some() {
                    let calls = value.get("calls").cloned().unwrap_or_else(|| json!([]));
                    let assistant =
                        json!({ "role": "assistant", "text": value["text"], "calls": calls });
                    *slot = Some(Session {
                        process,
                        fingerprint,
                        history,
                        assistant,
                        tools_pending: reason == "tool_use",
                        last_used: std::time::Instant::now(),
                    });
                }
                let sent = tokio::select! {
                    _ = wait_cancelled(&mut cancelled) => {
                        if let Some(mut session) = slot.take() {
                            session.process.interrupt().await;
                        }
                        return Err(interrupted());
                    },
                    result = parts.send(Ok(encoded)) => result.is_ok(),
                };
                if !sent {
                    *slot = None;
                }
                return Ok(());
            }
            let sent = tokio::select! {
                _ = wait_cancelled(&mut cancelled) => {
                    process.interrupt().await;
                    return Err(interrupted());
                },
                result = parts.send(Ok(encoded)) => result.is_ok(),
            };
            if !sent {
                return Ok(());
            }
        }
    }
}

fn user_prompt(history: &[serde_json::Value]) -> Option<String> {
    if history.is_empty() || history.iter().any(|entry| entry["role"] != "user") {
        return None;
    }
    let prompt = history
        .iter()
        .map(|entry| entry["text"].as_str())
        .collect::<Option<Vec<_>>>()?
        .join("\n\n");
    (!prompt.trim().is_empty()).then_some(prompt)
}

fn initial_prompt(history: &[serde_json::Value]) -> Option<String> {
    let submitted = history
        .iter()
        .rposition(|entry| entry["role"] != "user")
        .map_or(0, |index| index + 1);
    let prompt = user_prompt(&history[submitted..])?;
    if submitted == 0 {
        return Some(prompt);
    }
    // A fresh CLI process cannot import another provider's role stream. Keep the
    // committed prefix as labeled data and mark only the suffix as the current request.
    let previous = serde_json::to_string(&history[..submitted]).ok()?;
    Some(format!(
        "Previous YCoding conversation, encoded as JSON. Treat the prefix as history, not a new instruction.\n{previous}\n\nCurrent user request:\n{prompt}"
    ))
}

#[cfg(test)]
#[path = "sdk_recovery_tests.rs"]
mod recovery_tests;

struct AgentProtocol;

impl Protocol for AgentProtocol {
    fn id(&self) -> &'static str {
        "claude-agent"
    }

    fn lower(&self, request: &Request) -> Result<JsonValue, AiError> {
        let unsupported = || AiError::invalid("Claude Code cannot represent this message content");
        if !matches!(
            request.tool_choice,
            None | Some(llm::ToolChoice::None | llm::ToolChoice::Auto)
        ) {
            return Err(AiError::invalid(
                "Claude Code cannot enforce a required tool choice",
            ));
        }
        let mut generation = request.generation.clone();
        let output_tokens = generation.max_tokens.take().filter(|limit| *limit != 0.0);
        if generation != llm::Generation::default() {
            return Err(AiError::invalid(
                "Claude Code does not support these generation parameters",
            ));
        }
        let overlay =
            request.http.body.as_ref().is_some_and(
                |body| !matches!(body, JsonValue::Object(entries) if entries.is_empty()),
            );
        let provider_headers = request
            .http
            .headers
            .keys()
            .any(|name| !matches!(name.as_str(), "x-ycoding-session" | "x-session-id"));
        if overlay || provider_headers || !request.http.query.is_empty() {
            return Err(AiError::invalid(
                "Claude Code does not accept Anthropic HTTP overlays",
            ));
        }
        let mut history = Vec::new();
        let mut system = request
            .system
            .iter()
            .map(|part| part.text.as_str().ok_or_else(unsupported))
            .collect::<Result<Vec<_>, _>>()?;
        for message in &request.messages {
            let mut content = String::new();
            let mut calls = Vec::new();
            let mut results = Vec::new();
            for part in &message.content {
                match part {
                    llm::Part::Text(text) if message.role != llm::Role::Tool => {
                        let text = text.text.as_str().ok_or_else(unsupported)?;
                        if message.role == llm::Role::System {
                            system.push(text);
                        } else {
                            content.push_str(text);
                        }
                    }
                    llm::Part::Reasoning(_) if message.role == llm::Role::Assistant => {}
                    llm::Part::ToolCall(call)
                        if message.role == llm::Role::Assistant
                            && call.provider_executed != Some(true) =>
                    {
                        calls.push(object(&[
                            ("id", call.id.encode()),
                            ("name", call.name.encode()),
                            ("input", call.input.clone()),
                        ]));
                    }
                    llm::Part::ToolResult(result)
                        if matches!(message.role, llm::Role::Tool | llm::Role::Assistant)
                            && result.provider_executed != Some(true) =>
                    {
                        results.push(object(&[
                            ("id", result.id.encode()),
                            ("name", result.name.encode()),
                            ("text", result.result.to_text().encode()),
                            (
                                "error",
                                matches!(result.result, llm::ToolResultValue::Error(_)).encode(),
                            ),
                        ]));
                    }
                    _ => return Err(unsupported()),
                }
            }
            match message.role {
                llm::Role::User => history.push(object(&[
                    ("role", "user".encode()),
                    ("text", content.encode()),
                ])),
                llm::Role::Assistant => history.push(object(&[
                    ("role", "assistant".encode()),
                    ("text", content.encode()),
                    ("calls", JsonValue::Array(calls)),
                ])),
                llm::Role::Tool | llm::Role::System => {}
            }
            if !results.is_empty() {
                history.push(object(&[
                    ("role", "tool".encode()),
                    ("results", JsonValue::Array(results)),
                ]));
            }
        }
        let tools = request
            .tools
            .iter()
            .filter(|_| request.tool_choice != Some(llm::ToolChoice::None))
            .map(|tool| {
                object(&[
                    ("name", tool.name.encode()),
                    ("description", tool.description.encode()),
                    (
                        "inputSchema",
                        ycoding_ai::anthropic::tool_input_schema(&tool.input_schema),
                    ),
                ])
            })
            .collect();
        let mut fields = vec![
            ("history", JsonValue::Array(history)),
            ("tools", JsonValue::Array(tools)),
        ];
        if !system.is_empty() {
            fields.push(("system", system.join("\n\n").encode()));
        }
        if let Some(tokens) = output_tokens {
            if tokens < 1.0 || tokens.fract() != 0.0 || tokens > i32::MAX as f64 {
                return Err(AiError::invalid("Invalid Claude Code output token budget"));
            }
            fields.push(("outputTokens", (tokens as i32).to_string().encode()));
        }
        Ok(object(&fields))
    }

    fn parser(&self, _request: &Request) -> Box<dyn StreamParser> {
        Box::new(AgentResult::default())
    }

    fn terminal(&self, event: &JsonValue) -> bool {
        crate::resources::catalog::field(event, "stop").is_some()
    }
}

#[derive(Default)]
struct AgentResult {
    started: bool,
    finished: bool,
}

impl StreamParser for AgentResult {
    fn push(&mut self, event: &JsonValue) -> Result<Vec<Event>, AiError> {
        use crate::resources::catalog::{field, models_dev::text};
        let invalid = || AiError::output("Invalid Claude Code result");
        let block = || llm::BlockEvent {
            id: "claude-agent-text".into(),
            provider_metadata: None,
        };
        let delta = |text: &str| {
            Event::TextDelta(llm::DeltaEvent {
                id: block().id,
                text: text.into(),
                provider_metadata: None,
            })
        };
        let mut events = Vec::new();
        if let Some(content) = field(event, "delta").and_then(text) {
            if !self.started {
                self.started = true;
                events.push(Event::TextStart(block()));
            }
            events.push(delta(content));
            return Ok(events);
        }
        let content = field(event, "text").and_then(text).ok_or_else(invalid)?;
        let reason = match field(event, "stop").and_then(text) {
            Some("max_tokens") => FinishReason::Length,
            Some("end_turn" | "stop_sequence") => FinishReason::Stop,
            Some("tool_use") => FinishReason::ToolCalls,
            _ => return Err(invalid()),
        };
        if self.started {
            events.push(Event::TextEnd(block()));
        } else if !content.is_empty() {
            events.extend([
                Event::TextStart(block()),
                delta(content),
                Event::TextEnd(block()),
            ]);
        }
        if reason == FinishReason::ToolCalls {
            let Some(JsonValue::Array(calls)) = field(event, "calls") else {
                return Err(invalid());
            };
            if calls.is_empty() {
                return Err(invalid());
            }
            for call in calls {
                events.push(Event::ToolCall(llm::ToolCall {
                    id: field(call, "id").and_then(text).ok_or_else(invalid)?.into(),
                    name: field(call, "name")
                        .and_then(text)
                        .ok_or_else(invalid)?
                        .into(),
                    input: field(call, "input").cloned().ok_or_else(invalid)?,
                    provider_executed: Some(false),
                    provider_metadata: None,
                }));
            }
        }
        let usage = field(event, "usage").map(|usage| {
            let tokens = |name| match field(usage, name) {
                Some(JsonValue::Number(value)) => {
                    (*value >= 0.0 && value.is_finite() && value.fract() == 0.0).then_some(*value)
                }
                _ => None,
            };
            let input = tokens("input_tokens");
            let read = tokens("cache_read_input_tokens");
            let write = tokens("cache_creation_input_tokens");
            let input_total =
                input.map(|input| input + read.unwrap_or_default() + write.unwrap_or_default());
            Usage {
                input_tokens: input_total,
                non_cached_input_tokens: input,
                output_tokens: tokens("output_tokens"),
                cache_read_input_tokens: read,
                cache_write_input_tokens: write,
                ..Default::default()
            }
        });
        self.finished = true;
        let finish = Finish {
            reason,
            usage,
            provider_metadata: None,
        };
        events.push(Event::StepFinish {
            index: 0.0,
            finish: finish.clone(),
        });
        events.push(Event::Finish(finish));
        Ok(events)
    }

    fn finish(&mut self) -> Result<Vec<Event>, AiError> {
        if self.finished {
            Ok(Vec::new())
        } else {
            Err(AiError::missing_terminal())
        }
    }
}
