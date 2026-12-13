use std::{
    borrow::Cow,
    collections::BTreeSet,
    sync::{Arc, Condvar, Mutex, PoisonError, RwLock, Weak},
    time::Duration,
};
use ycoding_store::{Client, Error, Snapshot, WeakClient};

pub(crate) trait Index: Default + Send + Sync + 'static {
    const SOURCE: &'static str;
    const KEY: &'static str;

    fn observes(tables: &[&str]) -> bool {
        tables.contains(&Self::SOURCE)
    }

    fn change_key<'a>(name: &str, key: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        (name == Self::KEY).then_some(Cow::Borrowed(key))
    }

    fn load(snapshot: &Snapshot) -> Result<Self, Error>;
    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error>;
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
    applied: u64,
    running: bool,
    changes: Changes,
}

pub(crate) struct Projection<I> {
    client: WeakClient,
    slot: Arc<Slot<I>>,
    pending: Mutex<Pending>,
    ready: Condvar,
    index: RwLock<Option<I>>,
}

struct Slot<I> {
    client: WeakClient,
    owner: Mutex<Weak<Projection<I>>>,
    observed: Mutex<u64>,
    published: Condvar,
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
                    observed: Mutex::new(0),
                    published: Condvar::new(),
                });
                entries.push(Arc::downgrade(&slot));
                let observer = slot.clone();
                client.observe_projections(move |tables, keys, _, position| {
                    if I::observes(tables)
                        && let Some(owner) = observer
                            .owner
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .upgrade()
                    {
                        owner.changed(keys);
                    }
                    *observer
                        .observed
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = position;
                    observer.published.notify_all();
                    true
                });
                slot
            });
        drop(entries);
        let mut current = slot.owner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = current.upgrade() {
            return index;
        }
        *slot.observed.lock().unwrap_or_else(PoisonError::into_inner) =
            client.projection_position();
        let projection = Arc::new(Projection {
            client: client.downgrade(),
            slot: slot.clone(),
            pending: Mutex::new(Pending {
                generation: 1,
                running: true,
                changes: Changes {
                    reload: true,
                    ..Changes::default()
                },
                ..Pending::default()
            }),
            ready: Condvar::new(),
            index: RwLock::default(),
        });
        *current = Arc::downgrade(&projection);
        drop(current);
        projection.schedule();
        projection
    }
}

impl<I: Index> Projection<I> {
    fn changed(self: &Arc<Self>, keys: &[(&str, Vec<u8>)]) {
        let mut changed = keys
            .iter()
            .filter_map(|(name, key)| I::change_key(name, key))
            .peekable();
        if changed.peek().is_none() {
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.generation += 1;
        for key in changed {
            pending.changes.insert(&key);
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
        self.ready.notify_all();
    }

    fn schedule(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        if crate::exec::submit_projection(move || {
            if let Some(index) = weak.upgrade() {
                index.prepare();
            }
        })
        .is_err()
        {
            self.failed();
        }
    }

    fn prepare(&self) {
        loop {
            let (generation, changes) = {
                let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
                (pending.generation, std::mem::take(&mut pending.changes))
            };
            if !matches!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.apply(changes))),
                Ok(Ok(()))
            ) {
                self.failed();
                return;
            }
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            pending.applied = generation;
            self.ready.notify_all();
            if pending.generation == generation {
                pending.running = false;
                return;
            }
        }
    }

    pub(in crate::session) fn await_observed(&self, snapshot: &Snapshot) -> Result<(), Error> {
        if let Some(position) = snapshot.projection_position() {
            let seen = self
                .slot
                .observed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let (seen, _) = self
                .slot
                .published
                .wait_timeout_while(seen, Duration::from_secs(2), |seen| *seen < position)
                .unwrap_or_else(PoisonError::into_inner);
            if *seen < position {
                return Err(crate::session::index::recovering());
            }
        }
        Ok(())
    }

    fn apply(&self, mut changes: Changes) -> Result<(), Error> {
        let snapshot = self.client.upgrade().ok_or(Error::Closed)?.snapshot()?;
        if !changes.reload {
            self.await_observed(&snapshot)?;
            let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            changes.reload = pending.changes.reload;
            for key in &pending.changes.keys {
                changes.insert(key);
            }
        }
        let mut index = self.index.write().unwrap_or_else(PoisonError::into_inner);
        *index = Some(
            if let Some(mut data) = index.take().filter(|_| !changes.reload) {
                for key in changes.keys {
                    data.update(&snapshot, &key)?;
                }
                data
            } else {
                I::load(&snapshot)?
            },
        );
        Ok(())
    }

    pub(crate) fn read<T>(
        self: &Arc<Self>,
        query: impl FnOnce(&I) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.client.ensure_open()?;
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let target = pending.generation;
        if pending.applied < target && !pending.running {
            pending.running = true;
            drop(pending);
            self.schedule();
            pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        }
        let (pending, _) = self
            .ready
            .wait_timeout_while(pending, Duration::from_secs(2), |p| {
                p.running && p.applied < target
            })
            .unwrap_or_else(PoisonError::into_inner);
        if pending.applied < target {
            return Err(crate::session::index::recovering());
        }
        drop(pending);
        let index = self.index.read().unwrap_or_else(PoisonError::into_inner);
        self.client.ensure_open()?;
        query(
            index
                .as_ref()
                .ok_or_else(crate::session::index::recovering)?,
        )
    }
}
