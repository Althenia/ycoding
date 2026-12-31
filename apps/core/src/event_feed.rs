use crate::exec::{
    budgets::{BudgetHandle, BudgetRegistry, CacheOwner, EventLane, OwnedEventLease},
    governor::{Governor, PermitError, SliceTracker},
};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    ops::{Bound, Deref},
    panic::Location,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use ycoding_schema::{JsonObject, LosslessString, location, session};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart, Snapshot,
    analytics::operations::{self, Metric, Outcome},
    session::{self as tables, Event, EventTable},
    tuple_key,
};

pub const RETAINED_ITEMS: usize = 4_096;
pub const SUBSCRIBER_CAPACITY: usize = 4_096;
pub const MAX_SUBSCRIBER_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_RING_BYTES: usize = 32 * 1024 * 1024;
const MAX_SUBSCRIBERS: usize = 1_024;
const WATCHER_LIMIT: usize = MAX_SUBSCRIBERS + 32;
const RECOVERY_LIMIT: usize = WATCHER_LIMIT + 8;
const MAX_FILTER_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    Global,
    Session(session::Id),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ephemeral {
    pub id: LosslessString,
    pub created: i64,
    pub session: Option<session::Id>,
    pub location: Option<location::Ref>,
    pub metadata: Option<JsonObject>,
    pub data: Data,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    Durable(Event),
    Ephemeral(Ephemeral),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub position: u64,
    pub payload: Payload,
}

impl Item {
    pub fn retained_bytes(&self) -> usize {
        estimate_item_bytes(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeError {
    Gap { oldest: u64 },
    Ahead { latest: u64 },
    Capacity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overflow {
    pub capacity: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapReason {
    QueueCapacity,
    QueueBytes,
    ProcessBudget,
    FeedLag,
}

impl GapReason {
    fn label(self) -> &'static str {
        match self {
            Self::QueueCapacity => "queue_capacity",
            Self::QueueBytes => "queue_bytes",
            Self::ProcessBudget => "process_budget",
            Self::FeedLag => "feed_lag",
        }
    }
}

const OVERFLOW_LOG_WINDOW: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
struct Dropped {
    reason: GapReason,
    items: usize,
    bytes: usize,
}

struct OverflowBurst {
    logged: Instant,
    repeats: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GapReport {
    pub watermark: u64,
    pub reason: GapReason,
}

#[derive(Debug, thiserror::Error)]
pub enum DurableResumeError {
    #[error("invalid durable cursor or page limit")]
    InvalidCursor,
    #[error("durable cursor is ahead of sequence {latest}")]
    Ahead { latest: i64 },
    #[error("durable sequence {expected} is unavailable")]
    Gap { expected: i64 },
    #[error("feed subscription failed: {0:?}")]
    Feed(ResumeError),
    #[error(transparent)]
    Store(#[from] ycoding_store::Error),
}

pub struct DurableRecovery {
    pub position: u64,
    pub sequence: i64,
    session: session::Id,
    client: Client,
    first: Mutex<Vec<SharedItem>>,
    reserved_through: i64,
}

#[derive(Clone)]
pub struct Feed(Arc<Shared>);

#[derive(Clone, Default)]
pub struct EventSource(Arc<OnceLock<(Feed, Option<location::Ref>)>>);

impl std::fmt::Debug for EventSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EventSource")
            .field("bound", &self.0.get().is_some())
            .finish()
    }
}

impl EventSource {
    pub fn bind(&self, feed: Feed, location: Option<location::Ref>) -> Result<(), String> {
        if let Some((current, current_location)) = self.0.get() {
            if Arc::ptr_eq(&current.0, &feed.0) && *current_location == location {
                return Ok(());
            }
            return Err("Event source already belongs to another feed or Location".into());
        }
        if self.0.set((feed.clone(), location.clone())).is_err() {
            return self.bind(feed, location);
        }
        Ok(())
    }

    pub fn emit(&self, data: Data) -> Result<(), String> {
        let Some((feed, location)) = self.0.get() else {
            return Ok(());
        };
        feed.emit(data, location.clone())
    }
}

const USAGE_QUEUE_CAPACITY: usize = 4_096;
const USAGE_RESCAN_PAGE: usize = 128;
const USAGE_RETRY_MIN: Duration = Duration::from_millis(100);
const USAGE_RETRY_MAX: Duration = Duration::from_secs(1);

struct Shared {
    replies: replies::Replies,
    observation: OnceLock<ycoding_store::Observation>,
    client: Client,
    retained: usize,
    capacity: usize,
    max_ring_bytes: usize,
    max_subscriber_bytes: usize,
    process_budget: Option<BudgetHandle>,
    wakes: wake::Pool,
    overflow_bursts: Mutex<BTreeMap<(&'static Location<'static>, &'static str), OverflowBurst>>,
    state: Mutex<State>,
    usage: Arc<UsagePublisher>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.usage.stop();
    }
}

struct UsagePublisher {
    capacity: usize,
    state: Mutex<UsageState>,
    wake: Condvar,
    governor: Option<Arc<Governor>>,
    rescan_slices: AtomicU64,
}

#[derive(Default)]
struct UsageState {
    queue: VecDeque<session::Id>,
    pending: HashSet<session::Id>,
    overflow_rescan: bool,
    rescan_after: Option<Vec<u8>>,
    prefer_scan: bool,
    retry_after: Option<Instant>,
    dropped_retries: u64,
    started: bool,
    stopped: bool,
    worker: Option<thread::JoinHandle<()>>,
}

enum UsageWork {
    Session(session::Id),
    Rescan,
}

impl UsageState {
    fn next_work(&mut self) -> Option<UsageWork> {
        if (self.overflow_rescan || self.rescan_after.is_some())
            && (self.prefer_scan || self.queue.is_empty())
        {
            if self.rescan_after.is_none() {
                self.overflow_rescan = false;
            }
            self.prefer_scan = false;
            return Some(UsageWork::Rescan);
        }
        if let Some(id) = self.queue.pop_front() {
            self.prefer_scan = true;
            self.pending.remove(&id);
            return Some(UsageWork::Session(id));
        }
        None
    }
}

impl UsagePublisher {
    fn new() -> Arc<Self> {
        Self::with_capacity(USAGE_QUEUE_CAPACITY)
    }

    fn with_capacity(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            state: Mutex::new(UsageState::default()),
            wake: Condvar::new(),
            governor: None,
            rescan_slices: AtomicU64::new(0),
        })
    }

    #[cfg(test)]
    fn with_governor(capacity: usize, governor: Arc<Governor>) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            state: Mutex::new(UsageState::default()),
            wake: Condvar::new(),
            governor: Some(governor),
            rescan_slices: AtomicU64::new(0),
        })
    }

    fn governor(&self) -> &Governor {
        match self.governor.as_deref() {
            Some(governor) => governor,
            None => Governor::global(),
        }
    }

    fn enqueue(self: &Arc<Self>, shared: &Arc<Shared>, id: session::Id) {
        self.schedule(shared, Some(id));
    }

    fn rescan(self: &Arc<Self>, shared: &Arc<Shared>) {
        self.schedule(shared, None);
    }

    fn schedule(self: &Arc<Self>, shared: &Arc<Shared>, id: Option<session::Id>) {
        let should_spawn = {
            let mut state = lock(&self.state);
            if state.stopped || id.as_ref().is_some_and(|id| state.pending.contains(id)) {
                return;
            }
            if let Some(id) = id.filter(|id| {
                state.queue.len() < self.capacity && id.as_lossless().heap_bytes() <= 2048
            }) {
                state.pending.insert(id.clone());
                state.queue.push_back(id);
            } else {
                state.overflow_rescan = true;
            }
            if !state.started {
                state.started = true;
                true
            } else {
                false
            }
        };
        if should_spawn {
            let weak = Arc::downgrade(shared);
            let publisher = Arc::clone(self);
            match thread::Builder::new()
                .name("ycoding-usage-feed".into())
                .spawn(move || publisher.run(weak))
            {
                Ok(handle) => {
                    let join_now = {
                        let mut state = lock(&self.state);
                        if state.stopped {
                            self.wake.notify_all();
                            Some(handle)
                        } else {
                            state.worker = Some(handle);
                            None
                        }
                    };
                    if let Some(handle) = join_now
                        && handle.thread().id() != thread::current().id()
                    {
                        let _ = handle.join();
                        return;
                    }
                }
                Err(_) => {
                    let mut state = lock(&self.state);
                    state.started = false;
                    eprintln!("Session usage worker unavailable");
                    return;
                }
            }
        }
        self.wake.notify_one();
    }

    fn stop(&self) {
        let worker = {
            let mut state = lock(&self.state);
            state.stopped = true;
            state.queue.clear();
            state.pending.clear();
            state.overflow_rescan = false;
            state.retry_after = None;
            self.wake.notify_all();
            state.worker.take()
        };
        if let Some(worker) = worker
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }

    fn retry_delay(consecutive_errors: u32) -> Duration {
        let shift = consecutive_errors.saturating_sub(1).min(4);
        USAGE_RETRY_MIN
            .saturating_mul(1u32 << shift)
            .min(USAGE_RETRY_MAX)
    }

    fn run(self: Arc<Self>, shared: Weak<Shared>) {
        let mut consecutive_errors = 0u32;
        let mut starved_since = None;
        loop {
            let work = {
                let mut state = lock(&self.state);
                loop {
                    if state.stopped {
                        return;
                    }
                    if let Some(retry_at) = state.retry_after {
                        let now = Instant::now();
                        if now < retry_at {
                            let (next, _) = self
                                .wake
                                .wait_timeout(state, retry_at - now)
                                .unwrap_or_else(PoisonError::into_inner);
                            state = next;
                            continue;
                        }
                        state.retry_after = None;
                    }
                    if let Some(work) = state.next_work() {
                        break work;
                    }
                    state = self
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            let Some(strong) = shared.upgrade() else {
                return;
            };
            let feed = Feed(strong);
            let processed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.process(&feed, work, &mut consecutive_errors, &mut starved_since)
            }));
            match processed {
                Ok(true) => {}
                Ok(false) => return,
                Err(_) => {
                    let retries = {
                        let mut state = lock(&self.state);
                        if state.stopped {
                            return;
                        }
                        consecutive_errors = consecutive_errors.saturating_add(1);
                        state.dropped_retries = state.dropped_retries.saturating_add(1);
                        state.overflow_rescan = true;
                        state.retry_after =
                            Some(Instant::now() + Self::retry_delay(consecutive_errors));
                        state.dropped_retries
                    };
                    tracing::error!(retries, "Session usage publication panicked; rescanning");
                }
            }
        }
    }

    /// Publishes one unit of usage work. Returns `false` when the worker must exit.
    fn process(
        &self,
        feed: &Feed,
        work: UsageWork,
        consecutive_errors: &mut u32,
        starved_since: &mut Option<Instant>,
    ) -> bool {
        let waited = starved_since.map_or(Duration::ZERO, |since| since.elapsed());
        let permit = match self.governor().acquire_optional_cpu_or_starved(waited) {
            Ok(permit) => {
                *starved_since = None;
                permit
            }
            Err(PermitError::Exhausted | PermitError::ReentryBlocked) => {
                starved_since.get_or_insert_with(Instant::now);
                let mut state = lock(&self.state);
                if state.stopped {
                    return false;
                }
                match work {
                    UsageWork::Session(id) => {
                        if !state.pending.contains(&id) {
                            if state.queue.len() < self.capacity {
                                state.pending.insert(id.clone());
                                state.queue.push_front(id);
                            } else {
                                state.overflow_rescan = true;
                            }
                        }
                    }
                    UsageWork::Rescan => {
                        if state.rescan_after.is_none() {
                            state.overflow_rescan = true;
                        }
                    }
                }
                state.retry_after = Some(Instant::now() + Duration::from_millis(10));
                return true;
            }
        };
        let base_batch = self.governor().current().batch;
        let batch = if permit.is_starvation_fallback() {
            base_batch.starvation_slice()
        } else {
            base_batch
        };
        let index = crate::session::index::SessionIndex::for_client(&feed.0.client);
        match work {
            UsageWork::Session(id) => {
                let outcome = index.get_cached(&id);
                drop(permit);
                match outcome {
                    Ok(Some(session)) => {
                        *consecutive_errors = 0;
                        if feed
                            .emit(
                                Data::SessionUsageUpdated(Box::new(ephemeral::Usage {
                                    session_id: id,
                                    cost: session.info.cost,
                                    tokens: session.info.tokens.clone(),
                                })),
                                Some(session.info.location.clone()),
                            )
                            .is_err()
                        {
                            eprintln!("Session usage publication failed");
                        }
                    }
                    Ok(None) => {
                        *consecutive_errors = 0;
                    }
                    Err(ycoding_store::Error::Closed) => return false,
                    Err(_) => {
                        let retries = {
                            let mut state = lock(&self.state);
                            if state.stopped {
                                return false;
                            }
                            *consecutive_errors = consecutive_errors.saturating_add(1);
                            state.dropped_retries = state.dropped_retries.saturating_add(1);
                            state.retry_after =
                                Some(Instant::now() + Self::retry_delay(*consecutive_errors));
                            if !state.pending.contains(&id) {
                                if state.queue.len() < self.capacity {
                                    state.pending.insert(id.clone());
                                    state.queue.push_front(id);
                                } else {
                                    state.overflow_rescan = true;
                                }
                            }
                            state.dropped_retries
                        };
                        tracing::warn!(retries, "Session usage projection unavailable; retrying");
                    }
                }
            }
            UsageWork::Rescan => {
                let after = lock(&self.state).rescan_after.take();
                let mut rescan_failed = false;
                let mut emitted = Vec::new();
                let page_limit = batch.cleanup_candidates.clamp(1, USAGE_RESCAN_PAGE);
                let mut slice =
                    SliceTracker::new(page_limit, batch.max_bytes, batch.max_slice, Instant::now());
                'page: {
                    if lock(&self.state).stopped {
                        return false;
                    }
                    let rows = match feed.0.client.snapshot().and_then(|snapshot| {
                        snapshot.scan::<tables::SessionTable>(
                            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                            Bound::Unbounded,
                            page_limit,
                        )
                    }) {
                        Ok(rows) => rows,
                        Err(ycoding_store::Error::Closed) => return false,
                        Err(_) => {
                            rescan_failed = true;
                            break 'page;
                        }
                    };
                    let count = rows.len();
                    if count == 0 {
                        break 'page;
                    }
                    let mut last_key = None;
                    let mut has_more = false;
                    for row in rows {
                        if lock(&self.state).stopped {
                            return false;
                        }
                        let row_bytes = std::mem::size_of_val(&row)
                            .saturating_add(row.id.heap_bytes())
                            .saturating_add(256);
                        if !slice.can_admit(row_bytes, Instant::now()) {
                            has_more = true;
                            break;
                        }
                        last_key = Some(tuple_key(&[KeyPart::String(&row.id)]));
                        slice.record(row_bytes);
                        let Ok(id) = session::Id::new(row.id) else {
                            continue;
                        };
                        match index.get_cached(&id) {
                            Ok(Some(session)) => {
                                *consecutive_errors = 0;
                                emitted.push((
                                    id,
                                    session.info.cost,
                                    session.info.tokens.clone(),
                                    session.info.location.clone(),
                                ));
                            }
                            Ok(None) => {
                                *consecutive_errors = 0;
                            }
                            Err(ycoding_store::Error::Closed) => return false,
                            Err(_) => {
                                rescan_failed = true;
                                break;
                            }
                        }
                    }
                    if !rescan_failed && (has_more || count == page_limit) {
                        lock(&self.state).rescan_after = last_key;
                    }
                }
                self.rescan_slices.fetch_add(1, Ordering::Relaxed);
                drop(permit);
                for (id, cost, tokens, location) in emitted {
                    if feed
                        .emit(
                            Data::SessionUsageUpdated(Box::new(ephemeral::Usage {
                                session_id: id,
                                cost,
                                tokens,
                            })),
                            Some(location),
                        )
                        .is_err()
                    {
                        eprintln!("Session usage publication failed");
                    }
                }
                if rescan_failed {
                    let retries = {
                        let mut state = lock(&self.state);
                        if state.stopped {
                            return false;
                        }
                        state.overflow_rescan = true;
                        *consecutive_errors = consecutive_errors.saturating_add(1);
                        state.dropped_retries = state.dropped_retries.saturating_add(1);
                        state.retry_after =
                            Some(Instant::now() + Self::retry_delay(*consecutive_errors));
                        state.dropped_retries
                    };
                    tracing::warn!(retries, "Session usage rescan unavailable; retrying");
                } else {
                    *consecutive_errors = 0;
                }
            }
        }
        true
    }
}

mod budget;
mod replies;
use budget::{Budget, Buffered, Resident};

struct EntryItem {
    resident: Buffered,
    lane: EventLane,
    replaceable: bool,
    process_lease: Option<OwnedEventLease>,
    process_required: bool,
}

type SharedItem = Arc<EntryItem>;

impl EntryItem {
    fn new(
        resident: Buffered,
        lane: EventLane,
        replaceable: bool,
        process_lease: Option<OwnedEventLease>,
        process_required: bool,
    ) -> SharedItem {
        Arc::new(Self {
            resident,
            lane,
            replaceable,
            process_lease,
            process_required,
        })
    }

    #[cfg(test)]
    fn from_buffered(resident: Buffered) -> SharedItem {
        let lane = classify_lane(&resident);
        let replaceable = resident.streaming || lane.budget().replaceable;
        Self::new(resident, lane, replaceable, None, false)
    }

    fn admitted(&self) -> bool {
        self.resident.admitted() && (!self.process_required || self.process_lease.is_some())
    }

    fn bytes(&self) -> usize {
        self.resident.bytes
    }

    fn streaming(&self) -> bool {
        self.resident.streaming
    }

    fn published(&self) -> Instant {
        self.resident.published
    }

    fn item(&self) -> &Arc<Item> {
        &self.resident.item
    }
}

impl Deref for EntryItem {
    type Target = Item;
    fn deref(&self) -> &Item {
        &self.resident
    }
}

struct State {
    latest: u64,
    budget: Arc<Mutex<Budget>>,
    ring: VecDeque<SharedItem>,
    ring_bytes: usize,
    entries: routing::Registry,
    next_entry: u64,
}

impl State {
    fn evict_ring_for_lane(&mut self, lane: EventLane) -> bool {
        if let Some(pos) = self.ring.iter().position(|entry| entry.replaceable)
            && let Some(evicted) = self.ring.remove(pos)
        {
            self.ring_bytes = self.ring_bytes.saturating_sub(evicted.bytes());
            drop(evicted);
            return true;
        }
        if let Some(pos) = self.ring.iter().position(|entry| entry.lane == lane)
            && let Some(evicted) = self.ring.remove(pos)
        {
            self.ring_bytes = self.ring_bytes.saturating_sub(evicted.bytes());
            drop(evicted);
            return true;
        }
        if let Some(evicted) = self.ring.pop_front() {
            self.ring_bytes = self.ring_bytes.saturating_sub(evicted.bytes());
            drop(evicted);
            return true;
        }
        false
    }
}

struct Queue {
    capacity: usize,
    max_bytes: usize,
    strict: bool,
    active: AtomicBool,
    issued: std::sync::atomic::AtomicU64,
    subscribed: &'static Location<'static>,
    state: Mutex<Backlog>,
    wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct Backlog {
    expected: u64,
    pending: BTreeMap<u64, SharedItem>,
    pending_bytes: usize,
    skipped: BTreeMap<u64, u64>,
    items: VecDeque<SharedItem>,
    streaming_count: usize,
    replaceable_count: usize,
    queued_bytes: usize,
    overflowed: bool,
    gap: Option<GapReport>,
    dropped: Option<Dropped>,
    wake_position: Option<u64>,
}

impl Backlog {
    fn overflow(&mut self, position: u64, reason: GapReason) {
        let dropped = (!self.overflowed).then(|| Dropped {
            reason,
            items: self.items.len() + self.pending.len(),
            bytes: self.queued_bytes + self.pending_bytes,
        });
        *self = Self {
            dropped,
            overflowed: true,
            gap: Some(GapReport {
                watermark: position,
                reason,
            }),
            wake_position: Some(position),
            ..Self::default()
        };
    }

    fn skip(&mut self, ticket: u64) -> bool {
        let start = self
            .skipped
            .range(..ticket)
            .next_back()
            .and_then(|(&start, &end)| (end == ticket).then_some(start))
            .unwrap_or(ticket);
        let end = self.skipped.remove(&(ticket + 1)).unwrap_or(ticket + 1);
        self.skipped.insert(start, end);
        self.skipped.len() <= SUBSCRIBER_CAPACITY
    }

    #[cfg(test)]
    fn deliver(&mut self, queue: &Queue, ticket: u64, item: &Buffered) -> Option<u64> {
        self.deliver_shared(queue, ticket, &EntryItem::from_buffered(item.clone()))
    }

    fn deliver_shared(&mut self, queue: &Queue, ticket: u64, item: &SharedItem) -> Option<u64> {
        if self.overflowed {
            return None;
        }
        if ticket != self.expected {
            if let Err(reason) = self.make_room(queue, item) {
                if !queue.strict && item.replaceable && self.skip(ticket) {
                    return None;
                }
                self.overflow(item.position, reason);
                return self.wake_position;
            }
            self.pending_bytes += item.bytes();
            self.pending.insert(ticket, item.clone());
            return None;
        }
        let mut wake = None;
        let mut next = Some(item.clone());
        while let Some(item) = next {
            self.expected += 1;
            match self.make_room(queue, &item) {
                Ok(()) => {
                    if self.wake_position.is_none() {
                        self.wake_position = Some(item.position);
                        wake = self.wake_position;
                    }
                    self.streaming_count += usize::from(item.streaming());
                    self.replaceable_count += usize::from(item.replaceable);
                    self.queued_bytes += item.bytes();
                    self.items.push_back(item);
                }
                Err(reason) if queue.strict || !item.replaceable => {
                    self.overflow(item.position, reason);
                    return self.wake_position;
                }
                Err(_) => {}
            }
            if let Some(end) = self.skipped.remove(&self.expected) {
                self.expected = end;
            }
            next = self.pending.remove(&self.expected);
            if let Some(queued) = &next {
                self.pending_bytes -= queued.bytes();
            }
        }
        wake
    }

    fn make_room(&mut self, queue: &Queue, item: &SharedItem) -> Result<(), GapReason> {
        if !item.admitted() {
            return Err(GapReason::ProcessBudget);
        }
        if queue.capacity == 0 {
            return Err(GapReason::QueueCapacity);
        }
        if item.bytes() > queue.max_bytes {
            return Err(GapReason::QueueBytes);
        }
        let available = queue.max_bytes - item.bytes();
        let fits = |state: &Self| {
            state.items.len() + state.pending.len() < queue.capacity
                && state.queued_bytes + state.pending_bytes <= available
        };
        if fits(self) {
            return Ok(());
        }
        let reason = |state: &Self| {
            if state.queued_bytes + state.pending_bytes > available {
                GapReason::QueueBytes
            } else {
                GapReason::QueueCapacity
            }
        };
        if queue.strict || item.replaceable {
            return Err(reason(self));
        }
        if self.replaceable_count > 0 {
            let mut count = self.items.len() + self.pending.len();
            self.items.retain(|queued| {
                if queued.replaceable
                    && (count >= queue.capacity
                        || self.queued_bytes + self.pending_bytes > available)
                {
                    count -= 1;
                    self.streaming_count = self
                        .streaming_count
                        .saturating_sub(usize::from(queued.streaming()));
                    self.replaceable_count = self.replaceable_count.saturating_sub(1);
                    self.queued_bytes = self.queued_bytes.saturating_sub(queued.bytes());
                    return false;
                }
                true
            });
        }
        while !fits(self) {
            let Some((&ticket, item)) = self.pending.iter().find(|(_, item)| item.replaceable)
            else {
                return Err(reason(self));
            };
            self.pending_bytes = self.pending_bytes.saturating_sub(item.bytes());
            self.pending.remove(&ticket);
            if !self.skip(ticket) {
                return Err(reason(self));
            }
        }
        Ok(())
    }
}

pub struct Subscriber {
    queue: Arc<Queue>,
    shared: Weak<Shared>,
    id: u64,
}

impl Feed {
    pub fn attach(client: &Client) -> Self {
        static FEEDS: OnceLock<Mutex<std::collections::HashMap<usize, Weak<Shared>>>> =
            OnceLock::new();
        let mut feeds = lock(FEEDS.get_or_init(Mutex::default));
        feeds.retain(|_, feed| feed.strong_count() != 0);
        let key = std::ptr::from_ref(client.metadata()).addr();
        if let Some(shared) = feeds.get(&key).and_then(Weak::upgrade) {
            return Self(shared);
        }
        let feed = Self::attach_internal(
            client,
            RETAINED_ITEMS,
            SUBSCRIBER_CAPACITY,
            MAX_RING_BYTES,
            MAX_SUBSCRIBER_BYTES,
            Some(BudgetHandle::Global),
            UsagePublisher::new(),
        );
        feeds.insert(key, Arc::downgrade(&feed.0));
        feed
    }

    pub fn attach_with(client: &Client, retained: usize, capacity: usize) -> Self {
        Self::attach_internal(
            client,
            retained,
            capacity,
            MAX_RING_BYTES,
            MAX_SUBSCRIBER_BYTES,
            None,
            UsagePublisher::new(),
        )
    }

    pub fn attach_with_budget(
        client: &Client,
        retained: usize,
        capacity: usize,
        registry: Arc<BudgetRegistry>,
    ) -> Self {
        Self::attach_internal(
            client,
            retained,
            capacity,
            MAX_RING_BYTES,
            MAX_SUBSCRIBER_BYTES,
            Some(BudgetHandle::Shared(registry)),
            UsagePublisher::new(),
        )
    }

    fn attach_internal(
        client: &Client,
        retained: usize,
        capacity: usize,
        max_ring_bytes: usize,
        max_subscriber_bytes: usize,
        process_budget: Option<BudgetHandle>,
        usage: Arc<UsagePublisher>,
    ) -> Self {
        let feed = Self(Arc::new(Shared {
            observation: OnceLock::new(),
            client: client.clone(),
            retained,
            capacity,
            max_ring_bytes,
            max_subscriber_bytes,
            process_budget,
            replies: replies::Replies::default(),
            wakes: wake::Pool::new(),
            overflow_bursts: Mutex::default(),
            state: Mutex::new(State {
                latest: 0,
                budget: Arc::default(),
                ring: VecDeque::new(),
                ring_bytes: 0,
                entries: routing::Registry::default(),
                next_entry: 0,
            }),
            usage,
        }));
        let shared = Arc::downgrade(&feed.0);
        let lagged = shared.clone();
        let observation = client.observe_event_batches(
            move |events| {
                let Some(shared) = shared.upgrade() else {
                    return false;
                };
                let feed = Feed(shared);
                feed.publish_all(events.iter().cloned().map(Payload::Durable));
                for event in events.iter().filter(|event| {
                    matches!(
                        event.type_.as_str(),
                        Some(
                            "session.step.ended.1"
                                | "session.step.failed.1"
                                | "session.usage.recorded.1"
                                | "session.provider.request.recorded.1"
                                | "session.provider.request.recorded.2"
                                | "session.provider.request.recorded.3"
                        )
                    )
                }) {
                    if event.type_.as_str() == Some("session.step.failed.1") {
                        let ycoding_schema::JsonValue::Object(data) = &event.data else {
                            continue;
                        };
                        if data.get(&"cost".into()).is_none()
                            || data.get(&"tokens".into()).is_none()
                        {
                            continue;
                        }
                    }
                    let Ok(id) = session::Id::new(event.aggregate_id.clone()) else {
                        continue;
                    };
                    feed.0.usage.enqueue(&feed.0, id);
                }
                true
            },
            move || {
                if let Some(shared) = lagged.upgrade() {
                    Feed(shared).gap();
                }
            },
        );
        match observation {
            Ok(lease) => {
                let _ = feed.0.observation.set(lease);
            }
            Err(error) => tracing::error!(%error, "feed registration failed"),
        }
        feed
    }

    fn gap(&self) {
        let (entries, position, expired) = {
            let mut state = lock(&self.0.state);
            state.latest += 1;
            state.ring_bytes = 0;
            (
                std::mem::take(&mut state.entries),
                state.latest,
                std::mem::take(&mut state.ring),
            )
        };
        drop(expired);
        for (id, queue) in entries.drain() {
            queue.active.store(false, Ordering::Release);
            let dropped = {
                let mut backlog = lock(&queue.state);
                backlog.overflow(position, GapReason::FeedLag);
                backlog.dropped.take()
            };
            if let Some(dropped) = dropped {
                self.report_overflow(&queue, dropped, None);
            }
            operations::record(Metric::EventSubscriberOverflow, 1, Outcome::Busy);
            self.0.wakes.schedule(id, &queue, position);
        }
        self.0.usage.rescan(&self.0);
    }

    fn report_overflow(&self, queue: &Queue, dropped: Dropped, lane: Option<EventLane>) {
        let reason = dropped.reason.label();
        let now = Instant::now();
        let repeats = {
            let mut bursts = lock(&self.0.overflow_bursts);
            let key = (queue.subscribed, reason);
            match bursts.get_mut(&key) {
                Some(burst) if now.duration_since(burst.logged) < OVERFLOW_LOG_WINDOW => {
                    burst.repeats += 1;
                    return;
                }
                _ => bursts
                    .insert(
                        key,
                        OverflowBurst {
                            logged: now,
                            repeats: 0,
                        },
                    )
                    .map_or(0, |burst| burst.repeats),
            }
        };
        let registry = self.0.process_budget.as_ref().map(BudgetHandle::registry);
        let lane_bytes = registry.zip(lane).map_or(0, |(registry, lane)| {
            registry.lane_usage(lane).logical_bytes
        });
        let event_bytes = registry.map_or(0, |registry| {
            registry
                .owner_usage(CacheOwner::EventAndQueueBuffers)
                .logical_bytes
        });
        let lane = lane.map_or_else(|| "none".to_owned(), |lane| format!("{lane:?}"));
        tracing::warn!(
            reason,
            subscriber = %queue.subscribed,
            held_items = dropped.items,
            held_bytes = dropped.bytes,
            capacity = queue.capacity,
            max_bytes = queue.max_bytes,
            lane = lane.as_str(),
            lane_bytes,
            event_bytes,
            repeats,
            "event feed subscriber overflowed"
        );
    }

    pub fn watermark(&self) -> u64 {
        lock(&self.0.state).latest
    }

    pub fn subscribers(&self) -> usize {
        lock(&self.0.state).entries.len()
    }

    /// What the replies now being written in one Session have produced, by message.
    pub fn replies(&self, session: &session::Id) -> BTreeMap<LosslessString, JsonObject> {
        self.0.replies.of(session)
    }

    pub fn publish(&self, event: Ephemeral) {
        self.publish_all([Payload::Ephemeral(event)]);
    }

    pub fn emit(&self, data: Data, location: Option<location::Ref>) -> Result<(), String> {
        let session = data.session()?;
        self.publish(Ephemeral {
            id: crate::session::projector::random_event_id()
                .map_err(|error| error.to_string())?
                .as_lossless()
                .clone(),
            created: chrono::Utc::now().timestamp_millis(),
            session,
            location,
            metadata: None,
            data,
        });
        Ok(())
    }

    #[track_caller]
    pub fn subscribe(
        &self,
        scope: Scope,
        after: Option<u64>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.subscribe_inner(
            scope,
            after,
            None,
            false,
            self.0.capacity,
            false,
            MAX_SUBSCRIBERS,
            wake,
        )
        .map(|(subscriber, _)| subscriber)
    }

    #[track_caller]
    pub fn subscribe_with_watermark(
        &self,
        scope: Scope,
        after: Option<u64>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Subscriber, u64), ResumeError> {
        self.subscribe_inner(
            scope,
            after,
            None,
            false,
            self.0.capacity,
            true,
            MAX_SUBSCRIBERS,
            wake,
        )
    }

    #[track_caller]
    pub fn subscribe_with_watermark_lossy(
        &self,
        scope: Scope,
        after: Option<u64>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Subscriber, u64), ResumeError> {
        self.subscribe_inner(
            scope,
            after,
            None,
            false,
            self.0.capacity,
            false,
            MAX_SUBSCRIBERS,
            wake,
        )
    }

    #[track_caller]
    pub fn subscribe_durable_only(
        &self,
        scope: Scope,
        after: Option<u64>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.subscribe_inner(
            scope,
            after,
            None,
            true,
            self.0.capacity,
            false,
            MAX_SUBSCRIBERS,
            wake,
        )
        .map(|(subscriber, _)| subscriber)
    }

    #[track_caller]
    pub fn subscribe_durable_session(
        &self,
        session: session::Id,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Subscriber, DurableRecovery), DurableResumeError> {
        let (subscriber, position) = self
            .subscribe_with_watermark(Scope::Session(session.clone()), None, wake)
            .map_err(DurableResumeError::Feed)?;
        let snapshot = self.0.client.snapshot()?;
        let sequence = tables::latest_sequence(&snapshot, session.as_lossless())?;
        let reserved_through = snapshot
            .get::<tables::SessionTable>(&tuple_key(&[KeyPart::String(session.as_lossless())]))?
            .and_then(|row| row.fork_session_id.and(row.fork_seq))
            .unwrap_or(0)
            .max(0);
        let recovery = DurableRecovery {
            position,
            sequence,
            session,
            client: self.0.client.clone(),
            reserved_through,
            first: Mutex::default(),
        };
        if sequence >= 0 {
            let budget = lock(&self.0.state).budget.clone();
            let mut first = lock(&recovery.first);
            let mut remaining = 64 * 1024usize;
            let mut after = -1;
            while after < sequence && first.len() < 16 {
                let event = match recovery.read_page(&snapshot, after, 1) {
                    Ok(mut events) => match events.pop() {
                        Some(event) => event,
                        None => break,
                    },
                    Err(DurableResumeError::Gap { .. }) => break,
                    Err(error) => return Err(error),
                };
                after = event.seq;
                let item = Item {
                    position,
                    payload: Payload::Durable(event),
                };
                let bytes = estimate_item_bytes(&item);
                let Some(rest) = remaining.checked_sub(bytes) else {
                    break;
                };
                let lane = classify_lane(&item);
                let replaceable = lane.budget().replaceable;
                let process_lease = match &self.0.process_budget {
                    Some(handle) => match handle.admit_event(lane, 1, bytes as u64, bytes as u64) {
                        Ok(lease) => Some(lease),
                        Err(_) => break,
                    },
                    None => None,
                };
                let buffered = Resident::new(item, bytes, false, &budget);
                let shared = EntryItem::new(
                    buffered,
                    lane,
                    replaceable,
                    process_lease,
                    self.0.process_budget.is_some(),
                );
                if !shared.admitted() {
                    break;
                }
                first.push(shared);
                remaining = rest;
            }
        }
        Ok((subscriber, recovery))
    }

    #[track_caller]
    pub fn subscribe_recovery(
        &self,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.filtered(Scope::Global, types, RECOVERY_LIMIT, wake)
    }

    #[track_caller]
    pub fn subscribe_consumer(
        &self,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.filtered(Scope::Global, types, WATCHER_LIMIT, wake)
    }

    #[track_caller]
    pub fn subscribe_types(
        &self,
        scope: Scope,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.filtered(scope, types, MAX_SUBSCRIBERS, wake)
    }

    #[track_caller]
    fn filtered(
        &self,
        scope: Scope,
        types: &[&str],
        subscriber_limit: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        let bytes = types.iter().try_fold(0usize, |total, name| {
            total
                .checked_add(size_of::<String>())?
                .checked_add(name.len())
        });
        if bytes.is_none_or(|bytes| bytes > MAX_FILTER_BYTES) {
            return Err(ResumeError::Capacity);
        }
        self.subscribe_inner(
            scope,
            None,
            Some(types.iter().map(|name| (*name).into()).collect()),
            false,
            self.0.capacity,
            false,
            subscriber_limit,
            wake,
        )
        .map(|(subscriber, _)| subscriber)
    }

    #[cfg(test)]
    #[track_caller]
    pub(crate) fn subscribe_types_unbounded(
        &self,
        scope: Scope,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.subscribe_inner(
            scope,
            None,
            Some(types.iter().map(|name| (*name).into()).collect()),
            false,
            usize::MAX,
            false,
            MAX_SUBSCRIBERS,
            wake,
        )
        .map(|(subscriber, _)| subscriber)
    }

    #[allow(clippy::too_many_arguments)]
    #[track_caller]
    fn subscribe_inner(
        &self,
        scope: Scope,
        after: Option<u64>,
        types: Option<Vec<String>>,
        durable_only: bool,
        capacity: usize,
        strict: bool,
        subscriber_limit: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Subscriber, u64), ResumeError> {
        if self.0.observation.get().is_none() {
            return Err(ResumeError::Capacity);
        }
        let max_bytes = self.0.max_subscriber_bytes;
        let queue = Arc::new(Queue {
            capacity,
            max_bytes,
            strict,
            active: AtomicBool::new(true),
            issued: std::sync::atomic::AtomicU64::new(0),
            subscribed: Location::caller(),
            state: Mutex::new(Backlog::default()),
            wake: Box::new(wake),
        });
        let (id, latest, oldest, replay) = {
            let mut state = lock(&self.0.state);
            if state.entries.len() >= subscriber_limit
                || matches!(&scope, Scope::Session(id) if id.as_lossless().heap_bytes() > MAX_FILTER_BYTES)
            {
                return Err(ResumeError::Capacity);
            }
            let latest = state.latest;
            let oldest = state.ring.front().map_or(latest + 1, |item| item.position);
            let replay = if let Some(after) = after {
                if after > latest {
                    return Err(ResumeError::Ahead { latest });
                }
                if after + 1 < oldest {
                    return Err(ResumeError::Gap { oldest });
                }
                let skip = (after + 1 - oldest) as usize;
                state
                    .ring
                    .iter()
                    .skip(skip)
                    .cloned()
                    .collect::<VecDeque<_>>()
            } else {
                VecDeque::new()
            };
            if !self.0.wakes.available() {
                return Err(ResumeError::Capacity);
            }
            let id = state.next_entry;
            state.next_entry += 1;
            state.entries.insert(
                id,
                scope.clone(),
                types.clone(),
                durable_only,
                queue.clone(),
            );
            (id, latest, oldest, replay)
        };
        let subscriber = Subscriber {
            queue: queue.clone(),
            shared: Arc::downgrade(&self.0),
            id,
        };
        if !replay.is_empty() {
            let mut prefix = replay;
            prefix.retain(|item| {
                (!durable_only || matches!(item.payload, Payload::Durable(_)))
                    && matches(&scope, item)
                    && matches_types(types.as_deref(), item)
            });
            let bytes: usize = prefix.iter().map(|item| item.bytes()).sum();
            let streaming = prefix.iter().filter(|item| item.streaming()).count();
            let replaceable = prefix.iter().filter(|item| item.replaceable).count();
            let mut backlog = lock(&queue.state);
            if backlog.overflowed
                || prefix.len() + backlog.items.len() + backlog.pending.len() > capacity
                || bytes + backlog.queued_bytes + backlog.pending_bytes > max_bytes
            {
                return Err(ResumeError::Gap { oldest });
            }
            prefix.append(&mut backlog.items);
            backlog.items = prefix;
            backlog.streaming_count += streaming;
            backlog.replaceable_count += replaceable;
            backlog.queued_bytes += bytes;
        }
        Ok((subscriber, latest))
    }

    pub fn drain_notifications(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        self.0.client.drain_observers(timeout)
            && self.0.wakes.drain(timeout.saturating_sub(start.elapsed()))
    }

    fn publish_all(&self, payloads: impl IntoIterator<Item = Payload>) {
        let started = Instant::now();
        for mut payload in payloads {
            self.0.replies.observe(&mut payload);
            let mut event = Item {
                position: 0,
                payload,
            };
            let item_bytes = estimate_item_bytes(&event);
            let item_is_streaming = streaming(&event);
            let lane = classify_lane(&event);
            let replaceable = item_is_streaming || lane.budget().replaceable;
            let (item, queues) = {
                let mut state = lock(&self.0.state);
                state.latest += 1;
                event.position = state.latest;
                while state.ring.len() >= self.0.retained
                    || state.ring_bytes.saturating_add(item_bytes) > self.0.max_ring_bytes
                {
                    let Some(evicted) = state.ring.pop_front() else {
                        break;
                    };
                    state.ring_bytes -= evicted.bytes();
                }
                let process_lease = if let Some(handle) = &self.0.process_budget {
                    loop {
                        match handle.admit_event(lane, 1, item_bytes as u64, item_bytes as u64) {
                            Ok(lease) => break Some(lease),
                            Err(_) => {
                                if !state.evict_ring_for_lane(lane) {
                                    break None;
                                }
                            }
                        }
                    }
                } else {
                    None
                };
                let resident = Resident::new(event, item_bytes, item_is_streaming, &state.budget);
                let item = EntryItem::new(
                    resident,
                    lane,
                    replaceable,
                    process_lease,
                    self.0.process_budget.is_some(),
                );
                if !item.admitted() {
                    if !replaceable {
                        state.ring.clear();
                        state.ring_bytes = 0;
                    }
                } else if self.0.retained > 0 && item_bytes <= self.0.max_ring_bytes {
                    state.ring.push_back(item.clone());
                    state.ring_bytes += item_bytes;
                }
                let mut queues = Vec::new();
                for id in state.entries.matching(&item) {
                    if let Some(queue) = state.entries.queue(id) {
                        if queue.active.load(Ordering::Acquire) {
                            queues.push((
                                id,
                                queue.clone(),
                                queue.issued.fetch_add(1, Ordering::Relaxed),
                            ));
                        } else {
                            state.entries.remove(id);
                        }
                    }
                }
                (item, queues)
            };
            for (id, queue, ticket) in queues {
                if !queue.active.load(Ordering::Acquire) {
                    continue;
                }
                let (wake, overflowed, dropped) = {
                    let mut backlog = lock(&queue.state);
                    let wake = backlog.deliver_shared(&queue, ticket, &item);
                    (wake, backlog.overflowed, backlog.dropped.take())
                };
                if let Some(dropped) = dropped {
                    self.report_overflow(&queue, dropped, Some(lane));
                }
                if let Some(position) = wake {
                    self.0.wakes.schedule(id, &queue, position);
                }
                if overflowed {
                    operations::record(Metric::EventSubscriberOverflow, 1, Outcome::Busy);
                    queue.active.store(false, Ordering::Release);
                    lock(&self.0.state).entries.remove(id);
                }
            }
        }
        operations::record(
            Metric::EventPublicationMicros,
            started.elapsed().as_micros() as u64,
            Outcome::Ok,
        );
    }
}

impl DurableRecovery {
    pub fn page(&self, after: i64, limit: usize) -> Result<Vec<Event>, DurableResumeError> {
        if after < -1 || !(1..=512).contains(&limit) {
            return Err(DurableResumeError::InvalidCursor);
        }
        if after > self.sequence {
            return Err(DurableResumeError::Ahead {
                latest: self.sequence,
            });
        }
        if after == self.sequence {
            return Ok(Vec::new());
        }
        let first = std::mem::take(&mut *lock(&self.first));
        if after == -1 && (first.len() >= limit || first.last().is_some_and(|item| {
            matches!(&item.payload, Payload::Durable(event) if event.seq == self.sequence)
        })) {
            return Ok(first.into_iter().take(limit).map(|item| {
                let Payload::Durable(event) = &item.payload else { unreachable!() };
                event.clone()
            }).collect());
        }
        self.read_page(&self.client.snapshot()?, after, limit)
    }

    fn read_page(
        &self,
        snapshot: &Snapshot,
        after: i64,
        limit: usize,
    ) -> Result<Vec<Event>, DurableResumeError> {
        let aggregate = self.session.as_lossless();
        let prefix = tuple_key(&[KeyPart::String(aggregate)]);
        let lower = tuple_key(&[KeyPart::String(aggregate), KeyPart::I64(after)]);
        let upper = tuple_key(&[KeyPart::String(aggregate), KeyPart::I64(self.sequence)]);
        let session = String::from_utf16_lossy(&aggregate.code_units().collect::<Vec<_>>());
        let mut events = Vec::new();
        let next_sequence = |after: i64| {
            let next = after.checked_add(1)?;
            if (1..=self.reserved_through).contains(&next) {
                self.reserved_through.checked_add(1)
            } else {
                Some(next)
            }
        };
        let mut expected = next_sequence(after);
        let mut cursor = None;
        while events.len() < limit {
            let rows = snapshot.index_range_each::<EventTable>(
                "event_aggregate_seq_idx",
                IndexQuery {
                    lower: Bound::Excluded(&lower),
                    upper: Bound::Included(&upper),
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: cursor.as_ref(),
                    limit: limit - events.len(),
                },
            )?;
            let Some((last, _)) = rows.last() else { break };
            let last = last.clone();
            for (_, row) in rows {
                let Ok(event) = row else {
                    crate::skip::report("event feed", &session, crate::skip::UNREADABLE);
                    expected = expected.and_then(next_sequence);
                    continue;
                };
                if Some(event.seq) != expected {
                    return Err(DurableResumeError::Gap {
                        expected: expected.unwrap_or(self.sequence),
                    });
                }
                expected = next_sequence(event.seq);
                events.push(event);
            }
            cursor = Some(last);
        }
        if events.len() < limit
            && let Some(expected) = expected
            && expected <= self.sequence
        {
            return Err(DurableResumeError::Gap { expected });
        }
        Ok(events)
    }
}

impl Subscriber {
    pub fn gap(&self) -> Option<GapReport> {
        lock(&self.queue.state).gap
    }

    pub fn next(&self) -> Result<Option<Arc<Item>>, Overflow> {
        let mut backlog = lock(&self.queue.state);
        if backlog.overflowed {
            return Err(Overflow {
                capacity: self.queue.capacity,
            });
        }
        let item = backlog.items.pop_front();
        if let Some(ref item) = item {
            if item.streaming() {
                backlog.streaming_count = backlog.streaming_count.saturating_sub(1);
            }
            if item.replaceable {
                backlog.replaceable_count = backlog.replaceable_count.saturating_sub(1);
            }
            backlog.queued_bytes = backlog.queued_bytes.saturating_sub(item.bytes());
        }
        if backlog.items.is_empty() {
            backlog.wake_position = None;
        }
        let depth = backlog.items.len();
        drop(backlog);
        if let Some(item) = &item
            && operations::recording()
        {
            operations::record(Metric::EventSubscriberDepth, depth as u64, Outcome::Ok);
            operations::record(
                Metric::EventSubscriberLagMicros,
                item.published().elapsed().as_micros() as u64,
                Outcome::Ok,
            );
        }
        Ok(item.map(|buffered| buffered.item().clone()))
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        self.queue.active.store(false, Ordering::Release);
        if let Some(shared) = self.shared.upgrade() {
            lock(&shared.state).entries.remove(self.id);
            shared.wakes.cancel(self.id);
        }
    }
}

fn streaming(item: &Item) -> bool {
    matches!(
        &item.payload,
        Payload::Ephemeral(event)
            if matches!(
                event.data,
                Data::SessionTextDelta(_)
                    | Data::SessionReasoningDelta(_)
                    | Data::SessionToolInputDelta(_)
                    | Data::SessionToolProgress(_)
                    | Data::SessionCompactionDelta(_)
            )
    )
}

fn classify_lane(item: &Item) -> EventLane {
    match &item.payload {
        Payload::Durable(event) => match event.type_.as_str() {
            Some(kind)
                if kind.starts_with("session.deleted.")
                    || kind.starts_with("session.aborted.")
                    || kind.starts_with("session.stopped.")
                    || kind.starts_with("session.interrupted.")
                    || kind.starts_with("session.removed.")
                    || kind.starts_with("permission.")
                    || kind.starts_with("guardrail.")
                    || kind.starts_with("question.")
                    || kind.starts_with("form.") =>
            {
                EventLane::Controls
            }
            Some(kind)
                if kind.starts_with("session.input.admitted.")
                    || kind.starts_with("session.prompt.") =>
            {
                EventLane::PromptAndWriteIntents
            }
            _ => EventLane::ReliableDelivery,
        },
        Payload::Ephemeral(event) => match event.data {
            Data::SessionTextDelta(_)
            | Data::SessionReasoningDelta(_)
            | Data::SessionToolInputDelta(_)
            | Data::SessionToolProgress(_)
            | Data::SessionCompactionDelta(_) => EventLane::LiveDeltas,
            Data::PermissionAsked(_)
            | Data::PermissionReplied(_)
            | Data::PermissionCancelled(_)
            | Data::PermissionDeferred(_)
            | Data::GuardrailAsked(_)
            | Data::GuardrailCancelled(_)
            | Data::GuardrailReplied(_)
            | Data::GuardrailDecided(_)
            | Data::GuardrailDeferred(_)
            | Data::QuestionAsked(_)
            | Data::QuestionReplied(_)
            | Data::QuestionRejected(_)
            | Data::QuestionTimedOut(_)
            | Data::QuestionDeferred(_)
            | Data::FormCreated(_)
            | Data::FormReplied(_)
            | Data::FormCancelled(_)
            | Data::FormTimedOut(_)
            | Data::FormDeferred(_)
            | Data::FormAssessed(_)
            | Data::CoordinationRequestEscalated(_)
            | Data::CoordinationUpdated(_)
            | Data::TuiCommandExecute(_)
            | Data::TuiSessionSelect(_) => EventLane::Controls,
            Data::TuiPromptAppend(_) => EventLane::PromptAndWriteIntents,
            Data::SessionUsageUpdated(_)
            | Data::SessionPredictionUpdated(_)
            | Data::SessionDiagnosticsUpdated(_)
            | Data::ProviderQuotaPace(_) => EventLane::AnalyticsHints,
            Data::FilesystemChanged(_)
            | Data::VcsBranchUpdated(_)
            | Data::McpStatusChanged(_)
            | Data::McpResourcesChanged(_) => EventLane::ProjectionHints,
            Data::InstallationUpdated(_) | Data::InstallationUpdateAvailable(_) => {
                EventLane::Maintenance
            }
            _ => EventLane::ReliableDelivery,
        },
    }
}

mod weight;
use weight::estimate_item_bytes;

fn matches(scope: &Scope, item: &Item) -> bool {
    match (scope, &item.payload) {
        (Scope::Global, _) => true,
        (Scope::Session(id), Payload::Durable(event)) => id.as_lossless() == &event.aggregate_id,
        (Scope::Session(id), Payload::Ephemeral(event)) => event.session.as_ref() == Some(id),
    }
}

fn matches_types(types: Option<&[String]>, item: &Item) -> bool {
    types.is_none_or(|types| {
        let event_type = match &item.payload {
            Payload::Durable(event) => event.type_.as_str(),
            Payload::Ephemeral(event) => Some(event.data.name()),
        };
        types.iter().any(|name| Some(name.as_str()) == event_type)
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
pub mod ephemeral;
pub use ephemeral::Data;
mod routing;
mod wake;

#[cfg(test)]
#[path = "event_feed/unbounded_tests.rs"]
mod unbounded_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use ycoding_schema::{
        ObjectEncoder,
        llm::{ToolContent, ToolTextContent},
        project,
        schema::{AbsolutePath, NonNegativeInt},
        session_message,
    };
    use ycoding_store::{
        Metadata, Options, Store, native,
        project::{Project, ProjectTable},
        session::NewEvent,
    };

    fn disposable_store() -> Store {
        Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([23; 16], 1),
        )
        .unwrap()
    }

    #[compio::test]
    async fn usage_point_and_overflow_publish_committed_values_without_starting_maintenance() {
        use crate::session::read_pipeline::MAINTENANCE_STARTS;
        let (store, sessions, created) = crate::session::store::tests::refinement_session().await;
        let client = store.client();
        let governor = Arc::new(Governor::new(
            std::thread::available_parallelism().unwrap().get(),
        ));
        governor.evaluate(
            crate::exec::governor::GaugeSample {
                active_sessions: sessions.index_snapshot().unwrap().len(),
                ..Default::default()
            },
            Instant::now(),
        );
        let usage = UsagePublisher::with_governor(2, governor);
        let feed = Feed::attach_internal(
            &client,
            RETAINED_ITEMS,
            SUBSCRIBER_CAPACITY,
            MAX_RING_BYTES,
            MAX_SUBSCRIBER_BYTES,
            None,
            usage.clone(),
        );
        let subscriber = feed
            .subscribe_types(
                Scope::Session(created.id.clone()),
                &["session.usage.updated"],
                || {},
            )
            .unwrap();
        let position = client.projection_position();
        let starts = MAINTENANCE_STARTS.get();
        let mut failures = 0;
        for work in [UsageWork::Session(created.id.clone()), UsageWork::Rescan] {
            assert!(usage.process(&feed, work, &mut failures, &mut None));
            assert_eq!(failures, 0);
            let event = subscriber.next().unwrap().unwrap();
            let Payload::Ephemeral(Ephemeral {
                data: Data::SessionUsageUpdated(value),
                location,
                ..
            }) = &event.payload
            else {
                panic!("usage was not published")
            };
            assert_eq!(value.session_id, created.id);
            assert_eq!(value.cost, created.cost);
            assert_eq!(value.tokens, created.tokens);
            assert_eq!(location.as_ref(), Some(&created.location));
            assert!(subscriber.next().unwrap().is_none());
            assert_eq!(client.projection_position(), position);
        }
        assert_eq!(
            MAINTENANCE_STARTS.get(),
            starts,
            "usage attached the ordinary projection worker"
        );
        assert_eq!(
            sessions.get_cached(&created.id).unwrap().unwrap().info,
            created
        );
        drop(subscriber);
        drop(feed);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn usage_publisher_overflow_rescan_delivers_all_sessions_without_silent_loss() {
        let store = disposable_store();
        store
            .submit(|tx| {
                ProjectTable::insert(
                    tx,
                    &Project {
                        id: "prj_usage".into(),
                        worktree: "/synthetic".into(),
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
            .await
            .unwrap();

        let service = crate::session::store::Service::new(store.client());
        let project_id = project::Id::new("prj_usage").unwrap();
        let loc = location::Ref {
            directory: AbsolutePath::new("/synthetic").unwrap(),
            workspace_id: None,
        };
        let mut expected = BTreeSet::new();
        let mut ids = Vec::new();
        for index in 0..5 {
            let id = session::Id::new(format!("ses_usage_{index}")).unwrap();
            expected.insert(format!("ses_usage_{index}"));
            service
                .create(NewEvent {
                    id: format!("evt_create_{index}").into(),
                    aggregate_id: id.as_lossless().clone(),
                    created: 1_000 + index as i64,
                    type_: "session.created.2".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &id)
                        .field("projectID", &project_id)
                        .field("scope", &session::Scope::Bound)
                        .field("location", &loc)
                        .field("title", &LosslessString::from("Usage"))
                        .field("created", &(1_000.0 + index as f64))
                        .finish(),
                })
                .await
                .unwrap();
            ids.push(id);
        }

        let feed = Feed::attach_internal(
            &store.client(),
            RETAINED_ITEMS,
            SUBSCRIBER_CAPACITY,
            MAX_RING_BYTES,
            MAX_SUBSCRIBER_BYTES,
            None,
            UsagePublisher::with_capacity(2),
        );
        let subscriber = feed
            .subscribe_types(Scope::Global, &["session.usage.updated"], || {})
            .unwrap();

        // Fill past the small usage queue capacity (2) before the worker drains.
        {
            let mut state = lock(&feed.0.usage.state);
            state.started = true;
            for id in &ids {
                if state.queue.len() >= feed.0.usage.capacity {
                    state.overflow_rescan = true;
                } else {
                    state.pending.insert(id.clone());
                    state.queue.push_back(id.clone());
                }
            }
            assert!(state.overflow_rescan);
            assert_eq!(state.queue.len(), 2);
            state.started = false;
        }
        // Trigger worker start via enqueue of an already-overflowing session ID.
        feed.0.usage.enqueue(&feed.0, ids[4].clone());

        let mut received = BTreeSet::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while received.len() < expected.len() && Instant::now() < deadline {
            while let Some(item) = subscriber.next().unwrap() {
                if let Payload::Ephemeral(event) = &item.payload
                    && let Data::SessionUsageUpdated(usage) = &event.data
                    && let Some(id) = usage.session_id.as_lossless().as_str()
                {
                    received.insert(id.to_owned());
                }
            }
            if received.len() < expected.len() {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        }
        assert_eq!(received, expected);
        drop(subscriber);
        drop(feed);
        store.shutdown().unwrap();
    }

    #[test]
    fn tool_progress_is_shed_under_lossy_backpressure_while_durable_events_survive() {
        let store = disposable_store();
        let feed = Feed::attach_with(&store.client(), 16, 2);
        let ses = session::Id::new("ses_progress").unwrap();
        let msg = session_message::Id::new("msg_progress").unwrap();
        let (lossy, _) = feed
            .subscribe_with_watermark_lossy(Scope::Session(ses.clone()), None, || {})
            .unwrap();
        let durable_only = feed
            .subscribe_durable_only(Scope::Session(ses.clone()), None, || {})
            .unwrap();

        for index in 0..5 {
            feed.publish(Ephemeral {
                id: format!("evt_prog_{index}").into(),
                created: index,
                session: Some(ses.clone()),
                location: None,
                metadata: None,
                data: Data::SessionToolProgress(Box::new(ephemeral::ToolProgress {
                    session_id: ses.clone(),
                    assistant_message_id: msg.clone(),
                    call_id: "call_1".into(),
                    structured: JsonObject::default(),
                    content: vec![ToolContent::Text(ToolTextContent {
                        text: format!("chunk {index}").into(),
                    })],
                })),
            });
        }
        store
            .client()
            .submit(|tx| {
                ycoding_store::session::append(
                    tx,
                    &NewEvent {
                        id: "evt_exec_1".into(),
                        aggregate_id: "ses_progress".into(),
                        created: 10,
                        type_: "session.execution.started.1".into(),
                        data: ycoding_schema::parse_json("{}").unwrap(),
                    },
                    None,
                )?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(store.drain_observers(std::time::Duration::from_secs(5)));

        let mut saw_durable = false;
        while let Some(item) = lossy.next().unwrap() {
            if matches!(
                &item.payload,
                Payload::Durable(ev) if ev.type_.as_str() == Some("session.execution.started.1")
            ) {
                saw_durable = true;
            }
        }
        assert!(saw_durable);
        assert_eq!(feed.subscribers(), 2);

        let mut durable_items = Vec::new();
        while let Some(item) = durable_only.next().unwrap() {
            assert!(matches!(item.payload, Payload::Durable(_)));
            durable_items.push(item);
        }
        assert_eq!(durable_items.len(), 1);
        store.shutdown().unwrap();
    }

    #[test]
    fn rejected_subscription_leaves_no_worker_behind() {
        let store = disposable_store();
        let feed = Feed::attach_internal(
            &store.client(),
            10,
            10,
            512,
            512,
            None,
            UsagePublisher::new(),
        );
        assert!(matches!(
            feed.subscribe(Scope::Global, Some(20), || {}),
            Err(ResumeError::Ahead { .. })
        ));
        assert_eq!(feed.0.wakes.workers(), 0);
        let subscriber = feed.subscribe(Scope::Global, None, || {}).unwrap();
        assert_eq!(feed.0.wakes.workers(), 1);
        drop(subscriber);
    }

    #[test]
    fn one_oversized_event_cannot_bypass_the_ring_or_subscriber_budget() {
        let store = disposable_store();
        let feed = Feed::attach_internal(
            &store.client(),
            10,
            10,
            512,
            512,
            None,
            UsagePublisher::new(),
        );
        let strict = feed
            .subscribe_durable_only(Scope::Global, None, || {})
            .unwrap();
        store
            .submit(|tx| {
                ycoding_store::session::append(
                    tx,
                    &NewEvent {
                        id: "evt_oversized".into(),
                        aggregate_id: "ses_large".into(),
                        created: 1,
                        type_: "session.execution.started.1".into(),
                        data: ycoding_schema::JsonValue::String("a".repeat(4096).into()),
                    },
                    None,
                )
                .map(drop)
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(store.drain_observers(std::time::Duration::from_secs(5)));
        assert!(strict.next().is_err());
        assert_eq!(lock(&feed.0.state).ring_bytes, 0);
        assert!(matches!(
            feed.subscribe(Scope::Global, Some(0), || {}),
            Err(ResumeError::Gap { .. })
        ));
        let (_, recovery) = feed
            .subscribe_durable_session(session::Id::new("ses_large").unwrap(), || {})
            .unwrap();
        assert_eq!(recovery.page(-1, 1).unwrap().len(), 1);
    }

    #[test]
    fn byte_bounded_ring_and_subscriber_queues_enforce_memory_limits() {
        let store = disposable_store();
        let feed = Feed::attach_internal(
            &store.client(),
            100,
            100,
            2_048,
            2_048,
            None,
            UsagePublisher::new(),
        );
        let ses = session::Id::new("ses_bytes").unwrap();
        let msg = session_message::Id::new("msg_bytes").unwrap();
        let (lossy, _) = feed
            .subscribe_with_watermark_lossy(Scope::Session(ses.clone()), None, || {})
            .unwrap();
        let (strict, _) = feed
            .subscribe_with_watermark(Scope::Session(ses.clone()), None, || {})
            .unwrap();

        let chunk: LosslessString = "a".repeat(900).into();
        for index in 0..8 {
            feed.publish(Ephemeral {
                id: format!("evt_big_{index}").into(),
                created: index,
                session: Some(ses.clone()),
                location: None,
                metadata: None,
                data: Data::SessionTextDelta(Box::new(ephemeral::Fragment {
                    session_id: ses.clone(),
                    assistant_message_id: msg.clone(),
                    ordinal: NonNegativeInt::new(0).unwrap(),
                    delta: chunk.clone(),
                })),
            });
        }
        {
            let state = lock(&feed.0.state);
            assert!(state.ring.len() <= 2, "ring len was {}", state.ring.len());
            assert!(
                state.ring_bytes <= 2_048,
                "ring bytes was {}",
                state.ring_bytes
            );
        }
        // Strict subscriber hit the byte cap well before item capacity (100).
        assert!(strict.next().is_err());

        // Lossy subscriber stayed within byte cap and still accepts a durable event.
        {
            let backlog = lock(&lossy.queue.state);
            assert!(
                backlog.queued_bytes <= 2_048,
                "queued bytes was {}",
                backlog.queued_bytes
            );
        }
        store
            .client()
            .submit(|tx| {
                ycoding_store::session::append(
                    tx,
                    &NewEvent {
                        id: "evt_durable_bytes".into(),
                        aggregate_id: "ses_bytes".into(),
                        created: 100,
                        type_: "session.execution.started.1".into(),
                        data: ycoding_schema::parse_json("{}").unwrap(),
                    },
                    None,
                )?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(store.drain_observers(std::time::Duration::from_secs(5)));

        let mut saw_durable = false;
        while let Some(item) = lossy.next().unwrap() {
            if matches!(
                &item.payload,
                Payload::Durable(ev) if ev.type_.as_str() == Some("session.execution.started.1")
            ) {
                saw_durable = true;
            }
        }
        assert!(saw_durable);
        store.shutdown().unwrap();
    }

    #[test]
    fn feed_attach_charges_process_wide_budget_registry_once() {
        use crate::exec::budgets::{BudgetRegistry, EventLane};

        let store = disposable_store();
        let feed = Feed::attach(&store.client());
        let before = BudgetRegistry::global()
            .lane_usage(EventLane::ReliableDelivery)
            .physical_bytes;
        let sub_a = feed.subscribe(Scope::Global, None, || {}).unwrap();
        let sub_b = feed.subscribe(Scope::Global, None, || {}).unwrap();
        let mut id = String::with_capacity(64 * 1024);
        id.push_str("evt_global_budget");
        feed.publish(Ephemeral {
            id: id.into(),
            created: 1,
            session: None,
            location: None,
            metadata: None,
            data: Data::ConfigUpdated(Box::new(ycoding_schema::config::Empty)),
        });
        let after = BudgetRegistry::global()
            .lane_usage(EventLane::ReliableDelivery)
            .physical_bytes;
        assert!(
            after >= before + 64 * 1024,
            "Feed::attach must charge process-wide BudgetRegistry (before={before}, after={after})"
        );
        let item_a = sub_a.next().unwrap().unwrap();
        let item_b = sub_b.next().unwrap().unwrap();
        assert!(Arc::ptr_eq(&item_a, &item_b));
        drop(item_a);
        drop(item_b);
        drop(sub_a);
        drop(sub_b);
        drop(feed);
        store.shutdown().unwrap();
    }

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_full_queue_and_an_exhausted_budget_are_logged_apart_once_per_burst_without_payload() {
        let lines = Lines::default();
        let writer = lines.clone();
        let log = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        let store_full = disposable_store();
        let store_budget = disposable_store();
        let full = Feed::attach_with(&store_full.client(), 4, 2);
        let budget = Feed::attach_with_budget(
            &store_budget.client(),
            4,
            64,
            Arc::new(BudgetRegistry::new()),
        );
        let event = |id: String| Ephemeral {
            id: id.into(),
            created: 1,
            session: None,
            location: None,
            metadata: None,
            data: Data::ConfigUpdated(Box::new(ycoding_schema::config::Empty)),
        };
        tracing::subscriber::with_default(log, || {
            for burst in 0..3 {
                let queued = full.subscribe(Scope::Global, None, || {}).unwrap();
                for index in 0..3 {
                    full.publish(event(format!("evt_private_{burst}_{index}")));
                }
                assert!(queued.next().is_err());
            }
            let starved = budget.subscribe(Scope::Global, None, || {}).unwrap();
            budget.publish(event(format!(
                "evt_private_{}",
                "x".repeat(17 * 1024 * 1024)
            )));
            assert!(starved.next().is_err());
        });
        let text = String::from_utf8(lock(&lines.0).clone()).unwrap();
        let logged = text
            .lines()
            .filter(|line| line.contains("event feed subscriber overflowed"))
            .collect::<Vec<_>>();
        assert_eq!(logged.len(), 2, "{text}");
        assert!(logged[0].contains(r#"reason="queue_capacity""#), "{text}");
        assert!(logged[0].contains("held_items=2"), "{text}");
        assert!(!logged[0].contains("held_bytes=0"), "{text}");
        assert!(logged[1].contains(r#"reason="process_budget""#), "{text}");
        assert!(logged[1].contains("held_items=0"), "{text}");
        assert!(
            logged.iter().all(|line| line.contains("event_feed.rs:")),
            "{text}"
        );
        assert!(!text.contains("evt_private"), "{text}");
        store_full.shutdown().unwrap();
        store_budget.shutdown().unwrap();
    }

    #[test]
    fn process_wide_budget_charges_shared_once_protects_controls_and_reports_typed_gap() {
        use ycoding_schema::DomainDecode;

        let registry = Arc::new(BudgetRegistry::new());
        let store_a = disposable_store();
        let store_b = disposable_store();
        let feed_a = Feed::attach_with_budget(&store_a.client(), 64, 64, Arc::clone(&registry));
        let feed_b = Feed::attach_with_budget(&store_b.client(), 64, 64, Arc::clone(&registry));
        let ses = session::Id::new("ses_ctrl").unwrap();
        let msg = session_message::Id::new("msg_ctrl").unwrap();

        let sub_a1 = feed_a.subscribe(Scope::Global, None, || {}).unwrap();
        let sub_a2 = feed_a.subscribe(Scope::Global, None, || {}).unwrap();
        let controls = feed_a
            .subscribe_types(Scope::Global, &["question.replied"], || {})
            .unwrap();
        let sub_b = feed_b.subscribe(Scope::Global, None, || {}).unwrap();

        let mut first_id = String::with_capacity(1024 * 1024);
        first_id.push_str("evt_shared_1");
        feed_a.publish(Ephemeral {
            id: first_id.into(),
            created: 1,
            session: None,
            location: None,
            metadata: None,
            data: Data::ConfigUpdated(Box::new(ycoding_schema::config::Empty)),
        });
        let charged = registry.total_physical_bytes();
        assert!((1024 * 1024..2 * 1024 * 1024).contains(&charged));
        assert_eq!(
            registry
                .lane_usage(EventLane::ReliableDelivery)
                .physical_bytes,
            charged
        );

        let delta_chunk: LosslessString = "d".repeat(1024 * 1024).into();
        for index in 0..10 {
            feed_a.publish(Ephemeral {
                id: format!("evt_delta_{index}").into(),
                created: index,
                session: Some(ses.clone()),
                location: None,
                metadata: None,
                data: Data::SessionTextDelta(Box::new(ephemeral::Fragment {
                    session_id: ses.clone(),
                    assistant_message_id: msg.clone(),
                    ordinal: NonNegativeInt::new(0).unwrap(),
                    delta: delta_chunk.clone(),
                })),
            });
        }
        assert!(
            registry.lane_usage(EventLane::LiveDeltas).coalesced >= 1,
            "exhausting 8 MiB LiveDeltas must coalesce replaceable deltas"
        );
        assert!(
            registry.lane_usage(EventLane::LiveDeltas).physical_bytes <= 8 * 1024 * 1024,
            "LiveDeltas must stay within its 8 MiB envelope"
        );

        for index in 0..16 {
            let mut id = String::with_capacity(1024 * 1024);
            id.push_str(&format!("evt_rel_b_{index}"));
            feed_b.publish(Ephemeral {
                id: id.into(),
                created: index,
                session: None,
                location: None,
                metadata: None,
                data: Data::ConfigUpdated(Box::new(ycoding_schema::config::Empty)),
            });
        }
        assert!(
            sub_b.next().is_err(),
            "exhausting shared 16 MiB ReliableDelivery across two feeds must overflow"
        );
        let gap = sub_b
            .gap()
            .expect("overflowed subscriber must expose typed GapReport");
        assert_eq!(gap.reason, GapReason::ProcessBudget);
        assert!(matches!(
            feed_b.subscribe(Scope::Global, Some(0), || {}),
            Err(ResumeError::Gap { .. })
        ));

        let req = ycoding_schema::question::Id::decode(&ycoding_schema::JsonValue::String(
            "que_ctrl_1".into(),
        ))
        .unwrap();
        feed_a
            .emit(
                Data::QuestionReplied(Box::new(ycoding_schema::question::RepliedData {
                    session_id: ses.clone(),
                    request_id: req.clone(),
                    answers: vec![],
                })),
                None,
            )
            .unwrap();
        let delivered = controls
            .next()
            .expect("control subscriber must stay independent of bulk/delta exhaustion")
            .expect("control event must be delivered");
        assert!(matches!(
            &delivered.payload,
            Payload::Ephemeral(ev) if matches!(&ev.data, Data::QuestionReplied(data) if data.request_id == req)
        ));

        drop(delivered);
        drop(controls);
        drop(sub_a1);
        drop(sub_a2);
        drop(sub_b);
        drop(feed_a);
        drop(feed_b);
        assert_eq!(registry.total_physical_bytes(), 0);
        store_a.shutdown().unwrap();
        store_b.shutdown().unwrap();
    }

    #[compio::test]
    async fn usage_publisher_respects_governor_permits_batch_limits_and_starvation_free_progress() {
        use crate::exec::{budgets::MIB, governor::GaugeSample};

        let store = disposable_store();
        store
            .submit(|tx| {
                ProjectTable::insert(
                    tx,
                    &Project {
                        id: "prj_gov".into(),
                        worktree: "/tmp/gov".into(),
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
            .await
            .unwrap();
        let service = crate::session::store::Service::new(store.client());
        let project_id = project::Id::new("prj_gov").unwrap();
        let loc = location::Ref {
            directory: AbsolutePath::new("/tmp/gov").unwrap(),
            workspace_id: None,
        };
        let mut expected = BTreeSet::new();
        for index in 0..10 {
            let id_str = format!("ses_gov_{index:02}");
            expected.insert(id_str.clone());
            let id = session::Id::new(id_str).unwrap();
            service
                .create(NewEvent {
                    id: format!("evt_gov_{index}").into(),
                    aggregate_id: id.as_lossless().clone(),
                    created: 1_000 + index as i64,
                    type_: "session.created.2".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &id)
                        .field("projectID", &project_id)
                        .field("scope", &session::Scope::Bound)
                        .field("location", &loc)
                        .field("title", &LosslessString::from("Gov"))
                        .field("created", &(1_000.0 + index as f64))
                        .finish(),
                })
                .await
                .unwrap();
        }

        let governor = Arc::new(Governor::new(12));
        governor.evaluate(
            GaugeSample {
                managed_bytes: 146 * MIB,
                active_sessions: 2,
                ..GaugeSample::default()
            },
            Instant::now(),
        );
        assert_eq!(governor.current().optional_cpu_permits, 0);

        let publisher = UsagePublisher::with_governor(2, Arc::clone(&governor));
        let feed = Feed::attach_internal(
            &store.client(),
            RETAINED_ITEMS,
            SUBSCRIBER_CAPACITY,
            MAX_RING_BYTES,
            MAX_SUBSCRIBER_BYTES,
            None,
            Arc::clone(&publisher),
        );
        let subscriber = feed
            .subscribe_types(Scope::Global, &["session.usage.updated"], || {})
            .unwrap();
        feed.0.usage.rescan(&feed.0);

        let mut received = BTreeSet::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while received.len() < expected.len() && Instant::now() < deadline {
            while let Some(item) = subscriber.next().unwrap() {
                if let Payload::Ephemeral(event) = &item.payload
                    && let Data::SessionUsageUpdated(usage) = &event.data
                    && let Some(id) = usage.session_id.as_lossless().as_str()
                {
                    received.insert(id.to_owned());
                }
            }
            if received.len() < expected.len() {
                crate::exec::sleep(Duration::from_millis(15)).await;
            }
        }
        assert_eq!(received, expected);
        assert!(
            publisher.rescan_slices.load(Ordering::Acquire) >= 2,
            "10 sessions under starvation slice cap (8) must split across >= 2 cursor slices"
        );
        drop(subscriber);
        drop(feed);
        store.shutdown().unwrap();
    }
}
