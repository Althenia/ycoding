use super::{unavailable, view_consumers::ViewConsumers};
use crate::dispatch::Failure;
use futures_channel::oneshot;
use futures_util::FutureExt as _;
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    future::Future,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_core::exec::WorkerThread;

const MAX_COMPOSITIONS: usize = 64;
const JOIN_BUDGET: Duration = Duration::from_secs(30);
const STOP_RESERVE: Duration = Duration::from_secs(15);
const REPORT_GRACE: Duration = Duration::from_secs(2);

fn report_deadline(stop_expires: Option<Instant>, now: Instant) -> Instant {
    stop_expires
        .unwrap_or(now + crate::liveness::SHUTDOWN_DEADLINE)
        .checked_sub(STOP_RESERVE + REPORT_GRACE)
        .unwrap_or(now)
}

fn current_report_deadline() -> Instant {
    report_deadline(
        crate::liveness::Deadline::process().expires(),
        Instant::now(),
    )
}

type CompositionJob = Box<dyn FnOnce() + Send + 'static>;
type Erased = std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

struct Inbox(async_channel::Receiver<CompositionJob>);

impl Inbox {
    async fn recv(&self) -> Result<CompositionJob, async_channel::RecvError> {
        self.0.recv().await
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

#[derive(Clone)]
struct CompositionHandle {
    jobs: async_channel::Sender<CompositionJob>,
    admission: Arc<std::sync::atomic::AtomicUsize>,
}

struct Permit(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// Owns a lifetime-erased `block_on` future. It drops the future before it signals the waiting
/// caller on every path (completion, a cancelled task, or a job dropped unrun), so the caller's
/// borrowed frame always outlives the future.
struct Completion {
    future: Option<Erased>,
    done: std::sync::mpsc::SyncSender<()>,
}

impl Completion {
    async fn run(mut self) {
        if let Some(future) = self.future.as_mut() {
            future.await;
        }
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        drop(self.future.take());
        let _ = self.done.send(());
    }
}

impl CompositionHandle {
    fn block_on<F>(&self, future: F) -> Result<F::Output, Failure>
    where
        F: Future + Send,
        F::Output: Send,
    {
        let admission = self.admission.clone();
        if admission
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_COMPOSITIONS).then_some(n + 1)
            })
            .is_err()
        {
            return Err(unavailable("composition overloaded"));
        }
        let permit = Permit(admission);
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let mut outcome: Option<std::thread::Result<F::Output>> = None;
        let outcome_ptr = (&mut outcome as *mut Option<std::thread::Result<F::Output>>) as usize;
        let boxed: std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> = Box::pin(async move {
            let value = std::panic::AssertUnwindSafe(future).catch_unwind().await;
            unsafe {
                *(outcome_ptr as *mut Option<std::thread::Result<F::Output>>) = Some(value);
            }
        });
        // SAFETY: `Completion` drops the future before it signals `done_rx` on every path, and
        // this frame returns only after that signal or after the sender is gone with the
        // future, so the erased borrows never outlive `future` and `outcome`.
        let erased: Erased = unsafe { std::mem::transmute(boxed) };
        let completion = Completion {
            future: Some(erased),
            done: done_tx,
        };
        let job: CompositionJob = Box::new(move || {
            compio::runtime::spawn(async move {
                let _permit = permit;
                completion.run().await;
            })
            .detach();
        });
        if let Err(rejected) = self.jobs.try_send(job) {
            drop(rejected);
            let _ = done_rx.recv();
            return Err(unavailable("composition runtime"));
        }
        match done_rx.recv() {
            Ok(()) => match outcome {
                Some(Ok(value)) => Ok(value),
                Some(Err(_)) => Err(unavailable("composition task")),
                None => Err(unavailable("composition runtime")),
            },
            Err(_) => Err(unavailable("composition runtime")),
        }
    }
}

type Owner = (oneshot::Sender<()>, WorkerThread<Result<(), Failure>>);

pub(super) struct Composition {
    handle: CompositionHandle,
    closed: AtomicBool,
    owner: Mutex<Option<Owner>>,
    reports: Arc<Mutex<Option<Maintainer>>>,
    inputs: Arc<Mutex<Option<Inputs>>>,
    wake: Wake,
    consumers: Arc<Mutex<Option<ViewConsumers>>>,
    observation: Mutex<Option<ycoding_core::ycoding_store::Observation>>,
    quota_observations: Mutex<Vec<ycoding_core::resources::model::quota::QuotaObservation>>,
    ready: Option<watch::Receiver<bool>>,
}

struct Reports {
    client: ycoding_core::ycoding_store::Client,
    directory: std::path::PathBuf,
    ready: Option<watch::Receiver<bool>>,
    operational_version: Option<String>,
}

#[derive(Clone)]
pub(super) struct Wake {
    usage_published: watch::Sender<()>,
    quota_published: watch::Sender<()>,
    sender: std::sync::mpsc::SyncSender<()>,
    mirror: std::sync::mpsc::SyncSender<()>,
    presentations: std::sync::mpsc::SyncSender<()>,
    quota: std::sync::mpsc::SyncSender<()>,
    stopped: Arc<AtomicBool>,
    shutdown: Arc<WaitQueue>,
    analytics_starting: Arc<AtomicBool>,
    analytics: Arc<std::sync::OnceLock<ycoding_core::ycoding_store::analytics::Shutdown>>,
}

impl Wake {
    fn finish_analytics_startup(&self) {
        if self.analytics_starting.swap(false, Ordering::AcqRel) {
            self.usage_published.send_modify(|_| {});
        }
    }

    #[cfg(test)]
    pub(super) fn analytics_retired(&self) -> bool {
        self.analytics
            .get()
            .is_some_and(|signal| signal.wait_retired(Duration::ZERO))
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.finish_analytics_startup();
        self.shutdown.wake_all();
        let _ = self.sender.try_send(());
        let _ = self.mirror.try_send(());
        let _ = self.presentations.try_send(());
        let _ = self.quota.try_send(());
        if let Some(signal) = self.analytics.get() {
            signal.stop();
        }
    }

    pub fn notify(&self) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        self.notify_mirror();
        self.notify_quota();
        self.notify_usage()
    }

    pub(super) fn notify_quota(&self) {
        if !self.stopped.load(Ordering::Acquire) {
            let _ = self.quota.try_send(());
        }
    }

    fn notify_mirror(&self) {
        if !self.stopped.load(Ordering::Acquire) {
            let _ = self.mirror.try_send(());
        }
    }

    fn notify_usage(&self) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        !matches!(
            self.sender.try_send(()),
            Err(std::sync::mpsc::TrySendError::Disconnected(_))
        )
    }

    fn notify_presentations(&self) {
        if !self.stopped.load(Ordering::Acquire) {
            let _ = self.presentations.try_send(());
        }
    }
}

fn is_mirror_table(table: &str) -> bool {
    use ycoding_core::ycoding_store::{
        TableSpec, analytics, project, resources, session, usage_cells,
    };
    matches!(
        table,
        analytics::DeliveryTable::NAME
            | analytics::IntentTable::NAME
            | resources::RequestTable::NAME
            | resources::UsageAnalyticsRequestTable::NAME
            | resources::UsageTable::NAME
            | resources::ConsentTable::NAME
            | resources::LatencyTable::NAME
            | resources::ProviderQuotaSnapshotTable::NAME
            | resources::ProviderQuotaSampleTable::NAME
            | usage_cells::CellTable::NAME
            | usage_cells::LeafTable::NAME
            | usage_cells::SampleTable::NAME
            | usage_cells::UnpricedTable::NAME
            | usage_cells::BackfillTable::NAME
            | session::SessionTable::NAME
            | session::TaskTable::NAME
            | project::ProjectTable::NAME
    )
}

fn is_usage_table(table: &str) -> bool {
    use ycoding_core::ycoding_store::{TableSpec, analytics, resources};
    ycoding_core::usage_view::USAGE_SOURCE_TABLES.contains(&table)
        || matches!(
            table,
            analytics::DeliveryTable::NAME
                | analytics::facts::BackfillTable::NAME
                | resources::CredentialTable::NAME
        )
}

fn until_next_hour(now_ms: i64) -> std::time::Duration {
    let elapsed = now_ms.rem_euclid(3_600_000) as u64;
    let remaining = 3_600_000_u64.saturating_sub(elapsed).max(1_000);
    std::time::Duration::from_millis(remaining)
}

fn next_usage_wait(
    now_ms: i64,
    needs_retry: bool,
    provider_due: Option<std::time::Duration>,
) -> std::time::Duration {
    let overdue = provider_due.is_some_and(|due| due.is_zero());
    let mut wait = until_next_hour(now_ms);
    if needs_retry || overdue {
        wait = wait.min(std::time::Duration::from_secs(30));
    }
    provider_due
        .filter(|due| !due.is_zero())
        .map_or(wait, |due| wait.min(due))
}

#[derive(Clone)]
struct Inputs {
    views: ycoding_core::usage_view::Service,
    quota: ycoding_core::resources::model::quota::Service,
    locations: Arc<std::sync::OnceLock<crate::locations::WeakLocations>>,
}

impl Composition {
    #[cfg(test)]
    pub fn start() -> Result<Self, Failure> {
        Self::build(None)
    }
    #[cfg(test)]
    pub fn start_reports(
        client: ycoding_core::ycoding_store::Client,
        directory: std::path::PathBuf,
        ready: Option<watch::Receiver<bool>>,
    ) -> Result<Self, Failure> {
        Self::start_reports_for_version(client, directory, ready, None)
    }
    pub fn start_reports_for_version(
        client: ycoding_core::ycoding_store::Client,
        directory: std::path::PathBuf,
        ready: Option<watch::Receiver<bool>>,
        operational_version: Option<String>,
    ) -> Result<Self, Failure> {
        Self::build(Some(Reports {
            client,
            directory,
            ready,
            operational_version,
        }))
    }
    fn build(reports: Option<Reports>) -> Result<Self, Failure> {
        let consumer_ready = reports.as_ref().and_then(|reports| reports.ready.clone());
        let (ready, receiver) = std::sync::mpsc::sync_channel(1);
        let (stop, stopped) = oneshot::channel();
        let (sender, incoming) = std::sync::mpsc::sync_channel(1);
        let (mirror, mirror_incoming) = std::sync::mpsc::sync_channel(1);
        let (presentations, presentation_incoming) = std::sync::mpsc::sync_channel(1);
        let (quota, quota_incoming) = std::sync::mpsc::sync_channel(1);
        let wake = Wake {
            usage_published: watch::Sender::new(()),
            quota_published: watch::Sender::new(()),
            sender,
            mirror,
            presentations,
            quota,
            stopped: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(WaitQueue::new()),
            analytics_starting: Arc::new(AtomicBool::new(reports.is_some())),
            analytics: Arc::default(),
        };
        let inputs = Arc::new(Mutex::new(None));
        let maintainers = Arc::new(Mutex::new(None));
        let source = inputs.clone();
        let owners = maintainers.clone();
        let signal = wake.clone();
        let (jobs_tx, jobs_rx) = async_channel::bounded::<CompositionJob>(MAX_COMPOSITIONS);
        let handle = CompositionHandle {
            jobs: jobs_tx,
            admission: Arc::default(),
        };
        let worker_handle = handle.clone();
        let task = WorkerThread::spawn(
            std::thread::Builder::new().name("ycoding-composition".into()),
            move || {
                ycoding_core::exec::bind_composition_thread();
                let inbox = Inbox(jobs_rx);
                let runtime = ycoding_core::exec::build_runtime();
                match runtime {
                    Ok(runtime) => {
                        if let Some(reports) = reports {
                            *owners.lock().unwrap_or_else(PoisonError::into_inner) =
                                start_analytics(
                                    reports,
                                    source,
                                    signal,
                                    (incoming, mirror_incoming, presentation_incoming),
                                    quota_incoming,
                                    worker_handle.clone(),
                                );
                        }
                        if ready.send(Ok(())).is_err() {
                            return Ok(());
                        }
                        runtime.block_on(async move {
                            let mut stopped = std::pin::pin!(stopped.fuse());
                            loop {
                                let mut next = std::pin::pin!(inbox.recv().fuse());
                                futures_util::select! {
                                    _ = stopped => break,
                                    job = next => match job {
                                        Ok(job) => job(),
                                        Err(_) => break,
                                    },
                                }
                            }
                        });
                    }
                    Err(_) => {
                        let _ = ready.send(Err(unavailable("composition runtime")));
                    }
                }
                if let Some(mut maintainer) =
                    owners.lock().unwrap_or_else(PoisonError::into_inner).take()
                {
                    maintainer.stop(current_report_deadline())?;
                }
                Ok(())
            },
        )
        .map_err(|_| unavailable("composition runtime"))?;
        receiver
            .recv()
            .map_err(|_| unavailable("composition runtime"))??;
        Ok(Self {
            handle,
            closed: AtomicBool::new(false),
            owner: Mutex::new(Some((stop, task))),
            reports: maintainers,
            inputs,
            wake,
            consumers: Arc::default(),
            observation: Mutex::new(None),
            quota_observations: Mutex::new(Vec::new()),
            ready: consumer_ready,
        })
    }

    pub fn bind_reports(
        &self,
        client: &ycoding_core::ycoding_store::Client,
        views: ycoding_core::usage_view::Service,
        quota: ycoding_core::resources::model::quota::Service,
        locations: Arc<std::sync::OnceLock<crate::locations::WeakLocations>>,
    ) {
        *self.inputs.lock().unwrap_or_else(PoisonError::into_inner) = Some(Inputs {
            views,
            quota: quota.clone(),
            locations: locations.clone(),
        });
        *self
            .consumers
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(ViewConsumers::start(client.clone(), self.ready.clone()));
        let wake = self.wake.clone();
        let observation = client
            .observe_commit_batches(move |tables| {
                if wake.stopped.load(Ordering::Acquire) {
                    return false;
                }
                if tables.iter().any(|table| is_mirror_table(table)) {
                    wake.notify_mirror();
                }
                if tables.iter().any(|table| is_usage_table(table)) {
                    wake.notify_usage();
                }
                true
            })
            .inspect_err(|error| tracing::error!(%error, "analytics observer unavailable"))
            .ok();
        *self
            .observation
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = observation;
        let wake = self.wake.clone();
        let change_observation = quota.observe_changes(move || {
            wake.notify_quota();
            !wake.stopped.load(Ordering::Acquire)
        });
        let usage_published = self.wake.usage_published.clone();
        let quota_published = self.wake.quota_published.clone();
        let publication_observation = quota.observe_publications(move |location, generation| {
            if locations
                .get()
                .and_then(|locations| locations.upgrade())
                .is_some_and(|locations| {
                    locations.current_sets().iter().any(|set| {
                        set.info.directory == location.directory
                            && set.info.workspace_id == location.workspace_id
                            && set
                                .production
                                .as_ref()
                                .is_some_and(|owner| owner.generation == generation)
                    })
                })
            {
                quota_published.send_modify(|_| {});
                usage_published.send_modify(|_| {});
            }
        });
        let mut quota_observations = self
            .quota_observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        quota_observations.clear();
        quota_observations.push(change_observation);
        quota_observations.push(publication_observation);
        self.wake.notify();
    }

    pub fn usage_published(&self) -> watch::Sender<()> {
        self.wake.usage_published.clone()
    }

    pub fn quota_published(&self) -> watch::Sender<()> {
        self.wake.quota_published.clone()
    }

    pub fn usage_analytics_starting(&self) -> Arc<AtomicBool> {
        self.wake.analytics_starting.clone()
    }

    pub fn wake(&self) -> Wake {
        self.wake.clone()
    }

    /// Stops the report workers without blocking the calling reactor: their thread joins run on
    /// the blocking pool, in the same order as `close`.
    pub async fn stop_reports(&self) -> Result<(), Failure> {
        let until = current_report_deadline();
        let finish = self.retire_reports(false, until);
        let (send, done) = oneshot::channel();
        ycoding_core::exec::try_spawn_blocking(move || {
            let result = finish();
            if send.send(result).is_err() {
                tracing::warn!("report retirement finished after its waiter left");
            }
        })
        .map_err(|_| unavailable("report retirement"))?
        .detach();
        ycoding_core::exec::timeout_at(until + REPORT_GRACE, done)
            .await
            .map_err(|_| Failure::Unavailable("report retirement did not finish in time".into()))?
            .map_err(|_| unavailable("report retirement"))?
    }

    fn retire_reports(
        &self,
        on_executor: bool,
        until: Instant,
    ) -> impl FnOnce() -> Result<(), Failure> + Send + 'static {
        self.wake.stop();
        self.observation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.quota_observations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let consumers = self.consumers.clone();
        if let Some(consumers) = consumers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            consumers.signal();
        }
        let reports = self.reports.clone();
        let inputs = self.inputs.clone();
        move || {
            let consumers = consumers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let inputs = inputs.lock().unwrap_or_else(PoisonError::into_inner).take();
            let owner = if on_executor {
                None
            } else {
                reports
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
            };
            let views = if consumers.is_some_and(|mut consumers| !consumers.stop()) {
                Err(unavailable("view consumers"))
            } else {
                Ok(())
            };
            if let Some(inputs) = inputs {
                if !on_executor && let Err(error) = inputs.views.retain() {
                    tracing::warn!("Usage figures could not be retained ({error})");
                }
                inputs.views.invalidate();
                inputs.quota.retire_publications();
            }
            let reports = owner.map_or(Ok(()), |mut owner| owner.stop(until));
            super::cleanup_results([views, reports])
        }
    }

    pub fn run<T: Send>(
        &self,
        future: impl Future<Output = Result<T, Failure>> + Send,
    ) -> Result<T, Failure> {
        if self.closed.load(Ordering::Acquire) {
            return Err(unavailable("composition runtime"));
        }
        self.handle.block_on(future)?
    }

    pub fn close(&self) -> Result<(), Failure> {
        self.close_within(JOIN_BUDGET)
    }

    fn close_within(&self, patience: Duration) -> Result<(), Failure> {
        self.closed.store(true, Ordering::Release);
        let owner = self
            .owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some((stop, task)) = owner else {
            return Ok(());
        };
        let on_executor = task.is_current();
        let retire = self.retire_reports(on_executor, current_report_deadline());
        if std::thread::panicking() {
            let jobs = self.handle.jobs.clone();
            let _ = std::thread::spawn(move || {
                jobs.close();
                let _ = stop.send(());
            })
            .join();
        } else {
            self.handle.jobs.close();
            let _ = stop.send(());
        }
        let reports = retire();
        let executor = if on_executor {
            Ok(())
        } else {
            task.join_until(Instant::now() + patience)
                .map_err(|_| unavailable("composition runtime"))
                .and_then(|result| result)
        };
        super::cleanup_results([reports, executor])
    }
}

struct Maintainer {
    wake: Wake,
    task: Option<WorkerThread<Result<(), Failure>>>,
    quota: Option<WorkerThread<Result<(), Failure>>>,
}

/// Runs one unit of report-worker work, logging a panic as a failed attempt so the worker
/// retries on its bounded schedule instead of dying silently.
fn contained<T>(stage: &'static str, work: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(value) => Some(value),
        Err(_) => {
            tracing::error!(stage, "report worker step panicked; retrying");
            None
        }
    }
}

impl Maintainer {
    fn stop(&mut self, until: Instant) -> Result<(), Failure> {
        self.wake.stop();
        let quota = join_report_worker(self.quota.take(), until, "provider limit worker");
        let analytics = join_report_worker(self.task.take(), until, "analytics maintainer");
        super::cleanup_results([quota, analytics])
    }
}

fn join_report_worker(
    task: Option<WorkerThread<Result<(), Failure>>>,
    until: Instant,
    worker: &'static str,
) -> Result<(), Failure> {
    let Some(task) = task else {
        return Ok(());
    };
    task.join_until(until).map_err(|error| {
        let reason = if error.kind() == std::io::ErrorKind::TimedOut {
            "did not stop in time"
        } else {
            "ended abnormally"
        };
        tracing::error!(worker, reason, "report worker failed to stop");
        Failure::Unavailable(format!("{worker} {reason}"))
    })?
}

impl Drop for Maintainer {
    fn drop(&mut self) {
        let _ = self.stop(current_report_deadline());
    }
}

type Receiver = std::sync::mpsc::Receiver<()>;

fn start_analytics(
    reports: Reports,
    inputs: Arc<Mutex<Option<Inputs>>>,
    wake: Wake,
    incoming: (Receiver, Receiver, Receiver),
    quota_incoming: Receiver,
    runtime: CompositionHandle,
) -> Option<Maintainer> {
    let quota = {
        let inputs = inputs.clone();
        let wake = wake.clone();
        let runtime = runtime.clone();
        WorkerThread::spawn(
            std::thread::Builder::new().name("ycoding-provider-limits".into()),
            move || {
                maintain_quota(inputs, &wake, quota_incoming, runtime);
                Ok(())
            },
        )
        .inspect_err(|error| {
            tracing::error!(
                "provider limit worker failed to start ({error}); limits are unavailable"
            )
        })
        .ok()
    };
    let signal = wake.clone();
    let panic_wake = wake.clone();
    match WorkerThread::spawn(
        std::thread::Builder::new().name("ycoding-analytics-rebuild".into()),
        move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                maintain(reports, inputs, signal, incoming, runtime)
            }));
            outcome.unwrap_or_else(|_| {
                panic_wake.finish_analytics_startup();
                tracing::error!("analytics maintainer panicked; report reads remain unavailable");
                crate::monitoring_provider::clear();
                Err(unavailable("analytics maintainer"))
            })
        },
    ) {
        Ok(task) => Some(Maintainer {
            wake,
            task: Some(task),
            quota,
        }),
        Err(error) => {
            wake.finish_analytics_startup();
            tracing::error!(
                "analytics maintainer failed to start ({error}); report reads remain unavailable"
            );
            Some(Maintainer {
                wake,
                task: None,
                quota,
            })
        }
    }
}

fn maintain(
    reports: Reports,
    inputs: Arc<Mutex<Option<Inputs>>>,
    wake: Wake,
    (incoming, mirror_incoming, presentation_incoming): (Receiver, Receiver, Receiver),
    runtime: CompositionHandle,
) -> Result<(), Failure> {
    let Reports {
        client,
        directory,
        ready,
        operational_version,
    } = reports;
    if let Some(mut ready) = ready {
        let admitted = runtime
            .block_on(async {
                let mut stopped = std::pin::pin!(wake.shutdown.wait());
                let _ = stopped.as_mut().subscribe();
                if wake.stopped.load(Ordering::Acquire) {
                    return false;
                }
                let waited = {
                    let ready_wait = std::pin::pin!(ready.wait_for(|ready| *ready));
                    match futures_util::future::select(stopped, ready_wait).await {
                        futures_util::future::Either::Left(_) => Some(false),
                        futures_util::future::Either::Right((Ok(_), _)) => Some(true),
                        futures_util::future::Either::Right((Err(_), _)) => None,
                    }
                };
                waited.unwrap_or_else(|| *ready.borrow_and_update())
            })
            .unwrap_or(false);
        if !admitted {
            wake.finish_analytics_startup();
            return Ok(());
        }
    }
    let build = operational_version
        .as_ref()
        .and_then(|_| ycoding_core::observability::executable_build_digest());
    let engine = loop {
        if wake.stopped.load(Ordering::Acquire) {
            wake.finish_analytics_startup();
            return Ok(());
        }
        let started = std::time::Instant::now();
        use ycoding_core::ycoding_store::analytics::{Engine, reports};
        let opened = match operational_version.as_deref() {
            Some(version) => Engine::start_with_operations(
                client.clone(),
                &directory,
                reports::SOURCES,
                version,
                build.as_deref().unwrap_or_default(),
            ),
            None => reports::start(client.clone(), &directory),
        };
        match opened {
            Ok(engine) => {
                crate::launch::startup_stage("analytics_open", started);
                break engine;
            }
            Err(error) => {
                wake.finish_analytics_startup();
                tracing::error!(
                    "analytics owner failed to start ({error:?}); report reads remain unavailable"
                );
                if incoming.recv().is_err() {
                    return Ok(());
                }
            }
        }
    };
    let _ = wake.analytics.set(engine.shutdown_signal());
    wake.finish_analytics_startup();
    if wake.stopped.load(Ordering::Acquire) {
        return engine
            .shutdown()
            .map_err(|_| unavailable("analytics shutdown"));
    }
    let handle = engine.handle();
    use ycoding_core::ycoding_store::{
        analytics::{
            Maintenance, PresentationChange,
            operations::{self, Metric, Outcome},
        },
        usage_cells,
    };
    let signal = wake.clone();
    let _presentation_observation = handle.observe_presentations(move |change| match change {
        PresentationChange::Queued => signal.notify_presentations(),
        PresentationChange::Settled { summary_ready } => {
            if summary_ready {
                signal.notify_usage();
            }
            signal.usage_published.send_modify(|_| {});
        }
    });
    let waiting_for_usage_cells = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let presentation_inputs = inputs.clone();
        let presentations = std::thread::Builder::new()
            .name("ycoding-usage-presentations".into())
            .spawn_scoped(scope, || {
                maintain_presentations(&handle, presentation_inputs, &wake, presentation_incoming)
            });
        if let Err(error) = presentations {
            tracing::error!("Usage presentation preparation failed to start ({error})");
        }
        let usage = std::thread::Builder::new()
            .name("ycoding-usage-preparation".into())
            .spawn_scoped(scope, || {
                maintain_usage(&client, inputs, &wake, incoming, &waiting_for_usage_cells)
            });
        if let Err(error) = usage {
            tracing::error!("Usage preparation failed to start ({error})");
        }
        let mut provider_due = std::time::Instant::now();
        while !wake.stopped.load(Ordering::Acquire) {
            let maintenance_started = std::time::Instant::now();
            let mut needs_retry = false;
            let result = contained("analytics maintenance", || {
                if !usage_cells::ready(&client.snapshot()?)? {
                    waiting_for_usage_cells.store(true, Ordering::Release);
                    wake.notify_usage();
                    return Ok((None, true));
                }
                waiting_for_usage_cells.store(false, Ordering::Release);
                handle
                    .maintain()
                    .map(|maintenance| (Some(maintenance), false))
            });
            if wake.stopped.load(Ordering::Acquire) {
                break;
            }
            if matches!(&result, Some(Ok((Some(Maintenance::Pending), _))))
                || !matches!(&result, Some(Ok(_)))
            {
                operations::record(
                    Metric::AnalyticsRebuild,
                    maintenance_started.elapsed().as_micros() as u64,
                    if matches!(&result, Some(Ok(_))) {
                        Outcome::Ok
                    } else {
                        Outcome::Failed
                    },
                );
            }
            match result {
                Some(Ok((Some(Maintenance::Complete), _)))
                    if operational_version.is_some()
                        && std::time::Instant::now() >= provider_due =>
                {
                    provider_due = std::time::Instant::now() + std::time::Duration::from_secs(30);
                    if let Some(bytes) = client.physical_storage_bytes() {
                        operations::record(Metric::StoreBytes, bytes, Outcome::Ok);
                    }
                    if crate::monitoring_provider::refresh(&client, &handle).is_err() {
                        tracing::debug!("provider monitoring preparation unavailable");
                    }
                }
                Some(Ok((Some(Maintenance::Pending), _))) => {
                    std::thread::yield_now();
                    continue;
                }
                Some(Ok((_, waiting))) => needs_retry |= waiting,
                Some(Err(error)) => {
                    needs_retry = true;
                    tracing::error!("Analytics maintenance failed ({error})");
                }
                None => needs_retry = true,
            }
            let wait = if needs_retry || operational_version.is_some() {
                mirror_incoming.recv_timeout(std::time::Duration::from_secs(30))
            } else {
                mirror_incoming
                    .recv()
                    .map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected)
            };
            if matches!(wait, Err(std::sync::mpsc::RecvTimeoutError::Disconnected)) {
                break;
            }
        }
    });
    if operational_version.is_some() {
        crate::monitoring_provider::clear();
    }
    engine.shutdown().map_err(|error| {
        tracing::error!("analytics shutdown failed ({error:?})");
        unavailable("analytics shutdown")
    })
}

fn maintain_presentations(
    handle: &ycoding_core::ycoding_store::analytics::Handle,
    inputs: Arc<Mutex<Option<Inputs>>>,
    wake: &Wake,
    incoming: Receiver,
) {
    while incoming.recv().is_ok() && !wake.stopped.load(Ordering::Acquire) {
        let source = inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        contained("usage presentations", || {
            if let Some(source) = &source
                && let Err(error) = source.views.recheck_retained()
            {
                tracing::warn!("Retained Usage figures could not be checked ({error})");
            }
            if let Some(source) = &source
                && let Err(error) = source.views.register_standard(crate::ids::now_millis())
            {
                tracing::error!("Usage standard recipes unavailable ({error})");
            }
            if let Err(error) = handle.prepare_presentations() {
                if matches!(
                    error,
                    ycoding_core::ycoding_store::analytics::Error::Store(
                        ycoding_core::ycoding_store::Error::Domain {
                            kind: "Usage.PreparedUnavailable",
                            ..
                        }
                    )
                ) {
                    tracing::debug!(
                        "Usage presentation refresh deferred: prepared data unavailable"
                    );
                } else {
                    tracing::error!("Usage presentation worker unavailable ({error})");
                }
            }
        });
    }
}

fn maintain_usage(
    client: &ycoding_core::ycoding_store::Client,
    inputs: Arc<Mutex<Option<Inputs>>>,
    wake: &Wake,
    incoming: Receiver,
    waiting_for_usage_cells: &AtomicBool,
) {
    let mut capacity_blocked = false;
    let mut retry_at = None;
    let mut views = None;
    let mut announced = None;
    let mut publication_retry = Duration::from_millis(250);
    loop {
        if wake.stopped.load(Ordering::Acquire) {
            break;
        }
        let source = inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(source) = source else {
            if incoming.recv().is_err() {
                break;
            }
            continue;
        };
        if views.is_none() {
            if let Some(Err(error)) = contained("usage figures restore", || source.views.restore())
            {
                tracing::warn!("Retained Usage figures could not be read ({error})");
            }
            views = Some(source.views.clone());
            wake.usage_published.send_modify(|_| {});
        }
        if let Some(deadline) = retry_at
            && std::time::Instant::now() < deadline
        {
            if !wait_for_capacity_retry(&incoming, wake, deadline) {
                break;
            }
            continue;
        }
        let mut needs_retry = false;
        use ycoding_core::ycoding_store::analytics::{Maintenance, facts};
        match contained("usage fact backfill", || facts::seed_batch(client)) {
            Some(Ok(Maintenance::Pending)) => {
                needs_retry = true;
                wake.notify_usage();
            }
            Some(Ok(Maintenance::Complete)) => {}
            Some(Err(error)) => {
                needs_retry = true;
                tracing::error!("Usage fact backfill failed ({error})");
            }
            None => needs_retry = true,
        }
        let maintained = contained("usage cell maintenance", || {
            ycoding_core::ycoding_store::usage_cells::maintain(client)
        })
        .unwrap_or(Err(ycoding_core::ycoding_store::Error::Rejected(
            "usage cell maintenance panicked",
        )));
        let result = match maintained {
            Ok(false) => {
                std::thread::yield_now();
                continue;
            }
            Ok(true) => {
                if waiting_for_usage_cells.swap(false, Ordering::AcqRel) {
                    wake.notify_mirror();
                }
                source.views.canonical_capacity_blocked(false);
                if let Some(Ok(Some(wait))) =
                    contained("usage publication", || source.views.refresh_in())
                {
                    let wait =
                        wait.min(next_usage_wait(crate::ids::now_millis(), needs_retry, None));
                    if matches!(
                        incoming.recv_timeout(wait),
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                    ) {
                        break;
                    }
                    continue;
                }
                contained("usage publication", || source.views.publish()).unwrap_or(Err(
                    ycoding_core::ycoding_store::Error::Rejected("usage publication panicked"),
                ))
            }
            Err(error) => Err(error),
        };
        let unfinished = matches!(result, Ok(false));
        match result {
            Ok(false) => {
                capacity_blocked = false;
                retry_at = None;
                needs_retry = true;
            }
            Err(error) => {
                if capacity_error(&error) {
                    if canonical_capacity_error(&error) {
                        source.views.canonical_capacity_blocked(true);
                    }
                    if !capacity_blocked {
                        tracing::error!(
                            "Usage publication failed ({error}); storage capacity is exhausted"
                        );
                    }
                    capacity_blocked = true;
                    retry_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(30));
                    continue;
                }
                capacity_blocked = false;
                retry_at = None;
                needs_retry = true;
                tracing::error!("Usage publication failed ({error}); reads remain unavailable")
            }
            Ok(true) => {
                capacity_blocked = false;
                retry_at = None;
                wake.notify_presentations();
                wake.notify_quota();
                let publication = source.views.last_publication();
                if publication != announced {
                    announced = publication;
                    wake.usage_published.send_modify(|_| {});
                }
            }
        }
        let wait_timeout = next_usage_wait(crate::ids::now_millis(), needs_retry, None);
        let wait_timeout = if unfinished {
            let wait = wait_timeout.min(publication_retry);
            publication_retry = if announced.is_some() {
                (publication_retry * 2).min(Duration::from_secs(30))
            } else {
                Duration::from_millis(250)
            };
            wait
        } else {
            publication_retry = Duration::from_millis(250);
            wait_timeout
        };
        if matches!(
            incoming.recv_timeout(wait_timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ) {
            break;
        }
    }
    if let Some(views) = views
        && let Some(Err(error)) = contained("usage figures retention", || views.retain())
    {
        tracing::warn!("Usage figures could not be retained ({error})");
    }
}

fn maintain_quota(
    inputs: Arc<Mutex<Option<Inputs>>>,
    wake: &Wake,
    incoming: Receiver,
    runtime: CompositionHandle,
) {
    let scheduler = Scheduler::default();
    loop {
        if wake.stopped.load(Ordering::Acquire) {
            break;
        }
        let source = inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(source) = source else {
            if incoming.recv().is_err() {
                break;
            }
            continue;
        };
        let needs_retry = contained("provider limit publication", || {
            publish_quotas(&source, wake, &runtime, &scheduler)
        })
        .unwrap_or(true);
        let due = source
            .quota
            .next_check()
            .map(|deadline| deadline.saturating_duration_since(std::time::Instant::now()));
        let wait_timeout = next_usage_wait(crate::ids::now_millis(), needs_retry, due);
        if matches!(
            incoming.recv_timeout(wait_timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ) {
            break;
        }
    }
}

const LOCATION_SLOTS: usize = 4;
const LOCATION_BUDGET: Duration = Duration::from_secs(30);
const BACKOFF_FLOOR: Duration = Duration::from_secs(10);
const BACKOFF_CEILING: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Settled {
    Published,
    Failed,
}

struct Job {
    reference: ycoding_core::ycoding_schema::location::Ref,
    generation: u64,
    providers: Vec<ycoding_core::ycoding_schema::provider::Id>,
    quota: ycoding_core::resources::model::quota::Service,
}

#[derive(Default)]
struct Lanes {
    cursor: usize,
    backoff: std::collections::BTreeMap<String, (u32, Instant)>,
}

impl Lanes {
    fn schedule(
        &mut self,
        keys: Vec<String>,
        now: Instant,
        busy: impl Fn(&str) -> bool,
    ) -> (Vec<String>, bool) {
        self.backoff.retain(|key, _| keys.contains(key));
        let total = keys.len();
        let eligible = keys
            .into_iter()
            .filter(|key| self.backoff.get(key).is_none_or(|(_, until)| *until <= now))
            .collect::<Vec<_>>();
        let waiting = eligible.len() < total;
        let mut ready = eligible
            .into_iter()
            .filter(|key| !busy(key))
            .collect::<Vec<_>>();
        if !ready.is_empty() {
            let shift = self.cursor % ready.len();
            ready.rotate_left(shift);
        }
        (ready, waiting)
    }

    fn settle(&mut self, key: String, settled: Settled, now: Instant) {
        if settled == Settled::Published {
            self.backoff.remove(&key);
            return;
        }
        let failures = self
            .backoff
            .get(&key)
            .map_or(1, |(failures, _)| failures + 1);
        let wait = BACKOFF_FLOOR
            .saturating_mul(1 << (failures - 1).min(8))
            .min(BACKOFF_CEILING);
        self.backoff.insert(key, (failures, now + wait));
    }
}

#[derive(Default)]
struct Admission {
    running: std::collections::BTreeMap<String, Option<oneshot::Sender<()>>>,
    lanes: Lanes,
}

#[derive(Clone, Default)]
struct Scheduler(Arc<Mutex<Admission>>);

impl Scheduler {
    fn state(&self) -> std::sync::MutexGuard<'_, Admission> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn admit(
        &self,
        demand: Vec<String>,
        live: &std::collections::BTreeSet<String>,
        slots: usize,
        now: Instant,
    ) -> (Vec<(String, oneshot::Receiver<()>)>, bool) {
        let mut state = self.state();
        for (key, cancel) in state.running.iter_mut() {
            if !live.contains(key) {
                *cancel = None;
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        let demand = demand
            .into_iter()
            .filter(|key| seen.insert(key.clone()))
            .collect();
        let Admission { running, lanes } = &mut *state;
        let (ready, backed_off) = lanes.schedule(demand, now, |key| running.contains_key(key));
        let free = slots.saturating_sub(running.len());
        let ready = ready.into_iter().take(free).collect::<Vec<_>>();
        lanes.cursor = lanes.cursor.wrapping_add(ready.len());
        let admitted = ready
            .into_iter()
            .map(|key| {
                let (cancel, cancelled) = oneshot::channel();
                state.running.insert(key.clone(), Some(cancel));
                (key, cancelled)
            })
            .collect();
        (admitted, backed_off)
    }

    fn settle(&self, key: &str, settled: Option<Settled>, now: Instant) {
        let mut state = self.state();
        state.running.remove(key);
        if let Some(settled) = settled {
            state.lanes.settle(key.to_owned(), settled, now);
        }
    }

    #[cfg(test)]
    fn running(&self) -> usize {
        self.state().running.len()
    }

    #[cfg(test)]
    fn backed_off(&self) -> Vec<String> {
        self.state().lanes.backoff.keys().cloned().collect()
    }
}

struct Unsettled<'a> {
    scheduler: &'a Scheduler,
    key: &'a str,
    armed: bool,
}

impl Drop for Unsettled<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.scheduler
                .settle(self.key, Some(Settled::Failed), Instant::now());
        }
    }
}

async fn run_job(
    scheduler: &Scheduler,
    key: String,
    cancelled: oneshot::Receiver<()>,
    stop: impl Future<Output = ()>,
    budget: Duration,
    work: impl Future<Output = Settled>,
) {
    use futures_util::future::{Either, select};
    let mut unsettled = Unsettled {
        scheduler,
        key: &key,
        armed: true,
    };
    let work = std::pin::pin!(ycoding_core::exec::timeout(budget, work));
    let stop = std::pin::pin!(stop);
    let ended = std::pin::pin!(select(cancelled, stop));
    let settled = match select(work, ended).await {
        Either::Left((result, _)) => Some(result.unwrap_or(Settled::Failed)),
        Either::Right(_) => None,
    };
    unsettled.armed = false;
    scheduler.settle(&key, settled, Instant::now());
}

fn publish_quotas(
    source: &Inputs,
    wake: &Wake,
    runtime: &CompositionHandle,
    scheduler: &Scheduler,
) -> bool {
    let Some(locations) = source
        .locations
        .get()
        .and_then(|locations| locations.upgrade())
    else {
        return false;
    };
    for (services, refresh) in locations.prepare_usage_locations() {
        let Some(composed) = &services.production else {
            continue;
        };
        let reference = ycoding_core::ycoding_schema::location::Ref {
            directory: services.info.directory.clone(),
            workspace_id: services.info.workspace_id.clone(),
        };
        let result = if refresh {
            source
                .quota
                .request_refresh(&reference, composed.generation)
        } else {
            source
                .quota
                .request_preparation(&reference, composed.generation)
        };
        if let Err(error) = result {
            tracing::error!("Usage Location preparation failed ({error})");
        }
    }
    let loaded = |locations: &crate::locations::Locations| {
        locations
            .current_sets()
            .iter()
            .filter_map(|set| {
                set.production.as_ref().map(|composed| {
                    (
                        ycoding_core::ycoding_schema::location::Ref {
                            directory: set.info.directory.clone(),
                            workspace_id: set.info.workspace_id.clone(),
                        },
                        composed.generation,
                    )
                })
            })
            .collect::<Vec<_>>()
    };
    source.quota.retain_publications(&loaded(&locations));
    let Ok(now) =
        ycoding_core::ycoding_schema::schema::NonNegativeInt::new(crate::ids::now_millis())
    else {
        tracing::error!("Quota publication clock unavailable");
        return true;
    };
    let mut table = std::collections::BTreeMap::new();
    for set in locations.current_sets() {
        let Some(composed) = &set.production else {
            continue;
        };
        let reference = ycoding_core::ycoding_schema::location::Ref {
            directory: set.info.directory.clone(),
            workspace_id: set.info.workspace_id.clone(),
        };
        if let Err(error) = source
            .quota
            .ensure_loaded_demand(&reference, composed.generation)
        {
            tracing::error!("Usage Location preparation failed ({error})");
            continue;
        }
        match source.quota.needs_publish(&reference, composed.generation) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                tracing::error!("Quota publication check failed ({error})");
                continue;
            }
        }
        let catalog = composed.models.catalog();
        let providers = catalog
            .providers
            .iter()
            .map(|record| record.provider.id.clone())
            .collect::<Vec<_>>();
        let quota = source.quota.for_catalog(&catalog);
        drop(catalog);
        table.insert(
            format!("{reference:?}#{}", composed.generation),
            Job {
                reference,
                generation: composed.generation,
                providers,
                quota,
            },
        );
    }
    let live = loaded(&locations)
        .into_iter()
        .map(|(reference, generation)| format!("{reference:?}#{generation}"))
        .collect::<std::collections::BTreeSet<_>>();
    if wake.stopped.load(Ordering::Acquire) {
        return false;
    }
    let (admitted, waiting) = scheduler.admit(
        table.keys().cloned().collect(),
        &live,
        LOCATION_SLOTS,
        Instant::now(),
    );
    let jobs = admitted
        .into_iter()
        .filter_map(|(key, cancelled)| table.remove(&key).map(|job| (key, job, cancelled)))
        .collect::<Vec<_>>();
    let launched = runtime.block_on(async {
        for (key, job, cancelled) in jobs {
            let scheduler = scheduler.clone();
            let wake = wake.clone();
            let views = source.views.clone();
            compio::runtime::spawn(async move {
                let stop = async {
                    let mut stopped = std::pin::pin!(wake.shutdown.wait());
                    let _ = stopped.as_mut().subscribe();
                    if !wake.stopped.load(Ordering::Acquire) {
                        let _ = stopped.await;
                    }
                };
                run_job(&scheduler, key, cancelled, stop, LOCATION_BUDGET, async {
                    match job
                        .quota
                        .publish(&views, &job.reference, job.generation, &job.providers, now)
                        .await
                    {
                        Ok(_) => Settled::Published,
                        Err(error) => {
                            tracing::error!("Quota publication failed ({error})");
                            Settled::Failed
                        }
                    }
                })
                .await;
                wake.notify_quota();
            })
            .detach();
        }
    });
    launched.is_err() || waiting
}

fn capacity_error(error: &ycoding_core::ycoding_store::Error) -> bool {
    use ycoding_core::ycoding_store::{Error, analytics};
    match error {
        Error::StorageBudgetExceeded => true,
        Error::Record(source) => matches!(
            source.downcast_ref::<analytics::Error>(),
            Some(
                analytics::Error::StorageBudgetExceeded
                    | analytics::Error::Store(Error::StorageBudgetExceeded)
            )
        ),
        _ => false,
    }
}

fn canonical_capacity_error(error: &ycoding_core::ycoding_store::Error) -> bool {
    use ycoding_core::ycoding_store::{Error, analytics};
    match error {
        Error::StorageBudgetExceeded => true,
        Error::Record(source) => matches!(
            source.downcast_ref::<analytics::Error>(),
            Some(analytics::Error::Store(Error::StorageBudgetExceeded))
        ),
        _ => false,
    }
}

fn wait_for_capacity_retry(incoming: &Receiver, wake: &Wake, deadline: std::time::Instant) -> bool {
    if wake.stopped.load(Ordering::Acquire) {
        return false;
    }
    !matches!(
        incoming.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    ) && !wake.stopped.load(Ordering::Acquire)
}

impl Drop for Composition {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[compio::test]
    async fn preparing_real_usage_reports_does_not_signal_inventory() {
        use ycoding_core::{
            resources::{credential, model::quota},
            session::store,
            usage_view,
            ycoding_schema::{DomainDecode, parse_json, provider_request::ReportInput},
            ycoding_store::{Metadata, Options, Store, native},
        };

        let root = std::env::temp_dir().join(crate::ids::subscription_id());
        std::fs::create_dir(&root).unwrap();
        let identity = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let store = Store::initialize(
            root.join("store.redb"),
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(identity.to_be_bytes(), 1),
        )
        .unwrap();
        let client = store.client();
        let credentials = credential::Service::new(client.clone());
        let quota = quota::Service::new(credentials.clone(), quota::Endpoints::provider()).unwrap();
        let views = usage_view::Service::new(store::Service::new(client.clone()), None);
        let owner =
            Composition::start_reports(client.clone(), root.join("analytics"), None).unwrap();
        let mut changes = owner.usage_published().subscribe();
        let inventory = owner.quota_published().subscribe();
        owner.bind_reports(&client, views.clone(), quota.clone(), Arc::default());
        ycoding_core::exec::timeout(Duration::from_secs(30), async {
            loop {
                changes.changed().await.unwrap();
                if matches!(views.read_prepared(&[]), Ok(Some(_))) {
                    break;
                }
            }
            for limit in [13, 17] {
                let query = format!(r#"{{"group":"session","limit":{limit}}}"#);
                let input = ReportInput::decode(&parse_json(&query).unwrap()).unwrap();
                changes.mark_unchanged();
                let inputs = [input];
                views.refresh_prepared(&inputs).unwrap();
                loop {
                    changes.changed().await.unwrap();
                    if let Some(ready) = views.read_prepared(&inputs).unwrap() {
                        assert_eq!(ready.reports.len(), 1);
                        assert_eq!(ready.summary.logical.get(), 0);
                        break;
                    }
                }
                assert!(!inventory.has_changed().unwrap());
            }
        })
        .await
        .expect("real custom reports did not publish");
        owner.close().unwrap();
        quota.shutdown().await.unwrap();
        credentials.shutdown().await.unwrap();
        drop((owner, views, quota, credentials, client));
        store.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_composition_job_still_busy_after_three_seconds_stops_without_a_failure() {
        use std::{
            sync::mpsc,
            time::{Duration, Instant},
        };
        let composition = Composition::start().unwrap();
        let handle = composition.handle.clone();
        let (entered, ready) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let caller = std::thread::spawn(move || {
            handle.block_on(async move {
                entered.send(()).unwrap();
                let _ = held.recv_timeout(Duration::from_secs(4));
            })
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let began = Instant::now();
        let outcome = composition.close();
        let elapsed = began.elapsed();
        drop(release);
        let _ = caller.join().unwrap();
        eprintln!("composition stop: {elapsed:?} {outcome:?}");
        assert_eq!(outcome, Ok(()));
        assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
    }

    #[test]
    fn worker_lifecycle_composition_stall_does_not_release_borrowed_work_early() {
        use std::{
            sync::mpsc,
            time::{Duration, Instant},
        };
        let composition = Composition::start().unwrap();
        let handle = composition.handle.clone();
        let (entered, ready) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let caller = std::thread::spawn(move || {
            let mut value = 0;
            let output = &mut value;
            let _ = handle.block_on(async move {
                entered.send(()).unwrap();
                let _ = held.recv_timeout(Duration::from_secs(6));
                *output += 1;
            });
            value
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let start = Instant::now();
        let outcome = composition.close_within(Duration::from_secs(3));
        let elapsed = start.elapsed();
        let pending = !caller.is_finished();
        let _ = release.send(());
        assert_eq!(caller.join().unwrap(), 1);
        assert!(
            elapsed < Duration::from_secs(4),
            "composition stall owned shutdown for {elapsed:?}"
        );
        assert!(outcome.is_err());
        assert!(pending);
        assert!(composition.handle.jobs.is_closed());
        assert_eq!(composition.handle.admission.load(Ordering::Acquire), 0);
    }

    fn report_maintainer(
        work: impl FnOnce(std::sync::mpsc::Receiver<()>) + Send + 'static,
    ) -> Maintainer {
        let (sender, _) = std::sync::mpsc::sync_channel(1);
        let (mirror, stopping) = std::sync::mpsc::sync_channel(1);
        let (presentations, _) = std::sync::mpsc::sync_channel(1);
        let (quota, _) = std::sync::mpsc::sync_channel(1);
        let wake = Wake {
            usage_published: watch::Sender::new(()),
            quota_published: watch::Sender::new(()),
            sender,
            mirror,
            presentations,
            quota,
            stopped: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(WaitQueue::new()),
            analytics_starting: Arc::new(AtomicBool::new(false)),
            analytics: Arc::default(),
        };
        let task = WorkerThread::spawn(std::thread::Builder::new(), move || {
            work(stopping);
            Ok(())
        })
        .unwrap();
        Maintainer {
            wake,
            task: Some(task),
            quota: None,
        }
    }

    #[test]
    fn a_report_worker_still_busy_after_three_seconds_stops_without_a_failure() {
        let mut maintainer = report_maintainer(|stopping| {
            stopping.recv().unwrap();
            std::thread::sleep(Duration::from_secs(4));
        });
        assert_eq!(
            maintainer.stop(Instant::now() + Duration::from_secs(30)),
            Ok(())
        );
    }

    #[test]
    fn a_report_worker_that_never_stops_fails_the_stop_by_name() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let mut maintainer = report_maintainer(move |_| {
            let _ = held.recv();
        });
        let outcome = maintainer.stop(Instant::now() + Duration::from_millis(50));
        drop(release);
        assert_eq!(
            outcome,
            Err(Failure::Unavailable(
                "analytics maintainer did not stop in time".into()
            ))
        );
    }

    #[test]
    fn report_workers_leave_fifteen_seconds_of_the_stop_deadline_unused() {
        let now = Instant::now();
        let armed_ten_seconds_ago = now + Duration::from_secs(50);
        assert_eq!(
            report_deadline(Some(armed_ten_seconds_ago), now) + REPORT_GRACE,
            now + Duration::from_secs(35)
        );
        assert_eq!(
            report_deadline(None, now) + REPORT_GRACE,
            now + Duration::from_secs(45)
        );
    }

    #[test]
    fn releasing_the_last_composition_owner_on_its_executor_does_not_self_join() {
        let composition = Composition::start().unwrap();
        let handle = composition.handle.clone();
        let result = handle.block_on(async move { drop(composition) });
        assert!(result.is_ok(), "composition owner panicked during shutdown");
        assert!(handle.jobs.is_closed());
    }

    #[test]
    fn provider_limit_wake_follows_the_next_scheduled_check() {
        assert_eq!(
            next_usage_wait(1_800_000, true, Some(std::time::Duration::from_secs(12))),
            std::time::Duration::from_secs(12)
        );
        assert_eq!(
            next_usage_wait(1_800_000, false, Some(std::time::Duration::from_secs(300))),
            std::time::Duration::from_secs(300)
        );
        for needs_retry in [false, true] {
            assert_eq!(
                next_usage_wait(1_800_000, needs_retry, Some(std::time::Duration::ZERO)),
                std::time::Duration::from_secs(30),
                "a deadline still overdue after a publication round waits for the retry"
            );
        }
    }

    #[test]
    fn composition_nested_work_does_not_queue_behind_location_callers() {
        let composition = Composition::start().unwrap();
        let worker = composition
            .handle
            .block_on(async {
                ycoding_core::exec::spawn_blocking(|| {
                    std::thread::current().name().unwrap().to_owned()
                })
                .await
                .unwrap()
            })
            .unwrap();
        composition.close().unwrap();
        assert_eq!(worker, "ycoding-compose-blocking");
    }

    #[test]
    fn composition_admission_is_bounded() {
        let composition = Composition::start().unwrap();
        assert!(composition.handle.jobs.capacity().is_some());
        composition.close().unwrap();
    }

    #[test]
    fn closing_composition_releases_queued_callers_while_a_handle_survives() {
        let (jobs, receiver) = async_channel::bounded::<CompositionJob>(MAX_COMPOSITIONS);
        let inbox = Inbox(receiver);
        let (done, finished) = std::sync::mpsc::sync_channel(1);
        let pending = Completion {
            future: Some(Box::pin(async { panic!("queued job must not run") })),
            done,
        };
        assert!(jobs.try_send(Box::new(move || drop(pending))).is_ok());
        drop(inbox);
        assert!(finished.try_recv().is_ok());
        assert!(jobs.is_closed());
    }

    #[test]
    fn capacity_retry_processes_wakes_and_exits_on_shutdown() {
        let (sender, incoming) = std::sync::mpsc::sync_channel(1);
        let (mirror, _) = std::sync::mpsc::sync_channel(1);
        let (presentations, _) = std::sync::mpsc::sync_channel(1);
        let (quota, _) = std::sync::mpsc::sync_channel(1);
        let wake = Wake {
            usage_published: watch::Sender::new(()),
            quota_published: watch::Sender::new(()),
            sender: sender.clone(),
            mirror,
            presentations,
            quota,
            stopped: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(WaitQueue::new()),
            analytics_starting: Arc::new(AtomicBool::new(false)),
            analytics: Arc::default(),
        };
        let (result, finished) = std::sync::mpsc::channel();
        let worker_wake = wake.clone();
        let worker = std::thread::spawn(move || {
            result
                .send(wait_for_capacity_retry(
                    &incoming,
                    &worker_wake,
                    std::time::Instant::now() + std::time::Duration::from_secs(30),
                ))
                .unwrap();
        });
        sender.send(()).unwrap();
        assert!(
            finished
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap()
        );
        worker.join().unwrap();
        wake.stopped.store(true, Ordering::Release);
        let (_sender, incoming) = std::sync::mpsc::sync_channel(1);
        assert!(!wait_for_capacity_retry(
            &incoming,
            &wake,
            std::time::Instant::now() + std::time::Duration::from_secs(30)
        ));
        assert!(capacity_error(
            &ycoding_core::ycoding_store::Error::StorageBudgetExceeded
        ));
        assert!(!capacity_error(
            &ycoding_core::ycoding_store::Error::Rejected("synthetic")
        ));
    }

    #[compio::test]
    async fn synchronous_acquisition_keeps_async_owners_alive_and_joins_them() {
        let runtime = Arc::new(Composition::start().unwrap());
        let (release, released) = oneshot::channel();
        let (finished, done) = oneshot::channel();
        let worker = runtime
            .run(async {
                Ok(ycoding_core::exec::spawn(async {
                    released.await.unwrap();
                    finished.send(()).unwrap();
                }))
            })
            .unwrap();
        release.send(()).unwrap();
        done.await.unwrap();
        worker.await.unwrap();
        runtime.close().unwrap();
        runtime.close().unwrap();
        assert!(runtime.run(async { Ok(()) }).is_err());
    }

    #[test]
    fn commit_filters_skip_unrelated_tables_and_hour_wait_targets_boundary() {
        use ycoding_core::ycoding_store::{TableSpec, resources, session, usage_cells};

        for unrelated in [
            session::EventTable::NAME,
            session::MessageTable::NAME,
            "consumer_cursor",
        ] {
            assert!(!is_mirror_table(unrelated), "{unrelated}");
            assert!(!is_usage_table(unrelated), "{unrelated}");
        }
        assert!(is_usage_table(session::AdmissionReceiptTable::NAME));
        assert!(!is_mirror_table(session::AdmissionReceiptTable::NAME));
        assert!(is_mirror_table(usage_cells::CellTable::NAME));
        assert!(is_usage_table(usage_cells::CellTable::NAME));
        assert!(is_usage_table(resources::CredentialTable::NAME));
        assert!(!is_mirror_table(resources::CredentialTable::NAME));

        assert_eq!(
            until_next_hour(0),
            std::time::Duration::from_millis(3_600_000)
        );
        assert_eq!(
            until_next_hour(3_599_500),
            std::time::Duration::from_millis(1_000)
        );
        assert_eq!(
            until_next_hour(1_800_000),
            std::time::Duration::from_millis(1_800_000)
        );
        assert_eq!(
            next_usage_wait(1_800_000, false, None),
            std::time::Duration::from_millis(1_800_000)
        );
        assert_eq!(
            next_usage_wait(1_800_000, false, Some(std::time::Duration::from_secs(300))),
            std::time::Duration::from_secs(300)
        );
        assert_eq!(
            next_usage_wait(3_590_000, false, Some(std::time::Duration::from_secs(300))),
            std::time::Duration::from_millis(10_000)
        );
        assert_eq!(
            next_usage_wait(1_800_000, true, Some(std::time::Duration::from_secs(300))),
            std::time::Duration::from_secs(30)
        );
    }

    fn live(keys: &[&str]) -> std::collections::BTreeSet<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    fn demand(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    fn admitted(
        scheduler: &Scheduler,
        keys: &[&str],
        slots: usize,
        now: Instant,
    ) -> Vec<(String, oneshot::Receiver<()>)> {
        scheduler.admit(demand(keys), &live(keys), slots, now).0
    }

    fn names(admitted: &[(String, oneshot::Receiver<()>)]) -> Vec<&str> {
        admitted.iter().map(|(key, _)| key.as_str()).collect()
    }

    async fn held() -> (oneshot::Sender<()>, impl Future<Output = Settled>) {
        let (release, gate) = oneshot::channel::<()>();
        (release, async move {
            let _ = gate.await;
            Settled::Published
        })
    }

    #[compio::test]
    async fn demand_arriving_while_a_job_runs_publishes_without_waiting_for_it() {
        for stalled_in in ["provider work", "auxiliary work"] {
            let scheduler = Scheduler::default();
            let now = Instant::now();
            let mut first = admitted(&scheduler, &["a"], LOCATION_SLOTS, now);
            assert_eq!(names(&first), ["a"], "{stalled_in}");
            let (release, work) = held().await;
            let a = compio::runtime::spawn({
                let scheduler = scheduler.clone();
                let (key, cancel) = first.remove(0);
                async move {
                    run_job(
                        &scheduler,
                        key,
                        cancel,
                        std::future::pending(),
                        LOCATION_BUDGET,
                        work,
                    )
                    .await
                }
            });
            let mut second = admitted(&scheduler, &["a", "b"], LOCATION_SLOTS, now);
            assert_eq!(
                names(&second),
                ["b"],
                "{stalled_in}: a is not admitted twice"
            );
            let (key, cancel) = second.remove(0);
            ycoding_core::exec::timeout(
                Duration::from_secs(2),
                run_job(
                    &scheduler,
                    key,
                    cancel,
                    std::future::pending(),
                    LOCATION_BUDGET,
                    async { Settled::Published },
                ),
            )
            .await
            .expect("b publishes while a is held");
            assert_eq!(scheduler.running(), 1, "{stalled_in}");
            let _ = release.send(());
            a.await.unwrap();
            assert_eq!(scheduler.running(), 0, "{stalled_in}");
        }
    }

    #[test]
    fn the_first_free_slot_admits_the_next_eligible_job() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let mut first = admitted(&scheduler, &["a", "b", "c"], 2, now);
        assert_eq!(first.len(), 2);
        let (_, waiting) =
            scheduler.admit(demand(&["a", "b", "c"]), &live(&["a", "b", "c"]), 2, now);
        assert!(!waiting);
        let (key, _) = first.remove(0);
        scheduler.settle(&key, Some(Settled::Published), now);
        let next = scheduler
            .admit(demand(&["a", "b", "c"]), &live(&["a", "b", "c"]), 2, now)
            .0;
        assert_eq!(next.len(), 1);
        assert_eq!(scheduler.running(), 2);
        assert!(!first.iter().any(|(running, _)| *running == next[0].0));
    }

    async fn hold_all(
        scheduler: &Scheduler,
        jobs: Vec<(String, oneshot::Receiver<()>)>,
    ) -> (
        Vec<(String, oneshot::Sender<()>)>,
        Vec<compio::runtime::JoinHandle<()>>,
    ) {
        let mut releases = Vec::new();
        let mut running = Vec::new();
        for (key, cancel) in jobs {
            let (release, work) = held().await;
            releases.push((key.clone(), release));
            running.push(compio::runtime::spawn({
                let scheduler = scheduler.clone();
                async move {
                    run_job(
                        &scheduler,
                        key,
                        cancel,
                        std::future::pending(),
                        LOCATION_BUDGET,
                        work,
                    )
                    .await
                }
            }));
        }
        (releases, running)
    }

    #[compio::test]
    async fn a_full_set_of_held_locations_admits_the_next_due_one_on_the_first_release() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let keys = (0..=LOCATION_SLOTS)
            .map(|index| format!("location-{index}"))
            .collect::<Vec<_>>();
        let all = keys.iter().map(String::as_str).collect::<Vec<_>>();
        let first = admitted(&scheduler, &all, LOCATION_SLOTS, now);
        assert_eq!(first.len(), LOCATION_SLOTS);
        let waiting = keys
            .iter()
            .find(|key| !names(&first).contains(&key.as_str()))
            .unwrap()
            .clone();
        let (mut releases, mut running) = hold_all(&scheduler, first).await;
        for _ in 0..3 {
            assert!(admitted(&scheduler, &all, LOCATION_SLOTS, now).is_empty());
        }
        assert_eq!(scheduler.running(), LOCATION_SLOTS);

        let (released, release) = releases.remove(0);
        let _ = release.send(());
        running.remove(0).await.unwrap();
        assert_eq!(scheduler.running(), LOCATION_SLOTS - 1);
        let due = all
            .iter()
            .copied()
            .filter(|key| *key != released)
            .collect::<Vec<_>>();
        let mut next = admitted(&scheduler, &due, LOCATION_SLOTS, now);
        assert_eq!(names(&next), [waiting.as_str()]);
        assert_eq!(scheduler.running(), LOCATION_SLOTS);
        assert!(admitted(&scheduler, &due, LOCATION_SLOTS, now).is_empty());

        let (key, cancel) = next.remove(0);
        ycoding_core::exec::timeout(
            Duration::from_secs(2),
            run_job(
                &scheduler,
                key,
                cancel,
                std::future::pending(),
                LOCATION_BUDGET,
                async { Settled::Published },
            ),
        )
        .await
        .expect("the next due location publishes while the others are still held");
        assert_eq!(scheduler.running(), LOCATION_SLOTS - 1);
        for (_, release) in releases {
            let _ = release.send(());
        }
        for job in running {
            job.await.unwrap();
        }
        assert_eq!(scheduler.running(), 0);
    }

    #[compio::test]
    async fn a_failed_release_frees_its_slot_for_the_next_due_location_and_backs_off_itself() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let keys = (0..=LOCATION_SLOTS)
            .map(|index| format!("location-{index}"))
            .collect::<Vec<_>>();
        let all = keys.iter().map(String::as_str).collect::<Vec<_>>();
        let mut first = admitted(&scheduler, &all, LOCATION_SLOTS, now);
        let waiting = keys
            .iter()
            .find(|key| !names(&first).contains(&key.as_str()))
            .unwrap()
            .clone();
        let (failing, cancel) = first.remove(0);
        let (releases, running) = hold_all(&scheduler, first).await;
        ycoding_core::exec::timeout(
            Duration::from_secs(2),
            run_job(
                &scheduler,
                failing.clone(),
                cancel,
                std::future::pending(),
                Duration::from_millis(20),
                std::future::pending::<Settled>(),
            ),
        )
        .await
        .expect("the stalled location fails at its budget");
        assert_eq!(scheduler.backed_off(), [failing.as_str()]);
        let (next, backed_off) = scheduler.admit(demand(&all), &live(&all), LOCATION_SLOTS, now);
        assert_eq!(names(&next), [waiting.as_str()]);
        assert!(
            backed_off,
            "the failed location is still due but waits out its backoff"
        );
        assert_eq!(scheduler.running(), LOCATION_SLOTS);
        scheduler.settle(&waiting, Some(Settled::Published), now);
        for (_, release) in releases {
            let _ = release.send(());
        }
        for job in running {
            job.await.unwrap();
        }
        assert_eq!(scheduler.running(), 0);
    }

    #[test]
    fn duplicate_demand_for_a_running_key_is_never_admitted_twice() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        assert_eq!(admitted(&scheduler, &["a", "a"], 4, now).len(), 1);
        assert!(admitted(&scheduler, &["a"], 4, now).is_empty());
    }

    #[compio::test]
    async fn a_superseded_owner_is_cancelled_without_backoff() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let (key, cancel) = admitted(&scheduler, &["a#1"], 4, now).remove(0);
        let (_release, work) = held().await;
        let job = compio::runtime::spawn({
            let scheduler = scheduler.clone();
            async move {
                run_job(
                    &scheduler,
                    key,
                    cancel,
                    std::future::pending(),
                    LOCATION_BUDGET,
                    work,
                )
                .await
            }
        });
        let next = scheduler.admit(demand(&["a#2"]), &live(&["a#2"]), 4, now).0;
        assert_eq!(names(&next), ["a#2"]);
        ycoding_core::exec::timeout(Duration::from_secs(2), job)
            .await
            .expect("the stale job ends")
            .unwrap();
        assert_eq!(scheduler.running(), 1);
        assert!(scheduler.backed_off().is_empty());
    }

    #[compio::test]
    async fn a_stalled_job_fails_at_its_budget_backs_off_and_frees_its_slot() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let (key, cancel) = admitted(&scheduler, &["a"], 1, now).remove(0);
        run_job(
            &scheduler,
            key,
            cancel,
            std::future::pending(),
            Duration::from_millis(50),
            std::future::pending::<Settled>(),
        )
        .await;
        assert_eq!(scheduler.running(), 0);
        assert_eq!(scheduler.backed_off(), ["a"]);
        let (ready, waiting) = scheduler.admit(demand(&["a"]), &live(&["a"]), 1, Instant::now());
        assert!(
            ready.is_empty() && waiting,
            "a failed key waits out its backoff"
        );
        let (ready, waiting) = scheduler.admit(
            demand(&["a"]),
            &live(&["a"]),
            1,
            Instant::now() + BACKOFF_FLOOR + Duration::from_secs(1),
        );
        assert_eq!(names(&ready), ["a"]);
        assert!(!waiting);
    }

    #[compio::test]
    async fn a_job_dropped_before_it_settles_frees_its_slot_as_failed() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let (key, cancel) = admitted(&scheduler, &["a"], 1, now).remove(0);
        let outcome = ycoding_core::exec::timeout(
            Duration::from_millis(50),
            run_job(
                &scheduler,
                key,
                cancel,
                std::future::pending(),
                LOCATION_BUDGET,
                std::future::pending::<Settled>(),
            ),
        )
        .await;
        assert!(outcome.is_err());
        assert_eq!(scheduler.running(), 0);
        assert_eq!(scheduler.backed_off(), ["a"]);
    }

    #[compio::test]
    async fn shutdown_ends_running_jobs_without_backoff() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let (key, cancel) = admitted(&scheduler, &["a"], 1, now).remove(0);
        run_job(
            &scheduler,
            key,
            cancel,
            std::future::ready(()),
            LOCATION_BUDGET,
            std::future::pending::<Settled>(),
        )
        .await;
        assert_eq!(scheduler.running(), 0);
        assert!(scheduler.backed_off().is_empty());
    }

    #[test]
    fn lanes_back_off_failed_locations_and_rotate_the_start() {
        let mut lanes = Lanes::default();
        let now = Instant::now();
        let keys = || ["a", "b", "c"].map(str::to_owned).to_vec();
        let (first, waiting) = lanes.schedule(keys(), now, |_| false);
        assert_eq!((first, waiting), (keys(), false));
        lanes.settle("a".into(), Settled::Failed, now);
        let (ready, waiting) = lanes.schedule(keys(), now + Duration::from_secs(1), |_| false);
        assert!(waiting && !ready.contains(&"a".to_owned()) && ready.len() == 2);
        let (ready, waiting) = lanes.schedule(keys(), now + BACKOFF_FLOOR, |_| false);
        assert!(!waiting && ready.contains(&"a".to_owned()));
        lanes.settle("a".into(), Settled::Failed, now + BACKOFF_FLOOR);
        let (_, waiting) = lanes.schedule(keys(), now + BACKOFF_FLOOR + BACKOFF_FLOOR, |_| false);
        assert!(waiting, "the second failure doubles the wait");
        for _ in 0..12 {
            lanes.settle("a".into(), Settled::Failed, now);
        }
        let (_, waiting) = lanes.schedule(keys(), now + BACKOFF_CEILING, |_| false);
        assert!(!waiting, "the wait never exceeds the ceiling");
        lanes.settle("a".into(), Settled::Published, now);
        assert!(lanes.backoff.is_empty());
        let (retired, _) = lanes.schedule(vec!["b".to_owned()], now, |_| false);
        assert_eq!(retired, vec!["b".to_owned()]);
    }

    #[test]
    fn lanes_start_each_round_at_a_different_location() {
        let mut lanes = Lanes::default();
        let keys = (0..8).map(|n| n.to_string()).collect::<Vec<_>>();
        let now = Instant::now();
        let firsts = (0..2)
            .map(|_| {
                let first = lanes.schedule(keys.clone(), now, |_| false).0.remove(0);
                lanes.cursor += 1;
                first
            })
            .collect::<Vec<_>>();
        assert_ne!(firsts[0], firsts[1]);
    }

    #[test]
    fn full_slots_neither_rotate_nor_advance_the_fairness_cursor() {
        let scheduler = Scheduler::default();
        let now = Instant::now();
        let all = ["a", "b", "c", "d"];
        let first = admitted(&scheduler, &all, 2, now);
        assert_eq!(first.len(), 2);
        let cursor = scheduler.state().lanes.cursor;
        assert!(admitted(&scheduler, &all, 2, now).is_empty());
        assert_eq!(scheduler.state().lanes.cursor, cursor);
        let running = first.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
        scheduler.settle(&running[0], Some(Settled::Published), now);
        let next = admitted(&scheduler, &all, 2, now);
        assert_eq!(next.len(), 1);
        assert!(
            !running.contains(&next[0].0),
            "a running key is never rotated into a slot"
        );
    }
}
