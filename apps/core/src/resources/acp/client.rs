use agent_client_protocol::{Agent, Client as Role, ConnectTo, UntypedMessage, v1};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

pub(crate) struct LimitedRead<R> {
    inner: R,
    line: usize,
}

impl<R> LimitedRead<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, line: 0 }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for LimitedRead<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let start = buf.filled().len();
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                for byte in &buf.filled()[start..] {
                    self.line = if *byte == b'\n' { 0 } else { self.line + 1 };
                    if self.line > 8 * 1024 * 1024 {
                        buf.set_filled(start);
                        return Poll::Ready(Err(io::Error::other("ACP message exceeds limit")));
                    }
                }
                Poll::Ready(Ok(()))
            }
            result => result,
        }
    }
}

pub(crate) enum Incoming {
    Notification(UntypedMessage),
    Request(UntypedMessage, Box<v1::Responder<serde_json::Value>>),
}

pub(crate) struct Client {
    pub connection: v1::ConnectionTo<Agent>,
    pub incoming: mpsc::Receiver<Incoming>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<agent_client_protocol::Result<()>>>,
}

impl Client {
    pub async fn open(
        transport: impl ConnectTo<Role> + 'static,
    ) -> agent_client_protocol::Result<Self> {
        let (events, incoming) = mpsc::channel(128);
        let (connected, ready) = oneshot::channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let (failure, mut failed) = watch::channel(false);
        let notification_failure = failure.clone();
        let notifications = events.clone();
        let task = tokio::spawn(async move {
            let operation = Role
                .v1()
                .on_receive_notification(
                    async move |message: UntypedMessage, _| {
                        if notifications
                            .try_send(Incoming::Notification(message))
                            .is_err()
                        {
                            let _ = notification_failure.send(true);
                            return Err(agent_client_protocol::Error::internal_error());
                        }
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |message: UntypedMessage, responder, _| {
                        if events
                            .try_send(Incoming::Request(message, Box::new(responder)))
                            .is_err()
                        {
                            let _ = failure.send(true);
                            return Err(agent_client_protocol::Error::internal_error());
                        }
                        Ok(())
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
            tokio::select! {
                result = operation => result,
                _ = async {
                    while failed.changed().await.is_ok() {
                        if *failed.borrow() { return; }
                    }
                    std::future::pending::<()>().await;
                } => Err(agent_client_protocol::Error::internal_error()),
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
        })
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
        Ok(response)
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
    pub async fn cancel_prompt(
        &mut self,
        session: &v1::schema::SessionId,
        mut prompt: impl Future<Output = agent_client_protocol::Result<v1::schema::PromptResponse>>
        + Unpin,
    ) -> agent_client_protocol::Result<()> {
        self.connection
            .send_notification(v1::schema::CancelNotification::new(session.clone()))?;
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                tokio::select! {
                    biased;
                    event = self.incoming.recv() => match event {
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
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::{Agent, Channel, schema::ProtocolVersion, v1::schema};

    #[tokio::test]
    async fn oversized_frame_returns_error_without_appending_failed_read() {
        use tokio::io::AsyncReadExt;
        let input = vec![b'x'; 8 * 1024 * 1024 + 1];
        let mut reader = LimitedRead::new(input.as_slice());
        let mut output = Vec::new();
        let error = reader.read_to_end(&mut output).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(output.len() <= 8 * 1024 * 1024);
    }

    #[tokio::test]
    async fn negotiates_v1_and_terminates_on_notification_overflow() {
        let (host, peer) = Channel::duplex();
        let (sent, ready) = oneshot::channel();
        let agent = tokio::spawn(async move {
            Agent
                .v1()
                .on_receive_request(
                    async |_: schema::InitializeRequest, responder, _| {
                        responder.respond(schema::InitializeResponse::new(ProtocolVersion::V1))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(peer, async move |cx| {
                    for i in 0..129 {
                        cx.send_notification(UntypedMessage::new(
                            "test/update",
                            serde_json::json!({"index":i}),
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
        assert!(
            client
                .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
                .await
                .is_err()
        );
        assert!(client.close().await.is_err());
        agent.abort();
    }

    #[tokio::test]
    async fn negotiates_protocol_version_and_closes_cleanly() {
        let (host, peer) = Channel::duplex();
        let agent = tokio::spawn(async move {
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
