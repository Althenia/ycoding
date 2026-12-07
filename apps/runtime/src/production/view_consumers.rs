use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use ycoding_core::session::index::SessionIndex;
use ycoding_core::ycoding_store::{
    Client, Error, TableSpec,
    analytics::facts::{self, Consumed, Retirement},
    usage_cells, workspace_view,
};

const IDLE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(1);

type Consume = fn(&Client) -> Result<Consumed, Error>;

pub(super) struct ViewConsumers {
    stopped: Arc<AtomicBool>,
    shutdown: Arc<WaitQueue>,
    wake: SyncSender<()>,
    task: Option<JoinHandle<()>>,
}

impl ViewConsumers {
    pub(super) fn start(client: Client, ready: Option<watch::Receiver<bool>>) -> Option<Self> {
        let stopped = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(WaitQueue::new());
        let cursor_advanced = Arc::new(AtomicBool::new(false));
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
        let live = stopped.clone();
        let halt = shutdown.clone();
        let task = match std::thread::Builder::new()
            .name("ycoding-view-consumers".into())
            .spawn(move || {
                run(
                    client,
                    session_index,
                    live,
                    halt,
                    cursor_advanced,
                    incoming,
                    ready,
                )
            }) {
            Ok(task) => task,
            Err(error) => {
                stopped.store(true, Ordering::Release);
                tracing::error!("view consumers failed to start ({error})");
                return None;
            }
        };
        let _ = wake.try_send(());
        Some(Self {
            stopped,
            shutdown,
            wake,
            task: Some(task),
        })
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

fn run(
    client: Client,
    session_index: Arc<SessionIndex>,
    stopped: Arc<AtomicBool>,
    shutdown: Arc<WaitQueue>,
    cursor_advanced: Arc<AtomicBool>,
    incoming: mpsc::Receiver<()>,
    ready: Option<watch::Receiver<bool>>,
) {
    if let Some(mut ready) = ready {
        let Ok(runtime) = compio::runtime::Runtime::new() else {
            return;
        };
        let admitted = runtime.block_on(async {
            let mut halted = std::pin::pin!(shutdown.wait());
            let _ = halted.as_mut().subscribe();
            if stopped.load(Ordering::Acquire) {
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
        });
        if !admitted {
            return;
        }
    }
    let consumers: [(&str, Consume); 2] = [
        (workspace_view::CONSUMER, workspace_view::consume),
        (usage_cells::CONSUMER, usage_cells::consume),
    ];
    let mut maintenance = Instant::now();
    let mut blocked_until: Option<Instant> = None;
    let mut reclaimed_rows = false;
    let mut retired_since_log = 0usize;
    while !stopped.load(Ordering::Acquire) {
        let mut behind = false;
        let mut advanced = false;
        let mut failed = false;
        for (name, consume) in &consumers {
            match consume(&client) {
                Ok(consumed) => {
                    advanced |= consumed.changed;
                    behind |= consumed.changed || consumed.position.behind() > 0;
                }
                Err(error) => {
                    failed = true;
                    tracing::error!("view consumer {name} failed ({error:?})");
                }
            }
        }
        if session_index.is_degraded() {
            match session_index.recover_if_needed(&client) {
                Ok(true) => {
                    tracing::info!("session index projection recovered");
                }
                Ok(false) => {}
                Err(error) => {
                    failed = true;
                    tracing::error!(%error, "session index projection recovery failed");
                }
            }
        }
        let now = Instant::now();
        let cursor_moved = cursor_advanced.swap(false, Ordering::AcqRel);
        let can_retire = blocked_until.is_none_or(|until| now >= until);
        if can_retire && (advanced || cursor_moved || now >= maintenance) {
            blocked_until = None;
            match facts::retire_batch(
                &client,
                crate::ids::now_millis(),
                ycoding_core::session::history_pruning::free_bytes,
            ) {
                Ok(Retirement::Retired(count)) => {
                    retired_since_log = retired_since_log.saturating_add(count);
                    reclaimed_rows = true;
                    continue;
                }
                Ok(Retirement::Idle) => {
                    if retired_since_log > 0 {
                        tracing::debug!(
                            retired = retired_since_log,
                            "change journal facts retired"
                        );
                        retired_since_log = 0;
                    }
                    if reclaimed_rows {
                        match client
                            .reclaim_compacted()
                            .and_then(|receipt| receipt.wait())
                        {
                            Ok(true) => reclaimed_rows = false,
                            Ok(false) => {
                                tracing::debug!(
                                    "change journal compaction deferred by active snapshot"
                                );
                            }
                            Err(error) => tracing::warn!(%error, "change journal reclaim failed"),
                        }
                    }
                    maintenance = Instant::now() + IDLE;
                }
                Ok(Retirement::Blocked {
                    notice: Some(reason),
                }) => {
                    tracing::warn!(%reason, "change journal retirement paused");
                    let next = Instant::now() + IDLE;
                    blocked_until = Some(next);
                    maintenance = next;
                }
                Ok(Retirement::Blocked { notice: None }) => {
                    let next = Instant::now() + IDLE;
                    blocked_until = Some(next);
                    maintenance = next;
                }
                Err(error) => {
                    tracing::error!(%error, "change journal retirement failed");
                    let next = Instant::now() + RETRY;
                    blocked_until = Some(next);
                    maintenance = next;
                }
            }
        }
        if behind && !failed {
            continue;
        }
        match incoming.recv_timeout(if failed { RETRY } else { IDLE }) {
            Err(RecvTimeoutError::Disconnected) => return,
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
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
        let mut gated = ViewConsumers::start(store.client(), Some(rx_unused)).unwrap();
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
        let mut consumers = ViewConsumers::start(store.client(), Some(ready_rx)).unwrap();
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
