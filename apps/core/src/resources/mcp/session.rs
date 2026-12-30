use super::protocol::{
    ClientConfig, DiscoverResult, ErrorCode, ErrorData, InitializeResult, JsonRpcMessage,
    JsonRpcNotification, JsonRpcRequest, META_CLIENT_CAPABILITIES, META_CLIENT_INFO,
    META_PROTOCOL_VERSION, META_SUBSCRIPTION_ID, RequestId, ServerPeerInfo, SubscriptionFilter,
    has_initialize,
};
use crate::exec::{CancellationToken, JoinSet, TaskHandle, spawn};
use futures_channel::oneshot;
use futures_util::FutureExt;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    fmt,
    future::Future,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

pub(crate) trait TransportError: std::error::Error + Send + Sync + 'static {
    fn auth_challenge(&self) -> Option<&str> {
        None
    }
}

impl TransportError for std::io::Error {}

pub(crate) trait Transport: Send + 'static {
    type Error: TransportError;
    fn send(
        &mut self,
        message: JsonRpcMessage,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static;
    fn receive(&mut self) -> impl Future<Output = Option<JsonRpcMessage>> + Send;
    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

#[derive(Debug)]
pub(crate) enum ServiceError {
    McpError(ErrorData),
    TransportSend(String),
    TransportClosed,
    UnexpectedResponse,
    Timeout { timeout: Duration },
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::McpError(error) => write!(f, "Mcp error: {error}"),
            Self::TransportSend(error) => write!(f, "Transport send error: {error}"),
            Self::TransportClosed => f.write_str("Transport closed"),
            Self::UnexpectedResponse => f.write_str("Unexpected response type"),
            Self::Timeout { timeout } => {
                write!(f, "request timeout after {}ms", timeout.as_millis())
            }
        }
    }
}

impl std::error::Error for ServiceError {}

#[derive(Debug)]
pub(crate) enum ClientInitializeError {
    ConnectionClosed(String),
    ExpectedInitResult(Option<Value>),
    ConflictInitResponseId(RequestId, RequestId),
    UncorrelatedErrorResponse {
        expected: RequestId,
        received: RequestId,
    },
    Transport {
        message: String,
        auth_challenge: Option<String>,
        context: &'static str,
    },
    JsonRpcError(ErrorData),
    NoCompatibleProtocolVersion {
        client_supported: Vec<String>,
        server_supported: Vec<String>,
    },
    NoPreferredProtocolVersion,
}

impl ClientInitializeError {
    pub(crate) fn transport<E: TransportError>(error: E, context: &'static str) -> Self {
        Self::Transport {
            auth_challenge: error.auth_challenge().map(str::to_owned),
            message: error.to_string(),
            context,
        }
    }

    pub(crate) fn auth_challenge(&self) -> Option<&str> {
        match self {
            Self::Transport { auth_challenge, .. } => auth_challenge.as_deref(),
            _ => None,
        }
    }
}

impl fmt::Display for ClientInitializeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectionClosed(context) => write!(f, "connection closed: {context}"),
            Self::ExpectedInitResult(result) => {
                write!(f, "expect initialized result, but received: {result:?}")
            }
            Self::ConflictInitResponseId(expected, actual) => {
                write!(
                    f,
                    "conflict initialized response id: expected {expected}, got {actual}"
                )
            }
            Self::UncorrelatedErrorResponse { expected, received } => write!(
                f,
                "uncorrelated error response: expected id {expected}, error response carried {received}"
            ),
            Self::Transport {
                message, context, ..
            } => write!(f, "Send message error {message}, when {context}"),
            Self::JsonRpcError(error) => write!(f, "JSON-RPC error: {error}"),
            Self::NoCompatibleProtocolVersion {
                client_supported,
                server_supported,
            } => write!(
                f,
                "no compatible protocol version (client: {client_supported:?}, server: {server_supported:?})"
            ),
            Self::NoPreferredProtocolVersion => {
                f.write_str("discover startup requires at least one preferred protocol version")
            }
        }
    }
}

impl std::error::Error for ClientInitializeError {}

pub(crate) trait ClientHandler: Send + Sync + 'static {
    fn handle_request(
        &self,
        request: JsonRpcRequest,
        cancelled: CancellationToken,
    ) -> impl Future<Output = Result<Value, ErrorData>> + Send + 'static;
    fn handle_response(&self, _: &RequestId) {}
    fn handle_notification(
        &self,
        notification: JsonRpcNotification,
    ) -> impl Future<Output = ()> + Send + '_;
    fn client_config(&self) -> ClientConfig;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClientLifecycleMode {
    Initialize,
    Discover { preferred_versions: Vec<String> },
}

#[derive(Debug, Clone)]
struct ClientRequestMeta {
    protocol_version: String,
    client_info: Value,
    client_capabilities: Value,
}

enum Outbound {
    Request {
        request: JsonRpcRequest,
        responder: oneshot::Sender<Result<Value, ServiceError>>,
    },
    Notification {
        notification: JsonRpcNotification,
        send_ack: Option<oneshot::Sender<Result<(), ServiceError>>>,
    },
    Response(JsonRpcMessage),
}

#[derive(Clone)]
pub(crate) struct ClientPeer {
    outbound: async_channel::Sender<Outbound>,
    next_id: Arc<AtomicU64>,
    next_progress: Arc<AtomicU64>,
    peer_info: Arc<RwLock<Option<Arc<ServerPeerInfo>>>>,
    client_meta: Arc<OnceLock<ClientRequestMeta>>,
    subscriptions: Arc<Mutex<HashMap<RequestId, async_channel::Sender<JsonRpcNotification>>>>,
    closed: Arc<AtomicBool>,
    ended: CancellationToken,
}

impl ClientPeer {
    fn new(
        outbound: async_channel::Sender<Outbound>,
        next_id: Arc<AtomicU64>,
        closed: Arc<AtomicBool>,
    ) -> Self {
        Self {
            outbound,
            next_id,
            next_progress: Arc::new(AtomicU64::new(0)),
            peer_info: Arc::new(RwLock::new(None)),
            client_meta: Arc::new(OnceLock::new()),
            subscriptions: Arc::new(Mutex::new(HashMap::new())),
            closed,
            ended: CancellationToken::new(),
        }
    }

    pub(crate) fn alloc_id(&self) -> RequestId {
        RequestId::Number(self.next_id.fetch_add(1, Ordering::SeqCst) as i64)
    }

    fn alloc_progress_token(&self) -> i64 {
        self.next_progress.fetch_add(1, Ordering::SeqCst) as i64
    }

    fn set_peer_info(&self, info: ServerPeerInfo) {
        *self.peer_info.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(info));
    }

    fn set_client_meta(&self, meta: ClientRequestMeta) {
        let _ = self.client_meta.set(meta);
    }

    pub(crate) fn peer_info(&self) -> Option<Arc<ServerPeerInfo>> {
        self.peer_info
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn ended(&self) -> CancellationToken {
        self.ended.clone()
    }

    pub(crate) fn is_transport_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire) || self.outbound.is_closed()
    }

    fn unregister_subscription(&self, id: &RequestId) {
        self.subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    fn attach_request_meta(
        &self,
        params: Option<Value>,
        with_progress_token: bool,
    ) -> Option<Value> {
        let mut object = match params {
            Some(Value::Object(map)) => map,
            Some(other) => return Some(other),
            None => Map::new(),
        };
        let meta_entry = object
            .entry("_meta".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(meta) = meta_entry.as_object_mut() {
            if let Some(client_meta) = self.client_meta.get() {
                meta.entry(META_PROTOCOL_VERSION.to_owned())
                    .or_insert_with(|| Value::String(client_meta.protocol_version.clone()));
                meta.entry(META_CLIENT_INFO.to_owned())
                    .or_insert_with(|| client_meta.client_info.clone());
                meta.entry(META_CLIENT_CAPABILITIES.to_owned())
                    .or_insert_with(|| client_meta.client_capabilities.clone());
            }
            if with_progress_token {
                meta.insert("progressToken".into(), json!(self.alloc_progress_token()));
            }
        }
        if object
            .get("_meta")
            .and_then(Value::as_object)
            .is_some_and(Map::is_empty)
        {
            object.remove("_meta");
        }
        Some(Value::Object(object))
    }

    pub(crate) async fn send_cancellable_request(
        &self,
        id: RequestId,
        method: impl Into<String>,
        params: Option<Value>,
        app_read: bool,
        timeout: Option<Duration>,
    ) -> Result<RequestHandle, ServiceError> {
        let params = self.attach_request_meta(params, true);
        let (responder, rx) = oneshot::channel();
        let request = JsonRpcRequest {
            id: id.clone(),
            method: method.into(),
            params,
            app_read,
            related: None,
        };
        self.outbound
            .send(Outbound::Request { request, responder })
            .await
            .map_err(|_| ServiceError::TransportClosed)?;
        Ok(RequestHandle {
            id,
            rx,
            timeout,
            peer: self.clone(),
        })
    }

    async fn send_notification(
        &self,
        method: impl Into<String>,
        params: Option<Value>,
    ) -> Result<(), ServiceError> {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.outbound
            .send(Outbound::Notification {
                notification: JsonRpcNotification {
                    method: method.into(),
                    params,
                },
                send_ack: Some(ack_tx),
            })
            .await
            .map_err(|_| ServiceError::TransportClosed)?;
        ack_rx.await.map_err(|_| ServiceError::TransportClosed)?
    }

    pub(crate) async fn send_cancelled(
        &self,
        id: RequestId,
        reason: Option<String>,
    ) -> Result<(), ServiceError> {
        self.send_notification(
            "notifications/cancelled",
            Some(cancelled_params(id, reason)),
        )
        .await
    }

    fn try_cancel_request(&self, id: RequestId, reason: Option<String>) {
        let _ = self.outbound.try_send(Outbound::Notification {
            notification: JsonRpcNotification {
                method: "notifications/cancelled".into(),
                params: Some(cancelled_params(id, reason)),
            },
            send_ack: None,
        });
    }

    pub(crate) async fn listen(
        &self,
        filter: SubscriptionFilter,
    ) -> Result<Subscription, ServiceError> {
        let id = self.alloc_id();
        let (sub_tx, sub_rx) = async_channel::bounded(64);
        self.subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), sub_tx);
        let params = self.attach_request_meta(Some(json!({ "notifications": filter })), false);
        let (responder, mut response_rx) = oneshot::channel();
        let request = JsonRpcRequest {
            id: id.clone(),
            method: "subscriptions/listen".into(),
            params,
            app_read: false,
            related: None,
        };
        if self
            .outbound
            .send(Outbound::Request { request, responder })
            .await
            .is_err()
        {
            self.unregister_subscription(&id);
            return Err(ServiceError::TransportClosed);
        }

        struct PendingGuard<'a> {
            peer: &'a ClientPeer,
            id: Option<RequestId>,
        }
        impl Drop for PendingGuard<'_> {
            fn drop(&mut self) {
                if let Some(id) = self.id.take() {
                    self.peer.unregister_subscription(&id);
                    self.peer.try_cancel_request(
                        id,
                        Some("subscription establishment cancelled".into()),
                    );
                }
            }
        }
        let mut guard = PendingGuard {
            peer: self,
            id: Some(id.clone()),
        };

        enum ListenEvent {
            Notification(Result<JsonRpcNotification, async_channel::RecvError>),
            Response(Result<Result<Value, ServiceError>, oneshot::Canceled>),
        }
        let event = {
            let mut notif_fut = std::pin::pin!(sub_rx.recv().fuse());
            let mut resp_fut = std::pin::pin!((&mut response_rx).fuse());
            futures_util::select_biased! {
                notification = notif_fut => ListenEvent::Notification(notification),
                response = resp_fut => ListenEvent::Response(response),
            }
        };
        match event {
            ListenEvent::Notification(notification) => {
                let Ok(notification) = notification else {
                    return Err(ServiceError::TransportClosed);
                };
                if notification_subscription_id(&notification).as_ref() != Some(&id) {
                    return Err(ServiceError::UnexpectedResponse);
                }
                if notification.method != "notifications/subscriptions/acknowledged" {
                    return Err(ServiceError::UnexpectedResponse);
                }
                let accepted = notification
                    .params
                    .as_ref()
                    .and_then(|params| params.get("notifications"))
                    .cloned()
                    .and_then(|value| serde_json::from_value::<SubscriptionFilter>(value).ok())
                    .ok_or(ServiceError::UnexpectedResponse)?;
                if !accepted.is_subset_of(&filter) {
                    return Err(ServiceError::UnexpectedResponse);
                }
                guard.id = None;
                Ok(Subscription {
                    id,
                    acknowledged: accepted,
                    notifications: sub_rx,
                    response_rx: Some(response_rx),
                    peer: self.clone(),
                    ended: false,
                })
            }
            ListenEvent::Response(response) => {
                guard.id = None;
                self.unregister_subscription(&id);
                match response {
                    Ok(Err(error)) => Err(error),
                    Ok(Ok(_)) => Err(ServiceError::UnexpectedResponse),
                    Err(_) => Err(ServiceError::TransportClosed),
                }
            }
        }
    }
}

fn cancelled_params(id: RequestId, reason: Option<String>) -> Value {
    let mut map = Map::new();
    map.insert("requestId".into(), id.to_json_value());
    if let Some(reason) = reason {
        map.insert("reason".into(), Value::String(reason));
    }
    Value::Object(map)
}

fn notification_subscription_id(notification: &JsonRpcNotification) -> Option<RequestId> {
    notification
        .params
        .as_ref()?
        .get("_meta")?
        .get(META_SUBSCRIPTION_ID)
        .and_then(|value| serde_json::from_value::<RequestId>(value.clone()).ok())
}

pub(crate) struct RequestHandle {
    pub id: RequestId,
    rx: oneshot::Receiver<Result<Value, ServiceError>>,
    timeout: Option<Duration>,
    peer: ClientPeer,
}

impl RequestHandle {
    pub(crate) async fn await_response(self) -> Result<Value, ServiceError> {
        match self.timeout {
            Some(timeout) => match crate::exec::timeout(timeout, self.rx).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(ServiceError::TransportClosed),
                Err(_) => {
                    let _ = self
                        .peer
                        .send_cancelled(self.id, Some("request timeout".into()))
                        .await;
                    Err(ServiceError::Timeout { timeout })
                }
            },
            None => self.rx.await.map_err(|_| ServiceError::TransportClosed)?,
        }
    }
}

pub(crate) struct Subscription {
    id: RequestId,
    acknowledged: SubscriptionFilter,
    notifications: async_channel::Receiver<JsonRpcNotification>,
    response_rx: Option<oneshot::Receiver<Result<Value, ServiceError>>>,
    peer: ClientPeer,
    ended: bool,
}

impl Subscription {
    pub(crate) async fn next(&mut self) -> Result<Option<JsonRpcNotification>, ServiceError> {
        if self.ended {
            return Ok(None);
        }
        let Some(mut response_rx) = self.response_rx.take() else {
            self.ended = true;
            return Ok(None);
        };
        enum SubEvent {
            Notification(Result<JsonRpcNotification, async_channel::RecvError>),
            Response(Result<Result<Value, ServiceError>, oneshot::Canceled>),
        }
        let event = {
            let mut notif_fut = std::pin::pin!(self.notifications.recv().fuse());
            let mut resp_fut = std::pin::pin!((&mut response_rx).fuse());
            futures_util::select_biased! {
                notification = notif_fut => SubEvent::Notification(notification),
                response = resp_fut => SubEvent::Response(response),
            }
        };
        let outcome = match event {
            SubEvent::Notification(notification) => {
                let Ok(notification) = notification else {
                    let response = response_rx.await;
                    return self.finish_response(response);
                };
                if notification.method == "notifications/cancelled" {
                    let cancelled_id = notification
                        .params
                        .as_ref()
                        .and_then(|params| params.get("requestId"))
                        .and_then(|value| serde_json::from_value::<RequestId>(value.clone()).ok());
                    if cancelled_id.as_ref() != Some(&self.id) {
                        self.cancel_abrupt("subscription cancellation ID mismatch")
                            .await;
                        return Err(ServiceError::UnexpectedResponse);
                    }
                    self.finish();
                    return Ok(None);
                }
                if notification_subscription_id(&notification).as_ref() != Some(&self.id) {
                    self.cancel_abrupt("subscription notification ID mismatch")
                        .await;
                    return Err(ServiceError::UnexpectedResponse);
                }
                if !self.accepts(&notification) {
                    self.cancel_abrupt(
                        "subscription notification was outside the acknowledged filter",
                    )
                    .await;
                    return Err(ServiceError::UnexpectedResponse);
                }
                Ok(Some(notification))
            }
            SubEvent::Response(response) => return self.finish_response(response),
        };
        self.response_rx = Some(response_rx);
        outcome
    }

    fn accepts(&self, notification: &JsonRpcNotification) -> bool {
        match notification.method.as_str() {
            "notifications/tools/list_changed" => {
                self.acknowledged.tools_list_changed == Some(true)
            }
            "notifications/prompts/list_changed" => {
                self.acknowledged.prompts_list_changed == Some(true)
            }
            "notifications/resources/list_changed" => {
                self.acknowledged.resources_list_changed == Some(true)
            }
            "notifications/resources/updated" => {
                let uri = notification
                    .params
                    .as_ref()
                    .and_then(|params| params.get("uri"))
                    .and_then(Value::as_str);
                uri.is_some_and(|uri| {
                    self.acknowledged
                        .resource_subscriptions
                        .as_ref()
                        .is_some_and(|uris| uris.iter().any(|allowed| allowed == uri))
                })
            }
            _ => false,
        }
    }

    fn finish(&mut self) {
        self.response_rx = None;
        self.ended = true;
        self.peer.unregister_subscription(&self.id);
    }

    async fn cancel_abrupt(&mut self, reason: &'static str) {
        self.finish();
        let _ = self
            .peer
            .send_cancelled(self.id.clone(), Some(reason.into()))
            .await;
    }

    fn finish_response(
        &mut self,
        response: Result<Result<Value, ServiceError>, oneshot::Canceled>,
    ) -> Result<Option<JsonRpcNotification>, ServiceError> {
        self.finish();
        match response {
            Ok(Ok(_)) | Ok(Err(ServiceError::TransportClosed)) | Err(_) => Ok(None),
            Ok(Err(error)) => Err(error),
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if !self.ended {
            self.ended = true;
            self.peer.unregister_subscription(&self.id);
            self.peer
                .try_cancel_request(self.id.clone(), Some("subscription handle dropped".into()));
        }
    }
}

pub(crate) struct ClientSession {
    peer: ClientPeer,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<TaskHandle<()>>,
}

impl ClientSession {
    pub(crate) fn peer(&self) -> &ClientPeer {
        &self.peer
    }

    pub(crate) fn peer_info(&self) -> Option<Arc<ServerPeerInfo>> {
        self.peer.peer_info()
    }

    pub(crate) async fn cancel(mut self) -> Result<(), ServiceError> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            task.await.map_err(|_| ServiceError::TransportClosed)?;
        }
        Ok(())
    }
}

impl Drop for ClientSession {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            task.detach();
        }
    }
}

pub(crate) async fn serve_client<H, T>(
    handler: H,
    mut transport: T,
    lifecycle: ClientLifecycleMode,
) -> Result<ClientSession, ClientInitializeError>
where
    H: ClientHandler,
    T: Transport,
{
    let next_id = Arc::new(AtomicU64::new(0));
    let closed = Arc::new(AtomicBool::new(false));
    let (outbound_tx, outbound_rx) = async_channel::bounded::<Outbound>(256);
    let peer = ClientPeer::new(outbound_tx.clone(), next_id, closed.clone());
    let config = handler.client_config();

    let startup = match lifecycle {
        ClientLifecycleMode::Initialize => {
            legacy_startup(&handler, &mut transport, &peer, &config).await
        }
        ClientLifecycleMode::Discover { preferred_versions } => {
            discover_startup(&handler, &mut transport, &peer, &config, preferred_versions).await
        }
    };
    if let Err(error) = startup {
        let _ = transport.close().await;
        return Err(error);
    }

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let loop_peer = peer.clone();
    let task = spawn(run_client_loop(
        Arc::new(handler),
        transport,
        loop_peer,
        outbound_tx,
        outbound_rx,
        closed,
        shutdown_rx,
    ));
    Ok(ClientSession {
        peer,
        shutdown: Some(shutdown_tx),
        task: Some(task),
    })
}

async fn expect_startup_response<H, T>(
    handler: &H,
    transport: &mut T,
    context: &'static str,
    expected_id: &RequestId,
) -> Result<Value, ClientInitializeError>
where
    H: ClientHandler,
    T: Transport,
{
    loop {
        let message = transport
            .receive()
            .await
            .ok_or_else(|| ClientInitializeError::ConnectionClosed(context.into()))?;
        match message {
            JsonRpcMessage::Response(response) => {
                if !expected_id.matches_response_id(&response.id) {
                    return Err(ClientInitializeError::ConflictInitResponseId(
                        expected_id.clone(),
                        response.id,
                    ));
                }
                return Ok(response.result);
            }
            JsonRpcMessage::Error(error) => {
                return Err(match error.id {
                    Some(ref id) if expected_id.matches_response_id(id) => {
                        ClientInitializeError::JsonRpcError(error.error)
                    }
                    None => ClientInitializeError::JsonRpcError(error.error),
                    Some(received) => ClientInitializeError::UncorrelatedErrorResponse {
                        expected: expected_id.clone(),
                        received,
                    },
                });
            }
            JsonRpcMessage::Notification(notification)
                if notification.method == "notifications/message" =>
            {
                handler.handle_notification(notification).await;
            }
            JsonRpcMessage::Request(request) if request.method == "ping" => {}
            _ => {}
        }
    }
}

async fn legacy_startup<H, T>(
    handler: &H,
    transport: &mut T,
    peer: &ClientPeer,
    config: &ClientConfig,
) -> Result<(), ClientInitializeError>
where
    H: ClientHandler,
    T: Transport,
{
    let id = peer.alloc_id();
    let params = serde_json::to_value(config).expect("MCP ClientConfig serialization");
    transport
        .send(JsonRpcMessage::request(
            id.clone(),
            "initialize",
            Some(params),
        ))
        .await
        .map_err(|error| ClientInitializeError::transport(error, "send initialize request"))?;

    let raw = expect_startup_response(handler, transport, "initialize response", &id).await?;
    let init_result = serde_json::from_value::<InitializeResult>(raw.clone())
        .map_err(|_| ClientInitializeError::ExpectedInitResult(Some(raw)))?;
    if !has_initialize(&init_result.protocol_version) {
        peer.set_client_meta(ClientRequestMeta {
            protocol_version: init_result.protocol_version.clone(),
            client_info: serde_json::to_value(&config.client_info)
                .expect("MCP client_info serialization"),
            client_capabilities: config.capabilities.clone(),
        });
    }
    peer.set_peer_info(ServerPeerInfo::from_initialize(init_result));

    transport
        .send(JsonRpcMessage::notification(
            "notifications/initialized",
            None,
        ))
        .await
        .map_err(|error| {
            ClientInitializeError::transport(error, "send initialized notification")
        })?;
    Ok(())
}

async fn discover_startup<H, T>(
    handler: &H,
    transport: &mut T,
    peer: &ClientPeer,
    config: &ClientConfig,
    preferred_versions: Vec<String>,
) -> Result<(), ClientInitializeError>
where
    H: ClientHandler,
    T: Transport,
{
    if preferred_versions.is_empty() {
        return Err(ClientInitializeError::NoPreferredProtocolVersion);
    }
    let client_info =
        serde_json::to_value(&config.client_info).expect("MCP client_info serialization");
    let mut attempted = Vec::new();
    let mut candidate = preferred_versions[0].clone();
    loop {
        attempted.push(candidate.clone());
        let id = peer.alloc_id();
        let params = json!({
            "_meta": {
                META_PROTOCOL_VERSION: candidate,
                META_CLIENT_INFO: client_info,
                META_CLIENT_CAPABILITIES: config.capabilities,
            }
        });
        transport
            .send(JsonRpcMessage::request(
                id.clone(),
                "server/discover",
                Some(params),
            ))
            .await
            .map_err(|error| ClientInitializeError::transport(error, "send discover request"))?;

        match expect_startup_response(handler, transport, "discover response", &id).await {
            Ok(raw) => {
                let result = serde_json::from_value::<DiscoverResult>(raw.clone())
                    .map_err(|_| ClientInitializeError::ExpectedInitResult(Some(raw)))?;
                if !result.capabilities.is_object() {
                    return Err(ClientInitializeError::ExpectedInitResult(Some(json!({
                        "supportedVersions": result.supported_versions
                    }))));
                }
                let Some(selected) = preferred_versions
                    .iter()
                    .find(|version| result.supported_versions.contains(version))
                    .cloned()
                else {
                    return Err(ClientInitializeError::NoCompatibleProtocolVersion {
                        client_supported: preferred_versions,
                        server_supported: result.supported_versions,
                    });
                };
                peer.set_peer_info(ServerPeerInfo::from_discover(selected.clone(), result));
                peer.set_client_meta(ClientRequestMeta {
                    protocol_version: selected,
                    client_info,
                    client_capabilities: config.capabilities.clone(),
                });
                return Ok(());
            }
            Err(ClientInitializeError::JsonRpcError(error))
                if error.code == ErrorCode::UNSUPPORTED_PROTOCOL_VERSION =>
            {
                let supported = error
                    .data
                    .as_ref()
                    .and_then(|data| data.get("supported"))
                    .and_then(Value::as_array)
                    .map(|versions| {
                        versions
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let may_retry_current = attempted
                    .iter()
                    .filter(|version| *version == &candidate)
                    .count()
                    == 1;
                let next = preferred_versions
                    .iter()
                    .find(|version| {
                        supported.contains(version)
                            && (!attempted.contains(version)
                                || (may_retry_current && *version == &candidate))
                    })
                    .cloned();
                let Some(next) = next else {
                    return Err(ClientInitializeError::NoCompatibleProtocolVersion {
                        client_supported: preferred_versions,
                        server_supported: supported,
                    });
                };
                candidate = next;
            }
            Err(error) => return Err(error),
        }
    }
}

fn remove_pending<T>(pending: &Mutex<HashMap<RequestId, T>>, id: &RequestId) -> Option<T> {
    let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
    map.remove(id).or_else(|| {
        id.numeric_string_value()
            .and_then(|n| map.remove(&RequestId::Number(n)))
    })
}

async fn run_client_loop<H, T>(
    handler: Arc<H>,
    mut transport: T,
    peer: ClientPeer,
    outbound_tx: async_channel::Sender<Outbound>,
    outbound_rx: async_channel::Receiver<Outbound>,
    closed: Arc<AtomicBool>,
    mut shutdown_rx: oneshot::Receiver<()>,
) where
    H: ClientHandler,
    T: Transport,
{
    let outbound_rx = crate::exec::Drained::new(outbound_rx);
    let ended = peer.ended().drop_guard();
    type PendingMap = HashMap<RequestId, oneshot::Sender<Result<Value, ServiceError>>>;
    let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
    let server_requests: Arc<Mutex<HashMap<RequestId, CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut send_tasks = JoinSet::new();
    let mut handler_tasks = JoinSet::new();

    enum LoopEvent {
        Shutdown,
        Outbound(Result<Outbound, async_channel::RecvError>),
        Incoming(Option<JsonRpcMessage>),
        TaskDone,
    }

    loop {
        let event = {
            let mut shutdown_fut = std::pin::pin!((&mut shutdown_rx).fuse());
            let mut outbound_fut = std::pin::pin!(outbound_rx.recv().fuse());
            let mut incoming_fut = std::pin::pin!(transport.receive().fuse());
            let mut send_fut = std::pin::pin!(
                async {
                    if send_tasks.is_empty() {
                        std::future::pending().await
                    } else {
                        send_tasks.join_next().await
                    }
                }
                .fuse()
            );
            let mut handler_fut = std::pin::pin!(
                async {
                    if handler_tasks.is_empty() {
                        std::future::pending().await
                    } else {
                        handler_tasks.join_next().await
                    }
                }
                .fuse()
            );
            futures_util::select_biased! {
                _ = shutdown_fut => LoopEvent::Shutdown,
                outbound = outbound_fut => LoopEvent::Outbound(outbound),
                incoming = incoming_fut => LoopEvent::Incoming(incoming),
                _ = send_fut => LoopEvent::TaskDone,
                _ = handler_fut => LoopEvent::TaskDone,
            }
        };
        match event {
            LoopEvent::Shutdown => break,
            LoopEvent::TaskDone => {}
            LoopEvent::Outbound(outbound) => {
                let Ok(outbound) = outbound else {
                    break;
                };
                match outbound {
                    Outbound::Request { request, responder } => {
                        let req_id = request.id.clone();
                        pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(req_id.clone(), responder);
                        let send_fut = transport.send(JsonRpcMessage::Request(request));
                        let pending = pending.clone();
                        send_tasks.spawn(async move {
                            if let Err(error) = send_fut.await
                                && let Some(responder) = remove_pending(&pending, &req_id)
                            {
                                let _ = responder
                                    .send(Err(ServiceError::TransportSend(error.to_string())));
                            }
                        });
                    }
                    Outbound::Notification {
                        notification,
                        send_ack,
                    } => {
                        if notification.method == "notifications/cancelled"
                            && let Some(cancelled_id) = notification
                                .params
                                .as_ref()
                                .and_then(|params| params.get("requestId"))
                                .and_then(|value| {
                                    serde_json::from_value::<RequestId>(value.clone()).ok()
                                })
                        {
                            remove_pending(&pending, &cancelled_id);
                        }
                        let send_fut = transport.send(JsonRpcMessage::Notification(notification));
                        send_tasks.spawn(async move {
                            let result = send_fut
                                .await
                                .map_err(|error| ServiceError::TransportSend(error.to_string()));
                            if let Some(ack) = send_ack {
                                let _ = ack.send(result);
                            }
                        });
                    }
                    Outbound::Response(message) => {
                        let send_fut = transport.send(message);
                        send_tasks.spawn(async move {
                            let _ = send_fut.await;
                        });
                    }
                }
            }
            LoopEvent::Incoming(incoming) => {
                let Some(message) = incoming else {
                    break;
                };
                match message {
                    JsonRpcMessage::Response(response) => {
                        handler.handle_response(&response.id);
                        if let Some(responder) = remove_pending(&pending, &response.id) {
                            let _ = responder.send(Ok(response.result));
                        }
                    }
                    JsonRpcMessage::Error(error) => {
                        if let Some(id) = &error.id {
                            handler.handle_response(id);
                        }
                        if let Some(id) = error.id
                            && let Some(responder) = remove_pending(&pending, &id)
                        {
                            let _ = responder.send(Err(ServiceError::McpError(error.error)));
                        }
                    }
                    JsonRpcMessage::Request(request) => {
                        let id = request.id.clone();
                        let token = CancellationToken::new();
                        server_requests
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(id.clone(), token.clone());
                        let handled = handler.handle_request(request, token);
                        let outbound_tx = outbound_tx.clone();
                        let server_requests = server_requests.clone();
                        handler_tasks.spawn(async move {
                            let reply = match handled.await {
                                Ok(result) => JsonRpcMessage::response(id.clone(), result),
                                Err(error) => JsonRpcMessage::error(error, Some(id.clone())),
                            };
                            server_requests
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&id);
                            let _ = outbound_tx.send(Outbound::Response(reply)).await;
                        });
                    }
                    JsonRpcMessage::Notification(notification) => {
                        if notification.method == "notifications/cancelled"
                            && let Some(cancelled_id) = notification
                                .params
                                .as_ref()
                                .and_then(|params| params.get("requestId"))
                                .and_then(|value| {
                                    serde_json::from_value::<RequestId>(value.clone()).ok()
                                })
                        {
                            if let Some(token) = remove_pending(&server_requests, &cancelled_id) {
                                token.cancel();
                                continue;
                            }
                            let sub_sender = peer
                                .subscriptions
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(&cancelled_id)
                                .cloned();
                            if let Some(sender) = sub_sender {
                                let _ = sender.try_send(notification);
                                continue;
                            }
                        }
                        if let Some(sub_id) = notification_subscription_id(&notification) {
                            let sub_sender = peer
                                .subscriptions
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(&sub_id)
                                .cloned();
                            if let Some(sender) = sub_sender {
                                let _ = sender.try_send(notification);
                                continue;
                            }
                        }
                        handler.handle_notification(notification).await;
                    }
                }
            }
        }
    }

    closed.store(true, Ordering::Release);
    drop(ended);
    drop(outbound_rx);
    for (_, token) in server_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
    {
        token.cancel();
    }
    handler_tasks.abort_all();
    pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    peer.subscriptions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let _ = transport.close().await;
    send_tasks.abort_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Unused;
    impl ClientHandler for Unused {
        fn handle_request(
            &self,
            _: JsonRpcRequest,
            _: CancellationToken,
        ) -> impl Future<Output = Result<Value, ErrorData>> + Send + 'static {
            std::future::poll_fn(|_| unreachable!("nothing is received"))
        }
        async fn handle_notification(&self, _: JsonRpcNotification) {
            unreachable!("nothing is received")
        }
        fn client_config(&self) -> ClientConfig {
            unreachable!("the loop starts after the handshake")
        }
    }

    struct Silent(Arc<AtomicUsize>);
    impl Transport for Silent {
        type Error = std::io::Error;
        fn send(
            &mut self,
            _: JsonRpcMessage,
        ) -> impl Future<Output = Result<(), std::io::Error>> + Send + 'static {
            self.0.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(()))
        }
        async fn receive(&mut self) -> Option<JsonRpcMessage> {
            std::future::pending().await
        }
        async fn close(&mut self) -> Result<(), std::io::Error> {
            Ok(())
        }
    }

    #[compio::test]
    async fn a_request_and_a_notification_queued_as_the_client_loop_ends_are_answered() {
        let (outbound_tx, outbound_rx) = async_channel::bounded::<Outbound>(4);
        let closed = Arc::new(AtomicBool::new(false));
        let peer = ClientPeer::new(
            outbound_tx.clone(),
            Arc::new(AtomicU64::new(0)),
            closed.clone(),
        );
        let request = peer
            .send_cancellable_request(peer.alloc_id(), "tools/call", None, false, None)
            .await
            .unwrap();
        let mut notification = std::pin::pin!(peer.send_cancelled(RequestId::Number(7), None));
        assert!(notification.as_mut().now_or_never().is_none());
        let (shutdown, shutdown_rx) = oneshot::channel();
        shutdown.send(()).unwrap();
        let sent = Arc::new(AtomicUsize::new(0));
        run_client_loop(
            Arc::new(Unused),
            Silent(sent.clone()),
            peer.clone(),
            outbound_tx,
            outbound_rx,
            closed,
            shutdown_rx,
        )
        .await;
        let response = crate::exec::timeout(Duration::from_secs(5), request.await_response())
            .await
            .expect("a request queued as the loop ended waited forever");
        assert!(matches!(response, Err(ServiceError::TransportClosed)));
        let acknowledged = crate::exec::timeout(Duration::from_secs(5), notification)
            .await
            .expect("a notification queued as the loop ended waited forever");
        assert!(matches!(acknowledged, Err(ServiceError::TransportClosed)));
        assert_eq!(sent.load(Ordering::SeqCst), 0);
    }
}
