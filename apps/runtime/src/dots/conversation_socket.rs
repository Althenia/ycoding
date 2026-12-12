use compio::net::TcpStream;
use compio_ws::{
    WebSocketStream,
    tungstenite::{self, Message},
};
use futures_channel::oneshot;
use futures_util::{Sink, Stream};
use std::{future::poll_fn, sync::Arc, task::Poll};
use ycoding_core::dots::conversation::{Connect, ConnectError, Socket, SocketError, SocketFuture};

enum Outbound {
    Message(Message),
    Flush(oneshot::Sender<Result<(), SocketError>>),
}

struct Wire {
    incoming: async_channel::Receiver<Result<Message, SocketError>>,
    outbound: async_channel::Sender<Outbound>,
    _driver: compio::runtime::JoinHandle<()>,
}

impl Wire {
    fn spawn(socket: WebSocketStream<TcpStream>) -> Self {
        let (incoming_tx, incoming_rx) = async_channel::unbounded();
        let (outbound_tx, outbound_rx) = async_channel::unbounded();
        let driver = compio::runtime::spawn(drive(socket, incoming_tx, outbound_rx));
        Self {
            incoming: incoming_rx,
            outbound: outbound_tx,
            _driver: driver,
        }
    }
}

async fn drive(
    socket: WebSocketStream<TcpStream>,
    incoming_tx: async_channel::Sender<Result<Message, SocketError>>,
    outbound_rx: async_channel::Receiver<Outbound>,
) {
    let mut ws = Box::pin(socket);
    let mut outbound_rx = Box::pin(outbound_rx);
    let mut incoming_done = false;
    let mut outbound_done = false;
    let mut pending_msg: Option<Message> = None;
    let mut flush_waiters: Vec<oneshot::Sender<Result<(), SocketError>>> = Vec::new();

    poll_fn(|cx| {
        let mut received = 0usize;
        while !incoming_done && !incoming_tx.is_closed() && received < 64 {
            match ws.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(message))) => {
                    received += 1;
                    if incoming_tx.try_send(Ok(message)).is_err() {
                        incoming_done = true;
                        break;
                    }
                }
                Poll::Ready(Some(Err(_))) => {
                    let _ = incoming_tx.try_send(Err(SocketError::Read));
                    incoming_done = true;
                    incoming_tx.close();
                    break;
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

        while !outbound_done {
            let mut progressed = false;
            if let Some(message) = pending_msg.take() {
                match ws.as_mut().poll_ready(cx) {
                    Poll::Ready(Ok(())) => {
                        if ws.as_mut().start_send(message).is_err() {
                            for waiter in flush_waiters.drain(..) {
                                let _ = waiter.send(Err(SocketError::Write));
                            }
                            outbound_done = true;
                            outbound_rx.close();
                            break;
                        }
                        progressed = true;
                    }
                    Poll::Ready(Err(_)) => {
                        for waiter in flush_waiters.drain(..) {
                            let _ = waiter.send(Err(SocketError::Write));
                        }
                        outbound_done = true;
                        outbound_rx.close();
                        break;
                    }
                    Poll::Pending => {
                        pending_msg = Some(message);
                    }
                }
            }
            if pending_msg.is_none() && flush_waiters.is_empty() {
                match outbound_rx.as_mut().poll_next(cx) {
                    Poll::Ready(Some(Outbound::Message(message))) => {
                        pending_msg = Some(message);
                        progressed = true;
                    }
                    Poll::Ready(Some(Outbound::Flush(waiter))) => {
                        flush_waiters.push(waiter);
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
                    Poll::Ready(Err(_)) => {
                        for waiter in flush_waiters.drain(..) {
                            let _ = waiter.send(Err(SocketError::Write));
                        }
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

impl Socket for Wire {
    fn ready(&mut self) -> SocketFuture<'_, Result<(), SocketError>> {
        Box::pin(async move {
            if self.outbound.is_closed() {
                Err(SocketError::Write)
            } else {
                Ok(())
            }
        })
    }
    fn start_send(&mut self, message: Message) -> Result<(), SocketError> {
        self.outbound
            .try_send(Outbound::Message(message))
            .map_err(|_| SocketError::Write)
    }
    fn flush(&mut self) -> SocketFuture<'_, Result<(), SocketError>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.outbound
                .try_send(Outbound::Flush(tx))
                .map_err(|_| SocketError::Write)?;
            rx.await.unwrap_or(Err(SocketError::Write))
        })
    }
    fn next(&mut self) -> SocketFuture<'_, Option<Result<Message, SocketError>>> {
        Box::pin(async move { self.incoming.recv().await.ok() })
    }
}

pub(super) fn connect() -> Connect {
    Arc::new(|request| {
        Box::pin(async move {
            let task = compio::runtime::spawn(async move {
                let options = tungstenite::protocol::WebSocketConfig::default()
                    .max_message_size(Some(100 * 1024 * 1024))
                    .max_frame_size(Some(100 * 1024 * 1024));
                match compio_ws::connect_async_with_config(request, options).await {
                    Ok((socket, _)) => Ok(Wire::spawn(socket)),
                    Err(tungstenite::Error::Http(response)) => Err(ConnectError {
                        status: Some(response.status().as_u16()),
                    }),
                    Err(_) => Err(ConnectError { status: None }),
                }
            });
            match task.await {
                Ok(Ok(wire)) => Ok(Box::new(wire) as Box<dyn Socket>),
                Ok(Err(error)) => Err(error),
                Err(_) => Err(ConnectError { status: None }),
            }
        })
    })
}
