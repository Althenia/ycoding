mod executor;
pub(super) mod executor_rpc;
mod operator;
mod relay;
mod relay_wire;
mod rendezvous;
pub(crate) mod state;
pub(crate) mod supervisor;
pub(crate) mod wire;

use compio_ws::tungstenite::{Error as SocketError, Message, http::Request};
use futures_util::{sink::Sink, stream::Stream};
use see::sync as watch;
use std::{
    future::{Future, poll_fn},
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use ycoding_core::dots::{enrollment, native};

#[cfg(test)]
#[path = "carrier/computer_controls_tests.rs"]
mod computer_controls_tests;
#[cfg(test)]
#[path = "carrier/computer_tests.rs"]
mod computer_tests;
#[cfg(test)]
#[path = "carrier/executor_tests.rs"]
mod executor_tests;
#[cfg(test)]
#[path = "carrier/relay_tests.rs"]
mod relay_tests;
#[cfg(test)]
#[path = "carrier/rendezvous_tests.rs"]
mod rendezvous_tests;
#[cfg(test)]
#[path = "carrier/test_support.rs"]
mod test_support;
#[cfg(test)]
#[path = "carrier/tests.rs"]
mod tests;

pub(super) const EXECUTOR_STATE_FILE: &str = "cca-executor.json";

pub(super) struct ExecutorSettings {
    pub host: native::Host,
    pub state_path: PathBuf,
    pub hostname: String,
    pub home: PathBuf,
    pub data: PathBuf,
    pub name: supervisor::Name,
    pub installation: executor::Installation,
    pub post: enrollment::ExecutorPost,
    pub prepare: supervisor::Prepare,
    pub serve: supervisor::Serve,
    pub transport: supervisor::Transport,
}

pub(super) async fn start_executor(
    settings: ExecutorSettings,
) -> Result<Arc<supervisor::Supervisor>, supervisor::PrepareError> {
    let prepare = operator::prepare(settings.data.clone(), settings.prepare);
    supervisor::Supervisor::start(supervisor::Settings {
        source: supervisor::Source::host(settings.host, settings.name),
        transport: settings.transport,
        ambient: supervisor::Ambient::system(),
        post: settings.post,
        installation: settings.installation,
        state_path: settings.state_path.with_file_name(EXECUTOR_STATE_FILE),
        hostname: settings.hostname,
        home: settings.home,
        data: settings.data,
        detached_ttl_ms: supervisor::DETACHED_TTL_MS,
        diagnostic: Arc::new(|message| tracing::warn!("{message}")),
        prepare,
        serve: settings.serve,
    })
    .await
}

pub(crate) trait Clock: Send + Sync {
    fn now(&self) -> u64;
    fn wall(&self) -> u64;
    fn sleep_until(&self, deadline: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}
struct SystemClock(Instant);
impl Clock for SystemClock {
    fn now(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
    fn wall(&self) -> u64 {
        wall_ms()
    }
    fn sleep_until(&self, deadline: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let wait = deadline.saturating_sub(self.now());
        Box::pin(ycoding_core::exec::sleep(Duration::from_millis(wait)))
    }
}

trait Wire:
    Stream<Item = Result<Message, SocketError>> + Sink<Message, Error = SocketError> + Unpin + Send
{
}
impl<T> Wire for T where
    T: Stream<Item = Result<Message, SocketError>>
        + Sink<Message, Error = SocketError>
        + Unpin
        + Send
{
}
type Socket = Box<dyn Wire>;
#[derive(Debug)]
struct ConnectError {
    status: Option<u16>,
}
type Connect = Arc<
    dyn Fn(Request<()>) -> Pin<Box<dyn Future<Output = Result<Socket, ConnectError>> + Send>>
        + Send
        + Sync,
>;

enum SocketCommand {
    Message(Message),
    Flush(futures_channel::oneshot::Sender<Result<(), SocketError>>),
    Close(futures_channel::oneshot::Sender<Result<(), SocketError>>),
}

pub(super) struct SendSocket {
    incoming: Pin<Box<async_channel::Receiver<Result<Message, SocketError>>>>,
    outbound: async_channel::Sender<SocketCommand>,
    flushing: Option<futures_channel::oneshot::Receiver<Result<(), SocketError>>>,
    closing: Option<futures_channel::oneshot::Receiver<Result<(), SocketError>>>,
    _driver: compio::runtime::JoinHandle<()>,
}

impl SendSocket {
    pub(super) fn spawn(socket: compio_ws::WebSocketStream<compio::net::TcpStream>) -> Self {
        let (incoming_tx, incoming_rx) = async_channel::unbounded();
        let (outbound_tx, outbound_rx) = async_channel::unbounded();
        let driver = compio::runtime::spawn(drive_socket(socket, incoming_tx, outbound_rx));
        Self {
            incoming: Box::pin(incoming_rx),
            outbound: outbound_tx,
            flushing: None,
            closing: None,
            _driver: driver,
        }
    }
}

async fn drive_socket(
    socket: compio_ws::WebSocketStream<compio::net::TcpStream>,
    incoming_tx: async_channel::Sender<Result<Message, SocketError>>,
    outbound_rx: async_channel::Receiver<SocketCommand>,
) {
    let mut ws = Box::pin(socket);
    let mut outbound_rx = Box::pin(outbound_rx);
    let mut incoming_done = false;
    let mut outbound_done = false;
    let mut closing = false;
    let mut pending_msg: Option<Message> = None;
    let mut flush_waiters: Vec<futures_channel::oneshot::Sender<Result<(), SocketError>>> =
        Vec::new();
    let mut close_waiters: Vec<futures_channel::oneshot::Sender<Result<(), SocketError>>> =
        Vec::new();

    poll_fn(|cx| {
        let mut received = 0usize;
        while !incoming_done && !incoming_tx.is_closed() && received < 64 {
            match ws.as_mut().poll_next(cx) {
                Poll::Ready(Some(item)) => {
                    let is_err = item.is_err();
                    received += 1;
                    if incoming_tx.try_send(item).is_err() || is_err {
                        incoming_done = true;
                        incoming_tx.close();
                        break;
                    }
                }
                Poll::Ready(None) => {
                    incoming_done = true;
                    incoming_tx.close();
                    break;
                }
                Poll::Pending => break,
            }
        }
        if received == 64 && !incoming_done {
            cx.waker().wake_by_ref();
        }

        let fail_outbound = |err: SocketError,
                             flush_waiters: &mut Vec<
            futures_channel::oneshot::Sender<Result<(), SocketError>>,
        >,
                             close_waiters: &mut Vec<
            futures_channel::oneshot::Sender<Result<(), SocketError>>,
        >| {
            let mut err = Some(err);
            for waiter in flush_waiters.drain(..).chain(close_waiters.drain(..)) {
                let _ = waiter.send(Err(err.take().unwrap_or(SocketError::ConnectionClosed)));
            }
        };

        while !outbound_done {
            let mut progressed = false;
            if let Some(message) = pending_msg.take() {
                match ws.as_mut().poll_ready(cx) {
                    Poll::Ready(Ok(())) => {
                        if let Err(err) = ws.as_mut().start_send(message) {
                            fail_outbound(err, &mut flush_waiters, &mut close_waiters);
                            outbound_done = true;
                            outbound_rx.close();
                            break;
                        }
                        progressed = true;
                    }
                    Poll::Ready(Err(err)) => {
                        fail_outbound(err, &mut flush_waiters, &mut close_waiters);
                        outbound_done = true;
                        outbound_rx.close();
                        break;
                    }
                    Poll::Pending => {
                        pending_msg = Some(message);
                    }
                }
            }
            if pending_msg.is_none() && flush_waiters.is_empty() && !closing {
                match outbound_rx.as_mut().poll_next(cx) {
                    Poll::Ready(Some(SocketCommand::Message(message))) => {
                        pending_msg = Some(message);
                        progressed = true;
                    }
                    Poll::Ready(Some(SocketCommand::Flush(waiter))) => {
                        flush_waiters.push(waiter);
                        progressed = true;
                    }
                    Poll::Ready(Some(SocketCommand::Close(waiter))) => {
                        close_waiters.push(waiter);
                        closing = true;
                        progressed = true;
                    }
                    Poll::Ready(None) => {
                        outbound_done = true;
                        break;
                    }
                    Poll::Pending => {}
                }
            }
            if pending_msg.is_none() && !flush_waiters.is_empty() {
                match ws.as_mut().poll_flush(cx) {
                    Poll::Ready(Ok(())) => {
                        for waiter in flush_waiters.drain(..) {
                            let _ = waiter.send(Ok(()));
                        }
                        progressed = true;
                    }
                    Poll::Ready(Err(err)) => {
                        fail_outbound(err, &mut flush_waiters, &mut close_waiters);
                        outbound_done = true;
                        outbound_rx.close();
                        break;
                    }
                    Poll::Pending => {}
                }
            }
            if pending_msg.is_none() && flush_waiters.is_empty() && closing {
                match ws.as_mut().poll_close(cx) {
                    Poll::Ready(Ok(())) => {
                        for waiter in close_waiters.drain(..) {
                            let _ = waiter.send(Ok(()));
                        }
                        outbound_done = true;
                        outbound_rx.close();
                        break;
                    }
                    Poll::Ready(Err(err)) => {
                        fail_outbound(err, &mut flush_waiters, &mut close_waiters);
                        outbound_done = true;
                        outbound_rx.close();
                        break;
                    }
                    Poll::Pending => {}
                }
            }
            if !progressed {
                break;
            }
        }

        if (incoming_done || incoming_tx.is_closed()) && outbound_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

impl Stream for SendSocket {
    type Item = Result<Message, SocketError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().incoming.as_mut().poll_next(cx)
    }
}

impl Sink<Message> for SendSocket {
    type Error = SocketError;

    fn poll_ready(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.outbound.is_closed() {
            Poll::Ready(Err(SocketError::ConnectionClosed))
        } else {
            Poll::Ready(Ok(()))
        }
    }

    fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        self.outbound
            .try_send(SocketCommand::Message(item))
            .map_err(|_| SocketError::ConnectionClosed)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        if this.flushing.is_none() {
            let (tx, rx) = futures_channel::oneshot::channel();
            if this.outbound.try_send(SocketCommand::Flush(tx)).is_err() {
                return Poll::Ready(Err(SocketError::ConnectionClosed));
            }
            this.flushing = Some(rx);
        }
        match Pin::new(this.flushing.as_mut().unwrap()).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(result)) => {
                this.flushing = None;
                Poll::Ready(result)
            }
            Poll::Ready(Err(_)) => {
                this.flushing = None;
                Poll::Ready(Err(SocketError::ConnectionClosed))
            }
        }
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        if this.closing.is_none() {
            let (tx, rx) = futures_channel::oneshot::channel();
            if this.outbound.try_send(SocketCommand::Close(tx)).is_err() {
                return Poll::Ready(Ok(()));
            }
            this.closing = Some(rx);
        }
        match Pin::new(this.closing.as_mut().unwrap()).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(result)) => {
                this.closing = None;
                Poll::Ready(result)
            }
            Poll::Ready(Err(_)) => {
                this.closing = None;
                Poll::Ready(Err(SocketError::ConnectionClosed))
            }
        }
    }
}

fn connect_with(config: Option<compio_ws::tungstenite::protocol::WebSocketConfig>) -> Connect {
    Arc::new(move |request| {
        let config = config;
        Box::pin(async move {
            let task = compio::runtime::spawn(async move {
                match compio_ws::connect_async_with_config(request, config).await {
                    Ok((socket, _)) => Ok(SendSocket::spawn(socket)),
                    Err(SocketError::Http(response)) => Err(ConnectError {
                        status: Some(response.status().as_u16()),
                    }),
                    Err(_) => Err(ConnectError { status: None }),
                }
            });
            match task.await {
                Ok(Ok(socket)) => Ok(Box::new(socket) as Socket),
                Ok(Err(error)) => Err(error),
                Err(_) => Err(ConnectError { status: None }),
            }
        })
    })
}

#[cfg(test)]
impl Clock for test_support::TestClock {
    fn now(&self) -> u64 {
        test_support::TestClock::now(self)
    }
    fn wall(&self) -> u64 {
        test_support::TestClock::wall(self)
    }
    fn sleep_until(&self, deadline: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(test_support::TestClock::sleep_until(self, deadline))
    }
}
fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn server_name_for_host(name: &str) -> String {
    if cfg!(target_os = "macos") && !name.contains('.') {
        format!("{name}.local")
    } else {
        name.to_owned()
    }
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

async fn until<T>(
    cancel: &mut watch::Receiver<bool>,
    future: impl Future<Output = T>,
) -> Option<T> {
    use futures_util::FutureExt;
    let mut stop = std::pin::pin!(cancelled(cancel).fuse());
    let mut work = std::pin::pin!(future.fuse());
    futures_util::select_biased! {
        _ = stop => None,
        value = work => Some(value),
    }
}
