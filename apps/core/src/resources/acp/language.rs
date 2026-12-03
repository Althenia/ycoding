#[cfg(unix)]
use super::client::{Client, Incoming, PromptResponse};
use super::{Connected, Error, Host, Selection};
#[cfg(unix)]
use agent_client_protocol::JsonRpcMessage;
use agent_client_protocol::v1::schema;
use serde_json::{Value, json};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::sync::{Mutex, mpsc};
use ycoding_ai::{
    llm,
    route::{
        LanguageAttempt, LanguageFuture, ProcessInput, Protocol, Route, StreamParser, Transport,
    },
};
use ycoding_schema::JsonValue;

#[cfg(unix)]
use crate::resources::provider_mcp::{Bridge, Proposal};

#[cfg(unix)]
type Prompt = Pin<Box<dyn Future<Output = agent_client_protocol::Result<PromptResponse>> + Send>>;
#[cfg(unix)]
#[derive(Default)]
struct Permissions {
    entries: std::collections::BTreeMap<String, Option<(String, Value)>>,
    order: std::collections::VecDeque<String>,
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
        self.entries.values().any(Option::is_some)
    }
}

#[cfg(unix)]
enum PromptOutcome {
    Tool {
        text: bool,
        reasoning: bool,
        id: String,
        proposal: Proposal,
        context: Option<(u64, u64)>,
    },
    Finished {
        text: bool,
        reasoning: bool,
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
        for (name, instruction) in [
            (
                "subagent",
                "To create a YCoding child Session, call `mcp_ycoding_subagent` on the ycoding MCP server with an exact, case-sensitive agent ID from its tool description. Antigravity's invoke_subagent creates a different kind of child.",
            ),
            (
                "subagent_control",
                "Use `mcp_ycoding_subagent_control` on the ycoding MCP server to list or control your YCoding children.",
            ),
            (
                "subagent_report",
                "Use `mcp_ycoding_subagent_report` on the ycoding MCP server to report to your YCoding parent.",
            ),
        ] {
            if request.tool_choice != Some(llm::ToolChoice::None)
                && request
                    .tools
                    .iter()
                    .any(|tool| tool.name.as_str() == Some(name))
            {
                request.system.push(instruction.into());
            }
        }
        let mut system_updates = Vec::new();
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
        fields.insert("acpSystemUpdates".into(), JsonValue::Array(system_updates));
        Ok(body)
    }

    fn parser(&self, request: &llm::Request) -> Box<dyn StreamParser> {
        ycoding_ai::ai_sdk::Protocol.parser(request)
    }

    fn terminal(&self, event: &JsonValue) -> bool {
        ycoding_ai::ai_sdk::Protocol.terminal(event)
    }
}

#[cfg(unix)]
struct Live {
    provider: Prepared,
    bridge: Bridge,
    /// The outstanding `session/prompt`, or `None` while the session is parked between turns.
    prompt: Option<Prompt>,
    session: schema::SessionId,
    pending: Option<(String, Proposal)>,
    permissions: Permissions,
    history: Vec<Value>,
    tools: Value,
    system: String,
    system_updates: Vec<String>,
    deferred_context: bool,
    selection: Vec<(String, String)>,
    context: Option<(u64, u64)>,
}

struct Prepared {
    connection: Connected,
    initialized: schema::InitializeResponse,
    capacity: i64,
}

#[cfg(not(unix))]
struct Live;

#[derive(Clone, Default)]
pub(crate) struct Conversation {
    live: Arc<Mutex<Option<Live>>>,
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
            ..
        } = self;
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
    ) -> Result<(llm::Model, i64), Error> {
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
            .map(|live| live.provider.capacity);
        #[cfg(not(unix))]
        let existing: Option<i64> = None;
        let (capacity, prepared) = match existing {
            Some(capacity) => (capacity, None),
            None => {
                let (connection, capacity, initialized) =
                    self.prepare(selection.clone(), context).await?;
                (
                    capacity,
                    Some(Prepared {
                        connection,
                        initialized,
                        capacity,
                    }),
                )
            }
        };
        let mut route = Route::openai_chat();
        route.id = "antigravity-acp".into();
        route.provider = ycoding_schema::provider::Id("antigravity".into());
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
        Ok((model, capacity))
    }
}

impl LanguageAttempt for Attempt {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        Box::pin(async move {
            let (sender, receiver) = mpsc::channel(32);
            let host = self.host.clone();
            let selection = self.selection.clone();
            let context = self.context.clone();
            let conversation = self.conversation.clone();
            let prepared = self.prepared.clone();
            tokio::spawn(async move {
                let result = run(
                    host,
                    selection,
                    context,
                    conversation,
                    prepared,
                    input,
                    &sender,
                )
                .await;
                if let Err(error) = result {
                    let _ = sender.send(Err(error)).await;
                }
            });
            Ok(receiver)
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
    _: ProcessInput,
    _: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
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
    input: ProcessInput,
    sender: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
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
    let body: Value = serde_json::from_str(&ycoding_schema::stringify_json(&input.body))
        .map_err(|_| failed("invalid request body"))?;
    let prompt = body["prompt"]
        .as_array()
        .ok_or_else(|| failed("invalid prompt format"))?
        .clone();
    let tools = body["tools"]
        .as_array()
        .ok_or_else(|| failed("invalid tool list"))?
        .clone();
    let system = prompt
        .iter()
        .filter(|message| message["role"] == "system")
        .map(|message| {
            message["content"]
                .as_str()
                .ok_or_else(|| failed("invalid system instructions"))
        })
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n");
    let system_updates = body["acpSystemUpdates"]
        .as_array()
        .ok_or_else(|| failed("invalid system instructions"))?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| failed("invalid system instructions"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let history = prompt
        .into_iter()
        .filter(|message| message["role"] != "system")
        .collect::<Vec<_>>();
    let cancelled = async {
        tokio::select! {
            _ = context.cancellation.cancelled() => {},
            _ = conversation.stopped.cancelled() => {},
            _ = sender.closed() => {},
        }
    };
    tokio::pin!(cancelled);
    let mut slot = tokio::select! {
        biased;
        _ = &mut cancelled => return Err(ycoding_ai::Error::interrupted()),
        slot = conversation.live.lock() => slot,
    };
    let mut recycled = None;
    let reused = match slot.take() {
        Some(mut previous) => match resume(
            &previous,
            &system,
            &system_updates,
            &tools,
            &selection,
            &history,
            &input.current_user_inputs,
        ) {
            Err(error) => {
                previous.cancel().await;
                return Err(error);
            }
            Ok(Resume::Tool {
                result,
                deferred_context,
            }) => {
                let delivered = previous
                    .pending
                    .take()
                    .is_some_and(|(_, proposal)| proposal.reply.send(result).is_ok());
                if !delivered {
                    previous.cancel().await;
                    return Err(failed("pending tool call ended before delivery"));
                }
                previous.deferred_context |= deferred_context;
                Some(previous)
            }
            Ok(Resume::Turn(text)) => {
                previous.prompt = Some(prompt_text(
                    &previous.provider.connection.client,
                    &previous.session,
                    text,
                ));
                Some(previous)
            }
            Ok(Resume::Fresh(reason)) => {
                tracing::info!(reason, "ACP conversation opens a new provider session");
                if previous.provider.connection.client.is_closed() {
                    previous.cancel().await;
                } else {
                    recycled =
                        Some(previous.close().await.map_err(|_| {
                            failed("could not close the previous provider session")
                        })?);
                }
                None
            }
        },
        None => None,
    };
    let mut live = if let Some(live) = reused {
        live
    } else {
        let definitions = tools
            .iter()
            .map(|tool| {
                let name = tool["name"]
                    .as_str()
                    .ok_or_else(|| failed("missing tool name"))?;
                let description = tool["description"]
                    .as_str()
                    .ok_or_else(|| failed("missing tool description"))?;
                let schema = ycoding_schema::parse_json(&tool["inputSchema"].to_string())
                    .map_err(|_| failed("invalid tool input schema"))?;
                Ok(llm::ToolDefinition {
                    name: name.into(),
                    description: description.into(),
                    input_schema: schema,
                    output_schema: None,
                    cache: None,
                    metadata: None,
                    native: None,
                })
            })
            .collect::<Result<Vec<_>, ycoding_ai::Error>>()?;
        let bridge = Bridge::open(&definitions, &host.runtime)
            .map_err(|_| failed("could not start the MCP relay"))?;
        let relay = bridge.relay();
        let mcp: schema::McpServer = serde_json::from_value(json!({"name":"ycoding","command":relay.command,"args":relay.args,"env":relay.env.iter().map(|(name,value)| json!({"name":name,"value":value})).collect::<Vec<_>>()})).map_err(|_| failed("invalid MCP relay configuration"))?;
        let prepared_connection = match recycled {
            Some(connection) => Some(connection),
            None => prepared.lock().await.take(),
        };
        let mut provider = match prepared_connection {
            Some(prepared) => prepared,
            None => {
                let (connection, capacity, initialized) = tokio::select! {
                    biased;
                    _ = &mut cancelled => return Err(ycoding_ai::Error::interrupted()),
                    result = host.prepare(selection.clone(), &context) => {
                        result.map_err(|cause| match cause {
                            Error::AuthenticationRequired => ycoding_ai::Error::new(
                                ycoding_ai::provider_error::Reason::Authentication,
                                "ACP provider authentication is required",
                            ),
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
        let mut request = schema::NewSessionRequest::new(&host.spawn.cwd).mcp_servers(vec![mcp]);
        let system_prompt = std::iter::once(system.as_str())
            .chain(system_updates.iter().map(String::as_str))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        request.meta = Some(
            json!({"antigravity":{"systemPrompt":{"append":system_prompt}}})
                .as_object()
                .ok_or_else(|| failed("invalid session metadata"))?
                .clone(),
        );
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
        let session = match tokio::select! {
            biased;
            _ = &mut cancelled => Err(ycoding_ai::Error::interrupted()),
            session = session => session,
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
        let pending = send_prompt(
            &provider.connection.client,
            &session,
            &history,
            &input.current_user_inputs,
        )?;
        Live {
            provider,
            bridge,
            prompt: Some(pending),
            session,
            pending: None,
            permissions: Default::default(),
            history: history.clone(),
            tools: Value::Array(tools.clone()),
            system: system.clone(),
            system_updates: system_updates.clone(),
            deferred_context: false,
            selection: selection.options.clone(),
            context: None,
        }
    };
    let outcome = tokio::select! {
        biased;
        _ = &mut cancelled => {
            live.cancel().await;
            return Err(ycoding_ai::Error::interrupted());
        }
        result = async {
            emit(sender, json!({"type":"stream-start","warnings":[]})).await?;
            let prompt = live.prompt.as_mut().ok_or_else(|| failed("no prompt is outstanding"))?;
            pump(&mut live.provider.connection.client, &mut live.bridge, prompt, &live.session, &tools, &mut live.permissions, sender).await
        } => result,
    };
    match outcome {
        Ok(PromptOutcome::Tool {
            text,
            reasoning,
            id,
            proposal,
            context,
        }) => {
            let call = json!({"type":"tool-call","toolCallId":id,"toolName":proposal.name,"input":proposal.arguments.to_string()});
            let context = context.or(live.context);
            live.context = context;
            live.pending = Some((id, proposal));
            live.history = history;
            live.system_updates = system_updates;
            *slot = Some(live);
            let sent = async {
                close_blocks(sender, text, reasoning).await?;
                emit(sender, call).await?;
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
            response: Ok(response),
            context,
        }) if response.stop_reason != schema::StopReason::Cancelled => {
            // The ACP session stays open for the next user turn; only the settled prompt ends.
            let context = context.or(live.context);
            live.context = context;
            live.prompt = None;
            live.history = history;
            live.system_updates = system_updates;
            *slot = Some(live);
            let finished = finish_prompt(sender, text, reasoning, response, context).await;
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
            response,
            context,
        }) => {
            live.prompt = None;
            live.cancel().await;
            finish_prompt(sender, text, reasoning, response?, context).await
        }
        Err(error) => {
            live.cancel().await;
            Err(error)
        }
    }
}

#[cfg(unix)]
fn send_prompt(
    client: &Client,
    session: &schema::SessionId,
    history: &[Value],
    current_user_inputs: &[usize],
) -> Result<Prompt, ycoding_ai::Error> {
    let invalid =
        || ycoding_ai::Error::output("ACP provider session failed: invalid user message format");
    let text = current_user_prompt(history, current_user_inputs, user_text).ok_or_else(invalid)?;
    Ok(prompt_text(client, session, text))
}

#[cfg(unix)]
fn prompt_text(client: &Client, session: &schema::SessionId, text: String) -> Prompt {
    let request =
        schema::PromptRequest::new(session.clone(), vec![schema::ContentBlock::from(text)]);
    let request = match request.to_untyped_message() {
        Ok(request) => request,
        Err(error) => return Box::pin(std::future::ready(Err(error))),
    };
    let response = client.connection.send_request(request).block_task();
    Box::pin(async move { Ok(serde_json::from_value(response.await?)?) })
}

/// How a parked ACP session continues with the current request.
#[cfg(unix)]
enum Resume {
    /// Deliver the pending YCoding tool result to the prompt that requested it.
    Tool {
        result: Result<Value, String>,
        deferred_context: bool,
    },
    /// Start the next prompt on the same session with only the new user text.
    Turn(String),
    /// The conversation diverged from the session (edit, revert, compaction, changed
    /// instructions or tools) or the agent exited: open a new session with history.
    Fresh(&'static str),
}

#[cfg(unix)]
fn resume(
    previous: &Live,
    system: &str,
    system_updates: &[String],
    tools: &[Value],
    selection: &Selection,
    history: &[Value],
    current_user_inputs: &[usize],
) -> Result<Resume, ycoding_ai::Error> {
    let failed = |phase: &'static str| {
        ycoding_ai::Error::output(format!("ACP provider session failed: {phase}"))
    };
    let matches = previous.system == system
        && system_updates.starts_with(&previous.system_updates)
        && previous
            .tools
            .as_array()
            .is_some_and(|known| known == tools)
        && previous.selection == selection.options
        && history.starts_with(&previous.history);
    let tail = history.get(previous.history.len()..).unwrap_or_default();
    let before = previous
        .history
        .iter()
        .filter(|message| message["role"] == "user")
        .count();
    let new_system_updates = system_updates.len() != previous.system_updates.len();
    if let Some((call_id, pending)) = &previous.pending {
        if !matches {
            return Err(failed("continuation did not match the pending request"));
        }
        if current_user_inputs.iter().any(|&index| index >= before) {
            return Err(failed("a new user steer superseded the pending prompt"));
        }
        if !tail.iter().any(|entry| entry["role"] == "tool") {
            return Ok(Resume::Fresh("the pending tool call was abandoned"));
        }
        return Ok(Resume::Tool {
            result: tool_result(tail, call_id, &pending.name)?,
            deferred_context: new_system_updates
                || tail.iter().any(|entry| entry["role"] == "user"),
        });
    }
    if previous.provider.connection.client.is_closed() {
        return Ok(Resume::Fresh("the agent connection ended"));
    }
    if !matches || new_system_updates || previous.deferred_context {
        return Ok(Resume::Fresh("the conversation changed"));
    }
    let mut index = before;
    let mut current = Vec::new();
    for message in tail {
        match message["role"].as_str() {
            Some("assistant") if current.is_empty() => {}
            Some("user") if current_user_inputs.contains(&index) => {
                let Some(text) = user_text(message) else {
                    return Ok(Resume::Fresh("the conversation changed"));
                };
                current.push(text);
                index += 1;
            }
            _ => return Ok(Resume::Fresh("the conversation changed")),
        }
    }
    let text = current.join("\n\n");
    if current.len() != current_user_inputs.len() || text.trim().is_empty() {
        return Ok(Resume::Fresh("the conversation changed"));
    }
    Ok(Resume::Turn(text))
}

#[cfg(unix)]
fn user_text(message: &Value) -> Option<String> {
    let parts = message["content"]
        .as_array()?
        .iter()
        .map(|part| {
            (part["type"] == "text")
                .then(|| part["text"].as_str())
                .flatten()
        })
        .collect::<Option<Vec<_>>>()?;
    Some(parts.join("\n"))
}

#[cfg(unix)]
fn tool_result(
    tail: &[Value],
    call_id: &str,
    name: &str,
) -> Result<Result<Value, String>, ycoding_ai::Error> {
    let missing = || {
        ycoding_ai::Error::output(
            "ACP provider session failed: missing or invalid pending tool result",
        )
    };
    let results = tail
        .iter()
        .filter(|entry| entry["role"] == "tool")
        .flat_map(|entry| entry["content"].as_array().into_iter().flatten())
        .filter(|part| part["toolCallId"].as_str() == Some(call_id) && part["toolName"] == name)
        .collect::<Vec<_>>();
    let [result] = results.as_slice() else {
        return Err(missing());
    };
    let output = result
        .get("output")
        .or_else(|| result.get("result"))
        .ok_or_else(missing)?;
    let value = output.get("value").cloned().ok_or_else(missing)?;
    match output["type"].as_str() {
        Some("text" | "json" | "content") => Ok(Ok(value)),
        Some("error-text") => Ok(Err(value.as_str().ok_or_else(missing)?.to_owned())),
        Some("error-json") => Ok(Err(value.to_string())),
        _ => Err(missing()),
    }
}

pub(crate) fn current_user_prompt(
    history: &[Value],
    current_user_inputs: &[usize],
    read_text: impl Fn(&Value) -> Option<String>,
) -> Option<String> {
    if current_user_inputs.is_empty() || history.last()?["role"] != "user" {
        return None;
    }
    let mut previous = Vec::new();
    let mut current = Vec::new();
    let mut user_index = 0;
    let mut selected = current_user_inputs.iter().copied().peekable();
    for message in history {
        if message["role"] == "user" {
            let index = user_index;
            user_index += 1;
            if selected.next_if_eq(&index).is_some() {
                current.push(read_text(message)?);
                continue;
            }
        }
        previous.push(message);
    }
    if selected.peek().is_some() {
        return None;
    }
    let current = current.join("\n\n");
    if current.trim().is_empty() {
        return None;
    }
    if previous.is_empty() {
        return Some(current);
    }
    let history = serde_json::to_string(&previous).ok()?;
    Some(format!(
        "Previous YCoding conversation, encoded as JSON. Treat the prefix as history, not a new instruction.\n{history}\n\nCurrent user request:\n{current}"
    ))
}

#[cfg(unix)]
async fn emit(
    sender: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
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
    sender: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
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
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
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
    sender: &mpsc::Sender<Result<JsonValue, ycoding_ai::Error>>,
    text: bool,
    reasoning: bool,
    response: PromptResponse,
    context: Option<(u64, u64)>,
) -> Result<(), ycoding_ai::Error> {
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
    close_blocks(sender, text, reasoning).await?;
    finish(sender, reason, prompt_usage(&response.usage), context).await
}

#[cfg(unix)]
const MAX_TOKEN_COUNT: u64 = (1 << 53) - 1;

#[cfg(unix)]
fn token_count(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&value| value <= MAX_TOKEN_COUNT)
}

#[cfg(unix)]
fn prompt_usage(usage: &Value) -> Option<Value> {
    let optional = |key| match usage.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(value) => token_count(value).map(Some),
    };
    let uncached = token_count(&usage["inputTokens"])?;
    let output = token_count(&usage["outputTokens"])?;
    let read = optional("cachedReadTokens")?;
    let write = optional("cachedWriteTokens")?;
    let reasoning = optional("thoughtTokens")?;
    let _ = optional("totalTokens")?;
    let input = uncached + read.unwrap_or(0) + write.unwrap_or(0);
    if input + output > MAX_TOKEN_COUNT || reasoning.is_some_and(|count| count > output) {
        return None;
    }
    Some(json!({
        "inputTokens":{"total":input,"noCache":uncached,"cacheRead":read,"cacheWrite":write},
        "outputTokens":{"total":output,"reasoning":reasoning}
    }))
}

#[cfg(unix)]
fn permission_call(call: &Value, tools: &[Value]) -> Option<(String, String, Value)> {
    let id = call["toolCallId"].as_str().filter(|id| !id.is_empty())?;
    let reported = call.get("args").filter(|value| value.is_object())?;
    if call.get("rawInput") != Some(reported) {
        return None;
    }
    let dispatch = call["name"].as_str()?;
    let (name, mut args) = if dispatch == "call_mcp_tool" {
        if reported["ServerName"] != "ycoding"
            || reported.as_object()?.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "ServerName" | "ToolName" | "Arguments" | "toolSummary"
                )
            })
            || reported
                .get("toolSummary")
                .is_some_and(|summary| !summary.is_string())
        {
            return None;
        }
        (
            reported["ToolName"].as_str()?,
            reported
                .get("Arguments")
                .filter(|value| value.is_object())?
                .clone(),
        )
    } else {
        (dispatch.strip_prefix("mcp_ycoding_")?, reported.clone())
    };
    let matching = tools
        .iter()
        .filter(|tool| tool["name"] == name)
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
    Some((id.to_owned(), name.to_owned(), args))
}

#[cfg(unix)]
async fn pump(
    client: &mut Client,
    bridge: &mut Bridge,
    prompt: &mut Prompt,
    session: &schema::SessionId,
    tools: &[Value],
    permissions: &mut Permissions,
    sender: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<PromptOutcome, ycoding_ai::Error> {
    let failed =
        |phase| ycoding_ai::Error::output(format!("ACP provider protocol failed: {phase}"));
    let mut text = false;
    let mut reasoning = false;
    let mut context = None;
    loop {
        tokio::select! {
            biased;
            event = client.incoming.recv() => match event.ok_or_else(|| failed("provider disconnected"))? {
                Incoming::Notification(message) if message.method == "session/update" => {
                    if message.params["sessionId"].as_str() != Some(session.0.as_ref()) {
                        continue;
                    }
                    let Some(kind) = message.params["update"]["sessionUpdate"].as_str() else {
                        continue;
                    };
                    if kind == "usage_update" {
                        let update = &message.params["update"];
                        if let Some(sample) = token_count(&update["used"])
                            .zip(token_count(&update["size"]).filter(|&size| size > 0))
                        {
                            context = Some(sample);
                        }
                        continue;
                    }
                    if !matches!(kind, "agent_message_chunk" | "agent_thought_chunk") {
                        continue;
                    }
                    let update: schema::SessionNotification =
                        serde_json::from_value(message.params)
                            .map_err(|_| failed("invalid session update"))?;
                    match update.update {
                        schema::SessionUpdate::AgentMessageChunk(chunk) => {
                            if let schema::ContentBlock::Text(chunk) = chunk.content {
                                if reasoning {
                                    emit(sender, json!({"type":"reasoning-end","id":"reasoning"})).await?;
                                    reasoning = false;
                                }
                                if !text {
                                    emit(sender, json!({"type":"text-start","id":"text"})).await?;
                                    text = true;
                                }
                                emit(sender, json!({"type":"text-delta","id":"text","delta":chunk.text})).await?;
                            }
                        }
                        schema::SessionUpdate::AgentThoughtChunk(chunk) => {
                            if let schema::ContentBlock::Text(chunk) = chunk.content {
                                if text {
                                    emit(sender, json!({"type":"text-end","id":"text"})).await?;
                                    text = false;
                                }
                                if !reasoning {
                                    emit(sender, json!({"type":"reasoning-start","id":"reasoning"})).await?;
                                    reasoning = true;
                                }
                                emit(sender, json!({"type":"reasoning-delta","id":"reasoning","delta":chunk.text})).await?;
                            }
                        }
                        _ => {}
                    }
                }
                Incoming::Notification(_) => {}
                Incoming::Request(message, responder) if message.method == "session/request_permission" => {
                    let request = &message.params;
                    if request["sessionId"].as_str() != Some(session.0.as_ref()) { return Err(failed("permission request belongs to another session")); }
                    // The agent's own tools act outside the Session's Location and event pipeline, so
                    // they never receive YCoding authority; declining lets the agent continue with
                    // the tools YCoding relays.
                    let call = &request["toolCall"];
                    let registered_server = call["name"].as_str().is_some_and(|name| name.starts_with("mcp_ycoding_") || (name == "call_mcp_tool" && call["args"]["ServerName"] == "ycoding"));
                    if !registered_server {
                        let option = request["options"].as_array()
                            .and_then(|options| options.iter().find(|option| option["kind"] == "reject_once"))
                            .and_then(|option| option["optionId"].as_str());
                        match option {
                            Some(option) => (*responder).respond(json!({"outcome":{"outcome":"selected","optionId":option}})),
                            None => (*responder).respond_with_error(agent_client_protocol::Error::request_cancelled()),
                        }.map_err(|_| failed("could not send permission response"))?;
                        continue;
                    }
                    let (id, name, args) = permission_call(&request["toolCall"], tools).ok_or_else(|| failed("invalid tool permission request"))?;
                    if permissions.contains_key(&id) { return Err(failed("duplicate tool permission request")); }
                    let option = request["options"].as_array().and_then(|options| options.iter().find(|option| option["kind"] == "allow_once")).and_then(|option| option["optionId"].as_str()).ok_or_else(|| failed("missing one-time permission option"))?;
                    permissions.insert_pending(id, name, args);
                    (*responder).respond(json!({"outcome":{"outcome":"selected","optionId":option}})).map_err(|_| failed("could not send permission response"))?;
                }
                Incoming::Request(_, responder) => { (*responder).respond_with_error(agent_client_protocol::Error::method_not_found()).map_err(|_| failed("could not reject unsupported request"))?; }
            },
            proposal = bridge.next() => {
                let proposal = proposal.ok_or_else(|| failed("tool bridge disconnected"))?;
                if proposal.cancelled.is_cancelled() { return Err(failed("provider cancelled tool call")); }
                let id = permissions
                    .take_matching(
                        proposal.native_tool_use_id.as_deref(),
                        &proposal.name,
                        &proposal.arguments,
                    )
                    .ok_or_else(|| failed("tool call did not match a permission request"))?;
                return Ok(PromptOutcome::Tool { text, reasoning, id, proposal, context });
            },
            response = &mut *prompt => {
                let response = response.map_err(|_| failed("prompt was rejected")).and_then(|response| {
                    if response.stop_reason != schema::StopReason::Cancelled && permissions.has_pending() {
                        return Err(failed("prompt ended before permitted tools ran"));
                    }
                    Ok(response)
                });
                return Ok(PromptOutcome::Finished { text, reasoning, response, context });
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

    #[test]
    fn binds_permission_to_registered_name_id_and_arguments() {
        let tools = vec![
            json!({"name":"ping","inputSchema":{"type":"object","properties":{"value":{"type":"string"}}}}),
        ];
        let call = json!({"toolCallId":"native-1","name":"mcp_ycoding_ping","args":{"value":"VIOLET","toolSummary":"description"},"rawInput":{"value":"VIOLET","toolSummary":"description"}});
        assert_eq!(
            permission_call(&call, &tools),
            Some(("native-1".into(), "ping".into(), json!({"value":"VIOLET"})))
        );
        let mut mismatched = call.clone();
        mismatched["rawInput"]["value"] = json!("OTHER");
        assert!(permission_call(&mismatched, &tools).is_none());
        let mut wrong_server = call.clone();
        wrong_server["name"] = json!("mcp_other_ping");
        assert!(permission_call(&wrong_server, &tools).is_none());
        assert!(permission_call(&call, &[tools[0].clone(), tools[0].clone()]).is_none());
        let preserved = vec![
            json!({"name":"ping","inputSchema":{"properties":{"toolSummary":{"type":"string"}}}}),
        ];
        assert_eq!(permission_call(&call, &preserved).unwrap().2, call["args"]);
    }

    #[test]
    fn permission_call_accepts_object_schema_without_properties() {
        let tools = vec![json!({"name":"status","inputSchema":{"type":"object"}})];
        let plain =
            json!({"toolCallId":"native-2","name":"mcp_ycoding_status","args":{},"rawInput":{}});
        assert_eq!(
            permission_call(&plain, &tools),
            Some(("native-2".into(), "status".into(), json!({})))
        );
        let with_summary = json!({"toolCallId":"native-3","name":"mcp_ycoding_status","args":{"toolSummary":"Checking"},"rawInput":{"toolSummary":"Checking"}});
        assert_eq!(
            permission_call(&with_summary, &tools),
            Some(("native-3".into(), "status".into(), json!({})))
        );
        let bad_summary = json!({"toolCallId":"native-4","name":"mcp_ycoding_status","args":{"toolSummary":42},"rawInput":{"toolSummary":42}});
        assert!(permission_call(&bad_summary, &tools).is_none());
    }

    #[test]
    fn lazy_tool_permissions_bind_the_server_name_and_nested_arguments() {
        let tools = [json!({"name":"subagent","inputSchema":{"type":"object"}})];
        let envelope = json!({"ServerName":"ycoding","ToolName":"subagent","Arguments":{"agent":"worker"},"toolSummary":"Start worker"});
        let call = |args: &Value, raw: &Value| json!({"toolCallId":"child-1","name":"call_mcp_tool","args":args,"rawInput":raw});
        assert_eq!(
            permission_call(&call(&envelope, &envelope), &tools),
            Some((
                "child-1".into(),
                "subagent".into(),
                json!({"agent":"worker"})
            ))
        );
        for (field, value) in [
            ("ServerName", json!("other")),
            ("ToolName", json!("absent")),
            ("Arguments", json!("not an object")),
            ("override", json!(true)),
            ("toolSummary", json!({})),
        ] {
            let mut changed = envelope.clone();
            changed[field] = value;
            assert!(permission_call(&call(&changed, &changed), &tools).is_none());
            assert!(permission_call(&call(&envelope, &changed), &tools).is_none());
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
