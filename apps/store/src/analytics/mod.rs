use crate::Snapshot;
pub use duckdb::types::Value;
use std::marker::PhantomData;
use std::ops::Deref;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub mod facts;
mod numeric;
pub mod operations;
pub mod reports;
mod retained;
mod state;
mod usage;
mod worker;
pub use state::{
    Change, Delivery, DeliveryTable, Intent, IntentTable, expire, privacy_changed, record,
    rows_deleted,
};
pub use usage::{
    USAGE_PROMOTED, USAGE_REVERTED, UsageAggregates, UsageBuild, UsageCorrection, UsageCost,
    UsageCostPrompt, UsageCostScope, UsageCostUnit, UsageCosts, UsageData, UsageFamily, UsageHint,
    UsagePresentation, UsagePrice, UsagePriceKey, UsageRepresentative, UsageSession,
    UsageStageFence, UsageStagePage, UsageTask,
};
pub(crate) use usage::{attribution_event, same_usage_session};

pub const INTENT_LIMIT: usize = 4096;
pub const INTENT_BYTES: usize = 8 * 1024 * 1024;
pub const BATCH_SIZE: usize = 128;
pub const REBUILD_SLICE_PAGES: usize = 64;
pub const REPORT_DEADLINE: Duration = Duration::from_secs(5);
pub const MAINTENANCE_DEADLINE: Duration = Duration::from_secs(60);
const PURGE_DEADLINE: Duration = Duration::from_secs(600);
pub(super) const MAINTENANCE_SLICE_BUDGET: Duration = Duration::from_millis(2_500);
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
const WORKER_SHUTDOWN: Duration = Duration::from_secs(30);
const ABORTED_SHUTDOWN: Duration = Duration::from_secs(2);
const RETIREMENT_POLL: Duration = Duration::from_millis(50);
pub const REPORT_STACK_BYTES: usize = 8 * 1024 * 1024;
pub const ROW_BYTES: usize = 64 * 1024;
pub const REPORT_ROWS: usize = 4096;
pub const REPORT_BYTES: usize = 8 * 1024 * 1024;
pub const STORAGE_BYTES: u64 = 1024 * 1024 * 1024;
pub const STANDARD_PRESENTATION_LIMIT: usize = 40;

pub fn stopped_reason() -> Option<String> {
    numeric::aborted_at().map(|seconds| {
        format!(
            "Usage figures stopped at {:02}:{:02} UTC after the analytics database failed. Restart YCoding to restore them.",
            seconds % 86_400 / 3_600,
            seconds % 3_600 / 60
        )
    })
}
pub const CUSTOM_PRESENTATION_LIMIT: usize = 32;
const TOTAL_PRESENTATION_LIMIT: usize = STANDARD_PRESENTATION_LIMIT + CUSTOM_PRESENTATION_LIMIT;
const PRESENTATION_CONCURRENCY: usize = 4;
static INSTANCE: AtomicBool = AtomicBool::new(false);
pub type ReportRows = Vec<Vec<Vec<Value>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentationClass {
    Standard,
    Custom,
}

#[derive(Clone)]
pub enum PresentationRead {
    Ready(Arc<UsagePresentation>),
    Missing { standard: bool },
    Failed,
}

pub struct PresentationBatch {
    pub revision: ycoding_schema::LosslessString,
    pub items: Vec<PresentationRead>,
    pub consistent: bool,
}

pub fn session_cell_prefix(
    bucket_prefix: &[u8],
    session: &ycoding_schema::LosslessString,
) -> Result<Vec<u8>, crate::Error> {
    let suffix = crate::tuple_key(&[crate::KeyPart::String(session)]);
    let mut prefix = Vec::with_capacity(bucket_prefix.len() + suffix.len());
    prefix.extend_from_slice(bucket_prefix);
    prefix.extend_from_slice(&suffix);
    Ok(prefix)
}

type PresentationProducer = Arc<dyn Fn() -> Result<UsagePresentation, crate::Error> + Send + Sync>;
type PresentationObserver = Arc<dyn Fn(PresentationChange) + Send + Sync>;

pub enum PresentationChange {
    Queued,
    Settled { summary_ready: bool },
}

struct PresentationJob {
    class: PresentationClass,
    queued: u64,
    producer: Option<PresentationProducer>,
}

struct PresentationEntry {
    value: Option<Arc<UsagePresentation>>,
    last_good: Option<Arc<UsagePresentation>>,
    class: PresentationClass,
    touched: u64,
    bytes: usize,
    last_good_bytes: usize,
    retry_at: Option<Instant>,
    producer: PresentationProducer,
}

impl PresentationEntry {
    fn total_bytes(&self) -> usize {
        let same = self
            .value
            .as_ref()
            .zip(self.last_good.as_ref())
            .is_some_and(|(left, right)| Arc::ptr_eq(left, right));
        if same {
            self.bytes
        } else {
            self.bytes.saturating_add(self.last_good_bytes)
        }
    }
}

#[derive(Default)]
struct Presentations {
    publication: Option<usage::Publication>,
    ready: std::collections::BTreeMap<String, PresentationEntry>,
    pending: std::collections::BTreeMap<String, PresentationJob>,
    standard_keys: std::collections::BTreeSet<String>,
    next_observer: u64,
    observers: std::collections::BTreeMap<u64, PresentationObserver>,
    sequence: u64,
    closed: bool,
    failed: bool,
    retained: Option<retained::Retained>,
    prices: Option<ycoding_schema::JsonValue>,
    writer: Arc<Mutex<Option<retained::Written>>>,
    upgraded: bool,
}

impl Presentations {
    fn replace(&mut self, publication: Option<usage::Publication>) -> bool {
        if self.closed {
            return false;
        }
        let Some(current) = publication else {
            return false;
        };
        if self.publication.as_ref().is_none_or(|previous| {
            previous.revision != current.revision || previous.data.as_of != current.data.as_of
        }) {
            let previous = self.publication.as_ref();
            let all_standard_current_at_previous = previous.is_some_and(|previous| {
                self.ready.values().all(|entry| {
                    entry.class != PresentationClass::Standard
                        || entry
                            .value
                            .as_ref()
                            .is_some_and(|value| value.revision == previous.revision)
                })
            });
            let all_standard_reusable = previous.is_some_and(|previous| {
                all_standard_current_at_previous
                    && previous.data.source_revision == current.data.source_revision
                    && self.ready.values().all(|entry| {
                        entry.class != PresentationClass::Standard
                            || entry.value.as_ref().is_some_and(|value| {
                                !value.price_refs.iter().any(|key| {
                                    usage::prices(&previous.data, key)
                                        != usage::prices(&current.data, key)
                                })
                            })
                    })
            });
            self.ready.retain(|_, entry| {
                let Some(previous) = previous else {
                    if let Some(value) = entry.value.take() {
                        entry.last_good = Some(value);
                        entry.last_good_bytes = entry.bytes;
                    }
                    entry.bytes = 0;
                    entry.retry_at = None;
                    return entry.last_good.is_some();
                };
                if let Some(value) = entry.value.as_mut() {
                    let reusable = previous.data.source_revision == current.data.source_revision
                        && !value.price_refs.iter().any(|key| {
                            usage::prices(&previous.data, key) != usage::prices(&current.data, key)
                        });
                    if reusable {
                        let previous_value = value.clone();
                        let mut next = (**value).clone();
                        next.revision = current.revision.clone();
                        next.as_of = current.data.as_of;
                        let updated = Arc::new(next);
                        if all_standard_reusable {
                            *value = updated.clone();
                            entry.last_good = Some(updated);
                            entry.last_good_bytes = entry.bytes;
                        } else {
                            if entry.last_good.is_none()
                                || all_standard_current_at_previous
                                || entry.class != PresentationClass::Standard
                            {
                                entry.last_good = Some(previous_value);
                                entry.last_good_bytes = entry.bytes;
                            }
                            *value = updated;
                        }
                        return true;
                    }
                    let previous_value = entry.value.take();
                    if let Some(previous_value) = previous_value
                        && (entry.last_good.is_none()
                            || all_standard_current_at_previous
                            || entry.class != PresentationClass::Standard)
                    {
                        entry.last_good = Some(previous_value);
                        entry.last_good_bytes = entry.bytes;
                    }
                }
                entry.bytes = 0;
                entry.retry_at = None;
                entry.last_good.is_some()
            });
            self.pending.retain(|key, _| !self.ready.contains_key(key));
            for (key, entry) in &self.ready {
                if entry.value.is_some() {
                    continue;
                }
                self.sequence = self.sequence.wrapping_add(1);
                self.pending.insert(
                    key.clone(),
                    PresentationJob {
                        class: entry.class,
                        queued: self.sequence,
                        producer: Some(entry.producer.clone()),
                    },
                );
            }
        }
        let wake = !self.pending.is_empty()
            && self
                .publication
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(&old.data, &current.data));
        self.publication = Some(current);
        wake
    }

    fn class_count(&self, class: PresentationClass, exclude_key: &str) -> usize {
        self.ready
            .iter()
            .filter(|(key, entry)| key.as_str() != exclude_key && entry.class == class)
            .count()
    }

    fn total_bytes(&self, exclude_key: &str) -> usize {
        self.ready
            .iter()
            .filter(|(key, _)| key.as_str() != exclude_key)
            .map(|(_, entry)| entry.total_bytes())
            .sum()
    }

    fn oldest_key(&self, class: PresentationClass, exclude_key: &str) -> Option<String> {
        self.ready
            .iter()
            .filter(|(key, entry)| key.as_str() != exclude_key && entry.class == class)
            .min_by_key(|(_, entry)| entry.touched)
            .map(|(key, _)| key.clone())
    }

    fn evict_for(&mut self, class: PresentationClass, incoming_bytes: usize, key: &str) -> bool {
        let limit = match class {
            PresentationClass::Standard => STANDARD_PRESENTATION_LIMIT,
            PresentationClass::Custom => CUSTOM_PRESENTATION_LIMIT,
        };
        while self.class_count(class, key) >= limit {
            let Some(victim) = self.oldest_key(class, key) else {
                break;
            };
            self.ready.remove(&victim);
        }
        while self.total_bytes(key).saturating_add(incoming_bytes) > REPORT_BYTES {
            let victim = self.oldest_key(PresentationClass::Custom, key).or_else(|| {
                (class == PresentationClass::Standard)
                    .then(|| self.oldest_key(PresentationClass::Standard, key))
                    .flatten()
            });
            let Some(victim) = victim else {
                return false;
            };
            self.ready.remove(&victim);
        }
        true
    }

    fn pending_count(&self, class: PresentationClass) -> usize {
        self.pending
            .values()
            .filter(|job| job.class == class)
            .count()
    }

    fn close(&mut self) -> std::collections::BTreeMap<u64, PresentationObserver> {
        self.closed = true;
        self.publication = None;
        self.ready.clear();
        self.pending.clear();
        self.standard_keys.clear();
        std::mem::take(&mut self.observers)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maintenance {
    Complete,
    Pending,
}

#[derive(Debug)]
pub enum Error {
    Store(crate::Error),
    Duck(duckdb::Error),
    Io(std::io::Error),
    Unavailable,
    Invalid,
    Privacy,
    Cancelled,
    Deadline,
    Busy,
    Closed,
    Configuration,
    Limit,
    StorageBudgetExceeded,
    Preparation,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "analytics: {self:?}")
    }
}
impl std::error::Error for Error {}
impl From<crate::Error> for Error {
    fn from(value: crate::Error) -> Self {
        Self::Store(value)
    }
}
impl From<duckdb::Error> for Error {
    fn from(value: duckdb::Error) -> Self {
        if matches!(&value, duckdb::Error::DuckDBFailure(_, Some(message)) if numeric::storage_exhausted(message))
        {
            return Self::StorageBudgetExceeded;
        }
        Self::Duck(value)
    }
}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Copy)]
pub enum ColumnType {
    Boolean,
    Integer,
    Unsigned,
    Double,
    Text,
    Decimal,
}
pub struct Column {
    pub name: &'static str,
    pub kind: ColumnType,
}
pub struct SourceRow {
    pub identity: Vec<u8>,
    pub scope: Vec<u8>,
    pub values: Vec<Value>,
}
pub type SourcePage = fn(&Snapshot, Option<&[u8]>, usize) -> Result<Vec<SourceRow>, crate::Error>;
pub struct Source {
    pub name: &'static str,
    pub version: u64,
    pub columns: &'static [Column],
    pub allowed: fn(&Snapshot, &[u8]) -> Result<bool, crate::Error>,
    pub load: fn(&Snapshot, &[u8]) -> Result<Option<SourceRow>, crate::Error>,
    pub page: SourcePage,
}
pub struct Query {
    pub sql: &'static str,
    pub parameters: Vec<Value>,
    pub max_rows: usize,
}
#[derive(Clone, Default)]
pub struct Cancellation(Arc<CancelState>);
#[derive(Default)]
struct CancelState {
    state: Mutex<CancelStatus>,
    changed: Condvar,
    claimed: AtomicBool,
}
#[derive(Default)]
struct CancelStatus {
    cancelled: bool,
    expired: bool,
    querying: bool,
    finished: bool,
    interrupt: Option<Arc<duckdb::InterruptHandle>>,
    phase: Phase,
    source: Option<&'static str>,
    reported: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Admission,
    Queue,
    Worker,
    Operations,
    UsageBackfill,
    DeliveryRead,
    RebuildInvalidate,
    IntentPrune,
    RebuildCleanup,
    GenerationCapture,
    ConnectionOpen,
    SchemaCreate,
    SourceRead,
    SourceNormalize,
    SourceInsert,
    RebuildBegin,
    RebuildCommit,
    ActivationRead,
    ActivationApply,
    ActivationCheckpoint,
    ActivationAcknowledge,
    PurgeCleanup,
    PurgeAcknowledge,
    SynchronizeRead,
    SynchronizeOpen,
    SynchronizeApply,
    SynchronizeAcknowledge,
}
impl Cancellation {
    pub fn cancel(&self) {
        let interrupt = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.cancelled = true;
            state.interrupt.clone()
        };
        self.0.changed.notify_all();
        if let Some(interrupt) = interrupt {
            interrupt.interrupt();
        }
    }
    pub fn wait_querying(&self) -> Result<(), Error> {
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (state, timeout) = self
            .0
            .changed
            .wait_timeout_while(state, REPORT_DEADLINE, |state| {
                !state.querying && !state.finished
            })
            .unwrap_or_else(|error| error.into_inner());
        if state.querying {
            return Ok(());
        }
        if timeout.timed_out() {
            drop(state);
            return Err(self.deadline());
        }
        Err(Error::Cancelled)
    }
    fn check(&self, deadline: Instant) -> Result<(), Error> {
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.cancelled {
            return Err(Error::Cancelled);
        }
        if state.expired || Instant::now() >= deadline {
            drop(state);
            return Err(self.deadline());
        }
        Ok(())
    }
    fn enter(
        &self,
        phase: Phase,
        source: Option<&'static str>,
        deadline: Instant,
    ) -> Result<(), Error> {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.cancelled {
            return Err(Error::Cancelled);
        }
        if state.expired || Instant::now() >= deadline {
            drop(state);
            return Err(self.deadline());
        }
        state.phase = phase;
        state.source = source;
        Ok(())
    }
    fn deadline(&self) -> Error {
        let diagnostic = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.expired = true;
            if state.reported {
                None
            } else {
                state.reported = true;
                Some((state.phase, state.source))
            }
        };
        if let Some((phase, source)) = diagnostic {
            eprintln!(
                "analytics deadline phase={:?} source={}",
                phase,
                source.unwrap_or("none")
            );
        }
        Error::Deadline
    }
    fn attach(&self, connection: &duckdb::Connection) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .interrupt = Some(connection.interrupt_handle());
    }
    fn querying(&self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .querying = true;
        self.0.changed.notify_all();
    }
    fn finish(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.interrupt = None;
        state.finished = true;
        self.0.changed.notify_all();
    }
}
pub struct Engine {
    handle: Handle,
    writer: Option<JoinHandle<()>>,
    _owner: PhantomData<Rc<()>>,
}
impl Engine {
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }
    pub fn start(
        store: crate::Client,
        root: impl AsRef<Path>,
        sources: &'static [Source],
    ) -> Result<Self, Error> {
        Self::start_with_budget(store, root.as_ref(), sources, STORAGE_BYTES)
    }

    pub fn start_with_operations(
        store: crate::Client,
        root: impl AsRef<Path>,
        sources: &'static [Source],
        version: &str,
        build: &str,
    ) -> Result<Self, Error> {
        Self::start_worker(
            store,
            root.as_ref(),
            sources,
            worker::Options {
                storage_bytes: STORAGE_BYTES,
                operations: operations::Identity::new(version, build),
            },
        )
    }

    fn start_with_budget(
        store: crate::Client,
        root: &Path,
        sources: &'static [Source],
        storage_bytes: u64,
    ) -> Result<Self, Error> {
        Self::start_worker(
            store,
            root,
            sources,
            worker::Options {
                storage_bytes,
                operations: None,
            },
        )
    }

    fn start_worker(
        store: crate::Client,
        root: &Path,
        sources: &'static [Source],
        options: worker::Options,
    ) -> Result<Self, Error> {
        worker::validate_sources(sources)?;
        if !store
            .catalog()
            .tables()
            .contains(&crate::TableDeclaration::of::<DeliveryTable>())
            || !store
                .catalog()
                .tables()
                .contains(&crate::TableDeclaration::of::<IntentTable>())
        {
            return Err(Error::Configuration);
        }
        INSTANCE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Busy)?;
        let (sender, receiver) = mpsc::sync_channel(256);
        let shutdown = Shutdown(
            Arc::new(Mutex::new(Dispatch {
                sender: Some(sender),
                ..Dispatch::default()
            })),
            Arc::default(),
        );
        let lifetime = WriterLifetime(shutdown.clone());
        let inbox = worker::Inbox {
            receiver,
            shutdown: shutdown.clone(),
        };
        let owned_store = store.clone();
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_wake_pending = wake_pending.clone();
        let storage_exhausted = Arc::new(AtomicBool::new(false));
        let worker_storage_exhausted = storage_exhausted.clone();
        let root = root.to_path_buf();
        let publication_root = root.clone();
        let upgraded = retained::upgraded(&root);
        #[cfg(test)]
        let observer = numeric::STORAGE_OBSERVER.get();
        let writer = match thread::Builder::new()
            .name("ycoding-analytics-writer".to_owned())
            .stack_size(REPORT_STACK_BYTES)
            .spawn(move || {
                let _lifetime = lifetime;
                numeric::contain_thread();
                #[cfg(test)]
                numeric::STORAGE_OBSERVER.set(observer);
                worker::run(
                    owned_store,
                    root,
                    sources,
                    inbox,
                    worker_wake_pending,
                    worker_storage_exhausted,
                    options,
                )
            }) {
            Ok(writer) => writer,
            Err(error) => {
                INSTANCE.store(false, Ordering::Release);
                return Err(error.into());
            }
        };
        let handle = Handle(Arc::new(Shared {
            store,
            writer: writer.thread().id(),
            shutdown,
            presentations: Mutex::new(Presentations {
                upgraded,
                ..Presentations::default()
            }),
            usage: Mutex::default(),
            root: publication_root,
            root_stamp: Mutex::default(),
            wake_pending,
            storage_exhausted,
        }));
        handle
            .0
            .store
            .attach_analytics(Link(Arc::downgrade(&handle.0)));
        Ok(Self {
            handle,
            writer: Some(writer),
            _owner: PhantomData,
        })
    }
    pub fn shutdown_signal(&self) -> Shutdown {
        self.handle.0.shutdown.clone()
    }
    pub fn shutdown(mut self) -> Result<(), Error> {
        self.join()
    }
    pub fn shutdown_within(mut self, patience: Duration) -> Result<(), Error> {
        self.join_within(patience)
    }
    fn join(&mut self) -> Result<(), Error> {
        self.join_within(WORKER_SHUTDOWN)
    }
    fn join_within(&mut self, patience: Duration) -> Result<(), Error> {
        if self.writer.is_none() {
            return Ok(());
        }
        self.handle.0.shutdown.stop();
        let observers = self
            .handle
            .0
            .presentations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .close();
        drop(observers);
        *self
            .handle
            .0
            .usage
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = usage::Stage::default();
        let writer = self.writer.take().expect("writer ownership checked");
        let shutdown = &self.handle.0.shutdown;
        let began = Instant::now();
        while !shutdown.wait_retired(RETIREMENT_POLL) {
            let bound = numeric::aborted_at().map_or(patience, |_| patience.min(ABORTED_SHUTDOWN));
            if began.elapsed() < bound {
                continue;
            }
            let mut dispatch = shutdown.0.lock().unwrap_or_else(|error| error.into_inner());
            if !dispatch.finished {
                dispatch.retiring = true;
                tracing::error!("analytics shutdown timed out; writer ownership remains fenced");
                return Err(Error::Deadline);
            }
        }
        let result = writer.join().map_err(|_| Error::Unavailable);
        INSTANCE.store(false, Ordering::Release);
        result
    }
}
impl Deref for Engine {
    type Target = Handle;
    fn deref(&self) -> &Handle {
        &self.handle
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.join();
    }
}
#[derive(Clone)]
pub struct Handle(Arc<Shared>);
#[derive(Clone, Default)]
pub(crate) struct Link(std::sync::Weak<Shared>);
impl Link {
    pub(crate) fn handle(&self) -> Result<Handle, Error> {
        self.0.upgrade().map(Handle).ok_or(Error::Unavailable)
    }
}
#[derive(Default)]
struct Dispatch {
    sender: Option<mpsc::SyncSender<Command>>,
    active: Option<Cancellation>,
    operations: Option<Arc<operations::Stop>>,
    retiring: bool,
    stopped: bool,
    finished: bool,
}

#[derive(Clone)]
pub struct Shutdown(Arc<Mutex<Dispatch>>, Arc<Condvar>);

struct WriterLifetime(Shutdown);

impl Drop for WriterLifetime {
    fn drop(&mut self) {
        let shutdown = &self.0;
        let mut dispatch = shutdown.0.lock().unwrap_or_else(|error| error.into_inner());
        dispatch.finished = true;
        if dispatch.retiring {
            INSTANCE.store(false, Ordering::Release);
            tracing::info!(
                panicked = thread::panicking(),
                "late analytics writer retired"
            );
        }
        shutdown.1.notify_all();
    }
}

impl Shutdown {
    pub fn wait_retired(&self, timeout: Duration) -> bool {
        let dispatch = self.0.lock().unwrap_or_else(|error| error.into_inner());
        self.1
            .wait_timeout_while(dispatch, timeout, |state| !state.finished)
            .unwrap_or_else(|error| error.into_inner())
            .0
            .finished
    }

    fn stopping(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stopped
    }

    pub fn stop(&self) {
        let (active, operations) = {
            let mut dispatch = self.0.lock().unwrap_or_else(|error| error.into_inner());
            dispatch.sender.take();
            dispatch.stopped = true;
            (dispatch.active.take(), dispatch.operations.take())
        };
        if let Some(operations) = operations {
            operations.request();
        }
        if let Some(active) = active {
            active.cancel();
        }
    }
}

struct Shared {
    store: crate::Client,
    writer: std::thread::ThreadId,
    shutdown: Shutdown,
    presentations: Mutex<Presentations>,
    usage: Mutex<usage::Stage>,
    root: std::path::PathBuf,
    root_stamp: Mutex<Option<worker::RootStamp>>,
    wake_pending: Arc<AtomicBool>,
    storage_exhausted: Arc<AtomicBool>,
}
enum Operation {
    Wake,
    Rebuild,
    Report(Delivery, Vec<Query>),
    SnapshotReport(Delivery, Box<Snapshot>, &'static [&'static str], Vec<Query>),
    Fence(Delivery),
}
enum Request {
    Operation(
        Operation,
        Option<mpsc::SyncSender<Result<ReportRows, Error>>>,
    ),
    Maintain(mpsc::SyncSender<Result<Maintenance, Error>>),
}
struct Command {
    request: Request,
    cancellation: Cancellation,
    deadline: Instant,
}
#[must_use = "dropping a presentation observation unregisters the observer; call detach() to keep it until analytics shuts down"]
pub struct PresentationObservation {
    shared: Option<Weak<Shared>>,
    id: u64,
}

impl PresentationObservation {
    pub fn detach(mut self) {
        self.shared = None;
    }
}

impl Drop for PresentationObservation {
    fn drop(&mut self) {
        let Some(shared) = self.shared.take().and_then(|weak| weak.upgrade()) else {
            return;
        };
        let removed = shared
            .presentations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .observers
            .remove(&self.id);
        drop(removed);
    }
}

impl Handle {
    pub fn usage_data(&self) -> Result<Option<Arc<UsageData>>, Error> {
        self.check_running()?;
        worker::verify_root_cached(&self.0.root, &self.0.root_stamp)?;
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let publication = state
            .publication
            .as_ref()
            .filter(|value| value.current(&self.0.store))
            .map(|value| value.data.clone());
        if publication.is_none() {
            self.check_storage()?;
            if state.failed {
                return Err(Error::Preparation);
            }
        }
        Ok(publication)
    }

    pub fn usage_data_latest(&self) -> Result<Option<Arc<UsageData>>, Error> {
        let snapshot = self.0.store.snapshot()?;
        self.usage_data_latest_in(&snapshot)
    }

    pub fn usage_data_latest_in(
        &self,
        snapshot: &Snapshot,
    ) -> Result<Option<Arc<UsageData>>, Error> {
        self.check_running()?;
        worker::verify_root_cached(&self.0.root, &self.0.root_stamp)?;
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let publication = state
            .publication
            .as_ref()
            .filter(|value| value.unrevoked(snapshot, &self.0.store))
            .map(|value| value.data.clone());
        if publication.is_none() {
            self.check_storage()?;
            if state.failed {
                return Err(Error::Preparation);
            }
        }
        Ok(publication)
    }

    pub fn usage_outdated(&self) -> Result<bool, Error> {
        let publication = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .publication
            .clone();
        Ok(publication.is_some_and(|value| {
            value.current(&self.0.store) && !value.fence.unchanged(&self.0.store)
        }))
    }

    pub fn presentations_pending(&self) -> Result<bool, Error> {
        Ok(!self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .pending
            .is_empty())
    }

    pub fn is_active_usage_data(&self, data: &Arc<UsageData>) -> Result<bool, Error> {
        if self.0.store.is_fenced() || self.0.shutdown.stopping() {
            return Ok(false);
        }
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        Ok(state.publication.as_ref().is_some_and(|publication| {
            Arc::ptr_eq(&publication.data, data) && publication.epoch_current()
        }))
    }

    pub fn observe_presentations(
        &self,
        observer: impl Fn(PresentationChange) + Send + Sync + 'static,
    ) -> PresentationObservation {
        let mut state = self
            .0
            .presentations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.closed {
            return PresentationObservation {
                shared: None,
                id: 0,
            };
        }
        state.next_observer = state.next_observer.wrapping_add(1);
        let id = state.next_observer;
        state.observers.insert(id, Arc::new(observer));
        PresentationObservation {
            shared: Some(Arc::downgrade(&self.0)),
            id,
        }
    }

    pub fn presentation_observer_count(&self) -> usize {
        self.0
            .presentations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .observers
            .len()
    }

    pub fn prepared_revision(&self) -> Result<Option<ycoding_schema::LosslessString>, Error> {
        self.check_running()?;
        worker::verify_root_cached(&self.0.root, &self.0.root_stamp)?;
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let revision = state
            .publication
            .as_ref()
            .filter(|value| value.servable(&self.0.store))
            .map(|value| value.revision.clone());
        if revision.is_none() {
            self.check_storage()?;
            if state.failed {
                return Err(Error::Preparation);
            }
        }
        Ok(revision)
    }

    pub fn prepared_revision_latest(
        &self,
    ) -> Result<Option<ycoding_schema::LosslessString>, Error> {
        let snapshot = self.0.store.snapshot()?;
        self.prepared_revision_latest_in(&snapshot)
    }

    pub fn prepared_revision_latest_in(
        &self,
        snapshot: &Snapshot,
    ) -> Result<Option<ycoding_schema::LosslessString>, Error> {
        self.check_running()?;
        worker::verify_root_cached(&self.0.root, &self.0.root_stamp)?;
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let revision = state
            .publication
            .as_ref()
            .filter(|value| value.unrevoked(snapshot, &self.0.store))
            .map(|value| value.revision.clone());
        if revision.is_none() {
            self.check_storage()?;
            if state.failed {
                return Err(Error::Preparation);
            }
        }
        Ok(revision)
    }

    pub fn is_standard_presentation(&self, key: &str) -> Result<bool, Error> {
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        Ok(state.standard_keys.contains(key))
    }

    pub fn retain_standard_presentations(
        &self,
        active: &std::collections::BTreeSet<String>,
    ) -> Result<(), Error> {
        let mut state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        state.standard_keys.retain(|key| active.contains(key));
        state.ready.retain(|key, entry| {
            entry.class != PresentationClass::Standard || active.contains(key)
        });
        state
            .pending
            .retain(|key, job| job.class != PresentationClass::Standard || active.contains(key));
        Ok(())
    }

    pub fn read_presentation(&self, key: &str) -> Result<Option<Arc<UsagePresentation>>, Error> {
        let snapshot = self.0.store.snapshot()?;
        self.read_presentation_in(key, &snapshot)
    }

    pub fn read_presentation_in(
        &self,
        key: &str,
        snapshot: &Snapshot,
    ) -> Result<Option<Arc<UsagePresentation>>, Error> {
        self.check_running()?;
        worker::verify_root_cached(&self.0.root, &self.0.root_stamp)?;
        if key.len() > ROW_BYTES {
            return Err(Error::Limit);
        }
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let retained = self
            .readable_retained(&state, snapshot)
            .and_then(|retained| retained.get(key));
        let Some(publication) = state
            .publication
            .as_ref()
            .filter(|value| value.unrevoked(snapshot, &self.0.store))
        else {
            if retained.is_some() {
                return Ok(retained);
            }
            self.check_storage()?;
            if state.failed {
                return Err(Error::Preparation);
            }
            return Ok(None);
        };
        let Some(entry) = state.ready.get(key) else {
            return Ok(retained);
        };
        if let Some(value) = &entry.value
            && publication.verified(value)
        {
            return Ok(Some(value.clone()));
        }
        if let Some(last_good) = &entry.last_good
            && publication.verified(last_good)
        {
            return Ok(Some(last_good.clone()));
        }
        if retained.is_some() {
            return Ok(retained);
        }
        if entry.value.is_none() && entry.retry_at.is_some_and(|retry| Instant::now() < retry) {
            return Err(Error::Preparation);
        }
        Ok(None)
    }

    pub fn read_presentations_in(
        &self,
        keys: &[String],
        snapshot: &Snapshot,
    ) -> Result<Option<PresentationBatch>, Error> {
        self.check_running()?;
        worker::verify_root_cached(&self.0.root, &self.0.root_stamp)?;
        if keys.iter().any(|key| key.len() > ROW_BYTES) {
            return Err(Error::Limit);
        }
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let retained = self.readable_retained(&state, snapshot);
        let Some(publication) = state
            .publication
            .as_ref()
            .filter(|value| value.unrevoked(snapshot, &self.0.store))
        else {
            if let Some(retained) = retained {
                let items = keys
                    .iter()
                    .map(|key| match retained.get(key) {
                        Some(value) => PresentationRead::Ready(value),
                        None => PresentationRead::Missing {
                            standard: state.standard_keys.contains(key),
                        },
                    })
                    .collect::<Vec<_>>();
                return Ok(Some(PresentationBatch {
                    revision: retained.revision().clone(),
                    consistent: items
                        .iter()
                        .all(|item| matches!(item, PresentationRead::Ready(_))),
                    items,
                }));
            }
            self.check_storage()?;
            if state.failed {
                return Err(Error::Preparation);
            }
            return Ok(None);
        };
        let now = Instant::now();
        let current_items = keys
            .iter()
            .map(|key| {
                state.ready.get(key).and_then(|entry| {
                    entry
                        .value
                        .as_ref()
                        .filter(|value| {
                            value.revision == publication.revision && publication.verified(value)
                        })
                        .cloned()
                })
            })
            .collect::<Vec<_>>();
        if !keys.is_empty() && current_items.iter().all(Option::is_some) {
            return Ok(Some(PresentationBatch {
                revision: publication.revision.clone(),
                items: current_items
                    .into_iter()
                    .map(|value| PresentationRead::Ready(value.expect("checked some")))
                    .collect(),
                consistent: true,
            }));
        }
        let fallback_revision = keys.first().and_then(|first| {
            let entry = state.ready.get(first)?;
            entry
                .last_good
                .as_ref()
                .filter(|value| publication.verified(value))
                .or_else(|| {
                    entry
                        .value
                        .as_ref()
                        .filter(|value| publication.verified(value))
                })
                .map(|value| value.revision.clone())
        });
        if let Some(target_revision) = &fallback_revision {
            let fallback_items = keys
                .iter()
                .map(|key| {
                    state.ready.get(key).and_then(|entry| {
                        entry
                            .value
                            .as_ref()
                            .filter(|value| {
                                &value.revision == target_revision && publication.verified(value)
                            })
                            .or_else(|| {
                                entry.last_good.as_ref().filter(|value| {
                                    &value.revision == target_revision
                                        && publication.verified(value)
                                })
                            })
                            .cloned()
                    })
                })
                .collect::<Vec<_>>();
            if !keys.is_empty() && fallback_items.iter().all(Option::is_some) {
                return Ok(Some(PresentationBatch {
                    revision: target_revision.clone(),
                    items: fallback_items
                        .into_iter()
                        .map(|value| PresentationRead::Ready(value.expect("checked some")))
                        .collect(),
                    consistent: true,
                }));
            }
        }
        let anchor_revision = keys
            .first()
            .and_then(|first| {
                let entry = state.ready.get(first)?;
                entry
                    .value
                    .as_ref()
                    .filter(|value| publication.verified(value))
                    .or_else(|| {
                        entry
                            .last_good
                            .as_ref()
                            .filter(|value| publication.verified(value))
                    })
                    .map(|value| value.revision.clone())
            })
            .unwrap_or_else(|| publication.revision.clone());
        let items = keys
            .iter()
            .map(|key| {
                let Some(entry) = state.ready.get(key) else {
                    return PresentationRead::Missing {
                        standard: state.standard_keys.contains(key),
                    };
                };
                if let Some(value) = entry.value.as_ref().filter(|value| {
                    value.revision == anchor_revision && publication.verified(value)
                }) {
                    return PresentationRead::Ready(value.clone());
                }
                if let Some(last_good) = entry.last_good.as_ref().filter(|value| {
                    value.revision == anchor_revision && publication.verified(value)
                }) {
                    return PresentationRead::Ready(last_good.clone());
                }
                if let Some(value) = retained.and_then(|retained| retained.get(key)) {
                    return PresentationRead::Ready(value);
                }
                if entry.value.is_none() && entry.retry_at.is_some_and(|retry| now < retry) {
                    return PresentationRead::Failed;
                }
                PresentationRead::Missing {
                    standard: state.standard_keys.contains(key),
                }
            })
            .collect::<Vec<_>>();
        let consistent = items
            .iter()
            .all(|item| matches!(item, PresentationRead::Ready(_)));
        Ok(Some(PresentationBatch {
            revision: anchor_revision,
            items,
            consistent,
        }))
    }

    pub fn presentation(
        &self,
        key: String,
        refresh: bool,
        producer: impl Fn() -> Result<UsagePresentation, crate::Error> + Send + Sync + 'static,
    ) -> Result<Option<Arc<UsagePresentation>>, Error> {
        self.request_presentation(key, refresh, producer)
    }

    pub fn request_presentation(
        &self,
        key: String,
        refresh: bool,
        producer: impl Fn() -> Result<UsagePresentation, crate::Error> + Send + Sync + 'static,
    ) -> Result<Option<Arc<UsagePresentation>>, Error> {
        self.register_presentation(key, PresentationClass::Custom, refresh, producer)
    }

    pub fn register_presentation(
        &self,
        key: String,
        class: PresentationClass,
        refresh: bool,
        producer: impl Fn() -> Result<UsagePresentation, crate::Error> + Send + Sync + 'static,
    ) -> Result<Option<Arc<UsagePresentation>>, Error> {
        worker::verify_root_cached(&self.0.root, &self.0.root_stamp)?;
        let mut state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        if key.len() > ROW_BYTES {
            return Err(Error::Limit);
        }
        if class == PresentationClass::Standard {
            state.standard_keys.insert(key.clone());
        }
        let effective_class = if state.standard_keys.contains(&key) {
            PresentationClass::Standard
        } else {
            class
        };
        let publication = state
            .publication
            .as_ref()
            .filter(|value| value.servable(&self.0.store))
            .cloned();
        if publication.is_none() {
            self.check_storage()?;
            if state.failed {
                return Err(Error::Preparation);
            }
            if !refresh || state.ready.contains_key(&key) {
                return Ok(None);
            }
        }
        state.sequence = state.sequence.wrapping_add(1);
        let sequence = state.sequence;
        let retry_expired = state
            .ready
            .get(&key)
            .and_then(|entry| entry.retry_at)
            .is_some_and(|retry| Instant::now() >= retry);
        let clear_failed = (refresh
            && state
                .ready
                .get(&key)
                .is_some_and(|entry| entry.value.is_none()))
            || retry_expired;
        if clear_failed && let Some(entry) = state.ready.get_mut(&key) {
            entry.retry_at = None;
            if entry.last_good.is_none() {
                state.ready.remove(&key);
            }
        }
        if let Some(entry) = state.ready.get_mut(&key) {
            entry.touched = sequence;
            if effective_class == PresentationClass::Standard {
                entry.class = PresentationClass::Standard;
            }
            if let Some(value) = &entry.value {
                if !publication.as_ref().is_some_and(|p| p.verified(value)) {
                    return Ok(None);
                }
                return Ok(Some(value.clone()));
            }
            if entry.retry_at.is_some() {
                if !publication
                    .as_ref()
                    .is_some_and(|p| p.current(&self.0.store))
                {
                    return Ok(None);
                }
                return Err(Error::Preparation);
            }
        }
        let runnable = publication.is_some_and(|p| p.current(&self.0.store));
        if !runnable && !refresh {
            return Ok(None);
        }
        if let Some(job) = state.pending.get_mut(&key) {
            job.class = effective_class;
            return Ok(None);
        }
        let pending_limit = match effective_class {
            PresentationClass::Standard => STANDARD_PRESENTATION_LIMIT,
            PresentationClass::Custom => CUSTOM_PRESENTATION_LIMIT,
        };
        if state.pending_count(effective_class) >= pending_limit {
            return Ok(None);
        }
        state.pending.insert(
            key,
            PresentationJob {
                class: effective_class,
                queued: sequence,
                producer: Some(Arc::new(producer)),
            },
        );
        if runnable {
            let observers = state.observers.values().cloned().collect::<Vec<_>>();
            drop(state);
            for observer in observers {
                observer(PresentationChange::Queued);
            }
        }
        Ok(None)
    }

    pub fn prepare_presentations(&self) -> Result<(), Error> {
        let pending = {
            let state = self
                .0
                .presentations
                .lock()
                .map_err(|_| Error::Unavailable)?;
            state
                .pending
                .values()
                .filter(|job| job.producer.is_some())
                .count()
        };
        let work = AtomicUsize::new(0);
        let drain = || self.drain_presentations(&work);
        let prepared = thread::scope(|scope| {
            let mut workers = Vec::new();
            let mut result = Ok(());
            for _ in 1..pending.min(PRESENTATION_CONCURRENCY) {
                match thread::Builder::new()
                    .name("ycoding-usage-presentation".into())
                    .spawn_scoped(scope, drain)
                {
                    Ok(worker) => workers.push(worker),
                    Err(_) => {
                        result = Err(Error::Unavailable);
                        break;
                    }
                }
            }
            result = result.and(drain());
            for worker in workers {
                result = result.and(worker.join().unwrap_or(Err(Error::Unavailable)));
            }
            result
        });
        if let Err(error) = self.retain_presentations() {
            tracing::warn!("Usage figures could not be retained ({error})");
        }
        prepared
    }

    fn drain_presentations(&self, work: &AtomicUsize) -> Result<(), Error> {
        let mut failure = None;
        while work.fetch_add(1, Ordering::Relaxed) < TOTAL_PRESENTATION_LIMIT {
            if self.0.shutdown.stopping() {
                break;
            }
            let (key, queued, producer, publication) = {
                let mut state = self
                    .0
                    .presentations
                    .lock()
                    .map_err(|_| Error::Unavailable)?;
                if state.closed {
                    return Err(Error::Closed);
                }
                let Some(publication) = state.publication.clone() else {
                    break;
                };
                let Some((key, job)) = state
                    .pending
                    .iter_mut()
                    .filter(|(_, job)| job.producer.is_some())
                    .min_by_key(|(_, job)| (job.class != PresentationClass::Standard, job.queued))
                else {
                    break;
                };
                let key = key.clone();
                let queued = job.queued;
                let producer = job.producer.take().expect("selected queued presentation");
                (key, queued, producer, publication)
            };
            let current = publication.current(&self.0.store);
            let mut interrupted = false;
            let result = if current {
                let epoch = self.0.store.commit_epoch();
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| producer())) {
                    Ok(Err(crate::Error::Domain {
                        kind: "Usage.PreparedUnavailable",
                        ..
                    })) if self.0.store.commit_epoch() != epoch || !epoch.is_multiple_of(2) => {
                        interrupted = true;
                        None
                    }
                    Ok(Ok(value)) => {
                        Some(value).filter(|value| value.revision == publication.revision)
                    }
                    Ok(Err(error)) => {
                        failure.get_or_insert(Error::Store(error));
                        None
                    }
                    Err(_) => {
                        failure.get_or_insert(Error::Unavailable);
                        None
                    }
                }
            } else {
                None
            };
            let bytes = result.as_ref().map_or(0, |value| {
                usage::payload(&publication.data, value).len() + key.len()
            });
            let mut state = self
                .0
                .presentations
                .lock()
                .map_err(|_| Error::Unavailable)?;
            if state.closed {
                return Err(Error::Closed);
            }
            let replaced = state
                .publication
                .as_ref()
                .is_none_or(|active| !Arc::ptr_eq(&active.data, &publication.data));
            let Some(job) = state
                .pending
                .get_mut(&key)
                .filter(|job| job.queued == queued)
            else {
                continue;
            };
            if replaced || interrupted {
                job.producer = Some(producer);
                continue;
            }
            if !current || !publication.current(&self.0.store) {
                job.producer = Some(producer);
                break;
            }
            let class = job.class;
            state.pending.remove(&key);
            let result = result.filter(|_| bytes <= REPORT_BYTES);
            if bytes > REPORT_BYTES {
                failure.get_or_insert(Error::Limit);
            }
            let effective_class = if state.standard_keys.contains(&key) {
                PresentationClass::Standard
            } else {
                class
            };
            let bytes = if result.is_some() { bytes } else { 0 };
            let (existing_last_good, existing_last_good_bytes) = state
                .ready
                .get(&key)
                .map(|entry| (entry.last_good.clone(), entry.last_good_bytes))
                .unwrap_or((None, 0));
            let incoming_bytes = match &result {
                Some(presentation) => {
                    if existing_last_good
                        .as_ref()
                        .is_some_and(|previous| previous.revision != presentation.revision)
                    {
                        bytes.saturating_add(existing_last_good_bytes)
                    } else {
                        bytes
                    }
                }
                None => existing_last_good_bytes,
            };
            let (result, bytes) = if state.evict_for(effective_class, incoming_bytes, &key) {
                (result, bytes)
            } else {
                failure.get_or_insert(Error::Limit);
                (None, 0)
            };
            state.sequence = state.sequence.wrapping_add(1);
            let touched = state.sequence;
            let retry_at = result
                .is_none()
                .then(|| Instant::now() + Duration::from_secs(30));
            let summary_ready = result.as_ref().is_some_and(|value| value.summary.is_some());
            let (value, last_good, last_good_bytes) = match result {
                Some(presentation) => {
                    let arc = Arc::new(presentation);
                    if let Some(previous) = existing_last_good
                        && previous.revision != arc.revision
                    {
                        (Some(arc), Some(previous), existing_last_good_bytes)
                    } else {
                        (Some(arc.clone()), Some(arc), bytes)
                    }
                }
                None => (None, existing_last_good, existing_last_good_bytes),
            };
            state.ready.insert(
                key,
                PresentationEntry {
                    value,
                    last_good,
                    class: effective_class,
                    touched,
                    bytes,
                    last_good_bytes,
                    retry_at,
                    producer,
                },
            );
            let observers = state.observers.values().cloned().collect::<Vec<_>>();
            drop(state);
            for observer in observers {
                observer(PresentationChange::Settled { summary_ready });
            }
        }
        let mut state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        let replaced = state.pending.is_empty()
            && state.publication.as_ref().is_some_and(|publication| {
                state.ready.values().any(|entry| {
                    entry
                        .value
                        .as_ref()
                        .is_some_and(|value| value.revision == publication.revision)
                })
            });
        if replaced {
            state.retained = None;
        }
        failure.map_or(Ok(()), Err)
    }

    pub fn fail_usage(&self) -> Result<(), Error> {
        let mut usage = self.usage_stage()?;
        if usage
            .published()
            .is_ok_and(|value| value.servable(&self.0.store))
        {
            return Ok(());
        }
        usage.failed();
        self.update_usage(&usage)
    }

    fn check_running(&self) -> Result<(), Error> {
        match numeric::aborted_at() {
            Some(_) => Err(Error::Unavailable),
            None => Ok(()),
        }
    }

    fn check_storage(&self) -> Result<(), Error> {
        if self.0.storage_exhausted.load(Ordering::Acquire) {
            return Err(Error::StorageBudgetExceeded);
        }
        Ok(())
    }

    pub fn begin_usage(&self, fence: UsageStageFence) -> Result<UsageBuild, Error> {
        worker::private_root(&self.0.root)?;
        let mut usage = self.usage_stage()?;
        if !fence.current(&self.0.store) {
            return Err(Error::Unavailable);
        }
        usage.begin(fence)
    }

    pub fn reuse_usage(&self, build: UsageBuild) -> Result<bool, Error> {
        self.usage_stage()?.reuse(build)
    }

    pub fn append_usage(&self, build: &UsageBuild, page: UsageStagePage) -> Result<(), Error> {
        if self.0.shutdown.stopping() {
            return Err(Error::Unavailable);
        }
        let mut usage = self.usage_stage()?;
        if !usage.candidate(*build)?.current(&self.0.store) {
            return Err(Error::Unavailable);
        }
        usage.append(*build, page)
    }

    pub fn read_usage_candidate<T>(
        &self,
        build: &UsageBuild,
        read: impl FnOnce(&UsageData) -> T,
    ) -> Result<T, Error> {
        let usage = self.usage_stage()?;
        Ok(read(usage.candidate_data(*build)?))
    }

    pub fn bind_usage_features(&self, build: UsageBuild, digest: [u8; 32]) -> Result<(), Error> {
        self.usage_stage()?.features(build, digest)
    }

    pub fn publish_usage(&self, build: UsageBuild) -> Result<(), Error> {
        let mut usage = self.usage_stage()?;
        usage.publish(&self.0.store, build)?;
        self.update_usage(&usage)
    }

    pub fn publish_usage_with<C: FnOnce()>(
        &self,
        build: UsageBuild,
        prepare: impl FnOnce(&UsageData) -> Option<C>,
    ) -> Result<(), Error> {
        let mut usage = self.usage_stage()?;
        usage.publish_with(&self.0.store, build, prepare)?;
        self.update_usage(&usage)
    }

    pub fn abort_usage(&self, build: UsageBuild, failed: bool) -> Result<(), Error> {
        let mut usage = self.usage_stage()?;
        let current = usage
            .published()
            .is_ok_and(|value| value.servable(&self.0.store));
        usage.abort(build, failed && !current)?;
        self.update_usage(&usage)
    }

    fn usage_stage(&self) -> Result<std::sync::MutexGuard<'_, usage::Stage>, Error> {
        let usage = self.0.usage.lock().map_err(|_| Error::Unavailable)?;
        if self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .closed
        {
            return Err(Error::Closed);
        }
        Ok(usage)
    }

    fn update_usage(&self, stage: &usage::Stage) -> Result<(), Error> {
        let publication = stage.published();
        let mut state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.closed {
            return Err(Error::Closed);
        }
        state.failed = stage.is_failed();
        if !state.replace(publication.ok().cloned()) {
            return Ok(());
        }
        let observers = state.observers.values().cloned().collect::<Vec<_>>();
        drop(state);
        for observer in observers {
            observer(PresentationChange::Queued);
        }
        Ok(())
    }

    pub fn report_snapshot(
        &self,
        snapshot: Snapshot,
        sources: &'static [&'static str],
        queries: Vec<Query>,
    ) -> Result<ReportRows, Error> {
        let state = self.captured(&snapshot)?;
        if sources.is_empty()
            || sources.len() > 64
            || sources.iter().any(|source| !identifier(source))
        {
            return Err(Error::Configuration);
        }
        validate_queries(&queries)?;
        self.call(
            |reply| {
                Request::Operation(
                    Operation::SnapshotReport(state, Box::new(snapshot), sources, queries),
                    Some(reply),
                )
            },
            Cancellation::default(),
        )
    }

    pub fn fence(&self, snapshot: Snapshot) -> Result<(), Error> {
        let state = self.captured(&snapshot)?;
        drop(snapshot);
        self.call(
            |reply| Request::Operation(Operation::Fence(state), Some(reply)),
            Cancellation::default(),
        )
        .map(|_| ())
    }

    fn captured(&self, snapshot: &Snapshot) -> Result<Delivery, Error> {
        let state = snapshot
            .get::<DeliveryTable>(&[])?
            .unwrap_or_else(|| Delivery::initial(self.0.store.metadata()));
        if !state.matches(self.0.store.metadata()) {
            return Err(Error::Invalid);
        }
        if state.pending_purge() {
            return Err(Error::Privacy);
        }
        Ok(state)
    }

    pub fn notify(&self) -> Result<(), Error> {
        let command = Command {
            request: Request::Operation(Operation::Wake, None),
            cancellation: Cancellation::default(),
            deadline: Instant::now() + REPORT_DEADLINE,
        };
        match self.send(command) {
            Err(Error::Busy) => Ok(()),
            result => result,
        }
    }
    pub fn rebuild(&self) -> Result<(), Error> {
        self.call(
            |reply| Request::Operation(Operation::Rebuild, Some(reply)),
            Cancellation::default(),
        )
        .map(|_| ())
    }
    pub fn purge(&self) -> Result<(), Error> {
        self.purge_unless(|| false)
    }
    pub fn purge_unless(&self, stopped: impl Fn() -> bool) -> Result<(), Error> {
        let deadline = Instant::now() + PURGE_DEADLINE;
        loop {
            if stopped() {
                return Err(Error::Cancelled);
            }
            if self.maintain()? == Maintenance::Complete {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::Deadline);
            }
        }
    }
    pub fn purge_briefly(&self) -> Result<(), Error> {
        let deadline = Instant::now() + REPORT_DEADLINE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left < REPORT_DEADLINE / 5 {
                return Err(Error::Deadline);
            }
            let slice =
                self.call_with_deadline(Request::Maintain, Cancellation::default(), left)?;
            if slice == Maintenance::Complete {
                return Ok(());
            }
        }
    }
    pub fn maintain(&self) -> Result<Maintenance, Error> {
        self.call_with_deadline(
            Request::Maintain,
            Cancellation::default(),
            MAINTENANCE_DEADLINE,
        )
    }
    pub fn report(&self, queries: Vec<Query>) -> Result<ReportRows, Error> {
        self.report_cancellable(queries, Cancellation::default())
    }
    pub fn report_cancellable(
        &self,
        queries: Vec<Query>,
        cancellation: Cancellation,
    ) -> Result<ReportRows, Error> {
        let snapshot = self.0.store.snapshot()?;
        let state = snapshot
            .get::<DeliveryTable>(&[])?
            .unwrap_or_else(|| Delivery::initial(self.0.store.metadata()));
        drop(snapshot);
        if state.pending_purge() {
            return Err(Error::Privacy);
        }
        validate_queries(&queries)?;
        self.call(
            |reply| Request::Operation(Operation::Report(state, queries), Some(reply)),
            cancellation,
        )
    }
    fn send(&self, command: Command) -> Result<(), Error> {
        if thread::current().id() == self.0.writer {
            return Err(Error::Busy);
        }
        self.check_running()?;
        let dispatch = self
            .0
            .shutdown
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let sender = dispatch.sender.as_ref().ok_or(Error::Closed)?;
        command
            .cancellation
            .enter(Phase::Queue, None, command.deadline)?;
        let wake = matches!(&command.request, Request::Operation(Operation::Wake, None));
        if wake && self.0.wake_pending.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        sender.try_send(command).map_err(|error| {
            if wake {
                self.0.wake_pending.store(false, Ordering::Release);
            }
            match error {
                mpsc::TrySendError::Full(_) => Error::Busy,
                mpsc::TrySendError::Disconnected(_) => Error::Closed,
            }
        })
    }
    fn call<T>(
        &self,
        request: impl FnOnce(mpsc::SyncSender<Result<T, Error>>) -> Request,
        cancellation: Cancellation,
    ) -> Result<T, Error> {
        self.call_with_deadline(request, cancellation, REPORT_DEADLINE)
    }
    fn call_with_deadline<T>(
        &self,
        request: impl FnOnce(mpsc::SyncSender<Result<T, Error>>) -> Request,
        cancellation: Cancellation,
        timeout: Duration,
    ) -> Result<T, Error> {
        if cancellation.0.claimed.swap(true, Ordering::AcqRel) {
            return Err(Error::Configuration);
        }
        let deadline = Instant::now() + timeout;
        cancellation.check(deadline)?;
        let (reply, receipt) = mpsc::sync_channel(1);
        self.send(Command {
            request: request(reply),
            cancellation: cancellation.clone(),
            deadline,
        })?;
        match receipt.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(Error::Closed),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let interrupt = {
                    let mut state = cancellation
                        .0
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    state.expired = true;
                    state.interrupt.clone()
                };
                if let Some(interrupt) = interrupt {
                    interrupt.interrupt();
                }
                let error = cancellation.deadline();
                let _ = receipt.recv_timeout(INTERRUPT_GRACE);
                Err(error)
            }
        }
    }
}

fn validate_queries(queries: &[Query]) -> Result<(), Error> {
    if queries.is_empty()
        || queries.len() > 16
        || queries.iter().any(|query| {
            query.max_rows == 0
                || query.max_rows > REPORT_ROWS
                || query.sql.len() > ROW_BYTES
                || query.parameters.len() > 64
        })
    {
        return Err(Error::Configuration);
    }
    let bytes = queries
        .iter()
        .flat_map(|query| &query.parameters)
        .map(worker::scalar_bytes)
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .sum::<usize>();
    if bytes > REPORT_BYTES {
        return Err(Error::Limit);
    }
    Ok(())
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        && value.as_bytes()[0].is_ascii_lowercase()
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    use crate::{Metadata, Options, Store, TableSpec, native};

    fn sample_publication(
        client: &crate::Client,
        revision: &str,
        source_revision: &str,
    ) -> usage::Publication {
        let snapshot = client.snapshot().unwrap();
        let versions = snapshot
            .versions(&[crate::session::SessionTable::NAME])
            .unwrap();
        let fence = UsageStageFence {
            delivery: UsageStageFence::capture_delivery(&snapshot, client)
                .unwrap()
                .unwrap(),
            source_versions: versions,
            epoch: Arc::new(Mutex::new(0)),
            expected_epoch: 0,
            price_epochs: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        };
        let data = UsageData {
            revision: revision.into(),
            source_revision: source_revision.into(),
            ..Default::default()
        };
        usage::Publication {
            fence,
            revision: revision.into(),
            data: Arc::new(data),
            revocation: 0,
        }
    }

    fn sample_presentation(revision: &str) -> UsagePresentation {
        UsagePresentation {
            summary: None,
            reports: vec![],
            revision: revision.into(),
            as_of: ycoding_schema::schema::NonNegativeInt::new(1).unwrap(),
            price_refs: vec![],
        }
    }

    #[test]
    fn replace_preserves_last_good_across_revision_change_and_transient_none() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let mut presentations = Presentations::default();
        let pub1 = sample_publication(&client, "rev-1", "src-1");
        presentations.replace(Some(pub1));
        let pres1 = Arc::new(sample_presentation("rev-1"));
        presentations.ready.insert(
            "summary".into(),
            PresentationEntry {
                value: Some(pres1.clone()),
                last_good: Some(pres1.clone()),
                class: PresentationClass::Standard,
                touched: 1,
                bytes: 64,
                last_good_bytes: 64,
                retry_at: None,
                producer: Arc::new(|| Ok(sample_presentation("rev-1"))),
            },
        );
        presentations.replace(None);
        assert!(presentations.publication.is_some());
        assert!(presentations.ready["summary"].value.is_some());

        let pub2 = sample_publication(&client, "rev-2", "src-2");
        assert!(presentations.replace(Some(pub2)));
        let entry = &presentations.ready["summary"];
        assert!(entry.value.is_none());
        let job = &presentations.pending["summary"];
        assert_eq!(
            presentations.publication.as_ref().unwrap().revision,
            "rev-2".into()
        );
        let producer = job.producer.as_ref().unwrap();
        assert_eq!(producer().unwrap().revision, "rev-1".into());
        assert_eq!(
            entry.last_good.as_ref().map(|v| v.revision.clone()),
            Some("rev-1".into())
        );
        store.shutdown().unwrap();
    }

    #[test]
    fn publication_keeps_unfinished_first_requests_for_custom_keys() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([78; 16], 1),
        )
        .unwrap();
        let mut state = Presentations::default();
        state.replace(Some(sample_publication(&store.client(), "rev-1", "one")));
        state.pending.insert(
            "local".into(),
            PresentationJob {
                class: PresentationClass::Custom,
                queued: 1,
                producer: Some(Arc::new(|| Ok(sample_presentation("rev-2")))),
            },
        );
        assert!(state.replace(Some(sample_publication(&store.client(), "rev-2", "two"))));
        assert!(state.pending["local"].producer.is_some());
        store.shutdown().unwrap();
    }

    #[test]
    fn custom_queries_cannot_evict_or_starve_standard_presentations() {
        let mut presentations = Presentations::default();
        for index in 0..STANDARD_PRESENTATION_LIMIT {
            let key = format!("std-{index}");
            presentations.standard_keys.insert(key.clone());
            let pres = Arc::new(sample_presentation("rev-1"));
            presentations.ready.insert(
                key,
                PresentationEntry {
                    value: Some(pres.clone()),
                    last_good: Some(pres),
                    class: PresentationClass::Standard,
                    touched: index as u64,
                    bytes: 64,
                    last_good_bytes: 64,
                    retry_at: None,
                    producer: Arc::new(|| Ok(sample_presentation("rev-1"))),
                },
            );
        }
        for index in 0..(CUSTOM_PRESENTATION_LIMIT + 16) {
            let key = format!("custom-{index}");
            assert!(presentations.evict_for(PresentationClass::Custom, 64, &key));
            let pres = Arc::new(sample_presentation("rev-1"));
            presentations.ready.insert(
                key,
                PresentationEntry {
                    value: Some(pres.clone()),
                    last_good: Some(pres),
                    class: PresentationClass::Custom,
                    touched: (100 + index) as u64,
                    bytes: 64,
                    last_good_bytes: 64,
                    retry_at: None,
                    producer: Arc::new(|| Ok(sample_presentation("rev-1"))),
                },
            );
        }
        for index in 0..STANDARD_PRESENTATION_LIMIT {
            assert!(
                presentations.ready.contains_key(&format!("std-{index}")),
                "standard slot std-{index} was evicted by custom queries"
            );
        }
        assert_eq!(
            presentations.class_count(PresentationClass::Custom, ""),
            CUSTOM_PRESENTATION_LIMIT
        );
    }

    #[test]
    fn a_presentation_interrupted_by_a_commit_is_produced_again_instead_of_failing() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([74; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let handle = sample_handle(client.clone(), std::env::temp_dir());
        let writer = client.clone();
        let calls = AtomicUsize::new(0);
        {
            let mut state = handle.0.presentations.lock().unwrap();
            state.replace(Some(sample_publication(&client, "rev-1", "one")));
            state.pending.insert(
                "local".into(),
                PresentationJob {
                    class: PresentationClass::Custom,
                    queued: 1,
                    producer: Some(Arc::new(move || {
                        if calls.fetch_add(1, Ordering::SeqCst) > 0 {
                            return Ok(sample_presentation("rev-1"));
                        }
                        writer
                            .submit(|tx| {
                                tx.put::<crate::resources::ShellTable>(&crate::resources::Shell {
                                    id: "shl_between".into(),
                                    session_id: None,
                                    pid: 1,
                                    process_started: None,
                                    owner_pid: 1,
                                    owner_started: "now".into(),
                                    notice_pending: 0,
                                    time_created: 1,
                                    time_lost: None,
                                    start_seq: -1,
                                })
                            })?
                            .wait()?;
                        Err(crate::Error::Domain {
                            kind: "Usage.PreparedUnavailable",
                            message: "Prepared Usage is unavailable",
                        })
                    })),
                },
            );
        }
        handle.drain_presentations(&AtomicUsize::new(0)).unwrap();
        let state = handle.0.presentations.lock().unwrap();
        assert!(state.ready["local"].value.is_some());
        assert!(state.pending.is_empty());
        drop(state);
        store.shutdown().unwrap();
    }

    fn sample_handle(store: crate::Client, root: std::path::PathBuf) -> Handle {
        Handle(Arc::new(Shared {
            store,
            writer: thread::current().id(),
            shutdown: Shutdown(Arc::default(), Arc::default()),
            presentations: Mutex::default(),
            usage: Mutex::default(),
            root,
            root_stamp: Mutex::default(),
            wake_pending: Arc::new(AtomicBool::new(false)),
            storage_exhausted: Arc::new(AtomicBool::new(false)),
        }))
    }

    #[test]
    fn partial_reuse_preserves_coherent_last_good_revision_across_standard_entries() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([73; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let price_a: UsagePriceKey = ("/a".into(), None, "openai".into(), "gpt-a".into(), None);
        let price_b: UsagePriceKey = ("/b".into(), None, "openai".into(), "gpt-b".into(), None);
        let make_pub = |revision: &str, price_b_val: f64| {
            let mut pub_value = sample_publication(&client, revision, "src-1");
            let cost = |v: f64| -> ycoding_schema::model::Cost {
                ycoding_schema::DomainDecode::decode(
                    &ycoding_schema::parse_json(&format!(
                        r#"{{"input":{v},"output":{v},"cache":{{"read":0,"write":0}}}}"#
                    ))
                    .unwrap(),
                )
                .unwrap()
            };
            let mut prices = std::collections::BTreeMap::new();
            prices.insert(
                price_a.clone(),
                UsageCosts {
                    provider: vec![cost(1.0)],
                    router: vec![],
                },
            );
            prices.insert(
                price_b.clone(),
                UsageCosts {
                    provider: vec![cost(price_b_val)],
                    router: vec![],
                },
            );
            let data = UsageData {
                revision: revision.into(),
                source_revision: "src-1".into(),
                aggregates: Arc::new(UsageAggregates {
                    prices,
                    ..Default::default()
                }),
                ..Default::default()
            };
            pub_value.data = Arc::new(data);
            pub_value
        };

        let mut presentations = Presentations::default();
        presentations.replace(Some(make_pub("rev-1", 1.0)));
        let summary_v1 = Arc::new(UsagePresentation {
            price_refs: vec![price_a.clone()],
            ..sample_presentation("rev-1")
        });
        let daily_v1 = Arc::new(UsagePresentation {
            price_refs: vec![price_b.clone()],
            ..sample_presentation("rev-1")
        });
        presentations.standard_keys.insert("summary".into());
        presentations.standard_keys.insert("daily".into());
        presentations.ready.insert(
            "summary".into(),
            PresentationEntry {
                value: Some(summary_v1.clone()),
                last_good: Some(summary_v1),
                class: PresentationClass::Standard,
                touched: 1,
                bytes: 64,
                last_good_bytes: 64,
                retry_at: None,
                producer: Arc::new(|| Ok(sample_presentation("rev-1"))),
            },
        );
        presentations.ready.insert(
            "daily".into(),
            PresentationEntry {
                value: Some(daily_v1.clone()),
                last_good: Some(daily_v1),
                class: PresentationClass::Standard,
                touched: 2,
                bytes: 64,
                last_good_bytes: 64,
                retry_at: None,
                producer: Arc::new(|| Ok(sample_presentation("rev-1"))),
            },
        );

        assert!(presentations.replace(Some(make_pub("rev-2", 2.0))));
        assert!(!presentations.pending.contains_key("summary"));
        assert!(presentations.pending["daily"].producer.is_some());
        assert_eq!(
            presentations.ready["summary"]
                .value
                .as_ref()
                .map(|v| v.revision.clone()),
            Some("rev-2".into())
        );
        assert_eq!(
            presentations.ready["summary"]
                .last_good
                .as_ref()
                .map(|v| v.revision.clone()),
            Some("rev-1".into())
        );
        assert!(presentations.ready["daily"].value.is_none());
        assert_eq!(
            presentations.ready["daily"]
                .last_good
                .as_ref()
                .map(|v| v.revision.clone()),
            Some("rev-1".into())
        );

        presentations.replace(Some(make_pub("rev-3", 3.0)));
        assert_eq!(
            presentations.ready["summary"]
                .value
                .as_ref()
                .map(|v| v.revision.clone()),
            Some("rev-3".into())
        );
        assert_eq!(
            presentations.ready["summary"]
                .last_good
                .as_ref()
                .map(|v| v.revision.clone()),
            Some("rev-1".into())
        );
        assert_eq!(
            presentations.ready["daily"]
                .last_good
                .as_ref()
                .map(|v| v.revision.clone()),
            Some("rev-1".into())
        );
        store.shutdown().unwrap();
    }

    #[test]
    fn retain_standard_presentations_prunes_expired_day_rollover_keys() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([74; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let root = std::env::temp_dir().join(format!(
            "ycoding-std-prune-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let handle = sample_handle(client, root.clone());
        {
            let mut state = handle.0.presentations.lock().unwrap();
            let pres = Arc::new(sample_presentation("rev-1"));
            for (key, class) in [
                ("std-old", PresentationClass::Standard),
                ("std-now", PresentationClass::Standard),
                ("custom-keep", PresentationClass::Custom),
            ] {
                if class == PresentationClass::Standard {
                    state.standard_keys.insert(key.into());
                }
                state.ready.insert(
                    key.into(),
                    PresentationEntry {
                        value: Some(pres.clone()),
                        last_good: Some(pres.clone()),
                        class,
                        touched: 1,
                        bytes: 64,
                        last_good_bytes: 64,
                        retry_at: None,
                        producer: Arc::new(|| Ok(sample_presentation("rev-1"))),
                    },
                );
            }
        }
        let active = std::collections::BTreeSet::from(["std-now".to_owned()]);
        handle.retain_standard_presentations(&active).unwrap();
        assert!(!handle.is_standard_presentation("std-old").unwrap());
        assert!(handle.is_standard_presentation("std-now").unwrap());
        {
            let state = handle.0.presentations.lock().unwrap();
            assert!(!state.ready.contains_key("std-old"));
            assert!(state.ready.contains_key("std-now"));
            assert!(state.ready.contains_key("custom-keep"));
        }
        let _ = std::fs::remove_dir_all(&root);
        store.shutdown().unwrap();
    }

    #[test]
    fn evict_for_failure_records_failed_entry_with_retry_instead_of_missing() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([75; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let root = std::env::temp_dir().join(format!(
            "ycoding-evict-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let handle = sample_handle(client.clone(), root.clone());
        let pub_value = sample_publication(&client, "rev-1", "src-1");
        {
            let mut state = handle.0.presentations.lock().unwrap();
            state.replace(Some(pub_value));
            let big = Arc::new(sample_presentation("rev-1"));
            state.standard_keys.insert("std-full".into());
            state.ready.insert(
                "std-full".into(),
                PresentationEntry {
                    value: Some(big.clone()),
                    last_good: Some(big),
                    class: PresentationClass::Standard,
                    touched: 1,
                    bytes: REPORT_BYTES,
                    last_good_bytes: REPORT_BYTES,
                    retry_at: None,
                    producer: Arc::new(|| Ok(sample_presentation("rev-1"))),
                },
            );
            state.pending.insert(
                "custom-blocked".into(),
                PresentationJob {
                    class: PresentationClass::Custom,
                    queued: 2,
                    producer: Some(Arc::new(|| Ok(sample_presentation("rev-1")))),
                },
            );
        }
        assert!(matches!(handle.prepare_presentations(), Err(Error::Limit)));
        let snapshot = client.snapshot().unwrap();
        let batch = handle
            .read_presentations_in(&["custom-blocked".to_owned()], &snapshot)
            .unwrap()
            .unwrap();
        assert!(matches!(batch.items.as_slice(), [PresentationRead::Failed]));
        let _ = std::fs::remove_dir_all(&root);
        store.shutdown().unwrap();
    }
}
