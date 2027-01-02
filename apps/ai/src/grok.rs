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

pub fn is_route(id: &str) -> bool {
    matches!(id, ROUTE_ID | WEBSOCKET_ROUTE_ID)
}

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
    let mut route = responses_route(config.websocket);
    if let Some(url) = config.base_url {
        route.endpoint.base_url = url;
    }
    route.auth = Auth::bearer(config.credential);
    let mut model = route.model(id);
    model.defaults = config.defaults;
    model
}

pub fn responses_route(websocket: bool) -> Route {
    let mut route = Route::openai_responses();
    route.id = if websocket {
        WEBSOCKET_ROUTE_ID
    } else {
        ROUTE_ID
    }
    .into();
    route.endpoint.base_url = BASE_URL.into();
    route.protocol = Arc::new(GrokResponses);
    route.defaults.provider_options = Some(json::object([(
        "openai",
        json::object([
            ("store", JsonValue::Bool(false)),
            ("include", JsonValue::Array(vec![s(ENCRYPTED_REASONING)])),
        ]),
    )]));
    if websocket {
        let mut transport = JsonTransport::new(openai_responses::websocket_message);
        transport.http_fallback = true;
        route.transport = Transport::WebSocket(Arc::new(transport));
    }
    route
}

#[test]
fn grok_production_request_serializes_before_authorization_or_dispatch() {
    for websocket in [false, true] {
        let route = responses_route(websocket);
        let mut request = Request::new(route.model("grok-4.7"));
        request.generation.max_tokens = Some(1024.0);
        request.provider_options =
            Some(ycoding_schema::parse_json(r#"{"openai":{"reasoningEffort":"medium"}}"#).unwrap());
        let prepared = route.prepare(&request).unwrap();
        assert_eq!(prepared.url.as_str(), "https://api.x.ai/v1/responses");
        assert!(!prepared.headers.contains_key("authorization"));
        let wire = if websocket {
            openai_responses::websocket_message(&prepared.wire_body).unwrap()
        } else {
            ycoding_schema::parse_json(&prepared.encoded_body).unwrap()
        };
        let body: serde_json::Value = serde_json::from_str(&stringify_json(&wire)).unwrap();
        assert_eq!(body["model"], "grok-4.7");
        assert_eq!(body["max_output_tokens"], 1024);
        assert_eq!(body["reasoning"]["effort"], "medium");
        assert_eq!(body["store"], false);
        assert_eq!(body["include"][0], ENCRYPTED_REASONING);
        assert!(body.get("previous_response_id").is_none());
        if websocket {
            assert_eq!(body["type"], "response.create");
            assert!(body.get("stream").is_none());
        } else {
            assert_eq!(body["stream"], true);
        }
        for overlay in [
            r#"{"include":[]}"#,
            r#"{"store":true}"#,
            r#"{"context_management":[]}"#,
            r#"{"max_output_tokens":2048}"#,
        ] {
            request.http.body = Some(ycoding_schema::parse_json(overlay).unwrap());
            assert!(route.prepare(&request).is_err(), "{overlay}");
        }
    }
}

#[test]
fn grok_normalizes_invalid_client_tool_schema_grpc_error() {
    let event = ycoding_schema::parse_json(
        r#"{"type":"error","error":{"type":"api_error","message":"gRPC error: Failed to start sampling: [invalid_client_tool_schema] skill: tool parameter root must be an object type (root schema is an anyOf/oneOf union with a non-object branch)"}}"#,
    )
    .unwrap();
    let normalized = normalize_error(&event);
    assert_eq!(
        get(&normalized, "code").and_then(json::text),
        Some("invalid_request_error")
    );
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
        crate::grok_schema::project_request_body(&mut body)?;
        crate::grok_schema::validate_request_body(&body)?;
        Ok(body)
    }
    fn wire_body(&self, request: &Request, body: JsonValue) -> Result<JsonValue, Error> {
        if request.http.body.is_some() && self.lower(request)? != body {
            return Err(Error::invalid("Grok Responses fields cannot be overridden"));
        }
        if get(&body, "store") != Some(&JsonValue::Bool(false))
            || !get(&body, "include")
                .and_then(json::array)
                .is_some_and(|items| {
                    items
                        .iter()
                        .any(|value| json::text(value) == Some(ENCRYPTED_REASONING))
                })
            || get(&body, "previous_response_id").is_some()
        {
            return Err(Error::invalid("Grok requires stateless Responses"));
        }
        crate::grok_schema::validate_request_body(&body)?;
        Ok(body)
    }
    fn parser(&self, request: &Request) -> Box<dyn StreamParser> {
        Box::new(GrokParser {
            inner: OpenAIResponses.parser(request),
            response_id: None,
            sequence: None,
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
        for header in [
            "openai-beta",
            "chatgpt-account-id",
            "originator",
            "x-api-key",
        ] {
            headers.remove(header);
        }
        Ok(headers)
    }
}

struct GrokParser {
    inner: Box<dyn StreamParser>,
    response_id: Option<LosslessString>,
    sequence: Option<usize>,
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
    if matches!(code, None | Some("api_error"))
        && (status.is_none() || status == Some(400.0))
        && message.is_some_and(is_schema_or_request_validation_message)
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
        let usage = match usage {
            JsonValue::Object(fields) => {
                let mut fields = fields.clone();
                normalize_usage(&mut fields);
                Some(JsonValue::Object(fields))
            }
            JsonValue::Null => Some(JsonValue::Null),
            _ => None,
        };
        if let Some(usage) = usage {
            json::set(
                &mut normalized,
                "response",
                json::object([("usage", usage)]),
            );
        }
    }
    normalized
}

fn is_schema_or_request_validation_message(text: &str) -> bool {
    text.starts_with("Request validation error:")
        || text.contains("Invalid request content: Schema validation failed")
        || text.contains("[invalid_client_tool_schema]")
}

fn normalize_arguments(value: &mut JsonValue) {
    if let Some(args @ JsonValue::Object(_)) = get(value, "arguments") {
        let text = stringify_json(args);
        json::set(value, "arguments", s(text));
    }
}

#[test]
fn decimal_counts_keep_exact_measured_file_lengths() {
    let bytes = include_bytes!("grok.rs").len();
    let mut fields = JsonObject::new();
    fields.insert("bytes".into(), s(bytes.to_string()));
    optional_counts(&mut fields, &["bytes"]);
    assert_eq!(
        fields.get(&"bytes".into()),
        Some(&JsonValue::Number(bytes as f64))
    );
}

#[test]
#[ignore = "requires YCODING_TEST_GROK_USAGE, a redacted counters-only usage object"]
fn recorded_grok_usage_preserves_reported_counts() {
    let path = std::path::PathBuf::from(std::env::var_os("YCODING_TEST_GROK_USAGE").unwrap());
    assert!(path.is_absolute());
    let info = path.symlink_metadata().unwrap();
    assert!(info.is_file() && info.len() <= 65536);
    let bytes = std::fs::read_to_string(path).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&bytes).unwrap();
    let mut normalized = ycoding_schema::parse_json(&bytes).unwrap();
    let JsonValue::Object(fields) = &mut normalized else {
        panic!("expected a usage object");
    };
    normalize_usage(fields);
    let usage = crate::openai_shared::usage(&normalized, false, false, None);
    let counter = |path: &str| {
        let value = raw.pointer(path)?;
        let n = value.as_u64().or_else(|| {
            let s = value.as_str()?;
            let n = s.parse::<u64>().ok()?;
            (n.to_string() == s).then_some(n)
        })?;
        (n < 1 << 53).then_some(n as f64)
    };
    let input = counter("/input_tokens");
    let output = counter("/output_tokens");
    assert!(input.is_some() && output.is_some());
    assert_eq!(usage.input_tokens, input);
    assert_eq!(usage.output_tokens, output);
    assert_eq!(
        usage.cache_read_input_tokens,
        counter("/input_tokens_details/cached_tokens")
    );
    assert_eq!(
        usage.cache_write_input_tokens,
        counter("/input_tokens_details/cache_write_tokens")
    );
    assert_eq!(
        usage.reasoning_tokens,
        counter("/output_tokens_details/reasoning_tokens")
    );
    assert_eq!(
        usage.total_tokens,
        counter("/total_tokens").or_else(|| input.zip(output).map(|(a, b)| a + b))
    );
}

fn optional_counts(fields: &mut JsonObject, keys: &[&str]) {
    for key in keys {
        let key = (*key).into();
        let Some(value) = fields.get_mut(&key) else {
            continue;
        };
        if let JsonValue::String(text) = value
            && let Some(text) = text.as_str()
            && text.len() <= 16
            && (text == "0" || !text.starts_with('0'))
            && text.bytes().all(|byte| byte.is_ascii_digit())
            && let Ok(count) = text.parse::<u64>()
            && count <= 9_007_199_254_740_991
        {
            *value = JsonValue::Number(count as f64);
        }
        if crate::openai_options::safe_integer(Some(value)).is_none() {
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
    if let JsonValue::Object(fields) = &mut event {
        optional_counts(fields, &["output_index", "content_index", "summary_index"]);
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
            normalize_usage(usage);
        }
    }
    event
}

fn normalize_usage(usage: &mut JsonObject) {
    optional_counts(usage, &["input_tokens", "output_tokens", "total_tokens"]);
    if let Some(JsonValue::Object(input)) = usage.get_mut(&"input_tokens_details".into()) {
        optional_counts(input, &["cached_tokens", "cache_write_tokens"]);
    }
    if let Some(JsonValue::Object(output)) = usage.get_mut(&"output_tokens_details".into()) {
        optional_counts(output, &["reasoning_tokens"]);
    }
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
    fn check_item(&mut self, index: usize, id: &LosslessString) -> Result<(), Error> {
        if id.is_empty() || self.output_ids.entry(index).or_insert_with(|| id.clone()) != id {
            return Err(Error::output("Grok output item identity changed"));
        }
        Ok(())
    }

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
        if let Some(sequence) = get(event, "sequence_number") {
            let number = crate::openai_options::safe_integer(Some(sequence))
                .ok_or_else(|| Error::output("Invalid Grok event sequence"))?;
            if self.sequence.is_some_and(|previous| previous >= number) {
                return Err(Error::output("Out-of-order Grok event"));
            }
            self.sequence = Some(number);
        }
        for value in [
            get(event, "response_id"),
            get(event, "response").and_then(|response| get(response, "id")),
        ]
        .into_iter()
        .flatten()
        {
            let Some(id) = json::string(value).filter(|id| !id.is_empty()) else {
                return Err(Error::output("Grok response identity is invalid"));
            };
            if self.response_id.get_or_insert_with(|| id.clone()) != id {
                return Err(Error::output(
                    "Grok response identity changed during streaming",
                ));
            }
        }
        if let Some(model @ JsonValue::String(_)) =
            get(event, "response").and_then(|response| get(response, "model"))
        {
            self.model = Some(model.clone());
        }
        let mut frame = tolerant(event);
        if let Some(index) = crate::openai_options::safe_integer(get(&frame, "output_index")) {
            let kind = get(event, "type").and_then(json::text).unwrap_or_default();
            if matches!(
                kind,
                "response.output_item.added" | "response.output_item.done"
            ) {
                if let Some(id) = get(&frame, "item")
                    .and_then(|item| get(item, "id"))
                    .and_then(json::string)
                {
                    self.check_item(index, id)?;
                }
            } else if kind.starts_with("response.reasoning_")
                || kind.starts_with("response.output_text.")
                || kind.starts_with("response.refusal.")
                || kind.starts_with("response.content_part.")
                || kind.starts_with("response.function_call_arguments.")
            {
                if let Some(id) = get(&frame, "item_id").and_then(json::string) {
                    self.check_item(index, id)?;
                } else if let Some(id) = self.output_ids.get(&index) {
                    json::set(&mut frame, "item_id", s(id.clone()));
                }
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
