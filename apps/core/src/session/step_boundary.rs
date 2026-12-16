use maitake_sync::{OwnedMutexGuard, blocking::DefaultMutex};
use see::sync as watch;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};
use ycoding_schema::{LosslessString, session};

struct Entry {
    lock: Arc<maitake_sync::Mutex<()>>,
    selections: watch::Sender<usize>,
    validators: maitake_sync::Mutex<()>,
}

pub(super) type Registry<T> = Arc<Mutex<BTreeMap<LosslessString, Weak<Keyed<T>>>>>;

pub(super) struct Keyed<T> {
    entries: Weak<Mutex<BTreeMap<LosslessString, Weak<Self>>>>,
    key: LosslessString,
    value: T,
}

impl<T> Keyed<T> {
    pub(super) fn acquire(
        entries: &Registry<T>,
        key: LosslessString,
        create: impl FnOnce() -> T,
    ) -> Arc<Self> {
        let mut map = entries.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(entry) = map.get(&key).and_then(Weak::upgrade) {
            return entry;
        }
        let entry = Arc::new(Self {
            entries: Arc::downgrade(entries),
            key: key.clone(),
            value: create(),
        });
        map.insert(key, Arc::downgrade(&entry));
        entry
    }
}

impl<T> std::ops::Deref for Keyed<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> Drop for Keyed<T> {
    fn drop(&mut self) {
        let Some(entries) = self.entries.upgrade() else {
            return;
        };
        let mut map = entries.lock().unwrap_or_else(|error| error.into_inner());
        if map
            .get(&self.key)
            .is_some_and(|current| std::ptr::eq(current.as_ptr(), self))
        {
            map.remove(&self.key);
        }
    }
}

#[derive(Default)]
pub struct Boundary {
    entries: Registry<Entry>,
}

pub struct Selection {
    entry: Arc<Keyed<Entry>>,
}

pub struct Guard {
    _lock: OwnedMutexGuard<(), DefaultMutex>,
    _entry: Arc<Keyed<Entry>>,
}

impl Selection {
    pub(super) async fn ordered(&self) -> maitake_sync::MutexGuard<'_, ()> {
        self.entry.validators.lock().await
    }
}

impl Drop for Selection {
    fn drop(&mut self) {
        self.entry
            .selections
            .send_modify(|users| *users = users.saturating_sub(1));
    }
}

impl Boundary {
    fn entry(&self, id: &session::Id) -> Arc<Keyed<Entry>> {
        Keyed::acquire(&self.entries, id.as_lossless().clone(), || Entry {
            lock: Arc::new(maitake_sync::Mutex::new(())),
            selections: watch::channel(0).0,
            validators: maitake_sync::Mutex::new(()),
        })
    }

    pub async fn step_guard(&self, id: &session::Id) -> Guard {
        let entry = self.entry(id);
        let mut selections = entry.selections.subscribe();
        loop {
            while *selections.borrow_and_update() > 0 {
                if selections.changed().await.is_err() {
                    break;
                }
            }
            let guard = entry.lock.clone().lock_owned().await;
            if *entry.selections.borrow() == 0 {
                return Guard {
                    _lock: guard,
                    _entry: entry,
                };
            }
            drop(guard);
        }
    }

    pub fn selection(&self, id: &session::Id) -> Selection {
        let entry = self.entry(id);
        entry.selections.send_modify(|users| *users += 1);
        Selection { entry }
    }

    pub async fn boundary_guard(&self, id: &session::Id) -> Guard {
        let entry = self.entry(id);
        Guard {
            _lock: entry.lock.clone().lock_owned().await,
            _entry: entry,
        }
    }
}

type Boundaries = BTreeMap<usize, Weak<Boundary>>;

pub fn for_client(client: &ycoding_store::Client) -> Arc<Boundary> {
    static STATES: OnceLock<Mutex<Boundaries>> = OnceLock::new();
    let mut states = STATES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    states.retain(|_, state| state.strong_count() > 0);
    let key = std::ptr::from_ref(client.metadata()).addr();
    if let Some(state) = states.get(&key).and_then(Weak::upgrade) {
        return state;
    }
    let state = Arc::new(Boundary::default());
    states.insert(key, Arc::downgrade(&state));
    let retained = state.clone();
    client.observe_shutdown(move || drop(retained)).detach();
    state
}

#[compio::test]
async fn inactive_boundary_keys_retire_without_splitting_busy_locks() {
    use futures_util::FutureExt;
    let boundary = Boundary::default();
    let busy = session::Id::new("ses_busy").unwrap();
    let guard = boundary.step_guard(&busy).await;
    for index in 0..10000 {
        let id = session::Id::new(format!("ses_idle_{index}")).unwrap();
        drop(boundary.selection(&id));
        drop(boundary.boundary_guard(&id).await);
    }
    assert!(boundary.boundary_guard(&busy).now_or_never().is_none());
    assert_eq!(boundary.entries.lock().unwrap().len(), 1);
    drop(guard);
    assert_eq!(boundary.entries.lock().unwrap().len(), 0);
}
