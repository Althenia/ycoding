use crate::{Carrier, Error, Options, session};
use axum::{
    extract::ws::{self, WebSocket},
    http::{HeaderMap, header::SEC_WEBSOCKET_PROTOCOL},
};
use futures_util::{Sink, Stream};
use qmux::ws::{
    Upgraded,
    tungstenite::{self, Message, protocol::CloseFrame},
};
use std::{
    fmt::Display,
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::time::{Sleep, sleep};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{handshake::client::Request, http::HeaderValue, protocol::WebSocketConfig},
};

pub const SUBPROTOCOL: &str = "qmux-01.moqt-16";

const MESSAGE_BYTES: usize = 1 << 16;
const LINGER: Duration = Duration::from_millis(250);

pub fn offers_subprotocol(headers: &HeaderMap) -> bool {
    let mut offered = headers.get_all(SEC_WEBSOCKET_PROTOCOL).iter();
    offered
        .next()
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim() == SUBPROTOCOL)
        && offered.next().is_none()
}

pub async fn accept_websocket(socket: WebSocket, cap: u64) -> Result<Carrier, Error> {
    accept_websocket_with_options(socket, Options::new(cap)).await
}

pub async fn accept_websocket_with_options(
    socket: WebSocket,
    options: Options,
) -> Result<Carrier, Error> {
    if socket.protocol().and_then(|value| value.to_str().ok()) != Some(SUBPROTOCOL) {
        return Err(Error::Subprotocol);
    }
    let code = Arc::new(AtomicU32::new(0));
    let session = Upgraded::new(Bridge::new(socket, code.clone()))
        .with_alpn(SUBPROTOCOL)
        .with_session_config(session_config())
        .accept();
    let (control, _) = session::server_setup(&session).await?;
    session::respond(session, control, options, Some(closer(code))).await
}

pub async fn dial_websocket(request: Request, cap: u64) -> Result<Carrier, Error> {
    dial_websocket_with_options(request, Options::new(cap)).await
}

pub async fn dial_websocket_with_options(
    mut request: Request,
    options: Options,
) -> Result<Carrier, Error> {
    request.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(SUBPROTOCOL),
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(MESSAGE_BYTES))
        .max_frame_size(Some(MESSAGE_BYTES));
    // QMux writes short control and data records on the same interactive TCP stream.
    let (socket, response) = connect_async_with_config(request, Some(config), true)
        .await
        .map_err(|error| match error {
            tokio_tungstenite::tungstenite::Error::Http(response) => {
                Error::Status(response.status().as_u16())
            }
            tokio_tungstenite::tungstenite::Error::Protocol(
                tokio_tungstenite::tungstenite::error::ProtocolError::SecWebSocketSubProtocolError(
                    _,
                ),
            ) => Error::Subprotocol,
            tokio_tungstenite::tungstenite::Error::Tls(_) => Error::Tls,
            tokio_tungstenite::tungstenite::Error::Io(error) => Error::Io(error.kind()),
            error => Error::Transport(error.to_string()),
        })?;
    let selected = response.headers().get_all(SEC_WEBSOCKET_PROTOCOL);
    if selected.iter().count() != 1
        || selected.iter().next().and_then(|value| value.to_str().ok()) != Some(SUBPROTOCOL)
    {
        return Err(Error::Subprotocol);
    }
    let code = Arc::new(AtomicU32::new(0));
    let session = Upgraded::new(Bridge::new(socket, code.clone()))
        .with_alpn(SUBPROTOCOL)
        .with_session_config(session_config())
        .connect();
    let control = session::client_setup(&session, None).await?;
    session::initiate(session, control, options, Some(closer(code))).await
}

fn session_config() -> qmux::Config {
    let mut config = qmux::Config::default();
    config.max_idle_timeout = 0;
    config.rtt_interval = Duration::ZERO;
    config
}

fn closer(code: Arc<AtomicU32>) -> session::OnClose {
    Box::new(move |value| code.store(u32::from(value), Ordering::Release))
}

trait Frames:
    Stream<Item = Result<Self::Frame, Self::Failure>>
    + Sink<Self::Frame, Error = Self::Failure>
    + Unpin
    + Send
    + 'static
{
    type Frame;
    type Failure: Display;

    fn incoming(message: Self::Frame) -> Option<Message>;
    fn outgoing(message: Message) -> Option<Self::Frame>;
}

impl Frames for WebSocket {
    type Frame = ws::Message;
    type Failure = axum::Error;

    fn incoming(message: ws::Message) -> Option<Message> {
        Some(match message {
            ws::Message::Text(text) => Message::Text(text.as_str().into()),
            ws::Message::Binary(bytes) => Message::Binary(bytes),
            ws::Message::Ping(bytes) => Message::Ping(bytes),
            ws::Message::Pong(bytes) => Message::Pong(bytes),
            ws::Message::Close(frame) => Message::Close(frame.map(|frame| CloseFrame {
                code: frame.code.into(),
                reason: frame.reason.as_str().into(),
            })),
        })
    }

    fn outgoing(message: Message) -> Option<ws::Message> {
        Some(match message {
            Message::Text(text) => ws::Message::Text(text.as_str().into()),
            Message::Binary(bytes) => ws::Message::Binary(bytes),
            Message::Ping(bytes) => ws::Message::Ping(bytes),
            Message::Pong(bytes) => ws::Message::Pong(bytes),
            Message::Close(frame) => ws::Message::Close(frame.map(|frame| ws::CloseFrame {
                code: frame.code.into(),
                reason: frame.reason.as_str().into(),
            })),
            Message::Frame(_) => return None,
        })
    }
}

impl Frames for WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>> {
    type Frame = tokio_tungstenite::tungstenite::Message;
    type Failure = tokio_tungstenite::tungstenite::Error;

    fn incoming(message: tokio_tungstenite::tungstenite::Message) -> Option<Message> {
        Some(match message {
            tokio_tungstenite::tungstenite::Message::Text(text) => {
                Message::Text(text.as_str().into())
            }
            tokio_tungstenite::tungstenite::Message::Binary(bytes) => Message::Binary(bytes),
            tokio_tungstenite::tungstenite::Message::Ping(bytes) => Message::Ping(bytes),
            tokio_tungstenite::tungstenite::Message::Pong(bytes) => Message::Pong(bytes),
            tokio_tungstenite::tungstenite::Message::Close(frame) => {
                Message::Close(frame.map(|frame| CloseFrame {
                    code: u16::from(frame.code).into(),
                    reason: frame.reason.as_str().into(),
                }))
            }
            tokio_tungstenite::tungstenite::Message::Frame(_) => return None,
        })
    }

    fn outgoing(message: Message) -> Option<tokio_tungstenite::tungstenite::Message> {
        Some(match message {
            Message::Text(text) => {
                tokio_tungstenite::tungstenite::Message::Text(text.as_str().into())
            }
            Message::Binary(bytes) => tokio_tungstenite::tungstenite::Message::Binary(bytes),
            Message::Ping(bytes) => tokio_tungstenite::tungstenite::Message::Ping(bytes),
            Message::Pong(bytes) => tokio_tungstenite::tungstenite::Message::Pong(bytes),
            Message::Close(frame) => {
                tokio_tungstenite::tungstenite::Message::Close(frame.map(|frame| {
                    tokio_tungstenite::tungstenite::protocol::CloseFrame {
                        code: u16::from(frame.code).into(),
                        reason: frame.reason.as_str().into(),
                    }
                }))
            }
            Message::Frame(_) => return None,
        })
    }
}

struct Bridge<T> {
    inner: T,
    code: Arc<AtomicU32>,
    linger: Option<Pin<Box<Sleep>>>,
    closing: bool,
}

impl<T: Frames> Bridge<T> {
    fn new(inner: T, code: Arc<AtomicU32>) -> Self {
        Self {
            inner,
            code,
            linger: None,
            closing: false,
        }
    }
}

fn failure(error: impl Display) -> tungstenite::Error {
    tungstenite::Error::Io(std::io::Error::other(error.to_string()))
}

impl<T: Frames> Stream for Bridge<T> {
    type Item = Result<Message, tungstenite::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            return Poll::Ready(match ready!(Pin::new(&mut self.inner).poll_next(cx)) {
                Some(Ok(message)) => match T::incoming(message) {
                    Some(message) => Some(Ok(message)),
                    None => continue,
                },
                Some(Err(error)) => Some(Err(failure(error))),
                None => None,
            });
        }
    }
}

impl<T: Frames> Sink<Message> for Bridge<T> {
    type Error = tungstenite::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_ready(cx).map_err(failure)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        match T::outgoing(message) {
            Some(message) => Pin::new(&mut self.inner)
                .start_send(message)
                .map_err(failure),
            None => Ok(()),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_flush(cx).map_err(failure)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let code = self.code.load(Ordering::Acquire);
        if !self.closing && code != 0 {
            ready!(Pin::new(&mut self.inner).poll_flush(cx)).map_err(failure)?;
            ready!(
                self.linger
                    .get_or_insert_with(|| Box::pin(sleep(LINGER)))
                    .as_mut()
                    .poll(cx)
            );
            ready!(Pin::new(&mut self.inner).poll_ready(cx)).map_err(failure)?;
            let close = T::outgoing(Message::Close(Some(CloseFrame {
                code: (code as u16).into(),
                reason: "".into(),
            })));
            self.closing = true;
            if let Some(close) = close {
                Pin::new(&mut self.inner)
                    .start_send(close)
                    .map_err(failure)?;
            }
        }
        Pin::new(&mut self.inner).poll_close(cx).map_err(failure)
    }
}
