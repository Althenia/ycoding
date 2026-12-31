use crate::{
    Error,
    cache::{Hint, Policy},
    json,
    route::Route,
};
use std::{collections::BTreeMap, sync::Arc};
use ycoding_schema::{JsonValue, LosslessString, llm::ToolContent, model, provider};

#[derive(Clone)]
pub struct Model {
    pub id: model::Id,
    pub provider: provider::Id,
    pub route: Arc<Route>,
    pub defaults: Defaults,
    pub tool_schema: Option<ToolSchemaCompatibility>,
    pub supports_temperature: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSchemaCompatibility {
    Gemini,
    Moonshot,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Generation {
    pub max_tokens: Option<f64>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<f64>,
    pub frequency_penalty: Option<f64>,
    pub presence_penalty: Option<f64>,
    pub seed: Option<f64>,
    pub stop: Option<Vec<LosslessString>>,
}
impl Generation {
    pub fn overlay(&self, right: &Self) -> Self {
        Self {
            max_tokens: right.max_tokens.or(self.max_tokens),
            temperature: right.temperature.or(self.temperature),
            top_p: right.top_p.or(self.top_p),
            top_k: right.top_k.or(self.top_k),
            frequency_penalty: right.frequency_penalty.or(self.frequency_penalty),
            presence_penalty: right.presence_penalty.or(self.presence_penalty),
            seed: right.seed.or(self.seed),
            stop: right.stop.clone().or_else(|| self.stop.clone()),
        }
    }
}
#[derive(Clone, Default)]
pub struct HttpOptions {
    pub body: Option<JsonValue>,
    pub headers: BTreeMap<String, String>,
    pub query: BTreeMap<String, String>,
}
impl HttpOptions {
    pub fn overlay(&self, right: &Self) -> Self {
        Self {
            body: match (&self.body, &right.body) {
                (Some(a), Some(b)) => Some(json::merge(a, b)),
                (_, Some(b)) => Some(b.clone()),
                (a, None) => a.clone(),
            },
            headers: self
                .headers
                .iter()
                .chain(right.headers.iter())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            query: self
                .query
                .iter()
                .chain(right.query.iter())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }
}
#[derive(Clone, Default)]
pub struct Defaults {
    pub output_limit: Option<f64>,
    pub context_limit: Option<f64>,
    pub generation: Generation,
    pub provider_options: Option<JsonValue>,
    pub http: HttpOptions,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TextPart {
    pub text: LosslessString,
    pub cache: Option<Hint>,
    pub metadata: Option<JsonValue>,
    pub provider_metadata: Option<JsonValue>,
}
impl From<&str> for TextPart {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            cache: None,
            metadata: None,
            provider_metadata: None,
        }
    }
}
impl From<LosslessString> for TextPart {
    fn from(text: LosslessString) -> Self {
        Self {
            text,
            cache: None,
            metadata: None,
            provider_metadata: None,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum MediaData {
    Encoded(LosslessString),
    Bytes(Vec<u8>),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub mime: LosslessString,
    pub data: MediaData,
    pub filename: Option<LosslessString>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Reasoning {
    pub text: LosslessString,
    pub encrypted: Option<LosslessString>,
    pub provider_metadata: Option<JsonValue>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: LosslessString,
    pub name: LosslessString,
    pub input: JsonValue,
    pub provider_executed: Option<bool>,
    pub provider_metadata: Option<JsonValue>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ToolResultValue {
    Json(JsonValue),
    Text(JsonValue),
    Error(JsonValue),
    Content(Vec<ToolContent>),
}
impl ToolResultValue {
    pub fn to_json(&self) -> JsonValue {
        match self {
            Self::Json(value) | Self::Text(value) | Self::Error(value) => value.clone(),
            Self::Content(content) => {
                use ycoding_schema::DomainEncode;
                JsonValue::Array(content.iter().map(DomainEncode::encode).collect())
            }
        }
    }
    pub fn to_text(&self) -> LosslessString {
        match self {
            Self::Text(value) => json::js_string(value),
            Self::Error(value) => {
                if matches!(value, JsonValue::Object(_) | JsonValue::Array(_)) {
                    ycoding_schema::stringify_json(value).into()
                } else {
                    json::js_string(value)
                }
            }
            _ => ycoding_schema::stringify_json(&self.to_json()).into(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    pub structured: JsonValue,
    pub content: Vec<ToolContent>,
}
impl ToolOutput {
    pub fn result(&self) -> ToolResultValue {
        match self.content.as_slice() {
            [] => ToolResultValue::Json(self.structured.clone()),
            [ToolContent::Text(text)] => ToolResultValue::Text(json::s(text.text.clone())),
            _ => ToolResultValue::Content(self.content.clone()),
        }
    }
    pub fn from_result(result: &ToolResultValue) -> Option<Self> {
        match result {
            ToolResultValue::Json(value) => Some(Self {
                structured: value.clone(),
                content: Vec::new(),
            }),
            ToolResultValue::Text(value) => Some(Self {
                structured: json::empty(),
                content: vec![ToolContent::Text(ycoding_schema::llm::ToolTextContent {
                    text: json::string(value)
                        .cloned()
                        .unwrap_or_else(|| ycoding_schema::stringify_json(value).into()),
                })],
            }),
            ToolResultValue::Content(content) => Some(Self {
                structured: json::empty(),
                content: content.clone(),
            }),
            ToolResultValue::Error(_) => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub id: LosslessString,
    pub name: LosslessString,
    pub result: ToolResultValue,
    pub cache: Option<Hint>,
    pub provider_executed: Option<bool>,
    pub provider_metadata: Option<JsonValue>,
    pub output: Option<ToolOutput>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(TextPart),
    Media(Media),
    Reasoning(Reasoning),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}
impl Part {
    pub fn cache(&self) -> Option<&Hint> {
        match self {
            Self::Text(part) => part.cache.as_ref(),
            Self::ToolResult(part) => part.cache.as_ref(),
            _ => None,
        }
    }
    pub fn set_cache(&mut self, hint: Option<Hint>) {
        match self {
            Self::Text(part) => part.cache = hint,
            Self::ToolResult(part) => part.cache = hint,
            _ => {}
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    System,
    Tool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: Option<LosslessString>,
    pub context_slot: Option<usize>,
    pub role: Role,
    pub content: Vec<Part>,
    pub context_only: bool,
    pub volatile: bool,
    pub metadata: Option<JsonValue>,
    pub native: Option<JsonValue>,
}
impl Message {
    pub fn new(role: Role, content: Vec<Part>) -> Self {
        Self {
            id: None,
            context_slot: None,
            role,
            content,
            context_only: false,
            volatile: false,
            metadata: None,
            native: None,
        }
    }
    pub fn user(text: impl Into<LosslessString>) -> Self {
        Self::new(Role::User, vec![Part::Text(text.into().into())])
    }
    pub fn context(text: impl Into<LosslessString>) -> Self {
        Self {
            context_only: true,
            ..Self::user(text)
        }
    }
    pub fn assistant(content: Vec<Part>) -> Self {
        Self::new(Role::Assistant, content)
    }
    pub fn system(text: impl Into<LosslessString>) -> Self {
        Self::new(Role::System, vec![Part::Text(text.into().into())])
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ToolDefinition {
    pub name: LosslessString,
    pub description: LosslessString,
    pub input_schema: JsonValue,
    pub output_schema: Option<JsonValue>,
    pub cache: Option<Hint>,
    pub metadata: Option<JsonValue>,
    pub native: Option<JsonValue>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Tool(LosslessString),
}
#[derive(Clone, Debug, PartialEq)]
pub enum ResponseFormat {
    Text,
    Json(JsonValue),
    Tool(ToolDefinition),
}
#[derive(Clone)]
pub struct Request {
    pub id: Option<LosslessString>,
    pub model: Model,
    pub system: Vec<TextPart>,
    pub messages: Vec<Message>,
    pub current_input_ids: Vec<LosslessString>,
    pub history_anchor_id: Option<LosslessString>,
    pub tools: Vec<ToolDefinition>,
    pub tool_choice: Option<ToolChoice>,
    pub generation: Generation,
    pub provider_options: Option<JsonValue>,
    pub http: HttpOptions,
    pub cache: Policy,
    pub response_format: Option<ResponseFormat>,
    pub metadata: Option<JsonValue>,
    pub caller: Option<Caller>,
}
/// Session identity of the Step that issues a request; process-provided routes authorize each
/// attempt against it.
#[derive(Clone, Debug, PartialEq)]
pub struct Caller {
    pub session_id: LosslessString,
    pub agent: LosslessString,
    pub message_id: LosslessString,
}
impl Model {
    /// Lowers every output limit this model brings to `limit`, also one its own body sets.
    pub fn cap_output(&mut self, limit: f64) {
        self.defaults.output_limit = Some(
            self.unset_output_tokens()
                .map_or(limit, |present| present.min(limit)),
        );
        let present = self.route.defaults.http.overlay(&self.defaults.http).body;
        for name in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
            let above = present
                .as_ref()
                .and_then(|body| json::get(body, name))
                .and_then(json::number)
                .is_some_and(|present| present > limit);
            if above {
                json::set(
                    self.defaults
                        .http
                        .body
                        .get_or_insert_with(|| JsonValue::Object(Default::default())),
                    name,
                    JsonValue::Number(limit),
                );
            }
        }
    }

    /// The output limit a request without its own one is sent with.
    pub fn unset_output_tokens(&self) -> Option<f64> {
        self.defaults.output_limit.or_else(|| {
            (self.route.protocol.id() == "anthropic-messages").then(|| {
                self.route
                    .defaults
                    .output_limit
                    .unwrap_or(crate::anthropic::DEFAULT_OUTPUT_TOKENS)
            })
        })
    }
}
struct OutputNeed {
    window: Option<f64>,
    thinking: Option<f64>,
    least: f64,
    limit: Option<f64>,
}
impl Request {
    pub fn new(model: Model) -> Self {
        Self {
            id: None,
            model,
            system: Vec::new(),
            messages: Vec::new(),
            current_input_ids: Vec::new(),
            history_anchor_id: None,
            tools: Vec::new(),
            tool_choice: None,
            generation: Generation::default(),
            provider_options: None,
            http: HttpOptions::default(),
            cache: Policy::Auto,
            response_format: None,
            metadata: None,
            caller: None,
        }
    }
    fn merged_provider_options(&self) -> Option<JsonValue> {
        [
            self.model.route.defaults.provider_options.as_ref(),
            self.model.defaults.provider_options.as_ref(),
            self.provider_options.as_ref(),
        ]
        .into_iter()
        .flatten()
        .cloned()
        .reduce(|a, b| json::merge(&a, &b))
    }

    fn merged_http(&self) -> HttpOptions {
        self.model
            .route
            .defaults
            .http
            .overlay(&self.model.defaults.http)
            .overlay(&self.http)
    }

    /// The window, the least output and the output limit this request is sent with, on the routes
    /// whose provider refuses input and output limit together above the window. The window is absent
    /// for a model without a known one.
    fn output_need(&self) -> Option<OutputNeed> {
        let protocol = self.model.route.protocol.id();
        if !matches!(protocol, "anthropic-messages" | "openai-chat") {
            return None;
        }
        let window = self
            .model
            .defaults
            .context_limit
            .filter(|window| *window > 0.0);
        let body = self.merged_http().body;
        let fixed = body.as_ref().and_then(|body| {
            ["max_tokens", "max_completion_tokens"]
                .iter()
                .find_map(|name| json::get(body, name).and_then(json::number))
        });
        let thinking = (protocol == "anthropic-messages")
            .then(|| {
                crate::anthropic::thinking_budget(
                    self.merged_provider_options().as_ref(),
                    body.as_ref(),
                )
            })
            .flatten();
        Some(OutputNeed {
            window,
            thinking,
            least: fixed
                .unwrap_or(1.0)
                .max(thinking.map_or(1.0, |budget| budget + 1.0)),
            limit: fixed.or_else(|| {
                self.model
                    .route
                    .defaults
                    .generation
                    .overlay(&self.model.defaults.generation)
                    .overlay(&self.generation)
                    .max_tokens
                    .or(self.model.unset_output_tokens())
            }),
        })
    }

    /// The most input that leaves room for the least output this request needs. Enabled thinking
    /// needs more than its budget.
    pub fn most_input_tokens(&self) -> Option<i64> {
        let need = self.output_need()?;
        need.window.map(|window| (window - need.least) as i64)
    }

    /// Lowers the output limit to what the window has left next to the input. Refuses when the input
    /// leaves less than this request needs.
    pub fn fit_output(&mut self, input_tokens: i64) -> Result<(), crate::Error> {
        self.generation.max_tokens = self.fitted_output_tokens(input_tokens)?;
        Ok(())
    }

    pub fn fitted_output_tokens(&self, input_tokens: i64) -> Result<Option<f64>, crate::Error> {
        let Some(need) = self.output_need() else {
            return Ok(self.generation.max_tokens);
        };
        if let (Some(limit), Some(thinking)) = (need.limit, need.thinking)
            && limit <= thinking
        {
            return Err(crate::Error::invalid(format!(
                "The output limit of {limit} tokens must be larger than the thinking budget of {thinking} tokens. Raise the output limit or choose a lower thinking level"
            )));
        }
        let Some(window) = need.window else {
            return Ok(self.generation.max_tokens);
        };
        let room = window - input_tokens as f64;
        if room < need.least {
            let mut failure = crate::Error::invalid(format!(
                "The request needs {input_tokens} input tokens and at least {} output tokens, but the model takes {} tokens together. Choose a lower thinking level or a model with a larger window, or shorten the request",
                need.least, window
            ));
            failure.context_overflow = true;
            return Err(failure);
        }
        Ok(need
            .limit
            .map(|limit| limit.min(room))
            .or(self.generation.max_tokens))
    }

    /// This request with other messages, without copying the present ones.
    pub fn with_messages(&self, messages: Vec<Message>) -> Self {
        Self {
            id: self.id.clone(),
            model: self.model.clone(),
            system: self.system.clone(),
            messages,
            current_input_ids: self.current_input_ids.clone(),
            history_anchor_id: self.history_anchor_id.clone(),
            tools: self.tools.clone(),
            tool_choice: self.tool_choice.clone(),
            generation: self.generation.clone(),
            provider_options: self.provider_options.clone(),
            http: self.http.clone(),
            cache: self.cache.clone(),
            response_format: self.response_format.clone(),
            metadata: self.metadata.clone(),
            caller: self.caller.clone(),
        }
    }

    pub fn resolved(&self) -> Self {
        let mut request = self.clone();
        request.generation = self
            .model
            .route
            .defaults
            .generation
            .overlay(&self.model.defaults.generation)
            .overlay(&self.generation);
        if !self.model.supports_temperature {
            request.generation.temperature = None;
        }
        request.http = self.merged_http();
        request.provider_options = self.merged_provider_options();
        request
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Error,
    Incomplete,
    Unknown,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub non_cached_input_tokens: Option<f64>,
    pub cache_read_input_tokens: Option<f64>,
    pub cache_write_input_tokens: Option<f64>,
    pub reasoning_tokens: Option<f64>,
    pub output_may_include_unreported_reasoning: Option<bool>,
    pub total_tokens: Option<f64>,
    pub prompt_eval_duration_ns: Option<f64>,
    pub generation_duration_ns: Option<f64>,
    pub load_duration_ns: Option<f64>,
    pub provider_metadata: Option<JsonValue>,
}
impl Usage {
    pub fn visible_output_tokens(&self) -> f64 {
        (self.output_tokens.unwrap_or(0.0) - self.reasoning_tokens.unwrap_or(0.0)).max(0.0)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct BlockEvent {
    pub id: LosslessString,
    pub provider_metadata: Option<JsonValue>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct DeltaEvent {
    pub id: LosslessString,
    pub text: LosslessString,
    pub provider_metadata: Option<JsonValue>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ToolInputEvent {
    pub id: LosslessString,
    pub name: LosslessString,
    pub provider_executed: Option<bool>,
    pub provider_metadata: Option<JsonValue>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Finish {
    pub reason: FinishReason,
    pub usage: Option<Usage>,
    pub provider_metadata: Option<JsonValue>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    StepStart {
        index: f64,
    },
    TextStart(BlockEvent),
    TextDelta(DeltaEvent),
    TextEnd(BlockEvent),
    ReasoningStart(BlockEvent),
    ReasoningDelta(DeltaEvent),
    ReasoningEnd(BlockEvent),
    ToolInputStart(ToolInputEvent),
    ToolInputDelta {
        id: LosslessString,
        name: LosslessString,
        text: LosslessString,
    },
    ToolInputEnd(ToolInputEvent),
    ToolInputError {
        id: LosslessString,
        name: LosslessString,
        raw: LosslessString,
    },
    ToolCall(ToolCall),
    ToolResult(ToolResult),
    ToolError {
        id: LosslessString,
        name: LosslessString,
        message: LosslessString,
        error: Option<JsonValue>,
    },
    StepFinish {
        index: f64,
        finish: Finish,
    },
    Finish(Finish),
    ProviderError {
        message: LosslessString,
        context_overflow: bool,
        provider_metadata: Option<JsonValue>,
    },
}
impl Event {
    pub fn terminal(&self) -> bool {
        matches!(self, Self::Finish(_) | Self::ProviderError { .. })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub message: Message,
    pub events: Vec<Event>,
    pub usage: Option<Usage>,
    pub finish_reason: FinishReason,
}
impl Response {
    pub fn from_events(events: Vec<Event>) -> Result<Self, Error> {
        let mut content = Vec::new();
        let mut positions = BTreeMap::new();
        let mut usage = None;
        let mut reason = None;
        for event in &events {
            if reason.is_some() {
                return Err(Error::output(
                    "Provider emitted an event after the terminal event",
                ));
            }
            match event {
                Event::TextStart(block) | Event::ReasoningStart(block) => {
                    let reasoning = matches!(event, Event::ReasoningStart(_));
                    positions
                        .entry((reasoning, block.id.clone()))
                        .or_insert_with(|| {
                            let index = content.len();
                            content.push(if reasoning {
                                Part::Reasoning(Reasoning {
                                    text: "".into(),
                                    encrypted: None,
                                    provider_metadata: block.provider_metadata.clone(),
                                })
                            } else {
                                Part::Text(TextPart {
                                    text: "".into(),
                                    cache: None,
                                    metadata: None,
                                    provider_metadata: block.provider_metadata.clone(),
                                })
                            });
                            index
                        });
                }
                Event::TextDelta(delta) | Event::ReasoningDelta(delta) => {
                    let reasoning = matches!(event, Event::ReasoningDelta(_));
                    let index = *positions
                        .entry((reasoning, delta.id.clone()))
                        .or_insert_with(|| {
                            let index = content.len();
                            content.push(if reasoning {
                                Part::Reasoning(Reasoning {
                                    text: "".into(),
                                    encrypted: None,
                                    provider_metadata: None,
                                })
                            } else {
                                Part::Text("".into())
                            });
                            index
                        });
                    match &mut content[index] {
                        Part::Text(part) => {
                            json::concat(&mut part.text, &delta.text);
                            if delta.provider_metadata.is_some() {
                                part.provider_metadata = delta.provider_metadata.clone();
                            }
                        }
                        Part::Reasoning(part) => {
                            json::concat(&mut part.text, &delta.text);
                            if delta.provider_metadata.is_some() {
                                part.provider_metadata = delta.provider_metadata.clone();
                            }
                        }
                        _ => {}
                    }
                }
                Event::TextEnd(block) | Event::ReasoningEnd(block) => {
                    if let Some(index) =
                        positions.get(&(matches!(event, Event::ReasoningEnd(_)), block.id.clone()))
                        && let Some(metadata) = &block.provider_metadata
                    {
                        match &mut content[*index] {
                            Part::Text(part) => part.provider_metadata = Some(metadata.clone()),
                            Part::Reasoning(part) => {
                                part.provider_metadata = Some(metadata.clone())
                            }
                            _ => {}
                        }
                    }
                }
                Event::ToolCall(call) => content.push(Part::ToolCall(call.clone())),
                Event::ToolResult(result) => content.push(Part::ToolResult(result.clone())),
                Event::StepFinish { finish, .. } => {
                    if finish.usage.is_some() {
                        usage = finish.usage.clone();
                    }
                }
                Event::Finish(finish) => {
                    reason = Some(finish.reason);
                    if finish.usage.is_some() {
                        usage = finish.usage.clone();
                    }
                }
                Event::ProviderError { .. } => reason = Some(FinishReason::Error),
                _ => {}
            }
        }
        Ok(Self {
            message: Message::assistant(content),
            events,
            usage,
            finish_reason: reason.ok_or_else(Error::missing_terminal)?,
        })
    }
    pub fn text(&self) -> LosslessString {
        LosslessString::from_utf16(
            self.events
                .iter()
                .filter_map(|event| {
                    if let Event::TextDelta(delta) = event {
                        Some(&delta.text)
                    } else {
                        None
                    }
                })
                .flat_map(LosslessString::code_units)
                .collect(),
        )
    }
    pub fn reasoning(&self) -> LosslessString {
        LosslessString::from_utf16(
            self.events
                .iter()
                .filter_map(|event| {
                    if let Event::ReasoningDelta(delta) = event {
                        Some(&delta.text)
                    } else {
                        None
                    }
                })
                .flat_map(LosslessString::code_units)
                .collect(),
        )
    }
}
