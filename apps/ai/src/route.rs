use crate::{
    Error,
    auth::{Auth, Input, ProviderAuth},
    framing::{Framing, Sse},
    json,
    llm::{Defaults, Event, Model, Request, Response, ResponseFormat, Usage},
    provider_error::{Failure, HttpContext, classify, rate_limit_details, retry_after_ms},
    websocket,
};
use cyper::Client;
use futures_util::StreamExt;
use http::{
    Method,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    fmt,
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;
use ycoding_schema::{JsonValue, LosslessString, parse_json, provider, stringify_json};

mod handoff;
pub use handoff::{
    Check as HandoffCheck, ContextWindow, Handoff, HandoffState, Inclusion, LanguageHandoff,
};
mod textual_tools;
use textual_tools::TextualReply;

pub trait StreamParser: Send {
    fn push(&mut self, event: &JsonValue) -> Result<Vec<Event>, Error>;
    fn finish(&mut self) -> Result<Vec<Event>, Error>;
    fn reported_usage(&self) -> Option<Usage> {
        None
    }
}
pub trait Protocol: Send + Sync {
    fn uses_mcp_tools(&self) -> bool {
        false
    }
    fn response_formats(&self) -> &'static [&'static str] {
        &[]
    }
    fn request_headers(&self, _request: &Request, headers: HeaderMap) -> Result<HeaderMap, Error> {
        Ok(headers)
    }
    fn response_headers(&self, _request: &Request, _headers: &HeaderMap) {}
    fn wire_body(&self, _request: &Request, body: JsonValue) -> Result<JsonValue, Error> {
        Ok(body)
    }
    fn dispatch<'a>(
        &'a self,
        executor: &'a Executor,
        prepared: &'a mut Prepared,
    ) -> Pin<Box<dyn Future<Output = Result<cyper::Response, Error>> + Send + 'a>> {
        Box::pin(async move { executor.execute(prepared).await })
    }
    fn id(&self) -> &'static str;
    fn lower(&self, request: &Request) -> Result<JsonValue, Error>;
    fn parser(&self, request: &Request) -> Box<dyn StreamParser>;
    fn terminal(&self, _event: &JsonValue) -> bool {
        false
    }
}
type Path = Arc<dyn Fn(&Request, &JsonValue) -> String + Send + Sync>;
#[derive(Clone)]
pub struct Endpoint {
    pub base_url: String,
    pub path: String,
    pub dynamic_path: Option<Path>,
    pub query: BTreeMap<String, String>,
}
impl Endpoint {
    pub fn new(base_url: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            path: path.into(),
            dynamic_path: None,
            query: BTreeMap::new(),
        }
    }
    pub fn render(&self, request: &Request, body: &JsonValue) -> Result<Url, Error> {
        let path = self
            .dynamic_path
            .as_ref()
            .map(|path| path(request, body))
            .unwrap_or_else(|| self.path.clone());
        let url = Url::parse(&format!("{}{path}", self.base_url.trim_end_matches('/')))
            .map_err(|_| Error::invalid("Invalid provider endpoint URL"))?;
        Ok(apply_query(
            url,
            self.query.iter().chain(request.http.query.iter()),
        ))
    }
}
#[derive(Clone)]
pub enum Transport {
    Http(Framing),
    WebSocket(Arc<websocket::JsonTransport>),
    Process(Arc<dyn ProcessAttempt>),
    Language(Arc<dyn LanguageAttempt>),
}
#[derive(Clone, Debug)]
pub struct ProcessInput {
    pub model: LosslessString,
    pub options: Option<JsonValue>,
    pub body: JsonValue,
    pub caller: Option<crate::llm::Caller>,
    pub current_user_inputs: Vec<usize>,
}
pub type AttemptFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<JsonValue>, Error>> + Send + 'a>>;
pub trait ProcessAttempt: Send + Sync {
    fn attempt(&self, input: ProcessInput) -> AttemptFuture<'_>;
    fn attempt_observed(
        &self,
        input: ProcessInput,
        _on_enqueue: Option<Box<dyn FnOnce() + Send>>,
    ) -> AttemptFuture<'_> {
        self.attempt(input)
    }
}
pub struct LanguageParts {
    rx: async_channel::Receiver<Result<JsonValue, Error>>,
    credits: Option<Arc<maitake_sync::Semaphore>>,
}
impl LanguageParts {
    pub fn new(rx: async_channel::Receiver<Result<JsonValue, Error>>) -> Self {
        Self { rx, credits: None }
    }
    pub fn with_credits(
        rx: async_channel::Receiver<Result<JsonValue, Error>>,
        credits: Arc<maitake_sync::Semaphore>,
    ) -> Self {
        Self {
            rx,
            credits: Some(credits),
        }
    }
    pub async fn recv(&self) -> Option<Result<JsonValue, Error>> {
        let item = self.rx.recv().await.ok()?;
        if let Some(credits) = &self.credits {
            credits.add_permits(1);
        }
        Some(item)
    }
}
impl From<async_channel::Receiver<Result<JsonValue, Error>>> for LanguageParts {
    fn from(rx: async_channel::Receiver<Result<JsonValue, Error>>) -> Self {
        Self::new(rx)
    }
}
pub type LanguageFuture<'a> =
    Pin<Box<dyn Future<Output = Result<LanguageParts, Error>> + Send + 'a>>;
pub trait LanguageAttempt: Send + Sync {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_>;
    fn attempt_observed(
        &self,
        input: ProcessInput,
        handoff: LanguageHandoff,
    ) -> LanguageFuture<'_> {
        Box::pin(async move {
            handoff.validate().await?;
            self.attempt(input).await
        })
    }
}
#[derive(Clone)]
pub struct Route {
    pub id: String,
    pub provider: provider::Id,
    pub provider_metadata_key: Option<String>,
    pub protocol: Arc<dyn Protocol>,
    pub endpoint: Endpoint,
    pub auth: Auth,
    pub transport: Transport,
    pub headers: BTreeMap<String, String>,
    pub defaults: Defaults,
}
impl Route {
    pub fn openai_chat() -> Self {
        Self {
            id: "openai-chat".into(),
            provider: provider::Id("openai".into()),
            provider_metadata_key: Some("openai".into()),
            protocol: Arc::new(crate::openai_chat::OpenAIChat),
            endpoint: Endpoint::new("https://api.openai.com/v1", "/chat/completions"),
            auth: Auth::None,
            transport: Transport::Http(Framing::Sse),
            headers: BTreeMap::new(),
            defaults: Defaults::default(),
        }
    }
    pub fn openai_responses() -> Self {
        Self {
            id: "openai-responses".into(),
            provider: provider::Id("openai".into()),
            provider_metadata_key: Some("openai".into()),
            protocol: Arc::new(crate::openai_responses::OpenAIResponses),
            endpoint: Endpoint::new("https://api.openai.com/v1", "/responses"),
            auth: Auth::None,
            transport: Transport::Http(Framing::Sse),
            headers: BTreeMap::new(),
            defaults: Defaults {
                provider_options: Some(json::object([(
                    "openai",
                    json::object([("store", JsonValue::Bool(false))]),
                )])),
                ..Defaults::default()
            },
        }
    }
    pub fn openai_responses_websocket() -> Self {
        let mut route = Self::openai_responses();
        route.id = "openai-responses-websocket".into();
        route.transport =
            Transport::WebSocket(Arc::new(crate::openai_responses::websocket_transport()));
        route
    }
    pub fn anthropic() -> Self {
        Self {
            id: "anthropic-messages".into(),
            provider: provider::Id("anthropic".into()),
            provider_metadata_key: Some("anthropic".into()),
            protocol: Arc::new(crate::anthropic::AnthropicMessages),
            endpoint: Endpoint::new("https://api.anthropic.com/v1", "/messages"),
            auth: Auth::None,
            transport: Transport::Http(Framing::Sse),
            headers: BTreeMap::from([("anthropic-version".into(), "2023-06-01".into())]),
            defaults: Defaults::default(),
        }
    }
    pub fn anthropic_provider(auth: ProviderAuth) -> Self {
        let mut route = Self::anthropic();
        route.auth = auth.apply();
        route
    }
    pub fn anthropic_compatible(
        base_url: impl Into<String>,
        provider: Option<provider::Id>,
        auth: ProviderAuth,
    ) -> Result<Self, Error> {
        let base_url = base_url.into();
        if base_url.is_empty() {
            return Err(Error::invalid(
                "Anthropic-compatible providers require a baseURL",
            ));
        }
        let mut route = Self::anthropic();
        route.provider = provider.unwrap_or_else(|| provider::Id("anthropic-compatible".into()));
        route.endpoint.base_url = base_url;
        route.auth = auth.apply();
        Ok(route)
    }
    pub fn model(&self, id: impl Into<LosslessString>) -> Model {
        Model {
            id: id.into(),
            provider: self.provider.clone(),
            route: Arc::new(self.clone()),
            defaults: Defaults::default(),
            tool_schema: None,
            supports_temperature: true,
        }
    }
    pub(crate) fn is_antigravity_acp(&self, request: &Request) -> bool {
        self.id == "antigravity-acp"
            && self.provider.0.as_str() == Some("antigravity")
            && request.model.provider.0.as_str() == Some("antigravity")
            && matches!(self.transport, Transport::Language(_))
            && self.protocol.id() == "ai-sdk"
            && matches!(self.auth, Auth::None)
            && self.headers.is_empty()
            && self.endpoint.base_url == "https://api.openai.com/v1"
            && self.endpoint.path == "/chat/completions"
            && self.endpoint.dynamic_path.is_none()
            && self.endpoint.query.is_empty()
    }
    pub(crate) fn wire_body(
        &self,
        request: &Request,
        body: &JsonValue,
    ) -> Result<JsonValue, Error> {
        let wire_body = if let Some(overlay) = &request.http.body {
            let JsonValue::Object(fields) = overlay else {
                return Err(Error::invalid("http.body must be a JSON object"));
            };
            let direct = crate::openai_responses::direct(request);
            let forbidden: Vec<_> = fields
                .iter()
                .filter_map(|(key, value)| {
                    key.as_str().filter(|key| {
                        PROTOCOL_BODY_OVERLAY_DENYLIST.contains(key)
                            || direct
                                && matches!(*key, "store" | "previous_response_id")
                                && json::get(body, key) != Some(value)
                    })
                })
                .collect();
            if !forbidden.is_empty() {
                return Err(Error::invalid(format!(
                    "http.body cannot overlay protocol-owned field(s): {}",
                    forbidden.join(", ")
                )));
            }
            if !matches!(body, JsonValue::Object(_)) {
                return Err(Error::invalid(
                    "http.body can only overlay JSON object request bodies",
                ));
            }
            json::merge(body, overlay)
        } else {
            body.clone()
        };
        self.protocol.wire_body(request, wire_body)
    }
    pub fn prepare(&self, request: &Request) -> Result<Prepared, Error> {
        let antigravity = self.provider.0.as_str() == Some("antigravity")
            || request.model.provider.0.as_str() == Some("antigravity");
        if (antigravity && !self.is_antigravity_acp(request))
            || self.provider.is_retired_route()
            || request.model.provider.is_retired_route()
        {
            return Err(Error::invalid(provider::RETIRED_DIAGNOSTIC));
        }
        let mut request = request.resolved();
        crate::cache::apply(&mut request);
        let format = match &request.response_format {
            Some(ResponseFormat::Json(_)) => Some("json"),
            Some(ResponseFormat::Tool(_)) => Some("tool"),
            _ => None,
        };
        if let Some(format) = format
            && !self.protocol.response_formats().contains(&format)
        {
            return Err(Error::invalid(format!(
                "Route {} does not support provider-enforced {format} response format",
                self.id
            )));
        }
        let body = self.protocol.lower(&request)?;
        let wire_body = self.wire_body(&request, &body)?;
        let encoded_body = stringify_json(&wire_body);
        let url = self.endpoint.render(&request, &body)?;
        let headers = request_headers(self.headers.iter().chain(request.http.headers.iter()))?;
        let mut headers = self.auth.apply(Input {
            method: "POST",
            url: url.as_str(),
            body: &encoded_body,
            headers,
        })?;
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let headers = self.protocol.request_headers(&request, headers)?;
        Ok(Prepared {
            id: request.id.clone().unwrap_or_else(|| "request".into()),
            route: self.id.clone(),
            protocol: self.protocol.id(),
            body,
            wire_body,
            url,
            headers,
            encoded_body,
            request,
            handoff: Handoff::default(),
        })
    }
}
const PROTOCOL_BODY_OVERLAY_DENYLIST: &[&str] = &[
    "anthropic_version",
    "content",
    "contents",
    "frequencyPenalty",
    "frequency_penalty",
    "generationConfig",
    "inferenceConfig",
    "input",
    "maxTokens",
    "max_tokens",
    "messages",
    "model",
    "presencePenalty",
    "presence_penalty",
    "responseFormat",
    "response_format",
    "seed",
    "stop",
    "stopSequences",
    "stop_sequences",
    "stream",
    "streamOptions",
    "stream_options",
    "system",
    "systemInstruction",
    "system_instruction",
    "temperature",
    "thinking",
    "toolChoice",
    "toolConfig",
    "tool_choice",
    "tool_config",
    "tools",
    "topK",
    "topP",
    "top_k",
    "top_p",
];
pub(crate) fn apply_query<'a>(
    mut url: Url,
    values: impl Iterator<Item = (&'a String, &'a String)>,
) -> Url {
    let values: BTreeMap<_, _> = values.collect();
    for (key, value) in values {
        let mut query: Vec<_> = url
            .query_pairs()
            .filter(|(name, _)| name != key.as_str())
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        query.push((key.clone(), value.clone()));
        url.query_pairs_mut().clear().extend_pairs(query);
    }
    url
}
pub(crate) fn request_headers<'a>(
    values: impl Iterator<Item = (&'a String, &'a String)>,
) -> Result<HeaderMap, Error> {
    let mut headers = HeaderMap::new();
    for (name, value) in values {
        headers.insert(
            HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| Error::invalid("Invalid provider header name"))?,
            HeaderValue::from_str(value)
                .map_err(|_| Error::invalid("Invalid provider header value"))?,
        );
    }
    Ok(headers)
}
pub struct Prepared {
    pub id: LosslessString,
    pub route: String,
    pub protocol: &'static str,
    pub body: JsonValue,
    pub wire_body: JsonValue,
    pub url: Url,
    pub headers: HeaderMap,
    pub encoded_body: String,
    pub(crate) request: Request,
    pub(crate) handoff: Handoff,
}
impl fmt::Debug for Prepared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prepared")
            .field("route", &self.route)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptPhase {
    Started,
    Succeeded,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptStage {
    Request,
    Stream,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Attempt {
    pub request_id: LosslessString,
    pub route_id: String,
    pub transport: &'static str,
    pub attempt: u32,
    pub phase: AttemptPhase,
    pub stage: Option<AttemptStage>,
    pub time_ms: u128,
    pub elapsed_ms: Option<u128>,
    pub status: Option<u16>,
    pub failure: Option<&'static str>,
}
pub type Observer = Arc<dyn Fn(Attempt) -> Result<(), ()> + Send + Sync>;
pub(crate) struct Tracker {
    base: Attempt,
    observer: Option<Observer>,
    started: Instant,
    settled: bool,
}
impl Tracker {
    pub(crate) fn new(
        prepared: &Prepared,
        transport: &'static str,
        observer: Option<Observer>,
    ) -> Self {
        let base = Attempt {
            request_id: prepared.id.clone(),
            route_id: prepared.route.clone(),
            transport,
            attempt: 1,
            phase: AttemptPhase::Started,
            stage: if transport == "http-json" {
                Some(AttemptStage::Request)
            } else {
                None
            },
            time_ms: now_ms(),
            elapsed_ms: None,
            status: None,
            failure: None,
        };
        let tracker = Self {
            base,
            observer,
            started: Instant::now(),
            settled: false,
        };
        tracker.observe(tracker.base.clone());
        tracker
    }
    fn observe(&self, attempt: Attempt) {
        if let Some(observer) = &self.observer {
            let _ = observer(attempt);
        }
    }
    pub(crate) fn settle(&mut self, success: bool, stream: bool, status: Option<u16>) {
        if self.settled {
            return;
        }
        self.settled = true;
        let mut attempt = self.base.clone();
        attempt.phase = if success {
            AttemptPhase::Succeeded
        } else {
            AttemptPhase::Failed
        };
        attempt.time_ms = now_ms();
        if attempt.transport == "http-json" {
            attempt.stage = Some(if stream {
                AttemptStage::Stream
            } else {
                AttemptStage::Request
            });
            attempt.elapsed_ms = Some(self.started.elapsed().as_millis());
        }
        attempt.status = status;
        attempt.failure = if success {
            None
        } else if stream {
            Some("response-read")
        } else {
            Some("request")
        };
        self.observe(attempt);
    }
}
fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
impl Drop for Tracker {
    fn drop(&mut self) {
        self.settle(false, false, None);
    }
}
thread_local! {
    static AI_CLIENTS: RefCell<HashMap<u64, Client>> = RefCell::new(HashMap::new());
}

static NEXT_AI_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

type ClientFactory = Arc<dyn Fn() -> Result<Client, Error> + Send + Sync>;

pub struct Executor {
    client: ClientFactory,
    pub observer: Option<Observer>,
    pub request_timeout: Option<Duration>,
    pub read_timeout: Option<Duration>,
}
pub(crate) async fn timeout_send<F: Future>(
    duration: Duration,
    future: F,
) -> Result<F::Output, ()> {
    let mut timer = compio::runtime::spawn(compio::time::sleep(duration));
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(output) = future.as_mut().poll(cx) {
            return std::task::Poll::Ready(Ok(output));
        }
        if Pin::new(&mut timer).poll(cx).is_ready() {
            return std::task::Poll::Ready(Err(()));
        }
        std::task::Poll::Pending
    })
    .await
}
impl Executor {
    pub fn new(client: Client) -> Self {
        Self {
            client: Arc::new(move || Ok(client.clone())),
            observer: None,
            request_timeout: None,
            read_timeout: Some(Duration::from_secs(600)),
        }
    }
    pub fn default_http() -> Self {
        Self::from_factory(Self::http_client)
    }
    pub fn from_factory<F>(factory: F) -> Self
    where
        F: Fn() -> Result<Client, Error> + Send + Sync + 'static,
    {
        let id = NEXT_AI_CLIENT_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            client: Arc::new(move || {
                if let Some(client) = AI_CLIENTS.with(|clients| clients.borrow().get(&id).cloned())
                {
                    return Ok(client);
                }
                let client = factory()?;
                AI_CLIENTS.with(|clients| {
                    clients.borrow_mut().insert(id, client.clone());
                });
                Ok(client)
            }),
            observer: None,
            request_timeout: None,
            read_timeout: Some(Duration::from_secs(600)),
        }
    }
    pub fn client(&self) -> Result<Client, Error> {
        (self.client)()
    }
    pub fn http_client() -> Result<Client, Error> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        Client::builder()
            .use_rustls_default()
            .redirect(cyper::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| Error::transport("Failed to construct HTTP client", "client"))
    }
    pub async fn execute(&self, prepared: &Prepared) -> Result<cyper::Response, Error> {
        Box::pin(self.execute_http_inner(
            &prepared.url,
            &prepared.headers,
            Method::POST,
            prepared.encoded_body.as_bytes().to_vec(),
            Some(prepared),
        ))
        .await
    }
    pub(crate) async fn execute_http(
        &self,
        url: &Url,
        request_headers: &HeaderMap,
        method: Method,
        body: Vec<u8>,
    ) -> Result<cyper::Response, Error> {
        Box::pin(self.execute_http_inner(url, request_headers, method, body, None)).await
    }
    async fn execute_http_inner(
        &self,
        url: &Url,
        request_headers: &HeaderMap,
        method: Method,
        body: Vec<u8>,
        prepared: Option<&Prepared>,
    ) -> Result<cyper::Response, Error> {
        let mut headers = request_headers.clone();
        headers.insert("connection", HeaderValue::from_static("close"));
        let client = self.client()?;
        let request = client
            .request(method.clone(), url.clone())
            .map_err(|_| Error::invalid("Invalid provider HTTP request"))?
            .headers(headers)
            .body(body)
            .build();
        let started = std::time::Instant::now();
        let diagnostic_method = match method.as_str() {
            "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS" => method.as_str(),
            _ => "REDACTED",
        };
        if let Some(prepared) = prepared {
            prepared.handoff.send(prepared, None).await?;
        }
        let send = Box::pin(client.execute(request));
        let response = match self.request_timeout.or(self.read_timeout) {
            Some(limit) => match timeout_send(limit, send).await {
                Ok(result) => result,
                Err(()) => Err(cyper::Error::Timeout),
            },
            None => send.await,
        }
        .map_err(|error| {
            let mut error = cyper_error(&error, false);
            error.http = Some(Box::new(http_context(&method, url, request_headers, None)));
            tracing::debug!(
                method = diagnostic_method,
                duration_ms = started.elapsed().as_millis() as u64,
                kind = error.transport_kind,
                status = error.status,
                "provider HTTP failure"
            );
            error
        })?;
        tracing::debug!(
            method = diagnostic_method,
            http_version = ?response.version(),
            status = response.status().as_u16(),
            duration_ms = started.elapsed().as_millis() as u64,
            "provider HTTP response"
        );
        if response.status().is_success() {
            if let Some(prepared) = prepared {
                prepared
                    .request
                    .model
                    .route
                    .protocol
                    .response_headers(&prepared.request, response.headers());
            }
            return Ok(response);
        }
        if let Some(prepared) = prepared
            && response.status().is_client_error()
        {
            prepared.handoff.rejected();
        }
        let status = response.status().as_u16();
        let response_headers = response.headers().clone();
        let text = Box::pin(response.text());
        let raw = match self.read_timeout {
            Some(limit) => match timeout_send(limit, text).await {
                Ok(result) => result,
                Err(()) => Err(cyper::Error::Timeout),
            },
            None => text.await,
        };
        let read_failure = raw.as_ref().err().map(|error| cyper_error(error, true));
        Err(classify_http_error(
            &method,
            url,
            request_headers,
            status,
            &response_headers,
            raw.ok(),
            read_failure,
        ))
    }
    pub async fn stream(&self, request: &Request) -> Result<EventStream, Error> {
        self.stream_observed(request, Handoff::default()).await
    }
    pub async fn stream_observed(
        &self,
        request: &Request,
        handoff: Handoff,
    ) -> Result<EventStream, Error> {
        let mut prepared = request.model.route.prepare(request)?;
        prepared.handoff = handoff;
        let parser = prepared
            .request
            .model
            .route
            .protocol
            .parser(&prepared.request);
        let textual = TextualReply::new(&prepared.request);
        match &prepared.request.model.route.transport {
            Transport::Language(attempt) => {
                let users = prepared
                    .request
                    .messages
                    .iter()
                    .filter(|message| message.role == crate::llm::Role::User);
                let current_user_inputs = if prepared.request.caller.is_none() {
                    users.count().checked_sub(1).into_iter().collect()
                } else {
                    users
                        .enumerate()
                        .filter_map(|(index, message)| {
                            message
                                .id
                                .as_ref()
                                .filter(|id| prepared.request.current_input_ids.contains(id))?;
                            Some(index)
                        })
                        .collect()
                };
                let input = ProcessInput {
                    model: prepared.request.model.id.clone(),
                    options: prepared.request.model.defaults.provider_options.clone(),
                    body: prepared.body.clone(),
                    caller: prepared.request.caller.clone(),
                    current_user_inputs,
                };
                let handoff = prepared.handoff.language(&prepared.request);
                let parts =
                    attempt
                        .attempt_observed(input, handoff)
                        .await
                        .map_err(|mut error| {
                            error.message = redact(&error.message, &prepared);
                            error
                        })?;
                Ok(EventStream {
                    transport: StreamTransport::Language(parts),
                    parser,
                    frames: VecDeque::new(),
                    events: VecDeque::new(),
                    pending_calls: Vec::new(),
                    terminal: false,
                    ended: false,
                    textual,
                    redaction: prepared,
                })
            }
            Transport::Process(attempt) => {
                let input = ProcessInput {
                    model: prepared.request.model.id.clone(),
                    options: prepared.request.model.defaults.provider_options.clone(),
                    body: prepared.body.clone(),
                    caller: prepared.request.caller.clone(),
                    current_user_inputs: Vec::new(),
                };
                prepared.handoff.validate().await?;
                let frames = attempt
                    .attempt_observed(input, prepared.handoff.on_enqueue())
                    .await
                    .map_err(|mut error| {
                        error.message = redact(&error.message, &prepared);
                        error
                    })?;
                Ok(EventStream {
                    transport: StreamTransport::Buffered,
                    parser,
                    frames: frames
                        .into_iter()
                        .map(|frame| Ok(Frame::Json(frame)))
                        .collect(),
                    events: VecDeque::new(),
                    pending_calls: Vec::new(),
                    terminal: false,
                    ended: false,
                    textual,
                    redaction: prepared,
                })
            }
            Transport::Http(Framing::Sse) => self.stream_sse(prepared, parser, textual).await,
            Transport::WebSocket(transport) => {
                let connection = match transport
                    .open_with_timeout(
                        &prepared,
                        self.observer.clone(),
                        self.request_timeout.or(self.read_timeout),
                    )
                    .await
                {
                    Ok(connection) => connection,
                    Err(error)
                        if transport.http_fallback
                            && prepared.handoff.state().sends == 0
                            && websocket::http_fallback(&error) =>
                    {
                        return self.stream_sse(prepared, parser, textual).await;
                    }
                    Err(error) => return Err(error),
                };
                Ok(EventStream {
                    transport: StreamTransport::WebSocket {
                        connection,
                        read_timeout: self.read_timeout,
                    },
                    parser,
                    frames: VecDeque::new(),
                    events: VecDeque::new(),
                    pending_calls: Vec::new(),
                    terminal: false,
                    ended: false,
                    textual,
                    redaction: prepared,
                })
            }
        }
    }
    async fn stream_sse(
        &self,
        mut prepared: Prepared,
        parser: Box<dyn StreamParser>,
        textual: TextualReply,
    ) -> Result<EventStream, Error> {
        let mut tracker = Tracker::new(&prepared, "http-json", self.observer.clone());
        let protocol = prepared.request.model.route.protocol.clone();
        let response = match protocol.dispatch(self, &mut prepared).await {
            Ok(response) => response,
            Err(error) => {
                tracker.settle(false, false, None);
                return Err(error);
            }
        };
        let status = response.status().as_u16();
        Ok(EventStream {
            transport: StreamTransport::Http {
                response: Box::new(response),
                decoder: Sse::new(prepared.protocol == "openai-chat"),
                tracker,
                status,
                read_timeout: self.read_timeout,
            },
            parser,
            frames: VecDeque::new(),
            events: VecDeque::new(),
            pending_calls: Vec::new(),
            terminal: false,
            ended: false,
            textual,
            redaction: prepared,
        })
    }
    pub async fn generate(&self, request: &Request) -> Result<Response, Error> {
        let mut stream = self.stream(request).await?;
        let mut events = Vec::new();
        while let Some(event) = stream.next().await? {
            events.push(event);
        }
        Response::from_events(events)
    }
    pub async fn generate_object(
        &self,
        request: &Request,
        schema: JsonValue,
    ) -> Result<(JsonValue, Response), Error> {
        let mut request = request.clone();
        request.tools = vec![crate::llm::ToolDefinition {
            name: "generate_object".into(),
            description: "Return the structured result by calling this tool.".into(),
            input_schema: schema,
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        }];
        request.tool_choice = Some(crate::llm::ToolChoice::Tool("generate_object".into()));
        let response = self.generate(&request).await?;
        let value = response
            .events
            .iter()
            .find_map(|event| match event {
                Event::ToolCall(call) if call.name.as_str() == Some("generate_object") => {
                    Some(call.input.clone())
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::output(
                    "generateObject: model did not call the forced `generate_object` tool",
                )
            })?;
        Ok((value, response))
    }
}
enum Frame {
    Sse(String),
    Json(JsonValue),
}
enum StreamTransport {
    Done,
    Buffered,
    Http {
        response: Box<cyper::Response>,
        decoder: Sse,
        tracker: Tracker,
        status: u16,
        read_timeout: Option<Duration>,
    },
    WebSocket {
        connection: websocket::Connection,
        read_timeout: Option<Duration>,
    },
    Language(LanguageParts),
}
pub struct EventStream {
    transport: StreamTransport,
    parser: Box<dyn StreamParser>,
    frames: VecDeque<Result<Frame, Error>>,
    events: VecDeque<Event>,
    pending_calls: Vec<Event>,
    terminal: bool,
    ended: bool,
    textual: TextualReply,
    redaction: Prepared,
}
impl EventStream {
    pub fn transport_name(&self) -> &'static str {
        match self.transport {
            StreamTransport::WebSocket { .. } => "websocket-json",
            StreamTransport::Http { .. } => "http-sse",
            StreamTransport::Language(_) => "language",
            StreamTransport::Buffered => "buffered",
            StreamTransport::Done => "done",
        }
    }

    pub fn reported_usage(&self) -> Option<Usage> {
        self.parser.reported_usage()
    }

    pub async fn next(&mut self) -> Result<Option<Event>, Error> {
        let mut result = self.next_inner().await;
        if let Ok(Some(event)) = &result {
            self.redaction.handoff.received(event);
        }
        if let Err(error) = &mut result {
            if let StreamTransport::Http {
                response, tracker, ..
            } = &self.transport
            {
                let mut secrets = secrets(&self.redaction);
                secrets.extend(response_secrets(response.headers()));
                error.message = redact_with(&error.message, &secrets);
                error.code = error.code.take().map(|code| redact_with(&code, &secrets));
                let fallback_request_id = error
                    .provider_metadata
                    .as_deref()
                    .and_then(|value| json::get(value, "anthropic"))
                    .and_then(|value| json::get(value, "requestId"))
                    .and_then(json::text)
                    .map(|id| redact_with(id, &secrets));
                error.http.get_or_insert_with(|| {
                    let mut context = http_context(
                        &Method::POST,
                        &self.redaction.url,
                        &self.redaction.headers,
                        Some(response),
                    );
                    if context.request_id.is_none() {
                        context.request_id = fallback_request_id;
                    }
                    Box::new(context)
                });
                tracing::debug!(
                    protocol = self.redaction.protocol,
                    http_version = ?response.version(),
                    status = response.status().as_u16(),
                    duration_ms = tracker.started.elapsed().as_millis() as u64,
                    reason = ?error.reason,
                    kind = error.transport_kind,
                    "provider stream failure"
                );
            } else {
                error.message = redact(&error.message, &self.redaction);
                error.code = error.code.take().map(|code| redact(&code, &self.redaction));
            }
            self.ended = true;
            self.events.clear();
            self.frames.clear();
            self.pending_calls.clear();
            self.transport = StreamTransport::Done;
        }
        result
    }
    async fn next_inner(&mut self) -> Result<Option<Event>, Error> {
        loop {
            if let Some(event) = self.events.pop_front() {
                if self.terminal {
                    return Err(Error::output(
                        "Provider emitted an event after the terminal event",
                    ));
                }
                if event.terminal() {
                    self.terminal = true;
                }
                return Ok(Some(event));
            }
            if self.ended {
                self.transport = StreamTransport::Done;
                return Ok(None);
            }
            if let Some(frame) = self.frames.pop_front() {
                let frame = match frame? {
                    Frame::Sse(frame) => parse_json(&frame)
                        .map_err(|_| Error::output("Invalid provider stream event"))?,
                    Frame::Json(frame) => frame,
                };
                let terminal = self.redaction.request.model.route.protocol.terminal(&frame);
                let events = self.parser.push(&frame)?;
                self.queue_events(events)?;
                if terminal {
                    self.frames.clear();
                    let events = self.parser.finish()?;
                    self.queue_events(events)?;
                    self.ended = true;
                }
                continue;
            }
            match &mut self.transport {
                StreamTransport::Done => return Ok(None),
                StreamTransport::Buffered => {}
                StreamTransport::Http {
                    response,
                    decoder,
                    tracker,
                    status,
                    read_timeout,
                } => {
                    let bytes = if decoder.done() {
                        None
                    } else {
                        let next = match *read_timeout {
                            Some(limit) => match timeout_send(limit, response.next()).await {
                                Ok(item) => item.transpose(),
                                Err(()) => Err(cyper::Error::Timeout),
                            },
                            None => response.next().await.transpose(),
                        };
                        match next {
                            Ok(bytes) => bytes,
                            Err(error) => {
                                tracker.settle(false, true, Some(*status));
                                return Err(cyper_error(&error, true));
                            }
                        }
                    };
                    if let Some(bytes) = bytes {
                        self.frames.extend(
                            decoder
                                .push(&bytes)
                                .into_iter()
                                .map(|frame| frame.map(Frame::Sse)),
                        );
                        continue;
                    }
                    let result = decoder.finish();
                    tracker.settle(result.is_ok(), true, Some(*status));
                    result?;
                }
                StreamTransport::Language(parts) => {
                    if let Some(part) = parts.recv().await {
                        self.frames.push_back(part.map(Frame::Json));
                        continue;
                    }
                }
                StreamTransport::WebSocket {
                    connection,
                    read_timeout,
                } => {
                    let next = match *read_timeout {
                        Some(limit) => match timeout_send(limit, connection.next()).await {
                            Ok(item) => item,
                            Err(()) => Err(Error::transport(
                                "Provider WebSocket response read timed out",
                                "ETIMEDOUT",
                            )),
                        },
                        None => connection.next().await,
                    }?;
                    if let Some(frame) = next {
                        self.frames.push_back(
                            parse_json(&frame)
                                .map(Frame::Json)
                                .map_err(|_| Error::output("Invalid provider stream event")),
                        );
                        continue;
                    }
                }
            }
            let events = self.parser.finish()?;
            self.queue_events(events)?;
            self.ended = true;
            if !self.terminal && self.events.is_empty() {
                return Err(Error::missing_terminal());
            }
        }
    }

    fn queue_events(&mut self, events: Vec<Event>) -> Result<(), Error> {
        for event in events {
            for event in self.textual.event(event, &self.redaction.request)? {
                match &event {
                    Event::ToolCall(call) if call.provider_executed != Some(true) => {
                        self.pending_calls.push(event);
                        continue;
                    }
                    Event::ToolInputError { .. } => {
                        self.pending_calls.push(event);
                        continue;
                    }
                    Event::Finish(finish) => {
                        use crate::llm::FinishReason;
                        self.events
                            .extend(self.pending_calls.drain(..).filter(|call| {
                                matches!(
                                    finish.reason,
                                    FinishReason::Stop | FinishReason::ToolCalls
                                ) || finish.reason == FinishReason::Length
                                    && matches!(call, Event::ToolInputError { .. })
                            }));
                    }
                    _ => (),
                }
                self.events.push_back(event);
            }
        }
        Ok(())
    }
}

impl Drop for StreamTransport {
    fn drop(&mut self) {
        if let StreamTransport::Http {
            tracker, status, ..
        } = self
        {
            tracker.settle(true, true, Some(*status));
        }
    }
}
fn source_transport_kind(
    error: &(dyn std::error::Error + 'static),
) -> Result<Option<&'static str>, crate::provider_error::Reason> {
    use std::io::ErrorKind;
    let mut current = Some(error);
    let mut transient = None;
    for _ in 0..64 {
        let Some(error) = current else {
            break;
        };
        if let Some(error) = error.downcast_ref::<Error>() {
            use crate::provider_error::Reason;
            if matches!(
                error.reason,
                Reason::Interrupted
                    | Reason::InvalidRequest
                    | Reason::Authentication
                    | Reason::QuotaExceeded
                    | Reason::ContentPolicy
                    | Reason::InvalidProviderOutput
            ) {
                return Err(error.reason);
            }
        }
        if let Some(error) = error.downcast_ref::<h2::Error>()
            && matches!(
                error.reason(),
                Some(
                    h2::Reason::NO_ERROR
                        | h2::Reason::CANCEL
                        | h2::Reason::REFUSED_STREAM
                        | h2::Reason::STREAM_CLOSED
                        | h2::Reason::INTERNAL_ERROR
                )
            )
        {
            transient = transient.or(Some("Http2StreamClosed"));
        }
        if let Some(error) = error.downcast_ref::<std::io::Error>() {
            let kind = match error.kind() {
                ErrorKind::InvalidInput
                | ErrorKind::InvalidData
                | ErrorKind::PermissionDenied
                | ErrorKind::Unsupported => {
                    return Err(crate::provider_error::Reason::InvalidRequest);
                }
                ErrorKind::ConnectionReset => Some("ECONNRESET"),
                ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
                ErrorKind::TimedOut => Some("ETIMEDOUT"),
                ErrorKind::BrokenPipe => Some("EPIPE"),
                ErrorKind::NetworkUnreachable => Some("ENETUNREACH"),
                ErrorKind::HostUnreachable => Some("EHOSTUNREACH"),
                ErrorKind::ConnectionAborted
                | ErrorKind::NotConnected
                | ErrorKind::UnexpectedEof => Some("ConnectionClosed"),
                _ => None,
            };
            transient = transient.or(kind);
        }
        current = if let Some(error) = error.downcast_ref::<std::io::Error>() {
            error
                .get_ref()
                .map(|source| source as &(dyn std::error::Error + 'static))
                .or_else(|| std::error::Error::source(error))
        } else {
            error.source()
        };
    }
    Ok(transient)
}

fn cyper_error(error: &cyper::Error, read: bool) -> Error {
    if matches!(
        error,
        cyper::Error::InvalidUrl(_)
            | cyper::Error::BadScheme(_)
            | cyper::Error::Http(_)
            | cyper::Error::UrlParse(_)
            | cyper::Error::UrlEncoded(_)
            | cyper::Error::Redirect(_)
    ) {
        return Error::invalid("Invalid provider HTTP request");
    }
    let is_connect = matches!(error, cyper::Error::HyperClient(err) if err.is_connect());
    let is_timeout = matches!(error, cyper::Error::Timeout)
        || matches!(error, cyper::Error::Hyper(err) if err.is_timeout());
    if is_timeout {
        return Error::transport(
            if read {
                "Provider HTTP response body read timed out"
            } else if is_connect {
                "Provider HTTP connection timed out"
            } else {
                "Provider HTTP request timed out waiting for response headers"
            },
            "ETIMEDOUT",
        );
    }
    let stage = if read { "response body" } else { "request" };
    let mut kind = match source_transport_kind(error) {
        Err(crate::provider_error::Reason::InvalidRequest) if read => {
            return Error::output("Provider HTTP response body is malformed");
        }
        Err(reason) => return Error::new(reason, format!("Provider HTTP {stage} failed")),
        Ok(kind) => kind,
    };
    if kind.is_none()
        && matches!(
            error,
            cyper::Error::Hyper(err) if err.is_incomplete_message() || err.is_closed()
        )
    {
        kind = Some("ConnectionClosed");
    }
    if kind.is_none() && matches!(error, cyper::Error::Json(_)) {
        return Error::output(format!("Provider HTTP {stage} could not be decoded"));
    }
    Error::transport(
        match kind {
            Some("ConnectionClosed" | "Http2StreamClosed") => {
                format!("Provider HTTP {stage} closed before completion")
            }
            Some(kind) => format!("Provider HTTP {stage} failed ({kind})"),
            None if read => "Provider HTTP response body read failed".into(),
            None if is_connect => "Provider HTTP connection failed".into(),
            None => "Provider HTTP request failed before receiving response headers".into(),
        },
        kind.unwrap_or(if read { "read" } else { "TransportError" }),
    )
}

fn response_secrets(headers: &HeaderMap) -> Vec<String> {
    headers
        .iter()
        .filter(|(name, value)| {
            value.is_sensitive() || sensitive(name.as_str()) && !rate_limit_header(name.as_str())
        })
        .filter_map(|(_, value)| value.to_str().ok())
        .filter(|value| value.len() >= 4)
        .map(String::from)
        .collect()
}

fn rate_limit_header(name: &str) -> bool {
    matches!(name, "retry-after" | "retry-after-ms")
        || name.starts_with("x-ratelimit-")
        || name.starts_with("anthropic-ratelimit-")
}

pub(crate) fn classify_http_error(
    method: &Method,
    url: &Url,
    request_headers: &HeaderMap,
    status: u16,
    response_headers: &HeaderMap,
    raw_body: Option<String>,
    read_failure: Option<Error>,
) -> Error {
    let mut http = http_context_parts(
        method,
        url,
        request_headers,
        Some((status, response_headers)),
    );
    let secrets = response_secrets(response_headers);
    let raw = raw_body.map(|body| redact_with(&redact_http(&body, url, request_headers), &secrets));
    http.body_truncated = raw
        .as_ref()
        .is_some_and(|body| body.encode_utf16().count() > 16384);
    http.body = raw.map(|body| {
        body.chars()
            .scan(0, |count, ch| {
                *count += ch.len_utf16();
                (*count <= 16384).then_some(ch)
            })
            .collect::<String>()
    });
    let prefix = format!("Provider request failed with HTTP {status}");
    let message = if let Some(error) = &read_failure {
        format!("{prefix}: {error}")
    } else if let Some(body) = http.body.as_deref().filter(|body| !body.is_empty()) {
        if body.encode_utf16().count() <= 500 {
            format!("{prefix}: {body}")
        } else if let Some(detail) = failure_detail(body) {
            format!("{prefix}: {detail}")
        } else {
            prefix
        }
    } else {
        prefix
    };
    let mut error = classify(Failure {
        message,
        status: Some(status),
        http: Some(http),
        ..Failure::default()
    });
    error.transport_kind = read_failure.and_then(|error| error.transport_kind);
    error
}

fn http_context(
    method: &Method,
    url: &Url,
    request_headers: &HeaderMap,
    response: Option<&cyper::Response>,
) -> HttpContext {
    http_context_parts(
        method,
        url,
        request_headers,
        response.map(|response| (response.status().as_u16(), response.headers())),
    )
}

fn http_context_parts(
    method: &Method,
    url: &Url,
    request_headers: &HeaderMap,
    response: Option<(u16, &HeaderMap)>,
) -> HttpContext {
    let (response_headers, rate_limit) = response.map_or_else(
        || (BTreeMap::new(), None),
        |(_, headers)| {
            let mut secrets = http_secrets(url, request_headers);
            secrets.extend(response_secrets(headers));
            let limits = headers
                .iter()
                .filter_map(|(name, value)| {
                    if !rate_limit_header(name.as_str()) || value.is_sensitive() {
                        return None;
                    }
                    Some((
                        name.to_string(),
                        redact_with(value.to_str().ok()?, &secrets),
                    ))
                })
                .collect();
            (
                redact_headers(headers)
                    .into_iter()
                    .map(|(key, value)| (key, redact_with(&value, &secrets)))
                    .collect::<BTreeMap<_, _>>(),
                rate_limit_details(&limits, retry_after_ms(&limits, now_ms() as i64)),
            )
        },
    );
    let request_id = [
        "x-request-id",
        "request-id",
        "x-amzn-requestid",
        "x-amz-request-id",
        "x-goog-request-id",
        "cf-ray",
    ]
    .into_iter()
    .find_map(|key| response_headers.get(key).cloned());
    HttpContext {
        method: method.to_string(),
        url: redact_url(url.as_str()),
        request_headers: redact_headers(request_headers),
        status: response.map(|(status, _)| status),
        response_headers,
        body: None,
        body_truncated: false,
        request_id,
        rate_limit,
    }
}
pub(crate) fn sensitive(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "authorization",
        "cookie",
        "apikey",
        "api-key",
        "api_key",
        "token",
        "secret",
        "credential",
        "signature",
        "x-codex-turn-state",
        "chatgpt-account-id",
    ]
    .iter()
    .any(|pattern| name.contains(pattern))
}
pub fn redact_url(value: &str) -> String {
    let Ok(mut url) = Url::parse(value) else {
        return "<redacted>".into();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    let pairs: Vec<_> = url
        .query_pairs()
        .map(|(key, value)| {
            let value = if sensitive(&key) || matches!(key.to_lowercase().as_str(), "key" | "sig") {
                "<redacted>".into()
            } else {
                value.into_owned()
            };
            (key.into_owned(), value)
        })
        .collect();
    if url.query().is_some() {
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
    url.into()
}
fn redact_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().into(),
                if sensitive(name.as_str()) || value.is_sensitive() {
                    "<redacted>".into()
                } else {
                    value.to_str().unwrap_or("<redacted>").into()
                },
            )
        })
        .collect()
}
pub(crate) fn redact(value: &str, prepared: &Prepared) -> String {
    redact_with(value, &secrets(prepared))
}
pub(crate) fn secrets(prepared: &Prepared) -> Vec<String> {
    http_secrets(&prepared.url, &prepared.headers)
}
fn failure_detail(body: &str) -> Option<String> {
    let value = parse_json(body).ok()?;
    [
        json::get(&value, "error").and_then(|error| json::get(error, "message")),
        json::get(&value, "message"),
        json::get(&value, "detail"),
    ]
    .into_iter()
    .flatten()
    .filter_map(json::text)
    .map(str::trim)
    .find(|text| !text.is_empty())
    .map(|text| {
        text.chars()
            .scan(0, |count, ch| {
                *count += ch.len_utf16();
                (*count <= 500).then_some(ch)
            })
            .collect()
    })
}
pub(crate) fn redact_http(value: &str, url: &Url, headers: &HeaderMap) -> String {
    redact_with(value, &http_secrets(url, headers))
}
fn http_secrets(url: &Url, headers: &HeaderMap) -> Vec<String> {
    let mut secrets: Vec<_> = headers
        .iter()
        .filter(|(name, value)| sensitive(name.as_str()) || value.is_sensitive())
        .filter_map(|(_, value)| value.to_str().ok())
        .flat_map(|value| {
            [
                Some(value.to_owned()),
                value.strip_prefix("Bearer ").map(String::from),
            ]
        })
        .flatten()
        .chain(
            url.query_pairs()
                .filter(|(name, _)| {
                    sensitive(name) || matches!(name.to_lowercase().as_str(), "key" | "sig")
                })
                .map(|(_, value)| value.into_owned()),
        )
        .filter(|value| value.len() >= 4)
        .collect();
    secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
    secrets.dedup();
    secrets
}
pub(crate) fn redact_with(value: &str, secrets: &[String]) -> String {
    fn structure(value: &JsonValue) -> JsonValue {
        match value {
            JsonValue::Object(fields) => json::object(fields.iter().map(|(key, value)| {
                (
                    key.clone(),
                    if sensitive(key.as_str().unwrap_or(""))
                        || key
                            .as_str()
                            .is_some_and(|key| key.eq_ignore_ascii_case("key"))
                    {
                        json::s("<redacted>")
                    } else {
                        structure(value)
                    },
                )
            })),
            JsonValue::Array(values) => JsonValue::Array(values.iter().map(structure).collect()),
            _ => value.clone(),
        }
    }
    let mut value = match parse_json(value) {
        Ok(json) => stringify_json(&structure(&json)),
        Err(_) => value.into(),
    };
    for secret in secrets {
        value = value.replace(secret, "<redacted>");
        let encoded: String = secret
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                    (byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        value = value.replace(&encoded, "<redacted>");
    }
    let mut result = String::new();
    for word in value.split_inclusive(char::is_whitespace) {
        if let Some((name, _)) = word.trim_end().split_once('=')
            && (sensitive(name) || name.eq_ignore_ascii_case("key"))
        {
            result.push_str(name);
            result.push_str("=<redacted>");
            result.extend(
                word.chars()
                    .rev()
                    .take_while(|ch| ch.is_whitespace())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev(),
            );
            continue;
        }
        result.push_str(word);
    }
    result
}
pub fn sum_tokens(values: &[Option<f64>]) -> Option<f64> {
    values
        .iter()
        .any(Option::is_some)
        .then(|| values.iter().flatten().sum())
}
pub fn normalize_input_usage(
    total: Option<f64>,
    non_cached: Option<f64>,
    read: Option<f64>,
    write: Option<f64>,
    semantics: InputUsageSemantics,
) -> crate::llm::Usage {
    let count = |value: Option<f64>| {
        value
            .filter(|value| value.is_finite())
            .map(|value| value.max(0.0))
    };
    let total = count(total);
    let non_cached = count(non_cached);
    let read = count(read);
    let write = count(write);
    let components =
        non_cached.map(|uncached| uncached + read.unwrap_or(0.0) + write.unwrap_or(0.0));
    let input = match semantics {
        InputUsageSemantics::Exclusive => components,
        InputUsageSemantics::AiSdk => total.or(components),
        InputUsageSemantics::Inclusive => {
            total.or_else(|| non_cached.zip(read).map(|(miss, hit)| miss + hit))
        }
    };
    let read = read.map(|read| input.map_or(read, |input| read.min(input)));
    let remaining = input.map(|input| (input - read.unwrap_or(0.0)).max(0.0));
    let write = write.map(|write| remaining.map_or(write, |remaining| write.min(remaining)));
    let derived = remaining.map(|remaining| (remaining - write.unwrap_or(0.0)).max(0.0));
    crate::llm::Usage {
        input_tokens: input,
        non_cached_input_tokens: if semantics == InputUsageSemantics::Exclusive {
            non_cached
        } else {
            derived.or(non_cached)
        },
        cache_read_input_tokens: read,
        cache_write_input_tokens: write,
        ..Default::default()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputUsageSemantics {
    Inclusive,
    Exclusive,
    AiSdk,
}

#[cfg(test)]
mod transport_source_tests {
    use super::*;

    #[derive(Debug)]
    struct Wrapped(std::io::Error);

    impl std::fmt::Display for Wrapped {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Wrapped transport failure")
        }
    }

    impl std::error::Error for Wrapped {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn nested_io_causes_keep_transient_codes_and_permanent_provider_reasons() {
        for (kind, code) in [
            (std::io::ErrorKind::ConnectionReset, "ECONNRESET"),
            (std::io::ErrorKind::TimedOut, "ETIMEDOUT"),
            (std::io::ErrorKind::BrokenPipe, "EPIPE"),
        ] {
            let error = Wrapped(std::io::Error::new(kind, "synthetic failure"));
            assert_eq!(source_transport_kind(&error), Ok(Some(code)));
        }
        for reason in [
            crate::provider_error::Reason::Authentication,
            crate::provider_error::Reason::InvalidRequest,
            crate::provider_error::Reason::QuotaExceeded,
            crate::provider_error::Reason::ContentPolicy,
            crate::provider_error::Reason::Interrupted,
        ] {
            let error = Wrapped(std::io::Error::other(Error::new(
                reason,
                "synthetic provider failure",
            )));
            assert_eq!(source_transport_kind(&error), Err(reason));
        }
    }

    #[test]
    fn antigravity_acp_route_prepares_valid_shape_and_rejects_invalid_shapes() {
        use crate::{
            auth::Credential,
            llm::{Message, Part, Role, ToolResult, ToolResultValue},
        };

        struct Language;
        impl LanguageAttempt for Language {
            fn attempt(&self, _: ProcessInput) -> LanguageFuture<'_> {
                Box::pin(async { Err(Error::invalid("not invoked")) })
            }
        }

        let mut route = Route::openai_chat();
        route.id = "antigravity-acp".into();
        route.provider = provider::Id("antigravity".into());
        route.protocol = Arc::new(crate::ai_sdk::Protocol);
        route.transport = Transport::Language(Arc::new(Language));

        let mut request = Request::new(route.model("fixture-model"));
        request.messages.push(Message::new(
            Role::Tool,
            vec![
                Part::ToolResult(ToolResult {
                    id: "a".into(),
                    name: "t".into(),
                    result: ToolResultValue::Error(parse_json(r#""denied""#).unwrap()),
                    cache: None,
                    provider_executed: None,
                    provider_metadata: None,
                    output: None,
                }),
                Part::ToolResult(ToolResult {
                    id: "b".into(),
                    name: "t".into(),
                    result: ToolResultValue::Error(parse_json(r#"{"code":7}"#).unwrap()),
                    cache: None,
                    provider_executed: None,
                    provider_metadata: None,
                    output: None,
                }),
            ],
        ));

        let prepared = request.model.route.prepare(&request).unwrap();
        let prompt = json::get(&prepared.body, "prompt").unwrap();
        let JsonValue::Array(messages) = prompt else {
            panic!("expected prompt array");
        };
        let JsonValue::Array(content) = json::get(&messages[0], "content").unwrap() else {
            panic!("expected tool message content");
        };
        assert_eq!(
            json::get(&content[0], "output"),
            Some(&parse_json(r#"{"type":"error-text","value":"denied"}"#).unwrap())
        );
        assert_eq!(
            json::get(&content[1], "output"),
            Some(&parse_json(r#"{"type":"error-json","value":{"code":7}}"#).unwrap())
        );

        let mut wrong_transport = request.clone();
        Arc::make_mut(&mut wrong_transport.model.route).transport = Transport::Http(Framing::Sse);
        assert!(
            wrong_transport
                .model
                .route
                .prepare(&wrong_transport)
                .is_err()
        );

        let mut wrong_protocol = request.clone();
        Arc::make_mut(&mut wrong_protocol.model.route).protocol =
            Arc::new(crate::openai_chat::OpenAIChat);
        assert!(wrong_protocol.model.route.prepare(&wrong_protocol).is_err());

        let mut with_headers = request.clone();
        Arc::make_mut(&mut with_headers.model.route)
            .headers
            .insert("x-test".into(), "1".into());
        assert!(with_headers.model.route.prepare(&with_headers).is_err());

        let mut wrong_endpoint = request.clone();
        Arc::make_mut(&mut wrong_endpoint.model.route)
            .endpoint
            .base_url = "https://fixture.example".into();
        assert!(wrong_endpoint.model.route.prepare(&wrong_endpoint).is_err());

        let mut wrong_path = request.clone();
        Arc::make_mut(&mut wrong_path.model.route).endpoint.path = "/responses".into();
        assert!(wrong_path.model.route.prepare(&wrong_path).is_err());

        let mut with_query = request.clone();
        Arc::make_mut(&mut with_query.model.route)
            .endpoint
            .query
            .insert("k".into(), "v".into());
        assert!(with_query.model.route.prepare(&with_query).is_err());

        let mut with_auth = request.clone();
        Arc::make_mut(&mut with_auth.model.route).auth = Auth::bearer(Credential::value("fixture"));
        assert!(with_auth.model.route.prepare(&with_auth).is_err());

        let mut wrong_provider = request.clone();
        wrong_provider.model.provider = provider::Id("openai".into());
        assert!(wrong_provider.model.route.prepare(&wrong_provider).is_err());
    }
}
