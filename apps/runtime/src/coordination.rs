use crate::{
    connector::mcp::json,
    convert,
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    locations::WeakLocations,
};
use maitake_sync::WaitQueue;
use prost::{Message, Name};
use see::sync as watch;
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use ycoding_core::coordination::recipients::Recipients;
use ycoding_core::exec::TaskHandle;
use ycoding_core::{
    coordination::{
        Error,
        decisions::{
            CoordinationDecisions, Locate, Options as DecisionOptions,
            Services as DecisionServices, Settings as SettingsSource,
        },
        runtime::{
            AttachInput, AuthorizeLocation, CreateContext, CreateDirectory, CreatedWorktree,
            Future, HANDLED_EVENTS, MemberCreator, MemberInput, ModelServices,
            ModelServicesFactory, Options, Runtime, ValidateModel,
        },
    },
    event_feed::{Feed, Payload, Subscriber},
    resources::config,
    session::{execution::Execution, orchestration, store},
    tools::{
        builtin::{filesystem::Paths, worktree::create_managed_worktree},
        context::{Context, policy::LeafPolicy},
        registry::Failure as ToolFailure,
    },
    ycoding_schema::{
        DomainDecode, DomainEncode, ObjectEncoder, agent, coordination as c, location, model,
        permission, project, schema::AbsolutePath, session,
    },
};
use ycoding_core::{resources::config::Configuration, session::autonomy::ExecutionMode};
use ycoding_protocol::{domain_json, limits, v5};

pub(crate) struct Bindings {
    pub coordination: ycoding_core::coordination::Service,
    pub sessions: store::Service,
    pub execution: &'static Execution,
    pub locations: WeakLocations,
    pub settings: SettingsSource,
    pub configuration: Option<Arc<Configuration>>,
}

pub(crate) fn bind(bindings: Bindings) -> Runtime {
    let decisions = CoordinationDecisions::new(DecisionOptions {
        coordination: bindings.coordination.clone(),
        settings: bindings.settings,
        services: locate(bindings.locations.clone()),
        now: None,
    });
    let creator = Creator {
        locations: bindings.locations.clone(),
        sessions: bindings.sessions.clone(),
        configuration: bindings.configuration,
    };
    Runtime::new(Options {
        coordination: bindings.coordination,
        sessions: bindings.sessions.clone(),
        execution: bindings.execution,
        decisions: Arc::new(decisions),
        jobs: bindings.execution.jobs().clone(),
        model_services: model_services(bindings.locations.clone(), bindings.sessions.clone()),
        validate_model: validate_model(bindings.locations),
        creator: Some(Arc::new(creator)),
    })
}

fn model_switch(
    sessions: store::Service,
    composed: &crate::production::Composed,
) -> orchestration::ModelSwitch {
    orchestration::Preflight::new(
        sessions,
        composed.agents.clone(),
        composed.models.clone(),
        composed.credentials.clone(),
    )
    .with_antigravity(composed.runner.antigravity_host())
    .model_switch(composed.runner.compaction(), composed.runner.attachments())
}

fn model_services(locations: WeakLocations, sessions: store::Service) -> ModelServicesFactory {
    Arc::new(move |id| {
        let locations = locations.clone();
        let sessions = sessions.clone();
        Box::pin(async move {
            let current = locations.upgrade().ok_or_else(unavailable)?;
            let (_, held) = current
                .session_async(&id)
                .await
                .map_err(|failure| session_failure(&id, failure))?;
            if !current.is_current(&held) {
                return Err(unavailable());
            }
            let composed = held.production.as_ref().ok_or_else(unavailable)?;
            let resolver = model_switch(sessions, composed);
            let pinned = held.clone();
            let weak = current.downgrade();
            Ok(ModelServices {
                resolver,
                lease: held,
                is_current: Arc::new(move || {
                    weak.upgrade()
                        .is_some_and(|locations| locations.is_current(&pinned))
                }),
            })
        })
    })
}

pub(crate) fn configured_settings(global: Arc<config::Configuration>) -> SettingsSource {
    Arc::new(move || -> Future<'static, c::Settings> {
        let global = global.clone();
        Box::pin(async move {
            ycoding_core::exec::spawn_blocking(move || global.coordination_settings())
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())
        })
    })
}

pub(crate) fn default_settings() -> SettingsSource {
    Arc::new(|| -> Future<'static, c::Settings> {
        Box::pin(async {
            Ok(c::Settings {
                enabled: true,
                categories: vec![
                    c::RequestKind::Question,
                    c::RequestKind::Permission,
                    c::RequestKind::Review,
                ],
                actions: None,
                resources: None,
                expires_at: None,
            })
        })
    })
}

fn unavailable() -> Error {
    ycoding_core::ycoding_store::Error::Rejected("Project services are unavailable").into()
}

fn session_failure(id: &session::Id, failure: Failure) -> Error {
    match failure {
        Failure::SessionNotFound(_) => Error::refused(format!(
            "Session {} does not exist",
            convert::readable(id.as_lossless())
        )),
        _ => unavailable(),
    }
}

fn locate(locations: WeakLocations) -> Locate {
    Arc::new(
        move |id: session::Id| -> Future<'static, Option<DecisionServices>> {
            let locations = locations.clone();
            Box::pin(async move {
                let current = locations.upgrade().ok_or_else(unavailable)?;
                let Some(held) = current
                    .loaded_project_session(&id)
                    .map_err(|failure| session_failure(&id, failure))?
                else {
                    return Ok(None);
                };
                if !current.is_current(&held) {
                    return Err(unavailable());
                }
                let pinned = held.clone();
                let weak = current.downgrade();
                Ok(Some(DecisionServices {
                    permissions: held.permissions.clone(),
                    forms: held.forms.clone(),
                    guardrails: held.guardrails.clone(),
                    lease: held,
                    is_current: Arc::new(move || {
                        weak.upgrade()
                            .is_some_and(|locations| locations.is_current(&pinned))
                    }),
                }))
            })
        },
    )
}

struct Creator {
    locations: WeakLocations,
    sessions: store::Service,
    configuration: Option<Arc<Configuration>>,
}

impl Creator {
    async fn held(
        &self,
        caller: &session::Id,
    ) -> Result<(session::Info, Arc<crate::locations::LocationServices>), Error> {
        let current = self.locations.upgrade().ok_or_else(unavailable)?;
        current
            .session_async(caller)
            .await
            .map_err(|failure| session_failure(caller, failure))
    }
    async fn agent_rules(
        &self,
        caller: &session::Id,
        agent: &agent::Id,
    ) -> Result<Option<permission::Ruleset>, Error> {
        let (_, held) = self.held(caller).await?;
        let production = held.production.as_ref().ok_or_else(unavailable)?;
        Ok(production
            .agents
            .snapshot()
            .get(agent)
            .map(|info| info.permissions.clone()))
    }
}

impl MemberCreator for Creator {
    fn default_execution(&self) -> Future<'_, ExecutionMode> {
        let configuration = self.configuration.clone();
        Box::pin(async move {
            let Some(configuration) = configuration else {
                return Ok(ExecutionMode::Sandboxed);
            };
            Ok(
                ycoding_core::exec::spawn_blocking(move || configuration.autonomy_defaults())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map_or(ExecutionMode::Sandboxed, |defaults| defaults.execution),
            )
        })
    }
    fn agent_permissions(
        &self,
        caller: session::Id,
        agent: agent::Id,
    ) -> Future<'_, Option<permission::Ruleset>> {
        Box::pin(async move { self.agent_rules(&caller, &agent).await })
    }
    fn worktree_allowed(&self, caller: session::Id) -> Future<'_, bool> {
        Box::pin(async move {
            let info = self.sessions.get_async(&caller).await?.ok_or_else(|| {
                session_failure(
                    &caller,
                    Failure::SessionNotFound(convert::readable(caller.as_lossless())),
                )
            })?;
            let Some(agent) = &info.agent else {
                return Ok(false);
            };
            let Some(rules) = self.agent_rules(&caller, agent).await? else {
                return Ok(false);
            };
            let (_, held) = self.held(&caller).await?;
            let production = held.production.as_ref().ok_or_else(unavailable)?;
            Ok(production.tools.available(&rules).contains("worktree"))
        })
    }
    fn create_worktree(
        &self,
        context: CreateContext,
        name: ycoding_core::ycoding_schema::LosslessString,
        repository: Option<ycoding_core::ycoding_schema::LosslessString>,
    ) -> Future<'_, CreatedWorktree> {
        Box::pin(async move {
            let leaf = self.leaf(&context).await?;
            let (source, missing) = match &repository {
                Some(requested) => {
                    let requested = requested.to_utf8().map_err(|_| {
                        Error::refused("The repository must be an absolute directory path")
                    })?;
                    let source = std::path::PathBuf::from(&requested);
                    if !source.is_absolute() {
                        return Err(Error::refused(
                            "The repository must be an absolute directory path",
                        ));
                    }
                    (
                        source,
                        format!("{requested} is not inside a Git repository"),
                    )
                }
                None => (
                    leaf.paths.directory.clone(),
                    "The current Location is not inside a Git repository".to_owned(),
                ),
            };
            let git = leaf.paths.git.clone();
            let repository = ycoding_core::exec::spawn_blocking(move || git.discover(&source))
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| Error::refused("Unable to inspect the current Git repository"))?
                .ok_or_else(|| Error::refused(missing))?;
            let name = name
                .to_utf8()
                .map_err(|_| Error::refused("Invalid tool input: name is not valid Unicode"))?;
            let directory = create_managed_worktree(
                &leaf.paths,
                &leaf.policy,
                &leaf.context,
                &repository,
                &name,
            )
            .await
            .map_err(|failure| tool_refusal(failure, "Worktree creation was cancelled"))?;
            Ok(CreatedWorktree {
                directory: directory.into(),
                branch: name.into(),
            })
        })
    }
    fn directory(&self, context: CreateContext) -> Future<'_, CreateDirectory> {
        Box::pin(async move {
            let leaf = self.leaf(&context).await?;
            let locations = self.locations.clone();
            Ok(CreateDirectory {
                home: leaf.home.clone(),
                open: Box::new(move |directory: AbsolutePath, missing: bool| {
                    Box::pin(async move {
                        let path = directory
                            .as_lossless()
                            .to_utf8()
                            .map_err(|_| Error::refused("The directory is not valid Unicode"))?;
                        if missing {
                            create_project_directory(&leaf, &path).await?;
                        }
                        let current = locations.upgrade().ok_or_else(unavailable)?;
                        let info = current
                            .info_async(directory.as_lossless(), None)
                            .await
                            .map_err(|_| {
                                Error::refused(format!(
                                    "Project directory {path} could not be opened or created"
                                ))
                            })?;
                        current
                            .record(&info, true)
                            .await
                            .map_err(|_| unavailable())?;
                        Ok(info.project.id)
                    }) as Future<'static, project::Id>
                }),
            })
        })
    }
    fn attach_location(
        &self,
        context: CreateContext,
        session_id: session::Id,
    ) -> Future<'_, AuthorizeLocation> {
        Box::pin(async move {
            let leaf = self.leaf(&context).await?;
            Ok(Box::new(move |location: location::Ref| {
                Box::pin(async move {
                    let path = location.directory.as_lossless().to_utf8().ok();
                    let refused = || {
                        Error::refused(format!(
                            "Session {} directory {} cannot be authorized",
                            convert::readable(session_id.as_lossless()),
                            convert::readable(location.directory.as_lossless())
                        ))
                    };
                    let target = match path {
                        Some(path) => leaf.paths.resolve_off_core(&path, true).await.ok(),
                        None => None,
                    }
                    .ok_or_else(refused)?;
                    target
                        .authorize_external(&leaf.policy, &leaf.context)
                        .await
                        .map_err(|failure| tool_refusal(failure, "Project attach was cancelled"))
                }) as Future<'static, ()>
            }) as AuthorizeLocation)
        })
    }
}

struct Leaf {
    _lease: Arc<crate::locations::LocationServices>,
    home: std::path::PathBuf,
    paths: Arc<Paths>,
    policy: LeafPolicy,
    context: Context,
}

impl Creator {
    async fn leaf(&self, context: &CreateContext) -> Result<Leaf, Error> {
        let (_, held) = self.held(&context.session_id).await?;
        let production = held.production.as_ref().ok_or_else(unavailable)?;
        let roots = production.configuration.roots();
        let home = roots.home.clone();
        let data = roots.data.clone();
        let git = production.platform.git.clone();
        let directory = std::path::PathBuf::from(
            held.info
                .directory
                .as_lossless()
                .to_utf8()
                .map_err(|_| unavailable())?,
        );
        let policy = LeafPolicy {
            permissions: held.permissions.clone(),
            guardrails: held.guardrails.clone(),
        };
        Ok(Leaf {
            _lease: held,
            home,
            paths: Arc::new(Paths {
                directory,
                data,
                git,
            }),
            policy,
            context: Context::new(
                &context
                    .session_id
                    .as_lossless()
                    .to_utf8()
                    .map_err(|_| unavailable())?,
                context.agent.as_str().ok_or_else(unavailable)?,
                &context
                    .source
                    .identity()
                    .0
                    .to_utf8()
                    .map_err(|_| unavailable())?,
                &context
                    .source
                    .identity()
                    .1
                    .to_utf8()
                    .map_err(|_| unavailable())?,
            )
            .map_err(|_| unavailable())?,
        })
    }
}

async fn create_project_directory(leaf: &Leaf, path: &str) -> Result<(), Error> {
    let target = leaf
        .paths
        .resolve_off_core(path, true)
        .await
        .map_err(|error| {
            Error::refused(match error.kind() {
                std::io::ErrorKind::NotADirectory => {
                    format!("Project path {path} is not a directory")
                }
                _ => format!("Project directory {path} could not be opened or created"),
            })
        })?;
    target
        .authorize_external(&leaf.policy, &leaf.context)
        .await
        .map_err(|_| Error::refused("Unable to create Project directory: permission denied"))?;
    let resource = target
        .mutation
        .canonical
        .to_string_lossy()
        .replace('\\', "/");
    let metadata = match ObjectEncoder::new()
        .field("operation", "create_project_directory")
        .finish()
    {
        ycoding_core::ycoding_schema::JsonValue::Object(value) => value,
        _ => unreachable!(),
    };
    let rejected = || Error::refused("Session guardrail rejected directory creation");
    let reservation = leaf
        .policy
        .admit(
            &leaf.context,
            "file_mutation",
            vec![resource.into()],
            Some(metadata),
            false,
        )
        .await
        .map_err(|_| rejected())?
        .map_err(|error| error.review_message().map_or_else(rejected, Error::refused))?;
    let created = std::fs::create_dir_all(path);
    reservation.release();
    created.map_err(|error| {
        Error::refused(match error.kind() {
            std::io::ErrorKind::NotADirectory | std::io::ErrorKind::AlreadyExists => {
                format!("Project path {path} is not a directory")
            }
            _ => format!("Project directory {path} could not be opened or created"),
        })
    })
}

fn tool_refusal(failure: ToolFailure, cancelled: &str) -> Error {
    match failure {
        ToolFailure::Tool { message, .. } => Error::refused(message),
        ToolFailure::Defect(message) => Error::refused(message),
        ToolFailure::Cancelled => Error::refused(cancelled),
    }
}

fn validate_model(locations: WeakLocations) -> ValidateModel {
    Arc::new(
        move |id: session::Id, model: model::Ref| -> Future<'static, ()> {
            let locations = locations.clone();
            Box::pin(async move {
                let current = locations.upgrade().ok_or_else(unavailable)?;
                let (info, held) = current
                    .session_async(&id)
                    .await
                    .map_err(|failure| session_failure(&id, failure))?;
                let refused = || {
                    Error::refused(format!(
                        "Model {}/{} is not available for Session {}",
                        convert::readable(&model.provider_id.0),
                        convert::readable(&model.id),
                        convert::readable(id.as_lossless())
                    ))
                };
                let composed = held.production.as_ref().ok_or_else(refused)?;
                if !current.is_current(&held) {
                    return Err(unavailable());
                }
                if composed.models.catalog().uses_antigravity_cli(&model) {
                    model_switch(composed.session_generate.store.clone(), composed)
                        .validate_antigravity(&info, &model)
                        .await
                        .map_err(|error| Error::refused(error.to_string()))?;
                } else {
                    composed
                        .session_generate
                        .models
                        .resolve(&info, &model)
                        .await
                        .map_err(|_| refused())?;
                }
                if !current.is_current(&held) {
                    return Err(unavailable());
                }
                Ok(())
            })
        },
    )
}

pub const CONSUMER: &str = "coordination";
const UNMATCHED_FACT_WAKE_THRESHOLD: u64 = 64;

pub(crate) struct Worker {
    stop: watch::Sender<bool>,
    task: Mutex<Option<TaskHandle<()>>>,
    commit_observation: Mutex<Option<ycoding_core::ycoding_store::Observation>>,
}

impl Worker {
    pub(crate) async fn start(runtime: Runtime, feed: Feed) -> Result<Self, Failure> {
        let notify = Arc::new(WaitQueue::new());
        let subscriber =
            subscribe(&feed, &notify).map_err(|_| failed("Project notification subscription"))?;
        let durable = ensure_durable_consumer(runtime.client()).await?;
        let recovery_started = std::time::Instant::now();
        runtime
            .recover()
            .await
            .map_err(|_| failed("Project notification recovery"))?;
        crate::launch::startup_stage("project_notification_recovery", recovery_started);
        let admission_started = std::time::Instant::now();
        runtime
            .resume_admitted()
            .await
            .map_err(|_| failed("Project admitted input resumption"))?;
        crate::launch::startup_stage("project_admitted_inputs", admission_started);
        let (stop, stopped) = watch::channel(false);
        let commit_observation = if durable {
            use ycoding_core::ycoding_store::{TableSpec as _, analytics::facts::FactTable};
            let unmatched_fact_commits = AtomicU64::new(0);
            let weak_notify = Arc::downgrade(&notify);
            let observer_stopped = stopped.clone();
            Some(runtime.client().observe_commits(move |tables| {
                if *observer_stopped.borrow() {
                    return false;
                }
                let Some(notify) = weak_notify.upgrade() else {
                    return false;
                };
                if tables.contains(&FactTable::NAME)
                    && (unmatched_fact_commits.fetch_add(1, Ordering::AcqRel) + 1)
                        .is_multiple_of(UNMATCHED_FACT_WAKE_THRESHOLD)
                {
                    notify.wake();
                }
                true
            }))
        } else {
            None
        };
        let retry = durable
            && drain_durable_facts(&runtime, &stopped, &notify, None)
                .await
                .is_err();
        let task = ycoding_core::exec::spawn(drive(
            runtime, feed, subscriber, notify, stopped, durable, retry,
        ));
        Ok(Self {
            stop,
            task: Mutex::new(Some(task)),
            commit_observation: Mutex::new(commit_observation),
        })
    }
    pub(crate) async fn stop(&self) -> Result<(), Failure> {
        let _ = self.stop.send_replace(true);
        let _ = self
            .commit_observation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let task = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match task {
            Some(task) => task
                .await
                .map_err(|_| failed("Project notification worker")),
            None => Ok(()),
        }
    }
}

fn failed(stage: &'static str) -> Failure {
    eprintln!("production composition diagnostic: stage={stage}; category=unavailable");
    Failure::Unavailable(format!("{stage} unavailable"))
}

fn subscribe(
    feed: &Feed,
    notify: &Arc<WaitQueue>,
) -> Result<Subscriber, ycoding_core::event_feed::ResumeError> {
    let wake = notify.clone();
    feed.subscribe_recovery(HANDLED_EVENTS, move || wake.wake())
}

async fn ensure_durable_consumer(
    client: &ycoding_core::ycoding_store::Client,
) -> Result<bool, Failure> {
    let client = client.clone();
    match ycoding_core::exec::spawn_blocking(move || {
        ycoding_core::ycoding_store::analytics::facts::ensure_consumer(&client, CONSUMER)
    })
    .await
    .map_err(|_| failed("Project durable cursor"))?
    {
        Ok(_) => Ok(true),
        Err(ycoding_core::ycoding_store::Error::UnregisteredTable(_)) => Ok(false),
        Err(_) => Err(failed("Project durable cursor")),
    }
}

async fn drain_durable_facts(
    runtime: &Runtime,
    stopped: &watch::Receiver<bool>,
    notify: &WaitQueue,
    review_at: Option<Instant>,
) -> Result<(), ()> {
    use ycoding_core::ycoding_store::{Error as StoreError, analytics::facts};
    let mut high_water = None;
    loop {
        if *stopped.borrow() {
            return Ok(());
        }
        let client = runtime.client().clone();
        let read = ycoding_core::exec::spawn_blocking(move || {
            let snapshot = client.snapshot()?;
            let batch = facts::read_event_batch(&snapshot, CONSUMER, 64)?;
            let floor = if batch.behind_floor {
                facts::retained_floor(&snapshot)?
            } else {
                0
            };
            Ok::<_, StoreError>((batch, floor))
        })
        .await;
        let (batch, floor) = match read {
            Ok(Ok(value)) => value,
            Ok(Err(StoreError::UnregisteredTable(_))) => return Ok(()),
            Ok(Err(_)) | Err(_) => {
                tracing::error!("Project durable fact read failed");
                return Err(());
            }
        };
        if batch.behind_floor {
            tracing::warn!(
                consumer = CONSUMER,
                cursor = batch.position.cursor,
                floor,
                "Project durable cursor fell behind retained fact floor"
            );
        }
        if batch.behind_floor && runtime.recover().await.is_err() {
            tracing::error!("Project recovery below retained floor failed");
            return Err(());
        }
        let mut target = batch.last_sequence;
        if target <= batch.position.cursor {
            return Ok(());
        }
        for (sequence, event) in batch.events {
            if *stopped.borrow() {
                return Ok(());
            }
            if event
                .type_
                .as_str()
                .is_some_and(|kind| HANDLED_EVENTS.contains(&kind))
                && runtime.handle(&Payload::Durable(event)).await.is_err()
            {
                tracing::error!(
                    sequence,
                    "Project notification handling failed; retaining fact for retry"
                );
                target = sequence - 1;
                if target == batch.position.cursor {
                    return Err(());
                }
                break;
            }
        }
        let client = runtime.client().clone();
        match ycoding_core::exec::spawn_blocking(move || {
            facts::advance_consumer(&client, CONSUMER, target)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(StoreError::UnregisteredTable(_))) => return Ok(()),
            Ok(Err(_)) | Err(_) => {
                tracing::error!("Project durable cursor advance failed");
                return Err(());
            }
        }
        if target != batch.last_sequence {
            return Err(());
        }
        if target >= *high_water.get_or_insert(batch.position.high_water)
            || review_at.is_some_and(|deadline| Instant::now() >= deadline)
        {
            if target < batch.position.high_water {
                notify.wake();
            }
            return Ok(());
        }
        ycoding_core::exec::yield_now().await;
    }
}

async fn drive(
    runtime: Runtime,
    feed: Feed,
    mut subscriber: Subscriber,
    notify: Arc<WaitQueue>,
    stopped: watch::Receiver<bool>,
    durable: bool,
    retry: bool,
) {
    const MIN_RETRY: Duration = Duration::from_millis(250);
    const WORK_INTERVAL: Duration = Duration::from_secs(30);
    let mut backoff = MIN_RETRY;
    let mut retry_at = retry.then(|| Instant::now() + backoff);
    let mut review_at = Instant::now();
    loop {
        if *stopped.borrow() {
            return;
        }
        if Instant::now() >= review_at {
            if runtime.review_work(crate::ids::now_millis()).await.is_err() {
                tracing::error!("Project work review failed");
            }
            review_at = Instant::now() + WORK_INTERVAL;
            continue;
        }
        let stopped_wait = std::pin::pin!(stopped.changed());
        let deadline = retry_at.map_or(review_at, |retry| retry.min(review_at));
        let notify_wait = std::pin::pin!(ycoding_core::exec::timeout_at(deadline, notify.wait()));
        match futures_util::future::select(stopped_wait, notify_wait).await {
            futures_util::future::Either::Left(_) => return,
            futures_util::future::Either::Right((Err(_), _)) if deadline == review_at => continue,
            futures_util::future::Either::Right(_) => {}
        }
        let mut overflowed = false;
        loop {
            if *stopped.borrow() {
                return;
            }
            if Instant::now() >= review_at {
                notify.wake();
                break;
            }
            match subscriber.next() {
                Ok(Some(item)) => {
                    if durable && matches!(item.payload, Payload::Durable(_)) {
                        continue;
                    }
                    if runtime.handle(&item.payload).await.is_err() {
                        tracing::error!("Project notification handling failed");
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    match subscribe(&feed, &notify) {
                        Ok(next) => subscriber = next,
                        Err(_) => {
                            tracing::error!("Project notification subscription failed");
                            return;
                        }
                    }
                    overflowed = true;
                    break;
                }
            }
        }
        if durable
            && !*stopped.borrow()
            && retry_at.is_none_or(|deadline| Instant::now() >= deadline)
        {
            if drain_durable_facts(&runtime, &stopped, &notify, Some(review_at))
                .await
                .is_err()
            {
                retry_at = Some(Instant::now() + backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
            } else {
                retry_at = None;
                backoff = MIN_RETRY;
            }
        }
        if overflowed && !*stopped.borrow() && runtime.recover().await.is_err() {
            tracing::error!("Project notification recovery failed");
        }
    }
}

pub(crate) fn register(dispatcher: &mut Dispatcher) -> Result<(), RegistrationError> {
    dispatcher.handle("coordination.settings", settings)?;
    dispatcher.handle("coordination.list", list)?;
    dispatcher.handle("coordination.get", get)?;
    dispatcher.handle("coordination.board", board)?;
    dispatcher.handle("coordination.continuity", continuity)?;
    dispatcher.handle("coordination.memberExecution", member_execution)?;
    dispatcher.handle("coordination.create", create)?;
    dispatcher.handle("coordination.update", update)?;
    dispatcher.handle("coordination.attach", attach)?;
    dispatcher.handle("coordination.detach", detach)?;
    dispatcher.handle("coordination.delete", delete)?;
    dispatcher.handle("coordination.recipients.get", recipients_get)?;
    dispatcher.handle("coordination.recipients.set", recipients_set)?;
    Ok(())
}
async fn settings(
    invocation: Invocation,
    _request: v5::CoordinationSettingsRequest,
) -> Result<v5::CoordinationSettingsResult, Failure> {
    let settings = runtime(&invocation)?.settings().await.map_err(failure)?;
    result(&ObjectEncoder::new().field("data", &settings).finish())
}
async fn list(
    invocation: Invocation,
    _request: v5::CoordinationListRequest,
) -> Result<v5::CoordinationListResult, Failure> {
    let groups = runtime(&invocation)?.summaries().await.map_err(failure)?;
    result(&ObjectEncoder::new().field("data", &groups).finish())
}
async fn get(
    invocation: Invocation,
    request: v5::CoordinationGetRequest,
) -> Result<v5::CoordinationGetResult, Failure> {
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let group = runtime(&invocation)?.get(&id).await.map_err(failure)?;
    result(&ObjectEncoder::new().field("data", &group).finish())
}
async fn member_execution(
    invocation: Invocation,
    request: v5::CoordinationMemberExecutionRequest,
) -> Result<v5::CoordinationMemberExecutionReply, Failure> {
    if invocation.remote || invocation.mcp.is_some() || invocation.external.is_some() {
        return Err(Failure::Unauthorized(
            "Member execution requires a local user".into(),
        ));
    }
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let input = request.payload;
    let members = invocation
        .core()?
        .coordination
        .set_member_execution(
            &id,
            convert::identifier(&input.master_session_id)?,
            input.revision,
            input.member_count,
            convert::execution_mode(input.execution)?,
        )
        .await
        .map_err(failure)?;
    Ok(v5::CoordinationMemberExecutionReply {
        data: v5::CoordinationMemberExecutionResult {
            members: v5::CoordinationMemberExecutionResultMembers {
                items: members
                    .into_iter()
                    .map(|member| v5::CoordinationMemberExecution {
                        session_id: convert::wire(member.session_id.as_lossless()),
                        changed: member.changed,
                        execution: member.execution.map(convert::execution_value),
                        error: member.error.map(convert::text),
                    })
                    .collect(),
            },
        },
    })
}
async fn board(
    invocation: Invocation,
    request: v5::CoordinationBoardRequest,
) -> Result<v5::CoordinationBoardResult, Failure> {
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let board = runtime(&invocation)?.board(&id).await.map_err(failure)?;
    result_with_limit(
        &ObjectEncoder::new().field("data", &board).finish(),
        limits::BULK_MESSAGE_BYTES as usize,
    )
}
async fn continuity(
    invocation: Invocation,
    request: v5::CoordinationContinuityRequest,
) -> Result<v5::CoordinationContinuityResult, Failure> {
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let since = request
        .params
        .since_revision
        .as_ref()
        .map(convert::domain)
        .transpose()?;
    let view = runtime(&invocation)?
        .continuity(&id, since.as_ref().and_then(|revision| revision.as_str()))
        .await
        .map_err(failure)?;
    result_with_limit(
        &ObjectEncoder::new().field("data", &view).finish(),
        limits::BULK_MESSAGE_BYTES as usize,
    )
}
async fn create(
    invocation: Invocation,
    request: v5::CoordinationCreateRequest,
) -> Result<v5::CoordinationCreateResult, Failure> {
    let runtime = runtime(&invocation)?;
    let input = decode::<c::CreateInput, _>(&request.payload)?;
    let group = invocation
        .core()?
        .coordination
        .create(input)
        .await
        .map_err(failure)?;
    let info = runtime.get(&group.id).await.map_err(failure)?;
    result(&ObjectEncoder::new().field("data", &info).finish())
}
async fn update(
    invocation: Invocation,
    request: v5::CoordinationUpdateRequest,
) -> Result<v5::CoordinationUpdateResult, Failure> {
    let runtime = runtime(&invocation)?;
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let input = decode::<c::UpdateInput, _>(&request.payload)?;
    let group = invocation
        .core()?
        .coordination
        .update(&id, input)
        .await
        .map_err(failure)?;
    let info = runtime.get(&group.id).await.map_err(failure)?;
    result(&ObjectEncoder::new().field("data", &info).finish())
}
fn recipients_wire(value: &Recipients) -> v5::CoordinationRecipients {
    v5::CoordinationRecipients {
        scope: if value.master_only { "master" } else { "all" }.into(),
        categories: value.categories.iter().cloned().collect(),
        machine: value.machine,
        master: value.master,
        excluded_subscription_i_ds: value.excluded.iter().cloned().collect(),
    }
}
async fn recipients_get(
    invocation: Invocation,
    request: v5::CoordinationRecipientsGetRequest,
) -> Result<v5::CoordinationRecipientsGetResult, Failure> {
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let coordination = &invocation.core()?.coordination;
    coordination.get(&id).map_err(failure)?;
    Ok(v5::CoordinationRecipientsGetResult {
        data: recipients_wire(&coordination.recipients(&id)),
    })
}
async fn recipients_set(
    invocation: Invocation,
    request: v5::CoordinationRecipientsSetRequest,
) -> Result<v5::CoordinationRecipientsSetResult, Failure> {
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let input = request.payload;
    let value = Recipients::new(
        &input.scope,
        input.categories.into_iter().collect(),
        input.machine,
        input.master,
        input.excluded_subscription_i_ds.into_iter().collect(),
    )
    .ok_or_else(|| Failure::Invalid("Invalid notification recipients".into()))?;
    invocation
        .core()?
        .coordination
        .set_recipients(&id, value.clone())
        .await
        .map_err(failure)?;
    Ok(v5::CoordinationRecipientsSetResult {
        data: recipients_wire(&value),
    })
}
async fn delete(
    invocation: Invocation,
    request: v5::CoordinationDeleteRequest,
) -> Result<v5::CoordinationDeleteResult, Failure> {
    runtime(&invocation)?;
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    invocation
        .core()?
        .coordination
        .delete(&id)
        .await
        .map_err(failure)?;
    Ok(v5::CoordinationDeleteResult { data: v5::Empty {} })
}
async fn attach(
    invocation: Invocation,
    request: v5::CoordinationAttachRequest,
) -> Result<v5::CoordinationAttachReply, Failure> {
    let runtime = runtime(&invocation)?;
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let group = runtime.get(&id).await.map_err(failure)?;
    let input = decode::<c::AttachInput, _>(&request.payload)?;
    let attached = runtime
        .attach(
            &group.master.session_id,
            AttachInput {
                session_id: input.session_id,
                owner_session_id: input.owner_session_id,
            },
            Box::new(|_| Box::pin(async { Ok(()) })),
            Some(&id),
        )
        .await
        .map_err(failure)?;
    result(&ObjectEncoder::new().field("data", &attached).finish())
}
async fn detach(
    invocation: Invocation,
    request: v5::CoordinationDetachRequest,
) -> Result<v5::CoordinationDetachResult, Failure> {
    let runtime = runtime(&invocation)?;
    let id = convert::identifier::<c::GroupId>(&request.params.group_id)?;
    let group = runtime.get(&id).await.map_err(failure)?;
    let input = MemberInput {
        session_id: convert::identifier::<session::Id>(&request.params.session_id)?,
    };
    let removed = if request.params.stop == Some(true) {
        runtime
            .stop_and_remove(&group.master.session_id, input, Some(&id))
            .await
    } else {
        runtime
            .remove(&group.master.session_id, input, Some(&id))
            .await
    }
    .map_err(failure)?;
    result(&ObjectEncoder::new().field("data", &removed).finish())
}
fn runtime(invocation: &Invocation) -> Result<&Runtime, Failure> {
    invocation
        .core()?
        .coordination_runtime
        .as_ref()
        .ok_or_else(|| Failure::Unavailable("Project runtime is not bound".into()))
}
fn decode<T: DomainDecode, Q: Message + Name>(message: &Q) -> Result<T, Failure> {
    let value = domain_json::decode(&Q::full_name(), &message.encode_to_vec())
        .map_err(|_| Failure::Invalid("Malformed Project payload".into()))?;
    T::decode(&json::value(&value)).map_err(|_| Failure::Coordination {
        message: "Invalid Project input".into(),
        reason: "Coordination.InvalidInputError",
    })
}
fn result<R: Message + Name + Default>(value: &impl DomainEncode) -> Result<R, Failure> {
    result_with_limit(value, limits::INLINE_BODY_BYTES as usize)
}
fn result_with_limit<R: Message + Name + Default>(
    value: &impl DomainEncode,
    limit: usize,
) -> Result<R, Failure> {
    let bytes = domain_json::encode(
        &R::full_name(),
        &convert::json_domain(&value.encode()),
        limit,
    )
    .map_err(|_| Failure::Unavailable("Project result cannot be encoded".into()))?;
    R::decode(bytes.as_slice())
        .map_err(|_| Failure::Unavailable("Project result cannot be decoded".into()))
}
fn failure(error: Error) -> Failure {
    if let Some(reason) = error.reason() {
        Failure::Coordination {
            message: error.to_string(),
            reason,
        }
    } else {
        Failure::Unavailable("Project service is unavailable".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn a_project_tool_call_leaves_its_core_free_while_a_retirement_is_held() {
        let production = crate::production::tests::fixture("{}", "{}");
        let locations = production.locations();
        let sessions = production.sessions();
        let caller = session::Id::new("ses_one").unwrap();
        let info = sessions.get(&caller).unwrap().unwrap();
        let (release, held) = locations.hold_boot(&info);
        let retiring = {
            let locations = locations.clone();
            std::thread::spawn(move || locations.retire_directory(&"/retired".into()).is_ok())
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        let creator = Creator {
            locations: locations.downgrade(),
            sessions,
            configuration: None,
        };
        let call = ycoding_core::exec::spawn_local(async move {
            creator
                .agent_permissions(caller, "build".into())
                .await
                .is_ok()
        });
        ycoding_core::exec::sleep(std::time::Duration::from_millis(50)).await;
        let _ = release.send(());
        assert!(
            held.join().unwrap(),
            "the core ran nothing else while the retirement was held"
        );
        assert!(retiring.join().unwrap());
        assert!(call.await.unwrap());
    }
}
