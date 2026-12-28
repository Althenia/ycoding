use crate::{
    Error,
    cache::{Capabilities, Hint, ThinkingMode, anthropic_capabilities},
    json::{self, get, s},
    llm::{
        BlockEvent, DeltaEvent, Event, Finish, FinishReason, Media, MediaData, Message, Part,
        Request, Role, ToolCall, ToolChoice, ToolInputEvent, ToolResult, ToolResultValue, Usage,
    },
    provider_error::{Failure, classify},
    route::{
        Executor, InputUsageSemantics, Prepared, Protocol, StreamParser, normalize_input_usage,
    },
};
use std::{collections::BTreeMap, future::Future, pin::Pin};
use ycoding_schema::{JsonValue, LosslessString, llm::ToolContent, parse_json};

pub use crate::tool_schema::anthropic as tool_input_schema;

pub const MAX_WAIT_SECONDS: u64 = 600;

pub fn async_shell(request: &Request) -> bool {
    let route = &request.model.route;
    request.caller.is_some()
        && route.id == "anthropic-messages"
        && route.provider.0.as_str() == Some("anthropic")
        && request.model.provider == route.provider
        && matches!(route.transport, crate::route::Transport::Http(_))
        && route.endpoint.base_url.trim_end_matches('/') == "https://api.anthropic.com/v1"
        && route.endpoint.path == "/messages"
        && route.endpoint.dynamic_path.is_none()
        && matches!(&route.auth, crate::auth::Auth::Header { name, bearer: false, .. } if name == "x-api-key")
        && matches!(
            request.model.id.as_str(),
            Some(
                "claude-opus-4-8"
                    | "claude-opus-5"
                    | "claude-opus-5-5"
                    | "claude-haiku-5-5"
                    | "claude-sonnet-5"
                    | "claude-sonnet-5-5"
                    | "claude-fable-5"
                    | "claude-fable-5-1"
                    | "claude-fable-5-2"
                    | "claude-mythos-5"
                    | "claude-mythos-5-1"
                    | "claude-mythos-5-2"
            )
        )
        && !request
            .tools
            .iter()
            .any(|tool| tool.name.as_str() == Some("wait"))
        && request.tools.iter().any(|tool| {
            tool.name.as_str() == Some("shell")
                && tool.native.is_none()
                && get(&tool.input_schema, "properties")
                    .and_then(|properties| get(properties, "background"))
                    .is_some()
        })
}

pub struct AnthropicMessages;
impl AnthropicMessages {
    pub fn parser(request: &Request) -> Parser {
        let thinking = request
            .provider_options
            .as_ref()
            .and_then(|options| get(options, "anthropic"))
            .and_then(|options| get(options, "thinking"));
        let capabilities = anthropic_capabilities(&request.model.id);
        let unreported =
            if thinking.is_some_and(|thinking| matches!(thinking, JsonValue::Object(_))) {
                thinking
                    .and_then(|thinking| get(thinking, "type"))
                    .and_then(json::text)
                    .is_some_and(|mode| matches!(mode, "adaptive" | "enabled"))
            } else {
                matches!(
                    capabilities.adaptive_thinking,
                    ThinkingMode::Default | ThinkingMode::Required
                )
            };
        Parser {
            tools: BTreeMap::new(),
            pending_calls: Vec::new(),
            signatures: BTreeMap::new(),
            usage: None,
            unreported,
            started: false,
            text: Vec::new(),
            reasoning: Vec::new(),
            stop: None,
            input_transformations: None,
            terminal: false,
        }
    }
}
impl Protocol for AnthropicMessages {
    fn response_formats(&self) -> &'static [&'static str] {
        &["json"]
    }
    fn dispatch<'a>(
        &'a self,
        executor: &'a Executor,
        prepared: &'a mut Prepared,
    ) -> Pin<Box<dyn Future<Output = Result<cyper::Response, Error>> + Send + 'a>> {
        Box::pin(async move {
            let result = executor.execute(prepared).await;
            match &result {
                Err(error)
                    if crate::claude_code::binding_eligible(prepared)
                        && crate::claude_code::binding_rejected(error) =>
                {
                    crate::claude_code::enable_binding(prepared)?;
                    executor.execute(prepared).await
                }
                _ => result,
            }
        })
    }
    fn request_headers(
        &self,
        request: &Request,
        mut headers: http::HeaderMap,
    ) -> Result<http::HeaderMap, Error> {
        if crate::effort::mechanism(request) == Some(crate::effort::Provider::Anthropic)
            && !crate::effort::openrouter_endpoint(&request.model.route.endpoint.base_url)
        {
            let mut values = headers
                .get("anthropic-beta")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>();
            if !values.contains(&crate::effort::ANTHROPIC_BETA) {
                values.push(crate::effort::ANTHROPIC_BETA);
            }
            let value = http::HeaderValue::from_str(&values.join(","))
                .map_err(|_| Error::invalid("Invalid Anthropic beta header"))?;
            headers.insert("anthropic-beta", value);
        }
        Ok(headers)
    }
    fn id(&self) -> &'static str {
        "anthropic-messages"
    }
    fn lower(&self, request: &Request) -> Result<JsonValue, Error> {
        lower(request)
    }
    fn parser(&self, request: &Request) -> Box<dyn StreamParser> {
        Box::new(Self::parser(request))
    }
    fn terminal(&self, event: &JsonValue) -> bool {
        get(event, "type").and_then(json::text) == Some("message_stop")
    }
}

struct Breakpoints {
    remaining: usize,
    dropped: usize,
    seen_five_minute: bool,
}
impl Breakpoints {
    fn attach(&mut self, mut block: JsonValue, hint: Option<&Hint>) -> JsonValue {
        if let Some(hint) = hint {
            if self.remaining == 0 {
                self.dropped += 1;
                return block;
            }
            self.remaining -= 1;
            let mut control = json::object([("type", s("ephemeral"))]);
            if hint.one_hour() && !self.seen_five_minute {
                json::set(&mut control, "ttl", s("1h"));
            } else {
                self.seen_five_minute = true;
            }
            json::set(&mut block, "cache_control", control);
        }
        block
    }
}
fn text_block(text: LosslessString) -> JsonValue {
    json::object([("type", s("text")), ("text", s(text))])
}
fn append_user(
    messages: &mut Vec<JsonValue>,
    last_user_volatile: &mut bool,
    content: Vec<JsonValue>,
    volatile: bool,
) {
    if !volatile
        && !*last_user_volatile
        && let Some(previous) = messages.last_mut()
        && get(previous, "role").and_then(json::text) == Some("user")
    {
        let mut blocks = get(previous, "content")
            .and_then(json::array)
            .unwrap_or(&[])
            .to_vec();
        blocks.extend(content);
        json::set(previous, "content", JsonValue::Array(blocks));
        return;
    }
    *last_user_volatile = volatile;
    messages.push(json::object([
        ("role", s("user")),
        ("content", JsonValue::Array(content)),
    ]));
}
// A content-bearing system group must follow a user turn and precede an
// assistant turn or end the array; empty effort-only directives are judged
// with the group they touch. An update followed by user input before any
// assistant turn moves after that input so it keeps system authority; an
// update that cannot follow a user turn stays in place for wrapping, which
// keeps already-sent wrapped history byte-identical.
pub(crate) fn place_system_update_indices(messages: &[Message]) -> Vec<(usize, bool)> {
    let directive = |message: &&Message| message.role == Role::System && message.content.is_empty();
    let mut placed = Vec::with_capacity(messages.len());
    let mut held = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role != Role::System || message.content.is_empty() {
            if message.role == Role::Assistant {
                placed.append(&mut held);
            }
            placed.push((index, false));
            continue;
        }
        let follows = messages[..index]
            .iter()
            .rev()
            .find(|message| !directive(message))
            .is_some_and(|message| matches!(message.role, Role::User | Role::Tool | Role::System));
        let precedes = messages[index + 1..]
            .iter()
            .find(|message| message.role != Role::System)
            .is_none_or(|message| message.role == Role::Assistant);
        if follows && !precedes {
            held.push((index, true));
            continue;
        }
        if follows {
            placed.append(&mut held);
        }
        placed.push((index, follows));
    }
    placed.append(&mut held);
    placed
}
pub(crate) fn place_system_updates(messages: &[Message]) -> Vec<(&Message, bool)> {
    place_system_update_indices(messages)
        .into_iter()
        .map(|(index, native)| (&messages[index], native))
        .collect()
}
pub(crate) fn wrap_system<'a>(texts: impl Iterator<Item = &'a LosslessString>) -> LosslessString {
    let mut units = Vec::new();
    for (i, text) in texts.enumerate() {
        if i > 0 {
            units.push(10);
        }
        for unit in text.code_units() {
            match unit {
                38 => units.extend("&amp;".encode_utf16()),
                60 => units.extend("&lt;".encode_utf16()),
                62 => units.extend("&gt;".encode_utf16()),
                _ => units.push(unit),
            }
        }
    }
    LosslessString::from_utf16(
        "<system-update>\n"
            .encode_utf16()
            .chain(units)
            .chain("\n</system-update>".encode_utf16())
            .collect(),
    )
}
// Pair repair drops messages after lowering. A system update stranded before
// user input moves after it; one left without a preceding user turn and with
// no user input after it is wrapped as user text.
pub(crate) fn place_repaired_system(messages: Vec<JsonValue>) -> Vec<JsonValue> {
    let role = |message: &JsonValue| get(message, "role").and_then(json::text).map(str::to_owned);
    let content = |message: &JsonValue| {
        get(message, "content")
            .and_then(json::array)
            .unwrap_or(&[])
            .to_vec()
    };
    let roles = messages.iter().map(role).collect::<Vec<_>>();
    let mut placed: Vec<JsonValue> = Vec::with_capacity(messages.len());
    let mut held = Vec::new();
    for (index, message) in messages.into_iter().enumerate() {
        let blocks = content(&message);
        if roles[index].as_deref() != Some("system") || blocks.is_empty() {
            if roles[index].as_deref() == Some("assistant") {
                placed.append(&mut held);
            }
            placed.push(message);
            continue;
        }
        let next = roles[index + 1..]
            .iter()
            .find(|role| role.as_deref() != Some("system"));
        if next.is_some_and(|role| role.as_deref() == Some("user")) {
            held.push(message);
            continue;
        }
        let follows = placed
            .iter()
            .rev()
            .find(|message| {
                role(message).as_deref() != Some("system") || !content(message).is_empty()
            })
            .is_some_and(|message| matches!(role(message).as_deref(), Some("user" | "system")));
        if follows {
            placed.append(&mut held);
            placed.push(message);
            continue;
        }
        let texts = blocks
            .iter()
            .filter_map(|block| get(block, "text").and_then(json::string))
            .cloned()
            .collect::<Vec<_>>();
        let mut block = text_block(wrap_system(texts.iter()));
        if let Some(control) = blocks
            .iter()
            .rev()
            .find_map(|block| get(block, "cache_control"))
        {
            json::set(&mut block, "cache_control", control.clone());
        }
        placed.push(json::object([
            ("role", s("user")),
            ("content", JsonValue::Array(vec![block])),
        ]));
    }
    placed.append(&mut held);
    placed
}
fn server_type(name: &LosslessString) -> Option<&'static str> {
    match name.as_str() {
        Some("web_search") => Some("web_search_tool_result"),
        Some("code_execution") => Some("code_execution_tool_result"),
        Some("web_fetch") => Some("web_fetch_tool_result"),
        _ => None,
    }
}
fn historical_tool(
    label: &str,
    id: &LosslessString,
    name: &LosslessString,
    data: &JsonValue,
) -> JsonValue {
    let evidence = json::object([
        ("id", s(id.clone())),
        ("name", s(name.clone())),
        ("data", data.clone()),
    ]);
    text_block(format!("{label}: {}", ycoding_schema::stringify_json(&evidence)).into())
}

fn options(request: &Request) -> Option<&JsonValue> {
    request
        .provider_options
        .as_ref()
        .and_then(|options| get(options, "anthropic"))
}
pub(crate) const DEFAULT_OUTPUT_TOKENS: f64 = 4096.0;

fn budget_tokens(raw: &JsonValue) -> Option<f64> {
    get(raw, "budgetTokens")
        .and_then(json::number)
        .or_else(|| get(raw, "budget_tokens").and_then(json::number))
}

/// The budget of enabled thinking; the output limit has to exceed it. A body field wins over an
/// option, as it does on the wire.
pub(crate) fn thinking_budget(
    options: Option<&JsonValue>,
    body: Option<&JsonValue>,
) -> Option<f64> {
    body.and_then(|body| get(body, "thinking"))
        .or_else(|| {
            options
                .and_then(|options| get(options, "anthropic"))
                .and_then(|options| get(options, "thinking"))
        })
        .filter(|thinking| get(thinking, "type").and_then(json::text) == Some("enabled"))
        .and_then(budget_tokens)
}

fn thinking(request: &Request, capabilities: &Capabilities) -> Result<Option<JsonValue>, Error> {
    let raw = options(request).and_then(|options| get(options, "thinking"));
    let Some(raw) = raw.filter(|value| matches!(value, JsonValue::Object(_))) else {
        return Ok(matches!(
            capabilities.adaptive_thinking,
            ThinkingMode::Default | ThinkingMode::Required
        )
        .then(|| json::object([("type", s("adaptive"))])));
    };
    match get(raw, "type").and_then(json::text) {
        Some("adaptive") => {
            let mut value = json::object([("type", s("adaptive"))]);
            if let Some(display) = get(raw, "display")
                .and_then(json::text)
                .filter(|value| matches!(*value, "summarized" | "omitted"))
            {
                json::set(&mut value, "display", s(display));
            }
            Ok(Some(value))
        }
        Some("between_tools") => Ok(Some(json::object([("type", s("between_tools"))]))),
        Some("disabled") => {
            if capabilities.adaptive_thinking == ThinkingMode::Required {
                return Err(Error::invalid(format!(
                    "Anthropic model {} requires adaptive thinking",
                    request.model.id.as_str().unwrap_or("")
                )));
            }
            if capabilities.family == "sonnet"
                && capabilities.generation == Some(5)
                && capabilities.minor == Some(5)
            {
                return Ok(Some(json::object([("type", s("between_tools"))])));
            }
            if let Some(maximum) = capabilities.disable_thinking_max_effort
                && let Some(effort) = options(request)
                    .and_then(|options| get(options, "effort"))
                    .and_then(json::text)
                && capabilities
                    .effort
                    .iter()
                    .position(|value| *value == effort)
                    > capabilities
                        .effort
                        .iter()
                        .position(|value| *value == maximum)
            {
                return Err(Error::invalid(format!(
                    "Anthropic model {} cannot disable thinking at effort {effort}",
                    request.model.id.as_str().unwrap_or("")
                )));
            }
            Ok(Some(json::object([("type", s("disabled"))])))
        }
        Some("enabled") => {
            if !capabilities.manual_thinking
                && capabilities.adaptive_thinking != ThinkingMode::Unsupported
            {
                return Err(Error::invalid(format!(
                    "Anthropic model {} requires adaptive thinking",
                    request.model.id.as_str().unwrap_or("")
                )));
            }
            let budget = budget_tokens(raw).ok_or_else(|| {
                Error::invalid("Anthropic thinking provider option requires budgetTokens")
            })?;
            Ok(Some(json::object([
                ("type", s("enabled")),
                ("budget_tokens", JsonValue::Number(budget)),
            ])))
        }
        _ => Ok(None),
    }
}
pub fn lower(request: &Request) -> Result<JsonValue, Error> {
    let capabilities = anthropic_capabilities(&request.model.id);
    let async_shell = async_shell(request);
    let mut breakpoints = Breakpoints {
        remaining: 4,
        dropped: 0,
        seen_five_minute: false,
    };
    let tools = if request.tools.is_empty() {
        None
    } else {
        let mut definitions = request
            .tools
            .iter()
            .map(|tool| {
                if !matches!(&tool.input_schema, JsonValue::Object(_)) {
                    return Err(Error::invalid("Tool inputSchema must be a JSON object"));
                }
                let schema = tool_input_schema(&crate::tool_schema::model_compatibility(
                    &tool.input_schema,
                    request.model.tool_schema,
                ));
                Ok(breakpoints.attach(
                    json::object([
                        ("name", s(tool.name.clone())),
                        ("description", s(tool.description.clone())),
                        ("input_schema", schema),
                    ]),
                    tool.cache.as_ref(),
                ))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        if async_shell {
            definitions.push(json::object([
                ("type", s("wait_20261101")),
                ("name", s("wait")),
                (
                    "max_wait_seconds",
                    JsonValue::Number(MAX_WAIT_SECONDS as f64),
                ),
            ]));
        }
        Some(JsonValue::Array(definitions))
    };
    let system = if request.system.is_empty() {
        None
    } else {
        Some(JsonValue::Array(
            request
                .system
                .iter()
                .map(|part| breakpoints.attach(text_block(part.text.clone()), part.cache.as_ref()))
                .collect(),
        ))
    };
    let mut messages = Vec::new();
    let mut pending = Vec::new();
    let mut last_user_volatile = false;
    let placed = if capabilities.mid_conversation_system {
        place_system_updates(&request.messages)
    } else {
        request
            .messages
            .iter()
            .map(|message| (message, false))
            .collect()
    };
    for (message, native) in placed {
        if let Some(effort) = crate::effort::update(message, crate::effort::Provider::Anthropic) {
            let valid = ["low", "medium", "high", "xhigh", "max"].contains(&effort)
                || crate::effort::openrouter_endpoint(&request.model.route.endpoint.base_url)
                    && ["none", "minimal"].contains(&effort);
            if crate::effort::mechanism(request) != Some(crate::effort::Provider::Anthropic)
                || message.role != Role::System
                || !message.content.is_empty()
                || !valid
            {
                return Err(Error::invalid(
                    "Anthropic effort update requires a supported Messages endpoint, model and thinking mode",
                ));
            }
            last_user_volatile = false;
            messages.push(json::object([
                ("role", s("system")),
                ("content", JsonValue::Array(vec![])),
                ("output_config", json::object([("effort", s(effort))])),
            ]));
            continue;
        }
        if message.role == Role::System {
            if !pending.is_empty() {
                return Err(Error::invalid(
                    "Anthropic Messages system updates cannot split a local tool call from its tool result",
                ));
            }
            let parts = message
                .content
                .iter()
                .map(|part| {
                    if let Part::Text(part) = part {
                        Ok(part)
                    } else {
                        Err(Error::invalid(
                            "Anthropic Messages system messages only support text content for now",
                        ))
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            if native {
                last_user_volatile = false;
                messages.push(json::object([
                    ("role", s("system")),
                    (
                        "content",
                        JsonValue::Array(
                            parts
                                .into_iter()
                                .map(|part| {
                                    breakpoints
                                        .attach(text_block(part.text.clone()), part.cache.as_ref())
                                })
                                .collect(),
                        ),
                    ),
                ]));
            } else {
                let text = wrap_system(parts.iter().map(|part| &part.text));
                append_user(
                    &mut messages,
                    &mut last_user_volatile,
                    vec![breakpoints.attach(
                        text_block(text),
                        parts.iter().rev().find_map(|part| part.cache.as_ref()),
                    )],
                    message.volatile,
                );
            }
            continue;
        }
        let mut content = Vec::new();
        let mut historical_tools = BTreeMap::new();
        for part in &message.content {
            let block = match (message.role, part) {
                (Role::User | Role::Assistant, Part::Text(part)) => {
                    breakpoints.attach(text_block(part.text.clone()), part.cache.as_ref())
                }
                (Role::User, Part::Media(part)) => media(part),
                (Role::Assistant, Part::Reasoning(part)) => {
                    let metadata = part
                        .provider_metadata
                        .as_ref()
                        .and_then(|metadata| get(metadata, "anthropic"));
                    if let Some(data) = metadata
                        .and_then(|metadata| get(metadata, "redactedData"))
                        .and_then(json::string)
                    {
                        json::object([("type", s("redacted_thinking")), ("data", s(data.clone()))])
                    } else {
                        let mut block = json::object([
                            ("type", s("thinking")),
                            ("thinking", s(part.text.clone())),
                        ]);
                        if let Some(signature) = part.encrypted.as_ref().or_else(|| {
                            metadata
                                .and_then(|metadata| get(metadata, "signature"))
                                .and_then(json::string)
                        }) {
                            json::set(&mut block, "signature", s(signature.clone()));
                        }
                        block
                    }
                }
                (Role::Assistant, Part::ToolCall(call))
                    if call.provider_executed == Some(true)
                        && server_type(&call.name).is_none() =>
                {
                    if call
                        .provider_metadata
                        .as_ref()
                        .and_then(|value| get(value, "anthropic"))
                        .is_some()
                    {
                        return Err(Error::invalid(
                            "Unsupported Anthropic Messages server tool call in history",
                        ));
                    }
                    historical_tools.insert(&call.id, &call.name);
                    historical_tool(
                        "Historical tool call reported by another provider",
                        &call.id,
                        &call.name,
                        &call.input,
                    )
                }
                (Role::Assistant, Part::ToolCall(call)) => {
                    if call.provider_executed != Some(true) && !pending.contains(&call.id) {
                        pending.push(call.id.clone());
                    }
                    json::object([
                        (
                            "type",
                            s(if call.provider_executed == Some(true) {
                                "server_tool_use"
                            } else {
                                "tool_use"
                            }),
                        ),
                        ("id", s(call.id.clone())),
                        ("name", s(call.name.clone())),
                        ("input", call.input.clone()),
                    ])
                }
                (Role::Assistant, Part::ToolResult(result))
                    if result.provider_executed == Some(true) =>
                {
                    if historical_tools.get(&result.id) == Some(&&result.name)
                        && result
                            .provider_metadata
                            .as_ref()
                            .and_then(|value| get(value, "anthropic"))
                            .is_none()
                    {
                        let label = if matches!(result.result, ToolResultValue::Error(_)) {
                            "Historical tool failure reported by another provider"
                        } else {
                            "Historical tool result reported by another provider"
                        };
                        content.push(historical_tool(
                            label,
                            &result.id,
                            &result.name,
                            &result.result.to_json(),
                        ));
                        continue;
                    }
                    let kind=server_type(&result.name).ok_or_else(||Error::invalid(format!("Anthropic Messages does not know how to round-trip server tool result for {}",result.name.as_str().unwrap_or(""))))?;
                    json::object([
                        ("type", s(kind)),
                        ("tool_use_id", s(result.id.clone())),
                        ("content", result.result.to_json()),
                    ])
                }
                (Role::Tool, Part::ToolResult(result)) => {
                    pending.retain(|id| *id != result.id);
                    let value = match &result.result {
                        ToolResultValue::Content(items) => JsonValue::Array(
                            items
                                .iter()
                                .map(|item| match item {
                                    ToolContent::Text(part) => text_block(part.text.clone()),
                                    ToolContent::File(part) => media(&Media {
                                        mime: part.mime.clone(),
                                        data: MediaData::Encoded(part.uri.clone()),
                                        filename: part.name.clone(),
                                    }),
                                })
                                .collect(),
                        ),
                        _ => s(result.result.to_text()),
                    };
                    let mut block = json::object([
                        ("type", s("tool_result")),
                        ("tool_use_id", s(result.id.clone())),
                        ("content", value),
                    ]);
                    if async_shell
                        && result.name.as_str() == Some("shell")
                        && result.provider_executed != Some(true)
                        && let Some(status @ ("running" | "completed" | "failed")) = result
                            .provider_metadata
                            .as_ref()
                            .and_then(|value| get(value, "anthropic"))
                            .and_then(|state| get(state, "asyncShellStatus"))
                            .and_then(json::text)
                    {
                        json::set(&mut block, "status", s(status));
                    } else if matches!(result.result, ToolResultValue::Error(_)) {
                        json::set(&mut block, "is_error", JsonValue::Bool(true));
                    }
                    breakpoints.attach(block, result.cache.as_ref())
                }
                (Role::Assistant, _) => {
                    return Err(Error::invalid(
                        "Anthropic Messages assistant messages only support text, reasoning, and tool-call content for now",
                    ));
                }
                (Role::Tool, _) => {
                    return Err(Error::invalid(
                        "Anthropic Messages tool messages only support tool-result content for now",
                    ));
                }
                _ => {
                    return Err(Error::invalid(
                        "Anthropic Messages user messages only support text and media content for now",
                    ));
                }
            };
            content.push(block);
        }
        if matches!(message.role, Role::User | Role::Tool) {
            append_user(
                &mut messages,
                &mut last_user_volatile,
                content,
                message.volatile,
            );
        } else {
            last_user_volatile = false;
            messages.push(json::object([
                ("role", s("assistant")),
                ("content", JsonValue::Array(content)),
            ]));
        }
    }
    let mut body = json::object([("model", s(request.model.id.clone()))]);
    if let Some(system) = system {
        json::set(&mut body, "system", system);
    }
    json::set(&mut body, "messages", JsonValue::Array(messages));
    if let Some(tools) = tools {
        json::set(&mut body, "tools", tools);
    }
    if let Some(choice) = &request.tool_choice {
        let choice = match choice {
            ToolChoice::None if !request.tools.is_empty() => {
                Some(json::object([("type", s("none"))]))
            }
            ToolChoice::None => None,
            ToolChoice::Auto => Some(json::object([("type", s("auto"))])),
            ToolChoice::Required => Some(json::object([("type", s("any"))])),
            ToolChoice::Tool(name) => {
                if name.is_empty() {
                    return Err(Error::invalid(
                        "Anthropic Messages tool choice requires a tool name",
                    ));
                }
                Some(json::object([
                    ("type", s("tool")),
                    ("name", s(name.clone())),
                ]))
            }
        };
        if let Some(choice) = choice {
            json::set(&mut body, "tool_choice", choice);
        }
    }
    json::set(&mut body, "stream", JsonValue::Bool(true));
    json::set(
        &mut body,
        "max_tokens",
        JsonValue::Number(
            request
                .generation
                .max_tokens
                .or(request.model.unset_output_tokens())
                .unwrap_or(DEFAULT_OUTPUT_TOKENS),
        ),
    );
    if !capabilities.default_only_sampling {
        for (key, value) in [
            ("temperature", request.generation.temperature),
            ("top_p", request.generation.top_p),
            ("top_k", request.generation.top_k),
        ] {
            if let Some(value) = value {
                json::set(&mut body, key, JsonValue::Number(value));
            }
        }
    } else if request.generation.temperature.is_some()
        || request.generation.top_p.is_some()
        || request.generation.top_k.is_some()
    {
        tracing::warn!(
            "Anthropic model does not support non-default sampling; omitted temperature, topP, and topK"
        );
    }
    if let Some(stop) = &request.generation.stop {
        json::set(
            &mut body,
            "stop_sequences",
            JsonValue::Array(stop.iter().cloned().map(s).collect()),
        );
    }
    if let Some(thinking) = thinking(request, &capabilities)? {
        json::set(&mut body, "thinking", thinking);
    }
    if let Some(effort) = options(request)
        .and_then(|options| get(options, "effort"))
        .and_then(json::string)
    {
        if !capabilities.effort.is_empty()
            && !capabilities.effort.contains(&effort.as_str().unwrap_or(""))
        {
            return Err(Error::invalid(format!(
                "Anthropic model {} does not support effort {}",
                request.model.id.as_str().unwrap_or(""),
                effort.as_str().unwrap_or("")
            )));
        }
        json::set(
            &mut body,
            "output_config",
            json::object([("effort", s(effort.clone()))]),
        );
    }
    if let Some(schema) = crate::structured_output::request_schema(request) {
        let output = json::merge(
            &get(&body, "output_config")
                .cloned()
                .unwrap_or_else(json::empty),
            &json::object([(
                "format",
                json::object([("type", s("json_schema")), ("schema", schema)]),
            )]),
        );
        json::set(&mut body, "output_config", output);
    }
    if breakpoints.dropped > 0 {
        tracing::warn!(
            dropped = breakpoints.dropped,
            "Anthropic Messages: dropped cache breakpoints; the API allows at most 4 per request"
        );
    }
    Ok(body)
}
fn media(part: &Media) -> JsonValue {
    match crate::media::validate("Anthropic Messages", part) {
        Ok((mime, data)) => json::object([
            ("type", s("image")),
            (
                "source",
                json::object([
                    ("type", s("base64")),
                    ("media_type", s(mime)),
                    ("data", s(data)),
                ]),
            ),
        ]),
        Err(error) => {
            let notice = format!(
                "File {} ({}) omitted: {}",
                part.filename
                    .as_ref()
                    .and_then(LosslessString::as_str)
                    .unwrap_or("(unnamed)"),
                part.mime.as_str().unwrap_or(""),
                error.message
            );
            tracing::warn!("Anthropic Messages: {notice}");
            text_block(notice.into())
        }
    }
}

struct PendingTool {
    id: LosslessString,
    name: LosslessString,
    input: LosslessString,
    server: bool,
}
pub struct Parser {
    tools: BTreeMap<String, PendingTool>,
    pending_calls: Vec<ToolCall>,
    signatures: BTreeMap<String, LosslessString>,
    usage: Option<Usage>,
    unreported: bool,
    started: bool,
    text: Vec<String>,
    reasoning: Vec<String>,
    stop: Option<(FinishReason, Option<JsonValue>)>,
    input_transformations: Option<JsonValue>,
    terminal: bool,
}
fn metadata(key: &str, value: JsonValue) -> Option<JsonValue> {
    Some(json::object([("anthropic", json::object([(key, value)]))]))
}
impl Parser {
    pub fn push(&mut self, frame: &str) -> Result<Vec<Event>, Error> {
        let event = parse_json(frame)
            .map_err(|_| Error::output("Invalid anthropic-messages stream event"))?;
        self.push_event(&event)
    }
    pub fn finish(&self) -> Result<(), Error> {
        if self.terminal {
            Ok(())
        } else {
            Err(Error::missing_terminal())
        }
    }
    fn start(&mut self, events: &mut Vec<Event>) {
        if !self.started {
            self.started = true;
            events.push(Event::StepStart { index: 0.0 });
        }
    }
    fn delta(
        &mut self,
        events: &mut Vec<Event>,
        id: String,
        text: LosslessString,
        reasoning: bool,
    ) {
        self.start(events);
        let ids = if reasoning {
            &mut self.reasoning
        } else {
            &mut self.text
        };
        if !ids.contains(&id) {
            ids.push(id.clone());
            let block = BlockEvent {
                id: id.clone().into(),
                provider_metadata: None,
            };
            events.push(if reasoning {
                Event::ReasoningStart(block)
            } else {
                Event::TextStart(block)
            });
        }
        let delta = DeltaEvent {
            id: id.into(),
            text,
            provider_metadata: None,
        };
        events.push(if reasoning {
            Event::ReasoningDelta(delta)
        } else {
            Event::TextDelta(delta)
        });
    }
    fn reasoning_start(&mut self, events: &mut Vec<Event>, id: String) {
        if self.reasoning.contains(&id) {
            return;
        }
        self.start(events);
        self.reasoning.push(id.clone());
        events.push(Event::ReasoningStart(BlockEvent {
            id: id.into(),
            provider_metadata: None,
        }));
    }
    fn end(
        &mut self,
        events: &mut Vec<Event>,
        id: String,
        reasoning: bool,
        metadata_value: Option<JsonValue>,
    ) {
        let ids = if reasoning {
            &mut self.reasoning
        } else {
            &mut self.text
        };
        if !ids.contains(&id) {
            if reasoning {
                self.signatures.remove(&id);
            }
            return;
        }
        ids.retain(|current| *current != id);
        let provider_metadata = if reasoning {
            metadata_value.or_else(|| {
                self.signatures
                    .remove(&id)
                    .filter(|signature| !signature.is_empty())
                    .and_then(|signature| metadata("signature", s(signature)))
            })
        } else {
            metadata_value
        };
        let block = BlockEvent {
            id: id.into(),
            provider_metadata,
        };
        events.push(if reasoning {
            Event::ReasoningEnd(block)
        } else {
            Event::TextEnd(block)
        });
    }
    fn push_event(&mut self, event: &JsonValue) -> Result<Vec<Event>, Error> {
        validate_event(event)?;
        let kind = get(event, "type").and_then(json::text).unwrap_or("");
        if self.terminal && matches!(kind, "message_delta" | "message_stop") {
            return Err(Error::output(
                "Provider emitted an event after the terminal event",
            ));
        }
        let index = get(event, "index")
            .and_then(json::number)
            .unwrap_or(0.0)
            .to_string();
        let text_id = format!("text-{index}");
        let reasoning_id = format!("reasoning-{index}");
        let mut events = Vec::new();
        match kind {
            "message_start" => {
                self.input_transformations = get(event, "message")
                    .and_then(|message| get(message, "input_transformations"))
                    .cloned();
                if let Some(usage) = get(event, "message").and_then(|message| get(message, "usage"))
                {
                    self.merge_usage(usage);
                }
            }
            "content_block_start" => {
                if let Some(block) = get(event, "content_block") {
                    match get(block, "type").and_then(json::text).unwrap_or("") {
                        "tool_use" | "server_tool_use" if get(event, "index").is_some() => {
                            self.start(&mut events);
                            let server =
                                get(block, "type").and_then(json::text) == Some("server_tool_use");
                            let id = get(block, "id")
                                .and_then(json::string)
                                .cloned()
                                .unwrap_or_else(|| index.clone().into());
                            let name = get(block, "name")
                                .and_then(json::string)
                                .cloned()
                                .unwrap_or_default();
                            events.push(Event::ToolInputStart(ToolInputEvent {
                                id: id.clone(),
                                name: name.clone(),
                                provider_executed: server.then_some(true),
                                provider_metadata: None,
                            }));
                            self.tools.insert(
                                index.clone(),
                                PendingTool {
                                    id,
                                    name,
                                    input: LosslessString::default(),
                                    server,
                                },
                            );
                        }
                        "text" => {
                            if let Some(text) = get(block, "text")
                                .and_then(json::string)
                                .filter(|text| !text.is_empty())
                            {
                                self.delta(&mut events, text_id.clone(), text.clone(), false);
                            }
                        }
                        "thinking" => {
                            self.reasoning_start(&mut events, reasoning_id.clone());
                            if let Some(text) = get(block, "thinking")
                                .and_then(json::string)
                                .filter(|text| !text.is_empty())
                            {
                                self.delta(&mut events, reasoning_id.clone(), text.clone(), true);
                            }
                            if let Some(signature) = get(block, "signature")
                                .and_then(json::string)
                                .filter(|text| !text.is_empty())
                            {
                                json::concat(
                                    self.signatures.entry(reasoning_id.clone()).or_default(),
                                    signature,
                                );
                            }
                        }
                        "redacted_thinking" => {
                            if let Some(data) = get(block, "data").and_then(json::string) {
                                self.reasoning_start(&mut events, reasoning_id.clone());
                                self.end(
                                    &mut events,
                                    reasoning_id.clone(),
                                    true,
                                    metadata("redactedData", s(data.clone())),
                                );
                            }
                        }
                        "web_search_tool_result"
                        | "code_execution_tool_result"
                        | "web_fetch_tool_result" => {
                            self.start(&mut events);
                            let kind = get(block, "type").and_then(json::text).unwrap_or("");
                            let name = kind.trim_end_matches("_tool_result");
                            let content = get(block, "content").cloned().unwrap_or(JsonValue::Null);
                            let error = get(&content, "type")
                                .and_then(json::text)
                                .is_some_and(|value| value.ends_with("_tool_result_error"));
                            events.push(Event::ToolResult(ToolResult {
                                id: get(block, "tool_use_id")
                                    .and_then(json::string)
                                    .cloned()
                                    .unwrap_or_default(),
                                name: name.into(),
                                result: if error {
                                    ToolResultValue::Error(content)
                                } else {
                                    ToolResultValue::Json(content)
                                },
                                cache: None,
                                provider_executed: Some(true),
                                provider_metadata: metadata("blockType", s(kind)),
                                output: None,
                            }));
                        }
                        _ => {}
                    }
                }
            }
            "content_block_delta" => {
                if let Some(delta) = get(event, "delta") {
                    match get(delta, "type").and_then(json::text) {
                        Some("text_delta") => {
                            if let Some(text) = get(delta, "text")
                                .and_then(json::string)
                                .filter(|text| !text.is_empty())
                            {
                                self.delta(&mut events, text_id.clone(), text.clone(), false);
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(text) = get(delta, "thinking")
                                .and_then(json::string)
                                .filter(|text| !text.is_empty())
                            {
                                self.delta(&mut events, reasoning_id.clone(), text.clone(), true);
                            }
                        }
                        Some("signature_delta") => {
                            if let Some(signature) = get(delta, "signature")
                                .and_then(json::string)
                                .filter(|text| !text.is_empty())
                            {
                                self.reasoning_start(&mut events, reasoning_id.clone());
                                json::concat(
                                    self.signatures.entry(reasoning_id.clone()).or_default(),
                                    signature,
                                );
                            }
                        }
                        Some("input_json_delta") if get(event, "index").is_some() => {
                            if let Some(text) = get(delta, "partial_json")
                                .and_then(json::string)
                                .filter(|text| !text.is_empty())
                            {
                                self.start(&mut events);
                                let tool=self.tools.get_mut(&index).ok_or_else(||Error::output("Anthropic Messages tool argument delta is missing its tool call"))?;
                                json::concat(&mut tool.input, text);
                                events.push(Event::ToolInputDelta {
                                    id: tool.id.clone(),
                                    name: tool.name.clone(),
                                    text: text.clone(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "content_block_stop" if get(event, "index").is_some() => {
                if let Some(tool) = self.tools.remove(&index) {
                    match json::parse_tool_input(&tool.input) {
                        Ok(input) => {
                            self.start(&mut events);
                            events.push(Event::ToolInputEnd(ToolInputEvent {
                                id: tool.id.clone(),
                                name: tool.name.clone(),
                                provider_executed: None,
                                provider_metadata: None,
                            }));
                            let call = ToolCall {
                                id: tool.id,
                                name: tool.name,
                                input,
                                provider_executed: tool.server.then_some(true),
                                provider_metadata: None,
                            };
                            if tool.server {
                                events.push(Event::ToolCall(call));
                            } else {
                                self.pending_calls.push(call);
                            }
                        }
                        Err(_) => {
                            if tool.server {
                                return Err(Error::output(format!(
                                    "Invalid JSON input for anthropic-messages tool call {}",
                                    tool.name.as_str().unwrap_or("")
                                )));
                            } else {
                                self.start(&mut events);
                                events.push(Event::ToolInputError {
                                    id: tool.id,
                                    name: tool.name,
                                    raw: tool.input,
                                });
                            }
                        }
                    }
                } else {
                    self.end(&mut events, text_id, false, None);
                    self.end(&mut events, reasoning_id, true, None);
                }
            }
            "message_delta" => {
                if let Some(transformations) = get(event, "input_transformations") {
                    self.input_transformations = Some(transformations.clone());
                }
                if let Some(usage) = get(event, "usage") {
                    self.merge_usage(usage);
                }
                let delta = get(event, "delta");
                let stop = delta
                    .and_then(|delta| get(delta, "stop_reason"))
                    .and_then(json::text);
                let reason = match stop {
                    Some("end_turn" | "stop_sequence") => FinishReason::Stop,
                    Some("pause_turn") => FinishReason::Incomplete,
                    Some("max_tokens" | "model_context_window_exceeded") => FinishReason::Length,
                    Some("tool_use") => FinishReason::ToolCalls,
                    Some("refusal") => FinishReason::ContentFilter,
                    _ => FinishReason::Unknown,
                };
                if stop.is_some() {
                    if self
                        .stop
                        .as_ref()
                        .is_some_and(|(prior, _)| *prior != reason)
                    {
                        return Err(Error::output("Anthropic Messages changed its stop reason"));
                    }
                    let metadata = delta
                        .and_then(|delta| get(delta, "stop_sequence"))
                        .and_then(json::string)
                        .filter(|value| !value.is_empty())
                        .and_then(|value| metadata("stopSequence", s(value.clone())));
                    self.stop = Some((reason, metadata));
                }
            }
            "message_stop" => {
                let (mut reason, mut provider_metadata) =
                    self.stop.take().ok_or_else(Error::missing_terminal)?;
                if matches!(reason, FinishReason::Stop | FinishReason::ToolCalls)
                    && !self.tools.is_empty()
                {
                    reason = FinishReason::Incomplete;
                }
                if let Some(transformations) = self.input_transformations.take() {
                    let mut anthropic = provider_metadata
                        .as_ref()
                        .and_then(|value| get(value, "anthropic"))
                        .cloned()
                        .unwrap_or_else(json::empty);
                    json::set(&mut anthropic, "inputTransformations", transformations);
                    provider_metadata = Some(json::object([("anthropic", anthropic)]));
                }
                self.start(&mut events);
                for id in self.reasoning.clone() {
                    self.end(&mut events, id, true, None);
                }
                for id in self.text.clone() {
                    self.end(&mut events, id, false, None);
                }
                if reason == FinishReason::ToolCalls {
                    events.extend(self.pending_calls.drain(..).map(Event::ToolCall));
                } else {
                    self.pending_calls.clear();
                }
                let finish = Finish {
                    reason,
                    usage: self.usage.clone(),
                    provider_metadata,
                };
                events.push(Event::StepFinish {
                    index: 0.0,
                    finish: finish.clone(),
                });
                events.push(Event::Finish(finish));
                self.started = false;
            }
            "error" => {
                self.stop = None;
                let error = get(event, "error");
                let kind = error
                    .and_then(|error| get(error, "type"))
                    .and_then(json::text)
                    .filter(|value| !value.is_empty());
                let details_code = error
                    .and_then(|error| get(error, "details"))
                    .and_then(|details| get(details, "error_code"))
                    .and_then(json::text)
                    .filter(|value| !value.is_empty());
                let message = error
                    .and_then(|error| get(error, "message"))
                    .and_then(json::text)
                    .filter(|value| !value.is_empty());
                let code = details_code.or(kind);
                let message = match (code, message) {
                    (Some(code), Some(message)) => format!("{code}: {message}"),
                    (None, Some(message)) => message.into(),
                    (Some(code), None) => code.into(),
                    _ => "Anthropic Messages stream error".into(),
                };
                let request_id = get(event, "request_id")
                    .and_then(json::text)
                    .filter(|value| !value.is_empty());
                let provider_metadata = request_id.and_then(|id| metadata("requestId", s(id)));
                return Err(classify(Failure {
                    message,
                    code: code.map(String::from),
                    provider_metadata,
                    ..Failure::default()
                }));
            }
            _ => {}
        }
        if self.terminal && !events.is_empty() {
            return Err(Error::output(
                "Provider emitted an event after the terminal event",
            ));
        }
        if events.iter().any(Event::terminal) {
            self.terminal = true;
        }
        Ok(events)
    }
    fn merge_usage(&mut self, raw: &JsonValue) {
        let mut native = self
            .usage
            .as_ref()
            .and_then(|usage| usage.provider_metadata.as_ref())
            .and_then(|metadata| get(metadata, "anthropic"))
            .cloned()
            .unwrap_or_else(json::empty);
        let mut decoded = json::empty();
        for key in [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ] {
            if let Some(value) = get(raw, key) {
                json::set(&mut decoded, key, value.clone());
            }
        }
        if let Some(creation) = get(raw, "cache_creation") {
            let mut value = json::empty();
            for key in ["ephemeral_5m_input_tokens", "ephemeral_1h_input_tokens"] {
                if let Some(field) = get(creation, key) {
                    json::set(&mut value, key, field.clone());
                }
            }
            if matches!(creation, JsonValue::Null) {
                value = JsonValue::Null;
            }
            json::set(&mut decoded, "cache_creation", value);
        }
        if let Some(details) = get(raw, "output_tokens_details") {
            let mut value = json::empty();
            if let Some(field) = get(details, "thinking_tokens") {
                json::set(&mut value, "thinking_tokens", field.clone());
            }
            if matches!(details, JsonValue::Null) {
                value = JsonValue::Null;
            }
            json::set(&mut decoded, "output_tokens_details", value);
        }
        let creation = json::merge(
            get(&native, "cache_creation")
                .filter(|value| matches!(value, JsonValue::Object(_)))
                .unwrap_or(&json::empty()),
            get(&decoded, "cache_creation")
                .filter(|value| matches!(value, JsonValue::Object(_)))
                .unwrap_or(&json::empty()),
        );
        let output_details = json::merge(
            get(&native, "output_tokens_details")
                .filter(|value| matches!(value, JsonValue::Object(_)))
                .unwrap_or(&json::empty()),
            get(&decoded, "output_tokens_details")
                .filter(|value| matches!(value, JsonValue::Object(_)))
                .unwrap_or(&json::empty()),
        );
        native = json::merge(&native, &decoded);
        if matches!(&creation,JsonValue::Object(fields) if !fields.is_empty()) {
            json::set(&mut native, "cache_creation", creation);
        }
        if matches!(&output_details,JsonValue::Object(fields) if !fields.is_empty()) {
            json::set(&mut native, "output_tokens_details", output_details);
        }
        let previous = self.usage.clone().unwrap_or_default();
        let count = |key: &str| {
            get(raw, key)
                .and_then(json::number)
                .filter(|number| number.is_finite())
                .map(|number| number.max(0.0))
        };
        let non_cached = count("input_tokens").or(previous.non_cached_input_tokens);
        let read = count("cache_read_input_tokens").or(previous.cache_read_input_tokens);
        let write = count("cache_creation_input_tokens").or(previous.cache_write_input_tokens);
        let output = get(raw, "output_tokens")
            .and_then(json::number)
            .filter(|number| number.is_finite() && *number >= 0.0)
            .or(previous.output_tokens);
        let thinking = get(raw, "output_tokens_details")
            .and_then(|details| get(details, "thinking_tokens"))
            .and_then(json::number)
            .filter(|number| number.is_finite() && *number >= 0.0)
            .or(previous.reasoning_tokens)
            .filter(|thinking| output.is_none_or(|output| *thinking <= output));
        let normalized = normalize_input_usage(
            None,
            non_cached,
            read,
            write,
            InputUsageSemantics::Exclusive,
        );
        self.usage = Some(Usage {
            output_tokens: output,
            reasoning_tokens: thinking,
            total_tokens: normalized
                .input_tokens
                .zip(output)
                .map(|(input, output)| input + output),
            output_may_include_unreported_reasoning: (self.unreported && thinking.is_none())
                .then_some(true),
            provider_metadata: Some(json::object([("anthropic", native)])),
            ..normalized
        });
    }
}
impl StreamParser for Parser {
    fn push(&mut self, event: &JsonValue) -> Result<Vec<Event>, Error> {
        self.push_event(event)
    }
    fn finish(&mut self) -> Result<Vec<Event>, Error> {
        Parser::finish(self)?;
        Ok(Vec::new())
    }
    fn reported_usage(&self) -> Option<Usage> {
        self.usage
            .as_ref()
            .filter(|usage| {
                usage.input_tokens.is_some()
                    || usage.cache_read_input_tokens.is_some()
                    || usage.cache_write_input_tokens.is_some()
                    || usage.output_tokens.is_some()
                    || usage.reasoning_tokens.is_some()
                    || usage
                        .provider_metadata
                        .as_ref()
                        .and_then(|value| get(value, "anthropic"))
                        .and_then(|value| get(value, "cache_creation"))
                        .is_some_and(|creation| {
                            ["ephemeral_5m_input_tokens", "ephemeral_1h_input_tokens"]
                                .iter()
                                .any(|key| get(creation, key).and_then(json::number).is_some())
                        })
            })
            .cloned()
    }
}
fn validate_event(event: &JsonValue) -> Result<(), Error> {
    fn fields(value: &JsonValue, strings: &[&str], numbers: &[&str], nullable: &[&str]) -> bool {
        matches!(value, JsonValue::Object(_))
            && strings.iter().all(|key| {
                get(value, key).is_none_or(|value| matches!(value, JsonValue::String(_)))
            })
            && numbers.iter().all(|key| {
                get(value, key).is_none_or(|value| matches!(value, JsonValue::Number(_)))
            })
            && nullable.iter().all(|key| {
                get(value, key)
                    .is_none_or(|value| matches!(value, JsonValue::Null | JsonValue::String(_)))
            })
    }
    fn usage(value: &JsonValue) -> bool {
        fields(value, &[], &["input_tokens", "output_tokens"], &[])
            && ["cache_creation_input_tokens", "cache_read_input_tokens"]
                .iter()
                .all(|key| {
                    get(value, key)
                        .is_none_or(|value| matches!(value, JsonValue::Number(_) | JsonValue::Null))
                })
            && get(value, "cache_creation").is_none_or(|value| {
                matches!(value, JsonValue::Null)
                    || fields(
                        value,
                        &[],
                        &["ephemeral_5m_input_tokens", "ephemeral_1h_input_tokens"],
                        &[],
                    )
            })
            && get(value, "output_tokens_details").is_none_or(|value| {
                matches!(value, JsonValue::Null)
                    || (matches!(value, JsonValue::Object(_))
                        && get(value, "thinking_tokens").is_none_or(|value| {
                            matches!(value, JsonValue::Number(_) | JsonValue::Null)
                        }))
            })
    }
    let valid = get(event, "type").is_some_and(|value| matches!(value, JsonValue::String(_)))
        && fields(event, &[], &["index"], &["request_id"])
        && get(event, "message").is_none_or(|value| {
            matches!(value, JsonValue::Object(_)) && get(value, "usage").is_none_or(usage)
        })
        && get(event, "usage").is_none_or(usage)
        && get(event, "content_block").is_none_or(|value| {
            get(value, "type").is_some_and(|value| matches!(value, JsonValue::String(_)))
                && fields(
                    value,
                    &[
                        "type",
                        "id",
                        "name",
                        "text",
                        "thinking",
                        "signature",
                        "tool_use_id",
                        "data",
                    ],
                    &[],
                    &[],
                )
        })
        && get(event, "delta").is_none_or(|value| {
            fields(
                value,
                &["type", "text", "thinking", "partial_json", "signature"],
                &[],
                &["stop_reason", "stop_sequence"],
            )
        })
        && get(event, "error").is_none_or(|value| {
            fields(value, &["type", "message"], &[], &[])
                && get(value, "details").is_none_or(|details| {
                    matches!(details, JsonValue::Null) || fields(details, &[], &[], &["error_code"])
                })
        });
    if valid {
        Ok(())
    } else {
        Err(Error::output("Invalid anthropic-messages stream event"))
    }
}
