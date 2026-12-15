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
    const WARM_ON_ATTACH: bool = false;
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

#[derive(Clone, Default)]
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
    applying: Option<Arc<Changes>>,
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
    settled: async_broadcast::Sender<()>,
    _settled: async_broadcast::InactiveReceiver<()>,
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
        let (mut settled, receiver) = async_broadcast::broadcast(1);
        settled.set_overflow(true);
        let projection = Arc::new(Projection {
            settled,
            _settled: receiver.deactivate(),
            client: client.downgrade(),
            slot: slot.clone(),
            generation: AtomicU64::new(1),
            applied: AtomicU64::new(0),
            pending: Mutex::new(Pending {
                generation: 1,
                running: true,
                applying: None,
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
        if !I::WARM_ON_ATTACH || !projection.prepare_next().is_ok_and(|done| done) {
            projection.schedule();
        }
        projection
    }
}

impl<I: Index> Projection<I> {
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
        } else if !pending.changes.reload {
            for key in changed {
                pending.changes.insert(&key);
                if pending.changes.reload {
                    break;
                }
            }
        }
        if !pending.running {
            pending.running = true;
            drop(pending);
            self.schedule();
        }
    }

    fn failed(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.changes.reload = true;
        pending.running = false;
        drop(pending);
        let _ = self.settled.try_broadcast(());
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
            match self.prepare_next() {
                Ok(true) => return Ok(()),
                Ok(false) => continue,
                Err(error) => {
                    self.failed();
                    return Err(error);
                }
            }
        }
    }

    fn prepare_next(&self) -> Result<bool, Error> {
        let (generation, changes) = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if self.applied.load(Ordering::Acquire) >= pending.generation
                && self.index.load().is_some()
            {
                pending.running = false;
                return Ok(true);
            }
            let changes = Arc::new(std::mem::take(&mut pending.changes));
            pending.applying = Some(changes.clone());
            (pending.generation, changes)
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.apply(changes)))
            .unwrap_or_else(|_| Err(crate::session::index::recovering()));
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.applying = None;
        if let Err(error) = result {
            pending.changes.reload = true;
            return Err(error);
        }
        self.applied.store(generation, Ordering::Release);
        pending.running = pending.generation != generation;
        let done = !pending.running;
        drop(pending);
        let _ = self.settled.try_broadcast(());
        Ok(done)
    }

    fn apply(&self, mut changes: Arc<Changes>) -> Result<(), Error> {
        let client = self.client.upgrade().ok_or(Error::Closed)?;
        let snapshot = client.background_projection_snapshot()?;
        if !changes.reload {
            if let Some(position) = snapshot.projection_position()
                && self.slot.observed.load(Ordering::Acquire) < position
            {
                Arc::make_mut(&mut changes).reload = true;
            } else {
                let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                if pending.changes.reload || !pending.changes.keys.is_empty() {
                    let combined = Arc::make_mut(&mut changes);
                    combined.reload = pending.changes.reload;
                    for key in &pending.changes.keys {
                        combined.insert(key);
                    }
                }
            }
        }
        let next = if !changes.reload
            && let Some(existing) = self.index.load_full()
        {
            let mut data = (*existing).clone();
            for key in &changes.keys {
                data.update(&snapshot, key)?;
            }
            data
        } else {
            I::load(&snapshot)?
        };
        self.index.store(Some(Arc::new(next)));
        Ok(())
    }

    pub(crate) async fn ready(self: &Arc<Self>) -> Result<Arc<I>, Error> {
        self.ready_by(std::time::Instant::now() + std::time::Duration::from_secs(2))
            .await
    }

    pub(crate) async fn ready_by(
        self: &Arc<Self>,
        deadline: std::time::Instant,
    ) -> Result<Arc<I>, Error> {
        let mut settled = self.settled.new_receiver();
        let target = self.generation.load(Ordering::Acquire);
        crate::exec::timeout_at(deadline, async {
            let mut schedule = true;
            loop {
                self.client.ensure_open()?;
                if self.applied.load(Ordering::Acquire) >= target
                    && let Some(index) = self.index.load_full()
                {
                    return Ok(index);
                }
                {
                    let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                    if self.applied.load(Ordering::Acquire) >= target {
                        continue;
                    }
                    if !pending.running {
                        if !schedule {
                            return Err(crate::session::index::recovering());
                        }
                        pending.running = true;
                        drop(pending);
                        self.schedule();
                    }
                }
                schedule = false;
                if matches!(
                    settled.recv().await,
                    Err(async_broadcast::RecvError::Closed)
                ) {
                    return Err(Error::Closed);
                }
            }
        })
        .await
        .map_err(|_| crate::session::index::recovering())?
    }

    pub(crate) fn recent(&self, snapshot: &Snapshot) -> Result<Option<Arc<I>>, Error> {
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if snapshot.projection_position() != Some(self.slot.observed.load(Ordering::Acquire)) {
            return Ok(None);
        }
        let Some(mut index) = self.index.load_full() else {
            return Ok(None);
        };
        let mut updates = BTreeSet::new();
        for batch in pending
            .applying
            .iter()
            .map(Arc::as_ref)
            .chain([&pending.changes])
        {
            if batch.reload || batch.keys.len() + updates.len() > 8 || batch.bytes > 64 * 1024 {
                return Ok(None);
            }
            updates.extend(batch.keys.iter().cloned());
        }
        drop(pending);
        for key in updates {
            Arc::make_mut(&mut index).update(snapshot, &key)?;
        }
        Ok(Some(index))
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

    impl<I: Index> Projection<I> {
        pub(crate) fn with_updates_held(&self, observe: impl FnOnce()) {
            let _guard = self.apply_lock.lock().unwrap();
            observe();
        }
    }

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

    #[compio::test]
    async fn small_diagnostic_changes_do_not_run_updates_on_the_observer_thread() {
        #[derive(Clone, Default)]
        struct Probe(Option<std::thread::ThreadId>);
        impl Index for Probe {
            const WARM_ON_ATTACH: bool = true;
            const SOURCE: &'static str = "session";
            const KEY: &'static str = "session";
            fn load(_: &Snapshot) -> Result<Self, Error> {
                Ok(Self::default())
            }
            fn update(&mut self, _: &Snapshot, _: &[u8]) -> Result<(), Error> {
                self.0 = Some(std::thread::current().id());
                Ok(())
            }
        }
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        let index = Registry::<Probe>::new().attach(&store.client());
        index.catch_up().unwrap();
        index.changed(&[("session", vec![1])], 1);
        let worker = index.ready().await.unwrap().0.unwrap();
        assert_ne!(worker, std::thread::current().id());
    }

    #[compio::test]
    async fn ready_wakes_on_failure_without_returning_a_previous_generation() {
        #[derive(Clone, Default)]
        struct Failing;
        impl Index for Failing {
            const SOURCE: &'static str = "session";
            const KEY: &'static str = "session";
            fn load(_: &Snapshot) -> Result<Self, Error> {
                Ok(Self)
            }
            fn update(&mut self, _: &Snapshot, _: &[u8]) -> Result<(), Error> {
                Err(Error::Rejected("synthetic update failure"))
            }
        }
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        let index = Registry::<Failing>::new().attach(&store.client());
        index.ready().await.unwrap();
        let mut waiting = std::pin::pin!(index.ready());
        {
            let _guard = index.apply_lock.lock().unwrap();
            index.changed(&[("session", vec![1])], 1);
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(std::future::Future::poll(waiting.as_mut(), &mut context).is_pending());
        }
        let result = crate::exec::timeout(Duration::from_secs(1), waiting)
            .await
            .unwrap();
        assert!(matches!(result, Err(ref error) if crate::session::index::is_recovering(error)));
        index.ready().await.unwrap();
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
