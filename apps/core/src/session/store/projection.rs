use arc_swap::ArcSwapOption;
use std::{
    borrow::Cow,
    collections::BTreeSet,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_store::{Client, Error, ProjectionObservation, Snapshot, WeakClient};

pub(crate) trait Index: Clone + Default + Send + Sync + 'static {
    const PREPARE_DIAGNOSTICS: bool = false;
    const SOURCE: &'static str;
    const KEY: &'static str;

    fn observes(tables: &[&str]) -> bool {
        tables.contains(&Self::SOURCE)
    }

    fn reload_without_keys() -> bool {
        false
    }

    fn change_key<'a>(name: &str, key: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        (name == Self::KEY).then_some(Cow::Borrowed(key))
    }

    fn load(snapshot: &Snapshot) -> Result<Self, Error>;
    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error>;
}

pub(in crate::session) fn diagnostic_owners(
    snapshot: &Snapshot,
    name: &str,
) -> Result<BTreeSet<ycoding_schema::LosslessString>, Error> {
    use std::ops::Bound;
    use ycoding_store::{IndexOrder, IndexQuery, session::DiagnosticMessageTable};
    const LIMIT: usize = 1024;
    let keys = snapshot.index_cursors::<DiagnosticMessageTable>(
        name,
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: None,
            order: IndexOrder::Ascending,
            after: None,
            limit: LIMIT + 1,
        },
    )?;
    let mut owners = BTreeSet::new();
    for (i, key) in keys.iter().enumerate() {
        let owner = crate::session::read_pipeline::first_string(&key.logical_key)
            .ok_or(Error::Incompatible("invalid diagnostic owner"))?;
        if i == LIMIT {
            owners.remove(&owner);
        } else {
            owners.insert(owner);
        }
    }
    Ok(owners)
}

#[derive(Default)]
struct Changes {
    keys: BTreeSet<Vec<u8>>,
    bytes: usize,
    reload: bool,
}

impl Changes {
    fn insert(&mut self, key: &[u8]) {
        if self.reload || self.keys.contains(key) {
            return;
        }
        self.bytes += key.len();
        if self.keys.len() == 4096 || self.bytes > 4 * 1024 * 1024 {
            self.keys.clear();
            self.reload = true;
        } else {
            self.keys.insert(key.to_owned());
        }
    }
}

#[derive(Default)]
struct Pending {
    generation: u64,
    running: bool,
    changes: Changes,
}

pub(crate) struct Projection<I> {
    client: WeakClient,
    slot: Arc<Slot<I>>,
    generation: AtomicU64,
    applied: AtomicU64,
    pending: Mutex<Pending>,
    apply_lock: Mutex<()>,
    index: ArcSwapOption<I>,
}

struct Slot<I> {
    client: WeakClient,
    owner: Mutex<Weak<Projection<I>>>,
    observed: AtomicU64,
    _observation: OnceLock<ProjectionObservation>,
}

pub(crate) struct Registry<I>(Mutex<Vec<Weak<Slot<I>>>>);

impl<I: Index> Registry<I> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    pub(crate) fn attach(&self, client: &Client) -> Arc<Projection<I>> {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|entry| entry.strong_count() > 0);
        let slot = entries
            .iter()
            .filter_map(Weak::upgrade)
            .find(|slot| slot.client.refers_to(client))
            .unwrap_or_else(|| {
                let slot = Arc::new(Slot {
                    client: client.downgrade(),
                    owner: Mutex::new(Weak::new()),
                    observed: AtomicU64::new(client.projection_position()),
                    _observation: OnceLock::new(),
                });
                entries.push(Arc::downgrade(&slot));
                let observer = Arc::downgrade(&slot);
                let observation = client.observe_projections(move |tables, keys, _, position| {
                    let Some(observer) = observer.upgrade() else {
                        return false;
                    };
                    if I::observes(tables) {
                        let owner = observer
                            .owner
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .upgrade();
                        if let Some(owner) = owner {
                            owner.changed(keys, position);
                            return true;
                        }
                    }
                    observer.observed.fetch_max(position, Ordering::Release);
                    true
                });
                let _ = slot._observation.set(observation);
                slot
            });
        drop(entries);
        let mut current = slot.owner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = current.upgrade() {
            return index;
        }
        slot.observed
            .fetch_max(client.projection_position(), Ordering::Release);
        let projection = Arc::new(Projection {
            client: client.downgrade(),
            slot: slot.clone(),
            generation: AtomicU64::new(1),
            applied: AtomicU64::new(0),
            pending: Mutex::new(Pending {
                generation: 1,
                running: true,
                changes: Changes {
                    reload: true,
                    ..Changes::default()
                },
            }),
            apply_lock: Mutex::new(()),
            index: ArcSwapOption::empty(),
        });
        *current = Arc::downgrade(&projection);
        drop(current);
        if I::PREPARE_DIAGNOSTICS {
            let _ = projection.catch_up();
        } else {
            projection.schedule();
        }
        projection
    }
}

impl<I: Index> Projection<I> {
    pub(crate) fn observed_position(&self) -> u64 {
        self.slot.observed.load(Ordering::Acquire)
    }

    fn changed(self: &Arc<Self>, keys: &[(&str, Vec<u8>)], position: u64) {
        let mut changed = keys
            .iter()
            .filter_map(|(name, key)| I::change_key(name, key))
            .peekable();
        let reload = changed.peek().is_none();
        if reload && !I::reload_without_keys() {
            self.slot.observed.fetch_max(position, Ordering::Release);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.generation += 1;
        self.generation.store(pending.generation, Ordering::Release);
        self.slot.observed.fetch_max(position, Ordering::Release);
        if reload {
            pending.changes.keys.clear();
            pending.changes.reload = true;
        } else {
            for key in changed {
                pending.changes.insert(&key);
            }
        }
        if !pending.running {
            pending.running = true;
            let prepare = I::PREPARE_DIAGNOSTICS
                && !pending.changes.reload
                && pending.changes.keys.len() <= 8;
            drop(pending);
            if prepare
                && let Ok(_guard) = self.apply_lock.try_lock()
                && self.prepare_next(Some(64)).is_ok_and(|done| done)
            {
                return;
            }
            self.schedule();
        }
    }

    fn failed(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.changes.reload = true;
        pending.running = false;
    }

    fn schedule(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        if crate::exec::submit_projection(move || {
            if let Some(index) = weak.upgrade() {
                let _ = index.catch_up();
            }
        })
        .is_err()
        {
            self.failed();
        }
    }

    fn catch_up(&self) -> Result<(), Error> {
        let _guard = self
            .apply_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            match self.prepare_next(None) {
                Ok(true) => return Ok(()),
                Ok(false) => continue,
                Err(error) => {
                    self.failed();
                    return Err(error);
                }
            }
        }
    }

    fn prepare_next(&self, limit: Option<usize>) -> Result<bool, Error> {
        let (generation, changes) = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if self.applied.load(Ordering::Acquire) >= pending.generation
                && self.index.load().is_some()
            {
                pending.running = false;
                return Ok(true);
            }
            (pending.generation, std::mem::take(&mut pending.changes))
        };
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.apply(changes, limit)))
                .unwrap_or_else(|_| Err(crate::session::index::recovering()));
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = result {
            pending.changes.reload = true;
            return Err(error);
        }
        self.applied.store(generation, Ordering::Release);
        pending.running = pending.generation != generation;
        Ok(!pending.running)
    }

    fn apply(&self, mut changes: Changes, limit: Option<usize>) -> Result<(), Error> {
        let client = self.client.upgrade().ok_or(Error::Closed)?;
        let snapshot = match limit {
            Some(limit) => client.read_statement(limit).client().snapshot()?,
            None => client.snapshot()?,
        };
        if !changes.reload {
            if let Some(position) = snapshot.projection_position()
                && self.slot.observed.load(Ordering::Acquire) < position
            {
                changes.reload = true;
            } else {
                let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                changes.reload = pending.changes.reload;
                for key in &pending.changes.keys {
                    changes.insert(key);
                }
            }
        }
        let next = if !changes.reload
            && let Some(existing) = self.index.load_full()
        {
            let mut data = (*existing).clone();
            for key in changes.keys {
                data.update(&snapshot, &key)?;
            }
            data
        } else {
            I::load(&snapshot)?
        };
        self.index.store(Some(Arc::new(next)));
        Ok(())
    }

    pub(crate) fn read<T>(
        self: &Arc<Self>,
        query: impl FnOnce(&I) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.client.ensure_open()?;
        let target = self.generation.load(Ordering::Acquire);
        if self.applied.load(Ordering::Acquire) >= target
            && let Some(index) = self.index.load_full()
        {
            self.client.ensure_open()?;
            return query(&index);
        }
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if !pending.running {
            pending.running = true;
            drop(pending);
            self.schedule();
        }
        Err(crate::session::index::recovering())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use ycoding_store::{Metadata, Options, Store, native};

    #[derive(Clone, Default)]
    struct TestIndex;

    impl Index for TestIndex {
        const SOURCE: &'static str = "session";
        const KEY: &'static str = "session";
        fn load(_: &Snapshot) -> Result<Self, Error> {
            Ok(Self)
        }
        fn update(&mut self, _: &Snapshot, _: &[u8]) -> Result<(), Error> {
            Ok(())
        }
    }

    #[test]
    fn stalled_generation_does_not_block_readers_or_serve_stale_data() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        let index = Registry::<TestIndex>::new().attach(&store.client());
        index.catch_up().unwrap();
        let writer = index.apply_lock.lock().unwrap();
        let unrelated = Registry::<TestIndex>::new().attach(&store.client());
        unrelated.catch_up().unwrap();
        index.changed(&[("session", vec![1])], 1);
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = index.clone();
        let task = std::thread::spawn(move || {
            for _ in 0..100 {
                unrelated.read(|_| Ok(())).unwrap();
                let result = reader.read(|_| Ok(()));
                if !matches!(result,Err(ref error) if crate::session::index::is_recovering(error)) {
                    return;
                }
            }
            tx.send(()).unwrap();
        });
        let result = rx.recv_timeout(Duration::from_millis(500));
        drop(writer);
        task.join().unwrap();
        assert!(
            result.is_ok(),
            "mandatory read waited for rebuild or served stale data"
        );
        index.catch_up().unwrap();
        index.read(|_| Ok(())).unwrap();
    }
}
