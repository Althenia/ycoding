use std::sync::{Mutex, mpsc};
use ycoding_core::ycoding_store::{Client, analytics, usage_cells};

static OWNER: Mutex<()> = Mutex::new(());

pub struct Reports {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub fn start(client: Client) -> Reports {
    start_with(client, true)
}

pub fn start_with(client: Client, drain_cells: bool) -> Reports {
    start_sources(client, analytics::reports::SOURCES, drain_cells)
}

pub fn start_sources(
    client: Client,
    sources: &'static [analytics::Source],
    drain_cells: bool,
) -> Reports {
    run(client, sources, drain_cells, None)
}

pub fn run(
    client: Client,
    sources: &'static [analytics::Source],
    drain_cells: bool,
    kept: Option<std::path::PathBuf>,
) -> Reports {
    let (ready, started) = mpsc::sync_channel(1);
    let (stop, stopped) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _owner = OWNER.lock().unwrap_or_else(|error| error.into_inner());
        let temporary = kept.is_none();
        let directory = kept.unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "ycoding-domain-reports-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ))
        });
        let drain = client.clone();
        let engine = analytics::Engine::start(client, &directory, sources).unwrap();
        while drain_cells && !usage_cells::ready(&drain.snapshot().unwrap()).unwrap() {
            usage_cells::maintain(&drain).unwrap();
        }
        ready.send(()).unwrap();
        stopped.recv().unwrap();
        engine.shutdown().unwrap();
        if temporary && directory.exists() {
            std::fs::remove_dir_all(directory).unwrap();
        }
    });
    started.recv().unwrap();
    Reports {
        stop: Some(stop),
        thread: Some(thread),
    }
}

impl Drop for Reports {
    fn drop(&mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        self.thread.take().unwrap().join().unwrap();
    }
}
