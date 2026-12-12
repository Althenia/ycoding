use std::{
    collections::{HashSet, VecDeque},
    ops::Bound,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use ycoding_schema::{JsonObject, LosslessString, location, session};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{self as tables, Event, EventTable},
    tuple_key,
};

pub const RETAINED_ITEMS: usize = 4_096;
pub const SUBSCRIBER_CAPACITY: usize = 4_096;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeError {
    Gap { oldest: u64 },
    Ahead { latest: u64 },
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
    snapshot: Snapshot,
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

struct Shared {
    client: Client,
    retained: usize,
    capacity: usize,
    publication: Mutex<()>,
    state: Mutex<State>,
    usage: Arc<UsagePublisher>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.usage.stop();
    }
}

struct UsagePublisher {
    state: Mutex<UsageState>,
    wake: Condvar,
}

#[derive(Default)]
struct UsageState {
    queue: VecDeque<session::Id>,
    pending: HashSet<session::Id>,
    started: bool,
    stopped: bool,
}

impl UsagePublisher {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(UsageState::default()),
            wake: Condvar::new(),
        })
    }

    fn enqueue(self: &Arc<Self>, shared: &Arc<Shared>, id: session::Id) {
        let should_spawn = {
            let mut state = lock(&self.state);
            if state.stopped || state.pending.contains(&id) {
                return;
            }
            if state.queue.len() >= USAGE_QUEUE_CAPACITY
                && let Some(evicted) = state.queue.pop_front()
            {
                state.pending.remove(&evicted);
            }
            state.pending.insert(id.clone());
            state.queue.push_back(id);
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
            if thread::Builder::new()
                .name("ycoding-usage-feed".into())
                .spawn(move || publisher.run(weak))
                .is_err()
            {
                let mut state = lock(&self.state);
                state.started = false;
                eprintln!("Session usage worker unavailable");
                return;
            }
        }
        self.wake.notify_one();
    }

    fn stop(&self) {
        let mut state = lock(&self.state);
        state.stopped = true;
        state.queue.clear();
        state.pending.clear();
        self.wake.notify_all();
    }

    fn run(self: Arc<Self>, shared: Weak<Shared>) {
        loop {
            let id = {
                let mut state = lock(&self.state);
                loop {
                    if state.stopped {
                        return;
                    }
                    if let Some(id) = state.queue.pop_front() {
                        state.pending.remove(&id);
                        break id;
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
            let service = crate::session::store::Service::new(feed.0.client.clone());
            match service.get(&id) {
                Ok(Some(session)) => {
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
                Ok(None) => {}
                Err(ycoding_store::Error::Closed) => return,
                Err(_) => eprintln!("Session usage projection unavailable"),
            }
        }
    }
}

struct State {
    latest: u64,
    ring: VecDeque<Arc<Item>>,
    entries: routing::Registry,
    next_entry: u64,
}

struct Queue {
    capacity: usize,
    strict: bool,
    active: AtomicBool,
    state: Mutex<Backlog>,
    wake: Box<dyn Fn() + Send + Sync>,
}

struct Backlog {
    items: VecDeque<Arc<Item>>,
    overflowed: bool,
    wake_position: Option<u64>,
}

pub struct Subscriber {
    queue: Arc<Queue>,
    shared: Weak<Shared>,
    id: u64,
}

impl Feed {
    pub fn attach(client: &Client) -> Self {
        Self::attach_with(client, RETAINED_ITEMS, SUBSCRIBER_CAPACITY)
    }

    pub fn attach_with(client: &Client, retained: usize, capacity: usize) -> Self {
        let feed = Self(Arc::new(Shared {
            client: client.clone(),
            retained,
            capacity,
            publication: Mutex::new(()),
            state: Mutex::new(State {
                latest: 0,
                ring: VecDeque::new(),
                entries: routing::Registry::default(),
                next_entry: 0,
            }),
            usage: UsagePublisher::new(),
        }));
        let shared = Arc::downgrade(&feed.0);
        client.observe_events(move |events| {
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
                    )
                )
            }) {
                if event.type_.as_str() == Some("session.step.failed.1") {
                    let ycoding_schema::JsonValue::Object(data) = &event.data else {
                        continue;
                    };
                    if data.get(&"cost".into()).is_none() || data.get(&"tokens".into()).is_none() {
                        continue;
                    }
                }
                let Ok(id) = session::Id::new(event.aggregate_id.clone()) else {
                    continue;
                };
                feed.0.usage.enqueue(&feed.0, id);
            }
            true
        });
        feed
    }

    pub fn watermark(&self) -> u64 {
        lock(&self.0.state).latest
    }

    pub fn subscribers(&self) -> usize {
        let mut state = lock(&self.0.state);
        state.entries.prune();
        state.entries.len()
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
        self.subscribe_inner(scope, after, None, self.0.capacity, false, wake)
            .map(|(subscriber, _)| subscriber)
    }

    pub fn subscribe_with_watermark(
        &self,
        scope: Scope,
        after: Option<u64>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Subscriber, u64), ResumeError> {
        self.subscribe_inner(scope, after, None, self.0.capacity, true, wake)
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
        Ok((
            subscriber,
            DurableRecovery {
                position,
                sequence,
                session,
                snapshot,
                reserved_through,
            },
        ))
    }

    pub fn subscribe_types(
        &self,
        scope: Scope,
        types: &[&str],
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Subscriber, ResumeError> {
        self.subscribe_inner(
            scope,
            None,
            Some(types.iter().map(|name| (*name).into()).collect()),
            self.0.capacity,
            false,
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
            usize::MAX,
            false,
            wake,
        )
        .map(|(subscriber, _)| subscriber)
    }

    fn subscribe_inner(
        &self,
        scope: Scope,
        after: Option<u64>,
        types: Option<Vec<String>>,
        capacity: usize,
        strict: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Subscriber, u64), ResumeError> {
        let _publication = lock(&self.0.publication);
        let mut state = lock(&self.0.state);
        state.entries.prune();
        let mut items = VecDeque::new();
        if let Some(after) = after {
            if after > state.latest {
                return Err(ResumeError::Ahead {
                    latest: state.latest,
                });
            }
            let oldest = state
                .ring
                .front()
                .map_or(state.latest + 1, |item| item.position);
            if after + 1 < oldest {
                return Err(ResumeError::Gap { oldest });
            }
            items = state
                .ring
                .iter()
                .filter(|item| {
                    item.position > after
                        && matches(&scope, item)
                        && matches_types(types.as_deref(), item)
                })
                .cloned()
                .collect();
            if items.len() > capacity {
                return Err(ResumeError::Gap { oldest });
            }
        }
        let queue = Arc::new(Queue {
            capacity,
            strict,
            active: AtomicBool::new(true),
            state: Mutex::new(Backlog {
                items,
                overflowed: false,
                wake_position: None,
            }),
            wake: Box::new(wake),
        });
        let id = state.next_entry;
        state.next_entry += 1;
        state.entries.insert(id, scope, types, queue.clone());
        Ok((
            Subscriber {
                queue,
                shared: Arc::downgrade(&self.0),
                id,
            },
            state.latest,
        ))
    }

    fn publish_all(&self, payloads: impl IntoIterator<Item = Payload>) {
        let _publication = lock(&self.0.publication);
        let mut woken = Vec::new();
        for payload in payloads {
            let (item, queues) = {
                let mut state = lock(&self.0.state);
                state.latest += 1;
                let item = Arc::new(Item {
                    position: state.latest,
                    payload,
                });
                if state.ring.len() == self.0.retained {
                    state.ring.pop_front();
                }
                if self.0.retained > 0 {
                    state.ring.push_back(item.clone());
                }
                let mut queues = Vec::new();
                for id in state.entries.matching(&item) {
                    if let Some(queue) = state.entries.queue(id) {
                        if queue.active.load(Ordering::Acquire) {
                            queues.push((id, queue.clone()));
                        } else {
                            state.entries.remove(id);
                        }
                    }
                }
                (item, queues)
            };
            for (id, queue) in queues {
                if !queue.active.load(Ordering::Acquire) {
                    continue;
                }
                let overflowed = {
                    let mut backlog = lock(&queue.state);
                    if backlog.items.len() >= queue.capacity && !queue.strict {
                        if streaming(&item) {
                            continue;
                        }
                        if let Some(index) = backlog.items.iter().position(|item| streaming(item)) {
                            backlog.items.remove(index);
                        }
                    }
                    if backlog.items.len() < queue.capacity {
                        if backlog.wake_position.is_none() {
                            backlog.wake_position = Some(item.position);
                            woken.push((id, queue.clone(), item.position));
                        }
                        backlog.items.push_back(item.clone());
                        false
                    } else {
                        backlog.items.clear();
                        backlog.overflowed = true;
                        backlog.wake_position = Some(item.position);
                        woken.push((id, queue.clone(), item.position));
                        true
                    }
                };
                if overflowed {
                    queue.active.store(false, Ordering::Release);
                }
            }
        }
        drop(_publication);
        for (id, queue, position) in woken {
            wake::notify(id, &queue, position);
        }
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
        let aggregate = self.session.as_lossless();
        let prefix = tuple_key(&[KeyPart::String(aggregate)]);
        let lower = tuple_key(&[KeyPart::String(aggregate), KeyPart::I64(after)]);
        let upper = tuple_key(&[KeyPart::String(aggregate), KeyPart::I64(self.sequence)]);
        let rows = self.snapshot.index_range::<EventTable>(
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
        if backlog.items.is_empty() {
            backlog.wake_position = None;
        }
        Ok(item)
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        self.queue.active.store(false, Ordering::Release);
        if let Some(shared) = self.shared.upgrade() {
            lock(&shared.state).entries.remove(self.id);
        }
    }
}

fn streaming(item: &Item) -> bool {
    matches!(&item.payload, Payload::Ephemeral(event) if matches!(event.data,
        Data::SessionTextDelta(_) | Data::SessionReasoningDelta(_) |
        Data::SessionToolInputDelta(_) | Data::SessionCompactionDelta(_)))
}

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
