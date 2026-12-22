use crate::{
    Error,
    auth::{Auth, Credential},
    framing::Framing,
    json::{self, get, s},
    llm::{
        BlockEvent, DeltaEvent, Event, Finish, FinishReason, Part, Request, Role, ToolCall,
        ToolInputEvent, ToolResultValue, Usage,
    },
    route::{Endpoint, Protocol, Route, StreamParser, Transport},
};
use http::header::{HeaderMap, HeaderName, HeaderValue};
use std::{collections::BTreeMap, sync::Arc};
use ycoding_schema::{JsonValue, LosslessString, provider};

pub const PACKAGE: &str = "@ycoding-ai/ai/providers/antigravity";
pub const BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

#[derive(Clone)]
pub struct Identity {
    pub user_agent: String,
    pub google_api_client: String,
}

#[derive(Clone)]
pub struct Config {
    pub access_token: Credential,
    pub identity: Identity,
    pub defaults: crate::llm::Defaults,
}

pub fn route(config: Config) -> Route {
    Route {
        id: "antigravity-interactions".into(),
        provider: provider::Id("antigravity".into()),
        provider_metadata_key: Some("google".into()),
        protocol: Arc::new(Interactions {
            identity: config.identity,
        }),
        endpoint: Endpoint::new(BASE_URL, "/interactions:createPerUserQuota"),
        auth: Auth::bearer(config.access_token),
        transport: Transport::Http(Framing::Sse),
        headers: BTreeMap::new(),
        defaults: config.defaults,
    }
}

struct Interactions {
    identity: Identity,
}

impl Protocol for Interactions {
    fn id(&self) -> &'static str {
        "google-interactions"
    }

    fn request_headers(
        &self,
        _request: &Request,
        mut headers: HeaderMap,
    ) -> Result<HeaderMap, Error> {
        for name in ["x-goog-api-key", "x-goog-user-project", "dpop"] {
            headers.remove(name);
        }
        for (name, value) in [
            ("user-agent", self.identity.user_agent.as_str()),
            (
                "x-goog-api-client",
                self.identity.google_api_client.as_str(),
            ),
            ("accept", "text/event-stream"),
        ] {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| Error::invalid("Invalid Antigravity identity header"))?,
                HeaderValue::from_str(value)
                    .map_err(|_| Error::invalid("Invalid Antigravity identity header"))?,
            );
        }
        Ok(headers)
    }

    fn lower(&self, request: &Request) -> Result<JsonValue, Error> {
        lower(request)
    }

    fn parser(&self, _request: &Request) -> Box<dyn StreamParser> {
        Box::new(Parser::default())
    }

    fn dispatch<'a>(
        &'a self,
        executor: &'a crate::route::Executor,
        prepared: &'a mut crate::route::Prepared,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<cyper::Response, Error>> + Send + 'a>,
    > {
        Box::pin(async move {
            executor.execute(prepared).await.map_err(|mut error| {
                let status = error.status;
                let body = error
                    .http
                    .as_ref()
                    .and_then(|http| http.body.as_deref())
                    .unwrap_or("");
                if matches!(status, Some(402 | 403)) {
                    error.reason = crate::provider_error::Reason::Authentication;
                    error.authentication_kind = Some(if status == Some(403) {
                        crate::provider_error::AuthenticationKind::InsufficientPermissions
                    } else {
                        crate::provider_error::AuthenticationKind::Invalid
                    });
                    error.message = if body.contains("AI Ultra") {
                        "This Google account has no eligible AI plan. Reconnect an eligible account."
                    } else {
                        "The selected Antigravity plan account is not eligible for this request."
                    }
                    .into();
                    return error;
                }
                if status == Some(429) && (body.contains("today's") || body.contains("PerDay")) {
                    error.reason = crate::provider_error::Reason::QuotaExceeded;
                    error.message = "The selected Antigravity model reached its daily plan limit. Choose another plan model.".into();
                    return error;
                }
                error
            })
        })
    }

    fn terminal(&self, event: &JsonValue) -> bool {
        get(event, "event_type").and_then(json::text) == Some("interaction.completed")
    }
}

fn lower(request: &Request) -> Result<JsonValue, Error> {
    let system = request
        .system
        .iter()
        .map(|part| part.text.clone())
        .collect::<Vec<_>>();
    let mut input = Vec::new();
    for message in &request.messages {
        if message.role == Role::System {
            let mut wrapped = "<system-update>\n".encode_utf16().collect::<Vec<_>>();
            for (index, part) in message.content.iter().enumerate() {
                let Part::Text(text) = part else {
                    return Err(Error::invalid("Antigravity system messages require text"));
                };
                if index > 0 {
                    wrapped.push(10);
                }
                for unit in text.text.code_units() {
                    match unit {
                        38 => wrapped.extend("&amp;".encode_utf16()),
                        60 => wrapped.extend("&lt;".encode_utf16()),
                        62 => wrapped.extend("&gt;".encode_utf16()),
                        _ => wrapped.push(unit),
                    }
                }
            }
            wrapped.extend("\n</system-update>".encode_utf16());
            input.push(json::object([
                ("type", s("user_input")),
                (
                    "content",
                    JsonValue::Array(vec![json::object([
                        ("type", s("text")),
                        ("text", s(LosslessString::from_utf16(wrapped))),
                    ])]),
                ),
            ]));
            continue;
        }
        let mut signed = false;
        for part in &message.content {
            match (message.role, part) {
                (Role::User, Part::Text(text)) => input.push(json::object([
                    ("type", s("user_input")),
                    (
                        "content",
                        JsonValue::Array(vec![json::object([
                            ("type", s("text")),
                            ("text", s(text.text.clone())),
                        ])]),
                    ),
                ])),
                (Role::Assistant, Part::Text(text)) => input.push(json::object([
                    ("type", s("model_output")),
                    (
                        "content",
                        JsonValue::Array(vec![json::object([
                            ("type", s("text")),
                            ("text", s(text.text.clone())),
                        ])]),
                    ),
                ])),
                (Role::Assistant, Part::Reasoning(reasoning)) => {
                    let mut thought = json::object([
                        ("type", s("thought")),
                        (
                            "summary",
                            JsonValue::Array(vec![json::object([
                                ("type", s("text")),
                                ("text", s(reasoning.text.clone())),
                            ])]),
                        ),
                    ]);
                    if let Some(signature) = signature(reasoning.provider_metadata.as_ref()) {
                        signed = true;
                        json::set(&mut thought, "signature", s(signature.clone()));
                    }
                    input.push(thought);
                }
                (Role::Assistant, Part::ToolCall(call)) => {
                    if !signed {
                        input.push(json::object([
                            ("type", s("thought")),
                            ("signature", s("skip_thought_signature_validator")),
                        ]));
                        signed = true;
                    }
                    input.push(json::object([
                        ("type", s("function_call")),
                        ("id", s(call.id.clone())),
                        ("name", s(call.name.clone())),
                        ("arguments", call.input.clone()),
                    ]));
                }
                (Role::Tool, Part::ToolResult(result)) => input.push(json::object([
                    ("type", s("function_result")),
                    ("call_id", s(result.id.clone())),
                    ("name", s(result.name.clone())),
                    ("result", s(result.result.to_text())),
                    (
                        "is_error",
                        JsonValue::Bool(matches!(result.result, ToolResultValue::Error(_))),
                    ),
                ])),
                (Role::User, Part::Media(media)) => input.push(json::object([
                    ("type", s("user_input")),
                    (
                        "content",
                        JsonValue::Array(vec![json::object([
                            ("type", s("image")),
                            ("mime_type", s(media.mime.clone())),
                            (
                                "data",
                                s(match &media.data {
                                    crate::llm::MediaData::Encoded(data) => data.clone(),
                                    crate::llm::MediaData::Bytes(bytes) => {
                                        crate::media::encode(bytes).into()
                                    }
                                }),
                            ),
                        ])]),
                    ),
                ])),
                _ => return Err(Error::invalid("Unsupported Antigravity message content")),
            }
        }
    }
    let mut body = json::object([
        ("model", s(request.model.id.clone())),
        ("store", JsonValue::Bool(false)),
        ("stream", JsonValue::Bool(true)),
        ("input", JsonValue::Array(input)),
    ]);
    if !system.is_empty() {
        json::set(&mut body, "system_instruction", s(join(system.iter())));
    }
    if !request.tools.is_empty() {
        json::set(
            &mut body,
            "tools",
            JsonValue::Array(
                request
                    .tools
                    .iter()
                    .map(|tool| {
                        json::object([
                            ("type", s("function")),
                            ("name", s(tool.name.clone())),
                            ("description", s(tool.description.clone())),
                            ("parameters", tool.input_schema.clone()),
                        ])
                    })
                    .collect(),
            ),
        );
    }
    let mut generation = JsonValue::Object(Default::default());
    if let Some(max) = request
        .generation
        .max_tokens
        .or(request.model.route.defaults.output_limit)
    {
        json::set(&mut generation, "max_output_tokens", JsonValue::Number(max));
    }
    if let Some(variant) = request
        .provider_options
        .as_ref()
        .and_then(|value| get(value, "antigravity"))
        .or_else(|| {
            request
                .model
                .defaults
                .provider_options
                .as_ref()
                .and_then(|value| get(value, "antigravity"))
        })
        .and_then(|value| get(value, "thinkingLevel"))
        .and_then(json::string)
    {
        json::set(&mut generation, "thinking_level", s(variant.clone()));
        json::set(&mut generation, "thinking_summaries", s("auto"));
    }
    if !request.tools.is_empty() {
        let choice = match &request.tool_choice {
            Some(crate::llm::ToolChoice::None) => "none",
            Some(crate::llm::ToolChoice::Required | crate::llm::ToolChoice::Tool(_)) => "any",
            _ => "auto",
        };
        json::set(&mut generation, "tool_choice", s(choice));
    }
    if matches!(generation, JsonValue::Object(ref fields) if !fields.is_empty()) {
        json::set(&mut body, "generation_config", generation);
    }
    Ok(body)
}

fn join<'a>(parts: impl Iterator<Item = &'a LosslessString>) -> LosslessString {
    let mut output = LosslessString::default();
    for (index, part) in parts.enumerate() {
        if index > 0 {
            json::concat(&mut output, &"\n\n".into());
        }
        json::concat(&mut output, part);
    }
    output
}

fn signature(metadata: Option<&JsonValue>) -> Option<&LosslessString> {
    metadata
        .and_then(|value| get(value, "google"))
        .and_then(|value| get(value, "thoughtSignature"))
        .and_then(json::string)
}

#[derive(Default)]
struct Parser {
    blocks: BTreeMap<i64, Block>,
    pending_events: Vec<Event>,
    usage: Option<Usage>,
    started: bool,
    ended: bool,
}

enum Block {
    Text(LosslessString),
    Reasoning(LosslessString, Option<LosslessString>),
    Tool(LosslessString, LosslessString, String),
}

impl StreamParser for Parser {
    fn push(&mut self, event: &JsonValue) -> Result<Vec<Event>, Error> {
        if self.ended {
            return Err(Error::output("Antigravity emitted data after completion"));
        }
        let kind = get(event, "event_type")
            .and_then(json::text)
            .ok_or_else(|| Error::output("Antigravity stream event requires event_type"))?;
        let mut output = Vec::new();
        if !self.started {
            self.started = true;
            output.push(Event::StepStart { index: 0.0 });
        }
        if let Some(reported) =
            get(event, "interaction").and_then(|interaction| get(interaction, "usage"))
        {
            self.usage = Some(usage(reported));
        }
        match kind {
            "step.start" => self.start(event, &mut output)?,
            "step.delta" => self.delta(event, &mut output)?,
            "step.stop" => self.stop(event, &mut output)?,
            "interaction.completed" => {
                let interaction = get(event, "interaction")
                    .ok_or_else(|| Error::output("Antigravity completion requires interaction"))?;
                let status = get(interaction, "status")
                    .and_then(json::text)
                    .ok_or_else(|| Error::output("Antigravity completion requires status"))?;
                let reason = match status {
                    "completed" | "requires_action" if !self.blocks.is_empty() => {
                        FinishReason::Incomplete
                    }
                    "completed" => FinishReason::Stop,
                    "requires_action" => FinishReason::ToolCalls,
                    "incomplete" => FinishReason::Length,
                    _ => {
                        return Err(Error::output(format!(
                            "Antigravity interaction failed with status {status}"
                        )));
                    }
                };
                let usage = get(interaction, "usage")
                    .map(usage)
                    .or_else(|| self.usage.clone());
                self.usage = usage.clone();
                output.extend(self.pending_events.drain(..).filter(|event| {
                    reason == FinishReason::ToolCalls
                        || (reason == FinishReason::Length
                            && matches!(event, Event::ToolInputError { .. }))
                }));
                let finish = Finish {
                    reason,
                    usage,
                    provider_metadata: None,
                };
                output.push(Event::StepFinish {
                    index: 0.0,
                    finish: finish.clone(),
                });
                output.push(Event::Finish(finish));
                self.ended = true;
            }
            "error" => {
                self.ended = true;
                return Err(crate::provider_error::classify_json_error(
                    event,
                    "Antigravity stream failed",
                ));
            }
            _ => {}
        }
        Ok(output)
    }

    fn finish(&mut self) -> Result<Vec<Event>, Error> {
        if self.ended {
            Ok(Vec::new())
        } else {
            Err(Error::missing_terminal())
        }
    }

    fn reported_usage(&self) -> Option<Usage> {
        self.usage.clone()
    }
}

impl Parser {
    fn index(event: &JsonValue) -> Result<i64, Error> {
        get(event, "index")
            .and_then(json::number)
            .filter(|value| value.is_finite() && value.fract() == 0.0)
            .map(|value| value as i64)
            .ok_or_else(|| Error::output("Antigravity step event requires index"))
    }
    fn start(&mut self, event: &JsonValue, output: &mut Vec<Event>) -> Result<(), Error> {
        let index = Self::index(event)?;
        let step = get(event, "step")
            .ok_or_else(|| Error::output("Antigravity step.start requires step"))?;
        let kind = get(step, "type")
            .and_then(json::text)
            .ok_or_else(|| Error::output("Antigravity step requires type"))?;
        let id: LosslessString = format!("step-{}", index).into();
        match kind {
            "model_output" => {
                self.blocks.insert(index, Block::Text("".into()));
                output.push(Event::TextStart(BlockEvent {
                    id,
                    provider_metadata: None,
                }));
            }
            "thought" => {
                let signature = get(step, "signature").and_then(json::string).cloned();
                self.blocks
                    .insert(index, Block::Reasoning("".into(), signature.clone()));
                output.push(Event::ReasoningStart(BlockEvent {
                    id,
                    provider_metadata: signature.map(|value| {
                        json::object([("google", json::object([("thoughtSignature", s(value))]))])
                    }),
                }));
            }
            "function_call" => {
                let call = get(step, "id")
                    .and_then(json::string)
                    .cloned()
                    .ok_or_else(|| Error::output("Antigravity function call requires id"))?;
                let name = get(step, "name")
                    .and_then(json::string)
                    .cloned()
                    .ok_or_else(|| Error::output("Antigravity function call requires name"))?;
                self.blocks.insert(
                    index,
                    Block::Tool(call.clone(), name.clone(), String::new()),
                );
                output.push(Event::ToolInputStart(ToolInputEvent {
                    id: call,
                    name,
                    provider_metadata: None,
                    provider_executed: None,
                }));
            }
            _ => {}
        }
        Ok(())
    }
    fn delta(&mut self, event: &JsonValue, output: &mut Vec<Event>) -> Result<(), Error> {
        let index = Self::index(event)?;
        let Some(block) = self.blocks.get_mut(&index) else {
            return Ok(());
        };
        let delta = get(event, "delta")
            .ok_or_else(|| Error::output("Antigravity step.delta requires delta"))?;
        match block {
            Block::Text(text) => {
                if let Some(value) = get(delta, "text").and_then(json::string) {
                    json::concat(text, value);
                    output.push(Event::TextDelta(DeltaEvent {
                        id: format!("step-{}", index).into(),
                        text: value.clone(),
                        provider_metadata: None,
                    }));
                }
            }
            Block::Reasoning(text, signature) => {
                if let Some(value) = get(delta, "content")
                    .and_then(|value| get(value, "text"))
                    .and_then(json::string)
                {
                    json::concat(text, value);
                    output.push(Event::ReasoningDelta(DeltaEvent {
                        id: format!("step-{}", index).into(),
                        text: value.clone(),
                        provider_metadata: None,
                    }));
                }
                if let Some(value) = get(delta, "signature").and_then(json::string) {
                    match signature {
                        Some(signature) => json::concat(signature, value),
                        None => *signature = Some(value.clone()),
                    }
                }
            }
            Block::Tool(id, name, raw) => {
                if let Some(value) = get(delta, "arguments").and_then(json::text) {
                    raw.push_str(value);
                    output.push(Event::ToolInputDelta {
                        id: id.clone(),
                        name: name.clone(),
                        text: value.into(),
                    });
                }
            }
        }
        Ok(())
    }
    fn stop(&mut self, event: &JsonValue, output: &mut Vec<Event>) -> Result<(), Error> {
        let index = Self::index(event)?;
        let Some(block) = self.blocks.remove(&index) else {
            return Ok(());
        };
        let id: LosslessString = format!("step-{}", index).into();
        match block {
            Block::Text(_) => output.push(Event::TextEnd(BlockEvent {
                id,
                provider_metadata: None,
            })),
            Block::Reasoning(_, signature) => output.push(Event::ReasoningEnd(BlockEvent {
                id,
                provider_metadata: signature.map(|value| {
                    json::object([("google", json::object([("thoughtSignature", s(value))]))])
                }),
            })),
            Block::Tool(id, name, raw) => {
                let raw_lossless: LosslessString = raw.into();
                match json::parse_tool_input(&raw_lossless) {
                    Ok(input) => self.pending_events.push(Event::ToolCall(ToolCall {
                        id,
                        name,
                        input,
                        provider_executed: None,
                        provider_metadata: None,
                    })),
                    Err(_) => self.pending_events.push(Event::ToolInputError {
                        id,
                        name,
                        raw: raw_lossless,
                    }),
                }
            }
        }
        Ok(())
    }
}

fn usage(value: &JsonValue) -> Usage {
    let count = |name| get(value, name).and_then(json::number);
    let cached = count("total_cached_tokens");
    let input = count("total_input_tokens");
    let output = count("total_output_tokens");
    let reasoning = count("total_thought_tokens");
    let normalized = crate::route::normalize_input_usage(
        input,
        None,
        cached,
        None,
        crate::route::InputUsageSemantics::Inclusive,
    );
    Usage {
        output_tokens: output
            .zip(reasoning)
            .map(|(output, reasoning)| output + reasoning)
            .or(output),
        reasoning_tokens: reasoning,
        total_tokens: count("total_tokens"),
        ..normalized
    }
}
