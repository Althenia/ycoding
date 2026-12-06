mod config;
mod format;
mod layer;
pub mod memory;
mod otlp;

use crate::{
    event_feed::{Feed, Payload, Scope, Subscriber},
    resources::config::Roots,
};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tracing::Level;
use tracing_subscriber::layer::SubscriberExt;
use ycoding_schema::DomainEncode;

static INSTALLED: AtomicBool = AtomicBool::new(false);

pub struct Options {
    pub log_directory: PathBuf,
    pub version: String,
    pub channel: String,
    pub local: bool,
    pub environment: BTreeMap<String, String>,
    pub events: Option<Feed>,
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

#[cfg(unix)]
pub(crate) fn ensure_log_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no arguments and queries the effective process identity.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            Error::UnsafeDirectory,
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn ensure_log_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

fn open_log(options: &Options) -> Result<File, Error> {
    ensure_log_directory(&options.log_directory).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            Error::UnsafeDirectory
        } else {
            Error::File
        }
    })?;
    let mut open = OpenOptions::new();
    open.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let file = open.open(config::file(options)).map_err(|_| Error::File)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| Error::File)?;
    }
    Ok(file)
}

fn start(options: Options, allow_nonpersistent: bool) -> Result<Guard, Error> {
    let (file, persistent): (Box<dyn Write + Send>, bool) = match open_log(&options) {
        Ok(file) => (Box::new(file), true),
        Err(Error::UnsafeDirectory) if allow_nonpersistent => {
            eprintln!(
                "YCoding diagnostic logging disabled: {}",
                Error::UnsafeDirectory
            );
            (Box::new(io::sink()), false)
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
    });
    let subscriber = options
        .events
        .as_ref()
        .map(|feed| {
            let shared = Arc::downgrade(&shared);
            feed.subscribe(Scope::Global, None, move || {
                if let Some(shared) = shared.upgrade() {
                    shared.send(Command::Wake);
                }
            })
            .map_err(|_| Error::Worker)
        })
        .transpose()?;
    let attached = subscriber.is_some();
    let worker_shared = shared.clone();
    let worker = thread::Builder::new()
        .name("ycoding-diagnostics".into())
        .spawn(move || {
            tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Worker)?;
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
                    subscriber,
                };
                loop {
                    let command = receiver.recv_timeout(Duration::from_secs(1));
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
                            worker.file.flush().map_err(|_| Error::File)?;
                            return Ok(());
                        }
                        Ok(Command::Wake) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(Command::Attach(subscriber)) => worker.subscriber = Some(subscriber),
                    }
                    worker.events()?;
                    if let Some(exporter) = &mut worker.exporter {
                        runtime.block_on(exporter.flush(false));
                    }
                }
            })
        })
        .map_err(|_| Error::Worker)?;
    let mut guard = Guard {
        shared: shared.clone(),
        worker: Some(worker),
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
    pub fn debug_enabled(&self) -> bool {
        self.shared.minimum == Level::DEBUG
    }

    pub fn attach_events(&mut self, feed: Feed) -> Result<(), Error> {
        if self.attached {
            return Err(Error::AlreadyInstalled);
        }
        let shared = Arc::downgrade(&self.shared);
        let subscriber = feed
            .subscribe(Scope::Global, None, move || {
                if let Some(shared) = shared.upgrade() {
                    shared.send(Command::Wake);
                }
            })
            .map_err(|_| Error::Worker)?;
        let sender = lock(&self.shared.sender).clone().ok_or(Error::Worker)?;
        sender
            .send(Command::Attach(subscriber))
            .map_err(|_| Error::Worker)?;
        self.attached = true;
        Ok(())
    }
    pub fn close(&mut self) -> Result<(), Error> {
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
    Attach(Subscriber),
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
    file: Box<dyn Write + Send>,
    print: bool,
    run: String,
    shared: Arc<Shared>,
    subscriber: Option<Subscriber>,
    exporter: Option<otlp::Exporter>,
}
impl Worker {
    fn log(&mut self, record: Record) -> Result<(), Error> {
        if record.level > self.shared.minimum {
            return Ok(());
        }
        let text = format::record(&record, &self.run);
        self.file
            .write_all(text.as_bytes())
            .map_err(|_| Error::File)?;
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
            let Some(subscriber) = &self.subscriber else {
                return Ok(());
            };
            let item = subscriber.next().map_err(|_| Error::Worker)?;
            let Some(item) = item else {
                return Ok(());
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
    use std::time::Instant;
    use ycoding_store::{Catalog, Metadata, Store};

    fn full_shared() -> (Arc<Shared>, mpsc::Receiver<Command>) {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.try_send(Command::Wake).unwrap();
        let shared = Arc::new(Shared {
            sender: Mutex::new(Some(sender)),
            minimum: Level::INFO,
            redactor: format::Redactor::new(&BTreeMap::new()),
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
