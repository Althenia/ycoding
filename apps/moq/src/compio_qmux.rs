use crate::{
    Side,
    transport::{TransportError, TransportRecvStream, TransportSendStream, TransportSession},
};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use compio::net::TcpStream;
use compio_ws::tungstenite::{
    Error as WsError, Message,
    client::IntoClientRequest,
    error::ProtocolError,
    handshake::{
        client::Request as ClientRequest,
        server::{ErrorResponse, Request as ServerRequest, Response as ServerResponse},
    },
    http::{
        HeaderName, HeaderValue, Response as HttpResponse, StatusCode,
        header::SEC_WEBSOCKET_PROTOCOL,
    },
    protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode},
};
use futures_util::{
    FutureExt, Sink, SinkExt, Stream, StreamExt,
    future::{Either, select},
    pin_mut, select_biased,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

pub const SUBPROTOCOL: &str = "qmux-01.moqt-16";
pub const MAX_RECORD_BYTES: usize = 16_382;

const MESSAGE_BYTES: usize = 1 << 16;
const CONNECTION_WINDOW: u64 = 4 * 1024 * 1024;
const STREAM_WINDOW: u64 = CONNECTION_WINDOW / 8;
const DATA_TURNS: [u8; 7] = [1, 2, 1, 3, 1, 2, 1];
const BIDI_WINDOW: u64 = 8;
const UNI_WINDOW: u64 = 64;
const SEND_BUFFER_LIMIT: usize = 512 * 1024;
const REASON_MAX_BYTES: usize = 1_024;
const WS_CLOSE_REASON_MAX_BYTES: usize = 123;
const LINGER: Duration = Duration::from_millis(250);
const MAX_VARINT: u64 = (1u64 << 62) - 1;
const POLL_BATCH_LIMIT: usize = 16;

const FRAME_PADDING: u64 = 0x00;
const FRAME_RESET_STREAM: u64 = 0x04;
const FRAME_STOP_SENDING: u64 = 0x05;
const CONTROL_STREAM_ID: u64 = 0;
const FRAME_STREAM_FIRST: u64 = 0x08;
const FRAME_STREAM_LAST: u64 = 0x0f;
const FRAME_MAX_DATA: u64 = 0x10;
const FRAME_MAX_STREAM_DATA: u64 = 0x11;
const FRAME_MAX_STREAMS_BIDI: u64 = 0x12;
const FRAME_MAX_STREAMS_UNI: u64 = 0x13;
const FRAME_DATA_BLOCKED: u64 = 0x14;
const FRAME_STREAM_DATA_BLOCKED: u64 = 0x15;
const FRAME_STREAMS_BLOCKED_BIDI: u64 = 0x16;
const FRAME_STREAMS_BLOCKED_UNI: u64 = 0x17;
const FRAME_CONNECTION_CLOSE_TRANSPORT: u64 = 0x1c;
const FRAME_CONNECTION_CLOSE_APP: u64 = 0x1d;
const FRAME_PARAMETERS: u64 = 0x3f51_5330_0d0a_0d0a;
const FRAME_PING: u64 = 0x348c_6752_9ef8_c7bd;
const FRAME_PONG: u64 = 0x348c_6752_9ef8_c7be;

const STREAM_FLAG_FIN: u8 = 0x01;
const STREAM_FLAG_LEN: u8 = 0x02;
const STREAM_FLAG_OFF: u8 = 0x04;

type Timer = (Instant, Pin<Box<dyn Future<Output = ()>>>);

const PARAM_INITIAL_MAX_DATA: u64 = 0x04;
const PARAM_INITIAL_MAX_STREAM_DATA_BIDI_LOCAL: u64 = 0x05;
const PARAM_INITIAL_MAX_STREAM_DATA_BIDI_REMOTE: u64 = 0x06;
const PARAM_INITIAL_MAX_STREAM_DATA_UNI: u64 = 0x07;
const PARAM_INITIAL_MAX_STREAMS_BIDI: u64 = 0x08;
const PARAM_INITIAL_MAX_STREAMS_UNI: u64 = 0x09;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QmuxError {
    #[error("QMux session closed ({code}): {reason}")]
    Session { code: u32, reason: String },
    #[error("QMux transport closed ({code}): {reason}")]
    TransportClose { code: u64, reason: String },
    #[error("QMux stream reset ({code})")]
    StreamReset { code: u32 },
    #[error("QMux stream stopped ({code})")]
    Stopped { code: u32 },
    #[error("QMux stream closed")]
    StreamClosed,
    #[error("QMux session closed")]
    Closed,
    #[error("QMux protocol error: {0}")]
    Protocol(String),
    #[error("WebSocket HTTP error: {0}")]
    HttpStatus(u16),
    #[error("WebSocket subprotocol mismatch")]
    Subprotocol,
    #[error("WebSocket TLS error: {0}")]
    Tls(String),
    #[error("WebSocket I/O error: {0:?}")]
    Io(std::io::ErrorKind),
    #[error("WebSocket error: {0}")]
    WebSocket(String),
}

impl TransportError for QmuxError {
    fn session_error(&self) -> Option<(u32, String)> {
        match self {
            Self::Session { code, reason } => Some((*code, reason.clone())),
            _ => None,
        }
    }

    fn stream_error(&self) -> Option<u32> {
        match self {
            Self::StreamReset { code } | Self::Stopped { code } => Some(*code),
            _ => None,
        }
    }
}

pub async fn dial_qmux(url: &str, headers: &[(&str, &str)]) -> Result<QmuxSession, QmuxError> {
    let mut request = url.into_client_request().map_err(map_ws_error)?;
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| QmuxError::WebSocket(error.to_string()))?;
        let value = HeaderValue::from_str(value)
            .map_err(|error| QmuxError::WebSocket(error.to_string()))?;
        request.headers_mut().insert(name, value);
    }
    dial_qmux_request(request).await
}

pub async fn dial_qmux_request(mut request: ClientRequest) -> Result<QmuxSession, QmuxError> {
    let _ =
        rustls::crypto::CryptoProvider::install_default(rustls::crypto::ring::default_provider());
    request.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(SUBPROTOCOL),
    );
    let ws_config = websocket_config();
    let config = compio_ws::Config::from(ws_config).disable_nagle(true);
    let (ws, response) = Box::pin(compio_ws::connect_async_with_config(request, config))
        .await
        .map_err(map_ws_error)?;
    let mut selected = response.headers().get_all(SEC_WEBSOCKET_PROTOCOL).iter();
    if selected.next().and_then(|value| value.to_str().ok()) != Some(SUBPROTOCOL)
        || selected.next().is_some()
    {
        return Err(QmuxError::Subprotocol);
    }
    Ok(QmuxSession::from_websocket(ws, Side::Initiator))
}

pub async fn accept_qmux(tcp_stream: TcpStream) -> Result<QmuxSession, QmuxError> {
    let _ = tcp_stream.set_nodelay(true);
    #[allow(clippy::result_large_err)]
    let callback = |request: &ServerRequest,
                    mut response: ServerResponse|
     -> Result<ServerResponse, ErrorResponse> {
        let mut offered = request.headers().get_all(SEC_WEBSOCKET_PROTOCOL).iter();
        let valid = offered
            .next()
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.trim() == SUBPROTOCOL)
            && offered.next().is_none();
        if !valid {
            let reject = HttpResponse::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(None)
                .expect("valid HTTP 400 response");
            return Err(reject);
        }
        response.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(SUBPROTOCOL),
        );
        Ok(response)
    };
    let ws = compio_ws::accept_hdr_with_config_async(tcp_stream, callback, websocket_config())
        .await
        .map_err(map_ws_error)?;
    Ok(QmuxSession::from_websocket(ws, Side::Responder))
}

fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MESSAGE_BYTES))
        .max_frame_size(Some(MESSAGE_BYTES))
}

fn map_ws_error(error: WsError) -> QmuxError {
    match error {
        WsError::Http(response) => QmuxError::HttpStatus(response.status().as_u16()),
        WsError::Protocol(ProtocolError::SecWebSocketSubProtocolError(_)) => QmuxError::Subprotocol,
        WsError::Tls(error) => QmuxError::Tls(error.to_string()),
        WsError::Io(error) => QmuxError::Io(error.kind()),
        other => QmuxError::WebSocket(other.to_string()),
    }
}

pub struct QmuxSession {
    inner: Arc<QmuxInner>,
}

impl QmuxSession {
    pub fn from_websocket<W, E>(ws: W, side: Side) -> Self
    where
        W: Stream<Item = Result<Message, E>> + Sink<Message, Error = E> + 'static,
        E: fmt::Display + 'static,
    {
        let inner = Arc::new(QmuxInner::new(side));
        let driver_inner = Arc::clone(&inner);
        compio::runtime::spawn(Box::pin(run_driver(Box::pin(ws), driver_inner))).detach();
        Self { inner }
    }

    pub fn from_cyper_websocket(ws: cyper_axum::ws::WebSocket, side: Side) -> Self {
        let inner = Arc::new(QmuxInner::new(side));
        let driver_inner = Arc::clone(&inner);
        compio::runtime::spawn(Box::pin(run_cyper_driver(ws, driver_inner))).detach();
        Self { inner }
    }

    pub(crate) fn pace(&self) -> Arc<LinkPace> {
        Arc::clone(&self.inner.pace)
    }

    pub fn side(&self) -> Side {
        self.inner.side
    }

    pub async fn close_and_wait(&self, code: u32, reason: &str) {
        self.close(code, reason);
        poll_fn(|cx| {
            let mut state = self.inner.state.lock().unwrap();
            if state.driver_done {
                return Poll::Ready(());
            }
            push_waker(&mut state.driver_done_wakers, cx.waker());
            Poll::Pending
        })
        .await;
    }
}

impl Clone for QmuxSession {
    fn clone(&self) -> Self {
        self.inner.active_handles.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl Drop for QmuxSession {
    fn drop(&mut self) {
        self.inner.release_handle();
    }
}

pub struct QmuxSendStream {
    id: u64,
    inner: Arc<QmuxInner>,
}

impl QmuxSendStream {
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for QmuxSendStream {
    fn drop(&mut self) {
        {
            let mut state = self.inner.state.lock().unwrap();
            if let Some(stream) = state.send_streams.get_mut(&self.id) {
                stream.handle_dropped = true;
                if stream.send_reset.is_none() && stream.send_stopped.is_none() {
                    stream.fin_requested = true;
                }
                if stream.can_gc() {
                    state.send_streams.remove(&self.id);
                }
                state.wake_driver();
            }
        }
        self.inner.release_handle();
    }
}

pub struct QmuxRecvStream {
    id: u64,
    inner: Arc<QmuxInner>,
}

impl QmuxRecvStream {
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for QmuxRecvStream {
    fn drop(&mut self) {
        {
            let mut state = self.inner.state.lock().unwrap();
            let outcome = state.recv_streams.get_mut(&self.id).map(|stream| {
                stream.handle_dropped = true;
                let drained = stream.drain_buffered();
                let stop =
                    !stream.fin_received && stream.reset.is_none() && stream.stopped.is_none();
                if stop {
                    stream.stopped = Some(0);
                }
                (drained, stop, stream.can_gc())
            });
            if let Some((drained, stop, can_gc)) = outcome {
                state.conn_consumed += drained;
                if stop {
                    state.push_stop_sending(self.id, 0);
                }
                if state.maybe_grant_conn_data() || stop {
                    state.wake_driver();
                }
                if can_gc {
                    state.recv_streams.remove(&self.id);
                }
            }
        }
        self.inner.release_handle();
    }
}

impl TransportSendStream for QmuxSendStream {
    type Error = QmuxError;

    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        poll_fn(|cx| {
            let mut state = self.inner.state.lock().unwrap();
            let closed = state.closed_error.clone();
            let Some(stream) = state.send_streams.get_mut(&self.id) else {
                return Poll::Ready(Err(closed.unwrap_or(QmuxError::StreamClosed)));
            };
            if let Some(code) = stream.send_stopped {
                return Poll::Ready(Err(QmuxError::Stopped { code }));
            }
            if let Some(code) = stream.send_reset {
                return Poll::Ready(Err(QmuxError::StreamReset { code }));
            }
            if stream.fin_requested {
                return Poll::Ready(Err(QmuxError::StreamClosed));
            }
            if let Some(error) = closed {
                return Poll::Ready(Err(error));
            }
            if buf.is_empty() {
                return Poll::Ready(Ok(0));
            }
            let avail = SEND_BUFFER_LIMIT.saturating_sub(stream.queued_bytes);
            if avail == 0 {
                stream.write_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let count = buf.len().min(avail);
            stream
                .queue
                .push_back(Bytes::copy_from_slice(&buf[..count]));
            stream.queued_bytes += count;
            state.wake_driver();
            Poll::Ready(Ok(count))
        })
        .await
    }

    async fn write_buf<B: Buf + Send>(&mut self, buf: &mut B) -> Result<usize, Self::Error> {
        poll_fn(|cx| {
            let mut state = self.inner.state.lock().unwrap();
            let closed = state.closed_error.clone();
            let Some(stream) = state.send_streams.get_mut(&self.id) else {
                return Poll::Ready(Err(closed.unwrap_or(QmuxError::StreamClosed)));
            };
            if let Some(code) = stream.send_stopped {
                return Poll::Ready(Err(QmuxError::Stopped { code }));
            }
            if let Some(code) = stream.send_reset {
                return Poll::Ready(Err(QmuxError::StreamReset { code }));
            }
            if stream.fin_requested {
                return Poll::Ready(Err(QmuxError::StreamClosed));
            }
            if let Some(error) = closed {
                return Poll::Ready(Err(error));
            }
            let chunk = buf.chunk();
            if chunk.is_empty() {
                return Poll::Ready(Ok(0));
            }
            let avail = SEND_BUFFER_LIMIT.saturating_sub(stream.queued_bytes);
            if avail == 0 {
                stream.write_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let count = chunk.len().min(avail);
            stream.queue.push_back(buf.copy_to_bytes(count));
            stream.queued_bytes += count;
            state.wake_driver();
            Poll::Ready(Ok(count))
        })
        .await
    }

    fn set_priority(&mut self, order: u8) {
        let mut state = self.inner.state.lock().unwrap();
        if let Some(stream) = state.send_streams.get_mut(&self.id) {
            stream.priority = order;
        }
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        let mut state = self.inner.state.lock().unwrap();
        let closed = state.closed_error.clone();
        let Some(stream) = state.send_streams.get_mut(&self.id) else {
            return Err(closed.unwrap_or(QmuxError::StreamClosed));
        };
        if let Some(code) = stream.send_stopped {
            return Err(QmuxError::Stopped { code });
        }
        if let Some(code) = stream.send_reset {
            return Err(QmuxError::StreamReset { code });
        }
        if let Some(error) = closed {
            return Err(error);
        }
        stream.fin_requested = true;
        state.wake_driver();
        Ok(())
    }

    fn reset(&mut self, code: u32) {
        let mut state = self.inner.state.lock().unwrap();
        let Some(stream) = state.send_streams.get_mut(&self.id) else {
            return;
        };
        if stream.send_reset.is_some() || stream.fin_sent {
            return;
        }
        let final_size = stream.send_offset;
        stream.queue.clear();
        stream.queued_bytes = 0;
        stream.send_reset = Some(code);
        if let Some(waker) = stream.write_waker.take() {
            waker.wake();
        }
        if let Some(waker) = stream.closed_waker.take() {
            waker.wake();
        }
        state.push_reset_stream(self.id, u64::from(code), final_size);
        state.wake_driver();
    }

    async fn closed(&mut self) -> Result<(), Self::Error> {
        poll_fn(|cx| {
            let mut state = self.inner.state.lock().unwrap();
            let closed = state.closed_error.clone();
            let Some(stream) = state.send_streams.get_mut(&self.id) else {
                return Poll::Ready(Err(closed.unwrap_or(QmuxError::StreamClosed)));
            };
            if let Some(code) = stream.send_stopped {
                return Poll::Ready(Err(QmuxError::Stopped { code }));
            }
            if let Some(code) = stream.send_reset {
                return Poll::Ready(Err(QmuxError::StreamReset { code }));
            }
            if stream.fin_sent {
                return Poll::Ready(Ok(()));
            }
            if let Some(error) = closed {
                return Poll::Ready(Err(error));
            }
            stream.closed_waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

impl TransportRecvStream for QmuxRecvStream {
    type Error = QmuxError;

    async fn read_chunk(&mut self, max: usize) -> Result<Option<Bytes>, Self::Error> {
        poll_fn(|cx| {
            let mut state = self.inner.state.lock().unwrap();
            let closed = state.closed_error.clone();
            let Some(stream) = state.recv_streams.get_mut(&self.id) else {
                return Poll::Ready(Err(closed.unwrap_or(QmuxError::StreamClosed)));
            };
            if let Some(code) = stream.stopped {
                return Poll::Ready(Err(QmuxError::Stopped { code }));
            }
            if let Some(code) = stream.reset {
                return Poll::Ready(Err(QmuxError::StreamReset { code }));
            }
            if max == 0 {
                if stream.fin_received && stream.queue.is_empty() {
                    return Poll::Ready(Ok(None));
                }
                if let Some(error) = closed {
                    return Poll::Ready(Err(error));
                }
                return Poll::Ready(Ok(Some(Bytes::new())));
            }
            if let Some(front) = stream.queue.front_mut() {
                let chunk = if front.len() <= max {
                    stream.queue.pop_front().unwrap()
                } else {
                    front.split_to(max)
                };
                let consumed = chunk.len() as u64;
                stream.consumed += consumed;
                let should_grant_stream = !stream.fin_received
                    && stream.reset.is_none()
                    && stream.stopped.is_none()
                    && stream.max_data.saturating_sub(stream.consumed) < STREAM_WINDOW / 2;
                let new_stream_limit = if should_grant_stream {
                    stream.max_data = stream.consumed + STREAM_WINDOW;
                    Some(stream.max_data)
                } else {
                    None
                };
                state.conn_consumed += consumed;
                let mut woke = false;
                if let Some(limit) = new_stream_limit {
                    state.push_max_stream_data(self.id, limit);
                    woke = true;
                }
                if state.maybe_grant_conn_data() {
                    woke = true;
                }
                if woke {
                    state.wake_driver();
                }
                return Poll::Ready(Ok(Some(chunk)));
            }
            if stream.fin_received {
                return Poll::Ready(Ok(None));
            }
            if let Some(error) = closed {
                return Poll::Ready(Err(error));
            }
            stream.read_waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    fn stop(&mut self, code: u32) {
        let mut state = self.inner.state.lock().unwrap();
        let Some(stream) = state.recv_streams.get_mut(&self.id) else {
            return;
        };
        if stream.fin_received || stream.reset.is_some() || stream.stopped.is_some() {
            return;
        }
        let drained = stream.drain_buffered();
        stream.stopped = Some(code);
        if let Some(waker) = stream.read_waker.take() {
            waker.wake();
        }
        if let Some(waker) = stream.closed_waker.take() {
            waker.wake();
        }
        state.conn_consumed += drained;
        state.push_stop_sending(self.id, u64::from(code));
        state.maybe_grant_conn_data();
        state.wake_driver();
    }

    async fn closed(&mut self) -> Result<(), Self::Error> {
        poll_fn(|cx| {
            let mut state = self.inner.state.lock().unwrap();
            let closed = state.closed_error.clone();
            let Some(stream) = state.recv_streams.get_mut(&self.id) else {
                return Poll::Ready(Err(closed.unwrap_or(QmuxError::StreamClosed)));
            };
            if let Some(code) = stream.stopped {
                return Poll::Ready(Err(QmuxError::Stopped { code }));
            }
            if let Some(code) = stream.reset {
                return Poll::Ready(Err(QmuxError::StreamReset { code }));
            }
            if stream.fin_received {
                return Poll::Ready(Ok(()));
            }
            if let Some(error) = closed {
                return Poll::Ready(Err(error));
            }
            stream.closed_waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

impl TransportSession for QmuxSession {
    type SendStream = QmuxSendStream;
    type RecvStream = QmuxRecvStream;
    type Error = QmuxError;

    fn open_bi(
        &self,
    ) -> impl Future<Output = Result<(Self::SendStream, Self::RecvStream), Self::Error>> + Send
    {
        let inner = Arc::clone(&self.inner);
        async move {
            poll_fn(|cx| {
                let mut state = inner.state.lock().unwrap();
                if let Some(error) = &state.closed_error {
                    return Poll::Ready(Err(error.clone()));
                }
                if !state.peer_params_received
                    || state.local_bidi_next >= state.peer_max_streams_bidi
                {
                    if state.peer_params_received
                        && state.streams_blocked_bidi_sent != Some(state.peer_max_streams_bidi)
                    {
                        let limit = state.peer_max_streams_bidi;
                        state.streams_blocked_bidi_sent = Some(limit);
                        state.push_streams_blocked_bidi(limit);
                        state.wake_driver();
                    }
                    push_waker(&mut state.open_bidi_wakers, cx.waker());
                    return Poll::Pending;
                }
                let index = state.local_bidi_next;
                state.local_bidi_next += 1;
                let id = index * 4 + inner.local_bidi_tag();
                let send_limit = state.peer_initial_bidi_remote;
                state
                    .send_streams
                    .insert(id, SendStreamState::new(send_limit));
                state
                    .recv_streams
                    .insert(id, RecvStreamState::new(STREAM_WINDOW));
                inner.active_handles.fetch_add(2, Ordering::Relaxed);
                Poll::Ready(Ok((
                    QmuxSendStream {
                        id,
                        inner: Arc::clone(&inner),
                    },
                    QmuxRecvStream {
                        id,
                        inner: Arc::clone(&inner),
                    },
                )))
            })
            .await
        }
    }

    fn open_uni(&self) -> impl Future<Output = Result<Self::SendStream, Self::Error>> + Send {
        let inner = Arc::clone(&self.inner);
        async move {
            poll_fn(|cx| {
                let mut state = inner.state.lock().unwrap();
                if let Some(error) = &state.closed_error {
                    return Poll::Ready(Err(error.clone()));
                }
                if !state.peer_params_received || state.local_uni_next >= state.peer_max_streams_uni
                {
                    if state.peer_params_received
                        && state.streams_blocked_uni_sent != Some(state.peer_max_streams_uni)
                    {
                        let limit = state.peer_max_streams_uni;
                        state.streams_blocked_uni_sent = Some(limit);
                        state.push_streams_blocked_uni(limit);
                        state.wake_driver();
                    }
                    push_waker(&mut state.open_uni_wakers, cx.waker());
                    return Poll::Pending;
                }
                let index = state.local_uni_next;
                state.local_uni_next += 1;
                let id = index * 4 + inner.local_uni_tag();
                let send_limit = state.peer_initial_uni;
                state
                    .send_streams
                    .insert(id, SendStreamState::new(send_limit));
                inner.active_handles.fetch_add(1, Ordering::Relaxed);
                Poll::Ready(Ok(QmuxSendStream {
                    id,
                    inner: Arc::clone(&inner),
                }))
            })
            .await
        }
    }

    fn accept_bi(
        &self,
    ) -> impl Future<Output = Result<(Self::SendStream, Self::RecvStream), Self::Error>> + Send
    {
        let inner = Arc::clone(&self.inner);
        async move {
            poll_fn(|cx| {
                let mut state = inner.state.lock().unwrap();
                if let Some(id) = state.incoming_bidi.pop_front() {
                    state.peer_bidi_accepted += 1;
                    if state.maybe_grant_bidi_streams() {
                        state.wake_driver();
                    }
                    inner.active_handles.fetch_add(2, Ordering::Relaxed);
                    return Poll::Ready(Ok((
                        QmuxSendStream {
                            id,
                            inner: Arc::clone(&inner),
                        },
                        QmuxRecvStream {
                            id,
                            inner: Arc::clone(&inner),
                        },
                    )));
                }
                if let Some(error) = &state.closed_error {
                    return Poll::Ready(Err(error.clone()));
                }
                push_waker(&mut state.accept_bidi_wakers, cx.waker());
                Poll::Pending
            })
            .await
        }
    }

    fn accept_uni(&self) -> impl Future<Output = Result<Self::RecvStream, Self::Error>> + Send {
        let inner = Arc::clone(&self.inner);
        async move {
            poll_fn(|cx| {
                let mut state = inner.state.lock().unwrap();
                if let Some(id) = state.incoming_uni.pop_front() {
                    state.peer_uni_accepted += 1;
                    if state.maybe_grant_uni_streams() {
                        state.wake_driver();
                    }
                    inner.active_handles.fetch_add(1, Ordering::Relaxed);
                    return Poll::Ready(Ok(QmuxRecvStream {
                        id,
                        inner: Arc::clone(&inner),
                    }));
                }
                if let Some(error) = &state.closed_error {
                    return Poll::Ready(Err(error.clone()));
                }
                push_waker(&mut state.accept_uni_wakers, cx.waker());
                Poll::Pending
            })
            .await
        }
    }

    fn close(&self, code: u32, reason: &str) {
        let mut state = self.inner.state.lock().unwrap();
        if state.local_close.is_some() || state.peer_closed {
            return;
        }
        let reason = truncate_utf8(reason, REASON_MAX_BYTES).to_owned();
        state.local_close = Some((code, reason.clone()));
        if state.closed_error.is_none() {
            state.closed_error = Some(QmuxError::Session { code, reason });
        }
        state.wake_all();
    }

    fn closed(&self) -> impl Future<Output = Self::Error> + Send {
        let inner = Arc::clone(&self.inner);
        async move {
            poll_fn(|cx| {
                let mut state = inner.state.lock().unwrap();
                if let Some(error) = &state.closed_error {
                    return Poll::Ready(error.clone());
                }
                push_waker(&mut state.closed_wakers, cx.waker());
                Poll::Pending
            })
            .await
        }
    }
}

fn push_waker(wakers: &mut Vec<Waker>, waker: &Waker) {
    if !wakers.iter().any(|existing| existing.will_wake(waker)) {
        wakers.push(waker.clone());
    }
}

#[derive(Default)]
pub(crate) struct LinkPace {
    record_interval_ms: AtomicU64,
    keepalive_interval_ms: AtomicU64,
    keepalive_timeout_ms: AtomicU64,
}

impl LinkPace {
    pub(crate) fn set_record_interval(&self, interval: Duration) {
        self.record_interval_ms
            .store(interval.as_millis() as u64, Ordering::Release);
    }

    pub(crate) fn set_keepalive(&self, interval: Duration, timeout: Duration) {
        self.keepalive_timeout_ms
            .store(timeout.as_millis() as u64, Ordering::Release);
        self.keepalive_interval_ms
            .store(interval.as_millis() as u64, Ordering::Release);
    }

    fn record_interval(&self) -> Duration {
        Duration::from_millis(self.record_interval_ms.load(Ordering::Acquire))
    }

    fn keepalive(&self) -> Option<(Duration, Duration)> {
        let interval = self.keepalive_interval_ms.load(Ordering::Acquire);
        (interval > 0).then(|| {
            (
                Duration::from_millis(interval),
                Duration::from_millis(self.keepalive_timeout_ms.load(Ordering::Acquire)),
            )
        })
    }
}

struct QmuxInner {
    side: Side,
    active_handles: AtomicUsize,
    state: Mutex<State>,
    pace: Arc<LinkPace>,
}

impl QmuxInner {
    fn new(side: Side) -> Self {
        let mut state = State::new(side);
        state.control_out.push_back(encode_parameters());
        Self {
            side,
            active_handles: AtomicUsize::new(1),
            state: Mutex::new(state),
            pace: Arc::default(),
        }
    }

    fn local_bidi_tag(&self) -> u64 {
        match self.side {
            Side::Initiator => 0,
            Side::Responder => 1,
        }
    }

    fn local_uni_tag(&self) -> u64 {
        match self.side {
            Side::Initiator => 2,
            Side::Responder => 3,
        }
    }

    fn release_handle(&self) {
        if self.active_handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut state = self.state.lock().unwrap();
            state.wake_driver();
        }
    }
}

struct SendStreamState {
    priority: u8,
    send_offset: u64,
    send_max_data: u64,
    queue: VecDeque<Bytes>,
    queued_bytes: usize,
    fin_requested: bool,
    fin_sent: bool,
    send_reset: Option<u32>,
    send_stopped: Option<u32>,
    blocked_sent_at: Option<u64>,
    handle_dropped: bool,
    write_waker: Option<Waker>,
    closed_waker: Option<Waker>,
}

impl SendStreamState {
    fn new(send_max_data: u64) -> Self {
        Self {
            priority: 128,
            send_offset: 0,
            send_max_data,
            queue: VecDeque::new(),
            queued_bytes: 0,
            fin_requested: false,
            fin_sent: false,
            send_reset: None,
            send_stopped: None,
            blocked_sent_at: None,
            handle_dropped: false,
            write_waker: None,
            closed_waker: None,
        }
    }

    fn can_gc(&self) -> bool {
        self.handle_dropped && (self.fin_sent || self.send_reset.is_some())
    }
}

struct RecvStreamState {
    recv_offset: u64,
    consumed: u64,
    max_data: u64,
    queue: VecDeque<Bytes>,
    fin_received: bool,
    reset: Option<u32>,
    stopped: Option<u32>,
    handle_dropped: bool,
    read_waker: Option<Waker>,
    closed_waker: Option<Waker>,
}

impl RecvStreamState {
    fn new(max_data: u64) -> Self {
        Self {
            recv_offset: 0,
            consumed: 0,
            max_data,
            queue: VecDeque::new(),
            fin_received: false,
            reset: None,
            stopped: None,
            handle_dropped: false,
            read_waker: None,
            closed_waker: None,
        }
    }

    fn drain_buffered(&mut self) -> u64 {
        let total: usize = self.queue.iter().map(Bytes::len).sum();
        self.queue.clear();
        total as u64
    }

    fn can_gc(&self) -> bool {
        self.handle_dropped && (self.fin_received || self.reset.is_some())
    }
}

struct State {
    side: Side,
    peer_params_received: bool,
    peer_max_data: u64,
    peer_initial_bidi_local: u64,
    peer_initial_bidi_remote: u64,
    peer_initial_uni: u64,
    peer_max_streams_bidi: u64,
    peer_max_streams_uni: u64,

    conn_sent_data: u64,
    conn_recv_data: u64,
    conn_consumed: u64,
    conn_recv_max_data: u64,
    data_blocked_sent_at: Option<u64>,

    local_bidi_next: u64,
    local_uni_next: u64,
    streams_blocked_bidi_sent: Option<u64>,
    streams_blocked_uni_sent: Option<u64>,

    peer_bidi_opened: u64,
    peer_bidi_accepted: u64,
    local_max_streams_bidi: u64,
    peer_uni_opened: u64,
    peer_uni_accepted: u64,
    local_max_streams_uni: u64,

    send_streams: HashMap<u64, SendStreamState>,
    recv_streams: HashMap<u64, RecvStreamState>,
    incoming_bidi: VecDeque<u64>,
    incoming_uni: VecDeque<u64>,
    control_out: VecDeque<Bytes>,
    last_served_stream_id: [u64; 256],
    data_turn: usize,

    local_close: Option<(u32, String)>,
    peer_closed: bool,
    closed_error: Option<QmuxError>,
    driver_done: bool,

    driver_waker: Option<Waker>,
    open_bidi_wakers: Vec<Waker>,
    open_uni_wakers: Vec<Waker>,
    accept_bidi_wakers: Vec<Waker>,
    accept_uni_wakers: Vec<Waker>,
    closed_wakers: Vec<Waker>,
    driver_done_wakers: Vec<Waker>,
}

impl State {
    fn new(side: Side) -> Self {
        Self {
            side,
            peer_params_received: false,
            peer_max_data: 0,
            peer_initial_bidi_local: 0,
            peer_initial_bidi_remote: 0,
            peer_initial_uni: 0,
            peer_max_streams_bidi: 0,
            peer_max_streams_uni: 0,
            conn_sent_data: 0,
            conn_recv_data: 0,
            conn_consumed: 0,
            conn_recv_max_data: CONNECTION_WINDOW,
            data_blocked_sent_at: None,
            local_bidi_next: 0,
            local_uni_next: 0,
            streams_blocked_bidi_sent: None,
            streams_blocked_uni_sent: None,
            peer_bidi_opened: 0,
            peer_bidi_accepted: 0,
            local_max_streams_bidi: BIDI_WINDOW,
            peer_uni_opened: 0,
            peer_uni_accepted: 0,
            local_max_streams_uni: UNI_WINDOW,
            send_streams: HashMap::new(),
            recv_streams: HashMap::new(),
            incoming_bidi: VecDeque::new(),
            incoming_uni: VecDeque::new(),
            control_out: VecDeque::new(),
            last_served_stream_id: [u64::MAX; 256],
            data_turn: 0,
            local_close: None,
            peer_closed: false,
            closed_error: None,
            driver_done: false,
            driver_waker: None,
            open_bidi_wakers: Vec::new(),
            open_uni_wakers: Vec::new(),
            accept_bidi_wakers: Vec::new(),
            accept_uni_wakers: Vec::new(),
            closed_wakers: Vec::new(),
            driver_done_wakers: Vec::new(),
        }
    }

    fn peer_bit(&self) -> u64 {
        match self.side {
            Side::Initiator => 1,
            Side::Responder => 0,
        }
    }

    fn local_bit(&self) -> u64 {
        match self.side {
            Side::Initiator => 0,
            Side::Responder => 1,
        }
    }

    fn wake_driver(&mut self) {
        if let Some(waker) = self.driver_waker.take() {
            waker.wake();
        }
    }

    fn wake_all(&mut self) {
        self.wake_driver();
        for waker in self.open_bidi_wakers.drain(..) {
            waker.wake();
        }
        for waker in self.open_uni_wakers.drain(..) {
            waker.wake();
        }
        for waker in self.accept_bidi_wakers.drain(..) {
            waker.wake();
        }
        for waker in self.accept_uni_wakers.drain(..) {
            waker.wake();
        }
        for waker in self.closed_wakers.drain(..) {
            waker.wake();
        }
        for stream in self.send_streams.values_mut() {
            if let Some(waker) = stream.write_waker.take() {
                waker.wake();
            }
            if let Some(waker) = stream.closed_waker.take() {
                waker.wake();
            }
        }
        for stream in self.recv_streams.values_mut() {
            if let Some(waker) = stream.read_waker.take() {
                waker.wake();
            }
            if let Some(waker) = stream.closed_waker.take() {
                waker.wake();
            }
        }
    }

    fn fail(&mut self, error: QmuxError) {
        if self.closed_error.is_none() {
            self.closed_error = Some(error);
        }
        self.peer_closed = true;
        self.wake_all();
    }

    fn push_reset_stream(&mut self, id: u64, code: u64, final_size: u64) {
        let mut buf = BytesMut::with_capacity(25);
        put_varint(&mut buf, FRAME_RESET_STREAM);
        put_varint(&mut buf, id);
        put_varint(&mut buf, code);
        put_varint(&mut buf, final_size);
        self.control_out.push_back(buf.freeze());
    }

    fn push_stop_sending(&mut self, id: u64, code: u64) {
        if id == CONTROL_STREAM_ID {
            return;
        }
        let mut buf = BytesMut::with_capacity(17);
        put_varint(&mut buf, FRAME_STOP_SENDING);
        put_varint(&mut buf, id);
        put_varint(&mut buf, code);
        self.control_out.push_back(buf.freeze());
    }

    fn push_max_data(&mut self, limit: u64) {
        let mut buf = BytesMut::with_capacity(9);
        put_varint(&mut buf, FRAME_MAX_DATA);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_max_stream_data(&mut self, id: u64, limit: u64) {
        let mut buf = BytesMut::with_capacity(17);
        put_varint(&mut buf, FRAME_MAX_STREAM_DATA);
        put_varint(&mut buf, id);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_max_streams_bidi(&mut self, limit: u64) {
        let mut buf = BytesMut::with_capacity(9);
        put_varint(&mut buf, FRAME_MAX_STREAMS_BIDI);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_max_streams_uni(&mut self, limit: u64) {
        let mut buf = BytesMut::with_capacity(9);
        put_varint(&mut buf, FRAME_MAX_STREAMS_UNI);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_data_blocked(&mut self, limit: u64) {
        let mut buf = BytesMut::with_capacity(9);
        put_varint(&mut buf, FRAME_DATA_BLOCKED);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_stream_data_blocked(&mut self, id: u64, limit: u64) {
        let mut buf = BytesMut::with_capacity(17);
        put_varint(&mut buf, FRAME_STREAM_DATA_BLOCKED);
        put_varint(&mut buf, id);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_streams_blocked_bidi(&mut self, limit: u64) {
        let mut buf = BytesMut::with_capacity(9);
        put_varint(&mut buf, FRAME_STREAMS_BLOCKED_BIDI);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_streams_blocked_uni(&mut self, limit: u64) {
        let mut buf = BytesMut::with_capacity(9);
        put_varint(&mut buf, FRAME_STREAMS_BLOCKED_UNI);
        put_varint(&mut buf, limit);
        self.control_out.push_back(buf.freeze());
    }

    fn push_pong(&mut self, payload: u64) {
        let mut buf = BytesMut::with_capacity(16);
        put_varint(&mut buf, FRAME_PONG);
        put_varint(&mut buf, payload);
        self.control_out.push_back(buf.freeze());
    }

    fn maybe_grant_conn_data(&mut self) -> bool {
        if self.conn_recv_max_data.saturating_sub(self.conn_consumed) < CONNECTION_WINDOW / 2 {
            let next = self.conn_consumed + CONNECTION_WINDOW;
            if next > self.conn_recv_max_data {
                self.conn_recv_max_data = next;
                self.push_max_data(next);
                return true;
            }
        }
        false
    }

    fn maybe_grant_bidi_streams(&mut self) -> bool {
        if self
            .local_max_streams_bidi
            .saturating_sub(self.peer_bidi_accepted)
            < BIDI_WINDOW / 2
        {
            let next = self.peer_bidi_accepted + BIDI_WINDOW;
            if next > self.local_max_streams_bidi {
                self.local_max_streams_bidi = next;
                self.push_max_streams_bidi(next);
                return true;
            }
        }
        false
    }

    fn maybe_grant_uni_streams(&mut self) -> bool {
        if self
            .local_max_streams_uni
            .saturating_sub(self.peer_uni_accepted)
            < UNI_WINDOW / 2
        {
            let next = self.peer_uni_accepted + UNI_WINDOW;
            if next > self.local_max_streams_uni {
                self.local_max_streams_uni = next;
                self.push_max_streams_uni(next);
                return true;
            }
        }
        false
    }

    fn ensure_peer_bidi(&mut self, id: u64) -> Result<(), QmuxError> {
        let index = id / 4;
        if index >= self.local_max_streams_bidi {
            return Err(QmuxError::Protocol("peer exceeded MAX_STREAMS_BIDI".into()));
        }
        if index >= self.peer_bidi_opened {
            let peer_bidi_tag = self.peer_bit();
            let send_limit = self.peer_initial_bidi_local;
            for idx in self.peer_bidi_opened..=index {
                let sid = idx * 4 + peer_bidi_tag;
                self.send_streams
                    .insert(sid, SendStreamState::new(send_limit));
                self.recv_streams
                    .insert(sid, RecvStreamState::new(STREAM_WINDOW));
                self.incoming_bidi.push_back(sid);
            }
            self.peer_bidi_opened = index + 1;
            for waker in self.accept_bidi_wakers.drain(..) {
                waker.wake();
            }
        }
        Ok(())
    }

    fn ensure_peer_uni(&mut self, id: u64) -> Result<(), QmuxError> {
        let index = id / 4;
        if index >= self.local_max_streams_uni {
            return Err(QmuxError::Protocol("peer exceeded MAX_STREAMS_UNI".into()));
        }
        if index >= self.peer_uni_opened {
            let peer_uni_tag = self.peer_bit() | 2;
            for idx in self.peer_uni_opened..=index {
                let sid = idx * 4 + peer_uni_tag;
                self.recv_streams
                    .insert(sid, RecvStreamState::new(STREAM_WINDOW));
                self.incoming_uni.push_back(sid);
            }
            self.peer_uni_opened = index + 1;
            for waker in self.accept_uni_wakers.drain(..) {
                waker.wake();
            }
        }
        Ok(())
    }

    fn ensure_receivable_stream(&mut self, id: u64) -> Result<(), QmuxError> {
        let is_uni = (id & 2) != 0;
        let is_peer_initiated = (id & 1) == self.peer_bit();
        if is_peer_initiated {
            if is_uni {
                self.ensure_peer_uni(id)
            } else {
                self.ensure_peer_bidi(id)
            }
        } else if is_uni {
            Err(QmuxError::Protocol(
                "peer sent on local unidirectional stream".into(),
            ))
        } else {
            let index = id / 4;
            if index >= self.local_bidi_next {
                return Err(QmuxError::Protocol(
                    "peer sent on unopened local bidirectional stream".into(),
                ));
            }
            Ok(())
        }
    }

    fn handle_record(&mut self, record: Bytes) -> Result<(), QmuxError> {
        if record.is_empty() {
            return Err(QmuxError::Protocol("empty QMux record".into()));
        }
        let mut cursor = Cursor::new(record);
        while cursor.remaining() > 0 && !self.peer_closed {
            let frame_type = cursor.varint()?;
            if frame_type == FRAME_PADDING {
                continue;
            }
            if frame_type == FRAME_PARAMETERS {
                self.handle_parameters(&mut cursor)?;
                continue;
            }
            if !self.peer_params_received {
                return Err(QmuxError::Protocol(
                    "QMux frame received before PARAMETERS".into(),
                ));
            }
            match frame_type {
                FRAME_STREAM_FIRST..=FRAME_STREAM_LAST => {
                    self.handle_stream_frame(frame_type as u8, &mut cursor)?;
                }
                FRAME_RESET_STREAM => self.handle_reset_stream(&mut cursor)?,
                FRAME_STOP_SENDING => self.handle_stop_sending(&mut cursor)?,
                FRAME_MAX_DATA => {
                    let limit = cursor.varint()?;
                    if limit > self.peer_max_data {
                        self.peer_max_data = limit;
                        self.data_blocked_sent_at = None;
                        self.wake_driver();
                    }
                }
                FRAME_MAX_STREAM_DATA => self.handle_max_stream_data(&mut cursor)?,
                FRAME_MAX_STREAMS_BIDI => {
                    let limit = cursor.varint()?;
                    if limit > self.peer_max_streams_bidi {
                        self.peer_max_streams_bidi = limit;
                        self.streams_blocked_bidi_sent = None;
                        for waker in self.open_bidi_wakers.drain(..) {
                            waker.wake();
                        }
                    }
                }
                FRAME_MAX_STREAMS_UNI => {
                    let limit = cursor.varint()?;
                    if limit > self.peer_max_streams_uni {
                        self.peer_max_streams_uni = limit;
                        self.streams_blocked_uni_sent = None;
                        for waker in self.open_uni_wakers.drain(..) {
                            waker.wake();
                        }
                    }
                }
                FRAME_DATA_BLOCKED => {
                    let _ = cursor.varint()?;
                    let next = self.conn_consumed + CONNECTION_WINDOW;
                    if next > self.conn_recv_max_data {
                        self.conn_recv_max_data = next;
                        self.push_max_data(next);
                        self.wake_driver();
                    }
                }
                FRAME_STREAM_DATA_BLOCKED => {
                    let id = cursor.varint()?;
                    let _ = cursor.varint()?;
                    if let Some(stream) = self.recv_streams.get_mut(&id)
                        && !stream.fin_received
                        && stream.reset.is_none()
                        && stream.stopped.is_none()
                    {
                        let next = stream.consumed + STREAM_WINDOW;
                        if next > stream.max_data {
                            stream.max_data = next;
                            self.push_max_stream_data(id, next);
                            self.wake_driver();
                        }
                    }
                }
                FRAME_STREAMS_BLOCKED_BIDI => {
                    let _ = cursor.varint()?;
                    let next = self.peer_bidi_accepted + BIDI_WINDOW;
                    if next > self.local_max_streams_bidi {
                        self.local_max_streams_bidi = next;
                        self.push_max_streams_bidi(next);
                        self.wake_driver();
                    }
                }
                FRAME_STREAMS_BLOCKED_UNI => {
                    let _ = cursor.varint()?;
                    let next = self.peer_uni_accepted + UNI_WINDOW;
                    if next > self.local_max_streams_uni {
                        self.local_max_streams_uni = next;
                        self.push_max_streams_uni(next);
                        self.wake_driver();
                    }
                }
                FRAME_CONNECTION_CLOSE_TRANSPORT => {
                    let code = cursor.varint()?;
                    let _frame_type = cursor.varint()?;
                    let reason_bytes = cursor.sized()?;
                    let reason = String::from_utf8_lossy(&reason_bytes).into_owned();
                    self.fail(QmuxError::TransportClose { code, reason });
                    return Ok(());
                }
                FRAME_CONNECTION_CLOSE_APP => {
                    let code = cursor.varint()?;
                    let reason_bytes = cursor.sized()?;
                    let reason = String::from_utf8_lossy(&reason_bytes).into_owned();
                    let error = match u32::try_from(code) {
                        Ok(code) => QmuxError::Session { code, reason },
                        Err(_) => QmuxError::TransportClose { code, reason },
                    };
                    self.fail(error);
                    return Ok(());
                }
                FRAME_PING => {
                    let payload = cursor.varint()?;
                    self.push_pong(payload);
                    self.wake_driver();
                }
                FRAME_PONG => {
                    let _ = cursor.varint()?;
                }
                other => {
                    return Err(QmuxError::Protocol(format!(
                        "unsupported QMux frame type 0x{other:x}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn handle_parameters(&mut self, cursor: &mut Cursor) -> Result<(), QmuxError> {
        if self.peer_params_received {
            return Err(QmuxError::Protocol("duplicate PARAMETERS frame".into()));
        }
        let mut params = Cursor::new(cursor.sized()?);
        let mut seen = HashSet::new();
        while params.remaining() > 0 {
            let key = params.varint()?;
            let mut value = Cursor::new(params.sized()?);
            if !seen.insert(key) {
                return Err(QmuxError::Protocol("duplicate transport parameter".into()));
            }
            if matches!(key, 0x00 | 0x02 | 0x03 | 0x0a..=0x10) {
                return Err(QmuxError::Protocol(format!(
                    "disallowed QMux transport parameter 0x{key:x}"
                )));
            }
            if !(PARAM_INITIAL_MAX_DATA..=PARAM_INITIAL_MAX_STREAMS_UNI).contains(&key) {
                continue;
            }
            let limit = value.varint()?;
            if value.remaining() != 0 {
                return Err(QmuxError::Protocol(
                    "trailing bytes in transport parameter".into(),
                ));
            }
            match key {
                PARAM_INITIAL_MAX_DATA => self.peer_max_data = limit,
                PARAM_INITIAL_MAX_STREAM_DATA_BIDI_LOCAL => self.peer_initial_bidi_local = limit,
                PARAM_INITIAL_MAX_STREAM_DATA_BIDI_REMOTE => self.peer_initial_bidi_remote = limit,
                PARAM_INITIAL_MAX_STREAM_DATA_UNI => self.peer_initial_uni = limit,
                PARAM_INITIAL_MAX_STREAMS_BIDI => self.peer_max_streams_bidi = limit,
                PARAM_INITIAL_MAX_STREAMS_UNI => self.peer_max_streams_uni = limit,
                _ => {}
            }
        }
        self.peer_params_received = true;
        for waker in self.open_bidi_wakers.drain(..) {
            waker.wake();
        }
        for waker in self.open_uni_wakers.drain(..) {
            waker.wake();
        }
        self.wake_driver();
        Ok(())
    }

    fn handle_stream_frame(
        &mut self,
        frame_type: u8,
        cursor: &mut Cursor,
    ) -> Result<(), QmuxError> {
        let id = cursor.varint()?;
        let offset = if (frame_type & STREAM_FLAG_OFF) != 0 {
            cursor.varint()?
        } else {
            0
        };
        let payload = if (frame_type & STREAM_FLAG_LEN) != 0 {
            let len = cursor.varint()?;
            cursor.take(len)?
        } else {
            cursor.take_remaining()
        };
        let fin = (frame_type & STREAM_FLAG_FIN) != 0;

        self.ensure_receivable_stream(id)?;

        let payload_len = payload.len() as u64;
        self.conn_recv_data = self
            .conn_recv_data
            .checked_add(payload_len)
            .ok_or_else(|| QmuxError::Protocol("connection receive offset overflow".into()))?;
        if self.conn_recv_data > self.conn_recv_max_data {
            return Err(QmuxError::Protocol(
                "peer exceeded connection MAX_DATA".into(),
            ));
        }

        let Some(stream) = self.recv_streams.get_mut(&id) else {
            self.conn_consumed += payload_len;
            self.maybe_grant_conn_data();
            return Ok(());
        };

        if stream.fin_received || stream.reset.is_some() {
            return Err(QmuxError::Protocol(
                "STREAM frame received after stream ended".into(),
            ));
        }
        if offset != stream.recv_offset {
            return Err(QmuxError::Protocol(format!(
                "out-of-order STREAM offset on stream {id}: expected {}, got {offset}",
                stream.recv_offset
            )));
        }
        stream.recv_offset = stream
            .recv_offset
            .checked_add(payload_len)
            .ok_or_else(|| QmuxError::Protocol("stream receive offset overflow".into()))?;
        if stream.recv_offset > stream.max_data {
            return Err(QmuxError::Protocol(format!(
                "peer exceeded MAX_STREAM_DATA on stream {id}"
            )));
        }

        let discarded = stream.stopped.is_some();
        if !discarded && !payload.is_empty() {
            stream.queue.push_back(payload);
        }
        if fin {
            stream.fin_received = true;
            if let Some(waker) = stream.closed_waker.take() {
                waker.wake();
            }
        }
        if let Some(waker) = stream.read_waker.take() {
            waker.wake();
        }
        let remove = stream.can_gc();
        if remove {
            self.recv_streams.remove(&id);
        }
        if discarded && payload_len > 0 {
            self.conn_consumed += payload_len;
            if self.maybe_grant_conn_data() {
                self.wake_driver();
            }
        }
        Ok(())
    }

    fn handle_reset_stream(&mut self, cursor: &mut Cursor) -> Result<(), QmuxError> {
        let id = cursor.varint()?;
        let code_raw = cursor.varint()?;
        let final_size = cursor.varint()?;

        self.ensure_receivable_stream(id)?;

        let code = u32::try_from(code_raw).unwrap_or(u32::MAX);
        let Some(stream) = self.recv_streams.get_mut(&id) else {
            return Ok(());
        };
        if stream.fin_received && final_size != stream.recv_offset {
            return Err(QmuxError::Protocol(
                "RESET_STREAM final size disagrees with FIN".into(),
            ));
        }
        if stream.reset.is_some() {
            if final_size != stream.recv_offset {
                return Err(QmuxError::Protocol(
                    "conflicting RESET_STREAM final size".into(),
                ));
            }
            return Ok(());
        }
        if final_size < stream.recv_offset || final_size > stream.max_data {
            return Err(QmuxError::Protocol(
                "invalid RESET_STREAM final size".into(),
            ));
        }
        let skipped = final_size - stream.recv_offset;
        self.conn_recv_data = self
            .conn_recv_data
            .checked_add(skipped)
            .ok_or_else(|| QmuxError::Protocol("connection receive offset overflow".into()))?;
        if self.conn_recv_data > self.conn_recv_max_data {
            return Err(QmuxError::Protocol(
                "RESET_STREAM exceeded connection MAX_DATA".into(),
            ));
        }
        let drained = stream.drain_buffered();
        stream.recv_offset = final_size;
        stream.reset = Some(code);
        if let Some(waker) = stream.read_waker.take() {
            waker.wake();
        }
        if let Some(waker) = stream.closed_waker.take() {
            waker.wake();
        }
        let remove = stream.can_gc();
        if remove {
            self.recv_streams.remove(&id);
        }
        self.conn_consumed += skipped + drained;
        if self.maybe_grant_conn_data() {
            self.wake_driver();
        }
        Ok(())
    }

    fn handle_stop_sending(&mut self, cursor: &mut Cursor) -> Result<(), QmuxError> {
        let id = cursor.varint()?;
        let code_raw = cursor.varint()?;
        let is_uni = (id & 2) != 0;
        let is_local_initiated = (id & 1) == self.local_bit();
        if is_uni && !is_local_initiated {
            return Err(QmuxError::Protocol(
                "STOP_SENDING received for peer unidirectional stream".into(),
            ));
        }
        if !is_uni && !is_local_initiated {
            self.ensure_peer_bidi(id)?;
        }
        let code = u32::try_from(code_raw).unwrap_or(u32::MAX);
        let Some(stream) = self.send_streams.get_mut(&id) else {
            return Ok(());
        };
        if stream.fin_sent || stream.send_reset.is_some() {
            return Ok(());
        }
        let final_size = stream.send_offset;
        stream.queue.clear();
        stream.queued_bytes = 0;
        stream.send_stopped = Some(code);
        stream.send_reset = Some(code);
        if let Some(waker) = stream.write_waker.take() {
            waker.wake();
        }
        if let Some(waker) = stream.closed_waker.take() {
            waker.wake();
        }
        let remove = stream.can_gc();
        if remove {
            self.send_streams.remove(&id);
        }
        self.push_reset_stream(id, code_raw, final_size);
        self.wake_driver();
        Ok(())
    }

    fn handle_max_stream_data(&mut self, cursor: &mut Cursor) -> Result<(), QmuxError> {
        let id = cursor.varint()?;
        let limit = cursor.varint()?;
        let is_uni = (id & 2) != 0;
        let is_peer_initiated = (id & 1) == self.peer_bit();
        if is_uni && is_peer_initiated {
            return Err(QmuxError::Protocol(
                "MAX_STREAM_DATA received for peer unidirectional stream".into(),
            ));
        }
        if !is_uni && is_peer_initiated {
            self.ensure_peer_bidi(id)?;
        }
        if let Some(stream) = self.send_streams.get_mut(&id)
            && limit > stream.send_max_data
        {
            stream.send_max_data = limit;
            stream.blocked_sent_at = None;
            self.wake_driver();
        }
        Ok(())
    }

    fn emit_blocked_signals(&mut self) {
        if !self.peer_params_received {
            return;
        }
        let mut conn_blocked = false;
        let mut stream_blocked = Vec::new();
        for (&id, stream) in &mut self.send_streams {
            if stream.send_reset.is_some() || stream.fin_sent || stream.queue.is_empty() {
                continue;
            }
            if self.conn_sent_data >= self.peer_max_data {
                conn_blocked = true;
            }
            if stream.send_offset >= stream.send_max_data
                && stream.blocked_sent_at != Some(stream.send_max_data)
            {
                stream.blocked_sent_at = Some(stream.send_max_data);
                stream_blocked.push((id, stream.send_max_data));
            }
        }
        if conn_blocked && self.data_blocked_sent_at != Some(self.peer_max_data) {
            let limit = self.peer_max_data;
            self.data_blocked_sent_at = Some(limit);
            self.push_data_blocked(limit);
        }
        for (id, limit) in stream_blocked {
            self.push_stream_data_blocked(id, limit);
        }
    }

    fn build_next_record(&mut self) -> Option<Bytes> {
        self.emit_blocked_signals();
        let mut record = BytesMut::new();

        while let Some(front) = self.control_out.front() {
            if !record.is_empty() && record.len() + front.len() > MAX_RECORD_BYTES {
                break;
            }
            let frame = self.control_out.pop_front().unwrap();
            record.extend_from_slice(&frame);
        }

        if self.peer_params_received {
            loop {
                let remaining_space = MAX_RECORD_BYTES.saturating_sub(record.len());
                let Some(id) = self.pick_next_send_stream(remaining_space) else {
                    break;
                };
                let conn_room = self.peer_max_data.saturating_sub(self.conn_sent_data) as usize;
                let mut remove = false;
                if let Some(stream) = self.send_streams.get_mut(&id) {
                    self.last_served_stream_id[usize::from(stream.priority)] = id;
                    if stream.priority != u8::MAX {
                        self.data_turn = (self.data_turn + 1) % DATA_TURNS.len();
                    }
                    if stream.queue.is_empty() && stream.fin_requested && !stream.fin_sent {
                        record.put_u8(
                            FRAME_STREAM_FIRST as u8
                                | STREAM_FLAG_OFF
                                | STREAM_FLAG_LEN
                                | STREAM_FLAG_FIN,
                        );
                        put_varint(&mut record, id);
                        put_varint(&mut record, stream.send_offset);
                        put_varint(&mut record, 0);
                        stream.fin_sent = true;
                        if let Some(waker) = stream.closed_waker.take() {
                            waker.wake();
                        }
                        remove = stream.can_gc();
                    } else if !stream.queue.is_empty() {
                        let stream_room =
                            stream.send_max_data.saturating_sub(stream.send_offset) as usize;
                        let header_budget = 1 + varint_len(id) + varint_len(stream.send_offset) + 2;
                        let record_room = remaining_space.saturating_sub(header_budget);
                        let count = conn_room
                            .min(stream_room)
                            .min(record_room)
                            .min(stream.queued_bytes);
                        if count == 0 {
                            break;
                        }
                        let fin = stream.fin_requested && count == stream.queued_bytes;
                        let flags = STREAM_FLAG_OFF
                            | STREAM_FLAG_LEN
                            | if fin { STREAM_FLAG_FIN } else { 0 };
                        record.put_u8(FRAME_STREAM_FIRST as u8 | flags);
                        put_varint(&mut record, id);
                        put_varint(&mut record, stream.send_offset);
                        put_varint(&mut record, count as u64);
                        let mut left = count;
                        while left > 0 {
                            let front = stream.queue.front_mut().unwrap();
                            if front.len() <= left {
                                left -= front.len();
                                let chunk = stream.queue.pop_front().unwrap();
                                record.extend_from_slice(&chunk);
                            } else {
                                let chunk = front.split_to(left);
                                record.extend_from_slice(&chunk);
                                left = 0;
                            }
                        }
                        stream.send_offset += count as u64;
                        stream.queued_bytes -= count;
                        self.conn_sent_data += count as u64;
                        if fin {
                            stream.fin_sent = true;
                            if let Some(waker) = stream.closed_waker.take() {
                                waker.wake();
                            }
                        }
                        if let Some(waker) = stream.write_waker.take() {
                            waker.wake();
                        }
                        remove = stream.can_gc();
                    }
                }
                if remove {
                    self.send_streams.remove(&id);
                }
                if MAX_RECORD_BYTES.saturating_sub(record.len()) < 32 {
                    break;
                }
            }
        }

        if record.is_empty() {
            None
        } else {
            Some(record.freeze())
        }
    }

    fn pick_next_send_stream(&self, remaining_space: usize) -> Option<u64> {
        let conn_room = self.peer_max_data.saturating_sub(self.conn_sent_data);
        let preferred = u8::MAX - DATA_TURNS[self.data_turn];
        let mut best = None;
        for (&id, stream) in &self.send_streams {
            if stream.send_reset.is_some() || stream.fin_sent {
                continue;
            }
            let sendable = if stream.queue.is_empty() {
                if !stream.fin_requested {
                    false
                } else {
                    let needed = 1 + varint_len(id) + varint_len(stream.send_offset) + 1;
                    remaining_space >= needed
                }
            } else {
                let stream_room = stream.send_max_data.saturating_sub(stream.send_offset);
                let header_budget = 1 + varint_len(id) + varint_len(stream.send_offset) + 2;
                conn_room > 0 && stream_room > 0 && remaining_space > header_budget
            };
            if !sendable {
                continue;
            }
            let last = self.last_served_stream_id[usize::from(stream.priority)];
            let candidate = (
                stream.priority == u8::MAX,
                stream.priority == preferred,
                stream.priority,
                id > last,
                std::cmp::Reverse(id),
            );
            best = best.max(Some(candidate));
        }
        best.map(|(.., std::cmp::Reverse(id))| id)
    }

    fn holds_full_record(&self) -> bool {
        let control: usize = self.control_out.iter().map(Bytes::len).sum();
        let room = self.peer_max_data.saturating_sub(self.conn_sent_data) as usize;
        let streams: usize = self
            .send_streams
            .values()
            .filter(|stream| stream.send_reset.is_none())
            .map(|stream| {
                let window = stream.send_max_data.saturating_sub(stream.send_offset) as usize;
                stream.queued_bytes.min(window)
            })
            .sum();
        control + streams.min(room) >= MAX_RECORD_BYTES / 2
    }

    fn has_outgoing_work(&self) -> bool {
        if !self.control_out.is_empty() {
            return true;
        }
        if !self.peer_params_received {
            return false;
        }
        self.pick_next_send_stream(MAX_RECORD_BYTES).is_some()
    }
}

enum DriverExit {
    LocalClose { code: u32, reason: String },
    PeerClosed,
    HandlesDropped,
    TransportError,
}

async fn run_driver<W, E>(mut ws: Pin<Box<W>>, inner: Arc<QmuxInner>)
where
    W: Stream<Item = Result<Message, E>> + Sink<Message, Error = E> + 'static,
    E: fmt::Display + 'static,
{
    let mut pending_send: Option<Bytes> = None;
    let mut needs_flush = false;
    let mut last_record: Option<Instant> = None;
    let mut last_ping = Instant::now();
    let mut unanswered_ping: Option<Instant> = None;
    let mut timer: Option<Timer> = None;

    let exit = poll_fn(|cx: &mut Context<'_>| {
        let mut incoming_count = 0usize;
        while incoming_count < POLL_BATCH_LIMIT {
            match ws.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(message))) => {
                    incoming_count += 1;
                    unanswered_ping = None;
                    match message {
                        Message::Binary(bytes) => {
                            let mut state = inner.state.lock().unwrap();
                            if let Err(error) = state.handle_record(bytes) {
                                state.fail(error);
                                return Poll::Ready(DriverExit::TransportError);
                            }
                            if state.peer_closed {
                                return Poll::Ready(DriverExit::PeerClosed);
                            }
                        }
                        Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                        Message::Close(frame) => {
                            let mut state = inner.state.lock().unwrap();
                            let failure = match frame.map(|frame| u16::from(frame.code)) {
                                Some(code @ (4401 | 4403 | 4409)) => QmuxError::Session {
                                    code: u32::from(code) + 64,
                                    reason: String::new(),
                                },
                                _ => QmuxError::Closed,
                            };
                            state.fail(failure);
                            return Poll::Ready(DriverExit::PeerClosed);
                        }
                        Message::Text(_) => {
                            let mut state = inner.state.lock().unwrap();
                            state.fail(QmuxError::Protocol(
                                "unexpected text WebSocket message".into(),
                            ));
                            return Poll::Ready(DriverExit::TransportError);
                        }
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    let mut state = inner.state.lock().unwrap();
                    state.fail(QmuxError::WebSocket(error.to_string()));
                    return Poll::Ready(DriverExit::TransportError);
                }
                Poll::Ready(None) => {
                    let mut state = inner.state.lock().unwrap();
                    state.fail(QmuxError::Closed);
                    return Poll::Ready(DriverExit::PeerClosed);
                }
                Poll::Pending => break,
            }
        }

        {
            let state = inner.state.lock().unwrap();
            if let Some((code, reason)) = &state.local_close {
                return Poll::Ready(DriverExit::LocalClose {
                    code: *code,
                    reason: reason.clone(),
                });
            }
            if state.peer_closed {
                return Poll::Ready(DriverExit::PeerClosed);
            }
            if inner.active_handles.load(Ordering::Acquire) == 0 {
                return Poll::Ready(DriverExit::HandlesDropped);
            }
        }

        let now = Instant::now();
        let spacing = inner.pace.record_interval();
        let mut due: Option<Instant> = None;
        if let Some((interval, timeout)) = inner.pace.keepalive() {
            if unanswered_ping.is_some_and(|sent| now >= sent + timeout) {
                inner.state.lock().unwrap().fail(QmuxError::Closed);
                return Poll::Ready(DriverExit::TransportError);
            }
            if unanswered_ping.is_none() && now >= last_ping + interval {
                match ws.as_mut().poll_ready(cx) {
                    Poll::Ready(Ok(())) => {
                        if let Err(error) = ws.as_mut().start_send(Message::Ping(Bytes::new())) {
                            let mut state = inner.state.lock().unwrap();
                            state.fail(QmuxError::WebSocket(error.to_string()));
                            return Poll::Ready(DriverExit::TransportError);
                        }
                        last_ping = now;
                        unanswered_ping = Some(now);
                        needs_flush = true;
                    }
                    Poll::Ready(Err(error)) => {
                        let mut state = inner.state.lock().unwrap();
                        state.fail(QmuxError::WebSocket(error.to_string()));
                        return Poll::Ready(DriverExit::TransportError);
                    }
                    Poll::Pending => {}
                }
            }
            due = Some(unanswered_ping.map_or(last_ping + interval, |sent| sent + timeout))
                .filter(|at| *at > now);
        }

        let mut sent_count = 0usize;
        while sent_count < POLL_BATCH_LIMIT {
            if pending_send.is_none() {
                let mut state = inner.state.lock().unwrap();
                let held_until = last_record
                    .filter(|_| !spacing.is_zero())
                    .map(|sent| sent + spacing)
                    .filter(|at| *at > Instant::now());
                if let Some(at) = held_until
                    && !state.holds_full_record()
                {
                    state.driver_waker = Some(cx.waker().clone());
                    if state.has_outgoing_work() {
                        due = Some(due.map_or(at, |other| other.min(at)));
                    }
                    break;
                }
                pending_send = state.build_next_record();
                if pending_send.is_none() {
                    state.driver_waker = Some(cx.waker().clone());
                    break;
                }
            }
            match ws.as_mut().poll_ready(cx) {
                Poll::Ready(Ok(())) => {
                    let record = pending_send.take().unwrap();
                    if let Err(error) = ws.as_mut().start_send(Message::Binary(record)) {
                        let mut state = inner.state.lock().unwrap();
                        state.fail(QmuxError::WebSocket(error.to_string()));
                        return Poll::Ready(DriverExit::TransportError);
                    }
                    last_record = (!spacing.is_zero()).then(Instant::now);
                    needs_flush = true;
                    sent_count += 1;
                }
                Poll::Ready(Err(error)) => {
                    let mut state = inner.state.lock().unwrap();
                    state.fail(QmuxError::WebSocket(error.to_string()));
                    return Poll::Ready(DriverExit::TransportError);
                }
                Poll::Pending => break,
            }
        }

        if needs_flush {
            match ws.as_mut().poll_flush(cx) {
                Poll::Ready(Ok(())) => {
                    needs_flush = false;
                }
                Poll::Ready(Err(error)) => {
                    let mut state = inner.state.lock().unwrap();
                    state.fail(QmuxError::WebSocket(error.to_string()));
                    return Poll::Ready(DriverExit::TransportError);
                }
                Poll::Pending => {}
            }
        }

        let more_work = {
            let mut state = inner.state.lock().unwrap();
            if let Some((code, reason)) = &state.local_close {
                return Poll::Ready(DriverExit::LocalClose {
                    code: *code,
                    reason: reason.clone(),
                });
            }
            if state.peer_closed {
                return Poll::Ready(DriverExit::PeerClosed);
            }
            if inner.active_handles.load(Ordering::Acquire) == 0 {
                return Poll::Ready(DriverExit::HandlesDropped);
            }
            state.driver_waker = Some(cx.waker().clone());
            incoming_count == POLL_BATCH_LIMIT
                || (sent_count == POLL_BATCH_LIMIT && state.has_outgoing_work())
        };

        match due {
            None => timer = None,
            Some(at) => {
                if timer.as_ref().is_none_or(|(armed, _)| *armed != at) {
                    let wait = at.saturating_duration_since(Instant::now());
                    timer = Some((at, Box::pin(compio::time::sleep(wait))));
                }
                if timer
                    .as_mut()
                    .is_some_and(|(_, sleep)| sleep.as_mut().poll(cx).is_ready())
                {
                    timer = None;
                    cx.waker().wake_by_ref();
                }
            }
        }

        if more_work {
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    })
    .await;

    match exit {
        DriverExit::LocalClose { code, reason } => {
            if let Some(record) = pending_send.take() {
                let _ = ws.send(Message::Binary(record)).await;
            }
            for _ in 0..POLL_BATCH_LIMIT {
                let next = inner.state.lock().unwrap().build_next_record();
                let Some(record) = next else { break };
                if ws.send(Message::Binary(record)).await.is_err() {
                    break;
                }
            }
            let close_frame = encode_connection_close_app(u64::from(code), &reason);
            let _ = ws.send(Message::Binary(close_frame)).await;
            let _ = ws.flush().await;

            let mut sleep = std::pin::pin!(compio::time::sleep(LINGER));
            loop {
                match select(ws.next(), sleep.as_mut()).await {
                    Either::Left((Some(Ok(Message::Binary(bytes))), _)) => {
                        let mut state = inner.state.lock().unwrap();
                        let _ = state.handle_record(bytes);
                        if state.peer_closed {
                            break;
                        }
                    }
                    Either::Left((
                        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))),
                        _,
                    )) => {}
                    Either::Left(_) | Either::Right(_) => break,
                }
            }

            let ws_close = code
                .checked_sub(64)
                .and_then(|value| u16::try_from(value).ok())
                .map(CloseCode::from)
                .filter(|ws_code| ws_code.is_allowed())
                .map(|ws_code| CloseFrame {
                    code: ws_code,
                    reason: truncate_utf8(&reason, WS_CLOSE_REASON_MAX_BYTES).into(),
                });
            let _ = ws.send(Message::Close(ws_close)).await;
            let _ = ws.close().await;
        }
        DriverExit::PeerClosed | DriverExit::HandlesDropped => {
            let _ = ws.close().await;
        }
        DriverExit::TransportError => {
            let _ = ws.close().await;
        }
    }

    let mut state = inner.state.lock().unwrap();
    state.driver_done = true;
    for waker in state.driver_done_wakers.drain(..) {
        waker.wake();
    }
}

fn handle_cyper_message<E: fmt::Display>(
    inner: &QmuxInner,
    message: Option<Result<cyper_axum::ws::Message, E>>,
) -> Option<DriverExit> {
    match message {
        Some(Ok(cyper_axum::ws::Message::Binary(bytes))) => {
            let mut state = inner.state.lock().unwrap();
            if let Err(error) = state.handle_record(bytes) {
                state.fail(error);
                return Some(DriverExit::TransportError);
            }
            if state.peer_closed {
                return Some(DriverExit::PeerClosed);
            }
            None
        }
        Some(Ok(
            cyper_axum::ws::Message::Ping(_)
            | cyper_axum::ws::Message::Pong(_)
            | cyper_axum::ws::Message::Frame(_),
        )) => None,
        Some(Ok(cyper_axum::ws::Message::Close(_))) => {
            let mut state = inner.state.lock().unwrap();
            state.fail(QmuxError::Closed);
            Some(DriverExit::PeerClosed)
        }
        Some(Ok(cyper_axum::ws::Message::Text(_))) => {
            let mut state = inner.state.lock().unwrap();
            state.fail(QmuxError::Protocol(
                "unexpected text WebSocket message".into(),
            ));
            Some(DriverExit::TransportError)
        }
        Some(Err(error)) => {
            let mut state = inner.state.lock().unwrap();
            state.fail(QmuxError::WebSocket(error.to_string()));
            Some(DriverExit::TransportError)
        }
        None => {
            let mut state = inner.state.lock().unwrap();
            state.fail(QmuxError::Closed);
            Some(DriverExit::PeerClosed)
        }
    }
}

async fn wait_driver_activity(inner: &QmuxInner) {
    poll_fn(|cx| {
        let mut state = inner.state.lock().unwrap();
        if state.local_close.is_some()
            || state.peer_closed
            || inner.active_handles.load(Ordering::Acquire) == 0
            || state.has_outgoing_work()
        {
            return Poll::Ready(());
        }
        state.driver_waker = Some(cx.waker().clone());
        Poll::Pending
    })
    .await;
}

async fn run_cyper_driver(mut ws: cyper_axum::ws::WebSocket, inner: Arc<QmuxInner>) {
    let exit = loop {
        let mut incoming_count = 0usize;
        let mut exit_reason = None;
        while incoming_count < POLL_BATCH_LIMIT {
            let has_work = {
                let state = inner.state.lock().unwrap();
                state.local_close.is_some()
                    || state.peer_closed
                    || inner.active_handles.load(Ordering::Acquire) == 0
                    || state.has_outgoing_work()
            };
            if !has_work {
                break;
            }
            let recv = ws.recv().fuse();
            let ready = std::future::ready(()).fuse();
            pin_mut!(recv, ready);
            let stop_draining = select_biased! {
                msg = recv => {
                    incoming_count += 1;
                    if let Some(reason) = handle_cyper_message(&inner, msg) {
                        exit_reason = Some(reason);
                        true
                    } else {
                        false
                    }
                }
                () = ready => true,
            };
            if stop_draining {
                break;
            }
        }
        if let Some(reason) = exit_reason {
            break reason;
        }

        let next_record = {
            let mut state = inner.state.lock().unwrap();
            if let Some((code, reason)) = &state.local_close {
                break DriverExit::LocalClose {
                    code: *code,
                    reason: reason.clone(),
                };
            }
            if state.peer_closed {
                break DriverExit::PeerClosed;
            }
            if inner.active_handles.load(Ordering::Acquire) == 0 {
                break DriverExit::HandlesDropped;
            }
            state.build_next_record()
        };

        if let Some(record) = next_record {
            if let Err(error) = ws.send(cyper_axum::ws::Message::Binary(record)).await {
                let mut state = inner.state.lock().unwrap();
                state.fail(QmuxError::WebSocket(error.to_string()));
                break DriverExit::TransportError;
            }
            continue;
        }

        let recv = ws.recv().fuse();
        let wake = wait_driver_activity(&inner).fuse();
        pin_mut!(recv, wake);
        select_biased! {
            msg = recv => {
                if let Some(reason) = handle_cyper_message(&inner, msg) {
                    break reason;
                }
            }
            () = wake => {}
        }
    };

    match exit {
        DriverExit::LocalClose { code, reason } => {
            let close_frame = encode_connection_close_app(u64::from(code), &reason);
            let _ = ws.send(cyper_axum::ws::Message::Binary(close_frame)).await;

            let sleep = compio::time::sleep(LINGER).fuse();
            pin_mut!(sleep);
            loop {
                let recv = ws.recv().fuse();
                pin_mut!(recv);
                let keep_going = select_biased! {
                    msg = recv => match msg {
                        Some(Ok(cyper_axum::ws::Message::Binary(bytes))) => {
                            let mut state = inner.state.lock().unwrap();
                            let _ = state.handle_record(bytes);
                            !state.peer_closed
                        }
                        Some(Ok(
                            cyper_axum::ws::Message::Ping(_)
                            | cyper_axum::ws::Message::Pong(_)
                            | cyper_axum::ws::Message::Frame(_),
                        )) => true,
                        _ => false,
                    },
                    () = sleep => false,
                };
                if !keep_going {
                    break;
                }
            }

            let ws_close = code
                .checked_sub(64)
                .and_then(|value| u16::try_from(value).ok())
                .map(cyper_axum::ws::CloseCode::from)
                .filter(|ws_code| ws_code.is_allowed())
                .map(|ws_code| cyper_axum::ws::CloseFrame {
                    code: ws_code,
                    reason: truncate_utf8(&reason, WS_CLOSE_REASON_MAX_BYTES).into(),
                });
            let _ = ws.close(ws_close).await;
        }
        DriverExit::PeerClosed | DriverExit::HandlesDropped | DriverExit::TransportError => {
            let _ = ws.close(None).await;
        }
    }

    let mut state = inner.state.lock().unwrap();
    state.driver_done = true;
    for waker in state.driver_done_wakers.drain(..) {
        waker.wake();
    }
}

fn encode_parameters() -> Bytes {
    let mut params = BytesMut::with_capacity(48);
    let entries = [
        (PARAM_INITIAL_MAX_DATA, CONNECTION_WINDOW),
        (PARAM_INITIAL_MAX_STREAM_DATA_BIDI_LOCAL, STREAM_WINDOW),
        (PARAM_INITIAL_MAX_STREAM_DATA_BIDI_REMOTE, STREAM_WINDOW),
        (PARAM_INITIAL_MAX_STREAM_DATA_UNI, STREAM_WINDOW),
        (PARAM_INITIAL_MAX_STREAMS_BIDI, BIDI_WINDOW),
        (PARAM_INITIAL_MAX_STREAMS_UNI, UNI_WINDOW),
    ];
    for (key, value) in entries {
        put_varint(&mut params, key);
        let len = varint_len(value) as u64;
        put_varint(&mut params, len);
        put_varint(&mut params, value);
    }
    let mut frame = BytesMut::with_capacity(10 + params.len());
    put_varint(&mut frame, FRAME_PARAMETERS);
    put_varint(&mut frame, params.len() as u64);
    frame.extend_from_slice(&params);
    frame.freeze()
}

fn encode_connection_close_app(code: u64, reason: &str) -> Bytes {
    let reason = truncate_utf8(reason, REASON_MAX_BYTES).as_bytes();
    let mut buf = BytesMut::with_capacity(16 + reason.len());
    put_varint(&mut buf, FRAME_CONNECTION_CLOSE_APP);
    put_varint(&mut buf, code);
    put_varint(&mut buf, reason.len() as u64);
    buf.extend_from_slice(reason);
    buf.freeze()
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn varint_len(value: u64) -> usize {
    match value {
        0..=0x3f => 1,
        0x40..=0x3fff => 2,
        0x4000..=0x3fff_ffff => 4,
        _ => 8,
    }
}

fn put_varint(buf: &mut BytesMut, value: u64) {
    debug_assert!(value <= MAX_VARINT);
    match value {
        0..=0x3f => buf.put_u8(value as u8),
        0x40..=0x3fff => buf.put_u16(0x4000 | value as u16),
        0x4000..=0x3fff_ffff => buf.put_u32(0x8000_0000 | value as u32),
        _ => buf.put_u64(0xc000_0000_0000_0000 | (value & MAX_VARINT)),
    }
}

struct Cursor {
    bytes: Bytes,
    offset: usize,
}

impl Cursor {
    fn new(bytes: Bytes) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn take(&mut self, length: u64) -> Result<Bytes, QmuxError> {
        let length = usize::try_from(length)
            .map_err(|_| QmuxError::Protocol("QMux length exceeds addressable size".into()))?;
        if length > self.remaining() {
            return Err(QmuxError::Protocol("truncated QMux frame".into()));
        }
        let start = self.offset;
        self.offset += length;
        Ok(self.bytes.slice(start..self.offset))
    }

    fn take_remaining(&mut self) -> Bytes {
        let start = self.offset;
        self.offset = self.bytes.len();
        self.bytes.slice(start..self.offset)
    }

    fn varint(&mut self) -> Result<u64, QmuxError> {
        if self.remaining() == 0 {
            return Err(QmuxError::Protocol("truncated QMux varint".into()));
        }
        let first = self.bytes[self.offset];
        let width = 1usize << (first >> 6);
        if self.remaining() < width {
            return Err(QmuxError::Protocol("truncated QMux varint".into()));
        }
        let mut value = u64::from(first & 0x3f);
        for &byte in &self.bytes[self.offset + 1..self.offset + width] {
            value = (value << 8) | u64::from(byte);
        }
        self.offset += width;
        Ok(value)
    }

    fn sized(&mut self) -> Result<Bytes, QmuxError> {
        let length = self.varint()?;
        self.take(length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trips_all_widths() {
        for (value, expected_len) in [
            (0u64, 1),
            (63, 1),
            (64, 2),
            (16_383, 2),
            (16_384, 4),
            (1_073_741_823, 4),
            (1_073_741_824, 8),
            (FRAME_PARAMETERS, 8),
            (FRAME_PING, 8),
            (FRAME_PONG, 8),
            (MAX_VARINT, 8),
        ] {
            let mut buf = BytesMut::new();
            put_varint(&mut buf, value);
            assert_eq!(buf.len(), expected_len);
            assert_eq!(varint_len(value), expected_len);
            let mut cursor = Cursor::new(buf.freeze());
            assert_eq!(cursor.varint().unwrap(), value);
            assert_eq!(cursor.remaining(), 0);
        }
    }

    #[test]
    fn parameters_frame_round_trips_into_peer_state() {
        let frame = encode_parameters();
        assert!(frame.len() <= MAX_RECORD_BYTES);
        let mut state = State::new(Side::Responder);
        state.handle_record(frame).unwrap();
        assert!(state.peer_params_received);
        assert_eq!(state.peer_max_data, CONNECTION_WINDOW);
        assert_eq!(state.peer_initial_bidi_local, STREAM_WINDOW);
        assert_eq!(state.peer_initial_bidi_remote, STREAM_WINDOW);
        assert_eq!(state.peer_initial_uni, STREAM_WINDOW);
        assert_eq!(state.peer_max_streams_bidi, BIDI_WINDOW);
        assert_eq!(state.peer_max_streams_uni, UNI_WINDOW);
    }

    #[test]
    fn transport_audit_control_traffic_cannot_restart_equal_priority_rotation() {
        let mut state = State::new(Side::Initiator);
        state.handle_record(encode_parameters()).unwrap();
        for (id, priority) in [(2, 255), (6, 254), (10, 254)] {
            let mut stream = SendStreamState::new(STREAM_WINDOW);
            stream.priority = priority;
            if id != 2 {
                stream.queued_bytes = MAX_RECORD_BYTES * 8;
                stream
                    .queue
                    .push_back(Bytes::from(vec![1; stream.queued_bytes]));
            }
            state.send_streams.insert(id, stream);
        }
        for _ in 0..8 {
            let control = state.send_streams.get_mut(&2).unwrap();
            control.queue.push_back(Bytes::from_static(b"control"));
            control.queued_bytes += 7;
            let record = state.build_next_record().unwrap();
            assert!(record.len() <= MAX_RECORD_BYTES);
            assert_eq!(state.send_streams[&2].queued_bytes, 0);
        }
        for id in [6, 10] {
            assert!(
                state.send_streams[&id].send_offset > 0,
                "stream {id} starved"
            );
        }
    }

    #[test]
    fn continuously_ready_live_streams_leave_delta_and_bulk_turns() {
        let mut state = State::new(Side::Initiator);
        state.handle_record(encode_parameters()).unwrap();
        for (id, priority) in [(2, 255), (6, 254), (10, 254), (14, 253), (18, 252)] {
            let mut stream = SendStreamState::new(STREAM_WINDOW);
            stream.priority = priority;
            if id != 2 {
                stream.queued_bytes = MAX_RECORD_BYTES * 16;
                stream
                    .queue
                    .push_back(Bytes::from(vec![1; stream.queued_bytes]));
            }
            state.send_streams.insert(id, stream);
        }
        for _ in 0..16 {
            let control = state.send_streams.get_mut(&2).unwrap();
            control.queue.push_back(Bytes::from_static(b"control"));
            control.queued_bytes += 7;
            assert!(state.build_next_record().unwrap().len() <= MAX_RECORD_BYTES);
            assert_eq!(state.send_streams[&2].queued_bytes, 0);
        }
        for id in [6, 10, 14, 18] {
            assert!(
                state.send_streams[&id].send_offset > 0,
                "priority stream {id} starved"
            );
        }
        assert!(state.send_streams[&6].send_offset > state.send_streams[&18].send_offset);
    }

    #[test]
    fn record_packing_enforces_max_record_bytes_and_priority_order() {
        let mut state = State::new(Side::Initiator);
        state.handle_record(encode_parameters()).unwrap();

        let mut low = SendStreamState::new(STREAM_WINDOW);
        low.priority = 10;
        low.queue.push_back(Bytes::from(vec![0x11u8; 40_000]));
        low.queued_bytes = 40_000;
        state.send_streams.insert(2, low);

        let mut high = SendStreamState::new(STREAM_WINDOW);
        high.priority = 250;
        high.queue.push_back(Bytes::from(vec![0x22u8; 100]));
        high.queued_bytes = 100;
        state.send_streams.insert(6, high);

        let first = state.build_next_record().unwrap();
        assert!(first.len() <= MAX_RECORD_BYTES);
        let mut cursor = Cursor::new(first);
        let first_type = cursor.varint().unwrap();
        assert!((FRAME_STREAM_FIRST..=FRAME_STREAM_LAST).contains(&first_type));
        let first_stream = cursor.varint().unwrap();
        assert_eq!(first_stream, 6);

        while let Some(record) = state.build_next_record() {
            assert!(record.len() <= MAX_RECORD_BYTES);
        }
        assert_eq!(state.send_streams.get(&2).unwrap().queued_bytes, 0);
        assert_eq!(state.send_streams.get(&6).unwrap().queued_bytes, 0);
    }

    #[test]
    fn ping_generates_matching_pong() {
        let mut state = State::new(Side::Responder);
        state.handle_record(encode_parameters()).unwrap();
        let mut ping = BytesMut::new();
        put_varint(&mut ping, FRAME_PING);
        put_varint(&mut ping, 0xdead_beef);
        state.handle_record(ping.freeze()).unwrap();
        let pong = state.build_next_record().unwrap();
        let mut cursor = Cursor::new(pong);
        assert_eq!(cursor.varint().unwrap(), FRAME_PONG);
        assert_eq!(cursor.varint().unwrap(), 0xdead_beef);
        assert_eq!(cursor.remaining(), 0);
    }
}
