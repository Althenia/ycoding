use super::{
    client::{Notification, SUPPORTED_VERSIONS},
    http::{
        Http, SseStream, StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    },
    protocol::{
        ClientJsonRpcMessage, ErrorCode, ErrorData, HEADER_MCP_PROTOCOL_VERSION, JsonRpcMessage,
        MODERN_VERSION, RequestId, ServerJsonRpcMessage, is_modern, standard_request_headers,
        validate_param_header_annotations,
    },
    session::Transport,
};
use crate::exec::{CancellationToken, JoinSet, TaskError, TaskHandle, sleep, spawn, timeout};
use async_broadcast as broadcast;
use futures_channel::oneshot;
use futures_util::FutureExt;
use http::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

const SESSION_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) trait SseRetryPolicy: Send + Sync + std::fmt::Debug {
    fn retry(&self, attempt: usize) -> Option<Duration>;
}

#[derive(Debug)]
pub(crate) struct SdkRetry;

impl SseRetryPolicy for SdkRetry {
    fn retry(&self, attempt: usize) -> Option<Duration> {
        (attempt < 2).then(|| Duration::from_secs_f64(1.5_f64.powi(attempt as i32).min(30.0)))
    }
}

pub(crate) struct Pinned<T> {
    inner: T,
    notifications: broadcast::Sender<Notification>,
    discovered: Option<Value>,
    replies: VecDeque<ServerJsonRpcMessage>,
}

impl<T> Pinned<T> {
    pub(crate) fn new(
        inner: T,
        notifications: broadcast::Sender<Notification>,
        discovered: Option<Value>,
    ) -> Self {
        Self {
            inner,
            notifications,
            discovered,
            replies: VecDeque::new(),
        }
    }
}

impl<T: Transport> Transport for Pinned<T> {
    type Error = T::Error;

    fn send(
        &mut self,
        mut message: ClientJsonRpcMessage,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        if let JsonRpcMessage::Request(ref mut request) = message {
            if request.method == "server/discover"
                && let Some(result) = self.discovered.take()
            {
                self.replies
                    .push_back(JsonRpcMessage::response(request.id.clone(), result));
                return forward(None);
            }
            if request.method != "tools/call"
                && let Some(params) = request.params.as_mut().and_then(Value::as_object_mut)
                && let Some(meta) = params.get_mut("_meta").and_then(Value::as_object_mut)
            {
                meta.remove("progressToken");
                if meta.is_empty() {
                    params.remove("_meta");
                }
            }
        }
        forward(Some(self.inner.send(message)))
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        if let Some(reply) = self.replies.pop_front() {
            return Some(reply);
        }
        let message = self.inner.receive().await?;
        if let JsonRpcMessage::Response(ref response) = message
            && let Some(version) = response
                .result
                .get("protocolVersion")
                .and_then(Value::as_str)
            && !SUPPORTED_VERSIONS.contains(&version)
        {
            return Some(JsonRpcMessage::error(
                ErrorData::new(
                    ErrorCode::INVALID_PARAMS,
                    format!("Server's protocol version is not supported: {version}"),
                    None,
                ),
                Some(response.id.clone()),
            ));
        }
        Some(message)
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        let result = self.inner.close().await;
        let _ = self.notifications.try_broadcast(Notification {
            method: "connection/closed".into(),
            params: Value::Null,
        });
        result
    }
}

async fn forward<E, F: Future<Output = Result<(), E>> + Send + 'static>(
    send: Option<F>,
) -> Result<(), E> {
    match send {
        Some(send) => send.await,
        None => Ok(()),
    }
}

#[derive(Clone)]
pub(crate) struct Renewal {
    inner: Http,
    expired: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    app_session_expired: Arc<AtomicBool>,
}

impl Renewal {
    pub(crate) fn new(
        inner: Http,
        failed: Arc<AtomicBool>,
        app_session_expired: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            expired: Arc::new(AtomicBool::new(false)),
            failed,
            app_session_expired,
        }
    }
}

pub(super) fn app_read(message: &ClientJsonRpcMessage) -> bool {
    matches!(message, JsonRpcMessage::Request(request) if request.app_read)
}

pub(super) fn server_message(raw: &[u8]) -> serde_json::Result<ServerJsonRpcMessage> {
    let mut value: Value = serde_json::from_slice(raw)?;
    if let Some(contents) = value
        .get_mut("result")
        .and_then(|result| result.get_mut("contents"))
        .and_then(Value::as_array_mut)
        && contents.iter().any(|part| {
            part["uri"]
                .as_str()
                .is_some_and(|uri| uri.starts_with("ui://"))
                && part.get("text").is_some()
                && part.get("blob").is_some()
        })
    {
        contents.clear();
    }
    serde_json::from_value(value)
}

impl StreamableHttpClient for Renewal {
    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        auth: Option<String>,
        custom: HashMap<HeaderName, HeaderValue>,
        max: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError> {
        let app = app_read(&message);
        if app && self.app_session_expired.load(Ordering::Acquire) {
            return Err(StreamableHttpError::UnexpectedEndOfStream);
        }
        let attached = session.is_some();
        let bootstrap = match &message {
            JsonRpcMessage::Request(request)
                if !attached
                    && matches!(request.method.as_str(), "initialize" | "server/discover") =>
            {
                Some(request.id.clone())
            }
            _ => None,
        };
        let renewing = !attached
            && self.expired.load(Ordering::SeqCst)
            && matches!(&message, JsonRpcMessage::Request(request) if request.method == "initialize");
        let result = self
            .inner
            .post_message_with_max_sse_event_size(uri, message, session, auth, custom, max)
            .await;
        let result = match (result, bootstrap) {
            (Ok(response), Some(id)) => bootstrap_response(response, &id).await,
            (result, _) => result,
        };
        if attached && matches!(result, Err(StreamableHttpError::SessionExpired)) {
            self.expired.store(true, Ordering::SeqCst);
            self.app_session_expired.store(true, Ordering::Release);
            if app {
                return Err(StreamableHttpError::UnexpectedEndOfStream);
            }
        }
        if renewing {
            self.expired.store(false, Ordering::SeqCst);
            if result.is_err() {
                self.failed.store(true, Ordering::SeqCst);
            }
        }
        result
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        auth: Option<String>,
        custom: HashMap<HeaderName, HeaderValue>,
        max: usize,
    ) -> Result<SseStream, StreamableHttpError> {
        let attached = session.is_some();
        let result = self
            .inner
            .get_stream_with_max_sse_event_size(uri, session, last, auth, custom, max)
            .await;
        if attached && matches!(result, Err(StreamableHttpError::SessionExpired)) {
            self.app_session_expired.store(true, Ordering::Release);
        }
        result
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        auth: Option<String>,
        custom: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError> {
        self.inner.delete_session(uri, session, auth, custom).await
    }
}

async fn bootstrap_response(
    response: StreamableHttpPostResponse,
    id: &RequestId,
) -> Result<StreamableHttpPostResponse, StreamableHttpError> {
    let StreamableHttpPostResponse::Sse(mut stream, session) = response else {
        return Ok(response);
    };
    while let Some(event) = stream.next().await {
        let event = event?;
        let payload = event.data.unwrap_or_default();
        if payload.trim().is_empty() {
            continue;
        }
        let message = server_message(payload.as_bytes())?;
        let matches = match &message {
            ServerJsonRpcMessage::Response(response) => response.id.matches_response_id(id),
            ServerJsonRpcMessage::Error(response) => response
                .id
                .as_ref()
                .is_some_and(|actual| actual.matches_response_id(id)),
            _ => false,
        };
        if matches {
            return Ok(StreamableHttpPostResponse::Json(message, session));
        }
    }
    Err(StreamableHttpError::UnexpectedEndOfStream)
}

#[derive(Clone)]
pub(crate) struct StreamableHttpTransportConfig {
    pub uri: Arc<str>,
    pub retry_config: Arc<dyn SseRetryPolicy>,
    pub custom_headers: HashMap<HeaderName, HeaderValue>,
    pub max_sse_event_size: usize,
    pub max_concurrent_requests: usize,
    pub control_request_timeout: Duration,
    pub session_recovery_timeout: Duration,
    pub allow_stateless: bool,
    pub reinit_on_expired_session: bool,
}

impl StreamableHttpTransportConfig {
    pub(crate) fn with_uri(uri: impl Into<Arc<str>>) -> Self {
        Self {
            uri: uri.into(),
            retry_config: Arc::new(SdkRetry),
            custom_headers: HashMap::new(),
            max_sse_event_size: 16 * 1024 * 1024,
            max_concurrent_requests: 16,
            control_request_timeout: Duration::from_secs(5),
            session_recovery_timeout: Duration::from_secs(5),
            allow_stateless: true,
            reinit_on_expired_session: true,
        }
    }
}

struct WorkerSendRequest {
    message: ClientJsonRpcMessage,
    responder: oneshot::Sender<Result<(), StreamableHttpError>>,
    cancel_token: Option<CancellationToken>,
    control_generation: u64,
}

struct PostOutcome {
    request: WorkerSendRequest,
    response: Option<Result<StreamableHttpPostResponse, StreamableHttpError>>,
    version: String,
    is_control: bool,
}

struct SessionCleanup<C> {
    client: C,
    uri: Arc<str>,
    session_id: Arc<str>,
    protocol_headers: HashMap<HeaderName, HeaderValue>,
}

pub(crate) struct StreamableHttpTransport<C: StreamableHttpClient> {
    from_handler_tx: async_channel::Sender<WorkerSendRequest>,
    control_tx: async_channel::Sender<WorkerSendRequest>,
    to_handler_rx: async_channel::Receiver<ServerJsonRpcMessage>,
    request_cancellations: Arc<Mutex<HashMap<RequestId, CancellationToken>>>,
    control_generation: Arc<AtomicU64>,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<TaskHandle<()>>,
    _client: std::marker::PhantomData<C>,
}

impl<C: StreamableHttpClient> StreamableHttpTransport<C> {
    pub(crate) fn with_client(client: C, config: StreamableHttpTransportConfig) -> Self {
        let (from_handler_tx, from_handler_rx) = async_channel::bounded(32);
        let (control_tx, control_rx) = async_channel::bounded(32);
        let (to_handler_tx, to_handler_rx) = async_channel::bounded(64);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let request_cancellations = Arc::new(Mutex::new(HashMap::new()));
        let control_generation = Arc::new(AtomicU64::new(0));
        let task = spawn(run_http_worker(
            client,
            config,
            from_handler_rx,
            control_rx,
            to_handler_tx,
            request_cancellations.clone(),
            control_generation.clone(),
            shutdown_rx,
        ));
        Self {
            from_handler_tx,
            control_tx,
            to_handler_rx,
            request_cancellations,
            control_generation,
            shutdown: Some(shutdown_tx),
            task: Some(task),
            _client: std::marker::PhantomData,
        }
    }
}

impl<C: StreamableHttpClient> Drop for StreamableHttpTransport<C> {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            task.detach();
        }
    }
}

fn is_control_message(message: &ClientJsonRpcMessage) -> bool {
    match message {
        JsonRpcMessage::Response(_) | JsonRpcMessage::Error(_) => true,
        JsonRpcMessage::Notification(notif) => notif.method == "notifications/cancelled",
        JsonRpcMessage::Request(_) => false,
    }
}

pub(super) fn cancellation_request_id(message: &ClientJsonRpcMessage) -> Option<RequestId> {
    let JsonRpcMessage::Notification(notif) = message else {
        return None;
    };
    if notif.method != "notifications/cancelled" {
        return None;
    }
    notif
        .params
        .as_ref()?
        .get("requestId")
        .and_then(|value| serde_json::from_value::<RequestId>(value.clone()).ok())
}

fn client_request_id(message: &ClientJsonRpcMessage) -> Option<RequestId> {
    match message {
        JsonRpcMessage::Request(request) => Some(request.id.clone()),
        _ => None,
    }
}

fn server_response_id(message: &ServerJsonRpcMessage) -> Option<&RequestId> {
    match message {
        JsonRpcMessage::Response(response) => Some(&response.id),
        JsonRpcMessage::Error(error) => error.id.as_ref(),
        _ => None,
    }
}

struct SendCancelGuard {
    map: Arc<Mutex<HashMap<RequestId, CancellationToken>>>,
    id: Option<RequestId>,
}

impl Drop for SendCancelGuard {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
    }
}

impl<C: StreamableHttpClient> Transport for StreamableHttpTransport<C> {
    type Error = StreamableHttpError;

    fn send(
        &mut self,
        message: ClientJsonRpcMessage,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        if let Some(cancelled_id) = cancellation_request_id(&message) {
            let token = {
                let mut map = self
                    .request_cancellations
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                map.remove(&cancelled_id).or_else(|| {
                    cancelled_id
                        .numeric_string_value()
                        .and_then(|n| map.remove(&RequestId::Number(n)))
                })
            };
            if let Some(token) = token {
                token.cancel();
            }
        }
        let (cancel_token, mut cleanup_guard) =
            if let JsonRpcMessage::Request(ref request) = message {
                let token = CancellationToken::new();
                self.request_cancellations
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(request.id.clone(), token.clone());
                (
                    Some(token),
                    Some(SendCancelGuard {
                        map: self.request_cancellations.clone(),
                        id: Some(request.id.clone()),
                    }),
                )
            } else {
                (None, None)
            };
        let generation = self.control_generation.load(Ordering::Acquire);
        let tx = if is_control_message(&message) {
            self.control_tx.clone()
        } else {
            self.from_handler_tx.clone()
        };
        let (responder, rx) = oneshot::channel();
        async move {
            tx.send(WorkerSendRequest {
                message,
                responder,
                cancel_token,
                control_generation: generation,
            })
            .await
            .map_err(|_| StreamableHttpError::TransportChannelClosed)?;
            if let Some(guard) = cleanup_guard.as_mut() {
                guard.id = None;
            }
            rx.await
                .map_err(|_| StreamableHttpError::TransportChannelClosed)?
        }
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        self.to_handler_rx.recv().await.ok()
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        Ok(())
    }
}

fn build_request_headers(
    base: &HashMap<HeaderName, HeaderValue>,
    message: &ClientJsonRpcMessage,
    tool_cache: &HashMap<String, Arc<Map<String, Value>>>,
    version: &str,
) -> HashMap<HeaderName, HeaderValue> {
    let mut headers = base.clone();
    if is_modern(version)
        && let Ok(value) = serde_json::to_value(message)
    {
        let schema = value
            .get("method")
            .and_then(Value::as_str)
            .filter(|method| *method == "tools/call")
            .and_then(|_| value.get("params"))
            .and_then(|params| params.get("name"))
            .and_then(Value::as_str)
            .and_then(|name| tool_cache.get(name))
            .map(Arc::as_ref);
        for (name, val) in standard_request_headers(&value, schema) {
            headers.insert(name, val);
        }
    }
    headers
}

fn request_version_headers(
    base: &HashMap<HeaderName, HeaderValue>,
    message: &ClientJsonRpcMessage,
    fallback_version: &str,
    tool_cache: &HashMap<String, Arc<Map<String, Value>>>,
) -> (String, HashMap<HeaderName, HeaderValue>) {
    let version = match message {
        JsonRpcMessage::Request(request) => request
            .protocol_version_meta()
            .unwrap_or(fallback_version)
            .to_owned(),
        _ => fallback_version.to_owned(),
    };
    let mut headers = build_request_headers(base, message, tool_cache, &version);
    if let Ok(value) = HeaderValue::from_str(&version) {
        headers.insert(HeaderName::from_static("mcp-protocol-version"), value);
    }
    (version, headers)
}

fn negotiate_version_headers(
    init_response: &ServerJsonRpcMessage,
    mut base: HashMap<HeaderName, HeaderValue>,
) -> (String, HashMap<HeaderName, HeaderValue>) {
    let version = match init_response {
        JsonRpcMessage::Response(response) => response
            .result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(SUPPORTED_VERSIONS[0])
            .to_owned(),
        _ => SUPPORTED_VERSIONS[0].to_owned(),
    };
    if let Ok(value) = HeaderValue::from_str(&version) {
        base.insert(
            HeaderName::from_bytes(HEADER_MCP_PROTOCOL_VERSION.to_ascii_lowercase().as_bytes())
                .expect("valid header name"),
            value,
        );
    }
    (version, base)
}

fn cache_tools_from_response(
    cache: &mut HashMap<String, Arc<Map<String, Value>>>,
    message: &mut ServerJsonRpcMessage,
    protocol_version: &str,
) {
    if !is_modern(protocol_version) {
        return;
    }
    if let JsonRpcMessage::Response(response) = message
        && let Some(tools) = response
            .result
            .get_mut("tools")
            .and_then(Value::as_array_mut)
    {
        tools.retain(|tool| {
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                return true;
            };
            let Some(schema) = tool.get("inputSchema").and_then(Value::as_object) else {
                return true;
            };
            if validate_param_header_annotations(schema).is_ok() {
                cache.insert(name.to_owned(), Arc::new(schema.clone()));
                true
            } else {
                false
            }
        });
    }
}

fn clear_pending_response(
    pending: &mut HashSet<RequestId>,
    message: &ServerJsonRpcMessage,
) -> Option<RequestId> {
    let id = server_response_id(message)?;
    if let Some(taken) = pending.take(id) {
        return Some(taken);
    }
    let numeric = RequestId::Number(id.numeric_string_value()?);
    pending.take(&numeric)
}

fn is_fatal_sse_error(error: &StreamableHttpError) -> bool {
    matches!(
        error,
        StreamableHttpError::SessionExpired
            | StreamableHttpError::AuthRequired { .. }
            | StreamableHttpError::InsufficientScope { .. }
            | StreamableHttpError::ServerDoesNotSupportSse
            | StreamableHttpError::Sse(_)
    )
}

struct SsePump<C> {
    client: C,
    uri: Arc<str>,
    session_id: Option<Arc<str>>,
    protocol_headers: HashMap<HeaderName, HeaderValue>,
    max_sse_event_size: usize,
    retry_config: Arc<dyn SseRetryPolicy>,
    sse_tx: async_channel::Sender<ServerJsonRpcMessage>,
    close_on_response: bool,
    reconnect_only_with_event_id: bool,
    related: Option<RequestId>,
}

async fn pump_sse_stream<C: StreamableHttpClient>(
    mut stream: SseStream,
    pump: SsePump<C>,
    ct: CancellationToken,
) -> Result<(), StreamableHttpError> {
    let mut last_event_id: Option<String> = None;
    let mut server_retry_ms: Option<u64> = None;
    let mut attempt: usize = 0;

    loop {
        let mut got_response = false;
        let mut fatal_error: Option<StreamableHttpError> = None;
        loop {
            let next = {
                let mut cancel_fut = std::pin::pin!(ct.cancelled().fuse());
                let mut event_fut = std::pin::pin!(stream.next().fuse());
                futures_util::select_biased! {
                    _ = cancel_fut => return Ok(()),
                    event = event_fut => event,
                }
            };
            let Some(event) = next else {
                break;
            };
            match event {
                Ok(event) => {
                    attempt = 0;
                    if let Some(id) = event.id {
                        last_event_id = Some(id);
                    }
                    if let Some(retry) = event.retry {
                        server_retry_ms = Some(retry);
                    }
                    let Some(data) = event.data else {
                        continue;
                    };
                    if data.trim().is_empty() {
                        continue;
                    }
                    let Ok(mut message) = server_message(data.as_bytes()) else {
                        continue;
                    };
                    if let JsonRpcMessage::Request(request) = &mut message {
                        request.related = pump.related.clone();
                    }
                    let is_response = matches!(
                        message,
                        JsonRpcMessage::Response(_) | JsonRpcMessage::Error(_)
                    );
                    if pump.sse_tx.send(message).await.is_err() {
                        return Ok(());
                    }
                    if pump.close_on_response && is_response {
                        got_response = true;
                        let _ = timeout(Duration::from_millis(50), async {
                            while stream.next().await.is_some() {}
                        })
                        .await;
                        break;
                    }
                }
                Err(error) => {
                    if is_fatal_sse_error(&error) {
                        fatal_error = Some(error);
                    }
                    break;
                }
            }
        }
        if got_response || ct.is_cancelled() {
            return Ok(());
        }
        if let Some(error) = fatal_error {
            return Err(error);
        }
        if pump.reconnect_only_with_event_id && last_event_id.is_none() {
            return Ok(());
        }
        let Some(policy_delay) = pump.retry_config.retry(attempt) else {
            return Ok(());
        };
        attempt += 1;
        let delay = server_retry_ms.map_or(policy_delay, Duration::from_millis);
        {
            let mut cancel_fut = std::pin::pin!(ct.cancelled().fuse());
            let mut sleep_fut = std::pin::pin!(sleep(delay).fuse());
            futures_util::select_biased! {
                _ = cancel_fut => return Ok(()),
                _ = sleep_fut => {}
            }
        }
        match pump
            .client
            .get_stream_with_max_sse_event_size(
                pump.uri.clone(),
                pump.session_id.clone(),
                last_event_id.clone(),
                None,
                pump.protocol_headers.clone(),
                pump.max_sse_event_size,
            )
            .await
        {
            Ok(next_stream) => stream = next_stream,
            Err(error) if is_fatal_sse_error(&error) => return Err(error),
            Err(_) => {
                if pump.retry_config.retry(attempt).is_none() {
                    return Ok(());
                }
            }
        }
    }
}

fn spawn_common_stream<C: StreamableHttpClient>(
    streams: &mut JoinSet<(Option<RequestId>, Result<(), StreamableHttpError>)>,
    client: C,
    session_id: Arc<str>,
    config: &StreamableHttpTransportConfig,
    protocol_headers: HashMap<HeaderName, HeaderValue>,
    sse_tx: async_channel::Sender<ServerJsonRpcMessage>,
    ct: CancellationToken,
) {
    let uri = config.uri.clone();
    let max_sse_event_size = config.max_sse_event_size;
    let retry_config = config.retry_config.clone();
    streams.spawn(async move {
        let result = match client
            .get_stream_with_max_sse_event_size(
                uri.clone(),
                Some(session_id.clone()),
                None,
                None,
                protocol_headers.clone(),
                max_sse_event_size,
            )
            .await
        {
            Ok(stream) => {
                pump_sse_stream(
                    stream,
                    SsePump {
                        client,
                        uri,
                        session_id: Some(session_id),
                        protocol_headers,
                        max_sse_event_size,
                        retry_config,
                        sse_tx,
                        close_on_response: false,
                        reconnect_only_with_event_id: false,
                        related: None,
                    },
                    ct,
                )
                .await
            }
            Err(StreamableHttpError::ServerDoesNotSupportSse) => Ok(()),
            Err(error) => Err(error),
        };
        (None, result)
    });
}

async fn perform_reinitialization<C: StreamableHttpClient>(
    client: C,
    saved_init_request: ClientJsonRpcMessage,
    uri: Arc<str>,
    custom_headers: HashMap<HeaderName, HeaderValue>,
    max_sse_event_size: usize,
) -> Result<(Option<Arc<str>>, String, HashMap<HeaderName, HeaderValue>), StreamableHttpError> {
    let (init_msg, new_session_id) = client
        .post_message_with_max_sse_event_size(
            uri.clone(),
            saved_init_request,
            None,
            None,
            custom_headers.clone(),
            max_sse_event_size,
        )
        .await?
        .expect_initialized()
        .await?;
    let new_session_id = new_session_id.map(Arc::<str>::from);
    let (negotiated_version, new_protocol_headers) =
        negotiate_version_headers(&init_msg, custom_headers);
    let initialized = JsonRpcMessage::notification("notifications/initialized", None);
    let initialized_headers = build_request_headers(
        &new_protocol_headers,
        &initialized,
        &HashMap::new(),
        &negotiated_version,
    );
    client
        .post_message_with_max_sse_event_size(
            uri,
            initialized,
            new_session_id.clone(),
            None,
            initialized_headers,
            max_sse_event_size,
        )
        .await?
        .expect_accepted_or_json()?;
    Ok((new_session_id, negotiated_version, new_protocol_headers))
}

#[allow(clippy::too_many_arguments)]
async fn run_http_worker<C: StreamableHttpClient>(
    client: C,
    config: StreamableHttpTransportConfig,
    from_handler_rx: async_channel::Receiver<WorkerSendRequest>,
    control_rx: async_channel::Receiver<WorkerSendRequest>,
    to_handler_tx: async_channel::Sender<ServerJsonRpcMessage>,
    request_cancellations: Arc<Mutex<HashMap<RequestId, CancellationToken>>>,
    control_generation: Arc<AtomicU64>,
    mut shutdown_rx: oneshot::Receiver<()>,
) {
    let transport_ct = CancellationToken::new();
    let startup_request = {
        let mut shutdown_fut = std::pin::pin!((&mut shutdown_rx).fuse());
        let mut recv_fut = std::pin::pin!(from_handler_rx.recv().fuse());
        futures_util::select_biased! {
            _ = shutdown_fut => return,
            msg = recv_fut => match msg {
                Ok(msg) => msg,
                Err(_) => return,
            },
        }
    };

    let is_legacy_startup = matches!(
        &startup_request.message,
        JsonRpcMessage::Request(request) if request.method == "initialize"
    );
    let saved_init_request = is_legacy_startup.then(|| startup_request.message.clone());
    let empty_tool_cache = HashMap::new();
    let (bootstrap_version, bootstrap_headers) = if is_legacy_startup {
        (
            SUPPORTED_VERSIONS[0].to_owned(),
            config.custom_headers.clone(),
        )
    } else {
        request_version_headers(
            &config.custom_headers,
            &startup_request.message,
            MODERN_VERSION,
            &empty_tool_cache,
        )
    };
    let startup_req_id = client_request_id(&startup_request.message);
    let startup_response = client
        .post_message_with_max_sse_event_size(
            config.uri.clone(),
            startup_request.message,
            None,
            None,
            bootstrap_headers,
            config.max_sse_event_size,
        )
        .await;
    if let Some(id) = startup_req_id {
        request_cancellations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }
    let (startup_msg, resp_session_id) = match startup_response {
        Ok(response) => {
            let _ = startup_request.responder.send(Ok(()));
            match response.expect_initialized().await {
                Ok(pair) => pair,
                Err(_) => return,
            }
        }
        Err(error) => {
            let _ = startup_request.responder.send(Err(error));
            return;
        }
    };

    let uses_modern_http = !is_legacy_startup;
    let mut session_id: Option<Arc<str>> = if uses_modern_http {
        None
    } else if let Some(sid) = resp_session_id {
        Some(Arc::from(sid))
    } else {
        if !config.allow_stateless {
            return;
        }
        None
    };

    let (mut negotiated_version, mut protocol_headers) = if is_legacy_startup {
        negotiate_version_headers(&startup_msg, config.custom_headers.clone())
    } else {
        let mut headers = config.custom_headers.clone();
        if let Ok(value) = HeaderValue::from_str(&bootstrap_version) {
            headers.insert(HeaderName::from_static("mcp-protocol-version"), value);
        }
        (bootstrap_version, headers)
    };

    let mut tool_header_cache: HashMap<String, Arc<Map<String, Value>>> = HashMap::new();
    let mut session_cleanup = session_id.as_ref().map(|sid| SessionCleanup {
        client: client.clone(),
        uri: config.uri.clone(),
        session_id: sid.clone(),
        protocol_headers: protocol_headers.clone(),
    });

    if to_handler_tx.send(startup_msg).await.is_err() {
        return;
    }

    if is_legacy_startup {
        let initialized = {
            let mut shutdown_fut = std::pin::pin!((&mut shutdown_rx).fuse());
            let mut recv_fut = std::pin::pin!(from_handler_rx.recv().fuse());
            futures_util::select_biased! {
                _ = shutdown_fut => None,
                msg = recv_fut => msg.ok(),
            }
        };
        let Some(initialized) = initialized else {
            cleanup_session(session_cleanup).await;
            return;
        };
        let initialized_headers = build_request_headers(
            &protocol_headers,
            &initialized.message,
            &tool_header_cache,
            &negotiated_version,
        );
        let init_result = client
            .post_message_with_max_sse_event_size(
                config.uri.clone(),
                initialized.message,
                session_id.clone(),
                None,
                initialized_headers,
                config.max_sse_event_size,
            )
            .await
            .and_then(StreamableHttpPostResponse::expect_accepted_or_json);
        let ok = init_result.is_ok();
        let _ = initialized.responder.send(init_result);
        if !ok {
            cleanup_session(session_cleanup).await;
            return;
        }
    }

    let (sse_tx, sse_rx) = async_channel::bounded::<ServerJsonRpcMessage>(64);
    let mut streams: JoinSet<(Option<RequestId>, Result<(), StreamableHttpError>)> = JoinSet::new();
    let mut posts: JoinSet<PostOutcome> = JoinSet::new();
    let mut control_posts: JoinSet<PostOutcome> = JoinSet::new();
    let mut pending_stream_ids: HashSet<RequestId> = HashSet::new();
    let mut stream_cancellations: HashMap<RequestId, CancellationToken> = HashMap::new();
    let mut recovery_posts: VecDeque<WorkerSendRequest> = VecDeque::new();
    type ReinitOutput = (Option<Arc<str>>, String, HashMap<HeaderName, HeaderValue>);
    let mut reinit_task: Option<TaskHandle<Result<ReinitOutput, StreamableHttpError>>> = None;
    let mut session_ct = CancellationToken::new();
    let mut retrying_recovery = false;
    let max_concurrent = config.max_concurrent_requests.max(1);

    if let Some(sid) = &session_id {
        spawn_common_stream(
            &mut streams,
            client.clone(),
            sid.clone(),
            &config,
            protocol_headers.clone(),
            sse_tx.clone(),
            transport_ct.child_token(),
        );
    }

    loop {
        if retrying_recovery && recovery_posts.is_empty() && posts.is_empty() {
            retrying_recovery = false;
        }

        if reinit_task.is_none()
            && !retrying_recovery
            && !recovery_posts.is_empty()
            && posts.is_empty()
            && control_posts.is_empty()
        {
            let Some(saved_init) = saved_init_request.clone() else {
                break;
            };
            session_ct.cancel();
            let reinit_client = client.clone();
            let reinit_uri = config.uri.clone();
            let reinit_headers = config.custom_headers.clone();
            let reinit_max = config.max_sse_event_size;
            let reinit_timeout = config.session_recovery_timeout;
            reinit_task = Some(spawn(async move {
                match timeout(
                    reinit_timeout,
                    perform_reinitialization(
                        reinit_client,
                        saved_init,
                        reinit_uri,
                        reinit_headers,
                        reinit_max,
                    ),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(StreamableHttpError::SessionRecoveryTimeout),
                }
            }));
        }

        if retrying_recovery
            && posts.len() < max_concurrent
            && let Some(request) = recovery_posts.pop_front()
        {
            start_ordinary_post(
                request,
                &client,
                &config,
                &session_id,
                &negotiated_version,
                &protocol_headers,
                &tool_header_cache,
                &session_ct,
                &transport_ct,
                &mut pending_stream_ids,
                &mut posts,
                &request_cancellations,
                true,
            );
            continue;
        }

        let accept_ordinary = reinit_task.is_none()
            && recovery_posts.is_empty()
            && !retrying_recovery
            && posts.len() < max_concurrent;
        let accept_control = control_posts.is_empty();

        type StreamOutcome = (Option<RequestId>, Result<(), StreamableHttpError>);
        enum WorkerEvent {
            Shutdown,
            Reinit(Result<Result<ReinitOutput, StreamableHttpError>, TaskError>),
            Control(Result<WorkerSendRequest, async_channel::RecvError>),
            Ordinary(Result<WorkerSendRequest, async_channel::RecvError>),
            Post(Option<Result<PostOutcome, TaskError>>),
            ControlPost(Option<Result<PostOutcome, TaskError>>),
            Sse(Result<ServerJsonRpcMessage, async_channel::RecvError>),
            StreamDone(Option<Result<StreamOutcome, TaskError>>),
        }

        let event = {
            let mut shutdown_fut = std::pin::pin!((&mut shutdown_rx).fuse());
            let mut reinit_fut = std::pin::pin!(
                async {
                    match reinit_task.as_mut() {
                        Some(task) => task.await,
                        None => std::future::pending().await,
                    }
                }
                .fuse()
            );
            let mut control_fut = std::pin::pin!(
                async {
                    if accept_control {
                        control_rx.recv().await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            let mut ordinary_fut = std::pin::pin!(
                async {
                    if accept_ordinary {
                        from_handler_rx.recv().await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            let mut posts_fut = std::pin::pin!(
                async {
                    if posts.is_empty() {
                        std::future::pending().await
                    } else {
                        posts.join_next().await
                    }
                }
                .fuse()
            );
            let mut control_posts_fut = std::pin::pin!(
                async {
                    if control_posts.is_empty() {
                        std::future::pending().await
                    } else {
                        control_posts.join_next().await
                    }
                }
                .fuse()
            );
            let mut sse_fut = std::pin::pin!(sse_rx.recv().fuse());
            let mut streams_fut = std::pin::pin!(
                async {
                    if streams.is_empty() {
                        std::future::pending().await
                    } else {
                        streams.join_next().await
                    }
                }
                .fuse()
            );
            futures_util::select_biased! {
                _ = shutdown_fut => WorkerEvent::Shutdown,
                reinit_result = reinit_fut => WorkerEvent::Reinit(reinit_result),
                control = control_fut => WorkerEvent::Control(control),
                ordinary = ordinary_fut => WorkerEvent::Ordinary(ordinary),
                outcome = posts_fut => WorkerEvent::Post(outcome),
                outcome = control_posts_fut => WorkerEvent::ControlPost(outcome),
                sse_msg = sse_fut => WorkerEvent::Sse(sse_msg),
                stream_done = streams_fut => WorkerEvent::StreamDone(stream_done),
            }
        };

        match event {
            WorkerEvent::Shutdown => break,
            WorkerEvent::Reinit(reinit_result) => {
                reinit_task = None;
                let recovery = match reinit_result {
                    Ok(result) => result,
                    Err(_) => Err(StreamableHttpError::TransportChannelClosed),
                };
                match recovery {
                    Ok((new_session_id, new_version, new_headers)) => {
                        streams.abort_all();
                        while streams.join_next().await.is_some() {}
                        stream_cancellations.clear();
                        while let Ok(msg) = sse_rx.try_recv() {
                            if let Some(done_id) =
                                clear_pending_response(&mut pending_stream_ids, &msg)
                            {
                                request_cancellations
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&done_id);
                            }
                            if to_handler_tx.send(msg).await.is_err() {
                                break;
                            }
                        }
                        let retry_ids: Vec<RequestId> = recovery_posts
                            .iter()
                            .filter_map(|req| client_request_id(&req.message))
                            .filter(|id| pending_stream_ids.remove(id))
                            .collect();
                        for lost_id in pending_stream_ids.drain() {
                            request_cancellations
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&lost_id);
                            let _ = to_handler_tx
                                .send(JsonRpcMessage::error(
                                    ErrorData::internal_error(
                                        "streamable HTTP session was re-initialized before the response arrived",
                                        None,
                                    ),
                                    Some(lost_id),
                                ))
                                .await;
                        }
                        pending_stream_ids.extend(retry_ids);
                        session_id = new_session_id;
                        negotiated_version = new_version;
                        protocol_headers = new_headers;
                        session_cleanup = session_id.as_ref().map(|sid| SessionCleanup {
                            client: client.clone(),
                            uri: config.uri.clone(),
                            session_id: sid.clone(),
                            protocol_headers: protocol_headers.clone(),
                        });
                        control_generation.fetch_add(1, Ordering::AcqRel);
                        session_ct = CancellationToken::new();
                        if let Some(sid) = &session_id {
                            spawn_common_stream(
                                &mut streams,
                                client.clone(),
                                sid.clone(),
                                &config,
                                protocol_headers.clone(),
                                sse_tx.clone(),
                                transport_ct.child_token(),
                            );
                        }
                        retrying_recovery = true;
                    }
                    Err(error) => {
                        session_ct = CancellationToken::new();
                        let mut first_error = Some(error);
                        for req in recovery_posts.drain(..) {
                            let req_id = client_request_id(&req.message);
                            if let Some(id) = &req_id {
                                request_cancellations
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(id);
                            }
                            let still_pending =
                                req_id.is_none_or(|id| pending_stream_ids.remove(&id));
                            let result = if still_pending {
                                Err(first_error
                                    .take()
                                    .unwrap_or(StreamableHttpError::SessionExpired))
                            } else {
                                Ok(())
                            };
                            let _ = req.responder.send(result);
                        }
                    }
                }
            }
            WorkerEvent::Control(control) => {
                let Ok(request) = control else {
                    break;
                };
                if request.responder.is_canceled() {
                    continue;
                }
                let cancelled_id = cancellation_request_id(&request.message);
                let current_gen = control_generation.load(Ordering::Acquire);
                if request.control_generation != current_gen {
                    let result = if cancelled_id.is_some() {
                        Ok(())
                    } else {
                        Err(StreamableHttpError::SessionExpired)
                    };
                    let _ = request.responder.send(result);
                    continue;
                }
                if let Some(req_id) = cancelled_id {
                    if let Some(token) = stream_cancellations.remove(&req_id) {
                        token.cancel();
                    }
                    pending_stream_ids.remove(&req_id);
                    if uses_modern_http {
                        let _ = request.responder.send(Ok(()));
                        continue;
                    }
                }
                let (version, headers) = request_version_headers(
                    &protocol_headers,
                    &request.message,
                    &negotiated_version,
                    &tool_header_cache,
                );
                let post_client = client.clone();
                let post_uri = config.uri.clone();
                let post_sid = session_id.clone();
                let post_max = config.max_sse_event_size;
                let post_timeout = config.control_request_timeout;
                let post_ct = transport_ct.child_token();
                control_posts.spawn(async move {
                    let mut req = request;
                    let message = req.message.clone();
                    let response = {
                        let mut cancel_fut = std::pin::pin!(post_ct.cancelled().fuse());
                        let mut responder_fut = std::pin::pin!(req.responder.cancellation().fuse());
                        let mut sleep_fut = std::pin::pin!(sleep(post_timeout).fuse());
                        let mut post_fut = std::pin::pin!(
                            post_client
                                .post_message_with_max_sse_event_size(
                                    post_uri, message, post_sid, None, headers, post_max,
                                )
                                .fuse()
                        );
                        futures_util::select_biased! {
                            _ = cancel_fut => None,
                            _ = responder_fut => None,
                            _ = sleep_fut => Some(Err(StreamableHttpError::ControlRequestTimeout)),
                            res = post_fut => Some(res),
                        }
                    };
                    PostOutcome {
                        request: req,
                        response,
                        version,
                        is_control: true,
                    }
                });
            }
            WorkerEvent::Ordinary(ordinary) => {
                let Ok(request) = ordinary else {
                    break;
                };
                start_ordinary_post(
                    request,
                    &client,
                    &config,
                    &session_id,
                    &negotiated_version,
                    &protocol_headers,
                    &tool_header_cache,
                    &session_ct,
                    &transport_ct,
                    &mut pending_stream_ids,
                    &mut posts,
                    &request_cancellations,
                    false,
                );
            }
            WorkerEvent::Post(Some(outcome)) => {
                let Ok(outcome) = outcome else {
                    continue;
                };
                if handle_post_outcome(
                    outcome,
                    &client,
                    &config,
                    &session_id,
                    &protocol_headers,
                    uses_modern_http,
                    retrying_recovery,
                    saved_init_request.is_some(),
                    &transport_ct,
                    &sse_tx,
                    &to_handler_tx,
                    &mut tool_header_cache,
                    &mut pending_stream_ids,
                    &mut stream_cancellations,
                    &mut recovery_posts,
                    &mut streams,
                    &request_cancellations,
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            WorkerEvent::ControlPost(Some(outcome)) => {
                let Ok(outcome) = outcome else {
                    continue;
                };
                if handle_post_outcome(
                    outcome,
                    &client,
                    &config,
                    &session_id,
                    &protocol_headers,
                    uses_modern_http,
                    retrying_recovery,
                    saved_init_request.is_some(),
                    &transport_ct,
                    &sse_tx,
                    &to_handler_tx,
                    &mut tool_header_cache,
                    &mut pending_stream_ids,
                    &mut stream_cancellations,
                    &mut recovery_posts,
                    &mut streams,
                    &request_cancellations,
                )
                .await
                .is_err()
                {
                    break;
                }
            }
            WorkerEvent::Sse(sse_msg) => {
                let Ok(mut msg) = sse_msg else {
                    break;
                };
                if let Some(req_id) = clear_pending_response(&mut pending_stream_ids, &msg) {
                    stream_cancellations.remove(&req_id);
                    request_cancellations
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&req_id);
                }
                cache_tools_from_response(&mut tool_header_cache, &mut msg, &negotiated_version);
                if to_handler_tx.send(msg).await.is_err() {
                    break;
                }
            }
            WorkerEvent::StreamDone(Some(stream_done)) => {
                if let Ok((Some(req_id), _)) = stream_done {
                    while let Ok(mut msg) = sse_rx.try_recv() {
                        if let Some(done_id) = clear_pending_response(&mut pending_stream_ids, &msg)
                        {
                            stream_cancellations.remove(&done_id);
                            request_cancellations
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&done_id);
                        }
                        cache_tools_from_response(
                            &mut tool_header_cache,
                            &mut msg,
                            &negotiated_version,
                        );
                        if to_handler_tx.send(msg).await.is_err() {
                            break;
                        }
                    }
                    let cancelled = stream_cancellations
                        .remove(&req_id)
                        .is_some_and(|token| token.is_cancelled());
                    request_cancellations
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&req_id);
                    if pending_stream_ids.remove(&req_id) && !cancelled {
                        let _ = to_handler_tx
                            .send(JsonRpcMessage::error(
                                ErrorData::transport_closed(
                                    "streamable HTTP response stream closed before its final response",
                                ),
                                Some(req_id),
                            ))
                            .await;
                    }
                }
            }
            WorkerEvent::Post(None)
            | WorkerEvent::ControlPost(None)
            | WorkerEvent::StreamDone(None) => {}
        }
    }

    transport_ct.cancel();
    session_ct.cancel();
    if let Some(mut task) = reinit_task.take() {
        task.abort();
    }
    posts.abort_all();
    control_posts.abort_all();
    streams.abort_all();
    request_cancellations
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    cleanup_session(session_cleanup).await;
}

#[allow(clippy::too_many_arguments)]
fn start_ordinary_post<C: StreamableHttpClient>(
    mut request: WorkerSendRequest,
    client: &C,
    config: &StreamableHttpTransportConfig,
    session_id: &Option<Arc<str>>,
    negotiated_version: &str,
    protocol_headers: &HashMap<HeaderName, HeaderValue>,
    tool_header_cache: &HashMap<String, Arc<Map<String, Value>>>,
    session_ct: &CancellationToken,
    transport_ct: &CancellationToken,
    pending_stream_ids: &mut HashSet<RequestId>,
    posts: &mut JoinSet<PostOutcome>,
    request_cancellations: &Arc<Mutex<HashMap<RequestId, CancellationToken>>>,
    retrying_recovery: bool,
) {
    let req_id = client_request_id(&request.message);
    let cancelled = request.responder.is_canceled()
        || request
            .cancel_token
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled);
    let already_answered = retrying_recovery
        && req_id
            .as_ref()
            .is_some_and(|id| !pending_stream_ids.contains(id));
    if cancelled || already_answered {
        if let Some(id) = &req_id {
            if retrying_recovery {
                pending_stream_ids.remove(id);
            }
            request_cancellations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
        }
        let _ = request.responder.send(Ok(()));
        return;
    }
    let (version, headers) = request_version_headers(
        protocol_headers,
        &request.message,
        negotiated_version,
        tool_header_cache,
    );
    if let Some(id) = req_id {
        pending_stream_ids.insert(id);
    }
    let post_client = client.clone();
    let post_uri = config.uri.clone();
    let post_sid = session_id.clone();
    let post_max = config.max_sse_event_size;
    let cancel_ct = request
        .cancel_token
        .clone()
        .unwrap_or_else(|| transport_ct.child_token());
    let sess_ct = session_ct.clone();
    let trans_ct = transport_ct.clone();
    posts.spawn(async move {
        let message = request.message.clone();
        let response = {
            let mut trans_fut = std::pin::pin!(trans_ct.cancelled().fuse());
            let mut cancel_fut = std::pin::pin!(cancel_ct.cancelled().fuse());
            let mut responder_fut = std::pin::pin!(request.responder.cancellation().fuse());
            let mut sess_fut = std::pin::pin!(sess_ct.cancelled().fuse());
            let mut post_fut = std::pin::pin!(
                post_client
                    .post_message_with_max_sse_event_size(
                        post_uri, message, post_sid, None, headers, post_max,
                    )
                    .fuse()
            );
            futures_util::select_biased! {
                _ = trans_fut => None,
                _ = cancel_fut => None,
                _ = responder_fut => None,
                _ = sess_fut => Some(Err(StreamableHttpError::SessionRecoveryTimeout)),
                res = post_fut => Some(res),
            }
        };
        PostOutcome {
            request,
            response,
            version,
            is_control: false,
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn handle_post_outcome<C: StreamableHttpClient>(
    outcome: PostOutcome,
    client: &C,
    config: &StreamableHttpTransportConfig,
    session_id: &Option<Arc<str>>,
    protocol_headers: &HashMap<HeaderName, HeaderValue>,
    uses_modern_http: bool,
    retrying_recovery: bool,
    has_saved_init: bool,
    transport_ct: &CancellationToken,
    sse_tx: &async_channel::Sender<ServerJsonRpcMessage>,
    to_handler_tx: &async_channel::Sender<ServerJsonRpcMessage>,
    tool_header_cache: &mut HashMap<String, Arc<Map<String, Value>>>,
    pending_stream_ids: &mut HashSet<RequestId>,
    stream_cancellations: &mut HashMap<RequestId, CancellationToken>,
    recovery_posts: &mut VecDeque<WorkerSendRequest>,
    streams: &mut JoinSet<(Option<RequestId>, Result<(), StreamableHttpError>)>,
    request_cancellations: &Arc<Mutex<HashMap<RequestId, CancellationToken>>>,
) -> Result<(), ()> {
    let req_id = client_request_id(&outcome.request.message);
    if !outcome.is_control
        && req_id
            .as_ref()
            .is_some_and(|id| !pending_stream_ids.contains(id))
    {
        if let Some(id) = &req_id {
            request_cancellations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
        }
        let _ = outcome.request.responder.send(Ok(()));
        return Ok(());
    }
    let will_retry = matches!(
        &outcome.response,
        Some(Err(StreamableHttpError::SessionExpired))
    ) && !outcome.is_control
        && !retrying_recovery
        && config.reinit_on_expired_session
        && has_saved_init;
    let awaits_stream = matches!(
        &outcome.response,
        Some(Ok(
            StreamableHttpPostResponse::Accepted | StreamableHttpPostResponse::Sse(..)
        ))
    );
    if !will_retry
        && !awaits_stream
        && let Some(id) = &req_id
    {
        pending_stream_ids.remove(id);
        request_cancellations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }
    let Some(response) = outcome.response else {
        let _ = outcome.request.responder.send(Ok(()));
        return Ok(());
    };
    if will_retry {
        recovery_posts.push_back(outcome.request);
        return Ok(());
    }
    let send_result = match response {
        Err(error) => Err(error),
        Ok(StreamableHttpPostResponse::Accepted) => Ok(()),
        Ok(StreamableHttpPostResponse::Json(mut message, _)) => {
            cache_tools_from_response(tool_header_cache, &mut message, &outcome.version);
            if to_handler_tx.send(message).await.is_err() {
                return Err(());
            }
            Ok(())
        }
        Ok(StreamableHttpPostResponse::Sse(stream, _)) => {
            let stream_ct = outcome
                .request
                .cancel_token
                .clone()
                .unwrap_or_else(|| transport_ct.child_token());
            if let Some(id) = &req_id {
                stream_cancellations.insert(id.clone(), stream_ct.clone());
            }
            let pump = SsePump {
                client: client.clone(),
                uri: config.uri.clone(),
                session_id: session_id.clone(),
                protocol_headers: protocol_headers.clone(),
                max_sse_event_size: config.max_sse_event_size,
                retry_config: config.retry_config.clone(),
                sse_tx: sse_tx.clone(),
                close_on_response: true,
                reconnect_only_with_event_id: true,
                related: req_id.clone(),
            };
            let stream_req_id = req_id.clone();
            let combined_ct = if uses_modern_http {
                stream_ct.clone()
            } else {
                transport_ct.child_token()
            };
            streams.spawn(async move {
                let result = {
                    let mut cancel_fut = std::pin::pin!(stream_ct.cancelled().fuse());
                    let mut pump_fut =
                        std::pin::pin!(pump_sse_stream(*stream, pump, combined_ct).fuse());
                    futures_util::select_biased! {
                        _ = cancel_fut => Ok(()),
                        res = pump_fut => res,
                    }
                };
                (stream_req_id, result)
            });
            Ok(())
        }
    };
    let _ = outcome.request.responder.send(send_result);
    Ok(())
}

async fn cleanup_session<C: StreamableHttpClient>(cleanup: Option<SessionCleanup<C>>) {
    let Some(cleanup) = cleanup else {
        return;
    };
    let _ = timeout(
        SESSION_CLEANUP_TIMEOUT,
        cleanup.client.delete_session(
            cleanup.uri,
            cleanup.session_id,
            None,
            cleanup.protocol_headers,
        ),
    )
    .await;
}
