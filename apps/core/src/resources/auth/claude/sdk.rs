use super::{
    Error, Source,
    adapter::{Adapter, Binding, PREFIX},
    bridge,
    stream::{Stream, invalid},
};
use crate::resources::catalog::object;
use crate::resources::{credential, provider_mcp};
use crate::tools::context::{Context, policy::LeafPolicy};
use agent_client_protocol::v1::schema;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, mpsc, watch},
    task::JoinHandle,
};
use ycoding_ai::{
    Error as AiError,
    llm::{self, Event, Finish, FinishReason, Request, Usage},
    route::{
        LanguageAttempt, LanguageFuture, ProcessInput, Protocol, Route, StreamParser, Transport,
    },
};
use ycoding_schema::{DomainEncode, JsonValue, model};

pub(crate) const PACKAGE: &str = "@ycoding-ai/ai/providers/claude-agent";

#[derive(Clone)]
pub(crate) struct Sdk {
    adapter: Backend,
    sessions: Arc<Mutex<BTreeMap<ycoding_schema::LosslessString, SessionSlot>>>,
}

#[derive(Clone)]
enum Backend {
    Sdk(bridge::Adapter),
    Acp(Adapter),
}

impl Backend {
    async fn bind(&self, source: &Source, selected: &credential::Info) -> Result<Binding, Error> {
        match self {
            Self::Sdk(adapter) => adapter.bind(source, selected).await,
            Self::Acp(adapter) => adapter.bind(source, selected).await,
        }
    }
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
    native: Native,
    fingerprint: Value,
    history: Vec<Value>,
    assistant: Value,
    last_used: std::time::Instant,
}

struct Native {
    connection: Connection,
    bridge: Option<provider_mcp::Bridge>,
    tools: BTreeMap<String, String>,
    version: String,
    initialized: bool,
    turn: Option<Active>,
    observations: Vec<String>,
}

enum Connection {
    Sdk(bridge::Session),
    Acp(super::adapter::Session),
}

enum Active {
    Sdk(SdkStep),
    Acp(Turn),
}

struct SdkStep {
    stream: Stream,
    calls: VecDeque<(String, String, Value)>,
    awaiting: Option<(String, String)>,
}

struct Turn {
    request: JoinHandle<agent_client_protocol::Result<schema::PromptResponse>>,
    stream: Stream,
    proposals: VecDeque<provider_mcp::Proposal>,
    awaiting: Option<provider_mcp::Proposal>,
}

impl Sdk {
    pub(super) fn locate(env: &BTreeMap<String, String>) -> Result<Self, &'static str> {
        let adapter = match bridge::Adapter::locate(env)? {
            Some(adapter) => Backend::Sdk(adapter),
            None => Backend::Acp(Adapter::locate(env)?),
        };
        Ok(Self {
            adapter,
            sessions: Default::default(),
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
            if let Some(session) = slot.state.lock().await.take() {
                session.native.close(true).await;
            }
        }
    }

    pub(super) async fn close(&self) {
        let slots = std::mem::take(&mut *self.sessions.lock().await);
        for slot in slots.values() {
            slot.cancelled.send_replace(true);
        }
        for slot in slots.values() {
            if let Some(session) = slot.state.lock().await.take() {
                session.native.close(true).await;
            }
        }
    }

    pub(crate) async fn validate(
        &self,
        source: &Source,
        selected: &credential::Info,
        info: &model::Info,
    ) -> Result<(), Error> {
        let id = info.model_id.as_str().ok_or(Error::ClaudeCliIncompatible)?;
        if info.limit.context.get() <= 0 {
            return Err(Error::ClaudeAgent(
                "The selected Claude model has no verified context limit",
            ));
        }
        if id.is_empty() {
            return Err(Error::ClaudeCliIncompatible);
        }
        self.adapter.bind(source, selected).await.map(|_| ())
    }

    pub(crate) async fn verify_selection(
        &self,
        host: &crate::resources::model::ClaudeHost,
        selected: &credential::Info,
        info: &model::Info,
        context: &Context,
    ) -> Result<(), Error> {
        let model = info.model_id.as_str().ok_or(Error::ClaudeCliIncompatible)?;
        let policy = host.policy.clone().ok_or(Error::ClaudeCliIncompatible)?;
        let binding = self
            .adapter
            .bind(host.accounts.cli_source(), selected)
            .await?;
        match &self.adapter {
            Backend::Sdk(adapter) => {
                adapter
                    .open(
                        &binding,
                        bridge::Open {
                            model: Some(model),
                            effort: effort(info),
                            system: None,
                            output_tokens: None,
                            tools: &[],
                            resume: None,
                        },
                        context,
                        &policy,
                    )
                    .await?
                    .close(false)
                    .await?;
            }
            Backend::Acp(adapter) => {
                let runtime = std::env::current_exe().map_err(|_| Error::ClaudeCliIncompatible)?;
                adapter
                    .open(
                        &binding,
                        model,
                        effort(info),
                        None,
                        None,
                        Vec::new(),
                        (context, policy, runtime),
                    )
                    .await?
                    .close(false)
                    .await?;
            }
        }
        host.credentials
            .current_account(selected)
            .map_err(|_| Error::Rejected)?;
        Ok(())
    }

    pub(crate) async fn discover(
        &self,
        source: &Source,
        selected: &credential::Info,
        baseline: &[model::Info],
    ) -> Result<Vec<model::Info>, Error> {
        let binding = self.adapter.bind(source, selected).await?;
        tokio::time::timeout(Duration::from_secs(30), async {
            let native = matches!(self.adapter, Backend::Sdk(_));
            let options = match &self.adapter {
                Backend::Sdk(adapter) => adapter.discover(&binding).await?,
                Backend::Acp(adapter) => adapter.discover(&binding).await?,
            };
            let mut discovered = BTreeMap::new();
            let inventory = if native {
                options.as_array().map(Vec::as_slice).unwrap_or_default()
            } else {
                config_values(&options, "model")
            };
            for row in inventory {
                let Some(value) = row["value"].as_str().filter(|value| *value != "default") else {
                    continue;
                };
                let eligible = || {
                    baseline
                        .iter()
                        .filter(|model| model.id == model.model_id && model.limit.context.get() > 0)
                };
                let resolved = row["resolvedModel"].as_str().unwrap_or(value);
                let exact = eligible().find(|model| model.model_id.as_str() == Some(resolved));
                let candidate = || {
                    if native {
                        return None;
                    }
                    let name = row["name"].as_str().map(model_label)?;
                    if inventory
                        .iter()
                        .filter(|row| row["name"].as_str().map(model_label) == Some(name))
                        .count()
                        != 1
                    {
                        return None;
                    }
                    let mut models = eligible()
                        .filter(|model| model.name.as_str().map(model_label) == Some(name));
                    let model = models.next()?;
                    models.next().is_none().then_some(model)
                };
                let Some(known) = exact.or_else(candidate) else {
                    continue;
                };
                let Some(model) = known.model_id.as_str() else {
                    continue;
                };
                let mut info = known.clone();
                info.package = Some(PACKAGE.into());
                info.settings = None;
                info.headers = None;
                info.body = None;
                info.capabilities.tools = true;
                info.capabilities.input = vec!["text".into()];
                info.capabilities.output = vec!["text".into()];
                let variants = if native {
                    row["supportedEffortLevels"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                } else if exact.is_some()
                    && config_option(&options, "model")["currentValue"] == value
                {
                    config_values(&options, "effort")
                        .iter()
                        .filter_map(|row| row["value"].as_str())
                        .collect()
                } else {
                    Vec::new()
                };
                info.variants = variants
                    .into_iter()
                    .filter_map(|effort| {
                        if !matches!(effort, "low" | "medium" | "high" | "xhigh" | "max") {
                            return None;
                        }
                        let mut settings = ycoding_schema::JsonObject::new();
                        settings.insert("claudeAgentEffort".into(), effort.encode());
                        Some(model::Variant {
                            id: effort.into(),
                            settings: Some(ycoding_schema::provider::Settings(settings)),
                            headers: None,
                            body: None,
                        })
                    })
                    .collect();
                if exact.is_some() {
                    discovered.insert(model.to_owned(), info);
                } else {
                    discovered.entry(model.to_owned()).or_insert(info);
                }
            }
            Ok(discovered.into_values().collect())
        })
        .await
        .map_err(|_| Error::ClaudeAgent("Claude Agent did not discover models in time"))?
    }
}

fn model_label(name: &str) -> &str {
    name.strip_prefix("Claude ").unwrap_or(name)
}

fn config_option<'a>(options: &'a Value, id: &str) -> &'a Value {
    options
        .as_array()
        .into_iter()
        .flatten()
        .find(|option| option["id"] == id)
        .unwrap_or(&Value::Null)
}

fn config_values<'a>(options: &'a Value, id: &str) -> &'a [Value] {
    config_option(options, id)["options"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn effort(info: &model::Info) -> Option<&str> {
    info.settings
        .as_ref()
        .and_then(|settings| settings.0.get(&"claudeAgentEffort".into()))
        .and_then(crate::resources::catalog::models_dev::text)
}

pub(crate) fn model(
    info: &model::Info,
    host: &crate::resources::model::ClaudeHost,
    selected: &credential::Info,
    context: Option<Context>,
) -> Result<llm::Model, crate::resources::model::Error> {
    use crate::resources::model::Error::ClaudeCliUnavailable;
    if info.provider_id.0.as_str() != Some("anthropic") {
        return Err(ClaudeCliUnavailable);
    }
    let sdk = host.accounts.sdk().ok_or(ClaudeCliUnavailable)?;
    let source = host.accounts.cli_source().clone();
    let effort = effort(info).map(str::to_owned);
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
        resolved,
        context,
        policy: host.policy.clone(),
    }));
    let mut model = route.model(info.id.clone());
    model.defaults.context_limit =
        (info.limit.context.get() > 0).then_some(info.limit.context.get() as f64);
    model.defaults.output_limit =
        (info.limit.output.get() > 0).then_some(info.limit.output.get() as f64);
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
    resolved: String,
    context: Option<Context>,
    policy: Option<LeafPolicy>,
}

impl LanguageAttempt for AgentAttempt {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        Box::pin(async move {
            if !matches!((&self.context, &input.caller), (Some(context), Some(caller))
                if context.session_id.as_lossless() == &caller.session_id
                  && context.agent == caller.agent && context.message_id.as_lossless() == &caller.message_id)
                || self.policy.is_none()
            {
                return Err(AiError::invalid(
                    "Claude Code model execution requires an active YCoding Session step",
                ));
            }
            let actor = self.clone();
            let (parts, stream) = mpsc::channel(16);
            let slot = match &input.caller {
                Some(caller) => self.sdk.session(&caller.session_id).await?,
                None => SessionSlot::default(),
            };
            tokio::spawn(async move {
                if let Err(error) = actor.run(input, &parts, slot).await {
                    let _ = parts.send(Err(error)).await;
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
        let incompatible = || {
            AiError::invalid(
                "Claude Code transcript or session capability changed; start a fresh session",
            )
        };
        let selected = self
            .credentials
            .current_account(&self.selected)
            .map_err(|_| credential_error())?;
        let mut envelope: Value =
            serde_json::from_str(&ycoding_schema::stringify_json(&input.body))
                .map_err(|_| incompatible())?;
        let history = envelope
            .as_object_mut()
            .and_then(|body| body.remove("history"))
            .and_then(|history| history.as_array().cloned())
            .ok_or_else(incompatible)?;
        let binding = tokio::select! {
            _ = wait_cancelled(&mut cancelled) => return Err(interrupted()),
            result = self.sdk.adapter.bind(&self.source, &selected) => result.map_err(cli_error)?,
        };
        let fingerprint = json!({"request":envelope,"model":self.resolved,"effort":self.effort,
            "directory":binding.directory,"version":binding.version,"credential":selected.id().as_str(),
            "generation":selected.account_generation()});
        let mut state = tokio::select! {
            _ = wait_cancelled(&mut cancelled) => return Err(interrupted()),
            state = slot.state.lock() => state,
        };
        let current = if let Some(previous) = state.take() {
            let tail = history
                .strip_prefix(previous.history.as_slice())
                .and_then(|tail| tail.split_first());
            let Some((_, tail)) = tail.filter(|(assistant, _)| *assistant == &previous.assistant)
            else {
                previous.native.close(true).await;
                return Err(incompatible());
            };
            if previous.fingerprint == fingerprint {
                let mut native = previous.native;
                if self.credentials.current_account(&selected).is_err() {
                    native.close(true).await;
                    return Err(credential_error());
                }
                if native.turn.is_some() {
                    let first_new_user = previous
                        .history
                        .iter()
                        .filter(|entry| entry["role"] == "user")
                        .count();
                    let has_steer = input
                        .current_user_inputs
                        .iter()
                        .any(|index| *index >= first_new_user);
                    match native.resume(tail, has_steer).await {
                        Ok(observations) => native.observations.extend(observations),
                        Err(error) => {
                            native.close(true).await;
                            return Err(error);
                        }
                    }
                } else {
                    native
                        .begin(user_prompt(tail).ok_or_else(incompatible)?)
                        .await?;
                }
                Some(native)
            } else {
                let permitted = previous.native.turn.is_none()
                    && user_prompt(tail).is_some()
                    && [
                        "model",
                        "effort",
                        "directory",
                        "version",
                        "credential",
                        "generation",
                    ]
                    .into_iter()
                    .all(|key| previous.fingerprint[key] == fingerprint[key]);
                previous.native.close(!permitted).await;
                if !permitted {
                    return Err(incompatible());
                }
                None
            }
        } else {
            None
        };
        let mut native = if let Some(native) = current {
            native
        } else {
            if matches!(self.sdk.adapter, Backend::Sdk(_))
                && history.iter().any(|message| message["role"] != "user")
            {
                return Err(AiError::invalid(
                    "Claude Agent SDK cannot resume this transcript without its matching live session",
                ));
            }
            let prompt = crate::resources::acp::current_user_prompt(
                &history,
                &input.current_user_inputs,
                |message| message["text"].as_str().map(str::to_owned),
            )
            .ok_or_else(incompatible)?;
            let mut native = tokio::select! {
                _ = wait_cancelled(&mut cancelled) => return Err(interrupted()),
                result = self.open(&binding, &envelope) => result?,
            };
            self.credentials
                .current_account(&selected)
                .map_err(|_| credential_error())?;
            native.begin(prompt).await?;
            native
        };
        let operation = async {
            loop {
                self.credentials
                    .current_account(&selected)
                    .map_err(|_| credential_error())?;
                let frames =
                    tokio::time::timeout(Duration::from_secs(180), native.advance(&self.resolved))
                        .await
                        .map_err(|_| AiError::output("Claude Code turn timed out"))??;
                self.credentials
                    .current_account(&selected)
                    .map_err(|_| credential_error())?;
                for frame in frames {
                    if let Some(stop) = frame["stop"].as_str() {
                        let assistant =
                            json!({"role":"assistant","text":frame["text"],"calls":frame["calls"]});
                        let pending = stop == "tool_use";
                        return Ok::<_, AiError>((frame, assistant, pending));
                    }
                    publish(parts, &frame).await?;
                }
            }
        };
        let finished = tokio::select! {
            _ = wait_cancelled(&mut cancelled) => Err(interrupted()),
            _ = parts.closed() => Err(interrupted()),
            result = operation => result,
        };
        match finished {
            Ok((frame, assistant, _)) if input.caller.is_some() => {
                *state = Some(Session {
                    native,
                    fingerprint,
                    history,
                    assistant,
                    last_used: std::time::Instant::now(),
                });
                if let Err(error) = publish(parts, &frame).await {
                    if let Some(session) = state.take() {
                        session.native.close(true).await;
                    }
                    return Err(error);
                }
                Ok(())
            }
            Ok((frame, _, false)) => {
                native.close(false).await;
                publish(parts, &frame).await
            }
            Ok(_) => {
                native.close(true).await;
                Err(AiError::invalid(
                    "Claude Code tool execution requires a YCoding Session",
                ))
            }
            Err(error) => {
                native.close(true).await;
                Err(error)
            }
        }
    }

    async fn open(&self, binding: &Binding, envelope: &Value) -> Result<Native, AiError> {
        let mut tools = BTreeMap::new();
        let mut definitions = Vec::new();
        let Some(rows) = envelope["tools"].as_array() else {
            return Err(invalid());
        };
        for (index, tool) in rows.iter().enumerate() {
            let name = tool["name"].as_str().ok_or_else(invalid)?;
            let description = tool["description"].as_str().ok_or_else(invalid)?;
            let alias = format!("tool_{index}");
            tools.insert(format!("{PREFIX}{alias}"), name.to_owned());
            definitions.push(json!({"name":alias,"description":format!("{name}: {description}"),"inputSchema":tool["inputSchema"]}));
        }
        let context = self.context.as_ref().ok_or_else(invalid)?;
        let policy = self.policy.as_ref().ok_or_else(invalid)?;
        let system = envelope["system"].as_str();
        let output_tokens = envelope["outputTokens"].as_str();
        let adapter = match &self.sdk.adapter {
            Backend::Sdk(adapter) => {
                let session = adapter
                    .open(
                        binding,
                        bridge::Open {
                            model: Some(&self.resolved),
                            effort: self.effort.as_deref(),
                            system,
                            output_tokens,
                            tools: &definitions,
                            resume: None,
                        },
                        context,
                        policy,
                    )
                    .await
                    .map_err(cli_error)?;
                return Ok(Native {
                    connection: Connection::Sdk(session),
                    bridge: None,
                    tools,
                    version: binding.version.clone(),
                    initialized: false,
                    turn: None,
                    observations: Vec::new(),
                });
            }
            Backend::Acp(adapter) => adapter,
        };
        let definitions = definitions
            .iter()
            .map(|tool| {
                Ok(llm::ToolDefinition {
                    name: tool["name"].as_str().ok_or_else(invalid)?.into(),
                    description: tool["description"].as_str().ok_or_else(invalid)?.into(),
                    input_schema: ycoding_schema::parse_json(&tool["inputSchema"].to_string())
                        .map_err(|_| invalid())?,
                    output_schema: None,
                    cache: None,
                    metadata: None,
                    native: None,
                })
            })
            .collect::<Result<Vec<_>, AiError>>()?;
        let runtime = std::env::current_exe()
            .map_err(|_| AiError::output("YCoding runtime executable is unavailable"))?;
        let bridge = if definitions.is_empty() {
            None
        } else {
            Some(
                provider_mcp::Bridge::open(&definitions, &runtime)
                    .map_err(|_| AiError::output("Claude Code tool relay could not start"))?,
            )
        };
        let mcp = bridge
            .as_ref()
            .map(|bridge| {
                let relay = bridge.relay();
                schema::McpServer::Stdio(
                    schema::McpServerStdio::new("ycoding", &relay.command)
                        .args(relay.args.clone())
                        .env(
                            relay
                                .env
                                .iter()
                                .map(|(key, value)| schema::EnvVariable::new(key, value))
                                .collect(),
                        ),
                )
            })
            .into_iter()
            .collect();
        let session = adapter
            .open(
                binding,
                &self.resolved,
                self.effort.as_deref(),
                system,
                output_tokens,
                mcp,
                (context, policy.clone(), runtime),
            )
            .await
            .map_err(cli_error)?;
        Ok(Native {
            connection: Connection::Acp(session),
            bridge,
            tools,
            version: binding.version.clone(),
            initialized: false,
            turn: None,
            observations: Vec::new(),
        })
    }
}

impl Native {
    async fn begin(&mut self, prompt: String) -> Result<(), AiError> {
        let prompt = if !self.observations.is_empty() {
            format!(
                "YCoding observations since the previous prompt:\n{}\n\nCurrent user request:\n{prompt}",
                std::mem::take(&mut self.observations).join("\n\n")
            )
        } else if prompt
            .trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
            .starts_with('/')
        {
            format!("Current user request:\n{prompt}")
        } else {
            prompt
        };
        self.turn = Some(match &mut self.connection {
            Connection::Sdk(session) => {
                session.prompt(prompt).await.map_err(cli_error)?;
                Active::Sdk(SdkStep {
                    stream: Stream::native(self.initialized),
                    calls: VecDeque::new(),
                    awaiting: None,
                })
            }
            Connection::Acp(session) => Active::Acp(Turn {
                request: tokio::spawn(session.prompt(prompt)),
                stream: Stream::new(self.initialized),
                proposals: VecDeque::new(),
                awaiting: None,
            }),
        });
        Ok(())
    }

    async fn advance(&mut self, model: &str) -> Result<Vec<Value>, AiError> {
        if let (Connection::Sdk(session), Some(Active::Sdk(step))) =
            (&mut self.connection, &mut self.turn)
        {
            let (frames, ended) = step
                .advance(session, model, &self.version, &self.tools)
                .await?;
            if ended {
                self.turn = None;
                self.initialized = true;
            }
            return Ok(frames);
        }
        let (Connection::Acp(session), Some(Active::Acp(turn))) =
            (&mut self.connection, &mut self.turn)
        else {
            return Err(invalid());
        };
        if turn.awaiting.is_some() {
            return Err(invalid());
        }
        loop {
            let mut retained = VecDeque::with_capacity(turn.proposals.len());
            for call in turn.proposals.drain(..) {
                if call.cancelled.is_cancelled() {
                    continue;
                }
                let id = call.native_tool_use_id.as_deref().ok_or_else(invalid)?;
                if turn.stream.knows_call(id)
                    && !turn.stream.matches(
                        id,
                        &format!("{PREFIX}{}", call.name),
                        &call.arguments,
                        &self.tools,
                    )
                {
                    let _ = call.reply.send(Err("Unbound Claude Code tool call".into()));
                } else {
                    retained.push_back(call);
                }
            }
            turn.proposals = retained;
            if let Some(index) = turn.proposals.iter().position(|call| {
                let provider = format!("{PREFIX}{}", call.name);
                call.native_tool_use_id.as_deref().is_some_and(|id| {
                    turn.stream
                        .matches(id, &provider, &call.arguments, &self.tools)
                })
            }) {
                let call = turn.proposals.remove(index).ok_or_else(invalid)?;
                if call.cancelled.is_cancelled() {
                    continue;
                }
                let id = call.native_tool_use_id.as_deref().ok_or_else(invalid)?;
                let frames = turn.stream.admit(
                    id,
                    &format!("{PREFIX}{}", call.name),
                    &call.arguments,
                    &self.tools,
                )?;
                turn.awaiting = Some(call);
                return Ok(frames);
            }
            tokio::select! {
                biased;
                next = session.next() => {
                    if let Some(frame) = next.map_err(cli_error)? {
                        let frames = turn.stream.raw(&frame, model, &self.version, &self.tools)?;
                        if !frames.is_empty() { return Ok(frames); }
                    }
                }
                response = &mut turn.request => {
                    let response = response.map_err(|_| invalid())?.map_err(|error| {
                        super::adapter::authentication_required(&error).map_or_else(
                            || AiError::output("Claude Agent ACP did not settle the submitted prompt"), cli_error,
                        )
                    })?;
                    let response = serde_json::to_value(response).map_err(|_| invalid())?;
                    let reason = response["stopReason"].as_str().ok_or_else(invalid)?;
                    let Some(Active::Acp(mut turn)) = self.turn.take() else { return Err(invalid()); };
                    for proposal in turn.proposals.drain(..) {
                        let _ = proposal.reply.send(Err("Unbound Claude Code tool call".into()));
                    }
                    let finished = turn.stream.finish(reason)?;
                    self.initialized = true;
                    return Ok(vec![finished]);
                }
                proposal = async {
                    if let Some(bridge) = &mut self.bridge { bridge.next().await } else { std::future::pending().await }
                } => {
                    let call = proposal.ok_or_else(invalid)?;
                    if call.native_tool_use_id.is_none() || !self.tools.contains_key(&format!("{PREFIX}{}", call.name)) {
                        let _ = call.reply.send(Err("Unbound Claude Code tool call".into()));
                    } else if !call.cancelled.is_cancelled() {
                        if turn.proposals.len() >= 32 { return Err(invalid()); }
                        turn.proposals.push_back(call);
                    }
                }
            }
        }
    }

    async fn close(mut self, interrupt: bool) {
        if let Some(Active::Acp(turn)) = self.turn.take() {
            turn.request.abort();
        }
        let _ = match self.connection {
            Connection::Acp(session) => session.close(interrupt).await,
            Connection::Sdk(session) => session.close(interrupt).await,
        };
    }

    async fn resume(&mut self, tail: &[Value], has_steer: bool) -> Result<Vec<String>, AiError> {
        match (&mut self.connection, &mut self.turn) {
            (Connection::Sdk(session), Some(Active::Sdk(step))) => {
                let (id, name) = step.awaiting.take().ok_or_else(invalid)?;
                let (text, error, observations) = tool_continuation(tail, has_steer, &id, &name)?;
                session
                    .tool_result(&id, text, error)
                    .await
                    .map_err(cli_error)?;
                Ok(observations)
            }
            (Connection::Acp(_), Some(Active::Acp(turn))) => {
                turn.resume(tail, has_steer, &self.tools)
            }
            _ => Err(invalid()),
        }
    }
}

impl SdkStep {
    async fn advance(
        &mut self,
        session: &mut bridge::Session,
        model: &str,
        version: &str,
        tools: &BTreeMap<String, String>,
    ) -> Result<(Vec<Value>, bool), AiError> {
        if self.awaiting.is_some() {
            return Err(invalid());
        }
        loop {
            if self.calls.iter().any(|(id, name, args)| {
                self.stream.knows_call(id) && !self.stream.matches(id, name, args, tools)
            }) {
                return Err(invalid());
            }
            if let Some(index) = self
                .calls
                .iter()
                .position(|(id, name, args)| self.stream.matches(id, name, args, tools))
            {
                let (id, name, args) = self.calls.remove(index).ok_or_else(invalid)?;
                let frames = self.stream.admit(&id, &name, &args, tools)?;
                self.awaiting = Some((id, tools.get(&name).ok_or_else(invalid)?.clone()));
                return Ok((frames, false));
            }
            match session.next().await.map_err(cli_error)? {
                bridge::Frame::Event { message } => {
                    let mut frames = self.stream.raw(&message, model, version, tools)?;
                    if message["type"] == "result" {
                        if !self.calls.is_empty() || self.stream.has_pending_calls() {
                            return Err(invalid());
                        }
                        let stop = message["stop_reason"].as_str().ok_or_else(invalid)?;
                        frames.push(std::mem::take(&mut self.stream).finish(stop)?);
                        return Ok((frames, true));
                    }
                    if !frames.is_empty() {
                        return Ok((frames, false));
                    }
                }
                bridge::Frame::Tool {
                    id,
                    name,
                    arguments,
                } => {
                    if id.is_empty()
                        || id.len() > 128
                        || !tools.contains_key(&name)
                        || !arguments.is_object()
                        || self.calls.len() >= 32
                        || self.calls.iter().any(|(queued, ..)| queued == &id)
                    {
                        return Err(invalid());
                    }
                    let frames = self.stream.prepare_callback(tools)?;
                    self.calls.push_back((id, name, arguments));
                    if !frames.is_empty() {
                        return Ok((frames, false));
                    }
                }
            }
        }
    }
}

impl Turn {
    fn resume(
        &mut self,
        tail: &[Value],
        has_steer: bool,
        tools: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AiError> {
        let call = self.awaiting.take().ok_or_else(invalid)?;
        let id = call.native_tool_use_id.as_deref().ok_or_else(invalid)?;
        let name = tools
            .get(&format!("{PREFIX}{}", call.name))
            .ok_or_else(invalid)?;
        if call.cancelled.is_cancelled() {
            return Err(invalid());
        }
        let (text, error, observations) = tool_continuation(tail, has_steer, id, name)?;
        call.reply
            .send(if error {
                Err(text.to_owned())
            } else {
                Ok(Value::String(text.to_owned()))
            })
            .map_err(|_| AiError::output("Claude Code closed the admitted tool request"))?;
        Ok(observations)
    }
}

fn tool_continuation<'a>(
    tail: &'a [Value],
    has_steer: bool,
    id: &str,
    name: &str,
) -> Result<(&'a str, bool, Vec<String>), AiError> {
    let invalid = || {
        AiError::invalid(
            "Claude Code continuation did not contain the matching YCoding tool result",
        )
    };
    if has_steer {
        return Err(AiError::invalid(
            "Claude Code cannot accept a steer while a YCoding tool result is pending",
        ));
    }
    let [entry, trailing @ ..] = tail else {
        return Err(invalid());
    };
    if entry["role"] != "tool" {
        return Err(invalid());
    }
    let [result] = entry["results"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(invalid)?
    else {
        return Err(invalid());
    };
    if result["id"].as_str() != Some(id) || result["name"].as_str() != Some(name) {
        return Err(invalid());
    }
    let observations = trailing
        .iter()
        .map(|entry| {
            (entry["role"] == "user")
                .then(|| entry["text"].as_str())
                .flatten()
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(invalid)?;
    let text = result["text"].as_str().ok_or_else(invalid)?;
    let error = result["error"].as_bool().ok_or_else(invalid)?;
    Ok((text, error, observations))
}

async fn publish(
    parts: &mpsc::Sender<Result<JsonValue, AiError>>,
    frame: &Value,
) -> Result<(), AiError> {
    let value = ycoding_schema::parse_json(&frame.to_string()).map_err(|_| invalid())?;
    parts
        .send(Ok(value))
        .await
        .map_err(|_| AiError::output("Claude Code response consumer closed"))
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

fn cli_error(error: Error) -> AiError {
    match error {
        Error::ClaudeCliUnauthenticated => AiError::new(
            ycoding_ai::provider_error::Reason::Authentication,
            error.to_string(),
        ),
        _ => AiError::output(error.to_string()),
    }
}

#[cfg(test)]
#[path = "sdk_recovery_tests.rs"]
mod recovery_tests;

struct AgentProtocol;

impl Protocol for AgentProtocol {
    fn uses_mcp_tools(&self) -> bool {
        true
    }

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
    blocks: BTreeMap<ycoding_schema::LosslessString, AgentBlock>,
    started: bool,
    finished: bool,
}

enum AgentBlock {
    Text(bool),
    Reasoning(bool),
    Tool(llm::ToolInputEvent, bool),
}

impl StreamParser for AgentResult {
    fn push(&mut self, event: &JsonValue) -> Result<Vec<Event>, AiError> {
        use crate::resources::catalog::{field, models_dev::text};
        let invalid = || AiError::output("Invalid Claude Code result");
        if self.finished {
            return Err(invalid());
        }
        let mut events = Vec::new();
        if !self.started {
            self.started = true;
            events.push(Event::StepStart { index: 0.0 });
        }
        if let Some(kind) = field(event, "kind").and_then(text) {
            let id = field(event, "id")
                .and_then(text)
                .ok_or_else(invalid)?
                .into();
            let name = || field(event, "name").and_then(text).ok_or_else(invalid);
            let content = || field(event, "delta").and_then(text).ok_or_else(invalid);
            let (kind, phase) = kind.rsplit_once('-').ok_or_else(invalid)?;
            if phase == "start" {
                if self.blocks.contains_key(&id) {
                    return Err(invalid());
                }
                let block = match kind {
                    "text" => AgentBlock::Text(false),
                    "reasoning" => AgentBlock::Reasoning(false),
                    "tool" => AgentBlock::Tool(
                        llm::ToolInputEvent {
                            id: id.clone(),
                            name: name()?.into(),
                            provider_executed: Some(false),
                            provider_metadata: None,
                        },
                        false,
                    ),
                    _ => return Err(invalid()),
                };
                let boundary = llm::BlockEvent {
                    id: id.clone(),
                    provider_metadata: None,
                };
                events.push(match &block {
                    AgentBlock::Text(_) => Event::TextStart(boundary),
                    AgentBlock::Reasoning(_) => Event::ReasoningStart(boundary),
                    AgentBlock::Tool(input, _) => Event::ToolInputStart(input.clone()),
                });
                self.blocks.insert(id, block);
                return Ok(events);
            }
            let block = self.blocks.get_mut(&id).ok_or_else(invalid)?;
            let delta = |id| -> Result<llm::DeltaEvent, AiError> {
                Ok(llm::DeltaEvent {
                    id,
                    text: content()?.into(),
                    provider_metadata: None,
                })
            };
            events.push(match (kind, phase, block) {
                ("text", "delta", AgentBlock::Text(false)) => Event::TextDelta(delta(id)?),
                ("reasoning", "delta", AgentBlock::Reasoning(false)) => {
                    Event::ReasoningDelta(delta(id)?)
                }
                ("text", "end", AgentBlock::Text(closed)) if !*closed => {
                    *closed = true;
                    Event::TextEnd(llm::BlockEvent {
                        id,
                        provider_metadata: None,
                    })
                }
                ("reasoning", "end", AgentBlock::Reasoning(closed)) if !*closed => {
                    *closed = true;
                    Event::ReasoningEnd(llm::BlockEvent {
                        id,
                        provider_metadata: None,
                    })
                }
                ("tool", "delta", AgentBlock::Tool(input, false))
                    if input.name.as_str() == Some(name()?) =>
                {
                    Event::ToolInputDelta {
                        id,
                        name: input.name.clone(),
                        text: content()?.into(),
                    }
                }
                ("tool", "end", AgentBlock::Tool(input, closed))
                    if !*closed && input.name.as_str() == Some(name()?) =>
                {
                    *closed = true;
                    Event::ToolInputEnd(input.clone())
                }
                _ => return Err(invalid()),
            });
            return Ok(events);
        }
        field(event, "text").and_then(text).ok_or_else(invalid)?;
        if self.blocks.values().any(|block| match block {
            AgentBlock::Text(closed)
            | AgentBlock::Reasoning(closed)
            | AgentBlock::Tool(_, closed) => !closed,
        }) {
            return Err(invalid());
        }
        let reason = match field(event, "stop").and_then(text) {
            Some("max_tokens") => FinishReason::Length,
            Some("end_turn" | "stop_sequence") => FinishReason::Stop,
            Some("tool_use") => FinishReason::ToolCalls,
            _ => return Err(invalid()),
        };
        if reason == FinishReason::ToolCalls {
            let Some(JsonValue::Array(calls)) = field(event, "calls") else {
                return Err(invalid());
            };
            if calls.is_empty() {
                return Err(invalid());
            }
            for call in calls {
                let id = field(call, "id").and_then(text).ok_or_else(invalid)?.into();
                let name = field(call, "name").and_then(text).ok_or_else(invalid)?;
                let Some(AgentBlock::Tool(tool, true)) = self.blocks.remove(&id) else {
                    return Err(invalid());
                };
                if tool.name.as_str() != Some(name) {
                    return Err(invalid());
                }
                events.push(Event::ToolCall(llm::ToolCall {
                    id,
                    name: tool.name,
                    input: field(call, "input").cloned().ok_or_else(invalid)?,
                    provider_executed: Some(false),
                    provider_metadata: None,
                }));
            }
        }
        if self
            .blocks
            .values()
            .any(|block| matches!(block, AgentBlock::Tool(..)))
        {
            return Err(invalid());
        }
        let usage = field(event, "usage").and_then(|usage| {
            let tokens = |usage, name| match field(usage, name) {
                Some(JsonValue::Number(value)) => {
                    (*value >= 0.0 && value.is_finite() && value.fract() == 0.0).then_some(*value)
                }
                _ => None,
            };
            let input = tokens(usage, "input_tokens");
            let read = tokens(usage, "cache_read_input_tokens");
            let write = tokens(usage, "cache_creation_input_tokens");
            let output = tokens(usage, "output_tokens");
            let thinking = field(usage, "output_tokens_details")
                .and_then(|details| tokens(details, "thinking_tokens"));
            if [input, read, write, output, thinking]
                .iter()
                .all(Option::is_none)
            {
                return None;
            }
            let input_total =
                input.map(|input| input + read.unwrap_or_default() + write.unwrap_or_default());
            Some(Usage {
                input_tokens: input_total,
                non_cached_input_tokens: input,
                output_tokens: output,
                cache_read_input_tokens: read,
                cache_write_input_tokens: write,
                reasoning_tokens: thinking,
                output_may_include_unreported_reasoning: (thinking.is_none()
                    || field(usage, "output_may_include_unreported_reasoning")
                        == Some(&JsonValue::Bool(true)))
                .then_some(true),
                ..Default::default()
            })
        });
        self.finished = true;
        let finish = Finish {
            reason,
            usage,
            provider_metadata: field(event, "contextUsed")
                .filter(|value| matches!(value, JsonValue::Number(_)))
                .map(|used| {
                    object(&[(
                        "claude",
                        object(&[("context", object(&[("used", used.clone())]))]),
                    )])
                }),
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
