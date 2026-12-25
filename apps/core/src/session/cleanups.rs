use super::{
    data_housekeeping,
    execution::Execution,
    history_pruning::free_bytes,
    retention::Settings,
    runner::{Clock, WallClock},
};
use crate::{
    platform::git,
    resources::{config::Roots, tool_output_store},
    skip,
    telemetry::Purge,
};
use futures_util::FutureExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    ops::Bound,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use ycoding_schema::session;
use ycoding_store::{
    Client, analytics,
    backup::Status,
    model_incident,
    session::{
        CLEANUP_BATCH, CLEANUP_ROWS, CLEANUP_SCAN_BUDGET, CleanupCursor, CleanupSession,
        Projection, SessionTable, captured, cleanup_batch,
        delete_expired_external_invocations_batch, delete_expired_facts,
        delete_expired_quota_samples, has_cleanup_rows, has_expired_external_invocations,
        has_expired_facts, has_expired_quota_samples, retire_orphan,
    },
};

const DAY_MS: i64 = 86_400_000;
pub const INTERVAL_MS: u64 = 3_600_000;
const STAGE: &str = "session cleanup";
static OWNER: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct DirectoryState {
    users: BTreeMap<PathBuf, usize>,
    removing: BTreeSet<PathBuf>,
}

#[derive(Clone, Default)]
pub struct DirectoryLeases(Arc<Mutex<DirectoryState>>);

pub struct DirectoryLease {
    owner: DirectoryLeases,
    path: PathBuf,
    exclusive: bool,
}

impl DirectoryLeases {
    pub fn load(&self, directory: &Path) -> io::Result<DirectoryLease> {
        let path = data_housekeeping::resolved_reference(directory)?;
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if path.ancestors().any(|root| state.removing.contains(root)) {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        *state.users.entry(path.clone()).or_default() += 1;
        Ok(DirectoryLease {
            owner: self.clone(),
            path,
            exclusive: false,
        })
    }

    pub fn loaded(&self) -> Vec<PathBuf> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .users
            .keys()
            .cloned()
            .collect()
    }

    pub fn try_remove(&self, root: &Path) -> Option<DirectoryLease> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state
            .users
            .range::<Path, _>((Bound::Included(root), Bound::Unbounded))
            .next()
            .is_some_and(|(path, _)| path.starts_with(root))
            || state
                .removing
                .iter()
                .any(|path| root.starts_with(path) || path.starts_with(root))
        {
            return None;
        }
        state.removing.insert(root.to_owned());
        Some(DirectoryLease {
            owner: self.clone(),
            path: root.to_owned(),
            exclusive: true,
        })
    }
}

impl Drop for DirectoryLease {
    fn drop(&mut self) {
        let mut state = self.owner.0.lock().unwrap_or_else(PoisonError::into_inner);
        if self.exclusive {
            state.removing.remove(&self.path);
            return;
        }
        if let Some(count) = state.users.get_mut(&self.path) {
            *count -= 1;
            if *count == 0 {
                state.users.remove(&self.path);
            }
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Store(ycoding_store::Error),
    Analytics(analytics::Error),
    Io(io::Error),
    Worker(crate::exec::TaskError),
    HarnessComparisons,
    DataHousekeeping(&'static str),
    AlreadyStarted,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Session cleanup: {self:?}")
    }
}
impl std::error::Error for Error {}
impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Store(error)
    }
}

#[derive(Clone)]
pub struct Cleanups {
    client: Client,
    outputs: Arc<tool_output_store::Store>,
    clock: Arc<dyn Clock>,
    active: Arc<dyn Fn() -> Vec<session::Id> + Send + Sync>,
    settings: Arc<dyn Fn() -> Settings + Send + Sync>,
    data_directory: Option<PathBuf>,
    git: Arc<git::Service>,
    loaded_directories: Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    snapshot_references: data_housekeeping::ReferenceScanner,
    worktrees: data_housekeeping::Worktrees,
    pass_time: Duration,
    stop: Option<see::sync::Receiver<bool>>,
}
impl Cleanups {
    pub fn new(
        client: Client,
        outputs: Arc<tool_output_store::Store>,
        clock: Arc<dyn Clock>,
        active: Arc<dyn Fn() -> Vec<session::Id> + Send + Sync>,
        settings: Arc<dyn Fn() -> Settings + Send + Sync>,
    ) -> Self {
        Self {
            client,
            outputs,
            clock,
            active,
            settings,
            data_directory: None,
            git: Arc::new(git::Service::new(16 * 1024 * 1024)),
            loaded_directories: Arc::new(Vec::new),
            snapshot_references: data_housekeeping::ReferenceScanner::default(),
            worktrees: data_housekeeping::Worktrees::default(),
            pass_time: data_housekeeping::PASS_TIME,
            stop: None,
        }
    }
    pub fn process(
        client: Client,
        roots: &Roots,
        settings: Arc<dyn Fn() -> Settings + Send + Sync>,
    ) -> Self {
        Self::new(
            client,
            Arc::new(tool_output_store::Store::new(roots)),
            Arc::new(WallClock),
            Arc::new(|| Execution::global().map_or_else(Vec::new, Execution::active)),
            settings,
        )
        .with_data_directory(roots.data.clone())
    }
    pub fn with_data_directory(mut self, data: PathBuf) -> Self {
        self.data_directory = Some(data);
        self
    }
    pub fn with_git(mut self, git: Arc<git::Service>) -> Self {
        self.git = git;
        self
    }
    pub fn with_loaded_directories(
        mut self,
        loaded: Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    ) -> Self {
        self.loaded_directories = loaded;
        self
    }
    pub fn with_directory_leases(mut self, leases: DirectoryLeases) -> Self {
        self.worktrees.leases = leases;
        self
    }
    pub fn with_pass_time(mut self, time: Duration) -> Self {
        self.pass_time = time;
        self
    }
    fn loaded(&self) -> Vec<PathBuf> {
        let mut directories = self.worktrees.leases.loaded();
        directories.extend((self.loaded_directories)());
        directories
    }
    pub async fn context_exclusions(&self) -> Result<usize, Error> {
        self.projections(Projection::Exclusions).await
    }
    pub async fn file_changes(&self) -> Result<usize, Error> {
        self.projections(Projection::Files).await
    }
    pub async fn usage(&self) -> Result<usize, Error> {
        let deleted = self.projections(Projection::Usage).await?;
        self.purge_pending().await?;
        Ok(deleted)
    }
    async fn has_expired(
        &self,
        cutoff: i64,
        probe: fn(&ycoding_store::Snapshot, i64) -> Result<bool, ycoding_store::Error>,
    ) -> Result<bool, Error> {
        let client = self.client.clone();
        Ok(
            crate::exec::spawn_blocking(move || probe(&client.snapshot()?, cutoff))
                .await
                .map_err(Error::Worker)??,
        )
    }
    pub async fn usage_facts(&self) -> Result<usize, Error> {
        let cutoff = self.cutoff((self.settings)().usage_days);
        let mut deleted = 0;
        if self.has_expired(cutoff, has_expired_facts).await? && self.backup_ready().await? {
            loop {
                let removed = self
                    .client
                    .submit_reclaim(move |tx| delete_expired_facts(tx, cutoff))?
                    .await?;
                deleted += removed;
                if removed < CLEANUP_ROWS {
                    break;
                }
                crate::exec::yield_now().await;
            }
        }
        if deleted > 0 {
            self.purge_pending().await?;
        }
        Ok(deleted)
    }
    pub async fn incidents(&self) -> Result<usize, Error> {
        let cutoff = self.cutoff((self.settings)().incident_days);
        let mut deleted = 0;
        if self
            .has_expired(cutoff, model_incident::has_expired)
            .await?
            && self.backup_ready().await?
        {
            loop {
                let removed = self
                    .client
                    .submit_reclaim(move |tx| model_incident::delete_expired(tx, cutoff))?
                    .await?;
                deleted += removed;
                if removed < model_incident::CLEANUP_ROWS {
                    break;
                }
                crate::exec::yield_now().await;
            }
        }
        Ok(deleted)
    }
    pub async fn external_invocations(&self) -> Result<usize, Error> {
        let cutoff = self.cutoff((self.settings)().records_days);
        let mut deleted = 0;
        if self
            .has_expired(cutoff, has_expired_external_invocations)
            .await?
            && self.backup_ready().await?
        {
            let mut cursor: Option<Vec<u8>> = None;
            loop {
                let after = cursor.take();
                let batch = self
                    .client
                    .submit_reclaim(move |tx| {
                        delete_expired_external_invocations_batch(
                            tx,
                            cutoff,
                            after.as_deref(),
                            CLEANUP_SCAN_BUDGET,
                        )
                    })?
                    .await?;
                deleted += batch.deleted;
                cursor = batch.cursor;
                if cursor.is_none() {
                    break;
                }
                crate::exec::yield_now().await;
            }
        }
        Ok(deleted)
    }
    pub async fn captured_writes(&self) -> Result<usize, Error> {
        let mut found = 0;
        loop {
            let client = self.client.clone();
            let orphans = crate::exec::spawn_blocking(move || {
                captured::orphans(&client.snapshot()?, CLEANUP_BATCH)
            })
            .await
            .map_err(Error::Worker)??;
            if orphans.is_empty() {
                return Ok(found);
            }
            found += orphans.len();
            self.client
                .submit_reclaim(move |tx| {
                    for session in &orphans {
                        retire_orphan(tx, session)?;
                    }
                    Ok(())
                })?
                .await?;
            super::removal::purge(&self.client).await?;
        }
    }
    pub async fn quota_samples(&self) -> Result<usize, Error> {
        let cutoff = self.cutoff((self.settings)().usage_days);
        let mut deleted = 0;
        if self.has_expired(cutoff, has_expired_quota_samples).await? && self.backup_ready().await?
        {
            loop {
                let removed = self
                    .client
                    .submit_reclaim(move |tx| delete_expired_quota_samples(tx, cutoff))?
                    .await?;
                deleted += removed;
                if removed < CLEANUP_ROWS {
                    break;
                }
                crate::exec::yield_now().await;
            }
        }
        if deleted > 0 {
            self.purge_pending().await?;
        }
        Ok(deleted)
    }
    async fn purge_pending(&self) -> Result<(), Error> {
        let client = self.client.clone();
        let handle = crate::exec::spawn_blocking(move || -> Result<_, Error> {
            let pending = client
                .snapshot()?
                .get::<analytics::DeliveryTable>(&[])?
                .is_some_and(|state| state.purge_all || !state.purges.is_empty());
            pending
                .then(|| client.analytics().map_err(Error::Analytics))
                .transpose()
        })
        .await
        .map_err(Error::Worker)??;
        let Some(handle) = handle else {
            return Ok(());
        };
        self.stop
            .clone()
            .map_or(Purge::Brief, Purge::Until)
            .run(handle)
            .await
            .map_err(Error::Worker)?
            .map_err(Error::Analytics)
    }
    pub async fn tool_outputs(&self) -> Result<usize, Error> {
        self.outputs
            .cleanup_with_retention(self.now(), self.retention_duration())
            .await
            .map_err(Error::Io)
    }
    async fn data_cleanup<T: Default + Send + 'static>(
        &self,
        name: &'static str,
        cleanup: impl FnOnce(&Self, &Path, SystemTime, &data_housekeeping::Pass) -> io::Result<T>
        + Send
        + 'static,
    ) -> Result<T, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(T::default());
        };
        let cleanups = self.clone();
        let cancel = crate::exec::CancellationToken::new();
        let _guard = cancel.clone().drop_guard();
        crate::exec::spawn_blocking(move || {
            let pass = data_housekeeping::Pass::new(cancel, cleanups.pass_time);
            cleanup(&cleanups, &data, cleanups.retention_cutoff(), &pass)
        })
        .await
        .map_err(Error::Worker)?
        .map_err(|_| Error::DataHousekeeping(name))
    }
    pub async fn tasks(&self) -> Result<usize, Error> {
        self.data_cleanup("tasks", |this, data, cutoff, pass| {
            data_housekeeping::prune_tasks(data, &this.client, &(this.active)(), cutoff, pass)
        })
        .await
    }
    pub async fn decision_follow(&self) -> Result<usize, Error> {
        self.data_cleanup("decision_follow", |this, data, cutoff, pass| {
            data_housekeeping::prune_decision_follow(
                data,
                &this.client,
                &(this.active)(),
                cutoff,
                pass,
            )
        })
        .await
    }
    pub async fn shell_outputs(&self) -> Result<usize, Error> {
        self.data_cleanup("shell_outputs", |this, data, cutoff, pass| {
            data_housekeeping::prune_shell_outputs(data, &this.client, cutoff, pass)
        })
        .await
    }
    pub async fn snapshots(&self) -> Result<usize, Error> {
        self.data_cleanup("snapshots", |this, data, cutoff, pass| {
            data_housekeeping::prune_snapshots(
                data,
                &this.client,
                &this.snapshot_references,
                &this.loaded(),
                cutoff,
                pass,
            )
        })
        .await
    }
    pub async fn worktrees(&self) -> Result<usize, Error> {
        self.data_cleanup("worktrees", |this, data, cutoff, pass| {
            data_housekeeping::prune_worktrees(
                data,
                &this.client,
                &|| this.loaded(),
                &this.worktrees,
                &this.git,
                cutoff,
                pass,
            )
        })
        .await
    }
    pub async fn computer_history(&self) -> Result<usize, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(0);
        };
        let now = self.now();
        crate::exec::spawn_blocking(move || {
            crate::platform::computer::history::prune_at(
                &data.join(crate::platform::computer::history::DIRECTORY_NAME),
                now,
            )
        })
        .await
        .map_err(Error::Worker)?
        .map_err(|_| Error::DataHousekeeping("computer_history"))
    }
    async fn harness_comparisons(&self) -> Result<usize, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(0);
        };
        let now = self.now();
        crate::exec::spawn_blocking(move || crate::harness::prune_comparisons(&data, now))
            .await
            .map_err(|_| Error::HarnessComparisons)?
            .map_err(|_| Error::HarnessComparisons)
    }
    fn retention_duration(&self) -> Duration {
        let days = (self.settings)().days.max(1) as u64;
        Duration::from_secs(days.saturating_mul(86_400))
    }
    fn retention_cutoff(&self) -> SystemTime {
        self.now()
            .checked_sub(self.retention_duration())
            .unwrap_or(SystemTime::UNIX_EPOCH)
    }
    fn now(&self) -> SystemTime {
        let now = self.clock.now();
        if now >= 0 {
            SystemTime::UNIX_EPOCH + Duration::from_millis(now as u64)
        } else {
            SystemTime::UNIX_EPOCH - Duration::from_millis(now.unsigned_abs())
        }
    }
    fn cutoff(&self, days: i64) -> i64 {
        self.clock.now().saturating_sub(days.saturating_mul(DAY_MS))
    }
    async fn backup_ready(&self) -> Result<bool, Error> {
        let client = self.client.clone();
        let now = self.clock.now();
        let started = std::time::Instant::now();
        let status = crate::exec::spawn_blocking(move || client.prepare_pruning(now, free_bytes))
            .await
            .map_err(Error::Worker)??;
        tracing::info!(
            duration_ms = started.elapsed().as_millis() as u64,
            ready = matches!(status, Status::Ready),
            "pruning backup preparation"
        );
        match status {
            Status::Ready => Ok(true),
            Status::Blocked { notice } => {
                if let Some(reason) = notice {
                    tracing::warn!(%reason, "Session usage cleanup paused: verified backup unavailable");
                }
                Ok(false)
            }
        }
    }
    async fn projections(&self, projection: Projection) -> Result<usize, Error> {
        let cutoff = self.cutoff((self.settings)().records_days);
        let initial: Vec<_> = (self.active)()
            .into_iter()
            .map(|id| id.as_lossless().clone())
            .collect();
        let mut backup = false;
        let mut after = None;
        let mut deleted = 0;
        loop {
            let client = self.client.clone();
            let (len, last, candidates) = crate::exec::spawn_blocking(move || {
                let snapshot = client.snapshot()?;
                let sessions = readable_sessions(&snapshot, cutoff, after.as_ref())?;
                let len = sessions.len();
                let last = sessions.last().cloned();
                let mut candidates = Vec::new();
                for session in sessions {
                    match has_cleanup_rows(&snapshot, &session, projection) {
                        Ok(true) => candidates.push(session),
                        Ok(false) => {}
                        Err(error) => unreadable(&session, error)?,
                    }
                }
                Ok::<_, ycoding_store::Error>((len, last, candidates))
            })
            .await
            .map_err(Error::Worker)??;
            for session in &candidates {
                if !backup {
                    if !self.backup_ready().await? {
                        return Ok(deleted);
                    }
                    backup = true;
                }
                let mut cursor = CleanupCursor::default();
                loop {
                    let client = self.client.clone();
                    let snapshot = crate::exec::spawn_blocking(move || client.snapshot())
                        .await
                        .map_err(Error::Worker)??;
                    let initial = initial.clone();
                    let active = self.active.clone();
                    let target = session.clone();
                    let settled = self
                        .client
                        .submit_reclaim(move |tx| {
                            let mut exempt = initial;
                            exempt.extend(active().into_iter().map(|id| id.as_lossless().clone()));
                            let batch = cleanup_batch(
                                tx,
                                &snapshot,
                                &target,
                                cutoff,
                                &exempt,
                                projection,
                                &mut cursor,
                            )?;
                            drop(snapshot);
                            Ok((batch, cursor))
                        })?
                        .await;
                    let (batch, next) = match settled {
                        Ok(settled) => settled,
                        Err(error) => {
                            unreadable(session, error)?;
                            break;
                        }
                    };
                    deleted += match projection {
                        Projection::Exclusions => batch.deleted.exclusions,
                        Projection::Files => batch.deleted.files,
                        Projection::Usage => batch.deleted.requests,
                    };
                    if batch.finished {
                        break;
                    }
                    cursor = next;
                    crate::exec::yield_now().await;
                }
                crate::exec::yield_now().await;
            }
            if len < CLEANUP_BATCH {
                return Ok(deleted);
            }
            after = last;
        }
    }
    pub async fn sweep(&self) -> Sweep {
        let mut sweep = Sweep::default();
        for kind in Kind::ALL {
            match self.run(kind).await {
                Ok(count) => match kind {
                    Kind::ContextExclusions => sweep.context_exclusions = count,
                    Kind::FileChanges => sweep.file_changes = count,
                    Kind::Usage => sweep.requests = count,
                    Kind::UsageFacts => sweep.facts = count,
                    Kind::QuotaSamples => sweep.quota_samples = count,
                    Kind::Incidents => sweep.incidents = count,
                    Kind::ExternalInvocations => sweep.external_invocations = count,
                    Kind::CapturedWrites => sweep.captured_writes = count,
                    Kind::ToolOutputs => sweep.tool_outputs = count,
                    Kind::HarnessComparisons => sweep.harness_comparisons = count,
                    Kind::Tasks => sweep.tasks = count,
                    Kind::DecisionFollow => sweep.decision_follow = count,
                    Kind::ShellOutputs => sweep.shell_outputs = count,
                    Kind::Worktrees => sweep.worktrees = count,
                    Kind::Snapshots => sweep.snapshots = count,
                    Kind::ComputerHistory => sweep.computer_history = count,
                },
                Err(Error::Store(error)) if !error.stops_start() => {
                    skip::report(STAGE, kind.name(), skip::UNREADABLE);
                }
                Err(error) => {
                    eprintln!("Session maintenance {kind:?} failed: {error}");
                    sweep.failures.push((kind, error));
                }
            }
        }
        sweep
    }
    async fn run(&self, kind: Kind) -> Result<usize, Error> {
        match kind {
            Kind::ContextExclusions => self.context_exclusions().await,
            Kind::FileChanges => self.file_changes().await,
            Kind::Usage => self.usage().await,
            Kind::UsageFacts => self.usage_facts().await,
            Kind::QuotaSamples => self.quota_samples().await,
            Kind::Incidents => self.incidents().await,
            Kind::ExternalInvocations => self.external_invocations().await,
            Kind::CapturedWrites => self.captured_writes().await,
            Kind::ToolOutputs => self.tool_outputs().await,
            Kind::HarnessComparisons => self.harness_comparisons().await,
            Kind::Tasks => self.tasks().await,
            Kind::DecisionFollow => self.decision_follow().await,
            Kind::ShellOutputs => self.shell_outputs().await,
            Kind::Worktrees => self.worktrees().await,
            Kind::Snapshots => self.snapshots().await,
            Kind::ComputerHistory => self.computer_history().await,
        }
    }
}

fn unreadable(
    session: &CleanupSession,
    error: ycoding_store::Error,
) -> Result<(), ycoding_store::Error> {
    if error.stops_start() {
        return Err(error);
    }
    skip::report(
        STAGE,
        session.id.as_str().unwrap_or("unknown"),
        skip::UNREADABLE,
    );
    Ok(())
}

fn readable_sessions(
    snapshot: &ycoding_store::Snapshot,
    cutoff: i64,
    after: Option<&CleanupSession>,
) -> Result<Vec<CleanupSession>, ycoding_store::Error> {
    let mut candidates = Vec::new();
    let mut key = None;
    loop {
        let page = skip::page::<SessionTable>(snapshot, key.as_deref(), CLEANUP_BATCH, STAGE)?;
        candidates.extend(
            page.records
                .into_iter()
                .filter(|row| row.time_updated < cutoff)
                .map(|row| CleanupSession {
                    updated: row.time_updated,
                    id: row.id,
                })
                .filter(|candidate| after.is_none_or(|after| candidate > after)),
        );
        candidates.sort();
        candidates.truncate(CLEANUP_BATCH);
        let Some(next) = page.next else {
            return Ok(candidates);
        };
        key = Some(next);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    ContextExclusions,
    FileChanges,
    Usage,
    UsageFacts,
    QuotaSamples,
    Incidents,
    ExternalInvocations,
    CapturedWrites,
    ToolOutputs,
    HarnessComparisons,
    Tasks,
    DecisionFollow,
    ShellOutputs,
    Worktrees,
    Snapshots,
    ComputerHistory,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::ContextExclusions => "context exclusions",
            Self::FileChanges => "file changes",
            Self::Usage => "usage",
            Self::UsageFacts => "usage facts",
            Self::QuotaSamples => "quota samples",
            Self::Incidents => "incidents",
            Self::ExternalInvocations => "external invocations",
            Self::CapturedWrites => "captured writes",
            Self::ToolOutputs => "tool outputs",
            Self::HarnessComparisons => "harness comparisons",
            Self::Tasks => "tasks",
            Self::DecisionFollow => "decision follow",
            Self::ShellOutputs => "shell outputs",
            Self::Worktrees => "worktrees",
            Self::Snapshots => "snapshots",
            Self::ComputerHistory => "computer history",
        }
    }
    pub const ALL: [Self; 16] = [
        Self::ContextExclusions,
        Self::FileChanges,
        Self::Usage,
        Self::UsageFacts,
        Self::QuotaSamples,
        Self::Incidents,
        Self::ExternalInvocations,
        Self::CapturedWrites,
        Self::ToolOutputs,
        Self::HarnessComparisons,
        Self::Tasks,
        Self::DecisionFollow,
        Self::ShellOutputs,
        Self::Worktrees,
        Self::Snapshots,
        Self::ComputerHistory,
    ];
}
#[derive(Debug, Default)]
pub struct Sweep {
    pub context_exclusions: usize,
    pub file_changes: usize,
    pub requests: usize,
    pub facts: usize,
    pub quota_samples: usize,
    pub incidents: usize,
    pub external_invocations: usize,
    pub captured_writes: usize,
    pub tool_outputs: usize,
    pub harness_comparisons: usize,
    pub tasks: usize,
    pub decision_follow: usize,
    pub shell_outputs: usize,
    pub worktrees: usize,
    pub snapshots: usize,
    pub computer_history: usize,
    pub failures: Vec<(Kind, Error)>,
}

pub struct Maintenance {
    startup: Sweep,
    stop: see::sync::Sender<bool>,
    worker: Option<crate::exec::TaskHandle<Result<(), Error>>>,
}
struct Lease;
impl Drop for Lease {
    fn drop(&mut self) {
        OWNER.store(false, Ordering::Release);
    }
}
impl Maintenance {
    pub async fn start(cleanups: Cleanups) -> Result<Self, Error> {
        OWNER
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::AlreadyStarted)?;
        let lease = Lease;
        let (stop, stopped) = see::sync::channel(false);
        let (ready, startup) = futures_channel::oneshot::channel();
        let worker = crate::exec::spawn(async move {
            let _lease = lease;
            let sweep = cleanups.sweep().await;
            let deferred = sweep
                .failures
                .iter()
                .filter(|(_, error)| matches!(error, Error::Analytics(analytics::Error::Deadline)))
                .map(|(kind, _)| *kind)
                .collect::<Vec<_>>();
            if ready.send(sweep).is_err() {
                return Ok(());
            }
            let mut tasks = crate::exec::JoinSet::new();
            for kind in Kind::ALL {
                let mut cleanups = cleanups.clone();
                cleanups.stop = Some(stopped.clone());
                let stopped = stopped.clone();
                let mut due = deferred.contains(&kind);
                tasks.spawn(async move {
                    loop {
                        if *stopped.borrow() || stopped.has_changed().is_err() {
                            return;
                        }
                        if !std::mem::take(&mut due) {
                            futures_util::select_biased! {
                                _ = stopped.changed().fuse() => return,
                                () = cleanups.clock.sleep(INTERVAL_MS).fuse() => {},
                            }
                        }
                        if *stopped.borrow() {
                            return;
                        }
                        if let Err(error) = cleanups.run(kind).await
                            && !*stopped.borrow()
                        {
                            eprintln!("Session maintenance {kind:?} failed: {error}");
                        }
                    }
                });
            }
            let mut failure = None;
            while let Some(result) = tasks.join_next().await {
                if let Err(error) = result {
                    eprintln!("Session maintenance worker failed: {error}");
                    failure.get_or_insert(Error::Worker(error));
                }
            }
            failure.map_or(Ok(()), Err)
        });
        let startup = match startup.await {
            Ok(startup) => startup,
            Err(_) => {
                return match worker.await {
                    Err(error) => Err(Error::Worker(error)),
                    Ok(Err(error)) => Err(error),
                    Ok(Ok(())) => Err(Error::AlreadyStarted),
                };
            }
        };
        Ok(Self {
            startup,
            stop,
            worker: Some(worker),
        })
    }
    pub fn startup(&self) -> &Sweep {
        &self.startup
    }
    pub async fn close(&mut self) -> Result<(), Error> {
        let _ = self.stop.send_replace(true);
        if let Some(worker) = self.worker.as_mut() {
            let result = worker.await.map_err(Error::Worker);
            self.worker.take();
            result??;
        }
        Ok(())
    }
}
impl Drop for Maintenance {
    fn drop(&mut self) {
        let _ = self.stop.send_replace(true);
    }
}
