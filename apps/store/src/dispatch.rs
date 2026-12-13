use crate::{Error, session::Event};
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, PoisonError, RwLock},
    thread::{self, JoinHandle},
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

#[derive(Default)]
struct Pending {
    batches: VecDeque<Notice>,
    bytes: usize,
    events: usize,
    closed: bool,
    busy: bool,
}

#[derive(Default)]
struct Inbox {
    pending: Mutex<Pending>,
    ready: Condvar,
    drained: Condvar,
}

impl Inbox {
    fn offer(&self, notice: &Notice) {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return;
        }
        match notice {
            Notice::Commit(tables) if state.batches.len() >= MAX_BATCHES => {
                let Some(Notice::Commit(last)) = state.batches.back_mut() else {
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
            Notice::Commit(_) => state.batches.push_back(notice.clone()),
            Notice::Events(events, bytes)
                if state.batches.len() < MAX_BATCHES
                    && state.bytes + bytes <= MAX_BYTES
                    && state.events + events.len() <= MAX_EVENTS =>
            {
                state.bytes += bytes;
                state.events += events.len();
                state.batches.push_back(notice.clone());
            }
            _ => {
                if !matches!(state.batches.back(), Some(Notice::Gap)) {
                    state.batches.push_back(Notice::Gap);
                }
            }
        }
        self.ready.notify_one();
    }

    fn run(&self, deliver: impl Fn(&Notice) -> bool) {
        let mut state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let Some(batch) = state.batches.pop_front() else {
                self.drained.notify_all();
                if state.closed {
                    return;
                }
                state = self
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            if let Notice::Events(events, bytes) = &batch {
                state.bytes -= bytes;
                state.events -= events.len();
            }
            state.busy = true;
            drop(state);
            let active = catch_unwind(AssertUnwindSafe(|| deliver(&batch))).unwrap_or(false);
            drop(batch);
            state = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            state.busy = false;
            if !active {
                state.closed = true;
                let discarded = std::mem::take(&mut state.batches);
                self.drained.notify_all();
                drop(state);
                drop(discarded);
                return;
            }
        }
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
            let mut state = inbox.pending.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            let discarded = std::mem::take(&mut state.batches);
            drop(state);
            inbox.ready.notify_one();
            inbox.drained.notify_all();
            drop(discarded);
        }
    }
}

struct Worker {
    inbox: Arc<Inbox>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct Dispatch {
    stopped: Mutex<bool>,
    workers: RwLock<Vec<Worker>>,
}

impl Dispatch {
    pub(super) fn register(
        &self,
        writer: thread::ThreadId,
        deliver: impl Fn(&Notice) -> bool + Send + 'static,
    ) -> Result<Observation, Error> {
        let stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
        if *stopped {
            return Err(Error::Closed);
        }
        {
            let mut workers = self.workers.write().unwrap_or_else(PoisonError::into_inner);
            workers.retain(|worker| !worker.thread.is_finished());
            if workers.len() >= MAX_OBSERVERS {
                return Err(Error::QueueFull);
            }
        }
        let inbox = Arc::new(Inbox::default());
        let worker = inbox.clone();
        let thread = thread::Builder::new()
            .name("ycoding-observer".into())
            .spawn(move || {
                SOURCE.set(Some(writer));
                worker.run(deliver)
            })?;
        self.workers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Worker {
                inbox: inbox.clone(),
                thread,
            });
        Ok(Observation(Some(inbox)))
    }

    pub(super) fn offer(&self, notice: Notice) {
        for worker in self
            .workers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            worker.inbox.offer(&notice);
        }
    }

    pub(super) fn drain(&self, deadline: Instant) -> bool {
        let inboxes: Vec<_> = self
            .workers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|w| w.inbox.clone())
            .collect();
        inboxes.into_iter().all(|inbox| {
            let state = inbox.pending.lock().unwrap_or_else(PoisonError::into_inner);
            let (state, _) = inbox
                .drained
                .wait_timeout_while(
                    state,
                    deadline
                        .checked_duration_since(Instant::now())
                        .unwrap_or(Duration::ZERO),
                    |s| s.busy || !s.batches.is_empty(),
                )
                .unwrap_or_else(PoisonError::into_inner);
            !state.busy && state.batches.is_empty()
        })
    }

    pub(super) fn stop(&self) {
        *self.stopped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        let workers =
            std::mem::take(&mut *self.workers.write().unwrap_or_else(PoisonError::into_inner));
        for worker in &workers {
            worker
                .inbox
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .closed = true;
            worker.inbox.ready.notify_one();
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        for worker in workers {
            if worker.thread.thread().id() == thread::current().id() {
                continue;
            }
            let state = worker
                .inbox
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let (mut state, _) = worker
                .inbox
                .drained
                .wait_timeout_while(
                    state,
                    deadline.saturating_duration_since(Instant::now()),
                    |s| s.busy || !s.batches.is_empty(),
                )
                .unwrap_or_else(PoisonError::into_inner);
            if state.busy || !state.batches.is_empty() {
                let discarded = std::mem::take(&mut state.batches);
                drop(state);
                drop(discarded);
                tracing::warn!("observer did not drain before shutdown; replay required");
            } else if worker.thread.is_finished() {
                drop(state);
                let _ = worker.thread.join();
            }
        }
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.stop();
    }
}
