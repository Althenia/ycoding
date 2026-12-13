use super::{Clock, Connect, ConnectError, Socket, cancelled, relay, until};
use compio_ws::tungstenite::{
    Error as SocketError, Message,
    client::IntoClientRequest,
    http::{HeaderName, HeaderValue},
    protocol::WebSocketConfig,
};
use futures_util::{FutureExt, SinkExt, StreamExt};
use see::sync as watch;
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

#[cfg(test)]
#[path = "rendezvous_shutdown_tests.rs"]
mod shutdown_tests;

pub const KEEPALIVE_INTERVAL_MS: u64 = 30_000;
pub const PONG_TIMEOUT_MS: u64 = 60_000;
pub const WRITE_TIMEOUT_MS: u64 = 60_000;
pub const CONNECT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_MESSAGE_BYTES: usize = super::relay_wire::MAX_WEBSOCKET_MESSAGE_BYTES;
const OUTGOING_FRAMES: usize = 128;
const DATA_FRAMES: usize = OUTGOING_FRAMES - relay::MAX_PENDING_VALIDATIONS;
type OutgoingFrame = (Box<[u8]>, Option<maitake_sync::semaphore::OwnedPermit>);

fn output_queue() -> (relay::Output, async_channel::Receiver<OutgoingFrame>) {
    let (output, outgoing) = async_channel::bounded(OUTGOING_FRAMES);
    let slots = Arc::new(maitake_sync::Semaphore::new(DATA_FRAMES));
    let send: relay::Output = Arc::new(move |delivery, bytes| {
        let output = output.clone();
        let slots = slots.clone();
        Box::pin(async move {
            if bytes.len() > MAX_MESSAGE_BYTES {
                return Err(());
            }
            let bytes = bytes.into_boxed_slice();
            match delivery {
                relay::Delivery::Data => {
                    let slot = slots.acquire_owned(1).await.map_err(|_| ())?;
                    output.send((bytes, Some(slot))).await.map_err(|_| ())
                }
                relay::Delivery::Control => output.try_send((bytes, None)).map_err(|_| ()),
            }
        })
    });
    (send, outgoing)
}

pub fn socket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES))
}

#[derive(Debug, Eq, PartialEq)]
pub enum Ended {
    Cancelled,
    Dial { status: Option<u16> },
    Dropped { connected_ms: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocketCloseFailed {
    Failed,
    TimedOut,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CleanupFailure {
    Relay(relay::CloseFailed),
    Socket(SocketCloseFailed),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanupFailed {
    failures: Vec<CleanupFailure>,
}

impl CleanupFailed {
    #[cfg(test)]
    pub fn failures(&self) -> &[CleanupFailure] {
        &self.failures
    }
}

impl std::fmt::Display for CleanupFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Rendezvous cleanup failed in {} stages",
            self.failures.len()
        )
    }
}

impl std::error::Error for CleanupFailed {}

#[derive(Debug, Eq, PartialEq)]
pub struct Outcome {
    pub ended: Ended,
    pub cleanup: Result<(), CleanupFailed>,
}

impl Outcome {
    fn unopened(ended: Ended) -> Self {
        Self {
            ended,
            cleanup: Ok(()),
        }
    }
}

fn request_id(entropy: &str) -> String {
    format!("req_{entropy}")
}

type Pending<'a> = Option<Pin<Box<dyn Future<Output = ()> + Send + 'a>>>;

async fn waiting(deadline: &mut Pending<'_>) {
    match deadline {
        Some(deadline) => deadline.await,
        None => std::future::pending().await,
    }
}

async fn write(socket: &mut Socket, message: Option<Message>, clock: &dyn Clock) -> Result<(), ()> {
    let write = async {
        match message {
            Some(message) => socket.send(message).await,
            None => SinkExt::<Message>::flush(socket).await,
        }
    };
    let mut write = std::pin::pin!(write.fuse());
    let mut deadline = clock.sleep_until(clock.now() + WRITE_TIMEOUT_MS).fuse();
    futures_util::select_biased! {
        result = write => result.map_err(|_| ()),
        _ = deadline => Err(()),
    }
}

async fn finish(socket: &mut Socket) -> Result<(), SocketCloseFailed> {
    match ycoding_core::exec::timeout(Duration::from_secs(1), SinkExt::<Message>::close(socket))
        .await
    {
        Ok(Ok(())) | Ok(Err(SocketError::ConnectionClosed | SocketError::AlreadyClosed)) => Ok(()),
        Ok(Err(_)) => Err(SocketCloseFailed::Failed),
        Err(_) => Err(SocketCloseFailed::TimedOut),
    }
}

pub async fn serve(
    connect: &Connect,
    clock: &Arc<dyn Clock>,
    url: &str,
    entropy: &str,
    carrier: impl FnOnce(relay::Output) -> relay::Settings,
    cancel: &mut watch::Receiver<bool>,
    ended: &watch::Sender<bool>,
) -> Outcome {
    let Ok(mut request) = url.into_client_request() else {
        return Outcome::unopened(Ended::Dial { status: None });
    };
    let Ok(value) = HeaderValue::from_str(&request_id(entropy)) else {
        return Outcome::unopened(Ended::Dial { status: None });
    };
    request
        .headers_mut()
        .insert(HeaderName::from_static("x-request-id"), value);
    let dial = connect(request);
    let deadline = clock.now() + CONNECT_TIMEOUT_MS;
    let opened = until(cancel, async {
        let mut dial = std::pin::pin!(dial.fuse());
        let mut timer = std::pin::pin!(clock.sleep_until(deadline).fuse());
        futures_util::select_biased! {
            socket = dial => socket,
            _ = timer => Err(ConnectError { status: None }),
        }
    })
    .await;
    let mut socket = match opened {
        None => return Outcome::unopened(Ended::Cancelled),
        Some(Err(error)) => {
            return Outcome::unopened(Ended::Dial {
                status: error.status,
            });
        }
        Some(Ok(socket)) => socket,
    };
    let connected_at = clock.now();
    let (output, outgoing) = output_queue();
    let carrier = relay::Carrier::new(carrier(output));
    let mut next_ping = clock.sleep_until(connected_at + KEEPALIVE_INTERVAL_MS);
    let mut pong_deadline: Pending<'_> = None;
    let mut tick_pending = false;
    let mut stopped = false;
    enum Event {
        Cancelled,
        Message(Option<Result<Message, SocketError>>),
        Outgoing(Box<[u8]>),
        PingTick,
        PongTimeout,
    }
    loop {
        let event = {
            let mut stop = std::pin::pin!(cancelled(cancel).fuse());
            let mut incoming = std::pin::pin!(socket.next().fuse());
            let mut send_next = std::pin::pin!(
                async {
                    match outgoing.recv().await {
                        Ok((bytes, _)) => bytes,
                        Err(_) => std::future::pending().await,
                    }
                }
                .fuse()
            );
            let mut ping = std::pin::pin!((&mut next_ping).fuse());
            let mut pong = std::pin::pin!(waiting(&mut pong_deadline).fuse());
            futures_util::select_biased! {
                _ = stop => Event::Cancelled,
                message = incoming => Event::Message(message),
                bytes = send_next => Event::Outgoing(bytes),
                _ = ping => Event::PingTick,
                _ = pong => Event::PongTimeout,
            }
        };
        let message = match event {
            Event::Cancelled => {
                stopped = true;
                break;
            }
            Event::Message(message) => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    carrier.handle(&bytes);
                    continue;
                }
                Some(Ok(Message::Ping(_))) => None,
                Some(Ok(Message::Pong(_))) => {
                    if pong_deadline.take().is_none() || !tick_pending {
                        continue;
                    }
                    tick_pending = false;
                    Some(Message::Ping(Default::default()))
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => continue,
            },
            Event::Outgoing(bytes) => Some(Message::Binary(bytes.into())),
            Event::PingTick => {
                next_ping = clock.sleep_until(clock.now() + KEEPALIVE_INTERVAL_MS);
                if pong_deadline.is_some() {
                    tick_pending = true;
                    continue;
                }
                Some(Message::Ping(Default::default()))
            }
            Event::PongTimeout => break,
        };
        let ping = matches!(message, Some(Message::Ping(_)));
        match until(cancel, write(&mut socket, message, clock.as_ref())).await {
            None => {
                stopped = true;
                break;
            }
            Some(Err(())) => break,
            Some(Ok(())) if ping => {
                pong_deadline = Some(clock.sleep_until(clock.now() + PONG_TIMEOUT_MS));
            }
            Some(Ok(())) => {}
        }
    }
    let connected_ms = clock.now().saturating_sub(connected_at);
    let _ = ended.send_replace(true);
    outgoing.close();
    let mut failures = Vec::new();
    if let Err(error) = carrier.close().await {
        failures.push(CleanupFailure::Relay(error));
    }
    if let Err(error) = finish(&mut socket).await {
        failures.push(CleanupFailure::Socket(error));
    }
    let ended = if stopped {
        Ended::Cancelled
    } else {
        Ended::Dropped { connected_ms }
    };
    let cleanup = if failures.is_empty() {
        Ok(())
    } else {
        Err(CleanupFailed { failures })
    };
    Outcome { ended, cleanup }
}
