use super::super::{
    project::{ObservationBatch, RECONCILE_INTERVAL},
    transcript,
};
use super::{DirtyState, State};
use crate::exec::{DispatchError, submit_projection};
use futures_util::future::BoxFuture;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, LazyLock, Mutex, PoisonError, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};
use ycoding_schema::LosslessString;
use ycoding_store::Error;

const RETRY: Duration = Duration::from_millis(25);
const MAX_RETRY: Duration = Duration::from_secs(5);
static RETIRING: AtomicUsize = AtomicUsize::new(0);
static TIMER: LazyLock<Timer> = LazyLock::new(Timer::default);

#[derive(Default)]
struct Timer {
    deadlines: Mutex<Deadlines>,
    changed: Condvar,
}

#[derive(Default)]
struct Deadlines {
    pending: Vec<(Instant, Weak<State>)>,
    running: bool,
}

impl Timer {
    fn cancel(&self, owner: &State) {
        let mut deadlines = self
            .deadlines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = deadlines.pending.len();
        deadlines
            .pending
            .retain(|(_, weak)| !std::ptr::eq(weak.as_ptr(), owner));
        if deadlines.pending.len() != count {
            self.changed.notify_one();
        }
    }

    fn arm(&'static self, owner: &Arc<State>, at: Instant) -> Result<(), Error> {
        let mut deadlines = self
            .deadlines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        deadlines
            .pending
            .retain(|(_, weak)| weak.strong_count() > 0);
        if let Some((deadline, _)) = deadlines
            .pending
            .iter_mut()
            .find(|(_, weak)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(owner)))
        {
            if at != *deadline {
                *deadline = at;
                self.changed.notify_one();
            }
            return Ok(());
        }
        if !deadlines.running {
            thread::Builder::new()
                .name("ycoding-read-deadlines".into())
                .spawn(move || self.run())?;
            deadlines.running = true;
        }
        deadlines.pending.push((at, Arc::downgrade(owner)));
        self.changed.notify_one();
        Ok(())
    }

    fn run(&self) {
        let mut deadlines = self
            .deadlines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            let Some((index, (deadline, _))) = deadlines
                .pending
                .iter()
                .enumerate()
                .min_by_key(|(_, (at, _))| *at)
            else {
                let (next, _) = self
                    .changed
                    .wait_timeout_while(deadlines, Duration::from_secs(1), |queue| {
                        queue.pending.is_empty()
                    })
                    .unwrap_or_else(PoisonError::into_inner);
                deadlines = next;
                if deadlines.pending.is_empty() {
                    deadlines.running = false;
                    return;
                }
                continue;
            };
            if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                deadlines = self
                    .changed
                    .wait_timeout(deadlines, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                continue;
            }
            let (_, owner) = deadlines.pending.swap_remove(index);
            drop(deadlines);
            if let Some(state) = owner.upgrade() {
                state.dispatch();
            }
            deadlines = self
                .deadlines
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct Ready(Weak<State>);

impl Wake for Ready {
    fn wake(self: Arc<Self>) {
        if let Some(owner) = self.0.upgrade() {
            owner.dispatch();
        }
    }
}

#[derive(Default)]
pub(super) struct Work {
    processed: u64,
    maintenance: Option<BoxFuture<'static, Result<bool, Error>>>,
    retry: Option<Instant>,
    failures: u32,
    directories: Option<ObservationBatch>,
    request: u64,
    next: Option<LosslessString>,
    reconcile: Option<Instant>,
    warm_pending: bool,
    warm_retry: Option<Instant>,
    warm_failures: u32,
}

fn backoff(failures: &mut u32) -> Instant {
    let delay = (RETRY * (1 << (*failures).min(8))).min(MAX_RETRY);
    *failures = failures.saturating_add(1);
    Instant::now() + delay
}

impl State {
    pub(super) fn request_directories(self: &Arc<Self>) -> u64 {
        let target = self.directory_request.fetch_add(1, Ordering::AcqRel) + 1;
        self.dispatch();
        target
    }

    pub(super) fn schedule_transcript_maintenance(self: &Arc<Self>) {
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .transcript_maintenance = true;
        self.dispatch();
    }

    pub(super) fn stop(&self) {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return;
        }
        dirty.stopped = true;
        let backlog = dirty.backlog.take();
        TIMER.cancel(self);
        if dirty.active {
            let outstanding = RETIRING.fetch_add(1, Ordering::AcqRel) + 1;
            tracing::debug!(outstanding, "read projection retirement pending");
        }
        let idle = !dirty.active;
        drop(dirty);
        drop(backlog);
        if idle {
            self.retired.close();
        }
        self.ready_wait.close();
    }

    pub(super) fn dispatch(self: &Arc<Self>) {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped
            || dirty
                .submit_after
                .is_some_and(|deadline| deadline > Instant::now())
        {
            return;
        }
        if dirty.active {
            dirty.notified = true;
            return;
        }
        dirty.submit_after = None;
        dirty.active = true;
        drop(dirty);
        let owner = self.clone();
        let error = match submit_projection(move || owner.run()) {
            Ok(()) => return,
            Err(DispatchError::Full) => Error::QueueFull,
            Err(DispatchError::Closed) => Error::Closed,
        };
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if self.finish(&mut dirty) {
            return;
        }
        let failure = if matches!(error, Error::QueueFull) {
            let deadline = backoff(&mut dirty.rejected);
            dirty.submit_after = Some(deadline);
            TIMER.arm(self, deadline).err()
        } else {
            Some(error)
        };
        drop(dirty);
        if let Some(error) = failure {
            self.abort(error);
        }
    }

    fn abort(&self, error: Error) {
        self.fail(self.committed_gen.load(Ordering::Acquire), error);
        self.stop();
    }

    fn finish(&self, dirty: &mut DirtyState) -> bool {
        dirty.active = false;
        if dirty.stopped {
            let outstanding = RETIRING.fetch_sub(1, Ordering::AcqRel) - 1;
            tracing::debug!(outstanding, "read projection retired");
            self.retired.close();
        }
        dirty.stopped
    }

    fn run(self: Arc<Self>) {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            self.finish(&mut dirty);
            return;
        }
        let mut work = dirty.backlog.take().unwrap_or_default();
        dirty.notified = false;
        dirty.rejected = 0;
        let generation = self.committed_gen.load(Ordering::Relaxed);
        let changes = (generation != work.processed).then(|| std::mem::take(&mut dirty.changes));
        if work.maintenance.is_none()
            && work.retry.is_none_or(|deadline| deadline <= Instant::now())
            && std::mem::take(&mut dirty.transcript_maintenance)
        {
            work.retry = None;
            work.maintenance = self
                .client
                .upgrade()
                .map(|client| Box::pin(transcript::maintain(client)) as BoxFuture<'static, _>);
        }
        drop(dirty);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let waker = Waker::from(Arc::new(Ready(Arc::downgrade(&self))));
            let mut context = Context::from_waker(&waker);
            work.poll_maintenance(&self, &mut context);
            work.poll_directories(&self, &mut context);
            if let Some(changes) = changes {
                work.processed = generation;
                work.update_warm(self.stage_generation(changes, generation));
            } else if work.warm_pending && work.warm_retry.is_none_or(|at| at <= Instant::now()) {
                work.update_warm(self.warm_continuation());
            }
        }));
        if result.is_err() {
            self.abort(Error::Rejected("read projection panicked"));
        }
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if self.finish(&mut dirty) {
            return;
        }
        let deadline = work
            .retry
            .into_iter()
            .chain(work.reconcile)
            .chain(work.warm_retry)
            .min();
        let again = dirty.notified
            || (work.warm_pending && work.warm_retry.is_none())
            || deadline.is_some_and(|at| at <= Instant::now());
        dirty.backlog = Some(work);
        let error = if !again && let Some(at) = deadline {
            TIMER.arm(&self, at).err()
        } else {
            None
        };
        drop(dirty);
        if let Some(error) = error {
            self.abort(error);
        }
        if again {
            self.dispatch();
        }
    }
}

impl Work {
    fn update_warm(&mut self, status: super::WarmPass) {
        if !status.has_more {
            self.warm_pending = false;
            self.warm_retry = None;
            self.warm_failures = 0;
        } else if status.made_progress {
            self.warm_pending = true;
            self.warm_retry = None;
            self.warm_failures = 0;
        } else {
            self.warm_pending = true;
            self.warm_retry = Some(backoff(&mut self.warm_failures));
        }
    }

    fn poll_maintenance(&mut self, state: &Arc<State>, context: &mut Context<'_>) {
        let Some(task) = &mut self.maintenance else {
            return;
        };
        let Poll::Ready(result) = task.as_mut().poll(context) else {
            return;
        };
        self.maintenance = None;
        if result.is_ok() {
            self.failures = 0;
        }
        match result {
            Ok(true) => state.schedule_transcript_maintenance(),
            Ok(false) | Err(Error::UnregisteredTable(_) | Error::Closed | Error::WriterFenced) => {}
            Err(
                Error::QueueFull
                | Error::SnapshotLimit
                | Error::StorageBudgetExceeded
                | Error::DiskFull,
            ) => {
                self.retry = Some(backoff(&mut self.failures));
                state
                    .dirty
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .transcript_maintenance = true;
            }
            Err(_) => tracing::warn!("active transcript maintenance did not finish"),
        }
    }

    fn poll_directories(&mut self, state: &Arc<State>, context: &mut Context<'_>) {
        if self.directories.is_none() {
            let requested = state.directory_request.load(Ordering::Acquire);
            if self.next.is_none()
                && requested == self.request
                && self.reconcile.is_none_or(|at| at > Instant::now())
            {
                return;
            }
            if self.next.is_none() {
                self.request = requested;
            }
            self.reconcile = None;
            let Ok(index) = state.index.snapshot() else {
                self.reconcile = Some(Instant::now() + RECONCILE_INTERVAL);
                return;
            };
            let batch = index.projects.observations(self.next.as_ref());
            if self.next.is_none() && batch.is_empty() {
                state.directory_ready.store(self.request, Ordering::Release);
                state.ready_wait.wake_all();
                return;
            }
            self.directories = Some(batch);
        }
        let task = self
            .directories
            .as_mut()
            .expect("scheduled directory observations");
        let result = task.advance(&state.probes, context);
        if let Ok(Some(deadline)) = result {
            self.reconcile = Some(deadline);
            return;
        }
        self.next = task.next.take();
        self.directories = None;
        if result.is_err() {
            self.next = None;
            self.reconcile = Some(Instant::now() + RECONCILE_INTERVAL);
            tracing::warn!("directory observation delayed");
        } else if self.next.is_some() {
            self.reconcile = Some(Instant::now());
        } else {
            state.directory_ready.store(self.request, Ordering::Release);
            state.ready_wait.wake_all();
            self.reconcile = Some(Instant::now() + RECONCILE_INTERVAL);
        }
        if state.directory_request.load(Ordering::Acquire) != self.request {
            state.dispatch();
        }
    }
}

impl super::ReadPipeline {
    pub(in crate::session) fn maintain_transcripts(&self) {
        self.state.schedule_transcript_maintenance();
    }

    #[cfg(test)]
    pub(in crate::session) fn directory_probes(&self) -> &super::super::project::DirectoryProbes {
        &self.state.probes
    }

    pub fn retiring_jobs() -> usize {
        RETIRING.load(Ordering::Acquire)
    }
}

#[test]
fn empty_directory_continuation_reschedules_the_surviving_prefix() {
    use ycoding_store::{Metadata, Options, Store, native};
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([34; 16], 1),
    )
    .unwrap();
    let pipeline = super::ReadPipeline::for_client(&store.client());
    let mut work = Work {
        request: pipeline.state.directory_request.load(Ordering::Acquire),
        next: Some("last-observed".into()),
        ..Work::default()
    };
    work.poll_directories(&pipeline.state, &mut Context::from_waker(Waker::noop()));
    assert!(work.next.is_none());
    assert!(work.reconcile.is_some());
    store.shutdown().unwrap();
}
