use super::{Queue, lock};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub(super) fn notify(id: u64, queue: &Queue, mut position: u64) {
    let mut retried = false;
    loop {
        if catch_unwind(AssertUnwindSafe(|| (queue.wake)())).is_ok() {
            return;
        }
        tracing::error!(
            subscriber = id,
            "Event feed subscriber wake callback panicked"
        );
        let retry = {
            let mut backlog = lock(&queue.state);
            if backlog.wake_position != Some(position) {
                return;
            }
            let next = if retried || backlog.overflowed {
                None
            } else {
                backlog
                    .items
                    .back()
                    .map(|item| item.position)
                    .filter(|latest| *latest > position)
            };
            backlog.wake_position = next;
            next
        };
        let Some(next) = retry else {
            return;
        };
        position = next;
        retried = true;
    }
}

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Condvar, Mutex, Weak},
    thread,
    time::Duration,
};

const BASE_WORKERS: usize = 1;
const MAX_WORKERS: usize = 16;

#[derive(Default)]
struct Pending {
    ready: VecDeque<u64>,
    notices: HashMap<u64, (Weak<Queue>, u64)>,
    workers: usize,
    subscriptions: usize,
    running: usize,
    stopped: bool,
}

#[derive(Default)]
struct Work {
    state: Mutex<Pending>,
    ready: Condvar,
    idle: Condvar,
}

impl Work {
    fn run(self: Arc<Self>) {
        let mut state = lock(&self.state);
        loop {
            if state.stopped {
                return;
            }
            let Some(id) = state.ready.pop_front() else {
                if state.workers > BASE_WORKERS || state.subscriptions == 0 {
                    let (next, idle) = self
                        .ready
                        .wait_timeout(state, Duration::from_secs(10))
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state = next;
                    if idle.timed_out()
                        && state.ready.is_empty()
                        && (state.workers > BASE_WORKERS || state.subscriptions == 0)
                    {
                        state.workers -= 1;
                        return;
                    }
                } else {
                    state = self
                        .ready
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                continue;
            };
            let Some((queue, position)) = state.notices.remove(&id) else {
                continue;
            };
            state.running += 1;
            let grow = !state.ready.is_empty()
                && state.running == state.workers
                && state.workers < MAX_WORKERS;
            if grow {
                state.workers += 1;
            }
            drop(state);
            if grow {
                self.grow();
            }
            if let Some(queue) = queue.upgrade() {
                notify(id, &queue, position);
            }
            state = lock(&self.state);
            state.running -= 1;
            if state.running == 0 && state.ready.is_empty() {
                self.idle.notify_all();
            }
        }
    }

    fn start(self: &Arc<Self>) -> std::io::Result<()> {
        let work = self.clone();
        thread::Builder::new()
            .name("ycoding-feed-wake".into())
            .spawn(move || work.run())?;
        Ok(())
    }

    fn grow(self: &Arc<Self>) {
        if let Err(error) = self.start() {
            lock(&self.state).workers -= 1;
            tracing::error!(%error, "feed wake worker unavailable");
        }
    }
}

pub(super) struct Pool {
    work: Arc<Work>,
}

impl Pool {
    #[cfg(test)]
    pub(super) fn workers(&self) -> usize {
        lock(&self.work.state).workers
    }

    pub(super) fn new() -> Self {
        Self {
            work: Arc::default(),
        }
    }

    pub(super) fn available(&self) -> bool {
        let mut state = lock(&self.work.state);
        if state.workers == 0 {
            if let Err(error) = self.work.start() {
                tracing::error!(%error, "feed wake worker unavailable");
                return false;
            }
            state.workers = 1;
        }
        state.subscriptions += 1;
        true
    }

    pub(super) fn schedule(&self, id: u64, queue: &Arc<Queue>, position: u64) {
        let mut state = lock(&self.work.state);
        if state
            .notices
            .insert(id, (Arc::downgrade(queue), position))
            .is_none()
        {
            state.ready.push_back(id);
            if state.running == state.workers && state.workers < MAX_WORKERS {
                state.workers += 1;
                drop(state);
                self.work.grow();
            } else {
                self.work.ready.notify_one();
            }
        }
    }

    pub(super) fn cancel(&self, id: u64) {
        let mut state = lock(&self.work.state);
        state.subscriptions -= 1;
        if state.subscriptions == 0 {
            self.work.ready.notify_all();
        }
        if state.notices.remove(&id).is_some() {
            state.ready.retain(|&queued| queued != id);
            if state.running == 0 && state.ready.is_empty() {
                self.work.idle.notify_all();
            }
        }
    }

    pub(super) fn drain(&self, timeout: Duration) -> bool {
        let state = lock(&self.work.state);
        let (state, _) = self
            .work
            .idle
            .wait_timeout_while(state, timeout, |state| {
                state.running > 0 || !state.ready.is_empty()
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.running == 0 && state.ready.is_empty()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let mut state = lock(&self.work.state);
        state.stopped = true;
        state.notices.clear();
        state.ready.clear();
        drop(state);
        self.work.ready.notify_all();
    }
}

#[test]
fn stream_performance_unsubscribed_feed_has_no_wake_threads() {
    let pool = Pool::new();
    assert_eq!(lock(&pool.work.state).workers, 0);
    assert!(pool.available());
    assert!(pool.available());
    assert_eq!(lock(&pool.work.state).workers, 1);
}
