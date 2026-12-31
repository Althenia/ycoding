use crate::analytics::operations::{self, Metric, Outcome};
use crate::budget::{Backend, Budget};
use crate::catalog::{definition, index_definition};
use crate::dispatch::{Dispatch, Notice};
use crate::metadata::{bootstrap, commit_error};
use crate::session::{Event, collection, tool_result};
use crate::usage_cells::coverage;
use crate::{Catalog, Error, IndexDefinition, KeyPart, Metadata, TableSpec, tuple_key};
use redb::{
    Database, Durability, ReadTransaction, ReadableDatabase, ReadableTable, ReadableTableMetadata,
    WriteTransaction,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::marker::PhantomData;
use std::ops::{Bound, ControlFlow, Deref};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, Weak, mpsc};
use std::task::{Context, Poll, Waker};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub cache_bytes: usize,
    pub queue_capacity: usize,
    pub max_snapshots: usize,
}

impl Options {
    pub const fn core() -> Self {
        Self {
            cache_bytes: 32 * 1024 * 1024,
            queue_capacity: 256,
            max_snapshots: 64,
        }
    }
    pub const fn read() -> Self {
        Self {
            cache_bytes: 16 * 1024 * 1024,
            ..Self::core()
        }
    }
    pub const fn meeting() -> Self {
        Self {
            cache_bytes: 64 * 1024 * 1024,
            ..Self::core()
        }
    }
    fn validate(&self) -> Result<(), Error> {
        if !(1..=128 * 1024 * 1024).contains(&self.cache_bytes) {
            return Err(Error::InvalidConfiguration(
                "cache must be 1 byte through 128 MiB",
            ));
        }
        if !(1..=256).contains(&self.queue_capacity) || !(1..=256).contains(&self.max_snapshots) {
            return Err(Error::InvalidConfiguration(
                "queue and snapshot bounds must be 1 through 256",
            ));
        }
        Ok(())
    }
}

const WRITER_SHUTDOWN: Duration = Duration::from_secs(30);
const GROUP_COMMIT_MAX: usize = 16;
const HIGH_BURST: usize = 8;
const PRIORITY_BURST: usize = 8;
const SESSION_RESERVE: usize = 8;
const CONTROL_SNAPSHOT_RESERVE: usize = 8;

type Request = Box<dyn FnOnce(&mut WriteBatch<'_>, Durability) + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WritePriority {
    Ordinary,
    Session,
    Decision,
}

thread_local! {
    static WRITE_PRIORITY: std::cell::Cell<WritePriority> = const { std::cell::Cell::new(WritePriority::Ordinary) };
}

impl WritePriority {
    pub fn current() -> Self {
        WRITE_PRIORITY.get()
    }

    pub fn enter<T>(self, run: impl FnOnce() -> T) -> T {
        struct Reset(WritePriority);
        impl Drop for Reset {
            fn drop(&mut self) {
                WRITE_PRIORITY.set(self.0);
            }
        }
        let _reset = Reset(WRITE_PRIORITY.replace(self));
        run()
    }

    fn reserve(self, capacity: usize) -> usize {
        match self {
            Self::Ordinary => 0,
            Self::Session => capacity.min(SESSION_RESERVE),
            Self::Decision => capacity,
        }
    }
}

pub async fn with_write_priority<F: Future>(priority: WritePriority, future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|cx| priority.enter(|| future.as_mut().poll(cx))).await
}

#[derive(Clone, Copy)]
enum Lane {
    Interactive,
    Background,
}

struct QueuedRequest {
    operation: &'static str,
    priority: WritePriority,
    queued_at: Instant,
    run: Request,
    snapshot: bool,
}

#[derive(Default)]
struct WriteQueues {
    admitted: [usize; 3],
    lanes: [VecDeque<QueuedRequest>; 3],
    low: VecDeque<QueuedRequest>,
    consecutive_priority: usize,
    consecutive_high: usize,
    observer_retry: Option<Instant>,
    closed: bool,
}

impl WriteQueues {
    fn has_high(&self) -> bool {
        self.lanes.iter().any(|lane| !lane.is_empty())
    }

    fn oldest_age(&self, now: Instant) -> Duration {
        self.lanes
            .iter()
            .chain(std::iter::once(&self.low))
            .filter_map(|lane| {
                lane.front()
                    .map(|req| now.saturating_duration_since(req.queued_at))
            })
            .max()
            .unwrap_or(Duration::ZERO)
    }

    fn pop(&mut self) -> Option<QueuedRequest> {
        if let Some(request) = self.lanes[WritePriority::Decision as usize].pop_front() {
            self.admitted[WritePriority::Decision as usize] -= 1;
            return Some(request);
        }
        if !self.low.is_empty() && (!self.has_high() || self.consecutive_high >= HIGH_BURST) {
            self.consecutive_high = 0;
            return self.low.pop_front();
        }
        let order = if self.consecutive_priority >= PRIORITY_BURST {
            [WritePriority::Ordinary, WritePriority::Session]
        } else {
            [WritePriority::Session, WritePriority::Ordinary]
        };
        let request = order
            .into_iter()
            .find_map(|priority| self.lanes[priority as usize].pop_front())?;
        self.admitted[request.priority as usize] -= 1;
        self.consecutive_priority = if request.priority == WritePriority::Ordinary {
            0
        } else {
            self.consecutive_priority + 1
        };
        self.consecutive_high = if self.low.is_empty() {
            0
        } else {
            self.consecutive_high + 1
        };
        Some(request)
    }
}

#[derive(Default)]
pub(super) struct WriteQueue {
    queues: Mutex<WriteQueues>,
    ready: Condvar,
}

impl WriteQueue {
    fn depths_and_oldest(&self) -> ([usize; 4], Duration) {
        let queues = self
            .queues
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let depths = [
            queues.lanes[WritePriority::Decision as usize].len(),
            queues.lanes[WritePriority::Session as usize].len(),
            queues.lanes[WritePriority::Ordinary as usize].len(),
            queues.low.len(),
        ];
        (depths, queues.oldest_age(Instant::now()))
    }

    fn push(&self, lane: Lane, capacity: usize, request: QueuedRequest) -> Result<(), Error> {
        let mut queues = self
            .queues
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if queues.closed {
            return Err(Error::Closed);
        }
        match lane {
            Lane::Interactive => {
                let priority = request.priority;
                let index = priority as usize;
                if priority != WritePriority::Decision {
                    let reserve = priority.reserve(capacity);
                    let shared_used = queues.admitted[WritePriority::Ordinary as usize]
                        + queues.admitted[WritePriority::Session as usize]
                            .saturating_sub(WritePriority::Session.reserve(capacity));
                    if queues.admitted[index] >= reserve && shared_used >= capacity {
                        return Err(Error::QueueFull);
                    }
                }
                queues.admitted[index] += 1;
                queues.lanes[index].push_back(request);
            }
            Lane::Background => {
                if queues.low.len() >= capacity {
                    return Err(Error::QueueFull);
                }
                queues.low.push_back(request);
            }
        }
        drop(queues);
        self.ready.notify_one();
        Ok(())
    }

    pub(super) fn retry_observers(&self) {
        let mut queues = self
            .queues
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !queues.closed && queues.observer_retry.is_none() {
            queues.observer_retry = Some(Instant::now() + Duration::from_millis(100));
            self.ready.notify_one();
        }
    }

    fn take_batch(&self, batch: &mut Vec<QueuedRequest>, observers: &Observers) -> bool {
        let mut queues = self
            .queues
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while !queues.closed {
            let delay = queues
                .observer_retry
                .map(|at| at.saturating_duration_since(Instant::now()));
            if delay == Some(Duration::ZERO) {
                queues.observer_retry = None;
                drop(queues);
                observers.events.recover();
                observers.commits.recover();
                queues = self
                    .queues
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                continue;
            }
            if queues.has_high() || !queues.low.is_empty() {
                break;
            }
            queues = match delay {
                Some(delay) => {
                    self.ready
                        .wait_timeout(queues, delay)
                        .unwrap_or_else(|error| error.into_inner())
                        .0
                }
                None => self
                    .ready
                    .wait(queues)
                    .unwrap_or_else(|error| error.into_inner()),
            };
        }
        while batch.len() < GROUP_COMMIT_MAX
            && let Some(request) = queues.pop()
        {
            let snapshot = request.snapshot;
            batch.push(request);
            if snapshot {
                break;
            }
        }
        !batch.is_empty()
    }

    fn close(&self) {
        self.queues
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .closed = true;
        self.ready.notify_all();
    }
}

enum WriterRetirement {
    Running,
    Late(Client),
    Finished,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteInProgress {
    pub operation: &'static str,
    pub age: Duration,
    pub waiting: usize,
}

fn operation_name<T>(_: &T) -> &'static str {
    let name = std::any::type_name::<T>();
    let name = name.find("ycoding").map_or(name, |start| &name[start..]);
    let end = name
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(name.len());
    name[..end].trim_end_matches(':')
}

struct WriterActivity {
    epoch: Instant,
    started: AtomicU64,
    current: Mutex<(&'static str, usize)>,
    exited: AtomicBool,
    retirement: Mutex<WriterRetirement>,
    finished: Condvar,
}

impl WriterActivity {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            started: AtomicU64::new(0),
            current: Mutex::new(("", 0)),
            exited: AtomicBool::new(false),
            retirement: Mutex::new(WriterRetirement::Running),
            finished: Condvar::new(),
        }
    }

    fn current(&self) -> std::sync::MutexGuard<'_, (&'static str, usize)> {
        self.current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn begin(&self, operation: &'static str, remaining: usize) {
        *self.current() = (operation, remaining);
        let elapsed = u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX - 1);
        self.started
            .store(elapsed.saturating_add(1), Ordering::Release);
    }

    fn end(&self) {
        self.started.store(0, Ordering::Release);
    }

    fn running_for(&self) -> Option<Duration> {
        let started = self.started.load(Ordering::Acquire);
        (started != 0).then(|| {
            self.epoch
                .elapsed()
                .saturating_sub(Duration::from_nanos(started - 1))
        })
    }
}

struct WriterExit(Arc<WriterActivity>, Arc<WriteState>);

impl Drop for WriterExit {
    fn drop(&mut self) {
        self.0.end();
        self.0.exited.store(true, Ordering::Release);
        self.1.shutdown.fire();
        let mut retirement = self.0.retirement.lock().unwrap_or_else(|e| e.into_inner());
        if let WriterRetirement::Late(client) = &*retirement {
            let result = client.close_database();
            tracing::warn!(success = result.is_ok(), "late store writer retired");
        }
        *retirement = WriterRetirement::Finished;
        self.0.finished.notify_all();
    }
}
const TRANSACTION_WORK: usize = 65_536;
const COMPACTION_CACHE_BYTES: usize = 512 * 1024 * 1024;
pub const DIAGNOSTIC_MESSAGE_OWNER_KEY: &str = "session_diagnostic_message_owner";
const PROJECTION_KEY_TABLES: &[&str] = &[
    crate::project::ProjectTable::NAME,
    crate::project::DirectoryTable::NAME,
    crate::analytics::facts::CursorTable::NAME,
    crate::analytics::facts::BackfillTable::NAME,
    crate::workspace_view::ViewTable::NAME,
    crate::session::SessionTable::NAME,
    crate::session::TaskTable::NAME,
    crate::session::NotificationTable::NAME,
    crate::session::PendingTable::NAME,
    crate::session::TodoTable::NAME,
    crate::session::MessageTable::NAME,
    crate::session::DiagnosticMessageTable::NAME,
    crate::session::RevisionTable::NAME,
    crate::session::ManifestTable::NAME,
    crate::session::prepared::BarrierTable::NAME,
    crate::session::prepared::WinnerTable::NAME,
    crate::session::prepared::AccountTable::NAME,
    crate::model_incident::BucketTable::NAME,
    crate::model_incident::IncidentTable::NAME,
    crate::model_incident::PointTable::NAME,
    crate::model_incident::RollupTable::NAME,
    crate::session::TranscriptRowTable::NAME,
    crate::session::TranscriptCheckpointTable::NAME,
    crate::session::TranscriptEpochTable::NAME,
    crate::session::ContextStateTable::NAME,
    crate::session::InstructionStateTable::NAME,
    crate::session::SequenceTable::NAME,
    crate::session::EventTable::NAME,
    crate::session::JobTable::NAME,
    crate::resources::KvTable::NAME,
    crate::resources::ShellTable::NAME,
    crate::resources::ExternalInvocationTable::NAME,
    crate::resources::RequestTable::NAME,
    crate::resources::DiagnosticRequestTable::NAME,
    crate::resources::UsageTable::NAME,
];

pub struct Store {
    client: Client,
    writer: Option<JoinHandle<()>>,
    _owner: PhantomData<Rc<()>>,
}

#[derive(Clone)]
pub struct Client(Arc<Shared>, Option<Arc<ReadBudget>>);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageMetrics {
    pub physical_bytes: u64,
    pub logical_live_bytes: u64,
    pub index_bytes: u64,
    pub table_bytes: BTreeMap<&'static str, u64>,
    pub active_snapshots: usize,
    pub max_snapshots: usize,
    pub committed_writes: u64,
    pub estimated_reclaimable_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadUsage {
    pub work: usize,
    pub rows: usize,
    pub tables: BTreeMap<&'static str, usize>,
}

struct ReadBudget {
    limit: usize,
    parent: Option<Arc<ReadBudget>>,
    usage: Mutex<ReadUsage>,
}

impl ReadBudget {
    fn reserve(&self) -> Result<(), Error> {
        let mut usage = self.usage.lock().unwrap_or_else(|error| error.into_inner());
        let work = usage
            .work
            .checked_add(1)
            .filter(|work| *work <= self.limit)
            .ok_or(Error::Rejected(
                "read statement exceeds stored-row work limit",
            ))?;
        if let Some(parent) = &self.parent {
            parent.reserve()?;
        }
        usage.work = work;
        Ok(())
    }

    fn observe(&self, table: &'static str) {
        let mut usage = self.usage.lock().unwrap_or_else(|error| error.into_inner());
        usage.rows += 1;
        *usage.tables.entry(table).or_default() += 1;
        drop(usage);
        if let Some(parent) = &self.parent {
            parent.observe(table);
        }
    }
}

pub struct ReadStatement {
    client: Client,
}

impl ReadStatement {
    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn usage(&self) -> ReadUsage {
        self.client
            .1
            .as_ref()
            .expect("read statement budget")
            .usage
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn reset(&mut self) {
        let budget = self.client.1.as_ref().expect("read statement budget");
        self.client.1 = Some(Arc::new(ReadBudget {
            limit: budget.limit,
            parent: budget.parent.clone(),
            usage: Mutex::default(),
        }));
    }
}

#[derive(Clone)]
pub struct WeakClient(Weak<Shared>, Option<Arc<ReadBudget>>);

impl WeakClient {
    pub fn upgrade(&self) -> Option<Client> {
        self.0
            .upgrade()
            .map(|shared| Client(shared, self.1.clone()))
    }

    pub fn refers_to(&self, client: &Client) -> bool {
        std::ptr::eq(Weak::as_ptr(&self.0), Arc::as_ptr(&client.0))
    }

    pub fn ensure_open(&self) -> Result<(), Error> {
        self.0.upgrade().ok_or(Error::Closed)?.ensure_open()
    }
}

type ProjectionObserver =
    Arc<dyn Fn(&[&'static str], &[(&'static str, Vec<u8>)], &[Event], u64) -> bool + Send + Sync>;

struct ObserverList<O> {
    next_id: AtomicU64,
    entries: RwLock<Arc<Vec<(u64, O)>>>,
}

impl<O> Default for ObserverList<O> {
    fn default() -> Self {
        Self {
            next_id: AtomicU64::new(0),
            entries: RwLock::default(),
        }
    }
}

impl<O: Clone> ObserverList<O> {
    fn register(&self, observer: O) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let mut registered = self
            .entries
            .write()
            .unwrap_or_else(|error| error.into_inner());
        Arc::make_mut(&mut registered).push((id, observer));
        id
    }

    fn remove(&self, id: u64) {
        let removed = {
            let mut registered = self
                .entries
                .write()
                .unwrap_or_else(|error| error.into_inner());
            registered
                .iter()
                .position(|(entry_id, _)| *entry_id == id)
                .map(|pos| Arc::make_mut(&mut registered).remove(pos))
        };
        drop(removed);
    }

    fn clear(&self) {
        let cleared = {
            let mut registered = self
                .entries
                .write()
                .unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *registered)
        };
        drop(cleared);
    }

    fn len(&self) -> usize {
        self.entries
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }

    fn publish(&self, call: impl Fn(&O) -> bool) {
        let registered = Arc::clone(
            &self
                .entries
                .read()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let mut expired = Vec::new();
        for (id, observer) in registered.iter() {
            if !catch_unwind(AssertUnwindSafe(|| call(observer))).unwrap_or(false) {
                expired.push(*id);
            }
        }
        drop(registered);
        if !expired.is_empty() {
            let mut removed = Vec::with_capacity(expired.len());
            {
                let mut current = self
                    .entries
                    .write()
                    .unwrap_or_else(|error| error.into_inner());
                if current.iter().any(|(id, _)| expired.contains(id)) {
                    let entries = Arc::make_mut(&mut current);
                    let mut index = 0;
                    while index < entries.len() {
                        if expired.contains(&entries[index].0) {
                            removed.push(entries.remove(index));
                        } else {
                            index += 1;
                        }
                    }
                }
            }
            drop(removed);
        }
    }
}

#[must_use = "dropping a projection observation unregisters the observer; call detach() to keep it until the callback returns false or the store shuts down"]
pub struct ProjectionObservation {
    state: Option<Weak<WriteState>>,
    id: u64,
}

impl ProjectionObservation {
    pub fn detach(mut self) {
        self.state = None;
    }
}

impl Drop for ProjectionObservation {
    fn drop(&mut self) {
        if let Some(state) = self.state.take().and_then(|weak| weak.upgrade()) {
            state.observers.projections.remove(self.id);
        }
    }
}

#[must_use = "dropping a shutdown observation unregisters the observer; call detach() to keep it until store shutdown"]
pub struct ShutdownObservation {
    state: Option<Weak<WriteState>>,
    id: u64,
}

impl ShutdownObservation {
    pub fn detach(mut self) {
        self.state = None;
    }
}

impl Drop for ShutdownObservation {
    fn drop(&mut self) {
        if let Some(state) = self.state.take().and_then(|weak| weak.upgrade()) {
            state.shutdown.remove(self.id);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObserverCounts {
    pub events: usize,
    pub commits: usize,
    pub projections: usize,
    pub shutdown: usize,
}

struct Observers {
    events: Dispatch,
    commits: Dispatch,
    projections: ObserverList<ProjectionObserver>,
}

type ShutdownObserver = Box<dyn FnOnce() + Send>;

struct ShutdownObservers {
    next_id: AtomicU64,
    entries: Mutex<Option<Vec<(u64, ShutdownObserver)>>>,
}

impl Default for ShutdownObservers {
    fn default() -> Self {
        Self {
            next_id: AtomicU64::new(0),
            entries: Mutex::new(Some(Vec::new())),
        }
    }
}

impl ShutdownObservers {
    fn remove(&self, id: u64) {
        let removed = {
            let mut registered = self
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            registered.as_mut().and_then(|observers| {
                observers
                    .iter()
                    .position(|(entry_id, _)| *entry_id == id)
                    .map(|pos| observers.remove(pos))
            })
        };
        drop(removed);
    }

    fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map_or(0, Vec::len)
    }

    fn fire(&self) {
        let registered = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        for (_, observer) in registered.into_iter().flatten() {
            let _ = catch_unwind(AssertUnwindSafe(observer));
        }
    }
}

pub struct SpaceWait(Client);

impl Drop for SpaceWait {
    fn drop(&mut self) {
        self.0.0.write.space_waiters.fetch_sub(1, Ordering::AcqRel);
    }
}

pub const DISK_RESERVE_BYTES: u64 = 256 * 1024 * 1024;
pub const DISK_FLOOR_BYTES: u64 = 32 * 1024 * 1024;

const DISK_PROBE_MIB: usize = 8;

type FreeSpace = Box<dyn Fn() -> Option<u64> + Send + Sync>;
type UsableSpace = Box<dyn Fn() -> bool + Send + Sync>;

fn writable_room(directory: &Path) -> bool {
    let path = directory.join(".space-probe");
    let written = std::fs::File::create(&path).and_then(|mut file| {
        let block = vec![0x55; 1 << 20];
        (0..DISK_PROBE_MIB).try_for_each(|_| std::io::Write::write_all(&mut file, &block))
    });
    let _ = std::fs::remove_file(&path);
    !matches!(written, Err(error) if matches!(
        error.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    Growth,
    Reserve,
    Deletion,
}

struct WriteState {
    free_space: std::sync::OnceLock<FreeSpace>,
    usable_space: std::sync::OnceLock<UsableSpace>,
    directory: Option<std::path::PathBuf>,
    space_waits_stopped: AtomicBool,
    space_waiters: AtomicUsize,
    storage_budget: Option<Budget>,
    observers: Observers,
    shutdown: ShutdownObservers,
    fenced: AtomicBool,
    stamp: Arc<Stamp>,
    flushing: RwLock<Option<PublishedRead>>,
    committed_writes: AtomicU64,
    catalog: Catalog,
}

struct Shared {
    usage_validation: Arc<crate::usage_cells::Validation>,
    path: Option<std::path::PathBuf>,
    backup: Mutex<crate::backup::State>,
    analytics: Mutex<crate::analytics::Link>,
    database: RwLock<Option<Arc<Database>>>,
    queue: Arc<WriteQueue>,
    writer: ThreadId,
    activity: Arc<WriterActivity>,
    closed: AtomicBool,
    write: Arc<WriteState>,
    snapshots: Arc<AtomicUsize>,
    projection_reads: Arc<ProjectionReads>,
    options: Options,
    metadata: Metadata,
}

impl Shared {
    fn ensure_open(&self) -> Result<(), Error> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        if self.write.fenced.load(Ordering::Acquire) {
            return Err(Error::WriterFenced);
        }
        Ok(())
    }
}

impl Store {
    pub fn initialize(
        path: impl AsRef<Path>,
        options: Options,
        catalog: Catalog,
        metadata: Metadata,
    ) -> Result<Self, Error> {
        options.validate()?;
        catalog.validate()?;
        metadata.validate()?;
        let path = path.as_ref();
        let storage_budget = Budget::for_store(path)?;
        let file = storage_budget.create_store_file(path)?;
        Self::start(
            Database::builder()
                .set_cache_size(options.cache_bytes)
                .create_with_backend(Backend::new(storage_budget, path, file)?)?,
            options,
            catalog,
            Some(metadata),
            Some(std::fs::canonicalize(path)?),
        )
    }

    pub fn open(path: impl AsRef<Path>, options: Options, catalog: Catalog) -> Result<Self, Error> {
        options.validate()?;
        catalog.validate()?;
        let path = path.as_ref();
        let storage_budget = Budget::for_store(path)?;
        Self::start(
            storage_budget.open(
                path,
                Database::builder().set_cache_size(options.cache_bytes),
            )?,
            options,
            catalog,
            None,
            Some(std::fs::canonicalize(path)?),
        )
    }

    pub fn compact(path: impl AsRef<Path>) -> Result<bool, Error> {
        let path = path.as_ref();
        let storage_budget = Budget::for_store(path)?;
        let mut builder = Database::builder();
        builder
            .set_cache_size(COMPACTION_CACHE_BYTES)
            .set_repair_callback(redb::RepairSession::abort);
        let mut database = storage_budget.open(path, &builder)?;
        let compacted = database.compact(redb::CompactionMode::Maximum)?;
        database.close()?;
        Ok(compacted)
    }

    pub fn disposable(
        options: Options,
        catalog: Catalog,
        metadata: Metadata,
    ) -> Result<Self, Error> {
        options.validate()?;
        catalog.validate()?;
        metadata.validate()?;
        Self::start(
            Database::builder()
                .set_cache_size(options.cache_bytes)
                .create_with_backend(redb::backends::InMemoryBackend::new())?,
            options,
            catalog,
            Some(metadata),
            None,
        )
    }

    fn start(
        database: Database,
        options: Options,
        catalog: Catalog,
        initial: Option<Metadata>,
        path: Option<std::path::PathBuf>,
    ) -> Result<Self, Error> {
        let storage_budget = path.as_deref().map(Budget::for_store).transpose()?;
        let database = Arc::new(database);
        let queue = Arc::new(WriteQueue::default());
        let write = Arc::new(WriteState {
            free_space: std::sync::OnceLock::new(),
            usable_space: std::sync::OnceLock::new(),
            directory: path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf),
            space_waits_stopped: AtomicBool::new(false),
            space_waiters: AtomicUsize::new(0),
            storage_budget,
            observers: Observers {
                events: Dispatch::new(&queue),
                commits: Dispatch::new(&queue),
                projections: ObserverList::default(),
            },
            shutdown: ShutdownObservers::default(),
            fenced: AtomicBool::new(false),
            flushing: RwLock::default(),
            stamp: Arc::new(Stamp {
                epoch: AtomicU64::new(0),
                projection_position: AtomicU64::new(0),
                analytics_privacy: AtomicU64::new(0),
                usage_structure: AtomicU64::new(0),
                analytics_revocation: AtomicU64::new(0),
                tables: TableVersions::new(catalog),
            }),
            committed_writes: AtomicU64::new(0),
            catalog,
        });
        let (ready, startup) = mpsc::sync_channel(1);
        let usage_validation = Arc::new(crate::usage_cells::Validation::new(
            initial.is_some()
                || catalog.version
                    != crate::native::catalog(crate::native::DatabaseKind::Core).version,
        ));
        let owned_database = Arc::clone(&database);
        let owned_write = Arc::clone(&write);
        let owned_queue = Arc::clone(&queue);
        let activity = Arc::new(WriterActivity::new());
        let owned_activity = Arc::clone(&activity);
        let writer = thread::Builder::new()
            .name("ycoding-store-writer".to_owned())
            .spawn(move || {
                let _exit = WriterExit(Arc::clone(&owned_activity), Arc::clone(&owned_write));
                let database = owned_database;
                let metadata = match bootstrap(&database, catalog, initial) {
                    Ok(metadata) => {
                        if ready.send(Ok(metadata.clone())).is_err() {
                            return;
                        }
                        metadata
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let mut requests = Vec::with_capacity(GROUP_COMMIT_MAX);
                let mut batch = WriteBatch {
                    database: &database,
                    state: &owned_write,
                    metadata: &metadata,
                    pending: Vec::with_capacity(GROUP_COMMIT_MAX),
                    needs_flush: false,
                };
                while owned_queue.take_batch(&mut requests, &owned_write.observers) {
                    let last = requests.len() - 1;
                    for (index, request) in requests.drain(..).enumerate() {
                        owned_activity.begin(request.operation, last - index);
                        let durability = if index == last {
                            Durability::Immediate
                        } else {
                            Durability::None
                        };
                        if catch_unwind(AssertUnwindSafe(|| (request.run)(&mut batch, durability)))
                            .is_err()
                        {
                            owned_write.fence();
                        }
                    }
                    owned_activity.begin("batch commit", 0);
                    batch.finish();
                    owned_activity.end();
                }
            })?;
        let metadata = match startup.recv() {
            Ok(Ok(metadata)) => metadata,
            result => {
                queue.close();
                let joined = writer.join();
                if joined.is_err() {
                    return Err(Error::WriterPanicked);
                }
                return Err(match result {
                    Ok(Err(error)) => error,
                    _ => Error::WriterPanicked,
                });
            }
        };
        Ok(Self {
            client: Client(
                Arc::new(Shared {
                    usage_validation,
                    path: path.clone(),
                    backup: Mutex::new(crate::backup::State::new(path)),
                    analytics: Mutex::default(),
                    database: RwLock::new(Some(database)),
                    queue,
                    writer: writer.thread().id(),
                    activity,
                    closed: AtomicBool::new(false),
                    write,
                    snapshots: Arc::new(AtomicUsize::new(0)),
                    projection_reads: Arc::default(),
                    options,
                    metadata,
                }),
                None,
            ),
            writer: Some(writer),
            _owner: PhantomData,
        })
    }

    pub fn client(&self) -> Client {
        self.client.clone()
    }

    pub fn shutdown(mut self) -> Result<(), Error> {
        self.join(WRITER_SHUTDOWN)
    }

    pub fn shutdown_within(mut self, patience: Duration) -> Result<(), Error> {
        self.join(patience)
    }

    pub(crate) fn close_with<R>(
        mut self,
        operation: impl FnOnce(&mut Write<'_>) -> Result<R, Error>,
    ) -> Result<(Database, R), Error> {
        self.stop_writer(WRITER_SHUTDOWN)?;
        let outcome = self.finish_exclusive(operation);
        self.client.close_database()?;
        outcome
    }

    fn finish_exclusive<R>(
        &self,
        operation: impl FnOnce(&mut Write<'_>) -> Result<R, Error>,
    ) -> Result<(Database, R), Error> {
        let database = self
            .client
            .0
            .database
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .ok_or(Error::Closed)?;
        let database = Arc::try_unwrap(database).map_err(|_| Error::Domain {
            kind: "database_busy",
            message: "exclusive database operation requires released snapshots",
        })?;
        let state = &self.client.0.write;
        state.admit(Space::Reserve)?;
        let mut outcome = state.transact(
            &database,
            &self.client.0.metadata,
            Durability::Immediate,
            operation,
        );
        if let Ok((_, Some(changes))) = &mut outcome
            && !state.bump(changes)
        {
            outcome = Err(Error::WriterFenced);
        }
        state.stabilize();
        let (result, changes) = outcome?;
        if let Some(changes) = changes {
            state.publish(changes);
        }
        Ok((database, result))
    }

    fn stop_writer(&mut self, patience: Duration) -> Result<(), Error> {
        self.client.0.closed.store(true, Ordering::Release);
        self.client.0.queue.close();
        self.client.0.write.shutdown.fire();
        let Some(writer) = self.writer.take() else {
            return Ok(());
        };
        let deadline = Instant::now() + patience;
        let activity = &self.client.0.activity;
        let state = activity
            .retirement
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (mut state, _) = activity
            .finished
            .wait_timeout_while(
                state,
                deadline.saturating_duration_since(Instant::now()),
                |s| matches!(s, WriterRetirement::Running),
            )
            .unwrap_or_else(|e| e.into_inner());
        if matches!(*state, WriterRetirement::Running) {
            *state = WriterRetirement::Late(self.client.clone());
            tracing::error!("store writer retirement pending; admission remains closed");
            return Err(Error::Domain {
                kind: "writer_shutdown_timeout",
                message: "store writer is still retiring",
            });
        }
        drop(state);
        writer.join().map_err(|_| {
            let _ = self.client.close_database();
            Error::WriterPanicked
        })?;
        let reads = &self.client.0.projection_reads;
        let active = reads.active.lock().unwrap_or_else(|e| e.into_inner());
        let (active, _) = reads
            .drained
            .wait_timeout_while(
                active,
                deadline.saturating_duration_since(Instant::now()),
                |count| *count != 0,
            )
            .unwrap_or_else(|e| e.into_inner());
        if *active != 0 {
            drop(active);
            self.client.close_database()?;
            return Err(Error::Domain {
                kind: "projection_shutdown_timeout",
                message: "background projection snapshots are still retiring",
            });
        }
        Ok(())
    }

    fn join(&mut self, patience: Duration) -> Result<(), Error> {
        if self.writer.is_none() {
            return Ok(());
        }
        self.stop_writer(patience)?;
        self.client.close_database()
    }
}

impl Client {
    fn close_database(&self) -> Result<(), Error> {
        self.0.write.observers.commits.stop();
        self.0.write.observers.events.stop();
        self.0.write.observers.projections.clear();
        let database = self
            .0
            .database
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(database) = database {
            match Arc::try_unwrap(database) {
                Ok(database) => {
                    if let Err(error) = database.close() {
                        tracing::warn!(%error, "redb database close failed during Store shutdown");
                        if !self.is_fenced() {
                            return Err(error.into());
                        }
                    }
                }
                Err(shared) => {
                    tracing::warn!(
                        active_snapshots = self.active_snapshots(),
                        database_refs = Arc::strong_count(&shared),
                        "redb database could not be closed exclusively during Store shutdown"
                    );
                }
            }
        }
        Ok(())
    }
}

impl Deref for Store {
    type Target = Client;
    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

impl Client {
    pub(crate) fn usage_validation(&self) -> &crate::usage_cells::Validation {
        &self.0.usage_validation
    }
    pub fn read_statement(&self, limit: usize) -> ReadStatement {
        ReadStatement {
            client: Self(
                self.0.clone(),
                Some(Arc::new(ReadBudget {
                    limit,
                    parent: self.1.clone(),
                    usage: Mutex::default(),
                })),
            ),
        }
    }
    pub fn downgrade(&self) -> WeakClient {
        WeakClient(Arc::downgrade(&self.0), self.1.clone())
    }

    pub fn prepare_pruning(
        &self,
        now: i64,
        free_bytes: impl FnOnce(&Path) -> Result<u64, Error>,
    ) -> Result<crate::backup::Status, Error> {
        let mut state = self
            .0
            .backup
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.prepare(
            now,
            free_bytes,
            self.0.write.catalog,
            &self.0.metadata,
            || {
                let snapshot = self.snapshot()?;
                if !snapshot.usage_validated {
                    crate::upgrade::decimal::validate_current_decimal(&snapshot.read)?;
                }
                if self.0.write.catalog.version
                    == crate::native::catalog(crate::native::DatabaseKind::Core).version
                    && crate::usage_cells::recovering(&snapshot)?
                {
                    return Err(Error::Rejected("prepared Usage rebuild is in progress"));
                }
                Ok(snapshot)
            },
        )
    }

    pub fn active_snapshots(&self) -> usize {
        self.0.snapshots.load(Ordering::Acquire)
    }

    pub fn physical_storage_bytes(&self) -> Option<u64> {
        self.0
            .path
            .as_ref()?
            .metadata()
            .ok()
            .map(|metadata| metadata.len())
    }

    pub fn storage_metrics(&self) -> Result<StorageMetrics, Error> {
        self.0.ensure_open()?;
        let active_snapshots = self.active_snapshots();
        let max_snapshots = self.0.options.max_snapshots;
        let committed_writes = self.0.write.committed_writes.load(Ordering::Relaxed);
        let database = {
            let guard = self
                .0
                .database
                .read()
                .unwrap_or_else(|error| error.into_inner());
            guard.as_ref().cloned().ok_or(Error::Closed)?
        };
        let read = database.begin_read()?;
        let mut logical_live_bytes = 0_u64;
        let mut index_bytes = 0_u64;
        let mut total_live_and_meta = 0_u64;
        let mut fragmented_bytes = 0_u64;
        let mut table_bytes = BTreeMap::new();
        for table in self.0.write.catalog.tables() {
            match read.open_table(definition(table.name)) {
                Ok(opened) => {
                    let stats = opened.stats()?;
                    let stored = stats.stored_bytes();
                    logical_live_bytes = logical_live_bytes.saturating_add(stored);
                    table_bytes.insert(table.name, stored);
                    total_live_and_meta = total_live_and_meta
                        .saturating_add(stored)
                        .saturating_add(stats.metadata_bytes());
                    fragmented_bytes = fragmented_bytes.saturating_add(stats.fragmented_bytes());
                }
                Err(redb::TableError::TableDoesNotExist(_)) => {}
                Err(error) => return Err(error.into()),
            }
            for index in table.indexes {
                match read.open_table(definition(index.name)) {
                    Ok(opened) => {
                        let stats = opened.stats()?;
                        let stored = stats.stored_bytes();
                        index_bytes = index_bytes.saturating_add(stored);
                        total_live_and_meta = total_live_and_meta
                            .saturating_add(stored)
                            .saturating_add(stats.metadata_bytes());
                        fragmented_bytes =
                            fragmented_bytes.saturating_add(stats.fragmented_bytes());
                    }
                    Err(redb::TableError::TableDoesNotExist(_)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        match read.open_table(definition("storage_metadata")) {
            Ok(opened) => {
                let stats = opened.stats()?;
                total_live_and_meta = total_live_and_meta
                    .saturating_add(stats.stored_bytes())
                    .saturating_add(stats.metadata_bytes());
                fragmented_bytes = fragmented_bytes.saturating_add(stats.fragmented_bytes());
            }
            Err(redb::TableError::TableDoesNotExist(_)) => {}
            Err(error) => return Err(error.into()),
        }
        drop(read);
        let physical_bytes = match &self.0.path {
            Some(path) => std::fs::metadata(path)?.len(),
            None => total_live_and_meta.saturating_add(fragmented_bytes),
        };
        let estimated_reclaimable_bytes = physical_bytes
            .saturating_sub(total_live_and_meta)
            .max(fragmented_bytes)
            .min(physical_bytes);
        Ok(StorageMetrics {
            physical_bytes,
            logical_live_bytes,
            index_bytes,
            table_bytes,
            active_snapshots,
            max_snapshots,
            committed_writes,
            estimated_reclaimable_bytes,
        })
    }
    pub(crate) fn attach_analytics(&self, link: crate::analytics::Link) {
        *self
            .0
            .analytics
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = link;
    }

    pub fn analytics(&self) -> Result<crate::analytics::Handle, crate::analytics::Error> {
        self.0
            .analytics
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .handle()
    }
    pub fn submit_with_snapshot<R, F>(&self, operation: F) -> Result<Receipt<(R, Snapshot)>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
    {
        self.0.ensure_open()?;
        self.0
            .snapshots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < self.0.options.max_snapshots).then_some(count + 1)
            })
            .map_err(|_| Error::SnapshotLimit)?;
        let permit = SnapshotPermit(Arc::clone(&self.0.snapshots));
        let budget = self.1.clone();
        let validation = Arc::clone(&self.0.usage_validation);
        self.submit_operation(
            Lane::Interactive,
            None,
            Space::Growth,
            true,
            true,
            operation,
            move |value, database, state| {
                let usage_validated = validation.complete();
                let (read, view) = stamped(database, &state.stamp)?;
                Ok((
                    value,
                    Snapshot {
                        deleting: None,
                        read: Arc::new(read),
                        usage_validated,
                        usage_coverage: OnceLock::new(),
                        _permit: permit,
                        _database: Arc::clone(database),
                        projection: None,
                        catalog: state.catalog,
                        view,
                        reads: Mutex::default(),
                        budget,
                    },
                ))
            },
            |_| {},
        )
    }
    pub fn metadata(&self) -> &Metadata {
        &self.0.metadata
    }
    pub fn catalog(&self) -> Catalog {
        self.0.write.catalog
    }
    pub fn projection_position(&self) -> u64 {
        self.0
            .write
            .stamp
            .projection_position
            .load(Ordering::SeqCst)
    }
    pub fn is_fenced(&self) -> bool {
        self.0.write.fenced.load(Ordering::Acquire)
    }

    pub fn write_in_progress(&self) -> Option<WriteInProgress> {
        let age = self.0.activity.running_for()?;
        let (operation, remaining) = *self.0.activity.current();
        let (queued, _) = self.0.queue.depths_and_oldest();
        Some(WriteInProgress {
            operation,
            age,
            waiting: remaining + queued.iter().sum::<usize>(),
        })
    }

    pub fn writer_stalled(&self, bound: Duration) -> bool {
        if self.0.closed.load(Ordering::Acquire) {
            return false;
        }
        self.0.activity.exited.load(Ordering::Acquire)
            || self
                .0
                .activity
                .running_for()
                .is_some_and(|running| running >= bound)
    }

    pub(crate) fn analytics_revocation(&self) -> u64 {
        self.0
            .write
            .stamp
            .analytics_revocation
            .load(Ordering::SeqCst)
    }

    pub fn analytics_privacy_current(&self, fence: &AnalyticsPrivacyFence) -> bool {
        if self.0.closed.load(Ordering::Acquire)
            || self.is_fenced()
            || !Arc::ptr_eq(&self.0.write.stamp, &fence.stamp)
        {
            return false;
        }
        let stamp = &self.0.write.stamp;
        let before = stamp.epoch.load(Ordering::SeqCst);
        before.is_multiple_of(2)
            && stamp.analytics_privacy.load(Ordering::SeqCst) == fence.generation
            && before == stamp.epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn commit_epoch(&self) -> u64 {
        self.0.write.stamp.epoch.load(Ordering::SeqCst)
    }

    pub fn versions_current(&self, versions: &Versions) -> bool {
        if self.0.closed.load(Ordering::Acquire)
            || self.is_fenced()
            || !Arc::ptr_eq(&self.0.write.stamp, &versions.view.stamp)
        {
            return false;
        }
        let stamp = &self.0.write.stamp;
        let before = stamp.epoch.load(Ordering::SeqCst);
        let current = before.is_multiple_of(2)
            && versions.tables.iter().all(|name| {
                stamp.tables.index(name).is_some_and(|index| {
                    stamp.tables.versions[index].load(Ordering::SeqCst)
                        == versions.view.versions[index]
                })
            });
        current && before == stamp.epoch.load(Ordering::SeqCst)
    }

    pub fn require_free_space(&self, reading: impl Fn() -> Option<u64> + Send + Sync + 'static) {
        let _ = self.0.write.free_space.set(Box::new(reading));
    }

    pub fn require_usable_space(&self, usable: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.0.write.usable_space.set(Box::new(usable));
    }

    pub fn stop_waiting_for_space(&self) {
        self.0
            .write
            .space_waits_stopped
            .store(true, Ordering::Release);
    }

    pub fn space_waits_stopped(&self) -> bool {
        self.0.write.space_waits_stopped.load(Ordering::Acquire)
    }

    pub fn space_wait(&self) -> SpaceWait {
        self.0.write.space_waiters.fetch_add(1, Ordering::AcqRel);
        SpaceWait(self.clone())
    }

    pub fn waiting_for_space(&self) -> bool {
        self.0.write.space_waiters.load(Ordering::Acquire) > 0
    }

    pub fn low_on_space(&self) -> bool {
        self.0
            .write
            .free_space
            .get()
            .and_then(|reading| reading())
            .is_some_and(|free| free < DISK_RESERVE_BYTES)
    }

    pub fn submit<R, F>(&self, operation: F) -> Result<Receipt<R>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
    {
        self.submit_operation(
            Lane::Interactive,
            None,
            Space::Growth,
            false,
            true,
            operation,
            |value, _, _| Ok(value),
            |_| {},
        )
    }

    pub fn submit_closing<R, F>(&self, operation: F) -> Result<Receipt<R>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
    {
        self.submit_operation(
            Lane::Interactive,
            None,
            Space::Reserve,
            false,
            true,
            operation,
            |value, _, _| Ok(value),
            |_| {},
        )
    }

    pub fn submit_closing_owned<R, F>(&self, operation: F) -> Result<Receipt<R>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
    {
        self.submit_operation(
            Lane::Interactive,
            None,
            Space::Reserve,
            false,
            false,
            operation,
            |value, _, _| Ok(value),
            |_| {},
        )
    }

    pub fn submit_reclaim<R, F>(&self, operation: F) -> Result<Receipt<R>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
    {
        self.submit_operation(
            Lane::Background,
            None,
            Space::Reserve,
            false,
            true,
            operation,
            |value, _, _| Ok(value),
            |_| {},
        )
    }

    pub fn submit_deletion<R, F>(&self, operation: F) -> Result<Receipt<R>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
    {
        self.submit_operation(
            Lane::Interactive,
            Some(WritePriority::Decision),
            Space::Deletion,
            false,
            true,
            operation,
            |value, _, _| Ok(value),
            |_| {},
        )
    }

    pub fn submit_background<R, F>(&self, operation: F) -> Result<Receipt<R>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
    {
        self.submit_operation(
            Lane::Background,
            None,
            Space::Growth,
            false,
            true,
            operation,
            |value, _, _| Ok(value),
            |_| {},
        )
    }

    pub fn submit_owned<R, F, O>(&self, operation: F, observe: O) -> Result<Receipt<R>, Error>
    where
        R: Send + 'static,
        F: FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
        O: FnOnce(&Result<R, Error>) + Send + 'static,
    {
        self.submit_operation(
            Lane::Interactive,
            None,
            Space::Growth,
            false,
            false,
            operation,
            |value, _, _| Ok(value),
            observe,
        )
    }

    pub fn observe_events(
        &self,
        observer: impl Fn(&[Event]) -> bool + Send + Sync + 'static,
    ) -> crate::Observation {
        match self.observe_event_batches(observer, || {
            tracing::error!("event observer exceeded its delivery budget; replay required");
        }) {
            Ok(lease) => lease,
            Err(error) => {
                tracing::error!(%error, "store event observer registration refused");
                crate::Observation::empty()
            }
        }
    }

    pub fn observe_event_batches(
        &self,
        observer: impl Fn(&[Event]) -> bool + Send + 'static,
        gap: impl Fn() + Send + 'static,
    ) -> Result<crate::Observation, Error> {
        self.0
            .write
            .observers
            .events
            .register(self.0.writer, move |notice| match notice {
                Notice::Events(events, _) => observer(events),
                Notice::Gap => {
                    gap();
                    true
                }
                Notice::Commit(_) => unreachable!(),
            })
    }

    pub fn observe_commits(
        &self,
        observer: impl Fn(&[&'static str]) -> bool + Send + Sync + 'static,
    ) -> crate::Observation {
        match self.observe_commit_batches(observer) {
            Ok(lease) => lease,
            Err(error) => {
                tracing::error!(%error, "store commit observer registration refused");
                crate::Observation::empty()
            }
        }
    }

    pub fn observe_commit_batches(
        &self,
        observer: impl Fn(&[&'static str]) -> bool + Send + 'static,
    ) -> Result<crate::Observation, Error> {
        self.0
            .write
            .observers
            .commits
            .register(self.0.writer, move |notice| {
                let Notice::Commit(tables) = notice else {
                    unreachable!()
                };
                observer(tables)
            })
    }

    #[cfg(test)]
    pub(super) fn event_dispatch(&self) -> &Dispatch {
        &self.0.write.observers.events
    }

    pub fn drain_observers(&self, timeout: Duration) -> bool {
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            return false;
        };
        self.0.write.observers.commits.drain(deadline)
            && self.0.write.observers.events.drain(deadline)
    }

    pub fn observe_projections(
        &self,
        observer: impl Fn(&[&'static str], &[(&'static str, Vec<u8>)], &[Event], u64) -> bool
        + Send
        + Sync
        + 'static,
    ) -> ProjectionObservation {
        let id = self
            .0
            .write
            .observers
            .projections
            .register(Arc::new(observer));
        ProjectionObservation {
            state: Some(Arc::downgrade(&self.0.write)),
            id,
        }
    }

    pub fn observe_shutdown(
        &self,
        observer: impl FnOnce() + Send + 'static,
    ) -> ShutdownObservation {
        {
            let mut registered = self
                .0
                .write
                .shutdown
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(observers) = registered.as_mut()
                && self.0.ensure_open().is_ok()
            {
                let id = self
                    .0
                    .write
                    .shutdown
                    .next_id
                    .fetch_add(1, Ordering::Relaxed)
                    .wrapping_add(1);
                observers.push((id, Box::new(observer)));
                return ShutdownObservation {
                    state: Some(Arc::downgrade(&self.0.write)),
                    id,
                };
            }
        }
        let _ = catch_unwind(AssertUnwindSafe(observer));
        ShutdownObservation { state: None, id: 0 }
    }

    pub fn observer_counts(&self) -> ObserverCounts {
        ObserverCounts {
            events: self.0.write.observers.events.len(),
            commits: self.0.write.observers.commits.len(),
            projections: self.0.write.observers.projections.len(),
            shutdown: self.0.write.shutdown.len(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_operation<R: Send + 'static, V: Send + 'static>(
        &self,
        lane: Lane,
        priority_override: Option<WritePriority>,
        space: Space,
        snapshot: bool,
        cancel_on_drop: bool,
        operation: impl FnOnce(&mut Write<'_>) -> Result<R, Error> + Send + 'static,
        finish: impl FnOnce(R, &Arc<Database>, &WriteState) -> Result<V, Error> + Send + 'static,
        observe: impl FnOnce(&Result<V, Error>) + Send + 'static,
    ) -> Result<Receipt<V>, Error> {
        self.0.ensure_open()?;
        let writer = self.0.writer;
        if writer == thread::current().id() || crate::dispatch::observing(writer) {
            return Err(Error::Reentrant);
        }
        let completion = Arc::new(Completion {
            state: Mutex::new(CompletionState {
                result: None,
                cancelled: false,
                started: false,
                waker: None,
            }),
            ready: Condvar::new(),
        });
        let owned_completion = Arc::clone(&completion);
        let name = operation_name(&operation);
        let run = Box::new(move |batch: &mut WriteBatch<'_>, durability| {
            {
                let mut state = owned_completion
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if state.cancelled {
                    return;
                }
                state.started = true;
            }
            let started = Instant::now();
            let result = catch_unwind(AssertUnwindSafe(|| {
                batch.state.admit(space)?;
                batch
                    .state
                    .transact(batch.database, batch.metadata, durability, operation)
            }))
            .unwrap_or_else(|_| {
                batch.state.fence();
                Err(Error::WriterPanicked)
            });
            let settle = move |result: Result<R, Error>,
                               durable: Result<Option<Instant>, Error>,
                               database: &Arc<Database>,
                               state: &WriteState| {
                let committed = durable.as_ref().ok().copied().flatten();
                let result = catch_unwind(AssertUnwindSafe(|| {
                    durable
                        .and(result)
                        .and_then(|value| finish(value, database, state))
                }))
                .unwrap_or_else(|_| {
                    state.fence();
                    Err(Error::WriterPanicked)
                });
                if catch_unwind(AssertUnwindSafe(|| observe(&result))).is_err() {
                    state.fence();
                }
                operations::record(
                    Metric::StoreWriteMicros,
                    started.elapsed().as_micros() as u64,
                    measured(&result),
                );
                if catch_unwind(AssertUnwindSafe(|| {
                    owned_completion.complete(result, committed)
                }))
                .is_err()
                {
                    state.fence();
                }
            };
            match result {
                Ok((value, None)) if !batch.needs_flush && !snapshot => {
                    settle(Ok(value), Ok(None), batch.database, batch.state);
                }
                Ok((value, changes)) => {
                    if changes.is_some() {
                        batch.needs_flush = matches!(durability, Durability::None);
                    }
                    batch.pending.push(PendingWrite {
                        changes,
                        settle: Box::new(move |durable, database, state| {
                            settle(Ok(value), durable, database, state);
                        }),
                    });
                }
                Err(error) => settle(Err(error), Ok(None), batch.database, batch.state),
            }
        });
        self.0.queue.push(
            lane,
            self.0.options.queue_capacity,
            QueuedRequest {
                operation: name,
                run,
                snapshot,
                queued_at: Instant::now(),
                priority: match lane {
                    Lane::Interactive => priority_override.unwrap_or_else(|| WRITE_PRIORITY.get()),
                    Lane::Background => WritePriority::Ordinary,
                },
            },
        )?;
        Ok(Receipt {
            completion,
            writer,
            cancel_on_drop,
        })
    }

    pub fn write_queue_telemetry(&self) -> ([usize; 4], Duration) {
        self.0.queue.depths_and_oldest()
    }

    pub fn snapshot(&self) -> Result<Snapshot, Error> {
        if WritePriority::current() == WritePriority::Decision {
            return self.control_snapshot();
        }
        self.read_snapshot(false)
    }

    pub fn control_snapshot(&self) -> Result<Snapshot, Error> {
        let start = Instant::now();
        let result = self.open_snapshot(
            self.0
                .options
                .max_snapshots
                .saturating_add(CONTROL_SNAPSHOT_RESERVE),
            false,
        );
        operations::record(
            Metric::StoreReadMicros,
            start.elapsed().as_micros() as u64,
            measured(&result),
        );
        result
    }

    pub fn projection_snapshot(&self) -> Result<Snapshot, Error> {
        self.read_snapshot(true)
    }

    pub fn background_projection_snapshot(&self) -> Result<Snapshot, Error> {
        let reads = &self.0.projection_reads;
        let mut active = reads.active.lock().unwrap_or_else(|e| e.into_inner());
        self.0.ensure_open()?;
        *active += 1;
        drop(active);
        let permit = ProjectionPermit(reads.clone());
        let mut snapshot = self.projection_snapshot()?;
        snapshot.projection = Some(permit);
        Ok(snapshot)
    }

    fn read_snapshot(&self, committed: bool) -> Result<Snapshot, Error> {
        let start = Instant::now();
        let max = self.0.options.max_snapshots;
        let reserve = if self
            .0
            .write
            .catalog
            .require::<crate::session::TranscriptRowTable>()
            .is_ok()
            && max >= 8
        {
            2
        } else {
            0
        };
        let result = self.open_snapshot(max - reserve, committed);
        operations::record(
            Metric::StoreReadMicros,
            start.elapsed().as_micros() as u64,
            measured(&result),
        );
        result
    }

    pub fn transcript_snapshot(&self) -> Result<Snapshot, Error> {
        let start = Instant::now();
        let result = self.open_snapshot(self.0.options.max_snapshots, true);
        operations::record(
            Metric::StoreReadMicros,
            start.elapsed().as_micros() as u64,
            measured(&result),
        );
        result
    }

    fn open_snapshot(&self, limit: usize, committed: bool) -> Result<Snapshot, Error> {
        self.0.ensure_open()?;
        let database = self
            .0
            .database
            .read()
            .unwrap_or_else(|error| error.into_inner());
        let database = database.as_ref().ok_or(Error::Closed)?;
        self.0
            .snapshots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < limit).then_some(count + 1)
            })
            .map_err(|_| Error::SnapshotLimit)?;
        let permit = SnapshotPermit(Arc::clone(&self.0.snapshots));
        let usage_validated = self.usage_validation().complete();
        let state = &self.0.write;
        let mut deleting = None;
        let (read, view) = if state.stamp.epoch.load(Ordering::SeqCst).is_multiple_of(2)
            && let (read, Some(view)) = stamped(database, &state.stamp)?
        {
            (Arc::new(read), Some(view))
        } else {
            let flushing = state
                .flushing
                .read()
                .unwrap_or_else(|error| error.into_inner());
            self.0.ensure_open()?;
            if let Some(PublishedRead::Pinned { read, view }) = flushing.as_ref() {
                operations::record(Metric::StoreCommitOverlap, 1, Outcome::Ok);
                (read.clone(), committed.then(|| view.clone()))
            } else {
                if committed && let Some(PublishedRead::Deleting(change)) = flushing.as_ref() {
                    deleting = Some(change.clone());
                }
                let (read, view) = stamped(database, &state.stamp)?;
                (Arc::new(read), view)
            }
        };
        Ok(Snapshot {
            deleting,
            read,
            usage_validated,
            usage_coverage: OnceLock::new(),
            _permit: permit,
            _database: Arc::clone(database),
            projection: None,
            catalog: self.0.write.catalog,
            view,
            reads: Mutex::default(),
            budget: self.1.clone(),
        })
    }
}

fn measured<T>(result: &Result<T, Error>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(
            Error::QueueFull
            | Error::SnapshotLimit
            | Error::StorageBudgetExceeded
            | Error::DiskFull,
        ) => Outcome::Busy,
        Err(_) => Outcome::Failed,
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.join(WRITER_SHUTDOWN);
    }
}

struct CompletionState<R> {
    result: Option<Result<R, Error>>,
    cancelled: bool,
    started: bool,
    waker: Option<Waker>,
}
struct Completion<R> {
    state: Mutex<CompletionState<R>>,
    ready: Condvar,
}
impl<R> Completion<R> {
    fn complete(&self, result: Result<R, Error>, committed: Option<Instant>) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.result = Some(result);
            state.waker.take()
        };
        self.ready.notify_all();
        if let Some(committed) = committed {
            operations::record(
                Metric::StoreCommitReceiptMicros,
                committed.elapsed().as_micros() as u64,
                Outcome::Ok,
            );
        }
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

pub struct Receipt<R> {
    completion: Arc<Completion<R>>,
    writer: ThreadId,
    cancel_on_drop: bool,
}
impl<R> Receipt<R> {
    pub fn wait(self) -> Result<R, Error> {
        if self.writer == thread::current().id() {
            return Err(Error::Reentrant);
        }
        let mut state = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        loop {
            if let Some(result) = state.result.take() {
                return result;
            }
            state = self
                .completion
                .ready
                .wait(state)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    /// Waits at most `timeout`. `None` means the outcome is still unknown: the
    /// receipt is dropped, which cancels only an operation the writer has not
    /// claimed; a claimed operation still settles durably.
    pub fn wait_timeout(self, timeout: Duration) -> Option<Result<R, Error>> {
        if self.writer == thread::current().id() {
            return Some(Err(Error::Reentrant));
        }
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        loop {
            if let Some(result) = state.result.take() {
                return Some(result);
            }
            let remaining = match deadline {
                Some(deadline) => deadline.saturating_duration_since(Instant::now()),
                None => timeout,
            };
            if remaining.is_zero() {
                return None;
            }
            state = self
                .completion
                .ready
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner())
                .0;
        }
    }
}
impl<R> Future for Receipt<R> {
    type Output = Result<R, Error>;
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(result) = state.result.take() {
            return Poll::Ready(result);
        }
        state.waker = Some(context.waker().clone());
        Poll::Pending
    }
}
impl<R> Drop for Receipt<R> {
    fn drop(&mut self) {
        let mut state = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.cancel_on_drop && !state.started {
            state.cancelled = true;
        }
        state.waker = None;
    }
}

fn epoch_advance(epoch: &AtomicU64) {
    if epoch.load(Ordering::SeqCst) != u64::MAX {
        epoch.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Debug)]
struct Stamp {
    epoch: AtomicU64,
    projection_position: AtomicU64,
    analytics_privacy: AtomicU64,
    usage_structure: AtomicU64,
    analytics_revocation: AtomicU64,
    tables: TableVersions,
}

#[derive(Debug)]
struct TableVersions {
    names: Vec<&'static str>,
    versions: Vec<AtomicU64>,
}

impl TableVersions {
    fn new(catalog: Catalog) -> Self {
        let names = catalog
            .tables()
            .iter()
            .map(|table| table.name)
            .collect::<Vec<_>>();
        let versions = (0..names.len()).map(|_| AtomicU64::new(0)).collect();
        Self { names, versions }
    }

    fn bump(&self, changed: &[&'static str]) {
        if changed.is_empty() || changed.iter().any(|name| !self.names.contains(name)) {
            for version in &self.versions {
                epoch_advance(version);
            }
            return;
        }
        for name in changed {
            if let Some(index) = self.index(name) {
                epoch_advance(&self.versions[index]);
            }
        }
    }

    fn capture(&self) -> Vec<u64> {
        self.versions
            .iter()
            .map(|version| version.load(Ordering::SeqCst))
            .collect()
    }

    fn index(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|known| *known == name)
    }
}

fn stamped(
    database: &Database,
    stamp: &Arc<Stamp>,
) -> Result<(ReadTransaction, Option<SnapshotView>), Error> {
    let before = stamp.epoch.load(Ordering::SeqCst);
    let versions = stamp.tables.capture();
    let analytics_privacy = stamp.analytics_privacy.load(Ordering::SeqCst);
    let analytics_revocation = stamp.analytics_revocation.load(Ordering::SeqCst);
    let usage_structure = stamp.usage_structure.load(Ordering::SeqCst);
    let projection_position = stamp.projection_position.load(Ordering::SeqCst);
    let read = database.begin_read()?;
    let after = stamp.epoch.load(Ordering::SeqCst);
    let view = (before == after && before.is_multiple_of(2)).then(|| SnapshotView {
        epoch: before,
        stamp: Arc::clone(stamp),
        versions,
        analytics_privacy,
        analytics_revocation,
        usage_structure,
        projection_position,
    });
    Ok((read, view))
}

enum PublishedRead {
    Pinned {
        read: Arc<ReadTransaction>,
        view: SnapshotView,
    },
    Deleting(Arc<Deleting>),
}

struct Deleting {
    position: u64,
    tables: Vec<&'static str>,
    versions: Vec<u64>,
}

struct Changes {
    position: u64,
    tables: Vec<&'static str>,
    keys: Vec<(&'static str, Vec<u8>)>,
    events: Vec<Event>,
    analytics_privacy: bool,
    analytics_revocation: bool,
    usage_structure: bool,
}

type Settle = Box<dyn FnOnce(Result<Option<Instant>, Error>, &Arc<Database>, &WriteState)>;

struct PendingWrite {
    changes: Option<Changes>,
    settle: Settle,
}

struct WriteBatch<'a> {
    database: &'a Arc<Database>,
    state: &'a WriteState,
    metadata: &'a Metadata,
    pending: Vec<PendingWrite>,
    needs_flush: bool,
}

impl WriteBatch<'_> {
    fn finish(&mut self) {
        let durable = if self.state.fenced.load(Ordering::Acquire) {
            Err(Error::WriterFenced)
        } else if self.needs_flush {
            let result = catch_unwind(AssertUnwindSafe(|| {
                let mut transaction = self.database.begin_write()?;
                transaction.set_durability(Durability::Immediate)?;
                transaction.set_quick_repair(true);
                transaction.commit().map_err(commit_error)
            }))
            .unwrap_or(Err(Error::WriterPanicked));
            if let Err(error) = &result {
                tracing::error!(%error, "store batch commit failed");
                self.state.fence();
            }
            result
        } else {
            Ok(())
        };
        self.needs_flush = false;
        if let Err(error) = durable {
            let mut uncertain = matches!(error, Error::CommitUncertain(_)).then_some(error);
            for write in self.pending.drain(..) {
                (write.settle)(
                    Err(uncertain.take().unwrap_or(Error::WriterFenced)),
                    self.database,
                    self.state,
                );
            }
            return;
        }
        let committed = Instant::now();
        let bumped = self
            .pending
            .iter_mut()
            .filter_map(|write| write.changes.as_mut())
            .all(|changes| self.state.bump(changes));
        if !bumped {
            for write in self.pending.drain(..) {
                (write.settle)(Err(Error::WriterFenced), self.database, self.state);
            }
            return;
        }
        self.state.stabilize();
        for write in self.pending.drain(..) {
            let dirty = write.changes.is_some();
            if let Some(changes) = write.changes {
                self.state.publish(changes);
            }
            (write.settle)(Ok(dirty.then_some(committed)), self.database, self.state);
        }
    }
}

impl WriteState {
    fn usable(&self) -> bool {
        match self.usable_space.get() {
            Some(usable) => usable(),
            None => self.directory.as_deref().is_none_or(writable_room),
        }
    }

    fn fence(&self) {
        if !self.fenced.swap(true, Ordering::AcqRel) {
            tracing::error!("store writer fenced; no further write is accepted until restart");
            self.flushing
                .write()
                .unwrap_or_else(|error| error.into_inner())
                .take();
            self.shutdown.fire();
        }
    }

    fn admit(&self, space: Space) -> Result<(), Error> {
        if self.fenced.load(Ordering::Acquire) {
            return Err(Error::WriterFenced);
        }
        let required = match space {
            Space::Growth => DISK_RESERVE_BYTES,
            Space::Reserve | Space::Deletion => DISK_FLOOR_BYTES,
        };
        if self
            .free_space
            .get()
            .and_then(|reading| reading())
            .is_some_and(|free| free < required || (free < DISK_RESERVE_BYTES && !self.usable()))
        {
            return Err(Error::DiskFull);
        }
        if space != Space::Deletion
            && let Some(budget) = &self.storage_budget
        {
            budget.admit()?;
        }
        Ok(())
    }

    fn bump(&self, changes: &mut Changes) -> bool {
        let Ok(previous) = self.stamp.projection_position.try_update(
            Ordering::SeqCst,
            Ordering::SeqCst,
            |position| position.checked_add(1),
        ) else {
            self.fence();
            return false;
        };
        changes.position = previous + 1;
        self.stamp.tables.bump(&changes.tables);
        if changes.usage_structure {
            epoch_advance(&self.stamp.usage_structure);
        }
        if changes.analytics_revocation {
            epoch_advance(&self.stamp.analytics_revocation);
        }
        if changes.analytics_privacy {
            epoch_advance(&self.stamp.analytics_privacy);
        }
        true
    }

    fn stabilize(&self) {
        if !self.fenced.load(Ordering::Acquire)
            && !self.stamp.epoch.load(Ordering::SeqCst).is_multiple_of(2)
        {
            epoch_advance(&self.stamp.epoch);
            self.flushing
                .write()
                .unwrap_or_else(|error| error.into_inner())
                .take();
        }
    }

    fn publish(&self, changes: Changes) {
        self.committed_writes.fetch_add(1, Ordering::Relaxed);
        let observers = &self.observers;
        if !changes.tables.is_empty() || !changes.events.is_empty() {
            observers.projections.publish(|observer| {
                observer(
                    &changes.tables,
                    &changes.keys,
                    &changes.events,
                    changes.position,
                )
            });
        }
        let dispatch = Instant::now();
        if !changes.tables.is_empty() {
            observers
                .commits
                .offer(Notice::Commit(Arc::new(changes.tables)));
        }
        if !changes.events.is_empty() {
            observers.events.offer(Notice::events(changes.events));
        }
        operations::record(
            Metric::StoreDispatchMicros,
            dispatch.elapsed().as_micros() as u64,
            Outcome::Ok,
        );
    }

    fn transact<R>(
        &self,
        database: &Database,
        metadata: &Metadata,
        durability: Durability,
        operation: impl FnOnce(&mut Write<'_>) -> Result<R, Error>,
    ) -> Result<(R, Option<Changes>), Error> {
        let mut transaction = database.begin_write().inspect_err(|_| self.fence())?;
        transaction.set_durability(durability)?;
        let mut write = Write {
            transaction: &transaction,
            metadata,
            catalog: self.catalog,
            dirty: false,
            deleted: false,
            analytics_privacy_changed: false,
            analytics_revoked: false,
            usage_structure_changed: false,
            changed: Vec::new(),
            changed_keys: Vec::new(),
            failed: false,
            rejection: None,
            events: Vec::new(),
            remaining_work: TRANSACTION_WORK,
            collections: collection::Changes::default(),
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            let value = operation(&mut write)?;
            if !write.failed {
                std::mem::take(&mut write.collections).flush(&mut write)?;
            }
            Ok(value)
        }));
        let dirty = write.dirty || !write.events.is_empty();
        let deleted = write.deleted;
        let failed = write.failed;
        let rejection = write.rejection.take();
        let changes = Changes {
            position: 0,
            tables: std::mem::take(&mut write.changed),
            keys: std::mem::take(&mut write.changed_keys),
            events: std::mem::take(&mut write.events),
            analytics_privacy: write.analytics_privacy_changed,
            analytics_revocation: write.analytics_revoked,
            usage_structure: write.usage_structure_changed,
        };
        let result = match result {
            Ok(Ok(value)) if !failed && dirty => {
                transaction.set_quick_repair(true);
                if self.stamp.epoch.load(Ordering::SeqCst).is_multiple_of(2) {
                    let published = if matches!(durability, Durability::None) || !deleted {
                        let (read, view) = stamped(database, &self.stamp)?;
                        PublishedRead::Pinned {
                            read: Arc::new(read),
                            view: view.ok_or(Error::WriterFenced)?,
                        }
                    } else {
                        PublishedRead::Deleting(Arc::new(Deleting {
                            position: self.stamp.projection_position.load(Ordering::SeqCst),
                            tables: changes.tables.clone(),
                            versions: self.stamp.tables.capture(),
                        }))
                    };
                    *self
                        .flushing
                        .write()
                        .unwrap_or_else(|error| error.into_inner()) = Some(published);
                    epoch_advance(&self.stamp.epoch);
                }
                transaction
                    .commit()
                    .map_err(commit_error)
                    .inspect_err(|error| {
                        tracing::error!(%error, "store commit failed");
                        if matches!(error, Error::CommitUncertain(_)) {
                            self.fence();
                        }
                    })?;
                return Ok((value, Some(changes)));
            }
            Ok(Ok(value)) if !failed => Ok((value, None)),
            Ok(Ok(_)) => Err(rejection.unwrap_or(Error::TransactionAborted)),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                self.fence();
                Err(Error::WriterPanicked)
            }
        };
        match transaction.abort() {
            Ok(()) => result,
            Err(abort) => {
                self.fence();
                if matches!(result, Err(Error::StorageBudgetExceeded)) {
                    result
                } else {
                    Err(Error::RollbackFailed(abort))
                }
            }
        }
    }
}

pub struct Write<'a> {
    transaction: &'a WriteTransaction,
    metadata: &'a Metadata,
    catalog: Catalog,
    dirty: bool,
    deleted: bool,
    analytics_privacy_changed: bool,
    analytics_revoked: bool,
    usage_structure_changed: bool,
    changed: Vec<&'static str>,
    changed_keys: Vec<(&'static str, Vec<u8>)>,
    failed: bool,
    rejection: Option<Error>,
    events: Vec<Event>,
    remaining_work: usize,
    collections: collection::Changes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexOrder {
    Ascending,
    Descending,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexCursor {
    pub logical_key: Vec<u8>,
    pub primary_key: Vec<u8>,
}

#[derive(Debug)]
pub struct IndexEntry<R> {
    pub record: R,
    pub cursor: IndexCursor,
}

#[derive(Clone, Copy, Debug)]
pub struct IndexQuery<'a> {
    pub lower: Bound<&'a [u8]>,
    pub upper: Bound<&'a [u8]>,
    pub prefix: Option<&'a [u8]>,
    pub order: IndexOrder,
    pub after: Option<&'a IndexCursor>,
    pub limit: usize,
}

impl Write<'_> {
    pub(crate) fn mark_analytics_revoked(&mut self) {
        self.analytics_revoked = true;
    }

    pub(crate) fn mark_analytics_privacy_changed(&mut self) {
        self.analytics_privacy_changed = true;
    }

    pub(crate) fn catalog(&self) -> Catalog {
        self.catalog
    }
    fn materialize<T: TableSpec>(&mut self, mut record: T::Record) -> Result<T::Record, Error> {
        coverage::restore::<T>(&mut record, |key| {
            self.work(1)?;
            Ok(self
                .transaction
                .open_table(definition("storage_metadata"))?
                .get(key)?
                .map(|value| value.value().to_vec()))
        })?;
        tool_result::read::<T>(self.catalog, record, |k| {
            self.get::<crate::resources::KvTable>(k)
        })
    }
    pub(crate) fn clear_usage_batch(
        &mut self,
        name: &'static str,
        limit: usize,
    ) -> Result<usize, Error> {
        if !crate::usage_cells::TABLES.iter().any(|table| {
            table.name == name && table.indexes.is_empty() && self.catalog.tables().contains(table)
        }) {
            return Err(self.reject(Error::UnregisteredTable(name)));
        }
        self.work(limit + 1)?;
        let mut table = self.transaction.open_table(definition(name))?;
        let keys = table
            .iter()?
            .take(limit)
            .map(|entry| entry.map(|(key, _)| key.value().to_vec()))
            .collect::<Result<Vec<_>, _>>()?;
        for key in &keys {
            table.remove(key.as_slice())?;
            coverage::store(self.transaction, name, key, None)?;
        }
        if !keys.is_empty() {
            self.dirty = true;
            if !self.changed.contains(&name) {
                self.changed.push(name);
            }
        }
        Ok(keys.len())
    }

    pub(crate) fn import_bun<R>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> Result<R, Error>,
    ) -> Result<Option<R>, Error> {
        for table in self.catalog.tables() {
            if crate::bun_import::blocks_import_when_populated(table.name)
                && !self
                    .transaction
                    .open_table(definition(table.name))?
                    .is_empty()?
            {
                return Ok(None);
            }
        }
        self.remaining_work = usize::MAX;
        operation(self).map(Some)
    }

    pub(crate) fn has_room(&self) -> bool {
        self.remaining_work >= TRANSACTION_WORK / 2
    }

    fn work(&mut self, units: usize) -> Result<(), Error> {
        let Some(remaining) = self.remaining_work.checked_sub(units) else {
            return Err(self.reject(Error::Domain {
                kind: "transaction_work_limit",
                message: "transaction exceeds 65536 logical work units",
            }));
        };
        self.remaining_work = remaining;
        Ok(())
    }

    pub(crate) fn record_event(&mut self, event: Event) {
        self.events.push(event);
    }

    pub fn metadata(&self) -> &Metadata {
        self.metadata
    }
    pub fn index_range<T: TableSpec>(
        &mut self,
        name: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<IndexEntry<T::Record>>, Error> {
        self.work(1)?;
        let result: Result<Vec<_>, Error> = (|| {
            self.catalog.require::<T>()?;
            let index = index_definition::<T>(self.catalog, name)?;
            let rows = read_index_range::<T>(
                &self.transaction.open_table(definition(T::NAME))?,
                &self.transaction.open_table(definition(index.name))?,
                index,
                IndexQuery {
                    limit: query.limit.min(self.remaining_work.saturating_add(1)),
                    ..query
                },
                None,
            )?;
            self.work(rows.len())?;
            rows.into_iter()
                .map(|entry| {
                    Ok(IndexEntry {
                        record: self.materialize::<T>(entry.record)?,
                        cursor: entry.cursor,
                    })
                })
                .collect()
        })();
        self.failed |= result.is_err();
        result
    }

    #[allow(clippy::type_complexity)]
    pub fn index_range_each<T: TableSpec>(
        &mut self,
        name: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<(IndexCursor, Result<T::Record, Error>)>, Error> {
        self.work(1)?;
        let result: Result<Vec<_>, Error> = (|| {
            self.catalog.require::<T>()?;
            let index = index_definition::<T>(self.catalog, name)?;
            let limit = query.limit.min(self.remaining_work.saturating_add(1));
            let mut found = Vec::new();
            if let Some((lower, upper)) = index_range_bounds(index, &query) {
                let records = self.transaction.open_table(definition(T::NAME))?;
                let table = self.transaction.open_table(definition(index.name))?;
                let mut range = table.range((
                    lower.as_ref().map(Vec::as_slice),
                    upper.as_ref().map(Vec::as_slice),
                ))?;
                while found.len() < limit {
                    let Some(entry) = (match query.order {
                        IndexOrder::Ascending => range.next(),
                        IndexOrder::Descending => range.next_back(),
                    }) else {
                        break;
                    };
                    let (storage_key, primary) = entry?;
                    let cursor = index_cursor(index, storage_key.value(), primary.value())?;
                    let value = records
                        .get(primary.value())?
                        .map(|value| value.value().to_vec());
                    found.push((cursor, value));
                }
            }
            self.work(found.len())?;
            found
                .into_iter()
                .map(|(cursor, value)| {
                    let record =
                        indexed_record::<T>(index, &cursor, value.as_deref()).and_then(|record| {
                            tool_result::read::<T>(self.catalog, record, |key| {
                                self.catalog.require::<crate::resources::KvTable>()?;
                                self.transaction
                                    .open_table(definition(crate::resources::KvTable::NAME))?
                                    .get(key)?
                                    .map(|value| {
                                        decode_record::<crate::resources::KvTable>(
                                            key,
                                            value.value(),
                                        )
                                    })
                                    .transpose()
                            })
                        });
                    Ok((cursor, one_item(record)?))
                })
                .collect()
        })();
        self.failed |= result.is_err();
        result
    }

    pub fn reject(&mut self, error: Error) -> Error {
        self.failed = true;
        if self.rejection.is_none() {
            self.rejection = match &error {
                Error::Domain { kind, message } => Some(Error::Domain { kind, message }),
                Error::Rejected(reason) => Some(Error::Rejected(reason)),
                _ => None,
            };
        }
        error
    }

    pub fn index<T: TableSpec>(
        &mut self,
        name: &str,
        key: &[u8],
        after_primary: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        self.work(1)?;
        let result: Result<Vec<_>, Error> = (|| {
            self.catalog.require::<T>()?;
            let index = index_definition::<T>(self.catalog, name)?;
            let rows = read_index::<T>(
                &self.transaction.open_table(definition(T::NAME))?,
                &self.transaction.open_table(definition(index.name))?,
                index,
                key,
                after_primary,
                limit.min(self.remaining_work.saturating_add(1)),
                None,
            )?;
            self.work(rows.len())?;
            rows.into_iter().map(|r| self.materialize::<T>(r)).collect()
        })();
        self.failed |= result.is_err();
        result
    }

    pub fn scan<T: TableSpec>(
        &mut self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        self.work(1)?;
        let result = (|| {
            self.catalog.require::<T>()?;
            let rows = self
                .transaction
                .open_table(definition(T::NAME))?
                .range((lower, upper))?
                .take(limit.min(self.remaining_work.saturating_add(1)))
                .map(|entry| {
                    let (key, value) = entry?;
                    self.materialize::<T>(decode_record::<T>(key.value(), value.value())?)
                })
                .collect::<Result<Vec<_>, Error>>()?;
            self.work(rows.len())?;
            Ok(rows)
        })();
        self.failed |= result.is_err();
        result
    }
    #[allow(clippy::type_complexity)]
    pub(crate) fn scan_each<T: TableSpec>(
        &mut self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Result<T::Record, Error>)>, Error> {
        self.work(1)?;
        let result = (|| {
            self.catalog.require::<T>()?;
            let rows = self
                .transaction
                .open_table(definition(T::NAME))?
                .range((lower, upper))?
                .take(limit.min(self.remaining_work.saturating_add(1)))
                .map(|entry| {
                    let (key, value) = entry?;
                    let record = decode_record::<T>(key.value(), value.value())
                        .and_then(|record| self.materialize::<T>(record));
                    Ok((key.value().to_vec(), one_item(record)?))
                })
                .collect::<Result<Vec<_>, Error>>()?;
            self.work(rows.len())?;
            Ok(rows)
        })();
        self.failed |= result.is_err();
        result
    }
    pub fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        self.work(1)?;
        let result = (|| {
            self.catalog.require::<T>()?;
            let table = self.transaction.open_table(definition(T::NAME))?;
            table
                .get(key)?
                .map(|value| self.materialize::<T>(decode_record::<T>(key, value.value())?))
                .transpose()
        })();
        self.failed |= result.is_err();
        result
    }

    #[allow(clippy::type_complexity)]
    pub fn get_each<T: TableSpec>(
        &mut self,
        key: &[u8],
    ) -> Result<Option<Result<T::Record, Error>>, Error> {
        self.work(1)?;
        let result = (|| {
            self.catalog.require::<T>()?;
            let table = self.transaction.open_table(definition(T::NAME))?;
            table
                .get(key)?
                .map(|value| {
                    one_item(
                        decode_record::<T>(key, value.value())
                            .and_then(|record| self.materialize::<T>(record)),
                    )
                })
                .transpose()
        })();
        self.failed |= result.is_err();
        result
    }

    pub(crate) fn last<T: TableSpec>(
        &mut self,
        start: &[u8],
        end: &[u8],
    ) -> Result<Option<T::Record>, Error> {
        self.work(1)?;
        let result = (|| {
            self.catalog.require::<T>()?;
            let table = self.transaction.open_table(definition(T::NAME))?;
            let Some(entry) = table.range(start..end)?.next_back() else {
                return Ok(None);
            };
            let (key, value) = entry?;
            let row = decode_record::<T>(key.value(), value.value())?;
            self.work(1)?;
            self.materialize::<T>(row).map(Some)
        })();
        self.failed |= result.is_err();
        result
    }

    pub fn table_len<T: TableSpec>(&self) -> Result<u64, Error> {
        self.catalog.require::<T>()?;
        Ok(self.transaction.open_table(definition(T::NAME))?.len()?)
    }

    pub(crate) fn registered<T: TableSpec>(&self) -> bool {
        self.catalog.require::<T>().is_ok()
    }

    pub fn put<T: TableSpec>(&mut self, record: &T::Record) -> Result<(), Error> {
        self.work(1)?;
        let result = self.put_inner::<T>(record).and_then(|()| {
            let key = T::primary_key(record);
            crate::analytics::facts::source_changed(self, T::NAME, &key, false)
        });
        self.dirty |= result.is_ok();
        if result.is_ok() && !self.changed.contains(&T::NAME) {
            self.changed.push(T::NAME);
        }
        self.failed |= result.is_err();
        result
    }

    fn put_inner<T: TableSpec>(&mut self, record: &T::Record) -> Result<(), Error> {
        self.catalog.require::<T>()?;
        let key = T::primary_key(record);
        let old = {
            let table = self.transaction.open_table(definition(T::NAME))?;
            match table
                .get(key.as_slice())?
                .map(|value| decode_record::<T>(&key, value.value()))
            {
                Some(Err(_)) if T::NAME == crate::session::TranscriptBodyTable::NAME => None,
                old => old.transpose()?,
            }
        };
        if T::NAME == crate::session::SessionTable::NAME {
            self.usage_structure_changed |=
                !crate::analytics::same_usage_session::<T>(old.as_ref(), record);
        }
        if T::NAME == crate::session::EventTable::NAME {
            self.usage_structure_changed |= old
                .as_ref()
                .is_some_and(crate::analytics::attribution_event::<T>)
                || crate::analytics::attribution_event::<T>(record);
        }
        self.update_indexes::<T>(old.as_ref(), Some(record), &key)?;
        crate::session::prepared::reset_changed::<T>(self, old.as_ref(), Some(record))?;
        self.project_collection::<T>(old.as_ref(), Some(record))?;
        if matches!(
            T::NAME,
            crate::session::MessageTable::NAME | crate::session::PendingTable::NAME
        ) {
            crate::session::attachment::changed::<T>(self, old.as_ref(), Some(record))?;
        }
        if let Some(old) = &old {
            tool_result::remove::<T>(self, old, &key)?;
        }
        let encoded = tool_result::encode::<T>(self, record, &key)?;
        coverage::store(self.transaction, T::NAME, &key, Some(record))?;
        if T::NAME == crate::analytics::facts::CursorTable::NAME
            && key == tuple_key(&[KeyPart::String(&crate::usage_cells::CONSUMER.into())])
        {
            coverage::checkpoint(self.transaction, &encoded)?;
        }
        self.transaction
            .open_table(definition(T::NAME))?
            .insert(key.as_slice(), encoded.as_slice())?;
        if T::NAME == crate::session::MessageTable::NAME {
            crate::session::transcript::message_changed::<T>(
                self,
                old.as_ref(),
                Some((record, &encoded)),
            )?;
        } else if T::NAME == crate::resources::RequestTable::NAME {
            crate::resources::request_changed::<T>(self, old.as_ref(), Some(record))?;
        } else if T::NAME == crate::model_incident::IncidentTable::NAME {
            crate::model_incident::changed::<T>(self, old.as_ref(), Some(record))?;
        }
        crate::session::captured::changed::<T>(self, old.as_ref(), Some(record))?;
        if PROJECTION_KEY_TABLES.contains(&T::NAME) {
            self.changed_keys.push((T::NAME, key));
        }
        if T::NAME == crate::session::DiagnosticMessageTable::NAME {
            if let Some(row) = old.as_ref().and_then(|row| {
                (row as &dyn std::any::Any).downcast_ref::<crate::session::DiagnosticMessage>()
            }) {
                self.changed_keys.push((
                    DIAGNOSTIC_MESSAGE_OWNER_KEY,
                    tuple_key(&[KeyPart::String(&row.session_id)]),
                ));
            }
            if let Some(row) =
                (record as &dyn std::any::Any).downcast_ref::<crate::session::DiagnosticMessage>()
            {
                self.changed_keys.push((
                    DIAGNOSTIC_MESSAGE_OWNER_KEY,
                    tuple_key(&[KeyPart::String(&row.session_id)]),
                ));
            }
        }
        Ok(())
    }

    pub fn delete<T: TableSpec>(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.work(1)?;
        let result = (|| {
            self.catalog.require::<T>()?;
            let old = {
                let table = self.transaction.open_table(definition(T::NAME))?;
                table
                    .get(key)?
                    .map(|value| decode_record::<T>(key, value.value()))
                    .transpose()?
            };
            let Some(old) = old else {
                return Ok(false);
            };
            self.usage_structure_changed |= T::NAME == crate::session::SessionTable::NAME
                || (T::NAME == crate::session::EventTable::NAME
                    && crate::analytics::attribution_event::<T>(&old));
            self.update_indexes::<T>(Some(&old), None, key)?;
            crate::session::prepared::reset_changed::<T>(self, Some(&old), None)?;
            self.project_collection::<T>(Some(&old), None)?;
            if matches!(
                T::NAME,
                crate::session::MessageTable::NAME | crate::session::PendingTable::NAME
            ) {
                crate::session::attachment::changed::<T>(self, Some(&old), None)?;
            }
            tool_result::remove::<T>(self, &old, key)?;
            coverage::store(self.transaction, T::NAME, key, None)?;
            self.transaction
                .open_table(definition(T::NAME))?
                .remove(key)?;
            crate::session::captured::changed::<T>(self, Some(&old), None)?;
            if T::NAME == crate::session::MessageTable::NAME {
                crate::session::transcript::message_changed::<T>(self, Some(&old), None)?;
            } else if T::NAME == crate::resources::RequestTable::NAME {
                crate::resources::request_changed::<T>(self, Some(&old), None)?;
            } else if T::NAME == crate::model_incident::IncidentTable::NAME {
                crate::model_incident::changed::<T>(self, Some(&old), None)?;
            } else if T::NAME == crate::session::DiagnosticMessageTable::NAME
                && let Some(row) =
                    (&old as &dyn std::any::Any).downcast_ref::<crate::session::DiagnosticMessage>()
            {
                self.changed_keys.push((
                    DIAGNOSTIC_MESSAGE_OWNER_KEY,
                    tuple_key(&[KeyPart::String(&row.session_id)]),
                ));
            }
            crate::analytics::facts::source_changed(self, T::NAME, key, true)?;
            Ok(true)
        })();
        if matches!(result, Ok(true)) {
            self.dirty = true;
            self.deleted = true;
            if !self.changed.contains(&T::NAME) {
                self.changed.push(T::NAME);
            }
            if PROJECTION_KEY_TABLES.contains(&T::NAME) {
                self.changed_keys.push((T::NAME, key.to_vec()));
            }
        }
        self.failed |= result.is_err();
        result
    }

    fn project_collection<T: TableSpec>(
        &mut self,
        old: Option<&T::Record>,
        new: Option<&T::Record>,
    ) -> Result<(), Error> {
        if !matches!(
            T::NAME,
            crate::session::PendingTable::NAME | crate::session::TodoTable::NAME
        ) || !self.registered::<collection::PageTable>()
        {
            return Ok(());
        }
        if let Some(row) = old {
            self.collections.observe(row, true)?;
        }
        if let Some(row) = new {
            self.collections.observe(row, false)?;
        }
        if self.collections.full() {
            std::mem::take(&mut self.collections).flush(self)?;
        }
        Ok(())
    }

    fn update_indexes<T: TableSpec>(
        &mut self,
        old: Option<&T::Record>,
        new: Option<&T::Record>,
        primary: &[u8],
    ) -> Result<(), Error> {
        for index in self.catalog.declaration::<T>()?.indexes {
            let membership = |row: &T::Record| T::index_key(index, row);
            let previous = old.map(membership).transpose()?.flatten();
            let next = new.map(membership).transpose()?.flatten();
            if previous.is_none() && next.is_none() {
                continue;
            }
            let unchanged = previous == next;
            let mut table = self.transaction.open_table(definition(index.name))?;
            if let Some(key) = &previous {
                let storage_key = index_storage_key(index, key, primary);
                let existing = if unchanged {
                    table.get(storage_key.as_slice())?
                } else {
                    table.remove(storage_key.as_slice())?
                };
                if existing.is_none_or(|value| value.value() != primary) {
                    return Err(Error::Incompatible("missing or inconsistent index entry"));
                }
            }
            if !unchanged && let Some(key) = &next {
                let storage_key = index_storage_key(index, key, primary);
                if index.unique
                    && table
                        .get(storage_key.as_slice())?
                        .is_some_and(|existing| existing.value() != primary)
                {
                    return Err(Error::UniqueViolation { index: index.name });
                }
                table.insert(storage_key.as_slice(), primary)?;
            }
            if matches!(
                (T::NAME, index.name),
                (
                    crate::session::MessageTable::NAME,
                    "session_message_session_seq_idx"
                ) | (
                    crate::session::PendingTable::NAME,
                    collection::PENDING_ORDER
                ) | (
                    crate::session::DiagnosticMessageTable::NAME,
                    "session_diagnostic_message_compaction_idx"
                        | "session_diagnostic_message_skill_idx"
                ) | (
                    crate::resources::RequestTable::NAME,
                    "session_provider_request_session_request_idx"
                ) | (
                    crate::resources::DiagnosticRequestTable::NAME,
                    "session_diagnostic_request_step_idx"
                )
            ) {
                if let Some(key) = previous {
                    self.changed_keys.push((index.name, key));
                }
                if !unchanged && let Some(key) = next {
                    self.changed_keys.push((index.name, key));
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn index_storage_key(index: &IndexDefinition, key: &[u8], primary: &[u8]) -> Vec<u8> {
    if index.unique {
        return key.to_vec();
    }
    tuple_key(&[KeyPart::Bytes(key), KeyPart::Bytes(primary)])
}

fn indexed_record<T: TableSpec>(
    index: &IndexDefinition,
    cursor: &IndexCursor,
    value: Option<&[u8]>,
) -> Result<T::Record, Error> {
    let value = value.ok_or(Error::Incompatible("dangling index entry"))?;
    let record = decode_record::<T>(&cursor.primary_key, value)?;
    if T::index_key(index, &record)?.as_deref() != Some(&cursor.logical_key[..]) {
        return Err(Error::Incompatible("stale or inconsistent index entry"));
    }
    Ok(record)
}

fn one_item<R>(record: Result<R, Error>) -> Result<Result<R, Error>, Error> {
    match record {
        Err(error) if error.stops_start() => Err(error),
        record => Ok(record),
    }
}

fn decode_record<T: TableSpec>(key: &[u8], bytes: &[u8]) -> Result<T::Record, Error> {
    let record = T::decode(bytes)?;
    if T::primary_key(&record) != key {
        return Err(Error::Incompatible("record primary identity mismatch"));
    }
    Ok(record)
}

#[derive(Default)]
struct ProjectionReads {
    active: Mutex<usize>,
    drained: Condvar,
}

struct ProjectionPermit(Arc<ProjectionReads>);

impl Drop for ProjectionPermit {
    fn drop(&mut self) {
        let mut active = self.0.active.lock().unwrap_or_else(|e| e.into_inner());
        *active -= 1;
        if *active == 0 {
            self.0.drained.notify_one();
        }
    }
}

struct SnapshotPermit(Arc<AtomicUsize>);
impl Drop for SnapshotPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SnapshotView {
    epoch: u64,
    stamp: Arc<Stamp>,
    versions: Vec<u64>,
    analytics_privacy: u64,
    analytics_revocation: u64,
    usage_structure: u64,
    projection_position: u64,
}

#[derive(Clone, Debug)]
pub struct AnalyticsPrivacyFence {
    stamp: Arc<Stamp>,
    generation: u64,
}

impl SnapshotView {
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.epoch == other.epoch && Arc::ptr_eq(&self.stamp, &other.stamp)
    }

    pub(crate) fn same_reads(&self, other: &Self, reads: &BTreeSet<&'static str>) -> bool {
        self.same(other)
            || (Arc::ptr_eq(&self.stamp, &other.stamp)
                && reads.iter().all(|name| {
                    self.stamp
                        .tables
                        .index(name)
                        .is_some_and(|index| self.versions[index] == other.versions[index])
                }))
    }
}

#[derive(Clone, Debug)]
pub struct Versions {
    view: SnapshotView,
    tables: BTreeSet<&'static str>,
}

impl Versions {
    pub(crate) fn same_usage_inputs(&self, next: &Self) -> bool {
        self.same_usage_sources(next, true)
    }

    pub(crate) fn same_accounting_inputs(&self, next: &Self) -> bool {
        self.same_usage_sources(next, false)
    }

    fn same_usage_sources(&self, next: &Self, reuse_aggregates: bool) -> bool {
        if self.view.usage_structure != next.view.usage_structure
            || self.tables != next.tables
            || !self.tables.contains(crate::session::SessionTable::NAME)
        {
            return false;
        }
        let mut inputs = self.tables.clone();
        inputs.remove(crate::analytics::facts::CursorTable::NAME);
        if reuse_aggregates {
            inputs.remove(crate::session::SessionTable::NAME);
        } else {
            inputs.remove(crate::session::PendingTable::NAME);
        }
        inputs.insert(crate::session::MessageTable::NAME);
        self.view.same_reads(&next.view, &inputs)
    }

    pub(crate) fn exclude<T: TableSpec>(&mut self) {
        self.tables.remove(T::NAME);
    }

    pub fn current(&self, snapshot: &Snapshot) -> bool {
        snapshot
            .view
            .as_ref()
            .is_some_and(|view| self.view.same_reads(view, &self.tables))
    }
}

pub struct Snapshot {
    deleting: Option<Arc<Deleting>>,
    pub(crate) usage_validated: bool,
    usage_coverage: OnceLock<bool>,
    pub(crate) read: Arc<ReadTransaction>,
    _permit: SnapshotPermit,
    _database: Arc<Database>,
    projection: Option<ProjectionPermit>,
    catalog: Catalog,
    view: Option<SnapshotView>,
    reads: Mutex<BTreeSet<&'static str>>,
    budget: Option<Arc<ReadBudget>>,
}

pub struct SnapshotStatement<'a> {
    snapshot: &'a Snapshot,
    budget: ReadBudget,
}

impl SnapshotStatement<'_> {
    pub fn get<T: TableSpec>(&self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        self.snapshot.get_with_budget::<T>(key, Some(&self.budget))
    }

    pub fn scan<T: TableSpec>(
        &self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        self.snapshot.scan_with_budget::<T>(
            lower,
            upper,
            IndexOrder::Ascending,
            limit,
            Some(&self.budget),
        )
    }
}

impl Snapshot {
    fn materialize<T: TableSpec>(
        &self,
        mut record: T::Record,
        budget: Option<&ReadBudget>,
    ) -> Result<T::Record, Error> {
        coverage::restore::<T>(&mut record, |key| {
            if self.usage_coverage.get().is_none() {
                if let Some(budget) = budget {
                    budget.reserve()?;
                }
                let present = coverage::has_entries(&self.read)?;
                if present && let Some(budget) = budget {
                    budget.observe("storage_metadata");
                }
                let _ = self.usage_coverage.set(present);
            }
            if self.usage_coverage.get() == Some(&false) {
                return Ok(None);
            }
            if let Some(budget) = budget {
                budget.reserve()?;
            }
            Ok(self
                .read
                .open_table(definition("storage_metadata"))?
                .get(key)?
                .map(|value| {
                    if let Some(budget) = budget {
                        budget.observe("storage_metadata");
                    }
                    value.value().to_vec()
                }))
        })?;
        tool_result::read::<T>(self.catalog, record, |k| {
            self.get_with_budget::<crate::resources::KvTable>(k, budget)
        })
    }
    pub fn read_statement(&self, limit: usize) -> SnapshotStatement<'_> {
        SnapshotStatement {
            snapshot: self,
            budget: ReadBudget {
                limit,
                parent: self.budget.clone(),
                usage: Mutex::new(ReadUsage::default()),
            },
        }
    }

    pub(crate) fn view(&self) -> Option<&SnapshotView> {
        self.view.as_ref()
    }

    pub fn table_version<T: TableSpec>(&self) -> Option<u64> {
        if let Some(view) = &self.view {
            return view
                .stamp
                .tables
                .index(T::NAME)
                .map(|index| view.versions[index]);
        }
        let change = self.deleting.as_ref()?;
        self.projection_position_for(&[T::NAME])?;
        self.catalog
            .tables()
            .iter()
            .position(|table| table.name == T::NAME)
            .map(|index| change.versions[index])
    }

    pub fn projection_position_for(&self, tables: &[&str]) -> Option<u64> {
        self.projection_position().or_else(|| {
            let change = self.deleting.as_ref()?;
            (!tables.is_empty()
                && !change.tables.is_empty()
                && tables.iter().all(|name| !change.tables.contains(name)))
            .then_some(change.position)
        })
    }

    pub fn projection_position(&self) -> Option<u64> {
        self.view.as_ref().map(|view| view.projection_position)
    }

    pub(crate) fn analytics_revocation(&self) -> Option<u64> {
        self.view.as_ref().map(|view| view.analytics_revocation)
    }

    pub fn analytics_privacy_fence(&self) -> Option<AnalyticsPrivacyFence> {
        let view = self.view.as_ref()?;
        Some(AnalyticsPrivacyFence {
            stamp: view.stamp.clone(),
            generation: view.analytics_privacy,
        })
    }

    pub fn versions(&self, tables: &[&'static str]) -> Option<Versions> {
        let view = self.view.clone()?;
        let mut reads = self.reads();
        reads.extend(tables);
        Some(Versions {
            view,
            tables: reads,
        })
    }

    pub(crate) fn reset_reads(&self) {
        self.reads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    pub(crate) fn reads(&self) -> BTreeSet<&'static str> {
        self.reads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn track<T: TableSpec>(&self) {
        self.reads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(T::NAME);
    }

    pub fn index_range<T: TableSpec>(
        &self,
        name: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<IndexEntry<T::Record>>, Error> {
        self.track::<T>();
        self.catalog.require::<T>()?;
        let index = index_definition::<T>(self.catalog, name)?;
        read_index_range::<T>(
            &self.read.open_table(definition(T::NAME))?,
            &self.read.open_table(definition(index.name))?,
            index,
            query,
            self.budget.as_deref(),
        )?
        .into_iter()
        .map(|entry| {
            Ok(IndexEntry {
                record: self.materialize::<T>(entry.record, self.budget.as_deref())?,
                cursor: entry.cursor,
            })
        })
        .collect()
    }

    pub fn index_cursors<T: TableSpec>(
        &self,
        name: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<IndexCursor>, Error> {
        self.track::<T>();
        self.catalog.require::<T>()?;
        let index = index_definition::<T>(self.catalog, name)?;
        let records = self.read.open_table(definition(T::NAME))?;
        let table = self.read.open_table(definition(index.name))?;
        let Some((lower, upper)) = index_range_bounds(index, &query) else {
            return Ok(Vec::new());
        };
        let mut range = table.range((
            lower.as_ref().map(Vec::as_slice),
            upper.as_ref().map(Vec::as_slice),
        ))?;
        std::iter::from_fn(|| {
            if let Some(budget) = &self.budget
                && let Err(error) = budget.reserve()
            {
                return Some(Err(error));
            }
            match query.order {
                IndexOrder::Ascending => range.next(),
                IndexOrder::Descending => range.next_back(),
            }
            .map(|entry| entry.map_err(Error::from))
        })
        .take(query.limit)
        .map(|entry| {
            let (storage_key, primary) = entry?;
            if let Some(budget) = &self.budget {
                budget.observe(index.name);
                budget.reserve()?;
            }
            let record = records.get(primary.value())?;
            if record.is_none() {
                return Err(Error::Incompatible("dangling index entry"));
            }
            if let Some(budget) = &self.budget {
                budget.observe(T::NAME);
            }
            index_cursor(index, storage_key.value(), primary.value())
        })
        .collect()
    }

    pub fn get<T: TableSpec>(&self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        self.get_with_budget::<T>(key, self.budget.as_deref())
    }

    fn get_with_budget<T: TableSpec>(
        &self,
        key: &[u8],
        budget: Option<&ReadBudget>,
    ) -> Result<Option<T::Record>, Error> {
        self.track::<T>();
        self.catalog.require::<T>()?;
        if let Some(budget) = budget {
            budget.reserve()?;
        }
        self.read
            .open_table(definition(T::NAME))?
            .get(key)?
            .map(|value| {
                if let Some(budget) = budget {
                    budget.observe(T::NAME);
                }
                self.materialize::<T>(decode_record::<T>(key, value.value())?, budget)
            })
            .transpose()
    }

    pub fn scan<T: TableSpec>(
        &self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        self.scan_ordered::<T>(lower, upper, IndexOrder::Ascending, limit)
    }

    pub fn scan_ordered<T: TableSpec>(
        &self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        self.scan_with_budget::<T>(lower, upper, order, limit, self.budget.as_deref())
    }

    fn scan_with_budget<T: TableSpec>(
        &self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        order: IndexOrder,
        limit: usize,
        budget: Option<&ReadBudget>,
    ) -> Result<Vec<T::Record>, Error> {
        self.track::<T>();
        self.catalog.require::<T>()?;
        let table = self.read.open_table(definition(T::NAME))?;
        let mut range = table.range((lower, upper))?;
        std::iter::from_fn(|| {
            if let Some(budget) = budget
                && let Err(error) = budget.reserve()
            {
                return Some(Err(error));
            }
            match order {
                IndexOrder::Ascending => range.next(),
                IndexOrder::Descending => range.next_back(),
            }
            .map(|entry| entry.map_err(Error::from))
        })
        .take(limit)
        .map(|entry| {
            let (key, value) = entry?;
            if let Some(budget) = budget {
                budget.observe(T::NAME);
            }
            self.materialize::<T>(decode_record::<T>(key.value(), value.value())?, budget)
        })
        .collect()
    }

    #[allow(clippy::type_complexity)]
    pub fn scan_each<T: TableSpec>(
        &self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Result<T::Record, Error>)>, Error> {
        self.scan_each_ordered::<T>(lower, upper, IndexOrder::Ascending, limit)
    }

    #[allow(clippy::type_complexity)]
    pub fn scan_each_ordered<T: TableSpec>(
        &self,
        lower: Bound<&[u8]>,
        upper: Bound<&[u8]>,
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Result<T::Record, Error>)>, Error> {
        self.track::<T>();
        self.catalog.require::<T>()?;
        let budget = self.budget.as_deref();
        let table = self.read.open_table(definition(T::NAME))?;
        let mut range = table.range((lower, upper))?;
        let mut rows = Vec::new();
        while rows.len() < limit {
            if let Some(budget) = budget {
                budget.reserve()?;
            }
            let Some(entry) = (match order {
                IndexOrder::Ascending => range.next(),
                IndexOrder::Descending => range.next_back(),
            }) else {
                break;
            };
            let (key, value) = entry?;
            if let Some(budget) = budget {
                budget.observe(T::NAME);
            }
            let record = decode_record::<T>(key.value(), value.value())
                .and_then(|record| self.materialize::<T>(record, budget));
            rows.push((key.value().to_vec(), one_item(record)?));
        }
        Ok(rows)
    }

    #[allow(clippy::type_complexity)]
    pub fn index_range_each<T: TableSpec>(
        &self,
        name: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<(IndexCursor, Result<T::Record, Error>)>, Error> {
        let mut rows = Vec::new();
        self.index_range_visit::<T>(name, query, |cursor, record| {
            rows.push((cursor, record));
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(rows)
    }

    /// Reads one row at a time, so that a caller holds only what it keeps.
    pub fn index_range_visit<T: TableSpec>(
        &self,
        name: &str,
        query: IndexQuery<'_>,
        mut visit: impl FnMut(IndexCursor, Result<T::Record, Error>) -> Result<ControlFlow<()>, Error>,
    ) -> Result<(), Error> {
        self.track::<T>();
        self.catalog.require::<T>()?;
        let index = index_definition::<T>(self.catalog, name)?;
        let budget = self.budget.as_deref();
        let records = self.read.open_table(definition(T::NAME))?;
        let table = self.read.open_table(definition(index.name))?;
        let Some((lower, upper)) = index_range_bounds(index, &query) else {
            return Ok(());
        };
        let mut range = table.range((
            lower.as_ref().map(Vec::as_slice),
            upper.as_ref().map(Vec::as_slice),
        ))?;
        for _ in 0..query.limit {
            if let Some(budget) = budget {
                budget.reserve()?;
            }
            let Some(entry) = (match query.order {
                IndexOrder::Ascending => range.next(),
                IndexOrder::Descending => range.next_back(),
            }) else {
                break;
            };
            let (storage_key, primary) = entry?;
            if let Some(budget) = budget {
                budget.observe(index.name);
                budget.reserve()?;
            }
            let cursor = index_cursor(index, storage_key.value(), primary.value())?;
            let value = records.get(primary.value())?;
            if value.is_some()
                && let Some(budget) = budget
            {
                budget.observe(T::NAME);
            }
            let record = indexed_record::<T>(index, &cursor, value.as_ref().map(|v| v.value()))
                .and_then(|record| self.materialize::<T>(record, budget));
            drop(value);
            if visit(cursor, one_item(record)?)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    pub fn index<T: TableSpec>(
        &self,
        name: &str,
        key: &[u8],
        after_primary: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        self.track::<T>();
        self.catalog.require::<T>()?;
        let index = index_definition::<T>(self.catalog, name)?;
        read_index::<T>(
            &self.read.open_table(definition(T::NAME))?,
            &self.read.open_table(definition(index.name))?,
            index,
            key,
            after_primary,
            limit,
            self.budget.as_deref(),
        )?
        .into_iter()
        .map(|r| self.materialize::<T>(r, self.budget.as_deref()))
        .collect()
    }
}

fn read_index<T: TableSpec>(
    records: &impl ReadableTable<&'static [u8], &'static [u8]>,
    table: &impl ReadableTable<&'static [u8], &'static [u8]>,
    index: &IndexDefinition,
    key: &[u8],
    after_primary: Option<&[u8]>,
    limit: usize,
    budget: Option<&ReadBudget>,
) -> Result<Vec<T::Record>, Error> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    if index.unique {
        if let Some(budget) = budget {
            budget.reserve()?;
        }
        let Some(primary) = table.get(key)? else {
            return Ok(Vec::new());
        };
        if let Some(budget) = budget {
            budget.observe(index.name);
        }
        if after_primary.is_some_and(|after| primary.value() <= after) {
            return Ok(Vec::new());
        }
        return Ok(vec![index_record::<T>(
            records,
            index,
            key,
            primary.value(),
            budget,
        )?]);
    }
    let prefix = tuple_key(&[KeyPart::Bytes(key)]);
    let mut end = prefix.clone();
    end.pop();
    end.push(1);
    let start = after_primary.map(|primary| index_storage_key(index, key, primary));
    let lower = start
        .as_ref()
        .map_or(Bound::Included(prefix.as_slice()), |start| {
            Bound::Excluded(start.as_slice())
        });
    let mut range = table.range((lower, Bound::Excluded(end.as_slice())))?;
    std::iter::from_fn(|| {
        if let Some(budget) = budget
            && let Err(error) = budget.reserve()
        {
            return Some(Err(error));
        }
        range.next().map(|entry| entry.map_err(Error::from))
    })
    .take(limit)
    .map(|entry| {
        let (storage_key, primary) = entry?;
        if let Some(budget) = budget {
            budget.observe(index.name);
        }
        if storage_key.value() != index_storage_key(index, key, primary.value()) {
            return Err(Error::Incompatible("index primary tiebreak mismatch"));
        }
        index_record::<T>(records, index, key, primary.value(), budget)
    })
    .collect()
}

fn read_index_range<T: TableSpec>(
    records: &impl ReadableTable<&'static [u8], &'static [u8]>,
    table: &impl ReadableTable<&'static [u8], &'static [u8]>,
    index: &IndexDefinition,
    query: IndexQuery<'_>,
    budget: Option<&ReadBudget>,
) -> Result<Vec<IndexEntry<T::Record>>, Error> {
    let Some((lower, upper)) = index_range_bounds(index, &query) else {
        return Ok(Vec::new());
    };
    let mut range = table.range((
        lower.as_ref().map(Vec::as_slice),
        upper.as_ref().map(Vec::as_slice),
    ))?;
    std::iter::from_fn(|| {
        if let Some(budget) = budget
            && let Err(error) = budget.reserve()
        {
            return Some(Err(error));
        }
        match query.order {
            IndexOrder::Ascending => range.next(),
            IndexOrder::Descending => range.next_back(),
        }
        .map(|entry| entry.map_err(Error::from))
    })
    .take(query.limit)
    .map(|entry| {
        let (storage_key, primary) = entry?;
        if let Some(budget) = budget {
            budget.observe(index.name);
            budget.reserve()?;
        }
        let value = records
            .get(primary.value())?
            .ok_or(Error::Incompatible("dangling index entry"))?;
        if let Some(budget) = budget {
            budget.observe(T::NAME);
        }
        let record = decode_record::<T>(primary.value(), value.value())?;
        let logical_key =
            T::index_key(index, &record)?.ok_or(Error::Incompatible("stale index entry"))?;
        if storage_key.value() != index_storage_key(index, &logical_key, primary.value()) {
            return Err(Error::Incompatible("stale or inconsistent index entry"));
        }
        Ok(IndexEntry {
            record,
            cursor: IndexCursor {
                logical_key,
                primary_key: primary.value().to_vec(),
            },
        })
    })
    .collect()
}

type IndexBounds = (Bound<Vec<u8>>, Bound<Vec<u8>>);

fn index_range_bounds(index: &IndexDefinition, query: &IndexQuery<'_>) -> Option<IndexBounds> {
    if query.limit == 0 {
        return None;
    }
    let mut lower = logical_bound(index, query.lower, false);
    let mut upper = logical_bound(index, query.upper, true);
    if let Some(prefix) = query.prefix {
        let prefix = if index.unique {
            prefix.to_vec()
        } else {
            let mut encoded = tuple_key(&[KeyPart::Bytes(prefix)]);
            encoded.truncate(encoded.len() - 2);
            encoded
        };
        upper = tighter_bound(
            upper,
            prefix_end(&prefix).map_or(Bound::Unbounded, Bound::Excluded),
            false,
        );
        lower = tighter_bound(lower, Bound::Included(prefix), true);
    }
    if let Some(cursor) = query.after {
        let cursor = Bound::Excluded(index_storage_key(
            index,
            &cursor.logical_key,
            &cursor.primary_key,
        ));
        match query.order {
            IndexOrder::Ascending => lower = tighter_bound(lower, cursor, true),
            IndexOrder::Descending => upper = tighter_bound(upper, cursor, false),
        }
    }
    if let (Bound::Included(lo) | Bound::Excluded(lo), Bound::Included(hi) | Bound::Excluded(hi)) =
        (&lower, &upper)
        && (lo > hi
            || (lo == hi
                && (!matches!(lower, Bound::Included(_)) || !matches!(upper, Bound::Included(_)))))
    {
        return None;
    }
    Some((lower, upper))
}

fn index_cursor(
    index: &IndexDefinition,
    storage_key: &[u8],
    primary: &[u8],
) -> Result<IndexCursor, Error> {
    let logical_key = if index.unique {
        storage_key.to_vec()
    } else {
        let mut bytes = storage_key
            .strip_prefix(&[3])
            .ok_or(Error::Incompatible("invalid index key"))?;
        let mut logical = Vec::new();
        loop {
            let Some((&byte, rest)) = bytes.split_first() else {
                return Err(Error::Incompatible("unterminated index key"));
            };
            bytes = rest;
            if byte != 0 {
                logical.push(byte);
                continue;
            }
            let Some((&escaped, rest)) = bytes.split_first() else {
                return Err(Error::Incompatible("unterminated index key"));
            };
            bytes = rest;
            match escaped {
                0 => break,
                255 => logical.push(0),
                _ => return Err(Error::Incompatible("invalid index key escape")),
            }
        }
        logical
    };
    if storage_key != index_storage_key(index, &logical_key, primary) {
        return Err(Error::Incompatible("index primary tiebreak mismatch"));
    }
    Ok(IndexCursor {
        logical_key,
        primary_key: primary.to_vec(),
    })
}

fn logical_bound(index: &IndexDefinition, bound: Bound<&[u8]>, upper: bool) -> Bound<Vec<u8>> {
    if index.unique {
        return bound.map(<[u8]>::to_vec);
    }
    let (key, included) = match bound {
        Bound::Included(key) => (key, true),
        Bound::Excluded(key) => (key, false),
        Bound::Unbounded => return Bound::Unbounded,
    };
    let start = tuple_key(&[KeyPart::Bytes(key)]);
    let key = if included == upper {
        prefix_end(&start).expect("terminated index group has a successor")
    } else {
        start
    };
    if upper {
        Bound::Excluded(key)
    } else {
        Bound::Included(key)
    }
}

fn prefix_end(prefix: &[u8]) -> Option<Vec<u8>> {
    let position = prefix.iter().rposition(|byte| *byte != u8::MAX)?;
    let mut end = prefix[..=position].to_vec();
    end[position] += 1;
    Some(end)
}

fn tighter_bound(left: Bound<Vec<u8>>, right: Bound<Vec<u8>>, lower: bool) -> Bound<Vec<u8>> {
    let (left_key, right_key) = match (&left, &right) {
        (Bound::Unbounded, _) => return right,
        (_, Bound::Unbounded) => return left,
        (
            Bound::Included(left) | Bound::Excluded(left),
            Bound::Included(right) | Bound::Excluded(right),
        ) => (left, right),
    };
    let take_left = if left_key == right_key {
        matches!(left, Bound::Excluded(_))
    } else if lower {
        left_key > right_key
    } else {
        left_key < right_key
    };
    if take_left { left } else { right }
}

fn index_record<T: TableSpec>(
    records: &impl ReadableTable<&'static [u8], &'static [u8]>,
    index: &IndexDefinition,
    key: &[u8],
    primary: &[u8],
    budget: Option<&ReadBudget>,
) -> Result<T::Record, Error> {
    if let Some(budget) = budget {
        budget.reserve()?;
    }
    let value = records
        .get(primary)?
        .ok_or(Error::Incompatible("dangling index entry"))?;
    if let Some(budget) = budget {
        budget.observe(T::NAME);
    }
    let record = decode_record::<T>(primary, value.value())?;
    if T::index_key(index, &record)?.as_deref() != Some(key) {
        return Err(Error::Incompatible("stale index entry"));
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::{Options, Store, WRITER_SHUTDOWN};
    use crate::catalog::definition;
    use crate::{Catalog, Error, IndexDefinition, Metadata, TableDeclaration, TableSpec};
    use redb::{Database, ReadableTable, StorageBackend};
    use std::fs::OpenOptions;
    use std::io;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    type SyncBarrier = Arc<std::sync::Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>>;

    #[derive(Debug)]
    struct SyncFault {
        file: redb::backends::FileBackend,
        syncs_until_error: Arc<AtomicUsize>,
        barrier: SyncBarrier,
    }

    impl StorageBackend for SyncFault {
        fn len(&self) -> Result<u64, redb::BackendError> {
            self.file.len()
        }
        fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), redb::BackendError> {
            self.file.read(offset, out)
        }
        fn set_len(&self, len: u64) -> Result<(), redb::BackendError> {
            self.file.set_len(len)
        }
        fn write(&self, offset: u64, data: &[u8]) -> Result<(), redb::BackendError> {
            self.file.write(offset, data)
        }
        fn close(&self) -> Result<(), redb::BackendError> {
            self.file.close()
        }
        fn sync_data(&self) -> Result<(), redb::BackendError> {
            self.file.sync_data()?;
            let barrier = self
                .barrier
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
            if let Some((reached, release)) = barrier {
                reached.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            if self
                .syncs_until_error
                .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                    left.checked_sub(1)
                })
                == Ok(1)
            {
                return Err(io::Error::other("injected post-fsync acknowledgement failure").into());
            }
            Ok(())
        }
    }

    #[test]
    fn isolation_typed_incident_writes_charge_one_projection_pass() {
        use crate::{
            model_incident::{Incident, IncidentTable},
            native::{self, DatabaseKind},
            session::Document,
        };
        use std::ops::Bound;
        let store = Store::disposable(
            Options::core(),
            native::catalog(DatabaseKind::Core),
            Metadata::new([63; 16], 1),
        )
        .unwrap();
        let (direct, typed) = store
            .submit(|tx| {
                let sample = |id: &str| Incident {
                    id: id.into(),
                    time_created: 1,
                    kind: "guardrail-escalated".into(),
                    provider_id: "local".into(),
                    model_id: id.into(),
                    variant: None,
                    profile: None,
                    agent: "build".into(),
                    project_id: "prj_test".into(),
                    session_id: "ses_test".into(),
                    request_id: Some("req_test".into()),
                    category: "ordinary".into(),
                    rule_ids: Document::new(ycoding_schema::JsonValue::Array(vec![])).unwrap(),
                    target: None,
                    decided_by: None,
                };
                let start = tx.remaining_work;
                tx.put::<IncidentTable>(&sample("inc_direct"))?;
                let after = tx.remaining_work;
                IncidentTable::put(tx, &sample("inc_typed"))?;
                Ok((start - after, after - tx.remaining_work))
            })
            .unwrap()
            .wait()
            .unwrap();
        fn count<T: TableSpec>(snapshot: &crate::Snapshot) -> usize {
            snapshot
                .scan::<T>(Bound::Unbounded, Bound::Unbounded, 5)
                .unwrap()
                .len()
        }
        let snapshot = store.snapshot().unwrap();
        assert_eq!(count::<crate::model_incident::PointTable>(&snapshot), 2);
        assert_eq!(count::<crate::model_incident::RollupTable>(&snapshot), 4);
        assert_eq!(count::<crate::model_incident::BucketTable>(&snapshot), 2);
        assert_eq!(
            count::<crate::model_incident::GuidanceRequestTable>(&snapshot),
            2
        );
        assert_eq!(
            typed, direct,
            "typed put repeated the engine's incident projection work"
        );
    }

    #[test]
    fn a_writer_busy_for_longer_than_five_seconds_still_stops_the_store_cleanly() {
        let store = disposable_store();
        let client = store.client();
        let (reached, started) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let receipt = client
            .submit(move |_| {
                reached.send(()).unwrap();
                Ok(held.recv_timeout(Duration::from_secs(7)).is_err())
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let began = std::time::Instant::now();
        let result = store.shutdown();
        let elapsed = began.elapsed();
        drop(release);
        eprintln!("store stop: {elapsed:?} {result:?}");
        assert!(result.is_ok(), "{result:?}");
        assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
        assert!(
            receipt
                .wait_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
        );
        assert!(matches!(client.snapshot(), Err(Error::Closed)));
    }

    #[test]
    fn writer_shutdown_bounds_a_claimed_operation_and_preserves_its_receipt() {
        let store = disposable_store();
        let client = store.client();
        let (reached, started) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let receipt = client
            .submit(move |_| {
                reached.send(()).unwrap();
                Ok(held.recv_timeout(Duration::from_secs(8)).is_ok())
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let result = store.shutdown_within(Duration::from_secs(5));
        let released = release.send(());
        assert!(
            matches!(
                result,
                Err(Error::Domain {
                    kind: "writer_shutdown_timeout",
                    ..
                })
            ),
            "{result:?}"
        );
        released.unwrap();
        assert!(matches!(client.snapshot(), Err(Error::Closed)));
        assert!(
            receipt
                .wait_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
        );
        let activity = &client.0.activity;
        let (state, _) = activity
            .finished
            .wait_timeout_while(
                activity.retirement.lock().unwrap(),
                Duration::from_secs(5),
                |state| !matches!(state, super::WriterRetirement::Finished),
            )
            .unwrap();
        assert!(matches!(*state, super::WriterRetirement::Finished));
        assert!(client.0.database.read().unwrap().is_none());
    }

    #[test]
    fn durable_commit_ack_failure_fences_queued_operations_without_replay() {
        assert_commit_fenced_after_sync(1, 1);
        assert_commit_fenced_after_sync(2, 2);
    }

    fn assert_commit_fenced_after_sync(sync: usize, expected_generation: u64) {
        let path = std::env::temp_dir().join(format!(
            "ycoding-store-sync-fault-{}-{sync}.redb",
            std::process::id()
        ));
        let syncs_until_error = Arc::new(AtomicUsize::new(0));
        let backend = SyncFault {
            file: redb::backends::FileBackend::new(
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .unwrap(),
            ),
            syncs_until_error: Arc::clone(&syncs_until_error),
            barrier: Arc::new(std::sync::Mutex::new(None)),
        };
        let options = Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 2,
            max_snapshots: 2,
        };
        let db = Database::builder()
            .set_cache_size(options.cache_bytes)
            .create_with_backend(backend)
            .unwrap();
        let store = Store::start(
            db,
            options,
            Catalog::EMPTY,
            Some(Metadata::new([9; 16], 1)),
            None,
        )
        .unwrap();
        let (reached, started) = mpsc::channel();
        let (release, barrier) = mpsc::channel();
        let receipt = store
            .submit_with_snapshot(move |tx| {
                tx.dirty = true; // Raw fault injection bypasses the typed write API.
                tx.transaction
                    .open_table(definition("storage_metadata"))?
                    .insert(b"generation".as_slice(), 2_u64.to_be_bytes().as_slice())?;
                reached.send(()).unwrap();
                barrier.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let executed = Arc::new(AtomicBool::new(false));
        let owned_executed = Arc::clone(&executed);
        let queued = store
            .submit(move |_| {
                owned_executed.store(true, Ordering::Release);
                Ok(())
            })
            .unwrap();
        syncs_until_error.store(sync, Ordering::Release);
        release.send(()).unwrap();
        assert!(matches!(receipt.wait(), Err(Error::CommitUncertain(_))));
        assert!(store.is_fenced());
        assert!(matches!(store.snapshot(), Err(Error::WriterFenced)));
        assert!(matches!(queued.wait(), Err(Error::WriterFenced)));
        assert!(!executed.load(Ordering::Acquire));
        assert!(matches!(store.submit(|_| Ok(())), Err(Error::WriterFenced)));
        store.shutdown().unwrap();
        let reopened = Store::open(&path, options, Catalog::EMPTY).unwrap();
        assert_eq!(reopened.metadata().generation, expected_generation);
        reopened.shutdown().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_submissions_settle_without_the_sync_a_write_requires() {
        let path = std::env::temp_dir().join(format!(
            "ycoding-store-empty-sync-{}.redb",
            std::process::id()
        ));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let syncs_until_error = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(std::sync::Mutex::new(None));
        let options = Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 2,
            max_snapshots: 2,
        };
        let db = Database::builder()
            .set_cache_size(options.cache_bytes)
            .create_with_backend(SyncFault {
                file: redb::backends::FileBackend::new(file),
                syncs_until_error: Arc::clone(&syncs_until_error),
                barrier: Arc::clone(&barrier),
            })
            .unwrap();
        let store = Store::start(
            db,
            options,
            STAMP_CATALOG,
            Some(Metadata::new([9; 16], 1)),
            None,
        )
        .unwrap();
        let writes_before = store.storage_metrics().unwrap().committed_writes;
        syncs_until_error.store(1, Ordering::Release);
        for _ in 0..2 {
            store.submit(|_| Ok(())).unwrap().wait().unwrap();
        }
        assert_eq!(syncs_until_error.load(Ordering::Acquire), 1);
        assert_eq!(
            store.storage_metrics().unwrap().committed_writes,
            writes_before
        );
        assert!(!store.is_fenced());

        assert!(matches!(
            store.submit(|tx| tx.put::<Stamp>(&1)).unwrap().wait(),
            Err(Error::CommitUncertain(_))
        ));
        assert!(store.is_fenced());
        store.shutdown().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_submission_preserves_quick_repair_allocator_state() {
        use redb::ReadableDatabase;

        let dir =
            std::env::temp_dir().join(format!("ycoding-store-quick-repair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("core.redb");
        let crash_copy = dir.join("crash-copy.redb");
        let store = Store::initialize(
            &path,
            Options::core(),
            STAMP_CATALOG,
            Metadata::new([10; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| tx.put::<Stamp>(&42))
            .unwrap()
            .wait()
            .unwrap();
        let writes = store.storage_metrics().unwrap().committed_writes;
        for _ in 0..3 {
            store.submit(|_| Ok(())).unwrap().wait().unwrap();
        }
        assert_eq!(store.storage_metrics().unwrap().committed_writes, writes);

        std::fs::copy(&path, &crash_copy).unwrap();
        let reopened = Database::builder()
            .set_repair_callback(redb::RepairSession::abort)
            .open(&crash_copy)
            .expect("empty submission must preserve quick-repair allocator state");
        let read = reopened.begin_read().unwrap();
        let table = read.open_table(definition(Stamp::NAME)).unwrap();
        assert_eq!(
            table
                .get(Stamp::primary_key(&42).as_slice())
                .unwrap()
                .unwrap()
                .value(),
            Stamp::encode(&42).unwrap().as_slice()
        );
        drop(table);
        drop(read);
        drop(reopened);

        store.shutdown().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shutdown_observers_run_before_join_and_at_late_registration() {
        let mut store = disposable_store();
        let client = store.client();
        let (entered, release, blocker) = hold_writer(&client);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let (notified, calls) = mpsc::channel();
        let join_thread = std::thread::current().id();
        let early = notified.clone();
        let _early_shutdown = client.observe_shutdown(move || {
            release.send(()).unwrap();
            early.send(std::thread::current().id()).unwrap();
        });
        assert!(calls.try_recv().is_err());
        store.join(WRITER_SHUTDOWN).unwrap();
        blocker.wait().unwrap();
        assert_eq!(calls.try_recv().unwrap(), join_thread);
        let _late_shutdown =
            client.observe_shutdown(move || notified.send(std::thread::current().id()).unwrap());
        assert_eq!(calls.try_recv().unwrap(), join_thread);
        drop(store);
        assert!(calls.try_recv().is_err());
    }

    #[test]
    fn critical_write_scope_resets_on_pending_and_unwind() {
        use super::{WRITE_PRIORITY, WritePriority::*, with_write_priority};
        use std::future::Future;
        let mut task = std::pin::pin!(with_write_priority(Decision, async {
            assert_eq!(WRITE_PRIORITY.get(), Decision);
            std::future::pending::<()>().await;
        }));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        assert_eq!(WRITE_PRIORITY.get(), Ordinary);
        Session.enter(|| {
            assert!(std::panic::catch_unwind(|| Decision.enter(|| panic!("probe"))).is_err());
            assert_eq!(WRITE_PRIORITY.get(), Session);
        });
        assert_eq!(WRITE_PRIORITY.get(), Ordinary);
    }

    #[test]
    fn critical_write_reserves_are_capped_and_share_unused_ordinary_space() {
        use super::WritePriority::{Decision, Session};
        let store = Store::disposable(
            Options {
                queue_capacity: 10,
                ..Options::core()
            },
            STAMP_CATALOG,
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let (entered, release, blocker) = hold_writer(&client);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let mut receipts = Vec::new();
        for _ in 0..10 {
            receipts.push(client.submit(|_| Ok(())).unwrap());
        }
        assert!(matches!(client.submit(|_| Ok(())), Err(Error::QueueFull)));
        Session.enter(|| {
            for _ in 0..8 {
                receipts.push(client.submit(|_| Ok(())).unwrap());
            }
            assert!(matches!(client.submit(|_| Ok(())), Err(Error::QueueFull)));
        });
        Decision.enter(|| {
            for _ in 0..8 {
                receipts.push(client.submit(|_| Ok(())).unwrap());
            }
            for _ in 0..10 {
                receipts.push(client.submit_background(|_| Ok(())).unwrap());
            }
            assert!(matches!(
                client.submit_background(|_| Ok(())),
                Err(Error::QueueFull)
            ));
        });
        release.send(()).unwrap();
        blocker.wait().unwrap();
        for receipt in receipts {
            receipt.wait().unwrap();
        }
        store.shutdown().unwrap();
    }

    #[test]
    fn critical_write_admission_preserves_writer_order_and_bounds() {
        let store = Store::disposable(
            Options {
                queue_capacity: 1,
                ..Options::core()
            },
            STAMP_CATALOG,
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let (entered, release, blocker) = hold_writer(&client);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let ordinary = client
            .submit(|tx| {
                tx.put::<Stamp>(&1)?;
                Ok((
                    tx.get::<Stamp>(&2_u64.to_be_bytes())?,
                    tx.get::<Stamp>(&3_u64.to_be_bytes())?,
                ))
            })
            .unwrap();
        use super::WritePriority::{Decision, Session};
        let model = Session.enter(|| {
            client.submit(|tx| {
                tx.put::<Stamp>(&2)?;
                tx.get::<Stamp>(&3_u64.to_be_bytes())
            })
        });
        assert!(matches!(
            Session.enter(|| client.submit(|_| Ok(()))),
            Err(Error::QueueFull)
        ));
        let decision = Decision.enter(|| client.submit(|tx| tx.put::<Stamp>(&3)));
        let overflow = client.submit(|_| Ok(()));
        release.send(()).unwrap();
        blocker.wait().unwrap();
        decision.expect("decision reserve").wait().unwrap();
        assert_eq!(model.expect("session reserve").wait().unwrap(), Some(3));
        assert_eq!(ordinary.wait().unwrap(), (Some(2), Some(3)));
        assert!(matches!(overflow, Err(Error::QueueFull)));
        store.shutdown().unwrap();
    }

    #[test]
    fn priority_lanes_have_independent_capacity_and_drain_fairly_on_shutdown() {
        let store = Store::disposable(
            Options {
                queue_capacity: 10,
                ..Options::core()
            },
            STAMP_CATALOG,
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let (entered, release, blocker) = hold_writer(&client);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let (send, order) = mpsc::channel();
        let mut receipts = Vec::new();
        for i in 10..20 {
            let send = send.clone();
            receipts.push(
                client
                    .submit_background(move |_| {
                        send.send(i).unwrap();
                        Ok(())
                    })
                    .unwrap(),
            );
        }
        assert!(matches!(
            client.submit_background(|_| Ok(())),
            Err(Error::QueueFull)
        ));
        for i in 0..10 {
            let send = send.clone();
            receipts.push(
                client
                    .submit(move |_| {
                        send.send(i).unwrap();
                        Ok(())
                    })
                    .unwrap(),
            );
        }
        assert!(matches!(client.submit(|_| Ok(())), Err(Error::QueueFull)));
        release.send(()).unwrap();
        store.shutdown().unwrap();
        blocker.wait().unwrap();
        for receipt in receipts {
            receipt.wait().unwrap();
        }
        assert_eq!(
            order.try_iter().collect::<Vec<_>>(),
            [
                0, 1, 2, 3, 4, 5, 6, 7, 10, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19
            ]
        );
        assert!(matches!(
            client.submit_background(|_| Ok(())),
            Err(Error::Closed)
        ));
    }

    fn hold_writer(
        client: &super::Client,
    ) -> (mpsc::Receiver<()>, mpsc::Sender<()>, super::Receipt<()>) {
        let (entered, started) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let receipt = client
            .submit(move |_| {
                entered.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            })
            .unwrap();
        (started, release, receipt)
    }

    #[test]
    fn projection_wakes_distinguish_checkpoint_owners_and_backfill() {
        use crate::analytics::facts::{self, Backfill, BackfillTable, CursorTable};
        let store = Store::disposable(
            Options::core(),
            crate::native::catalog(crate::native::DatabaseKind::Core),
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        let (send, receive) = mpsc::channel();
        let _projection = store
            .client()
            .observe_projections(move |_, keys, _, _| send.send(keys.to_vec()).is_ok());
        store
            .submit(|tx| {
                facts::advance(tx, "fixture", 0)?;
                tx.put::<BackfillTable>(&Backfill::default())
            })
            .unwrap()
            .wait()
            .unwrap();
        let keys = receive.try_recv().unwrap();
        assert!(keys.contains(&(
            CursorTable::NAME,
            crate::tuple_key(&[crate::KeyPart::String(&"fixture".into())])
        )));
        assert!(keys.contains(&(BackfillTable::NAME, vec![])));
        store
            .submit(|tx| {
                facts::rewind(tx, "fixture")?;
                tx.delete::<BackfillTable>(&[])
            })
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(receive.try_recv().unwrap(), keys);
        store.shutdown().unwrap();
    }

    #[test]
    fn group_commit_isolates_errors_and_flushes_before_publication() {
        assert_group_commit(false);
        assert_group_commit(true);
    }

    #[test]
    fn clean_snapshot_request_ends_the_group_before_later_writes() {
        let store = disposable_store();
        let (entered, release, blocker) = hold_writer(&store);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let first = store.submit(|tx| tx.put::<Stamp>(&1)).unwrap();
        let boundary = store.submit_with_snapshot(|_| Ok(())).unwrap();
        let later = store.submit(|tx| tx.put::<Stamp>(&2)).unwrap();
        release.send(()).unwrap();
        blocker.wait().unwrap();
        let ((), snapshot) = boundary.wait().unwrap();
        first.wait().unwrap();
        later.wait().unwrap();
        assert!(snapshot.view().is_some());
        assert_eq!(
            snapshot.get::<Stamp>(&Stamp::primary_key(&1)).unwrap(),
            Some(1)
        );
        assert_eq!(
            snapshot.get::<Stamp>(&Stamp::primary_key(&2)).unwrap(),
            None
        );
    }

    #[test]
    fn panic_fences_pending_writes_and_wakes_shutdown_observers() {
        let store = disposable_store();
        let observed = Arc::new(AtomicBool::new(false));
        let commits = Arc::clone(&observed);
        let _commits = store.observe_commits(move |_| {
            commits.store(true, Ordering::Release);
            true
        });
        let (fenced, notification) = mpsc::channel();
        let _shutdown =
            store.observe_shutdown(move || fenced.send(std::thread::current().id()).unwrap());
        let (entered, release, blocker) = hold_writer(&store);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let first = store.submit(|tx| tx.put::<Stamp>(&1)).unwrap();
        let failing = store
            .submit(|_| -> Result<(), Error> { panic!("test write panic") })
            .unwrap();
        let last = store.submit(|tx| tx.put::<Stamp>(&2)).unwrap();
        release.send(()).unwrap();
        blocker.wait().unwrap();
        assert!(matches!(failing.wait(), Err(Error::WriterPanicked)));
        assert!(matches!(first.wait(), Err(Error::WriterFenced)));
        assert!(matches!(last.wait(), Err(Error::WriterFenced)));
        assert!(!observed.load(Ordering::Acquire));
        assert!(store.is_fenced());
        assert_eq!(notification.try_recv().unwrap(), store.client.0.writer);
        store.shutdown().unwrap();
        assert!(notification.try_recv().is_err());
    }

    fn assert_group_commit(clean_tail: bool) {
        let path = std::env::temp_dir().join(format!(
            "ycoding-store-group-{}-{clean_tail}.redb",
            std::process::id()
        ));
        let crash_copy = path.with_extension("copy");
        let syncs_until_error = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(std::sync::Mutex::new(None));
        let options = Options::core();
        let database = Database::builder()
            .set_cache_size(options.cache_bytes)
            .create_with_backend(SyncFault {
                file: redb::backends::FileBackend::new(
                    OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create_new(true)
                        .open(&path)
                        .unwrap(),
                ),
                syncs_until_error: Arc::clone(&syncs_until_error),
                barrier: Arc::clone(&barrier),
            })
            .unwrap();
        let store = Store::start(
            database,
            options,
            STAMP_CATALOG,
            Some(Metadata::new([9; 16], 1)),
            None,
        )
        .unwrap();
        store
            .submit(|tx| {
                for key in 100..132_u64 {
                    tx.put::<Stamp>(&key)?;
                    tx.put::<Other>(&key)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        store
            .submit(|tx| {
                for key in 100..132_u64 {
                    tx.delete::<Stamp>(&Stamp::primary_key(&key))?;
                    tx.delete::<Other>(&Other::primary_key(&key))?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let baseline_writes = store.storage_metrics().unwrap().committed_writes;
        let trace = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = Arc::clone(&trace);
        let positions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_positions = Arc::clone(&positions);
        let observed_client = store.client().downgrade();
        let baseline_position = store.snapshot().unwrap().projection_position().unwrap();
        let _projection = store.observe_projections(move |changed, _, _, position| {
            observed_positions.lock().unwrap().push((
                position,
                observed_client
                    .upgrade()
                    .unwrap()
                    .snapshot()
                    .unwrap()
                    .projection_position(),
            ));
            observed.lock().unwrap().push(changed.to_vec());
            true
        });
        let (entered, release, blocker) = hold_writer(&store);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let owned = Arc::clone(&trace);
        let first = store
            .submit_owned(
                |tx| {
                    tx.put::<Stamp>(&1)?;
                    tx.put::<Stamp>(&2)
                },
                move |result| {
                    assert!(result.is_ok());
                    owned.lock().unwrap().push(vec!["first receipt"]);
                },
            )
            .unwrap();
        let rejected = store
            .submit(|tx| {
                tx.put::<Stamp>(&3)?;
                Err::<(), _>(Error::Rejected("test rollback"))
            })
            .unwrap();
        let owned = Arc::clone(&trace);
        let last = store
            .submit_owned(
                |tx| tx.put::<Other>(&4),
                move |result| {
                    assert!(result.is_ok());
                    owned.lock().unwrap().push(vec!["last receipt"]);
                },
            )
            .unwrap();
        let clean = clean_tail.then(|| {
            store
                .submit(|tx| tx.get::<Other>(&Other::primary_key(&4)))
                .unwrap()
        });
        let (reached, flushing) = mpsc::channel();
        let (resume, held) = mpsc::channel();
        *barrier.lock().unwrap() = Some((reached, held));
        syncs_until_error.store(3, Ordering::Release);
        release.send(()).unwrap();
        blocker.wait().unwrap();
        flushing.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(trace.lock().unwrap().is_empty());
        assert!(store.snapshot().unwrap().projection_position().is_none());
        assert!(matches!(
            rejected.wait_timeout(Duration::ZERO),
            Some(Err(Error::Rejected("test rollback")))
        ));
        let ordinary = store
            .snapshot()
            .unwrap()
            .get::<Stamp>(&Stamp::primary_key(&1))
            .unwrap();
        let projected = store.client().projection_snapshot().unwrap();
        assert_eq!(projected.projection_position(), Some(baseline_position));
        assert_eq!(
            projected.get::<Stamp>(&Stamp::primary_key(&1)).unwrap(),
            None
        );
        drop(projected);
        let during = store.client().transcript_snapshot().unwrap();
        let visible = during.get::<Stamp>(&Stamp::primary_key(&1)).unwrap();
        let position = during.projection_position();
        drop(during);
        resume.send(()).unwrap();
        assert_eq!(ordinary, None, "unflushed group leaked into a store read");
        assert_eq!(visible, None, "unflushed group leaked into the transcript");
        assert_eq!(position, Some(baseline_position));

        first.wait().unwrap();
        last.wait().unwrap();
        if let Some(clean) = clean {
            assert_eq!(clean.wait().unwrap(), Some(4));
        }
        assert_eq!(
            *trace.lock().unwrap(),
            [
                vec![Stamp::NAME],
                vec!["first receipt"],
                vec![Other::NAME],
                vec!["last receipt"]
            ]
        );
        let final_position = store.snapshot().unwrap().projection_position().unwrap();
        assert_eq!(final_position, baseline_position + 2);
        assert_eq!(
            *positions.lock().unwrap(),
            vec![
                (baseline_position + 1, Some(final_position)),
                (final_position, Some(final_position))
            ]
        );
        assert_eq!(syncs_until_error.swap(0, Ordering::AcqRel), 1);
        assert_eq!(
            store.storage_metrics().unwrap().committed_writes - baseline_writes,
            2
        );
        std::fs::copy(&path, &crash_copy).unwrap();
        let reopened = Database::builder()
            .set_repair_callback(redb::RepairSession::abort)
            .open(&crash_copy)
            .unwrap();
        let reopened = Store::start(reopened, options, STAMP_CATALOG, None, None).unwrap();
        let view = reopened.snapshot().unwrap();
        assert_eq!(view.get::<Stamp>(&Stamp::primary_key(&1)).unwrap(), Some(1));
        assert_eq!(view.get::<Stamp>(&Stamp::primary_key(&2)).unwrap(), Some(2));
        assert_eq!(view.get::<Stamp>(&Stamp::primary_key(&3)).unwrap(), None);
        assert_eq!(view.get::<Other>(&Other::primary_key(&4)).unwrap(), Some(4));
        drop(view);
        reopened.shutdown().unwrap();
        store.shutdown().unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(crash_copy).unwrap();
    }

    struct Stamp;
    impl TableSpec for Stamp {
        type Record = u64;
        const NAME: &'static str = "test_stamp";
        const INDEXES: &'static [IndexDefinition] =
            &[IndexDefinition::secondary("test_stamp_value_idx")];
        fn primary_key(row: &u64) -> Vec<u8> {
            row.to_be_bytes().to_vec()
        }
        fn encode(row: &u64) -> Result<Vec<u8>, Error> {
            Ok(row.to_be_bytes().to_vec())
        }
        fn decode(bytes: &[u8]) -> Result<u64, Error> {
            if bytes.len() != 8 {
                return Err(Error::Rejected("stamp codec"));
            }
            Ok(u64::from_be_bytes(bytes.try_into().unwrap()))
        }
        fn index_key(index: &IndexDefinition, row: &u64) -> Result<Option<Vec<u8>>, Error> {
            if index.name != "test_stamp_value_idx" {
                return Err(Error::UnregisteredIndex);
            }
            Ok(Some(row.to_be_bytes().to_vec()))
        }
    }
    struct Other;
    impl TableSpec for Other {
        type Record = u64;
        const NAME: &'static str = "test_other";
        const INDEXES: &'static [IndexDefinition] = &[];
        fn primary_key(row: &u64) -> Vec<u8> {
            row.to_be_bytes().to_vec()
        }
        fn encode(row: &u64) -> Result<Vec<u8>, Error> {
            Ok(row.to_be_bytes().to_vec())
        }
        fn decode(bytes: &[u8]) -> Result<u64, Error> {
            if bytes.len() != 8 {
                return Err(Error::Rejected("other codec"));
            }
            Ok(u64::from_be_bytes(bytes.try_into().unwrap()))
        }
        fn index_key(_: &IndexDefinition, _: &u64) -> Result<Option<Vec<u8>>, Error> {
            Err(Error::UnregisteredIndex)
        }
    }
    const STAMP_CATALOG: Catalog = Catalog::new(
        1,
        &[
            TableDeclaration::of::<Stamp>(),
            TableDeclaration::of::<Other>(),
        ],
    );

    fn disposable_store() -> Store {
        Store::disposable(
            Options {
                cache_bytes: 1024 * 1024,
                queue_capacity: 4,
                max_snapshots: 8,
            },
            STAMP_CATALOG,
            Metadata::new([7; 16], 1),
        )
        .unwrap()
    }

    #[test]
    fn snapshot_statements_bound_each_page_and_keep_the_same_snapshot_and_parent_limit() {
        use std::ops::Bound;

        let store = disposable_store();
        store
            .submit(|tx| tx.put::<Stamp>(&1))
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        store
            .submit(|tx| tx.put::<Stamp>(&2))
            .unwrap()
            .wait()
            .unwrap();
        for _ in 0..2 {
            let statement = snapshot.read_statement(1);
            assert_eq!(
                statement.get::<Stamp>(&1_u64.to_be_bytes()).unwrap(),
                Some(1)
            );
            assert!(matches!(
                statement.get::<Stamp>(&2_u64.to_be_bytes()),
                Err(Error::Rejected(
                    "read statement exceeds stored-row work limit"
                ))
            ));
        }
        assert_eq!(
            snapshot
                .read_statement(2)
                .scan::<Stamp>(Bound::Unbounded, Bound::Unbounded, 2)
                .unwrap(),
            vec![1]
        );
        let parent = store.read_statement(1);
        let snapshot = parent.client().snapshot().unwrap();
        assert_eq!(
            snapshot
                .read_statement(1)
                .get::<Stamp>(&1_u64.to_be_bytes())
                .unwrap(),
            Some(1)
        );
        assert!(matches!(
            snapshot
                .read_statement(1)
                .get::<Stamp>(&2_u64.to_be_bytes()),
            Err(Error::Rejected(
                "read statement exceeds stored-row work limit"
            ))
        ));
        assert_eq!(parent.usage().work, 1);
    }

    #[test]
    fn read_statement_keeps_one_bound_across_128_row_pages_and_snapshots() {
        use std::ops::Bound;
        let store = disposable_store();
        store
            .submit(|tx| {
                for row in 0..10_001 {
                    tx.put::<Stamp>(&row)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let statement = store.read_statement(10_000);
        let mut after = None;
        for _ in 0..78 {
            let snapshot = statement.client().snapshot().unwrap();
            let rows = snapshot
                .scan::<Stamp>(
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    128,
                )
                .unwrap();
            assert_eq!(rows.len(), 128);
            after = rows.last().map(Stamp::primary_key);
        }
        let snapshot = statement.client().snapshot().unwrap();
        assert_eq!(
            snapshot
                .scan::<Stamp>(
                    Bound::Excluded(after.as_deref().unwrap()),
                    Bound::Unbounded,
                    16,
                )
                .unwrap()
                .len(),
            16
        );
        assert!(matches!(
            snapshot.get::<Stamp>(&10_000_u64.to_be_bytes()),
            Err(Error::Rejected(
                "read statement exceeds stored-row work limit"
            ))
        ));
        let usage = statement.usage();
        assert_eq!((usage.work, usage.rows), (10_000, 10_000));
        assert_eq!(
            usage.tables,
            std::collections::BTreeMap::from([(Stamp::NAME, 10_000)])
        );
        assert_eq!(
            store
                .snapshot()
                .unwrap()
                .scan::<Stamp>(Bound::Unbounded, Bound::Unbounded, 10_001)
                .unwrap()
                .len(),
            10_001
        );
    }

    #[test]
    fn read_statement_counts_physical_index_rows_before_output_filtering() {
        use super::{IndexOrder, IndexQuery};
        use std::ops::Bound;
        let store = disposable_store();
        store
            .submit(|tx| tx.put::<Stamp>(&42))
            .unwrap()
            .wait()
            .unwrap();
        let statement = store.read_statement(7);
        let snapshot = statement.client().snapshot().unwrap();
        assert_eq!(
            snapshot
                .index::<Stamp>("test_stamp_value_idx", &42_u64.to_be_bytes(), None, 1)
                .unwrap(),
            [42]
        );
        let query = |order| IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: None,
            order,
            after: None,
            limit: 1,
        };
        assert_eq!(
            snapshot
                .index_range::<Stamp>("test_stamp_value_idx", query(IndexOrder::Ascending))
                .unwrap()
                .into_iter()
                .filter(|_| false)
                .count(),
            0
        );
        assert_eq!(
            snapshot
                .index_cursors::<Stamp>("test_stamp_value_idx", query(IndexOrder::Descending))
                .unwrap()
                .len(),
            1
        );
        assert_eq!((statement.usage().work, statement.usage().rows), (6, 6));
        assert!(
            snapshot
                .index::<Stamp>("test_stamp_value_idx", &42_u64.to_be_bytes(), None, 1)
                .is_err()
        );
        assert_eq!((statement.usage().work, statement.usage().rows), (7, 7));
        assert_eq!(
            statement.usage().tables,
            std::collections::BTreeMap::from([(Stamp::NAME, 3), ("test_stamp_value_idx", 4)])
        );
    }

    #[test]
    fn read_statement_counts_unique_index_entries_rejected_by_resume() {
        struct Unique;
        impl TableSpec for Unique {
            type Record = u64;
            const NAME: &'static str = "test_unique";
            const INDEXES: &'static [IndexDefinition] =
                &[IndexDefinition::unique("test_unique_value_idx")];
            fn primary_key(row: &u64) -> Vec<u8> {
                Stamp::primary_key(row)
            }
            fn encode(row: &u64) -> Result<Vec<u8>, Error> {
                Stamp::encode(row)
            }
            fn decode(bytes: &[u8]) -> Result<u64, Error> {
                Stamp::decode(bytes)
            }
            fn index_key(_: &IndexDefinition, row: &u64) -> Result<Option<Vec<u8>>, Error> {
                Ok(Some(row.to_be_bytes().to_vec()))
            }
        }
        const UNIQUE_CATALOG: Catalog = Catalog::new(1, &[TableDeclaration::of::<Unique>()]);
        let store =
            Store::disposable(Options::core(), UNIQUE_CATALOG, Metadata::new([8; 16], 1)).unwrap();
        store
            .submit(|tx| tx.put::<Unique>(&1))
            .unwrap()
            .wait()
            .unwrap();
        let mut statement = store.read_statement(2);
        assert_eq!(
            statement
                .client()
                .snapshot()
                .unwrap()
                .index::<Unique>("test_unique_value_idx", &1_u64.to_be_bytes(), None, 1)
                .unwrap(),
            [1]
        );
        assert_eq!((statement.usage().work, statement.usage().rows), (2, 2));
        statement.reset();
        assert!(
            statement
                .client()
                .snapshot()
                .unwrap()
                .index::<Unique>(
                    "test_unique_value_idx",
                    &1_u64.to_be_bytes(),
                    Some(&1_u64.to_be_bytes()),
                    1
                )
                .unwrap()
                .is_empty()
        );
        assert_eq!((statement.usage().work, statement.usage().rows), (1, 1));
        assert_eq!(
            statement.usage().tables,
            std::collections::BTreeMap::from([("test_unique_value_idx", 1)])
        );
    }

    #[test]
    fn read_statement_observes_entries_before_decode_failure_and_counts_misses_as_work() {
        use std::ops::Bound;
        let store = disposable_store();
        store
            .submit(|tx| {
                tx.put::<Stamp>(&1)?;
                tx.transaction
                    .open_table(definition(Stamp::NAME))?
                    .insert(1_u64.to_be_bytes().as_slice(), b"invalid".as_slice())?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let mut statement = store.read_statement(2);
        let old = statement.client().snapshot().unwrap();
        assert!(old.get::<Stamp>(&2_u64.to_be_bytes()).unwrap().is_none());
        assert!(
            old.scan::<Stamp>(Bound::Excluded(&1_u64.to_be_bytes()), Bound::Unbounded, 128)
                .unwrap()
                .is_empty()
        );
        assert_eq!((statement.usage().work, statement.usage().rows), (2, 0));
        statement.reset();
        assert!(matches!(
            old.get::<Stamp>(&1_u64.to_be_bytes()),
            Err(Error::Rejected(
                "read statement exceeds stored-row work limit"
            ))
        ));
        let snapshot = statement.client().snapshot().unwrap();
        assert!(matches!(
            snapshot.get::<Stamp>(&1_u64.to_be_bytes()),
            Err(Error::Rejected("stamp codec"))
        ));
        assert!(matches!(
            snapshot.scan::<Stamp>(Bound::Unbounded, Bound::Unbounded, 1),
            Err(Error::Rejected("stamp codec"))
        ));
        assert_eq!((statement.usage().work, statement.usage().rows), (2, 2));
    }

    #[test]
    fn read_statement_nested_concurrent_scopes_and_resets_keep_separate_limits() {
        let store = disposable_store();
        store
            .submit(|tx| tx.put::<Stamp>(&1))
            .unwrap()
            .wait()
            .unwrap();
        let parent = store.read_statement(80);
        let mut statement = parent.client().read_statement(64);
        let successes = std::thread::scope(|scope| {
            let handles = (0..4)
                .map(|_| {
                    let client = statement.client().clone();
                    scope.spawn(move || {
                        let snapshot = client.snapshot().unwrap();
                        (0..32)
                            .filter(|_| snapshot.get::<Stamp>(&1_u64.to_be_bytes()).is_ok())
                            .count()
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .sum::<usize>()
        });
        assert_eq!(successes, 64);
        assert_eq!((statement.usage().rows, parent.usage().rows), (64, 64));
        let weak = statement.client().downgrade();
        statement.reset();
        assert_eq!(statement.usage(), super::ReadUsage::default());
        assert!(
            weak.upgrade()
                .unwrap()
                .snapshot()
                .unwrap()
                .get::<Stamp>(&1_u64.to_be_bytes())
                .is_err()
        );
        let snapshot = statement.client().snapshot().unwrap();
        assert_eq!(
            (0..32)
                .filter(|_| snapshot.get::<Stamp>(&1_u64.to_be_bytes()).is_ok())
                .count(),
            16
        );
        assert_eq!((statement.usage().rows, parent.usage().rows), (16, 80));
        assert_eq!(
            store
                .snapshot()
                .unwrap()
                .get::<Stamp>(&1_u64.to_be_bytes())
                .unwrap(),
            Some(1)
        );
        assert_eq!(parent.usage().rows, 80);
    }

    #[test]
    fn read_statement_zero_work_and_dropped_snapshots_preserve_permits_and_commits() {
        let store = disposable_store();
        let statement = store.read_statement(1);
        let (_, snapshot) = statement
            .client()
            .submit_with_snapshot(|tx| tx.put::<Stamp>(&1))
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(statement.usage(), super::ReadUsage::default());
        assert_eq!(
            snapshot.get::<Stamp>(&1_u64.to_be_bytes()).unwrap(),
            Some(1)
        );
        drop(snapshot);
        for _ in 0..16 {
            let empty = statement.client().snapshot().unwrap();
            assert!(empty.get::<Stamp>(&1_u64.to_be_bytes()).is_err());
        }
        let zero = store.read_statement(0);
        assert!(
            zero.client()
                .snapshot()
                .unwrap()
                .get::<Stamp>(&1_u64.to_be_bytes())
                .is_err()
        );
        assert_eq!(zero.usage(), super::ReadUsage::default());
        assert_eq!(
            store
                .snapshot()
                .unwrap()
                .get::<Stamp>(&1_u64.to_be_bytes())
                .unwrap(),
            Some(1)
        );
        assert_eq!((statement.usage().work, statement.usage().rows), (1, 1));
    }

    #[test]
    fn metadata_index_cursors_match_decoded_bounds_prefix_order_and_resume() {
        use super::{IndexOrder, IndexQuery};
        use crate::{
            KeyPart,
            session::{Event, EventTable},
            tuple_key,
        };
        use std::ops::Bound;
        let store = Store::disposable(
            Options::core(),
            crate::native::catalog(crate::native::DatabaseKind::Core),
            Metadata::new([17; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                for owner in ["ses_metadata", "ses_other"] {
                    crate::session::reserve_sequence(tx, &owner.into(), 5)?;
                    for seq in 1..=5 {
                        EventTable::insert(
                            tx,
                            &Event {
                                id: format!("evt_{owner}_{seq}").into(),
                                aggregate_id: owner.into(),
                                seq,
                                created: seq,
                                type_: "session.test.1".into(),
                                data: ycoding_schema::JsonValue::Null,
                            },
                        )?;
                    }
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        for name in ["event_aggregate_seq_idx", "event_aggregate_type_seq_idx"] {
            let owner = "ses_metadata".into();
            let kind = "session.test.1".into();
            let mut parts = vec![KeyPart::String(&owner)];
            if name == "event_aggregate_type_seq_idx" {
                parts.push(KeyPart::String(&kind));
            }
            let prefix = tuple_key(&parts);
            parts.push(KeyPart::I64(2));
            let lower = tuple_key(&parts);
            parts.pop();
            parts.push(KeyPart::I64(5));
            let upper = tuple_key(&parts);
            for order in [IndexOrder::Ascending, IndexOrder::Descending] {
                let mut after = None;
                let mut sequences = Vec::new();
                loop {
                    let query = || IndexQuery {
                        lower: Bound::Included(&lower),
                        upper: Bound::Excluded(&upper),
                        prefix: Some(&prefix),
                        order,
                        after: after.as_ref(),
                        limit: 2,
                    };
                    let metadata = snapshot.index_cursors::<EventTable>(name, query()).unwrap();
                    let decoded = snapshot.index_range::<EventTable>(name, query()).unwrap();
                    assert_eq!(
                        metadata,
                        decoded
                            .iter()
                            .map(|entry| entry.cursor.clone())
                            .collect::<Vec<_>>()
                    );
                    sequences.extend(decoded.iter().map(|entry| entry.record.seq));
                    if metadata.is_empty() {
                        break;
                    }
                    after = metadata.last().cloned();
                }
                assert_eq!(
                    sequences,
                    match order {
                        IndexOrder::Ascending => vec![2, 3, 4],
                        IndexOrder::Descending => vec![4, 3, 2],
                    }
                );
                assert!(
                    snapshot
                        .index_cursors::<EventTable>(
                            name,
                            IndexQuery {
                                lower: Bound::Included(&upper),
                                upper: Bound::Excluded(&lower),
                                prefix: Some(&prefix),
                                order,
                                after: None,
                                limit: 0,
                            }
                        )
                        .unwrap()
                        .is_empty()
                );
            }
        }
    }

    #[test]
    fn metadata_index_cursors_do_not_decode_records_or_weaken_decoded_reads() {
        use super::{IndexOrder, IndexQuery};
        use std::ops::Bound;
        let store = disposable_store();
        store
            .submit(|tx| {
                tx.put::<Stamp>(&1)?;
                tx.transaction
                    .open_table(definition(Stamp::NAME))?
                    .insert(1_u64.to_be_bytes().as_slice(), b"invalid".as_slice())?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let query = || IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: None,
            order: IndexOrder::Ascending,
            after: None,
            limit: 1,
        };
        let snapshot = store.snapshot().unwrap();
        let metadata = snapshot
            .index_cursors::<Stamp>("test_stamp_value_idx", query())
            .unwrap();
        assert_eq!(metadata[0].logical_key, 1_u64.to_be_bytes());
        assert_eq!(metadata[0].primary_key, 1_u64.to_be_bytes());
        assert_eq!(
            snapshot.reads(),
            std::collections::BTreeSet::from([Stamp::NAME])
        );
        assert!(
            snapshot
                .index_range::<Stamp>("test_stamp_value_idx", query())
                .is_err()
        );
        drop(snapshot);
        store
            .submit(|tx| {
                tx.dirty = true; // Raw fault injection bypasses the typed write API.
                tx.transaction.open_table(definition(Stamp::NAME))?.insert(
                    1_u64.to_be_bytes().as_slice(),
                    2_u64.to_be_bytes().as_slice(),
                )?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        assert_eq!(
            snapshot
                .index_cursors::<Stamp>("test_stamp_value_idx", query())
                .unwrap()
                .len(),
            1
        );
        assert!(
            snapshot
                .index_range::<Stamp>("test_stamp_value_idx", query())
                .is_err()
        );
        drop(snapshot);
        store
            .submit(|tx| {
                tx.dirty = true; // Raw fault injection bypasses the typed write API.
                tx.transaction
                    .open_table(definition(Stamp::NAME))?
                    .remove(1_u64.to_be_bytes().as_slice())?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(
            store
                .snapshot()
                .unwrap()
                .index_cursors::<Stamp>("test_stamp_value_idx", query())
                .is_err()
        );
    }

    #[test]
    fn versions_stay_current_until_a_read_or_declared_table_changes() {
        let store = disposable_store();
        let put = |store: &Store, value: u64, other: bool| {
            store
                .submit(move |tx| {
                    if other {
                        return tx.put::<Other>(&value);
                    }
                    tx.put::<Stamp>(&value)
                })
                .unwrap()
                .wait()
                .unwrap();
        };
        let read = store.snapshot().unwrap();
        read.get::<Stamp>(&1_u64.to_be_bytes()).unwrap();
        let tracked = read.versions(&[]).unwrap();
        let declared = store.snapshot().unwrap().versions(&[Other::NAME]).unwrap();
        let unread = store.snapshot().unwrap().versions(&[]).unwrap();
        put(&store, 1, true);
        let current = store.snapshot().unwrap();
        assert!(tracked.current(&current));
        assert!(store.client().versions_current(&tracked));
        assert!(!store.client().versions_current(&declared));
        assert!(!declared.current(&current));
        assert!(unread.current(&current));
        put(&store, 2, false);
        let current = store.snapshot().unwrap();
        assert!(!tracked.current(&current));
        assert!(!store.client().versions_current(&tracked));
        assert!(unread.current(&current));
        let other = disposable_store();
        assert!(!other.client().versions_current(&unread));
        assert!(!unread.current(&other.snapshot().unwrap()));
    }

    #[test]
    fn snapshot_views_track_committed_content_not_empty_transactions() {
        let store = disposable_store();
        let view = |store: &Store| store.snapshot().unwrap().view().unwrap().clone();
        let first = view(&store);
        assert_eq!(first.projection_position, 0);
        assert!(first.same(&view(&store)));
        store.submit(|_| Ok(())).unwrap().wait().unwrap();
        assert!(first.same(&view(&store)));
        assert_eq!(store.snapshot().unwrap().projection_position(), Some(0));
        let read = store
            .submit(|tx| tx.get::<Stamp>(&1_u64.to_be_bytes()))
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(read, None);
        assert!(first.same(&view(&store)));
        let removed = store
            .submit(|tx| tx.delete::<Stamp>(&1_u64.to_be_bytes()))
            .unwrap()
            .wait()
            .unwrap();
        assert!(!removed);
        assert!(first.same(&view(&store)));
        let (_, snapshot) = store
            .submit_with_snapshot(|_| Ok(()))
            .unwrap()
            .wait()
            .unwrap();
        assert!(first.same(snapshot.view().unwrap()));
        store
            .submit(|tx| tx.put::<Stamp>(&1))
            .unwrap()
            .wait()
            .unwrap();
        let committed = view(&store);
        assert_eq!(committed.projection_position, 1);
        assert!(!first.same(&committed));
        store
            .submit(|tx| tx.put::<Stamp>(&1))
            .unwrap()
            .wait()
            .unwrap();
        let rewritten = view(&store);
        assert!(!committed.same(&rewritten));
        let rejected = store
            .submit(|tx| {
                tx.put::<Stamp>(&2)?;
                Err::<(), _>(Error::Rejected("abort without commit"))
            })
            .unwrap()
            .wait();
        assert!(rejected.is_err());
        assert!(rewritten.same(&view(&store)));
        assert_eq!(store.snapshot().unwrap().projection_position(), Some(2));
        assert_eq!(
            store
                .snapshot()
                .unwrap()
                .get::<Stamp>(&2_u64.to_be_bytes())
                .unwrap(),
            None
        );
        let removed = store
            .submit(|tx| tx.delete::<Stamp>(&1_u64.to_be_bytes()))
            .unwrap()
            .wait()
            .unwrap();
        assert!(removed);
        let deleted = view(&store);
        assert!(!rewritten.same(&deleted));
        let removed = store
            .submit(|tx| tx.delete::<Stamp>(&1_u64.to_be_bytes()))
            .unwrap()
            .wait()
            .unwrap();
        assert!(!removed);
        assert!(deleted.same(&view(&store)));
        let (_, snapshot) = store
            .submit_with_snapshot(|tx| tx.put::<Stamp>(&3))
            .unwrap()
            .wait()
            .unwrap();
        let stamped = snapshot.view().unwrap().clone();
        assert!(!deleted.same(&stamped));
        assert!(stamped.same(&view(&store)));
        store.shutdown().unwrap();

        let reopened = disposable_store();
        let other = reopened.snapshot().unwrap().view().unwrap().clone();
        assert_eq!(other.epoch, first.epoch);
        assert!(!other.same(&first));
        let epoch = &reopened.client.0.write.stamp.epoch;
        epoch.store(1, Ordering::SeqCst);
        assert!(reopened.snapshot().unwrap().view().is_none());
        epoch.store(2, Ordering::SeqCst);
        assert_eq!(reopened.snapshot().unwrap().view().unwrap().epoch, 2);
        reopened.shutdown().unwrap();
    }

    #[test]
    fn snapshot_read_sets_track_typed_reads_and_only_read_tables_gate_views() {
        use super::{IndexOrder, IndexQuery};
        use std::collections::BTreeSet;
        use std::ops::Bound;

        let store = disposable_store();
        store
            .submit(|tx| {
                tx.put::<Stamp>(&1)?;
                tx.put::<Stamp>(&2)
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        let reads = BTreeSet::from(["test_stamp"]);
        assert_eq!(
            snapshot.get::<Stamp>(&1_u64.to_be_bytes()).unwrap(),
            Some(1)
        );
        assert_eq!(snapshot.reads(), reads);
        snapshot.reset_reads();
        assert_eq!(
            snapshot
                .scan::<Stamp>(Bound::Unbounded, Bound::Unbounded, 10)
                .unwrap(),
            vec![1, 2]
        );
        assert_eq!(snapshot.reads(), reads);
        snapshot.reset_reads();
        assert_eq!(
            snapshot
                .index::<Stamp>("test_stamp_value_idx", &1_u64.to_be_bytes(), None, 10)
                .unwrap(),
            vec![1]
        );
        assert_eq!(snapshot.reads(), reads);
        snapshot.reset_reads();
        assert_eq!(
            snapshot
                .index_range::<Stamp>(
                    "test_stamp_value_idx",
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: None,
                        order: IndexOrder::Ascending,
                        after: None,
                        limit: 10,
                    },
                )
                .unwrap()
                .len(),
            2
        );
        assert_eq!(snapshot.reads(), reads);
        snapshot.reset_reads();
        assert!(snapshot.reads().is_empty());
        snapshot.get::<Stamp>(&1_u64.to_be_bytes()).unwrap();
        assert_eq!(snapshot.reads(), reads);
        let staged = snapshot.view().unwrap().clone();
        drop(snapshot);
        let view = |store: &Store| store.snapshot().unwrap().view().unwrap().clone();
        assert!(staged.same_reads(&view(&store), &reads));
        store
            .submit(|tx| tx.put::<Other>(&1))
            .unwrap()
            .wait()
            .unwrap();
        let unrelated = view(&store);
        assert!(!staged.same(&unrelated));
        assert!(staged.same_reads(&unrelated, &reads));
        assert!(!staged.same_reads(&unrelated, &BTreeSet::from(["test_other"])));
        assert!(!staged.same_reads(&unrelated, &BTreeSet::from(["missing_table"])));
        store
            .submit(|tx| tx.put::<Stamp>(&3))
            .unwrap()
            .wait()
            .unwrap();
        assert!(!staged.same_reads(&view(&store), &reads));
        let before_delete = view(&store);
        let removed = store
            .submit(|tx| tx.delete::<Other>(&1_u64.to_be_bytes()))
            .unwrap()
            .wait()
            .unwrap();
        assert!(removed);
        let after_delete = view(&store);
        assert!(!before_delete.same_reads(&after_delete, &BTreeSet::from(["test_other"])));
        assert!(before_delete.same_reads(&after_delete, &reads));
        store.shutdown().unwrap();

        let reopened = disposable_store();
        assert!(!staged.same_reads(&view(&reopened), &reads));
        assert!(!staged.same_reads(&view(&reopened), &BTreeSet::new()));
        reopened.shutdown().unwrap();
    }

    #[test]
    fn snapshot_taken_during_commit_is_uncacheable() {
        let path = std::env::temp_dir().join(format!(
            "ycoding-store-commit-epoch-{}.redb",
            std::process::id()
        ));
        let barrier = Arc::new(std::sync::Mutex::new(None));
        let backend = SyncFault {
            file: redb::backends::FileBackend::new(
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .unwrap(),
            ),
            syncs_until_error: Arc::new(AtomicUsize::new(0)),
            barrier: Arc::clone(&barrier),
        };
        let options = Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 2,
            max_snapshots: 4,
        };
        let db = Database::builder()
            .set_cache_size(options.cache_bytes)
            .create_with_backend(backend)
            .unwrap();
        let store = Store::start(
            db,
            options,
            STAMP_CATALOG,
            Some(Metadata::new([9; 16], 1)),
            None,
        )
        .unwrap();
        let before = store.snapshot().unwrap().view().unwrap().clone();
        let (reached, entered) = mpsc::channel();
        let (release, held) = mpsc::channel();
        *barrier.lock().unwrap() = Some((reached, held));
        let receipt = store.submit(|tx| tx.put::<Stamp>(&1)).unwrap();
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let during = store.snapshot().unwrap();
        assert!(during.view().is_none());
        drop(during);
        let projected = store.client().projection_snapshot().unwrap();
        let position = projected.projection_position();
        let visible = projected.get::<Stamp>(&Stamp::primary_key(&1)).unwrap();
        drop(projected);
        release.send(()).unwrap();
        receipt.wait().unwrap();
        assert_eq!(position, Some(before.projection_position));
        assert_eq!(visible, None);
        let after = store.snapshot().unwrap().view().unwrap().clone();
        assert!(!before.same(&after));
        let unchanged = store
            .projection_snapshot()
            .unwrap()
            .table_version::<Other>()
            .unwrap();
        let state = &store.client.0.write;
        let database = store.client.0.database.read().unwrap();
        let (_, changes) = state
            .transact(
                database.as_ref().unwrap(),
                store.metadata(),
                redb::Durability::Immediate,
                |tx| tx.delete::<Stamp>(&Stamp::primary_key(&1)),
            )
            .unwrap();
        let projected = store.client().projection_snapshot().unwrap();
        let background = store.background_projection_snapshot().unwrap();
        assert!(state.bump(&mut changes.unwrap()));
        state.stabilize();
        drop(database);
        assert!(projected.view().is_none());
        assert_eq!(
            projected.projection_position_for(&[Other::NAME]),
            Some(after.projection_position)
        );
        assert_eq!(projected.projection_position_for(&[Stamp::NAME]), None);
        store
            .submit(|tx| tx.put::<Other>(&2))
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(
            store
                .projection_snapshot()
                .unwrap()
                .table_version::<Other>(),
            Some(unchanged + 1)
        );
        for snapshot in [background, projected] {
            assert!(snapshot.view().is_none());
            assert_eq!(snapshot.table_version::<Stamp>(), None);
            assert_eq!(snapshot.table_version::<Other>(), Some(unchanged));
        }
        store.shutdown().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn writes_reuse_pages_freed_by_deletes_without_compaction() {
        struct Blob;
        impl TableSpec for Blob {
            type Record = (u64, Vec<u8>);
            const NAME: &'static str = "test_reused_blob";
            const INDEXES: &'static [IndexDefinition] = &[];
            fn primary_key(row: &(u64, Vec<u8>)) -> Vec<u8> {
                row.0.to_be_bytes().to_vec()
            }
            fn encode(row: &(u64, Vec<u8>)) -> Result<Vec<u8>, Error> {
                let mut out = row.0.to_be_bytes().to_vec();
                out.extend_from_slice(&row.1);
                Ok(out)
            }
            fn decode(bytes: &[u8]) -> Result<(u64, Vec<u8>), Error> {
                if bytes.len() < 8 {
                    return Err(Error::Rejected("blob codec"));
                }
                let id = u64::from_be_bytes(bytes[..8].try_into().unwrap());
                Ok((id, bytes[8..].to_vec()))
            }
            fn index_key(
                _: &IndexDefinition,
                _: &(u64, Vec<u8>),
            ) -> Result<Option<Vec<u8>>, Error> {
                Err(Error::UnregisteredIndex)
            }
        }
        const BLOB_CATALOG: Catalog = Catalog::new(1, &[crate::TableDeclaration::of::<Blob>()]);

        let dir =
            std::env::temp_dir().join(format!("ycoding-store-page-reuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("core.redb");
        let store = Store::initialize(
            &path,
            Options::core(),
            BLOB_CATALOG,
            Metadata::new([5; 16], 1),
        )
        .unwrap();

        let payload = vec![9_u8; 256 * 1024];
        store
            .submit(move |tx| {
                for id in 1..=32_u64 {
                    tx.put::<Blob>(&(id, payload.clone()))?;
                }
                tx.put::<Blob>(&(33, b"retained".to_vec()))
            })
            .unwrap()
            .wait()
            .unwrap();
        let high_water = std::fs::metadata(&path).unwrap().len();

        store
            .submit(|tx| {
                for id in 1..=32_u64 {
                    tx.delete::<Blob>(&id.to_be_bytes())?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();

        let held = store.snapshot().unwrap();
        let after_deletes = std::fs::metadata(&path).unwrap().len();
        assert!(after_deletes >= high_water);

        let metrics = store.storage_metrics().unwrap();
        assert_eq!(metrics.active_snapshots, 1);
        assert_eq!(metrics.max_snapshots, Options::core().max_snapshots);
        assert!(metrics.committed_writes >= 2);
        assert_eq!(metrics.physical_bytes, after_deletes);
        assert!(metrics.estimated_reclaimable_bytes > 0);
        assert!(metrics.table_bytes.contains_key(Blob::NAME));

        drop(held);
        assert_eq!(store.active_snapshots(), 0);

        for batch in 0..4_u64 {
            let payload = vec![7_u8; 256 * 1024];
            store
                .submit(move |tx| {
                    for id in 0..8_u64 {
                        tx.put::<Blob>(&(100 + batch * 8 + id, payload.clone()))?;
                    }
                    Ok(())
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        assert!(std::fs::metadata(&path).unwrap().len() <= high_water);
        let snapshot = store.snapshot().unwrap();
        assert!(
            snapshot
                .get::<Blob>(&1_u64.to_be_bytes())
                .unwrap()
                .is_none()
        );
        assert_eq!(
            snapshot
                .get::<Blob>(&33_u64.to_be_bytes())
                .unwrap()
                .unwrap()
                .1,
            b"retained"
        );
        assert_eq!(
            snapshot
                .get::<Blob>(&131_u64.to_be_bytes())
                .unwrap()
                .unwrap()
                .1
                .len(),
            256 * 1024
        );
        drop(snapshot);

        store.shutdown().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn projection_observer_runs_before_commit_and_event_observers_with_scoped_keys() {
        const PROJ_CATALOG: Catalog = Catalog::new(
            1,
            &[
                TableDeclaration::of::<crate::resources::ShellTable>(),
                TableDeclaration::of::<Other>(),
            ],
        );
        let store = Store::disposable(
            Options {
                cache_bytes: 1024 * 1024,
                queue_capacity: 4,
                max_snapshots: 8,
            },
            PROJ_CATALOG,
            Metadata::new([8; 16], 1),
        )
        .unwrap();

        let order = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let observed_keys = Arc::new(std::sync::Mutex::new(Vec::<(
            Vec<&'static str>,
            Vec<(&'static str, Vec<u8>)>,
            usize,
        )>::new()));

        let order_proj = Arc::clone(&order);
        let keys_proj = Arc::clone(&observed_keys);
        let _projection =
            store.observe_projections(move |changed, changed_keys, events, _position| {
                order_proj.lock().unwrap().push("project");
                keys_proj.lock().unwrap().push((
                    changed.to_vec(),
                    changed_keys.to_vec(),
                    events.len(),
                ));
                true
            });
        let order_commit = Arc::clone(&order);
        let _commits = store.observe_commits(move |_| {
            order_commit.lock().unwrap().push("committed");
            true
        });
        let order_event = Arc::clone(&order);
        let _events = store.observe_events(move |_| {
            order_event.lock().unwrap().push("notify");
            true
        });

        let shell = crate::resources::Shell {
            id: "shl_proj_1".into(),
            session_id: None,
            pid: 1234,
            process_started: None,
            owner_pid: 1,
            owner_started: "now".into(),
            notice_pending: 0,
            time_created: 10,
            time_lost: None,
            start_seq: -1,
        };
        let expected_shell_key = crate::resources::ShellTable::primary_key(&shell);
        let shell_for_put = shell.clone();
        store
            .submit(move |tx| {
                tx.put::<crate::resources::ShellTable>(&shell_for_put)?;
                tx.put::<Other>(&42)?;
                tx.record_event(crate::session::Event {
                    id: "evt_proj_1".into(),
                    aggregate_id: "ses_1".into(),
                    seq: 1,
                    created: 10,
                    type_: "session.updated.1".into(),
                    data: ycoding_schema::JsonValue::Null,
                });
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(store.drain_observers(Duration::from_secs(2)));
        {
            let order = order.lock().unwrap();
            assert_eq!(order[0], "project");
            assert_eq!(order.len(), 3);
            assert!(order.contains(&"notify") && order.contains(&"committed"));
        }

        let delete_key = expected_shell_key.clone();
        store
            .submit(move |tx| {
                assert!(tx.delete::<crate::resources::ShellTable>(&delete_key)?);
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(store.drain_observers(Duration::from_secs(2)));
        assert_eq!(order.lock().unwrap()[3..], ["project", "committed"]);

        let recorded = observed_keys.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(
            recorded[0].1,
            vec![(
                crate::resources::ShellTable::NAME,
                expected_shell_key.clone()
            )]
        );
        assert_eq!(recorded[0].2, 1);
        assert_eq!(
            recorded[1].1,
            vec![(crate::resources::ShellTable::NAME, expected_shell_key)]
        );
        assert_eq!(recorded[1].2, 0);
        drop(recorded);

        store.shutdown().unwrap();
    }

    #[test]
    fn offline_compact_shrinks_fragmented_file_and_refuses_open_store() {
        struct Blob;
        impl TableSpec for Blob {
            type Record = (u64, Vec<u8>);
            const NAME: &'static str = "test_compact_blob";
            const INDEXES: &'static [IndexDefinition] = &[];
            fn primary_key(row: &(u64, Vec<u8>)) -> Vec<u8> {
                row.0.to_be_bytes().to_vec()
            }
            fn encode(row: &(u64, Vec<u8>)) -> Result<Vec<u8>, Error> {
                let mut out = row.0.to_be_bytes().to_vec();
                out.extend_from_slice(&row.1);
                Ok(out)
            }
            fn decode(bytes: &[u8]) -> Result<(u64, Vec<u8>), Error> {
                if bytes.len() < 8 {
                    return Err(Error::Rejected("blob codec"));
                }
                let id = u64::from_be_bytes(bytes[..8].try_into().unwrap());
                Ok((id, bytes[8..].to_vec()))
            }
            fn index_key(
                _: &IndexDefinition,
                _: &(u64, Vec<u8>),
            ) -> Result<Option<Vec<u8>>, Error> {
                Err(Error::UnregisteredIndex)
            }
        }
        const CATALOG: Catalog = Catalog::new(1, &[TableDeclaration::of::<Blob>()]);
        let dir = std::env::temp_dir().join(format!(
            "ycoding-store-offline-compact-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("core.redb");
        let store =
            Store::initialize(&path, Options::core(), CATALOG, Metadata::new([14; 16], 1)).unwrap();
        let payload = vec![0x5au8; 256 * 1024];
        store
            .submit(move |tx| {
                for id in 0..32_u64 {
                    tx.put::<Blob>(&(id, payload.clone()))?;
                }
                tx.put::<Blob>(&(999, b"retained".to_vec()))?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let high_water = std::fs::metadata(&path).unwrap().len();
        store
            .submit(|tx| {
                for id in 0..32_u64 {
                    assert!(tx.delete::<Blob>(&id.to_be_bytes())?);
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();

        assert!(matches!(
            Store::compact(&path),
            Err(Error::Storage(redb::Error::DatabaseAlreadyOpen))
        ));

        store.shutdown().unwrap();
        let compacted = Store::compact(&path).unwrap();
        assert!(compacted);
        let after = std::fs::metadata(&path).unwrap().len();
        assert!(
            after < high_water / 2,
            "expected compaction to reclaim fragmented space: before={high_water} after={after}"
        );

        let reopened = Store::open(&path, Options::core(), CATALOG).unwrap();
        let snap = reopened.snapshot().unwrap();
        assert_eq!(
            snap.get::<Blob>(&999_u64.to_be_bytes()).unwrap(),
            Some((999, b"retained".to_vec()))
        );
        assert_eq!(snap.get::<Blob>(&0_u64.to_be_bytes()).unwrap(), None);
        drop(snap);
        reopened.shutdown().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn decision_writes_preempt_queued_ordinary_writes_without_starving_ordinary_or_background() {
        let store =
            Store::disposable(Options::core(), STAMP_CATALOG, Metadata::new([15; 16], 1)).unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let order = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));

        let blocker = store
            .submit(move |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let mut ordinary = Vec::new();
        for _ in 0..8 {
            let order = Arc::clone(&order);
            ordinary.push(
                store
                    .submit(move |_| {
                        order.lock().unwrap().push("ordinary");
                        Ok(())
                    })
                    .unwrap(),
            );
        }
        let mut background = Vec::new();
        for _ in 0..2 {
            let order = Arc::clone(&order);
            background.push(
                store
                    .submit_background(move |_| {
                        order.lock().unwrap().push("background");
                        Ok(())
                    })
                    .unwrap(),
            );
        }
        let session = crate::WritePriority::Session.enter(|| {
            let order = Arc::clone(&order);
            store
                .submit(move |_| {
                    order.lock().unwrap().push("session");
                    Ok(())
                })
                .unwrap()
        });
        let decision = crate::WritePriority::Decision.enter(|| {
            let order = Arc::clone(&order);
            store
                .submit(move |_| {
                    order.lock().unwrap().push("decision");
                    Ok(())
                })
                .unwrap()
        });

        release_tx.send(()).unwrap();
        blocker.wait().unwrap();
        decision.wait().unwrap();
        session.wait().unwrap();
        for receipt in ordinary {
            receipt.wait().unwrap();
        }
        for receipt in background {
            receipt.wait().unwrap();
        }

        let recorded = order.lock().unwrap().clone();
        assert_eq!(recorded.len(), 12);
        let decision_pos = recorded
            .iter()
            .position(|entry| *entry == "decision")
            .unwrap();
        let session_pos = recorded
            .iter()
            .position(|entry| *entry == "session")
            .unwrap();
        let first_ordinary = recorded
            .iter()
            .position(|entry| *entry == "ordinary")
            .unwrap();
        assert!(
            decision_pos < first_ordinary,
            "decision write must preempt queued ordinary writes: {recorded:?}"
        );
        assert!(
            session_pos < first_ordinary,
            "session write must preempt queued ordinary writes: {recorded:?}"
        );
        store.shutdown().unwrap();
    }

    #[test]
    fn decision_writes_preempt_all_lanes_and_exempt_from_queue_full() {
        use super::WritePriority::{Decision, Session};
        let store = Store::disposable(
            Options {
                queue_capacity: 4,
                ..Options::core()
            },
            STAMP_CATALOG,
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let (entered, release, blocker) = hold_writer(&client);
        entered.recv_timeout(Duration::from_secs(10)).unwrap();

        let order = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let mut receipts = Vec::new();
        for _ in 0..4 {
            let order = order.clone();
            receipts.push(
                client
                    .submit_background(move |_| {
                        order.lock().unwrap().push("background");
                        Ok(())
                    })
                    .unwrap(),
            );
        }
        for _ in 0..4 {
            let order = order.clone();
            receipts.push(
                client
                    .submit(move |_| {
                        order.lock().unwrap().push("ordinary");
                        Ok(())
                    })
                    .unwrap(),
            );
        }
        Session.enter(|| {
            for _ in 0..4 {
                let order = order.clone();
                receipts.push(
                    client
                        .submit(move |_| {
                            order.lock().unwrap().push("session");
                            Ok(())
                        })
                        .unwrap(),
                );
            }
        });
        Decision.enter(|| {
            for _ in 0..10 {
                let order = order.clone();
                receipts.push(
                    client
                        .submit(move |_| {
                            order.lock().unwrap().push("decision");
                            Ok(())
                        })
                        .expect("decision writes must not prematurely hit QueueFull"),
                );
            }
        });

        release.send(()).unwrap();
        blocker.wait().unwrap();
        for receipt in receipts {
            receipt.wait().unwrap();
        }
        let recorded = order.lock().unwrap().clone();
        assert_eq!(recorded.len(), 22);
        assert_eq!(
            &recorded[..10],
            &["decision"; 10],
            "all decision writes must strictly preempt session/ordinary/background lanes: {recorded:?}"
        );
        store.shutdown().unwrap();
    }

    #[test]
    fn decision_snapshot_succeeds_when_ordinary_snapshots_exhausted() {
        use super::WritePriority::Decision;
        let store = Store::disposable(
            Options {
                max_snapshots: 2,
                ..Options::core()
            },
            STAMP_CATALOG,
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let _s1 = client.snapshot().unwrap();
        let _s2 = client.snapshot().unwrap();
        assert!(matches!(client.snapshot(), Err(Error::SnapshotLimit)));
        let decision_snap = Decision
            .enter(|| client.snapshot())
            .expect("decision priority snapshot must use reserved control headroom");
        let explicit_control_snap = client
            .control_snapshot()
            .expect("control_snapshot must succeed beyond ordinary max_snapshots");
        drop(explicit_control_snap);
        drop(decision_snap);
        store.shutdown().unwrap();
    }
}
