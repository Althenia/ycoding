use super::{
    Error, Source,
    adapter::{Adapter, Binding, PREFIX, Session as AcpSession},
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
    adapter: Adapter,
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
    native: Native,
    fingerprint: Value,
    history: Vec<Value>,
    assistant: Value,
    last_used: std::time::Instant,
}

struct Native {
    session: AcpSession,
    bridge: Option<provider_mcp::Bridge>,
    tools: BTreeMap<String, String>,
    version: String,
    initialized: bool,
    turn: Option<Turn>,
    observations: Vec<String>,
}

struct Turn {
    request: JoinHandle<agent_client_protocol::Result<schema::PromptResponse>>,
    stream: Stream,
    proposals: VecDeque<provider_mcp::Proposal>,
    awaiting: Option<provider_mcp::Proposal>,
}

impl Sdk {
    pub(super) fn locate(env: &BTreeMap<String, String>) -> Result<Self, &'static str> {
        Ok(Self {
            adapter: Adapter::locate(env)?,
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
        let runtime = std::env::current_exe().map_err(|_| Error::ClaudeCliIncompatible)?;
        self.adapter
            .open(
                &binding,
                model,
                effort(info),
                None,
                false,
                None,
                Vec::new(),
                (context, policy, runtime),
            )
            .await?
            .close(false)
            .await?;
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
            let options = self.adapter.discover(&binding).await?;
            let mut discovered = BTreeMap::new();
            let inventory = config_values(&options, "model");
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
                let variants = if exact.is_some()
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
            Ok((frame, assistant, pending))
                if input.caller.is_some()
                    && (pending
                        || frame["text"]
                            .as_str()
                            .is_some_and(|text| !text.trim().is_empty())) =>
            {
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
        let system_mode = envelope["systemMode"].as_str();
        let output_tokens = envelope["outputTokens"].as_str();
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
                provider_mcp::Bridge::open_for_claude(&definitions, &runtime)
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
        let session = self
            .sdk
            .adapter
            .open(
                binding,
                &self.resolved,
                self.effort.as_deref(),
                system,
                system_mode == Some("preset"),
                output_tokens,
                mcp,
                (context, policy.clone(), runtime),
            )
            .await
            .map_err(cli_error)?;
        Ok(Native {
            session,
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
        self.turn = Some(Turn {
            request: tokio::spawn(self.session.prompt(prompt)),
            stream: Stream::new(self.initialized),
            proposals: VecDeque::new(),
            awaiting: None,
        });
        Ok(())
    }

    async fn advance(&mut self, model: &str) -> Result<Vec<Value>, AiError> {
        let Some(turn) = self.turn.as_mut() else {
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
                next = self.session.next() => {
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
                    let Some(mut turn) = self.turn.take() else { return Err(invalid()); };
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
        if let Some(turn) = self.turn.take() {
            turn.request.abort();
        }
        let _ = self.session.close(interrupt).await;
    }

    async fn resume(&mut self, tail: &[Value], has_steer: bool) -> Result<Vec<String>, AiError> {
        let Some(turn) = self.turn.as_mut() else {
            return Err(invalid());
        };
        turn.resume(tail, has_steer, &self.tools)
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
                Ok(object(&[
                    ("name", tool.name.encode()),
                    ("description", tool.description.encode()),
                    ("inputSchema", claude_tool_input_schema(&tool.input_schema)?),
                ]))
            })
            .collect::<Result<Vec<_>, AiError>>()?;
        let preset_mode = request
            .provider_options
            .as_ref()
            .and_then(|options| crate::resources::catalog::field(options, "claudeAgent"))
            .and_then(|agent| crate::resources::catalog::field(agent, "systemPromptMode"))
            .and_then(|mode| match mode {
                JsonValue::String(value) => value.as_str(),
                _ => None,
            })
            == Some("preset");
        if preset_mode {
            const RUNTIME_INFO: &str = "<runtime_info>You are running in YCoding through the Claude Code harness. Mention this only when asked.</runtime_info>";
            if system.first().copied() != Some(RUNTIME_INFO) {
                system.insert(0, RUNTIME_INFO);
            }
        }
        let mut fields = vec![
            ("history", JsonValue::Array(history)),
            ("tools", JsonValue::Array(tools)),
        ];
        if !system.is_empty() {
            fields.push(("system", system.join("\n\n").encode()));
        }
        if preset_mode {
            fields.push(("systemMode", "preset".encode()));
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

pub(super) fn claude_tool_input_schema(schema: &JsonValue) -> Result<JsonValue, AiError> {
    let raw: Value = serde_json::from_str(&ycoding_schema::stringify_json(schema))
        .map_err(|_| AiError::invalid("Invalid tool input schema for Claude Code"))?;
    let sanitized = sanitize_claude_schema(&raw);
    let mut map = match sanitized {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let defs = map
        .get("$defs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut seen_refs = Vec::new();
    while let Some(reference) = map.get("$ref").and_then(Value::as_str).map(str::to_owned) {
        map.remove("$ref");
        let Some(name) = reference.strip_prefix("#/$defs/") else {
            break;
        };
        if seen_refs.iter().any(|seen| seen == name) {
            break;
        }
        seen_refs.push(name.to_owned());
        if let Some(target) = defs.get(name).and_then(Value::as_object) {
            for (key, value) in target {
                map.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    for _ in 0..8 {
        if let Some(all_of) = map.remove("allOf").and_then(|value| match value {
            Value::Array(items) => Some(items),
            _ => None,
        }) {
            merge_all_of_branches(&mut map, &all_of, &defs);
            continue;
        }
        let union = map
            .remove("anyOf")
            .or_else(|| map.remove("oneOf"))
            .and_then(|value| match value {
                Value::Array(items) => Some(items),
                _ => None,
            });
        if let Some(variants) = union {
            flatten_object_union(&mut map, &variants, &defs);
            continue;
        }
        break;
    }
    for unsupported in ["$ref", "anyOf", "oneOf", "allOf", "discriminator"] {
        map.remove(unsupported);
    }
    map.insert("type".to_owned(), Value::String("object".to_owned()));
    if !matches!(map.get("properties"), Some(Value::Object(_))) {
        map.insert("properties".to_owned(), Value::Object(Default::default()));
    }
    ycoding_schema::parse_json(&Value::Object(map).to_string())
        .map_err(|_| AiError::invalid("Invalid Claude Code tool schema"))
}

fn sanitize_claude_schema(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sanitize_claude_schema).collect()),
        Value::Object(map) => {
            let mut result = serde_json::Map::new();
            let has_items = map.contains_key("items");
            let has_enum = map.contains_key("enum");
            for (key, field) in map {
                match key.as_str() {
                    "discriminator" | "unevaluatedItems" => {}
                    "prefixItems" => {
                        if !has_items && let Some(items) = field.as_array() {
                            let converted = match items.as_slice() {
                                [] => json!({}),
                                [single] => sanitize_claude_schema(single),
                                many => json!({
                                    "anyOf": many.iter().map(sanitize_claude_schema).collect::<Vec<_>>()
                                }),
                            };
                            result.insert("items".to_owned(), converted);
                        }
                    }
                    "const" if !has_enum => {
                        result.insert("enum".to_owned(), Value::Array(vec![field.clone()]));
                    }
                    _ => {
                        result.insert(key.clone(), sanitize_claude_schema(field));
                    }
                }
            }
            Value::Object(result)
        }
        _ => value.clone(),
    }
}

fn resolve_branch_object(
    branch: &Value,
    defs: &serde_json::Map<String, Value>,
) -> Option<serde_json::Map<String, Value>> {
    let mut current = branch.as_object()?.clone();
    let mut visited = Vec::new();
    while let Some(reference) = current
        .get("$ref")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        current.remove("$ref");
        let name = reference.strip_prefix("#/$defs/")?;
        if visited.iter().any(|seen| seen == name) {
            return None;
        }
        visited.push(name.to_owned());
        let target = defs.get(name)?.as_object()?;
        for (key, value) in target {
            current.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    Some(current)
}

fn is_disallowed_marker(value: &Value) -> bool {
    matches!(value.as_object(), Some(map) if map.len() == 1 && map.get("not") == Some(&json!({})))
}

fn push_property_variant(properties: &mut BTreeMap<String, Vec<Value>>, key: &str, value: &Value) {
    if is_disallowed_marker(value) {
        return;
    }
    let list = properties.entry(key.to_owned()).or_default();
    let serialized = value.to_string();
    if !list
        .iter()
        .any(|existing| existing.to_string() == serialized)
    {
        list.push(value.clone());
    }
}

fn merge_all_of_branches(
    map: &mut serde_json::Map<String, Value>,
    branches: &[Value],
    defs: &serde_json::Map<String, Value>,
) {
    let mut properties: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Some(existing) = map.get("properties").and_then(Value::as_object) {
        for (key, value) in existing {
            push_property_variant(&mut properties, key, value);
        }
    }
    let mut required: Vec<String> = map
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    for branch in branches {
        let Some(branch_map) = resolve_branch_object(branch, defs) else {
            continue;
        };
        if let Some(branch_props) = branch_map.get("properties").and_then(Value::as_object) {
            for (key, value) in branch_props {
                push_property_variant(&mut properties, key, value);
            }
        }
        if let Some(branch_req) = branch_map.get("required").and_then(Value::as_array) {
            for name in branch_req.iter().filter_map(Value::as_str) {
                if !required.iter().any(|existing| existing == name) {
                    required.push(name.to_owned());
                }
            }
        }
    }
    if !properties.is_empty() {
        let merged = properties
            .into_iter()
            .map(|(key, mut values)| {
                let value = if values.len() == 1 {
                    values.remove(0)
                } else {
                    json!({ "anyOf": values })
                };
                (key, value)
            })
            .collect();
        map.insert("properties".to_owned(), Value::Object(merged));
    }
    if !required.is_empty() {
        map.insert(
            "required".to_owned(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }
}

fn flatten_object_union(
    map: &mut serde_json::Map<String, Value>,
    variants: &[Value],
    defs: &serde_json::Map<String, Value>,
) {
    let resolved = variants
        .iter()
        .filter_map(|variant| resolve_branch_object(variant, defs))
        .filter(|variant| {
            variant.get("type").and_then(Value::as_str) == Some("object")
                || variant.contains_key("properties")
        })
        .collect::<Vec<_>>();
    let mut properties: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Some(existing) = map.get("properties").and_then(Value::as_object) {
        for (key, value) in existing {
            push_property_variant(&mut properties, key, value);
        }
    }
    for variant in &resolved {
        if let Some(variant_props) = variant.get("properties").and_then(Value::as_object) {
            for (key, value) in variant_props {
                push_property_variant(&mut properties, key, value);
            }
        }
    }
    let existing_required = map
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut required = existing_required;
    if let Some(first) = resolved.first()
        && let Some(first_required) = first.get("required").and_then(Value::as_array)
    {
        for name in first_required.iter().filter_map(Value::as_str) {
            let shared = resolved.iter().all(|variant| {
                variant
                    .get("required")
                    .and_then(Value::as_array)
                    .is_some_and(|req| req.iter().any(|item| item.as_str() == Some(name)))
            });
            if shared && !required.iter().any(|item| item == name) {
                required.push(name.to_owned());
            }
        }
    }
    let merged = properties
        .into_iter()
        .map(|(key, mut values)| {
            let value = if values.len() == 1 {
                values.remove(0)
            } else {
                json!({ "anyOf": values })
            };
            (key, value)
        })
        .collect();
    map.insert("properties".to_owned(), Value::Object(merged));
    if required.is_empty() {
        map.remove("required");
    } else {
        map.insert(
            "required".to_owned(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }
    map.remove("additionalProperties");
}
