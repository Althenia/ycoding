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
    incoming: futures_channel::mpsc::Receiver<Result<Message, SocketError>>,
    outbound: futures_channel::mpsc::Sender<SocketCommand>,
    flushing: Option<futures_channel::oneshot::Receiver<Result<(), SocketError>>>,
    closing: Option<futures_channel::oneshot::Receiver<Result<(), SocketError>>>,
    _driver: compio::runtime::JoinHandle<()>,
}

impl SendSocket {
    pub(super) fn spawn(
        socket: impl Stream<Item = Result<Message, SocketError>>
        + Sink<Message, Error = SocketError>
        + 'static,
    ) -> Self {
        use futures_channel::mpsc;
        use futures_util::{SinkExt, StreamExt};

        let (mut incoming_tx, incoming) = mpsc::channel(0);
        let (outbound, mut outbound_rx) = mpsc::channel(0);
        let driver = compio::runtime::spawn(async move {
            let (mut writer, mut reader) = socket.split();
            let read = async move {
                while poll_fn(|cx| incoming_tx.poll_ready(cx)).await.is_ok() {
                    let Some(item) = reader.next().await else {
                        break;
                    };
                    let failed = item.is_err();
                    if incoming_tx.start_send(item).is_err() || failed {
                        break;
                    }
                }
            };
            let write = async move {
                while let Some(command) = outbound_rx.next().await {
                    match command {
                        SocketCommand::Message(message) => {
                            if writer.feed(message).await.is_err() {
                                break;
                            }
                        }
                        SocketCommand::Flush(waiter) => {
                            let result = writer.flush().await;
                            let failed = result.is_err();
                            let _ = waiter.send(result);
                            if failed {
                                break;
                            }
                        }
                        SocketCommand::Close(waiter) => {
                            let _ = waiter.send(writer.close().await);
                            break;
                        }
                    }
                }
            };
            futures_util::join!(read, write);
        });
        Self {
            incoming,
            outbound,
            flushing: None,
            closing: None,
            _driver: driver,
        }
    }

    fn poll_control(
        outbound: &mut futures_channel::mpsc::Sender<SocketCommand>,
        waiting: &mut Option<futures_channel::oneshot::Receiver<Result<(), SocketError>>>,
        command: fn(futures_channel::oneshot::Sender<Result<(), SocketError>>) -> SocketCommand,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), SocketError>> {
        if waiting.is_none() {
            std::task::ready!(outbound.poll_ready(cx))
                .map_err(|_| SocketError::ConnectionClosed)?;
            let (sender, receiver) = futures_channel::oneshot::channel();
            outbound
                .start_send(command(sender))
                .map_err(|_| SocketError::ConnectionClosed)?;
            *waiting = Some(receiver);
        }
        let result = std::task::ready!(Pin::new(waiting.as_mut().unwrap()).poll(cx));
        *waiting = None;
        Poll::Ready(result.unwrap_or(Err(SocketError::ConnectionClosed)))
    }
}

impl Stream for SendSocket {
    type Item = Result<Message, SocketError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.incoming).poll_next(cx)
    }
}

impl Sink<Message> for SendSocket {
    type Error = SocketError;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.closing.is_some() {
            return Poll::Ready(Err(SocketError::ConnectionClosed));
        }
        if self.flushing.is_some() {
            std::task::ready!(self.as_mut().poll_flush(cx))?;
        }
        self.outbound
            .poll_ready(cx)
            .map_err(|_| SocketError::ConnectionClosed)
    }

    fn start_send(mut self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        self.outbound
            .start_send(SocketCommand::Message(item))
            .map_err(|_| SocketError::ConnectionClosed)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        Self::poll_control(
            &mut this.outbound,
            &mut this.flushing,
            SocketCommand::Flush,
            cx,
        )
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        Self::poll_control(
            &mut this.outbound,
            &mut this.closing,
            SocketCommand::Close,
            cx,
        )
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
