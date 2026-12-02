pub(crate) mod client;
mod language;
pub(crate) use language::current_user_prompt;
pub(crate) mod process;

pub(crate) use language::Conversation;

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

#[derive(Clone)]
pub(crate) struct Spawn {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub environment: BTreeMap<String, String>,
    pub lifetime: Option<Arc<dyn Send + Sync>>,
}

#[derive(Clone, Default)]
pub(crate) struct Selection {
    pub options: Vec<(String, String)>,
    pub validate: Option<
        fn(
            &agent_client_protocol::v1::schema::InitializeResponse,
            &agent_client_protocol::v1::schema::NewSessionResponse,
        ) -> Result<(), Error>,
    >,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("ACP provider executable or working directory is unavailable")]
    Startup,
    #[error("ACP provider launch was rejected by policy")]
    Permission,
    #[error("ACP provider protocol initialization failed or selected an unsupported version")]
    Protocol,
    #[error("ACP provider authentication is required")]
    AuthenticationRequired,
    #[error("ACP provider did not confirm the requested session options")]
    Options,
    #[error("ACP provider did not report a valid context capacity")]
    Capacity,
    #[error("ACP provider did not confirm the required subscription")]
    Entitlement,
    #[error("ACP provider process cleanup failed")]
    Cleanup,
}

impl Error {
    fn session_open(error: agent_client_protocol::Error) -> Self {
        if error.code == agent_client_protocol::ErrorCode::AUTH_REQUIRED {
            return Self::AuthenticationRequired;
        }
        Self::Protocol
    }
}

#[derive(Clone)]
pub(crate) struct Host {
    spawn: Spawn,
    runtime: PathBuf,
    policy: crate::tools::context::policy::LeafPolicy,
}

pub(crate) struct Connected {
    pub client: client::Client,
    process: process::Process,
    _reservation: crate::process::guardrails::Reservation,
    _lifetime: Option<Arc<dyn Send + Sync>>,
}

pub(crate) struct Inspection {
    pub initialization: agent_client_protocol::v1::schema::InitializeResponse,
    pub session: agent_client_protocol::v1::schema::NewSessionResponse,
    pub auth_before: Option<serde_json::Value>,
    pub auth_after: Option<serde_json::Value>,
    pub capacity: Option<i64>,
}

async fn start(spawn: &Spawn) -> Result<(process::Process, client::Client), Error> {
    if !spawn.executable.is_absolute()
        || !spawn.executable.is_file()
        || !spawn.cwd.is_absolute()
        || !spawn.cwd.is_dir()
    {
        return Err(Error::Startup);
    }
    let mut command = tokio::process::Command::new(&spawn.executable);
    command
        .args(&spawn.args)
        .current_dir(&spawn.cwd)
        .env_clear()
        .envs(&spawn.environment);
    let (process, input, output) = process::Process::spawn(&mut command)
        .await
        .map_err(|_| Error::Startup)?;
    let transport = agent_client_protocol::ByteStreams::new(
        input.compat_write(),
        client::LimitedRead::new(output).compat(),
    );
    let client = match client::Client::open(transport).await {
        Ok(client) => client,
        Err(_) => {
            process.shutdown().await.map_err(|_| Error::Cleanup)?;
            return Err(Error::Protocol);
        }
    };
    Ok((process, client))
}

pub(crate) async fn discover(
    spawn: &Spawn,
    request: agent_client_protocol::v1::schema::NewSessionRequest,
    inspect_auth: bool,
) -> Result<Inspection, Error> {
    discover_with_selection(spawn, request, inspect_auth, None).await
}

pub(crate) async fn discover_with_selection(
    spawn: &Spawn,
    request: agent_client_protocol::v1::schema::NewSessionRequest,
    inspect_auth: bool,
    selection: Option<Selection>,
) -> Result<Inspection, Error> {
    if request.cwd != spawn.cwd || !request.mcp_servers.is_empty() {
        return Err(Error::Options);
    }
    let (process, mut client) = start(spawn).await?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        use agent_client_protocol::{schema::ProtocolVersion, v1::schema};
        let initialization = client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .map_err(|_| Error::Protocol)?;
        let auth_before = if inspect_auth {
            Some(
                client
                    .connection
                    .send_request(
                        agent_client_protocol::UntypedMessage::new(
                            "auth/status",
                            serde_json::json!({}),
                        )
                        .map_err(|_| Error::Protocol)?,
                    )
                    .block_task()
                    .await
                    .map_err(|_| Error::Entitlement)?,
            )
        } else {
            None
        };
        let session = client
            .new_session(request)
            .await
            .map_err(Error::session_open)?;
        let auth_after = if inspect_auth {
            Some(
                client
                    .connection
                    .send_request(
                        agent_client_protocol::UntypedMessage::new(
                            "auth/status",
                            serde_json::json!({}),
                        )
                        .map_err(|_| Error::Protocol)?,
                    )
                    .block_task()
                    .await
                    .map_err(|_| Error::Entitlement)?,
            )
        } else {
            None
        };
        let capacity = if let Some(selection) = selection {
            if let Some(validate) = selection.validate {
                validate(&initialization, &session)?;
            }
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                client.configure(&session.session_id, &selection.options, session.config_options.clone()).await.ok()?;
                let mut confirmed = false;
                while let Some(event) = client.incoming.recv().await {
                    match event {
                        client::Incoming::Notification(message) if message.method == "session/update" => {
                            let update: schema::SessionNotification = serde_json::from_value(message.params).ok()?;
                            if update.session_id != session.session_id { continue; }
                            match update.update {
                                schema::SessionUpdate::ConfigOptionUpdate(update) => {
                                    confirmed = selection.options.iter().all(|(id, value)| update.config_options.iter().any(|option| option.id.0.as_ref() == id && matches!(&option.kind, schema::SessionConfigKind::Select(selected) if selected.current_value.0.as_ref() == value)));
                                }
                                schema::SessionUpdate::UsageUpdate(update) if confirmed && update.size > 0 => return i64::try_from(update.size).ok(),
                                _ => {}
                            }
                        }
                        client::Incoming::Request(_, responder) => { responder.respond_with_error(agent_client_protocol::Error::method_not_found()).ok()?; }
                        _ => {}
                    }
                }
                None
            }).await.ok().flatten()
        } else { None };
        Ok(Inspection {
            initialization,
            session,
            auth_before,
            auth_after,
            capacity,
        })
    })
    .await
    .unwrap_or(Err(Error::Protocol));
    let protocol = tokio::time::timeout(std::time::Duration::from_secs(5), client.close()).await;
    let cleanup = process.shutdown().await;
    protocol
        .map_err(|_| Error::Cleanup)?
        .map_err(|_| Error::Protocol)?;
    cleanup.map_err(|_| Error::Cleanup)?;
    result
}

impl Connected {
    async fn close_session(
        &self,
        session: &agent_client_protocol::v1::schema::SessionId,
    ) -> Result<(), Error> {
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.client.close_session(session),
        )
        .await
        .map_err(|_| Error::Cleanup)?
        .map_err(|_| Error::Protocol)
    }

    async fn finish_session(
        self,
        session: &agent_client_protocol::v1::schema::SessionId,
    ) -> Result<(), Error> {
        let result = self.close_session(session).await;
        self.shutdown().await.and(result)
    }

    pub(crate) async fn shutdown(self) -> Result<(), Error> {
        let protocol =
            tokio::time::timeout(std::time::Duration::from_secs(5), self.client.close()).await;
        let process = self.process.shutdown().await;
        protocol
            .map_err(|_| Error::Cleanup)?
            .map_err(|_| Error::Protocol)?;
        process.map_err(|_| Error::Cleanup)
    }
}

impl Host {
    pub(crate) fn new(
        spawn: Spawn,
        runtime: PathBuf,
        policy: crate::tools::context::policy::LeafPolicy,
    ) -> Self {
        Self {
            spawn,
            runtime,
            policy,
        }
    }

    pub(crate) async fn connect(
        &self,
        context: &crate::tools::context::Context,
    ) -> Result<Connected, Error> {
        if !self.spawn.executable.is_absolute()
            || !self.spawn.executable.is_file()
            || !self.spawn.cwd.is_absolute()
            || !self.spawn.cwd.is_dir()
        {
            return Err(Error::Startup);
        }
        let resources = vec![
            format!(
                "{} {}",
                self.spawn.executable.display(),
                self.spawn.args.join(" ")
            )
            .into(),
        ];
        self.policy
            .assert(context, "shell", resources.clone(), resources.clone(), None)
            .await
            .map_err(|_| Error::Permission)?;
        let reservation = self
            .policy
            .reserve(context, "shell", resources, None)
            .await
            .map_err(|_| Error::Permission)?;
        let (process, client) = start(&self.spawn).await?;
        Ok(Connected {
            client,
            process,
            _reservation: reservation,
            _lifetime: self.spawn.lifetime.clone(),
        })
    }

    pub(crate) async fn capacity(
        &self,
        selection: Selection,
        context: &crate::tools::context::Context,
    ) -> Result<i64, Error> {
        let (connection, size, _) = self.prepare(selection, context).await?;
        connection.shutdown().await?;
        Ok(size)
    }

    pub(super) async fn prepare(
        &self,
        selection: Selection,
        context: &crate::tools::context::Context,
    ) -> Result<
        (
            Connected,
            i64,
            agent_client_protocol::v1::schema::InitializeResponse,
        ),
        Error,
    > {
        let mut connection = self.connect(context).await?;
        let operation = async {
            let client = &mut connection.client;
            let result = async {
                use agent_client_protocol::{schema::ProtocolVersion, v1::schema};
                let initialized = client.initialize(schema::InitializeRequest::new(ProtocolVersion::V1)).await.map_err(|_| Error::Protocol)?;
                let session = client.new_session(schema::NewSessionRequest::new(&self.spawn.cwd)).await.map_err(Error::session_open)?;
                if let Some(validate) = selection.validate { validate(&initialized, &session)?; }
                client.configure(&session.session_id, &selection.options, session.config_options).await.map_err(|_| Error::Options)?;
                let mut confirmed = selection.options.is_empty();
                while let Some(event) = client.incoming.recv().await {
                    match event {
                        client::Incoming::Notification(message) if message.method == "session/update" => {
                            let update: schema::SessionNotification = serde_json::from_value(message.params).map_err(|_| Error::Protocol)?;
                            if update.session_id != session.session_id { continue; }
                            match update.update {
                                schema::SessionUpdate::ConfigOptionUpdate(update) => {
                                    confirmed = selection.options.iter().all(|(id, value)| update.config_options.iter().any(|option| option.id.0.as_ref() == id && matches!(&option.kind, schema::SessionConfigKind::Select(selected) if selected.current_value.0.as_ref() == value)));
                                }
                                schema::SessionUpdate::UsageUpdate(update) if confirmed && update.size > 0 => {
                                    let size = i64::try_from(update.size).map_err(|_| Error::Capacity)?;
                                    if initialized.agent_capabilities.session_capabilities.close.is_none() { return Err(Error::Protocol); }
                                    client.close_session(&session.session_id).await.map_err(|_| Error::Protocol)?;
                                    return Ok((size, initialized));
                                },
                                _ => {}
                            }
                        }
                        client::Incoming::Request(_, responder) => { responder.respond_with_error(agent_client_protocol::Error::method_not_found()).map_err(|_| Error::Protocol)?; }
                        _ => {}
                    }
                }
                Err(Error::Capacity)
            }.await;
            result
        };
        let result = tokio::select! {
            _ = context.cancellation.cancelled() => Err(Error::Protocol),
            result = tokio::time::timeout(std::time::Duration::from_secs(30), operation) => result.unwrap_or(Err(Error::Capacity)),
        };
        match result {
            Ok((size, initialized)) => Ok((connection, size, initialized)),
            Err(error) => {
                connection.shutdown().await?;
                Err(error)
            }
        }
    }
}
