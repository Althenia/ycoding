use crate::liveness::{Heartbeat, ProbeGuard, Tripwire};
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender, TryRecvError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use ycoding_core::session::index::SessionIndex;
use ycoding_core::ycoding_store::{
    Client, Error, TableSpec,
    analytics::{
        facts::{self, Consumed, Retirement},
        operations::{self, Metric, Outcome},
    },
    usage_cells, workspace_view,
};

const IDLE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(1);

type Consume = fn(&Client) -> Result<Consumed, Error>;
type Retired = mpsc::Receiver<Result<Retirement, Error>>;

pub(super) struct ViewConsumers {
    stopped: Arc<AtomicBool>,
    shutdown: Arc<WaitQueue>,
    wake: SyncSender<()>,
    task: Option<JoinHandle<()>>,
    _probe: ProbeGuard,
}

impl ViewConsumers {
    pub(super) fn start(client: Client, ready: Option<watch::Receiver<bool>>) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(WaitQueue::new());
        let cursor_advanced = Arc::new(AtomicBool::new(false));
        let heartbeat = Heartbeat::new();
        let exited = Tripwire::new();
        heartbeat.idle();
        let probe = crate::liveness::register_probe("view_consumers", {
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
        let live = stopped.clone();
        let cursor_flag = cursor_advanced.clone();
        client.observe_commits(move |tables| {
            let cursor = tables.contains(&facts::CursorTable::NAME);
            if cursor {
                cursor_flag.store(true, Ordering::Release);
            }
            if cursor
                || tables.contains(&facts::FactTable::NAME)
                || tables.contains(&facts::BackfillTable::NAME)
            {
                let _ = signal.try_send(());
            }
            !live.load(Ordering::Acquire)
        });
        let session_index = SessionIndex::for_client(&client);
        let signal = wake.clone();
        let live = stopped.clone();
        session_index.on_degraded(move || {
            let _ = signal.try_send(());
            !live.load(Ordering::Acquire)
        });
        let worker = Worker {
            client,
            session_index,
            stopped: stopped.clone(),
            shutdown: shutdown.clone(),
            cursor_advanced,
            signal: wake.clone(),
            heartbeat,
        };
        let failed = exited.clone();
        let task = std::thread::Builder::new()
            .name("ycoding-view-consumers".into())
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
        let _ = wake.try_send(());
        Self {
            stopped,
            shutdown,
            wake,
            task,
            _probe: probe,
        }
    }

    pub(super) fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.shutdown.wake_all();
        let _ = self.wake.try_send(());
        if let Some(task) = self.task.take() {
            let _ = task.join();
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
    cursor_advanced: Arc<AtomicBool>,
    signal: SyncSender<()>,
    heartbeat: Arc<Heartbeat>,
}

#[derive(Default)]
struct Pass {
    maintenance: Option<Instant>,
    blocked_until: Option<Instant>,
    retired_since_log: usize,
    retire_again: bool,
    retiring: Option<Retired>,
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
        let mut pass = Pass::default();
        let mut backoff = RETRY;
        while !self.stopped.load(Ordering::Acquire) {
            self.heartbeat.beat();
            let wait = match catch_unwind(AssertUnwindSafe(|| self.step(&mut pass))) {
                Ok(None) => {
                    backoff = RETRY;
                    continue;
                }
                Ok(Some(wait)) => {
                    backoff = RETRY;
                    wait
                }
                Err(_) => {
                    tracing::error!(
                        backoff_ms = backoff.as_millis() as u64,
                        "view consumer iteration panicked; retrying"
                    );
                    let wait = backoff;
                    backoff = (backoff * 2).min(IDLE);
                    wait
                }
            };
            self.heartbeat.idle();
            if matches!(
                incoming.recv_timeout(wait),
                Err(RecvTimeoutError::Disconnected)
            ) {
                break;
            }
        }
        self.heartbeat.idle();
        if let Some(retiring) = pass.retiring.take()
            && retiring.recv_timeout(IDLE).is_err()
        {
            tracing::warn!("change journal retirement still running at shutdown");
        }
        Ok(())
    }

    /// One consumer pass. Returns `None` to run again at once, or how long to wait for a wake.
    fn step(&self, pass: &mut Pass) -> Option<Duration> {
        let consumers: [(&str, Consume); 2] = [
            (workspace_view::CONSUMER, workspace_view::consume),
            (usage_cells::CONSUMER, usage_cells::consume),
        ];
        let mut behind = false;
        let mut advanced = false;
        let mut failed = false;
        for (name, consume) in &consumers {
            let started = Instant::now();
            match consume(&self.client) {
                Ok(consumed) => {
                    let lag = consumed.position.behind().max(0) as u64;
                    operations::record(Metric::ProjectionLag, lag, Outcome::Ok);
                    if consumed.changed || lag > 0 {
                        operations::record(
                            Metric::ProjectionWorkMicros,
                            started.elapsed().as_micros() as u64,
                            Outcome::Ok,
                        );
                    }
                    advanced |= consumed.changed;
                    behind |= consumed.changed || lag > 0;
                }
                Err(error) => {
                    operations::record(
                        Metric::ProjectionWorkMicros,
                        started.elapsed().as_micros() as u64,
                        Outcome::Failed,
                    );
                    failed = true;
                    tracing::error!("view consumer {name} failed ({error:?})");
                }
            }
        }
        if self.session_index.is_degraded() {
            let started = Instant::now();
            match self.session_index.recover_if_needed(&self.client) {
                Ok(true) => {
                    operations::record(
                        Metric::ProjectionWorkMicros,
                        started.elapsed().as_micros() as u64,
                        Outcome::Ok,
                    );
                    tracing::info!("session index projection recovered");
                }
                Ok(false) => {}
                Err(error) => {
                    failed = true;
                    operations::record(
                        Metric::ProjectionWorkMicros,
                        started.elapsed().as_micros() as u64,
                        Outcome::Failed,
                    );
                    tracing::error!(%error, "session index projection recovery failed");
                }
            }
        }
        if let Some(retiring) = &pass.retiring {
            match retiring.try_recv() {
                Ok(result) => {
                    pass.retiring = None;
                    settle_retirement(pass, result);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    pass.retiring = None;
                    settle_retirement(
                        pass,
                        Err(Error::Rejected(
                            "change journal retirement ended without a result",
                        )),
                    );
                }
            }
        }
        let now = Instant::now();
        let cursor_moved = self.cursor_advanced.swap(false, Ordering::AcqRel);
        let can_retire = pass.blocked_until.is_none_or(|until| now >= until);
        let due = pass
            .maintenance
            .is_none_or(|maintenance| now >= maintenance);
        if pass.retiring.is_none()
            && can_retire
            && (advanced || cursor_moved || due || pass.retire_again)
        {
            pass.blocked_until = None;
            pass.retire_again = false;
            self.retire(pass);
        }
        if behind && !failed {
            return None;
        }
        Some(if failed { RETRY } else { IDLE })
    }

    /// Runs one retirement batch on the blocking pool. Retirement may take the one-time pruning
    /// backup, so it never holds this thread: the projections keep advancing meanwhile and the
    /// finished batch wakes the next pass.
    fn retire(&self, pass: &mut Pass) {
        let (settled, retired) = mpsc::sync_channel(1);
        let client = self.client.clone();
        let signal = self.signal.clone();
        let dispatched = ycoding_core::exec::try_spawn_blocking(move || {
            let _ = settled.send(facts::retire_batch(
                &client,
                crate::ids::now_millis(),
                ycoding_core::session::history_pruning::free_bytes,
            ));
            let _ = signal.try_send(());
        });
        match dispatched {
            Ok(handle) => {
                handle.detach();
                pass.retiring = Some(retired);
            }
            Err(error) => {
                tracing::warn!(%error, "change journal retirement could not be dispatched");
                let next = Instant::now() + RETRY;
                pass.blocked_until = Some(next);
                pass.maintenance = Some(next);
            }
        }
    }
}

fn settle_retirement(pass: &mut Pass, result: Result<Retirement, Error>) {
    match result {
        Ok(Retirement::Retired(count)) => {
            pass.retired_since_log = pass.retired_since_log.saturating_add(count);
            pass.retire_again = true;
        }
        Ok(Retirement::Idle) => {
            if pass.retired_since_log > 0 {
                tracing::debug!(
                    retired = pass.retired_since_log,
                    "change journal facts retired"
                );
                pass.retired_since_log = 0;
            }
            pass.maintenance = Some(Instant::now() + IDLE);
        }
        Ok(Retirement::Blocked { notice }) => {
            if let Some(reason) = notice {
                tracing::warn!(%reason, "change journal retirement paused");
            }
            let next = Instant::now() + IDLE;
            pass.blocked_until = Some(next);
            pass.maintenance = Some(next);
        }
        Err(error) => {
            tracing::error!(%error, "change journal retirement failed");
            let next = Instant::now() + RETRY;
            pass.blocked_until = Some(next);
            pass.maintenance = Some(next);
        }
    }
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
