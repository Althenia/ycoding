use super::{
    data_housekeeping,
    execution::Execution,
    history_pruning::free_bytes,
    retention::Settings,
    runner::{Clock, WallClock},
};
use crate::{
    platform::{filesystem, git},
    resources::{config::Roots, tool_output_store},
};
use futures_util::FutureExt;
use std::{
    io,
    ops::Bound,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use ycoding_schema::{LosslessString, session};
use ycoding_store::{
    Client, KeyPart, TableSpec, analytics,
    backup::Status,
    model_incident,
    project::DirectoryTable,
    session::{
        CLEANUP_BATCH, CLEANUP_ROWS, CleanupCursor, Projection, SessionTable, cleanup_batch,
        cleanup_sessions, delete_expired_external_invocations, delete_expired_facts,
        delete_expired_quota_samples, has_cleanup_rows, has_expired_external_invocations,
        has_expired_facts, has_expired_quota_samples,
    },
    tuple_key,
};

const DAY_MS: i64 = 86_400_000;
pub const INTERVAL_MS: u64 = 3_600_000;
static OWNER: AtomicBool = AtomicBool::new(false);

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
                    .submit_background(move |tx| delete_expired_facts(tx, cutoff))?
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
                    .submit_background(move |tx| model_incident::delete_expired(tx, cutoff))?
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
            loop {
                let removed = self
                    .client
                    .submit_background(move |tx| delete_expired_external_invocations(tx, cutoff))?
                    .await?;
                deleted += removed;
                if removed < CLEANUP_ROWS {
                    break;
                }
                crate::exec::yield_now().await;
            }
        }
        Ok(deleted)
    }
    pub async fn quota_samples(&self) -> Result<usize, Error> {
        let cutoff = self.cutoff((self.settings)().usage_days);
        let mut deleted = 0;
        if self.has_expired(cutoff, has_expired_quota_samples).await? && self.backup_ready().await?
        {
            loop {
                let removed = self
                    .client
                    .submit_background(move |tx| delete_expired_quota_samples(tx, cutoff))?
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
        crate::exec::spawn_blocking(move || {
            let pending = client
                .snapshot()?
                .get::<analytics::DeliveryTable>(&[])?
                .is_some_and(|state| state.purge_all || !state.purges.is_empty());
            if pending {
                client
                    .analytics()
                    .map_err(Error::Analytics)?
                    .purge()
                    .map_err(Error::Analytics)?;
            }
            Ok::<_, Error>(())
        })
        .await
        .map_err(Error::Worker)?
    }
    pub async fn tool_outputs(&self) -> Result<usize, Error> {
        self.outputs
            .cleanup_with_retention(self.now(), self.retention_duration())
            .await
            .map_err(Error::Io)
    }
    pub async fn tasks(&self) -> Result<usize, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(0);
        };
        let cutoff = self.retention_cutoff();
        let active = (self.active)();
        let client = self.client.clone();
        crate::exec::spawn_blocking(move || {
            data_housekeeping::prune_tasks(&data, &client, &active, cutoff)
        })
        .await
        .map_err(Error::Worker)?
        .map_err(|_| Error::DataHousekeeping("tasks"))
    }
    pub async fn decision_follow(&self) -> Result<usize, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(0);
        };
        let cutoff = self.retention_cutoff();
        let active = (self.active)();
        let client = self.client.clone();
        crate::exec::spawn_blocking(move || {
            data_housekeeping::prune_decision_follow(&data, &client, &active, cutoff)
        })
        .await
        .map_err(Error::Worker)?
        .map_err(|_| Error::DataHousekeeping("decision_follow"))
    }
    pub async fn shell_outputs(&self) -> Result<usize, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(0);
        };
        let cutoff = self.retention_cutoff();
        let client = self.client.clone();
        crate::exec::spawn_blocking(move || {
            data_housekeeping::prune_shell_outputs(&data, &client, cutoff)
        })
        .await
        .map_err(Error::Worker)?
        .map_err(|_| Error::DataHousekeeping("shell_outputs"))
    }
    pub async fn snapshots(&self) -> Result<usize, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(0);
        };
        let cutoff = self.retention_cutoff();
        let loaded = (self.loaded_directories)();
        let client = self.client.clone();
        let git = self.git.clone();
        crate::exec::spawn_blocking(move || {
            data_housekeeping::prune_snapshots(&data, &client, &loaded, &git, cutoff)
        })
        .await
        .map_err(Error::Worker)?
        .map_err(|_| Error::DataHousekeeping("snapshots"))
    }
    pub async fn worktrees(&self) -> Result<usize, Error> {
        let Some(data) = self.data_directory.clone() else {
            return Ok(0);
        };
        let cutoff = self.retention_cutoff();
        let client = self.client.clone();
        let loaded = self.loaded_directories.clone();
        let git = self.git.clone();
        let sweep = crate::exec::spawn_blocking(move || {
            data_housekeeping::prune_worktrees(&data, &client, &loaded, &git, cutoff)
        })
        .await
        .map_err(Error::Worker)?
        .map_err(|_| Error::DataHousekeeping("worktrees"))?;
        if !sweep.stale_copy_rows.is_empty()
            && data_housekeeping::has_table::<DirectoryTable>(&self.client)
        {
            let stale = sweep.stale_copy_rows;
            self.client
                .submit_background(move |tx| {
                    let mut session_dirs = Vec::new();
                    let mut after: Option<Vec<u8>> = None;
                    loop {
                        let page = tx.scan::<SessionTable>(
                            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                            Bound::Unbounded,
                            200,
                        )?;
                        let Some(last) = page.last() else {
                            break;
                        };
                        after = Some(SessionTable::primary_key(last));
                        for row in page {
                            if let Ok(directory) = row.directory.to_utf8() {
                                session_dirs.push(data_housekeeping::canonical_or_normalized(
                                    Path::new(&directory),
                                ));
                            }
                        }
                    }
                    for (project_id, raw_directory) in stale {
                        let dir_norm = raw_directory.to_utf8().ok().map(|directory| {
                            data_housekeeping::canonical_or_normalized(Path::new(&directory))
                        });
                        if dir_norm.as_ref().is_some_and(|dir| {
                            session_dirs
                                .iter()
                                .any(|session_dir| filesystem::contains(dir, session_dir))
                        }) {
                            continue;
                        }
                        let row_key = tuple_key(&[
                            KeyPart::String(&project_id),
                            KeyPart::String(&raw_directory),
                        ]);
                        let Some(row) = tx.get::<DirectoryTable>(&row_key)? else {
                            continue;
                        };
                        if row.type_.as_ref().and_then(LosslessString::as_str) == Some("copy")
                            && row.strategy.as_ref().and_then(LosslessString::as_str)
                                == Some("git_worktree")
                        {
                            tx.delete::<DirectoryTable>(&row_key)?;
                        }
                    }
                    Ok(())
                })?
                .await?;
        }
        Ok(sweep.removed)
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
                let sessions = cleanup_sessions(&snapshot, cutoff, after.as_ref())?;
                let len = sessions.len();
                let last = sessions.last().cloned();
                let mut candidates = Vec::new();
                for session in sessions {
                    if has_cleanup_rows(&snapshot, &session, projection)? {
                        candidates.push(session);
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
                    let (batch, next) = self
                        .client
                        .submit_background(move |tx| {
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
                        .await?;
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
                    Kind::ToolOutputs => sweep.tool_outputs = count,
                    Kind::HarnessComparisons => sweep.harness_comparisons = count,
                    Kind::Tasks => sweep.tasks = count,
                    Kind::DecisionFollow => sweep.decision_follow = count,
                    Kind::ShellOutputs => sweep.shell_outputs = count,
                    Kind::Worktrees => sweep.worktrees = count,
                    Kind::Snapshots => sweep.snapshots = count,
                    Kind::ComputerHistory => sweep.computer_history = count,
                },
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

#[derive(Debug, Clone, Copy)]
pub enum Kind {
    ContextExclusions,
    FileChanges,
    Usage,
    UsageFacts,
    QuotaSamples,
    Incidents,
    ExternalInvocations,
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
    pub const ALL: [Self; 15] = [
        Self::ContextExclusions,
        Self::FileChanges,
        Self::Usage,
        Self::UsageFacts,
        Self::QuotaSamples,
        Self::Incidents,
        Self::ExternalInvocations,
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
            if ready.send(sweep).is_err() {
                return Ok(());
            }
            let mut tasks = crate::exec::JoinSet::new();
            for kind in Kind::ALL {
                let cleanups = cleanups.clone();
                let stopped = stopped.clone();
                tasks.spawn(async move {
                    loop {
                        if *stopped.borrow() || stopped.has_changed().is_err() {
                            return;
                        }
                        futures_util::select_biased! {
                            _ = stopped.changed().fuse() => return,
                            () = cleanups.clock.sleep(INTERVAL_MS).fuse() => {},
                        }
                        if *stopped.borrow() {
                            return;
                        }
                        if let Err(error) = cleanups.run(kind).await {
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
