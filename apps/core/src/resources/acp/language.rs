#[cfg(unix)]
use super::client::{Client, Incoming, PromptResponse};
use super::{Connected, Error, Host, Selection};
#[cfg(unix)]
use agent_client_protocol::JsonRpcMessage;
use agent_client_protocol::v1::schema;
use maitake_sync::Mutex;
use serde_json::{Value, json};
use std::{future::Future, pin::Pin, sync::Arc};
use ycoding_ai::{
    llm,
    route::{
        Inclusion, LanguageAttempt, LanguageFuture, LanguageHandoff, LanguageParts, ProcessInput,
        Protocol, Route, StreamParser, Transport,
    },
};
use ycoding_schema::{JsonObject, JsonValue, LosslessString};

use crate::resources::downstream;
#[cfg(unix)]
use crate::resources::provider_mcp::{Bridge, Proposal};
use crate::session::context_pressure;

#[cfg(unix)]
type Prompt = Pin<Box<dyn Future<Output = agent_client_protocol::Result<PromptResponse>> + Send>>;
const REPLAY_ANCHOR: &str = "ycodingReplayAnchor";
pub(crate) const PROMPT_CONTEXT: &str = "ycodingPromptContext";
#[cfg(unix)]
#[derive(Default)]
struct Permissions {
    entries: std::collections::BTreeMap<String, Option<(String, Value)>>,
    order: std::collections::VecDeque<String>,
    failed: std::collections::BTreeMap<String, schema::ToolCallUpdateFields>,
}

#[cfg(unix)]
impl Permissions {
    fn contains_key(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    fn insert_pending(&mut self, id: String, name: String, args: Value) {
        self.entries.insert(id.clone(), Some((name, args)));
        self.order.push_back(id);
    }

    fn take_matching(
        &mut self,
        native_id: Option<&str>,
        name: &str,
        args: &Value,
    ) -> Option<String> {
        if let Some(native) = native_id {
            let slot = self.entries.get_mut(native)?;
            if slot
                .as_ref()
                .is_some_and(|(other_name, other_args)| other_name == name && other_args == args)
            {
                *slot = None;
                return Some(native.to_owned());
            }
            return None;
        }
        let id = self
            .order
            .iter()
            .find(|id| {
                self.entries.get(*id).and_then(Option::as_ref).is_some_and(
                    |(other_name, other_args)| other_name == name && other_args == args,
                )
            })?
            .clone();
        if let Some(slot) = self.entries.get_mut(&id) {
            *slot = None;
        }
        Some(id)
    }

    fn has_pending(&self) -> bool {
        self.entries
            .iter()
            .any(|(id, entry)| entry.is_some() && !self.failed.contains_key(id))
    }
}

#[cfg(unix)]
enum PromptOutcome {
    Tools {
        text: bool,
        reasoning: bool,
        calls: Vec<(String, Proposal)>,
        context: Option<(u64, u64)>,
    },
    Finished {
        text: bool,
        reasoning: bool,
        answered: bool,
        response: Result<PromptResponse, ycoding_ai::Error>,
        context: Option<(u64, u64)>,
    },
}

struct AcpProtocol;

impl Protocol for AcpProtocol {
    fn uses_mcp_tools(&self) -> bool {
        true
    }

    fn id(&self) -> &'static str {
        ycoding_ai::ai_sdk::Protocol.id()
    }

    fn lower(&self, request: &llm::Request) -> Result<JsonValue, ycoding_ai::Error> {
        let mut request = request.clone();
        let tool_choice_none = request.tool_choice == Some(llm::ToolChoice::None);
        if tool_choice_none {
            request.tools.clear();
        }
        let base_sections: Vec<String> = request
            .system
            .iter()
            .map(|part| part.text.to_utf8().unwrap_or_default())
            .collect();
        let tool_names: Vec<&str> = request
            .tools
            .iter()
            .filter_map(|tool| tool.name.as_str())
            .collect();
        let sanitized_inputs = request
            .tools
            .iter()
            .map(|definition| {
                downstream::sanitize_input_schema(
                    &definition.input_schema,
                    downstream::ProviderKind::Antigravity,
                )
                .map_err(ycoding_ai::Error::invalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut composed = downstream::compose_system_prompt(
            downstream::ProviderKind::Antigravity,
            &base_sections,
            &tool_names,
            tool_choice_none,
        );
        if !tool_choice_none
            && !request.tools.is_empty()
            && let Ok(name_map) = downstream::NameMap::from_logical_names(
                downstream::ProviderKind::Antigravity,
                &tool_names,
            )
        {
            let catalog_entries: Vec<(String, String, String, Value)> = request
                .tools
                .iter()
                .zip(sanitized_inputs.iter())
                .filter_map(|(definition, schema)| {
                    let logical = definition.name.as_str()?;
                    let mcp = name_map.mcp_name(logical)?;
                    let description = definition.description.as_str().unwrap_or_default();
                    Some((
                        logical.to_owned(),
                        mcp.to_owned(),
                        description.to_owned(),
                        schema.clone(),
                    ))
                })
                .collect();
            let catalog = downstream::render_compact_tool_catalog(&catalog_entries);
            if !catalog.is_empty() {
                composed.push_str("\n\n");
                composed.push_str(&catalog);
            }
        }
        request.system = vec![llm::TextPart::from(LosslessString::from(composed))];
        let mut system_updates = Vec::new();
        let mut tool_payloads = JsonObject::new();
        for message in &request.messages {
            for part in &message.content {
                if let llm::Part::ToolResult(result) = part
                    && result.provider_executed != Some(true)
                {
                    tool_payloads.insert(
                        result.id.clone(),
                        downstream::ToolResultPayload::from_llm_tool_result(result).encode_wire(),
                    );
                }
            }
        }
        request.messages.retain(|message| {
            if message.role != llm::Role::System {
                return true;
            }
            system_updates.extend(message.content.iter().filter_map(|part| match part {
                llm::Part::Text(part) => Some(JsonValue::String(part.text.clone())),
                _ => None,
            }));
            false
        });
        let mut body = ycoding_ai::ai_sdk::Protocol.lower(&request)?;
        let JsonValue::Object(fields) = &mut body else {
            return Err(ycoding_ai::Error::invalid("Invalid ACP request body"));
        };
        if let Some(JsonValue::Array(prompt)) = fields.get_mut(&"prompt".into()) {
            let entries = prompt.iter_mut().filter_map(|value| match value {
                JsonValue::Object(entry)
                    if entry.get(&"role".into()) == Some(&JsonValue::String("user".into())) =>
                {
                    Some(entry)
                }
                _ => None,
            });
            for (message, entry) in request
                .messages
                .iter()
                .filter(|m| m.role == llm::Role::User)
                .zip(entries)
            {
                if message.context_only {
                    entry.insert(PROMPT_CONTEXT.into(), JsonValue::Bool(true));
                }
                if request.history_anchor_id.is_some() && message.id == request.history_anchor_id {
                    entry.insert(REPLAY_ANCHOR.into(), JsonValue::Bool(true));
                }
            }
        }
        if let Some(JsonValue::Array(lowered_tools)) = fields.get_mut(&"tools".into()) {
            for ((definition, sanitized_input), lowered) in request
                .tools
                .iter()
                .zip(sanitized_inputs.iter())
                .zip(lowered_tools.iter_mut())
            {
                let JsonValue::Object(entry) = lowered else {
                    continue;
                };
                let sanitized_input = ycoding_schema::parse_json(&sanitized_input.to_string())
                    .map_err(|_| {
                        ycoding_ai::Error::invalid("Invalid sanitized tool input schema")
                    })?;
                entry.insert("inputSchema".into(), sanitized_input);
                if let Some(output_schema) = &definition.output_schema
                    && let Some(sanitized_output) =
                        downstream::sanitize_output_schema(output_schema)
                {
                    let sanitized_output =
                        ycoding_schema::parse_json(&sanitized_output.to_string()).map_err(
                            |_| ycoding_ai::Error::invalid("Invalid sanitized tool output schema"),
                        )?;
                    entry.insert("outputSchema".into(), sanitized_output);
                }
                if let Some(metadata) = &definition.metadata {
                    entry.insert("metadata".into(), metadata.clone());
                }
            }
        }
        fields.insert("acpSystemUpdates".into(), JsonValue::Array(system_updates));
        fields.insert("acpToolPayloads".into(), JsonValue::Object(tool_payloads));
        Ok(body)
    }

    fn parser(&self, _: &llm::Request) -> Box<dyn StreamParser> {
        ycoding_ai::ai_sdk::downstream_parser()
    }

    fn terminal(&self, event: &JsonValue) -> bool {
        ycoding_ai::ai_sdk::Protocol.terminal(event)
    }
}

#[cfg(unix)]
struct Live {
    provider: Prepared,
    bridge: Option<Bridge>,
    name_map: downstream::NameMap,
    /// The outstanding `session/prompt`, or `None` while the session is parked between turns.
    prompt: Option<Prompt>,
    session: schema::SessionId,
    pending: downstream::PendingBatch,
    permissions: Permissions,
    history: Vec<Value>,
    users: Vec<Inclusion>,
    tools: Value,
    system: String,
    system_updates: Vec<String>,
    deferred_context: bool,
    selection: Vec<(String, String)>,
    sampling: Sampling,
    provider_tools: ProviderTools,
}

struct Prepared {
    connection: Connected,
    initialized: schema::InitializeResponse,
    capacity: i64,
}

#[cfg(unix)]
#[allow(clippy::large_enum_variant)]
enum SessionSlot {
    Live(Live),
    Idle(Prepared),
}

#[cfg(unix)]
impl SessionSlot {
    fn negotiated(&self) -> (i64, schema::PromptCapabilities) {
        let provider = match self {
            Self::Live(live) => &live.provider,
            Self::Idle(provider) => provider,
        };
        (
            provider.capacity,
            provider.connection.client.prompt_capabilities(),
        )
    }

    async fn cancel(self) {
        match self {
            Self::Live(live) => live.cancel().await,
            Self::Idle(provider) => {
                let _ = provider.connection.shutdown().await;
            }
        }
    }
}

#[cfg(not(unix))]
struct SessionSlot;

#[derive(Clone, Default)]
pub(crate) struct Conversation {
    live: Arc<Mutex<Option<SessionSlot>>>,
    stopped: crate::tools::code_mode::Cancellation,
}

impl Conversation {
    pub(crate) async fn cancel(&self) {
        self.stopped.cancel();
        #[cfg(unix)]
        if let Some(live) = self.live.lock().await.take() {
            live.cancel().await;
        }
    }
}

#[cfg(unix)]
impl Live {
    async fn close(self) -> Result<Prepared, Error> {
        let Self {
            mut provider,
            prompt,
            session,
            bridge,
            mut pending,
            ..
        } = self;
        pending.cancel_all("ACP provider session closed");
        if let Some(prompt) = prompt {
            let _ = provider
                .connection
                .client
                .cancel_prompt(&session, prompt)
                .await;
        }
        let closed = provider.connection.close_session(&session).await;
        drop(bridge);
        if let Err(error) = closed {
            let _ = provider.connection.shutdown().await;
            return Err(error);
        }
        Ok(provider)
    }

    async fn cancel(self) {
        if let Ok(provider) = self.close().await {
            let _ = provider.connection.shutdown().await;
        }
    }
}

#[cfg(unix)]
struct Body {
    system: String,
    system_updates: Vec<String>,
    tools: Vec<Value>,
    tool_payloads: Option<serde_json::Map<String, Value>>,
    history: Vec<Value>,
}

#[cfg(unix)]
impl Body {
    fn parse(body: &JsonValue) -> Result<Self, &'static str> {
        let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(body))
            .map_err(|_| "invalid request body")?;
        let prompt = body["prompt"].as_array().ok_or("invalid prompt format")?;
        let tools = body["tools"].as_array().ok_or("invalid tool list")?.clone();
        let system = prompt
            .iter()
            .filter(|message| message["role"] == "system")
            .map(|message| {
                message["content"]
                    .as_str()
                    .ok_or("invalid system instructions")
            })
            .collect::<Result<Vec<_>, _>>()?
            .join("\n\n");
        let system_updates = body["acpSystemUpdates"]
            .as_array()
            .ok_or("invalid system instructions")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or("invalid system instructions")
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            system,
            system_updates,
            tools,
            tool_payloads: body
                .get("acpToolPayloads")
                .and_then(Value::as_object)
                .cloned(),
            history: prompt
                .iter()
                .filter(|message| message["role"] != "system")
                .cloned()
                .collect(),
        })
    }
}

#[cfg(unix)]
impl Conversation {
    pub(crate) async fn downstream(
        &self,
        request: &llm::Request,
        current_input_ids: &[LosslessString],
        selection: &Selection,
    ) -> Option<context_pressure::Downstream> {
        let body = Body::parse(&AcpProtocol.lower(request).ok()?).ok()?;
        let current: Vec<usize> = request
            .messages
            .iter()
            .filter(|message| message.role == llm::Role::User)
            .enumerate()
            .filter(|(_, message)| {
                message
                    .id
                    .as_ref()
                    .is_some_and(|id| current_input_ids.contains(id))
            })
            .map(|(index, _)| index)
            .collect();
        let slot = self.live.lock().await;
        let previous = match slot.as_ref() {
            Some(SessionSlot::Live(live)) => Some((resume_context(live), live.sampling.retained)),
            _ => None,
        };
        outgoing(
            previous
                .as_ref()
                .map(|(context, sample)| (context, *sample)),
            &body,
            selection,
            &current,
        )
    }
}

#[cfg(unix)]
#[derive(Default)]
struct Sampling {
    context: Option<(u64, u64)>,
    retained: Option<Sample>,
}

#[cfg(unix)]
impl Sampling {
    fn begin_turn(&mut self) {
        self.context = None;
    }

    fn settle(&mut self, observed: Option<(u64, u64)>, history: usize) -> Option<(u64, u64)> {
        if let Some(context) = observed.filter(|(_, size)| *size > 0) {
            self.retained = Some(Sample {
                context,
                covered: history,
            });
        }
        self.context = observed.or(self.context);
        self.context
    }
}

#[cfg(unix)]
#[derive(Clone, Copy)]
struct Sample {
    context: (u64, u64),
    covered: usize,
}

#[cfg(unix)]
fn outgoing(
    previous: Option<(&ResumeContext<'_>, Option<Sample>)>,
    body: &Body,
    selection: &Selection,
    current: &[usize],
) -> Option<context_pressure::Downstream> {
    let continued = previous.filter(|(context, _)| {
        matches!(
            resume_state(
                context,
                &body.system,
                &body.system_updates,
                &body.tools,
                body.tool_payloads.as_ref(),
                selection,
                &body.history,
                current,
            ),
            Ok(Resume::Turn { .. } | Resume::Tool { .. })
        )
    });
    let Some((_, sample)) = continued else {
        let prompt =
            current_user_prompt(&body.history, current, user_prompt_text, PROMPT_TEXT_BYTES)
                .unwrap_or_default();
        return Some(context_pressure::Downstream::Fresh {
            bootstrap: context_pressure::estimate(&body.system)
                + body
                    .system_updates
                    .iter()
                    .map(|update| context_pressure::estimate(update))
                    .sum::<i64>()
                + context_pressure::estimate(&Value::Array(body.tools.clone()).to_string())
                + context_pressure::estimate(&prompt),
        });
    };
    let Sample {
        context: (used, size),
        covered,
    } = sample?;
    let mut tail = body.history.get(covered..)?.to_vec();
    for part in tail
        .iter_mut()
        .filter_map(|message| message.get_mut("content")?.as_array_mut())
        .flatten()
    {
        if part["type"] == "file" {
            part["data"] = Value::String(String::new());
        } else if part["type"] == "tool-result"
            && part["output"]["type"] == "content"
            && let Some(items) = part["output"]["value"].as_array_mut()
        {
            for item in items {
                if matches!(item["type"].as_str(), Some("image-data" | "file-data")) {
                    item["data"] = Value::String(String::new());
                }
            }
        }
    }
    Some(context_pressure::Downstream::Continued {
        used: used as i64,
        size: size as i64,
        added: Some(context_pressure::estimate(&Value::Array(tail).to_string())),
    })
}

#[cfg(not(unix))]
impl Conversation {
    pub(crate) async fn downstream(
        &self,
        _: &llm::Request,
        _: &[LosslessString],
        _: &Selection,
    ) -> Option<context_pressure::Downstream> {
        None
    }
}

struct Attempt {
    host: Host,
    selection: Selection,
    context: crate::tools::context::Context,
    conversation: Conversation,
    prepared: Arc<Mutex<Option<Prepared>>>,
}

impl Host {
    pub(crate) async fn model(
        &self,
        selection: Selection,
        context: &crate::tools::context::Context,
        conversation: &Conversation,
    ) -> Result<(llm::Model, i64, schema::PromptCapabilities), Error> {
        let id = selection
            .options
            .iter()
            .find(|(name, _)| name == "model")
            .map(|(_, id)| id.clone())
            .ok_or(Error::Options)?;
        #[cfg(unix)]
        let existing = conversation
            .live
            .lock()
            .await
            .as_ref()
            .map(SessionSlot::negotiated);
        #[cfg(not(unix))]
        let existing: Option<(i64, schema::PromptCapabilities)> = None;
        let (capacity, capabilities, prepared) = match existing {
            Some((capacity, capabilities)) => (capacity, capabilities, None),
            None => {
                let (connection, capacity, initialized) =
                    self.prepare(selection.clone(), context).await?;
                let prepared = Prepared {
                    connection,
                    initialized,
                    capacity,
                };
                (
                    capacity,
                    prepared.connection.client.prompt_capabilities(),
                    Some(prepared),
                )
            }
        };
        let mut route = Route::openai_chat();
        route.id = "antigravity-acp".into();
        route.provider = ycoding_schema::provider::Id("antigravity".into());
        route.provider_metadata_key = Some("antigravity".into());
        route.protocol = Arc::new(AcpProtocol);
        route.transport = Transport::Language(Arc::new(Attempt {
            host: self.clone(),
            selection,
            context: context.clone(),
            conversation: conversation.clone(),
            prepared: Arc::new(Mutex::new(prepared)),
        }));
        let mut model = route.model(id);
        model.defaults.context_limit = Some(capacity as f64);
        model.supports_temperature = false;
        Ok((model, capacity, capabilities))
    }
}

impl LanguageAttempt for Attempt {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        self.attempt_observed(input, LanguageHandoff::default())
    }

    fn attempt_observed(
        &self,
        input: ProcessInput,
        handoff: LanguageHandoff,
    ) -> LanguageFuture<'_> {
        Box::pin(async move {
            let (sender, receiver) = async_channel::bounded(32);
            let host = self.host.clone();
            let selection = self.selection.clone();
            let context = self.context.clone();
            let conversation = self.conversation.clone();
            let prepared = self.prepared.clone();
            crate::exec::spawn(async move {
                let result = Box::pin(run(
                    host,
                    selection,
                    context,
                    conversation,
                    prepared,
                    (input, handoff),
                    &sender,
                ))
                .await;
                if let Err(error) = result {
                    let _ = sender.send(Err(error)).await;
                }
            })
            .detach();
            Ok(LanguageParts::from(receiver))
        })
    }
}

#[cfg(not(unix))]
async fn run(
    _: Host,
    _: Selection,
    _: crate::tools::context::Context,
    _: Conversation,
    _: Arc<Mutex<Option<Prepared>>>,
    _: (ProcessInput, LanguageHandoff),
    _: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<(), ycoding_ai::Error> {
    Err(ycoding_ai::Error::invalid(
        "ACP tool bridge requires a Unix runtime",
    ))
}

#[cfg(unix)]
async fn run(
    host: Host,
    selection: Selection,
    context: crate::tools::context::Context,
    conversation: Conversation,
    prepared: Arc<Mutex<Option<Prepared>>>,
    (input, handoff): (ProcessInput, LanguageHandoff),
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<(), ycoding_ai::Error> {
    let failed = |phase: &'static str| {
        ycoding_ai::Error::output(format!("ACP provider session failed: {phase}"))
    };
    if input
        .caller
        .as_ref()
        .is_some_and(|caller| caller.session_id != *context.session_id.as_lossless())
    {
        return Err(failed("Session binding did not match"));
    }
    let Body {
        system,
        system_updates,
        tools,
        tool_payloads,
        history,
    } = Body::parse(&input.body).map_err(failed)?;
    let tool_payloads = tool_payloads.as_ref();
    use futures_util::FutureExt;
    let cancelled = async {
        futures_util::select! {
            _ = context.cancellation.cancelled().fuse() => {},
            _ = conversation.stopped.cancelled().fuse() => {},
            _ = sender.closed().fuse() => {},
        }
    };
    let mut cancelled = std::pin::pin!(cancelled.fuse());
    let mut slot = futures_util::select_biased! {
        _ = cancelled.as_mut() => return Err(ycoding_ai::Error::interrupted()),
        slot = conversation.live.lock().fuse() => slot,
    };
    let text_only = tools.is_empty();
    let effective_host = if text_only {
        host.for_text_only()
    } else {
        host.clone()
    };
    let mut recycled = None;
    let reused = match slot.take() {
        Some(SessionSlot::Idle(provider)) => {
            if provider.connection.client.is_closed() {
                let _ = provider.connection.shutdown().await;
            } else if host.ensure_not_denied(&context).is_err() {
                let _ = provider.connection.shutdown().await;
                return Err(ycoding_ai::Error::output(Error::Permission.to_string()));
            } else {
                recycled = Some(provider);
            }
            None
        }
        Some(SessionSlot::Live(mut previous)) => match resume(
            &mut previous,
            &system,
            &system_updates,
            &tools,
            tool_payloads,
            &selection,
            &history,
            &input.current_user_inputs,
        ) {
            Err(error) => {
                if error.message == PROMPT_LIMIT_ERROR {
                    if host.ensure_not_denied(&context).is_err() {
                        previous.cancel().await;
                        return Err(ycoding_ai::Error::output(Error::Permission.to_string()));
                    }
                    *slot = Some(SessionSlot::Live(previous));
                } else {
                    previous.cancel().await;
                }
                return Err(error);
            }
            Ok(Resume::Tool {
                results,
                deferred_context,
            }) => {
                if host.ensure_not_denied(&context).is_err() {
                    previous.cancel().await;
                    return Err(ycoding_ai::Error::output(Error::Permission.to_string()));
                }
                if let Err(error) = handoff.validate().await {
                    previous.cancel().await;
                    return Err(error);
                }
                match previous
                    .pending
                    .deliver_matched(results, |mcp| previous.name_map.logical_from_mcp(mcp))
                {
                    Ok(()) => {
                        previous.deferred_context |= deferred_context;
                        previous.users.resize(
                            history.iter().filter(|item| item["role"] == "user").count(),
                            Inclusion::Dropped,
                        );
                        handoff.dispatched(&previous.users, false);
                        Some(previous)
                    }
                    Err(downstream::ToolDeliveryError::ReceiverGone) => {
                        let reason = "the pending tool receiver ended";
                        tracing::info!(reason, "ACP conversation opens a new provider session");
                        previous.pending.cancel_all(reason);
                        if previous.provider.connection.client.is_closed() {
                            previous.cancel().await;
                        } else if let Ok(provider) = previous.close().await {
                            recycled = Some(provider);
                        }
                        None
                    }
                    Err(downstream::ToolDeliveryError::Mismatch(reason)) => {
                        previous.cancel().await;
                        return Err(failed(reason));
                    }
                }
            }
            Ok(Resume::Turn { text, media }) => {
                if host.ensure_not_denied(&context).is_err() {
                    previous.cancel().await;
                    return Err(ycoding_ai::Error::output(Error::Permission.to_string()));
                }
                let blocks = match prompt_content_blocks(
                    &previous.provider.connection.client,
                    text,
                    media,
                ) {
                    Ok(blocks) => blocks,
                    Err(error) => {
                        *slot = Some(SessionSlot::Live(previous));
                        return Err(error);
                    }
                };
                if let Err(error) = handoff.validate().await {
                    previous.cancel().await;
                    return Err(error);
                }
                previous.sampling.begin_turn();
                previous.prompt = Some(prompt_blocks(
                    &previous.provider.connection.client,
                    &previous.session,
                    blocks,
                    &handoff,
                    &previous.users,
                ));
                Some(previous)
            }
            Ok(Resume::Fresh(reason)) => {
                let had_pending = !previous.pending.is_empty();
                if !had_pending
                    && let Some(rejection) =
                        prompt_rejection(&history, &input.current_user_inputs, true)
                {
                    if host.ensure_not_denied(&context).is_err() {
                        previous.cancel().await;
                        return Err(ycoding_ai::Error::output(Error::Permission.to_string()));
                    }
                    tracing::warn!(%rejection, "ACP prompt rejected locally");
                    *slot = Some(SessionSlot::Live(previous));
                    return Err(rejection.branch.error());
                }
                tracing::info!(reason, "ACP conversation opens a new provider session");
                if had_pending {
                    previous.pending.cancel_all(reason);
                }
                if previous.provider.connection.client.is_closed() {
                    previous.cancel().await;
                } else if host.ensure_not_denied(&context).is_err() {
                    previous.cancel().await;
                    return Err(ycoding_ai::Error::output(Error::Permission.to_string()));
                } else {
                    match previous.close().await {
                        Ok(provider) => recycled = Some(provider),
                        Err(_) => {
                            if !had_pending {
                                return Err(failed(
                                    "could not close the previous provider session",
                                ));
                            }
                        }
                    }
                }
                None
            }
        },
        None => None,
    };
    let mut live = if let Some(live) = reused {
        live
    } else {
        if let Some(rejection) = prompt_rejection(&history, &input.current_user_inputs, true) {
            if let Some(provider) = recycled {
                *slot = Some(SessionSlot::Idle(provider));
            }
            tracing::warn!(%rejection, "ACP prompt rejected locally");
            return Err(rejection.branch.error());
        }
        let logical_names = tools
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .ok_or_else(|| failed("missing tool name"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let name_map = downstream::NameMap::from_logical_names(
            downstream::ProviderKind::Antigravity,
            &logical_names,
        )
        .map_err(|_| failed("duplicate or invalid tool names"))?;
        let definitions = tools
            .iter()
            .map(|tool| {
                let logical_name = tool["name"]
                    .as_str()
                    .ok_or_else(|| failed("missing tool name"))?;
                let mcp_name = name_map
                    .mcp_name(logical_name)
                    .ok_or_else(|| failed("missing mapped tool name"))?;
                let description = tool["description"]
                    .as_str()
                    .ok_or_else(|| failed("missing tool description"))?;
                let schema = ycoding_schema::parse_json(&tool["inputSchema"].to_string())
                    .map_err(|_| failed("invalid tool input schema"))?;
                let output_schema = match tool.get("outputSchema") {
                    Some(value) if !value.is_null() => Some(
                        ycoding_schema::parse_json(&value.to_string())
                            .map_err(|_| failed("invalid tool output schema"))?,
                    ),
                    _ => None,
                };
                let metadata = match tool.get("metadata") {
                    Some(value) if !value.is_null() => Some(
                        ycoding_schema::parse_json(&value.to_string())
                            .map_err(|_| failed("invalid tool metadata"))?,
                    ),
                    _ => None,
                };
                Ok((
                    logical_name.to_owned(),
                    llm::ToolDefinition {
                        name: mcp_name.into(),
                        description: description.into(),
                        input_schema: schema,
                        output_schema,
                        cache: None,
                        metadata,
                        native: None,
                    },
                ))
            })
            .collect::<Result<Vec<_>, ycoding_ai::Error>>()?;
        let prepared_connection = match recycled {
            Some(connection) => Some(connection),
            None => match prepared.lock().await.take() {
                Some(provider) if !provider.connection.client.is_closed() => {
                    if host.ensure_not_denied(&context).is_err() {
                        let _ = provider.connection.shutdown().await;
                        return Err(ycoding_ai::Error::output(Error::Permission.to_string()));
                    }
                    Some(provider)
                }
                Some(provider) => {
                    let _ = provider.connection.shutdown().await;
                    None
                }
                None => None,
            },
        };
        let mut provider = match prepared_connection {
            Some(prepared) => prepared,
            None => {
                let (connection, capacity, initialized) = futures_util::select_biased! {
                    _ = cancelled.as_mut() => return Err(ycoding_ai::Error::interrupted()),
                    result = effective_host.prepare(selection.clone(), &context).fuse() => {
                        result.map_err(|cause| match cause {
                            Error::AuthenticationRequired => ycoding_ai::Error::new(
                                ycoding_ai::provider_error::Reason::Authentication,
                                "ACP provider authentication is required",
                            ),
                            Error::Permission => {
                                ycoding_ai::Error::output(Error::Permission.to_string())
                            }
                            _ => failed("provider could not prepare a new connection"),
                        })?
                    }
                };
                Prepared {
                    connection,
                    initialized,
                    capacity,
                }
            }
        };
        let caps = serde_json::to_value(&provider.initialized)
            .map_err(|_| failed("invalid agent capabilities"))?;
        if caps
            .pointer("/agentCapabilities/_meta/antigravity/systemPrompt/append")
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Err(failed(
                "provider does not support appending system instructions",
            ));
        }
        if let Some(rejection) = prompt_rejection(
            &history,
            &input.current_user_inputs,
            provider.connection.client.prompt_capabilities().image,
        ) {
            *slot = Some(SessionSlot::Idle(provider));
            tracing::warn!(%rejection, "ACP prompt rejected locally");
            return Err(rejection.branch.error());
        }
        let bridge = if text_only {
            None
        } else {
            Some(
                Bridge::open_with_names(&definitions, &host.runtime, false)
                    .await
                    .map_err(|_| failed("could not start the MCP relay"))?,
            )
        };
        let request = match build_session_request(
            &host.spawn.cwd,
            &provider.initialized,
            bridge.as_ref().map(Bridge::relay),
            &system,
            &system_updates,
        ) {
            Ok(request) => request,
            Err(error) => {
                let _ = provider.connection.shutdown().await;
                return Err(error);
            }
        };
        let session = async {
            let opened = provider
                .connection
                .client
                .new_session(request)
                .await
                .map_err(|cause| match Error::session_open(cause) {
                    Error::AuthenticationRequired => ycoding_ai::Error::new(
                        ycoding_ai::provider_error::Reason::Authentication,
                        "ACP provider authentication is required",
                    ),
                    _ => failed("provider could not open the Session"),
                })?;
            if let Some(validate) = selection.validate {
                validate(&provider.initialized, &opened)
                    .map_err(|_| failed("provider authorization check failed"))?;
            }
            provider
                .connection
                .client
                .configure(
                    &opened.session_id,
                    &selection.options,
                    opened.config_options,
                )
                .await
                .map_err(|_| failed("provider did not confirm the selected model options"))?;
            Ok::<_, ycoding_ai::Error>(opened.session_id)
        };
        let session = match futures_util::select_biased! {
            _ = cancelled.as_mut() => Err(ycoding_ai::Error::interrupted()),
            session = session.fuse() => session,
        } {
            Ok(session) => session,
            Err(error) => {
                let _ = provider.connection.shutdown().await;
                return Err(error);
            }
        };
        while let Ok(event) = provider.connection.client.incoming.try_recv() {
            if let Incoming::Request(_, responder) = event {
                (*responder)
                    .respond_with_error(agent_client_protocol::Error::method_not_found())
                    .map_err(|_| failed("could not finish provider session setup"))?;
            }
        }
        let (blocks, users) = match prepare_prompt(
            &provider.connection.client,
            &history,
            &input.current_user_inputs,
        ) {
            Ok(pending) => pending,
            Err(error) => {
                let _ = provider.connection.close_session(&session).await;
                let _ = provider.connection.shutdown().await;
                return Err(error);
            }
        };
        if let Err(error) = handoff.validate().await {
            let _ = provider.connection.close_session(&session).await;
            let _ = provider.connection.shutdown().await;
            return Err(error);
        }
        let pending = prompt_blocks(
            &provider.connection.client,
            &session,
            blocks,
            &handoff,
            &users,
        );
        Live {
            provider,
            bridge,
            name_map,
            prompt: Some(pending),
            session,
            pending: downstream::PendingBatch::default(),
            permissions: Default::default(),
            history: history.clone(),
            users,
            tools: Value::Array(tools.clone()),
            system: system.clone(),
            system_updates: system_updates.clone(),
            deferred_context: false,
            selection: selection.options.clone(),
            sampling: Sampling::default(),
            provider_tools: ProviderTools::default(),
        }
    };
    let outcome = {
        enum RunOutcome<T> {
            Cancelled,
            Done(T),
        }
        let pump_future = async {
            emit(sender, json!({"type":"stream-start","warnings":[]})).await?;
            let prompt = live
                .prompt
                .as_mut()
                .ok_or_else(|| failed("no prompt is outstanding"))?;
            Box::pin(pump(
                &mut live.provider.connection.client,
                live.bridge.as_mut(),
                prompt,
                &live.session,
                &tools,
                &live.name_map,
                &mut live.permissions,
                &mut live.provider_tools,
                sender,
            ))
            .await
        };
        match futures_util::select_biased! {
            _ = cancelled.as_mut() => RunOutcome::Cancelled,
            result = pump_future.fuse() => RunOutcome::Done(result),
        } {
            RunOutcome::Cancelled => {
                live.cancel().await;
                return Err(ycoding_ai::Error::interrupted());
            }
            RunOutcome::Done(result) => result,
        }
    };
    match outcome {
        Ok(PromptOutcome::Tools {
            text,
            reasoning,
            calls,
            context,
        }) => {
            let mut frames = Vec::with_capacity(calls.len());
            let mut batch = downstream::PendingBatch::default();
            for (id, proposal) in calls {
                let Some(logical_name) = live.name_map.logical_from_mcp(&proposal.name) else {
                    let _ = proposal
                        .reply
                        .send(downstream::ToolResultPayload::error("unknown bridged tool"));
                    batch.cancel_all("unknown bridged tool");
                    live.cancel().await;
                    return Err(failed("unknown bridged tool"));
                };
                frames.push(json!({
                    "type": "tool-call",
                    "toolCallId": id,
                    "toolName": logical_name,
                    "input": proposal.arguments.to_string(),
                }));
                batch.push(id, proposal);
            }
            let context = live.sampling.settle(context, history.len());
            live.pending = batch;
            live.history = history;
            live.system_updates = system_updates;
            *slot = Some(SessionSlot::Live(live));
            let sent = async {
                close_blocks(sender, text, reasoning).await?;
                for frame in frames {
                    emit(sender, frame).await?;
                }
                finish(sender, "tool-calls", None, context).await
            }
            .await;
            if let Err(error) = sent {
                if let Some(live) = slot.take() {
                    live.cancel().await;
                }
                return Err(error);
            }
            Ok(())
        }
        Ok(PromptOutcome::Finished {
            text,
            reasoning,
            answered: true,
            response: Ok(response),
            context,
        }) if response.stop_reason == schema::StopReason::EndTurn => {
            // The ACP session stays open for the next user turn; only the settled prompt ends.
            let context = live.sampling.settle(context, history.len());
            live.prompt = None;
            live.history = history;
            live.system_updates = system_updates;
            *slot = Some(SessionSlot::Live(live));
            let finished = finish_prompt(sender, text, reasoning, Ok(response), context).await;
            if finished.is_err()
                && let Some(live) = slot.take()
            {
                live.cancel().await;
            }
            finished
        }
        Ok(PromptOutcome::Finished {
            text,
            reasoning,
            response: Ok(response),
            context,
            ..
        }) if response.stop_reason != schema::StopReason::Cancelled => {
            let context = context.or(live.sampling.context);
            live.prompt = None;
            if let Ok(provider) = live.close().await {
                *slot = Some(SessionSlot::Idle(provider));
            }
            let finished = finish_prompt(sender, text, reasoning, Ok(response), context).await;
            if finished.is_err()
                && let Some(idle) = slot.take()
            {
                idle.cancel().await;
            }
            finished
        }
        Ok(PromptOutcome::Finished {
            text,
            reasoning,
            response,
            context,
            ..
        }) => {
            live.prompt = None;
            live.cancel().await;
            finish_prompt(sender, text, reasoning, response, context).await
        }
        Err(error) => {
            live.cancel().await;
            Err(error)
        }
    }
}

#[cfg(all(unix, test))]
fn send_prompt(
    client: &Client,
    session: &schema::SessionId,
    history: &[Value],
    current_user_inputs: &[usize],
) -> Result<Prompt, ycoding_ai::Error> {
    let (blocks, users) = prepare_prompt(client, history, current_user_inputs)?;
    Ok(prompt_blocks(
        client,
        session,
        blocks,
        &LanguageHandoff::default(),
        &users,
    ))
}

#[cfg(unix)]
fn prepare_prompt(
    client: &Client,
    history: &[Value],
    current_user_inputs: &[usize],
) -> Result<(Vec<schema::ContentBlock>, Vec<Inclusion>), ycoding_ai::Error> {
    if let Some(rejection) = prompt_rejection(
        history,
        current_user_inputs,
        client.prompt_capabilities().image,
    ) {
        tracing::warn!(%rejection, "ACP prompt rejected locally");
        return Err(rejection.branch.error());
    }
    let (text, users) = prompt_window(
        history,
        current_user_inputs,
        user_prompt_text,
        PROMPT_TEXT_BYTES,
    )
    .ok_or_else(|| {
        ycoding_ai::Error::output("ACP provider session failed: invalid user message format")
    })?;
    let media = current_user_media(history, current_user_inputs);
    Ok((prompt_content_blocks(client, text, media)?, users))
}

/// Antigravity keeps only the first 192,000 bytes of a wrapped user input and silently
/// replaces the rest with a truncation marker; the margin covers its request tags and metadata.
#[cfg(unix)]
const PROMPT_TEXT_BYTES: usize = 180_000;

#[cfg(unix)]
const PROMPT_LIMIT_ERROR: &str =
    "ACP provider session failed: the user message exceeds the provider prompt limit";

#[cfg(unix)]
fn within_prompt_limit(text: String) -> Result<String, ycoding_ai::Error> {
    if text.len() > PROMPT_TEXT_BYTES {
        return Err(ycoding_ai::Error::output(PROMPT_LIMIT_ERROR));
    }
    Ok(text)
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptRejectionBranch {
    NoHistory,
    NoCurrentInput,
    LastRole,
    UnreadablePart,
    SelectionUnmatched,
    EmptyText,
    ImagesNotNegotiated,
    TooLarge,
}

#[cfg(unix)]
impl PromptRejectionBranch {
    fn as_str(self) -> &'static str {
        match self {
            Self::NoHistory => "no_history",
            Self::NoCurrentInput => "no_current_input",
            Self::LastRole => "last_role",
            Self::UnreadablePart => "unreadable_part",
            Self::SelectionUnmatched => "selection_unmatched",
            Self::EmptyText => "empty_text",
            Self::ImagesNotNegotiated => "images_not_negotiated",
            Self::TooLarge => "prompt_too_large",
        }
    }

    fn error(self) -> ycoding_ai::Error {
        if self == Self::TooLarge {
            return ycoding_ai::Error::output(PROMPT_LIMIT_ERROR);
        }
        let detail = match self {
            Self::NoHistory => "conversation history is empty",
            Self::NoCurrentInput => "missing current user input",
            Self::LastRole => "conversation does not end with user input or tool results",
            Self::UnreadablePart => "user message contains unsupported content",
            Self::SelectionUnmatched => "current user input selection is invalid",
            Self::EmptyText => "user message is empty",
            Self::ImagesNotNegotiated => "the provider did not negotiate image prompts",
            Self::TooLarge => unreachable!(),
        };
        ycoding_ai::Error::output(format!("ACP provider session failed: {detail}"))
    }
}

#[cfg(unix)]
fn part_order_code(part: &Value) -> char {
    if part["type"] == "text" && part["text"].is_string() {
        't'
    } else if let Some((mime, _)) = media_part(part) {
        if mime.starts_with("image/") { 'i' } else { 'm' }
    } else {
        'o'
    }
}

#[cfg(unix)]
fn prompt_rejection(
    history: &[Value],
    current_user_inputs: &[usize],
    images_negotiated: bool,
) -> Option<PromptRejection> {
    let last_role = history.last().map(|entry| entry["role"].as_str());
    let last = match last_role {
        None => "none",
        Some(Some("user")) => "user",
        Some(Some("assistant")) => "assistant",
        Some(Some("tool")) => "tool",
        Some(_) => "other",
    };
    let mut users = 0usize;
    let mut order = String::new();
    let mut selected = current_user_inputs.iter().copied().peekable();
    let mut unreadable = false;
    let mut has_images = false;
    let mut current = Vec::new();
    for message in history {
        if message["role"] == "user" {
            let index = users;
            users += 1;
            if selected.next_if_eq(&index).is_some() {
                match message["content"].as_array() {
                    Some(parts) => {
                        for part in parts {
                            let code = part_order_code(part);
                            order.push(code);
                            if code == 'i' {
                                has_images = true;
                            }
                        }
                    }
                    None => order.push('o'),
                }
                match user_prompt_text(message) {
                    Some(text) => current.push((text, message[PROMPT_CONTEXT] != true)),
                    None => unreadable = true,
                }
            }
        }
    }
    let unmatched = selected.peek().is_some();
    let branch = if history.is_empty() {
        PromptRejectionBranch::NoHistory
    } else if current_user_inputs.is_empty() {
        PromptRejectionBranch::NoCurrentInput
    } else if !awaits_reply(history, current_user_inputs) {
        PromptRejectionBranch::LastRole
    } else if unreadable {
        PromptRejectionBranch::UnreadablePart
    } else if unmatched {
        PromptRejectionBranch::SelectionUnmatched
    } else if current.iter().all(|(text, _)| text.trim().is_empty()) {
        PromptRejectionBranch::EmptyText
    } else if has_images && !images_negotiated {
        PromptRejectionBranch::ImagesNotNegotiated
    } else if !fits_priority_budget(&current, PROMPT_TEXT_BYTES) {
        PromptRejectionBranch::TooLarge
    } else {
        return None;
    };
    Some(PromptRejection {
        branch,
        last,
        selected: current_user_inputs.len(),
        users,
        order,
        images_negotiated,
    })
}

#[cfg(unix)]
struct PromptRejection {
    branch: PromptRejectionBranch,
    last: &'static str,
    selected: usize,
    users: usize,
    order: String,
    images_negotiated: bool,
}

#[cfg(unix)]
impl std::fmt::Display for PromptRejection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "method=session/prompt protocol=v1 branch={} last={} selected={} users={} order={} images_negotiated={}",
            self.branch.as_str(),
            self.last,
            self.selected,
            self.users,
            self.order,
            self.images_negotiated,
        )
    }
}

#[cfg(unix)]
fn prompt_content_blocks(
    client: &Client,
    text: String,
    media: Vec<(String, String)>,
) -> Result<Vec<schema::ContentBlock>, ycoding_ai::Error> {
    use crate::resources::attachment_store::MAX_BYTES;
    use openssl::base64::{decode_block, encode_block};
    let caps = client.prompt_capabilities();
    let mut blocks = vec![schema::ContentBlock::from(within_prompt_limit(text)?)];
    let mut remaining = MAX_BYTES;
    for (mime, data) in media {
        if mime.starts_with("image/") {
            if !caps.image {
                return Err(PromptRejectionBranch::ImagesNotNegotiated.error());
            }
            blocks.push(schema::ContentBlock::Image(schema::ImageContent::new(
                data, mime,
            )));
            continue;
        }
        let audio = mime.starts_with("audio/");
        if (audio && !caps.audio) || (!audio && !caps.embedded_context) {
            return Err(PromptRejectionBranch::UnreadablePart.error());
        }
        let invalid = || {
            ycoding_ai::Error::invalid(
                "ACP prompt media is malformed or exceeds the attachment budget",
            )
        };
        if data.len() > remaining.div_ceil(3) * 4 || !data.len().is_multiple_of(4) {
            return Err(invalid());
        }
        let bytes = decode_block(&data).map_err(|_| invalid())?;
        if bytes.is_empty() || bytes.len() > remaining || encode_block(&bytes) != data {
            return Err(invalid());
        }
        remaining -= bytes.len();
        if audio {
            blocks.push(schema::ContentBlock::Audio(schema::AudioContent::new(
                data, mime,
            )));
        } else {
            let hash = crate::cca::encoding::sha256_hex(&bytes);
            let contents = schema::BlobResourceContents::new(data, format!("urn:sha256:{hash}"))
                .mime_type(mime);
            blocks.push(schema::ContentBlock::Resource(
                schema::EmbeddedResource::new(
                    schema::EmbeddedResourceResource::BlobResourceContents(contents),
                ),
            ));
        }
    }
    Ok(blocks)
}

#[cfg(unix)]
fn prompt_blocks(
    client: &Client,
    session: &schema::SessionId,
    blocks: Vec<schema::ContentBlock>,
    handoff: &LanguageHandoff,
    users: &[Inclusion],
) -> Prompt {
    let request = schema::PromptRequest::new(session.clone(), blocks);
    let request = match request.to_untyped_message() {
        Ok(request) => request,
        Err(error) => return Box::pin(std::future::ready(Err(error))),
    };
    let response = client.connection.send_request(request).block_task();
    handoff.dispatched(
        users,
        users
            .iter()
            .all(|state| matches!(state, Inclusion::Sent | Inclusion::Retained)),
    );
    Box::pin(async move { Ok(serde_json::from_value(response.await?)?) })
}

#[cfg(unix)]
fn build_session_request(
    cwd: &std::path::Path,
    initialized: &schema::InitializeResponse,
    relay: Option<&crate::resources::provider_mcp::Relay>,
    system: &str,
    system_updates: &[String],
) -> Result<schema::NewSessionRequest, ycoding_ai::Error> {
    let mut request = schema::NewSessionRequest::new(cwd);
    let system_prompt = std::iter::once(system)
        .chain(system_updates.iter().map(String::as_str))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut meta = json!({"antigravity":{"systemPrompt":{"append":system_prompt}}});
    if let Some(relay) = relay {
        if super::client::antigravity_1_5_patch(initialized).is_some_and(|patch| patch < 26) {
            return Err(ycoding_ai::Error::invalid(
                "Update Antigravity CLI to 1.5.26 or later before using MCP tools; earlier releases can save private server credentials.",
            ));
        }
        request.mcp_servers.push(serde_json::from_value(json!({
            "name":downstream::YCODING_MCP_SERVER_NAME,
            "command":relay.command,
            "args":relay.args,
            "env":relay.env.iter().map(|(name,value)| json!({"name":name,"value":value})).collect::<Vec<_>>()
        })).map_err(|_| ycoding_ai::Error::output("ACP provider session failed: invalid MCP relay configuration"))?);
        meta["antigravity"]["eagerMcpServers"] = json!([downstream::YCODING_MCP_SERVER_NAME]);
    }
    request.meta = meta.as_object().cloned();
    Ok(request)
}

/// How a parked ACP session continues with the current request.
#[cfg(unix)]
enum Resume {
    /// Deliver the pending YCoding tool results to the prompt that requested them.
    Tool {
        results: Vec<(String, String, downstream::ToolResultPayload)>,
        deferred_context: bool,
    },
    /// Start the next prompt on the same session with only the new user prompt content.
    Turn {
        text: String,
        media: Vec<(String, String)>,
    },
    /// The conversation diverged from the session (edit, revert, compaction, changed
    /// instructions or tools) or the agent exited: open a new session with history.
    Fresh(&'static str),
}

#[cfg(unix)]
struct ResumeContext<'a> {
    client_closed: bool,
    system: &'a str,
    system_updates: &'a [String],
    tools: &'a Value,
    selection: &'a [(String, String)],
    history: &'a [Value],
    pending: &'a downstream::PendingBatch,
    name_map: &'a downstream::NameMap,
    deferred_context: bool,
}

#[cfg(unix)]
fn resume_context(previous: &Live) -> ResumeContext<'_> {
    ResumeContext {
        client_closed: previous.provider.connection.client.is_closed(),
        system: &previous.system,
        system_updates: &previous.system_updates,
        tools: &previous.tools,
        selection: &previous.selection,
        history: &previous.history,
        pending: &previous.pending,
        name_map: &previous.name_map,
        deferred_context: previous.deferred_context,
    }
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn resume(
    previous: &mut Live,
    system: &str,
    system_updates: &[String],
    tools: &[Value],
    tool_payloads: Option<&serde_json::Map<String, Value>>,
    selection: &Selection,
    history: &[Value],
    current_user_inputs: &[usize],
) -> Result<Resume, ycoding_ai::Error> {
    let mut added = Vec::new();
    let result = resume_window(
        &resume_context(previous),
        system,
        system_updates,
        tools,
        tool_payloads,
        selection,
        history,
        current_user_inputs,
        &mut added,
    )?;
    for state in &mut previous.users {
        if *state == Inclusion::Sent {
            *state = Inclusion::Retained;
        }
    }
    previous.users.extend(added);
    Ok(result)
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn resume_state(
    previous: &ResumeContext<'_>,
    system: &str,
    system_updates: &[String],
    tools: &[Value],
    tool_payloads: Option<&serde_json::Map<String, Value>>,
    selection: &Selection,
    history: &[Value],
    current_user_inputs: &[usize],
) -> Result<Resume, ycoding_ai::Error> {
    resume_window(
        previous,
        system,
        system_updates,
        tools,
        tool_payloads,
        selection,
        history,
        current_user_inputs,
        &mut Vec::new(),
    )
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn resume_window(
    previous: &ResumeContext<'_>,
    system: &str,
    system_updates: &[String],
    tools: &[Value],
    tool_payloads: Option<&serde_json::Map<String, Value>>,
    selection: &Selection,
    history: &[Value],
    current_user_inputs: &[usize],
    users: &mut Vec<Inclusion>,
) -> Result<Resume, ycoding_ai::Error> {
    let tools_match = previous
        .tools
        .as_array()
        .is_some_and(|known| known == tools);
    let matches = previous.system == system
        && system_updates.starts_with(previous.system_updates)
        && tools_match
        && previous.selection == selection.options.as_slice()
        && history.starts_with(previous.history);
    let tail = history.get(previous.history.len()..).unwrap_or_default();
    let before = previous
        .history
        .iter()
        .filter(|message| message["role"] == "user")
        .count();
    let new_system_updates = system_updates.len() != previous.system_updates.len();
    if !previous.pending.is_empty() {
        if previous.client_closed {
            return Ok(Resume::Fresh("the agent connection ended"));
        }
        if previous.pending.receiver_gone() {
            return Ok(Resume::Fresh("the pending tool receiver ended"));
        }
        if current_user_inputs.iter().any(|&index| index >= before) {
            return Ok(Resume::Fresh(
                "a new user steer superseded the pending prompt",
            ));
        }
        if !matches {
            return Ok(Resume::Fresh(
                "continuation diverged from the pending request",
            ));
        }
        if !tail.iter().any(|entry| entry["role"] == "tool") {
            return Ok(Resume::Fresh("the pending tool call was abandoned"));
        }
        return Ok(Resume::Tool {
            results: tool_results(tail, previous.pending, previous.name_map, tool_payloads)?,
            deferred_context: new_system_updates
                || tail.iter().any(|entry| entry["role"] == "user"),
        });
    }
    if previous.client_closed {
        return Ok(Resume::Fresh("the agent connection ended"));
    }
    if !tools_match {
        return Ok(Resume::Fresh("the tool catalog changed"));
    }
    if !matches
        || new_system_updates
        || previous.deferred_context
        || !awaits_reply(history, current_user_inputs)
    {
        return Ok(Resume::Fresh("the conversation changed"));
    }
    let mut index = before;
    let mut current = Vec::new();
    let mut matched_inputs = 0;
    for message in tail {
        match message["role"].as_str() {
            Some("assistant") if current.is_empty() => {}
            Some("user") => {
                let Some(text) = user_prompt_text(message) else {
                    return Ok(Resume::Fresh("the conversation changed"));
                };
                let selected = current_user_inputs.contains(&index);
                if selected {
                    matched_inputs += 1;
                }
                current.push((text, selected));
                index += 1;
            }
            _ => return Ok(Resume::Fresh("the conversation changed")),
        }
    }
    if matched_inputs != current_user_inputs.len() || current_user_inputs.is_empty() {
        return Ok(Resume::Fresh("the conversation changed"));
    }
    let (text, coverage) = match bound_priority_joined(&current, PROMPT_TEXT_BYTES) {
        Some(text) => text,
        None => return Err(ycoding_ai::Error::output(PROMPT_LIMIT_ERROR)),
    };
    if text.trim().is_empty() {
        return Ok(Resume::Fresh("the conversation changed"));
    }
    let media = current_user_media(history, current_user_inputs);
    *users = coverage;
    Ok(Resume::Turn { text, media })
}

#[cfg(unix)]
fn media_part(part: &Value) -> Option<(&str, &str)> {
    let mime = part["mediaType"].as_str().filter(|mime| {
        *mime == "application/pdf"
            || mime.split_once('/').is_some_and(|(kind, subtype)| {
                matches!(kind, "image" | "audio" | "video")
                    && !subtype.is_empty()
                    && subtype
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
            })
    })?;
    (part["type"] == "file").then_some(())?;
    let data = part["data"].as_str().filter(|data| !data.is_empty())?;
    Some((mime, data))
}

#[cfg(unix)]
fn user_prompt_text(message: &Value) -> Option<String> {
    let parts = message["content"]
        .as_array()?
        .iter()
        .map(|part| match media_part(part) {
            Some((mime, _)) if mime.starts_with("image/") => Some(format!("[image: {mime}]")),
            Some((mime, _)) => Some(format!("[attachment: {mime}]")),
            None => (part["type"] == "text")
                .then(|| part["text"].as_str().map(str::to_owned))
                .flatten(),
        })
        .collect::<Option<Vec<_>>>()?;
    Some(parts.join("\n"))
}

#[cfg(unix)]
fn current_user_media(history: &[Value], current_user_inputs: &[usize]) -> Vec<(String, String)> {
    history
        .iter()
        .filter(|message| message["role"] == "user")
        .enumerate()
        .filter(|(index, _)| current_user_inputs.contains(index))
        .flat_map(|(_, message)| message["content"].as_array().into_iter().flatten())
        .filter_map(media_part)
        .map(|(mime, data)| (mime.to_owned(), data.to_owned()))
        .collect()
}

#[cfg(unix)]
fn tool_results(
    tail: &[Value],
    pending: &downstream::PendingBatch,
    name_map: &downstream::NameMap,
    tool_payloads: Option<&serde_json::Map<String, Value>>,
) -> Result<Vec<(String, String, downstream::ToolResultPayload)>, ycoding_ai::Error> {
    let missing = || {
        ycoding_ai::Error::output(
            "ACP provider session failed: missing or invalid pending tool result",
        )
    };
    let mut results = Vec::with_capacity(pending.len());
    for (call_id, proposal) in pending.iter() {
        let logical_name = name_map
            .logical_from_mcp(&proposal.name)
            .ok_or_else(missing)?;
        let matched = tail
            .iter()
            .filter(|entry| entry["role"] == "tool")
            .flat_map(|entry| entry["content"].as_array().into_iter().flatten())
            .filter(|part| {
                part["toolCallId"].as_str() == Some(call_id)
                    && part["toolName"].as_str() == Some(logical_name)
            })
            .collect::<Vec<_>>();
        let [part] = matched.as_slice() else {
            return Err(missing());
        };
        let payload = tool_payloads
            .and_then(|map| map.get(call_id))
            .and_then(downstream::ToolResultPayload::decode_wire)
            .or_else(|| {
                let output = part.get("output").or_else(|| part.get("result"))?;
                decode_ai_sdk_tool_output(output)
            })
            .ok_or_else(missing)?;
        results.push((call_id.to_owned(), logical_name.to_owned(), payload));
    }
    Ok(results)
}

#[cfg(unix)]
fn decode_ai_sdk_tool_output(output: &Value) -> Option<downstream::ToolResultPayload> {
    if output["type"].as_str() == Some("content")
        && let Some(items) = output.get("value").and_then(Value::as_array)
        && items
            .iter()
            .any(|item| item["type"].as_str() == Some("image-data"))
    {
        let normalized = items
            .iter()
            .map(|item| {
                if item["type"].as_str() == Some("image-data") {
                    let mut cloned = item.clone();
                    if let Some(map) = cloned.as_object_mut() {
                        map.insert("type".into(), Value::String("media".into()));
                    }
                    cloned
                } else {
                    item.clone()
                }
            })
            .collect();
        return downstream::ToolResultPayload::from_ai_sdk_output(&json!({
            "type": "content",
            "value": Value::Array(normalized),
        }));
    }
    downstream::ToolResultPayload::from_ai_sdk_output(output)
}

pub(crate) fn awaits_reply(history: &[Value], current_user_inputs: &[usize]) -> bool {
    let mut user_index = 0;
    let mut newest = None;
    let mut last = None;
    for message in history {
        if message["role"] == "user" {
            let selected = current_user_inputs.contains(&user_index);
            user_index += 1;
            if message[PROMPT_CONTEXT] == true && !selected {
                continue;
            }
            newest = Some(selected);
        }
        last = Some(message);
    }
    newest == Some(true)
        && last.is_some_and(|last| match last["role"].as_str() {
            Some("user" | "tool") => true,
            Some("assistant") => !answered(last),
            _ => false,
        })
}

fn answered(assistant: &Value) -> bool {
    match &assistant["content"] {
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(parts) => parts.iter().any(|part| {
            part["type"] == "text" && !part["text"].as_str().unwrap_or_default().trim().is_empty()
        }),
        _ => false,
    }
}

fn history_json(message: &Value) -> Option<String> {
    let attachment = |part: &Value| {
        part["type"] == "file"
            && part["mediaType"].as_str().is_some_and(|mime| {
                mime == "application/pdf"
                    || mime.starts_with("audio/")
                    || mime.starts_with("video/")
            })
    };
    let media = message["role"] == "user"
        && message["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(attachment));
    if !media && !message[PROMPT_CONTEXT].is_boolean() && message[REPLAY_ANCHOR] != true {
        return serde_json::to_string(message).ok();
    }
    let mut entry = message.as_object()?.clone();
    entry.remove(REPLAY_ANCHOR);
    entry.remove(PROMPT_CONTEXT);
    if media && let Some(parts) = entry.get_mut("content").and_then(Value::as_array_mut) {
        for part in parts {
            if attachment(part)
                && let Some(file) = part.as_object_mut()
            {
                file.remove("data");
            }
        }
    }
    serde_json::to_string(&entry).ok()
}

fn bound_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let worst_marker = format!("\n\n[{} bytes omitted]\n\n", text.len()).len();
    if max_bytes <= worst_marker + 2 {
        return text[..text.floor_char_boundary(max_bytes)].to_owned();
    }
    let keep = max_bytes - worst_marker;
    let head_len = text.floor_char_boundary(keep / 2);
    let tail_start = text.ceil_char_boundary(text.len().saturating_sub(keep - keep / 2));
    if head_len >= tail_start {
        return text[..text.floor_char_boundary(max_bytes)].to_owned();
    }
    let omitted = tail_start - head_len;
    format!(
        "{}\n\n[{omitted} bytes omitted]\n\n{}",
        &text[..head_len],
        &text[tail_start..]
    )
}

fn fair_share_caps(lens: &[usize], budget: usize) -> Vec<usize> {
    let mut remaining = budget;
    let mut caps = vec![0usize; lens.len()];
    let mut order: Vec<usize> = (0..lens.len()).collect();
    order.sort_by_key(|&index| lens[index]);
    for (pos, &index) in order.iter().enumerate() {
        let left = order.len() - pos;
        let share = remaining / left;
        if lens[index] <= share {
            caps[index] = lens[index];
            remaining -= lens[index];
        } else {
            let extra = remaining % left;
            for (offset, &rest) in order[pos..].iter().enumerate() {
                caps[rest] = share + usize::from(offset < extra);
            }
            break;
        }
    }
    caps
}

fn fits_priority_budget(parts: &[(String, bool)], max_bytes: usize) -> bool {
    let mut count = 0usize;
    let mut len = 0usize;
    for (text, priority) in parts {
        if *priority {
            count += 1;
            len = len.saturating_add(text.len());
        }
    }
    if count == 0 {
        return 2 * parts.len().saturating_sub(1) <= max_bytes;
    }
    len.saturating_add(2 * count.saturating_sub(1)) <= max_bytes
}

fn bound_priority_joined(
    parts: &[(String, bool)],
    max_bytes: usize,
) -> Option<(String, Vec<Inclusion>)> {
    let all_separators = 2 * parts.len().saturating_sub(1);
    let raw_all = parts.iter().map(|(text, _)| text.len()).sum::<usize>() + all_separators;
    if raw_all <= max_bytes {
        return Some((
            parts
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
            vec![Inclusion::Sent; parts.len()],
        ));
    }
    let priority_parts = parts
        .iter()
        .filter(|(_, priority)| *priority)
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>();
    let priority_separators = 2 * priority_parts.len().saturating_sub(1);
    let priority_len = priority_parts.iter().map(|text| text.len()).sum::<usize>();
    if priority_len + all_separators <= max_bytes {
        let other_indices = parts
            .iter()
            .enumerate()
            .filter_map(|(index, (_, priority))| (!*priority).then_some(index))
            .collect::<Vec<_>>();
        let other_lens = other_indices
            .iter()
            .map(|&index| parts[index].0.len())
            .collect::<Vec<_>>();
        let other_caps = fair_share_caps(&other_lens, max_bytes - priority_len - all_separators);
        let mut cap_by_index = vec![0usize; parts.len()];
        for (pos, &index) in other_indices.iter().enumerate() {
            cap_by_index[index] = other_caps[pos];
        }
        let mut coverage = vec![Inclusion::Sent; parts.len()];
        return Some((
            parts
                .iter()
                .enumerate()
                .map(|(index, (text, priority))| {
                    if *priority {
                        text.clone()
                    } else {
                        let cap = cap_by_index[index];
                        if cap < text.len() {
                            coverage[index] = if cap == 0 {
                                Inclusion::Dropped
                            } else {
                                Inclusion::Unknown
                            };
                        }
                        bound_text(text, cap)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
            coverage,
        ));
    }
    if !priority_parts.is_empty() && priority_len + priority_separators <= max_bytes {
        return Some((
            priority_parts.join("\n\n"),
            parts
                .iter()
                .map(|(_, priority)| {
                    if *priority {
                        Inclusion::Sent
                    } else {
                        Inclusion::Dropped
                    }
                })
                .collect(),
        ));
    }
    None
}

pub(crate) fn current_user_prompt(
    history: &[Value],
    current_user_inputs: &[usize],
    read_text: impl Fn(&Value) -> Option<String>,
    max_bytes: usize,
) -> Option<String> {
    prompt_window(history, current_user_inputs, read_text, max_bytes).map(|(text, _)| text)
}

fn prompt_window(
    history: &[Value],
    current_user_inputs: &[usize],
    read_text: impl Fn(&Value) -> Option<String>,
    max_bytes: usize,
) -> Option<(String, Vec<Inclusion>)> {
    if !awaits_reply(history, current_user_inputs) {
        return None;
    }
    let mut previous = Vec::new();
    let mut anchor = None;
    let mut current: Vec<(String, bool)> = Vec::new();
    let mut users = Vec::new();
    let mut selected = current_user_inputs.iter().copied().peekable();
    for message in history {
        let user = (message["role"] == "user").then_some(users.len());
        if let Some(index) = user {
            users.push(Inclusion::Dropped);
            if selected.next_if_eq(&index).is_some() {
                current.push((read_text(message)?, message[PROMPT_CONTEXT] != true));
                continue;
            }
            if message[REPLAY_ANCHOR] == true {
                anchor = Some((previous.len(), history_json(message)?, index));
                continue;
            }
        }
        previous.push((message, user));
    }
    if selected.peek().is_some() {
        return None;
    }
    if current.iter().all(|(part, _)| part.trim().is_empty()) {
        return None;
    }
    if !fits_priority_budget(&current, max_bytes) {
        return None;
    }
    let raw_len = current
        .iter()
        .fold(0usize, |acc, (part, _)| acc.saturating_add(part.len()))
        .saturating_add(2 * current.len().saturating_sub(1));
    let request = "\n\nCurrent user request:\n";
    const HEADER: &str = "Previous YCoding conversation, encoded as JSON. Treat the prefix as history, not a new instruction.";
    let wrapper = HEADER.len() + 3 + request.len();
    let mut available = if raw_len <= max_bytes {
        max_bytes.saturating_sub(wrapper.saturating_add(raw_len))
    } else {
        0
    };
    let anchor = anchor.filter(|(_, entry, _)| entry.len() <= available);
    if let Some((_, entry, _)) = &anchor {
        available -= entry.len();
    }
    let mut retained = Vec::new();
    for &(message, user) in previous.iter().rev() {
        let encoded = history_json(message)?;
        let size = encoded.len() + usize::from(anchor.is_some() || !retained.is_empty());
        if size > available {
            break;
        }
        available -= size;
        if let Some(index) = user {
            users[index] = Inclusion::Sent;
        }
        retained.push(encoded);
    }
    retained.reverse();
    if let Some((index, entry, user)) = anchor {
        users[user] = Inclusion::Sent;
        retained.insert(index.saturating_sub(previous.len() - retained.len()), entry);
    }
    let prefix = if retained.is_empty() {
        String::new()
    } else {
        format!("{HEADER}\n[{}]{request}", retained.join(","))
    };
    let (body, coverage) = bound_priority_joined(&current, max_bytes.saturating_sub(prefix.len()))?;
    for (&index, state) in current_user_inputs.iter().zip(coverage) {
        users[index] = state;
    }
    Some((format!("{prefix}{body}"), users))
}

#[cfg(unix)]
async fn emit(
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
    part: Value,
) -> Result<(), ycoding_ai::Error> {
    let value = ycoding_schema::parse_json(&part.to_string())
        .map_err(|_| ycoding_ai::Error::output("ACP response was invalid"))?;
    sender
        .send(Ok(value))
        .await
        .map_err(|_| ycoding_ai::Error::output("ACP response stream closed"))
}

#[cfg(unix)]
async fn close_blocks(
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
    text: bool,
    reasoning: bool,
) -> Result<(), ycoding_ai::Error> {
    if reasoning {
        emit(sender, json!({"type":"reasoning-end","id":"reasoning"})).await?;
    }
    if text {
        emit(sender, json!({"type":"text-end","id":"text"})).await?;
    }
    Ok(())
}

#[cfg(unix)]
async fn finish(
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    reason: &str,
    usage: Option<Value>,
    context: Option<(u64, u64)>,
) -> Result<(), ycoding_ai::Error> {
    let mut frame = json!({"type":"finish","finishReason":{"unified":reason},"usage":usage.unwrap_or_else(|| json!({"inputTokens":{},"outputTokens":{}}))});
    if let Some((used, size)) = context {
        frame["providerMetadata"] = json!({"antigravity":{"context":{"used":used,"size":size}}});
    }
    emit(sender, frame).await
}

#[cfg(unix)]
async fn finish_prompt(
    sender: &async_channel::Sender<Result<JsonValue, ycoding_ai::Error>>,
    text: bool,
    reasoning: bool,
    response: Result<PromptResponse, ycoding_ai::Error>,
    context: Option<(u64, u64)>,
) -> Result<(), ycoding_ai::Error> {
    close_blocks(sender, text, reasoning).await?;
    let response = response?;
    let reason = match response.stop_reason {
        schema::StopReason::EndTurn => "stop",
        schema::StopReason::MaxTokens | schema::StopReason::MaxTurnRequests => "length",
        schema::StopReason::Refusal => "content-filter",
        schema::StopReason::Cancelled => return Err(ycoding_ai::Error::interrupted()),
        _ => {
            return Err(ycoding_ai::Error::output(
                "ACP provider protocol failed: unsupported stop reason",
            ));
        }
    };
    finish(sender, reason, prompt_usage(&response.usage), context).await
}

const MAX_TOKEN_COUNT: u64 = (1 << 53) - 1;

fn token_count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&value| value <= MAX_TOKEN_COUNT)
}

pub(super) fn context_counts(update: &Value) -> Option<(u64, u64)> {
    token_count(&update["used"]).zip(token_count(&update["size"]))
}

#[cfg(unix)]
fn prompt_usage(usage: &Value) -> Option<Value> {
    let count = |key| usage.get(key).and_then(token_count);
    let uncached = count("inputTokens");
    let output = count("outputTokens");
    let read = count("cachedReadTokens");
    let write = count("cachedWriteTokens");
    let reasoning = count("thoughtTokens");
    if [uncached, output, read, write, reasoning]
        .iter()
        .all(Option::is_none)
    {
        return None;
    }
    let sum = |values: [Option<u64>; 3]| {
        values
            .into_iter()
            .flatten()
            .try_fold(0u64, |total, value| total.checked_add(value))
            .filter(|&total| total <= MAX_TOKEN_COUNT)
    };
    let input = uncached.and_then(|uncached| sum([Some(uncached), read, write]));
    let output = output.and_then(|output| sum([Some(output), reasoning, None]));
    Some(json!({
        "inputTokens":{"total":input,"noCache":uncached,"cacheRead":read,"cacheWrite":write},
        "outputTokens":{"total":output,"reasoning":reasoning}
    }))
}

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum PermissionAction {
    Bridged {
        id: String,
        mcp_name: String,
        args: Value,
    },
    BridgedResource,
}

#[cfg(unix)]
fn is_bridged_ycoding_server(name: &str) -> bool {
    name == "ycoding"
        || name.strip_prefix("ycoding_").is_some_and(|hash| {
            hash.len() == 8 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

#[cfg(unix)]
fn permission_call(
    call: &Value,
    tools: &[Value],
    name_map: &downstream::NameMap,
) -> Option<PermissionAction> {
    if tools.is_empty() {
        return None;
    }
    let id = call["toolCallId"].as_str().filter(|id| !id.is_empty())?;
    let reported = call.get("args").filter(|value| value.is_object())?;
    if call.get("rawInput") != Some(reported) {
        return None;
    }
    let dispatch = call["name"].as_str().filter(|name| !name.is_empty())?;
    if matches!(dispatch, "list_resources" | "read_resource") {
        let allowed_keys: &[&str] = if dispatch == "list_resources" {
            &["ServerName", "toolSummary"]
        } else {
            &["ServerName", "Uri", "toolSummary"]
        };
        if reported
            .as_object()?
            .keys()
            .any(|key| !allowed_keys.contains(&key.as_str()))
            || reported
                .get("toolSummary")
                .is_some_and(|summary| !summary.is_string())
        {
            return None;
        }
        let server_name = reported["ServerName"]
            .as_str()
            .filter(|name| !name.is_empty())?;
        if !is_bridged_ycoding_server(server_name) {
            return None;
        }
        if dispatch == "read_resource"
            && reported["Uri"]
                .as_str()
                .filter(|uri| !uri.is_empty())
                .is_none()
        {
            return None;
        }
        return Some(PermissionAction::BridgedResource);
    }
    let (mcp_name, mut args) = if dispatch == "call_mcp_tool" {
        if reported.as_object()?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "ServerName" | "ToolName" | "Arguments" | "toolSummary"
            )
        }) || reported
            .get("toolSummary")
            .is_some_and(|summary| !summary.is_string())
        {
            return None;
        }
        let server_name = reported["ServerName"]
            .as_str()
            .filter(|name| !name.is_empty())?;
        let tool_name = reported["ToolName"]
            .as_str()
            .filter(|name| !name.is_empty())?;
        let arguments = reported
            .get("Arguments")
            .filter(|value| value.is_object())?
            .clone();
        if !is_bridged_ycoding_server(server_name) {
            return None;
        }
        (tool_name, arguments)
    } else {
        let rest = dispatch.strip_prefix("mcp_ycoding_")?;
        let mcp_name = if name_map.logical_from_mcp(rest).is_some() {
            rest
        } else if let Some((hash, suffix)) = rest.split_once('_')
            && hash.len() == 8
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && name_map.logical_from_mcp(suffix).is_some()
        {
            suffix
        } else {
            return None;
        };
        (mcp_name, reported.clone())
    };
    let logical_name = name_map.logical_from_mcp(mcp_name)?;
    let matching = tools
        .iter()
        .filter(|tool| tool["name"].as_str() == Some(logical_name))
        .collect::<Vec<_>>();
    let [tool] = matching.as_slice() else {
        return None;
    };
    let has_tool_summary = tool["inputSchema"]["properties"]
        .as_object()
        .is_some_and(|properties| properties.contains_key("toolSummary"));
    if dispatch != "call_mcp_tool" && !has_tool_summary && args.get("toolSummary").is_some() {
        if !args["toolSummary"].is_string() {
            return None;
        }
        args.as_object_mut()?.remove("toolSummary");
    }
    Some(PermissionAction::Bridged {
        id: id.to_owned(),
        mcp_name: mcp_name.to_owned(),
        args,
    })
}

#[cfg(unix)]
fn meaningful_text(text: &str) -> bool {
    text.chars()
        .any(|character| !character.is_whitespace() && character != '\u{feff}')
}

#[cfg(unix)]
struct ProviderTool {
    name: String,
    title: String,
    kind: schema::ToolKind,
    status: schema::ToolCallStatus,
    raw_input: Option<Value>,
    raw_output: Option<Value>,
    content: Vec<schema::ToolCallContent>,
    locations: Vec<schema::ToolCallLocation>,
    announced: bool,
}

#[cfg(unix)]
impl ProviderTool {
    fn apply(&mut self, fields: schema::ToolCallUpdateFields) {
        if let Some(title) = fields.title.filter(|title| !title.trim().is_empty()) {
            self.title = title;
        }
        if let Some(kind) = fields.kind {
            self.kind = kind;
        }
        if let Some(status) = fields.status {
            self.status = status;
        }
        if fields.raw_input.is_some() {
            self.raw_input = fields.raw_input;
        }
        if fields.raw_output.is_some() {
            self.raw_output = fields.raw_output;
        }
        if let Some(content) = fields.content {
            self.content = content;
        }
        if let Some(locations) = fields.locations {
            self.locations = locations;
        }
    }

    fn started(&self) -> bool {
        self.raw_input.is_some() || self.status != schema::ToolCallStatus::Pending
    }

    fn settled(&self) -> bool {
        matches!(
            self.status,
            schema::ToolCallStatus::Completed | schema::ToolCallStatus::Failed
        )
    }
}

#[cfg(unix)]
#[derive(Default)]
struct ProviderTools {
    open: std::collections::BTreeMap<String, ProviderTool>,
    closed: std::collections::BTreeSet<String>,
}

#[cfg(unix)]
impl ProviderTools {
    fn next_step(&mut self) {
        for tool in self.open.values_mut() {
            tool.announced = false;
        }
    }

    fn retire(&mut self) {
        let open = std::mem::take(&mut self.open);
        self.closed.extend(open.into_keys());
    }
}

#[cfg(unix)]
const PROMPT_REJECTION_NOTICES: [(&str, u16, &str); 2] = [
    (
        "⚠ INVALID_ARGUMENT (code 400):",
        400,
        "ACP provider rejected the request as invalid (400)",
    ),
    (
        "⚠ NOT_FOUND (code 404):",
        404,
        "ACP provider could not find the requested resource (404)",
    ),
];

#[cfg(unix)]
const VERIFICATION_NOTICE: &str = "⚠ Verification Required";

#[cfg(unix)]
fn prompt_rejected(status: u16, message: &str) -> ycoding_ai::Error {
    let mut failure = ycoding_ai::Error::invalid(message);
    failure.status = Some(status);
    failure
}

#[cfg(unix)]
struct PumpState<'a> {
    text: bool,
    reasoning: bool,
    answered: bool,
    notice: Option<String>,
    context: Option<(u64, u64)>,
    tools: &'a mut ProviderTools,
}

#[cfg(unix)]
fn bridged_mcp_tool_name(name: &str, name_map: &downstream::NameMap) -> bool {
    if let Some(rest) = name.strip_prefix("mcp_ycoding_") {
        return name_map.logical_from_mcp(rest).is_some()
            || rest.split_once('_').is_some_and(|(hash, suffix)| {
                hash.len() == 8
                    && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && name_map.logical_from_mcp(suffix).is_some()
            });
    }
    name.strip_prefix("mcp__ycoding__")
        .is_some_and(|rest| name_map.logical_from_mcp(rest).is_some())
}

#[cfg(unix)]
fn bridged_tool_call(
    id: &str,
    fields: &schema::ToolCallUpdateFields,
    permissions: &Permissions,
    name_map: &downstream::NameMap,
) -> bool {
    permissions.contains_key(id)
        || fields
            .name
            .as_deref()
            .is_some_and(|name| bridged_mcp_tool_name(name, name_map))
        || fields
            .title
            .as_deref()
            .is_some_and(|title| bridged_mcp_tool_name(title.trim(), name_map))
        || fields
            .raw_input
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|input| {
                input
                    .get("ServerName")
                    .and_then(Value::as_str)
                    .is_some_and(is_bridged_ycoding_server)
                    && input
                        .get("ToolName")
                        .and_then(Value::as_str)
                        .is_some_and(|tool| name_map.logical_from_mcp(tool).is_some())
            })
}

#[cfg(unix)]
fn provider_tool_name(fields: &schema::ToolCallUpdateFields) -> String {
    fn nonempty(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|value| !value.is_empty())
    }
    let name = nonempty(fields.name.as_deref());
    if matches!(name, None | Some("call_mcp_tool"))
        && let Some(input) = fields.raw_input.as_ref().and_then(Value::as_object)
        && let Some(server) = nonempty(input.get("ServerName").and_then(Value::as_str))
        && let Some(tool) = nonempty(input.get("ToolName").and_then(Value::as_str))
    {
        return format!("{server}/{tool}");
    }
    if let Some(name) = name {
        return name.to_owned();
    }
    if let Some(title) = nonempty(fields.title.as_deref()).filter(|title| {
        title.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'/' | b':')
        })
    }) {
        return title.to_owned();
    }
    let kind = fields
        .kind
        .and_then(|kind| serde_json::to_value(kind).ok())
        .and_then(|kind| kind.as_str().map(str::to_owned))
        .unwrap_or_else(|| "other".to_owned());
    format!("acp_{kind}")
}

#[cfg(unix)]
fn provider_tool_input(raw_input: Option<&Value>) -> Value {
    match raw_input {
        Some(Value::Object(_)) => raw_input.cloned().unwrap_or_default(),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => Value::Object(map),
            _ => json!({"value": text}),
        },
        Some(Value::Null) | None => json!({}),
        Some(other) => json!({"value": other}),
    }
}

#[cfg(unix)]
fn provider_tool_state(tool: &ProviderTool) -> Value {
    let mut state = serde_json::Map::new();
    if !tool.title.trim().is_empty() {
        state.insert("title".into(), Value::String(tool.title.clone()));
    }
    if let Ok(kind) = serde_json::to_value(tool.kind) {
        state.insert("kind".into(), kind);
    }
    if !tool.locations.is_empty() {
        state.insert(
            "locations".into(),
            Value::Array(
                tool.locations
                    .iter()
                    .map(|location| {
                        let mut entry = serde_json::Map::new();
                        entry.insert(
                            "path".into(),
                            Value::String(location.path.to_string_lossy().into_owned()),
                        );
                        if let Some(line) = location.line {
                            entry.insert("line".into(), json!(line));
                        }
                        Value::Object(entry)
                    })
                    .collect(),
            ),
        );
    }
    json!({"antigravity": state})
}

#[cfg(unix)]
fn provider_tool_output(tool: &ProviderTool) -> (Value, Value) {
    let mut structured = match &tool.raw_output {
        Some(Value::Object(map)) => map.clone(),
        _ => serde_json::Map::new(),
    };
    let mut content = Vec::new();
    let mut diffs = Vec::new();
    let mut terminals = Vec::new();
    let mut sessions = Vec::new();
    let mut media = Vec::new();
    for item in &tool.content {
        match item {
            schema::ToolCallContent::Content(wrapped) => match &wrapped.content {
                schema::ContentBlock::Text(text) => content.push(text.text.clone()),
                schema::ContentBlock::ResourceLink(link) => content.push(if link.name.is_empty() {
                    link.uri.clone()
                } else {
                    format!("{}: {}", link.name, link.uri)
                }),
                schema::ContentBlock::Resource(resource) => match &resource.resource {
                    schema::EmbeddedResourceResource::TextResourceContents(text) => {
                        content.push(text.text.clone());
                    }
                    schema::EmbeddedResourceResource::BlobResourceContents(blob) => {
                        media.push(json!({"type": "resource", "uri": blob.uri, "mimeType": blob.mime_type}));
                    }
                    _ => {}
                },
                schema::ContentBlock::Image(image) => {
                    media.push(
                        json!({"type": "image", "mimeType": image.mime_type, "uri": image.uri}),
                    );
                }
                schema::ContentBlock::Audio(audio) => {
                    media.push(json!({"type": "audio", "mimeType": audio.mime_type}));
                }
                _ => {}
            },
            schema::ToolCallContent::Diff(diff) => diffs.push(json!({
                "path": diff.path.to_string_lossy(),
                "oldText": diff.old_text,
                "newText": diff.new_text,
            })),
            schema::ToolCallContent::Terminal(terminal) => {
                terminals.push(Value::String(terminal.terminal_id.0.as_ref().to_owned()));
            }
            schema::ToolCallContent::Session(reference) => {
                sessions.push(Value::String(reference.session_id.0.as_ref().to_owned()));
            }
            _ => {}
        }
    }
    match &tool.raw_output {
        Some(Value::String(text)) if content.is_empty() => content.push(text.clone()),
        Some(Value::String(text)) if content.join("\n") == *text => {}
        Some(Value::Object(_) | Value::Null) | None => {}
        Some(other) => {
            structured.insert("output".into(), other.clone());
        }
    }
    for (key, values) in [
        ("diffs", diffs),
        ("terminals", terminals),
        ("sessions", sessions),
        ("media", media),
    ] {
        if !values.is_empty() {
            structured.insert(key.into(), Value::Array(values));
        }
    }
    let result = match content.as_slice() {
        [] => json!({"type": "json", "value": structured}),
        [text] => json!({"type": "text", "value": text}),
        _ => json!({
            "type": "content",
            "value": content.iter().map(|text| json!({"type": "text", "text": text})).collect::<Vec<_>>(),
        }),
    };
    let output = json!({
        "structured": structured,
        "content": content.iter().map(|text| json!({"type": "text", "text": text})).collect::<Vec<_>>(),
    });
    (result, output)
}

#[cfg(unix)]
fn provider_tool_error(tool: &ProviderTool) -> (String, Option<Value>) {
    let reported = tool.raw_output.as_ref().and_then(|value| match value {
        Value::String(text) => Some(text.trim().to_owned()),
        Value::Object(map) => map
            .get("message")
            .or_else(|| map.get("error"))
            .and_then(Value::as_str)
            .map(|text| text.trim().to_owned()),
        _ => None,
    });
    let message = reported
        .filter(|text| !text.is_empty())
        .or_else(|| {
            let texts = tool
                .content
                .iter()
                .filter_map(|item| match item {
                    schema::ToolCallContent::Content(wrapped) => match &wrapped.content {
                        schema::ContentBlock::Text(text) if !text.text.trim().is_empty() => {
                            Some(text.text.trim())
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect::<Vec<_>>();
            (!texts.is_empty()).then(|| texts.join("\n"))
        })
        .unwrap_or_else(|| match tool.title.trim() {
            "" => format!("{} failed", tool.name),
            title => format!("{title} failed"),
        });
    let error = tool
        .raw_output
        .clone()
        .filter(|value| !matches!(value, Value::Null | Value::String(_)));
    (message, error)
}

#[cfg(unix)]
async fn track_provider_tool(
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
    state: &mut PumpState<'_>,
    id: &str,
    fields: schema::ToolCallUpdateFields,
) -> Result<(), ycoding_ai::Error> {
    let tool = match state.tools.open.entry(id.to_owned()) {
        std::collections::btree_map::Entry::Occupied(entry) => {
            let tool = entry.into_mut();
            tool.apply(fields);
            tool
        }
        std::collections::btree_map::Entry::Vacant(entry) => {
            let mut tool = ProviderTool {
                name: provider_tool_name(&fields),
                title: String::new(),
                kind: schema::ToolKind::default(),
                status: schema::ToolCallStatus::default(),
                raw_input: None,
                raw_output: None,
                content: Vec::new(),
                locations: Vec::new(),
                announced: false,
            };
            tool.apply(fields);
            entry.insert(tool)
        }
    };
    if !tool.started() {
        return Ok(());
    }
    if !tool.announced {
        tool.announced = true;
        if state.reasoning {
            emit(sender, json!({"type":"reasoning-end","id":"reasoning"})).await?;
            state.reasoning = false;
        }
        if state.text {
            emit(sender, json!({"type":"text-end","id":"text"})).await?;
            state.text = false;
        }
        emit(
            sender,
            json!({
                "type": "tool-call",
                "toolCallId": id,
                "toolName": tool.name,
                "input": provider_tool_input(tool.raw_input.as_ref()).to_string(),
                "providerExecuted": true,
                "providerMetadata": provider_tool_state(tool),
            }),
        )
        .await?;
    }
    if !tool.settled() {
        return Ok(());
    }
    let frame = if tool.status == schema::ToolCallStatus::Completed {
        let (result, output) = provider_tool_output(tool);
        json!({
            "type": "tool-result",
            "toolCallId": id,
            "toolName": tool.name,
            "providerExecuted": true,
            "result": result,
            "output": output,
        })
    } else {
        let (message, error) = provider_tool_error(tool);
        json!({
            "type": "tool-error",
            "toolCallId": id,
            "toolName": tool.name,
            "message": message,
            "error": error,
        })
    };
    state.tools.open.remove(id);
    state.tools.closed.insert(id.to_owned());
    emit(sender, frame).await
}

#[cfg(unix)]
async fn handle_tool_update(
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
    state: &mut PumpState<'_>,
    name_map: &downstream::NameMap,
    permissions: &mut Permissions,
    update: schema::ToolCallUpdate,
) -> Result<(), ycoding_ai::Error> {
    let id = update.tool_call_id.0.as_ref();
    if update.fields.status == Some(schema::ToolCallStatus::Failed)
        && permissions.entries.get(id).is_some_and(Option::is_some)
    {
        permissions
            .failed
            .entry(id.to_owned())
            .or_insert(update.fields);
        return Ok(());
    }
    if id.is_empty() || state.tools.closed.contains(id) {
        return Ok(());
    }
    if !state.tools.open.get(id).is_some_and(|tool| tool.started())
        && bridged_tool_call(id, &update.fields, permissions, name_map)
    {
        state.tools.open.remove(id);
        state.tools.closed.insert(id.to_owned());
        return Ok(());
    }
    track_provider_tool(sender, state, id, update.fields).await
}

#[cfg(unix)]
async fn handle_session_update(
    message: agent_client_protocol::UntypedMessage,
    session: &schema::SessionId,
    name_map: &downstream::NameMap,
    permissions: &mut Permissions,
    state: &mut PumpState<'_>,
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<(), ycoding_ai::Error> {
    if message.method != "session/update"
        || message.params["sessionId"].as_str() != Some(session.0.as_ref())
    {
        return Ok(());
    }
    let Some(kind) = message.params["update"]["sessionUpdate"].as_str() else {
        return Ok(());
    };
    if kind == "usage_update" {
        if let Some(sample) = context_counts(&message.params["update"])
            && sample.1 > 0
        {
            state.context = Some(sample);
        }
        return Ok(());
    }
    if !matches!(
        kind,
        "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update"
    ) {
        return Ok(());
    }
    let update: schema::SessionNotification =
        serde_json::from_value(message.params).map_err(|_| {
            ycoding_ai::Error::output("ACP provider protocol failed: invalid session update")
        })?;
    match update.update {
        schema::SessionUpdate::AgentMessageChunk(chunk) => {
            if let schema::ContentBlock::Text(chunk) = chunk.content {
                if state.reasoning {
                    emit(sender, json!({"type":"reasoning-end","id":"reasoning"})).await?;
                    state.reasoning = false;
                }
                if !state.text {
                    emit(sender, json!({"type":"text-start","id":"text"})).await?;
                    state.text = true;
                }
                state.answered |= meaningful_text(&chunk.text);
                if let Some(notice) = state.notice.as_mut() {
                    if notice.len().saturating_add(chunk.text.len()) > 512 {
                        state.notice = None;
                    } else {
                        notice.push_str(&chunk.text);
                        let text = notice.trim_start().replace('\u{fe0f}', "");
                        if !VERIFICATION_NOTICE.starts_with(&text)
                            && text.trim_end() != VERIFICATION_NOTICE
                            && !PROMPT_REJECTION_NOTICES.iter().any(|(prefix, _, _)| {
                                prefix.starts_with(&text) || text.starts_with(prefix)
                            })
                        {
                            state.notice = None;
                        }
                    }
                }
                emit(
                    sender,
                    json!({"type":"text-delta","id":"text","delta":chunk.text}),
                )
                .await?;
            }
        }
        schema::SessionUpdate::AgentThoughtChunk(chunk) => {
            if let schema::ContentBlock::Text(chunk) = chunk.content {
                if state.text {
                    emit(sender, json!({"type":"text-end","id":"text"})).await?;
                    state.text = false;
                }
                if !state.reasoning {
                    emit(sender, json!({"type":"reasoning-start","id":"reasoning"})).await?;
                    state.reasoning = true;
                }
                emit(
                    sender,
                    json!({"type":"reasoning-delta","id":"reasoning","delta":chunk.text}),
                )
                .await?;
            }
        }
        schema::SessionUpdate::ToolCall(call) => {
            let update = schema::ToolCallUpdate::from(call);
            handle_tool_update(sender, state, name_map, permissions, update).await?;
        }
        schema::SessionUpdate::ToolCallUpdate(update) => {
            handle_tool_update(sender, state, name_map, permissions, update).await?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(unix)]
const PARALLEL_SETTLE_WINDOW: std::time::Duration = std::time::Duration::from_millis(10);
#[cfg(unix)]
const PARALLEL_PENDING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(unix)]
fn reject_permission_request(
    request: &Value,
    responder: Box<agent_client_protocol::v1::Responder<Value>>,
) -> Result<(), ycoding_ai::Error> {
    let option = request["options"]
        .as_array()
        .and_then(|options| {
            options
                .iter()
                .find(|option| option["kind"] == "reject_once")
                .or_else(|| {
                    options
                        .iter()
                        .find(|option| option["kind"] == "reject_always")
                })
        })
        .and_then(|option| option["optionId"].as_str());
    match option {
        Some(option) => {
            (*responder).respond(json!({"outcome":{"outcome":"selected","optionId":option}}))
        }
        None => (*responder).respond_with_error(agent_client_protocol::Error::request_cancelled()),
    }
    .map_err(|_| {
        ycoding_ai::Error::output(
            "ACP provider protocol failed: could not send permission response",
        )
    })
}

#[cfg(unix)]
async fn handle_incoming(
    event: Incoming,
    session: &schema::SessionId,
    tools: &[Value],
    name_map: &downstream::NameMap,
    permissions: &mut Permissions,
    state: &mut PumpState<'_>,
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<bool, ycoding_ai::Error> {
    let failed =
        |phase| ycoding_ai::Error::output(format!("ACP provider protocol failed: {phase}"));
    match event {
        Incoming::Notification(message) => {
            handle_session_update(message, session, name_map, permissions, state, sender).await?;
            Ok(false)
        }
        Incoming::Request(message, responder) if message.method == "session/request_permission" => {
            let request = &message.params;
            if request["sessionId"].as_str() != Some(session.0.as_ref()) {
                return Err(failed("permission request belongs to another session"));
            }
            if tools.is_empty() {
                reject_permission_request(request, responder)?;
                return Ok(false);
            }
            let Some(action) = permission_call(&request["toolCall"], tools, name_map) else {
                reject_permission_request(request, responder)?;
                return Ok(false);
            };
            if let PermissionAction::Bridged { id, .. } = &action
                && permissions.contains_key(id)
            {
                return Err(failed("duplicate tool permission request"));
            }
            let option = request["options"]
                .as_array()
                .and_then(|options| options.iter().find(|option| option["kind"] == "allow_once"))
                .and_then(|option| option["optionId"].as_str())
                .ok_or_else(|| failed("missing one-time permission option"))?;
            let tracked = match action {
                PermissionAction::Bridged { id, mcp_name, args } => {
                    permissions.insert_pending(id, mcp_name, args);
                    true
                }
                PermissionAction::BridgedResource => false,
            };
            (*responder)
                .respond(json!({"outcome":{"outcome":"selected","optionId":option}}))
                .map_err(|_| failed("could not send permission response"))?;
            Ok(tracked)
        }
        Incoming::Request(_, responder) => {
            (*responder)
                .respond_with_error(agent_client_protocol::Error::method_not_found())
                .map_err(|_| failed("could not reject unsupported request"))?;
            Ok(false)
        }
    }
}

#[cfg(unix)]
fn match_proposal(
    proposal: Proposal,
    tools: &[Value],
    name_map: &downstream::NameMap,
    permissions: &mut Permissions,
) -> Result<(String, Proposal), ycoding_ai::Error> {
    let failed =
        |phase| ycoding_ai::Error::output(format!("ACP provider protocol failed: {phase}"));
    if proposal.cancelled.is_cancelled() {
        return Err(failed("provider cancelled tool call"));
    }
    let authorized = name_map
        .logical_from_mcp(&proposal.name)
        .is_some_and(|logical| {
            tools
                .iter()
                .any(|tool| tool["name"].as_str() == Some(logical))
        });
    if !authorized {
        let _ = proposal.reply.send(downstream::ToolResultPayload::error(
            "unauthorized tool call",
        ));
        return Err(failed("tool call did not match a permission request"));
    }
    let id = match permissions.take_matching(
        proposal.native_tool_use_id.as_deref(),
        &proposal.name,
        &proposal.arguments,
    ) {
        Some(id) => id,
        None => proposal
            .native_tool_use_id
            .clone()
            .unwrap_or_else(|| format!("mcp_{}", proposal.id)),
    };
    Ok((id, proposal))
}

#[cfg(unix)]
fn cancel_batch(batch: &mut Vec<(String, Proposal)>, reason: &str) {
    for (_, proposal) in batch.drain(..) {
        let _ = proposal
            .reply
            .send(downstream::ToolResultPayload::error(reason));
    }
}

#[cfg(unix)]
async fn finish_pump_response(
    client: &mut Client,
    response: Result<PromptResponse, ycoding_ai::Error>,
    session: &schema::SessionId,
    name_map: &downstream::NameMap,
    permissions: &mut Permissions,
    mut state: PumpState<'_>,
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<PromptOutcome, ycoding_ai::Error> {
    let failed =
        |phase| ycoding_ai::Error::output(format!("ACP provider protocol failed: {phase}"));
    while let Ok(event) = client.incoming.try_recv() {
        match event {
            Incoming::Notification(message) => {
                handle_session_update(message, session, name_map, permissions, &mut state, sender)
                    .await?;
            }
            Incoming::Request(_, responder) => {
                let _ = (*responder)
                    .respond_with_error(agent_client_protocol::Error::request_cancelled());
            }
        }
    }
    for (id, mut update) in std::mem::take(&mut permissions.failed) {
        let Some((name, args)) = permissions.entries.get_mut(&id).and_then(Option::take) else {
            continue;
        };
        update.name = name_map.logical_from_mcp(&name).map(str::to_owned);
        update.raw_input = Some(args);
        track_provider_tool(sender, &mut state, &id, update).await?;
    }
    let response = response.and_then(|response| {
        if response.stop_reason == schema::StopReason::EndTurn
            && let Some(notice) = state.notice.as_deref()
        {
            let notice = notice.trim().replace('\u{fe0f}', "");
            if notice == VERIFICATION_NOTICE {
                let mut error = ycoding_ai::Error::new(
                    ycoding_ai::provider_error::Reason::Authentication,
                    "ACP provider requires account verification. Complete it in the provider's official sign-in flow.",
                );
                error.code = Some("account_verification_required".into());
                error.should_retry = Some(false);
                return Err(error);
            }
            for (prefix, status, message) in PROMPT_REJECTION_NOTICES {
                if notice.strip_prefix(prefix).is_some_and(|detail| {
                    !detail.trim().is_empty() && !detail.contains(['\r', '\n'])
                }) {
                    return Err(prompt_rejected(status, message));
                }
            }
        }
        if response.stop_reason != schema::StopReason::Cancelled && permissions.has_pending() {
            return Err(failed(
                "prompt ended with a tool permission but no MCP call or failure",
            ));
        }
        Ok(response)
    });
    state.tools.retire();
    Ok(PromptOutcome::Finished {
        text: state.text,
        reasoning: state.reasoning,
        answered: state.answered,
        response,
        context: state.context,
    })
}

#[cfg(unix)]
fn classify_prompt_error(error: agent_client_protocol::Error) -> ycoding_ai::Error {
    use ycoding_ai::provider_error::{Failure, Reason, classify};

    if error.code == agent_client_protocol::ErrorCode::AUTH_REQUIRED {
        return ycoding_ai::Error::new(
            Reason::Authentication,
            "ACP provider authentication is required",
        );
    }
    if error.code == agent_client_protocol::ErrorCode::REQUEST_CANCELLED {
        return ycoding_ai::Error::interrupted();
    }
    if error.code == agent_client_protocol::ErrorCode::INVALID_PARAMS {
        let mut invalid = ycoding_ai::Error::invalid(
            "ACP provider rejected the prompt parameters; check attachment format and size",
        );
        invalid.should_retry = Some(false);
        return invalid;
    }
    let data_message = error.data.as_ref().and_then(|data| {
        data.as_str()
            .or_else(|| data.get("message").and_then(Value::as_str))
            .or_else(|| data.get("error").and_then(Value::as_str))
            .or_else(|| data.pointer("/error/message").and_then(Value::as_str))
    });
    let combined = match data_message {
        Some(detail) if !detail.is_empty() && !error.message.contains(detail) => {
            format!("{}: {detail}", error.message)
        }
        _ => error.message.clone(),
    };
    let lower = combined.to_ascii_lowercase();
    let status = error
        .data
        .as_ref()
        .and_then(|data| {
            data.get("status")
                .or_else(|| data.get("httpStatus"))
                .or_else(|| data.get("http_status"))
                .or_else(|| data.pointer("/error/status"))
        })
        .and_then(Value::as_u64)
        .and_then(|code| u16::try_from(code).ok())
        .filter(|code| (100..=599).contains(code));
    if error.code == agent_client_protocol::ErrorCode::RESOURCE_NOT_FOUND
        || error.code == agent_client_protocol::ErrorCode::new(404)
        || status == Some(404)
        || error.message.starts_with("NOT_FOUND (code 404):")
    {
        return prompt_rejected(
            404,
            "ACP provider could not find the requested resource (404)",
        );
    }
    let mut code = error
        .data
        .as_ref()
        .and_then(|data| {
            data.get("code")
                .or_else(|| data.get("type"))
                .or_else(|| data.pointer("/error/code"))
                .or_else(|| data.pointer("/error/type"))
        })
        .and_then(Value::as_str)
        .map(str::to_owned);
    if code.is_none() {
        if lower.contains("insufficient quota")
            || lower.contains("quota exceeded")
            || lower.contains("credits exhausted")
            || lower.contains("billing")
        {
            code = Some("insufficient_quota".into());
        } else if lower.contains("not logged in")
            || lower.contains("authentication required")
            || lower.contains("please sign in")
            || lower.contains("unauthenticated")
        {
            code = Some("authentication_error".into());
        }
    }
    let mut classified = classify(Failure {
        message: combined,
        status,
        code,
        ..Failure::default()
    });
    if classified.reason == Reason::UnknownProvider {
        return ycoding_ai::Error::output("ACP provider protocol failed: prompt was rejected");
    }
    classified.message = match classified.reason {
        Reason::Authentication => "ACP provider authentication is required".into(),
        Reason::QuotaExceeded => "ACP provider quota exceeded".into(),
        Reason::RateLimit => "ACP provider rate limit exceeded".into(),
        Reason::ProviderInternal => {
            "ACP provider encountered an internal or overloaded error".into()
        }
        Reason::ContentPolicy => "ACP provider blocked the request by content policy".into(),
        Reason::InvalidRequest => "ACP provider rejected the request as invalid".into(),
        _ => "ACP provider protocol failed: prompt was rejected".into(),
    };
    classified
}

#[cfg(unix)]
async fn next_proposal(bridge: Option<&mut Bridge>) -> Option<Proposal> {
    match bridge {
        Some(bridge) => bridge.next().await,
        None => std::future::pending().await,
    }
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn pump(
    client: &mut Client,
    mut bridge: Option<&mut Bridge>,
    prompt: &mut Prompt,
    session: &schema::SessionId,
    tools: &[Value],
    name_map: &downstream::NameMap,
    permissions: &mut Permissions,
    provider_tools: &mut ProviderTools,
    sender: &async_channel::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<PromptOutcome, ycoding_ai::Error> {
    let failed =
        |phase| ycoding_ai::Error::output(format!("ACP provider protocol failed: {phase}"));
    let mut state = PumpState {
        text: false,
        reasoning: false,
        answered: false,
        notice: Some(String::new()),
        context: None,
        tools: provider_tools,
    };
    state.tools.next_step();
    use futures_util::FutureExt;
    let mut batch: Vec<(String, Proposal)> = Vec::new();
    let mut settle_deadline: Option<std::time::Instant> = None;
    loop {
        if batch.is_empty() {
            enum FirstEvent<E, P, R> {
                Incoming(E),
                Proposal(P),
                Response(R),
            }
            let event = futures_util::select_biased! {
                event = client.incoming.recv().fuse() => FirstEvent::Incoming(event),
                proposal = next_proposal(bridge.as_deref_mut()).fuse() => FirstEvent::Proposal(proposal),
                response = (&mut *prompt).fuse() => FirstEvent::Response(response),
            };
            match event {
                FirstEvent::Incoming(event) => {
                    handle_incoming(
                        event.ok_or_else(|| failed("provider disconnected"))?,
                        session,
                        tools,
                        name_map,
                        permissions,
                        &mut state,
                        sender,
                    )
                    .await?;
                }
                FirstEvent::Proposal(proposal) => {
                    let proposal = proposal.ok_or_else(|| failed("tool bridge disconnected"))?;
                    let matched = match_proposal(proposal, tools, name_map, permissions)?;
                    batch.push(matched);
                    settle_deadline = Some(
                        std::time::Instant::now()
                            + if permissions.has_pending() {
                                PARALLEL_PENDING_TIMEOUT
                            } else {
                                PARALLEL_SETTLE_WINDOW
                            },
                    );
                }
                FirstEvent::Response(response) => {
                    return finish_pump_response(
                        client,
                        response.map_err(classify_prompt_error),
                        session,
                        name_map,
                        permissions,
                        state,
                        sender,
                    )
                    .await;
                }
            }
            continue;
        }
        while let Ok(event) = client.incoming.try_recv() {
            match handle_incoming(
                event,
                session,
                tools,
                name_map,
                permissions,
                &mut state,
                sender,
            )
            .await
            {
                Ok(true) => {
                    settle_deadline = Some(std::time::Instant::now() + PARALLEL_PENDING_TIMEOUT);
                }
                Ok(false) => {}
                Err(error) => {
                    cancel_batch(&mut batch, "ACP provider protocol error");
                    return Err(error);
                }
            }
        }
        if batch.len() >= 64 {
            return Ok(PromptOutcome::Tools {
                text: state.text,
                reasoning: state.reasoning,
                calls: batch,
                context: state.context,
            });
        }
        let deadline = settle_deadline.unwrap_or_else(|| {
            std::time::Instant::now()
                + if permissions.has_pending() {
                    PARALLEL_PENDING_TIMEOUT
                } else {
                    PARALLEL_SETTLE_WINDOW
                }
        });
        enum BatchEvent<E, P, R> {
            Incoming(E),
            Proposal(P),
            Response(R),
            Timeout,
        }
        let event = futures_util::select_biased! {
            event = client.incoming.recv().fuse() => BatchEvent::Incoming(event),
            proposal = next_proposal(bridge.as_deref_mut()).fuse() => BatchEvent::Proposal(proposal),
            response = (&mut *prompt).fuse() => BatchEvent::Response(response),
            _ = crate::exec::sleep_until(deadline).fuse() => BatchEvent::Timeout,
        };
        match event {
            BatchEvent::Incoming(event) => {
                let Some(event) = event else {
                    cancel_batch(&mut batch, "ACP provider disconnected");
                    return Err(failed("provider disconnected"));
                };
                match handle_incoming(
                    event,
                    session,
                    tools,
                    name_map,
                    permissions,
                    &mut state,
                    sender,
                )
                .await
                {
                    Ok(true) => {
                        settle_deadline =
                            Some(std::time::Instant::now() + PARALLEL_PENDING_TIMEOUT);
                    }
                    Ok(false) => {}
                    Err(error) => {
                        cancel_batch(&mut batch, "ACP provider protocol error");
                        return Err(error);
                    }
                }
            }
            BatchEvent::Proposal(proposal) => {
                let Some(proposal) = proposal else {
                    cancel_batch(&mut batch, "ACP tool bridge disconnected");
                    return Err(failed("tool bridge disconnected"));
                };
                match match_proposal(proposal, tools, name_map, permissions) {
                    Ok(matched) => {
                        batch.push(matched);
                        settle_deadline = Some(
                            std::time::Instant::now()
                                + if permissions.has_pending() {
                                    PARALLEL_PENDING_TIMEOUT
                                } else {
                                    PARALLEL_SETTLE_WINDOW
                                },
                        );
                    }
                    Err(error) => {
                        cancel_batch(&mut batch, "ACP provider protocol error");
                        return Err(error);
                    }
                }
            }
            BatchEvent::Response(response) => {
                cancel_batch(&mut batch, "ACP prompt ended before tool execution");
                let response = response
                    .map_err(classify_prompt_error)
                    .and_then(|response| {
                        if response.stop_reason == schema::StopReason::Cancelled {
                            Ok(response)
                        } else {
                            Err(failed(
                                "prompt ended before queued MCP tool calls could run",
                            ))
                        }
                    });
                return finish_pump_response(
                    client,
                    response,
                    session,
                    name_map,
                    permissions,
                    state,
                    sender,
                )
                .await;
            }
            BatchEvent::Timeout => {
                return Ok(PromptOutcome::Tools {
                    text: state.text,
                    reasoning: state.reasoning,
                    calls: batch,
                    context: state.context,
                });
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "conformance.rs"]
mod conformance;

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn names(logical: &[&str]) -> downstream::NameMap {
        downstream::NameMap::from_logical_names(downstream::ProviderKind::Antigravity, logical)
            .unwrap()
    }

    #[test]
    fn binds_permission_to_registered_name_id_and_arguments() {
        let tools = vec![
            json!({"name":"ping","inputSchema":{"type":"object","properties":{"value":{"type":"string"}}}}),
        ];
        let map = names(&["ping"]);
        let call = json!({"toolCallId":"native-1","name":"mcp_ycoding_ping","args":{"value":"VIOLET","toolSummary":"description"},"rawInput":{"value":"VIOLET","toolSummary":"description"}});
        assert_eq!(
            permission_call(&call, &tools, &map),
            Some(PermissionAction::Bridged {
                id: "native-1".into(),
                mcp_name: "ping".into(),
                args: json!({"value":"VIOLET"}),
            })
        );
        let mut mismatched = call.clone();
        mismatched["rawInput"]["value"] = json!("OTHER");
        assert!(permission_call(&mismatched, &tools, &map).is_none());
        let mut other_server = call.clone();
        other_server["name"] = json!("mcp_other_ping");
        assert!(permission_call(&other_server, &tools, &map).is_none());
        assert!(permission_call(&other_server, &[], &map).is_none());
        let mut unauthorized_bridged = call.clone();
        unauthorized_bridged["name"] = json!("mcp_ycoding_write");
        assert!(permission_call(&unauthorized_bridged, &tools, &map).is_none());
        assert!(permission_call(&call, &[tools[0].clone(), tools[0].clone()], &map).is_none());
        let preserved = vec![
            json!({"name":"ping","inputSchema":{"properties":{"toolSummary":{"type":"string"}}}}),
        ];
        assert_eq!(
            permission_call(&call, &preserved, &map),
            Some(PermissionAction::Bridged {
                id: "native-1".into(),
                mcp_name: "ping".into(),
                args: call["args"].clone(),
            })
        );
    }

    #[test]
    fn permission_call_resolves_deterministic_mapped_tool_names() {
        let logical = "mcp.very.long.external.namespace.with.special.chars.and.extra.length.tool";
        let map = names(&[logical]);
        let mcp = map.mcp_name(logical).unwrap().to_owned();
        assert_ne!(mcp, logical);
        let tools = vec![
            json!({"name":logical,"inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}}),
        ];
        let call = json!({
            "toolCallId":"mapped-1",
            "name":format!("mcp_ycoding_{mcp}"),
            "args":{"q":"ok"},
            "rawInput":{"q":"ok"}
        });
        assert_eq!(
            permission_call(&call, &tools, &map),
            Some(PermissionAction::Bridged {
                id: "mapped-1".into(),
                mcp_name: mcp,
                args: json!({"q":"ok"}),
            })
        );
    }

    #[test]
    fn permission_call_accepts_object_schema_without_properties() {
        let tools = vec![json!({"name":"status","inputSchema":{"type":"object"}})];
        let map = names(&["status"]);
        let plain =
            json!({"toolCallId":"native-2","name":"mcp_ycoding_status","args":{},"rawInput":{}});
        assert_eq!(
            permission_call(&plain, &tools, &map),
            Some(PermissionAction::Bridged {
                id: "native-2".into(),
                mcp_name: "status".into(),
                args: json!({}),
            })
        );
        let with_summary = json!({"toolCallId":"native-3","name":"mcp_ycoding_status","args":{"toolSummary":"Checking"},"rawInput":{"toolSummary":"Checking"}});
        assert_eq!(
            permission_call(&with_summary, &tools, &map),
            Some(PermissionAction::Bridged {
                id: "native-3".into(),
                mcp_name: "status".into(),
                args: json!({}),
            })
        );
        let bad_summary = json!({"toolCallId":"native-4","name":"mcp_ycoding_status","args":{"toolSummary":42},"rawInput":{"toolSummary":42}});
        assert!(permission_call(&bad_summary, &tools, &map).is_none());
    }

    #[test]
    fn lazy_tool_permissions_bind_the_server_name_and_nested_arguments() {
        let tools = [json!({"name":"subagent","inputSchema":{"type":"object"}})];
        let map = names(&["subagent"]);
        let envelope = json!({"ServerName":"ycoding","ToolName":"subagent","Arguments":{"agent":"worker"},"toolSummary":"Start worker"});
        let call = |args: &Value, raw: &Value| json!({"toolCallId":"child-1","name":"call_mcp_tool","args":args,"rawInput":raw});
        assert_eq!(
            permission_call(&call(&envelope, &envelope), &tools, &map),
            Some(PermissionAction::Bridged {
                id: "child-1".into(),
                mcp_name: "subagent".into(),
                args: json!({"agent":"worker"}),
            })
        );
        let hashed = json!({"ServerName":"ycoding_9d26fff8","ToolName":"subagent","Arguments":{"agent":"worker"}});
        assert_eq!(
            permission_call(&call(&hashed, &hashed), &tools, &map),
            Some(PermissionAction::Bridged {
                id: "child-1".into(),
                mcp_name: "subagent".into(),
                args: json!({"agent":"worker"}),
            })
        );
        let hashed_unlisted =
            json!({"ServerName":"ycoding_9d26fff8","ToolName":"shell","Arguments":{}});
        assert!(permission_call(&call(&hashed_unlisted, &hashed_unlisted), &tools, &map).is_none());
        let external_app =
            json!({"ServerName":"ycoding_app","ToolName":"health_get","Arguments":{}});
        assert!(permission_call(&call(&external_app, &external_app), &tools, &map).is_none());
        assert!(permission_call(&call(&external_app, &external_app), &[], &map).is_none());
        let external_dash = json!({"ServerName":"ycoding-ops","ToolName":"status","Arguments":{}});
        assert!(permission_call(&call(&external_dash, &external_dash), &tools, &map).is_none());
        let external_other = json!({"ServerName":"other","ToolName":"read","Arguments":{}});
        assert!(permission_call(&call(&external_other, &external_other), &tools, &map).is_none());
        assert!(permission_call(&call(&external_other, &external_other), &[], &map).is_none());
        let external_playwright =
            json!({"ServerName":"playwright","ToolName":"browser_navigate","Arguments":{}});
        assert!(
            permission_call(
                &call(&external_playwright, &external_playwright),
                &tools,
                &map
            )
            .is_none()
        );
        let direct_app = json!({"toolCallId":"app-1","name":"mcp_ycoding_app_health_get","args":{},"rawInput":{}});
        assert!(permission_call(&direct_app, &tools, &map).is_none());
        assert!(permission_call(&direct_app, &[], &map).is_none());
        let direct_dash =
            json!({"toolCallId":"dash-1","name":"mcp_ycoding-ops_status","args":{},"rawInput":{}});
        assert!(permission_call(&direct_dash, &tools, &map).is_none());
        let direct_playwright =
            json!({"toolCallId":"pw-1","name":"mcp_playwright_click","args":{},"rawInput":{}});
        assert!(permission_call(&direct_playwright, &tools, &map).is_none());
        for native_name in [
            "read_file",
            "write_file",
            "edit_file",
            "run_command",
            "search_web",
            "invoke_subagent",
            "update_steps",
        ] {
            let native_call = json!({
                "toolCallId": format!("native-{native_name}"),
                "name": native_name,
                "args": {"value":"ok"},
                "rawInput": {"value":"ok"}
            });
            assert!(permission_call(&native_call, &tools, &map).is_none());
            assert!(permission_call(&native_call, &[], &map).is_none());
        }
        let unauth_write =
            json!({"toolCallId":"bad-1","name":"mcp_ycoding_write","args":{},"rawInput":{}});
        assert!(permission_call(&unauth_write, &tools, &map).is_none());
        let unauth_hashed_shell = json!({"toolCallId":"bad-2","name":"mcp_ycoding_9d26fff8_shell","args":{},"rawInput":{}});
        assert!(permission_call(&unauth_hashed_shell, &tools, &map).is_none());
        let empty_app_tool =
            json!({"toolCallId":"bad-3","name":"mcp_ycoding_app_","args":{},"rawInput":{}});
        assert!(permission_call(&empty_app_tool, &tools, &map).is_none());
        for (field, value) in [
            ("ServerName", json!("")),
            ("ToolName", json!("absent")),
            ("ToolName", json!("")),
            ("Arguments", json!("not an object")),
            ("override", json!(true)),
            ("toolSummary", json!({})),
        ] {
            let mut changed = envelope.clone();
            changed[field] = value;
            assert!(permission_call(&call(&changed, &changed), &tools, &map).is_none());
            assert!(permission_call(&call(&envelope, &changed), &tools, &map).is_none());
        }
        assert!(permission_call(&call(&envelope, &external_other), &tools, &map).is_none());

        for (name, payload) in [
            ("list_resources", json!({"ServerName": "ycoding"})),
            ("list_resources", json!({"ServerName": "ycoding_9d26fff8"})),
            (
                "read_resource",
                json!({"ServerName": "ycoding", "Uri": "skill://ycoding-tools/SKILL.md"}),
            ),
            (
                "read_resource",
                json!({"ServerName": "ycoding_9d26fff8", "Uri": "skill://ycoding-tools/references/TOOLS.md"}),
            ),
        ] {
            let resource_call = json!({
                "toolCallId": format!("res-{name}"),
                "name": name,
                "args": payload,
                "rawInput": payload
            });
            assert_eq!(
                permission_call(&resource_call, &tools, &map),
                Some(PermissionAction::BridgedResource)
            );
            assert!(permission_call(&resource_call, &[], &map).is_none());
        }
        for (name, payload) in [
            ("list_resources", json!({"ServerName": "other"})),
            ("list_resources", json!({"ServerName": "ycoding_app"})),
            ("list_resources", json!({"ServerName": "ycoding-ops"})),
            (
                "list_resources",
                json!({"ServerName": "ycoding", "extra": true}),
            ),
            (
                "read_resource",
                json!({"ServerName": "other", "Uri": "skill://x"}),
            ),
            ("read_resource", json!({"ServerName": "ycoding", "Uri": ""})),
            ("read_resource", json!({"ServerName": "ycoding"})),
        ] {
            let resource_call = json!({
                "toolCallId": format!("bad-res-{name}"),
                "name": name,
                "args": payload,
                "rawInput": payload
            });
            assert!(permission_call(&resource_call, &tools, &map).is_none());
        }
    }

    #[test]
    fn permissions_allow_distinct_ids_with_identical_name_and_args() {
        let mut permissions = Permissions::default();
        permissions.insert_pending("call-2".into(), "ping".into(), json!({"v":1}));
        permissions.insert_pending("call-1".into(), "ping".into(), json!({"v":1}));
        assert!(permissions.contains_key("call-2"));
        assert!(permissions.contains_key("call-1"));
        assert!(permissions.has_pending());
        // Native ID match takes the exact ID even if inserted second.
        assert_eq!(
            permissions.take_matching(Some("call-1"), "ping", &json!({"v":1})),
            Some("call-1".into())
        );
        // Consumed ID cannot match again, and stays registered for duplicate-ID rejection.
        assert_eq!(
            permissions.take_matching(Some("call-1"), "ping", &json!({"v":1})),
            None
        );
        assert!(permissions.contains_key("call-1"));
        // Without native ID, remaining matching entry is returned deterministically.
        assert_eq!(
            permissions.take_matching(None, "ping", &json!({"v":1})),
            Some("call-2".into())
        );
        assert!(!permissions.has_pending());
        // Insertion-order FIFO when neither has native ID.
        permissions.insert_pending("call-b".into(), "ping".into(), json!({"v":2}));
        permissions.insert_pending("call-a".into(), "ping".into(), json!({"v":2}));
        assert_eq!(
            permissions.take_matching(None, "ping", &json!({"v":2})),
            Some("call-b".into())
        );
        assert_eq!(
            permissions.take_matching(None, "ping", &json!({"v":2})),
            Some("call-a".into())
        );
        assert!(!permissions.has_pending());
    }
}
