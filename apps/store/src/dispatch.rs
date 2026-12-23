use crate::{
    Error,
    analytics::operations::{self, Metric, Outcome},
    engine::WriteQueue,
    session::Event,
};
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock},
    thread,
    time::{Duration, Instant},
};

thread_local! {
    static SOURCE: std::cell::Cell<Option<thread::ThreadId>> = const { std::cell::Cell::new(None) };
}

pub(super) fn observing(writer: thread::ThreadId) -> bool {
    SOURCE.get() == Some(writer)
}

const MAX_OBSERVERS: usize = 64;
const MAX_BATCHES: usize = 256;
const MAX_EVENTS: usize = 4096;
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub(crate) enum Notice {
    Commit(Arc<Vec<&'static str>>),
    Events(Arc<Vec<Event>>, usize),
    Gap,
}

impl Notice {
    pub(super) fn events(events: Vec<Event>) -> Self {
        let mut bytes = events.capacity().saturating_mul(size_of::<Event>());
        if events.len() > MAX_EVENTS {
            return Self::Gap;
        }
        for event in &events {
            bytes = bytes
                .saturating_add(event.id.heap_bytes())
                .saturating_add(event.aggregate_id.heap_bytes())
                .saturating_add(event.type_.heap_bytes())
                .saturating_add(event.data.heap_bytes());
            if bytes > MAX_BYTES {
                return Self::Gap;
            }
        }
        Self::Events(Arc::new(events), bytes)
    }
}

type Callback = Box<dyn Fn(&Notice) -> bool + Send>;

#[derive(Default)]
struct Pending {
    callback: Option<Callback>,
    batches: VecDeque<(Instant, Notice)>,
    bytes: usize,
    events: usize,
    closed: bool,
    busy: bool,
}

struct Inbox {
    writer: thread::ThreadId,
    inboxes: std::sync::Weak<RwLock<Vec<Arc<Inbox>>>>,
    pool: std::sync::Weak<Pool>,
    pending: Mutex<Pending>,
    drained: Condvar,
}

impl Inbox {
    fn offer(self: &Arc<Self>, notice: &Notice, pool: &Arc<Pool>) -> bool {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return false;
        }
        let now = Instant::now();
        match notice {
            Notice::Commit(tables) if state.batches.len() >= MAX_BATCHES => {
                let Some((_, Notice::Commit(last))) = state.batches.back_mut() else {
                    unreachable!()
                };
                let last = Arc::make_mut(last);
                for table in tables.iter() {
                    if !last.contains(table) {
                        last.push(table);
                    }
                }
            }
            Notice::Commit(_) => state.batches.push_back((now, notice.clone())),
            Notice::Events(events, bytes)
                if state.bytes + bytes <= MAX_BYTES
                    && state.events + events.len() <= MAX_EVENTS
                    && (state.batches.len() < MAX_BATCHES
                        || matches!(state.batches.back(), Some((_, Notice::Events(..))))) =>
            {
                state.bytes += bytes;
                state.events += events.len();
                let full = state.batches.len() >= MAX_BATCHES;
                match state.batches.back_mut() {
                    Some((_, Notice::Events(last, total))) if full => {
                        Arc::make_mut(last).extend(events.iter().cloned());
                        *total += bytes;
                    }
                    _ => state.batches.push_back((now, notice.clone())),
                }
            }
            _ => {
                if !matches!(state.batches.back(), Some((_, Notice::Gap))) {
                    state.batches.push_back((now, Notice::Gap));
                }
            }
        }
        self.schedule(state, pool);
        true
    }

    fn schedule(self: &Arc<Self>, mut state: MutexGuard<'_, Pending>, pool: &Arc<Pool>) {
        if state.callback.is_none() {
            return;
        }
        let enqueue = !state.busy;
        state.busy = true;
        drop(state);
        let mut work = pool.state.lock().unwrap_or_else(PoisonError::into_inner);
        if enqueue {
            work.ready.push_back(self.clone());
        }
        pool.dispatch(work);
    }

    fn run(&self, pool: &Pool) {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let callback = state.callback.take().expect("one consumer per mailbox");
        while let Some((queued, batch)) = state.batches.pop_front() {
            drop(state);
            operations::record(
                Metric::StoreObserverLagMicros,
                queued.elapsed().as_micros() as u64,
                Outcome::Ok,
            );
            let active = catch_unwind(AssertUnwindSafe(|| callback(&batch))).unwrap_or(false);
            let (bytes, events) = match &batch {
                Notice::Events(events, bytes) => (*bytes, events.len()),
                _ => (0, 0),
            };
            drop(batch);
            state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            state.bytes -= bytes;
            state.events -= events;
            if !active {
                state.closed = true;
                let discarded = std::mem::take(&mut state.batches);
                drop(state);
                drop(discarded);
                state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                break;
            }
        }
        if state.closed {
            drop(state);
            let _ = catch_unwind(AssertUnwindSafe(|| drop(callback)));
            self.prune();
            state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        } else {
            state.callback = Some(callback);
        }
        pool.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running -= 1;
        state.busy = false;
        self.drained.notify_all();
    }

    fn prune(&self) {
        let Some(inboxes) = self.inboxes.upgrade() else {
            return;
        };
        let mut inboxes = inboxes.write().unwrap_or_else(PoisonError::into_inner);
        inboxes.retain(|entry| !std::ptr::eq(Arc::as_ptr(entry), self));
    }

    fn close(self: &Arc<Self>, discard: bool, defer_idle_drop: bool) {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        state.closed = true;
        let discarded = discard.then(|| {
            state.bytes = 0;
            state.events = 0;
            std::mem::take(&mut state.batches)
        });
        if !state.busy && !defer_idle_drop {
            let callback = state.callback.take();
            drop(state);
            drop(discarded);
            if let Some(callback) = callback {
                let _ = catch_unwind(AssertUnwindSafe(|| drop(callback)));
            }
            self.prune();
        } else {
            if let Some(pool) = self.pool.upgrade() {
                self.schedule(state, &pool);
            } else {
                drop(state);
            }
            drop(discarded);
        }
    }

    fn drain(&self, deadline: Instant) -> bool {
        let state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, _) = self
            .drained
            .wait_timeout_while(
                state,
                deadline.saturating_duration_since(Instant::now()),
                |s| s.busy,
            )
            .unwrap_or_else(PoisonError::into_inner);
        !state.busy
    }
}

#[must_use = "dropping an observation unregisters the observer; call detach() to keep it until the callback returns false or the store shuts down"]
pub struct Observation(Option<Arc<Inbox>>);

impl Observation {
    pub(crate) fn empty() -> Self {
        Self(None)
    }

    pub fn detach(mut self) {
        self.0.take();
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        if let Some(inbox) = self.0.take() {
            inbox.close(true, false);
        }
    }
}

#[derive(Default)]
struct Work {
    ready: VecDeque<Arc<Inbox>>,
    running: usize,
    workers: usize,
    retry_pending: bool,
    stopped: bool,
}

#[derive(Default)]
struct Pool {
    writer: std::sync::Weak<WriteQueue>,
    state: Mutex<Work>,
    ready: Condvar,
    retired: Condvar,
    #[cfg(test)]
    spawn_failures: std::sync::atomic::AtomicUsize,
}

impl Pool {
    fn dispatch(self: &Arc<Self>, mut work: MutexGuard<'_, Work>) {
        if work.ready.is_empty() {
            return;
        }
        if work.workers > work.running || work.workers == MAX_OBSERVERS {
            self.ready.notify_one();
            return;
        }
        if work.retry_pending {
            return;
        }
        work.workers += 1;
        drop(work);
        if let Err(error) = self.spawn() {
            let mut work = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            work.workers -= 1;
            self.retired.notify_all();
            let pending = work.ready.len();
            if pending != 0
                && !work.stopped
                && let Some(writer) = self.writer.upgrade()
            {
                work.retry_pending = true;
                drop(work);
                writer.retry_observers();
                tracing::warn!(%error, pending, "observer worker unavailable; scheduled recovery");
            } else {
                tracing::error!(%error, pending, "observer worker unavailable; replay may be required");
            }
        }
    }

    fn spawn(self: &Arc<Self>) -> std::io::Result<thread::JoinHandle<()>> {
        #[cfg(test)]
        if self
            .spawn_failures
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |remaining| remaining.checked_sub(1),
            )
            .is_ok()
        {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        let pool = self.clone();
        thread::Builder::new()
            .name("ycoding-observer".into())
            .spawn(move || pool.run())
    }

    fn run(self: Arc<Self>) {
        let mut work = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(inbox) = work.ready.pop_front() {
                work.running += 1;
                self.dispatch(work);
                SOURCE.set(Some(inbox.writer));
                inbox.run(&self);
                drop(inbox);
                work = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            } else if work.stopped {
                break;
            } else {
                let (next, timeout) = self
                    .ready
                    .wait_timeout(work, Duration::from_secs(5))
                    .unwrap_or_else(PoisonError::into_inner);
                work = next;
                if timeout.timed_out() && work.ready.is_empty() {
                    break;
                }
            }
        }
        work.workers -= 1;
        self.retired.notify_all();
    }
}

pub(crate) struct Dispatch {
    inboxes: Arc<RwLock<Vec<Arc<Inbox>>>>,
    pool: Arc<Pool>,
}

impl Dispatch {
    pub(super) fn new(queue: &Arc<WriteQueue>) -> Self {
        Self {
            pool: Arc::new(Pool {
                writer: Arc::downgrade(queue),
                ..Pool::default()
            }),
            inboxes: Arc::default(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.inboxes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub(super) fn recover(&self) {
        let mut work = self
            .pool
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if std::mem::take(&mut work.retry_pending) {
            self.pool.dispatch(work);
        }
    }

    pub(super) fn register(
        &self,
        writer: thread::ThreadId,
        deliver: impl Fn(&Notice) -> bool + Send + 'static,
    ) -> Result<Observation, Error> {
        let mut inboxes = self.inboxes.write().unwrap_or_else(PoisonError::into_inner);
        inboxes.retain(|inbox| {
            let state = inbox.pending.lock().unwrap_or_else(PoisonError::into_inner);
            !state.closed || state.busy
        });
        if inboxes.len() >= MAX_OBSERVERS {
            return Err(Error::QueueFull);
        }
        let work = self
            .pool
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if work.stopped {
            return Err(Error::Closed);
        }
        drop(work);
        let inbox = Arc::new(Inbox {
            writer,
            inboxes: Arc::downgrade(&self.inboxes),
            pool: Arc::downgrade(&self.pool),
            pending: Mutex::new(Pending {
                callback: Some(Box::new(deliver)),
                ..Pending::default()
            }),
            drained: Condvar::new(),
        });
        inboxes.push(inbox.clone());
        Ok(Observation(Some(inbox)))
    }

    pub(super) fn offer(&self, notice: Notice) {
        let mut stale = false;
        for inbox in self
            .inboxes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            if !inbox.offer(&notice, &self.pool) {
                stale = true;
            }
        }
        if stale {
            let mut inboxes = self.inboxes.write().unwrap_or_else(PoisonError::into_inner);
            inboxes.retain(|inbox| {
                let state = inbox.pending.lock().unwrap_or_else(PoisonError::into_inner);
                !state.closed || state.busy
            });
        }
    }

    pub(super) fn drain(&self, deadline: Instant) -> bool {
        let inboxes = self
            .inboxes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        inboxes.iter().all(|inbox| inbox.drain(deadline))
    }

    pub(super) fn stop(&self) {
        let inboxes = {
            let mut inboxes = self.inboxes.write().unwrap_or_else(PoisonError::into_inner);
            for inbox in inboxes.iter() {
                inbox.close(false, true);
            }
            self.pool
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .stopped = true;
            std::mem::take(&mut *inboxes)
        };
        self.recover();
        self.pool.ready.notify_all();
        let deadline = Instant::now() + Duration::from_millis(250);
        for inbox in inboxes {
            if !inbox.drain(deadline) {
                inbox.close(true, true);
                tracing::warn!("observer did not drain before shutdown; replay required");
            }
        }
        let work = self
            .pool
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (work, _) = self
            .pool
            .retired
            .wait_timeout_while(
                work,
                deadline.saturating_duration_since(Instant::now()),
                |work| work.workers != 0,
            )
            .unwrap_or_else(PoisonError::into_inner);
        if work.workers != 0 {
            tracing::warn!(
                outstanding = work.workers,
                pending = work.ready.len(),
                "observer retirement pending"
            );
        }
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_recovers_the_final_event_after_two_post_idle_spawn_failures() {
        use crate::{Metadata, Options, Store, native, session};
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([1; 16], 1),
        )
        .unwrap();
        let writer = store
            .submit(|_| Ok(thread::current().id()))
            .unwrap()
            .wait()
            .unwrap();
        let (send, received) = std::sync::mpsc::channel();
        let _observation = store.observe_events(move |events| {
            assert_ne!(thread::current().id(), writer);
            assert!(observing(writer));
            assert_eq!(events.len(), 1);
            send.send(events[0].seq).unwrap();
            true
        });
        let append = |id: &'static str| {
            store
                .submit(move |tx| {
                    session::append(
                        tx,
                        &session::NewEvent {
                            id: id.into(),
                            aggregate_id: "session".into(),
                            created: 1,
                            type_: "test.event.1".into(),
                            data: ycoding_schema::JsonValue::Null,
                        },
                        None,
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
        };
        append("warmup");
        assert_eq!(received.recv_timeout(Duration::from_secs(2)), Ok(0));
        let pool = store.event_dispatch().pool.clone();
        let assert_idle = || {
            let (idle, _) = pool
                .retired
                .wait_timeout_while(
                    pool.state.lock().unwrap(),
                    Duration::from_secs(10),
                    |work| work.workers != 0,
                )
                .unwrap();
            assert_eq!((idle.workers, idle.running, idle.ready.len()), (0, 0, 0));
            assert!(!idle.retry_pending);
        };
        assert_idle();
        pool.spawn_failures
            .store(2, std::sync::atomic::Ordering::Relaxed);
        append("final");
        assert_eq!(received.recv_timeout(Duration::from_secs(2)), Ok(1));
        assert_eq!(
            pool.spawn_failures
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(store.drain_observers(Duration::from_secs(2)));
        assert_idle();
        store.shutdown().unwrap();
        assert_eq!(received.try_iter().next(), None);
        let work = pool.state.lock().unwrap();
        assert_eq!((work.workers, work.running, work.ready.len()), (0, 0, 0));
    }

    #[test]
    fn worker_lifecycle_idle_registration_and_orderly_shutdown_own_no_workers() {
        let queue = Arc::new(WriteQueue::default());
        let dispatch = Dispatch::new(&queue);
        let writer = thread::current().id();
        let deliveries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = deliveries.clone();
        let _lease = dispatch
            .register(writer, move |_| {
                assert!(observing(writer));
                seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                true
            })
            .unwrap();
        let idle = dispatch.pool.state.lock().unwrap().workers;
        dispatch.offer(Notice::Gap);
        dispatch.stop();
        assert_eq!(deliveries.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(idle, 0, "observer registration alone started a thread");
        let state = dispatch.pool.state.lock().unwrap();
        assert_eq!((state.workers, state.running, state.ready.len()), (0, 0, 0));
    }
}
