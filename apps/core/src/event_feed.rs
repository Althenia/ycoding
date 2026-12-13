use std::{
    collections::{HashSet, VecDeque},
    ops::Bound,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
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
    first: Mutex<Vec<Buffered>>,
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
    observation: OnceLock<ycoding_store::Observation>,
    client: Client,
    retained: usize,
    capacity: usize,
    max_ring_bytes: usize,
    max_subscriber_bytes: usize,
    wakes: wake::Pool,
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
        })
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
                self.process(&feed, work, &mut consecutive_errors)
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
    fn process(&self, feed: &Feed, work: UsageWork, consecutive_errors: &mut u32) -> bool {
        let service = crate::session::store::Service::new(feed.0.client.clone());
        match work {
            UsageWork::Session(id) => match service.get(&id) {
                Ok(Some(session)) => {
                    *consecutive_errors = 0;
                    if feed
                        .emit(
                            Data::SessionUsageUpdated(Box::new(ephemeral::Usage {
                                session_id: id,
                                cost: session.cost,
                                tokens: session.tokens,
                            })),
                            Some(session.location),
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
            },
            UsageWork::Rescan => {
                let mut after = lock(&self.state).rescan_after.take();
                let mut rescan_failed = false;
                'page: {
                    if lock(&self.state).stopped {
                        return false;
                    }
                    let rows = match feed.0.client.snapshot().and_then(|snapshot| {
                        snapshot.scan::<tables::SessionTable>(
                            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                            Bound::Unbounded,
                            USAGE_RESCAN_PAGE,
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
                    let Some(last) = rows.last() else {
                        break 'page;
                    };
                    after = Some(tuple_key(&[KeyPart::String(&last.id)]));
                    for row in rows {
                        if lock(&self.state).stopped {
                            return false;
                        }
                        let Ok(id) = session::Id::new(row.id) else {
                            continue;
                        };
                        match service.get(&id) {
                            Ok(Some(session)) => {
                                *consecutive_errors = 0;
                                if feed
                                    .emit(
                                        Data::SessionUsageUpdated(Box::new(ephemeral::Usage {
                                            session_id: id,
                                            cost: session.cost,
                                            tokens: session.tokens,
                                        })),
                                        Some(session.location),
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
                                rescan_failed = true;
                                break;
                            }
                        }
                    }
                    if !rescan_failed && count == USAGE_RESCAN_PAGE {
                        lock(&self.state).rescan_after = after;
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
use budget::{Budget, Buffered, Resident};

struct State {
    latest: u64,
    budget: Arc<Mutex<Budget>>,
    ring: VecDeque<Buffered>,
    ring_bytes: usize,
    entries: routing::Registry,
    next_entry: u64,
}

struct Queue {
    capacity: usize,
    max_bytes: usize,
    strict: bool,
    active: AtomicBool,
    issued: std::sync::atomic::AtomicU64,
    state: Mutex<Backlog>,
    wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct Backlog {
    expected: u64,
    pending: std::collections::BTreeMap<u64, Buffered>,
    pending_bytes: usize,
    skipped: std::collections::BTreeMap<u64, u64>,
    items: VecDeque<Buffered>,
    streaming_count: usize,
    queued_bytes: usize,
    overflowed: bool,
    wake_position: Option<u64>,
}

impl Backlog {
    fn overflow(&mut self, position: u64) {
        *self = Self {
            overflowed: true,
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

    fn deliver(&mut self, queue: &Queue, ticket: u64, item: &Buffered) -> Option<u64> {
        if self.overflowed {
            return None;
        }
        if ticket != self.expected {
            if !self.make_room(queue, item) {
                if !queue.strict && item.streaming && self.skip(ticket) {
                    return None;
                }
                self.overflow(item.position);
                return self.wake_position;
            }
            self.pending_bytes += item.bytes;
            self.pending.insert(ticket, item.clone());
            return None;
        }
        let mut wake = None;
        let mut next = Some(item.clone());
        while let Some(item) = next {
            self.expected += 1;
            if self.make_room(queue, &item) {
                if self.wake_position.is_none() {
                    self.wake_position = Some(item.position);
                    wake = self.wake_position;
                }
                self.streaming_count += usize::from(item.streaming);
                self.queued_bytes += item.bytes;
                self.items.push_back(item);
            } else if queue.strict || !item.streaming {
                self.overflow(item.position);
                return self.wake_position;
            }
            if let Some(end) = self.skipped.remove(&self.expected) {
                self.expected = end;
            }
            next = self.pending.remove(&self.expected);
            if let Some(queued) = &next {
                self.pending_bytes -= queued.bytes;
            }
        }
        wake
    }

    fn make_room(&mut self, queue: &Queue, item: &Buffered) -> bool {
        if !item.admitted() || item.bytes > queue.max_bytes || queue.capacity == 0 {
            return false;
        }
        let available = queue.max_bytes - item.bytes;
        let fits = |state: &Self| {
            state.items.len() + state.pending.len() < queue.capacity
                && state.queued_bytes + state.pending_bytes <= available
        };
        if fits(self) {
            return true;
        }
        if queue.strict || item.streaming {
            return false;
        }
        if self.streaming_count > 0 {
            let mut count = self.items.len() + self.pending.len();
            self.items.retain(|queued| {
                if queued.streaming
                    && (count >= queue.capacity
                        || self.queued_bytes + self.pending_bytes > available)
                {
                    count -= 1;
                    self.streaming_count -= 1;
                    self.queued_bytes -= queued.bytes;
                    return false;
                }
                true
            });
        }
        while !fits(self) {
            let Some((&ticket, item)) = self.pending.iter().find(|(_, item)| item.streaming) else {
                return false;
            };
            self.pending_bytes -= item.bytes;
            self.pending.remove(&ticket);
            if !self.skip(ticket) {
                return false;
            }
        }
        true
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
        let feed = Self::attach_with(client, RETAINED_ITEMS, SUBSCRIBER_CAPACITY);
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
            UsagePublisher::new(),
        )
    }

    fn attach_internal(
        client: &Client,
        retained: usize,
        capacity: usize,
        max_ring_bytes: usize,
        max_subscriber_bytes: usize,
        usage: Arc<UsagePublisher>,
    ) -> Self {
        let feed = Self(Arc::new(Shared {
            observation: OnceLock::new(),
            client: client.clone(),
            retained,
            capacity,
            max_ring_bytes,
            max_subscriber_bytes,
            wakes: wake::Pool::new(),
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
            {
                let mut backlog = lock(&queue.state);
                backlog.overflow(position);
            }
            operations::record(Metric::EventSubscriberOverflow, 1, Outcome::Busy);
            self.0.wakes.schedule(id, &queue, position);
        }
        self.0.usage.rescan(&self.0);
    }

    pub fn watermark(&self) -> u64 {
        lock(&self.0.state).latest
    }

    pub fn subscribers(&self) -> usize {
        lock(&self.0.state).entries.len()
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
                let buffered = Resident::new(item, bytes, false, &budget);
                if !buffered.admitted() {
                    break;
                }
                first.push(buffered);
                remaining = rest;
            }
        }
        Ok((subscriber, recovery))
    }

    pub fn subscribe_recovery(
        &self,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.filtered(Scope::Global, types, RECOVERY_LIMIT, wake)
    }

    pub fn subscribe_consumer(
        &self,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.filtered(Scope::Global, types, WATCHER_LIMIT, wake)
    }

    pub fn subscribe_types(
        &self,
        scope: Scope,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.filtered(scope, types, MAX_SUBSCRIBERS, wake)
    }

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
            let bytes: usize = prefix.iter().map(|item| item.bytes).sum();
            let streaming = prefix.iter().filter(|item| item.streaming).count();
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
        for payload in payloads {
            let mut event = Item {
                position: 0,
                payload,
            };
            let item_bytes = estimate_item_bytes(&event);
            let item_is_streaming = streaming(&event);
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
                    state.ring_bytes -= evicted.bytes;
                }
                let item = Resident::new(event, item_bytes, item_is_streaming, &state.budget);
                if !item.admitted() {
                    state.ring.clear();
                    state.ring_bytes = 0;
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
                let (wake, overflowed) = {
                    let mut backlog = lock(&queue.state);
                    let wake = backlog.deliver(&queue, ticket, &item);
                    (wake, backlog.overflowed)
                };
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
        let rows = snapshot.index_range::<EventTable>(
            "event_aggregate_seq_idx",
            IndexQuery {
                lower: Bound::Excluded(&lower),
                upper: Bound::Included(&upper),
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit,
            },
        )?;
        let mut events = Vec::with_capacity(rows.len());
        let next_sequence = |after: i64| {
            let next = after.checked_add(1)?;
            if (1..=self.reserved_through).contains(&next) {
                self.reserved_through.checked_add(1)
            } else {
                Some(next)
            }
        };
        let mut expected = next_sequence(after);
        for row in rows {
            if Some(row.record.seq) != expected {
                return Err(DurableResumeError::Gap {
                    expected: expected.unwrap_or(self.sequence),
                });
            }
            expected = next_sequence(row.record.seq);
            events.push(row.record);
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
    pub fn next(&self) -> Result<Option<Arc<Item>>, Overflow> {
        let mut backlog = lock(&self.queue.state);
        if backlog.overflowed {
            return Err(Overflow {
                capacity: self.queue.capacity,
            });
        }
        let item = backlog.items.pop_front();
        if let Some(ref item) = item {
            if item.streaming {
                backlog.streaming_count = backlog.streaming_count.saturating_sub(1);
            }
            backlog.queued_bytes = backlog.queued_bytes.saturating_sub(item.bytes);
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
                item.published.elapsed().as_micros() as u64,
                Outcome::Ok,
            );
        }
        Ok(item.map(|buffered| buffered.item.clone()))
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
        let feed = Feed::attach_internal(&store.client(), 10, 10, 512, 512, UsagePublisher::new());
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
        let feed = Feed::attach_internal(&store.client(), 10, 10, 512, 512, UsagePublisher::new());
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
}
