use super::transport::{self, Decoder};
use crate::{
    exec,
    platform::process::{Control, Exit, KillOptions, KillSignal, Process, StreamKind},
    resources::mcp::protocol::{
        ErrorCode, ErrorData, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, RequestId,
    },
    tools::code_mode::Cancellation,
};
use futures_channel::oneshot;
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::Value;
use std::{
    collections::HashMap,
    fmt,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
    },
    time::Duration,
};

const STDERR_TAIL_BYTES: usize = 4096;
const MAX_SERVER_REQUESTS: usize = 64;
const DRAIN_GRACE: Duration = Duration::from_secs(1);

pub const SERVER_CANCELLED: i32 = -32802;
pub const CONTENT_MODIFIED: i32 = -32801;

pub(crate) type PeerFuture = Pin<Box<dyn Future<Output = Result<Value, ErrorData>> + Send>>;

pub(crate) trait Peer: Send + Sync + 'static {
    fn request(self: Arc<Self>, method: String, params: Option<Value>) -> PeerFuture;
    fn notification(&self, method: String, params: Option<Value>);
    fn closed(&self, closed: &Closed);
}

#[derive(Debug, Clone)]
pub struct Closed {
    pub exit: Option<Exit>,
    pub stderr: String,
    pub reason: String,
    pub requested: bool,
}

#[derive(Debug, Clone)]
pub enum RpcError {
    Server { code: i32, message: String },
    Closed(String),
    Timeout(Duration),
    Cancelled,
}

impl RpcError {
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Server { code, .. } if *code == CONTENT_MODIFIED || *code == SERVER_CANCELLED)
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Server { code, message } => write!(f, "language server error {code}: {message}"),
            Self::Closed(reason) => write!(f, "language server connection closed: {reason}"),
            Self::Timeout(timeout) => write!(
                f,
                "language server request timed out after {}ms",
                timeout.as_millis()
            ),
            Self::Cancelled => f.write_str("request cancelled"),
        }
    }
}

type Responder = oneshot::Sender<Result<Value, ErrorData>>;

pub struct Connection {
    control: Control,
    next: AtomicI64,
    pending: Mutex<HashMap<i64, Responder>>,
    inflight: AtomicUsize,
    closed: AtomicBool,
    shutting_down: AtomicBool,
    stderr: Mutex<Vec<u8>>,
    done: watch::Sender<Option<Arc<Closed>>>,
}

impl Connection {
    pub(crate) fn spawn(mut process: Process, peer: Weak<dyn Peer>) -> std::io::Result<Arc<Self>> {
        let output = process
            .take_output()
            .ok_or_else(|| std::io::Error::other("language server process has no output pipe"))?;
        let (done, _) = watch::channel(None);
        let connection = Arc::new(Self {
            control: process.control(),
            next: AtomicI64::new(1),
            pending: Mutex::new(HashMap::new()),
            inflight: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            stderr: Mutex::new(Vec::new()),
            done,
        });
        let mut reader = exec::spawn(read_loop(connection.clone(), output, peer.clone()));
        let waiter = connection.clone();
        exec::spawn(async move {
            let exit = process.wait().await.ok();
            let _ = exec::timeout(DRAIN_GRACE, &mut reader).await;
            let _ = process.reap_group(DRAIN_GRACE).await;
            waiter.finish(exit, peer);
        })
        .detach();
        Ok(connection)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn closed_info(&self) -> Option<Arc<Closed>> {
        self.done.borrow().clone()
    }

    pub fn stderr_tail(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap_or_else(PoisonError::into_inner))
            .trim()
            .to_owned()
    }

    pub fn kill_now(&self) {
        self.control.terminate_now();
    }

    fn finish(&self, exit: Option<Exit>, peer: Weak<dyn Peer>) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let stderr = self.stderr_tail();
        let reason = match &exit {
            Some(exit) => match (exit.code, exit.signal) {
                (Some(code), _) => format!("exited with code {code}"),
                (None, Some(signal)) => format!("terminated by signal {signal}"),
                _ => "exited".to_owned(),
            },
            None => "process could not be awaited".to_owned(),
        };
        let closed = Arc::new(Closed {
            exit,
            stderr,
            reason: reason.clone(),
            requested: self.shutting_down.load(Ordering::Acquire),
        });
        let pending =
            std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner));
        drop(pending);
        let _ = self.done.send_replace(Some(closed.clone()));
        if let Some(peer) = peer.upgrade() {
            peer.closed(&closed);
        }
    }

    async fn write(&self, message: &JsonRpcMessage) -> Result<(), RpcError> {
        if self.is_closed() {
            return Err(RpcError::Closed("process exited".into()));
        }
        let frame =
            transport::encode(message).map_err(|error| RpcError::Closed(error.to_string()))?;
        self.control
            .write(frame)
            .await
            .map_err(|error| RpcError::Closed(error.to_string()))
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        self.write(&JsonRpcMessage::notification(method, Some(params)))
            .await
    }

    pub async fn send_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<PendingResponse, RpcError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (responder, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, responder);
        let message = JsonRpcMessage::request(RequestId::Number(id), method, Some(params));
        if let Err(error) = self.write(&message).await {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(error);
        }
        Ok(PendingResponse {
            id,
            receiver: Some(receiver),
            connection: self.clone(),
        })
    }

    pub async fn request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> Result<Value, RpcError> {
        self.send_request(method, params)
            .await?
            .wait(timeout, cancel)
            .await
    }

    fn forget(&self, id: i64) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id)
            .is_some()
    }

    fn cancel_in_background(self: &Arc<Self>, id: i64) {
        if self.is_closed() {
            return;
        }
        let connection = self.clone();
        exec::spawn(async move {
            let _ = connection
                .notify("$/cancelRequest", serde_json::json!({ "id": id }))
                .await;
        })
        .detach();
    }

    pub async fn shutdown(self: &Arc<Self>, grace: Duration) {
        if self.is_closed() {
            return;
        }
        self.shutting_down.store(true, Ordering::Release);
        let polite = async {
            let _ = self
                .request("shutdown", Value::Null, grace, &Cancellation::default())
                .await;
            let _ = self
                .write(&JsonRpcMessage::notification("exit", None))
                .await;
            let _ = self.control.close_input().await;
            self.closed_wait().await;
        };
        if exec::timeout(grace * 2, polite).await.is_ok() {
            return;
        }
        let _ = self
            .control
            .kill(KillOptions {
                signal: KillSignal::Term,
                force_kill_after: Some(grace),
            })
            .await;
        let _ = exec::timeout(grace * 2, self.closed_wait()).await;
    }

    pub async fn closed_wait(&self) -> Arc<Closed> {
        let mut done = self.done.subscribe();
        match done.wait_for(Option::is_some).await {
            Ok(guard) => guard.clone().expect("closed state is set"),
            Err(_) => Arc::new(Closed {
                exit: None,
                stderr: String::new(),
                reason: "connection dropped".into(),
                requested: true,
            }),
        }
    }

    async fn respond(&self, id: RequestId, result: Result<Value, ErrorData>) {
        let message = match result {
            Ok(value) => JsonRpcMessage::response(id, value),
            Err(error) => JsonRpcMessage::error(error, Some(id)),
        };
        let _ = self.write(&message).await;
    }
}

pub struct PendingResponse {
    id: i64,
    receiver: Option<oneshot::Receiver<Result<Value, ErrorData>>>,
    connection: Arc<Connection>,
}

impl PendingResponse {
    pub async fn wait(
        mut self,
        timeout: Duration,
        cancel: &Cancellation,
    ) -> Result<Value, RpcError> {
        let receiver = self.receiver.take().expect("response awaited once");
        let outcome = futures_util::select! {
            result = receiver.fuse() => Some(result),
            _ = exec::sleep(timeout).fuse() => None,
            _ = cancel.cancelled().fuse() => {
                self.abandon();
                return Err(RpcError::Cancelled);
            }
        };
        match outcome {
            Some(Ok(Ok(value))) => Ok(value),
            Some(Ok(Err(error))) => Err(RpcError::Server {
                code: error.code.0,
                message: error.message.into_owned(),
            }),
            Some(Err(_)) => Err(RpcError::Closed(
                self.connection
                    .closed_info()
                    .map(|closed| closed.reason.clone())
                    .unwrap_or_else(|| "connection dropped".into()),
            )),
            None => {
                self.abandon();
                Err(RpcError::Timeout(timeout))
            }
        }
    }

    fn abandon(&self) {
        if self.connection.forget(self.id) {
            self.connection.cancel_in_background(self.id);
        }
    }
}

impl Drop for PendingResponse {
    fn drop(&mut self) {
        if self.receiver.is_some() {
            self.abandon();
        }
    }
}

async fn read_loop(
    connection: Arc<Connection>,
    output: crate::platform::process::OutputReceiver,
    peer: Weak<dyn Peer>,
) {
    let mut decoder = Decoder::default();
    let done = connection.done.subscribe();
    loop {
        let chunk = futures_util::select! {
            chunk = output.recv().fuse() => chunk,
            _ = done.changed().fuse() => return,
        };
        let Ok(chunk) = chunk else { return };
        match chunk.kind {
            StreamKind::Stdout => decoder.push(&chunk.bytes),
            StreamKind::Stderr => {
                let mut tail = connection
                    .stderr
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                tail.extend_from_slice(&chunk.bytes);
                let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                tail.drain(..excess);
                continue;
            }
            StreamKind::Fd(_) => continue,
        }
        loop {
            match decoder.next_frame() {
                Ok(Some(body)) => dispatch(&connection, &peer, &body),
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(target: "lsp", %error, "language server sent an unreadable frame");
                    connection.kill_now();
                    return;
                }
            }
        }
    }
}

fn dispatch(connection: &Arc<Connection>, peer: &Weak<dyn Peer>, body: &[u8]) {
    let message = match transport::decode(body) {
        Ok(message) => message,
        Err(error) => {
            tracing::debug!(target: "lsp", %error, bytes = body.len(), "ignoring malformed language server message");
            return;
        }
    };
    match message {
        JsonRpcMessage::Response(response) => {
            if let RequestId::Number(id) = response.id
                && let Some(responder) = connection
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id)
            {
                let _ = responder.send(Ok(response.result));
            }
        }
        JsonRpcMessage::Error(error) => {
            if let Some(RequestId::Number(id)) = error.id
                && let Some(responder) = connection
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id)
            {
                let _ = responder.send(Err(error.error));
            }
        }
        JsonRpcMessage::Notification(JsonRpcNotification { method, params }) => {
            if let Some(peer) = peer.upgrade() {
                peer.notification(method, params);
            }
        }
        JsonRpcMessage::Request(JsonRpcRequest {
            id, method, params, ..
        }) => {
            let connection = connection.clone();
            let Some(peer) = peer.upgrade() else { return };
            if connection.inflight.fetch_add(1, Ordering::AcqRel) >= MAX_SERVER_REQUESTS {
                connection.inflight.fetch_sub(1, Ordering::AcqRel);
                exec::spawn(async move {
                    connection
                        .respond(
                            id,
                            Err(ErrorData::new(
                                ErrorCode(-32000),
                                "too many concurrent server requests",
                                None,
                            )),
                        )
                        .await;
                })
                .detach();
                return;
            }
            exec::spawn(async move {
                let result = peer.request(method, params).await;
                connection.inflight.fetch_sub(1, Ordering::AcqRel);
                connection.respond(id, result).await;
            })
            .detach();
        }
    }
}

pub(crate) fn method_not_found(method: &str) -> ErrorData {
    ErrorData::new(
        ErrorCode::METHOD_NOT_FOUND,
        format!("unsupported method {method}"),
        None,
    )
}
