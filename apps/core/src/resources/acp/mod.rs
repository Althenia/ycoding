pub(crate) mod client;
#[cfg(unix)]
pub(crate) mod images;
mod language;
pub(crate) use language::{PROMPT_CONTEXT, awaits_reply, current_user_prompt};
pub(crate) mod process;

pub(crate) use language::Conversation;

use futures_util::FutureExt;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

#[derive(Clone)]
pub(crate) struct Spawn {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub environment: BTreeMap<String, String>,
    pub lifetime: Option<Arc<dyn Send + Sync>>,
}

#[cfg(unix)]
impl Spawn {
    pub(super) fn restricted_for_text_only(&self) -> Self {
        const TEXT_ONLY_PERMISSIONS: &str = r#"{"deny":["read_file(*)","write_file(*)","command(*)","unsandboxed(*)","read_url(*)","execute_url(*)","download_url(*)","subagent(*)","mcp(*)"]}"#;
        let mut restricted = self.clone();
        let mut index = 0;
        while index + 1 < restricted.args.len() {
            if restricted.args[index] == "--settings" {
                let permissions: serde_json::Value =
                    serde_json::from_str(TEXT_ONLY_PERMISSIONS).expect("valid text-only settings");
                let mut map =
                    serde_json::from_str::<serde_json::Value>(&restricted.args[index + 1])
                        .ok()
                        .and_then(|value| value.as_object().cloned())
                        .unwrap_or_else(|| {
                            let mut base = serde_json::Map::new();
                            base.insert(
                                "modelProvider".into(),
                                serde_json::Value::String(String::new()),
                            );
                            base.insert("useG1Credits".into(), serde_json::Value::Bool(false));
                            base
                        });
                map.insert("agentMode".into(), serde_json::Value::String(String::new()));
                map.insert(
                    "toolPermission".into(),
                    serde_json::Value::String("strict".into()),
                );
                map.insert(
                    "allowNonWorkspaceAccess".into(),
                    serde_json::Value::Bool(false),
                );
                map.insert("permissions".into(), permissions);
                restricted.args[index + 1] = serde_json::Value::Object(map).to_string();
                index += 2;
            } else {
                index += 1;
            }
        }
        restricted
    }
}

pub(crate) type SessionValidator = fn(
    &agent_client_protocol::v1::schema::InitializeResponse,
    &agent_client_protocol::v1::schema::NewSessionResponse,
) -> Result<(), Error>;

#[derive(Clone, Default)]
pub(crate) struct Selection {
    pub options: Vec<(String, String)>,
    pub validate: Option<SessionValidator>,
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
    provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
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
    pub capacity: Option<i64>,
}

pub(crate) struct ClaudeInspection {
    pub session: agent_client_protocol::v1::schema::NewSessionResponse,
    pub efforts: BTreeMap<String, Vec<String>>,
}

pub(crate) struct CapacityInspection {
    pub initialization: agent_client_protocol::v1::schema::InitializeResponse,
    pub session: agent_client_protocol::v1::schema::NewSessionResponse,
    pub capacities: BTreeMap<String, i64>,
}

async fn launchable(spawn: &Spawn) -> bool {
    spawn.executable.is_absolute()
        && spawn.cwd.is_absolute()
        && crate::exec::fs::metadata(&spawn.executable)
            .await
            .is_ok_and(|metadata| metadata.is_file())
        && crate::exec::fs::metadata(&spawn.cwd)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
}

async fn start(spawn: &Spawn) -> Result<(process::Process, client::Client), Error> {
    if !launchable(spawn).await {
        return Err(Error::Startup);
    }
    let mut command = compio::process::Command::new(&spawn.executable);
    command
        .args(&spawn.args)
        .current_dir(&spawn.cwd)
        .env_clear()
        .envs(&spawn.environment);
    let (process, input, output) = process::Process::spawn(&mut command)
        .await
        .map_err(|_| Error::Startup)?;
    let transport = agent_client_protocol::ByteStreams::new(
        client::PipeWriter::new(input),
        client::LimitedRead::new(client::PipeReader::new(output)),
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

const CAPACITY_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

fn selected_option<'a>(
    options: &'a [agent_client_protocol::v1::schema::SessionConfigOption],
    id: &str,
) -> Option<&'a str> {
    options.iter().find_map(|option| {
        if option.id.0.as_ref() != id {
            return None;
        }
        match &option.kind {
            agent_client_protocol::v1::schema::SessionConfigKind::Select(selected) => {
                Some(selected.current_value.0.as_ref())
            }
            _ => None,
        }
    })
}

fn select_values(
    options: &[agent_client_protocol::v1::schema::SessionConfigOption],
    id: &str,
) -> Vec<String> {
    use agent_client_protocol::v1::schema::{SessionConfigKind, SessionConfigSelectOptions};
    options
        .iter()
        .find(|option| option.id.0.as_ref() == id)
        .and_then(|option| match &option.kind {
            SessionConfigKind::Select(select) => Some(match &select.options {
                SessionConfigSelectOptions::Ungrouped(items) => items
                    .iter()
                    .map(|item| item.value.0.as_ref().to_owned())
                    .collect(),
                SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| group.options.iter())
                    .map(|item| item.value.0.as_ref().to_owned())
                    .collect(),
                _ => Vec::new(),
            }),
            _ => None,
        })
        .unwrap_or_default()
}

fn options_confirmed(
    expected: &[(String, String)],
    actual: &[agent_client_protocol::v1::schema::SessionConfigOption],
) -> bool {
    expected
        .iter()
        .all(|(id, value)| selected_option(actual, id) == Some(value.as_str()))
}

struct CapacityObserver<'a> {
    session_id: &'a str,
    options: &'a [(String, String)],
    target_model: Option<&'a str>,
    model_changed: bool,
    confirmed: bool,
    model_confirmed: bool,
    initial_size: Option<i64>,
    post_model_size: Option<i64>,
}

impl<'a> CapacityObserver<'a> {
    fn new(
        session: &'a agent_client_protocol::v1::schema::NewSessionResponse,
        options: &'a [(String, String)],
    ) -> Self {
        let initial_model = session
            .config_options
            .as_deref()
            .and_then(|config| selected_option(config, "model"));
        Self::with_state(session.session_id.0.as_ref(), initial_model, None, options)
    }

    fn with_state(
        session_id: &'a str,
        initial_model: Option<&'a str>,
        initial_size: Option<i64>,
        options: &'a [(String, String)],
    ) -> Self {
        let target_model = options
            .iter()
            .find(|(id, _)| id == "model")
            .map(|(_, value)| value.as_str());
        let model_changed = target_model.is_some() && initial_model != target_model;
        Self {
            session_id,
            options,
            target_model,
            model_changed,
            confirmed: options.is_empty(),
            model_confirmed: !model_changed || target_model.is_none(),
            initial_size,
            post_model_size: None,
        }
    }

    fn handle(&mut self, event: client::Incoming) -> Result<(), Error> {
        use agent_client_protocol::v1::schema;
        match event {
            client::Incoming::Notification(message) if message.method == "session/update" => {
                if message.params["sessionId"].as_str() != Some(self.session_id) {
                    return Ok(());
                }
                match message.params["update"]["sessionUpdate"].as_str() {
                    Some("config_option_update") => {
                        let update: schema::SessionNotification =
                            serde_json::from_value(message.params).map_err(|_| Error::Protocol)?;
                        if let schema::SessionUpdate::ConfigOptionUpdate(update) = update.update {
                            self.confirmed =
                                options_confirmed(self.options, &update.config_options);
                            if let Some(target) = self.target_model {
                                self.model_confirmed =
                                    selected_option(&update.config_options, "model")
                                        == Some(target);
                            }
                        }
                    }
                    Some("usage_update") => {
                        if let Some((_, size)) = language::context_counts(&message.params["update"])
                        {
                            let size = (size > 0).then_some(size as i64);
                            if self.model_confirmed {
                                self.post_model_size = size;
                                if size.is_none() {
                                    self.initial_size = None;
                                }
                            } else {
                                self.initial_size = size;
                            }
                        }
                    }
                    _ => {}
                }
            }
            client::Incoming::Request(_, responder) => {
                (*responder)
                    .respond_with_error(agent_client_protocol::Error::method_not_found())
                    .map_err(|_| Error::Protocol)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn drain(&mut self, client: &mut client::Client) -> Result<(), Error> {
        while let Ok(event) = client.incoming.try_recv() {
            self.handle(event)?;
        }
        Ok(())
    }

    fn ready(&self) -> Option<i64> {
        if !self.confirmed {
            return None;
        }
        if let Some(size) = self.post_model_size {
            return Some(size);
        }
        if !self.model_changed {
            return self.initial_size;
        }
        None
    }

    fn needs_settle(&self) -> bool {
        self.confirmed
            && self.model_changed
            && self.post_model_size.is_none()
            && self.initial_size.is_some()
    }
}

async fn observe_capacity(
    client: &mut client::Client,
    session: &agent_client_protocol::v1::schema::NewSessionResponse,
    options: &[(String, String)],
) -> Result<i64, Error> {
    observe_capacity_with(client, CapacityObserver::new(session, options)).await
}

async fn observe_capacity_with(
    client: &mut client::Client,
    mut observer: CapacityObserver<'_>,
) -> Result<i64, Error> {
    let mut settle_until: Option<std::time::Instant> = None;
    loop {
        if observer.confirmed {
            observer.drain(client)?;
            if let Some(size) = observer.ready() {
                return Ok(size);
            }
            if observer.needs_settle() {
                settle_until.get_or_insert_with(|| std::time::Instant::now() + CAPACITY_SETTLE);
            } else {
                settle_until = None;
            }
        } else {
            settle_until = None;
        }
        let event = match settle_until {
            Some(deadline) => match crate::exec::timeout_at(deadline, client.incoming.recv()).await
            {
                Ok(event) => event,
                Err(_) => {
                    observer.drain(client)?;
                    if let Some(size) = observer.ready() {
                        return Ok(size);
                    }
                    if observer.needs_settle()
                        && let Some(size) = observer.initial_size
                    {
                        return Ok(size);
                    }
                    settle_until = None;
                    continue;
                }
            },
            None => client.incoming.recv().await,
        };
        let Some(event) = event else {
            return Err(Error::Capacity);
        };
        observer.handle(event)?;
    }
}

pub(crate) async fn discover_with_selection(
    spawn: &Spawn,
    request: agent_client_protocol::v1::schema::NewSessionRequest,
    selection: Option<Selection>,
) -> Result<Inspection, Error> {
    if request.cwd != spawn.cwd || !request.mcp_servers.is_empty() {
        return Err(Error::Options);
    }
    let (process, mut client) = start(spawn).await?;
    let result = crate::exec::timeout(std::time::Duration::from_secs(30), async {
        use agent_client_protocol::{schema::ProtocolVersion, v1::schema};
        let initialization = client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .map_err(|_| Error::Protocol)?;
        let session = client
            .new_session(request)
            .await
            .map_err(Error::session_open)?;
        let capacity = if let Some(selection) = selection {
            if let Some(validate) = selection.validate {
                validate(&initialization, &session)?;
            }
            crate::exec::timeout(std::time::Duration::from_secs(5), async {
                client
                    .configure(
                        &session.session_id,
                        &selection.options,
                        session.config_options.clone(),
                    )
                    .await
                    .ok()?;
                observe_capacity(&mut client, &session, &selection.options)
                    .await
                    .ok()
            })
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        if initialization
            .agent_capabilities
            .session_capabilities
            .close
            .is_some()
        {
            client
                .close_session(&session.session_id)
                .await
                .map_err(|_| Error::Protocol)?;
        }
        Ok(Inspection {
            initialization,
            session,
            capacity,
        })
    })
    .await
    .unwrap_or(Err(Error::Protocol));
    let protocol = crate::exec::timeout(std::time::Duration::from_secs(5), client.close()).await;
    let cleanup = process.shutdown().await;
    let inspection = result?;
    protocol
        .map_err(|_| Error::Cleanup)?
        .map_err(|_| Error::Protocol)?;
    cleanup.map_err(|_| Error::Cleanup)?;
    Ok(inspection)
}

pub(crate) async fn discover_claude<F>(
    spawn: &Spawn,
    request: agent_client_protocol::v1::schema::NewSessionRequest,
    targets: F,
) -> Result<ClaudeInspection, Error>
where
    F: FnOnce(
        &agent_client_protocol::v1::schema::InitializeResponse,
        &agent_client_protocol::v1::schema::NewSessionResponse,
        Option<&serde_json::Value>,
        Option<&serde_json::Value>,
    ) -> Result<Vec<String>, Error>,
{
    if request.cwd != spawn.cwd || !request.mcp_servers.is_empty() {
        return Err(Error::Options);
    }
    let (process, client) = start(spawn).await?;
    let result = crate::exec::timeout(std::time::Duration::from_secs(30), async {
        use agent_client_protocol::{schema::ProtocolVersion, v1::schema};
        let initialization = client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .map_err(|_| Error::Protocol)?;
        let auth_before = Some(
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
        );
        let session = client
            .new_session(request)
            .await
            .map_err(Error::session_open)?;
        let auth_after = Some(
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
        );
        let probe_models = targets(
            &initialization,
            &session,
            auth_before.as_ref(),
            auth_after.as_ref(),
        )?;
        let mut efforts = BTreeMap::new();
        if let Some(config) = session.config_options.as_deref()
            && let Some(current) = selected_option(config, "model")
        {
            efforts.insert(current.to_owned(), select_values(config, "effort"));
        }
        for target in probe_models {
            if efforts.contains_key(&target) {
                continue;
            }
            if client.is_closed() {
                break;
            }
            let options = [("model".to_owned(), target.clone())];
            if let Ok(Ok(updated)) = crate::exec::timeout(
                std::time::Duration::from_secs(3),
                client.configure(&session.session_id, &options, None),
            )
            .await
            {
                efforts.insert(target, select_values(&updated, "effort"));
            }
        }
        if !client.is_closed()
            && initialization
                .agent_capabilities
                .session_capabilities
                .close
                .is_some()
        {
            client
                .close_session(&session.session_id)
                .await
                .map_err(|_| Error::Protocol)?;
        }
        Ok(ClaudeInspection { session, efforts })
    })
    .await
    .unwrap_or(Err(Error::Protocol));
    let protocol = crate::exec::timeout(std::time::Duration::from_secs(5), client.close()).await;
    let cleanup = process.shutdown().await;
    let inspection = result?;
    protocol
        .map_err(|_| Error::Cleanup)?
        .map_err(|_| Error::Protocol)?;
    cleanup.map_err(|_| Error::Cleanup)?;
    Ok(inspection)
}

pub(crate) async fn discover_capacities(
    spawn: &Spawn,
    request: agent_client_protocol::v1::schema::NewSessionRequest,
    validate: Option<SessionValidator>,
    models: &[String],
) -> Result<CapacityInspection, Error> {
    if request.cwd != spawn.cwd || !request.mcp_servers.is_empty() {
        return Err(Error::Options);
    }
    let (process, mut client) = start(spawn).await?;
    let result = crate::exec::timeout(std::time::Duration::from_secs(30), async {
        use agent_client_protocol::{schema::ProtocolVersion, v1::schema};
        let initialization = client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .map_err(|_| Error::Protocol)?;
        let session = client
            .new_session(request)
            .await
            .map_err(Error::session_open)?;
        if let Some(validate) = validate {
            validate(&initialization, &session)?;
        }
        let mut current_model = session
            .config_options
            .as_deref()
            .and_then(|config| selected_option(config, "model"))
            .map(str::to_owned);
        let mut ordered = Vec::new();
        if let Some(initial) = &current_model
            && models.iter().any(|model| model == initial)
        {
            ordered.push(initial.clone());
        }
        for model in models {
            if !ordered.iter().any(|existing| existing == model) {
                ordered.push(model.clone());
            }
        }
        let mut capacities = BTreeMap::new();
        let _ = crate::exec::timeout(std::time::Duration::from_secs(12), async {
            let mut last_size: Option<i64> = None;
            for model in ordered {
                if client.is_closed() {
                    break;
                }
                if current_model.as_deref() == Some(model.as_str()) {
                    let observer = CapacityObserver::with_state(
                        session.session_id.0.as_ref(),
                        current_model.as_deref(),
                        last_size,
                        &[],
                    );
                    if let Ok(Ok(size)) = crate::exec::timeout(
                        std::time::Duration::from_secs(2),
                        observe_capacity_with(&mut client, observer),
                    )
                    .await
                    {
                        capacities.insert(model, size);
                        last_size = Some(size);
                    }
                    continue;
                }
                let options = [("model".to_owned(), model.clone())];
                let configured = crate::exec::timeout(
                    std::time::Duration::from_secs(2),
                    client.configure(&session.session_id, &options, None),
                )
                .await;
                if !matches!(configured, Ok(Ok(_))) {
                    current_model = None;
                    last_size = None;
                    continue;
                }
                let observer = CapacityObserver::with_state(
                    session.session_id.0.as_ref(),
                    current_model.as_deref(),
                    last_size,
                    &options,
                );
                let observed = crate::exec::timeout(
                    std::time::Duration::from_secs(2),
                    observe_capacity_with(&mut client, observer),
                )
                .await;
                current_model = Some(model.clone());
                match observed {
                    Ok(Ok(size)) => {
                        capacities.insert(model, size);
                        last_size = Some(size);
                    }
                    _ => {
                        last_size = None;
                    }
                }
            }
        })
        .await;
        if !client.is_closed()
            && initialization
                .agent_capabilities
                .session_capabilities
                .close
                .is_some()
        {
            client
                .close_session(&session.session_id)
                .await
                .map_err(|_| Error::Protocol)?;
        }
        Ok(CapacityInspection {
            initialization,
            session,
            capacities,
        })
    })
    .await
    .unwrap_or(Err(Error::Protocol));
    let protocol = crate::exec::timeout(std::time::Duration::from_secs(5), client.close()).await;
    let cleanup = process.shutdown().await;
    let inspection = result?;
    protocol
        .map_err(|_| Error::Cleanup)?
        .map_err(|_| Error::Protocol)?;
    cleanup.map_err(|_| Error::Cleanup)?;
    Ok(inspection)
}

impl Connected {
    async fn close_session(
        &self,
        session: &agent_client_protocol::v1::schema::SessionId,
    ) -> Result<(), Error> {
        crate::exec::timeout(
            std::time::Duration::from_secs(2),
            self.client.close_session(session),
        )
        .await
        .map_err(|_| Error::Cleanup)?
        .map_err(|_| Error::Protocol)
    }

    pub(crate) async fn shutdown(self) -> Result<(), Error> {
        let protocol =
            crate::exec::timeout(std::time::Duration::from_secs(5), self.client.close()).await;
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
            provider: None,
        }
    }

    pub(crate) fn with_antigravity(
        mut self,
        launch: crate::tools::builtin::antigravity::acp::Launch,
    ) -> Self {
        self.provider = Some(launch);
        self
    }

    #[cfg(unix)]
    pub(super) fn for_text_only(&self) -> Self {
        Self {
            spawn: self.spawn.restricted_for_text_only(),
            provider: self.provider,
            runtime: self.runtime.clone(),
            policy: self.policy.clone(),
        }
    }

    fn launch_resource(
        executable: &std::path::Path,
        args: &[String],
    ) -> ycoding_schema::LosslessString {
        format!("{} {}", executable.display(), args.join(" ")).into()
    }

    #[cfg(unix)]
    pub(super) fn ensure_not_denied(
        &self,
        context: &crate::tools::context::Context,
    ) -> Result<(), Error> {
        Self::check_launch(
            &self.policy,
            context,
            &self.spawn.executable,
            &self.spawn.args,
            self.provider,
        )
    }

    pub(crate) fn check_launch(
        policy: &crate::tools::context::policy::LeafPolicy,
        context: &crate::tools::context::Context,
        executable: &std::path::Path,
        args: &[String],
        provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
    ) -> Result<(), Error> {
        let resource = Self::launch_resource(executable, args);
        let permission = policy.permissions.evaluate_launch(
            &context.session_id,
            Some(&context.agent),
            &"shell".into(),
            &resource,
            provider,
        );
        if !matches!(
            permission,
            Ok(crate::tools::policy::Effect::Allow | crate::tools::policy::Effect::Ask)
        ) {
            return Err(Error::Permission);
        }
        let guardrail = policy
            .guardrails
            .evaluate(&crate::process::guardrails::Input {
                session_id: context.session_id.clone(),
                action: "shell".into(),
                resources: vec![resource],
                metadata: None,
                skip_review: true,
                holder: Some(context.invocation_id().clone()),
                source: Some(context.source.clone()),
            });
        if !matches!(
            guardrail,
            Ok(evaluation) if evaluation.effect != crate::tools::policy::Effect::Deny
        ) {
            return Err(Error::Permission);
        }
        Ok(())
    }

    pub(crate) async fn connect(
        &self,
        context: &crate::tools::context::Context,
    ) -> Result<Connected, Error> {
        Self::launch(&self.spawn, &self.policy, context, self.provider, async {
            Ok(())
        })
        .await
    }

    pub(crate) async fn launch(
        spawn: &Spawn,
        policy: &crate::tools::context::policy::LeafPolicy,
        context: &crate::tools::context::Context,
        provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
        recheck: impl Future<Output = Result<(), Error>> + Send,
    ) -> Result<Connected, Error> {
        if !launchable(spawn).await {
            return Err(Error::Startup);
        }
        let resources = vec![Self::launch_resource(&spawn.executable, &spawn.args)];
        policy
            .assert_launch(context, resources.clone(), provider)
            .await
            .map_err(|_| Error::Permission)?;
        let reservation = policy
            .reserve(context, "shell", resources, None)
            .await
            .map_err(|_| Error::Permission)?;
        recheck.await?;
        let (process, client) = start(spawn).await?;
        Ok(Connected {
            client,
            process,
            _reservation: reservation,
            _lifetime: spawn.lifetime.clone(),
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
            use agent_client_protocol::{schema::ProtocolVersion, v1::schema};
            let initialized = client
                .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
                .await
                .map_err(|_| Error::Protocol)?;
            let session = client
                .new_session(schema::NewSessionRequest::new(&self.spawn.cwd))
                .await
                .map_err(Error::session_open)?;
            if let Some(validate) = selection.validate {
                validate(&initialized, &session)?;
            }
            client
                .configure(
                    &session.session_id,
                    &selection.options,
                    session.config_options.clone(),
                )
                .await
                .map_err(|_| Error::Options)?;
            let size = observe_capacity(client, &session, &selection.options).await?;
            if initialized
                .agent_capabilities
                .session_capabilities
                .close
                .is_none()
            {
                return Err(Error::Protocol);
            }
            client
                .close_session(&session.session_id)
                .await
                .map_err(|_| Error::Protocol)?;
            Ok((size, initialized))
        };
        let result = futures_util::select! {
            _ = context.cancellation.cancelled().fuse() => Err(Error::Protocol),
            result = crate::exec::timeout(std::time::Duration::from_secs(30), operation).fuse() => result.unwrap_or(Err(Error::Capacity)),
        };
        match result {
            Ok((size, initialized)) => Ok((connection, size, initialized)),
            Err(error) => {
                let _ = connection.shutdown().await;
                Err(error)
            }
        }
    }
}
