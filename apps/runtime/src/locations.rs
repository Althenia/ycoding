use crate::{convert, dispatch::Failure};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, RwLock, Weak},
    time::{Duration, Instant},
};
use ycoding_core::event_feed::Feed;
use ycoding_core::platform::{git, project_identity};
use ycoding_core::process::guardrails::{Guardrails, Settings};
use ycoding_core::resources::{agent, memory};
use ycoding_core::session::{
    autonomy,
    cleanups::{DirectoryLease, DirectoryLeases},
    helper_generation::{Dependencies, Generate},
    index::Live,
    orchestration::retirement::ResourceOwners,
    prediction, prompt_generator,
    snapshot::GitSnapshots,
    store::Service as SessionStore,
};
use ycoding_core::skip;
use ycoding_core::tools::policy::{
    Authority, Publisher,
    forms::Forms,
    permissions::{Permissions, SavedPermissions},
    questions::Questions,
};
use ycoding_core::ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, domain, form, guardrail, location,
    project_id::ProjectId, schema::AbsolutePath, session, workspace_id::WorkspaceId,
};
use ycoding_core::ycoding_store::{
    Client, Error, KeyPart, Snapshot, TableSpec,
    project::{DirectoryTable, ProjectTable},
    resources,
    session::{Document, SessionTable},
    tuple_key,
};

#[derive(Clone)]
pub struct SnapshotSettings {
    pub git: Arc<git::Service>,
    pub data: PathBuf,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct HelperEnvironment {
    pub generate: Arc<dyn Generate>,
    pub memory: Arc<memory::Service>,
}

pub type HelperProvider = Arc<dyn Fn(&location::Info) -> Option<HelperEnvironment> + Send + Sync>;

#[derive(Clone)]
pub struct Configuration {
    pub agents: Arc<agent::Service>,
    pub publisher: Publisher,
    pub guardrails: Settings,
    pub snapshots: SnapshotSettings,
    pub helpers: Option<HelperProvider>,
}

type Key = (LosslessString, Option<LosslessString>);
type Reviews = Arc<Mutex<BTreeMap<session::Id, BTreeSet<guardrail::RequestId>>>>;
const PENDING_FORMS: &str = "session/forms/clean-restart";
const FORMS_STAGE: &str = "pending forms";

#[derive(Default)]
pub(crate) struct Lifecycle(RwLock<()>);

struct LifecycleUse {
    id: u64,
    thread: String,
    access: &'static str,
    held: bool,
    since: Instant,
}

static LIFECYCLE_USES: Mutex<Vec<LifecycleUse>> = Mutex::new(Vec::new());

struct LifecycleEntry(u64);

impl LifecycleEntry {
    fn waiting(access: &'static str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        LIFECYCLE_USES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(LifecycleUse {
                id,
                thread: std::thread::current()
                    .name()
                    .unwrap_or("unnamed")
                    .to_owned(),
                access,
                held: false,
                since: Instant::now(),
            });
        Self(id)
    }

    fn held(&self) {
        if let Some(entry) = LIFECYCLE_USES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter_mut()
            .find(|entry| entry.id == self.0)
        {
            entry.held = true;
            entry.since = Instant::now();
        }
    }
}

impl Drop for LifecycleEntry {
    fn drop(&mut self) {
        LIFECYCLE_USES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|entry| entry.id != self.0);
    }
}

pub(crate) struct LifecycleGuard<G> {
    _guard: G,
    _entry: LifecycleEntry,
}

impl Lifecycle {
    pub(crate) fn read(&self) -> LifecycleGuard<std::sync::RwLockReadGuard<'_, ()>> {
        let entry = LifecycleEntry::waiting("read");
        let guard = self.0.read().unwrap_or_else(PoisonError::into_inner);
        entry.held();
        LifecycleGuard {
            _guard: guard,
            _entry: entry,
        }
    }

    pub(crate) fn write(&self) -> LifecycleGuard<std::sync::RwLockWriteGuard<'_, ()>> {
        let entry = LifecycleEntry::waiting("write");
        let guard = self.0.write().unwrap_or_else(PoisonError::into_inner);
        entry.held();
        LifecycleGuard {
            _guard: guard,
            _entry: entry,
        }
    }
}

pub(crate) fn lifecycle_uses() -> String {
    const SHOWN: usize = 12;
    let uses = match LIFECYCLE_USES.try_lock() {
        Ok(uses) => uses,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return "unknown".into(),
    };
    if uses.is_empty() {
        return "free".into();
    }
    let mut ordered = uses.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|entry| (!entry.held, entry.since));
    let mut text = ordered
        .iter()
        .take(SHOWN)
        .map(|entry| {
            format!(
                "{} {} {} {}ms",
                entry.thread,
                if entry.held { "holds" } else { "waits" },
                entry.access,
                entry.since.elapsed().as_millis()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    if ordered.len() > SHOWN {
        text.push_str(&format!(", and {} more", ordered.len() - SHOWN));
    }
    text
}

struct Inner {
    client: Client,
    terminal_owners: ResourceOwners,
    invalid_forms: RwLock<BTreeSet<session::Id>>,
    sessions: SessionStore,
    configuration: Configuration,
    factory: Option<Arc<crate::production::Factory>>,
    feed: Feed,
    autonomy: autonomy::Service,
    review: ycoding_core::session::review::Service,
    services: Mutex<BTreeMap<Key, Cached>>,
    directory_leases: DirectoryLeases,
    restored_forms: Mutex<BTreeMap<Key, Forms>>,
    standalone: Mutex<BTreeMap<session::Id, Weak<LocationServices>>>,
    initializers: Mutex<BTreeMap<Key, Weak<Mutex<()>>>>,
    async_initializers: Mutex<BTreeMap<Key, Weak<maitake_sync::Mutex<()>>>>,
    lifecycle: Lifecycle,
    retired: Mutex<Vec<Arc<ServiceSet>>>,
    loads: std::sync::atomic::AtomicU64,
    rebuild_requests: std::sync::atomic::AtomicU64,
    rebuilt: Mutex<BTreeMap<Key, u64>>,
    closed: std::sync::atomic::AtomicBool,
    usage: Mutex<BTreeMap<Key, UsageAcquisition>>,
}

struct UsageAcquisition {
    at: Instant,
    started: bool,
    failure: Option<Failure>,
    refresh: bool,
}

struct Cached {
    services: Arc<ServiceSet>,
    released: Arc<Mutex<Instant>>,
}

#[derive(Clone, Debug)]
pub(crate) struct ReloadCause {
    pub(crate) name: &'static str,
    pub(crate) file: Option<PathBuf>,
}

impl ReloadCause {
    pub(crate) fn new(name: &'static str) -> Self {
        Self { name, file: None }
    }
}

#[derive(Clone)]
pub struct Locations(Arc<Inner>);

#[derive(Clone)]
pub(crate) struct WeakLocations(std::sync::Weak<Inner>);

impl WeakLocations {
    pub(crate) fn upgrade(&self) -> Option<Locations> {
        self.0.upgrade().map(Locations)
    }
}

pub struct LocationServices {
    inner: Arc<ServiceSet>,
    released: Arc<Mutex<Instant>>,
}

impl std::ops::Deref for LocationServices {
    type Target = ServiceSet;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl Drop for LocationServices {
    fn drop(&mut self) {
        *self.released.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let services = std::mem::take(
            self.services
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let retired = std::mem::take(
            self.retired
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let standalone = std::mem::take(
            self.standalone
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let restored = std::mem::take(
            self.restored_forms
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if services.is_empty() && retired.is_empty() && standalone.is_empty() && restored.is_empty()
        {
            return;
        }
        let factory = self.factory.take();
        let _ = std::thread::spawn(move || {
            let mut removed = services
                .into_values()
                .map(|cached| cached.services)
                .collect::<Vec<_>>();
            removed.extend(retired);
            if let Some(factory) = factory {
                for set in &removed {
                    if Arc::strong_count(set) == 1 {
                        if let Some(prediction) = &set.prediction {
                            prediction.shutdown();
                        }
                        set.pending().shutdown();
                        let _ = factory.close(set);
                    }
                }
            }
            drop(removed);
            drop(standalone);
            drop(restored);
        })
        .join();
    }
}

pub struct ServiceSet {
    pub info: location::Info,
    pub(crate) terminal_owners: ResourceOwners,
    pub permissions: Permissions,
    pub saved: SavedPermissions,
    pub questions: Questions,
    pub forms: Forms,
    pub guardrails: Guardrails,
    pub prediction: Option<prediction::Service>,
    pub prompts: Option<prompt_generator::Service>,
    pub agents: ycoding_core::resources::domain_state::DomainState<agent::Service>,
    pub production: Option<crate::production::Composed>,
    pub(crate) standalone: Option<crate::production::standalone::Composed>,
    snapshots: SnapshotSettings,
    reviews: Reviews,
    loaded: u64,
    directory_lease: Arc<DirectoryLease>,
    _lifecycle: ycoding_core::exec::lifecycle::ResourceGuard,
}

impl Drop for ServiceSet {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let prediction = self.prediction.take();
        let standalone = self.standalone.take();
        let production = self.production.take();
        if prediction.is_none() && standalone.is_none() && production.is_none() {
            return;
        }
        let _ = std::thread::spawn(move || {
            drop(prediction);
            drop(standalone);
            drop(production);
        })
        .join();
    }
}

#[derive(Clone)]
pub(crate) struct Pending {
    permissions: Permissions,
    questions: Questions,
    forms: Forms,
    guardrails: Guardrails,
    reviews: Reviews,
}

impl Pending {
    pub(crate) fn in_use(&self) -> bool {
        let sessions = self
            .reviews
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        !self.permissions.list().is_empty()
            || self.questions.has_pending()
            || self.forms.has_pending()
            || sessions.iter().any(|session| {
                self.guardrails
                    .for_session(session)
                    .is_ok_and(|requests| !requests.is_empty())
            })
    }
    pub(crate) fn cancel(&self, session: &session::Id) {
        for request in self.permissions.for_session(session) {
            self.permissions.cancel(&request.id);
        }
        self.questions.cancel_session(session);
        self.guardrails.cancel_session(session);
        if !self.forms.cancel_session(session).is_empty() {
            tracing::error!("pending Form cancellation failed");
        }
        let requests = self
            .reviews
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
        if let Some(requests) = requests {
            for id in requests {
                self.guardrails.cancel(&id);
            }
        }
    }

    pub(crate) fn shutdown(&self) {
        self.permissions.shutdown();
        self.questions.shutdown();
        if !self.forms.shutdown().is_empty() {
            tracing::error!("pending Forms shutdown failed");
        }
        self.guardrails.shutdown();
        self.reviews
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

impl ServiceSet {
    fn retire(&self) {
        if let Some(composed) = &self.production {
            composed.stop_watch();
        }
        if let Some(prediction) = &self.prediction {
            prediction.shutdown();
        }
    }

    pub(crate) fn pending(&self) -> Pending {
        Pending {
            permissions: self.permissions.clone(),
            questions: self.questions.clone(),
            forms: self.forms.clone(),
            guardrails: self.guardrails.clone(),
            reviews: self.reviews.clone(),
        }
    }
}

impl LocationServices {
    pub fn snapshots(&self, session: &session::Info) -> GitSnapshots {
        GitSnapshots::new(
            self.snapshots.git.clone(),
            self.snapshots.data.clone(),
            convert::readable(session.project_id.as_lossless()),
            PathBuf::from(convert::readable(self.info.project.directory.as_lossless())),
            PathBuf::from(convert::readable(self.info.directory.as_lossless())),
            self.snapshots.enabled,
        )
    }
}

struct Project {
    id: ProjectId,
    directory: LosslessString,
}

pub(crate) fn directory_removed(info: &location::Info) -> bool {
    std::fs::metadata(convert::readable(info.directory.as_lossless()))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

#[derive(Clone, Copy)]
enum Target {
    Acquired,
    Generation(u64),
    Cached,
}

impl Target {
    fn missing(self) -> Result<bool, Failure> {
        match self {
            Self::Acquired => Err(Failure::Unavailable("Location is not acquired".into())),
            Self::Generation(_) | Self::Cached => Ok(false),
        }
    }
}

struct BuildOptions<'a> {
    directory_lease: Arc<DirectoryLease>,
    boot: bool,
    previous: Option<&'a crate::production::Composed>,
    force: bool,
    standalone: Option<crate::production::standalone::Prepared>,
}

impl Locations {
    pub fn memory_counts(&self) -> (usize, usize, usize) {
        let services = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (bound, full) = (
            services.len(),
            services
                .values()
                .filter(|entry| entry.services.production.is_some())
                .count(),
        );
        drop(services);
        let standalone = self
            .0
            .standalone
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|entry| entry.strong_count() > 0)
            .count();
        (bound, standalone, full)
    }

    pub(crate) fn directory_leases(&self) -> &DirectoryLeases {
        &self.0.directory_leases
    }

    fn protect_directory(
        &self,
        directory: &LosslessString,
    ) -> Result<Arc<DirectoryLease>, Failure> {
        let path = Path::new(directory.as_str().ok_or_else(unrepresentable)?);
        self.directory_leases()
            .load(path)
            .map(Arc::new)
            .map_err(|_| Failure::Unavailable("Location directory is unavailable".into()))
    }

    pub(crate) fn retire_directory(&self, directory: &LosslessString) -> Result<(), Failure> {
        let directory = canonical(directory)?;
        let _lifecycle = self.0.lifecycle.write();
        let removed = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extract_if(.., |(path, _), _| path == &directory)
            .map(|(_, cached)| cached.services)
            .collect::<Vec<_>>();
        for services in &removed {
            services.retire();
        }
        let mut retired = self
            .0
            .retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        retired.extend(removed);
        drop(retired);
        let mut standalone = self
            .0
            .standalone
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let removed = standalone
            .extract_if(.., |_, entry| {
                entry
                    .upgrade()
                    .is_some_and(|services| services.info.directory.as_lossless() == &directory)
            })
            .filter_map(|(_, entry)| entry.upgrade())
            .map(|services| services.inner.clone())
            .collect::<Vec<_>>();
        drop(standalone);
        self.0
            .retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(removed);
        Ok(())
    }

    pub(crate) fn identity(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<location::Project, Failure> {
        workspace
            .map(|id| WorkspaceId::new(id.clone()))
            .transpose()
            .map_err(|_| unrepresentable())?;
        let project = self.project_identity(&canonical(directory)?, workspace)?;
        Ok(location::Project {
            id: project.id,
            directory: AbsolutePath::new(project.directory).map_err(|_| unrepresentable())?,
        })
    }

    pub(crate) fn info(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<location::Info, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(directory)?;
        Ok(location::Info {
            project: self.identity(&directory, workspace)?,
            directory: AbsolutePath::new(directory).map_err(|_| unrepresentable())?,
            workspace_id: workspace
                .cloned()
                .map(WorkspaceId::new)
                .transpose()
                .map_err(|_| unrepresentable())?,
        })
    }

    pub(crate) async fn info_async(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<location::Info, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(directory)?;
        workspace
            .map(|id| WorkspaceId::new(id.clone()))
            .transpose()
            .map_err(|_| unrepresentable())?;
        let key = (directory.clone(), workspace.cloned());
        if let Some(cached) = self.cached_lease(&key) {
            return Ok(cached.info.clone());
        }
        let locations = self.clone();
        let workspace = workspace.cloned();
        ycoding_core::exec::spawn_blocking(move || locations.info(&directory, workspace.as_ref()))
            .await
            .map_err(|_| Failure::Unavailable("Location identity worker failed".into()))?
    }

    fn project_identity(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<Project, Failure> {
        let resolved = self.resolve(directory)?;
        let snapshot = self.0.client.snapshot().map_err(unavailable)?;
        let id = recorded_project(&snapshot, directory, workspace)
            .map_err(unavailable)?
            .unwrap_or_else(|| LosslessString::from(resolved.id.as_str()));
        self.project_at(
            &snapshot,
            resolved,
            ProjectId::new(id).map_err(|_| unrepresentable())?,
        )
    }

    fn session_project(
        &self,
        directory: &LosslessString,
        id: ProjectId,
    ) -> Result<Project, Failure> {
        let resolved = self.resolve(directory)?;
        let snapshot = self.0.client.snapshot().map_err(unavailable)?;
        self.project_at(&snapshot, resolved, id)
    }

    fn project_at(
        &self,
        snapshot: &Snapshot,
        resolved: project_identity::Resolved,
        id: ProjectId,
    ) -> Result<Project, Failure> {
        let recorded = (id.as_lossless().as_str() != Some(resolved.id.as_str()))
            .then(|| project_worktree(snapshot, id.as_lossless()))
            .transpose()?
            .filter(|recorded| self.keeps_recorded(&resolved, &id, recorded));
        let directory = match recorded {
            Some(recorded) => recorded,
            None => resolved
                .directory
                .to_str()
                .map(LosslessString::from)
                .ok_or_else(unrepresentable)?,
        };
        Ok(Project { id, directory })
    }

    fn keeps_recorded(
        &self,
        resolved: &project_identity::Resolved,
        id: &ProjectId,
        recorded: &LosslessString,
    ) -> bool {
        let Some(vcs) = resolved.vcs.as_ref() else {
            return true;
        };
        if id.as_lossless().as_str() == Some(project_identity::GLOBAL) {
            return false;
        }
        let Some(recorded) = recorded
            .as_str()
            .and_then(|recorded| std::fs::canonicalize(recorded).ok())
        else {
            return false;
        };
        let contains = std::fs::canonicalize(&resolved.directory)
            .is_ok_and(|checkout| checkout.starts_with(&recorded));
        let repository = self
            .0
            .configuration
            .snapshots
            .git
            .discover(&recorded)
            .ok()
            .flatten()
            .and_then(|found| std::fs::canonicalize(found.common_directory).ok());
        contains && repository != std::fs::canonicalize(&vcs.store).ok()
    }

    pub fn new(
        client: Client,
        sessions: SessionStore,
        configuration: Configuration,
        feed: Feed,
        autonomy: autonomy::Service,
        review: ycoding_core::session::review::Service,
    ) -> Self {
        Self(Arc::new(Inner {
            client,
            terminal_owners: ResourceOwners::default(),
            invalid_forms: RwLock::default(),
            sessions,
            configuration,
            factory: None,
            feed,
            autonomy,
            review,
            services: Mutex::new(BTreeMap::new()),
            directory_leases: DirectoryLeases::default(),
            restored_forms: Mutex::new(BTreeMap::new()),
            standalone: Mutex::new(BTreeMap::new()),
            initializers: Mutex::new(BTreeMap::new()),
            async_initializers: Mutex::new(BTreeMap::new()),
            lifecycle: Lifecycle::default(),
            retired: Mutex::new(Vec::new()),
            loads: std::sync::atomic::AtomicU64::new(0),
            rebuild_requests: std::sync::atomic::AtomicU64::new(0),
            rebuilt: Mutex::default(),
            closed: std::sync::atomic::AtomicBool::new(false),
            usage: Mutex::default(),
        }))
    }

    pub(crate) fn with_factory(mut self, factory: Arc<crate::production::Factory>) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("new Location map is unshared")
            .factory = Some(factory);
        self
    }

    pub fn pricing(
        &self,
        reference: &ycoding_core::session::usage_read::PricingRef,
    ) -> Result<Option<ycoding_core::session::usage_read::Pricing>, Error> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Closed);
        }
        let key = (
            canonical(&reference.directory)
                .map_err(|_| Error::Rejected("Invalid pricing Location"))?,
            reference.workspace_id.clone(),
        );
        let catalog = self.cached_lease(&key).and_then(|services| {
            services
                .production
                .as_ref()
                .map(|composed| composed.models.catalog())
        });
        self.0
            .factory
            .as_ref()
            .ok_or(Error::Incompatible("Location pricing unavailable"))?
            .pricing(reference, catalog)
    }

    pub(crate) fn evict_idle(&self, now: Instant) -> Result<usize, Failure> {
        let policy = ycoding_core::exec::governor::Governor::global()
            .current()
            .retirement;
        self.evict_idle_with_policy(now, policy)
    }

    pub(crate) fn evict_idle_with_policy(
        &self,
        now: Instant,
        policy: ycoding_core::exec::governor::RetirementPolicy,
    ) -> Result<usize, Failure> {
        let mut cache = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before = cache.len();
        let evicted = cache
            .keys()
            .filter(|key| {
                let cached = &cache[*key];
                let ttl = if cached.services.production.is_some() {
                    policy.heavy_location
                } else {
                    policy.light_metadata
                };
                !(Arc::strong_count(&cached.services) > 1
                    || cached.services.pending().in_use()
                    || cached
                        .services
                        .production
                        .as_ref()
                        .is_some_and(|composed| composed.in_use())
                    || now.saturating_duration_since(
                        *cached
                            .released
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner),
                    ) < ttl)
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut removed = evicted
            .iter()
            .filter_map(|key| cache.remove(key))
            .map(|cached| cached.services)
            .collect::<Vec<_>>();
        let count = before - cache.len();
        let mut retired = self
            .0
            .retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let superseded = retired
            .iter()
            .enumerate()
            .map(|(index, services)| {
                services.production.as_ref().is_some_and(|composed| {
                    cache
                        .values()
                        .map(|cached| &cached.services)
                        .chain(&retired[index + 1..])
                        .filter_map(|newer| newer.production.as_ref())
                        .any(|newer| Arc::ptr_eq(&newer.platform.shell, &composed.platform.shell))
                })
            })
            .collect::<Vec<_>>();
        let mut superseded = superseded.into_iter();
        removed.extend(retired.extract_if(.., |services| {
            let superseded = superseded.next() == Some(true);
            Arc::strong_count(services) == 1
                && !services.pending().in_use()
                && !services.production.as_ref().is_some_and(|composed| {
                    if superseded {
                        composed.held()
                    } else {
                        composed.in_use()
                    }
                })
        }));
        drop(retired);
        drop(cache);
        self.close_sets(removed)?;
        Ok(count)
    }

    pub(crate) fn downgrade(&self) -> WeakLocations {
        WeakLocations(Arc::downgrade(&self.0))
    }

    #[cfg(test)]
    pub(crate) fn rebuild_gate(&self, info: &location::Info) -> Arc<Mutex<()>> {
        let directory = canonical(info.directory.as_lossless()).unwrap();
        self.initializer(&(
            directory,
            info.workspace_id
                .as_ref()
                .map(|id| id.as_lossless().clone()),
        ))
    }

    #[cfg(test)]
    pub(crate) fn rebuild_requests(&self) -> u64 {
        self.0
            .rebuild_requests
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn reload(&self, info: &location::Info) -> Result<(), Failure> {
        self.reload_for(info, ReloadCause::new("requested"))
    }

    pub(crate) fn reload_for(
        &self,
        info: &location::Info,
        cause: ReloadCause,
    ) -> Result<(), Failure> {
        self.replace(info, Target::Acquired, true, cause).map(drop)
    }

    #[cfg(test)]
    pub(crate) fn reload_generation(
        &self,
        info: &location::Info,
        generation: u64,
    ) -> Result<bool, Failure> {
        self.reload_changed_generation(info, generation, ReloadCause::new("requested"))
    }

    // Replaces the generation only while `generation` is still current, so a retired
    // generation's watcher cannot rebuild a Location it no longer owns.
    pub(crate) fn reload_changed_generation(
        &self,
        info: &location::Info,
        generation: u64,
        cause: ReloadCause,
    ) -> Result<bool, Failure> {
        self.replace(info, Target::Generation(generation), false, cause)
    }

    fn replace(
        &self,
        info: &location::Info,
        target: Target,
        force: bool,
        cause: ReloadCause,
    ) -> Result<bool, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        if !matches!(target, Target::Acquired) && directory_removed(info) {
            return Ok(false);
        }
        let requested = self
            .0
            .rebuild_requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _lifecycle = self.0.lifecycle.read();
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(info.directory.as_lossless())?;
        let key = (
            directory.clone(),
            info.workspace_id
                .as_ref()
                .map(|id| id.as_lossless().clone()),
        );
        let initializer = self.initializer(&key);
        let initializing = initializer.lock().unwrap_or_else(PoisonError::into_inner);
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        if !force
            && self
                .0
                .rebuilt
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&key)
                .is_some_and(|started| *started > requested)
        {
            return Ok(false);
        }
        let started = self
            .0
            .rebuild_requests
            .load(std::sync::atomic::Ordering::SeqCst);
        let current = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .map(|cached| cached.services.clone());
        let Some(current) = current else {
            return target.missing();
        };
        if let Target::Generation(generation) = target
            && current
                .production
                .as_ref()
                .map(|composed| composed.generation)
                != Some(generation)
        {
            return Ok(false);
        }
        let mut replacement = self.build(
            &directory,
            key.1.as_ref(),
            Project {
                id: current.info.project.id.clone(),
                directory: current.info.project.directory.as_lossless().clone(),
            },
            BuildOptions {
                directory_lease: current.directory_lease.clone(),
                boot: false,
                previous: current.production.as_ref(),
                force,
                standalone: None,
            },
        )?;
        replacement.loaded = current.loaded;
        let built = Arc::new(replacement);
        let mut cache = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(current) = cache.get_mut(&key) else {
            drop(cache);
            drop(initializing);
            self.close_sets(vec![built])?;
            return target.missing();
        };
        let old = std::mem::replace(&mut current.services, built);
        self.0
            .rebuilt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), started);
        old.retire();
        self.0
            .retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(old);
        drop(cache);
        drop(initializing);
        let file = cause
            .file
            .as_deref()
            .map(|file| file.display().to_string())
            .unwrap_or_else(|| "none".into());
        tracing::info!(cause = cause.name, file = %file, "location reloaded");
        let reference = location::Ref {
            directory: info.directory.clone(),
            workspace_id: info.workspace_id.clone(),
        };
        if let Some(factory) = &self.0.factory {
            factory.usage_changed(Some(&reference));
        }
        for data in [
            ycoding_core::event_feed::Data::CatalogUpdated(Box::new(
                ycoding_core::ycoding_schema::catalog::Empty,
            )),
            ycoding_core::event_feed::Data::AgentUpdated(Box::new(
                ycoding_core::ycoding_schema::agent::Empty,
            )),
            ycoding_core::event_feed::Data::CommandUpdated(Box::new(
                ycoding_core::ycoding_schema::command::Empty,
            )),
            ycoding_core::event_feed::Data::ReferenceUpdated(Box::new(
                ycoding_core::ycoding_schema::models_dev::Empty,
            )),
            ycoding_core::event_feed::Data::SkillUpdated(Box::new(
                ycoding_core::ycoding_schema::models_dev::Empty,
            )),
            ycoding_core::event_feed::Data::PluginUpdated(Box::new(
                ycoding_core::ycoding_schema::models_dev::Empty,
            )),
        ] {
            self.0
                .feed
                .emit(data, Some(reference.clone()))
                .map_err(|_| Failure::Unavailable("catalog update publication failed".into()))?;
        }
        self.0
            .feed
            .emit(
                ycoding_core::event_feed::Data::ConfigUpdated(Box::new(
                    ycoding_core::ycoding_schema::config::Empty,
                )),
                Some(location::Ref {
                    directory: info.directory.clone(),
                    workspace_id: info.workspace_id.clone(),
                }),
            )
            .map_err(|_| Failure::Unavailable("configuration update publication failed".into()))?;
        Ok(true)
    }

    pub(crate) async fn checkpoint_forms(&self) -> Result<(), Failure> {
        let mut pending = self
            .all_form_sets()
            .iter()
            .flat_map(|forms| forms.list_ordered(None))
            .filter(|(_, form)| session::Id::new(form.session_id.clone()).is_ok())
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return Ok(());
        }
        pending.sort_by_key(|(order, _)| *order);
        let mut seen = BTreeSet::new();
        let mut rows = pending
            .into_iter()
            .filter(|(_, form)| seen.insert((form.session_id.clone(), form.id.clone())))
            .map(|(_, form)| form.encode())
            .collect::<Vec<_>>();
        let snapshot = self.0.client.snapshot().map_err(unavailable)?;
        let stored = match resources::get_kv(&snapshot, &PENDING_FORMS.into()) {
            Ok(stored) => stored,
            Err(error) if error.stops_start() => return Err(unavailable(error)),
            Err(_) => {
                skip::report(FORMS_STAGE, PENDING_FORMS, skip::UNREADABLE);
                return Ok(());
            }
        };
        match stored.as_ref().map(Document::value) {
            None => {}
            Some(JsonValue::Array(stored)) => {
                let invalid = self
                    .0
                    .invalid_forms
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                rows.extend(
                    stored
                        .iter()
                        .filter(|row| form_owner(row).is_none_or(|id| invalid.contains(&id)))
                        .cloned(),
                );
            }
            Some(_) => {
                skip::report(FORMS_STAGE, PENDING_FORMS, skip::UNREADABLE);
                return Ok(());
            }
        }
        let now = crate::ids::now_millis();
        let submitted =
            Document::<domain::Json>::new(JsonValue::Array(rows)).and_then(|document| {
                self.0
                    .client
                    .submit(move |tx| resources::set_kv(tx, &PENDING_FORMS.into(), &document, now))
            });
        let saved = match submitted {
            Ok(receipt) => receipt.await,
            Err(error) => Err(error),
        };
        match saved {
            Ok(()) => Ok(()),
            Err(error) if error.stops_start() => Err(unavailable(error)),
            Err(_) => {
                for owner in seen
                    .into_iter()
                    .map(|(owner, _)| owner)
                    .collect::<BTreeSet<_>>()
                {
                    skip::report(
                        FORMS_STAGE,
                        &owner.to_utf8().unwrap_or_default(),
                        skip::UNSAVED,
                    );
                }
                Ok(())
            }
        }
    }

    pub(crate) fn owns_resources(&self, id: &session::Id) -> bool {
        let Ok(invalid) = self.0.invalid_forms.try_read() else {
            return true;
        };
        self.0.closed.load(std::sync::atomic::Ordering::Acquire)
            || invalid.contains(id)
            || self.0.terminal_owners.held(id.as_lossless())
    }

    pub(crate) fn check_form_checkpoint(&self, id: &session::Id) -> Result<(), Failure> {
        if self
            .0
            .invalid_forms
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
        {
            return Err(Failure::Unavailable(
                "Pending Form checkpoint is invalid".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn restore_forms(&self) -> Result<(), Failure> {
        let snapshot = self.0.client.snapshot().map_err(unavailable)?;
        let document = match resources::get_kv(&snapshot, &PENDING_FORMS.into()) {
            Ok(document) => document,
            Err(error) if error.stops_start() => return Err(unavailable(error)),
            Err(_) => {
                skip::report(FORMS_STAGE, PENDING_FORMS, skip::UNREADABLE);
                return Ok(());
            }
        };
        let Some(document) = document else {
            return Ok(());
        };
        drop(snapshot);
        let JsonValue::Array(rows) = document.value() else {
            skip::report(FORMS_STAGE, PENDING_FORMS, skip::UNREADABLE);
            return Ok(());
        };
        let mut retained = Vec::new();
        let mut invalid = BTreeSet::new();
        let mut entries = Vec::with_capacity(rows.len());
        let mut forms = BTreeSet::new();
        for row in rows {
            let Some(id) = form_owner(row) else {
                skip::report(FORMS_STAGE, PENDING_FORMS, skip::UNREADABLE);
                retained.push(row.clone());
                continue;
            };
            let form = form::Info::decode(row).ok().filter(|f| {
                ycoding_core::tools::policy::forms::validate_fields(&f.fields.0).is_ok()
            });
            if form
                .as_ref()
                .is_none_or(|form| !forms.insert((id.clone(), form.id.clone())))
            {
                invalid.insert(id.clone());
            }
            entries.push((id, row, form));
        }
        for (id, row, form) in entries {
            let owner = id.as_lossless().as_str().unwrap_or("unknown");
            if invalid.contains(&id) {
                skip::report(FORMS_STAGE, owner, skip::UNUSABLE);
                retained.push(row.clone());
                continue;
            }
            let session = match self.0.sessions.get_async(&id).await {
                Ok(session) => session,
                Err(error) if error.stops_start() => return Err(unavailable(error)),
                Err(_) => {
                    skip::report(FORMS_STAGE, owner, skip::UNREADABLE);
                    retained.push(row.clone());
                    invalid.insert(id.clone());
                    continue;
                }
            };
            let (Some(session), Some(form)) = (session, form) else {
                continue;
            };
            if session.time.archived.is_none()
                && session.scope == ycoding_core::ycoding_schema::session_scope::Scope::Bound
                && self.restore_form_for_session(&session, form).is_err()
            {
                if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(Failure::Unavailable("Location map is closed".into()));
                }
                skip::report(FORMS_STAGE, owner, skip::UNUSABLE);
                retained.push(row.clone());
                invalid.insert(id.clone());
            }
        }
        let now = crate::ids::now_millis();
        if retained.len() != rows.len() || retained.is_empty() {
            self.0
                .client
                .submit(move |tx| {
                    if retained.is_empty() {
                        resources::remove_kv(tx, &PENDING_FORMS.into())?;
                    } else {
                        resources::set_kv(
                            tx,
                            &PENDING_FORMS.into(),
                            &Document::new(JsonValue::Array(retained))?,
                            now,
                        )?;
                    }
                    Ok(())
                })
                .map_err(unavailable)?
                .await
                .map_err(unavailable)?;
        }
        *self
            .0
            .invalid_forms
            .write()
            .unwrap_or_else(PoisonError::into_inner) = invalid;
        Ok(())
    }

    fn restore_form_for_session(
        &self,
        session: &session::Info,
        form: form::Info,
    ) -> Result<(), Failure> {
        let _lifecycle = self.0.lifecycle.read();
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(session.location.directory.as_lossless())?;
        let workspace = session
            .location
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless().clone());
        let key = (directory, workspace);
        let services = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = services.get(&key) {
            return cached
                .services
                .forms
                .restore(form)
                .map_err(|_| Failure::Unavailable("Pending Form restoration failed".into()));
        }
        let mut restored = self
            .0
            .restored_forms
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(forms) = restored.get(&key) {
            return forms
                .restore(form)
                .map_err(|_| Failure::Unavailable("Pending Form restoration failed".into()));
        }
        let forms = self.new_restored_forms(&key)?;
        forms
            .restore(form)
            .map_err(|_| Failure::Unavailable("Pending Form restoration failed".into()))?;
        restored.insert(key, forms);
        Ok(())
    }

    fn new_restored_forms(&self, key: &Key) -> Result<Forms, Failure> {
        let agents = ycoding_core::resources::domain_state::DomainState::new(
            (*self.0.configuration.agents).clone(),
        );
        let authority = Authority {
            store: self.0.client.clone(),
            agents: Arc::new(move |id| {
                agents
                    .snapshot()
                    .resolve(id)
                    .map(|agent| (agent.id.clone(), agent.permissions.clone()))
            }),
        };
        let feed = self.0.feed.clone();
        let sink = self.0.configuration.publisher.clone();
        let event_location = location::Ref {
            directory: AbsolutePath::new(key.0.clone()).map_err(|_| unrepresentable())?,
            workspace_id: key
                .1
                .as_ref()
                .map(|id| WorkspaceId::new(id.clone()))
                .transpose()
                .map_err(|_| unrepresentable())?,
        };
        let publisher: Publisher = Arc::new(move |event| {
            let mut publication = crate::services::ephemeral(&event)?;
            publication.location = Some(event_location.clone());
            sink(event)?;
            feed.publish(publication);
            Ok(())
        });
        let review = ycoding_core::tools::policy::Reviews {
            service: self.0.review.clone(),
            limit: self.0.configuration.guardrails.limits.reviews as usize,
        };
        let forms = Forms::new(authority, publisher).with_reviews(review);
        forms.bind_live(self.0.sessions.live_source(Live::Question));
        Ok(forms)
    }

    pub(crate) fn close(&self) -> Result<(), Failure> {
        self.0
            .closed
            .store(true, std::sync::atomic::Ordering::Release);
        self.0
            .usage
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let lifecycle = self.0.lifecycle.write();
        let cache = std::mem::take(
            &mut *self
                .0
                .services
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut removed = cache
            .into_values()
            .map(|cached| cached.services)
            .collect::<Vec<_>>();
        removed.extend(std::mem::take(
            &mut *self
                .0
                .retired
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        ));
        self.0
            .restored_forms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let standalone = std::mem::take(
            &mut *self
                .0
                .standalone
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for services in standalone
            .into_values()
            .filter_map(|services| services.upgrade())
        {
            services.pending().shutdown();
            if let Some(standalone) = &services.standalone {
                standalone.state.close();
            }
        }
        drop(lifecycle);
        self.close_sets(removed)
    }

    fn close_sets(&self, removed: Vec<Arc<ServiceSet>>) -> Result<(), Failure> {
        let mut failure = None;
        for services in removed {
            let standalone = services.standalone.is_some();
            let mut disposed = true;
            if let Some(prediction) = &services.prediction {
                prediction.shutdown();
            }
            services.pending().shutdown();
            if let Some(factory) = &self.0.factory
                && let Err(error) = factory.close(&services)
            {
                disposed = false;
                failure.get_or_insert(error);
            }
            drop(services);
            if standalone || !disposed {
                continue;
            }
            let memory = ycoding_core::observability::memory::Scalar::sample();
            let (bound_locations, standalone_locations, full_locations) = self.memory_counts();
            tracing::info!(
                rss_bytes = memory.rss_bytes,
                rss_status = memory.rss_status,
                peak_rss_bytes = memory.peak_rss_bytes,
                bound_locations,
                standalone_locations,
                full_locations,
                "location services disposed"
            );
        }
        failure.map_or(Ok(()), Err)
    }

    pub fn session(
        &self,
        id: &session::Id,
    ) -> Result<(session::Info, Arc<LocationServices>), Failure> {
        let info = self
            .0
            .sessions
            .get(id)
            .map_err(unavailable)?
            .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
        if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone {
            let services = self.standalone_session(&info)?;
            return Ok((info, services));
        }
        let services = self.acquire(
            info.location.directory.as_lossless(),
            info.location
                .workspace_id
                .as_ref()
                .map(WorkspaceId::as_lossless),
            |directory| self.session_project(directory, info.project_id.clone()),
        )?;
        Ok((info, services))
    }

    pub async fn session_async(
        &self,
        id: &session::Id,
    ) -> Result<(session::Info, Arc<LocationServices>), Failure> {
        let info = self
            .0
            .sessions
            .get_async(id)
            .await
            .map_err(unavailable)?
            .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
        if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone {
            if let Some(services) = self.cached_standalone(&info.id)? {
                return Ok((info, services));
            }
            let locations = self.clone();
            let target = info.clone();
            let services =
                ycoding_core::exec::spawn_blocking(move || locations.standalone_session(&target))
                    .await
                    .map_err(|_| {
                        Failure::Unavailable("Standalone Session worker failed".into())
                    })??;
            return Ok((info, services));
        }
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(info.location.directory.as_lossless())?;
        let workspace = info
            .location
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless().clone());
        let key = (directory.clone(), workspace.clone());
        if let Some(cached) = self.cached_lease(&key) {
            if let Some(prediction) = cached.prediction.as_ref() {
                prediction.ensure_watcher();
            }
            return Ok((info, cached));
        }
        let initializer = self.async_initializer(&key);
        let _initializing = initializer.lock().await;
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        if let Some(cached) = self.cached_lease(&key) {
            if let Some(prediction) = cached.prediction.as_ref() {
                prediction.ensure_watcher();
            }
            return Ok((info, cached));
        }
        let locations = self.clone();
        let project_id = info.project_id.clone();
        let services = ycoding_core::exec::spawn_blocking(move || {
            locations.acquire(&directory, workspace.as_ref(), |directory| {
                locations.session_project(directory, project_id)
            })
        })
        .await
        .map_err(|_| Failure::Unavailable("Location initialization worker failed".into()))??;
        if let Some(prediction) = services.prediction.as_ref() {
            prediction.ensure_watcher();
        }
        Ok((info, services))
    }

    pub(crate) fn cached_session_services(
        &self,
        info: &session::Info,
    ) -> Result<Option<Arc<LocationServices>>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone {
            return self.cached_standalone(&info.id);
        }
        let directory = canonical(info.location.directory.as_lossless())?;
        let workspace = info
            .location
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless().clone());
        Ok(self.cached_lease(&(directory, workspace)))
    }

    pub(crate) async fn session_services_async(
        &self,
        info: &session::Info,
    ) -> Result<Arc<LocationServices>, Failure> {
        if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone {
            if let Some(services) = self.cached_standalone(&info.id)? {
                return Ok(services);
            }
            let locations = self.clone();
            let target = info.clone();
            return ycoding_core::exec::spawn_blocking(move || {
                locations.standalone_session(&target)
            })
            .await
            .map_err(|_| Failure::Unavailable("Standalone Session worker failed".into()))?;
        }
        self.location_async(
            info.location.directory.as_lossless(),
            info.location
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless()),
        )
        .await
    }

    fn cached_standalone(
        &self,
        id: &session::Id,
    ) -> Result<Option<Arc<LocationServices>>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable(
                "Standalone Session is unavailable".into(),
            ));
        }
        let cache = self
            .0
            .standalone
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(services) = cache.get(id).and_then(Weak::upgrade) else {
            return Ok(None);
        };
        if let Some(standalone) = &services.standalone {
            standalone
                .state
                .assert_current()
                .map_err(|_| Failure::Unavailable("Standalone configuration changed".into()))?;
        }
        Ok(Some(services))
    }

    pub(crate) fn standalone_session(
        &self,
        info: &session::Info,
    ) -> Result<Arc<LocationServices>, Failure> {
        let _lifecycle = self.0.lifecycle.read();
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire)
            || info.scope != ycoding_core::ycoding_schema::session_scope::Scope::Standalone
        {
            return Err(Failure::Unavailable(
                "Standalone Session is unavailable".into(),
            ));
        }
        let mut cache = self
            .0
            .standalone
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(services) = cache.get(&info.id).and_then(Weak::upgrade) {
            if let Some(standalone) = &services.standalone {
                standalone
                    .state
                    .assert_current()
                    .map_err(|_| Failure::Unavailable("Standalone configuration changed".into()))?;
            }
            return Ok(services);
        }
        cache.retain(|_, services| services.strong_count() > 0);
        let factory = self.0.factory.as_ref().ok_or_else(|| {
            Failure::Unavailable("Standalone runner factory is unavailable".into())
        })?;
        let directory_lease = self.protect_directory(info.location.directory.as_lossless())?;
        let prepared = factory.prepare_standalone(&info.location)?;
        let set = self.build(
            info.location.directory.as_lossless(),
            info.location
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless()),
            Project {
                id: info.project_id.clone(),
                directory: info.location.directory.as_lossless().clone(),
            },
            BuildOptions {
                directory_lease,
                boot: false,
                previous: None,
                force: false,
                standalone: Some(prepared),
            },
        )?;
        let services = Arc::new(LocationServices {
            inner: Arc::new(set),
            released: Arc::new(Mutex::new(Instant::now())),
        });
        cache.insert(info.id.clone(), Arc::downgrade(&services));
        Ok(services)
    }
    pub(crate) fn is_current(&self, services: &LocationServices) -> bool {
        !self.0.closed.load(std::sync::atomic::Ordering::Acquire)
            && self
                .0
                .services
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&(
                    services.info.directory.as_lossless().clone(),
                    services
                        .info
                        .workspace_id
                        .as_ref()
                        .map(|id| id.as_lossless().clone()),
                ))
                .is_some_and(|current| Arc::ptr_eq(&current.services, &services.inner))
    }

    pub fn location(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<Arc<LocationServices>, Failure> {
        self.acquire(directory, workspace, |directory| {
            // A recorded Project that differs from the filesystem identity keeps its ID so
            // Sessions and permissions already bound to it stay attached.
            self.project_identity(directory, workspace)
        })
    }

    pub async fn location_async(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<Arc<LocationServices>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(directory)?;
        let key = (directory.clone(), workspace.cloned());
        if let Some(cached) = self.cached_lease(&key) {
            if let Some(prediction) = cached.prediction.as_ref() {
                prediction.ensure_watcher();
            }
            return Ok(cached);
        }
        let initializer = self.async_initializer(&key);
        let _initializing = initializer.lock().await;
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        if let Some(cached) = self.cached_lease(&key) {
            if let Some(prediction) = cached.prediction.as_ref() {
                prediction.ensure_watcher();
            }
            return Ok(cached);
        }
        let locations = self.clone();
        let workspace = workspace.cloned();
        let services = ycoding_core::exec::spawn_blocking(move || {
            locations.location(&directory, workspace.as_ref())
        })
        .await
        .map_err(|_| Failure::Unavailable("Location initialization worker failed".into()))??;
        if let Some(prediction) = services.prediction.as_ref() {
            prediction.ensure_watcher();
        }
        Ok(services)
    }

    pub(crate) fn loaded_location(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<Arc<LocationServices>, Failure> {
        self.find_loaded_location(directory, workspace)?
            .ok_or_else(|| Failure::Unavailable("Location publication is unavailable".into()))
    }

    pub(crate) fn loaded_project_session(
        &self,
        id: &session::Id,
    ) -> Result<Option<Arc<LocationServices>>, Failure> {
        let info = self
            .0
            .sessions
            .get(id)
            .map_err(unavailable)?
            .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
        if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone {
            return Ok(None);
        }
        self.find_loaded_location(
            info.location.directory.as_lossless(),
            info.location
                .workspace_id
                .as_ref()
                .map(WorkspaceId::as_lossless),
        )
    }

    fn find_loaded_location(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<Option<Arc<LocationServices>>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        Ok(self.cached_lease(&(canonical(directory)?, workspace.cloned())))
    }

    pub(crate) fn prepare_usage_location(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
        refresh: bool,
    ) -> Result<Option<Arc<LocationServices>>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let key = (canonical(directory)?, workspace.cloned());
        let mut usage = self.0.usage.lock().unwrap_or_else(PoisonError::into_inner);
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        if let Some(acquisition) = usage.get_mut(&key) {
            acquisition.refresh |= refresh;
            if let Some(failure) = &acquisition.failure {
                if acquisition.at.elapsed() < Duration::from_secs(30) {
                    return Err(failure.clone());
                }
                acquisition.failure = None;
                acquisition.started = false;
                acquisition.at = Instant::now();
            } else {
                return Ok(None);
            }
        } else {
            if let Some(services) = self.cached_lease(&key) {
                return Ok(Some(services));
            }
            if usage.len() >= 32 {
                let oldest = usage
                    .iter()
                    .filter(|(_, value)| value.failure.is_some())
                    .min_by_key(|(_, value)| value.at)
                    .map(|(key, _)| key.clone());
                let Some(oldest) = oldest else {
                    return Err(Failure::Unavailable(
                        "Usage Location preparation queue is full".into(),
                    ));
                };
                usage.remove(&oldest);
            }
            usage.insert(
                key,
                UsageAcquisition {
                    at: Instant::now(),
                    started: false,
                    failure: None,
                    refresh,
                },
            );
        }
        drop(usage);
        if let Some(factory) = &self.0.factory {
            factory.wake_usage();
        }
        Ok(None)
    }

    pub(crate) fn prepare_usage_locations(&self) -> Vec<(Arc<LocationServices>, bool)> {
        let mut prepared = Vec::new();
        for _ in 0..32 {
            if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            let key = {
                let mut usage = self.0.usage.lock().unwrap_or_else(PoisonError::into_inner);
                usage.iter_mut().find_map(|(key, value)| {
                    if value.started || value.failure.is_some() {
                        return None;
                    }
                    value.started = true;
                    Some(key.clone())
                })
            };
            let Some(key) = key else {
                break;
            };
            let result = self.location(&key.0, key.1.as_ref());
            let mut usage = self.0.usage.lock().unwrap_or_else(PoisonError::into_inner);
            match result {
                Ok(services) => {
                    if let Some(requested) = usage.remove(&key) {
                        prepared.push((services, requested.refresh));
                    }
                }
                Err(failure) => {
                    if let Some(value) = usage.get_mut(&key) {
                        value.failure = Some(failure);
                        value.at = Instant::now();
                        value.started = false;
                    }
                }
            }
        }
        prepared
    }

    fn acquire(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
        project: impl FnOnce(&LosslessString) -> Result<Project, Failure>,
    ) -> Result<Arc<LocationServices>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let _lifecycle = self.0.lifecycle.read();
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(directory)?;
        let key = (directory.clone(), workspace.cloned());
        if let Some(cached) = self.cached_lease(&key) {
            return Ok(cached);
        }
        let initializer = self.initializer(&key);
        let _initializing = initializer.lock().unwrap_or_else(PoisonError::into_inner);
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        if let Some(cached) = self.cached_lease(&key) {
            return Ok(cached);
        }
        let directory_lease = self.protect_directory(&directory)?;
        let project = project(&directory)?;
        let mut set = self.build(
            &directory,
            workspace,
            project,
            BuildOptions {
                directory_lease,
                boot: true,
                previous: None,
                force: false,
                standalone: None,
            },
        )?;
        set.loaded = self
            .0
            .loads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let built = Arc::new(set);
        let released = Arc::new(Mutex::new(Instant::now()));
        {
            let mut services = self
                .0
                .services
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut restored = self
                .0
                .restored_forms
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(pending) = restored.get(&key) {
                for (_, form) in pending.list_ordered(None) {
                    if built.forms.restore(form).is_err() {
                        drop(restored);
                        drop(services);
                        let _ = self.close_sets(vec![built]);
                        return Err(Failure::Unavailable(
                            "Pending Form restoration failed".into(),
                        ));
                    }
                }
                restored.remove(&key);
            }
            services.insert(
                key,
                Cached {
                    services: built.clone(),
                    released: released.clone(),
                },
            );
        }
        if let Some(catalog_start) = built
            .production
            .as_ref()
            .and_then(|composed| composed.catalog_start.as_ref())
        {
            catalog_start.wake();
        }
        if let Some(factory) = &self.0.factory {
            factory.usage_changed(Some(&location::Ref {
                directory: built.info.directory.clone(),
                workspace_id: built.info.workspace_id.clone(),
            }));
        }
        Ok(Arc::new(LocationServices {
            inner: built,
            released,
        }))
    }

    fn initializer(&self, key: &Key) -> Arc<Mutex<()>> {
        let mut initializers = self
            .0
            .initializers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        initializers.retain(|_, entry| entry.strong_count() > 0);
        match initializers.get(key).and_then(Weak::upgrade) {
            Some(initializer) => initializer,
            None => {
                let initializer = Arc::new(Mutex::new(()));
                initializers.insert(key.clone(), Arc::downgrade(&initializer));
                initializer
            }
        }
    }

    fn async_initializer(&self, key: &Key) -> Arc<maitake_sync::Mutex<()>> {
        let mut initializers = self
            .0
            .async_initializers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        initializers.retain(|_, entry| entry.strong_count() > 0);
        match initializers.get(key).and_then(Weak::upgrade) {
            Some(initializer) => initializer,
            None => {
                let initializer = Arc::new(maitake_sync::Mutex::new(()));
                initializers.insert(key.clone(), Arc::downgrade(&initializer));
                initializer
            }
        }
    }

    pub fn cached_prediction(&self, session: &session::Info) -> Option<prediction::Current> {
        let services = self.cached_session_services(session).ok().flatten()?;
        services.prediction.as_ref()?.current(&session.id)
    }

    fn cached_lease(&self, key: &Key) -> Option<Arc<LocationServices>> {
        self.0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .map(|cached| {
                Arc::new(LocationServices {
                    inner: cached.services.clone(),
                    released: cached.released.clone(),
                })
            })
    }

    fn build(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
        project: Project,
        options: BuildOptions<'_>,
    ) -> Result<ServiceSet, Failure> {
        let BuildOptions {
            directory_lease,
            boot,
            previous,
            force,
            standalone,
        } = options;
        let started = Instant::now();
        let before = ycoding_core::observability::memory::Scalar::sample();
        let prepared = self
            .0
            .factory
            .as_ref()
            .filter(|_| standalone.is_none())
            .map(|factory| {
                if boot {
                    return factory.prepare_initial(directory);
                }
                if !force {
                    return factory.prepare(directory);
                }
                factory.prepare_refresh(directory, force)
            })
            .transpose()?;
        let mut configuration = standalone
            .as_ref()
            .map(|prepared| prepared.configuration.clone())
            .or_else(|| {
                prepared
                    .as_ref()
                    .map(|prepared| prepared.configuration.clone())
            })
            .unwrap_or_else(|| self.0.configuration.clone());
        let agents = ycoding_core::resources::domain_state::DomainState::new(
            (*configuration.agents).clone(),
        );
        let authority = Authority {
            store: self.0.client.clone(),
            agents: Arc::new({
                let agents = agents.clone();
                let standalone = standalone.as_ref().map(|prepared| prepared.state.clone());
                move |id| {
                    if standalone
                        .as_ref()
                        .is_some_and(|state| state.assert_current().is_err())
                    {
                        return None;
                    }
                    agents
                        .snapshot()
                        .resolve(id)
                        .map(|agent| (agent.id.clone(), agent.permissions.clone()))
                }
            }),
        };
        let feed = self.0.feed.clone();
        let reviews = Reviews::default();
        let requested = reviews.clone();
        let sink = configuration.publisher.clone();
        let event_location = location::Ref {
            directory: AbsolutePath::new(directory.clone()).map_err(|_| unrepresentable())?,
            workspace_id: workspace
                .map(|id| WorkspaceId::new(id.clone()))
                .transpose()
                .map_err(|_| unrepresentable())?,
        };
        let spending_location = event_location.clone();
        let publisher: Publisher = Arc::new(move |event| {
            if event.type_ == "guardrail.asked" {
                let request = guardrail::Request::decode(&event.data)
                    .map_err(|_| "invalid guardrail request publication".to_owned())?;
                requested
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .entry(request.session_id)
                    .or_default()
                    .insert(request.id);
            }
            if event.type_ == "guardrail.replied" {
                let reply = guardrail::RepliedData::decode(&event.data)
                    .map_err(|_| "invalid guardrail reply publication".to_owned())?;
                let mut reviews = requested.lock().unwrap_or_else(PoisonError::into_inner);
                if reviews.get_mut(&reply.session_id).is_some_and(|requests| {
                    requests.remove(&reply.request_id);
                    requests.is_empty()
                }) {
                    reviews.remove(&reply.session_id);
                }
            }
            let mut publication = crate::services::ephemeral(&event)?;
            publication.location = Some(event_location.clone());
            sink(event)?;
            feed.publish(publication);
            Ok(())
        });
        let review = ycoding_core::tools::policy::Reviews {
            service: self.0.review.clone(),
            limit: configuration.guardrails.limits.reviews as usize,
        };
        let decision_context = Arc::new(
            ycoding_core::coordination::decision_context::Service::new(self.0.client.clone()),
        );
        let permissions =
            Permissions::new(authority.clone(), project.id.clone(), publisher.clone())
                .with_reviews(review.clone(), directory.clone())
                .with_context(decision_context.clone());
        let guardrails = Guardrails::new(
            authority.clone(),
            Settings {
                workdir: if prepared.is_some() {
                    physical_path(Path::new(directory.as_str().ok_or_else(unrepresentable)?))?
                } else {
                    directory.clone()
                },
                ..configuration.guardrails.clone()
            },
            publisher.clone(),
        )
        .with_reviews(review.clone())
        .with_context(decision_context);
        let info = location::Info {
            directory: AbsolutePath::new(directory.clone()).map_err(|_| unrepresentable())?,
            workspace_id: workspace
                .map(|workspace| WorkspaceId::new(workspace.clone()))
                .transpose()
                .map_err(|_| Failure::Invalid("invalid workspace ID".into()))?,
            project: location::Project {
                id: project.id,
                directory: AbsolutePath::new(project.directory).map_err(|_| unrepresentable())?,
            },
        };
        let mut services = ServiceSet {
            terminal_owners: self.0.terminal_owners.clone(),
            prediction: None,
            prompts: None,
            info,
            saved: SavedPermissions {
                store: self.0.client.clone(),
            },
            questions: Questions::for_location(
                authority.clone(),
                publisher.clone(),
                permissions.clone(),
                spending_location,
            )
            .with_reviews(review.clone()),
            permissions,
            forms: Forms::new(authority, publisher.clone()).with_reviews(review),
            guardrails,
            agents,
            production: None,
            standalone: None,
            snapshots: configuration.snapshots.clone(),
            reviews,
            loaded: 0,
            directory_lease,
            _lifecycle: ycoding_core::exec::lifecycle::ResourceGuard::new(
                ycoding_core::exec::lifecycle::ResourceClass::LocationService,
                0,
            ),
        };
        let sessions = &self.0.sessions;
        services
            .permissions
            .bind_live(sessions.live_source(Live::Permission));
        services
            .questions
            .bind_live(sessions.live_source(Live::Question));
        services
            .forms
            .bind_live(sessions.live_source(Live::Question));
        services
            .guardrails
            .bind_live(sessions.live_source(Live::Waiting));
        if let Some(prepared) = prepared {
            let composed = self
                .0
                .factory
                .as_ref()
                .expect("prepared by factory")
                .compose(&services, prepared, boot, previous)?;
            services.agents = composed.agents.clone();
            let helpers = HelperEnvironment {
                generate: Arc::new(composed.runner.clone()),
                memory: composed.memory.clone(),
            };
            configuration.helpers = Some(Arc::new(move |_| Some(helpers.clone())));
            services.production = Some(composed);
        }
        if let Some(prepared) = standalone {
            services.standalone = Some(
                self.0
                    .factory
                    .as_ref()
                    .expect("standalone factory")
                    .compose_standalone(&services, prepared.state, publisher)?,
            );
            let memory = ycoding_core::observability::memory::Scalar::sample();
            tracing::info!(
                scope = "standalone",
                duration_ms = started.elapsed().as_millis() as u64,
                rss_before_bytes = before.rss_bytes,
                rss_bytes = memory.rss_bytes,
                rss_status = memory.rss_status,
                peak_rss_bytes = memory.peak_rss_bytes,
                "location services booted"
            );
            return Ok(services);
        }
        let dependencies = configuration
            .helpers
            .as_ref()
            .and_then(|helpers| helpers(&services.info))
            .map(|helpers| Dependencies {
                store: self.0.sessions.clone(),
                agents: services.agents.clone(),
                generate: helpers.generate,
                memory: helpers.memory,
                permissions: services.permissions.clone(),
                feed: self.0.feed.clone(),
                location: location::Ref {
                    directory: services.info.directory.clone(),
                    workspace_id: services.info.workspace_id.clone(),
                },
            });
        let prediction_mode = services
            .production
            .as_ref()
            .and_then(|composed| {
                ycoding_core::tools::policy::helper::Settings::from_configuration(
                    &composed.configuration,
                )
                .ok()
            })
            .map(|settings| settings.prediction_mode)
            .unwrap_or(ycoding_core::tools::policy::helper::PredictionMode::Auto);
        services.prediction = dependencies.clone().map(|dependencies| {
            prediction::Service::with_mode(dependencies, self.0.autonomy.clone(), prediction_mode)
        });
        services.prompts = dependencies.map(prompt_generator::Service::new);
        let memory = ycoding_core::observability::memory::Scalar::sample();
        tracing::info!(
            scope = "bound",
            duration_ms = started.elapsed().as_millis() as u64,
            rss_before_bytes = before.rss_bytes,
            rss_bytes = memory.rss_bytes,
            rss_status = memory.rss_status,
            peak_rss_bytes = memory.peak_rss_bytes,
            "location services booted"
        );
        Ok(services)
    }

    pub(crate) fn reload_current(&self) -> Result<(), Failure> {
        if self.0.factory.is_none() {
            return Ok(());
        }
        let current = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|cached| cached.services.production.is_some())
            .map(|cached| cached.services.info.clone())
            .collect::<Vec<_>>();
        let mut failure = None;
        for info in current {
            if let Err(error) = self.replace(
                &info,
                Target::Cached,
                false,
                ReloadCause::new("credentials_changed"),
            ) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub(crate) async fn switches_changed(
        &self,
        plugins: bool,
        mcp_servers: bool,
    ) -> Result<(), Failure> {
        if mcp_servers {
            for set in self.current_sets() {
                if let Some(composed) = &set.production {
                    composed.apply_mcp_switch().await?;
                }
            }
        }
        if !plugins || self.0.factory.is_none() {
            return Ok(());
        }
        let locations = self.clone();
        ycoding_core::exec::spawn_blocking(move || {
            let mut failure = None;
            for set in locations.current_sets() {
                if set.production.is_some()
                    && !directory_removed(&set.info)
                    && let Err(error) =
                        locations.reload_for(&set.info, ReloadCause::new("plugin_switch"))
                {
                    failure.get_or_insert(error);
                }
            }
            failure.map_or(Ok(()), Err)
        })
        .await
        .map_err(|_| Failure::Unavailable("integration switch worker failed".into()))?
    }

    pub(crate) async fn credentials_changed(&self) -> Result<(), Failure> {
        let locations = self.clone();
        ycoding_core::exec::spawn_blocking(move || locations.reload_current())
            .await
            .map_err(|_| Failure::Unavailable("credential refresh worker failed".into()))?
    }

    pub(crate) fn policy_sets(&self, info: &location::Info) -> Vec<Arc<ServiceSet>> {
        self.policy_sets_for_key(
            info.directory.as_lossless(),
            info.workspace_id.as_ref().map(WorkspaceId::as_lossless),
        )
    }

    pub(crate) async fn autonomy_consumers(
        &self,
        id: &session::Id,
    ) -> Result<Option<Vec<Arc<ServiceSet>>>, Failure> {
        let Some(entry) = self
            .0
            .sessions
            .get_cached_async(id)
            .await
            .map_err(unavailable)?
        else {
            return Ok(None);
        };
        let info = &entry.info;
        if info.time.archived.is_some()
            || info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone
        {
            return Ok(None);
        }
        let directory = canonical(info.location.directory.as_lossless())?;
        Ok(Some(
            self.policy_sets_for_key(
                &directory,
                info.location
                    .workspace_id
                    .as_ref()
                    .map(WorkspaceId::as_lossless),
            ),
        ))
    }

    pub(crate) async fn session_policy_sets(
        &self,
        id: &session::Id,
    ) -> Result<Vec<Arc<ServiceSet>>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let info = self
            .0
            .sessions
            .get_async(id)
            .await
            .map_err(unavailable)?
            .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
        let directory = canonical(info.location.directory.as_lossless())?;
        let workspace = info
            .location
            .workspace_id
            .as_ref()
            .map(WorkspaceId::as_lossless);
        let mut sets = self.policy_sets_for_key(&directory, workspace);
        if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone
            && let Some(services) = self.cached_standalone(&info.id)?
            && !sets
                .iter()
                .any(|existing| Arc::ptr_eq(existing, &services.inner))
        {
            sets.push(services.inner.clone());
        }
        Ok(sets)
    }

    fn policy_sets_for_key(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Vec<Arc<ServiceSet>> {
        let mut sets = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|cached| {
                cached.services.info.directory.as_lossless() == directory
                    && cached
                        .services
                        .info
                        .workspace_id
                        .as_ref()
                        .map(WorkspaceId::as_lossless)
                        == workspace
            })
            .map(|cached| cached.services.clone())
            .collect::<Vec<_>>();
        sets.extend(
            self.0
                .retired
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .filter(|services| {
                    services.info.directory.as_lossless() == directory
                        && services
                            .info
                            .workspace_id
                            .as_ref()
                            .map(WorkspaceId::as_lossless)
                            == workspace
                })
                .cloned(),
        );
        sets
    }

    pub(crate) fn form_sets(&self, info: &location::Info) -> Vec<Forms> {
        self.form_sets_for_key(
            info.directory.as_lossless(),
            info.workspace_id.as_ref().map(WorkspaceId::as_lossless),
        )
    }

    pub(crate) fn form_sets_for_location(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<Vec<Forms>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let directory = canonical(directory)?;
        Ok(self.form_sets_for_key(&directory, workspace))
    }

    pub(crate) async fn session_form_sets(&self, id: &session::Id) -> Result<Vec<Forms>, Failure> {
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable("Location map is closed".into()));
        }
        let info = self
            .0
            .sessions
            .get_async(id)
            .await
            .map_err(unavailable)?
            .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
        let directory = canonical(info.location.directory.as_lossless())?;
        let workspace = info
            .location
            .workspace_id
            .as_ref()
            .map(WorkspaceId::as_lossless);
        let mut forms = self.form_sets_for_key(&directory, workspace);
        if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone
            && let Some(services) = self.cached_standalone(&info.id)?
            && !self
                .policy_sets_for_key(&directory, workspace)
                .iter()
                .any(|existing| Arc::ptr_eq(existing, &services.inner))
        {
            forms.push(services.inner.forms.clone());
        }
        Ok(forms)
    }

    fn form_sets_for_key(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Vec<Forms> {
        let key = (
            canonical(directory).unwrap_or_else(|_| directory.clone()),
            workspace.cloned(),
        );
        let services = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let retired = self
            .0
            .retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let restored = self
            .0
            .restored_forms
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut forms = services
            .values()
            .filter(|cached| {
                cached.services.info.directory.as_lossless() == directory
                    && cached
                        .services
                        .info
                        .workspace_id
                        .as_ref()
                        .map(WorkspaceId::as_lossless)
                        == workspace
            })
            .map(|cached| cached.services.forms.clone())
            .collect::<Vec<_>>();
        forms.extend(
            retired
                .iter()
                .filter(|services| {
                    services.info.directory.as_lossless() == directory
                        && services
                            .info
                            .workspace_id
                            .as_ref()
                            .map(WorkspaceId::as_lossless)
                            == workspace
                })
                .map(|services| services.forms.clone()),
        );
        if let Some(pending) = restored.get(&key) {
            forms.push(pending.clone());
        }
        forms
    }

    pub(crate) fn all_form_sets(&self) -> Vec<Forms> {
        let services = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let retired = self
            .0
            .retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let restored = self
            .0
            .restored_forms
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut forms = services
            .values()
            .map(|cached| cached.services.forms.clone())
            .collect::<Vec<_>>();
        forms.extend(retired.iter().map(|services| services.forms.clone()));
        forms.extend(restored.values().cloned());
        forms
    }

    pub(crate) fn client(&self) -> &Client {
        &self.0.client
    }

    pub(crate) fn current_sets(&self) -> Vec<Arc<ServiceSet>> {
        self.0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|cached| cached.services.clone())
            .collect()
    }

    pub(crate) fn loaded_groups(&self) -> Vec<Vec<Arc<ServiceSet>>> {
        let mut groups = std::collections::BTreeMap::<u64, Vec<Arc<ServiceSet>>>::new();
        for cached in self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
        {
            groups
                .entry(cached.services.loaded)
                .or_default()
                .push(cached.services.clone());
        }
        for retired in self
            .0
            .retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            groups
                .entry(retired.loaded)
                .or_default()
                .push(retired.clone());
        }
        groups.into_values().collect()
    }

    fn sets(&self) -> Vec<Arc<ServiceSet>> {
        let mut sets = self
            .0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|cached| cached.services.clone())
            .collect::<Vec<_>>();
        sets.extend(
            self.0
                .retired
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .cloned(),
        );
        sets
    }

    pub(crate) async fn cancel_session(&self, session: &session::Id) -> Result<(), Failure> {
        match &self.0.factory {
            Some(factory) => factory.cancel_session(session).await,
            None => self.release_controls(session).await,
        }
    }

    pub(crate) async fn prune_idle_acp(&self) {
        let runners = self
            .sets()
            .into_iter()
            .filter_map(|services| {
                services
                    .production
                    .as_ref()
                    .map(|composed| composed.runner.clone())
            })
            .collect::<Vec<_>>();
        for runner in runners {
            runner.prune_idle_acp().await;
        }
    }

    pub(crate) async fn retire_session(&self, session: &session::Id) {
        let runners = self
            .sets()
            .into_iter()
            .filter_map(|services| {
                services
                    .production
                    .as_ref()
                    .map(|composed| composed.runner.clone())
            })
            .collect::<Vec<_>>();
        for runner in runners {
            runner.retire_session(session).await;
        }
    }

    pub(crate) async fn retire_processes(&self, session: &session::Id) -> Result<(), Failure> {
        let mut platforms: Vec<Arc<crate::PlatformServices>> = Vec::new();
        for services in self.sets() {
            if let Some(composed) = &services.production
                && !platforms
                    .iter()
                    .any(|other| Arc::ptr_eq(&other.shell, &composed.platform.shell))
            {
                platforms.push(composed.platform.clone());
            }
        }
        let mut failure = None;
        let mut record = |error: std::io::Error| {
            if error.kind() != std::io::ErrorKind::NotFound {
                failure.get_or_insert_with(|| {
                    Failure::Unavailable("Deleted Session process cleanup failed".into())
                });
            }
        };
        let key = LosslessString::from("sessionID");
        for platform in platforms {
            for shell in platform.shell.retained() {
                if matches!(shell.metadata.get(&key), Some(JsonValue::String(owner)) if owner == session.as_lossless())
                    && let Err(error) = platform
                        .shell
                        .remove_for(&shell.id, "owner", "its Session was deleted")
                        .await
                {
                    record(error);
                }
            }
            match platform.pty.list(session) {
                Ok(terminals) => {
                    for terminal in terminals {
                        if let Err(error) = platform.pty.remove(&terminal.id, session).await {
                            record(error);
                        }
                    }
                }
                Err(error) => record(error),
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub(crate) async fn release_controls(&self, session: &session::Id) -> Result<(), Failure> {
        let locations = self.clone();
        let cancelling = session.clone();
        let isolated = ycoding_core::exec::spawn_blocking(move || {
            let (sets, restored) = {
                let services = locations
                    .0
                    .services
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let retired = locations
                    .0
                    .retired
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let restored = locations
                    .0
                    .restored_forms
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut sets = services
                    .values()
                    .map(|cached| cached.services.clone())
                    .collect::<Vec<_>>();
                sets.extend(retired.iter().cloned());
                (sets, restored.values().cloned().collect::<Vec<_>>())
            };
            let mut isolated = Vec::new();
            for services in sets {
                services.pending().cancel(&cancelling);
                if let Some(composed) = &services.production
                    && !isolated
                        .iter()
                        .any(|current| Arc::ptr_eq(current, &composed.isolated))
                {
                    isolated.push(composed.isolated.clone());
                }
            }
            for forms in restored {
                if !forms.cancel_session(&cancelling).is_empty() {
                    tracing::error!("pending Form cancellation failed");
                }
            }
            isolated
        })
        .await
        .map_err(|_| Failure::Unavailable("Session ownership cancellation worker failed".into()))?;
        let mut failure = None;
        for isolated in isolated {
            if isolated.release_session(session).await.is_err() {
                failure.get_or_insert_with(|| {
                    Failure::Unavailable("Session isolated browser release failed".into())
                });
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Locations {
    pub(crate) fn resolve_move(
        &self,
        target: &location::Ref,
    ) -> Result<(location::Info, Option<ProjectId>), Failure> {
        let resolved = self.resolve(target.directory.as_lossless())?;
        let previous = resolved
            .previous
            .map(ProjectId::new)
            .transpose()
            .map_err(|_| unrepresentable())?;
        Ok((
            location::Info {
                directory: target.directory.clone(),
                workspace_id: target.workspace_id.clone(),
                project: location::Project {
                    id: ProjectId::new(resolved.id).map_err(|_| unrepresentable())?,
                    directory: AbsolutePath::new(
                        resolved.directory.to_str().ok_or_else(unrepresentable)?,
                    )
                    .map_err(|_| unrepresentable())?,
                },
            },
            previous,
        ))
    }

    #[cfg(test)]
    pub(crate) fn move_location(
        &self,
        info: &location::Info,
    ) -> Result<Arc<LocationServices>, Failure> {
        self.acquire(
            info.directory.as_lossless(),
            info.workspace_id.as_ref().map(WorkspaceId::as_lossless),
            |_| {
                Ok(Project {
                    id: info.project.id.clone(),
                    directory: info.project.directory.as_lossless().clone(),
                })
            },
        )
    }

    pub fn cached(&self) -> Vec<(LosslessString, Option<LosslessString>)> {
        self.0
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    pub fn evict(
        &self,
        directory: &LosslessString,
        workspace: Option<&LosslessString>,
    ) -> Result<(), Failure> {
        let key = (canonical(directory)?, workspace.cloned());
        if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let _lifecycle = self.0.lifecycle.read();
        let initializer = self.initializer(&key);
        let initializing = initializer.lock().unwrap_or_else(PoisonError::into_inner);
        let (removed, restored) = {
            let mut services = self
                .0
                .services
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let removed = services.remove(&key);
            let restored = self
                .0
                .restored_forms
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key);
            (removed, restored)
        };
        if let Some(restored) = restored
            && !restored.shutdown().is_empty()
        {
            tracing::error!("pending Forms shutdown failed");
        }
        if let Some(removed) = removed {
            let mut sets = self.policy_sets(&removed.services.info);
            sets.push(removed.services.clone());
            removed.services.retire();
            self.0
                .retired
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(removed.services);
            drop(initializing);
            let mut failure = None;
            for services in sets {
                services.pending().shutdown();
                if let Some(factory) = &self.0.factory
                    && let Err(error) = factory.evict(&services)
                {
                    failure.get_or_insert(error);
                }
            }
            return failure.map_or(Ok(()), Err);
        }
        Ok(())
    }

    pub async fn record(&self, info: &location::Info, opened: bool) -> Result<(), Failure> {
        let directory = info.directory.as_lossless().clone();
        let project = info.project.id.as_lossless().clone();
        let locations = self.clone();
        let target = directory.clone();
        let Some(resolved) = ycoding_core::exec::spawn_blocking(move || {
            if opened {
                let path = Path::new(target.as_str().ok_or_else(unrepresentable)?);
                if locations
                    .recorded_open(&project, &target)
                    .map_err(unavailable)?
                    || !path.is_dir()
                {
                    return Ok(None);
                }
            }
            locations.resolve(&target).map(Some)
        })
        .await
        .map_err(|_| Failure::Unavailable("Project identity resolution failed".into()))??
        else {
            return Ok(());
        };
        let now = crate::ids::now_millis();
        self.0
            .sessions
            .record_project(
                ycoding_core::ycoding_store::project::Project {
                    id: info.project.id.as_lossless().clone(),
                    worktree: info.project.directory.as_lossless().clone(),
                    vcs: resolved
                        .vcs
                        .filter(|_| info.project.id.as_lossless().as_str() == Some(&resolved.id))
                        .map(|vcs| vcs.kind.as_str().into()),
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: now,
                    time_updated: now,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
                opened.then_some(directory),
            )
            .await
            .map_err(unavailable)
    }

    fn recorded_open(
        &self,
        project: &LosslessString,
        directory: &LosslessString,
    ) -> Result<bool, Error> {
        let snapshot = self.0.client.snapshot()?;
        let id = KeyPart::String(project);
        Ok(snapshot.get::<ProjectTable>(&tuple_key(&[id]))?.is_some()
            && snapshot
                .get::<DirectoryTable>(&tuple_key(&[id, KeyPart::String(directory)]))?
                .is_some())
    }

    fn resolve(&self, directory: &LosslessString) -> Result<project_identity::Resolved, Failure> {
        project_identity::resolve(
            &self.0.configuration.snapshots.git,
            Path::new(directory.as_str().ok_or_else(unrepresentable)?),
        )
        .map_err(|_| Failure::Unavailable("Project identity resolution failed".into()))
    }
}

pub(crate) fn physical_path(path: &Path) -> Result<LosslessString, Failure> {
    std::fs::canonicalize(path)
        .map_err(|_| Failure::Unavailable("Location guardrail directory is unavailable".into()))?
        .to_str()
        .map(LosslessString::from)
        .ok_or_else(unrepresentable)
}

fn canonical(directory: &LosslessString) -> Result<LosslessString, Failure> {
    let text = directory
        .to_utf8()
        .map_err(|_| Failure::Invalid("Location directory is not valid UTF-8".into()))?;
    if !Path::new(&text).is_absolute() {
        return Err(Failure::Invalid(
            "Location directory must be absolute".into(),
        ));
    }
    let mut resolved = PathBuf::new();
    for component in Path::new(&text).components() {
        match component {
            Component::Prefix(_) | Component::RootDir => resolved.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => resolved.push(name),
        }
    }
    resolved
        .to_str()
        .map(LosslessString::from)
        .ok_or_else(|| Failure::Invalid("Location directory is not valid UTF-8".into()))
}

fn project_worktree(snapshot: &Snapshot, id: &LosslessString) -> Result<LosslessString, Failure> {
    snapshot
        .get::<ProjectTable>(&tuple_key(&[KeyPart::String(id)]))
        .map_err(unavailable)?
        .map(|row| row.worktree)
        .ok_or_else(|| Failure::Unavailable("the Location's Project is not recorded".into()))
}

fn recorded_project(
    snapshot: &Snapshot,
    directory: &LosslessString,
    workspace: Option<&LosslessString>,
) -> Result<Option<LosslessString>, Error> {
    if let Some(row) = find::<SessionTable>(snapshot, |row| {
        row.directory == *directory && row.workspace_id.as_ref() == workspace
    })? {
        return Ok(Some(row.project_id));
    }
    if let Some(row) = find::<DirectoryTable>(snapshot, |row| row.directory == *directory)? {
        return Ok(Some(row.project_id));
    }
    Ok(find::<ProjectTable>(snapshot, |row| row.worktree == *directory)?.map(|row| row.id))
}

fn find<T: TableSpec>(
    snapshot: &Snapshot,
    matches: impl Fn(&T::Record) -> bool,
) -> Result<Option<T::Record>, Error> {
    let mut after: Option<Vec<u8>> = None;
    loop {
        let rows = snapshot.scan::<T>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            128,
        )?;
        let Some(last) = rows.last() else {
            return Ok(None);
        };
        after = Some(T::primary_key(last));
        if let Some(row) = rows.into_iter().find(&matches) {
            return Ok(Some(row));
        }
    }
}

fn unavailable(_: Error) -> Failure {
    Failure::Unavailable("Session store unavailable".into())
}

fn form_owner(row: &JsonValue) -> Option<session::Id> {
    let JsonValue::Object(object) = row else {
        return None;
    };
    let Some(JsonValue::String(id)) = object.get(&"sessionID".into()) else {
        return None;
    };
    session::Id::new(id.clone()).ok()
}

fn unrepresentable() -> Failure {
    Failure::Unavailable("stored Location is not representable".into())
}

#[cfg(test)]
impl Locations {
    pub(crate) fn hold_boot(
        &self,
        info: &session::Info,
    ) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<bool>) {
        let (started, waiting) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let locations = self.clone();
        let directory = info.location.directory.as_lossless().clone();
        let workspace = info
            .location
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless().clone());
        let project = info.project_id.clone();
        let held = std::thread::spawn(move || {
            let mut in_time = false;
            let booted = locations
                .acquire(&directory, workspace.as_ref(), |directory| {
                    started.send(()).unwrap();
                    in_time = released
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .is_ok();
                    Ok(Project {
                        id: project,
                        directory: directory.clone(),
                    })
                })
                .is_ok();
            booted && in_time
        });
        waiting
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        (release, held)
    }
}

#[cfg(test)]
mod tests {
    struct Refused;

    impl ycoding_core::session::review::Delivery for Refused {
        fn wake(&self, _: &session::Id) {}
        fn answer_child<'a>(
            &'a self,
            _: ycoding_core::session::review::ChildAnswer,
        ) -> ycoding_core::session::review::DeliveryFuture<'a> {
            Box::pin(async {
                Err(ycoding_core::session::review::DeliveryError::Conflict(
                    "no delivery in this fixture".into(),
                ))
            })
        }
        fn resolve_recovery<'a>(
            &'a self,
            _: ycoding_core::session::review::RecoveryResolution,
        ) -> ycoding_core::session::review::DeliveryFuture<'a> {
            Box::pin(async {
                Err(ycoding_core::session::review::DeliveryError::Conflict(
                    "no delivery in this fixture".into(),
                ))
            })
        }
    }

    use super::*;
    use ycoding_core::process::guardrails::Limits;
    use ycoding_core::ycoding_store::{Catalog, Metadata, Options, Store, TableDeclaration};

    #[test]
    fn identity_resolution_keeps_the_recorded_project_without_loading_services() {
        let (_store, locations, path) = fixture();
        let project = locations.identity(&path, None).unwrap();
        assert_eq!(project.id.as_lossless().as_str(), Some("prj_ttl"));
        assert_eq!(project.directory.as_lossless(), &path);
        assert!(locations.cached().is_empty());
        locations.retire_directory(&path).unwrap();
        assert!(locations.cached().is_empty());
        locations.close().unwrap();
    }

    #[test]
    fn retiring_a_directory_preserves_leases_and_unrelated_cache_identities() {
        let (_store, locations, path) = fixture();
        let nested = format!("{}/nested", path.as_str().unwrap());
        let neighboring = format!("{}-neighbor", path.as_str().unwrap());
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&neighboring).unwrap();
        let held = locations.location(&path, None).unwrap();
        let workspace = locations
            .location(&path, Some(&"wrk_retirement".into()))
            .unwrap();
        let child = locations.location(&nested.into(), None).unwrap();
        let neighbor = locations.location(&neighboring.into(), None).unwrap();
        let original = Arc::downgrade(&held.inner);
        locations.retire_directory(&path).unwrap();
        assert_eq!(locations.cached().len(), 2);
        let replacement = locations.location(&path, None).unwrap();
        assert!(!std::ptr::eq::<ServiceSet>(&**held, &**replacement));
        locations.evict_idle(Instant::now()).unwrap();
        assert!(original.upgrade().is_some());
        assert_eq!(held.info.directory, replacement.info.directory);
        drop(held);
        drop(workspace);
        locations.evict_idle(Instant::now()).unwrap();
        assert!(original.upgrade().is_none());
        assert_eq!(
            child
                .info
                .directory
                .as_lossless()
                .as_str()
                .unwrap()
                .rsplit('/')
                .next(),
            Some("nested")
        );
        assert!(
            neighbor
                .info
                .directory
                .as_lossless()
                .as_str()
                .unwrap()
                .ends_with("-neighbor")
        );
        locations.close().unwrap();
    }

    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn fixture() -> (Store, Locations, LosslessString) {
        let directory = std::env::temp_dir().join(format!(
            "location-ttl-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        const CATALOG: Catalog = Catalog::new(
            1,
            &[
                TableDeclaration::of::<SessionTable>(),
                TableDeclaration::of::<DirectoryTable>(),
                TableDeclaration::of::<ProjectTable>(),
                TableDeclaration::of::<ycoding_core::ycoding_store::analytics::DeliveryTable>(),
                TableDeclaration::of::<ycoding_core::ycoding_store::analytics::IntentTable>(),
            ],
        );
        let store = Store::initialize(
            directory.join("store.redb"),
            Options::core(),
            CATALOG,
            Metadata::new([1; 16], 1),
        )
        .unwrap();
        let path: LosslessString = directory.to_str().unwrap().into();
        let recorded = path.clone();
        store
            .submit(move |tx| {
                ProjectTable::insert(
                    tx,
                    &ycoding_core::ycoding_store::project::Project {
                        id: "prj_ttl".into(),
                        worktree: recorded,
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: vec![],
                        commands: None,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        let client = store.client();
        let configuration = Configuration {
            agents: Arc::new(agent::Service::new(vec![agent::empty("god".into())])),
            publisher: Arc::new(|_| Ok(())),
            helpers: None,
            guardrails: Settings {
                workdir: path.clone(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            snapshots: SnapshotSettings {
                git: Arc::new(git::Service::new(1024)),
                data: directory,
                enabled: false,
            },
        };
        let locations = Locations::new(
            client.clone(),
            SessionStore::new(client.clone()),
            configuration,
            Feed::attach(&client),
            autonomy::Service::new(client.clone()),
            ycoding_core::session::review::Service::new(
                SessionStore::new(client),
                Arc::new(Refused),
            ),
        );
        (store, locations, path)
    }

    #[test]
    fn housekeeping_protects_initializing_locations_until_publication_or_failure() {
        let (_store, locations, path) = fixture();
        let root = PathBuf::from(path.as_str().unwrap());
        for succeed in [false, true] {
            let nested = root.join("worktree/nested");
            std::fs::create_dir_all(&nested).unwrap();
            let directory = nested.to_str().unwrap().into();
            let (started, waiting) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let cold = locations.clone();
            let initializer = std::thread::spawn(move || {
                cold.acquire(&directory, None, |directory| {
                    started.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                    if !succeed {
                        return Err(Failure::Unavailable("fixture initialization failed".into()));
                    }
                    Ok(Project {
                        id: ProjectId::new("prj_ttl").unwrap(),
                        directory: directory.clone(),
                    })
                })
            });
            waiting.recv_timeout(Duration::from_secs(2)).unwrap();
            let leases = locations.directory_leases();
            let during = leases.loaded();
            let worktree = std::fs::canonicalize(root.join("worktree")).unwrap();
            let excluded = leases.try_remove(&worktree).is_none();
            let unpublished = locations.cached().is_empty();
            release.send(()).unwrap();
            let result = initializer.join().unwrap();
            assert_eq!(result.is_ok(), succeed);
            assert!(unpublished);
            let physical = std::fs::canonicalize(&nested).unwrap();
            assert!(
                during.contains(&physical),
                "initializing directory was unprotected"
            );
            assert!(excluded);
            assert_eq!(leases.loaded().contains(&physical), succeed);
            assert_eq!(leases.try_remove(&worktree).is_none(), succeed);
            if !succeed {
                let removing = leases.try_remove(&worktree).unwrap();
                let nested = nested.to_str().unwrap().into();
                assert!(
                    locations
                        .acquire(&nested, None, |_| panic!("build during removal"))
                        .is_err()
                );
                let sibling = root.join("worktree-other");
                std::fs::create_dir_all(&sibling).unwrap();
                let other = leases.load(&sibling).unwrap();
                drop(other);
                drop(removing);
            }
        }
        locations.close().unwrap();
    }

    #[test]
    fn initializing_one_location_does_not_block_other_locations_or_cached_reads() {
        let (_store, locations, path) = fixture();
        let held = locations.location(&path, None).unwrap();
        let cold = PathBuf::from(path.as_str().unwrap()).join("cold");
        let other = PathBuf::from(path.as_str().unwrap()).join("other");
        std::fs::create_dir_all(&cold).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let (started, waiting) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let blocked = locations.clone();
        let initializer = std::thread::spawn(move || {
            blocked.acquire(&cold.to_str().unwrap().into(), None, |_| {
                started.send(()).unwrap();
                released.recv().unwrap();
                Err(Failure::Unavailable("fixture initialization failed".into()))
            })
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let (completed, completion) = std::sync::mpsc::channel();
        let readers = std::thread::scope(|scope| {
            let cached = locations.clone();
            let ready = path.clone();
            let sender = completed.clone();
            scope.spawn(move || {
                let acquired = cached.location(&ready, None).unwrap();
                sender
                    .send(("cached", acquired.info.directory.clone()))
                    .unwrap();
            });
            let listed = locations.clone();
            let sender = completed.clone();
            scope.spawn(move || {
                let entries = listed.cached();
                sender
                    .send(("listed", AbsolutePath::new(entries[0].0.clone()).unwrap()))
                    .unwrap();
            });
            let fresh = locations.clone();
            scope.spawn(move || {
                let acquired = fresh
                    .location(&other.to_str().unwrap().into(), None)
                    .unwrap();
                completed
                    .send(("other", acquired.info.directory.clone()))
                    .unwrap();
            });
            let results = (0..3)
                .map(|_| completion.recv_timeout(Duration::from_secs(2)))
                .collect::<Vec<_>>();
            release.send(()).unwrap();
            results
        });
        assert!(initializer.join().unwrap().is_err());
        assert!(readers.iter().all(Result::is_ok));
        assert!(
            readers
                .iter()
                .filter_map(|item| item.as_ref().ok())
                .any(|(kind, directory)| {
                    *kind == "cached" && directory == &held.info.directory
                })
        );
        locations.close().unwrap();
    }

    #[test]
    fn concurrent_acquisition_initializes_one_location_once_and_failed_initialization_can_retry() {
        let (_store, locations, path) = fixture();
        let failed = locations.acquire(&path, None, |_| {
            Err(Failure::Unavailable("fixture initialization failed".into()))
        });
        assert!(failed.is_err());
        let (started, waiting) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let first = locations.clone();
        let directory = path.clone();
        let initializer = std::thread::spawn(move || {
            first
                .acquire(&directory, None, |directory| {
                    started.send(()).unwrap();
                    released.recv().unwrap();
                    Ok(Project {
                        id: ProjectId::new("prj_ttl").unwrap(),
                        directory: directory.clone(),
                    })
                })
                .unwrap()
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = locations.clone();
        let directory = path.clone();
        let joined = std::thread::spawn(move || {
            second
                .acquire(&directory, None, |_| {
                    Err(Failure::Unavailable("duplicate initialization".into()))
                })
                .unwrap()
        });
        release.send(()).unwrap();
        let first = initializer.join().unwrap();
        let second = joined.join().unwrap();
        assert!(std::ptr::eq::<ServiceSet>(&**first, &**second));
        assert_eq!(locations.cached().len(), 1);
        locations.close().unwrap();
    }

    #[test]
    fn closing_waits_for_admitted_initialization_and_refuses_new_acquisition() {
        let (_store, locations, path) = fixture();
        let (started, waiting) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let first = locations.clone();
        let directory = path.clone();
        let initializer = std::thread::spawn(move || {
            first.acquire(&directory, None, |_| {
                started.send(()).unwrap();
                released.recv().unwrap();
                Err(Failure::Unavailable("fixture initialization failed".into()))
            })
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let closing = locations.clone();
        let (finished, completion) = std::sync::mpsc::channel();
        let closer = std::thread::spawn(move || {
            let result = closing.close();
            finished.send(()).unwrap();
            result
        });
        while !locations
            .0
            .closed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            std::thread::yield_now();
        }
        let rejected = locations.location(&path, None).is_err();
        let premature = completion.try_recv().is_ok();
        release.send(()).unwrap();
        assert!(initializer.join().unwrap().is_err());
        closer.join().unwrap().unwrap();
        assert!(rejected);
        assert!(!premature);
        assert!(locations.cached().is_empty());
    }

    #[test]
    fn eviction_waits_for_same_location_initialization_before_removing_the_cache_key() {
        let (_store, locations, path) = fixture();
        let (started, waiting) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let first = locations.clone();
        let directory = path.clone();
        let initializer = std::thread::spawn(move || {
            first
                .acquire(&directory, None, |directory| {
                    started.send(()).unwrap();
                    released.recv().unwrap();
                    Ok(Project {
                        id: ProjectId::new("prj_ttl").unwrap(),
                        directory: directory.clone(),
                    })
                })
                .unwrap()
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let evicting = locations.clone();
        let (finished, completion) = std::sync::mpsc::channel();
        let evictor = std::thread::spawn(move || {
            evicting.evict(&path, None).unwrap();
            finished.send(()).unwrap();
        });
        let premature = completion.recv_timeout(Duration::from_secs(2)).is_ok();
        release.send(()).unwrap();
        let held = initializer.join().unwrap();
        evictor.join().unwrap();
        assert!(!premature);
        assert!(locations.cached().is_empty());
        assert!(held.permissions.list().is_empty());
        locations.close().unwrap();
    }

    #[test]
    fn idle_ttl_starts_when_the_last_location_lease_is_released() {
        let (_store, locations, path) = fixture();
        let lease = locations.location(&path, None).unwrap();
        assert_eq!(
            locations
                .evict_idle(Instant::now() + Duration::from_secs(7200))
                .unwrap(),
            0,
            "leased services cannot be evicted"
        );
        drop(lease);
        let released = Instant::now();
        assert_eq!(
            locations
                .evict_idle(released + Duration::from_secs(599))
                .unwrap(),
            0
        );
        assert_eq!(
            locations
                .evict_idle(released + Duration::from_secs(601))
                .unwrap(),
            1,
            "TTL must start at release, not at the next sweep"
        );
    }

    #[test]
    fn pressure_tightens_location_retirement_without_evicting_busy_leases() {
        use ycoding_core::exec::governor::{PressureBand, RetirementPolicy};

        let (_store, locations, active_path) = fixture();
        let active_lease = locations.location(&active_path, None).unwrap();
        let root = std::env::temp_dir().join(format!(
            "ycoding-pressure-evict-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let idle_a = root.join("idle-a");
        let idle_b = root.join("idle-b");
        std::fs::create_dir_all(&idle_a).unwrap();
        std::fs::create_dir_all(&idle_b).unwrap();
        let path_a: LosslessString = idle_a.to_str().unwrap().into();
        let path_b: LosslessString = idle_b.to_str().unwrap().into();

        drop(locations.location(&path_a, None).unwrap());
        let released_a = Instant::now();
        let high = RetirementPolicy::for_pressure(PressureBand::High);
        assert_eq!(
            locations
                .evict_idle_with_policy(released_a + Duration::from_secs(59), high)
                .unwrap(),
            0
        );
        assert_eq!(
            locations
                .evict_idle_with_policy(released_a + Duration::from_secs(61), high)
                .unwrap(),
            1
        );
        assert_eq!(locations.cached().len(), 1);

        drop(locations.location(&path_b, None).unwrap());
        let released_b = Instant::now();
        let critical = RetirementPolicy::for_pressure(PressureBand::Critical);
        assert_eq!(
            locations
                .evict_idle_with_policy(released_b, critical)
                .unwrap(),
            1
        );
        assert_eq!(locations.cached().len(), 1);

        drop(active_lease);
        locations.close().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    struct NoLocations;

    impl ycoding_core::session::execution::Locations for NoLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<
            Arc<dyn ycoding_core::session::execution::Runner>,
            ycoding_core::session::run_coordinator::Error,
        > {
            Err(ycoding_core::session::run_coordinator::Error::Closed)
        }
    }

    #[compio::test]
    async fn cold_location_initialization_does_not_starve_workers_or_block_pending_request_lists() {
        use prost::Message;
        use ycoding_core::session::execution::Execution;
        use ycoding_core::ycoding_store::native;
        use ycoding_protocol::{connection::Budgets, v5};

        let directory = std::env::temp_dir().join(format!(
            "location-cold-async-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let cold = directory.join("cold-async");
        std::fs::create_dir_all(&cold).unwrap();
        let cold_text = cold.to_str().unwrap().to_owned();
        let cold_lossless: LosslessString = cold_text.as_str().into();

        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([2; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let execution = Execution::global().unwrap_or_else(|| {
            Execution::install(
                SessionStore::new(client.clone()),
                Arc::new(NoLocations),
                ycoding_core::job::Jobs::new(),
                None,
            )
            .unwrap_or_else(|_| Execution::global().unwrap())
        });
        let configuration = Configuration {
            agents: Arc::new(agent::Service::new(vec![agent::empty("god".into())])),
            publisher: Arc::new(|_| Ok(())),
            helpers: None,
            guardrails: Settings {
                workdir: cold_lossless.clone(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            snapshots: SnapshotSettings {
                git: Arc::new(git::Service::new(1024)),
                data: cold.clone(),
                enabled: false,
            },
        };
        let mut core = crate::Core::new(
            client,
            execution,
            configuration,
            ycoding_core::generation_activity::Service::new(0, 0),
            cold.clone(),
        );
        let locations = core.locations.clone();
        core.roots = Some(ycoding_core::resources::config::Roots::development(&cold).unwrap());
        let environment = Arc::new(crate::Environment {
            services: crate::Services {
                identity: crate::Identity {
                    version: "test".into(),
                    pid: 1,
                    source_epoch: "epoch-cold".into(),
                },
                auth: crate::LocalAuth::disabled(),
                cors: vec![],
                budgets: Budgets::default(),
                core: Some(core),
            },
            urls: vec![],
            subscriptions: crate::Subscriptions::default(),
            uploads: Default::default(),
        });
        let dispatcher = Arc::new(crate::standard().unwrap());

        let (started, waiting) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let blocked = locations.clone();
        let cold_init = cold_lossless.clone();
        let initializer = std::thread::spawn(move || {
            blocked.acquire(&cold_init, None, |directory| {
                started.send(()).unwrap();
                released.recv().unwrap();
                Ok(Project {
                    id: ProjectId::new("prj_ttl").unwrap(),
                    directory: directory.clone(),
                })
            })
        });
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();

        let location_scope = v5::Scope {
            target: Some(v5::scope::Target::Location(convert::text(&cold_text))),
        };
        let query = v5::LocationQuery {
            location: Some(v5::LocationQueryLocation {
                directory: Some(convert::text(&cold_text)),
                workspace: None,
            }),
        };

        // Fire 6 (> 2 worker threads) concurrent Location-acquiring RPCs against the cold Location.
        let saved_op = dispatcher.operation_id("permission.saved.list").unwrap();
        let mut waiters = Vec::new();
        for index in 0..6 {
            let dispatcher = dispatcher.clone();
            let environment = environment.clone();
            let scope = location_scope.clone();
            waiters.push(ycoding_core::exec::spawn(async move {
                dispatcher
                    .invoke(
                        environment,
                        format!("conn-{index}"),
                        v5::Request {
                            request_id: format!("req-saved-{index}"),
                            operation_id: saved_op,
                            scope,
                            payload: v5::PermissionSavedListRequest {
                                query: v5::PermissionSavedListRequestQuery { project_id: None },
                            }
                            .encode_to_vec(),
                        },
                    )
                    .await
                    .expect("permission.saved.list must settle")
            }));
        }

        // Allow all 6 tasks to enter location_async and queue behind the cold initializer.
        ycoding_core::exec::sleep(Duration::from_millis(50)).await;

        let invoke_ok = |op: &str, req_id: &str, scope: v5::Scope, payload: Vec<u8>| {
            let dispatcher = dispatcher.clone();
            let environment = environment.clone();
            let op_id = dispatcher.operation_id(op).unwrap();
            let op_name = op.to_owned();
            let req_id = req_id.to_owned();
            async move {
                let settled = ycoding_core::exec::timeout(
                    Duration::from_secs(2),
                    dispatcher.invoke(
                        environment,
                        "conn-fast".into(),
                        v5::Request {
                            request_id: req_id,
                            operation_id: op_id,
                            scope,
                            payload,
                        },
                    ),
                )
                .await
                .expect("RPC timed out — Tokio workers starved")
                .expect("RPC must settle");
                match settled {
                    crate::dispatch::Settled::Result(v5::Result {
                        outcome: Some(v5::result::Outcome::Success(payload)),
                        ..
                    }) => payload.payload,
                    other => panic!(
                        "expected success for {op_name}, got {:?}",
                        std::mem::discriminant(&other)
                    ),
                }
            }
        };

        // Cold Location pending request lists and location.get complete immediately with zero starvation.
        let forms_bytes = invoke_ok(
            "form.request.list",
            "req-forms",
            location_scope.clone(),
            v5::FormRequestListRequest {
                query: query.clone(),
            }
            .encode_to_vec(),
        )
        .await;
        let forms = v5::FormRequestListResult::decode(forms_bytes.as_slice()).unwrap();
        assert!(forms.data.items.is_empty());

        let perms_bytes = invoke_ok(
            "permission.request.list",
            "req-perms",
            location_scope.clone(),
            v5::PermissionRequestListRequest {
                query: query.clone(),
            }
            .encode_to_vec(),
        )
        .await;
        let perms = v5::PermissionRequestListResult::decode(perms_bytes.as_slice()).unwrap();
        assert!(perms.data.items.is_empty());

        let questions_bytes = invoke_ok(
            "question.request.list",
            "req-questions",
            location_scope.clone(),
            v5::QuestionRequestListRequest {
                query: query.clone(),
            }
            .encode_to_vec(),
        )
        .await;
        let questions = v5::QuestionRequestListResult::decode(questions_bytes.as_slice()).unwrap();
        assert!(questions.data.items.is_empty());

        let loc_bytes = invoke_ok(
            "location.get",
            "req-loc",
            location_scope.clone(),
            v5::LocationGetRequest { query }.encode_to_vec(),
        )
        .await;
        let loc = v5::LocationGetResult::decode(loc_bytes.as_slice()).unwrap();
        assert_eq!(convert::domain(&loc.data.directory).unwrap(), cold_lossless);

        let default_bytes = invoke_ok(
            "location.get",
            "req-default-loc",
            v5::Scope {
                target: Some(v5::scope::Target::Machine(v5::Empty {})),
            },
            v5::LocationGetRequest {
                query: v5::LocationQuery { location: None },
            }
            .encode_to_vec(),
        )
        .await;
        let default = v5::LocationGetResult::decode(default_bytes.as_slice()).unwrap();
        assert_eq!(
            convert::domain(&default.data.directory)
                .unwrap()
                .to_utf8()
                .unwrap(),
            std::env::current_dir().unwrap().to_str().unwrap()
        );

        // Cold Location is still not booted by the list/info reads.
        assert!(locations.cached().is_empty());

        release.send(()).unwrap();
        let initial = initializer.join().unwrap().unwrap();
        for waiter in waiters {
            let settled = ycoding_core::exec::timeout(Duration::from_secs(2), waiter)
                .await
                .expect("waiting Location RPC timed out after initializer release")
                .unwrap();
            assert!(matches!(
                settled,
                crate::dispatch::Settled::Result(v5::Result {
                    outcome: Some(v5::result::Outcome::Success(_)),
                    ..
                })
            ));
        }
        assert_eq!(locations.cached().len(), 1);
        drop(initial);
        locations.close().unwrap();
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn twenty_opened_and_closed_worktrees_retire_within_ten_minutes_while_active_project_stays_warm()
     {
        let (_store, locations, active_path) = fixture();
        let active_lease = locations.location(&active_path, None).unwrap();
        let root = std::env::temp_dir().join(format!(
            "ycoding-worktree-churn-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut worktrees = Vec::new();
        for index in 0..20 {
            let dir = root.join(format!("wt-{index:02}"));
            std::fs::create_dir_all(&dir).unwrap();
            let lossless: LosslessString = dir.to_str().unwrap().into();
            let lease = locations.location(&lossless, None).unwrap();
            drop(lease);
            worktrees.push(dir);
        }
        assert_eq!(locations.cached().len(), 21);
        let released = Instant::now();
        assert_eq!(
            locations
                .evict_idle(released + Duration::from_secs(601))
                .unwrap(),
            20,
            "all 20 closed worktrees must retire after the 10-minute light metadata deadline"
        );
        assert_eq!(locations.cached().len(), 1);
        drop(active_lease);
        locations.close().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
}
