use crate::auth::LocalAuth;
use crate::ids;
use crate::locations::{Configuration, Locations};
use std::sync::Arc;
use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};
use ycoding_core::event_feed::{Ephemeral, Feed};
use ycoding_core::platform::browser::{isolated, service};
use ycoding_core::resources::credential;
use ycoding_core::session::{
    autonomy,
    execution::Execution,
    orchestration,
    run_coordinator::{Outcome, RunFuture},
    store::Service as SessionStore,
};
use ycoding_core::tools::policy;
use ycoding_core::ycoding_schema::{location, session};
use ycoding_core::ycoding_store::Client;
use ycoding_protocol::connection::Budgets;

type Resolver<I, T> = Arc<dyn Fn(&I) -> Result<T, String> + Send + Sync>;

pub(crate) async fn off_core<I, T>(resolver: &Resolver<I, T>, input: &I) -> Result<T, String>
where
    I: Clone + Send + Sync + 'static,
    T: Send + 'static,
{
    let resolver = Arc::clone(resolver);
    let input = input.clone();
    ycoding_core::exec::spawn_blocking(move || resolver(&input))
        .await
        .map_err(|_| "Location resolver worker failed".to_owned())?
}

#[derive(Clone)]
pub struct Identity {
    pub version: String,
    pub pid: u64,
    pub source_epoch: String,
}

type QuotaScheduleReload =
    Arc<dyn Fn(&ycoding_core::resources::config::Configuration) + Send + Sync>;

#[derive(Clone)]
pub struct Core {
    pub(crate) voice_media: Arc<crate::voice_media::Registry>,
    pub(crate) goal_workers: Arc<crate::session_autonomy::Workers>,
    pub generation: ycoding_core::generation_activity::Service,
    pub usage_dashboard: Option<ycoding_core::usage_dashboard::Service>,
    pub(crate) usage_published: Option<see::sync::Sender<()>>,
    pub(crate) quota_published: Option<see::sync::Sender<()>>,
    pub(crate) usage_analytics_starting: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub coordination: ycoding_core::coordination::Service,
    pub coordination_runtime: Option<ycoding_core::coordination::runtime::Runtime>,
    pub(crate) captured: Arc<crate::remote_derived::captured::Cache>,
    pub integrations: Option<IntegrationResolver>,
    pub mcp: Option<McpResolver>,
    pub catalogs: Option<CatalogProvider>,
    pub(crate) antigravity: Option<ycoding_core::tools::builtin::antigravity::CatalogSource>,
    pub remote: Option<crate::connector::Control>,
    pub dots: Option<Arc<crate::dots::Services>>,
    pub(crate) local_mcp: Arc<std::sync::OnceLock<Arc<crate::dots::LocalMcp>>>,
    pub sessions: SessionStore,
    pub execution: &'static Execution,
    pub autonomy: autonomy::Service,
    pub orchestration: orchestration::Service,
    pub reviews: ycoding_core::session::review::Service,
    pub incidents: ycoding_core::model_incident::Service,
    pub events: Feed,
    pub publisher: policy::Publisher,
    pub locations: Locations,
    pub credentials: credential::Service,
    pub browser: Option<Arc<service::Service>>,
    pub isolated_browser: Option<IsolatedBrowserResolver>,
    pub interaction: Option<Arc<ycoding_core::platform::interaction::Authority>>,
    pub platform: Option<PlatformResolver>,
    pub configuration: Option<ConfigurationResolver>,
    pub roots: Option<ycoding_core::resources::config::Roots>,
    pub global_configuration: Option<Arc<ycoding_core::resources::config::Configuration>>,
    pub attachments: Option<Arc<ycoding_core::resources::attachment_store::Store>>,
    pub platform_default_location: Option<location::Ref>,
    pub telemetry: ycoding_core::telemetry::Service,
    pub keep_awake: ycoding_core::platform::keep_awake::Service,
    pub switches: Arc<ycoding_core::resources::switches::Switches>,
    pub launch_mode: crate::launch::Mode,
    pub repair: bool,
    pub provider_usage: Option<ProviderUsageResolver>,
    pub(crate) refresh_quota_schedule: Option<QuotaScheduleReload>,
    pub retention: Retention,
    pub state: std::path::PathBuf,
    pub(crate) maintenance: Option<Arc<crate::production::Maintenance>>,
    pub(crate) shutdown: Arc<crate::production::Shutdown>,
    pub(crate) lifetime: Option<crate::production::owner::Resource>,
}

pub type Retention = Arc<dyn Fn() -> ycoding_core::session::retention::Settings + Send + Sync>;

pub struct ProviderUsageServices {
    pub quota: Arc<ycoding_core::resources::model::quota::Service>,
    pub generation: u64,
}

pub type ProviderUsageResolver =
    Arc<dyn Fn(&location::Info) -> Result<ProviderUsageServices, String> + Send + Sync>;

pub type IsolatedBrowserResolver =
    Arc<dyn Fn(&location::Ref) -> Result<Arc<isolated::Service>, String> + Send + Sync>;

pub struct PlatformServices {
    pub shell: Arc<ycoding_core::platform::shell::Shell>,
    pub pty: Arc<ycoding_core::platform::pty::Pty>,
    pub tickets: Arc<Mutex<ycoding_core::platform::pty::ticket::Tickets>>,
    pub config: Arc<ycoding_core::resources::config::Configuration>,
    pub filesystem: Arc<ycoding_core::platform::filesystem::Location>,
    pub search: Arc<ycoding_core::platform::filesystem::search::Service>,
    pub git: Arc<ycoding_core::platform::git::Service>,
    pub copies: Arc<ycoding_core::platform::project_copy::Copies>,
}

pub type PlatformResolver =
    Arc<dyn Fn(&location::Ref) -> Result<Arc<PlatformServices>, String> + Send + Sync>;
pub type ConfigurationResolver = Arc<
    dyn Fn(&location::Info) -> Result<Arc<ycoding_core::resources::config::Configuration>, String>
        + Send
        + Sync,
>;
#[derive(Clone)]
pub struct IntegrationServices {
    pub registry: ycoding_core::resources::auth::integration::Registry,
    pub wellknown: Option<Arc<ycoding_core::resources::auth::integration::WellKnown>>,
}

pub type IntegrationResolver =
    Arc<dyn Fn(&location::Info) -> Result<IntegrationServices, String> + Send + Sync>;
pub type McpResolver = Arc<
    dyn Fn(&location::Info) -> Result<Arc<ycoding_core::resources::mcp::Service>, String>
        + Send
        + Sync,
>;

impl Core {
    pub fn new(
        client: Client,
        execution: &'static Execution,
        configuration: Configuration,
        generation: ycoding_core::generation_activity::Service,
        state: std::path::PathBuf,
    ) -> Self {
        let sessions = SessionStore::new(client.clone());
        let events = Feed::attach(&client);
        let sink = configuration.publisher.clone();
        let feed = events.clone();
        let source_sessions = sessions.clone();
        let publisher = Arc::new(move |event| {
            let mut ephemeral = ephemeral(&event)?;
            ephemeral.location = ephemeral
                .session
                .as_ref()
                .map(|id| {
                    source_sessions
                        .get_cached(id)
                        .map(|session| session.map(|session| session.info.location.clone()))
                })
                .transpose()
                .map_err(|error| error.to_string())?
                .flatten();
            sink(event)?;
            feed.publish(ephemeral);
            Ok(())
        });
        let autonomy = autonomy::Service::new(client.clone());
        let credentials = credential::Service::new(client.clone());
        let (reviews, delivery) = crate::session_review::service(sessions.clone());
        let orchestration =
            orchestration::Service::new(sessions.clone(), Arc::new(LocalExecution(execution)))
                .with_reviews(policy::Reviews {
                    service: reviews.clone(),
                    limit: configuration.guardrails.limits.reviews as usize,
                });
        delivery.bind(orchestration.clone(), execution);
        let incidents = ycoding_core::model_incident::Service::new(client.clone());
        let retention: Retention = Arc::new(ycoding_core::session::retention::Settings::default);
        let coordination = ycoding_core::coordination::Service::new(client.clone(), events.clone());
        let locations = Locations::new(
            client.clone(),
            sessions.clone(),
            configuration,
            events.clone(),
            autonomy.clone(),
            reviews.clone(),
        );
        let coordination_runtime = crate::coordination::bind(crate::coordination::Bindings {
            coordination: coordination.clone(),
            sessions: sessions.clone(),
            execution,
            locations: locations.downgrade(),
            settings: crate::coordination::default_settings(),
            configuration: None,
        });
        Self {
            generation,
            usage_dashboard: None,
            usage_published: None,
            quota_published: None,
            usage_analytics_starting: None,
            coordination,
            coordination_runtime: Some(coordination_runtime),
            captured: crate::remote_derived::captured::Cache::attach(&client),
            publisher,
            integrations: None,
            mcp: None,
            catalogs: None,
            antigravity: None,
            browser: None,
            isolated_browser: None,
            interaction: None,
            platform: None,
            configuration: None,
            roots: None,
            global_configuration: None,
            attachments: None,
            platform_default_location: None,
            telemetry: ycoding_core::telemetry::Service::new(client.clone(), retention.clone()),
            keep_awake: ycoding_core::platform::keep_awake::Service::new(),
            switches: Default::default(),
            launch_mode: crate::launch::Mode::Default,
            repair: false,
            provider_usage: None,
            refresh_quota_schedule: None,
            retention,
            remote: None,
            dots: None,
            local_mcp: Arc::default(),
            locations,
            events,
            autonomy,
            orchestration,
            reviews,
            incidents,
            sessions,
            execution,
            credentials,
            maintenance: None,
            state,
            goal_workers: Default::default(),
            voice_media: Default::default(),
            shutdown: Arc::new(crate::production::Shutdown::default()),
            lifetime: None,
        }
    }
}

pub type CatalogTask = Arc<dyn Fn() -> crate::dispatch::Boxed<Result<(), String>> + Send + Sync>;

#[derive(Clone)]
pub struct CatalogServices {
    pub session: Option<SessionServices>,
    pub models: Arc<ycoding_core::resources::model::Resolver>,
    pub agents:
        ycoding_core::resources::domain_state::DomainState<ycoding_core::resources::agent::Service>,
    pub commands: ycoding_core::resources::domain_state::DomainState<
        ycoding_core::resources::command::Service,
    >,
    pub references: ycoding_core::resources::domain_state::DomainState<
        ycoding_core::resources::reference::Service,
    >,
    pub skills: Arc<maitake_sync::Mutex<ycoding_core::resources::skill::Service>>,
    pub roots: ycoding_core::resources::config::Roots,
    pub diagnostics: Vec<ycoding_core::ycoding_schema::config::Diagnostic>,
    pub plugins: Vec<ycoding_core::ycoding_schema::plugin::Info>,
    pub activation: Option<Arc<ycoding_core::extension::Activation>>,
    pub ready: CatalogTask,
    pub refresh: CatalogTask,
    pub generate: Arc<ycoding_core::resources::generate::Service>,
}

impl CatalogServices {
    pub async fn plugin_list(&self) -> Vec<ycoding_core::ycoding_schema::plugin::Info> {
        match &self.activation {
            Some(activation) => activation.plugin_list().await,
            None => self.plugins.clone(),
        }
    }
}

#[derive(Clone)]
pub struct SessionServices {
    pub runner: ycoding_core::session::runner::Local,
    pub generate: Arc<ycoding_core::session::generate::Service>,
    pub destination: Option<DestinationServices>,
}

#[derive(Clone)]
pub struct DestinationServices {
    pub resolve: Arc<
        dyn Fn(location::Ref) -> crate::dispatch::Boxed<Result<location::Info, String>>
            + Send
            + Sync,
    >,
    pub invalidate:
        Arc<dyn Fn(location::Ref) -> crate::dispatch::Boxed<Result<(), String>> + Send + Sync>,
}

impl Core {
    pub async fn session_services(
        &self,
        location: &crate::LocationServices,
    ) -> Result<(CatalogServices, SessionServices), crate::dispatch::Failure> {
        let resolver = self.catalogs.as_ref().ok_or_else(|| {
            crate::dispatch::Failure::Unavailable(
                "Location catalog services are not composed".into(),
            )
        })?;
        let catalogs = off_core(resolver, &location.info)
            .await
            .map_err(crate::dispatch::Failure::Unavailable)?;
        let services = catalogs.session.clone().ok_or_else(|| {
            crate::dispatch::Failure::Unavailable(
                "Location Session ingress services are not composed".into(),
            )
        })?;
        let reference = location::Ref {
            directory: location.info.directory.clone(),
            workspace_id: location.info.workspace_id.clone(),
        };
        if services.runner.location() != &reference
            || services.generate.location != reference
            || !Arc::ptr_eq(services.runner.models(), &catalogs.models)
        {
            return Err(crate::dispatch::Failure::Unavailable(
                "Location Session owners disagree".into(),
            ));
        }
        Ok((catalogs, services))
    }
}

pub type CatalogProvider =
    Arc<dyn Fn(&location::Info) -> Result<CatalogServices, String> + Send + Sync>;

pub(crate) fn ephemeral(event: &policy::Event) -> Result<Ephemeral, String> {
    let data = ycoding_core::event_feed::Data::decode(event.type_, &event.data)?;
    let session = data.session()?;
    Ok(Ephemeral {
        id: ids::event_id()
            .map_err(|error| error.to_string())?
            .as_lossless()
            .clone(),
        created: ids::now_millis(),
        session,
        metadata: None,
        location: None,
        data,
    })
}

pub(crate) struct LocalExecution(pub(crate) &'static Execution);

impl orchestration::Execution for LocalExecution {
    fn wake(&self, id: &session::Id) -> Outcome {
        self.0.wake(id)
    }

    fn resume(&self, id: &session::Id) -> RunFuture {
        let execution = self.0;
        let id = id.clone();
        Box::pin(async move { execution.request_resume(&id).await })
    }

    fn interrupt(&self, id: &session::Id) -> RunFuture {
        let execution = self.0;
        let id = id.clone();
        Box::pin(async move { execution.interrupt(&id).await })
    }
}

#[derive(Clone)]
pub struct Services {
    pub identity: Identity,
    pub auth: LocalAuth,
    pub cors: Vec<String>,
    pub budgets: Budgets,
    pub core: Option<Core>,
}

pub struct Environment {
    pub services: Services,
    pub urls: Vec<String>,
    pub subscriptions: Subscriptions,
    pub uploads: crate::session_attachment_upload::Staging,
}

#[derive(Debug, Default)]
pub struct Subscriptions {
    inner: Mutex<HashMap<String, Subscription>>,
}

#[derive(Debug)]
struct Subscription {
    owner: String,
    ended: bool,
}

impl Subscriptions {
    pub fn arm(&self, owner: &str, id: String) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id,
                Subscription {
                    owner: owner.into(),
                    ended: false,
                },
            );
    }

    pub fn end(&self, owner: &str, id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(id)
            .filter(|sub| sub.owner == owner && !sub.ended)
            .map(|sub| sub.ended = true)
            .is_some()
    }

    pub fn ended(&self, owner: &str, id: &str) -> Option<bool> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .filter(|sub| sub.owner == owner)
            .map(|sub| sub.ended)
    }

    pub fn remove(&self, owner: &str, id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.get(id).is_some_and(|sub| sub.owner == owner) {
            inner.remove(id);
        }
    }

    pub fn release(&self, owner: &str) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, sub| sub.owner != owner);
    }
}
