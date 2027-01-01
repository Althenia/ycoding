mod composition;
mod controls;
mod globals;
#[cfg(test)]
mod lifecycle_tests;
mod mcp_owner;
pub(crate) mod meeting;
mod observer;
pub(crate) mod owner;
mod refinement;
mod refresh;
pub(crate) mod standalone;
#[cfg(test)]
pub(crate) mod tests;
mod tools;
mod view_consumers;

pub(crate) use refinement::{Refinement, compose_refinement};

use crate::{
    Configuration, Core, LocationServices, Locations, SnapshotSettings, dispatch::Failure, ids,
};
use futures_util::{FutureExt, future::Shared};
use see::sync as watch;
use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use ycoding_core::exec::TaskHandle;
use ycoding_core::{
    event_feed::Feed,
    platform::{git, shell::ledger},
    process::guardrails::{Limits, Settings},
    resources::{
        agent, attachment_store, auth,
        catalog::{self, models_dev},
        command, config, credential,
        domain_state::DomainState,
        generate, mcp, memory, model, reference, skill,
    },
    session::{
        autonomy, compaction_policy, execution, history_pruning, instruction_sources,
        orchestration, retention,
        run_coordinator::{self, DrainRequest, RunFuture},
        runner,
        store::Service,
    },
    tools::{
        policy,
        registry::{Registration, Registry},
    },
    ycoding_ai::route::Executor,
    ycoding_schema::{self, DomainDecode, JsonValue, LosslessString, location, session},
    ycoding_store::Client,
};

pub struct Production {
    pub configuration: config::LoadOptions,
    pub analytics: std::path::PathBuf,
    pub catalog: models_dev::Options,
    pub steer: Option<Arc<dyn autonomy::Steer>>,
    pub ripgrep: std::path::PathBuf,
    pub meeting: bool,
}

fn provider_executor() -> Arc<Executor> {
    Arc::new(Executor::default_http())
}

fn local_catalog(
    source: &models_dev::Service,
    accounts: &catalog::AccountCatalog,
    credentials: &credential::Service,
    disk: &config::Configuration,
) -> Result<catalog::Catalog, Failure> {
    let snapshots = source
        .read_only()
        .map_err(|_| unavailable("local model catalog"))?;
    let mut catalog = catalog::Catalog::from_config(snapshots, disk)
        .map_err(|_| unavailable("configured account catalog"))?;
    accounts
        .seed(&mut catalog, credentials)
        .map_err(|_| unavailable("configured account catalog"))?;
    let documents = disk
        .entries
        .iter()
        .filter_map(|entry| match entry {
            config::Entry::Document { info, .. } => Some(info.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    catalog
        .configure(&documents)
        .map_err(|_| unavailable("configured account catalog"))?;
    Ok(catalog)
}

fn helper_models(
    store: Service,
    models: Arc<model::Resolver>,
    credentials: credential::Service,
    auth: auth::Preparation,
    claude: Option<model::ClaudeHost>,
    settings: policy::helper::Settings,
) -> Arc<policy::helper::Models> {
    Arc::new(policy::helper::Models {
        standalone: None,
        models,
        credentials,
        auth,
        claude,
        store,
        settings,
    })
}

fn session_generator(
    services: &runner::Services,
    models: Arc<policy::helper::Models>,
    instruction_context: Option<ycoding_core::session::instruction_assembly::Context>,
    refresh: Option<runner::Refresh>,
) -> Arc<ycoding_core::session::generate::Service> {
    Arc::new(ycoding_core::session::generate::Service {
        store: services.store.clone(),
        location: services.location.clone(),
        agents: services.agents.clone(),
        models,
        executor: services.executor.clone(),
        attachments: services.attachments.clone(),
        instructions: services.instructions.clone(),
        instruction_context,
        refresh,
        extensions: services.extensions.clone(),
    })
}

pub(crate) struct InitialCatalog {
    start: maitake_sync::WaitQueue,
    settled: maitake_sync::WaitQueue,
}

impl InitialCatalog {
    fn new() -> Self {
        Self {
            start: maitake_sync::WaitQueue::new(),
            settled: maitake_sync::WaitQueue::new(),
        }
    }

    pub(crate) fn wake(&self) {
        self.start.wake();
    }

    pub(crate) async fn wait(&self, limit: Duration) {
        if ycoding_core::exec::timeout(limit, self.settled.wait())
            .await
            .is_err()
        {
            self.settled.close();
        }
    }
}

pub struct Composed {
    pub(crate) participant: Option<Arc<ycoding_core::meeting::participant::Coordinator>>,
    pub(crate) meeting: Option<Arc<meeting::LocationMeeting>>,
    pub configuration: Arc<config::Configuration>,
    pub models: Arc<model::Resolver>,
    pub credentials: credential::Service,
    pub tools: Arc<Registry>,
    pub agents: DomainState<agent::Service>,
    pub memory: Arc<memory::Service>,
    pub runner: runner::Local,
    pub steer: Option<Arc<dyn autonomy::Steer>>,
    pub platform: Arc<crate::services::PlatformServices>,
    pub integrations: auth::integration::Registry,
    pub mcp: Arc<mcp::Service>,
    pub isolated: Arc<ycoding_core::platform::browser::isolated::Service>,
    pub computer: Arc<ycoding_core::platform::computer::service::Service>,
    paired: Arc<ycoding_core::platform::browser::service::Service>,
    pub commands: DomainState<command::Service>,
    pub references: DomainState<reference::Service>,
    pub skills: Arc<maitake_sync::Mutex<skill::Service>>,
    pub generate: Arc<generate::Service>,
    pub session_generate: Arc<ycoding_core::session::generate::Service>,
    pub activation: Arc<ycoding_core::extension::Activation>,
    reload: ycoding_core::extension::reload::Reloader,
    scope_view: Arc<refresh::ScopeView>,
    pub extension_diagnostics: Vec<ycoding_core::ycoding_schema::config::Diagnostic>,
    pub plugin_diagnostics: Vec<ycoding_core::ycoding_schema::config::Diagnostic>,
    pub plugins: Vec<ycoding_core::ycoding_schema::plugin::Info>,
    launch: ycoding_core::extension::Launch,
    pub(crate) generation: u64,
    pub(crate) catalog_start: Option<Arc<InitialCatalog>>,
    tasks: Mutex<Vec<TaskHandle<()>>>,
    watch_stop: watch::Sender<bool>,
    mcp_tools: maitake_sync::Mutex<Option<ycoding_core::tools::builtin::mcp::McpTools>>,
    chatgpt_tools: maitake_sync::Mutex<
        Option<ycoding_core::resources::account_connectors::chatgpt::ChatGptTools>,
    >,
    pub(crate) chatgpt_listing: ycoding_core::resources::account_connectors::chatgpt::Listing,
    mcp_owner: Arc<mcp_owner::Owner>,
    lsp: Arc<ycoding_core::lsp::service::Service>,
    lsp_location: std::path::PathBuf,
    pending: crate::locations::Pending,
    closed: std::sync::atomic::AtomicBool,
    _registration: Registration,
    _meeting: Option<Registration>,
    _meeting_tool: Option<Registration>,
    _ycoding_app: Registration,
    _session_tools: Option<Registration>,
}

pub(crate) struct Prepared {
    pub configuration: Configuration,
    disk: Arc<config::Configuration>,
    models: Arc<model::Resolver>,
    builtin_agents: agent::Service,
    repository: Option<git::Repository>,
    repository_resources: Option<std::path::PathBuf>,
    skills: Arc<maitake_sync::Mutex<skill::Service>>,
    refresh: reference::Refresh,
    models_updated: watch::Receiver<u64>,
    wellknown_updated: watch::Receiver<u64>,
    pending_catalog_discovery: bool,
    watched: Option<Watched>,
}

struct Watched {
    subscriptions: Vec<ycoding_core::platform::filesystem::watcher::Subscription>,
    connections: ycoding_core::event_feed::Subscriber,
    notify: Arc<maitake_sync::WaitQueue>,
}

pub(crate) struct Factory {
    parent_plugins: Option<ycoding_core::extension::ParentHandle>,
    options: config::LoadOptions,
    settings: RetentionSettings,
    catalog_refresh: bool,
    client: Client,
    events: Feed,
    credentials: credential::Service,
    antigravity: ycoding_core::tools::builtin::antigravity::CatalogSource,
    executor: Arc<Executor>,
    git: Arc<git::Service>,
    publisher: policy::Publisher,
    pub steer: Option<Arc<dyn autonomy::Steer>>,
    ripgrep: std::path::PathBuf,
    globals: Arc<globals::Globals>,
    locations: std::sync::OnceLock<crate::locations::WeakLocations>,
    orchestration: std::sync::OnceLock<orchestration::Service>,
    generations: std::sync::atomic::AtomicU64,
    switches: Arc<ycoding_core::resources::switches::Switches>,
}

struct Bootstrap {
    sessions: Service,
    catalog_loaded: bool,
    global: Arc<config::Configuration>,
    client: Client,
    production: Production,
    credentials: credential::Service,
    events: Feed,
    git: Arc<git::Service>,
    globals: Arc<globals::Globals>,
}

type ShutdownCompletion = Shared<crate::dispatch::Boxed<Result<(), Failure>>>;

#[derive(Default)]
pub(crate) struct BootstrapOptions {
    pub recover: bool,
    pub ready: Option<watch::Receiver<bool>>,
    pub roots_initialized: bool,
    pub operational_version: Option<String>,
    pub sign_ins: Option<std::path::PathBuf>,
    pub pending: Option<LocalInputs>,
}

pub(crate) struct LocalInputs {
    configuration: TaskHandle<Result<Arc<config::Configuration>, Failure>>,
    catalog: TaskHandle<Result<(Arc<models_dev::Service>, bool), Failure>>,
}

impl LocalInputs {
    pub(crate) fn start(production: &Production, bundled: &'static str) -> Self {
        let configuration = prepare_configuration(production.configuration.clone());
        let options = production.catalog.clone();
        let catalog = ycoding_core::exec::spawn_on_pool(async move {
            let cold = options.file.is_none()
                && matches!(
                    ycoding_core::exec::fs::symlink_metadata(&options.cache).await,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound
                );
            let service = model_catalog(options, Some(bundled))?;
            if cold {
                load_model_catalog(&service).await?;
            }
            Ok((service, cold))
        });
        Self {
            configuration,
            catalog,
        }
    }
}

fn prepare_configuration(
    options: config::LoadOptions,
) -> TaskHandle<Result<Arc<config::Configuration>, Failure>> {
    ycoding_core::exec::spawn_blocking(move || {
        let started = Instant::now();
        let configuration = load_global_configuration(&options);
        crate::launch::startup_stage("global_configuration", started);
        configuration
    })
}

fn model_catalog(
    options: models_dev::Options,
    bundled: Option<&'static str>,
) -> Result<Arc<models_dev::Service>, Failure> {
    let mut catalog =
        models_dev::Service::new(options).map_err(|_| unavailable("model catalog"))?;
    if let Some(raw) = bundled {
        catalog = catalog.with_bundled_raw(raw);
    }
    Ok(Arc::new(catalog))
}

async fn load_model_catalog(catalog: &models_dev::Service) -> Result<(), Failure> {
    let started = Instant::now();
    catalog.get().await.map_err(|error| {
        eprintln!("production composition diagnostic: stage=model catalog; category={error:?}");
        unavailable("model catalog")
    })?;
    crate::launch::startup_stage("model_catalog", started);
    Ok(())
}

#[derive(Default)]
struct Started {
    recover: bool,
    execution: Option<&'static execution::Execution>,
    locations: Option<Locations>,
    maintenance: Option<Arc<Maintenance>>,
    dots: Option<Arc<crate::dots::Services>>,
    ready: Option<watch::Receiver<bool>>,
}

#[derive(Default)]
pub(crate) struct Shutdown {
    parent: Option<Arc<ycoding_core::extension::ParentOwner>>,
    completion: Mutex<Option<ShutdownCompletion>>,
}

impl Shutdown {
    fn with_parent(parent: Option<Arc<ycoding_core::extension::ParentOwner>>) -> Self {
        Self {
            parent,
            ..Default::default()
        }
    }

    fn begin<F>(
        &self,
        start: impl FnOnce() -> F,
    ) -> Shared<crate::dispatch::Boxed<Result<(), Failure>>>
    where
        F: std::future::Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let mut completion = self
            .completion
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        completion
            .get_or_insert_with(|| {
                let future: crate::dispatch::Boxed<Result<(), Failure>> = Box::pin(start());
                future.shared()
            })
            .clone()
    }

    pub(crate) async fn run<F>(&self, start: impl FnOnce() -> F) -> Result<(), Failure>
    where
        F: std::future::Future<Output = Result<(), Failure>> + Send + 'static,
    {
        self.begin(start).await
    }
}

pub(crate) fn cleanup_results(
    results: impl IntoIterator<Item = Result<(), Failure>>,
) -> Result<(), Failure> {
    let mut errors = results.into_iter().filter_map(Result::err);
    let Some(first) = errors.next() else {
        return Ok(());
    };
    let others = errors.collect::<Vec<_>>();
    if others.is_empty() {
        return Err(first);
    }
    let message = match first {
        Failure::Unavailable(message) => message,
        error => format!("{error:?}"),
    };
    Err(Failure::Unavailable(format!(
        "{message}; additional cleanup failures: {others:?}"
    )))
}

pub(crate) fn shutdown_reason(failure: &Failure) -> String {
    match failure {
        Failure::Unavailable(message) => message.clone(),
        Failure::ServiceUnavailable { service, message } => format!("{service}: {message}"),
        Failure::Coordination { reason, .. } => (*reason).to_owned(),
        _ => "unclassified failure".to_owned(),
    }
}

pub(crate) fn bootstrap_failure(primary: Failure, released: Result<(), Failure>) -> Failure {
    match released {
        Ok(()) => primary,
        Err(_) if matches!(&primary, Failure::ServiceUnavailable { .. }) => {
            tracing::error!("Cleanup after a failed production startup also failed");
            primary
        }
        Err(released) => {
            let message = match primary {
                Failure::Unavailable(message) => message,
                error => format!("{error:?}"),
            };
            Failure::Unavailable(format!("{message}; cleanup failure: {released:?}"))
        }
    }
}

pub(crate) async fn close_parent(
    parent: Option<&ycoding_core::extension::ParentOwner>,
) -> Result<(), Failure> {
    let Some(parent) = parent else {
        return Ok(());
    };
    parent.retire();
    let closed = parent
        .close()
        .await
        .map_err(|error| Failure::Unavailable(format!("parent plugin cleanup: {error}")));
    let joined = parent
        .join()
        .await
        .map_err(|error| Failure::Unavailable(format!("parent plugin join: {error}")));
    cleanup_results([closed, joined])
}

async fn sleep_holds(
    client: &Client,
    awake: ycoding_core::platform::keep_awake::Service,
) -> Result<autonomy::Service, Failure> {
    let autonomy = autonomy::Service::new(client.clone()).with_keep_awake(awake);
    autonomy
        .migrate_stored_autonomy()
        .await
        .map_err(|error| stage_failed("stored autonomy", error))?;
    autonomy
        .rehydrate()
        .await
        .map_err(|error| stage_failed("sleep keep-awake holds", error))?;
    Ok(autonomy)
}

impl Core {
    pub async fn production(
        owner: &owner::Handle,
        client: Client,
        production: Production,
    ) -> Result<Self, Failure> {
        Self::production_with_recovery(owner, client, production, BootstrapOptions::default()).await
    }

    pub(crate) async fn production_with_recovery(
        owner: &owner::Handle,
        client: Client,
        production: Production,
        options: BootstrapOptions,
    ) -> Result<Self, Failure> {
        owner
            .register_bootstrap(client, production, options)?
            .await?
    }

    pub(crate) async fn production_registered(
        client: Client,
        production: Production,
        options: BootstrapOptions,
        context: owner::Context,
    ) -> Result<Core, Failure> {
        if !options.roots_initialized {
            production
                .configuration
                .roots
                .initialize()
                .map_err(|_| unavailable("runtime directories"))?;
        }
        if let Err(stop) = ycoding_core::session::refinement::recover(
            &production.configuration.roots.data,
            &client,
        )
        .await
        {
            use ycoding_core::session::refinement::Stop;
            let cause = match stop {
                Stop::Busy => "busy",
                Stop::Scope => "scope",
                Stop::Storage => "storage",
                _ => "unresolved",
            };
            tracing::warn!(
                stage = "refinement_recovery",
                cause,
                "Local trial recovery deferred"
            );
        }
        let credentials = credential::Service::new(client.clone());
        let events = Feed::attach(&client);
        let git = Arc::new(git::Service::new(16 * 1024 * 1024));
        let globals_started = Instant::now();
        let (globals, global, catalog_loaded, sessions) = match async {
            let (configuration, catalog) = match options.pending {
                Some(inputs) => (inputs.configuration, Some(inputs.catalog)),
                None => (
                    prepare_configuration(production.configuration.clone()),
                    None,
                ),
            };
            let global = configuration
                .await
                .map_err(|_| unavailable("global configuration"))??;
            let (catalog, catalog_loaded) = match catalog {
                Some(task) => task.await.map_err(|_| unavailable("model catalog"))??,
                None => (model_catalog(production.catalog.clone(), None)?, false),
            };
            let accounts = globals::Globals::claude_accounts(
                options
                    .sign_ins
                    .as_ref()
                    .unwrap_or(&production.configuration.roots.data),
            )?
            .with_cli_environment(&production.configuration.env)
            .await;
            let index_started = Instant::now();
            let store = client.clone();
            let sessions = ycoding_core::exec::spawn_blocking(move || {
                let sessions = Service::new(store);
                sessions.recover_index_if_needed()?;
                sessions.index_snapshot()?;
                Ok::<_, ycoding_core::ycoding_store::Error>(sessions)
            })
            .await
            .map_err(|_| stage_failed("Session index", "recovery worker unavailable"))?
            .map_err(|error| stage_failed("Session index", error.startup_guidance()))?;
            crate::launch::startup_stage("session_index", index_started);
            let composition = composition::Composition::start_reports_for_version(
                client.clone(),
                production.analytics.clone(),
                options.ready.clone(),
                options.operational_version.clone(),
            )?;
            let semantic = globals::Globals::semantic(client.clone(), &production).await?;
            globals::Globals::start_with_catalog(
                client.clone(),
                &production,
                credentials.clone(),
                events.clone(),
                git.clone(),
                composition,
                accounts,
                catalog,
                &global,
                semantic,
            )
            .map(|globals| (globals, global, catalog_loaded, sessions))
        }
        .await
        {
            Ok(globals) => globals,
            Err(error) => {
                let parent = context.parent_owner();
                let parent = close_parent(parent.as_deref()).await;
                let released = credentials
                    .shutdown()
                    .await
                    .map_err(|_| unavailable("credentials"));
                if released.is_err() {
                    tracing::error!("credential release after a failed bootstrap failed");
                }
                return Err(bootstrap_failure(
                    error,
                    cleanup_results([parent, released]),
                ));
            }
        };
        crate::launch::startup_stage("global_services", globals_started);
        let mut started = Started {
            recover: options.recover,
            ready: options.ready,
            ..Default::default()
        };
        match Core::bootstrap(
            Bootstrap {
                sessions,
                catalog_loaded,
                global,
                client,
                production,
                credentials: credentials.clone(),
                events,
                git,
                globals: globals.clone(),
            },
            &mut started,
            &context,
        )
        .await
        {
            Ok(core) => Ok(core),
            Err(error) => {
                let library = context.drain_library().await.result();
                let released = release(
                    &globals,
                    &credentials,
                    started.execution,
                    started.locations.as_ref(),
                    started.maintenance.as_ref(),
                    started.dots.as_ref(),
                    context.parent_owner().as_deref(),
                )
                .await;
                if released.is_err() {
                    tracing::error!("releasing owners after a failed bootstrap failed");
                }
                Err(bootstrap_failure(
                    error,
                    cleanup_results([library, released]),
                ))
            }
        }
    }

    async fn bootstrap(
        input: Bootstrap,
        started: &mut Started,
        context: &owner::Context,
    ) -> Result<Self, Failure> {
        let Bootstrap {
            sessions,
            catalog_loaded,
            global,
            client,
            production,
            credentials,
            events,
            git,
            globals,
        } = input;
        let config_options = production.configuration.clone();
        let lid_path = production
            .configuration
            .roots
            .state
            .join("keep-awake-lid.json");
        let remote_state_dir = production.configuration.roots.state.clone();
        let switches_path = production
            .configuration
            .roots
            .state
            .join(ycoding_core::resources::switches::FILE);
        let switches = Arc::new(
            ycoding_core::exec::spawn_blocking(move || {
                ycoding_core::resources::switches::Switches::open(switches_path)
            })
            .await
            .map_err(|_| unavailable("integration switches"))?,
        );
        let catalog_fut = async {
            if !catalog_loaded {
                load_model_catalog(&globals.catalog).await?;
            }
            globals.start_catalog_refresh()
        };
        let config_fut = async move {
            ycoding_core::exec::spawn_blocking(move || {
                let settings = retention_settings_with_initial(&config_options, &global);
                Ok::<_, Failure>((global, settings))
            })
            .await
            .map_err(|_| unavailable("global configuration"))?
        };
        let backfill_fut = async {
            sessions
                .backfill_admissions()
                .await
                .map_err(|error| stage_failed("Session admission projection", error))
        };
        let interrupted_fut = async {
            let started = Instant::now();
            sessions
                .reconcile_interrupted(crate::ids::now_millis())
                .await
                .map_err(|error| stage_failed("interrupted steps", error))?;
            sessions
                .cancel_interrupted_compactions(crate::ids::now_millis())
                .await
                .map_err(|error| stage_failed("interrupted compactions", error))?;
            match sessions
                .protect_covered_history(crate::ids::now_millis())
                .await
            {
                Err(error) if error.stops_start() => {
                    return Err(stage_failed("compaction history protection", error));
                }
                Err(error) => {
                    tracing::warn!(%error, "compaction history protection is incomplete");
                }
                Ok(_) => {}
            }
            crate::launch::startup_stage("interrupted_steps", started);
            Ok::<(), Failure>(())
        };
        let shell_fut = async {
            let started = Instant::now();
            let (reconciled, processes) = ledger::Ledger::new(client.clone())
                .reconcile_and_snapshot(ledger::TERMINATE_GRACE)
                .await
                .map_err(|error| stage_failed("shell ledger", error))?;
            if reconciled.process_list_unavailable || !reconciled.signal_failures.is_empty() {
                tracing::warn!(
                    observation_unavailable = reconciled.process_list_unavailable,
                    signal_failures = reconciled.signal_failures.len(),
                    "shell process reconciliation deferred unresolved claims"
                );
            }
            crate::launch::startup_stage("shell_ledger", started);
            Ok::<_, Failure>((reconciled, processes))
        };
        let sleep_fut = async {
            let keep_awake = ycoding_core::platform::keep_awake::Service::open(lid_path).await;
            let autonomy = sleep_holds(&client, keep_awake.clone()).await?;
            Ok::<_, Failure>((keep_awake, autonomy))
        };
        let remote_fut = async {
            let remote_started = Instant::now();
            let remote = crate::connector::Control::open(&remote_state_dir)
                .await
                .map_err(|error| stage_failed("remote control", format!("{error:?}")))?;
            crate::launch::startup_stage("remote_state", remote_started);
            Ok::<_, Failure>(remote)
        };
        let (
            catalog_res,
            config_res,
            backfill_res,
            interrupted_res,
            shell_res,
            sleep_res,
            remote_res,
        ) = futures_util::join!(
            catalog_fut,
            config_fut,
            backfill_fut,
            interrupted_fut,
            shell_fut,
            sleep_fut,
            remote_fut
        );
        let keep_awake_cleanup = sleep_res
            .as_ref()
            .ok()
            .map(|(keep_awake, _)| keep_awake.clone());
        let phase1 = (|| -> Result<_, Failure> {
            catalog_res?;
            let (global, settings) = config_res?;
            backfill_res?;
            interrupted_res?;
            let process_snapshot = shell_res?;
            let (keep_awake, autonomy) = sleep_res?;
            let remote = remote_res?;
            Ok((
                global,
                settings,
                process_snapshot,
                keep_awake,
                autonomy,
                remote,
            ))
        })();
        let (global, settings, (shell_recovery, process_snapshot), keep_awake, autonomy, remote) =
            match phase1 {
                Ok(values) => values,
                Err(error) => {
                    if let Some(keep_awake) = keep_awake_cleanup {
                        keep_awake.close().await;
                    }
                    return Err(error);
                }
            };
        let feed = events.clone();
        let antigravity = globals.antigravity.clone();
        let factory = Arc::new(Factory {
            parent_plugins: context.parent_plugins(),
            settings,
            options: production.configuration,
            catalog_refresh: production.catalog.fetch,
            client: client.clone(),
            events: events.clone(),
            credentials,
            antigravity,
            executor: provider_executor(),
            git,
            publisher: Arc::new(move |event| {
                feed.publish(crate::services::ephemeral(&event)?);
                Ok(())
            }),
            steer: production.steer,
            ripgrep: production.ripgrep,
            globals,
            locations: Default::default(),
            orchestration: Default::default(),
            generations: Default::default(),
            switches,
        });
        let global_writer = Arc::new((*global).clone().with_mutation_policy(
            config::MutationPolicy(Arc::new(|mutation| {
                matches!(
                    mutation,
                    config::Mutation::Configuration(target)
                        if target.scope == config::Scope::Global
                )
            })),
        ));
        // Location composition resolves prompts with the repository layer available.
        let configuration = factory.configuration_with_agents(&global, Vec::new())?;
        let (reviews, delivery) = crate::session_review::service(sessions.clone());
        let review_limit = configuration.guardrails.limits.reviews as usize;
        let locations = Locations::new(
            client.clone(),
            sessions.clone(),
            configuration,
            events.clone(),
            autonomy.clone(),
            reviews.clone(),
        )
        .with_factory(factory.clone());
        started.locations = Some(locations.clone());
        let _ = factory.locations.set(locations.downgrade());
        let _ = factory.globals.locations.set(locations.downgrade());
        factory.globals.composition.wake().notify();
        let goal_locations = locations.clone();
        let steer = factory.steer.clone().unwrap_or_else(|| {
            Arc::new(crate::session_autonomy::goals(
                sessions.clone(),
                goal_locations,
            ))
        });
        let restart_steer = started.recover.then(|| steer.clone());
        let execution = execution::Execution::install(
            sessions.clone(),
            Arc::new(locations.clone()),
            ycoding_core::job::Jobs::new(),
            Some(steer),
        )
        .map_err(|_| unavailable("process-global Session execution"))?;
        started.execution = Some(execution);
        execution
            .bind_status(events.clone())
            .map_err(|_| unavailable("Session status feed"))?;
        let orchestration = orchestration::Service::new(
            sessions.clone(),
            Arc::new(crate::services::LocalExecution(execution)),
        )
        .with_questions({
            let locations = locations.downgrade();
            Arc::new(move |child| {
                let locations = locations.clone();
                Box::pin(async move {
                    let (_, services) = locations
                        .upgrade()
                        .ok_or(())?
                        .session_async(&child)
                        .await
                        .map_err(|_| ())?;
                    Ok(services.questions.clone())
                })
            })
        })
        .with_reviews(policy::Reviews {
            service: reviews.clone(),
            limit: review_limit,
        })
        .with_launch_gate({
            let coordination = factory.globals.coordination.clone();
            Arc::new(move |session| {
                ycoding_core::coordination::runtime::subagent_launch_block(&coordination, session)
            })
        });
        let _ = factory.orchestration.set(orchestration.clone());
        let resources = Arc::downgrade(&factory.globals);
        let loaded = locations.downgrade();
        orchestration.bind_retirement_resources(move |id| {
            let (Some(globals), Some(locations), Some(owner)) = (
                resources.upgrade(),
                loaded.upgrade(),
                id.as_lossless().as_str(),
            ) else {
                return true;
            };
            locations.owns_resources(id)
                || globals.interaction.owns_resources(owner)
                || globals.admission.owns_resources(owner)
                || globals.computer.owns_resources(owner)
                || globals.generation.owns_resources(id)
        });
        delivery.bind(orchestration.clone(), execution);
        let coordination_runtime = crate::coordination::bind(crate::coordination::Bindings {
            coordination: factory.globals.coordination.clone(),
            sessions: sessions.clone(),
            execution,
            locations: locations.downgrade(),
            settings: crate::coordination::configured_settings(global.clone()),
            configuration: Some(global_writer.clone()),
        });
        factory
            .globals
            .coordination_runtime
            .set(coordination_runtime.clone())
            .map_err(|_| unavailable("Project runtime"))?;
        let publisher = factory.publisher.clone();
        let credentials = factory.credentials.clone();
        let resolver_locations = locations.clone();
        let catalog_roots = factory.options.roots.clone();
        let catalog_globals = factory.globals.clone();
        let catalog_refresh = factory.catalog_refresh;
        let catalogs = Arc::new(move |info: &location::Info| {
            let services = resolver_locations
                .location(
                    info.directory.as_lossless(),
                    info.workspace_id.as_ref().map(|id| id.as_lossless()),
                )
                .map_err(|_| "Location services unavailable".to_owned())?;
            let composed = services
                .production
                .as_ref()
                .ok_or_else(|| "Production services unavailable".to_owned())?;
            let held = services.clone();
            let refresh_locations = resolver_locations.clone();
            let refresh_info = info.clone();
            let refresh_globals = catalog_globals.clone();
            let refresh: crate::services::CatalogTask = Arc::new(move || {
                let locations = refresh_locations.clone();
                let info = refresh_info.clone();
                let globals = refresh_globals.clone();
                Box::pin(async move {
                    globals
                        .wellknown
                        .refresh()
                        .await
                        .map_err(|_| "WellKnown refresh failed".to_owned())?;
                    if catalog_refresh {
                        globals
                            .catalog
                            .refresh(true)
                            .await
                            .map_err(|_| "Model discovery refresh failed".to_owned())?;
                    }
                    ycoding_core::exec::spawn_outside_composition(move || {
                        locations.reload_for(
                            &info,
                            crate::locations::ReloadCause::new("catalog_refresh"),
                        )
                    })
                    .await
                    .map_err(|_| "Location reload worker failed".to_owned())?
                    .map_err(|_| "Location reload failed".to_owned())
                })
            });
            let ready: crate::services::CatalogTask = Arc::new(move || {
                let held = held.clone();
                Box::pin(async move {
                    let _ = held;
                    Ok(())
                })
            });
            let resolve_locations = resolver_locations.clone();
            let invalidate_locations = resolver_locations.clone();
            Ok(crate::services::CatalogServices {
                session: Some(crate::services::SessionServices {
                    runner: composed.runner.clone(),
                    generate: composed.session_generate.clone(),
                    destination: Some(crate::services::DestinationServices {
                        resolve: Arc::new(move |reference| {
                            let locations = resolve_locations.clone();
                            Box::pin(async move {
                                let resolved = locations.clone();
                                let (info, _) = ycoding_core::exec::spawn_blocking(move || {
                                    resolved.resolve_move(&reference)
                                })
                                .await
                                .map_err(|_| "Destination resolution worker failed".to_owned())?
                                .map_err(|_| "Destination Location is unavailable".to_owned())?;
                                locations.record(&info, false).await.map_err(|_| {
                                    "Destination Project recording failed".to_owned()
                                })?;
                                Ok(info)
                            })
                        }),
                        invalidate: Arc::new(move |reference| {
                            let locations = invalidate_locations.clone();
                            Box::pin(async move {
                                ycoding_core::exec::spawn_blocking(move || {
                                    locations.evict(
                                        reference.directory.as_lossless(),
                                        reference.workspace_id.as_ref().map(|id| id.as_lossless()),
                                    )
                                })
                                .await
                                .map_err(|_| "Destination invalidation worker failed".to_owned())?
                                .map_err(|_| "Destination invalidation failed".to_owned())
                            })
                        }),
                    }),
                }),
                models: composed.models.clone(),
                agents: services.agents.clone(),
                commands: composed.commands.clone(),
                references: composed.references.clone(),
                skills: composed.skills.clone(),
                roots: catalog_roots.clone(),
                diagnostics: composed
                    .configuration
                    .diagnostics
                    .iter()
                    .chain(&composed.extension_diagnostics)
                    .chain(&composed.plugin_diagnostics)
                    .cloned()
                    .collect(),
                plugins: composed.plugins.clone(),
                activation: Some(composed.activation.clone()),
                ready,
                refresh,
                generate: composed.generate.clone(),
            })
        });
        let integration_locations = locations.clone();
        let integration_globals = factory.globals.clone();
        let integrations = Arc::new(move |info: &location::Info| {
            let services = integration_locations
                .location(
                    info.directory.as_lossless(),
                    info.workspace_id.as_ref().map(|id| id.as_lossless()),
                )
                .map_err(|_| "Location services unavailable".to_owned())?;
            Ok(crate::services::IntegrationServices {
                registry: services
                    .production
                    .as_ref()
                    .ok_or_else(|| "Production services unavailable".to_owned())?
                    .integrations
                    .clone(),
                wellknown: Some(integration_globals.wellknown.clone()),
            })
        });
        let mcp_locations = locations.clone();
        let mcp = Arc::new(move |info: &location::Info| {
            let services = mcp_locations
                .location(
                    info.directory.as_lossless(),
                    info.workspace_id.as_ref().map(|id| id.as_lossless()),
                )
                .map_err(|_| "Location services unavailable".to_owned())?;
            Ok(services
                .production
                .as_ref()
                .ok_or_else(|| "Production services unavailable".to_owned())?
                .mcp
                .clone())
        });
        let platform_locations = locations.clone();
        let platform = Arc::new(move |reference: &location::Ref| {
            let services = platform_locations
                .location(
                    reference.directory.as_lossless(),
                    reference.workspace_id.as_ref().map(|id| id.as_lossless()),
                )
                .map_err(|_| "Location services unavailable".to_owned())?;
            Ok(services
                .production
                .as_ref()
                .ok_or_else(|| "Production services unavailable".to_owned())?
                .platform
                .clone())
        });
        let isolated_locations = locations.clone();
        let isolated = Arc::new(move |reference: &location::Ref| {
            let services = isolated_locations
                .location(
                    reference.directory.as_lossless(),
                    reference.workspace_id.as_ref().map(|id| id.as_lossless()),
                )
                .map_err(|_| "Location services unavailable".to_owned())?;
            Ok(services
                .production
                .as_ref()
                .ok_or_else(|| "Production services unavailable".to_owned())?
                .isolated
                .clone())
        });
        let quota = Arc::new(factory.globals.claude.quota.clone());
        let schedule = quota.clone();
        let wake_quota = factory.globals.composition.wake();
        let usage_locations = locations.clone();
        let provider_usage = Arc::new(move |info: &location::Info| {
            let held = usage_locations
                .loaded_location(
                    info.directory.as_lossless(),
                    info.workspace_id.as_ref().map(|id| id.as_lossless()),
                )
                .map_err(|_| "Location services unavailable".to_owned())?;
            let generation = held
                .production
                .as_ref()
                .ok_or_else(|| "Production services unavailable".to_owned())?
                .generation;
            if !usage_locations.is_current(&held) {
                return Err("Location services unavailable".to_owned());
            }
            Ok(crate::services::ProviderUsageServices {
                quota: quota.clone(),
                generation,
            })
        });
        let browser = factory.globals.browser.clone();
        let maintenance = Maintenance::new(&factory);
        if shell_recovery.needs_retry() {
            *maintenance
                .shell_recovery
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(shell_recovery);
        }
        let events_key = factory.options.roots.data.join("mcp-events-native.key");
        started.maintenance = Some(maintenance.clone());
        maintenance.subscribe(
            &factory,
            autonomy.changes(),
            AutonomyConsumers {
                locations: locations.clone(),
                orchestration: orchestration.clone(),
                reviews: reviews.clone(),
            },
        )?;
        let incidents = ycoding_core::model_incident::Service::new(client.clone());
        let event_authorization = Arc::new(
            crate::connector::mcp_events_authorization::Authorizer::production(remote.clone())
                .map_err(|_| unavailable("MCP Events authorization"))?,
        );
        remote
            .server()
            .install_authorization(event_authorization.clone())?;
        let event_service = Arc::new(ycoding_core::mcp_events::Service::new(
            ycoding_core::mcp_events::Dependencies {
                store: client.clone(),
                authorization: event_authorization.clone(),
                transport: Arc::new(ycoding_core::mcp_events::protected_http::ProtectedHttp::new()),
                secrets: ycoding_core::mcp_events::Secrets::File(events_key),
                clock: Arc::new(crate::ids::now_millis),
            },
        ));
        remote.server().install_events(event_service.clone())?;
        event_service
            .start(events.clone())
            .map_err(|_| unavailable("MCP Events capture"))?;
        let native_catalogs = dots_catalogs(factory.clone());
        let goal = crate::goal_decisions::bind(crate::goal_decisions::Bindings {
            client: client.clone(),
            autonomy: autonomy.clone(),
            execution,
            orchestration: orchestration.clone(),
            locations: locations.downgrade(),
            settings: crate::coordination::configured_settings(global.clone()),
        });
        let dots_settings = crate::dots::Settings {
            owner: context.handle(),
            client: client.clone(),
            global,
            credentials: credentials.clone(),
            sessions: sessions.clone(),
            execution,
            locations: locations.clone(),
            git: factory.git.clone(),
            orchestration: orchestration.clone(),
            coordination_runtime: Some(coordination_runtime.clone()),
            reviews: reviews.clone(),
            events: events.clone(),
            catalogs: native_catalogs,
            auth: factory.globals.auth.clone(),
            preparation: factory.globals.preparation.clone(),
            env: factory.options.env.clone(),
            state: factory.options.roots.state.clone(),
            home: factory.options.roots.os_home.clone(),
            data: factory.options.roots.data.clone(),
            mcp_events: event_service.clone(),
            mcp_event_authorization: event_authorization.native(),
            codex_home: factory
                .options
                .env
                .get("CODEX_HOME")
                .cloned()
                .unwrap_or_else(|| {
                    factory
                        .options
                        .roots
                        .home
                        .join(".codex")
                        .to_string_lossy()
                        .into_owned()
                }),
        };
        let recover = started.recover;
        let tasks_fut = async {
            let tasks_started = Instant::now();
            ycoding_core::tools::builtin::video_gen::recover(&sessions)
                .await
                .map_err(|error| stage_failed("video job recovery", error))?;
            if recover {
                orchestration
                    .recover_restart()
                    .await
                    .map_err(|error| stage_failed("managed task recovery", error))?;
            } else {
                orchestration
                    .reconcile_stale_with_snapshot(process_snapshot.as_ref())
                    .await
                    .map_err(|error| stage_failed("stale tasks", error))?;
            }
            if let Err(error) = orchestration.dispatch_notifications().await
                && error.stops_start()
            {
                return Err(stage_failed("notification outbox", error));
            }
            reviews
                .reconcile(crate::ids::now_millis())
                .await
                .map_err(|error| stage_failed("review reconciliation", error))?;
            crate::launch::startup_stage("managed_tasks", tasks_started);
            Ok::<(), Failure>(())
        };
        let dots_fut = async {
            let dots_started = Instant::now();
            let dots = Arc::new(crate::dots::Services::start(dots_settings).await?);
            crate::launch::startup_stage("dots_services", dots_started);
            Ok::<_, Failure>(dots)
        };
        let forms_fut = async {
            let forms_started = Instant::now();
            locations.restore_forms().await?;
            crate::launch::startup_stage("pending_forms", forms_started);
            Ok::<(), Failure>(())
        };
        let (tasks_res, dots_res, forms_res) = futures_util::join!(tasks_fut, dots_fut, forms_fut);
        if let Ok(dots) = &dots_res {
            started.dots = Some(dots.clone());
        }
        tasks_res?;
        let dots = dots_res?;
        forms_res?;
        maintenance
            .attach_coordination(coordination_runtime.clone(), events.clone())
            .await?;
        maintenance
            .attach_goal(&goal, &events, autonomy.clone(), restart_steer)
            .await?;
        if recover {
            *maintenance
                .previous_owner
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(orchestration.clone());
        }
        let start = {
            let maintenance = maintenance.clone();
            let factory = factory.clone();
            let sessions = sessions.clone();
            let locations = locations.clone();
            async move {
                maintenance
                    .start(sessions, execution, factory, locations)
                    .await
            }
        };
        if let Some(mut ready) = started.ready.take() {
            let mut stop = maintenance.stop.subscribe();
            let task = ycoding_core::exec::spawn(async move {
                let ready_ok = {
                    let ready_wait = std::pin::pin!(ready.wait_for(|ready| *ready));
                    let stop_wait = std::pin::pin!(stop.wait_for(|stopped| *stopped));
                    match futures_util::future::select(ready_wait, stop_wait).await {
                        futures_util::future::Either::Left((result, _)) => result.is_ok(),
                        futures_util::future::Either::Right(_) => return Ok(()),
                    }
                };
                if !ready_ok && !*ready.borrow_and_update() {
                    return Ok(());
                }
                let result = start.await;
                if let Err(error) = &result {
                    tracing::error!(?error, "Runtime maintenance could not start");
                }
                result
            });
            *maintenance
                .startup
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(task);
        } else {
            start.await?;
        }
        let mut snapshot = Self {
            generation: factory.globals.generation.clone(),
            usage_dashboard: Some(factory.globals.usage_dashboard.clone()),
            coordination: factory.globals.coordination.clone(),
            coordination_runtime: Some(coordination_runtime),
            captured: crate::remote_derived::captured::Cache::attach(&client),
            integrations: Some(integrations),
            mcp: Some(mcp),
            catalogs: Some(catalogs),
            antigravity: Some(factory.antigravity.clone()),
            remote: Some(remote),
            dots: Some(dots),
            local_mcp: factory.globals.local_mcp.clone(),
            publisher,
            credentials,
            browser: Some(browser),
            isolated_browser: Some(isolated),
            interaction: Some(factory.globals.interaction.clone()),
            platform: Some(platform),
            configuration: Some({
                let factory = factory.clone();
                let locations = locations.clone();
                Arc::new(move |location| {
                    let mut configuration = factory
                        .read_configuration(location.directory.as_lossless())
                        .map_err(|_| "Location configuration unavailable".to_owned())?;
                    let sets = locations.current_sets();
                    if let Some(composed) = sets
                        .iter()
                        .filter(|set| {
                            set.info.directory == location.directory
                                && set.info.workspace_id == location.workspace_id
                        })
                        .filter_map(|set| set.production.as_ref())
                        .find(|composed| composed.configuration.entries == configuration.entries)
                    {
                        Arc::make_mut(&mut configuration)
                            .diagnostics
                            .extend(composed.plugin_diagnostics.iter().cloned());
                    }
                    Ok(configuration)
                })
            }),
            roots: Some(factory.options.roots.clone()),
            global_configuration: Some(global_writer),
            attachments: Some(Arc::new(
                attachment_store::Store::new(factory.options.roots.data.clone())
                    .map_err(|_| unavailable("managed attachments"))?,
            )),
            platform_default_location: None,
            telemetry: ycoding_core::telemetry::Service::new(
                client,
                factory.settings.reload.clone(),
            ),
            keep_awake,
            switches: factory.switches.clone(),
            launch_mode: crate::launch::Mode::Default,
            repair: false,
            provider_usage: Some(provider_usage),
            refresh_quota_schedule: Some(Arc::new(move |global| {
                if schedule.reload_configuration(global) {
                    wake_quota.notify_quota();
                }
            })),
            usage_published: Some(factory.globals.composition.usage_published()),
            quota_published: Some(factory.globals.composition.quota_published()),
            usage_analytics_starting: Some(factory.globals.composition.usage_analytics_starting()),
            retention: factory.settings.current.clone(),
            state: factory.options.roots.state.clone(),
            sessions: sessions.clone(),
            execution,
            autonomy,
            events,
            locations,
            orchestration,
            reviews,
            incidents,
            maintenance: Some(maintenance),
            goal_workers: Default::default(),
            voice_media: Default::default(),
            shutdown: Arc::new(Shutdown::with_parent(context.parent_owner())),
            lifetime: None,
        };
        snapshot
            .register_voice_handler(Arc::new(crate::voice::Coordinator::new(
                &factory.options.env,
            )))
            .map_err(|_| unavailable("voice handler"))?;
        let mut core = snapshot.clone();
        snapshot.shutdown = Arc::new(Shutdown::with_parent(context.parent_owner()));
        core.lifetime = Some(context.retain(
            context.production_retirement(),
            Box::pin(async move { owner::Report::runtime(snapshot.shutdown_owned().await) }),
        ));
        Ok(core)
    }

    pub async fn shutdown(&self) -> Result<(), Failure> {
        if let Some(lifetime) = &self.lifetime {
            return lifetime.close().await.result();
        }
        self.shutdown
            .run(|| {
                let mut owner = self.clone();
                owner.lifetime = None;
                owner.shutdown = Arc::new(Shutdown::with_parent(self.shutdown.parent.clone()));
                async move { owner.shutdown_owned().await }
            })
            .await
    }

    async fn shutdown_owned(&self) -> Result<(), Failure> {
        self.goal_workers.shutdown().await;
        if let Some(parent) = &self.shutdown.parent {
            parent.retire();
        }
        let events = self.remote.as_ref().map(|remote| remote.server());
        if let Some(maintenance) = &self.maintenance {
            let checkpoint = self.locations.checkpoint_forms().await;
            let released = release(
                &maintenance.globals,
                &maintenance.credentials,
                Some(self.execution),
                Some(&self.locations),
                Some(maintenance),
                self.dots.as_ref(),
                self.shutdown.parent.as_deref(),
            )
            .await;
            let events = match events {
                Some(events) => events.shutdown().await,
                None => Ok(()),
            };
            return cleanup_results([checkpoint, released, events]);
        }
        let dots = match &self.dots {
            Some(dots) => dots.shutdown().await,
            None => Ok(()),
        };
        let dashboard = match &self.usage_dashboard {
            Some(dashboard) => dashboard
                .shutdown()
                .await
                .map_err(|_| unavailable("Usage dashboard worker")),
            None => Ok(()),
        };
        let execution = self
            .execution
            .shutdown()
            .await
            .map_err(|_| unavailable("Session execution"));
        let jobs = self
            .execution
            .jobs()
            .shutdown()
            .await
            .map_err(|_| unavailable("Jobs"));
        let events = match events {
            Some(events) => events.shutdown().await,
            None => Ok(()),
        };
        cleanup_results([
            dots,
            dashboard,
            execution,
            jobs,
            {
                let locations = self.locations.clone();
                ycoding_core::exec::spawn_blocking(move || locations.close())
                    .await
                    .unwrap_or_else(|_| Err(unavailable("Location shutdown")))
            },
            close_parent(self.shutdown.parent.as_deref()).await,
            events,
        ])
    }
}

async fn release(
    globals: &globals::Globals,
    credentials: &credential::Service,
    execution: Option<&'static execution::Execution>,
    locations: Option<&Locations>,
    maintenance: Option<&Arc<Maintenance>>,
    dots: Option<&Arc<crate::dots::Services>>,
    parent: Option<&ycoding_core::extension::ParentOwner>,
) -> Result<(), Failure> {
    if let Some(parent) = parent {
        parent.retire();
    }
    let results = [
        match maintenance {
            Some(maintenance) => {
                let goal = maintenance.stop_goal().await;
                let coordination = maintenance.stop_coordination().await;
                cleanup_results([goal, coordination])
            }
            None => Ok(()),
        },
        match dots {
            Some(dots) => dots.shutdown().await,
            None => Ok(()),
        },
        globals.meetings.shutdown().await,
        match execution {
            Some(execution) => execution
                .shutdown()
                .await
                .map_err(|_| unavailable("Session execution")),
            None => Ok(()),
        },
        match execution {
            Some(execution) => execution
                .jobs()
                .shutdown()
                .await
                .map_err(|_| unavailable("Jobs")),
            None => Ok(()),
        },
        match maintenance {
            Some(maintenance) => maintenance.stop_workers().await,
            None => Ok(()),
        },
        globals.stop_controls().await,
        globals
            .usage_dashboard
            .shutdown()
            .await
            .map_err(|_| unavailable("Usage dashboard worker")),
        globals.composition.stop_reports().await,
        locations.map_or(Ok(()), Locations::close),
        close_parent(parent).await,
        globals.close().await,
        credentials
            .shutdown()
            .await
            .map_err(|_| unavailable("credentials")),
        globals.composition.close(),
    ];
    for failure in results.iter().filter_map(|result| result.as_ref().err()) {
        tracing::error!(
            reason = %shutdown_reason(failure),
            "production shutdown stage failed"
        );
    }
    cleanup_results(results)
}

impl Factory {
    pub(crate) fn wake_usage(&self) {
        self.globals.composition.wake().notify();
    }

    pub(crate) fn usage_changed(&self, location: Option<&location::Ref>) {
        self.globals.usage_changed(location);
    }
    pub(crate) fn pricing(
        &self,
        reference: &ycoding_core::session::usage_read::PricingRef,
        current: Option<Arc<catalog::Catalog>>,
    ) -> Result<
        Option<ycoding_core::session::usage_read::Pricing>,
        ycoding_core::ycoding_store::Error,
    > {
        use ycoding_core::ycoding_store::Error;
        let catalog = if let Some(catalog) = current {
            catalog
        } else {
            let mut options = self.options.clone();
            options.directory = reference
                .directory
                .to_utf8()
                .map_err(|_| Error::Rejected("Location pricing identity is unavailable"))?
                .into();
            match std::fs::metadata(&options.directory) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(Error::Io(error)),
            }
            let sources = self
                .globals
                .composition
                .run(async {
                    Ok(self
                        .globals
                        .wellknown
                        .configuration(&self.credentials)
                        .await)
                })
                .map_err(|_| Error::Rejected("Location catalog runtime is unavailable"))?
                .map_err(|error| Error::Record(Box::new(error)))?;
            let disk = config::Configuration::load_with_sources(options, sources)
                .map_err(|error| Error::Record(Box::new(error)))?;
            let catalog = self
                .globals
                .composition
                .run(async {
                    let _discovery = self.globals.account_discovery.lock().await;
                    let mut accounts = self.globals.accounts.lock().await.clone();
                    let result = catalog::Catalog::compose_current(
                        &self.globals.catalog,
                        &disk,
                        &self.credentials,
                        &mut accounts,
                        crate::ids::now_millis(),
                        false,
                    )
                    .await;
                    *self.globals.accounts.lock().await = accounts;
                    Ok(result)
                })
                .map_err(|_| Error::Rejected("Location catalog runtime is unavailable"))?
                .map_err(|error| Error::Record(Box::new(error)))?
                .catalog;
            Arc::new(catalog)
        };
        let saved = self
            .credentials
            .all()
            .map_err(|error| Error::Record(Box::new(error)))?;
        Ok(reference.resolve(&catalog, &saved))
    }
    pub(crate) async fn cancel_session(
        &self,
        session: &ycoding_core::ycoding_schema::session::Id,
    ) -> Result<(), Failure> {
        self.globals.release_session(session.clone()).await
    }
    pub(crate) fn evict(&self, services: &crate::locations::ServiceSet) -> Result<(), Failure> {
        self.globals.composition.run(async {
            let Some(composed) = &services.production else {
                return Ok(());
            };
            let tasks = composed.stop_tasks().await;
            let observer = composed.mcp_owner.stop_observer().await;
            let controls = self.globals.flush_controls().await;
            let sessions = Service::new(self.client.clone())
                .list(&ycoding_core::session::list::Query::default())
                .map_err(|_| unavailable("evicted Session inventory"))?;
            let mut ownership = None;
            for session in sessions.iter().filter(|session| {
                session.location.directory == services.info.directory
                    && session.location.workspace_id == services.info.workspace_id
            }) {
                if let Some(execution) = execution::Execution::global() {
                    let _ = execution.request_interrupt(&session.id);
                }
                if let Err(error) = self.globals.release_session(session.id.clone()).await {
                    ownership.get_or_insert(error);
                }
                if let Some(execution) = execution::Execution::global() {
                    execution.await_idle(&session.id).await;
                }
            }
            composed.runner.shutdown().await;
            let isolated = composed
                .isolated
                .shutdown()
                .await
                .map_err(|_| unavailable("evicted isolated browser"));
            let computer = composed
                .computer
                .release_location()
                .await
                .map_err(|_| unavailable("evicted computer work"));
            tasks
                .and(observer)
                .and(controls)
                .and(ownership.map_or(Ok(()), Err))
                .and(isolated)
                .and(computer)
        })
    }
    pub(crate) fn close(&self, services: &crate::locations::ServiceSet) -> Result<(), Failure> {
        self.globals.composition.run(async {
            if let Some(standalone) = &services.standalone {
                standalone.state.close();
            }
            if let Some(composed) = &services.production {
                composed.close().await?;
            }
            Ok(())
        })
    }
    fn read_configuration(
        &self,
        directory: &LosslessString,
    ) -> Result<Arc<config::Configuration>, Failure> {
        let sources = self.globals.composition.run(async {
            self.globals
                .wellknown
                .configuration(&self.credentials)
                .await
                .map_err(|_| unavailable("WellKnown configuration"))
        })?;
        Ok(Arc::new(
            self.load_configuration(directory, sources)?
                .with_mutation_policy(config::MutationPolicy(Arc::new(|_| true))),
        ))
    }

    fn load_configuration(
        &self,
        directory: &LosslessString,
        sources: Vec<config::Source>,
    ) -> Result<config::Configuration, Failure> {
        let mut options = self.options.clone();
        options.directory = directory
            .to_utf8()
            .map_err(|_| unavailable("Location directory"))?
            .into();
        config::Configuration::load_with_sources(options, sources)
            .map_err(|_| unavailable("Location configuration"))
    }

    fn watch_sources(&self, directory: &LosslessString) -> Result<Watched, Failure> {
        use ycoding_core::platform::filesystem::watcher::{Input, Kind};
        let notify = Arc::new(maitake_sync::WaitQueue::new());
        let notified = notify.clone();
        let connections = self
            .events
            .subscribe_consumer(&["integration.connection.updated"], move || notified.wake())
            .map_err(|_| unavailable("connection source subscription"))?;
        let disk = self.load_configuration(directory, Vec::new())?;
        let roots = &self.options.roots;
        let service = &self.globals.watcher;
        let directories = disk
            .entries
            .iter()
            .filter_map(|entry| match entry {
                config::Entry::Directory(path)
                | config::Entry::AgentsDirectory(path)
                | config::Entry::ClaudeDirectory(path) => Some(path.clone()),
                _ => None,
            })
            .filter(|path| !roots.contains_runtime_data(path).unwrap_or(false))
            .collect::<Vec<_>>();
        let files = disk
            .entries
            .iter()
            .filter_map(|entry| match entry {
                config::Entry::File(path)
                | config::Entry::Document {
                    path: Some(path), ..
                } => Some(path.clone()),
                _ => None,
            })
            .filter(|file| {
                !directories
                    .iter()
                    .any(|directory| file.starts_with(directory))
            })
            .collect::<Vec<_>>();
        let legacy = disk
            .entries
            .iter()
            .filter_map(|entry| match entry {
                config::Entry::Directory(path) => Some(path),
                _ => None,
            })
            .flat_map(|directory| [directory.join("plugin"), directory.join("plugins")])
            .collect::<Vec<_>>();
        let unloaded = [
            roots.config.join("cli.json").to_string_lossy().into_owned(),
            ".cli.json.*.tmp".to_owned(),
            ".git".to_owned(),
        ];
        let subscriptions = directories
            .into_iter()
            .map(|path| (path, Kind::Directory))
            .chain(files.into_iter().map(|path| (path, Kind::File)))
            .filter_map(|(path, kind)| {
                service
                    .subscribe(Input {
                        ignore: legacy
                            .iter()
                            .filter(|directory| directory.starts_with(&path))
                            .map(|directory| directory.to_string_lossy().into_owned())
                            .chain(unloaded.iter().cloned())
                            .collect(),
                        path,
                        kind,
                    })
                    .map_err(|error| {
                        tracing::warn!(error_kind = ?error.kind(), "configuration source cannot be watched")
                    })
                    .ok()
            })
            .collect::<Vec<_>>();
        Ok(Watched {
            subscriptions,
            connections,
            notify,
        })
    }

    pub(crate) fn prepare(&self, directory: &LosslessString) -> Result<Prepared, Failure> {
        self.prepare_refresh(directory, false)
    }

    pub(crate) fn prepare_initial(&self, directory: &LosslessString) -> Result<Prepared, Failure> {
        self.prepare_catalog(directory, false, true)
    }

    pub(crate) fn prepare_refresh(
        &self,
        directory: &LosslessString,
        force: bool,
    ) -> Result<Prepared, Failure> {
        self.prepare_catalog(directory, force, false)
    }

    fn prepare_catalog(
        &self,
        directory: &LosslessString,
        force: bool,
        local: bool,
    ) -> Result<Prepared, Failure> {
        let models_updated = self.globals.catalog.refreshed();
        let wellknown_updated = self.globals.wellknown.updated();
        let watched = self.watch_sources(directory)?;
        let disk = self.read_configuration(directory)?;
        #[cfg(test)]
        if let Some(hold) = self
            .globals
            .after_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            hold();
        }
        let mut catalog = self.globals.composition.run(async {
            if local {
                let accounts = self.globals.accounts.lock().await;
                return local_catalog(&self.globals.catalog, &accounts, &self.credentials, &disk);
            }
            let _discovery = self.globals.account_discovery.lock().await;
            let mut accounts = self.globals.accounts.lock().await.clone();
            let result = catalog::Catalog::compose_current(
                &self.globals.catalog,
                &disk,
                &self.credentials,
                &mut accounts,
                crate::ids::now_millis(),
                force,
            )
            .await;
            *self.globals.accounts.lock().await = accounts;
            result
                .map(|composition| composition.catalog)
                .map_err(|_| unavailable("configured account catalog"))
        })?;
        for record in &mut catalog.providers {
            if record
                .provider
                .overlays
                .settings
                .as_ref()
                .is_some_and(|settings| settings.0.get(&"apiKey".into()).is_some())
            {
                continue;
            }
            if let Some(key) = record
                .environment
                .iter()
                .filter_map(|name| name.as_str().and_then(|name| self.options.env.get(name)))
                .find(|value| !value.is_empty())
            {
                record
                    .provider
                    .overlays
                    .settings
                    .get_or_insert_with(Default::default)
                    .0
                    .insert("apiKey".into(), JsonValue::String(key.as_str().into()));
            }
        }
        let pending_catalog_discovery =
            local && needs_remote_catalog_discovery(&catalog, &disk, &self.credentials)?;
        let path = |text: &LosslessString| {
            text.to_utf8()
                .map(std::path::PathBuf::from)
                .map_err(|_| unavailable("Location directory"))
        };
        let location_directory = path(directory)?;
        let roots = &self.options.roots;
        let repository = self
            .git
            .discover(&location_directory)
            .map_err(|_| unavailable("Location repository"))?;
        let repository_resources = repository_resource_path(roots, repository.as_ref())?;
        let builtin_agents = self.builtin_agents_at(repository_resources.as_deref())?;
        let configuration = self.configuration_with_agents(&disk, builtin_agents.clone())?;
        let skills = skill::Service::from_entries(
            &disk.entries,
            &location_directory,
            &roots.home,
            &roots.cache,
        )
        .map_err(|_| unavailable("skill catalog"))?;
        Ok(Prepared {
            configuration,
            disk,
            models: Arc::new(model::Resolver::new(catalog)),
            builtin_agents: agent::Service::new(builtin_agents),
            repository,
            repository_resources,
            skills: Arc::new(maitake_sync::Mutex::new(skills)),
            refresh: if force {
                reference::Refresh::Fetch
            } else {
                reference::Refresh::Cached
            },
            models_updated,
            wellknown_updated,
            pending_catalog_discovery,
            watched: Some(watched),
        })
    }

    #[cfg(test)]
    fn builtin_agents(&self) -> Result<Vec<ycoding_core::ycoding_schema::agent::Info>, Failure> {
        self.builtin_agents_at(None)
    }

    fn builtin_agents_at(
        &self,
        repository: Option<&std::path::Path>,
    ) -> Result<Vec<ycoding_core::ycoding_schema::agent::Info>, Failure> {
        let mut builtins = agent::builtin::catalog_with_repository(
            &self.options.roots,
            ycoding_core::ycoding_schema::session_scope::Scope::Bound,
            repository,
        )
        .map_err(|error| Failure::Unavailable(format!("built-in agent catalog: {error}")))?;
        builtins.push(ycoding_core::session::analysis::analysis_agent());
        Ok(builtins)
    }

    #[cfg(test)]
    fn configuration(&self, disk: &config::Configuration) -> Result<Configuration, Failure> {
        self.configuration_with_agents(disk, self.builtin_agents()?)
    }

    fn configuration_with_agents(
        &self,
        disk: &config::Configuration,
        builtin_agents: Vec<ycoding_core::ycoding_schema::agent::Info>,
    ) -> Result<Configuration, Failure> {
        let roots = &self.options.roots;
        let agents = Arc::new(
            agent::Service::from_entries(&disk.entries, &roots.home, builtin_agents, &mut vec![])
                .map_err(|_| unavailable("agent configuration"))?,
        );
        let mut limits = Limits::default();
        let settings = disk.latest("guardrails");
        for (key, target) in [
            ("max_concurrent_shells", &mut limits.shells),
            ("max_concurrent_subagents", &mut limits.subagents),
            ("max_pending_reviews", &mut limits.reviews),
        ] {
            if let Some(JsonValue::Number(value)) = field(settings, key) {
                *target = *value as u64;
            }
        }
        if let Some(JsonValue::Number(value)) = field(settings, "shell_wait_seconds") {
            limits.shell_wait = Duration::from_secs(*value as u64);
        }
        Ok(Configuration {
            agents,
            publisher: Arc::new(|_| Ok(())),
            helpers: None,
            guardrails: Settings {
                workdir: "".into(),
                custom: tools::guardrails(disk),
                enabled: field(settings, "enabled") != Some(&JsonValue::Bool(false)),
                limits,
            },
            snapshots: SnapshotSettings {
                git: self.git.clone(),
                data: roots.data.clone(),
                enabled: disk.latest("snapshots") != Some(&JsonValue::Bool(false)),
            },
        })
    }

    pub(crate) fn compose(
        &self,
        services: &crate::locations::ServiceSet,
        prepared: Prepared,
        boot: bool,
        previous: Option<&Composed>,
    ) -> Result<Composed, Failure> {
        self.globals
            .composition
            .run(self.compose_started(services, prepared, boot, previous))
    }

    async fn compose_started(
        &self,
        services: &crate::locations::ServiceSet,
        mut prepared: Prepared,
        boot: bool,
        previous: Option<&Composed>,
    ) -> Result<Composed, Failure> {
        let watched = prepared
            .watched
            .take()
            .ok_or_else(|| unavailable("configuration watcher sources"))?;
        let generation = self
            .generations
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let roots = &self.options.roots;
        let directory = std::path::PathBuf::from(
            services
                .info
                .directory
                .as_lossless()
                .to_utf8()
                .map_err(|_| unavailable("Location directory"))?,
        );
        let project = std::path::PathBuf::from(
            services
                .info
                .project
                .directory
                .as_lossless()
                .to_utf8()
                .map_err(|_| unavailable("Project directory"))?,
        );
        let repository = prepared.repository.clone();
        let semantic = self.globals.semantic.clone();
        let skill_model = semantic.scoped(
            &[
                b"skills\0".as_slice(),
                directory.as_os_str().as_encoded_bytes(),
            ]
            .concat(),
        );
        let memory_options = memory::Options {
            directory: directory.clone(),
            home: roots.home.clone(),
            data: roots.data.clone(),
            repository: repository
                .as_ref()
                .map(|repository| {
                    Ok(memory::Repository {
                        directory: repository.worktree.clone(),
                        common_directory: repository.common_directory.clone(),
                        worktrees: ycoding_core::platform::worktree::list(&self.git, repository)
                            .map_err(|_| unavailable("repository worktrees"))?
                            .into_iter()
                            .map(|worktree| worktree.directory)
                            .collect(),
                    })
                })
                .transpose()?,
            limits: memory::Limits::from_configuration(&prepared.disk),
        };
        let memory = Arc::new(
            memory::Service::new(memory_options)
                .map_err(|_| unavailable("workspace memory"))?
                .with_semantic(semantic.clone()),
        );
        let mcp_owner = match previous {
            Some(previous) => previous.mcp_owner.clone(),
            None => self.start_mcp(&prepared, &directory).await?,
        };
        let release_on_failure = mcp_owner.clone();
        let mut staged_activation = None;
        let result = async {
            let integrations = mcp_owner.integrations.clone();
            let mcp = mcp_owner.mcp.clone();
            let platform = match previous {
                Some(previous) => Arc::new(crate::services::PlatformServices {
                    shell: previous.platform.shell.clone(),
                    pty: previous.platform.pty.clone(),
                    tickets: previous.platform.tickets.clone(),
                    config: prepared.disk.clone(),
                    filesystem: previous.platform.filesystem.clone(),
                    search: previous.platform.search.clone(),
                    git: previous.platform.git.clone(),
                    copies: previous.platform.copies.clone(),
                }),
                None => {
                    let shell = Arc::new(
                        ycoding_core::platform::shell::Shell::new(
                            roots,
                            directory.clone(),
                            services
                                .info
                                .project
                                .id
                                .as_lossless()
                                .as_str()
                                .ok_or_else(|| unavailable("Project identity"))?,
                            self.client.clone(),
                        )
                        .await
                        .map_err(|_| unavailable("Location shell"))?
                        .with_resource_owners(services.terminal_owners.clone()),
                    );
                    shell
                        .event_source
                        .bind(
                            self.events.clone(),
                            Some(location::Ref {
                                directory: services.info.directory.clone(),
                                workspace_id: services.info.workspace_id.clone(),
                            }),
                        )
                        .map_err(|_| unavailable("shell events"))?;
                    let pty = Arc::new(ycoding_core::platform::pty::Pty::new(directory.clone())
                        .with_resource_owners(services.terminal_owners.clone()));
                    pty.event_source
                        .bind(
                            self.events.clone(),
                            Some(location::Ref {
                                directory: services.info.directory.clone(),
                                workspace_id: services.info.workspace_id.clone(),
                            }),
                        )
                        .map_err(|_| unavailable("PTY events"))?;
                    let copy_locations = self.globals.locations.clone();
                    let copies = Arc::new(
                        ycoding_core::platform::project_copy::Copies::new(
                            &directory,
                            self.git.clone(),
                            self.client.clone(),
                            self.publisher.clone(),
                        )
                        .map_err(|_| unavailable("project copies"))?
                        .with_retirement(Arc::new(move |directory| {
                            let locations = copy_locations.get().and_then(|locations| locations.upgrade())
                                .ok_or_else(|| "Location map is unavailable".to_owned())?;
                            let directory = directory.to_str().ok_or_else(|| "Directory is not UTF-8".to_owned())?;
                            locations.retire_directory(&directory.into())
                                .map_err(|_| "Location retirement failed".to_owned())
                        })),
                    );
                    let search_globals = self.globals.clone();
                    let vcs = repository.is_some();
                    Arc::new(crate::services::PlatformServices {
                        shell,
                        pty,
                        tickets: Arc::new(Mutex::new(Default::default())),
                        config: prepared.disk.clone(),
                        filesystem: Arc::new(
                            ycoding_core::platform::filesystem::Location::new(&directory)
                                .map_err(|_| unavailable("Location filesystem"))?,
                        ),
                        search: Arc::new(
                            ycoding_core::platform::filesystem::search::Service::deferred(
                                &directory,
                                Arc::new(move || {
                                    let binary = search_globals
                                        .composition
                                        .run(async {
                                            search_globals
                                                .ripgrep
                                                .filepath()
                                                .await
                                                .map_err(|_| unavailable("ripgrep acquisition"))
                                        })
                                        .map_err(|_| {
                                            std::io::Error::other("ripgrep acquisition failed")
                                        })?;
                                    Ok(
                            ycoding_core::platform::filesystem::search::Backend::Automatic {
                                vcs,
                                binary,
                            },
                        )
                                }),
                            )
                            .map_err(|_| unavailable("Location search"))?,
                        ),
                        git: self.git.clone(),
                        copies,
                    })
                }
            };
            let references = Arc::new(
                reference::Service::from_entries(
                    &prepared.disk.entries,
                    &directory,
                    roots,
                    &mut vec![],
                )
                .map_err(|_| unavailable("reference catalog"))?,
            );
            let materialized = references.clone();
            let repositories = self.globals.repositories.clone();
            let refresh = prepared.refresh;
            ycoding_core::exec::spawn_blocking(move || materialized.materialize(&repositories, refresh))
                .await
                .map_err(|_| unavailable("reference acquisition worker"))?
                .map_err(|_| unavailable("reference acquisition"))?;
            let skills = prepared.skills.clone();
            let isolated = previous
                .map(|previous| previous.isolated.clone())
                .unwrap_or_else(|| {
                    ycoding_core::platform::browser::isolated::Service::new(
                        self.globals.isolated_executor.clone(),
                        self.globals.admission.clone(),
                        self.globals.sessions.clone(),
                        Default::default(),
                    )
                });
            let computer = previous
                .map(|previous| previous.computer.clone())
                .unwrap_or_else(|| Arc::new(self.globals.computer.service()));
            let pending = services.pending();
            let attachments = Arc::new(
                attachment_store::Store::new(roots.data.clone())
                    .map_err(|_| unavailable("managed attachments"))?,
            );
            let (registry, registration) = tools::compose(
                self,
                services,
                prepared.disk.clone(),
                memory.clone(),
                &platform,
                tools::Handles {
                    interaction: &self.globals.interaction,
                    #[cfg(feature = "subscription-media")]
                    attachments: attachments.clone(),
                    #[cfg(feature = "subscription-media")]
                    models: prepared.models.clone(),
                    skills: skills.clone(),
                    mcp: &mcp,
                },
            )?;
            let clock = self.globals.clock.clone();
            let instruction_clock = clock.clone();
            let mut instructions = ycoding_core::instructions::builtins::load(
                ycoding_core::instructions::builtins::Environment {
                    directory: directory.to_string_lossy().into_owned(),
                    project_root: project.to_string_lossy().into_owned(),
                    git: repository.is_some(),
                    platform: std::env::consts::OS.into(),
                    data: self.options.roots.data.to_string_lossy().into_owned(),
                },
                Arc::new(move || instruction_clock.now()),
                ycoding_core::ycoding_schema::session_scope::Scope::Bound,
            );
            instructions.push(instruction_sources::ambient_with_capabilities(
                ycoding_core::resources::instruction_discovery::Options {
                    directory: directory.clone(),
                    project_root: project.clone(),
                    global_config: roots.config.clone(),
                    project: self.options.project,
                    max_bytes: None,
                },
                prepared.disk.capabilities.clone(),
            ));
            instructions.push(memory::instructions::source());
            let compaction = prepared
                .disk
                .values("compaction")
                .map(compaction_policy::Info::decode)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| unavailable("compaction configuration"))?;
            let harness = ycoding_core::session::harness_config::resolve(prepared.disk.values("harness"))
                .map_err(|_| unavailable("harness configuration"))?
                .filter(ycoding_core::session::harness_config::Resolved::active);
            let repository_resources = prepared.repository_resources.clone();
            let helpers = policy::helper::Settings::from_configuration(&prepared.disk)
                .map_err(|_| unavailable("helper model configuration"))?;
            let meeting = self
                .globals
                .meetings
                .attach(
                    &self.client,
                    roots,
                    self.options
                        .env
                        .get("XDG_DATA_HOME")
                        .map(std::path::Path::new),
                    self.options.env.get("YCODING_CHANNEL").map(String::as_str) == Some("beta"),
                    meeting::Target {
                        reference: location::Ref {
                            directory: services.info.directory.clone(),
                            workspace_id: services.info.workspace_id.clone(),
                        },
                        project: ycoding_core::ycoding_schema::project::Id::new(
                            services.info.project.id.as_lossless().clone(),
                        )
                        .map_err(|_| unavailable("Project identity"))?,
                        project_directory: &project,
                        git: &self.git,
                        directory: &directory,
                        mcp: Arc::new(mcp.as_ref().clone()),
                        models: prepared.models.clone(),
                        configuration: prepared.disk.clone(),
                        meeting: prepared.disk.meeting(),
                    },
                )
                .await;
            let meeting_history = meeting
                .as_ref()
                .map(|meeting| {
                    if let Some(database) = &meeting.database {
                        ycoding_core::meeting::history::register(&registry, database.clone())
                    } else {
                        let handle = meeting.handle.clone();
                        ycoding_core::meeting::history::register_lazy(
                            &registry,
                            Arc::new(move || handle.history_database()),
                        )
                    }
                })
                .transpose()
                .map_err(|_| unavailable("meeting history tool"))?;
            let meeting_tool = meeting
                .as_ref()
                .map(|meeting| {
                    let handle = meeting.handle.clone();
                    ycoding_core::meeting::tool::register(
                        &registry,
                        Arc::new(move || {
                            let handle = handle.clone();
                            Box::pin(async move { handle.start_tool().await })
                        }),
                    )
                })
                .transpose()
                .map_err(|_| unavailable("meeting tool"))?;
            let ycoding_app_tools =
                crate::dots::register_builtin_ycoding_app(&registry, self.globals.local_mcp.clone())
                    .map_err(|_| unavailable("ycoding_app tools"))?;
            let providers = self.globals.providers.at(&directory);
            let preparation = ycoding_core::resources::auth::Preparation {
                providers: Some(providers.clone()),
                ..self.globals.preparation.clone()
            };
            let helper_models = helper_models(
                Service::new(self.client.clone()),
                prepared.models.clone(),
                self.credentials.clone(),
                preparation.clone(),
                Some(self.globals.claude.clone()),
                helpers.clone(),
            );
            let image_analyzer = ycoding_core::session::image_analyzer::Service::new(
                prepared.disk.clone(),
                helper_models.clone(),
                self.executor.clone(),
            );
            let session_reservation = registry.reserve();
            let snapshots: Arc<dyn ycoding_core::session::revert::Snapshots + Send + Sync> =
                Arc::new(ycoding_core::session::snapshot::GitSnapshots::new(
                    self.git.clone(),
                    roots.data.clone(),
                    services
                        .info
                        .project
                        .id
                        .as_lossless()
                        .to_utf8()
                        .map_err(|_| unavailable("Project identity"))?,
                    project.clone(),
                    directory.clone(),
                    prepared.configuration.snapshots.enabled,
                ));
            let reference = location::Ref {
                directory: services.info.directory.clone(),
                workspace_id: services.info.workspace_id.clone(),
            };
            {
                let mut planners = self
                    .globals
                    .live_planners
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                planners.retain(|(location, models)| {
                    *location != reference && models.strong_count() > 0
                });
                planners.push((reference.clone(), Arc::downgrade(&helper_models)));
            }
            let launch = ycoding_core::extension::Launch {
                rules: configured_rules(&prepared.disk, &roots.home)?,
                cancellation: Default::default(),
            };
            let (watch_stop, stopped) = watch::channel(false);
            let catalog_start = prepared
                .pending_catalog_discovery
                .then(|| Arc::new(InitialCatalog::new()));
            let watcher = self.watch(
                &prepared,
                watched,
                generation,
                services.info.clone(),
                stopped,
                catalog_start.clone(),
            )
            .await?;
            let leaf = Arc::new(ycoding_core::tools::context::policy::LeafPolicy {
                permissions: services.permissions.clone(),
                guardrails: services.guardrails.clone(),
            });
            let mcp_tools = ycoding_core::tools::builtin::mcp::McpTools::start(
                Arc::new(mcp.as_ref().clone()),
                registry.clone(),
                leaf.clone(),
                execution::Execution::global()
                    .zip(self.orchestration.get())
                    .map(|(execution, orchestration)| {
                        ycoding_core::tools::builtin::mcp::Background {
                            jobs: execution.jobs().clone(),
                            notifier: runner::mcp_notifier(orchestration.clone()),
                        }
                    }),
                Some(services.forms.clone()),
            );
            let chatgpt_service =
                ycoding_core::resources::account_connectors::chatgpt::build_service(
                    prepared.disk.clone(),
                    integrations.clone(),
                    directory.clone(),
                    env!("CARGO_PKG_VERSION").to_owned(),
                );
            let chatgpt_tools =
                ycoding_core::resources::account_connectors::chatgpt::ChatGptTools::start(
                    chatgpt_service,
                    registry.clone(),
                    leaf.clone(),
                );
            let activation = ycoding_core::extension::Activation::new(
                directory.clone(),
                ycoding_core::extension::Options::default(),
                registry.clone(),
                leaf,
                launch.clone(),
                ycoding_core::extension::Host {
                    mcp: Some(Arc::new(mcp.as_ref().clone())),
                    integrations: Some(integrations.clone()),
                    sessions: Some(ycoding_core::extension::SessionHost {
                        store: Service::new(self.client.clone()),
                        location: reference.clone(),
                        services: Some(Arc::new({
                            let locations = self.locations.get().cloned();
                            let reference = reference.clone();
                            move || {
                                let locations = locations
                                    .as_ref()
                                    .and_then(|locations| locations.upgrade())
                                    .ok_or(ycoding_core::extension::Error::Stopped)?;
                                let services = locations
                                    .location(
                                        reference.directory.as_lossless(),
                                        reference.workspace_id.as_ref().map(|id| id.as_lossless()),
                                    )
                                    .map_err(|_| ycoding_core::extension::Error::Stopped)?;
                                let composed = services
                                    .production
                                    .as_ref()
                                    .filter(|composed| composed.generation == generation)
                                    .ok_or(ycoding_core::extension::Error::Stopped)?;
                                let reload = composed.reload.clone();
                                let agents_at = {
                                    let locations = locations.downgrade();
                                    Arc::new(
                                        move |candidate: &ycoding_core::ycoding_schema::location::Ref| {
                                            use ycoding_core::ycoding_schema::DomainEncode;
                                            let locations = locations.upgrade().ok_or(
                                                ycoding_core::extension::Error::Stopped,
                                            )?;
                                            let services = locations
                                                .location(
                                                    candidate.directory.as_lossless(),
                                                    candidate
                                                        .workspace_id
                                                        .as_ref()
                                                        .map(|id| id.as_lossless()),
                                                )
                                                .map_err(|_| {
                                                    ycoding_core::extension::Error::Stopped
                                                })?;
                                            Ok((
                                                services.info.clone(),
                                                services
                                                    .agents
                                                    .snapshot()
                                                    .list()
                                                    .into_iter()
                                                    .map(DomainEncode::encode)
                                                    .collect(),
                                            ))
                                        },
                                    )
                                };
                                Ok(ycoding_core::extension::SessionServices {
                                    runner: composed.runner.clone(),
                                    generate: composed.session_generate.clone(),
                                    commands: composed.commands.clone(),
                                    configuration: composed.configuration.clone(),
                                    reads: Some(ycoding_core::extension::SessionServices::reads(
                                        services.info.clone(),
                                        composed.references.clone(),
                                        composed.skills.clone(),
                                        composed.credentials.clone(),
                                        composed.activation.clone(),
                                        reload,
                                        agents_at,
                                    )),
                                })
                            }
                        })),
                    }),
                },
            )
            .with_switches(self.switches.clone());
            let activation = match &self.parent_plugins {
                Some(parent) => activation.with_parent_plugins(parent.clone()),
                None => activation,
            };
            let activation = Arc::new(activation);
            staged_activation = Some(activation.clone());
            providers
                .bind_plugins(&activation)
                .map_err(|_| unavailable("plugin language binding"))?;
            activation
                .prepare_plugins(&prepared.disk)
                .await
                .map_err(|error| Failure::Unavailable(format!("plugin preparation: {error}")))?;
            let builtins = activation.builtins().await;
            let mut catalog = (*prepared.models.catalog()).clone();
            catalog
                .settle_builtins(&builtins)
                .map_err(|_| unavailable("plugin built-in catalog"))?;
            self.globals
                .replace_models(&reference,&prepared.models, catalog)
                .map_err(|_| unavailable("plugin built-in catalog"))?;
            let mut builtin_commands = command::Service::default();
            builtin_commands
                .settle_builtins(&builtins, &project)
                .map_err(|_| unavailable("plugin built-in commands"))?;
            let mut builtin_skills = skill::Service::new(&roots.cache);
            builtin_skills
                .settle_builtins(&builtins, &prepared.disk.entries, &directory)
                .map_err(|_| unavailable("plugin built-in skills"))?;
            let plugin_diagnostics = builtins.diagnostic().into_iter().collect::<Vec<_>>();
            let plugins = activation.plugin_list().await;
            let extensions = activation.extensions().await;
            let resources = Arc::new(ycoding_core::extension::Resources {
                agents: prepared.builtin_agents.clone(),
                commands: builtin_commands,
                references: reference::Service::from_infos(vec![]),
                skills: builtin_skills,
                catalog: (*prepared.models.catalog()).clone(),
            });
            let post = Arc::new(ConfigurationStage {
                disk: prepared.disk.clone(),
                home: roots.home.clone(),
                directory: directory.clone(),
                references: (*references).clone(),
                repository_resources,
            });
            let agents = services.agents.clone();
            agents.publish(post.agents(&resources.agents)?);
            let commands = DomainState::new(post.commands(&resources.commands)?);
            let references =
                DomainState::new(post.references(&resources.references)?);
            *skills.lock().await = post.skills(&resources.skills)?;
            self.globals
                .replace_models(&reference,&prepared.models, configured_catalog(
                    resources.catalog.clone(),
                    &prepared.disk,
                    &builtins,
                )?)
                .map_err(|_| unavailable("plugin domain catalog"))?;
            let start_reload = || ycoding_core::extension::reload::Reloader::start(
                Duration::from_millis(500),
                watch_stop.subscribe(),
                Arc::new({
                    let resources = resources.clone();
                    let activation = Arc::downgrade(&activation);
                    let agents = agents.clone();
                    let commands = commands.clone();
                    let references = references.clone();
                    let skills = skills.clone();
                    let models = prepared.models.clone();
                    let globals = Arc::downgrade(&self.globals);
                    let reference=reference.clone();
                    let disk = prepared.disk.clone();
                    let post = post.clone();
                    move |stage| {
                        let resources = resources.clone();
                        let activation = activation.clone();
                        let agents = agents.clone();
                        let commands = commands.clone();
                        let references = references.clone();
                        let skills = skills.clone();
                        let models = models.clone();
                        let globals = globals.clone();
                        let reference=reference.clone();
                        let disk = disk.clone();
                        let post = post.clone();
                        Box::pin(async move {
                            use ycoding_core::{event_feed::Data, extension::{Error, v6::TransformStage}};
                            let activation = activation.upgrade().ok_or(Error::Stopped)?;
                            let extensions = activation.extensions().await;
                            let extensions = extensions.iter().map(Arc::as_ref).collect::<Vec<_>>();
                            let next = ycoding_core::exec::timeout(
                                Duration::from_secs(120),
                                resources.materialize_stage(stage, &extensions, None),
                            ).await.map_err(|_| Error::Timeout)??;
                            let (source, event) = match stage {
                                TransformStage::Agents => {
                                    let configured = post.agents(&next.agents).map_err(|_| Error::ExecutionFailed)?;
                                    let mut configured = configured;
                                    configured.event_source = next.agents.event_source.clone();
                                    let source = configured.event_source.clone();
                                    agents.publish(configured);
                                    (source, Data::AgentUpdated(Box::new(ycoding_core::ycoding_schema::agent::Empty)))
                                }
                                TransformStage::Commands => {
                                    let configured = post.commands(&next.commands).map_err(|_| Error::ExecutionFailed)?;
                                    let mut configured = configured;
                                    configured.event_source = next.commands.event_source.clone();
                                    let source = configured.event_source.clone();
                                    commands.publish(configured);
                                    (source, Data::CommandUpdated(Box::new(ycoding_core::ycoding_schema::command::Empty)))
                                }
                                TransformStage::References => {
                                    let configured = post.references(&next.references).map_err(|_| Error::ExecutionFailed)?;
                                    let source = configured.event_source.clone();
                                    references.publish(configured);
                                    (source, Data::ReferenceUpdated(Box::new(ycoding_core::ycoding_schema::models_dev::Empty)))
                                }
                                TransformStage::Skills => {
                                    let configured = post.skills(&next.skills).map_err(|_| Error::ExecutionFailed)?;
                                    let mut configured = configured;
                                    configured.event_source = next.skills.event_source.clone();
                                    let source = configured.event_source.clone();
                                    *skills.lock().await = configured;
                                    (source, Data::SkillUpdated(Box::new(ycoding_core::ycoding_schema::models_dev::Empty)))
                                }
                                TransformStage::Catalog => {
                                    let source = next.catalog.event_source.clone();
                                    let catalog = configured_catalog(next.catalog, &disk, &activation.builtins().await)
                                        .map_err(|_| Error::ExecutionFailed)?;
                                    globals.upgrade().ok_or(Error::Stopped)?.replace_models(&reference,&models, catalog).map_err(|_| Error::ExecutionFailed)?;
                                    (source, Data::CatalogUpdated(Box::new(ycoding_core::ycoding_schema::catalog::Empty)))
                                }
                                _ => return Err(Error::Unauthorized),
                            };
                            source.emit(event).map_err(|_| Error::ExecutionFailed)
                        })
                    }
                }),
            );
            let antigravity = runner::AntigravityHost::new(
                self.antigravity.clone(),
                std::env::current_exe().ok(),
                ycoding_core::tools::context::policy::LeafPolicy {
                    permissions: services.permissions.clone(),
                    guardrails: services.guardrails.clone(),
                },
                ycoding_core::session::autonomy::Service::new(self.client.clone()),
            );
            let decisions = Arc::new(ycoding_core::resources::decision::Service {
                generation: self.globals.generation.clone(),
                clock: self.globals.clock.clone(),
                store: Service::new(self.client.clone()),
                agents: agents.clone(),
                models: helper_models.clone(),
                executor: self.executor.clone(),
                flights: ycoding_core::resources::decision::Flights::new(self.globals.decision_limits.clone()),
                feedback: self.globals.decision_feedback.clone(),
            });
            services.permissions.set_reviewer(decisions.clone());
            services.guardrails.set_reviewer(decisions.clone());
            services.questions.set_reviewer(decisions.clone());
            services.forms.set_reviewer(decisions.clone());
            let recall_ranking =
                ycoding_core::resources::decision::engine::DecisionEngine::new(decisions.clone());
            registry.set_search_ranking(recall_ranking.clone());
            let session_tools = self.session_tools(
                services,
                &prepared,
                attachments.clone(),
                antigravity.clone(),
                decisions,
                compaction_policy::resolve(&compaction),
            );
            let session_registration = session_tools
                .as_ref()
                .map(|tools| {
                    registry.finalize(
                        session_reservation,
                        tools.clone().entries(),
                        ycoding_core::tools::registry::Options::direct(),
                    )
                })
                .transpose()
                .map_err(|_| unavailable("Session tool registration"))?;
            let instruction_context = ycoding_core::session::instruction_assembly::Context {
                system_prompt_paths: Some(ycoding_core::session::generate::SystemPromptPaths {
                    configuration: roots.config.clone(),
                    repository: prepared.repository_resources.clone(),
                }),
                configuration: prepared.disk.clone(),
                registry: registry.clone(),
                skills: skills.clone(),
                references: references.clone(),
                mcp: Arc::downgrade(&mcp),
                coordination: self.globals.coordination.clone(),
            };
            let scope_view = Arc::new(refresh::ScopeView::new(reference.clone(), generation));
            let refresh = self.refresh(services.info.clone(), &scope_view);
            let title = Arc::new(ycoding_core::session::title::Service::new(
                Service::new(self.client.clone()),
                agents.clone(),
                helper_models.clone(),
                self.executor.clone(),
                self.globals.generation.clone(),
                self.globals.clock.clone(),
            ));
            let runner_services = runner::Services {
                snapshots: Some(snapshots),
                store: Service::new(self.client.clone()),
                events: self.events.clone(),
                location: location::Ref {
                    directory: services.info.directory.clone(),
                    workspace_id: services.info.workspace_id.clone(),
                },
                models: prepared.models.clone(),
                agents: agents.clone(),
                credentials: self.credentials.clone(),
                tools: registry.clone(),
                attachments,
                instructions,
                analysis: meeting.as_ref().map(|meeting| meeting.analysis.clone()),
                configuration: Some(prepared.disk.clone()),
                image_analyzer: Some(image_analyzer),
                extensions,
                session_tools,
                clock,
                generation: self.globals.generation.clone(),
                executor: self.executor.clone(),
                compaction: compaction_policy::resolve(&compaction),
                guardrails: services.guardrails.clone(),
                helpers,
                claude: Some(ycoding_core::resources::model::ClaudeHost {
                    policy: Some(ycoding_core::tools::context::policy::LeafPolicy {
                        permissions: services.permissions.clone(),
                        guardrails: services.guardrails.clone(),
                    }),
                    ..self.globals.claude.clone()
                }),
                auth: Some(preparation),
                skill_resolver: Some(Arc::new(SkillResolver(skills.clone(), skill_model.clone()))),
            };
            let session_generate = session_generator(
                &runner_services, helper_models, Some(instruction_context.clone()), refresh.clone(),
            );
            let runner = runner::Local::new(runner_services)
            .with_instructions(instruction_context)
            .with_antigravity(antigravity)
            .with_recall(ycoding_core::session::recall::Context {
                memory: memory.clone(),
                permissions: services.permissions.clone(),
                ranking: Some(recall_ranking),
            })
            .with_title(title);
            let runner = match execution::Execution::global() {
                Some(execution) => runner.with_shell_jobs(execution.jobs().clone()),
                None => runner,
            };
            let runner = match refresh {
                Some(refresh) => runner.with_refresh(refresh),
                None => runner,
            };
            if harness.is_some()
                && let Some(directory) = harness_directory(roots, repository.as_ref())?
            {
                let store = Service::new(self.client.clone());
                let dependencies = ycoding_core::session::helper_generation::Dependencies {
                    store: store.clone(),
                    agents: agents.clone(),
                    generate: Arc::new(runner.clone()),
                    memory: memory.clone(),
                    permissions: services.permissions.clone(),
                    feed: self.events.clone(),
                    location: reference.clone(),
                };
                let ledger = Arc::new(ycoding_core::harness::Ledger::new(directory));
                let engine = ycoding_core::harness::Engine::new(
                    ledger.clone(),
                    Arc::new(ycoding_core::session::harness_reflector::Service::new(
                        dependencies,
                    ).with_configuration(prepared.disk.clone())),
                    Arc::new(ycoding_core::session::harness_events::Emitter::spawn(
                        store,
                        self.globals.clock.clone(),
                    )),
                );
                if let Err(error) = engine.import().await {
                    tracing::warn!(%error, "earlier harness lessons were not imported");
                }
                runner.install_harness(ycoding_core::session::runner::harness_hooks::Hooks::new(
                    engine,
                ));
                self.globals.usage_views.track_harness(&roots.data, &ledger);
                self.wake_usage();
            }
            let generate = Arc::new(generate::Service {
                models: prepared.models.clone(),
                credentials: self.credentials.clone(),
                integrations: integrations.clone(),
                executor: self.executor.clone(),
            });
            mcp_owner
                .generations
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let (reload, reload_tasks) = start_reload();
            let mut composed = Composed {
                participant: meeting.as_ref().and_then(|meeting| meeting.participant.clone()),
                meeting: meeting.map(|meeting| meeting.handle),
                configuration: prepared.disk,
                models: prepared.models,
                credentials: self.credentials.clone(),
                tools: registry,
                agents,
                memory,
                runner,
                steer: self.steer.clone(),
                platform,
                integrations,
                mcp,
                isolated,
                computer,
                commands,
                references,
                skills,
                generate,
                session_generate,
                paired: self.globals.browser.clone(),
                activation,
                reload,
                scope_view,
                extension_diagnostics: Vec::new(),
                plugin_diagnostics,
                plugins,
                launch,
                generation,
                catalog_start,
                tasks: Mutex::new(reload_tasks),
                watch_stop,
                mcp_tools: maitake_sync::Mutex::new(Some(mcp_tools)),
                chatgpt_listing: chatgpt_tools.listing(),
                chatgpt_tools: maitake_sync::Mutex::new(Some(chatgpt_tools)),
                mcp_owner,
                lsp: self.globals.lsp.clone(),
                lsp_location: directory.clone(),
                pending,
                closed: std::sync::atomic::AtomicBool::new(false),
                _registration: registration,
                _meeting: meeting_history,
                _meeting_tool: meeting_tool,
                _ycoding_app: ycoding_app_tools,
                _session_tools: session_registration,
            };
            let committed = async {
                let agents_at = {
                    let current = reference.clone();
                    let info = services.info.clone();
                    let agents = composed.agents.clone();
                    let locations = self.locations.get().cloned();
                    Arc::new(move |candidate: &location::Ref| {
                        use ycoding_core::ycoding_schema::DomainEncode;
                        if candidate == &current {
                            return Ok((
                                info.clone(),
                                agents.snapshot().list().into_iter().map(DomainEncode::encode).collect(),
                            ));
                        }
                        let locations = locations
                            .as_ref()
                            .and_then(|locations| locations.upgrade())
                            .ok_or(ycoding_core::extension::Error::Stopped)?;
                        let services = locations
                            .location(
                                candidate.directory.as_lossless(),
                                candidate.workspace_id.as_ref().map(|id| id.as_lossless()),
                            )
                            .map_err(|_| ycoding_core::extension::Error::Stopped)?;
                        Ok((
                            services.info.clone(),
                            services.agents.snapshot().list().into_iter().map(DomainEncode::encode).collect(),
                        ))
                    })
                };
                let plugin_services = ycoding_core::extension::SessionServices {
                    runner: composed.runner.clone(),
                    generate: composed.session_generate.clone(),
                    commands: composed.commands.clone(),
                    configuration: composed.configuration.clone(),
                    reads: Some(ycoding_core::extension::SessionServices::reads(
                        services.info.clone(),
                        composed.references.clone(),
                        composed.skills.clone(),
                        composed.credentials.clone(),
                        composed.activation.clone(),
                        composed.reload.clone(),
                        agents_at,
                    )),
                };
                composed.scope_view.bind(plugin_services.clone())
                    .map_err(|error| Failure::Unavailable(format!("plugin scope binding: {error}")))?;
                composed.activation.plugin_services(plugin_services).await
                    .map_err(|error| Failure::Unavailable(format!("plugin service binding: {error}")))?;
                if let Err(error) = composed.activation.reload(&composed.configuration).await {
                    if self.parent_plugins.is_some() {
                        return Err(Failure::Unavailable(format!("parent plugin setup: {error}")));
                    }
                    tracing::error!(%error, "process extension configuration rejected");
                    composed.extension_diagnostics.push(extension_diagnostic(None, error));
                }
                composed.extension_diagnostics.extend(
                    composed.activation.failures().await.into_iter()
                        .map(|(identity, error)| extension_diagnostic(Some(&identity), error)),
                );
                let domain_extensions = composed.activation.extensions().await;
                let domain_extensions = domain_extensions.iter().map(Arc::as_ref).collect::<Vec<_>>();
                let materialized = {
                    let mat = std::pin::pin!(ycoding_core::exec::timeout(
                        Duration::from_secs(120),
                        resources.materialize(&domain_extensions, None),
                    ));
                    let cancel = std::pin::pin!(composed.launch.cancellation.cancelled());
                    match futures_util::future::select(mat, cancel).await {
                        futures_util::future::Either::Left((result, _)) => {
                            result.unwrap_or(Err(ycoding_core::extension::Error::Timeout))
                        }
                        futures_util::future::Either::Right(_) => {
                            Err(ycoding_core::extension::Error::Cancelled)
                        }
                    }
                }
                .map_err(|error| {
                    Failure::Unavailable(format!("plugin domain materialization: {error}"))
                })?;
                let mut agents = post.agents(&materialized.agents)?;
                let mut commands = post.commands(&materialized.commands)?;
                let mut skills = post.skills(&materialized.skills)?;
                agents.event_source = materialized.agents.event_source.clone();
                commands.event_source = materialized.commands.event_source.clone();
                skills.event_source = materialized.skills.event_source.clone();
                composed.agents.publish(agents);
                composed.commands.publish(commands);
                composed.references.publish(post.references(&materialized.references)?);
                *composed.skills.lock().await = skills;
                let builtins = composed.activation.builtins().await;
                self.globals.replace_models(&reference,&composed.models, configured_catalog(
                    materialized.catalog,
                    &composed.configuration,
                    &builtins,
                )?).map_err(|_| unavailable("plugin domain catalog"))?;
                composed.plugin_diagnostics = builtins.diagnostic().into_iter().collect();
                composed.plugins = composed.activation.plugin_list().await;
                if previous.is_some() && !composed.extension_diagnostics.is_empty() {
                    return Err(unavailable("process extension replacement"));
                }
                if let Some(previous) = previous {
                    composed
                        .mcp_owner
                        .reload(&previous.configuration, &composed.configuration)
                        .await?;
                    if let Err(error) = composed.mcp_owner.configure(self, &composed.models) {
                        if composed
                            .mcp_owner
                            .reload(&composed.configuration, &previous.configuration)
                            .await
                            .is_err()
                        {
                            tracing::error!("MCP restoration after rejected integrations failed");
                        }
                        return Err(error);
                    }
                    let global_options = self.options.clone();
                    match ycoding_core::exec::spawn_blocking(move || {
                        load_global_configuration(&global_options)
                    })
                    .await
                    {
                        Ok(Ok(global)) => {
                            if self.globals.claude.quota.reload_configuration(&global) {
                                self.globals.composition.wake().notify_quota();
                            }
                        }
                        _ => {
                            tracing::error!(
                                "provider usage configuration reload failed; keeping the last loaded interval"
                            );
                        }
                    }
                }
                composed
                    .mcp_owner
                    .observe(self, services, &composed.configuration, &directory)
                    .await?;
                let skills = composed.skills.lock().await.event_source.clone();
                let catalog = composed.models.catalog();
                let agents = composed.agents.snapshot();
                let commands = composed.commands.snapshot();
                let references = composed.references.snapshot();
                for source in [
                    &composed.configuration.event_source,
                    &catalog.event_source,
                    &agents.event_source,
                    &commands.event_source,
                    &references.event_source,
                    &skills,
                    &composed.activation.event_source,
                ] {
                    source
                        .bind(self.events.clone(), Some(reference.clone()))
                        .map_err(|_| unavailable("Location generation events"))?;
                }
                composed
                    .mcp
                    .bind_events(self.events.clone(), Some(reference.clone()))
                    .map_err(|_| unavailable("MCP events"))?;
                composed
                    .integrations
                    .bind_events(self.events.clone(), Some(reference.clone()))
                    .map_err(|_| unavailable("integration events"))?;
                Ok(())
            }
            .await;
            if let Err(error) = committed {
                return Err(bootstrap_failure(error, composed.close().await));
            }
            composed.scope_view.published();
            composed
                .tasks
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(ycoding_core::exec::spawn_on_pool(watcher));
            if !composed.activation.extensions().await.is_empty() {
                composed
                    .tasks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(ycoding_core::exec::spawn_on_pool(
                        self.forward_plugin_events(
                            composed.activation.clone(),
                            reference.clone(),
                            composed.watch_stop.subscribe(),
                        ),
                    ));
            }
            if boot {
                let copies = composed.platform.copies.clone();
                let project = services.info.project.id.as_lossless().clone();
                composed
                    .tasks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(ycoding_core::exec::spawn_on_pool(async move {
                        if copies.refresh(project).await.is_err() {
                            tracing::warn!("project copy refresh failed");
                        }
                    }));
            }
            Ok(composed)
        }
        .await;
        match result {
            Ok(composed) => Ok(composed),
            Err(error) => {
                let stage = match &error {
                    Failure::Unavailable(message) => message.as_str(),
                    Failure::ServiceUnavailable { service, .. } => *service,
                    _ => "location composition",
                };
                tracing::error!(stage, "location composition failed");
                if let Some(activation) = staged_activation {
                    activation.close().await;
                }
                let released = if previous.is_none() {
                    release_on_failure.close().await
                } else {
                    Ok(())
                };
                Err(bootstrap_failure(error, released))
            }
        }
    }
}

fn needs_remote_catalog_discovery(
    catalog: &catalog::Catalog,
    disk: &config::Configuration,
    credentials: &credential::Service,
) -> Result<bool, Failure> {
    let mut sources = std::collections::BTreeMap::<LosslessString, Option<LosslessString>>::new();
    for entry in &disk.entries {
        let config::Entry::Document { info, .. } = entry else {
            continue;
        };
        let JsonValue::Object(root) = info else {
            continue;
        };
        let Some(JsonValue::Object(providers)) = root.get(&"providers".into()) else {
            continue;
        };
        for (id, provider) in providers.iter() {
            let JsonValue::Object(provider) = provider else {
                continue;
            };
            let Some(JsonValue::Object(catalog_config)) = provider.get(&"catalog".into()) else {
                continue;
            };
            if let Some(source) = catalog_config.get(&"source".into()) {
                let value = match source {
                    JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                };
                sources.insert(id.clone(), value);
            }
        }
    }
    if sources.into_iter().any(|(id, source)| {
        source.as_ref().and_then(LosslessString::as_str) == Some("openai-models")
            && catalog.provider_runnable(&ycoding_schema::provider::Id(id))
    }) {
        return Ok(true);
    }
    let saved = credentials
        .all()
        .map_err(|_| unavailable("configured account catalog"))?;
    Ok(saved.iter().any(|selected| {
        matches!(
            selected.integration_id().as_str(),
            Some("openai" | "anthropic" | auth::grok::INTEGRATION)
        ) && catalog.provider_permitted(&ycoding_schema::provider::Id(
            selected.integration_id().clone(),
        ))
    }))
}

fn harness_directory(
    roots: &config::Roots,
    repository: Option<&git::Repository>,
) -> Result<Option<std::path::PathBuf>, Failure> {
    repository
        .map(|repository| {
            ycoding_core::platform::worktree::repository_key(
                repository,
                "harness",
                &repository.worktree,
            )
            .map(|key| roots.data.join("repositories").join(key).join("harness"))
            .map_err(|_| unavailable("harness repository key"))
        })
        .transpose()
}

fn repository_resource_path(
    roots: &config::Roots,
    repository: Option<&git::Repository>,
) -> Result<Option<std::path::PathBuf>, Failure> {
    repository
        .map(|repository| {
            ycoding_core::platform::worktree::repository_key(
                repository,
                "repository resources",
                &repository.worktree,
            )
            .map(|key| roots.config.join("repos").join(key))
            .map_err(|_| unavailable("repository resource key"))
        })
        .transpose()
}

impl Factory {
    fn forward_plugin_events(
        &self,
        activation: Arc<ycoding_core::extension::Activation>,
        reference: location::Ref,
        stopped: watch::Receiver<bool>,
    ) -> crate::dispatch::Boxed<()> {
        let feed = self.events.clone();
        let sessions = Service::new(self.client.clone());
        Box::pin(async move {
            let notify = Arc::new(maitake_sync::WaitQueue::new());
            let subscribe = |feed: &ycoding_core::event_feed::Feed,
                             notify: &Arc<maitake_sync::WaitQueue>| {
                let wake = notify.clone();
                feed.subscribe(ycoding_core::event_feed::Scope::Global, None, move || {
                    wake.wake()
                })
            };
            let Ok(mut subscriber) = subscribe(&feed, &notify) else {
                return;
            };
            loop {
                let mut items = Vec::new();
                let mut bytes = 0usize;
                let mut more = true;
                while items.len() < 32 && bytes < 1024 * 1024 {
                    match subscriber.next() {
                        Ok(Some(item)) => {
                            bytes += item.retained_bytes();
                            items.push(item);
                        }
                        Ok(None) => {
                            more = false;
                            break;
                        }
                        Err(_) => {
                            tracing::warn!("plugin event subscription exceeded delivery budget");
                            let Ok(next) = subscribe(&feed, &notify) else {
                                return;
                            };
                            subscriber = next;
                            break;
                        }
                    }
                }
                if !items.is_empty() {
                    let extensions = activation.extensions().await;
                    for item in &items {
                        if let ycoding_core::event_feed::Payload::Durable(event) = &item.payload
                            && let Ok(id) = ycoding_core::ycoding_schema::session::Id::new(
                                event.aggregate_id.clone(),
                            )
                            && !sessions
                                .get_async(&id)
                                .await
                                .ok()
                                .flatten()
                                .is_some_and(|session| session.location == reference)
                        {
                            continue;
                        }
                        for extension in &extensions {
                            let _ = extension.publish_feed(item, &reference);
                        }
                        #[cfg(target_os = "linux")]
                        if let Err(reason) = activation.publish_rust_event(item, &reference).await {
                            tracing::warn!(?reason, "Rust plugin event dispatch refused");
                        }
                    }
                }
                if *stopped.borrow() {
                    return;
                }
                if more {
                    ycoding_core::exec::yield_now().await;
                    continue;
                }
                if matches!(
                    futures_util::future::select(
                        std::pin::pin!(stopped.changed()),
                        std::pin::pin!(notify.wait()),
                    )
                    .await,
                    futures_util::future::Either::Left(_)
                ) {
                    return;
                }
            }
        })
    }

    // Watches this generation's configuration sources. A debounced change rebuilds the
    // Location while this generation is current; a failed rebuild keeps it and keeps watching.
    async fn watch(
        &self,
        prepared: &Prepared,
        watched: Watched,
        generation: u64,
        info: location::Info,
        stopped: watch::Receiver<bool>,
        catalog_start: Option<Arc<InitialCatalog>>,
    ) -> Result<crate::dispatch::Boxed<()>, Failure> {
        let Watched {
            subscriptions,
            connections,
            notify,
        } = watched;
        let locations = self.locations.get().cloned();
        let models = prepared.models_updated.clone();
        let wellknown = prepared.wellknown_updated.clone();
        let events = self.events.clone();
        Ok(Box::pin(async move {
            let Some(locations) = locations else { return };
            let (sender, updates) = async_channel::bounded(1);
            let updates_open = !subscriptions.is_empty();
            let mut forwarders = ycoding_core::exec::JoinSet::new();
            for mut subscription in subscriptions {
                let sender = sender.clone();
                forwarders.spawn(async move {
                    loop {
                        let update = subscription.recv().await;
                        if update
                            .as_ref()
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotConnected)
                        {
                            return;
                        }
                        let cause = match &update {
                            Ok(update) => crate::locations::ReloadCause {
                                name: "file_changed",
                                file: Some(update.path.clone()),
                            },
                            Err(_) => crate::locations::ReloadCause::new("file_watch_failed"),
                        };
                        if matches!(
                            sender.try_send(cause),
                            Err(async_channel::TrySendError::Closed(_))
                        ) || update.is_err()
                        {
                            return;
                        }
                    }
                });
            }
            drop(sender);
            run_watch_loop(
                stopped,
                catalog_start,
                models,
                wellknown,
                events,
                connections,
                notify,
                updates,
                updates_open,
                move |cause: crate::locations::ReloadCause| {
                    let locations = locations.clone();
                    let info = info.clone();
                    async move {
                        let Some(locations) = locations.upgrade() else {
                            return true;
                        };
                        let name = cause.name;
                        let file = cause
                            .file
                            .as_deref()
                            .map(|file| file.display().to_string())
                            .unwrap_or_else(|| "none".into());
                        match ycoding_core::exec::spawn_outside_composition(move || {
                            if crate::locations::directory_removed(&info) {
                                return Ok(false);
                            }
                            locations
                                .reload_changed_generation(&info, generation, cause)
                                .map(|_| true)
                        })
                        .await
                        {
                            Ok(Ok(watch_ends)) => watch_ends,
                            Ok(Err(_)) => {
                                tracing::error!(
                                    cause = name,
                                    file = %file,
                                    "configuration reload failed; the current Location generation stays active"
                                );
                                false
                            }
                            Err(_) => {
                                tracing::error!("configuration reload worker failed");
                                false
                            }
                        }
                    }
                },
            )
            .await;
            forwarders.abort_all();
            while forwarders.join_next().await.is_some() {}
        }))
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_watch_loop<F, Fut>(
    stopped: watch::Receiver<bool>,
    mut catalog_start: Option<Arc<InitialCatalog>>,
    mut models: watch::Receiver<u64>,
    mut wellknown: watch::Receiver<u64>,
    events: ycoding_core::event_feed::Feed,
    mut connections: ycoding_core::event_feed::Subscriber,
    notify: Arc<maitake_sync::WaitQueue>,
    updates: async_channel::Receiver<crate::locations::ReloadCause>,
    mut updates_open: bool,
    mut on_reload: F,
) where
    F: FnMut(crate::locations::ReloadCause) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut backoff = Duration::from_secs(1);
    loop {
        if *stopped.borrow() {
            break;
        }
        enum WatchWake {
            Stop,
            Continue,
            Models(Result<(), see::error::RecvError>),
            WellKnown(Result<(), see::error::RecvError>),
            Connections,
            Update(Result<crate::locations::ReloadCause, async_channel::RecvError>),
        }
        let wake = {
            let mut stop = std::pin::pin!(stopped.changed().fuse());
            let mut catalog = std::pin::pin!(
                async {
                    match catalog_start.as_deref() {
                        Some(notify) => {
                            let _ = notify.start.wait().await;
                        }
                        None => std::future::pending().await,
                    }
                }
                .fuse()
            );
            let mut models_wait = std::pin::pin!(models.changed().fuse());
            let mut wellknown_wait = std::pin::pin!(wellknown.changed().fuse());
            let mut conn_wait = std::pin::pin!(notify.wait().fuse());
            let mut update_wait = std::pin::pin!(
                async {
                    if updates_open {
                        updates.recv().await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            futures_util::select! {
                _ = stop => WatchWake::Stop,
                _ = catalog => WatchWake::Continue,
                result = models_wait => WatchWake::Models(result),
                result = wellknown_wait => WatchWake::WellKnown(result),
                _ = conn_wait => WatchWake::Connections,
                result = update_wait => WatchWake::Update(result),
            }
        };
        let cause = match wake {
            WatchWake::Stop => break,
            WatchWake::Continue => crate::locations::ReloadCause::new("catalog_discovery"),
            WatchWake::Models(Ok(())) => {
                models.mark_unchanged();
                crate::locations::ReloadCause::new("model_catalog_changed")
            }
            WatchWake::Models(Err(_)) => break,
            WatchWake::WellKnown(Ok(())) => {
                wellknown.mark_unchanged();
                crate::locations::ReloadCause::new("wellknown_changed")
            }
            WatchWake::WellKnown(Err(_)) => break,
            WatchWake::Connections => {
                let mut overflowed = false;
                loop {
                    match connections.next() {
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(_) => {
                            overflowed = true;
                            break;
                        }
                    }
                }
                if overflowed {
                    tracing::warn!(
                        "connection update subscription overflowed; resubscribing and reloading configuration"
                    );
                    let notified = notify.clone();
                    match events
                        .subscribe_consumer(&["integration.connection.updated"], move || {
                            notified.wake()
                        }) {
                        Ok(resubscribed) => connections = resubscribed,
                        Err(_) => {
                            tracing::error!("connection source resubscription failed");
                            break;
                        }
                    }
                }
                crate::locations::ReloadCause::new("connection_changed")
            }
            WatchWake::Update(Err(_)) => {
                updates_open = false;
                continue;
            }
            WatchWake::Update(Ok(cause)) => cause,
        };
        {
            let mut stop = std::pin::pin!(stopped.changed().fuse());
            let mut debounce =
                std::pin::pin!(ycoding_core::exec::sleep(Duration::from_millis(100)).fuse());
            futures_util::select! {
                _ = stop => break,
                _ = debounce => {}
            }
        }
        if *stopped.borrow() {
            break;
        }
        let finished = on_reload(cause).await;
        if let Some(initial) = catalog_start.take() {
            initial.settled.close();
        }
        if finished {
            break;
        }
        let mut stop = std::pin::pin!(stopped.changed().fuse());
        let mut delay = std::pin::pin!(ycoding_core::exec::sleep(backoff).fuse());
        futures_util::select! {
            _ = stop => break,
            _ = delay => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

impl Factory {
    // The model-facing Session controls need the process-global execution and orchestration
    // owners, which exist only once the production bootstrap installed them.
    fn session_tools(
        &self,
        services: &crate::locations::ServiceSet,
        prepared: &Prepared,
        attachments: Arc<attachment_store::Store>,
        antigravity: Option<Arc<runner::AntigravityHost>>,
        decisions: Arc<ycoding_core::resources::decision::Service>,
        compaction: compaction_policy::Resolved,
    ) -> Option<ycoding_core::tools::context::consumers::SessionTools> {
        use ycoding_core::tools::{
            builtin::subagent::Subagent,
            context::consumers::{SessionDependencies, SessionTools},
        };
        let execution = execution::Execution::global()?;
        let orchestration = self
            .orchestration
            .get()?
            .clone()
            .with_review_limit(prepared.configuration.guardrails.limits.reviews as usize);
        let store = Service::new(self.client.clone());
        let agents = decisions.agents.clone();
        let feed = self.events.clone();
        let location = location::Ref {
            directory: services.info.directory.clone(),
            workspace_id: services.info.workspace_id.clone(),
        };
        Some(SessionTools::new(SessionDependencies {
            compaction,
            subagent: Subagent {
                store: Service::new(self.client.clone()),
                orchestration: Arc::new(orchestration),
                preflight: orchestration::Preflight::new(
                    store.clone(),
                    agents.clone(),
                    prepared.models.clone(),
                    self.credentials.clone(),
                )
                .with_antigravity(antigravity),
                execution: Arc::new(execution),
                policy: Arc::new(ycoding_core::tools::context::policy::LeafPolicy {
                    permissions: services.permissions.clone(),
                    guardrails: services.guardrails.clone(),
                }),
                jobs: execution.jobs().clone(),
                agents: agents.clone(),
                config: prepared.disk.clone(),
                collator: Arc::new(ycoding_core::platform::filesystem::collation::compare),
                decisions: Some(
                    ycoding_core::resources::decision::engine::DecisionEngine::new(
                        decisions.clone(),
                    ),
                ),
            },
            forms: services.forms.clone(),
            decisions,
            publish: Arc::new(move |event| {
                let mut publication = crate::services::ephemeral(&event)?;
                publication.location = Some(location.clone());
                feed.publish(publication);
                Ok(())
            }),
            attachments,
        }))
    }
}

fn location_unavailable() -> run_coordinator::Error {
    run_coordinator::Error::Runner(ycoding_core::ycoding_schema::session_error::Error {
        r#type: "location.unavailable".into(),
        message: "Location services unavailable".into(),
    })
}

impl execution::Locations for Locations {
    fn get(
        &self,
        session: &ycoding_core::ycoding_schema::session::Info,
    ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
        match self
            .cached_session_services(session)
            .map_err(|_| location_unavailable())?
        {
            Some(services) => {
                if services.production.is_none() && services.standalone.is_none() {
                    return Err(run_coordinator::Error::Closed);
                }
                Ok(Arc::new(LocationRunner::ready(services)))
            }
            None => Ok(Arc::new(LocationRunner::deferred(
                self.clone(),
                session.clone(),
            ))),
        }
    }
}

struct LocationRunner {
    resolved: Arc<Mutex<Option<Arc<LocationServices>>>>,
    init: Arc<maitake_sync::Mutex<()>>,
    deferred: Option<(Locations, ycoding_core::ycoding_schema::session::Info)>,
}

impl LocationRunner {
    fn ready(services: Arc<LocationServices>) -> Self {
        Self {
            resolved: Arc::new(Mutex::new(Some(services))),
            init: Arc::new(maitake_sync::Mutex::new(())),
            deferred: None,
        }
    }

    fn deferred(
        locations: Locations,
        session: ycoding_core::ycoding_schema::session::Info,
    ) -> Self {
        Self {
            resolved: Arc::new(Mutex::new(None)),
            init: Arc::new(maitake_sync::Mutex::new(())),
            deferred: Some((locations, session)),
        }
    }

    async fn acquire(
        resolved: &Arc<Mutex<Option<Arc<LocationServices>>>>,
        init: &Arc<maitake_sync::Mutex<()>>,
        deferred: Option<&(Locations, ycoding_core::ycoding_schema::session::Info)>,
    ) -> Result<Arc<LocationServices>, run_coordinator::Error> {
        if let Some(services) = resolved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Ok(services);
        }
        let _guard = init.lock().await;
        if let Some(services) = resolved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Ok(services);
        }
        let Some((locations, session)) = deferred else {
            return Err(run_coordinator::Error::Closed);
        };
        let services = locations
            .session_services_async(session)
            .await
            .map_err(|_| location_unavailable())?;
        if services.production.is_none() && services.standalone.is_none() {
            return Err(run_coordinator::Error::Closed);
        }
        *resolved.lock().unwrap_or_else(PoisonError::into_inner) = Some(services.clone());
        Ok(services)
    }

    fn runner(services: &LocationServices) -> &runner::Local {
        match &services.standalone {
            Some(standalone) => &standalone.runner,
            None => {
                &services
                    .production
                    .as_ref()
                    .expect("production runner")
                    .runner
            }
        }
    }
}
impl execution::Runner for LocationRunner {
    fn prepare_input(
        &self,
        input: ycoding_core::ycoding_schema::session_pending::Message,
    ) -> execution::PrepareInputFuture<'_> {
        let resolved = self.resolved.clone();
        let init = self.init.clone();
        let deferred = self.deferred.clone();
        Box::pin(async move {
            let lease = Self::acquire(&resolved, &init, deferred.as_ref()).await?;
            execution::Runner::prepare_input(Self::runner(&lease), input).await
        })
    }
    fn drain(&self, request: DrainRequest) -> RunFuture {
        let resolved = self.resolved.clone();
        let init = self.init.clone();
        let deferred = self.deferred.clone();
        Box::pin(async move {
            let lease = Self::acquire(&resolved, &init, deferred.as_ref()).await?;
            execution::Runner::drain(Self::runner(&lease), request).await
        })
    }
    fn settled(
        &self,
        id: ycoding_core::ycoding_schema::session::Id,
        outcome: run_coordinator::Outcome,
    ) -> RunFuture {
        let lease = self
            .resolved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Box::pin(async move {
            let Some(lease) = lease else {
                return Ok(());
            };
            if let Some(standalone) = &lease.standalone {
                let result =
                    execution::Runner::settled(&standalone.runner, id.clone(), outcome).await;
                lease.pending().cancel(&id);
                return result;
            }
            let composed = lease.production.as_ref().expect("production runner");
            let lifecycle = match &outcome {
                Ok(()) => ycoding_core::platform::browser::service::Lifecycle::ExecutionSucceeded,
                Err(run_coordinator::Error::Interrupted(_)) => {
                    ycoding_core::platform::browser::service::Lifecycle::ExecutionInterrupted
                }
                Err(_) => ycoding_core::platform::browser::service::Lifecycle::ExecutionFailed,
            };
            let browser_id =
                ycoding_core::ycoding_schema::session_id::SessionId::new(id.as_lossless().clone())
                    .map_err(|_| run_coordinator::Error::Closed)?;
            let released = composed.paired.lifecycle(&browser_id, lifecycle).await;
            let settled = execution::Runner::settled(&composed.runner, id, outcome).await;
            released.map_err(|_| run_coordinator::Error::Closed)?;
            settled
        })
    }
}

fn load_global_configuration(
    options: &config::LoadOptions,
) -> Result<Arc<config::Configuration>, Failure> {
    let mut global = options.clone();
    if global.content.is_none() {
        global.directory = global.roots.config.clone();
    }
    global.project = false;
    config::Configuration::load(global)
        .map(Arc::new)
        .map_err(global_configuration_error)
}

/// Retention settings for maintenance and for reads. `reload` reloads the
/// global configuration and is called only by maintenance (retention sweep,
/// telemetry); `current` serves the last loaded settings so accounting reads
/// never parse configuration files.
#[derive(Clone)]
pub(crate) struct RetentionSettings {
    pub(crate) reload: Arc<dyn Fn() -> retention::Settings + Send + Sync>,
    pub(crate) current: crate::services::Retention,
}

fn retention_settings_with_initial(
    options: &config::LoadOptions,
    initial: &config::Configuration,
) -> RetentionSettings {
    let options = options.clone();
    let load = move || {
        let mut options = options.clone();
        if options.content.is_none() {
            options.directory = options.roots.config.clone();
        }
        options.project = false;
        config::Configuration::load(options)
            .ok()
            .filter(|configuration| !configuration.left_out())
            .map(|configuration| retention::settings(&configuration))
    };
    let last = Arc::new(Mutex::new(retention::settings(initial)));
    let current = last.clone();
    RetentionSettings {
        reload: Arc::new(move || {
            let settings = load();
            let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
            match settings {
                Some(settings) => *last = settings,
                None => tracing::error!(
                    "retention configuration reload failed; keeping the last loaded settings"
                ),
            }
            *last
        }),
        current: Arc::new(move || *current.lock().unwrap_or_else(PoisonError::into_inner)),
    }
}

#[cfg(test)]
fn retention_settings(options: &config::LoadOptions) -> Result<RetentionSettings, Failure> {
    let initial = load_global_configuration(options)?;
    Ok(retention_settings_with_initial(options, &initial))
}

fn dots_catalogs(factory: Arc<Factory>) -> crate::dots::CatalogReader {
    Arc::new(move |session, kind| {
        let factory = factory.clone();
        Box::pin(async move {
            let unavailable = || ycoding_core::dots::access::Error::Unavailable;
            let directory = session.location.directory.as_lossless().clone();
            let selecting =
                matches!(kind, crate::dots::CatalogKind::Selected) && session.model.is_none();
            let (prepared, credentials) = ycoding_core::exec::spawn_blocking(move || {
                let prepared = factory.prepare(&directory).map_err(|_| unavailable())?;
                let credentials = selecting
                    .then(|| factory.credentials.all())
                    .transpose()
                    .map_err(|_| unavailable())?;
                Ok::<_, ycoding_core::dots::access::Error>((prepared, credentials))
            })
            .await
            .map_err(|_| unavailable())??;
            let catalog = prepared.models.catalog();
            let mut result = crate::dots::Catalog {
                skills: vec![],
                selected: None,
            };
            match kind {
                crate::dots::CatalogKind::Skills => {
                    for skill in prepared
                        .skills
                        .lock()
                        .await
                        .list()
                        .await
                        .map_err(|_| unavailable())?
                    {
                        result.skills.push(ycoding_core::dots::native::Skill {
                            id: skill.id.to_utf8().map_err(|_| unavailable())?,
                            name: Some(skill.name.to_utf8().map_err(|_| unavailable())?),
                        });
                    }
                }
                crate::dots::CatalogKind::Selected => {
                    result.selected = match session.model {
                        Some(model) => Some(model),
                        None => catalog.default_selection(&credentials.ok_or_else(unavailable)?),
                    }
                }
            }
            Ok(result)
        })
    })
}

fn reconcile_retention_analytics(
    client: &Client,
    deleted: usize,
    stopped: impl Fn() -> bool,
) -> Result<(), ycoding_core::ycoding_store::analytics::Error> {
    let pending = client
        .snapshot()?
        .get::<ycoding_core::ycoding_store::analytics::DeliveryTable>(&[])?
        .is_some_and(|state| state.purge_all || !state.purges.is_empty());
    if deleted == 0 && !pending {
        return Ok(());
    }
    client.analytics()?.purge_unless(stopped)
}

#[derive(Default)]
struct Deadlines {
    due: std::collections::BTreeSet<(i64, session::Id)>,
    owners: std::collections::BTreeMap<session::Id, i64>,
    reconciliation: Option<(i64, i64)>,
}

impl Deadlines {
    fn reconcile(&mut self, deadline: i64) -> bool {
        let previous = self.reconciliation;
        let (first, last) = previous.unwrap_or((deadline, deadline));
        self.reconciliation = Some((first.min(deadline), last.max(deadline)));
        previous.is_none() || deadline < first
    }

    fn first(&self) -> Option<(i64, Option<session::Id>)> {
        let owner = self.due.first();
        if let Some((first, _)) = self.reconciliation
            && owner.is_none_or(|(due, _)| first <= *due)
        {
            return Some((first, None));
        }
        owner.map(|(deadline, id)| (*deadline, Some(id.clone())))
    }

    fn len(&self) -> usize {
        self.owners.len()
    }

    fn remove(&mut self, entry: &(i64, session::Id)) -> bool {
        if !self.due.remove(entry) {
            return false;
        }
        self.owners.remove(&entry.1);
        true
    }
}

fn schedule_settled(pending: &mut Deadlines, created: i64, id: session::Id) -> bool {
    let deadline = created.saturating_add(history_pruning::SETTLE_GRACE_MS);
    if let Some(&previous) = pending.owners.get(&id) {
        if previous >= deadline {
            return false;
        }
        pending.due.remove(&(previous, id.clone()));
    } else if pending.len() >= 4096 || id.as_lossless().heap_bytes() > 2048 {
        return pending.reconcile(deadline);
    }
    pending.owners.insert(id.clone(), deadline);
    pending.due.insert((deadline, id))
}

pub(crate) struct Maintenance {
    stop: watch::Sender<bool>,
    shell_recovery: Mutex<Option<ledger::Reconciliation>>,
    startup: Mutex<Option<TaskHandle<Result<(), Failure>>>>,
    previous_owner: Mutex<Option<ycoding_core::session::orchestration::Service>>,
    task: Mutex<Option<TaskHandle<()>>>,
    telemetry: Mutex<Option<TaskHandle<()>>>,
    credentials: credential::Service,
    globals: Arc<globals::Globals>,
    cleanups: Mutex<Option<ycoding_core::session::cleanups::Maintenance>>,
    notifications: Mutex<Option<TaskHandle<()>>>,
    coordination: Mutex<Option<crate::coordination::Worker>>,
    goal: Mutex<Option<ycoding_core::session::goal_decisions::Started>>,
    shutdown: Shutdown,
    coordination_shutdown: Shutdown,
    goal_shutdown: Shutdown,
}

impl Maintenance {
    fn new(factory: &Factory) -> Arc<Self> {
        Arc::new(Self {
            stop: watch::channel(false).0,
            shell_recovery: Mutex::new(None),
            previous_owner: Mutex::new(None),
            startup: Mutex::new(None),
            task: Mutex::new(None),
            telemetry: Mutex::new(None),
            credentials: factory.credentials.clone(),
            globals: factory.globals.clone(),
            cleanups: Mutex::new(None),
            notifications: Mutex::new(None),
            coordination: Mutex::new(None),
            goal: Mutex::new(None),
            shutdown: Shutdown::default(),
            coordination_shutdown: Shutdown::default(),
            goal_shutdown: Shutdown::default(),
        })
    }

    async fn attach_coordination(
        &self,
        runtime: ycoding_core::coordination::runtime::Runtime,
        feed: Feed,
    ) -> Result<(), Failure> {
        let worker = crate::coordination::Worker::start(runtime, feed).await?;
        *self
            .coordination
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(worker);
        Ok(())
    }

    async fn attach_goal(
        &self,
        goal: &ycoding_core::session::goal_decisions::GoalDecisions,
        feed: &Feed,
        autonomy: autonomy::Service,
        restart: Option<Arc<dyn autonomy::Steer>>,
    ) -> Result<(), Failure> {
        let started = goal
            .start(feed, autonomy)
            .map_err(|_| unavailable("Goal decision subscription"))?;
        if let Some(steer) = restart {
            goal.spawn_restart(&started, steer);
        }
        *self.goal.lock().unwrap_or_else(PoisonError::into_inner) = Some(started);
        Ok(())
    }

    async fn stop_goal(&self) -> Result<(), Failure> {
        self.goal_completion().await
    }

    fn goal_completion(&self) -> Shared<crate::dispatch::Boxed<Result<(), Failure>>> {
        self.goal_shutdown.begin(|| {
            let goal = self
                .goal
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            async move {
                match goal {
                    Some(goal) => goal.shutdown().await.map_err(|error| {
                        Failure::Unavailable(format!(
                            "Goal decision shutdown failed: {:?}",
                            error.failures()
                        ))
                    }),
                    None => Ok(()),
                }
            }
        })
    }

    async fn stop_coordination(&self) -> Result<(), Failure> {
        self.coordination_completion().await
    }

    fn coordination_completion(&self) -> Shared<crate::dispatch::Boxed<Result<(), Failure>>> {
        self.coordination_shutdown.begin(|| {
            let worker = self
                .coordination
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            async move {
                match worker {
                    Some(worker) => worker.stop().await,
                    None => Ok(()),
                }
            }
        })
    }

    async fn housekeeping(&self, factory: &Factory) -> Result<(), Failure> {
        let task = ycoding_core::telemetry::Service::new(
            factory.client.clone(),
            factory.settings.reload.clone(),
        )
        .housekeeping(self.stop.subscribe(), |error| {
            tracing::warn!(
                stage = TELEMETRY_PRUNING,
                cause = error.category(),
                "Web latency housekeeping will retry"
            );
        })
        .await
        .map_err(|error| Failure::ServiceUnavailable {
            service: TELEMETRY_PRUNING,
            message: error.category().into(),
        })?;
        *self
            .telemetry
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(task);
        Ok(())
    }

    async fn cleanups(
        &self,
        factory: &Factory,
        leases: ycoding_core::session::cleanups::DirectoryLeases,
    ) -> Result<(), Failure> {
        let mut cleanup = ycoding_core::session::cleanups::Maintenance::start(
            ycoding_core::session::cleanups::Cleanups::process(
                factory.client.clone(),
                &factory.options.roots,
                factory.settings.reload.clone(),
            )
            .with_git(factory.git.clone())
            .with_directory_leases(leases),
        )
        .await
        .map_err(|_| unavailable("session cleanup startup"))?;
        let mut failed = false;
        for (kind, error) in &cleanup.startup().failures {
            if let Some(cause) = session_cleanup_deferral(error) {
                tracing::warn!(
                    ?kind,
                    cause,
                    "Session cleanup will retry derived data pruning"
                );
            } else {
                failed = true;
            }
        }
        if failed {
            let released = cleanup
                .close()
                .await
                .map_err(|_| unavailable("session cleanup shutdown"));
            if released.is_err() {
                tracing::error!("session cleanup shutdown failed");
            }
            return Err(bootstrap_failure(
                unavailable("session cleanup startup"),
                released,
            ));
        }
        *self.cleanups.lock().unwrap_or_else(PoisonError::into_inner) = Some(cleanup);
        Ok(())
    }

    async fn start(
        &self,
        sessions: Service,
        execution: &'static execution::Execution,
        factory: Arc<Factory>,
        locations: Locations,
    ) -> Result<(), Failure> {
        let started = Instant::now();
        let _ = factory.globals.locations.set(locations.downgrade());
        self.housekeeping(&factory).await?;
        self.cleanups(&factory, locations.directory_leases().clone())
            .await?;
        self.spawn(
            sessions,
            locations,
            factory,
            Arc::new(runner::WallClock),
            Arc::new(move || execution.active()),
        )?;
        crate::launch::startup_stage("maintenance", started);
        Ok(())
    }

    fn subscribe(
        &self,
        factory: &Factory,
        autonomy: autonomy::Changes,
        consumers: AutonomyConsumers,
    ) -> Result<(), Failure> {
        let notify = Arc::new(maitake_sync::WaitQueue::new());
        let notified = notify.clone();
        let subscriber = factory
            .events
            .subscribe_recovery(&["session.task.updated.1"], move || notified.wake())
            .map_err(|_| unavailable("task notifications subscription"))?;
        *self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(ycoding_core::exec::spawn(notifications(
                self.stop.subscribe(),
                factory.client.clone(),
                factory.events.clone(),
                subscriber,
                notify,
                autonomy,
                consumers,
            )));
        Ok(())
    }

    fn spawn(
        &self,
        sessions: Service,
        locations: Locations,
        factory: Arc<Factory>,
        clock: Arc<dyn runner::Clock>,
        active: Arc<dyn Fn() -> Vec<ycoding_core::ycoding_schema::session::Id> + Send + Sync>,
    ) -> Result<(), Failure> {
        let stopped = self.stop.subscribe();
        let eviction_stopped = self.stop.subscribe();
        let memory_stopped = self.stop.subscribe();
        let settle_stopped = self.stop.subscribe();
        let mut shell_stopped = self.stop.subscribe();
        let shell_recovery = self
            .shell_recovery
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let shells = ledger::Ledger::new(factory.client.clone());
        let previous_owner = self
            .previous_owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let mut previous_stopped = self.stop.subscribe();
        let (deadlines, mut due) = watch::channel(Deadlines::default());
        let deadlines = Arc::new(deadlines);
        let updates = Arc::downgrade(&deadlines);
        let gaps = updates.clone();
        let gap_clock = clock.clone();
        let event_observation = factory
            .client
            .observe_event_batches(
                move |events| {
                    let Some(updates) = updates.upgrade() else {
                        return false;
                    };
                    let _ = updates.send_if_modified(|pending| {
                        let mut changed = false;
                        for event in events {
                            if event
                                .type_
                                .as_str()
                                .is_some_and(|kind| history_pruning::TERMINALS.contains(&kind))
                                && let Ok(id) = session::Id::new(event.aggregate_id.clone())
                            {
                                changed |= schedule_settled(pending, event.created, id);
                            }
                        }
                        changed
                    });
                    true
                },
                move || {
                    if let Some(gaps) = gaps.upgrade() {
                        let deadline = gap_clock
                            .now()
                            .saturating_add(history_pruning::SETTLE_GRACE_MS);
                        let _ = gaps.send_if_modified(|pending| pending.reconcile(deadline));
                    }
                },
            )
            .map_err(|_| unavailable("history pruning subscription"))?;
        let task = ycoding_core::exec::spawn(async move {
            let limit = {
                let factory = factory.clone();
                move |directory: &LosslessString| {
                    let configuration = factory.read_configuration(directory).map_err(|_| {
                        ycoding_core::ycoding_store::Error::Rejected(
                            "Session tool output limit unavailable",
                        )
                    })?;
                    Ok(ycoding_core::resources::tool_output_store::Store::new(
                        &factory.options.roots,
                    )
                    .limits(Some(&configuration))
                    .max_bytes)
                }
            };
            let retention = async {
                #[cfg(unix)]
                let mut stages = ycoding_core::resources::staging::Sweep::default();
                let attachments = attachment_store::Store::new(factory.options.roots.data.clone());
                loop {
                    if *stopped.borrow() {
                        break;
                    }
                    let mut options = factory.options.clone();
                    if options.content.is_none() {
                        options.directory = options.roots.config.clone();
                    }
                    options.project = false;
                    match ycoding_core::exec::spawn_blocking(move || {
                        config::Configuration::load(options)
                    })
                    .await
                    {
                        Ok(Ok(configuration)) => {
                            let retaining = active.clone();
                            match sessions
                                .retain(clock.now(), retention::days(&configuration), move || {
                                    retaining()
                                })
                                .await
                            {
                                Ok(sweep) => {
                                    let client = factory.client.clone();
                                    let deleted = sweep.deleted;
                                    let stopping = stopped.clone();
                                    let reconcile = ycoding_core::exec::spawn_blocking(move || {
                                        reconcile_retention_analytics(&client, deleted, || {
                                            *stopping.borrow()
                                        })
                                    });
                                    let reconciled = futures_util::select_biased! {
                                        result = reconcile.fuse() => result,
                                        _ = stopped.changed().fuse() => break,
                                    };
                                    match reconciled {
                                        Ok(Ok(())) => {}
                                        Ok(Err(error)) => tracing::error!(
                                            cause =
                                                ycoding_core::telemetry::PruningError::Analytics(
                                                    error
                                                )
                                                .category(),
                                            "retention analytics reconciliation failed"
                                        ),
                                        Err(_) => tracing::error!(
                                            "retention analytics reconciliation failed"
                                        ),
                                    }
                                    if !sweep.failures.is_empty() {
                                        tracing::error!(
                                            failures = sweep.failures.len(),
                                            "session retention families failed"
                                        );
                                    }
                                }
                                Err(_) => tracing::error!("session retention sweep failed"),
                            }
                        }
                        _ => tracing::error!("session retention configuration unavailable"),
                    }
                    #[cfg(unix)]
                    if let Ok(now) = u64::try_from(clock.now()) {
                        let roots = factory.options.roots.clone();
                        let time = std::time::UNIX_EPOCH + std::time::Duration::from_millis(now);
                        match ycoding_core::exec::spawn_blocking(move || {
                            let failures = stages.run(&roots.cache, &roots.data, time);
                            (stages, failures)
                        })
                        .await
                        {
                            Ok((cursor, failures)) => {
                                stages = cursor;
                                if failures > 0 {
                                    tracing::warn!(
                                        failures,
                                        "Temporary file cleanup deferred some entries"
                                    );
                                }
                            }
                            Err(_) => {
                                stages = Default::default();
                                tracing::warn!("Temporary file cleanup worker failed");
                            }
                        }
                    }
                    let pruning = active.clone();
                    match sessions
                        .prune_history(clock.now(), move || pruning(), limit.clone())
                        .await
                    {
                        Ok(sweep) if sweep.failures.is_empty() => {}
                        Ok(sweep) => tracing::error!(
                            failures = sweep.failures.len(),
                            "Session history pruning failed"
                        ),
                        Err(error) => {
                            tracing::error!(%error, "Session history sweep failed")
                        }
                    }
                    if ycoding_core::tools::builtin::video_gen::retire(
                        &sessions,
                        &factory.options.roots.data,
                    )
                    .await
                    .is_err()
                    {
                        tracing::warn!("Generated video retirement deferred");
                    }
                    match &attachments {
                        Ok(attachments) => {
                            if let Err(error) =
                                sessions.sweep_retired_attachments(attachments).await
                            {
                                tracing::error!(
                                    %error,
                                    "Retired managed attachment sweep failed"
                                );
                            }
                        }
                        Err(error) => {
                            tracing::error!(
                                %error,
                                "Managed attachment store unavailable for retirement sweep"
                            );
                        }
                    }
                    if *stopped.borrow() {
                        break;
                    }
                    if matches!(
                        futures_util::future::select(
                            std::pin::pin!(stopped.changed()),
                            std::pin::pin!(clock.sleep(60 * 60 * 1000)),
                        )
                        .await,
                        futures_util::future::Either::Left(_)
                    ) {
                        break;
                    }
                }
            };
            let eviction = async {
                use ycoding_core::exec::{
                    budgets::BudgetRegistry,
                    governor::{GaugeSample, Governor, Mode, PressureBand},
                };
                let governor = Governor::global();
                let budgets = BudgetRegistry::global();
                let mut deadline = Instant::now();
                let mut next_retirement = deadline;
                let mut requested = false;
                let pipeline =
                    ycoding_core::session::read_pipeline::ReadPipeline::for_client(&factory.client);
                let mut previous_pressure = PressureBand::Normal;
                loop {
                    if *eviction_stopped.borrow() {
                        break;
                    }
                    let now = Instant::now();
                    let (queue, oldest) = factory.client.write_queue_telemetry();
                    let active_sessions = factory.globals.generation.active().max(active().len());
                    let sample = GaugeSample {
                        managed_bytes: budgets.total_physical_bytes(),
                        managed_capacity: budgets.total_hard_bytes(),
                        queue_age_ms: oldest.as_millis() as u64,
                        scheduling_delay_ms: now.saturating_duration_since(deadline).as_millis()
                            as u64,
                        interactive_control: std::mem::take(&mut requested) || queue[0] > 0,
                        active_sessions,
                        burst_demand: queue[1] > 1 && active_sessions > 1,
                        ..GaugeSample::default()
                    };
                    let policy = governor.evaluate(sample, now);
                    if now >= next_retirement || policy.pressure > previous_pressure {
                        let owner =
                            ycoding_core::exec::budgets::CacheOwner::HistoricalTranscriptWindows;
                        let limit = match policy.mode {
                            Mode::Pressure if policy.pressure == PressureBand::Critical => 0,
                            Mode::Idle | Mode::Recovery | Mode::Pressure => {
                                owner.budget().idle_bytes
                            }
                            Mode::Interactive | Mode::Active => owner.budget().active_bytes,
                            Mode::Burst => owner.budget().hard_bytes,
                        };
                        if budgets.owner_usage(owner).logical_bytes > limit {
                            pipeline.trim_transcript_cache(limit as usize);
                        }
                        let locations_for_eviction = locations.clone();
                        match ycoding_core::exec::spawn_blocking(move || {
                            locations_for_eviction.evict_idle(Instant::now())
                        })
                        .await
                        {
                            Ok(Ok(_)) => {}
                            Ok(Err(_)) | Err(_) => tracing::error!("Location eviction failed"),
                        }
                        locations.prune_idle_acp().await;
                        next_retirement = Instant::now()
                            + policy
                                .retirement
                                .heavy_location
                                .clamp(Duration::from_secs(1), Duration::from_secs(60));
                    }
                    previous_pressure = policy.pressure;
                    let idle = policy.mode == Mode::Idle;
                    let delay = if idle { 60_000 } else { 1_000 };
                    deadline = Instant::now() + Duration::from_millis(delay);
                    let mut stop = std::pin::pin!(eviction_stopped.changed().fuse());
                    let mut timer = std::pin::pin!(clock.sleep(delay).fuse());
                    let mut demand = std::pin::pin!(
                        async {
                            if idle {
                                let _ = crate::dispatch::governor_wake().wait().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        }
                        .fuse()
                    );
                    futures_util::select_biased! {
                        _ = stop => break,
                        _ = timer => (),
                        _ = demand => requested = true,
                    }
                }
            };
            let memory = async {
                use ycoding_core::ycoding_store::analytics::operations::{Metric, Outcome, record};
                let mut telemetry = ycoding_core::observability::memory::Telemetry::default();
                loop {
                    if *memory_stopped.borrow() {
                        break;
                    }
                    let (bound, standalone, full) = locations.memory_counts();
                    let generations = factory.globals.generation.active();
                    record(
                        Metric::EventSubscribers,
                        factory.events.subscribers() as u64,
                        Outcome::Ok,
                    );
                    record(
                        Metric::StoreActiveSnapshots,
                        factory.client.active_snapshots() as u64,
                        Outcome::Ok,
                    );
                    telemetry = match ycoding_core::exec::spawn_blocking(move || {
                        telemetry.sample(bound, standalone, full, generations);
                        telemetry
                    })
                    .await
                    {
                        Ok(next) => next,
                        Err(_) => {
                            tracing::warn!("runtime telemetry sample unavailable");
                            Default::default()
                        }
                    };
                    if matches!(
                        futures_util::future::select(
                            std::pin::pin!(memory_stopped.changed()),
                            std::pin::pin!(clock.sleep(60 * 1000)),
                        )
                        .await,
                        futures_util::future::Either::Left(_)
                    ) {
                        break;
                    }
                }
            };
            let settled = async {
                while !*settle_stopped.borrow() {
                    let next = due.borrow_and_update().first();
                    let Some((deadline, id)) = next else {
                        match futures_util::future::select(
                            std::pin::pin!(settle_stopped.changed()),
                            std::pin::pin!(due.changed()),
                        )
                        .await
                        {
                            futures_util::future::Either::Left(_) => break,
                            futures_util::future::Either::Right(_) => continue,
                        }
                    };
                    let delay = deadline.saturating_sub(clock.now());
                    if delay > 0 {
                        let mut stop = std::pin::pin!(settle_stopped.changed().fuse());
                        let mut updated = std::pin::pin!(due.changed().fuse());
                        let mut timer = std::pin::pin!(clock.sleep(delay as u64).fuse());
                        futures_util::select! {
                            _ = stop => break,
                            _ = updated => continue,
                            _ = timer => continue,
                        }
                    }
                    let Some(id) = id else {
                        let now = clock.now();
                        deadlines.send_modify(|pending| {
                            if let Some((_, last)) = pending.reconciliation {
                                pending.reconciliation = (last > now).then_some((last, last));
                            }
                        });
                        let pruning = active.clone();
                        match sessions
                            .prune_history(now, move || pruning(), limit.clone())
                            .await
                        {
                            Ok(sweep) if sweep.failures.is_empty() => {}
                            Ok(sweep) => tracing::error!(
                                failures = sweep.failures.len(),
                                "history reconciliation failed"
                            ),
                            Err(error) => tracing::error!(%error, "history reconciliation failed"),
                        }
                        continue;
                    };
                    let mut claimed = false;
                    deadlines.send_modify(|pending| {
                        claimed = pending.remove(&(deadline, id.clone()));
                    });
                    if !claimed {
                        continue;
                    }
                    let pruning = active.clone();
                    if let Err(error) = sessions
                        .prune_settled(&id, clock.now(), move || pruning(), limit.clone())
                        .await
                    {
                        tracing::error!(%error, "settled Session history pruning failed");
                    }
                }
            };
            let handover = async move {
                let Some(orchestration) = previous_owner else {
                    return;
                };
                let recovered = futures_util::select_biased! {
                    _ = previous_stopped.wait_for(|stop| *stop).fuse() => return,
                    recovered = orchestration.recover_after_previous_owner().fuse() => recovered,
                };
                match recovered {
                    Ok(0) => {}
                    Ok(_) => {
                        if let Err(error) = orchestration.dispatch_notifications().await {
                            tracing::error!(?error, "notification outbox dispatch failed");
                        }
                    }
                    Err(error) => {
                        tracing::error!(?error, "recovery after the previous owner exited failed");
                    }
                }
            };
            let retry_shells = async move {
                use ycoding_core::ycoding_store::Error;
                let Some(mut report) = shell_recovery else {
                    return;
                };
                let mut delay = Duration::from_secs(1);
                while report.needs_retry() {
                    if ycoding_core::exec::timeout(delay, shell_stopped.wait_for(|stop| *stop))
                        .await
                        .is_ok()
                    {
                        return;
                    }
                    let result = futures_util::select_biased! {
                        _ = shell_stopped.wait_for(|stop| *stop).fuse() => return,
                        result = shells.retry(&report, ledger::TERMINATE_GRACE).fuse() => result,
                    };
                    match result {
                        Ok(next) => report = next,
                        Err(
                            Error::QueueFull
                            | Error::SnapshotLimit
                            | Error::StorageBudgetExceeded
                            | Error::DiskFull,
                        ) => {
                            tracing::warn!("shell ledger retry deferred by store pressure");
                        }
                        Err(_) => {
                            tracing::error!(
                                "shell ledger retry failed; retaining unresolved claims"
                            );
                            return;
                        }
                    }
                    delay = (delay * 2).min(Duration::from_secs(60));
                }
            };
            futures_util::join!(retention, eviction, memory, settled, retry_shells, handover);
            drop(event_observation);
        });
        *self.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
        Ok(())
    }

    #[cfg(test)]
    async fn stop(self: &Arc<Self>) -> Result<(), Failure> {
        let _ = self.stop.send_replace(true);
        let goal = self.stop_goal().await;
        let coordination = self.stop_coordination().await;
        let workers = self.stop_workers().await;
        cleanup_results([goal, coordination, workers])
    }

    async fn stop_workers(self: &Arc<Self>) -> Result<(), Failure> {
        let _ = self.stop.send_replace(true);
        self.shutdown
            .run(|| {
                let maintenance = self.clone();
                let startup = self
                    .startup
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                async move {
                    let started = match startup {
                        Some(task) => task
                            .await
                            .map_err(|_| unavailable("maintenance startup"))
                            .and_then(|result| result),
                        None => Ok(()),
                    };
                    let task = maintenance
                        .task
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    let notifications = maintenance
                        .notifications
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    let telemetry = maintenance
                        .telemetry
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    let cleanups = maintenance
                        .cleanups
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    let results = [
                        started,
                        match task {
                            Some(task) => {
                                task.await.map_err(|_| unavailable("runtime maintenance"))
                            }
                            None => Ok(()),
                        },
                        match notifications {
                            Some(task) => task
                                .await
                                .map_err(|_| unavailable("task notifications worker")),
                            None => Ok(()),
                        },
                        match telemetry {
                            Some(task) => task
                                .await
                                .map_err(|_| unavailable("telemetry housekeeping")),
                            None => Ok(()),
                        },
                        match cleanups {
                            Some(mut cleanups) => cleanups
                                .close()
                                .await
                                .map_err(|_| unavailable("session cleanup shutdown")),
                            None => Ok(()),
                        },
                    ];
                    cleanup_results(results)
                }
            })
            .await
    }
}

// Drains the subagent notification outbox after durable task updates. Retryable rows and
// transient errors arm a bounded exponential backoff timer, and feed overflow resubscribes and
// drains once.
async fn notifications(
    stopped: watch::Receiver<bool>,
    client: Client,
    feed: Feed,
    mut subscriber: ycoding_core::event_feed::Subscriber,
    notify: Arc<maitake_sync::WaitQueue>,
    mut autonomy: autonomy::Changes,
    consumers: AutonomyConsumers,
) {
    const RETRY_BACKOFF: [Duration; 4] = [
        Duration::from_millis(100),
        Duration::from_millis(250),
        Duration::from_secs(1),
        Duration::from_secs(5),
    ];
    let mut retry_step = 0usize;
    let mut retry_deadline: Option<Instant> = None;
    let mut initial_drain = true;
    loop {
        if *stopped.borrow() {
            return;
        }
        let mut updated = if std::mem::take(&mut initial_drain) {
            true
        } else {
            enum Event {
                Stop,
                Autonomy(Option<session::Id>),
                Wake,
                Retry,
            }
            let event = {
                let mut stop = std::pin::pin!(stopped.changed().fuse());
                let mut changed = std::pin::pin!(autonomy.next().fuse());
                let mut woke = std::pin::pin!(notify.wait().fuse());
                let mut retry = std::pin::pin!(
                    async {
                        match retry_deadline {
                            Some(due) => ycoding_core::exec::sleep_until(due).await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                futures_util::select! {
                    _ = stop => Event::Stop,
                    changed = changed => Event::Autonomy(changed),
                    _ = woke => Event::Wake,
                    _ = retry => Event::Retry,
                }
            };
            match event {
                Event::Stop => return,
                Event::Autonomy(changed) => {
                    let Some(id) = changed else { return };
                    if matches!(
                        futures_util::future::select(
                            std::pin::pin!(stopped.changed()),
                            std::pin::pin!(reconcile_autonomy(&consumers, &id)),
                        )
                        .await,
                        futures_util::future::Either::Left(_)
                    ) {
                        return;
                    }
                    false
                }
                Event::Wake => false,
                Event::Retry => {
                    retry_deadline = None;
                    true
                }
            }
        };
        loop {
            match subscriber.next() {
                Ok(Some(item)) => {
                    updated |= matches!(&item.payload, ycoding_core::event_feed::Payload::Durable(event) if event.type_.as_str() == Some("session.task.updated.1"));
                }
                Ok(None) => break,
                Err(_) => {
                    updated = true;
                    let notified = notify.clone();
                    match feed
                        .subscribe_recovery(&["session.task.updated.1"], move || notified.wake())
                    {
                        Ok(resubscribed) => subscriber = resubscribed,
                        Err(_) => {
                            tracing::error!("task notification subscription failed");
                            return;
                        }
                    }
                    break;
                }
            }
        }
        if updated {
            let needs_retry = match consumers.orchestration.dispatch_notifications().await {
                Ok(_) => {
                    let client = client.clone();
                    match ycoding_core::exec::spawn_blocking(move || {
                        has_pending_notifications(&client)
                    })
                    .await
                    {
                        Ok(Ok(pending)) => pending,
                        Ok(Err(_)) | Err(_) => true,
                    }
                }
                Err(_) => {
                    tracing::error!(
                        "subagent notification outbox dispatch failed; scheduling bounded retry"
                    );
                    true
                }
            };
            if needs_retry {
                let delay = RETRY_BACKOFF[retry_step.min(RETRY_BACKOFF.len() - 1)];
                retry_step = (retry_step + 1).min(RETRY_BACKOFF.len() - 1);
                retry_deadline = Some(Instant::now() + delay);
            } else {
                retry_step = 0;
                retry_deadline = None;
            }
        }
    }
}

fn has_pending_notifications(client: &Client) -> Result<bool, ycoding_core::ycoding_store::Error> {
    use std::ops::Bound;
    use ycoding_core::ycoding_store::{
        IndexOrder, IndexQuery, KeyPart,
        session::{EventTable, NotificationTable},
        tuple_key,
    };
    let snapshot = client.snapshot()?;
    let prefix = tuple_key(&[KeyPart::I64(0)]);
    let mut after = None;
    loop {
        let page = snapshot.index_range::<NotificationTable>(
            "session_task_notification_delivery_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 64,
            },
        )?;
        if page.is_empty() {
            return Ok(false);
        }
        after = page.last().map(|entry| entry.cursor.clone());
        for entry in page {
            let lost_id = LosslessString::from(format!(
                "evt_task_restart_lost_{}_{}",
                entry.record.task_session_id.as_str().unwrap_or_default(),
                entry.record.revision,
            ));
            let lost_key = tuple_key(&[KeyPart::String(&lost_id)]);
            if snapshot.get::<EventTable>(&lost_key)?.is_none() {
                return Ok(true);
            }
        }
    }
}

#[derive(Clone)]
struct AutonomyConsumers {
    locations: Locations,
    orchestration: orchestration::Service,
    reviews: ycoding_core::session::review::Service,
}

async fn reconcile_autonomy(consumers: &AutonomyConsumers, id: &session::Id) {
    let AutonomyConsumers {
        locations,
        orchestration,
        reviews,
    } = consumers;
    let sets = match locations.autonomy_consumers(id).await {
        Ok(Some(sets)) => sets,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(?error, "Unable to locate autonomy consumers");
            return;
        }
    };
    for services in sets {
        let permissions = services.permissions.clone();
        let guardrails = services.guardrails.clone();
        let session = id.clone();
        if let Err(error) = ycoding_core::exec::spawn_blocking(move || {
            if let Err(error) = permissions.reconcile_autonomy(&session) {
                tracing::warn!(?error, "Unable to reconcile permission autonomy");
            }
            if let Err(error) = guardrails.reconcile_autonomy(&session) {
                tracing::warn!(?error, "Unable to reconcile guardrail autonomy");
            }
        })
        .await
        {
            tracing::warn!(?error, "Unable to reconcile autonomy");
        }
        if let Err(error) = services.questions.reconcile_autonomy(id).await {
            tracing::warn!(?error, "Unable to reconcile question autonomy");
        }
        if let Err(error) = services.forms.reconcile_autonomy(id).await {
            tracing::warn!(?error, "Unable to reconcile form autonomy");
        }
    }
    if let Err(error) = orchestration.reconcile_autonomy(id).await {
        tracing::warn!(?error, "Unable to reconcile child-question autonomy");
    }
    if let Err(error) = reviews.reconcile_autonomy(id, ids::now_millis()).await {
        tracing::warn!(?error, "Unable to supersede autonomy reviews");
    }
}

impl Composed {
    pub(crate) async fn apply_mcp_switch(&self) -> Result<(), Failure> {
        self.mcp_owner
            .mcp
            .apply_switches()
            .await
            .map_err(|_| unavailable("MCP switch"))
    }

    pub(crate) fn stop_watch(&self) {
        if let Some(initial) = &self.catalog_start {
            initial.settled.close();
        }
        let _ = self.watch_stop.send_replace(true);
    }

    pub(crate) async fn native_mcp_ready(&self) -> Result<(), Failure> {
        let mut ready = self
            .mcp_tools
            .lock()
            .await
            .as_ref()
            .ok_or_else(|| unavailable("MCP registry"))?
            .readiness();
        let ok = ready.wait_for(|ready| *ready).await.is_ok();
        if ok || *ready.borrow_and_update() {
            Ok(())
        } else {
            Err(unavailable("MCP registry"))
        }
    }
    async fn stop_tasks(&self) -> Result<(), Failure> {
        self.stop_watch();
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        let mut failure = None;
        for task in tasks {
            if task.await.is_err() {
                failure.get_or_insert_with(|| unavailable("Location worker settlement"));
            }
        }
        failure.map_or(Ok(()), Err)
    }
    pub(crate) fn in_use(&self) -> bool {
        self.held() || self.platform.shell.busy() || self.platform.pty.busy()
    }
    pub(crate) fn held(&self) -> bool {
        Arc::strong_count(&self.platform) > 1
            || self.pending.in_use()
            || (self
                .mcp_owner
                .generations
                .load(std::sync::atomic::Ordering::Acquire)
                == 1
                && Arc::strong_count(&self.mcp) > Arc::strong_count(&self.mcp_owner) + 1)
            || Arc::strong_count(&self.isolated)
                > self
                    .mcp_owner
                    .generations
                    .load(std::sync::atomic::Ordering::Acquire)
    }
    pub(crate) async fn close(&self) -> Result<(), Failure> {
        if self.closed.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return Ok(());
        }
        self.scope_view.retire();
        self.pending.shutdown();
        let tasks = self.stop_tasks().await;
        self.launch.cancellation.cancel();
        self.runner.shutdown().await;
        self.activation.close().await;
        self.scope_view.drain().await;
        self.scope_view.clear();
        // A watcher that ended on a registration failure kept the previous tool batch; it is
        // reported here instead of failing the Location close.
        if let Some(tools) = self.mcp_tools.lock().await.take()
            && let Err(error) = tools.stop().await
        {
            tracing::error!(?error, "MCP tool watcher ended with an error");
        }
        if let Some(tools) = self.chatgpt_tools.lock().await.take()
            && let Err(error) = tools.stop().await
        {
            tracing::error!(?error, "ChatGPT connector watcher ended with an error");
        }
        let last = self
            .mcp_owner
            .generations
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel)
            == 1;
        let isolated = if last {
            self.isolated
                .shutdown()
                .await
                .map_err(|_| unavailable("isolated browser shutdown"))
        } else {
            Ok(())
        };
        let computer = if last {
            self.computer
                .release_location()
                .await
                .map_err(|_| unavailable("computer Location release"))
        } else {
            Ok(())
        };
        let mcp = if last {
            self.mcp_owner.close().await
        } else {
            Ok(())
        };
        if last {
            self.lsp.close_location(&self.lsp_location).await;
        }
        let shell = if last {
            self.platform
                .shell
                .shutdown()
                .await
                .map_err(|_| unavailable("shell shutdown"))
        } else {
            Ok(())
        };
        let pty = if last {
            self.platform
                .pty
                .shutdown()
                .await
                .map_err(|_| unavailable("PTY shutdown"))
        } else {
            Ok(())
        };
        tasks
            .and(isolated)
            .and(computer)
            .and(mcp)
            .and(shell)
            .and(pty)
    }
}

impl Drop for Maintenance {
    fn drop(&mut self) {
        let _ = self.stop.send_replace(true);
        for task in [self.task.get_mut(), self.notifications.get_mut()] {
            if let Some(mut task) = task.unwrap_or_else(PoisonError::into_inner).take() {
                task.abort();
            }
        }
    }
}

struct SkillResolver(
    Arc<maitake_sync::Mutex<ycoding_core::resources::skill::Service>>,
    Arc<ycoding_core::resources::recall::semantic::Semantic>,
);

impl ycoding_core::session::skill::Resolver for SkillResolver {
    fn semantic(&self) -> Option<Arc<ycoding_core::resources::recall::semantic::Semantic>> {
        Some(self.1.clone())
    }
    fn list(&self) -> ycoding_core::session::skill::SkillsFuture<'_> {
        Box::pin(async move {
            self.0
                .lock()
                .await
                .list()
                .await
                .map_err(|error| error.to_string())
        })
    }
    fn instructions<'a>(
        &'a self,
        info: &'a ycoding_core::ycoding_schema::skill::Info,
    ) -> ycoding_core::session::skill::InstructionsFuture<'a> {
        Box::pin(async move {
            Ok(ycoding_core::tools::builtin::skill::to_model_output(
                info,
                &[],
            ))
        })
    }
    fn activation_metadata<'a>(
        &'a self,
        info: &'a ycoding_core::ycoding_schema::skill::Info,
    ) -> ycoding_core::session::skill::ActivationFuture<'a> {
        Box::pin(async move { self.0.lock().await.activation_metadata(info) })
    }
}

fn configured_rules(
    disk: &config::Configuration,
    home: &std::path::Path,
) -> Result<Vec<ycoding_core::ycoding_schema::permission::Rule>, Failure> {
    let home = home
        .to_str()
        .ok_or_else(|| unavailable("home directory"))?
        .into();
    disk.entries
        .iter()
        .filter_map(|entry| match entry {
            config::Entry::Document {
                info: JsonValue::Object(document),
                ..
            } => document.get(&"permissions".into()),
            _ => None,
        })
        .map(|value| {
            Vec::<ycoding_core::ycoding_schema::permission::Rule>::decode(value)
                .map(|rules| ycoding_core::tools::policy::expand_permissions(&rules, &home))
                .map_err(|_| unavailable("permission configuration"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|groups| groups.into_iter().flatten().collect())
}

struct ConfigurationStage {
    disk: Arc<config::Configuration>,
    home: std::path::PathBuf,
    directory: std::path::PathBuf,
    references: reference::Service,
    repository_resources: Option<std::path::PathBuf>,
}

impl ConfigurationStage {
    fn resource_entries(&self) -> Vec<config::Entry> {
        self.repository_resources
            .iter()
            .cloned()
            .map(config::Entry::Directory)
            .chain(self.disk.entries.iter().cloned())
            .collect()
    }

    fn agents(&self, transformed: &agent::Service) -> Result<agent::Service, Failure> {
        let mut configured = agent::Service::from_entries(
            &self.resource_entries(),
            &self.home,
            transformed.list().into_iter().cloned().collect(),
            &mut vec![],
        )
        .map_err(|_| unavailable("agent configuration"))?;
        if configured.default_id().is_none() {
            configured.set_default(transformed.default_id().cloned());
        }
        Ok(configured)
    }

    fn commands(&self, transformed: &command::Service) -> Result<command::Service, Failure> {
        let mut configured = transformed.clone();
        configured.event_source = Default::default();
        configured
            .configure_entries(&self.disk.entries, &mut vec![])
            .map_err(|_| unavailable("command configuration"))?;
        Ok(configured)
    }

    fn skills(&self, transformed: &skill::Service) -> Result<skill::Service, Failure> {
        let mut configured = transformed.clone();
        configured.event_source = Default::default();
        configured
            .configure(&self.resource_entries(), &self.directory, &self.home)
            .map_err(|_| unavailable("skill configuration"))?;
        Ok(configured)
    }

    fn references(&self, transformed: &reference::Service) -> Result<reference::Service, Failure> {
        let mut configured = transformed.clone();
        configured.event_source = Default::default();
        configured
            .replace(
                transformed
                    .list()
                    .iter()
                    .filter(|reference| {
                        !self
                            .references
                            .list()
                            .iter()
                            .any(|item| item.name == reference.name)
                    })
                    .chain(self.references.list())
                    .cloned()
                    .collect(),
            )
            .map_err(|_| unavailable("reference configuration"))?;
        configured.event_source = transformed.event_source.clone();
        Ok(configured)
    }
}

fn configured_catalog(
    mut catalog: catalog::Catalog,
    disk: &config::Configuration,
    builtins: &ycoding_core::extension::plugin::Builtins,
) -> Result<catalog::Catalog, Failure> {
    catalog
        .configure(
            &disk
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    config::Entry::Document { info, .. } => Some(info.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )
        .and_then(|()| catalog.settle_builtins(builtins))
        .map_err(|_| unavailable("catalog configuration"))?;
    Ok(catalog)
}

fn extension_diagnostic(
    identity: Option<&str>,
    error: ycoding_core::extension::Error,
) -> ycoding_core::ycoding_schema::config::Diagnostic {
    ycoding_core::ycoding_schema::config::Diagnostic {
        path: "extensions".into(),
        reason: ycoding_core::ycoding_schema::config::DiagnosticReason("invalid-values".into()),
        json_path: None,
        fail_closed: Some(true),
        message: match identity {
            Some(identity) => format!("Process extension {identity} did not start: {error}"),
            None => error.to_string(),
        }
        .into(),
    }
}

fn field<'a>(value: Option<&'a JsonValue>, key: &str) -> Option<&'a JsonValue> {
    match value {
        Some(JsonValue::Object(value)) => value.get(&key.into()),
        _ => None,
    }
}
fn stage_failed(stage: &'static str, error: impl std::fmt::Display) -> Failure {
    let message = crate::launch::one_line(&error.to_string());
    tracing::error!(stage, reason = %message, "production startup stage failed");
    Failure::ServiceUnavailable {
        service: stage,
        message,
    }
}

fn unavailable(service: &'static str) -> Failure {
    Failure::Unavailable(format!("{service} unavailable"))
}

pub(crate) const GLOBAL_CONFIGURATION: &str = "global configuration";
pub(crate) const TELEMETRY_PRUNING: &str = "telemetry pruning";

fn session_cleanup_deferral(
    error: &ycoding_core::session::cleanups::Error,
) -> Option<&'static str> {
    use ycoding_core::{session::cleanups::Error, ycoding_store::analytics};

    match error {
        Error::HarnessComparisons => Some("harness comparison cleanup unavailable"),
        Error::DataHousekeeping(_) => Some("data directory housekeeping unavailable"),
        Error::Analytics(analytics::Error::Deadline) => {
            Some("analytics maintenance deadline exceeded")
        }
        Error::Analytics(error) if ycoding_core::telemetry::derived_engine_unavailable(error) => {
            Some("analytics engine unavailable")
        }
        _ => None,
    }
}

fn global_configuration_error(error: config::Error) -> Failure {
    use std::error::Error as _;

    eprintln!(
        "production composition diagnostic: stage={GLOBAL_CONFIGURATION}; category=unavailable"
    );
    let cause = match error
        .source()
        .and_then(|cause| cause.downcast_ref::<std::io::Error>())
    {
        Some(cause) if cause.kind() == std::io::ErrorKind::NotFound => {
            "a configuration file or referenced file was not found"
        }
        Some(cause) if cause.kind() == std::io::ErrorKind::PermissionDenied => {
            "a configuration file or referenced file could not be read because access was denied"
        }
        Some(cause) if cause.kind() == std::io::ErrorKind::IsADirectory => {
            "a configuration file or referenced file points to a directory"
        }
        Some(_) => "a configuration file or referenced file could not be read",
        None => "the configuration could not be loaded",
    };
    Failure::ServiceUnavailable {
        service: GLOBAL_CONFIGURATION,
        message: format!("{cause}. Check the global configuration and any files it references."),
    }
}

#[cfg(test)]
mod watch_tests {
    use super::run_watch_loop;
    use see::sync as watch;
    use std::{
        future::Future,
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        task::{Context, Poll},
        time::{Duration, Instant},
    };
    use ycoding_core::ycoding_store::{Catalog, Metadata, Options, Store};

    struct CountPolls<F> {
        inner: Pin<Box<F>>,
        polls: Arc<AtomicUsize>,
    }

    impl<F: Future> Future for CountPolls<F> {
        type Output = F::Output;

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            self.polls.fetch_add(1, Ordering::Relaxed);
            self.inner.as_mut().poll(cx)
        }
    }

    #[compio::test]
    async fn closed_file_watch_channel_does_not_busy_spin_and_preserves_debounce_and_stop() {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-watch-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::initialize(
            dir.join("store.redb"),
            Options::core(),
            Catalog::new(1, &[]),
            Metadata::new([2; 16], 1),
        )
        .unwrap();
        let events = ycoding_core::event_feed::Feed::attach(&store.client());
        let notify = Arc::new(maitake_sync::WaitQueue::new());
        let notified = notify.clone();
        let connections = events
            .subscribe_consumer(&["integration.connection.updated"], move || notified.wake())
            .unwrap();
        let (stop_tx, stop_rx) = watch::channel(false);
        let (models_tx, models_rx) = watch::channel(0u64);
        let (_wellknown_tx, wellknown_rx) = watch::channel(0u64);
        let (updates_tx, updates_rx) = async_channel::unbounded::<crate::locations::ReloadCause>();
        drop(updates_tx);

        let polls = Arc::new(AtomicUsize::new(0));
        let (reload_tx, reload_rx) = async_channel::unbounded::<Instant>();
        let watcher = CountPolls {
            inner: Box::pin(run_watch_loop(
                stop_rx,
                None,
                models_rx,
                wellknown_rx,
                events,
                connections,
                notify,
                updates_rx,
                true,
                move |_| {
                    let reload_tx = reload_tx.clone();
                    async move {
                        let _ = reload_tx.send(Instant::now()).await;
                        false
                    }
                },
            )),
            polls: polls.clone(),
        };
        let task = ycoding_core::exec::spawn_local(watcher);

        ycoding_core::exec::sleep(Duration::from_millis(60)).await;
        let idle_polls = polls.load(Ordering::Relaxed);
        assert!(
            idle_polls <= 4,
            "watch loop busy-spun with a closed file-watch channel ({idle_polls} polls in 60ms)"
        );

        let triggered_at = Instant::now();
        let _ = models_tx.send_replace(1);
        let reloaded_at = ycoding_core::exec::timeout(Duration::from_secs(2), reload_rx.recv())
            .await
            .expect("models update should still trigger reload")
            .expect("reload channel should stay open");
        assert!(
            reloaded_at.duration_since(triggered_at) >= Duration::from_millis(80),
            "closed file-watch channel broke the 100ms debounce early"
        );

        let _ = stop_tx.send_replace(true);
        ycoding_core::exec::timeout(Duration::from_secs(2), task)
            .await
            .expect("watch loop should stop cleanly")
            .expect("watch task should not panic");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
