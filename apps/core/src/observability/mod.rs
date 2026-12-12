mod config;
mod format;
mod layer;
pub mod memory;
mod otlp;
pub(crate) mod retrieval;
pub mod rotation;
pub use rotation::Rotation;

use crate::{
    event_feed::{Feed, Payload, Scope, Subscriber},
    resources::config::Roots,
};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tracing::Level;
use tracing_subscriber::layer::SubscriberExt;
use ycoding_schema::DomainEncode;

pub fn executable_build_digest() -> Option<String> {
    use ring::digest::{Context, SHA256};
    use std::io::Read;

    const LIMIT: u64 = 512 * 1024 * 1024;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut executable = std::fs::File::open(std::env::current_exe().ok()?).ok()?;
    let metadata = executable.metadata().ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > LIMIT {
        return None;
    }
    let mut digest = Context::new(&SHA256);
    let mut bytes = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = executable.read(&mut buffer).ok()?;
        bytes += count as u64;
        if bytes > metadata.len() || Instant::now() >= deadline {
            return None;
        }
        if count == 0 {
            let end = executable.metadata().ok()?;
            return (bytes == metadata.len()
                && end.len() == bytes
                && end.modified().ok()? == metadata.modified().ok()?)
            .then(|| {
                digest
                    .finish()
                    .as_ref()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect()
            });
        }
        digest.update(&buffer[..count]);
    }
}

static INSTALLED: AtomicBool = AtomicBool::new(false);

const OBSERVED_EVENTS: &[&str] = &[
    "agent.updated",
    "catalog.updated",
    "command.updated",
    "config.updated",
];

struct EventSubscription {
    feed: Feed,
    subscriber: Subscriber,
}

fn subscribe_events(feed: &Feed, shared: &Arc<Shared>) -> Result<Subscriber, Error> {
    let shared = Arc::downgrade(shared);
    feed.subscribe_types(Scope::Global, OBSERVED_EVENTS, move || {
        if let Some(shared) = shared.upgrade() {
            shared.send(Command::Wake);
        }
    })
    .map_err(|_| Error::Worker)
}

pub struct Options {
    pub log_directory: PathBuf,
    pub version: String,
    pub channel: String,
    pub local: bool,
    pub environment: BTreeMap<String, String>,
    pub events: Option<Feed>,
    pub rotation: Rotation,
}

impl Options {
    pub fn new(roots: &Roots, version: &str, channel: &str, local: bool) -> Self {
        Self {
            log_directory: roots.log.clone(),
            version: version.into(),
            channel: channel.into(),
            local,
            environment: std::env::vars().collect(),
            events: None,
            rotation: Rotation::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    AlreadyInstalled,
    File,
    UnsafeDirectory,
    Random,
    Worker,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AlreadyInstalled => "diagnostic subscriber already installed",
            Self::File => "diagnostic file operation failed",
            Self::UnsafeDirectory => "diagnostic log directory must be owned by the current user and inaccessible to group and other users",
            Self::Random => "diagnostic identity generation failed",
            Self::Worker => "diagnostic worker failed",
        })
    }
}
impl std::error::Error for Error {}

pub struct Guard {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<Result<(), Error>>>,
    closing: Option<Arc<OnceLock<Instant>>>,
    attached: bool,
}

pub fn install(options: Options) -> Result<Guard, Error> {
    install_inner(options, false)
}

pub fn install_with_nonpersistent_fallback(options: Options) -> Result<Guard, Error> {
    install_inner(options, true)
}

fn install_inner(options: Options, allow_nonpersistent: bool) -> Result<Guard, Error> {
    if INSTALLED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(Error::AlreadyInstalled);
    }
    let result = start(options, allow_nonpersistent);
    if result.is_err() {
        INSTALLED.store(false, Ordering::Release);
    }
    result
}

pub(crate) fn ensure_log_directory(path: &Path) -> io::Result<()> {
    ycoding_crash::ensure_private_directory(path).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            io::Error::new(io::ErrorKind::InvalidData, Error::UnsafeDirectory)
        } else {
            error
        }
    })
}

fn open_log(options: &Options) -> Result<rotation::RotatingFile, Error> {
    ensure_log_directory(&options.log_directory).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            Error::UnsafeDirectory
        } else {
            Error::File
        }
    })?;
    rotation::RotatingFile::open(config::file(options), options.rotation, SystemTime::now())
        .map_err(|_| Error::File)
}

fn start(options: Options, allow_nonpersistent: bool) -> Result<Guard, Error> {
    let (file, persistent) = match open_log(&options) {
        Ok(file) => (Some(file), true),
        Err(Error::UnsafeDirectory) if allow_nonpersistent => {
            eprintln!(
                "YCoding diagnostic logging disabled: {}",
                Error::UnsafeDirectory
            );
            (None, false)
        }
        Err(error) => return Err(error),
    };
    let run = identity::<4>()?;
    let redactor = format::Redactor::new(&options.environment);
    let (sender, receiver) = mpsc::sync_channel(4096);
    let shared = Arc::new(Shared {
        sender: Mutex::new(Some(sender)),
        minimum: config::minimum(
            options
                .environment
                .get("YCODING_LOG_LEVEL")
                .map(String::as_str),
        ),
        redactor,
        run: run.clone(),
    });
    let events = options
        .events
        .clone()
        .map(|feed| {
            let subscriber = subscribe_events(&feed, &shared)?;
            Ok(EventSubscription { feed, subscriber })
        })
        .transpose()?;
    let attached = events.is_some();
    let closing = file.as_ref().map(rotation::RotatingFile::closing);
    let worker_shared = shared.clone();
    let worker = thread::Builder::new()
        .name("ycoding-diagnostics".into())
        .spawn(move || {
            tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || {
                let runtime = compio::runtime::Runtime::new().map_err(|_| Error::Worker)?;
                let mut worker = Worker {
                    file,
                    print: persistent
                        && options
                            .environment
                            .get("YCODING_PRINT_LOGS")
                            .is_some_and(|v| v == "1"),
                    run: run.clone(),
                    exporter: if persistent {
                        otlp::Exporter::new(&options, &run, &worker_shared.redactor)
                    } else {
                        None
                    },
                    shared: worker_shared,
                    events,
                    warned: None,
                };
                let mut log_deadline: Option<Instant> = None;
                let mut span_deadline: Option<Instant> = None;
                loop {
                    let deadline = match (log_deadline, span_deadline) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                    let command = match deadline {
                        None => receiver
                            .recv()
                            .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                        Some(due) => {
                            receiver.recv_timeout(due.saturating_duration_since(Instant::now()))
                        }
                    };
                    match command {
                        Ok(Command::Log(record)) => worker.log(record)?,
                        Ok(Command::Span(span)) => {
                            if let Some(exporter) = &mut worker.exporter {
                                exporter.spans.push(span);
                            }
                        }
                        Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            worker.events()?;
                            if let Some(exporter) = &mut worker.exporter {
                                runtime.block_on(exporter.flush(true));
                            }
                            if let Some(file) = &mut worker.file {
                                let _ = file.flush();
                            }
                            return Ok(());
                        }
                        Ok(Command::Wake) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(Command::Attach(events)) => worker.events = Some(events),
                    }
                    worker.events()?;
                    if let Some(exporter) = &mut worker.exporter {
                        runtime.block_on(exporter.flush(false));
                        let now = Instant::now();
                        if exporter.logs.is_empty() {
                            log_deadline = None;
                        } else if log_deadline.is_none() {
                            log_deadline = Some(now + Duration::from_secs(1));
                        } else if log_deadline.is_some_and(|due| now >= due) {
                            log_deadline = Some(now + Duration::from_millis(50));
                        }
                        if exporter.spans.is_empty() {
                            span_deadline = None;
                        } else if span_deadline.is_none() {
                            span_deadline = Some(now + Duration::from_secs(5));
                        } else if span_deadline.is_some_and(|due| now >= due) {
                            span_deadline = Some(now + Duration::from_millis(50));
                        }
                    }
                }
            })
        })
        .map_err(|_| Error::Worker)?;
    let mut guard = Guard {
        shared: shared.clone(),
        worker: Some(worker),
        closing,
        attached,
    };
    if tracing::subscriber::set_global_default(
        tracing_subscriber::registry().with(layer::Diagnostics { shared }),
    )
    .is_err()
    {
        guard.close()?;
        return Err(Error::AlreadyInstalled);
    }
    Ok(guard)
}

impl Guard {
    pub fn run(&self) -> &str {
        &self.shared.run
    }

    pub fn debug_enabled(&self) -> bool {
        self.shared.minimum == Level::DEBUG
    }

    pub fn attach_events(&mut self, feed: Feed) -> Result<(), Error> {
        if self.attached {
            return Err(Error::AlreadyInstalled);
        }
        let subscriber = subscribe_events(&feed, &self.shared)?;
        let sender = lock(&self.shared.sender).clone().ok_or(Error::Worker)?;
        sender
            .send(Command::Attach(EventSubscription { feed, subscriber }))
            .map_err(|_| Error::Worker)?;
        self.attached = true;
        Ok(())
    }
    pub fn close(&mut self) -> Result<(), Error> {
        if let Some(closing) = self.closing.take() {
            let _ = closing.set(Instant::now() + Duration::from_secs(1));
        }
        let sender = lock(&self.shared.sender).take();
        if let Some(sender) = sender {
            let _ = sender.try_send(Command::Stop);
        }
        self.worker
            .take()
            .map_or(Ok(()), |worker| worker.join().map_err(|_| Error::Worker)?)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

struct Shared {
    sender: Mutex<Option<SyncSender<Command>>>,
    minimum: Level,
    redactor: format::Redactor,
    run: String,
}
impl Shared {
    fn send(&self, command: Command) {
        let sender = lock(&self.sender).clone();
        if let Some(sender) = sender {
            let _ = sender.try_send(command);
        }
    }
}
enum Command {
    Attach(EventSubscription),
    Log(Record),
    Span(Value),
    Wake,
    Stop,
}
struct Record {
    level: Level,
    time: SystemTime,
    message: Value,
    fields: Vec<(String, Value)>,
    spans: Vec<(String, u64)>,
    annotations: Vec<(String, Value)>,
    trace: Option<(String, String)>,
}
struct Worker {
    file: Option<rotation::RotatingFile>,
    print: bool,
    run: String,
    shared: Arc<Shared>,
    events: Option<EventSubscription>,
    exporter: Option<otlp::Exporter>,
    warned: Option<Instant>,
}
impl Worker {
    fn log(&mut self, record: Record) -> Result<(), Error> {
        if record.level > self.shared.minimum {
            return Ok(());
        }
        let text = format::record(&record, &self.run);
        if let Some(file) = &mut self.file
            && let Err(error) = file.write_record(text.as_bytes(), record.time)
            && error.kind() != io::ErrorKind::Interrupted
            && self
                .warned
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(60))
        {
            self.warned = Some(Instant::now());
            let _ = writeln!(
                io::stderr().lock(),
                "YCoding diagnostic log write failed: {:?}",
                error.kind()
            );
        }
        if self.print {
            io::stderr()
                .lock()
                .write_all(text.as_bytes())
                .map_err(|_| Error::File)?;
        }
        if let Some(exporter) = &mut self.exporter {
            exporter.logs.push(otlp::log(record));
        }
        Ok(())
    }
    fn events(&mut self) -> Result<(), Error> {
        loop {
            let next = {
                let Some(events) = &mut self.events else {
                    return Ok(());
                };
                match events.subscriber.next() {
                    Ok(Some(item)) => Ok(Some(item)),
                    Ok(None) => Ok(None),
                    Err(overflow) => {
                        let feed = events.feed.clone();
                        events.subscriber = subscribe_events(&feed, &self.shared)?;
                        Err(overflow)
                    }
                }
            };
            let item = match next {
                Ok(Some(item)) => item,
                Ok(None) => return Ok(()),
                Err(overflow) => {
                    self.log(Record {
                        level: Level::WARN,
                        time: SystemTime::now(),
                        message: json!("diagnostic event subscription overflowed"),
                        fields: vec![("capacity".into(), json!(overflow.capacity))],
                        spans: vec![],
                        annotations: vec![],
                        trace: None,
                    })?;
                    return Ok(());
                }
            };
            let Payload::Ephemeral(event) = &item.payload else {
                continue;
            };
            if !matches!(
                event.data.name(),
                "agent.updated" | "catalog.updated" | "command.updated" | "config.updated"
            ) {
                continue;
            }
            let data = serde_json::from_str::<Value>(&ycoding_schema::stringify_json(
                &event.data.encode(),
            ))
            .unwrap_or(Value::String("[REDACTED]".into()));
            let event = self.shared.redactor.clean("event", json!({
                "id": event.id.to_utf8().unwrap_or_default(),
                "created": format!("DateTime.Utc({})", chrono::DateTime::<Utc>::from_timestamp_millis(event.created).map(|time|time.to_rfc3339_opts(SecondsFormat::Millis,true)).unwrap_or_default()),
                "type": event.data.name(),
                "data": data,
            }));
            self.log(Record {
                level: Level::INFO,
                time: SystemTime::now(),
                message: json!("event"),
                fields: vec![("event".into(), event)],
                spans: vec![],
                annotations: vec![],
                trace: None,
            })?;
        }
    }
}

fn identity<const N: usize>() -> Result<String, Error> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Random)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn nanos(time: SystemTime) -> String {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string()
}
fn timestamp(time: SystemTime) -> String {
    chrono::DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true)
}
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_store::{Catalog, Metadata, Store};

    fn full_shared() -> (Arc<Shared>, mpsc::Receiver<Command>) {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.try_send(Command::Wake).unwrap();
        let shared = Arc::new(Shared {
            sender: Mutex::new(Some(sender)),
            minimum: Level::INFO,
            redactor: format::Redactor::new(&BTreeMap::new()),
            run: "fixture".into(),
        });
        (shared, receiver)
    }

    #[test]
    fn shared_send_does_not_block_or_hold_sender_lock_when_channel_is_full() {
        let (shared, receiver) = full_shared();
        let (done_tx, done_rx) = mpsc::channel();
        let worker_shared = shared.clone();
        let handle = thread::spawn(move || {
            worker_shared.send(Command::Wake);
            let _ = done_tx.send(());
        });

        let completed = done_rx.recv_timeout(Duration::from_millis(200)).is_ok();
        let lock_available = shared.sender.try_lock().is_ok();

        drop(receiver);
        handle.join().unwrap();

        assert!(completed, "Shared::send blocked on full channel");
        assert!(
            lock_available,
            "Shared::send held sender mutex while channel was full"
        );
    }

    #[test]
    fn attach_events_releases_sender_lock_while_waiting_for_channel_space() {
        let store = Store::disposable(
            ycoding_store::Options::core(),
            Catalog::new(1, &[]),
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        let feed = Feed::attach(&store.client());
        let (shared, receiver) = full_shared();
        let mut guard = Guard {
            shared: shared.clone(),
            worker: None,
            closing: None,
            attached: false,
        };
        let attach_feed = feed.clone();
        let handle = thread::spawn(move || {
            let result = guard.attach_events(attach_feed);
            (guard, result)
        });

        let deadline = Instant::now() + Duration::from_secs(1);
        while feed.subscribers() == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(feed.subscribers(), 1);
        thread::sleep(Duration::from_millis(50));

        let lock_available = shared.sender.try_lock().is_ok();

        assert!(matches!(
            receiver.recv_timeout(Duration::from_secs(1)),
            Ok(Command::Wake)
        ));
        assert!(matches!(
            receiver.recv_timeout(Duration::from_secs(1)),
            Ok(Command::Attach(_))
        ));

        let (mut guard, result) = handle.join().unwrap();
        drop(receiver);
        assert!(result.is_ok());
        guard.close().unwrap();
        store.shutdown().unwrap();

        assert!(
            lock_available,
            "Guard::attach_events held sender mutex while waiting on full channel"
        );
    }

    #[test]
    fn close_releases_sender_and_does_not_block_on_full_channel() {
        let (shared, receiver) = full_shared();
        let mut guard = Guard {
            shared: shared.clone(),
            worker: None,
            closing: None,
            attached: false,
        };
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let result = guard.close();
            let _ = done_tx.send(result);
        });

        let closed = done_rx.recv_timeout(Duration::from_millis(200));
        let lock_available = shared.sender.try_lock().is_ok();

        drop(receiver);
        handle.join().unwrap();

        assert!(
            matches!(closed, Ok(Ok(()))),
            "Guard::close blocked or failed on full channel: {closed:?}"
        );
        assert!(
            lock_available,
            "Guard::close held sender mutex while channel was full"
        );
    }
}
