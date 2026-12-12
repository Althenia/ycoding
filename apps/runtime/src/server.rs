use crate::{
    auth::origin_allowed,
    connection,
    dispatch::{Dispatcher, RegistrationError},
    handlers,
    services::{Environment, Identity, Services, Subscriptions},
};
use axum::{
    Extension, Router,
    body::Bytes,
    extract::{Path, State},
    http::{
        HeaderMap, HeaderValue, StatusCode, Uri,
        header::{AUTHORIZATION, WWW_AUTHENTICATE},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use compio::net::{TcpListener, TcpStream};
use cyper_axum::ws::{
    CloseCode, CloseFrame, Message, WebSocket, WebSocketUpgrade,
    rejection::WebSocketUpgradeRejection,
};
use futures_util::FutureExt as _;
use see::sync as watch;
use std::{
    future::IntoFuture as _,
    io,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_core::exec::{JoinSet, TaskHandle, spawn, spawn_local, timeout};
use ycoding_moq::{Carrier, LOCAL_PATH, Listener, SUBPROTOCOL};
use ycoding_protocol::limits;

const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct Moq {
    port: u16,
    certificates: Vec<String>,
}

pub(crate) struct Shared {
    interaction_origin: Option<String>,
    moq: Moq,
    pub dispatcher: Arc<Dispatcher>,
    pub environment: Arc<Environment>,
    local_mcp: Arc<crate::dots::LocalMcp>,
    pub shutdown: watch::Sender<bool>,
    drain: async_channel::Sender<()>,
    boot: u128,
    epochs: AtomicU64,
}

impl Shared {
    pub(crate) fn next_epoch(&self) -> String {
        format!(
            "{:x}-{:x}",
            self.boot,
            self.epochs.fetch_add(1, Ordering::Relaxed)
        )
    }
}

pub struct Server {
    address: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: TaskHandle<io::Result<()>>,
    moq: TaskHandle<()>,
    drained: async_channel::Receiver<()>,
    _listening: crate::liveness::ProbeGuard,
}

/// Trips the listener probe when its accept loop ends, returns an error, panics or is dropped
/// while the server has not been asked to stop.
struct ListenerGuard {
    stopped: watch::Receiver<bool>,
    failed: Arc<crate::liveness::Tripwire>,
    listener: &'static str,
}

impl Drop for ListenerGuard {
    fn drop(&mut self) {
        if !*self.stopped.borrow() {
            tracing::error!(
                listener = self.listener,
                "runtime listener exited while serving"
            );
            self.failed.trip();
        }
    }
}

async fn supervised<F: std::future::Future>(task: F, guard: ListenerGuard) -> F::Output {
    let _guard = guard;
    task.await
}

struct NoDelayListener(TcpListener);

impl cyper_axum::Listener for NoDelayListener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (socket, addr) = cyper_axum::Listener::accept(&mut self.0).await;
        if let Err(error) = socket.set_nodelay(true) {
            tracing::debug!(%error, "could not enable TCP_NODELAY on runtime connection");
        }
        (socket, addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

#[derive(Clone, Copy, Debug)]
struct PeerAddr(SocketAddr);

struct MakePeerService(Router);

impl tower_service::Service<cyper_axum::IncomingStream<'_, NoDelayListener>> for MakePeerService {
    type Response = Router;
    type Error = std::convert::Infallible;
    type Future = std::future::Ready<Result<Self::Response, Self::Error>>;

    fn poll_ready(
        &mut self,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, stream: cyper_axum::IncomingStream<'_, NoDelayListener>) -> Self::Future {
        let addr = *stream.remote_addr();
        std::future::ready(Ok(self.0.clone().layer(Extension(PeerAddr(addr)))))
    }
}

pub(crate) struct Managed {
    identity: Identity,
    auth: crate::LocalAuth,
    cors: Vec<String>,
    address: SocketAddr,
    moq: Moq,
    shutdown: watch::Sender<bool>,
    stage: Mutex<Stage>,
}

enum Stage {
    Starting(async_channel::Sender<()>),
    Ready(Arc<Shared>),
    Failed,
    Stopping,
}

impl Managed {
    pub(crate) fn ready(&self, services: Services, announce: impl FnOnce()) -> io::Result<()> {
        let dispatcher = handlers::standard().map_err(registration_error)?;
        let mut stage = self
            .stage
            .lock()
            .map_err(|_| io::Error::other("managed state lock poisoned"))?;
        let Stage::Starting(drain) = &*stage else {
            return match &*stage {
                Stage::Stopping => Ok(()),
                _ => Err(io::Error::other("managed bootstrap already settled")),
            };
        };
        *stage = Stage::Ready(shared(
            services,
            dispatcher,
            self.address,
            self.moq.clone(),
            self.shutdown.clone(),
            drain.clone(),
        )?);
        drop(stage);
        announce();
        Ok(())
    }

    pub(crate) fn failed(&self) -> io::Result<()> {
        let mut stage = self
            .stage
            .lock()
            .map_err(|_| io::Error::other("managed state lock poisoned"))?;
        if !matches!(&*stage, Stage::Stopping) {
            *stage = Stage::Failed;
        }
        Ok(())
    }

    pub(crate) fn stopping(&self) -> io::Result<()> {
        let mut stage = self
            .stage
            .lock()
            .map_err(|_| io::Error::other("managed state lock poisoned"))?;
        *stage = Stage::Stopping;
        Ok(())
    }

    fn current(&self) -> Result<Arc<Shared>, StatusCode> {
        let stage = self
            .stage
            .lock()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        match &*stage {
            Stage::Ready(shared) => Ok(shared.clone()),
            _ => Err(StatusCode::SERVICE_UNAVAILABLE),
        }
    }
}

pub(crate) async fn serve_managed(
    listener: TcpListener,
    identity: Identity,
    auth: crate::LocalAuth,
    cors: Vec<String>,
) -> io::Result<(Server, Arc<Managed>)> {
    check_runtime()?;
    let address = listener.local_addr()?;
    let (moq, native) = bind_moq(address)?;
    let (shutdown, stopped) = watch::channel(false);
    let (drain, drained) = async_channel::bounded(1);
    let managed = Arc::new(Managed {
        identity,
        auth,
        cors,
        address,
        moq,
        shutdown: shutdown.clone(),
        stage: Mutex::new(Stage::Starting(drain)),
    });
    let listening = crate::liveness::Tripwire::new();
    let accepting = spawn(supervised(
        accept_native(native, stopped.clone(), {
            let managed = managed.clone();
            move || managed.current().ok()
        }),
        ListenerGuard {
            stopped: stopped.clone(),
            failed: listening.clone(),
            listener: "moq",
        },
    ));
    let router = Router::new()
        .route(LOCAL_PATH, get(managed_upgrade))
        .route("/api/browser/connect", get(managed_browser))
        .route(
            ycoding_core::platform::interaction::chrome::CONNECT_PATH,
            get(managed_interaction),
        )
        .route("/api/pty/{id}/connect", get(managed_pty))
        .route("/api/health", get(managed_health))
        .route("/health", get(managed_health))
        .route("/mcp", post(managed_mcp))
        .route("/api/service/stop", post(managed_stop))
        .with_state(managed.clone());
    Ok((
        start(
            listener, router, address, shutdown, stopped, accepting, drained, listening,
        ),
        managed,
    ))
}

pub async fn serve(listener: TcpListener, services: Services) -> io::Result<Server> {
    let dispatcher = handlers::standard().map_err(registration_error)?;
    serve_with(listener, services, dispatcher).await
}

pub async fn serve_with(
    listener: TcpListener,
    services: Services,
    dispatcher: Dispatcher,
) -> io::Result<Server> {
    check_runtime()?;
    let address = listener.local_addr()?;
    let (moq, native) = bind_moq(address)?;
    let (shutdown, stopped) = watch::channel(false);
    let (drain, drained) = async_channel::bounded(1);
    let shared = shared(services, dispatcher, address, moq, shutdown.clone(), drain)?;
    let listening = crate::liveness::Tripwire::new();
    let accepting = spawn(supervised(
        accept_native(native, stopped.clone(), {
            let shared = shared.clone();
            move || Some(shared.clone())
        }),
        ListenerGuard {
            stopped: stopped.clone(),
            failed: listening.clone(),
            listener: "moq",
        },
    ));
    let router = Router::new()
        .route(LOCAL_PATH, get(upgrade))
        .route("/api/browser/connect", get(crate::browser_stream::upgrade))
        .route(
            ycoding_core::platform::interaction::chrome::CONNECT_PATH,
            get(interaction_upgrade),
        )
        .route("/api/pty/{id}/connect", get(crate::pty_stream::upgrade))
        .route("/api/health", get(health))
        .route("/health", get(health))
        .route("/mcp", post(mcp_http))
        .route("/api/service/stop", post(stop))
        .with_state(shared);
    Ok(start(
        listener, router, address, shutdown, stopped, accepting, drained, listening,
    ))
}

fn bind_moq(address: SocketAddr) -> io::Result<(Moq, Listener)> {
    let listener = Listener::bind(address.ip())
        .map_err(|error| io::Error::other(format!("MoQ listener: {error}")))?;
    Ok((
        Moq {
            port: listener.port(),
            certificates: listener.certificate_sha256().to_vec(),
        },
        listener,
    ))
}

async fn accept_native(
    mut listener: Listener,
    mut stopped: watch::Receiver<bool>,
    current: impl Fn() -> Option<Arc<Shared>> + Send + 'static,
) {
    loop {
        let request = {
            let mut accept = std::pin::pin!(listener.accept().fuse());
            let mut stop = std::pin::pin!(stopped.wait_for(|stopped| *stopped).fuse());
            futures_util::select! {
                request = accept => request,
                _ = stop => None,
            }
        };
        let Some(request) = request else {
            return;
        };
        let Some(shared) = current() else {
            request.reject(1012, "starting");
            continue;
        };
        let mut headers = HeaderMap::new();
        if let Some(token) = request
            .token()
            .and_then(|token| HeaderValue::from_bytes(token).ok())
        {
            headers.insert(AUTHORIZATION, token);
        }
        if !shared.environment.services.auth.authorized(&headers) {
            request.reject(4401, "unauthorized");
            continue;
        }
        spawn_local(async move {
            if let Ok(carrier) = request.accept(limits::CLIENT_FRAME_BYTES).await {
                spawn_connection(carrier, shared);
            }
        })
        .detach();
    }
}

fn spawn_connection(carrier: Carrier, shared: Arc<Shared>) {
    let shutdown = shared.shutdown.subscribe();
    let drain = shared.drain.clone();
    spawn_local(async move {
        Box::pin(connection::run(carrier, shared, shutdown)).await;
        drop(drain);
    })
    .detach();
}

fn check_runtime() -> io::Result<()> {
    if compio::runtime::Runtime::try_current().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the v5 local bridge requires a compio runtime",
        ));
    }
    Ok(())
}

fn shared(
    services: Services,
    dispatcher: Dispatcher,
    address: SocketAddr,
    moq: Moq,
    shutdown: watch::Sender<bool>,
    drain: async_channel::Sender<()>,
) -> io::Result<Arc<Shared>> {
    let interaction_origin =
        (address.ip() == std::net::Ipv4Addr::LOCALHOST).then(|| format!("http://{address}"));
    if let (Some(origin), Some(authority)) = (
        interaction_origin.clone(),
        services
            .core
            .as_ref()
            .and_then(|core| core.interaction.clone()),
    ) {
        let mut stopped = shutdown.subscribe();
        spawn(async move {
            let mut stop = std::pin::pin!(stopped.wait_for(|stopped| *stopped).fuse());
            let mut bind = std::pin::pin!(authority.bind_chrome_async(&origin).fuse());
            futures_util::select_biased! {
                _ = stop => {}
                result = bind => {
                    if let Err(error) = result {
                        tracing::warn!(reason = error.0, "Interaction Chrome transport bind failed");
                    }
                }
            }
        })
        .detach();
    }
    let dispatcher = Arc::new(dispatcher);
    let environment = Arc::new(Environment {
        services,
        urls: vec![format!("http://{address}")],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    if let Some(dots) = environment
        .services
        .core
        .as_ref()
        .and_then(|core| core.dots.as_ref())
    {
        dots.install_direct_mcp(dispatcher.clone(), environment.clone())
            .map_err(|error| io::Error::other(format!("Direct MCP runtime: {error:?}")))?;
    }
    let local_mcp = Arc::new(crate::dots::local_mcp(
        dispatcher.clone(),
        environment.clone(),
    ));
    if let Some(core) = environment.services.core.as_ref() {
        let _ = core.local_mcp.set(local_mcp.clone());
    }
    Ok(Arc::new(Shared {
        interaction_origin,
        moq,
        dispatcher,
        environment,
        local_mcp,
        shutdown,
        drain,
        boot: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos()),
        epochs: AtomicU64::new(1),
    }))
}

#[cfg(test)]
pub(crate) fn test_shared(services: Services, dispatcher: Dispatcher) -> Arc<Shared> {
    let (shutdown, _) = watch::channel(false);
    let (drain, _) = async_channel::bounded(1);
    shared(
        services,
        dispatcher,
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Moq {
            port: 0,
            certificates: Vec::new(),
        },
        shutdown,
        drain,
    )
    .unwrap()
}

#[allow(clippy::too_many_arguments)]
fn start(
    listener: TcpListener,
    router: Router,
    address: SocketAddr,
    shutdown: watch::Sender<bool>,
    mut stopped: watch::Receiver<bool>,
    moq: TaskHandle<()>,
    drained: async_channel::Receiver<()>,
    listening: Arc<crate::liveness::Tripwire>,
) -> Server {
    let guard = ListenerGuard {
        stopped: stopped.clone(),
        failed: listening.clone(),
        listener: "http",
    };
    let task = spawn_local(supervised(
        cyper_axum::serve(NoDelayListener(listener), MakePeerService(router))
            .with_graceful_shutdown(async move {
                let _ = stopped.wait_for(|stopped| *stopped).await;
            })
            .into_future(),
        guard,
    ));
    Server {
        address,
        shutdown,
        task,
        moq,
        drained,
        _listening: crate::liveness::register_probe(
            "listener",
            Arc::new(move |bound| listening.tripped(bound).then_some("listener_failed")),
        ),
    }
}

impl Server {
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub async fn shutdown(mut self) -> io::Result<()> {
        let _ = self.shutdown.send_replace(true);
        let mut errors = Vec::new();
        let stopped = match timeout(SHUTDOWN_GRACE, &mut self.task).await {
            Ok(joined) => joined.map_err(io::Error::other).and_then(|result| result),
            Err(_) => {
                errors.push(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "v5 local bridge did not stop within the grace period",
                ));
                self.task.abort();
                match (&mut self.task).await {
                    Ok(result) => result,
                    Err(error) if error.is_cancelled() => Ok(()),
                    Err(error) => Err(io::Error::other(error)),
                }
            }
        };
        if let Err(error) = stopped {
            errors.push(error);
        }
        if timeout(SHUTDOWN_GRACE, &mut self.moq).await.is_err() {
            self.moq.abort();
        }
        let drained = timeout(SHUTDOWN_GRACE, self.drained.recv())
            .await
            .map(|_| ())
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "v5 connections did not drain within the grace period",
                )
            });
        if let Err(error) = drained {
            errors.push(error);
        }
        match errors.len() {
            0 => Ok(()),
            1 => Err(errors.remove(0)),
            _ => Err(io::Error::new(errors[0].kind(), ShutdownErrors(errors))),
        }
    }
}

#[derive(Debug)]
struct ShutdownErrors(Vec<io::Error>);

impl std::fmt::Display for ShutdownErrors {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index != 0 {
                formatter.write_str("; additional shutdown failure: ")?;
            }
            write!(formatter, "{error}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ShutdownErrors {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.first().map(|error| error as _)
    }
}

async fn health(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    health_response(
        &shared.environment.services.identity,
        &shared.environment.services.auth,
        &shared.moq,
        &headers,
        serving(),
    )
}

fn serving() -> StatusCode {
    if crate::liveness::stalled() {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    }
}

async fn managed_health(State(managed): State<Arc<Managed>>, headers: HeaderMap) -> Response {
    let status = match managed.stage.lock() {
        Ok(stage) => match &*stage {
            Stage::Ready(_) => serving(),
            Stage::Failed => StatusCode::INTERNAL_SERVER_ERROR,
            Stage::Starting(_) | Stage::Stopping => StatusCode::SERVICE_UNAVAILABLE,
        },
        Err(_) => {
            return health_response(
                &managed.identity,
                &managed.auth,
                &managed.moq,
                &headers,
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    health_response(
        &managed.identity,
        &managed.auth,
        &managed.moq,
        &headers,
        status,
    )
}

fn health_response(
    identity: &Identity,
    auth: &crate::LocalAuth,
    moq: &Moq,
    headers: &HeaderMap,
    status: StatusCode,
) -> Response {
    if !auth.authorized(headers) {
        return (
            StatusCode::UNAUTHORIZED,
            [
                (WWW_AUTHENTICATE, "Basic realm=\"Secure Area\""),
                (axum::http::header::CONTENT_TYPE, "application/json"),
            ],
            r#"{"_tag":"UnauthorizedError","message":"Authentication required"}"#,
        )
            .into_response();
    }
    let mut response = (
        status,
        [("content-type", "application/json")],
        crate::launch::health_json(identity, moq.port, &moq.certificates),
    )
        .into_response();
    if status == StatusCode::SERVICE_UNAVAILABLE {
        response
            .headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("1"));
    }
    response
}

async fn stop(State(shared): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    stop_response(
        &shared.environment.services.identity,
        &shared.environment.services.auth,
        &headers,
        &body,
    )
}

async fn managed_stop(
    State(managed): State<Arc<Managed>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    stop_response(&managed.identity, &managed.auth, &headers, &body)
}

fn stop_response(
    identity: &Identity,
    auth: &crate::LocalAuth,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    if !auth.authorized(headers) {
        return (
            StatusCode::UNAUTHORIZED,
            [(WWW_AUTHENTICATE, "Basic realm=\"Secure Area\"")],
        )
            .into_response();
    }
    let target = std::str::from_utf8(body)
        .ok()
        .and_then(|body| ycoding_core::ycoding_schema::parse_json(body).ok())
        .and_then(|value| crate::launch::json_string(&value, "instanceID"));
    let Some(target) = target else {
        return (
            StatusCode::BAD_REQUEST,
            [("content-type", "application/json")],
            "{\"code\":\"invalid_request\"}",
        )
            .into_response();
    };
    let accepted = crate::health::request_stop(&identity.source_epoch, &target);
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        format!("{{\"accepted\":{accepted}}}"),
    )
        .into_response()
}

async fn managed_upgrade(
    State(managed): State<Arc<Managed>>,
    headers: HeaderMap,
    socket: WebSocketUpgrade,
) -> Response {
    if !origin_allowed(&headers, &managed.cors) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !managed.auth.authorized(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            [(WWW_AUTHENTICATE, "Basic realm=\"Secure Area\"")],
        )
            .into_response();
    }
    match managed.current() {
        Ok(shared) => upgrade(State(shared), headers, socket).await,
        Err(status) => status.into_response(),
    }
}

async fn managed_browser(
    State(managed): State<Arc<Managed>>,
    headers: HeaderMap,
    socket: WebSocketUpgrade,
) -> Response {
    match managed.current() {
        Ok(shared) => crate::browser_stream::upgrade(State(shared), headers, socket).await,
        Err(status) => status.into_response(),
    }
}
async fn managed_interaction(
    State(managed): State<Arc<Managed>>,
    peer: Extension<PeerAddr>,
    uri: Uri,
    headers: HeaderMap,
    socket: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    match managed.current() {
        Ok(shared) => interaction_upgrade(State(shared), peer, uri, headers, socket).await,
        Err(status) => status.into_response(),
    }
}
async fn interaction_upgrade(
    State(shared): State<Arc<Shared>>,
    Extension(PeerAddr(peer)): Extension<PeerAddr>,
    uri: Uri,
    headers: HeaderMap,
    socket: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let Some(bind_origin) = shared.interaction_origin.as_deref() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(authority) = shared
        .environment
        .services
        .core
        .as_ref()
        .and_then(|core| core.interaction.as_ref())
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let transport = match authority.bind_chrome_async(bind_origin).await {
        Ok(Some(transport)) => transport,
        Ok(None) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(error) => {
            tracing::warn!(reason = error.0, "Interaction Chrome transport bind failed");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    let origin = headers
        .get("origin")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let url = uri.to_string();
    let address = peer.ip().to_string();
    if !transport.admit(&url, &origin, &address) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(socket) = socket else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    socket
        .max_message_size(262144)
        .max_frame_size(262144)
        .on_upgrade(move |socket| {
            interaction_socket(socket, shared, transport, url, origin, address)
        })
}
async fn interaction_socket(
    mut socket: WebSocket,
    shared: Arc<Shared>,
    transport: Arc<ycoding_core::platform::interaction::chrome::Transport>,
    url: String,
    origin: String,
    address: String,
) {
    use ycoding_core::platform::interaction::chrome::Peer;
    let (send, receive) = async_channel::bounded::<String>(32);
    let (closing, mut closed) = watch::channel(None);
    let overflow = closing.clone();
    let channel = match transport.connect(Peer {
        url,
        origin,
        address,
        send: Arc::new(move |message| {
            if send.try_send(message).is_ok() {
                true
            } else {
                let _ = overflow.send_replace(Some(1008));
                false
            }
        }),
        close: Arc::new(move |code| {
            let _ = closing.send_replace(Some(code));
        }),
    }) {
        Ok(channel) => Arc::new(channel),
        Err(_) => {
            interaction_write(
                &mut socket,
                Message::Close(Some(CloseFrame {
                    code: CloseCode::from(1008),
                    reason: "".into(),
                })),
            )
            .await;
            return;
        }
    };
    let mut stopped = shared.shutdown.subscribe();
    let mut pending = JoinSet::new();
    let code = loop {
        enum Event {
            Stop,
            Closed(u16),
            Outbound(Result<String, async_channel::RecvError>),
            Joined(Option<Result<(), ycoding_core::exec::TaskError>>),
            Inbound(Option<Result<Message, axum::Error>>),
        }
        let event = {
            let mut stop = std::pin::pin!(
                async {
                    let _ = stopped.wait_for(|v| *v).await;
                }
                .fuse()
            );
            let mut close_wait = std::pin::pin!(
                async {
                    let _ = closed.wait_for(|v| v.is_some()).await;
                    (*closed.borrow_and_update()).unwrap_or(1008)
                }
                .fuse()
            );
            let mut outbound = std::pin::pin!(receive.recv().fuse());
            let has_pending = !pending.is_empty();
            let mut joined = std::pin::pin!(
                async {
                    if has_pending {
                        pending.join_next().await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            let mut inbound = std::pin::pin!(socket.recv().fuse());
            futures_util::select! {
                _ = stop => Event::Stop,
                code = close_wait => Event::Closed(code),
                message = outbound => Event::Outbound(message),
                joined = joined => Event::Joined(joined),
                message = inbound => Event::Inbound(message),
            }
        };
        match event {
            Event::Stop => break 1012,
            Event::Closed(code) => break code,
            Event::Outbound(Ok(message)) => {
                if !interaction_write(&mut socket, Message::Text(message.into())).await {
                    break 1008;
                }
            }
            Event::Outbound(Err(_)) => break 1008,
            Event::Joined(joined) => {
                if !matches!(joined, Some(Ok(()))) {
                    break 1011;
                }
            }
            Event::Inbound(message) => match message {
                Some(Ok(Message::Ping(bytes))) => {
                    if !interaction_write(&mut socket, Message::Pong(bytes)).await {
                        break 1008;
                    }
                }
                Some(Ok(Message::Pong(_))) => {}
                Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                    if pending.len() >= 16 {
                        break 1008;
                    }
                    let content = match message {
                        Message::Text(text) => text.to_string(),
                        Message::Binary(bytes) => match String::from_utf8(bytes.to_vec()) {
                            Ok(text) => text,
                            Err(_) => break 1008,
                        },
                        _ => break 1008,
                    };
                    let channel = channel.clone();
                    pending.spawn(async move {
                        channel.receive(&content).await;
                    });
                }
                _ => break 1008,
            },
        }
    };
    channel.disconnect();
    pending.abort_all();
    while pending.join_next().await.is_some() {}
    interaction_write(
        &mut socket,
        Message::Close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: "".into(),
        })),
    )
    .await;
    if channel.shutdown().await.is_err() {
        tracing::warn!("Interaction channel shutdown failed");
    }
}
async fn interaction_write(socket: &mut WebSocket, message: Message) -> bool {
    timeout(Duration::from_secs(1), socket.send(message))
        .await
        .is_ok_and(|r| r.is_ok())
}

async fn managed_pty(
    State(managed): State<Arc<Managed>>,
    id: Path<String>,
    uri: Uri,
    headers: HeaderMap,
    socket: WebSocketUpgrade,
) -> Response {
    match managed.current() {
        Ok(shared) => crate::pty_stream::upgrade(State(shared), id, uri, headers, socket).await,
        Err(status) => status.into_response(),
    }
}

async fn upgrade(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !origin_allowed(&headers, &shared.environment.services.cors) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !shared.environment.services.auth.authorized(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            [(WWW_AUTHENTICATE, "Basic realm=\"Secure Area\"")],
        )
            .into_response();
    }
    if !ycoding_moq::offers_subprotocol(&headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    upgrade
        .protocols([SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            if let Ok(carrier) = Box::pin(ycoding_moq::accept_websocket(
                socket,
                limits::CLIENT_FRAME_BYTES,
            ))
            .await
            {
                spawn_connection(carrier, shared);
            }
        })
}

async fn mcp_http(State(shared): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    if !shared.environment.services.auth.authorized(&headers) {
        return unauthorized_json();
    }
    serve_local_mcp(&shared.local_mcp, &body).await
}

async fn managed_mcp(
    State(managed): State<Arc<Managed>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !managed.auth.authorized(&headers) {
        return unauthorized_json();
    }
    match managed.current() {
        Ok(shared) => serve_local_mcp(&shared.local_mcp, &body).await,
        Err(status) => status.into_response(),
    }
}

fn unauthorized_json() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [
            (WWW_AUTHENTICATE, "Basic realm=\"Secure Area\""),
            (axum::http::header::CONTENT_TYPE, "application/json"),
        ],
        r#"{"_tag":"UnauthorizedError","message":"Authentication required"}"#,
    )
        .into_response()
}

async fn serve_local_mcp(tools: &crate::dots::LocalMcp, body: &[u8]) -> Response {
    let Ok(text) = std::str::from_utf8(body) else {
        return (
            StatusCode::BAD_REQUEST,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error: request body is not UTF-8"}}"#,
        )
            .into_response();
    };
    match crate::connector::mcp::handle_direct_stdio(tools, text).await {
        Some(reply) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            reply,
        )
            .into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn registration_error(error: RegistrationError) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

#[cfg(test)]
mod mcp_tests {
    use super::*;
    use compio::io::{AsyncRead, AsyncWriteExt};
    use ycoding_core::ycoding_schema::{JsonValue, ObjectEncoder, parse_json, stringify_json};

    fn basic_header(username: &str, password: &str) -> String {
        let raw = format!("{username}:{password}");
        let encoded = crate::dots::carrier::wire::encode_base64(raw.as_bytes());
        let token = encoded.as_str();
        format!("Basic {token}")
    }

    fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
        match value {
            JsonValue::Object(map) => map.get(&key.into()),
            _ => None,
        }
    }

    fn text(value: Option<&JsonValue>) -> Option<&str> {
        match value? {
            JsonValue::String(value) => value.as_str(),
            _ => None,
        }
    }

    async fn post_mcp(address: SocketAddr, auth: Option<&str>, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let mut request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        if let Some(auth) = auth {
            request.push_str(&format!("Authorization: {auth}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(body);
        stream.write_all(request.into_bytes()).await.0.unwrap();
        let mut raw = Vec::new();
        let mut buf = Vec::with_capacity(4096);
        loop {
            buf.clear();
            let compio::BufResult(res, returned) = stream.read(buf).await;
            buf = returned;
            let n = res.unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let response = String::from_utf8(raw).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        (status, body.to_owned())
    }

    #[compio::test]
    async fn authenticated_local_mcp_endpoint_serves_initialize_list_call_and_rejects_unauthenticated()
     {
        let auth = crate::LocalAuth::with_password("secret-token");
        let services = Services {
            identity: Identity {
                version: "mcp-test".into(),
                pid: std::process::id() as u64,
                source_epoch: "mcp-test-epoch".into(),
            },
            auth,
            cors: Vec::new(),
            budgets: Default::default(),
            core: None,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = serve(listener, services).await.unwrap();
        let address = server.address();
        let header = basic_header("ycoding", "secret-token");

        let init_body = stringify_json(
            &ObjectEncoder::new()
                .field("jsonrpc", "2.0")
                .field("id", &1.0)
                .field("method", "initialize")
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("protocolVersion", "2025-11-25")
                        .field("capabilities", &ObjectEncoder::new().finish())
                        .field(
                            "clientInfo",
                            &ObjectEncoder::new()
                                .field("name", "local-test")
                                .field("version", "1.0")
                                .finish(),
                        )
                        .finish(),
                )
                .finish(),
        );

        let (unauth_status, _) = post_mcp(address, None, &init_body).await;
        assert_eq!(unauth_status, 401);

        let (wrong_status, _) =
            post_mcp(address, Some(&basic_header("ycoding", "wrong")), &init_body).await;
        assert_eq!(wrong_status, 401);

        let (ok_status, ok_body) = post_mcp(address, Some(&header), &init_body).await;
        assert_eq!(ok_status, 200);
        let initialized = parse_json(&ok_body).unwrap();
        assert_eq!(
            text(
                field(&initialized, "result")
                    .and_then(|r| field(r, "serverInfo"))
                    .and_then(|s| field(s, "name"))
            ),
            Some("ycoding_app")
        );

        let notif_body = stringify_json(
            &ObjectEncoder::new()
                .field("jsonrpc", "2.0")
                .field("method", "notifications/initialized")
                .finish(),
        );
        let (notif_status, notif_reply) = post_mcp(address, Some(&header), &notif_body).await;
        assert_eq!(notif_status, 202);
        assert!(notif_reply.is_empty());

        let list_body = stringify_json(
            &ObjectEncoder::new()
                .field("jsonrpc", "2.0")
                .field("id", &2.0)
                .field("method", "tools/list")
                .field("params", &ObjectEncoder::new().finish())
                .finish(),
        );
        let (list_status, list_reply) = post_mcp(address, Some(&header), &list_body).await;
        assert_eq!(list_status, 200);
        let listed = parse_json(&list_reply).unwrap();
        let Some(JsonValue::Array(tools)) =
            field(&listed, "result").and_then(|r| field(r, "tools"))
        else {
            panic!("missing tools array");
        };
        let names = tools
            .iter()
            .filter_map(|tool| text(field(tool, "name")))
            .collect::<std::collections::BTreeSet<_>>();
        for expected in [
            "health_get",
            "dots_get",
            "events_list",
            "events_subscribe",
            "events_subscriptions",
            "events_unsubscribe",
            "events_wait",
            "dot_session_ensure",
            "project_promote_master",
            "project_member_create",
            "project_member_delete",
            "session_tools_list",
            "session_tool_call",
        ] {
            assert!(names.contains(expected), "local /mcp missing {expected}");
        }

        let call_body = stringify_json(
            &ObjectEncoder::new()
                .field("jsonrpc", "2.0")
                .field("id", &3.0)
                .field("method", "tools/call")
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("name", "health_get")
                        .field("arguments", &ObjectEncoder::new().finish())
                        .finish(),
                )
                .finish(),
        );
        let (call_status, call_reply) = post_mcp(address, Some(&header), &call_body).await;
        assert_eq!(call_status, 200);
        let called = parse_json(&call_reply).unwrap();
        assert_ne!(
            field(&called, "result").and_then(|r| field(r, "isError")),
            Some(&JsonValue::Bool(true)),
            "health_get failed: {call_reply}"
        );
        assert_eq!(
            text(
                field(&called, "result")
                    .and_then(|r| field(r, "structuredContent"))
                    .and_then(|s| field(s, "data"))
                    .and_then(|d| field(d, "version"))
            ),
            Some("mcp-test")
        );

        server.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn managed_router_exposes_authenticated_mcp_endpoint() {
        let auth = crate::LocalAuth::with_password("managed-secret");
        let identity = Identity {
            version: "managed-mcp-test".into(),
            pid: std::process::id() as u64,
            source_epoch: "managed-mcp-epoch".into(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (server, managed) = serve_managed(listener, identity.clone(), auth.clone(), Vec::new())
            .await
            .unwrap();
        let address = server.address();
        let header = basic_header("ycoding", "managed-secret");
        let ping_body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

        let (unauth_status, _) = post_mcp(address, None, ping_body).await;
        assert_eq!(unauth_status, 401);

        let (starting_status, _) = post_mcp(address, Some(&header), ping_body).await;
        assert_eq!(starting_status, 503);

        managed
            .ready(
                Services {
                    identity,
                    auth,
                    cors: Vec::new(),
                    budgets: Default::default(),
                    core: None,
                },
                || {},
            )
            .unwrap();

        let (ready_status, ready_body) = post_mcp(address, Some(&header), ping_body).await;
        assert_eq!(ready_status, 200);
        let parsed = parse_json(&ready_body).unwrap();
        assert!(field(&parsed, "result").is_some());

        managed.stopping().unwrap();
        server.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn stopping_does_not_wait_for_a_blocked_ready_announcement() {
        let auth = crate::LocalAuth::with_password("announce-secret");
        let identity = Identity {
            version: "announce-test".into(),
            pid: std::process::id() as u64,
            source_epoch: "announce-epoch".into(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (server, managed) = serve_managed(listener, identity.clone(), auth.clone(), Vec::new())
            .await
            .unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let announcing = std::thread::spawn({
            let managed = managed.clone();
            move || {
                managed
                    .ready(
                        Services {
                            identity,
                            auth,
                            cors: Vec::new(),
                            budgets: Default::default(),
                            core: None,
                        },
                        move || {
                            let _ = entered_tx.send(());
                            let _ = release_rx.recv();
                        },
                    )
                    .unwrap();
            }
        });
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("ready reached its announcement");

        let (stopped_tx, stopped_rx) = std::sync::mpsc::channel();
        let stopping = std::thread::spawn({
            let managed = managed.clone();
            move || {
                let _ = stopped_tx.send(managed.stopping().is_ok());
            }
        });
        let stopped = stopped_rx.recv_timeout(Duration::from_secs(5));
        release_tx.send(()).unwrap();
        announcing.join().unwrap();
        stopping.join().unwrap();
        assert_eq!(
            stopped,
            Ok(true),
            "stopping must not wait on the announcement"
        );

        server.shutdown().await.unwrap();
    }

    async fn get_health(address: SocketAddr, auth: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET /api/health HTTP/1.1\r\nHost: {address}\r\nAuthorization: {auth}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.into_bytes()).await.0.unwrap();
        let mut raw = Vec::new();
        let mut buf = Vec::with_capacity(4096);
        loop {
            buf.clear();
            let compio::BufResult(res, returned) = stream.read(buf).await;
            buf = returned;
            let n = res.unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let response = String::from_utf8(raw).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        (status, head.to_ascii_lowercase(), body.to_owned())
    }

    #[compio::test]
    async fn health_endpoints_return_503_when_liveness_reports_stalled() {
        let auth = crate::LocalAuth::with_password("health-secret");
        let identity = Identity {
            version: "health-test".into(),
            pid: std::process::id() as u64,
            source_epoch: "health-epoch".into(),
        };
        let header = basic_header("ycoding", "health-secret");

        let direct_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let direct = serve(
            direct_listener,
            Services {
                identity: identity.clone(),
                auth: auth.clone(),
                cors: Vec::new(),
                budgets: Default::default(),
                core: None,
            },
        )
        .await
        .unwrap();

        let managed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (managed_server, managed) =
            serve_managed(managed_listener, identity.clone(), auth.clone(), Vec::new())
                .await
                .unwrap();
        managed
            .ready(
                Services {
                    identity,
                    auth,
                    cors: Vec::new(),
                    budgets: Default::default(),
                    core: None,
                },
                || {},
            )
            .unwrap();

        let liveness = crate::liveness::exclusive();
        assert_eq!(get_health(direct.address(), &header).await.0, 200);
        assert_eq!(get_health(managed_server.address(), &header).await.0, 200);

        liveness.force(true);
        let (status, head, body) = get_health(direct.address(), &header).await;
        assert_eq!(status, 503);
        assert!(head.contains("retry-after: 1"));
        assert!(body.contains("\"healthy\":true"));

        let (managed_status, managed_head, _) = get_health(managed_server.address(), &header).await;
        assert_eq!(managed_status, 503);
        assert!(managed_head.contains("retry-after: 1"));
        liveness.force(false);

        assert_eq!(get_health(direct.address(), &header).await.0, 200);
        assert_eq!(get_health(managed_server.address(), &header).await.0, 200);

        drop(liveness);

        managed.stopping().unwrap();
        managed_server.shutdown().await.unwrap();
        direct.shutdown().await.unwrap();
    }
}
