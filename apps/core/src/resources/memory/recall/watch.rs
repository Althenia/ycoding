use super::{Cache, Error, MAX_COLLECTIONS, SLICE, SearchControl, Shared, Source, Work};
use crate::exec::{
    self,
    lifecycle::{ResourceClass, ResourceGuard},
};
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode},
};
use std::{
    collections::VecDeque,
    fs,
    path::PathBuf,
    sync::{
        Arc, Condvar, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) struct Collection {
    pub(super) root: PathBuf,
    pub(super) directory: PathBuf,
    pub(super) cache: Mutex<Cache>,
    owners: Mutex<Vec<Weak<Source>>>,
    wake: Arc<Wake>,
}

struct Wake {
    collection: Weak<Collection>,
    revision: AtomicU64,
    pending: Mutex<Option<Arc<Flight>>>,
    refill: AtomicBool,
    lost: AtomicBool,
}

struct Flight {
    deadline: Instant,
    requested: Mutex<Option<Weak<Source>>>,
    done: Condvar,
    result: Mutex<Option<Result<(), Error>>>,
}

#[derive(Default)]
struct Queue {
    running: bool,
    jobs: VecDeque<Weak<Wake>>,
}

static QUEUE: LazyLock<Mutex<Queue>> = LazyLock::new(Default::default);

pub(super) struct Watch {
    backend: Option<(RecommendedWatcher, ResourceGuard)>,
    anchor: PathBuf,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(backend) = self.backend.take()
            && let Ok(handle) = exec::try_spawn_blocking(move || drop(backend))
        {
            handle.detach();
        }
    }
}

impl Collection {
    pub(super) fn new(root: PathBuf, directory: PathBuf) -> Shared {
        Arc::new_cyclic(|collection| Self {
            root,
            directory,
            cache: Mutex::default(),
            owners: Mutex::default(),
            wake: Arc::new(Wake {
                collection: collection.clone(),
                revision: AtomicU64::new(0),
                pending: Mutex::default(),
                refill: AtomicBool::new(false),
                lost: AtomicBool::new(false),
            }),
        })
    }

    pub(super) fn subscribe(&self, source: &Arc<Source>) {
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        owners.retain(|owner| owner.strong_count() > 0);
        owners.push(Arc::downgrade(source));
    }

    pub(super) fn changed(&self) {
        self.wake.request(false);
    }

    pub(super) fn revision(&self) -> u64 {
        self.wake.revision.load(Ordering::Acquire)
    }

    pub(super) fn prepare(
        &self,
        source: &Arc<Source>,
        control: SearchControl<'_>,
    ) -> Result<(), Error> {
        source.check_active()?;
        if !control.active() {
            return Err(Error::Unavailable);
        }
        let flight = self.wake.schedule(Some(source))?;
        if exec::CorePool::current_core_id().is_some() {
            return Err(Error::Unavailable);
        }
        let mut result = flight.result.lock().map_err(|_| Error::Unavailable)?;
        while result.is_none() && control.active() {
            let wait = control
                .deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(10));
            result = flight
                .done
                .wait_timeout(result, wait)
                .map_err(|_| Error::Unavailable)?
                .0;
        }
        source.check_active()?;
        if !control.active() {
            return Err(Error::Unavailable);
        }
        result.clone().unwrap_or(Err(Error::Unavailable))
    }

    pub(super) fn cancel_waits(&self) {
        if let Ok(pending) = self.wake.pending.lock()
            && let Some(flight) = pending.as_ref()
        {
            let _guard = flight.result.lock();
            flight.done.notify_all();
        }
    }

    pub(super) fn observe_model(&self, generation: &super::Generation) {
        if let Some(model) = generation.retriever.semantic() {
            let weak = Arc::downgrade(&self.wake);
            model.on_reconciliation(
                generation.retriever.owner_id(),
                Arc::new(move || {
                    if let Some(wake) = weak.upgrade() {
                        wake.refill.store(true, Ordering::Release);
                        let _ = wake.schedule(None);
                    }
                }),
            );
        }
    }

    pub(super) fn watch(&self, source: &Source) -> Result<bool, Error> {
        let lost = self.wake.lost.swap(false, Ordering::AcqRel);
        {
            let cache = self.cache.lock().map_err(|_| Error::Unavailable)?;
            if !lost
                && cache
                    .watch
                    .as_ref()
                    .is_some_and(|watch| watch.anchor == self.root)
                && cache.observed == self.revision()
            {
                return Ok(false);
            }
        }
        let base = source.state.base.parent().unwrap_or(&source.state.base);
        let anchor = self
            .root
            .ancestors()
            .take_while(|p| p.starts_with(base) && p.parent().is_some())
            .find(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()));
        let Some(anchor) =
            anchor.filter(|dir| fs::canonicalize(dir).is_ok_and(|real| real == *dir))
        else {
            let previous = self
                .cache
                .lock()
                .map_err(|_| Error::Unavailable)?
                .watch
                .take();
            drop(previous);
            return Ok(true);
        };
        if !lost
            && self
                .cache
                .lock()
                .map_err(|_| Error::Unavailable)?
                .watch
                .as_ref()
                .is_some_and(|watch| watch.anchor == anchor)
        {
            return Ok(false);
        }
        let root = self.root.clone();
        let wake = self.wake.clone();
        let callback = move |result: notify::Result<Event>| {
            let Ok(event) = result else {
                wake.request(true);
                return;
            };
            if event.need_rescan() || event.paths.is_empty() {
                wake.request(true);
                return;
            }
            if let EventKind::Access(access) = event.kind
                && !matches!(
                    access,
                    AccessKind::Close(AccessMode::Write | AccessMode::Any)
                )
            {
                return;
            }
            if event
                .paths
                .iter()
                .any(|path| path.starts_with(&root) || root.starts_with(path))
            {
                wake.request(
                    event.paths.iter().any(|path| root.starts_with(path))
                        && matches!(
                            event.kind,
                            EventKind::Create(_)
                                | EventKind::Remove(_)
                                | EventKind::Modify(notify::event::ModifyKind::Name(_))
                        ),
                );
            }
        };
        let install = || -> notify::Result<Watch> {
            let mut backend =
                RecommendedWatcher::new(callback, Config::default().with_follow_symlinks(false))?;
            let mode = if anchor == self.root {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            };
            backend.watch(anchor, mode)?;
            if mode == RecursiveMode::Recursive
                && let Some(parent) = anchor.parent()
            {
                backend.watch(parent, RecursiveMode::NonRecursive)?;
            }
            Ok(Watch {
                backend: Some((backend, ResourceGuard::new(ResourceClass::Watcher, 0))),
                anchor: anchor.into(),
            })
        };
        let watch = install().ok();
        if watch.is_none() {
            Work::ReconcileDeferred.record(1);
        }
        let previous = std::mem::replace(
            &mut self.cache.lock().map_err(|_| Error::Unavailable)?.watch,
            watch,
        );
        drop(previous);
        Ok(true)
    }

    fn reconcile(&self, flight: &Flight) -> Result<(), Error> {
        let requested = flight
            .requested
            .lock()
            .map_err(|_| Error::Unavailable)?
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(requested) = requested
            && requested.active.load(Ordering::Acquire)
        {
            return self.refresh(&requested, flight.deadline);
        }
        let owners = self
            .owners
            .lock()
            .map_err(|_| super::Error::Unavailable)?
            .clone();
        let mut unavailable = false;
        for owner in owners.iter().rev().filter_map(Weak::upgrade) {
            match owner.check() {
                Ok(()) => {
                    return self.refresh(&owner, flight.deadline);
                }
                Err(super::Error::Unavailable) => unavailable = true,
                Err(_) => {}
            }
        }
        if unavailable {
            return Err(super::Error::Unavailable);
        }
        Work::Cancelled.record(1);
        Ok(())
    }
}

impl Wake {
    fn request(self: &Arc<Self>, lost: bool) {
        if self.collection.strong_count() == 0 {
            return;
        }
        if lost {
            self.lost.store(true, Ordering::Release);
        }
        self.revision.fetch_add(1, Ordering::AcqRel);
        let _ = self.schedule(None);
    }

    fn schedule(self: &Arc<Self>, source: Option<&Arc<Source>>) -> Result<Arc<Flight>, Error> {
        let flight = {
            let mut pending = self.pending.lock().map_err(|_| Error::Unavailable)?;
            if let Some(flight) = pending.as_ref() {
                if let Some(source) = source {
                    *flight.requested.lock().map_err(|_| Error::Unavailable)? =
                        Some(Arc::downgrade(source));
                }
                Work::ReconcileCoalesced.record(1);
                return Ok(flight.clone());
            }
            let flight = Arc::new(Flight {
                deadline: Instant::now() + SLICE,
                requested: Mutex::new(source.map(Arc::downgrade)),
                done: Condvar::new(),
                result: Mutex::default(),
            });
            *pending = Some(flight.clone());
            flight
        };
        let launch = {
            let mut queue = QUEUE.lock().map_err(|_| Error::Unavailable)?;
            queue.jobs.retain(|job| job.strong_count() > 0);
            if queue.jobs.len() >= MAX_COLLECTIONS {
                drop(queue);
                self.finish(Err(Error::Unavailable));
                Work::ReconcileDeferred.record(1);
                return Err(Error::Unavailable);
            }
            if source.is_some() {
                queue.jobs.push_front(Arc::downgrade(self));
            } else {
                queue.jobs.push_back(Arc::downgrade(self));
            }
            !std::mem::replace(&mut queue.running, true)
        };
        Work::ReconcileRequested.record(1);
        if launch && exec::submit_projection(Queue::drain).is_err() {
            let jobs = {
                let mut queue = QUEUE.lock().map_err(|_| Error::Unavailable)?;
                queue.running = false;
                std::mem::take(&mut queue.jobs)
            };
            for job in jobs.into_iter().filter_map(|j| j.upgrade()) {
                job.finish(Err(Error::Unavailable));
                Work::ReconcileDeferred.record(1);
            }
            return Err(Error::Unavailable);
        }
        Ok(flight)
    }

    fn finish(&self, result: Result<(), Error>) {
        if let Ok(mut pending) = self.pending.lock()
            && let Some(flight) = pending.take()
        {
            *flight.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            flight.done.notify_all();
        }
    }

    fn run(self: &Arc<Self>) {
        let Some(flight) = self.pending.lock().ok().and_then(|p| p.clone()) else {
            return;
        };
        let mut observed = self.revision.load(Ordering::Acquire);
        let mut result = Err(Error::Unavailable);
        for (retry, delay) in [8, 32, 128].into_iter().enumerate() {
            if retry > 0 || flight.requested.lock().is_ok_and(|r| r.is_none()) {
                std::thread::park_timeout(Duration::from_millis(delay));
            }
            let Some(collection) = self.collection.upgrade() else {
                Work::Cancelled.record(1);
                result = Err(Error::Disabled);
                break;
            };
            observed = self.revision.load(Ordering::Acquire);
            self.refill.store(false, Ordering::Release);
            if Instant::now() >= flight.deadline {
                Work::ReconcileDeferred.record(1);
                break;
            }
            result = collection.reconcile(&flight);
            match &result {
                Ok(()) => {
                    if retry > 0 {
                        Work::ReconcileRecovered.record(1);
                    }
                    break;
                }
                Err(Error::Disabled | Error::StaleContent | Error::Unavailable)
                    if retry < 2 && Instant::now() < flight.deadline => {}
                Err(_) => {
                    Work::ReconcileDeferred.record(1);
                    break;
                }
            }
        }
        self.finish(result);
        if self.collection.strong_count() > 0
            && (self.revision.load(Ordering::Acquire) != observed
                || self.refill.load(Ordering::Acquire))
        {
            let _ = self.schedule(None);
        }
    }
}

impl Queue {
    fn drain() {
        loop {
            let next = {
                let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                let Some(next) = queue.jobs.pop_front() else {
                    queue.running = false;
                    return;
                };
                next
            };
            if let Some(wake) = next.upgrade()
                && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wake.run())).is_err()
            {
                Work::ReconcileDeferred.record(1);
                wake.finish(Err(Error::Unavailable));
            }
        }
    }
}
