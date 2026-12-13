use crate::{
    Error,
    analytics::operations::{self, Metric, Outcome},
    session::Event,
};
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, PoisonError, RwLock},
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

#[derive(Default)]
struct Inbox {
    pool: std::sync::Weak<Pool>,
    pending: Mutex<Pending>,
    drained: Condvar,
}

impl Inbox {
    fn offer(self: &Arc<Self>, notice: &Notice, pool: &Pool) {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return;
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
                return;
            }
            Notice::Commit(_) => state.batches.push_back((now, notice.clone())),
            Notice::Events(events, bytes)
                if state.batches.len() < MAX_BATCHES
                    && state.bytes + bytes <= MAX_BYTES
                    && state.events + events.len() <= MAX_EVENTS =>
            {
                state.bytes += bytes;
                state.events += events.len();
                state.batches.push_back((now, notice.clone()));
            }
            _ => {
                if !matches!(state.batches.back(), Some((_, Notice::Gap))) {
                    state.batches.push_back((now, Notice::Gap));
                }
            }
        }
        if !state.busy {
            state.busy = true;
            drop(state);
            pool.schedule(self.clone());
        }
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

    fn close(self: &Arc<Self>, discard: bool) {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        state.closed = true;
        let discarded = discard.then(|| std::mem::take(&mut state.batches));
        if !state.busy
            && state.callback.is_some()
            && let Some(pool) = self.pool.upgrade()
        {
            state.busy = true;
            pool.schedule(self.clone());
        }
        drop(state);
        drop(discarded);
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

pub struct Observation(Option<Arc<Inbox>>);

impl Observation {
    pub(super) fn detach(mut self) {
        self.0.take();
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        if let Some(inbox) = self.0.take() {
            inbox.close(true);
        }
    }
}

#[derive(Default)]
struct Work {
    ready: VecDeque<Arc<Inbox>>,
    running: usize,
    workers: usize,
    stopped: bool,
}

#[derive(Default)]
struct Pool {
    state: Mutex<Work>,
    ready: Condvar,
}

impl Pool {
    fn schedule(&self, inbox: Arc<Inbox>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ready
            .push_back(inbox);
        self.ready.notify_one();
    }

    fn start(self: &Arc<Self>, writer: thread::ThreadId) -> std::io::Result<()> {
        let pool = self.clone();
        thread::Builder::new()
            .name("ycoding-observer".into())
            .spawn(move || {
                SOURCE.set(Some(writer));
                pool.run(writer);
            })?;
        Ok(())
    }

    fn run(self: Arc<Self>, writer: thread::ThreadId) {
        let mut work = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(inbox) = work.ready.pop_front() {
                work.running += 1;
                let grow = work.running == work.workers && work.workers < MAX_OBSERVERS;
                work.workers += usize::from(grow);
                drop(work);
                if grow && let Err(error) = self.start(writer) {
                    self.state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .workers -= 1;
                    tracing::error!(%error, "observer worker unavailable");
                }
                inbox.run(&self);
                drop(inbox);
                work = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            } else if work.stopped {
                return;
            } else if work.workers > 1 {
                let (next, timeout) = self
                    .ready
                    .wait_timeout(work, Duration::from_secs(5))
                    .unwrap_or_else(PoisonError::into_inner);
                work = next;
                if timeout.timed_out() && work.ready.is_empty() && work.workers > work.running + 1 {
                    work.workers -= 1;
                    return;
                }
            } else {
                work = self
                    .ready
                    .wait(work)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Dispatch {
    inboxes: RwLock<Vec<Arc<Inbox>>>,
    pool: Arc<Pool>,
}

impl Dispatch {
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
        let mut work = self
            .pool
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if work.stopped {
            return Err(Error::Closed);
        }
        if work.workers == 0 {
            self.pool.start(writer)?;
            work.workers = 1;
        }
        drop(work);
        let inbox = Arc::new(Inbox {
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
        for inbox in self
            .inboxes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            inbox.offer(&notice, &self.pool);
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
                inbox.close(false);
            }
            self.pool
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .stopped = true;
            std::mem::take(&mut *inboxes)
        };
        self.pool.ready.notify_all();
        let deadline = Instant::now() + Duration::from_millis(250);
        for inbox in inboxes {
            if !inbox.drain(deadline) {
                inbox.close(true);
                tracing::warn!("observer did not drain before shutdown; replay required");
            }
        }
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.stop();
    }
}
