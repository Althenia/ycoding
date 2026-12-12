use crate::exec::TaskHandle;
use agent_client_protocol::{Agent, Client as Role, ConnectTo, UntypedMessage, v1};
use futures_channel::{mpsc, oneshot};
use futures_util::{FutureExt, SinkExt, Stream, StreamExt, ready};
use see::sync as watch;
use std::{
    io,
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

pub(crate) struct PipeReader {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl PipeReader {
    pub(crate) fn new(mut stdout: compio::process::ChildStdout) -> Self {
        let (mut tx, rx) = mpsc::channel(16);
        compio::runtime::spawn(async move {
            use compio::io::AsyncRead;
            loop {
                let compio::BufResult(res, buf) = stdout.read(Vec::with_capacity(8192)).await;
                match res {
                    Ok(0) => break,
                    Ok(_) => {
                        if tx.send(Ok(buf)).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        break;
                    }
                }
            }
        })
        .detach();
        Self {
            rx,
            buf: Vec::new(),
            pos: 0,
            eof: false,
        }
    }
}

impl futures_util::io::AsyncRead for PipeReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            if self.pos < self.buf.len() {
                let available = &self.buf[self.pos..];
                let n = available.len().min(buf.len());
                buf[..n].copy_from_slice(&available[..n]);
                self.pos += n;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return Poll::Ready(Ok(n));
            }
            if self.eof {
                return Poll::Ready(Ok(0));
            }
            match Pin::new(&mut self.rx).poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    self.eof = true;
                    return Poll::Ready(Ok(0));
                }
                Poll::Ready(Some(Err(err))) => {
                    self.eof = true;
                    return Poll::Ready(Err(err));
                }
                Poll::Ready(Some(Ok(chunk))) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
            }
        }
    }
}

enum WriteRequest {
    Write(Vec<u8>),
    Flush(oneshot::Sender<io::Result<()>>),
    Close(oneshot::Sender<io::Result<()>>),
}

pub(crate) struct PipeWriter {
    tx: mpsc::Sender<WriteRequest>,
    pending_flush: Option<oneshot::Receiver<io::Result<()>>>,
    pending_close: Option<oneshot::Receiver<io::Result<()>>>,
}

impl PipeWriter {
    pub(crate) fn new(mut stdin: compio::process::ChildStdin) -> Self {
        let (tx, mut rx) = mpsc::channel::<WriteRequest>(16);
        compio::runtime::spawn(async move {
            use compio::io::{AsyncWrite, AsyncWriteExt};
            let mut failed: Option<io::ErrorKind> = None;
            while let Some(request) = rx.next().await {
                match request {
                    WriteRequest::Write(bytes) => {
                        if failed.is_none() {
                            let compio::BufResult(res, _) = stdin.write_all(bytes).await;
                            if let Err(err) = res {
                                failed = Some(err.kind());
                            }
                        }
                    }
                    WriteRequest::Flush(reply) => {
                        let res = match failed {
                            Some(kind) => Err(io::Error::from(kind)),
                            None => stdin.flush().await,
                        };
                        let _ = reply.send(res);
                    }
                    WriteRequest::Close(reply) => {
                        let res = match failed {
                            Some(kind) => Err(io::Error::from(kind)),
                            None => stdin.shutdown().await,
                        };
                        drop(stdin);
                        let _ = reply.send(res);
                        break;
                    }
                }
            }
        })
        .detach();
        Self {
            tx,
            pending_flush: None,
            pending_close: None,
        }
    }
}

impl futures_util::io::AsyncWrite for PipeWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.tx.poll_ready(cx))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP stdin closed"))?;
        self.tx
            .start_send(WriteRequest::Write(buf.to_vec()))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP stdin closed"))?;
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.pending_flush.is_none() {
            ready!(self.tx.poll_ready(cx))
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP stdin closed"))?;
            let (tx, rx) = oneshot::channel();
            self.tx
                .start_send(WriteRequest::Flush(tx))
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP stdin closed"))?;
            self.pending_flush = Some(rx);
        }
        let res = ready!(Pin::new(self.pending_flush.as_mut().expect("pending flush")).poll(cx));
        self.pending_flush = None;
        Poll::Ready(res.unwrap_or_else(|_| {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "ACP stdin closed",
            ))
        }))
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.pending_close.is_none() {
            ready!(self.tx.poll_ready(cx))
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP stdin closed"))?;
            let (tx, rx) = oneshot::channel();
            self.tx
                .start_send(WriteRequest::Close(tx))
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ACP stdin closed"))?;
            self.pending_close = Some(rx);
        }
        let res = ready!(Pin::new(self.pending_close.as_mut().expect("pending close")).poll(cx));
        self.pending_close = None;
        Poll::Ready(res.unwrap_or_else(|_| {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "ACP stdin closed",
            ))
        }))
    }
}

pub(crate) struct LimitedRead<R> {
    inner: R,
    line: usize,
}

impl<R> LimitedRead<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, line: 0 }
    }
}

impl<R: futures_util::io::AsyncRead + Unpin> futures_util::io::AsyncRead for LimitedRead<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(n)) => {
                for &byte in &buf[..n] {
                    self.line = if byte == b'\n' { 0 } else { self.line + 1 };
                    if self.line > 8 * 1024 * 1024 {
                        return Poll::Ready(Err(io::Error::other("ACP message exceeds limit")));
                    }
                }
                Poll::Ready(Ok(n))
            }
            result => result,
        }
    }
}

impl<R: compio::io::AsyncRead> compio::io::AsyncRead for LimitedRead<R> {
    async fn read<B: compio::buf::IoBufMut>(&mut self, buf: B) -> compio::BufResult<usize, B> {
        let compio::BufResult(res, buf) = self.inner.read(buf).await;
        match res {
            Ok(n) => {
                for &byte in &buf.as_init()[..n] {
                    self.line = if byte == b'\n' { 0 } else { self.line + 1 };
                    if self.line > 8 * 1024 * 1024 {
                        return compio::BufResult(
                            Err(io::Error::other("ACP message exceeds limit")),
                            buf,
                        );
                    }
                }
                compio::BufResult(Ok(n), buf)
            }
            Err(err) => compio::BufResult(Err(err), buf),
        }
    }
}

/// Undrained agent messages a connection may hold before it is closed as unresponsive.
const QUEUE_BYTES: usize = 32 * 1024 * 1024;

pub(crate) enum Incoming {
    Notification(UntypedMessage),
    Request(UntypedMessage, Box<v1::Responder<serde_json::Value>>),
}

/// Agent notifications and requests in arrival order.
///
/// The queue is bounded by the approximate size of undrained messages rather than their
/// count, so a burst of small streaming updates never stalls the reader (which would also
/// hold back responses to outstanding requests) while memory stays bounded.
pub(crate) struct Inbox {
    receiver: async_channel::Receiver<(Incoming, usize)>,
    queued: Arc<AtomicUsize>,
}

impl Inbox {
    pub async fn recv(&mut self) -> Option<Incoming> {
        self.receiver
            .recv()
            .await
            .ok()
            .map(|entry| self.settle(entry))
    }

    pub fn try_recv(&mut self) -> Result<Incoming, async_channel::TryRecvError> {
        self.receiver.try_recv().map(|entry| self.settle(entry))
    }

    fn settle(&self, (incoming, weight): (Incoming, usize)) -> Incoming {
        self.queued.fetch_sub(weight, Ordering::AcqRel);
        incoming
    }
}

#[derive(Clone)]
struct Outbox {
    sender: async_channel::Sender<(Incoming, usize)>,
    queued: Arc<AtomicUsize>,
    failure: watch::Sender<bool>,
}

impl Outbox {
    fn push(
        &self,
        message: UntypedMessage,
        incoming: impl FnOnce(UntypedMessage) -> Incoming,
    ) -> agent_client_protocol::Result<()> {
        let size = weight(&message.params) + message.method.len();
        if self.queued.fetch_add(size, Ordering::AcqRel) + size > QUEUE_BYTES
            || self.sender.try_send((incoming(message), size)).is_err()
        {
            let _ = self.failure.send(true);
            return Err(agent_client_protocol::Error::internal_error());
        }
        Ok(())
    }
}

/// Approximate in-memory size of a decoded JSON value, without re-serializing it.
fn weight(value: &serde_json::Value) -> usize {
    16 + match value {
        serde_json::Value::String(text) => text.len(),
        serde_json::Value::Array(items) => items.iter().map(weight).sum(),
        serde_json::Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| key.len() + weight(value))
            .sum(),
        _ => 0,
    }
}

pub(crate) struct Client {
    pub connection: v1::ConnectionTo<Agent>,
    pub incoming: Inbox,
    stop: Option<oneshot::Sender<()>>,
    task: Option<TaskHandle<agent_client_protocol::Result<()>>>,
    prompt: OnceLock<v1::schema::PromptCapabilities>,
}

#[cfg(unix)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PromptResponse {
    pub stop_reason: v1::schema::StopReason,
    #[serde(default)]
    pub usage: serde_json::Value,
}

pub(super) fn antigravity_1_5_patch(initialized: &v1::schema::InitializeResponse) -> Option<u32> {
    let version = &initialized.agent_info.as_ref()?.version;
    version
        .strip_prefix('v')
        .unwrap_or(version)
        .strip_prefix("1.5.")?
        .split(['-', '+'])
        .next()?
        .parse()
        .ok()
}

impl Client {
    pub async fn open(
        transport: impl ConnectTo<Role> + 'static,
    ) -> agent_client_protocol::Result<Self> {
        let (sender, receiver) = async_channel::unbounded();
        let queued = Arc::new(AtomicUsize::new(0));
        let (connected, ready) = oneshot::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let (failure, mut failed) = watch::channel(false);
        let incoming = Inbox {
            receiver,
            queued: queued.clone(),
        };
        let notifications = Outbox {
            sender,
            queued,
            failure,
        };
        let requests = notifications.clone();
        let task = crate::exec::spawn(async move {
            let operation = Role
                .v1()
                .on_receive_notification(
                    async move |message: UntypedMessage, _| {
                        notifications.push(message, Incoming::Notification)
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |message: UntypedMessage, responder, _| {
                        requests.push(message, |message| {
                            Incoming::Request(message, Box::new(responder))
                        })
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |connection| {
                    connected
                        .send(connection)
                        .map_err(|_| agent_client_protocol::Error::internal_error())?;
                    let _ = stopped.await;
                    Ok(())
                });
            let fail_watch = async {
                while failed.changed().await.is_ok() {
                    if *failed.borrow_and_update() {
                        return;
                    }
                }
                if *failed.borrow_and_update() {
                    return;
                }
                std::future::pending::<()>().await;
            };
            futures_util::select! {
                result = operation.fuse() => result,
                _ = fail_watch.fuse() => Err(agent_client_protocol::Error::internal_error()),
            }
        });
        let connection = ready
            .await
            .map_err(|_| agent_client_protocol::Error::internal_error())?;
        Ok(Self {
            connection,
            incoming,
            stop: Some(stop),
            task: Some(task),
            prompt: OnceLock::new(),
        })
    }

    /// Whether the connection has ended (agent exited, transport failed or queue overflowed).
    pub fn is_closed(&self) -> bool {
        self.task.as_ref().is_none_or(TaskHandle::is_finished)
    }

    pub async fn close(mut self) -> agent_client_protocol::Result<()> {
        self.stop.take();
        self.task
            .take()
            .ok_or_else(agent_client_protocol::Error::internal_error)?
            .await
            .map_err(|_| agent_client_protocol::Error::internal_error())?
    }

    pub async fn initialize(
        &self,
        request: v1::schema::InitializeRequest,
    ) -> agent_client_protocol::Result<v1::schema::InitializeResponse> {
        let response = self.connection.send_request(request).block_task().await?;
        if response.protocol_version != agent_client_protocol::schema::ProtocolVersion::V1 {
            return Err(agent_client_protocol::Error::invalid_params());
        }
        let mut caps = response.agent_capabilities.prompt_capabilities.clone();
        if antigravity_1_5_patch(&response).is_some_and(|patch| patch < 27) {
            caps.embedded_context = false;
            caps.audio = false;
        }
        self.prompt
            .set(caps)
            .map_err(|_| agent_client_protocol::Error::invalid_params())?;
        Ok(response)
    }

    pub(super) fn prompt_capabilities(&self) -> v1::schema::PromptCapabilities {
        self.prompt.get().cloned().unwrap_or_default()
    }

    pub async fn new_session(
        &self,
        request: v1::schema::NewSessionRequest,
    ) -> agent_client_protocol::Result<v1::schema::NewSessionResponse> {
        self.connection.send_request(request).block_task().await
    }

    pub async fn configure(
        &self,
        session: &v1::schema::SessionId,
        options: &[(String, String)],
        initial: Option<Vec<v1::schema::SessionConfigOption>>,
    ) -> agent_client_protocol::Result<Vec<v1::schema::SessionConfigOption>> {
        let mut current = initial.unwrap_or_default();
        for (index, (name, value)) in options.iter().enumerate() {
            let response = self
                .connection
                .send_request(v1::schema::SetSessionConfigOptionRequest::new(
                    session.clone(),
                    name.clone(),
                    value.as_str(),
                ))
                .block_task()
                .await?;
            current = response.config_options;
            if !options[..=index].iter().all(|(id, expected)| current.iter().any(|option| option.id.0.as_ref() == id && matches!(&option.kind, v1::schema::SessionConfigKind::Select(selected) if selected.current_value.0.as_ref() == expected))) {
                return Err(agent_client_protocol::Error::invalid_params());
            }
        }
        Ok(current)
    }

    pub async fn close_session(
        &self,
        session: &v1::schema::SessionId,
    ) -> agent_client_protocol::Result<()> {
        match self
            .connection
            .send_request(v1::schema::CloseSessionRequest::new(session.clone()))
            .block_task()
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.code == agent_client_protocol::ErrorCode::RESOURCE_NOT_FOUND => {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(unix)]
    pub(super) async fn cancel_prompt(
        &mut self,
        session: &v1::schema::SessionId,
        prompt: impl Future<Output = agent_client_protocol::Result<PromptResponse>> + Unpin,
    ) -> agent_client_protocol::Result<()> {
        self.connection
            .send_notification(v1::schema::CancelNotification::new(session.clone()))?;
        let mut prompt = prompt.fuse();
        crate::exec::timeout(std::time::Duration::from_secs(1), async {
            loop {
                futures_util::select_biased! {
                    event = self.incoming.recv().fuse() => match event {
                        Some(Incoming::Request(message, responder)) if message.method == "session/request_permission" && message.params["sessionId"].as_str() == Some(session.0.as_ref()) => {
                            (*responder).respond(serde_json::json!({"outcome":{"outcome":"cancelled"}}))?;
                        }
                        Some(Incoming::Request(_, responder)) => (*responder).respond_with_error(agent_client_protocol::Error::method_not_found())?,
                        Some(Incoming::Notification(_)) => {},
                        None => return Err(agent_client_protocol::Error::internal_error()),
                    },
                    reply = &mut prompt => {
                        if reply?.stop_reason == v1::schema::StopReason::Cancelled { return Ok(()); }
                        return Err(agent_client_protocol::Error::invalid_params());
                    }
                }
            }
        }).await.map_err(|_| agent_client_protocol::Error::request_cancelled())?
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(mut task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::{Agent, Channel, schema::ProtocolVersion, v1::schema};

    #[compio::test]
    async fn oversized_frame_returns_error_without_appending_failed_read() {
        use futures_util::AsyncReadExt;
        let input = vec![b'x'; 8 * 1024 * 1024 + 1];
        let mut reader = LimitedRead::new(input.as_slice());
        let mut output = Vec::new();
        let error = reader.read_to_end(&mut output).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(output.len() <= 8 * 1024 * 1024);
    }

    async fn flood(
        count: usize,
        payload: usize,
    ) -> (Client, TaskHandle<agent_client_protocol::Result<()>>) {
        let (host, peer) = Channel::duplex();
        let (sent, ready) = oneshot::channel();
        let agent = crate::exec::spawn(async move {
            Agent
                .v1()
                .on_receive_request(
                    async |_: schema::InitializeRequest, responder, _| {
                        responder.respond(schema::InitializeResponse::new(ProtocolVersion::V1))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(peer, async move |cx| {
                    let text = "x".repeat(payload);
                    for i in 0..count {
                        cx.send_notification(UntypedMessage::new(
                            "test/update",
                            serde_json::json!({"index":i,"text":text}),
                        )?)?;
                    }
                    let _ = sent.send(());
                    std::future::pending::<()>().await;
                    Ok(())
                })
                .await
        });
        let client = Client::open(host).await.unwrap();
        ready.await.unwrap();
        (client, agent)
    }

    #[compio::test]
    async fn buffers_a_notification_burst_without_losing_the_connection() {
        let (mut client, mut agent) = flood(10_000, 64).await;
        client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .unwrap();
        for index in 0..10_000 {
            let Some(Incoming::Notification(message)) = client.incoming.recv().await else {
                panic!("notification {index} was lost");
            };
            assert_eq!(message.params["index"], index);
        }
        agent.abort();
    }

    #[compio::test]
    async fn terminates_when_undrained_notifications_exceed_the_byte_budget() {
        let (client, mut agent) = flood(QUEUE_BYTES / (4 * 1024 * 1024) + 2, 4 * 1024 * 1024).await;
        assert!(
            client
                .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
                .await
                .is_err()
        );
        assert!(client.close().await.is_err());
        agent.abort();
    }

    #[compio::test]
    async fn negotiates_protocol_version_and_closes_cleanly() {
        let (host, peer) = Channel::duplex();
        let agent = crate::exec::spawn(async move {
            Agent
                .v1()
                .on_receive_request(
                    async |_: schema::InitializeRequest, responder, _| {
                        responder.respond(schema::InitializeResponse::new(ProtocolVersion::V1))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(peer)
                .await
        });
        let client = Client::open(host).await.unwrap();
        let initialized = client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .unwrap();
        assert_eq!(initialized.protocol_version, ProtocolVersion::V1);
        client.close().await.unwrap();
        agent.await.unwrap().unwrap();
    }
}
