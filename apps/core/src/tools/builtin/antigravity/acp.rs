use super::{Error, environment, valid_slug};
use crate::{
    resources::acp,
    tools::context::{Context, policy::LeafPolicy},
};
use agent_client_protocol::v1::schema::{
    InitializeResponse, NewSessionRequest, NewSessionResponse,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_ai::llm;
use ycoding_schema::model;

const SESSION_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false,"toolPermission":"strict","permissions":{"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","download_url(*)"],"ask":["mcp(*)"]}}"#;

#[derive(Clone)]
pub(crate) struct Host {
    executable: PathBuf,
    runtime: PathBuf,
    policy: LeafPolicy,
}

struct Bound {
    executable: PathBuf,
    link: Arc<()>,
    agent: ycoding_schema::agent::Id,
    selection: model::Ref,
    slug: String,
    spawn: acp::Spawn,
    conversation: acp::Conversation,
}

#[derive(Default)]
pub(crate) struct Run(Option<Bound>);

impl Run {
    pub(crate) async fn cancel(&mut self) {
        if let Some(bound) = self.0.take() {
            bound.conversation.cancel().await;
        }
    }
}

impl Host {
    pub(crate) fn new(executable: PathBuf, runtime: PathBuf, policy: LeafPolicy) -> Self {
        Self {
            executable,
            runtime,
            policy,
        }
    }

    pub(crate) async fn capacity(
        &self,
        selection: &model::Ref,
        slug: &str,
        context: &Context,
    ) -> Result<i64, Error> {
        let selection = selected_options(selection, slug)?;
        let host = self.host()?;
        host.capacity(selection, context).await.map_err(acp_error)
    }

    pub(crate) async fn model(
        &self,
        selection: &model::Ref,
        slug: &str,
        link: &Arc<()>,
        context: &Context,
        run: &mut Run,
    ) -> Result<(llm::Model, i64), Error> {
        let options = selected_options(selection, slug)?;
        if !run.0.as_ref().is_some_and(|bound| {
            bound.executable == self.executable
                && Arc::ptr_eq(&bound.link, link)
                && bound.agent == context.agent
                && &bound.selection == selection
                && bound.slug == slug
        }) {
            let spawn = spawn(&self.executable)?;
            run.cancel().await;
            run.0 = Some(Bound {
                executable: self.executable.clone(),
                link: link.clone(),
                agent: context.agent.clone(),
                selection: selection.clone(),
                slug: slug.to_owned(),
                spawn,
                conversation: acp::Conversation::default(),
            });
        }
        let bound = run.0.as_ref().expect("bound Antigravity run");
        acp::Host::new(
            bound.spawn.clone(),
            self.runtime.clone(),
            self.policy.clone(),
        )
        .model(options, context, &bound.conversation)
        .await
        .map_err(acp_error)
    }

    fn host(&self) -> Result<acp::Host, Error> {
        Ok(acp::Host::new(
            spawn(&self.executable)?,
            self.runtime.clone(),
            self.policy.clone(),
        ))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tier {
    Pro,
    Ultra,
}

pub(super) async fn verify_subscription(executable: &Path) -> Result<Tier, Error> {
    inspect(executable, None).await.map(|(tier, _)| tier)
}

pub(super) async fn verify_selection(
    executable: &Path,
    selection: Option<(&model::Ref, &str)>,
) -> Result<Option<i64>, Error> {
    inspect(executable, selection)
        .await
        .map(|(_, capacity)| capacity)
}

async fn inspect(
    executable: &Path,
    selection: Option<(&model::Ref, &str)>,
) -> Result<(Tier, Option<i64>), Error> {
    let spawn = spawn(executable)?;
    let request = NewSessionRequest::new(&spawn.cwd);
    let selection = selection
        .map(|(selection, slug)| selected_options(selection, slug))
        .transpose()?;
    let inspection = acp::discover_with_selection(&spawn, request, false, selection)
        .await
        .map_err(acp_error)?;
    let tier = subscription(&inspection.initialization, &inspection.session).map_err(acp_error)?;
    Ok((tier, inspection.capacity))
}

fn spawn(executable: &Path) -> Result<acp::Spawn, Error> {
    let scratch = Arc::new(Scratch::new()?);
    Ok(acp::Spawn {
        executable: executable.to_owned(),
        args: [
            "--settings",
            SESSION_SETTINGS,
            "acp",
            "--sandbox",
            "--disable-telemetry",
            "--include-default-customizations=false",
        ]
        .map(str::to_owned)
        .into(),
        cwd: scratch.0.clone(),
        environment: environment().collect(),
        lifetime: Some(scratch),
    })
}

fn selected_options(selection: &model::Ref, slug: &str) -> Result<acp::Selection, Error> {
    if !valid_slug(slug) {
        return Err(Error::InvalidSelection);
    }
    let model = selection
        .id
        .as_str()
        .filter(|value| valid_slug(value))
        .ok_or(Error::InvalidSelection)?;
    let mut options = vec![("model".to_owned(), model.to_owned())];
    if let Some(variant) = &selection.variant {
        let variant = variant
            .as_str()
            .filter(|value| valid_slug(value))
            .ok_or(Error::InvalidSelection)?;
        options.push(("thought_level".to_owned(), variant.to_owned()));
    }
    Ok(acp::Selection {
        options,
        validate: Some(validate_subscription),
    })
}

fn validate_subscription(
    initialized: &InitializeResponse,
    opened: &NewSessionResponse,
) -> Result<(), acp::Error> {
    subscription(initialized, opened).map(|_| ())
}

fn subscription(
    initialized: &InitializeResponse,
    opened: &NewSessionResponse,
) -> Result<Tier, acp::Error> {
    let capability = initialized
        .agent_capabilities
        .meta
        .as_ref()
        .and_then(|meta| meta.get("antigravity"));
    let tier = opened
        .meta
        .as_ref()
        .and_then(|meta| meta.get("antigravity"))
        .and_then(|meta| meta.pointer("/tier/id"))
        .and_then(serde_json::Value::as_str);
    if capability
        .and_then(|meta| meta.get("tier"))
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err(acp::Error::Entitlement);
    }
    match tier {
        Some("g1-pro-tier") => Ok(Tier::Pro),
        Some("g1-ultra-tier") => Ok(Tier::Ultra),
        _ => Err(acp::Error::Entitlement),
    }
}

fn acp_error(cause: acp::Error) -> Error {
    match cause {
        acp::Error::Startup => Error::AcpStartup,
        acp::Error::AuthenticationRequired => Error::AuthenticationRequired,
        acp::Error::Permission => Error::AcpPermission,
        acp::Error::Protocol => Error::AcpProtocol,
        acp::Error::Options => Error::AcpSelection,
        acp::Error::Capacity => Error::AcpCapacity,
        acp::Error::Cleanup => Error::AcpCleanup,
        acp::Error::Entitlement => Error::SubscriptionRequired,
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, Error> {
        use ring::rand::SecureRandom;
        let mut bytes = [0; 16];
        ring::rand::SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| Error::ConfinementUnavailable)?;
        let root = std::env::temp_dir()
            .canonicalize()
            .map_err(|_| Error::ConfinementUnavailable)?;
        let path = root.join(format!(
            "ycoding-antigravity-{:032x}",
            u128::from_be_bytes(bytes)
        ));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&path)
            .map_err(|_| Error::ConfinementUnavailable)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(all(test, unix))]
mod real_metadata_test {
    use super::*;
    use agent_client_protocol::{schema::ProtocolVersion, v1::schema};
    use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

    #[tokio::test]
    #[ignore = "requires the signed-in official Antigravity CLI"]
    async fn real_neon_low_metadata_capacity() {
        let executable = super::super::executable(&std::env::var_os("PATH").unwrap())
            .expect("official CLI unavailable");
        let spawn = spawn(&executable).expect("sandbox unavailable");
        let mut command = tokio::process::Command::new(&spawn.executable);
        command
            .args(&spawn.args)
            .current_dir(&spawn.cwd)
            .env_clear()
            .envs(&spawn.environment);
        let (process, input, output) = acp::process::Process::spawn(&mut command)
            .await
            .expect("CLI launch failed");
        let transport = agent_client_protocol::ByteStreams::new(
            input.compat_write(),
            acp::client::LimitedRead::new(output).compat(),
        );
        let mut client = acp::client::Client::open(transport)
            .await
            .expect("ACP connection failed");
        let result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let initialization = client
                .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
                .await
                .map_err(|_| "initialize")?;
            let session = client
                .new_session(schema::NewSessionRequest::new(&spawn.cwd))
                .await
                .map_err(|_| "new_session")?;
            validate_subscription(&initialization, &session).map_err(|_| "subscription")?;
            let options = vec![
                ("model".to_owned(), "gemini-4-neon".to_owned()),
                ("thought_level".to_owned(), "low".to_owned()),
            ];
            client
                .configure(&session.session_id, &options, session.config_options)
                .await
                .map_err(|_| "configure")?;
            let mut confirmed = false;
            while let Some(event) = client.incoming.recv().await {
                match event {
                    acp::client::Incoming::Notification(message) if message.method == "session/update" => {
                        let update: schema::SessionNotification = serde_json::from_value(message.params)
                            .map_err(|_| "notification")?;
                        if update.session_id != session.session_id { continue; }
                        match update.update {
                            schema::SessionUpdate::ConfigOptionUpdate(update) => {
                                confirmed = options.iter().all(|(id, value)| update.config_options.iter().any(|option| option.id.0.as_ref() == id && matches!(&option.kind, schema::SessionConfigKind::Select(selected) if selected.current_value.0.as_ref() == value)));
                            }
                            schema::SessionUpdate::UsageUpdate(update) if confirmed && update.size > 0 => {
                                if initialization.agent_capabilities.session_capabilities.close.is_none() { return Err("close_unsupported"); }
                                client.connection.send_request(schema::CloseSessionRequest::new(session.session_id)).block_task().await.map_err(|_| "close_session")?;
                                return Ok(update.size);
                            }
                            _ => {}
                        }
                    }
                    acp::client::Incoming::Request(_, responder) => {
                        (*responder)
                            .respond_with_error(agent_client_protocol::Error::method_not_found())
                            .map_err(|_| "unexpected_request")?;
                    }
                    _ => {}
                }
            }
            Err("capacity")
        }).await.unwrap_or(Err("timeout"));
        let closed = client.close().await;
        let shutdown = process.shutdown().await;
        closed.expect("ACP close failed");
        shutdown.expect("CLI shutdown failed");
        match result {
            Ok(size) => println!("phase=capacity model=gemini-4-neon variant=low capacity={size}"),
            Err(phase) => panic!("phase={phase} model=gemini-4-neon variant=low"),
        }
    }
}
