use super::carrier::SendSocket;
use compio_ws::tungstenite::{self, Message};
use futures_util::{Sink, StreamExt};
use std::{future::poll_fn, pin::Pin, sync::Arc};
use ycoding_core::dots::conversation::{Connect, ConnectError, Socket, SocketError, SocketFuture};

impl Socket for SendSocket {
    fn ready(&mut self) -> SocketFuture<'_, Result<(), SocketError>> {
        Box::pin(async move {
            poll_fn(|cx| Pin::new(&mut *self).poll_ready(cx))
                .await
                .map_err(|_| SocketError::Write)
        })
    }
    fn start_send(&mut self, message: Message) -> Result<(), SocketError> {
        Pin::new(self)
            .start_send(message)
            .map_err(|_| SocketError::Write)
    }
    fn flush(&mut self) -> SocketFuture<'_, Result<(), SocketError>> {
        Box::pin(async move {
            poll_fn(|cx| Pin::new(&mut *self).poll_flush(cx))
                .await
                .map_err(|_| SocketError::Write)
        })
    }
    fn next(&mut self) -> SocketFuture<'_, Option<Result<Message, SocketError>>> {
        Box::pin(async move {
            StreamExt::next(self)
                .await
                .map(|item| item.map_err(|_| SocketError::Read))
        })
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
                    Ok((socket, _)) => Ok(SendSocket::spawn(socket)),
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
