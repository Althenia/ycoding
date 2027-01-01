use crate::{
    Error,
    auth::{Auth, Credential},
    json::{self, get, s},
    llm::{Defaults, Event, Model, Request, Usage},
    openai_responses::{self, OpenAIResponses},
    openai_shared::pick,
    route::{Protocol, Route, StreamParser, Transport},
    websocket::JsonTransport,
};
use http::header::HeaderMap;
use std::{collections::BTreeMap, sync::Arc};
use ycoding_schema::{JsonObject, JsonValue, LosslessString, stringify_json};

pub const BASE_URL: &str = "https://api.x.ai/v1";
pub const PACKAGE: &str = "@ycoding-ai/ai/providers/grok";
pub const ROUTE_ID: &str = "grok-responses";
pub const WEBSOCKET_ROUTE_ID: &str = "grok-websocket-responses";
const ENCRYPTED_REASONING: &str = "reasoning.encrypted_content";
const WIRE_FIELDS: &[&str] = &[
    "model",
    "input",
    "instructions",
    "tools",
    "tool_choice",
    "store",
    "prompt_cache_key",
    "include",
    "reasoning",
    "text",
    "parallel_tool_calls",
    "max_tool_calls",
    "max_output_tokens",
    "temperature",
    "top_p",
    "stream",
];

pub struct Config {
    pub credential: Credential,
    pub base_url: Option<String>,
    pub websocket: bool,
    pub defaults: Defaults,
}
impl Config {
    pub fn new(credential: Credential) -> Self {
        Self {
            credential,
            base_url: None,
            websocket: true,
            defaults: Defaults::default(),
        }
    }
}

pub fn model(id: impl Into<LosslessString>, config: Config) -> Model {
    let mut route = Route::openai_responses();
    route.id = if config.websocket {
        WEBSOCKET_ROUTE_ID
    } else {
        ROUTE_ID
    }
    .into();
    route.endpoint.base_url = config.base_url.unwrap_or_else(|| BASE_URL.into());
    route.protocol = Arc::new(GrokResponses);
    route.auth = Auth::bearer(config.credential);
    route.defaults.provider_options = Some(json::object([(
        "openai",
        json::object([
            ("store", JsonValue::Bool(false)),
            ("include", JsonValue::Array(vec![s(ENCRYPTED_REASONING)])),
        ]),
    )]));
    if config.websocket {
        let mut transport = JsonTransport::new(openai_responses::websocket_message);
        transport.http_fallback = true;
        route.transport = Transport::WebSocket(Arc::new(transport));
    }
    let mut model = route.model(id);
    model.defaults = config.defaults;
    model
}

struct GrokResponses;
fn stateless(request: &Request) -> Request {
    let mut request = request.clone();
    request.provider_options = Some(json::merge(
        request.provider_options.as_ref().unwrap_or(&json::empty()),
        &json::object([("openai", json::object([("store", JsonValue::Bool(false))]))]),
    ));
    request
}
impl Protocol for GrokResponses {
    fn response_formats(&self) -> &'static [&'static str] {
        OpenAIResponses.response_formats()
    }
    fn id(&self) -> &'static str {
        "openai-responses"
    }
    fn lower(&self, request: &Request) -> Result<JsonValue, Error> {
        let mut body = pick(
            &openai_responses::lower_with_reasoning_ids(&stateless(request))?,
            WIRE_FIELDS,
        );
        json::set(&mut body, "store", JsonValue::Bool(false));
        let mut include = get(&body, "include")
            .and_then(json::array)
            .map(<[JsonValue]>::to_vec)
            .unwrap_or_default();
        if !include
            .iter()
            .any(|value| json::text(value) == Some(ENCRYPTED_REASONING))
        {
            include.push(s(ENCRYPTED_REASONING));
        }
        json::set(&mut body, "include", JsonValue::Array(include));
        Ok(body)
    }
    fn parser(&self, request: &Request) -> Box<dyn StreamParser> {
        Box::new(GrokParser {
            inner: OpenAIResponses.parser(request),
            model: None,
            output_ids: BTreeMap::new(),
        })
    }
    fn terminal(&self, event: &JsonValue) -> bool {
        OpenAIResponses.terminal(event)
    }
    fn request_headers(
        &self,
        _request: &Request,
        mut headers: HeaderMap,
    ) -> Result<HeaderMap, Error> {
        for (_, header) in crate::openai_options::SCOPE_HEADERS {
            headers.remove(header);
        }
        Ok(headers)
    }
}

struct GrokParser {
    inner: Box<dyn StreamParser>,
    model: Option<JsonValue>,
    output_ids: BTreeMap<usize, LosslessString>,
}

fn normalize_error(event: &JsonValue) -> JsonValue {
    let nested = get(event, "error")
        .filter(|value| !matches!(value, JsonValue::Null))
        .or_else(|| get(event, "response").and_then(|response| get(response, "error")));
    let field = |key| {
        [Some(event), nested]
            .into_iter()
            .flatten()
            .find_map(|value| {
                get(value, key)
                    .and_then(json::text)
                    .filter(|s| !s.is_empty())
            })
    };
    let message = field("message").or_else(|| nested.and_then(json::text));
    let status = [
        get(event, "status"),
        get(event, "status_code"),
        get(event, "code"),
        nested.and_then(|error| get(error, "code")),
    ]
    .into_iter()
    .flatten()
    .filter_map(json::number)
    .find(|n| (400.0..=599.0).contains(n) && n.fract() == 0.0);
    let mut code = field("code").or_else(|| {
        nested
            .and_then(|e| get(e, "type"))
            .and_then(json::text)
            .filter(|kind| *kind != "error" && (*kind != "api_error" || status.is_none()))
    });
    if code == Some("api_error")
        && message.is_some_and(|text| text.starts_with("Request validation error:"))
    {
        code = Some("invalid_request_error");
    }
    let mut normalized = json::object([("type", s("error"))]);
    if let Some(code) = code {
        json::set(&mut normalized, "code", s(code));
    }
    if let Some(status) = status {
        json::set(&mut normalized, "status", JsonValue::Number(status));
    }
    if let Some(message) = message {
        json::set(&mut normalized, "message", s(message));
    }
    if let Some(usage) = get(event, "response").and_then(|response| get(response, "usage")) {
        json::set(
            &mut normalized,
            "response",
            json::object([("usage", usage.clone())]),
        );
    }
    normalized
}

fn normalize_arguments(value: &mut JsonValue) {
    if let Some(args @ JsonValue::Object(_)) = get(value, "arguments") {
        let text = stringify_json(args);
        json::set(value, "arguments", s(text));
    }
}

fn optional_counts(fields: &mut JsonObject, keys: &[&str]) {
    for key in keys {
        let key = (*key).into();
        if fields
            .get(&key)
            .is_some_and(|value| !matches!(value, JsonValue::Number(_)))
        {
            fields.remove(&key);
        }
    }
}

/// xAI's Responses stream is a superset of OpenAI's, so a listed field can arrive with a type
/// the strict OpenAI validator rejects (for example a numeric `item_id` or an object `arguments`).
/// Normalize supported variants and drop ill-typed optional metadata before settlement;
/// unknown extra fields are already ignored by the validator.
fn tolerant(event: &JsonValue) -> JsonValue {
    let JsonValue::Object(fields) = event else {
        return event.clone();
    };
    let kind = get(event, "type");
    let mut event = if matches!(kind.and_then(json::text), Some("error" | "response.failed"))
        || kind.is_none() && get(event, "error").is_some_and(|e| !matches!(e, JsonValue::Null))
    {
        normalize_error(event)
    } else if kind.is_none()
        && fields
            .iter()
            .all(|(k, _)| matches!(k.as_str(), Some("message" | "error")))
    {
        return json::object([("type", s("ignored"))]);
    } else {
        event.clone()
    };
    if kind.and_then(json::text) == Some("response.function_call_arguments.done") {
        normalize_arguments(&mut event);
    }
    for key in ["delta", "text", "item_id", "refusal"] {
        if get(&event, key).is_some_and(|value| !matches!(value, JsonValue::String(_))) {
            event = json::remove(&event, &[key]);
        }
    }
    for key in ["code", "param", "message"] {
        if get(&event, key)
            .is_some_and(|value| !matches!(value, JsonValue::String(_) | JsonValue::Null))
        {
            event = json::remove(&event, &[key]);
        }
    }
    for key in ["content_index", "summary_index"] {
        if let Some(index) = get(&event, key)
            .and_then(json::text)
            .and_then(|s| s.parse::<u32>().ok())
        {
            json::set(&mut event, key, JsonValue::Number(index.into()));
        }
        if get(&event, key).is_some_and(|value| !matches!(value, JsonValue::Number(_))) {
            event = json::remove(&event, &[key]);
        }
    }
    if let Some(item) = get(&event, "item").cloned() {
        let item = tolerant_item(&item);
        json::set(&mut event, "item", item);
    }
    if let JsonValue::Object(fields) = &mut event
        && let Some(JsonValue::Object(response)) = fields.get_mut(&"response".into())
    {
        if let Some(JsonValue::Array(items)) = response.get_mut(&"output".into()) {
            for item in items {
                *item = tolerant_item(item);
            }
        }
        if let Some(JsonValue::Object(usage)) = response.get_mut(&"usage".into()) {
            optional_counts(usage, &["input_tokens", "output_tokens", "total_tokens"]);
            if let Some(JsonValue::Object(input)) = usage.get_mut(&"input_tokens_details".into()) {
                optional_counts(input, &["cached_tokens", "cache_write_tokens"]);
            }
            if let Some(JsonValue::Object(output)) = usage.get_mut(&"output_tokens_details".into())
            {
                optional_counts(output, &["reasoning_tokens"]);
            }
        }
    }
    event
}
/// Coerce a single output item so the strict item validator never trips on an xAI-only field type.
fn tolerant_item(item: &JsonValue) -> JsonValue {
    let JsonValue::Object(_) = item else {
        return item.clone();
    };
    let mut item = item.clone();
    if get(&item, "type").and_then(json::text) == Some("function_call") {
        normalize_arguments(&mut item);
    }
    for key in ["call_id", "name", "arguments", "status"] {
        if get(&item, key) == Some(&JsonValue::Null) {
            item = json::remove(&item, &[key]);
        }
    }
    for key in ["id", "container_id", "server_label"] {
        if get(&item, key).is_some_and(|value| !matches!(value, JsonValue::String(_))) {
            item = json::remove(&item, &[key]);
        }
    }
    for key in ["encrypted_content", "code", "result"] {
        if get(&item, key)
            .is_some_and(|value| !matches!(value, JsonValue::String(_) | JsonValue::Null))
        {
            item = json::remove(&item, &[key]);
        }
    }
    item
}
impl GrokParser {
    fn annotate(&self, mut events: Vec<Event>) -> Vec<Event> {
        let Some(model) = &self.model else {
            return events;
        };
        for event in &mut events {
            if let Event::Finish(finish) | Event::StepFinish { finish, .. } = event {
                finish.provider_metadata = Some(json::merge(
                    finish.provider_metadata.as_ref().unwrap_or(&json::empty()),
                    &json::object([("grok", json::object([("responseModel", model.clone())]))]),
                ));
            }
        }
        events
    }
}
impl StreamParser for GrokParser {
    fn push(&mut self, event: &JsonValue) -> Result<Vec<Event>, Error> {
        if let Some(model @ JsonValue::String(_)) =
            get(event, "response").and_then(|response| get(response, "model"))
        {
            self.model = Some(model.clone());
        }
        let mut frame = tolerant(event);
        if let Some(index) = crate::openai_options::safe_integer(get(event, "output_index")) {
            let kind = get(event, "type").and_then(json::text).unwrap_or_default();
            if kind == "response.output_item.added" {
                if let Some(id) = get(&frame, "item")
                    .and_then(|item| get(item, "id"))
                    .and_then(json::string)
                    .filter(|id| !id.is_empty())
                {
                    self.output_ids.insert(index, id.clone());
                }
            } else if (kind.starts_with("response.reasoning_")
                || kind.starts_with("response.output_text.")
                || kind.starts_with("response.refusal.")
                || kind.starts_with("response.content_part."))
                && let Some(id) = self.output_ids.get(&index)
            {
                json::set(&mut frame, "item_id", s(id.clone()));
            }
        }
        let events = self.inner.push(&frame)?;
        Ok(self.annotate(events))
    }
    fn finish(&mut self) -> Result<Vec<Event>, Error> {
        let events = self.inner.finish()?;
        Ok(self.annotate(events))
    }
    fn reported_usage(&self) -> Option<Usage> {
        self.inner.reported_usage()
    }
}
