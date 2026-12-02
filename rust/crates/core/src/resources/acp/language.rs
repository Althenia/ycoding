use super::{Connected, Error, Host, Selection, client::Incoming};
use agent_client_protocol::v1::schema;
use serde_json::{Value, json};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::sync::{Mutex, mpsc};
use ycoding_ai::{
    llm,
    route::{LanguageAttempt, LanguageFuture, ProcessInput, Route, Transport},
};

#[cfg(unix)]
use crate::resources::provider_mcp::{Bridge, Proposal};

type Prompt =
    Pin<Box<dyn Future<Output = agent_client_protocol::Result<schema::PromptResponse>> + Send>>;

#[cfg(unix)]
pub(super) struct Live {
    connection: Connected,
    bridge: Bridge,
    prompt: Prompt,
    session: schema::SessionId,
    pending: Option<(String, Proposal)>,
    approved: std::collections::BTreeMap<String, (String, Value)>,
    history: Vec<Value>,
    tools: Value,
    system: String,
    selection: Vec<(String, String)>,
    capacity: i64,
}

#[cfg(not(unix))]
pub(super) struct Live;

struct Attempt {
    host: Host,
    selection: Selection,
    context: crate::tools::context::Context,
    state: Arc<Mutex<Option<Live>>>,
    prepared: Arc<Mutex<Option<(Connected, schema::InitializeResponse, i64)>>>,
}

impl Host {
    pub(crate) async fn model(
        &self,
        selection: Selection,
        context: &crate::tools::context::Context,
    ) -> Result<(llm::Model, i64), Error> {
        let id = selection
            .options
            .iter()
            .find(|(name, _)| name == "model")
            .map(|(_, id)| id.clone())
            .ok_or(Error::Options)?;
        let key = context
            .session_id
            .as_lossless()
            .as_str()
            .ok_or(Error::Options)?
            .to_owned();
        let state = self.sessions.lock().await.entry(key).or_default().clone();
        #[cfg(unix)]
        let existing = state.lock().await.as_ref().map(|live| live.capacity);
        #[cfg(not(unix))]
        let existing: Option<i64> = None;
        let (capacity, prepared) = match existing {
            Some(capacity) => (capacity, None),
            None => {
                let (connection, capacity, initialized) =
                    self.prepare(selection.clone(), context).await?;
                (capacity, Some((connection, initialized, capacity)))
            }
        };
        let mut route = Route::openai_chat();
        route.id = "antigravity-acp".into();
        route.provider = ycoding_schema::provider::Id("antigravity".into());
        route.protocol = Arc::new(ycoding_ai::ai_sdk::Protocol);
        route.transport = Transport::Language(Arc::new(Attempt {
            host: self.clone(),
            selection,
            context: context.clone(),
            state,
            prepared: Arc::new(Mutex::new(prepared)),
        }));
        let mut model = route.model(id);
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
            let state = self.state.clone();
            let prepared = self.prepared.clone();
            tokio::spawn(async move {
                let operation = run(
                    host,
                    selection,
                    context.clone(),
                    state,
                    prepared,
                    input,
                    &sender,
                );
                let result = tokio::select! {
                    _ = context.cancellation.cancelled() => Err(ycoding_ai::Error::output("ACP session cancelled")),
                    _ = sender.closed() => return,
                    result = operation => result,
                };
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
    _: Arc<Mutex<Option<Live>>>,
    _: Arc<Mutex<Option<(Connected, schema::InitializeResponse, i64)>>>,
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
    state: Arc<Mutex<Option<Live>>>,
    prepared: Arc<Mutex<Option<(Connected, schema::InitializeResponse, i64)>>>,
    input: ProcessInput,
    sender: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<(), ycoding_ai::Error> {
    let failed = || ycoding_ai::Error::output("ACP provider session failed");
    if input
        .caller
        .as_ref()
        .is_some_and(|caller| caller.session_id != *context.session_id.as_lossless())
    {
        return Err(failed());
    }
    let body: Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&input.body)).map_err(|_| failed())?;
    let prompt = body["prompt"].as_array().ok_or_else(failed)?.clone();
    let tools = body["tools"].as_array().ok_or_else(failed)?.clone();
    let system = prompt
        .iter()
        .filter(|message| message["role"] == "system")
        .map(|message| message["content"].as_str().ok_or_else(failed))
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n");
    let history = prompt
        .into_iter()
        .filter(|message| message["role"] != "system")
        .collect::<Vec<_>>();
    let mut slot = state.lock().await;
    let mut live = if let Some(mut previous) = slot.take() {
        if previous.system != system
            || previous.tools != Value::Array(tools.clone())
            || previous.selection != selection.options
            || !history.starts_with(&previous.history)
        {
            previous.connection.shutdown().await.map_err(|_| failed())?;
            return Err(failed());
        }
        let (call_id, pending) = previous.pending.take().ok_or_else(failed)?;
        let results = history[previous.history.len()..]
            .iter()
            .filter(|entry| entry["role"] == "tool")
            .flat_map(|entry| entry["content"].as_array().into_iter().flatten())
            .filter(|part| part["toolCallId"] == call_id && part["toolName"] == pending.name)
            .collect::<Vec<_>>();
        let [result] = results.as_slice() else {
            return Err(failed());
        };
        let output = result
            .get("output")
            .or_else(|| result.get("result"))
            .ok_or_else(failed)?;
        let value = output.get("value").cloned().ok_or_else(failed)?;
        let result = match output["type"].as_str() {
            Some("text" | "json" | "content") => Ok(value),
            Some("error-text") => Err(value.as_str().ok_or_else(failed)?.to_owned()),
            Some("error-json") => Err(value.to_string()),
            _ => return Err(failed()),
        };
        pending.reply.send(result).map_err(|_| failed())?;
        previous
    } else {
        let definitions = tools
            .iter()
            .map(|tool| {
                let name = tool["name"].as_str().ok_or_else(failed)?;
                let description = tool["description"].as_str().ok_or_else(failed)?;
                let schema = ycoding_schema::parse_json(&tool["inputSchema"].to_string())
                    .map_err(|_| failed())?;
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
        let bridge = Bridge::open(&definitions, &host.runtime).map_err(|_| failed())?;
        let relay = bridge.relay();
        let mcp: schema::McpServer = serde_json::from_value(json!({"name":"ycoding","command":relay.command,"args":relay.args,"env":relay.env.iter().map(|(name,value)| json!({"name":name,"value":value})).collect::<Vec<_>>()})).map_err(|_| failed())?;
        let (connection, initialized, capacity) =
            prepared.lock().await.take().ok_or_else(failed)?;
        let caps = serde_json::to_value(&initialized).map_err(|_| failed())?;
        if caps
            .pointer("/agentCapabilities/_meta/antigravity/systemPrompt/append")
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Err(failed());
        }
        let mut request = schema::NewSessionRequest::new(&host.spawn.cwd).mcp_servers(vec![mcp]);
        request.meta = Some(
            json!({"antigravity":{"systemPrompt":{"append":system}}})
                .as_object()
                .ok_or_else(failed)?
                .clone(),
        );
        let opened = connection
            .client
            .new_session(request)
            .await
            .map_err(|_| failed())?;
        if let Some(validate) = selection.validate {
            validate(&initialized, &opened).map_err(|_| failed())?;
        }
        connection
            .client
            .configure(
                &opened.session_id,
                &selection.options,
                opened.config_options,
            )
            .await
            .map_err(|_| failed())?;
        let last = history
            .last()
            .filter(|value| value["role"] == "user")
            .ok_or_else(failed)?;
        let parts = last["content"].as_array().ok_or_else(failed)?;
        let text = parts
            .iter()
            .map(|part| {
                if part["type"] == "text" {
                    part["text"].as_str().ok_or_else(failed)
                } else {
                    Err(failed())
                }
            })
            .collect::<Result<Vec<_>, _>>()?
            .join("\n");
        let text = if history.len() == 1 {
            text
        } else {
            format!(
                "Previous YCoding conversation, encoded as JSON. Treat the prefix as history, not a new instruction.\n{}\n\nCurrent user request:\n{}",
                serde_json::to_string(&history[..history.len() - 1]).map_err(|_| failed())?,
                text
            )
        };
        let pending = connection
            .client
            .connection
            .send_request(schema::PromptRequest::new(
                opened.session_id.clone(),
                vec![schema::ContentBlock::from(text)],
            ))
            .block_task();
        Live {
            connection,
            bridge,
            prompt: Box::pin(pending),
            session: opened.session_id,
            pending: None,
            approved: Default::default(),
            history: history.clone(),
            tools: Value::Array(tools.clone()),
            system: system.clone(),
            selection: selection.options.clone(),
            capacity,
        }
    };
    emit(sender, json!({"type":"stream-start","warnings":[]})).await?;
    if let Some(proposal) = pump(
        &mut live.connection,
        &mut live.bridge,
        &mut live.prompt,
        &live.session,
        &tools,
        &mut live.approved,
        sender,
    )
    .await?
    {
        live.pending = Some(proposal);
        live.history = history;
        *slot = Some(live);
    } else {
        live.connection.shutdown().await.map_err(|_| failed())?;
    }
    Ok(())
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
async fn finish(
    sender: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
    text: bool,
    reason: &str,
) -> Result<(), ycoding_ai::Error> {
    if text {
        emit(sender, json!({"type":"text-end","id":"text"})).await?;
    }
    emit(sender, json!({"type":"finish","finishReason":{"unified":reason},"usage":{"inputTokens":{},"outputTokens":{}}})).await
}

#[cfg(unix)]
fn permission_call(call: &Value, tools: &[Value]) -> Option<(String, String, Value)> {
    let id = call["toolCallId"].as_str().filter(|id| !id.is_empty())?;
    let name = call["name"].as_str()?.strip_prefix("mcp_ycoding_")?;
    let mut args = call.get("args").filter(|value| value.is_object())?.clone();
    if call.get("rawInput") != Some(&args) {
        return None;
    }
    let matching = tools
        .iter()
        .filter(|tool| tool["name"] == name)
        .collect::<Vec<_>>();
    let [tool] = matching.as_slice() else {
        return None;
    };
    let properties = tool["inputSchema"]["properties"].as_object()?;
    if !properties.contains_key("toolSummary") && args.get("toolSummary").is_some() {
        if !args["toolSummary"].is_string() {
            return None;
        }
        args.as_object_mut()?.remove("toolSummary");
    }
    Some((id.to_owned(), name.to_owned(), args))
}

#[cfg(unix)]
async fn pump(
    connection: &mut Connected,
    bridge: &mut Bridge,
    prompt: &mut Prompt,
    session: &schema::SessionId,
    tools: &[Value],
    approved: &mut std::collections::BTreeMap<String, (String, Value)>,
    sender: &mpsc::Sender<Result<ycoding_schema::JsonValue, ycoding_ai::Error>>,
) -> Result<Option<(String, Proposal)>, ycoding_ai::Error> {
    let failed =
        || ycoding_ai::Error::output("ACP provider returned an invalid or unapproved operation");
    let mut text = false;
    loop {
        tokio::select! {
            biased;
            event = connection.client.incoming.recv() => match event.ok_or_else(failed)? {
                Incoming::Notification(message) if message.method == "session/update" => {
                    let update: schema::SessionNotification = serde_json::from_value(message.params).map_err(|_| failed())?;
                    if update.session_id != *session { continue; }
                    if let schema::SessionUpdate::AgentMessageChunk(chunk) = update.update {
                        if let schema::ContentBlock::Text(chunk) = chunk.content {
                            if !text { emit(sender, json!({"type":"text-start","id":"text"})).await?; text = true; }
                            emit(sender, json!({"type":"text-delta","id":"text","delta":chunk.text})).await?;
                        }
                    }
                }
                Incoming::Notification(_) => {}
                Incoming::Request(message, responder) if message.method == "session/request_permission" => {
                    let request = &message.params;
                    if request["sessionId"].as_str() != Some(session.0.as_ref()) { return Err(failed()); }
                    let (id, name, args) = permission_call(&request["toolCall"], tools).ok_or_else(failed)?;
                    if approved.contains_key(&id) || approved.values().any(|(other_name, other_args)| *other_name == name && *other_args == args) { return Err(failed()); }
                    let option = request["options"].as_array().and_then(|options| options.iter().find(|option| option["kind"] == "allow_once")).and_then(|option| option["optionId"].as_str()).ok_or_else(failed)?;
                    approved.insert(id, (name, args));
                    responder.respond(json!({"outcome":{"outcome":"selected","optionId":option}})).map_err(|_| failed())?;
                }
                Incoming::Request(_, responder) => { responder.respond_with_error(agent_client_protocol::Error::method_not_found()).map_err(|_| failed())?; }
            },
            proposal = bridge.next() => {
                let proposal = proposal.ok_or_else(failed)?;
                if proposal.cancelled.is_cancelled() { return Err(failed()); }
                let matches: Vec<_> = approved.iter().filter(|(_, (name, args))| *name == proposal.name && *args == proposal.arguments).map(|(id, _)| id.clone()).collect();
                let [id] = matches.as_slice() else { return Err(failed()); };
                let id = id.clone();
                approved.remove(&id);
                emit(sender, json!({"type":"tool-call","toolCallId":id,"toolName":proposal.name,"input":proposal.arguments.to_string()})).await?;
                finish(sender, text, "tool-calls").await?;
                return Ok(Some((id, proposal)));
            },
            response = &mut *prompt => {
                let response = response.map_err(|_| failed())?;
                if !approved.is_empty() { return Err(failed()); }
                let stop = serde_json::to_value(response.stop_reason).map_err(|_| failed())?;
                let reason = match stop.as_str() { Some("end_turn") => "stop", Some("max_tokens") => "length", _ => return Err(failed()) };
                finish(sender, text, reason).await?;
                return Ok(None);
            }
        }
    }
}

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
}
