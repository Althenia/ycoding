use super::{
    Error, Source,
    adapter::{Adapter, Binding, PREFIX, Session as AcpSession},
    stream::{Stream, invalid},
};
use crate::exec::TaskHandle;
use crate::resources::catalog::object;
use crate::resources::{
    credential,
    downstream::{self, NameMap, PendingBatch, ProviderKind, ToolResultPayload},
    provider_mcp,
};
use crate::tools::context::{Context, policy::LeafPolicy};
use agent_client_protocol::v1::schema;
use futures_util::FutureExt;
use maitake_sync::Mutex;
use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use ycoding_ai::{
    Error as AiError,
    llm::{self, Event, Finish, FinishReason, Request, Usage},
    route::{
        Inclusion, LanguageAttempt, LanguageFuture, LanguageHandoff, LanguageParts, ProcessInput,
        Protocol, Route, StreamParser, Transport,
    },
};
use ycoding_schema::{DomainEncode, JsonValue, ObjectEncoder, model};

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
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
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
    name_map: NameMap,
    tools: BTreeMap<String, String>,
    version: String,
    initialized: bool,
    turn: Option<Turn>,
    observations: Vec<String>,
}

struct Turn {
    request: TaskHandle<agent_client_protocol::Result<schema::PromptResponse>>,
    stream: Stream,
    proposals: VecDeque<provider_mcp::Proposal>,
    awaiting: PendingBatch,
}

async fn close_idle(slot: SessionSlot) {
    if let Some(session) = slot.state.lock().await.take() {
        session.native.close(false).await;
    }
}

async fn current_account(
    service: &credential::Service,
    selected: &credential::Info,
) -> Result<credential::Info, credential::Error> {
    let service = service.clone();
    let selected = selected.clone();
    crate::exec::spawn_read_blocking(move || service.current_account(&selected))
        .await
        .map_err(|_| credential::Error::Storage)?
}

impl Sdk {
    pub(super) fn locate(env: &BTreeMap<String, String>) -> Result<Self, &'static str> {
        Ok(Self {
            adapter: Adapter::locate(env)?,
            sessions: Default::default(),
        })
    }

    pub(super) async fn prune_idle(&self) {
        let expired = {
            let mut sessions = self.sessions.lock().await;
            sessions
                .extract_if(.., |_, slot| {
                    if Arc::strong_count(slot) != 1 {
                        return false;
                    }
                    slot.state.try_lock().is_some_and(|state| {
                        state.as_ref().is_none_or(|session| {
                            session.native.turn.is_none()
                                && session.last_used.elapsed() >= Duration::from_secs(1800)
                        })
                    })
                })
                .map(|(_, slot)| slot)
                .collect::<Vec<_>>()
        };
        futures_util::future::join_all(expired.into_iter().map(close_idle)).await;
    }

    async fn session(&self, key: &ycoding_schema::LosslessString) -> Result<SessionSlot, AiError> {
        self.prune_idle().await;
        let mut sessions = self.sessions.lock().await;
        if let Some(slot) = sessions.get(key) {
            return Ok(slot.clone());
        }
        let evicted = if sessions.len() >= 32 {
            let oldest = sessions
                .iter()
                .filter(|(_, slot)| Arc::strong_count(slot) == 1)
                .filter_map(|(id, slot)| {
                    let state = slot.state.try_lock()?;
                    if state
                        .as_ref()
                        .is_some_and(|session| session.native.turn.is_some())
                    {
                        return None;
                    }
                    Some((id.clone(), state.as_ref().map(|session| session.last_used)))
                })
                .min_by_key(|(_, timestamp)| *timestamp)
                .ok_or_else(|| AiError::invalid("Claude Code session capacity reached"))?;
            sessions.remove(&oldest.0)
        } else {
            None
        };
        let slot = sessions.entry(key.clone()).or_default().clone();
        drop(sessions);
        if let Some(evicted) = evicted {
            close_idle(evicted).await;
        }
        Ok(slot)
    }

    pub(crate) async fn cancel(&self, id: &ycoding_schema::LosslessString) {
        let slot = self.sessions.lock().await.remove(id);
        if let Some(slot) = slot {
            let _ = slot.cancelled.send_replace(true);
            if let Some(session) = slot.state.lock().await.take() {
                session.native.close(true).await;
            }
        }
    }

    pub(super) async fn close(&self) {
        let slots = std::mem::take(&mut *self.sessions.lock().await);
        for slot in slots.values() {
            let _ = slot.cancelled.send_replace(true);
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
                model_option(info),
                effort(info),
                None,
                false,
                false,
                None,
                Vec::new(),
                BTreeSet::new(),
                (context, policy, runtime),
            )
            .await?
            .close(false)
            .await?;
        current_account(&host.credentials, selected)
            .await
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
        crate::exec::timeout(Duration::from_secs(30), async {
            let discovery = self
                .adapter
                .discover_with_efforts(&binding, |options| {
                    match_inventory(options, baseline)
                        .into_iter()
                        .map(|matched| matched.value)
                        .collect()
                })
                .await?;
            let mut discovered = Vec::new();
            for matched in match_inventory(&discovery.options, baseline) {
                let Some(model) = matched.known.model_id.as_str() else {
                    continue;
                };
                let mut info = matched.known.clone();
                info.package = Some(PACKAGE.into());
                info.settings = if matched.value != model {
                    let mut settings = ycoding_schema::JsonObject::new();
                    settings.insert("claudeAgentModel".into(), matched.value.as_str().encode());
                    Some(ycoding_schema::provider::Settings(settings))
                } else {
                    None
                };
                info.headers = None;
                info.body = None;
                info.capabilities.tools = true;
                info.capabilities.input = vec!["text".into()];
                info.capabilities.output = vec!["text".into()];
                let variants = discovery
                    .efforts
                    .get(&matched.value)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                info.variants = variants
                    .iter()
                    .filter_map(|effort| {
                        let effort = effort.as_str();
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
                discovered.push(info);
            }
            Ok(discovered)
        })
        .await
        .map_err(|_| Error::ClaudeAgent("Claude Agent did not discover models in time"))?
    }
}

struct MatchedModel<'a> {
    value: String,
    known: &'a model::Info,
}

fn match_inventory<'a>(options: &Value, baseline: &'a [model::Info]) -> Vec<MatchedModel<'a>> {
    let inventory = config_values(options, "model");
    let eligible = || {
        baseline
            .iter()
            .filter(|model| model.id == model.model_id && model.limit.context.get() > 0)
    };
    let unique_baseline_by_label = |label: &str| {
        let mut models = eligible().filter(|model| {
            model
                .name
                .as_str()
                .map(model_label)
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(label))
        });
        let model = models.next()?;
        models.next().is_none().then_some(model)
    };
    let mut matched = BTreeMap::<String, (bool, MatchedModel<'a>)>::new();
    for row in inventory {
        let Some(value) = row["value"].as_str().filter(|value| *value != "default") else {
            continue;
        };
        let resolved = row["resolvedModel"].as_str().unwrap_or(value);
        let exact = eligible().find(|model| model.model_id.as_str() == Some(resolved));
        let candidate = || {
            let label = row["name"].as_str().map(model_label);
            if let Some(name) = label
                && inventory
                    .iter()
                    .filter(|other| other["value"].as_str() != Some("default"))
                    .filter(|other| {
                        other["name"]
                            .as_str()
                            .map(model_label)
                            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
                    })
                    .count()
                    == 1
                && let Some(model) = unique_baseline_by_label(name)
            {
                return Some(model);
            }
            let desc = row["description"]
                .as_str()
                .and_then(super::adapter::description_label)?;
            if inventory
                .iter()
                .filter(|other| other["value"].as_str() != Some("default"))
                .filter(|other| {
                    other["description"]
                        .as_str()
                        .and_then(super::adapter::description_label)
                        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(desc))
                })
                .count()
                != 1
            {
                return None;
            }
            unique_baseline_by_label(desc)
        };
        let Some(known) = exact.or_else(candidate) else {
            continue;
        };
        let Some(model) = known.model_id.as_str() else {
            continue;
        };
        let entry = MatchedModel {
            value: value.to_owned(),
            known,
        };
        if exact.is_some() {
            matched.insert(model.to_owned(), (true, entry));
        } else {
            matched.entry(model.to_owned()).or_insert((false, entry));
        }
    }
    for row in inventory {
        if row["value"].as_str() != Some("default") {
            continue;
        }
        let exact = row["resolvedModel"].as_str().and_then(|resolved| {
            eligible().find(|model| model.model_id.as_str() == Some(resolved))
        });
        let candidate = || {
            let desc = row["description"]
                .as_str()
                .and_then(super::adapter::description_label)?;
            unique_baseline_by_label(desc)
        };
        let Some(known) = exact.or_else(candidate) else {
            continue;
        };
        let Some(model) = known.model_id.as_str() else {
            continue;
        };
        matched.entry(model.to_owned()).or_insert((
            false,
            MatchedModel {
                value: "default".to_owned(),
                known,
            },
        ));
    }
    matched.into_values().map(|(_, entry)| entry).collect()
}

fn model_label(name: &str) -> &str {
    name.strip_prefix("Claude ").unwrap_or(name).trim()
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

fn model_option(info: &model::Info) -> Option<&str> {
    info.settings
        .as_ref()
        .and_then(|settings| settings.0.get(&"claudeAgentModel".into()))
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
    let model_option = model_option(info).map(str::to_owned);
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
        model_option,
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
    model_option: Option<String>,
    resolved: String,
    context: Option<Context>,
    policy: Option<LeafPolicy>,
}

impl LanguageAttempt for AgentAttempt {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        self.attempt_observed(input, LanguageHandoff::default())
    }

    fn attempt_observed(
        &self,
        input: ProcessInput,
        handoff: LanguageHandoff,
    ) -> LanguageFuture<'_> {
        Box::pin(async move {
            if !matches!((&self.context, &input.caller), (Some(context), Some(caller))
                if context.session_id.as_lossless() == &caller.session_id
                  && context.agent == caller.agent
                  && context.assistant().is_some_and(|source| source.message_id.as_lossless() == &caller.message_id))
                || self.policy.is_none()
            {
                return Err(AiError::invalid(
                    "Claude Code model execution requires an active YCoding Session step",
                ));
            }
            let actor = self.clone();
            let (parts, stream) = async_channel::bounded(16);
            let slot = match &input.caller {
                Some(caller) => self.sdk.session(&caller.session_id).await?,
                None => SessionSlot::default(),
            };
            crate::exec::spawn(async move {
                if let Err(error) = actor.run(input, &parts, slot, handoff).await {
                    let _ = parts.send(Err(error)).await;
                }
            })
            .detach();
            Ok(LanguageParts::from(stream))
        })
    }
}

impl AgentAttempt {
    async fn run(
        &self,
        input: ProcessInput,
        parts: &async_channel::Sender<Result<JsonValue, AiError>>,
        slot: SessionSlot,
        handoff: LanguageHandoff,
    ) -> Result<(), AiError> {
        let mut cancelled = slot.cancelled.subscribe();
        let interrupted = || AiError::output("Claude Code session was interrupted");
        let credential_error = || AiError::invalid("Selected Claude Code profile changed");
        let incompatible = || {
            AiError::invalid(
                "Claude Code transcript or session capability changed; start a fresh session",
            )
        };
        let context = self.context.as_ref().ok_or_else(invalid)?;
        let policy = self.policy.as_ref().ok_or_else(invalid)?;
        let selected = current_account(&self.credentials, &self.selected)
            .await
            .map_err(|_| credential_error())?;
        let mut envelope: Value =
            serde_json::from_str(&ycoding_schema::stringify_json(&input.body))
                .map_err(|_| incompatible())?;
        let history = envelope
            .as_object_mut()
            .and_then(|body| body.remove("history"))
            .and_then(|history| history.as_array().cloned())
            .ok_or_else(incompatible)?;
        let mut users =
            vec![Inclusion::Sent; history.iter().filter(|item| item["role"] == "user").count()];
        let binding = {
            let mut cancel = std::pin::pin!(wait_cancelled(&mut cancelled).fuse());
            let mut closed = std::pin::pin!(parts.closed().fuse());
            let mut bind = std::pin::pin!(self.sdk.adapter.bind(&self.source, &selected).fuse());
            futures_util::select! {
                _ = cancel => return Err(interrupted()),
                _ = closed => return Err(interrupted()),
                result = bind => result.map_err(cli_error)?,
            }
        };
        let fingerprint = json!({"request":envelope,"model":self.resolved,"modelOption":self.model_option,"effort":self.effort,
            "agent":context.agent.as_str(),"directory":binding.directory,"version":binding.version,"credential":selected.id().as_str(),
            "generation":selected.account_generation()});
        let mut state = {
            let mut cancel = std::pin::pin!(wait_cancelled(&mut cancelled).fuse());
            let mut closed = std::pin::pin!(parts.closed().fuse());
            let mut lock = std::pin::pin!(slot.state.lock().fuse());
            futures_util::select! {
                _ = cancel => return Err(interrupted()),
                _ = closed => return Err(interrupted()),
                state = lock => state,
            }
        };
        let current = if let Some(previous) = state.take() {
            let auth_matches = previous.fingerprint["credential"] == fingerprint["credential"]
                && previous.fingerprint["generation"] == fingerprint["generation"];
            if !auth_matches {
                previous.native.close(true).await;
                return Err(credential_error());
            }
            let tail = history
                .strip_prefix(previous.history.as_slice())
                .and_then(|tail| tail.split_first())
                .filter(|(assistant, _)| *assistant == &previous.assistant)
                .map(|(_, tail)| tail);
            match tail {
                None => {
                    let active = previous.native.turn.is_some();
                    previous.native.close(active).await;
                    if active {
                        return Err(incompatible());
                    }
                    None
                }
                Some(tail) => {
                    let first_new_user = previous
                        .history
                        .iter()
                        .filter(|entry| entry["role"] == "user")
                        .count();
                    let has_steer = input
                        .current_user_inputs
                        .iter()
                        .any(|index| *index >= first_new_user);
                    let retained =
                        first_new_user.saturating_sub(previous.native.observations.len());
                    users[..retained].fill(Inclusion::Retained);
                    let new_prompt = || {
                        crate::resources::acp::awaits_reply(&history, &input.current_user_inputs)
                            .then(|| user_prompt(tail))
                            .flatten()
                    };
                    if previous.fingerprint == fingerprint {
                        let mut native = previous.native;
                        if current_account(&self.credentials, &selected).await.is_err() {
                            native.close(true).await;
                            return Err(credential_error());
                        }
                        if ensure_reuse_not_denied(policy, context, self.sdk.adapter.executable())
                            .is_err()
                        {
                            native.close(true).await;
                            return Err(AiError::output(
                                "Claude Agent ACP launch was rejected by YCoding policy",
                            ));
                        }
                        if native.turn.is_some() {
                            if has_steer {
                                native.close(true).await;
                                None
                            } else {
                                if let Err(error) = handoff.validate().await {
                                    native.close(true).await;
                                    return Err(error);
                                }
                                match native.resume(tail, false).await {
                                    Ok(Some(observations)) => {
                                        users[retained..].fill(Inclusion::Dropped);
                                        handoff.dispatched(&users, false);
                                        native.observations.extend(observations);
                                        Some(native)
                                    }
                                    Ok(None) => {
                                        native.close(true).await;
                                        None
                                    }
                                    Err(error) => {
                                        native.close(true).await;
                                        return Err(error);
                                    }
                                }
                            }
                        } else if let Some(prompt) = new_prompt() {
                            native.begin(prompt, &handoff, &users).await?;
                            Some(native)
                        } else {
                            native.close(false).await;
                            None
                        }
                    } else {
                        let identity_matches = [
                            "model",
                            "modelOption",
                            "effort",
                            "agent",
                            "directory",
                            "version",
                            "credential",
                            "generation",
                        ]
                        .into_iter()
                        .all(|key| previous.fingerprint[key] == fingerprint[key]);
                        let mut native = previous.native;
                        let mut reused = None;
                        let can_dynamic_update = identity_matches
                            && native.turn.is_none()
                            && only_tools_changed(
                                &previous.fingerprint["request"],
                                &fingerprint["request"],
                            );
                        if can_dynamic_update
                            && let Some(prompt) = new_prompt()
                            && let Ok((name_map, tools, definitions)) =
                                build_bridged_tools(&envelope)
                            && !definitions.is_empty()
                            && native.bridge.is_some()
                        {
                            if current_account(&self.credentials, &selected).await.is_err() {
                                native.close(true).await;
                                return Err(credential_error());
                            }
                            if ensure_reuse_not_denied(
                                policy,
                                context,
                                self.sdk.adapter.executable(),
                            )
                            .is_err()
                            {
                                native.close(true).await;
                                return Err(AiError::output(
                                    "Claude Agent ACP launch was rejected by YCoding policy",
                                ));
                            }
                            if let Some(bridge) = native.bridge.as_ref()
                                && matches!(bridge.update_tools(&definitions).await, Ok(true))
                            {
                                native.name_map = name_map;
                                native.tools = tools;
                                native
                                    .session
                                    .set_authorized_tools(native.tools.keys().cloned().collect());
                                native.begin(prompt, &handoff, &users).await?;
                                reused = Some(native);
                            } else {
                                native.close(false).await;
                            }
                        } else if native.turn.is_none() {
                            native.close(false).await;
                        } else {
                            let permitted = identity_matches && has_steer;
                            native.close(true).await;
                            if !permitted {
                                return Err(incompatible());
                            }
                        }
                        reused
                    }
                }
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
                usize::MAX,
            )
            .ok_or_else(incompatible)?;
            let mut native = {
                let mut cancel = std::pin::pin!(wait_cancelled(&mut cancelled).fuse());
                let mut closed = std::pin::pin!(parts.closed().fuse());
                let mut opening = std::pin::pin!(self.open(&binding, &envelope).fuse());
                futures_util::select! {
                    _ = cancel => return Err(interrupted()),
                    _ = closed => return Err(interrupted()),
                    result = opening => result?,
                }
            };
            if current_account(&self.credentials, &selected).await.is_err() {
                native.close(true).await;
                return Err(credential_error());
            }
            users.fill(Inclusion::Sent);
            native.begin(prompt, &handoff, &users).await?;
            native
        };
        let operation = async {
            loop {
                current_account(&self.credentials, &selected)
                    .await
                    .map_err(|_| credential_error())?;
                let frames =
                    crate::exec::timeout(Duration::from_secs(180), native.advance(&self.resolved))
                        .await
                        .map_err(|_| AiError::output("Claude Code turn timed out"))??;
                current_account(&self.credentials, &selected)
                    .await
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
        let finished = {
            let mut cancel = std::pin::pin!(wait_cancelled(&mut cancelled).fuse());
            let mut closed = std::pin::pin!(parts.closed().fuse());
            let mut op = std::pin::pin!(operation.fuse());
            futures_util::select! {
                _ = cancel => Err(interrupted()),
                _ = closed => Err(interrupted()),
                result = op => result,
            }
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
        let (name_map, tools, definitions) = build_bridged_tools(envelope)?;
        let context = self.context.as_ref().ok_or_else(invalid)?;
        let policy = self.policy.as_ref().ok_or_else(invalid)?;
        let system = envelope["system"].as_str();
        let system_mode = envelope["systemMode"].as_str();
        let allow_tools = envelope["allowTools"].as_bool().unwrap_or(true);
        let output_tokens = envelope["outputTokens"].as_str();
        let runtime = std::env::current_exe()
            .map_err(|_| AiError::output("YCoding runtime executable is unavailable"))?;
        let bridge = if definitions.is_empty() {
            None
        } else {
            Some(
                provider_mcp::Bridge::open_for_claude_with_names(&definitions, &runtime)
                    .await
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
        let authorized_tools: BTreeSet<String> = tools.keys().cloned().collect();
        let session = self
            .sdk
            .adapter
            .open(
                binding,
                &self.resolved,
                self.model_option.as_deref(),
                self.effort.as_deref(),
                system,
                system_mode == Some("preset"),
                allow_tools,
                output_tokens,
                mcp,
                authorized_tools,
                (context, policy.clone(), runtime),
            )
            .await
            .map_err(cli_error)?;
        Ok(Native {
            session,
            bridge,
            name_map,
            tools,
            version: binding.version.clone(),
            initialized: false,
            turn: None,
            observations: Vec::new(),
        })
    }
}

fn only_tools_changed(previous: &Value, current: &Value) -> bool {
    let (Some(prev), Some(curr)) = (previous.as_object(), current.as_object()) else {
        return false;
    };
    prev.get("tools") != curr.get("tools")
        && prev.get("system") == curr.get("system")
        && prev.get("systemMode") == curr.get("systemMode")
        && prev.get("allowTools") == curr.get("allowTools")
        && prev.get("outputTokens") == curr.get("outputTokens")
}

fn ensure_reuse_not_denied(
    policy: &LeafPolicy,
    context: &Context,
    executable: &std::path::Path,
) -> Result<(), Error> {
    let resource: ycoding_schema::LosslessString = format!("{} ", executable.display()).into();
    let permission = policy.permissions.evaluate_effective(
        &context.session_id,
        Some(&context.agent),
        &"shell".into(),
        &resource,
    );
    if !matches!(
        permission,
        Ok(crate::tools::policy::Effect::Allow | crate::tools::policy::Effect::Ask)
    ) {
        return Err(Error::ClaudeAgent(
            "Claude Agent ACP launch was rejected by YCoding policy",
        ));
    }
    let guardrail = policy
        .guardrails
        .evaluate(&crate::process::guardrails::Input {
            session_id: context.session_id.clone(),
            action: "shell".into(),
            resources: vec![resource],
            metadata: None,
            skip_review: true,
            holder: Some(context.invocation_id().clone()),
            source: Some(context.source.clone()),
        });
    if !matches!(
        guardrail,
        Ok(evaluation) if evaluation.effect != crate::tools::policy::Effect::Deny
    ) {
        return Err(Error::ClaudeAgent(
            "Claude Agent ACP launch was rejected by YCoding policy",
        ));
    }
    Ok(())
}

type BridgedTools = (
    NameMap,
    BTreeMap<String, String>,
    Vec<(String, llm::ToolDefinition)>,
);

fn build_bridged_tools(envelope: &Value) -> Result<BridgedTools, AiError> {
    let Some(rows) = envelope["tools"].as_array() else {
        return Err(invalid());
    };
    let allow_tools = envelope["allowTools"].as_bool().unwrap_or(true);
    if !allow_tools {
        return Ok((NameMap::default(), BTreeMap::new(), Vec::new()));
    }
    let logical_names = rows
        .iter()
        .map(|tool| tool["name"].as_str().ok_or_else(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let name_map = NameMap::from_logical_names(ProviderKind::ClaudeCode, &logical_names)
        .map_err(|_| invalid())?;
    let tools = name_map.qualified_to_logical();
    let mut definitions = Vec::with_capacity(rows.len());
    for tool in rows {
        let logical_name = tool["name"].as_str().ok_or_else(invalid)?;
        let description = tool["description"].as_str().ok_or_else(invalid)?;
        let mcp_name = name_map.mcp_name(logical_name).ok_or_else(invalid)?;
        let bridged_description = if mcp_name != logical_name {
            format!("{logical_name}: {description}")
        } else {
            description.to_owned()
        };
        let input_schema_json =
            ycoding_schema::parse_json(&tool["inputSchema"].to_string()).map_err(|_| invalid())?;
        let sanitized_input =
            downstream::sanitize_input_schema(&input_schema_json, ProviderKind::ClaudeCode)
                .map_err(|_| invalid())?;
        let input_schema =
            ycoding_schema::parse_json(&sanitized_input.to_string()).map_err(|_| invalid())?;
        let output_schema = match tool.get("outputSchema") {
            Some(value) if !value.is_null() => {
                let parsed =
                    ycoding_schema::parse_json(&value.to_string()).map_err(|_| invalid())?;
                downstream::sanitize_output_schema(&parsed)
                    .map(|schema| ycoding_schema::parse_json(&schema.to_string()))
                    .transpose()
                    .map_err(|_| invalid())?
            }
            _ => None,
        };
        let metadata = match tool.get("metadata") {
            Some(value) if !value.is_null() => {
                Some(ycoding_schema::parse_json(&value.to_string()).map_err(|_| invalid())?)
            }
            _ => None,
        };
        definitions.push((
            logical_name.to_owned(),
            llm::ToolDefinition {
                name: mcp_name.into(),
                description: bridged_description.into(),
                input_schema,
                output_schema,
                cache: None,
                metadata,
                native: None,
            },
        ));
    }
    Ok((name_map, tools, definitions))
}

impl Native {
    async fn begin(
        &mut self,
        prompt: String,
        handoff: &LanguageHandoff,
        users: &[Inclusion],
    ) -> Result<(), AiError> {
        handoff.validate().await?;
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
            request: crate::exec::spawn(self.session.prompt(prompt)),
            stream: Stream::new(self.initialized),
            proposals: VecDeque::new(),
            awaiting: PendingBatch::default(),
        });
        handoff.dispatched(users, true);
        Ok(())
    }

    async fn advance(&mut self, model: &str) -> Result<Vec<Value>, AiError> {
        let Some(turn) = self.turn.as_mut() else {
            return Err(invalid());
        };
        if !turn.awaiting.is_empty() {
            return Err(invalid());
        }
        let mut batch_deadline: Option<std::time::Instant> = None;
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
                    let _ = call
                        .reply
                        .send(ToolResultPayload::error("Unbound Claude Code tool call"));
                } else {
                    retained.push_back(call);
                }
            }
            turn.proposals = retained;
            let pending_ids = turn.stream.pending_tool_ids();
            let all_confirmed =
                !pending_ids.is_empty() && pending_ids.iter().all(|id| turn.stream.knows_call(id));
            if all_confirmed {
                let matched_count = pending_ids
                    .iter()
                    .filter(|id| {
                        turn.proposals.iter().any(|call| {
                            !call.cancelled.is_cancelled()
                                && call.native_tool_use_id.as_deref() == Some(id.as_str())
                                && turn.stream.matches(
                                    id,
                                    &format!("{PREFIX}{}", call.name),
                                    &call.arguments,
                                    &self.tools,
                                )
                        })
                    })
                    .count();
                let ready_full = matched_count == pending_ids.len();
                let ready_partial_timeout = matched_count > 0
                    && batch_deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline);
                if ready_full || ready_partial_timeout {
                    let mut batch = Vec::with_capacity(matched_count);
                    for id in &pending_ids {
                        if let Some(index) = turn.proposals.iter().position(|call| {
                            !call.cancelled.is_cancelled()
                                && call.native_tool_use_id.as_deref() == Some(id.as_str())
                                && turn.stream.matches(
                                    id,
                                    &format!("{PREFIX}{}", call.name),
                                    &call.arguments,
                                    &self.tools,
                                )
                        }) {
                            let call = turn.proposals.remove(index).ok_or_else(invalid)?;
                            batch.push((id.clone(), call));
                        }
                    }
                    if !batch.is_empty() {
                        let providers: Vec<(String, String)> = batch
                            .iter()
                            .map(|(id, call)| (id.clone(), format!("{PREFIX}{}", call.name)))
                            .collect();
                        let specs: Vec<(&str, &str, &Value)> = providers
                            .iter()
                            .zip(batch.iter())
                            .map(|((id, provider), (_, call))| {
                                (id.as_str(), provider.as_str(), &call.arguments)
                            })
                            .collect();
                        let frames = turn.stream.admit_batch(&specs, &self.tools)?;
                        for (id, call) in batch {
                            turn.awaiting.push(id, call);
                        }
                        return Ok(frames);
                    }
                }
                if matched_count > 0 && batch_deadline.is_none() {
                    batch_deadline = Some(std::time::Instant::now() + Duration::from_millis(250));
                } else if matched_count == 0 {
                    batch_deadline = None;
                }
            } else {
                batch_deadline = None;
            }
            enum AdvanceEvent {
                Frame(Result<Option<Value>, Error>),
                Response(
                    Result<
                        agent_client_protocol::Result<schema::PromptResponse>,
                        crate::exec::TaskError,
                    >,
                ),
                Proposal(Option<provider_mcp::Proposal>),
                Deadline,
            }
            let event = {
                let mut next_fut = std::pin::pin!(self.session.next().fuse());
                let mut req_fut = std::pin::pin!((&mut turn.request).fuse());
                let mut prop_fut = std::pin::pin!(
                    async {
                        if let Some(bridge) = &mut self.bridge {
                            bridge.next().await
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut deadline_fut = std::pin::pin!(
                    async {
                        match batch_deadline {
                            Some(deadline) => crate::exec::sleep_until(deadline).await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                futures_util::select_biased! {
                    next = next_fut => AdvanceEvent::Frame(next),
                    response = req_fut => AdvanceEvent::Response(response),
                    proposal = prop_fut => AdvanceEvent::Proposal(proposal),
                    _ = deadline_fut => AdvanceEvent::Deadline,
                }
            };
            match event {
                AdvanceEvent::Frame(next) => {
                    if let Some(frame) = next.map_err(cli_error)? {
                        let frames = turn.stream.raw(&frame, model, &self.version, &self.tools)?;
                        if !frames.is_empty() {
                            return Ok(frames);
                        }
                    }
                }
                AdvanceEvent::Response(response) => {
                    let response = response.map_err(|_| invalid())?.map_err(prompt_error)?;
                    let response = serde_json::to_value(response).map_err(|_| invalid())?;
                    let reason = response["stopReason"].as_str().ok_or_else(invalid)?;
                    let Some(mut turn) = self.turn.take() else {
                        return Err(invalid());
                    };
                    for proposal in turn.proposals.drain(..) {
                        let _ = proposal
                            .reply
                            .send(ToolResultPayload::error("Unbound Claude Code tool call"));
                    }
                    let finished = turn.stream.finish(reason)?;
                    self.initialized = true;
                    return Ok(vec![finished]);
                }
                AdvanceEvent::Proposal(proposal) => {
                    let call = proposal.ok_or_else(invalid)?;
                    if call.native_tool_use_id.is_none()
                        || !self.tools.contains_key(&format!("{PREFIX}{}", call.name))
                    {
                        let _ = call
                            .reply
                            .send(ToolResultPayload::error("Unbound Claude Code tool call"));
                    } else if !call.cancelled.is_cancelled() {
                        if turn.proposals.len() >= 32 {
                            return Err(invalid());
                        }
                        turn.proposals.push_back(call);
                    }
                }
                AdvanceEvent::Deadline => {}
            }
        }
    }

    async fn close(mut self, interrupt: bool) {
        if let Some(mut turn) = self.turn.take() {
            turn.awaiting.cancel_all("Claude Code session closed");
            for proposal in turn.proposals.drain(..) {
                let _ = proposal
                    .reply
                    .send(ToolResultPayload::error("Claude Code session closed"));
            }
            turn.request.abort();
        }
        let _ = self.session.close(interrupt).await;
    }

    async fn resume(
        &mut self,
        tail: &[Value],
        has_steer: bool,
    ) -> Result<Option<Vec<String>>, AiError> {
        let Some(turn) = self.turn.as_mut() else {
            return Err(invalid());
        };
        turn.resume(tail, has_steer, &self.name_map)
    }
}

impl Turn {
    fn resume(
        &mut self,
        tail: &[Value],
        has_steer: bool,
        name_map: &NameMap,
    ) -> Result<Option<Vec<String>>, AiError> {
        if self.awaiting.is_empty() {
            return Err(invalid());
        }
        let (results, observations) = match tool_continuation(tail, has_steer) {
            Ok(parsed) => parsed,
            Err(error) => {
                let _ = std::mem::take(&mut self.awaiting);
                return Err(error);
            }
        };
        match self
            .awaiting
            .deliver_matched(results, |mcp| name_map.logical_from_mcp(mcp))
        {
            Ok(()) => Ok(Some(observations)),
            Err(downstream::ToolDeliveryError::ReceiverGone) => {
                self.awaiting
                    .cancel_all("The Claude Code tool receiver ended");
                Ok(None)
            }
            Err(downstream::ToolDeliveryError::Mismatch(_)) => {
                let _ = std::mem::take(&mut self.awaiting);
                Err(AiError::invalid(
                    "Claude Code continuation did not contain the matching YCoding tool result",
                ))
            }
        }
    }
}

type ToolContinuation = (Vec<(String, String, ToolResultPayload)>, Vec<String>);

fn tool_continuation(tail: &[Value], has_steer: bool) -> Result<ToolContinuation, AiError> {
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
    let tool_count = tail
        .iter()
        .take_while(|entry| entry["role"] == "tool")
        .count();
    if tool_count == 0 {
        return Err(invalid());
    }
    let mut results = Vec::new();
    for entry in &tail[..tool_count] {
        let rows = entry["results"].as_array().ok_or_else(invalid)?;
        if rows.is_empty() {
            return Err(invalid());
        }
        for result in rows {
            let id = result["id"].as_str().ok_or_else(invalid)?.to_owned();
            let name = result["name"].as_str().ok_or_else(invalid)?.to_owned();
            let payload = ToolResultPayload::decode_wire(result).ok_or_else(invalid)?;
            results.push((id, name, payload));
        }
    }
    let observations = tail[tool_count..]
        .iter()
        .map(|entry| {
            (entry["role"] == "user")
                .then(|| entry["text"].as_str())
                .flatten()
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(invalid)?;
    Ok((results, observations))
}

async fn publish(
    parts: &async_channel::Sender<Result<JsonValue, AiError>>,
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

fn prompt_error(error: agent_client_protocol::Error) -> AiError {
    use ycoding_ai::provider_error::Reason;

    if let Some(authentication) = super::adapter::authentication_required(&error) {
        return cli_error(authentication);
    }
    if error.code == agent_client_protocol::ErrorCode::REQUEST_CANCELLED {
        return AiError::interrupted();
    }
    match error
        .data
        .as_ref()
        .and_then(|data| data["errorKind"].as_str())
    {
        Some("rate_limit") => AiError::new(Reason::RateLimit, "Claude Code rate limit exceeded"),
        Some("billing_error" | "account_on_hold") => AiError::new(
            Reason::QuotaExceeded,
            "The selected Claude Code subscription cannot run this request",
        ),
        _ => AiError::output("Claude Agent ACP did not settle the submitted prompt"),
    }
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
            .map(|part| {
                part.text
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(unsupported)
            })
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
                            system.push(text.to_owned());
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
                        let encoded = ToolResultPayload::from_llm_tool_result(result).encode_wire();
                        let mut fields = match encoded {
                            JsonValue::Object(map) => map,
                            _ => return Err(unsupported()),
                        };
                        fields.insert("id".into(), result.id.encode());
                        fields.insert("name".into(), result.name.encode());
                        results.push(JsonValue::Object(fields));
                    }
                    _ => return Err(unsupported()),
                }
            }
            match message.role {
                llm::Role::User => {
                    let mut entry = ObjectEncoder::new()
                        .field("role", &"user".encode())
                        .field("text", &content.encode());
                    if message.context_only {
                        entry = entry.field(crate::resources::acp::PROMPT_CONTEXT, &true);
                    }
                    history.push(entry.finish());
                }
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
        let tool_choice_none = request.tool_choice == Some(llm::ToolChoice::None);
        let tool_names: Vec<&str> = if tool_choice_none {
            Vec::new()
        } else {
            request
                .tools
                .iter()
                .filter_map(|tool| tool.name.as_str())
                .collect()
        };
        let tools = request
            .tools
            .iter()
            .filter(|_| !tool_choice_none)
            .map(|tool| {
                let mut entry = vec![
                    ("name", tool.name.encode()),
                    ("description", tool.description.encode()),
                    ("inputSchema", claude_tool_input_schema(&tool.input_schema)?),
                ];
                if let Some(output_schema) = tool
                    .output_schema
                    .as_ref()
                    .and_then(downstream::sanitize_output_schema)
                    && let Ok(encoded) = ycoding_schema::parse_json(&output_schema.to_string())
                {
                    entry.push(("outputSchema", encoded));
                }
                if let Some(metadata) = &tool.metadata {
                    entry.push(("metadata", metadata.clone()));
                }
                Ok(object(&entry))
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
            if system.first().map(String::as_str) != Some(RUNTIME_INFO) {
                system.insert(0, RUNTIME_INFO.to_owned());
            }
        }
        let composed_system = downstream::compose_system_prompt(
            ProviderKind::ClaudeCode,
            &system,
            &tool_names,
            tool_choice_none,
        );
        let mut fields = vec![
            ("history", JsonValue::Array(history)),
            ("tools", JsonValue::Array(tools)),
            ("allowTools", (!tool_choice_none).encode()),
            ("system", composed_system.encode()),
        ];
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
                Some(JsonValue::Number(value)) => ((0.0..=super::stream::MAX_TOKEN_COUNT as f64)
                    .contains(value)
                    && value.fract() == 0.0)
                    .then_some(*value),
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
                provider_metadata: field(usage, "cache_creation").and_then(|creation| {
                    let buckets = super::stream::CACHE_CREATION_BUCKETS
                        .into_iter()
                        .filter_map(|key| {
                            tokens(creation, key).map(|count| (key, JsonValue::Number(count)))
                        })
                        .collect::<Vec<_>>();
                    (!buckets.is_empty()).then(|| {
                        object(&[("anthropic", object(&[("cache_creation", object(&buckets))]))])
                    })
                }),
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
    let sanitized = downstream::sanitize_input_schema(schema, ProviderKind::ClaudeCode)
        .map_err(|_| AiError::invalid("Invalid tool input schema for Claude Code"))?;
    ycoding_schema::parse_json(&sanitized.to_string())
        .map_err(|_| AiError::invalid("Invalid Claude Code tool schema"))
}
