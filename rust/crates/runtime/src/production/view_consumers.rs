use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread::JoinHandle,
    time::Duration,
};
use ycoding_core::ycoding_store::{
    Client, Error, analytics::facts::Consumed, usage_cells, workspace_view,
};

const IDLE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(1);

type Consume = fn(&Client) -> Result<Consumed, Error>;

pub(super) struct ViewConsumers {
    stopped: Arc<AtomicBool>,
    wake: SyncSender<()>,
    task: Option<JoinHandle<()>>,
}

impl ViewConsumers {
    pub(super) fn start(client: Client) -> Option<Self> {
        let stopped = Arc::new(AtomicBool::new(false));
        let (wake, incoming) = mpsc::sync_channel(1);
        let signal = wake.clone();
        let live = stopped.clone();
        client.observe_commits(move |tables| {
            if tables.contains(&"usage_fact") {
                let _ = signal.try_send(());
            }
            !live.load(Ordering::Acquire)
        });
        let live = stopped.clone();
        let task = std::thread::Builder::new()
            .name("ycoding-view-consumers".into())
            .spawn(move || run(client, live, incoming))
            .map_err(|error| tracing::error!("view consumers failed to start ({error})"))
            .ok()?;
        let _ = wake.try_send(());
        Some(Self {
            stopped,
            wake,
            task: Some(task),
        })
    }

    pub(super) fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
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

fn run(client: Client, stopped: Arc<AtomicBool>, incoming: mpsc::Receiver<()>) {
    let consumers: [(&str, Consume); 2] = [
        (workspace_view::CONSUMER, workspace_view::consume),
        (usage_cells::CONSUMER, usage_cells::consume),
    ];
    while !stopped.load(Ordering::Acquire) {
        let mut behind = false;
        let mut failed = false;
        for (name, consume) in &consumers {
            match consume(&client) {
                Ok(consumed) => behind |= consumed.position.behind() > 0,
                Err(error) => {
                    failed = true;
                    tracing::error!("view consumer {name} failed ({error:?})");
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
