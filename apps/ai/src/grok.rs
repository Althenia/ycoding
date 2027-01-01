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
use std::sync::Arc;
use ycoding_schema::{JsonValue, LosslessString};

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
}
/// xAI's Responses stream is a superset of OpenAI's, so a listed field can arrive with a type
/// the strict OpenAI validator rejects (for example a numeric `item_id` or an object `arguments`).
/// Drop any listed key whose value has the wrong type before settlement so the event still parses;
/// unknown extra fields are already ignored by the validator.
fn tolerant(event: &JsonValue) -> JsonValue {
    let JsonValue::Object(_) = event else {
        return event.clone();
    };
    let mut event = event.clone();
    for key in ["type", "delta", "text", "item_id", "arguments", "refusal"] {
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
        if get(&event, key).is_some_and(|value| !matches!(value, JsonValue::Number(_))) {
            event = json::remove(&event, &[key]);
        }
    }
    if let Some(item) = get(&event, "item").cloned() {
        let item = tolerant_item(&item);
        json::set(&mut event, "item", item);
    }
    if let Some(response) = get(&event, "response").cloned()
        && let Some(JsonValue::Array(items)) = get(&response, "output").cloned()
    {
        let output = items.iter().map(tolerant_item).collect::<Vec<_>>();
        let mut response = response;
        json::set(&mut response, "output", JsonValue::Array(output));
        json::set(&mut event, "response", response);
    }
    event
}
/// Coerce a single output item so the strict item validator never trips on an xAI-only field type.
fn tolerant_item(item: &JsonValue) -> JsonValue {
    let JsonValue::Object(_) = item else {
        return item.clone();
    };
    let mut item = item.clone();
    for key in [
        "type",
        "id",
        "call_id",
        "name",
        "arguments",
        "status",
        "container_id",
        "server_label",
    ] {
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
        let events = self.inner.push(&tolerant(event))?;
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
