use crate::liveness::{Heartbeat, ProbeGuard, Tripwire};
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use ycoding_core::session::index::SessionIndex;
use ycoding_core::ycoding_store::{
    Client, Error, TableSpec,
    analytics::{
        facts::{self, Retirement},
        operations::{self, Metric, Outcome},
    },
    usage_cells, workspace_view,
};

const IDLE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(1);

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
    wake: SyncSender<()>,
    task: Option<JoinHandle<()>>,
    _probe: ProbeGuard,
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
        let (wake, incoming) = mpsc::sync_channel(1);
        let signal = wake.clone();
        let live = self.stopped.clone();
        match lane {
            Lane::Recovery => session_index.on_degraded(move || {
                let _ = signal.try_send(());
                !live.load(Ordering::Acquire)
            }),
            _ => client.observe_commits(move |tables| {
                if live.load(Ordering::Acquire) {
                    return false;
                }
                let relevant = match lane {
                    Lane::Workspace | Lane::Usage => {
                        tables.contains(&facts::FactTable::NAME)
                            && tables.contains(
                                &ycoding_core::ycoding_store::resources::SequenceTable::NAME,
                            )
                    }
                    Lane::Retirement => {
                        tables.contains(&facts::CursorTable::NAME)
                            || tables.contains(&facts::BackfillTable::NAME)
                    }
                    Lane::Recovery => false,
                };
                if relevant {
                    let _ = signal.try_send(());
                }
                true
            }),
        }
        let worker = Worker {
            lane,
            client,
            session_index,
            stopped: self.stopped.clone(),
            shutdown: self.shutdown.clone(),
            heartbeat,
        };
        let failed = exited.clone();
        let task = std::thread::Builder::new()
            .name(format!("ycoding-{}", lane.name()))
            .spawn(
                move || match catch_unwind(AssertUnwindSafe(|| worker.run(incoming, ready))) {
                    Ok(Ok(())) => {}
                    Ok(Err(reason)) => {
                        tracing::error!(reason, "view consumers worker stopped");
                        failed.trip();
                    }
                    Err(_) => {
                        tracing::error!("view consumers worker panicked outside an iteration");
                        failed.trip();
                    }
                },
            );
        let task = match task {
            Ok(task) => Some(task),
            Err(error) => {
                tracing::error!("view consumers failed to start ({error})");
                exited.trip();
                None
            }
        };
        self.workers.push(Running {
            wake,
            task,
            _probe: probe,
        });
    }

    pub(super) fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.shutdown.wake_all();
        for worker in &self.workers {
            let _ = worker.wake.try_send(());
        }
        for worker in &mut self.workers {
            if let Some(task) = worker.task.take() {
                let _ = task.join();
            }
        }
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
}

impl Worker {
    fn admitted(&self, ready: Option<watch::Receiver<bool>>) -> Result<bool, &'static str> {
        let Some(mut ready) = ready else {
            return Ok(true);
        };
        let Ok(runtime) = compio::runtime::Runtime::new() else {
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

    fn run(
        &self,
        incoming: mpsc::Receiver<()>,
        ready: Option<watch::Receiver<bool>>,
    ) -> Result<(), &'static str> {
        if !self.admitted(ready)? {
            return Ok(());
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
                Ok(Next::Park) => {
                    backoff = RETRY;
                    if incoming.recv().is_err() {
                        break;
                    }
                }
                Ok(Next::Blocked) => self.delay(&incoming, IDLE),
                Err(error) => {
                    operations::record(
                        Metric::ProjectionWorkMicros,
                        start.elapsed().as_micros() as u64,
                        Outcome::Failed,
                    );
                    tracing::error!(consumer = self.lane.name(), retry_ms = backoff.as_millis() as u64, %error, "view worker failed; retaining checkpoint");
                    self.delay(&incoming, backoff);
                    backoff = (backoff * 2).min(IDLE);
                }
            }
        }
        Ok(())
    }

    fn delay(&self, incoming: &Receiver<()>, duration: Duration) {
        let until = Instant::now() + duration;
        while !self.stopped.load(Ordering::Acquire) {
            let Some(remaining) = until.checked_duration_since(Instant::now()) else {
                break;
            };
            if incoming.recv_timeout(remaining).is_err() {
                break;
            }
        }
    }

    fn step(&self) -> Result<Next, Error> {
        let started = Instant::now();
        let consumed = match self.lane {
            Lane::Workspace => workspace_view::consume(&self.client)?,
            Lane::Usage => usage_cells::consume(&self.client)?,
            Lane::Recovery => {
                if self.session_index.recover_if_needed(&self.client)? {
                    operations::record(
                        Metric::ProjectionWorkMicros,
                        started.elapsed().as_micros() as u64,
                        Outcome::Ok,
                    );
                    tracing::info!("session index projection recovered");
                }
                return Ok(Next::Park);
            }
            Lane::Retirement => {
                return Ok(
                    match facts::retire_batch(
                        &self.client,
                        crate::ids::now_millis(),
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
        store.observe_commits(move |tables| {
            if tables.contains(&workspace_view::ViewTable::NAME) {
                let _ = published.try_send(());
                return false;
            }
            true
        });
        let mut consumers = ViewConsumers::start(store.client(), None);
        parked.recv_timeout(Duration::from_secs(5)).unwrap();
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
        let snapshot = store.snapshot().unwrap();
        let position = workspace_view::position(&snapshot).unwrap();
        let rows = workspace_view::list(&snapshot, false).unwrap();
        drop(snapshot);
        release.send(()).unwrap();
        consumers.stop();
        store.shutdown().unwrap();

        progress.expect("workspace commit waited for unrelated usage validation");
        assert!(position.high_water > 0);
        assert_eq!(position.cursor, position.high_water);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].project_id.as_str(), Some("prj_independent"));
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
