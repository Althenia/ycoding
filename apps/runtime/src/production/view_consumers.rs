use crate::liveness::{Heartbeat, ProbeGuard, Tripwire};
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_core::session::index::{DegradationObservation, SessionIndex};
use ycoding_core::ycoding_store::{
    Client, Error, TableSpec,
    analytics::{
        facts::{self, Retirement},
        operations::{self, Metric, Outcome},
    },
    usage_cells, workspace_view,
};

const IDLE: Duration = Duration::from_secs(30);
const RETIREMENT_BOUND: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(1);
const REBUILD_REPORT_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
enum Lane {
    Workspace,
    Usage,
    Recovery,
    Retirement,
}

impl Lane {
    fn name(self) -> &'static str {
        match self {
            Self::Workspace => workspace_view::CONSUMER,
            Self::Usage => usage_cells::CONSUMER,
            Self::Recovery => "session_index_recovery",
            Self::Retirement => "journal_retirement",
        }
    }
}

pub(super) struct ViewConsumers {
    stopped: Arc<AtomicBool>,
    shutdown: Arc<WaitQueue>,
    workers: Vec<Running>,
}

struct Running {
    worker: Arc<Worker>,
    _observation: Option<ycoding_core::ycoding_store::Observation>,
    _recovery: Option<DegradationObservation>,
    _probe: ProbeGuard,
}

#[derive(Default)]
struct Activity {
    ready: Option<watch::Receiver<bool>>,
    scheduled: bool,
    running: bool,
    pending: bool,
    late: bool,
}

impl ViewConsumers {
    pub(super) fn start(client: Client, ready: Option<watch::Receiver<bool>>) -> Self {
        let mut consumers = Self {
            stopped: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(WaitQueue::new()),
            workers: Vec::new(),
        };
        let index = SessionIndex::for_client(&client);
        for lane in [
            Lane::Workspace,
            Lane::Usage,
            Lane::Recovery,
            Lane::Retirement,
        ] {
            consumers.start_lane(lane, client.clone(), index.clone(), ready.clone());
        }
        consumers
    }

    fn start_lane(
        &mut self,
        lane: Lane,
        client: Client,
        session_index: Arc<SessionIndex>,
        ready: Option<watch::Receiver<bool>>,
    ) {
        let heartbeat = Heartbeat::new();
        let exited = Tripwire::new();
        heartbeat.idle();
        let probe = crate::liveness::register_probe(lane.name(), {
            let heartbeat = heartbeat.clone();
            let exited = exited.clone();
            Arc::new(move |bound| {
                if exited.tripped(bound) {
                    Some("worker_exited")
                } else {
                    heartbeat.stalled(bound).then_some("consumer_stalled")
                }
            })
        });
        let worker = Arc::new(Worker {
            lane,
            client: client.clone(),
            session_index: session_index.clone(),
            stopped: self.stopped.clone(),
            shutdown: self.shutdown.clone(),
            heartbeat,
            exited,
            activity: Mutex::new(Activity {
                ready,
                ..Activity::default()
            }),
            changed: Condvar::new(),
            rebuilds: Mutex::default(),
        });
        let signal = Arc::downgrade(&worker);
        let recovery = matches!(lane, Lane::Recovery).then(|| {
            let signal = signal.clone();
            session_index.on_degraded(move || signal.upgrade().is_some_and(|worker| worker.wake()))
        });
        let observation = client
            .observe_commit_batches(move |tables| {
                let relevant = match lane {
                    Lane::Workspace | Lane::Usage | Lane::Recovery => {
                        tables.contains(&facts::FactTable::NAME)
                            && tables.contains(
                                &ycoding_core::ycoding_store::resources::SequenceTable::NAME,
                            )
                    }
                    Lane::Retirement => {
                        tables.contains(&facts::CursorTable::NAME)
                            || tables
                                .contains(&ycoding_core::ycoding_store::resources::KvTable::NAME)
                            || tables.contains(&facts::BackfillTable::NAME)
                    }
                };
                !relevant || signal.upgrade().is_some_and(|worker| worker.wake())
            })
            .inspect_err(|error| {
                worker.exited.trip();
                tracing::error!(consumer = lane.name(), %error, "view observer unavailable");
            })
            .ok();
        worker.wake();
        self.workers.push(Running {
            worker,
            _observation: observation,
            _recovery: recovery,
            _probe: probe,
        });
    }

    pub(super) fn signal(&self) {
        self.stopped.store(true, Ordering::Release);
        self.shutdown.wake_all();
        for lane in &self.workers {
            let _activity = lane
                .worker
                .activity
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            lane.worker.changed.notify_all();
        }
    }

    pub(super) fn stop(&mut self) -> bool {
        self.stop_within(RETIREMENT_BOUND)
    }

    fn stop_within(&mut self, bound: Duration) -> bool {
        self.signal();
        let deadline = Instant::now() + bound;
        let mut drained = true;
        for lane in self.workers.drain(..) {
            let worker = lane.worker;
            let state = worker
                .activity
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let (mut state, _) = worker
                .changed
                .wait_timeout_while(
                    state,
                    deadline.saturating_duration_since(Instant::now()),
                    |state| state.running,
                )
                .unwrap_or_else(PoisonError::into_inner);
            if state.running {
                state.late = true;
                drained = false;
                tracing::warn!(
                    consumer = worker.lane.name(),
                    "view worker retirement pending"
                );
            }
        }
        drained
    }
}

impl Drop for ViewConsumers {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker {
    client: Client,
    session_index: Arc<SessionIndex>,
    stopped: Arc<AtomicBool>,
    shutdown: Arc<WaitQueue>,
    lane: Lane,
    heartbeat: Arc<Heartbeat>,
    exited: Arc<Tripwire>,
    activity: Mutex<Activity>,
    changed: Condvar,
    rebuilds: Mutex<(Option<Instant>, u64)>,
}

impl Worker {
    fn wake(self: &Arc<Self>) -> bool {
        let mut state = self.activity.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        if state.scheduled {
            state.pending = true;
            return true;
        }
        state.scheduled = true;
        drop(state);
        let weak = Arc::downgrade(self);
        if let Err(error) = ycoding_core::exec::submit_projection(move || {
            if let Some(worker) = weak.upgrade() {
                worker.run();
            }
        }) {
            self.activity
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .scheduled = false;
            self.exited.trip();
            tracing::error!(consumer = self.lane.name(), %error, "view worker unavailable");
        }
        true
    }

    fn run(&self) {
        let mut state = self.activity.lock().unwrap_or_else(PoisonError::into_inner);
        state.running = true;
        while !self.stopped.load(Ordering::Acquire) {
            let ready = state.ready.take();
            state.pending = false;
            drop(state);
            let outcome = catch_unwind(AssertUnwindSafe(|| self.process(ready)));
            state = self.activity.lock().unwrap_or_else(PoisonError::into_inner);
            match outcome {
                Ok(Ok(true)) if state.pending => continue,
                Ok(Ok(false)) => self.stopped.store(true, Ordering::Release),
                Ok(Ok(true)) => {}
                Ok(Err(reason)) => {
                    self.exited.trip();
                    tracing::error!(reason, "view worker stopped");
                }
                Err(_) => {
                    self.exited.trip();
                    tracing::error!("view worker panicked outside an iteration");
                }
            }
            break;
        }
        state.running = false;
        state.scheduled = false;
        self.changed.notify_all();
        if state.late {
            tracing::info!(consumer = self.lane.name(), "late view worker retired");
        }
    }
    fn admitted(&self, ready: Option<watch::Receiver<bool>>) -> Result<bool, &'static str> {
        let Some(mut ready) = ready else {
            return Ok(true);
        };
        let Ok(runtime) = ycoding_core::exec::build_runtime() else {
            return Err("readiness_runtime_unavailable");
        };
        Ok(runtime.block_on(async {
            let mut halted = std::pin::pin!(self.shutdown.wait());
            let _ = halted.as_mut().subscribe();
            if self.stopped.load(Ordering::Acquire) {
                return false;
            }
            let waited = {
                let ready_wait = std::pin::pin!(ready.wait_for(|ready| *ready));
                match futures_util::future::select(halted, ready_wait).await {
                    futures_util::future::Either::Left(_) => Some(false),
                    futures_util::future::Either::Right((Ok(_), _)) => Some(true),
                    futures_util::future::Either::Right((Err(_), _)) => None,
                }
            };
            waited.unwrap_or_else(|| *ready.borrow_and_update())
        }))
    }

    fn process(&self, ready: Option<watch::Receiver<bool>>) -> Result<bool, &'static str> {
        if !self.admitted(ready)? {
            return Ok(false);
        }
        let mut backoff = RETRY;
        while !self.stopped.load(Ordering::Acquire) {
            self.heartbeat.beat();
            let start = Instant::now();
            let result = catch_unwind(AssertUnwindSafe(|| self.step()))
                .unwrap_or(Err(Error::Rejected("view worker panicked")));
            self.heartbeat.idle();
            match result {
                Ok(Next::More) => {
                    backoff = RETRY;
                    continue;
                }
                Ok(Next::Park) => break,
                Ok(Next::Blocked) => self.delay(IDLE),
                Err(error) => {
                    operations::record(
                        Metric::ProjectionWorkMicros,
                        start.elapsed().as_micros() as u64,
                        Outcome::Failed,
                    );
                    tracing::error!(consumer = self.lane.name(), retry_ms = backoff.as_millis() as u64, %error, "view worker failed; retaining checkpoint");
                    self.delay(backoff);
                    backoff = (backoff * 2).min(IDLE);
                }
            }
        }
        Ok(true)
    }

    fn delay(&self, duration: Duration) {
        let state = self.activity.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            self.changed
                .wait_timeout_while(state, duration, |_| !self.stopped.load(Ordering::Acquire))
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    fn step(&self) -> Result<Next, Error> {
        let started = Instant::now();
        let consumed = match self.lane {
            Lane::Workspace => workspace_view::consume(&self.client)?,
            Lane::Usage => usage_cells::consume(&self.client)?,
            Lane::Recovery => {
                let heartbeat = self.heartbeat.clone();
                let recovery = self.session_index.recover_if_needed_observed(
                    &self.client,
                    std::rc::Rc::new(move || heartbeat.beat()),
                )?;
                if recovery.recovered {
                    operations::record(
                        Metric::ProjectionWorkMicros,
                        started.elapsed().as_micros() as u64,
                        Outcome::Ok,
                    );
                }
                if let Some(reason) = recovery.reason {
                    let mut rebuilds = self.rebuilds.lock().unwrap_or_else(PoisonError::into_inner);
                    rebuilds.1 += 1;
                    if rebuilds
                        .0
                        .is_none_or(|reported| reported.elapsed() >= REBUILD_REPORT_INTERVAL)
                    {
                        tracing::info!(
                            reason,
                            rebuilds = rebuilds.1,
                            "session index projection recovered"
                        );
                        *rebuilds = (Some(Instant::now()), 0);
                    }
                }
                return Ok(if recovery.more {
                    Next::More
                } else {
                    Next::Park
                });
            }
            Lane::Retirement => {
                return Ok(
                    match facts::retire_batch(
                        &self.client,
                        crate::ids::now_millis(),
                        self.session_index.retirement_hold(&self.client)?,
                        ycoding_core::session::history_pruning::free_bytes,
                    )? {
                        Retirement::Retired(_) => Next::More,
                        Retirement::Idle => Next::Park,
                        Retirement::Blocked { notice } => {
                            if let Some(reason) = notice {
                                tracing::warn!(%reason, "change journal retirement paused");
                            }
                            Next::Blocked
                        }
                    },
                );
            }
        };
        let lag = consumed.position.behind().max(0) as u64;
        operations::record(Metric::ProjectionLag, lag, Outcome::Ok);
        if consumed.changed || lag > 0 {
            operations::record(
                Metric::ProjectionWorkMicros,
                started.elapsed().as_micros() as u64,
                Outcome::Ok,
            );
            Ok(Next::More)
        } else {
            Ok(Next::Park)
        }
    }
}

enum Next {
    More,
    Park,
    Blocked,
}

#[cfg(test)]
mod tests {
    use super::{ViewConsumers, facts, usage_cells, workspace_view};
    use see::sync as watch;
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };
    use ycoding_core::ycoding_store::{Metadata, Options, Store, native, project};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("ycoding-{name}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn worker_lifecycle_stopped_view_callbacks_release_without_another_commit() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([10; 16], 1),
        )
        .unwrap();
        let index = super::SessionIndex::for_client(&store);
        let (_ready, gate) = watch::channel(false);
        let consumers = ViewConsumers::start(store.client(), Some(gate));
        let stopped = std::sync::Arc::downgrade(&consumers.stopped);
        drop(consumers);
        assert!(store.drain_observers(Duration::from_secs(2)));
        assert!(
            stopped.upgrade().is_none(),
            "retired consumers kept their callbacks and channels"
        );
        drop(index);
        store.shutdown().unwrap();
    }

    #[test]
    fn worker_lifecycle_view_shutdown_waits_for_a_worker_still_finishing_its_step() {
        let dir = std::mem::ManuallyDrop::new(TempDir::new("busy-view"));
        eprintln!("kept case folder: {}", dir.0.display());
        let file = dir.0.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);
        Store::initialize(&file, Options::core(), catalog, Metadata::new([20; 16], 1))
            .unwrap()
            .shutdown()
            .unwrap();
        let store = Store::open(&file, Options::core(), catalog).unwrap();
        let (entered, parked) = std::sync::mpsc::sync_channel(1);
        let (release, gate) = std::sync::mpsc::sync_channel::<()>(1);
        let subscription = usage_cells::on_validated(&store, move || {
            entered.send(()).unwrap();
            let _ = gate.recv_timeout(Duration::from_secs(3));
        });
        let mut consumers = ViewConsumers::start(store.client(), None);
        parked.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = Instant::now();
        let drained = consumers.stop();
        let elapsed = start.elapsed();
        drop(release);
        drop(subscription);
        drop(consumers);
        store.shutdown().unwrap();
        assert!(drained, "a working view worker was reported as stuck");
        assert!(
            elapsed >= Duration::from_secs(2) && elapsed < Duration::from_secs(10),
            "shutdown took {elapsed:?} for a three second step"
        );
    }

    #[test]
    fn worker_lifecycle_view_shutdown_reports_a_worker_that_never_retires() {
        let dir = std::mem::ManuallyDrop::new(TempDir::new("stalled-view"));
        eprintln!("kept case folder: {}", dir.0.display());
        let file = dir.0.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);
        Store::initialize(&file, Options::core(), catalog, Metadata::new([19; 16], 1))
            .unwrap()
            .shutdown()
            .unwrap();
        let store = Store::open(&file, Options::core(), catalog).unwrap();
        let (entered, parked) = std::sync::mpsc::sync_channel(1);
        let (release, gate) = std::sync::mpsc::sync_channel(1);
        let (finished, done) = std::sync::mpsc::sync_channel(1);
        let subscription = usage_cells::on_validated(&store, move || {
            entered.send(()).unwrap();
            let _ = gate.recv_timeout(Duration::from_secs(6));
            finished.send(()).unwrap();
        });
        let mut consumers = ViewConsumers::start(store.client(), None);
        parked.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = Instant::now();
        let drained = consumers.stop_within(Duration::from_secs(2));
        let elapsed = start.elapsed();
        let _ = release.send(());
        done.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(subscription);
        drop(consumers);
        store.shutdown().unwrap();
        assert!(
            elapsed < Duration::from_secs(4),
            "stalled projection owned shutdown for {elapsed:?}"
        );
        assert!(!drained);
    }

    #[test]
    fn workspace_advances_while_usage_validation_is_parked() {
        use std::sync::mpsc;
        use ycoding_core::ycoding_store::TableSpec;

        let dir = TempDir::new("independent-views");
        let file = dir.0.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);
        Store::initialize(&file, Options::core(), catalog, Metadata::new([22; 16], 1))
            .unwrap()
            .shutdown()
            .unwrap();
        let store = Store::open(&file, Options::core(), catalog).unwrap();
        facts::ensure_consumer(&store, "test_pin").unwrap();
        let (entered, parked) = mpsc::sync_channel(1);
        let (release, gate) = mpsc::sync_channel(1);
        let _subscription = usage_cells::on_validated(&store, move || {
            entered.send(()).unwrap();
            let _ = gate.recv_timeout(Duration::from_secs(15));
        });
        let (published, observed) = mpsc::sync_channel(1);
        let _commit_observation = store.observe_commits(move |tables| {
            if tables.contains(&workspace_view::ViewTable::NAME) {
                let _ = published.try_send(());
                return false;
            }
            true
        });
        let mut consumers = ViewConsumers::start(store.client(), None);
        parked.recv_timeout(Duration::from_secs(5)).unwrap();
        let recovery = &consumers
            .workers
            .iter()
            .find(|running| matches!(running.worker.lane, super::Lane::Recovery))
            .unwrap()
            .worker;
        let settled = || {
            let state = recovery.activity.lock().unwrap();
            let (state, _) = recovery
                .changed
                .wait_timeout_while(state, Duration::from_secs(3), |state| state.scheduled)
                .unwrap();
            assert!(!state.scheduled, "projection recovery did not settle");
            drop(state);
            recovery.session_index.durable_lag(&store).unwrap()
        };
        assert_eq!(settled().partitions_needing_rebuild, 0);
        store
            .submit(|tx| {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: "prj_independent".into(),
                        worktree: "/synthetic/independent".into(),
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
        let progress = observed.recv_timeout(Duration::from_secs(3));
        assert!(store.drain_observers(Duration::from_secs(3)));
        let lag = settled();
        let snapshot = store.snapshot().unwrap();
        let position = workspace_view::position(&snapshot).unwrap();
        let rows = workspace_view::list(&snapshot, false).unwrap();
        drop(snapshot);
        release.send(()).unwrap();
        consumers.stop();
        store.shutdown().unwrap();

        progress.expect("workspace commit waited for unrelated usage validation");
        assert_eq!(
            lag.uningested_facts, 0,
            "a healthy projection must follow new commits without a restart"
        );
        assert_eq!(lag.total_pending, 0);
        assert!(position.high_water > 0);
        assert_eq!(position.cursor, position.high_water);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].project_id.as_str(), Some("prj_independent"));
    }

    #[test]
    fn recovery_lane_drains_a_backlog_larger_than_one_slice_without_another_commit() {
        let dir = TempDir::new("recovery-backlog");
        let file = dir.0.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);
        let store =
            Store::initialize(&file, Options::core(), catalog, Metadata::new([23; 16], 1)).unwrap();
        store
            .submit(|tx| {
                for n in 0..400 {
                    project::ProjectTable::insert(
                        tx,
                        &project::Project {
                            id: format!("prj_backlog_{n:03}").into(),
                            worktree: format!("/synthetic/backlog/{n:03}").into(),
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
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let mut consumers = ViewConsumers::start(store.client(), None);
        let index = consumers
            .workers
            .iter()
            .find(|running| matches!(running.worker.lane, super::Lane::Recovery))
            .unwrap()
            .worker
            .session_index
            .clone();
        let deadline = Instant::now() + Duration::from_secs(20);
        let lag = loop {
            let lag = index.durable_lag(&store).unwrap();
            if (lag.uningested_facts == 0 && lag.total_pending == 0) || Instant::now() > deadline {
                break lag;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        consumers.stop();
        drop(index);
        store.shutdown().unwrap();
        assert_eq!(
            (
                lag.uningested_facts,
                lag.total_pending,
                lag.partitions_needing_rebuild
            ),
            (0, 0, 0),
            "recovery parked with work left after a bounded slice"
        );
    }

    #[compio::test]
    async fn view_consumers_waits_for_readiness_and_stops_cleanly_while_gated() {
        let dir = TempDir::new("view-consumers-ready");
        let file = dir.0.join("core.redb");
        let store = Store::initialize(
            &file,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([21; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: "prj_gated".into(),
                        worktree: "/synthetic/gated".into(),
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
        let initial = store.snapshot().unwrap();
        let workspace_pos = facts::position(&initial, workspace_view::CONSUMER).unwrap();
        let usage_pos = facts::position(&initial, usage_cells::CONSUMER).unwrap();
        assert!(workspace_pos.high_water > 0);
        assert_eq!(workspace_pos.cursor, 0);
        assert_eq!(usage_pos.cursor, 0);
        drop(initial);

        let (_tx_unused, rx_unused) = watch::channel(false);
        let mut gated = ViewConsumers::start(store.client(), Some(rx_unused));
        ycoding_core::exec::sleep(Duration::from_millis(150)).await;
        let snapshot = store.snapshot().unwrap();
        assert_eq!(
            facts::position(&snapshot, workspace_view::CONSUMER)
                .unwrap()
                .cursor,
            0,
            "workspace_view consumer ran before readiness"
        );
        assert_eq!(
            facts::position(&snapshot, usage_cells::CONSUMER)
                .unwrap()
                .cursor,
            0,
            "usage_cells consumer ran before readiness"
        );
        drop(snapshot);

        ycoding_core::exec::timeout(
            Duration::from_secs(2),
            ycoding_core::exec::spawn_blocking(move || gated.stop()),
        )
        .await
        .expect("stop() hung while waiting for readiness")
        .unwrap();

        let (ready_tx, ready_rx) = watch::channel(false);
        let mut consumers = ViewConsumers::start(store.client(), Some(ready_rx));
        ycoding_core::exec::sleep(Duration::from_millis(150)).await;
        let snapshot = store.snapshot().unwrap();
        assert_eq!(
            facts::position(&snapshot, workspace_view::CONSUMER)
                .unwrap()
                .cursor,
            0
        );
        assert_eq!(
            facts::position(&snapshot, usage_cells::CONSUMER)
                .unwrap()
                .cursor,
            0
        );
        drop(snapshot);

        let _ = ready_tx.send_replace(true);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = store.snapshot().unwrap();
            let ws = facts::position(&snapshot, workspace_view::CONSUMER).unwrap();
            let uc = facts::position(&snapshot, usage_cells::CONSUMER).unwrap();
            drop(snapshot);
            if ws.cursor == ws.high_water && uc.cursor == uc.high_water {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "view consumers did not catch up after readiness: ws={ws:?}, uc={uc:?}"
            );
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
        ycoding_core::exec::spawn_blocking(move || consumers.stop())
            .await
            .unwrap();
        store.shutdown().unwrap();
    }
}
