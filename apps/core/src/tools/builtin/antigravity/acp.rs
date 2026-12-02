use super::{Error, environment, valid_slug};
use crate::{
    resources::acp,
    tools::context::{Context, policy::LeafPolicy},
};
use agent_client_protocol::v1::schema::{
    InitializeResponse, NewSessionRequest, NewSessionResponse,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use ycoding_ai::llm;
use ycoding_schema::{model, session};

const SESSION_SETTINGS: &str = r#"{"modelProvider":"","useG1Credits":false,"toolPermission":"strict","permissions":{"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","download_url(*)"],"ask":["mcp(*)"]}}"#;

#[derive(Clone)]
pub(crate) struct Host {
    executable: PathBuf,
    runtime: PathBuf,
    policy: LeafPolicy,
    active: Arc<Mutex<HashMap<session::Id, Bound>>>,
}

struct Bound {
    agent: ycoding_schema::agent::Id,
    selection: model::Ref,
    slug: String,
    host: acp::Host,
}

pub(crate) struct Run {
    active: Arc<Mutex<HashMap<session::Id, Bound>>>,
    session: session::Id,
}

impl Drop for Run {
    fn drop(&mut self) {
        let bound = self
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.session);
        drop(bound);
    }
}

impl Host {
    pub(crate) fn new(executable: PathBuf, runtime: PathBuf, policy: LeafPolicy) -> Self {
        Self {
            executable,
            runtime,
            policy,
            active: Default::default(),
        }
    }

    pub(crate) fn run(&self, session: &session::Id) -> Run {
        Run {
            active: self.active.clone(),
            session: session.clone(),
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
        context: &Context,
    ) -> Result<(llm::Model, i64), Error> {
        let options = selected_options(selection, slug)?;
        let (host, replaced) = {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(bound) = active.get(&context.session_id)
                && bound.agent == context.agent
                && &bound.selection == selection
                && bound.slug == slug
            {
                (bound.host.clone(), None)
            } else {
                let host = self.host()?;
                let replaced = active.insert(
                    context.session_id.clone(),
                    Bound {
                        agent: context.agent.clone(),
                        selection: selection.clone(),
                        slug: slug.to_owned(),
                        host: host.clone(),
                    },
                );
                (host, replaced)
            }
        };
        drop(replaced);
        host.model(options, context).await.map_err(acp_error)
    }

    fn host(&self) -> Result<acp::Host, Error> {
        Ok(acp::Host::new(
            spawn(&self.executable)?,
            self.runtime.clone(),
            self.policy.clone(),
        ))
    }
}

pub(super) async fn verify_subscription(executable: &Path) -> Result<(), Error> {
    let spawn = spawn(executable)?;
    let request = NewSessionRequest::new(&spawn.cwd);
    let inspection = acp::discover(&spawn, request, false)
        .await
        .map_err(acp_error)?;
    validate_subscription(&inspection.initialization, &inspection.session).map_err(acp_error)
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
        == Some(true)
        && matches!(tier, Some("g1-pro-tier" | "g1-ultra-tier"))
    {
        Ok(())
    } else {
        Err(acp::Error::Entitlement)
    }
}

fn acp_error(cause: acp::Error) -> Error {
    match cause {
        acp::Error::Startup => Error::AcpStartup,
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
