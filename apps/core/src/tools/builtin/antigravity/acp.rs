use super::{Error, environment, valid_slug};
use crate::{
    resources::acp,
    tools::context::{Context, policy::LeafPolicy},
};
use agent_client_protocol::v1::schema::{
    InitializeResponse, NewSessionRequest, NewSessionResponse, PromptCapabilities,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_ai::llm;
use ycoding_schema::model;

const SESSION_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false,"agentMode":"","toolPermission":"strict","allowNonWorkspaceAccess":false,"permissions":{"deny":["read_file(*)","write_file(*)","command(*)","unsandboxed(*)","read_url(*)","execute_url(*)","download_url(*)","subagent(*)"],"ask":["mcp(*)"]}}"#;
const DISCOVERY_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false}"#;

#[derive(Clone, Copy)]
pub(crate) struct Launch(());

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
    pub(crate) async fn downstream(
        &self,
        request: &llm::Request,
        current_input_ids: &[ycoding_schema::LosslessString],
    ) -> Option<crate::session::context_pressure::Downstream> {
        let bound = self.0.as_ref()?;
        let selection = selected_options(&bound.selection, &bound.slug).ok()?;
        bound
            .conversation
            .downstream(request, current_input_ids, &selection)
            .await
    }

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
        let host = self.host().await?;
        // Capacity probes also run from Session ingress (`session.compact`,
        // `session.switchModel`) on the thread serving the client connection. The probe owns
        // an `agy acp` process whose I/O tasks stay on the spawning thread, so it runs on the
        // Session's core like the Session's own ACP runs.
        let context = context.clone();
        let key = crate::session::run_coordinator::session_key(&context.session_id).into_owned();
        crate::exec::spawn_pinned(&key, async move {
            host.capacity(selection, &context).await.map_err(acp_error)
        })
        .await
        .unwrap_or(Err(Error::ExecutionFailed))
    }

    pub(crate) async fn model(
        &self,
        selection: &model::Ref,
        slug: &str,
        link: &Arc<()>,
        context: &Context,
        run: &mut Run,
    ) -> Result<(llm::Model, i64, PromptCapabilities), Error> {
        let options = selected_options(selection, slug)?;
        if !run.0.as_ref().is_some_and(|bound| {
            bound.executable == self.executable
                && Arc::ptr_eq(&bound.link, link)
                && bound.agent == context.agent
                && &bound.selection == selection
                && bound.slug == slug
        }) {
            let spawn = spawn(&self.executable).await?;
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
        .with_antigravity(Launch(()))
        .model(options, context, &bound.conversation)
        .await
        .map_err(acp_error)
    }

    async fn host(&self) -> Result<acp::Host, Error> {
        Ok(acp::Host::new(
            spawn(&self.executable).await?,
            self.runtime.clone(),
            self.policy.clone(),
        )
        .with_antigravity(Launch(())))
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

pub(super) async fn verify_subscription_with_capacities(
    executable: &Path,
    models: &[String],
) -> Result<(Tier, std::collections::BTreeMap<String, i64>), Error> {
    let spawn = spawn_discovery(executable).await?;
    let request = NewSessionRequest::new(&spawn.cwd);
    let inspection = acp::discover_capacities(&spawn, request, Some(validate_subscription), models)
        .await
        .map_err(acp_error)?;
    let tier = subscription(&inspection.initialization, &inspection.session).map_err(acp_error)?;
    Ok((tier, inspection.capacities))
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
    let spawn = spawn_discovery(executable).await?;
    let request = NewSessionRequest::new(&spawn.cwd);
    let selection = selection
        .map(|(selection, slug)| selected_options(selection, slug))
        .transpose()?;
    let inspection = acp::discover_with_selection(&spawn, request, selection)
        .await
        .map_err(acp_error)?;
    let tier = subscription(&inspection.initialization, &inspection.session).map_err(acp_error)?;
    Ok((tier, inspection.capacity))
}

async fn spawn(executable: &Path) -> Result<acp::Spawn, Error> {
    spawn_with_settings(executable, SESSION_SETTINGS).await
}

#[cfg(unix)]
pub(crate) async fn spawn_images(executable: &Path) -> Result<acp::Spawn, Error> {
    const IMAGE_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false,"agentMode":"","toolPermission":"strict","allowNonWorkspaceAccess":false,"permissions":{"deny":["read_file(*)","write_file(*)","command(*)","unsandboxed(*)","read_url(*)","execute_url(*)","download_url(*)","subagent(*)","mcp(*)"],"ask":[]}}"#;
    let mut spawn = spawn_with_settings(executable, IMAGE_SETTINGS).await?;
    spawn.args.extend(["--log-file".into(), "/dev/null".into()]);
    Ok(spawn)
}

#[cfg(unix)]
pub(crate) async fn connect_images(
    source: &super::CatalogSource,
    policy: &LeafPolicy,
    context: &Context,
) -> Result<(acp::Connected, PathBuf, PathBuf), acp::Error> {
    let executable = source.executable().await.ok_or(acp::Error::Startup)?;
    let spawn = spawn_images(&executable.path)
        .await
        .map_err(|_| acp::Error::Startup)?;
    let home = spawn
        .environment
        .get("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute() && home.parent().is_some())
        .ok_or(acp::Error::Startup)?;
    let launch = Some(Launch(()));
    let check = async {
        let policy = policy.clone();
        let owner = context.clone();
        let path = spawn.executable.clone();
        let args = spawn.args.clone();
        crate::exec::spawn_read_blocking(move || {
            acp::Host::check_launch(&policy, &owner, &path, &args, launch)
        })
        .await
        .map_err(|_| acp::Error::Permission)??;
        if source.executable().await.as_ref() != Some(&executable) {
            return Err(acp::Error::Startup);
        }
        if !context.is_current().await || context.cancellation.is_cancelled() {
            return Err(acp::Error::Permission);
        }
        Ok(())
    };
    let connection = acp::Host::launch(&spawn, policy, context, launch, check).await?;
    Ok((connection, spawn.cwd, home))
}

async fn spawn_discovery(executable: &Path) -> Result<acp::Spawn, Error> {
    spawn_with_settings(executable, DISCOVERY_SETTINGS).await
}

fn launch_args(settings: &str) -> Vec<String> {
    [
        "--settings",
        settings,
        "acp",
        "--disable-telemetry",
        "--include-default-customizations=false",
    ]
    .map(str::to_owned)
    .into()
}

pub(crate) fn check_launch(
    policy: &LeafPolicy,
    context: &Context,
    executable: &Path,
) -> Result<(), Error> {
    acp::Host::check_launch(
        policy,
        context,
        executable,
        &launch_args(SESSION_SETTINGS),
        Some(Launch(())),
    )
    .map_err(acp_error)
}

async fn spawn_with_settings(executable: &Path, settings: &str) -> Result<acp::Spawn, Error> {
    let (cwd, lifetime): (PathBuf, Option<Arc<dyn Send + Sync>>) =
        crate::exec::spawn_blocking(move || {
            let scratch = Arc::new(crate::resources::downstream::IsolatedWorkspace::new(
                "ycoding-antigravity-",
            )?);
            let dir = scratch.path().to_owned();
            Ok::<_, std::io::Error>((dir, Some(scratch as Arc<dyn Send + Sync>)))
        })
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(Error::ConfinementUnavailable)?;
    Ok(acp::Spawn {
        executable: executable.to_owned(),
        args: launch_args(settings),
        cwd,
        environment: environment().collect(),
        lifetime,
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

pub(crate) fn validate_subscription(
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

#[cfg(all(test, unix))]
mod real_metadata_test {
    use super::*;
    use agent_client_protocol::{schema::ProtocolVersion, v1::schema};

    #[compio::test]
    #[ignore = "requires the signed-in official Antigravity CLI"]
    async fn real_neon_low_metadata_capacity() {
        let executable = super::super::executable(&std::env::var_os("PATH").unwrap())
            .expect("official CLI unavailable");
        let spawn = spawn(&executable).await.expect("sandbox unavailable");
        let mut command = compio::process::Command::new(&spawn.executable);
        command
            .args(&spawn.args)
            .current_dir(&spawn.cwd)
            .env_clear()
            .envs(&spawn.environment);
        let (process, input, output) = acp::process::Process::spawn(&mut command)
            .await
            .expect("CLI launch failed");
        let transport = agent_client_protocol::ByteStreams::new(
            acp::client::PipeWriter::new(input),
            acp::client::LimitedRead::new(acp::client::PipeReader::new(output)),
        );
        let mut client = acp::client::Client::open(transport)
            .await
            .expect("ACP connection failed");
        let result = crate::exec::timeout(std::time::Duration::from_secs(30), async {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn spawn_uses_isolated_workspace_and_denies_native_tools() {
        let executable = Path::new("/usr/local/bin/agy");
        let launched = spawn(executable).await.unwrap();
        assert!(launched.cwd.is_absolute());
        assert!(launched.cwd.is_dir());
        assert!(launched.lifetime.is_some());
        assert_eq!(
            launched.args,
            vec![
                "--settings",
                SESSION_SETTINGS,
                "acp",
                "--disable-telemetry",
                "--include-default-customizations=false",
            ]
        );
        assert!(!launched.args.iter().any(|arg| arg == "--sandbox"));
        let settings: serde_json::Value = serde_json::from_str(&launched.args[1]).unwrap();
        assert_eq!(settings["modelProvider"], "");
        assert_eq!(settings["useG1Credits"], false);
        assert_eq!(settings["agentMode"], "");
        assert_eq!(settings["toolPermission"], "strict");
        assert_eq!(settings["allowNonWorkspaceAccess"], false);
        assert!(settings["permissions"].get("allow").is_none());
        assert_eq!(
            settings["permissions"]["deny"],
            serde_json::json!([
                "read_file(*)",
                "write_file(*)",
                "command(*)",
                "unsandboxed(*)",
                "read_url(*)",
                "execute_url(*)",
                "download_url(*)",
                "subagent(*)",
            ])
        );
        assert_eq!(
            settings["permissions"]["ask"],
            serde_json::json!(["mcp(*)"])
        );
    }

    #[compio::test]
    async fn spawn_discovery_uses_minimal_settings_without_native_tool_allows() {
        let executable = Path::new("/usr/local/bin/agy");
        let launched = spawn_discovery(executable).await.unwrap();
        assert!(launched.cwd.is_absolute());
        assert!(launched.cwd.is_dir());
        assert!(launched.lifetime.is_some());
        assert_eq!(
            launched.args,
            vec![
                "--settings",
                DISCOVERY_SETTINGS,
                "acp",
                "--disable-telemetry",
                "--include-default-customizations=false",
            ]
        );
        assert!(!launched.args[1].contains("permissions"));
        assert!(!launched.args[1].contains("allow"));
    }
}
