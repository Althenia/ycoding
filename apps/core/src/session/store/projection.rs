pub(crate) mod journal;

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
    const PROJECTION_SCHEMA_VERSION: u32 = 1;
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
    sync_lock: Mutex<()>,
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

    pub(crate) fn attached(&self, client: &Client) -> Option<Arc<Projection<I>>> {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries
            .iter()
            .filter_map(Weak::upgrade)
            .find(|slot| slot.client.refers_to(client))
            .and_then(|slot| {
                slot.owner
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .upgrade()
            })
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
            sync_lock: Mutex::new(()),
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

    pub(crate) fn durable_lag(&self) -> Result<journal::ConsumerLag, Error> {
        let client = self.client.upgrade().ok_or(Error::Closed)?;
        journal::consumer_lag(&client, I::SOURCE, I::PROJECTION_SCHEMA_VERSION)
    }

    pub(crate) fn recover_durable_if_needed(&self) -> Result<bool, Error> {
        let client = self.client.upgrade().ok_or(Error::Closed)?;
        if !journal::supported(&client) {
            return Ok(false);
        }
        let lag = self.durable_lag()?;
        if lag.partitions_needing_rebuild == 0
            && lag.total_pending == 0
            && lag.uningested_facts == 0
        {
            return Ok(false);
        }
        let report = self.durable_sync(journal::JournalLimits::default())?;
        Ok(report.rebuilt_partitions > 0 || report.applied > 0)
    }

    pub(crate) fn durable_sync(
        &self,
        limits: journal::JournalLimits,
    ) -> Result<journal::ReplayReport, Error> {
        let _sync = self
            .sync_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let client = self.client.upgrade().ok_or(Error::Closed)?;
        if !journal::supported(&client) {
            return Err(Error::UnregisteredTable(
                <ycoding_store::resources::KvTable as ycoding_store::TableSpec>::NAME,
            ));
        }
        let (ingested_facts, _) = journal::ingest_business_facts(&client, limits)?;
        let plan = {
            let snapshot = client.snapshot()?;
            journal::inspect_consumer(
                &snapshot,
                client.metadata(),
                I::SOURCE,
                I::PROJECTION_SCHEMA_VERSION,
            )?
        };
        if plan.rebuild_partitions > 0 {
            {
                let _apply = self
                    .apply_lock
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let snapshot = client.background_projection_snapshot()?;
                let rebuilt = I::load(&snapshot)?;
                self.index.store(Some(Arc::new(rebuilt)));
            }
            journal::record_rebuild_checkpoints(
                &client,
                I::SOURCE,
                I::PROJECTION_SCHEMA_VERSION,
                plan.next_build_epoch,
                &plan.meta,
            )?;
            return Ok(journal::ReplayReport {
                ingested_facts,
                applied: 0,
                duplicates_skipped: 0,
                rebuilt_partitions: plan.rebuild_partitions,
                held_partitions: 0,
                build_epoch: plan.next_build_epoch,
            });
        }
        let mut report = journal::ReplayReport {
            ingested_facts,
            applied: 0,
            duplicates_skipped: 0,
            rebuilt_partitions: 0,
            held_partitions: 0,
            build_epoch: plan.current_build_epoch,
        };
        if plan.pending_partitions.is_empty() {
            return Ok(report);
        }
        let applied_before = self.applied.load(Ordering::Acquire);
        let mut data = match self.index.load_full() {
            Some(existing) => (*existing).clone(),
            None => {
                let snapshot = client.background_projection_snapshot()?;
                I::load(&snapshot)?
            }
        };
        for partition in plan.pending_partitions {
            loop {
                let outcome = journal::apply_partition_batch(
                    &client,
                    I::SOURCE,
                    I::PROJECTION_SCHEMA_VERSION,
                    partition,
                    journal::DEFAULT_BATCH_LIMIT,
                    |entry| {
                        let Some(mapped) = I::change_key(&entry.table, &entry.entity_key) else {
                            return Ok(());
                        };
                        let snapshot = client.background_projection_snapshot()?;
                        data.update(&snapshot, &mapped)
                    },
                )?;
                report.applied = report.applied.saturating_add(outcome.applied);
                report.duplicates_skipped = report
                    .duplicates_skipped
                    .saturating_add(outcome.duplicates_skipped);
                if outcome.held {
                    report.held_partitions = report.held_partitions.saturating_add(1);
                    break;
                }
                if !outcome.has_more {
                    break;
                }
            }
        }
        if report.applied > 0 {
            let _apply = self
                .apply_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if self.applied.load(Ordering::Acquire) == applied_before || self.index.load().is_none()
            {
                self.index.store(Some(Arc::new(data)));
            }
        }
        Ok(report)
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

    fn temp_store_dir(name: &str) -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ycoding-proj-journal-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stable_16_way_partition_routes_owners_deterministically_and_preserves_order() {
        assert_eq!(journal::PARTITIONS, 16);
        let mut seen = BTreeSet::new();
        for i in 0..256_u32 {
            let key = format!("ses_partition_owner_{i:04}");
            let first = journal::partition_for(journal::PartitionDomain::Session, key.as_bytes());
            let second = journal::partition_for(journal::PartitionDomain::Session, key.as_bytes());
            assert_eq!(first, second, "owner hash must be deterministic");
            assert!((first as usize) < journal::PARTITIONS);
            seen.insert(first);
        }
        assert_eq!(
            seen.len(),
            journal::PARTITIONS,
            "256 distinct owners must populate all 16 logical partitions"
        );
        let (dom_s, _, p_s) = journal::route_table_change("session", b"owner_a");
        let (dom_p, _, _) = journal::route_table_change("project", b"owner_a");
        let (dom_q, _, _) = journal::route_table_change("provider_quota_snapshot", b"owner_a");
        let (dom_i, _, _) = journal::route_table_change("model_incident_rollup", b"owner_a");
        assert_eq!(dom_s, journal::PartitionDomain::Session);
        assert_eq!(dom_p, journal::PartitionDomain::Project);
        assert_eq!(dom_q, journal::PartitionDomain::Quota);
        assert_eq!(dom_i, journal::PartitionDomain::Incident);
        assert_eq!(
            p_s,
            journal::partition_for(journal::PartitionDomain::Session, b"owner_a")
        );
    }

    #[test]
    fn failed_fact_holds_partition_progress_while_sibling_partitions_advance_and_retries_cleanly() {
        use std::sync::atomic::AtomicBool;
        static FAIL_TARGET: AtomicBool = AtomicBool::new(true);

        #[derive(Clone, Default)]
        struct RecordedIndex {
            applied: BTreeSet<Vec<u8>>,
        }

        impl Index for RecordedIndex {
            const SOURCE: &'static str = "session";
            const KEY: &'static str = "session";

            fn load(_: &Snapshot) -> Result<Self, Error> {
                Ok(Self {
                    applied: BTreeSet::new(),
                })
            }

            fn update(&mut self, _: &Snapshot, key: &[u8]) -> Result<(), Error> {
                if key == b"owner_fail" && FAIL_TARGET.load(Ordering::Acquire) {
                    return Err(Error::Rejected("injected projection failure"));
                }
                self.applied.insert(key.to_vec());
                Ok(())
            }
        }

        let dir = temp_store_dir("failed-fact-hold");
        let file = dir.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);

        let p_fail = journal::partition_for(journal::PartitionDomain::Session, b"owner_fail");
        let mut ok_owner = b"owner_ok_0".to_vec();
        for idx in 0..128_u32 {
            let candidate = format!("owner_ok_{idx}").into_bytes();
            if journal::partition_for(journal::PartitionDomain::Session, &candidate) != p_fail {
                ok_owner = candidate;
                break;
            }
        }
        let p_ok = journal::partition_for(journal::PartitionDomain::Session, &ok_owner);
        assert_ne!(p_fail, p_ok, "must select distinct sibling partition");

        FAIL_TARGET.store(true, Ordering::Release);
        {
            let store =
                Store::initialize(&file, Options::core(), catalog, Metadata::new([41; 16], 1))
                    .unwrap();
            let client = store.client();
            let proj = Registry::<RecordedIndex>::new().attach(&client);
            proj.catch_up().unwrap();
            let baseline = proj
                .durable_sync(journal::JournalLimits::default())
                .unwrap();
            assert_eq!(baseline.rebuilt_partitions, journal::PARTITIONS);

            let published = journal::publish_changes(
                &client,
                vec![
                    journal::ChangeInput {
                        table: "session".into(),
                        entity_key: b"owner_fail".to_vec(),
                        owner_key: b"owner_fail".to_vec(),
                        domain: journal::PartitionDomain::Session,
                        op: "put".into(),
                        fact_seq: None,
                        views: vec!["session".into()],
                    },
                    journal::ChangeInput {
                        table: "session".into(),
                        entity_key: ok_owner.clone(),
                        owner_key: ok_owner.clone(),
                        domain: journal::PartitionDomain::Session,
                        op: "put".into(),
                        fact_seq: None,
                        views: vec!["session".into()],
                    },
                ],
                journal::JournalLimits::default(),
            )
            .unwrap();
            assert_eq!(published.published, 2);

            let report = proj
                .durable_sync(journal::JournalLimits::default())
                .unwrap();
            assert_eq!(report.applied, 1, "sibling partition must advance");
            assert_eq!(
                report.held_partitions, 1,
                "failed partition must hold progress"
            );
            let lag = proj.durable_lag().unwrap();
            assert_eq!(lag.total_pending, 1);
            let snap = client.snapshot().unwrap();
            let chk_fail = journal::read_checkpoint(&snap, "session", 1, p_fail)
                .unwrap()
                .unwrap();
            let chk_ok = journal::read_checkpoint(&snap, "session", 1, p_ok)
                .unwrap()
                .unwrap();
            assert_eq!(
                chk_fail.applied_offset, 0,
                "failed partition checkpoint must stay held"
            );
            assert!(
                chk_ok.applied_offset > 0,
                "sibling partition checkpoint must advance"
            );
            drop((snap, proj));
            store.shutdown().unwrap();
        }

        FAIL_TARGET.store(false, Ordering::Release);
        {
            let store = Store::open(&file, Options::core(), catalog).unwrap();
            let client = store.client();
            let proj = Registry::<RecordedIndex>::new().attach(&client);
            proj.catch_up().unwrap();
            let report = proj
                .durable_sync(journal::JournalLimits::default())
                .unwrap();
            assert_eq!(
                report.applied, 1,
                "previously failed fact must replay after restart without skipping"
            );
            assert_eq!(report.held_partitions, 0);
            assert_eq!(proj.durable_lag().unwrap().total_pending, 0);
            let applied = proj.read(|idx| Ok(idx.applied.clone())).unwrap();
            assert!(applied.contains(b"owner_fail".as_slice()));
            drop(proj);
            store.shutdown().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_identity_or_generation_reset_and_schema_bump_force_rebuild_across_restart() {
        #[derive(Clone, Default)]
        struct SchemaV1;
        impl Index for SchemaV1 {
            const PROJECTION_SCHEMA_VERSION: u32 = 1;
            const SOURCE: &'static str = "session";
            const KEY: &'static str = "session";
            fn load(_: &Snapshot) -> Result<Self, Error> {
                Ok(Self)
            }
            fn update(&mut self, _: &Snapshot, _: &[u8]) -> Result<(), Error> {
                Ok(())
            }
        }

        #[derive(Clone, Default)]
        struct SchemaV2;
        impl Index for SchemaV2 {
            const PROJECTION_SCHEMA_VERSION: u32 = 2;
            const SOURCE: &'static str = "session";
            const KEY: &'static str = "session";
            fn load(_: &Snapshot) -> Result<Self, Error> {
                Ok(Self)
            }
            fn update(&mut self, _: &Snapshot, _: &[u8]) -> Result<(), Error> {
                Ok(())
            }
        }

        let dir = temp_store_dir("identity-schema-reset");
        let file = dir.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);

        {
            let store =
                Store::initialize(&file, Options::core(), catalog, Metadata::new([42; 16], 1))
                    .unwrap();
            let client = store.client();
            let p1 = Registry::<SchemaV1>::new().attach(&client);
            p1.catch_up().unwrap();
            let first = p1.durable_sync(journal::JournalLimits::default()).unwrap();
            assert_eq!(first.rebuilt_partitions, journal::PARTITIONS);
            assert_eq!(first.build_epoch, 1);
            let second = p1.durable_sync(journal::JournalLimits::default()).unwrap();
            assert_eq!(second.rebuilt_partitions, 0);

            // Simulate persisted checkpoint from a different database generation.
            let mut stale = journal::read_checkpoint(&client.snapshot().unwrap(), "session", 1, 0)
                .unwrap()
                .unwrap();
            stale.database_generation = 999;
            journal::write_checkpoint_for_test(&client, &stale).unwrap();

            let reset = p1.durable_sync(journal::JournalLimits::default()).unwrap();
            assert!(
                reset.rebuilt_partitions >= 1,
                "mismatched source generation must force rebuild"
            );
            assert_eq!(reset.build_epoch, 2);
            drop(p1);
            store.shutdown().unwrap();
        }

        {
            let store = Store::open(&file, Options::core(), catalog).unwrap();
            let client = store.client();
            let p2 = Registry::<SchemaV2>::new().attach(&client);
            p2.catch_up().unwrap();
            let bumped = p2.durable_sync(journal::JournalLimits::default()).unwrap();
            assert_eq!(
                bumped.rebuilt_partitions,
                journal::PARTITIONS,
                "schema version bump must force rebuild under new schema key"
            );
            assert_eq!(bumped.build_epoch, 1);
            let snap = client.snapshot().unwrap();
            let chk = journal::read_checkpoint(&snap, "session", 2, 0)
                .unwrap()
                .unwrap();
            assert_eq!(chk.schema_version, 2);
            assert_eq!(chk.database_generation, 1);
            drop((snap, p2));
            store.shutdown().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn byte_budget_truncation_and_oversized_entry_record_gap_without_exceeding_cap() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([43; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let proj = Registry::<TestIndex>::new().attach(&client);
        proj.catch_up().unwrap();
        let init = proj
            .durable_sync(journal::JournalLimits::default())
            .unwrap();
        assert_eq!(init.rebuilt_partitions, journal::PARTITIONS);

        let tight = journal::JournalLimits {
            max_entries: 65_536,
            max_bytes: 1024,
        };
        let changes: Vec<_> = (0..10_u32)
            .map(|i| {
                let key = format!("ses_byte_budget_{i:04}_payload_padding_aaaa").into_bytes();
                journal::ChangeInput {
                    table: "session".into(),
                    entity_key: key.clone(),
                    owner_key: key,
                    domain: journal::PartitionDomain::Session,
                    op: "put".into(),
                    fact_seq: None,
                    views: vec!["session".into()],
                }
            })
            .collect();
        let res = journal::publish_changes(&client, changes, tight).unwrap();
        assert!(
            res.total_bytes <= tight.max_bytes,
            "derived journal bytes {} exceeded cap {}",
            res.total_bytes,
            tight.max_bytes
        );
        assert!(
            res.truncated > 0,
            "must truncate oldest entries under byte cap"
        );
        assert!(
            res.gap_marked > 0,
            "truncating past consumer checkpoint must persist explicit gap obligation"
        );

        let huge_key = vec![b'x'; 2048];
        let huge = journal::publish_changes(
            &client,
            vec![journal::ChangeInput {
                table: "session".into(),
                entity_key: huge_key.clone(),
                owner_key: huge_key,
                domain: journal::PartitionDomain::Session,
                op: "put".into(),
                fact_seq: None,
                views: vec!["session".into()],
            }],
            tight,
        )
        .unwrap();
        assert!(
            huge.total_bytes <= tight.max_bytes,
            "oversized entry must not exceed byte cap"
        );
        assert!(
            proj.durable_lag().unwrap().partitions_needing_rebuild > 0,
            "oversized entry must trigger rebuild obligation rather than skipping"
        );
        drop(proj);
        store.shutdown().unwrap();
    }
}
