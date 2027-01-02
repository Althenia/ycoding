use crate::exec::governor::{Governor, PressureBand};
use maitake_sync::{OwnedMutexGuard, blocking::DefaultMutex};
use see::sync as watch;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, OnceLock, Weak},
};
use ycoding_schema::{LosslessString, session};

struct Entry {
    lock: Arc<maitake_sync::Mutex<()>>,
    selections: watch::Sender<usize>,
    validators: maitake_sync::Mutex<()>,
    compacting: Mutex<Option<Arc<Compacting>>>,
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

impl Keyed<()> {
    pub(super) fn claim(entries: &Registry<()>, key: LosslessString) -> Option<Arc<Self>> {
        let mut map = entries.lock().unwrap_or_else(|error| error.into_inner());
        if map.get(&key).is_some_and(|entry| entry.strong_count() > 0) {
            return None;
        }
        let entry = Arc::new(Self {
            entries: Arc::downgrade(entries),
            key: key.clone(),
            value: (),
        });
        map.insert(key, Arc::downgrade(&entry));
        Some(entry)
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

/// What a compaction holds while it is in memory. The four working classes hold prepared messages,
/// so their number falls with the memory pressure. A step never waits for a place whose holder waits
/// for another Session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Class {
    /// Prepares or summarises while its Session goes on.
    Background,
    /// Prepares or summarises for somebody who asked, before the Session is free.
    Requested,
    /// Makes room for a step or a model change that holds its Session.
    Step,
    /// Checks and stores a finished summary while it holds its Session.
    Activation,
    /// Keeps only the finished summary until the Session is free.
    Ready,
    /// An accepted request, from its start until it is settled.
    Request,
}

const CLASSES: usize = 6;
const PLACE_CHECK_MILLISECONDS: u64 = 250;

impl Class {
    fn places(self, pressure: PressureBand) -> usize {
        let [normal, elevated, high, critical] = match self {
            Self::Background => [4, 2, 0, 0],
            Self::Requested => [4, 4, 2, 1],
            Self::Step => [4, 4, 3, 2],
            Self::Activation => [4, 4, 2, 1],
            Self::Ready => [16, 8, 4, 0],
            Self::Request => [32, 32, 16, 8],
        };
        match pressure {
            PressureBand::Normal => normal,
            PressureBand::Elevated => elevated,
            PressureBand::High => high,
            PressureBand::Critical => critical,
        }
    }
}

#[derive(Default)]
struct Line {
    held: usize,
    waiting: VecDeque<u64>,
    next: u64,
}

struct Places {
    lines: Mutex<[Line; CLASSES]>,
    freed: maitake_sync::WaitQueue,
    pressure: fn() -> PressureBand,
}

pub(super) struct Place {
    places: Arc<Places>,
    class: Class,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.places.lines()[self.class as usize].held -= 1;
        self.places.freed.wake_all();
    }
}

struct Ticket<'a> {
    places: &'a Places,
    class: Class,
    number: u64,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.places.lines()[self.class as usize]
            .waiting
            .retain(|number| *number != self.number);
        self.places.freed.wake_all();
    }
}

impl Places {
    fn new(pressure: fn() -> PressureBand) -> Self {
        Self {
            lines: Mutex::default(),
            freed: maitake_sync::WaitQueue::new(),
            pressure,
        }
    }

    fn lines(&self) -> std::sync::MutexGuard<'_, [Line; CLASSES]> {
        self.lines.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn take(self: &Arc<Self>, class: Class, ticket: Option<u64>) -> Option<Place> {
        let limit = class.places((self.pressure)());
        let mut lines = self.lines();
        let line = &mut lines[class as usize];
        if line.held >= limit || line.waiting.front().copied() != ticket {
            return None;
        }
        line.held += 1;
        drop(lines);
        Some(Place {
            places: self.clone(),
            class,
        })
    }
}

fn current_pressure() -> PressureBand {
    Governor::global().current().pressure
}

pub struct Boundary {
    entries: Registry<Entry>,
    places: Arc<Places>,
}

impl Default for Boundary {
    fn default() -> Self {
        Self::under(current_pressure)
    }
}

impl Boundary {
    fn under(pressure: fn() -> PressureBand) -> Self {
        Self {
            entries: Registry::default(),
            places: Arc::new(Places::new(pressure)),
        }
    }
}

pub struct Selection {
    entry: Arc<Keyed<Entry>>,
}

#[derive(Clone)]
pub struct Guard {
    _held: Arc<Held>,
}

struct Held {
    _lock: OwnedMutexGuard<(), DefaultMutex>,
    _entry: Arc<Keyed<Entry>>,
}

impl Guard {
    pub(super) async fn wait_while<E>(self, held: impl Fn() -> Result<bool, E>) -> Result<(), E> {
        let entry = self._held._entry.clone();
        let mut selections = entry.selections.subscribe();
        drop(self);
        while *selections.borrow_and_update() > 0 || held()? {
            if selections.changed().await.is_err() {
                break;
            }
        }
        Ok(())
    }

    fn new(lock: OwnedMutexGuard<(), DefaultMutex>, entry: Arc<Keyed<Entry>>) -> Self {
        Self {
            _held: Arc::new(Held {
                _lock: lock,
                _entry: entry,
            }),
        }
    }
}

pub(super) struct Compacting {
    lend: async_channel::Sender<Guard>,
    lent: async_channel::Receiver<Guard>,
    done: watch::Sender<bool>,
}

impl Compacting {
    pub(super) async fn join(&self, guard: Option<Guard>) {
        let mut done = self.done.subscribe();
        if let Some(guard) = guard {
            let _ = self.lend.try_send(guard);
        }
        let _ = done.wait_for(|done| *done).await;
    }
}

pub(super) struct Compaction {
    entry: Arc<Keyed<Entry>>,
    state: Arc<Compacting>,
}

impl Compaction {
    pub(super) async fn activation(&self) -> Guard {
        let lock = std::pin::pin!(self.entry.lock.clone().lock_owned());
        let lent = std::pin::pin!(self.state.lent.recv());
        match futures_util::future::select(lent, lock).await {
            futures_util::future::Either::Left((Ok(guard), _)) => guard,
            futures_util::future::Either::Left((Err(_), lock)) => {
                Guard::new(lock.await, self.entry.clone())
            }
            futures_util::future::Either::Right((lock, _)) => Guard::new(lock, self.entry.clone()),
        }
    }
}

impl Drop for Compaction {
    fn drop(&mut self) {
        self.entry
            .compacting
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        while self.state.lent.try_recv().is_ok() {}
        let _ = self.state.done.send_replace(true);
    }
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
            compacting: Mutex::default(),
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
                return Guard::new(guard, entry);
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
        let lock = entry.lock.clone().lock_owned().await;
        Guard::new(lock, entry)
    }

    /// A free place nobody waits for.
    pub(super) fn free_place(&self, class: Class) -> Option<Place> {
        self.places.take(class, None)
    }

    /// The next free place, in the order of asking.
    pub(super) async fn place(&self, class: Class) -> Place {
        let ticket = {
            let mut lines = self.places.lines();
            let line = &mut lines[class as usize];
            let number = line.next;
            line.next += 1;
            line.waiting.push_back(number);
            Ticket {
                places: &self.places,
                class,
                number,
            }
        };
        loop {
            let mut freed = std::pin::pin!(self.places.freed.wait());
            let _ = freed.as_mut().subscribe();
            if let Some(place) = self.places.take(class, Some(ticket.number)) {
                return place;
            }
            let pause = std::pin::pin!(crate::exec::sleep(std::time::Duration::from_millis(
                PLACE_CHECK_MILLISECONDS
            )));
            futures_util::future::select(freed, pause).await;
        }
    }

    pub(super) fn compaction(&self, id: &session::Id) -> Result<Compaction, Arc<Compacting>> {
        let entry = self.entry(id);
        let mut current = entry
            .compacting
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(state) = current.as_ref() {
            return Err(state.clone());
        }
        let (lend, lent) = async_channel::bounded(1);
        let state = Arc::new(Compacting {
            lend,
            lent,
            done: watch::channel(false).0,
        });
        *current = Some(state.clone());
        drop(current);
        Ok(Compaction { entry, state })
    }
}

type Boundaries = BTreeMap<usize, Weak<Boundary>>;

pub fn for_client(client: &ycoding_store::Client) -> Arc<Boundary> {
    static STATES: OnceLock<Mutex<Boundaries>> = OnceLock::new();
    registered(&STATES, client)
}

pub(super) fn fork_copies(client: &ycoding_store::Client) -> Arc<Boundary> {
    static STATES: OnceLock<Mutex<Boundaries>> = OnceLock::new();
    registered(&STATES, client)
}

fn registered(
    states: &'static OnceLock<Mutex<Boundaries>>,
    client: &ycoding_store::Client,
) -> Arc<Boundary> {
    let mut states = states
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
async fn places_are_counted_per_class_given_in_order_and_fewer_under_pressure() {
    use futures_util::FutureExt;
    use std::sync::atomic::{AtomicU8, Ordering};
    static PRESSURE: AtomicU8 = AtomicU8::new(0);
    fn pressure() -> PressureBand {
        match PRESSURE.load(Ordering::SeqCst) {
            0 => PressureBand::Normal,
            1 => PressureBand::Elevated,
            2 => PressureBand::High,
            _ => PressureBand::Critical,
        }
    }
    let classes = [
        Class::Background,
        Class::Requested,
        Class::Step,
        Class::Activation,
        Class::Ready,
        Class::Request,
    ];
    for (level, expected) in [
        [4, 4, 4, 4, 16, 32],
        [2, 4, 4, 4, 8, 32],
        [0, 2, 3, 2, 4, 16],
        [0, 1, 2, 1, 0, 8],
    ]
    .into_iter()
    .enumerate()
    {
        PRESSURE.store(level as u8, Ordering::SeqCst);
        let boundary = Boundary::under(pressure);
        let held = classes
            .map(|class| std::iter::from_fn(|| boundary.free_place(class)).collect::<Vec<_>>());
        assert_eq!(held.map(|places| places.len()), expected);
    }

    PRESSURE.store(0, Ordering::SeqCst);
    let boundary = Boundary::under(pressure);
    let mut steps = (0..4)
        .map(|_| boundary.free_place(Class::Step).unwrap())
        .collect::<Vec<_>>();
    let mut first = std::pin::pin!(boundary.place(Class::Step));
    let mut second = Box::pin(boundary.place(Class::Step));
    assert!(first.as_mut().now_or_never().is_none());
    assert!(second.as_mut().now_or_never().is_none());
    assert!(boundary.free_place(Class::Requested).is_some());
    steps.pop();
    assert!(boundary.free_place(Class::Step).is_none());
    assert!(second.as_mut().now_or_never().is_none());
    let place = first.as_mut().now_or_never().unwrap();
    PRESSURE.store(3, Ordering::SeqCst);
    drop(place);
    assert!(second.as_mut().now_or_never().is_none());
    PRESSURE.store(0, Ordering::SeqCst);
    crate::exec::timeout(std::time::Duration::from_secs(5), second)
        .await
        .unwrap();

    steps.push(boundary.free_place(Class::Step).unwrap());
    let mut given_up = Box::pin(boundary.place(Class::Step));
    assert!(given_up.as_mut().now_or_never().is_none());
    drop(given_up);
    steps.pop();
    assert!(boundary.free_place(Class::Step).is_some());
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
