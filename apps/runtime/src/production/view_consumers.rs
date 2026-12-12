use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{Notify, watch},
};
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
    shutdown: Arc<Notify>,
    wake: SyncSender<()>,
    task: Option<JoinHandle<()>>,
}

impl ViewConsumers {
    pub(super) fn start(
        client: Client,
        ready: Option<watch::Receiver<bool>>,
        runtime: Handle,
    ) -> Option<Self> {
        let stopped = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(Notify::new());
        let (wake, incoming) = mpsc::sync_channel(1);
        let signal = wake.clone();
        let live = stopped.clone();
        client.observe_commits(move |tables| {
            if tables.contains(&facts::FactTable::NAME)
                || tables.contains(&facts::BackfillTable::NAME)
            {
                let _ = signal.try_send(());
            }
            !live.load(Ordering::Acquire)
        });
        let live = stopped.clone();
        let halt = shutdown.clone();
        let task = std::thread::Builder::new()
            .name("ycoding-view-consumers".into())
            .spawn(move || run(client, live, halt, incoming, ready, runtime))
            .map_err(|error| tracing::error!("view consumers failed to start ({error})"))
            .ok()?;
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
        self.shutdown.notify_waiters();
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
    stopped: Arc<AtomicBool>,
    shutdown: Arc<Notify>,
    incoming: mpsc::Receiver<()>,
    ready: Option<watch::Receiver<bool>>,
    runtime: Handle,
) {
    if let Some(mut ready) = ready {
        let admitted = runtime.block_on(async {
            let halted = shutdown.notified();
            tokio::pin!(halted);
            halted.as_mut().enable();
            if stopped.load(Ordering::Acquire) {
                return false;
            }
            tokio::select! {
                _ = halted => false,
                ready = ready.wait_for(|ready| *ready) => ready.is_ok(),
            }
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
    let mut reclaimed_rows = false;
    while !stopped.load(Ordering::Acquire) {
        let mut behind = false;
        let mut failed = false;
        for (name, consume) in &consumers {
            match consume(&client) {
                Ok(consumed) => behind |= consumed.changed || consumed.position.behind() > 0,
                Err(error) => {
                    failed = true;
                    tracing::error!("view consumer {name} failed ({error:?})");
                }
            }
        }
        if Instant::now() >= maintenance {
            match facts::retire_batch(
                &client,
                crate::ids::now_millis(),
                ycoding_core::session::history_pruning::free_bytes,
            ) {
                Ok(Retirement::Retired(_)) => {
                    reclaimed_rows = true;
                    continue;
                }
                Ok(Retirement::Idle) => {
                    if reclaimed_rows {
                        match client.reclaim().and_then(|receipt| receipt.wait()) {
                            Ok(()) => reclaimed_rows = false,
                            Err(error) => tracing::warn!(%error, "change journal reclaim failed"),
                        }
                    }
                }
                Ok(Retirement::Blocked {
                    notice: Some(reason),
                }) => tracing::warn!(%reason, "change journal retirement paused"),
                Ok(Retirement::Blocked { notice: None }) => {}
                Err(error) => tracing::error!(%error, "change journal retirement failed"),
            }
            maintenance = Instant::now() + IDLE;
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
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };
    use tokio::sync::watch;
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
        let mut gated = ViewConsumers::start(
            store.client(),
            Some(rx_unused),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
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

        tokio::time::timeout(
            Duration::from_secs(2),
            tokio::task::spawn_blocking(move || gated.stop()),
        )
        .await
        .expect("stop() hung while waiting for readiness")
        .unwrap();

        let (ready_tx, ready_rx) = watch::channel(false);
        let mut consumers = ViewConsumers::start(
            store.client(),
            Some(ready_rx),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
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

        ready_tx.send_replace(true);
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
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::task::spawn_blocking(move || consumers.stop())
            .await
            .unwrap();
        store.shutdown().unwrap();
    }
}
