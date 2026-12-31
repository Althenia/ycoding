pub mod analysis;
pub mod candidate;
pub mod document;
pub mod error;
pub mod event;
pub mod evidence;
pub mod hybrid;
pub mod index;
pub mod markdown;
pub mod provision;
pub mod router;
pub mod semantic;
pub mod vectors;

use std::{
    sync::{
        Arc, Mutex, MutexGuard, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) const SEARCH_LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub(crate) struct SearchControl<'a> {
    pub(crate) deadline: Instant,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> SearchControl<'a> {
    pub(crate) fn new(deadline: Instant, cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            deadline,
            cancelled,
        }
    }

    pub(crate) fn active(self) -> bool {
        Instant::now() < self.deadline && !(self.cancelled)()
    }

    pub(crate) fn cancelled(self) -> bool {
        (self.cancelled)()
    }

    fn lock<T>(self, mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
        while self.active() {
            match mutex.try_lock() {
                Ok(guard) => return Some(guard),
                Err(TryLockError::Poisoned(_)) => return None,
                Err(TryLockError::WouldBlock) => {
                    if crate::exec::CorePool::current_core_id().is_some() {
                        return None;
                    }
                    std::thread::park_timeout(
                        self.deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(1)),
                    );
                }
            }
        }
        None
    }
}

impl Default for SearchControl<'static> {
    fn default() -> Self {
        Self::new(Instant::now() + SEARCH_LIMIT, &|| false)
    }
}

pub(crate) async fn search_blocking<T: Send + 'static>(
    deadline: Instant,
    work: impl FnOnce(SearchControl<'_>) -> T + Send + 'static,
) -> Option<T> {
    if Instant::now() >= deadline {
        return None;
    }
    struct Pending(Arc<AtomicBool>);
    impl Drop for Pending {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let pending = Pending(Arc::default());
    let cancelled = pending.0.clone();
    let job = crate::exec::try_spawn_blocking(move || {
        let stopped = || cancelled.load(Ordering::Acquire);
        let control = SearchControl::new(deadline, &stopped);
        if !control.active() {
            return None;
        }
        let result = work(control);
        control.active().then_some(result)
    })
    .ok()?;
    let result = crate::exec::timeout_at(deadline, job).await.ok()?.ok()??;
    (Instant::now() < deadline).then_some(result)
}
