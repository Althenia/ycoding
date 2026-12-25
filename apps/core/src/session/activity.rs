use super::index::{Live, SessionIndex};
use std::{
    collections::BTreeSet,
    ops::{Deref, DerefMut},
    sync::{
        Arc, LockResult, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_schema::LosslessString;

/// One producer's current process-local Session set in the prepared
/// [`SessionIndex`] activity. Dropping it withdraws the set.
pub struct Source {
    index: Arc<SessionIndex>,
    kind: Live,
    id: u64,
}

impl Source {
    pub fn new(index: Arc<SessionIndex>, kind: Live) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            index,
            kind,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub fn publish(&self, sessions: BTreeSet<LosslessString>) {
        self.index.set_live(self.kind, self.id, sessions);
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.index.set_live(self.kind, self.id, BTreeSet::new());
    }
}

type Publish<T> = Box<dyn Fn(&T) + Send + Sync>;

/// A mutex whose writes republish the state it guards once bound. The
/// publication runs while the lock is still held, so concurrent writers
/// publish in the order they mutated.
pub struct Tracked<T> {
    value: Mutex<T>,
    publish: OnceLock<Publish<T>>,
}

impl<T: Default> Default for Tracked<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> Tracked<T> {
    pub fn new(value: T) -> Self {
        Self {
            value: Mutex::new(value),
            publish: OnceLock::new(),
        }
    }

    pub fn bind(&self, publish: impl Fn(&T) + Send + Sync + 'static) {
        let guard = self.value.lock().unwrap_or_else(PoisonError::into_inner);
        if self.publish.set(Box::new(publish)).is_ok()
            && let Some(publish) = self.publish.get()
        {
            publish(&guard);
        }
    }

    pub fn lock(&self) -> LockResult<TrackedGuard<'_, T>> {
        let wrap = |guard| TrackedGuard {
            guard,
            owner: self,
            dirty: false,
        };
        self.value
            .lock()
            .map(wrap)
            .map_err(|poisoned| PoisonError::new(wrap(poisoned.into_inner())))
    }

    /// Reads the state unless it is in use.
    pub fn try_read<R>(&self, read: impl FnOnce(&T) -> R) -> Option<R> {
        self.value.try_lock().ok().map(|guard| read(&guard))
    }
}

pub struct TrackedGuard<'a, T> {
    guard: MutexGuard<'a, T>,
    owner: &'a Tracked<T>,
    dirty: bool,
}

impl<T> Deref for TrackedGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for TrackedGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.dirty = true;
        &mut self.guard
    }
}

impl<T> Drop for TrackedGuard<'_, T> {
    fn drop(&mut self) {
        if self.dirty
            && let Some(publish) = self.owner.publish.get()
        {
            publish(&self.guard);
        }
    }
}
