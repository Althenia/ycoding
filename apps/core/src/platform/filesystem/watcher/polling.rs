use super::{
    Arc, Entry, HashMap, IgnoreMatcher, Input, Kind, Mutex, Path, PathBuf, Subscribers, Update,
    UpdateKind, WatcherOwner, fs, io, mpsc, stop_requested,
};
use crate::exec::WorkerThread;
use crate::exec::governor::{Governor, PressureBand};
use std::{
    hash::Hasher,
    io::Read,
    sync::{
        Condvar, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

const ACTIVE: Duration = Duration::from_millis(100);
const IDLE: Duration = Duration::from_secs(1);
const PRESSURED_IDLE: Duration = Duration::from_secs(2);

#[derive(PartialEq)]
enum Stamp {
    Directory,
    Leaf {
        modified: Option<SystemTime>,
        length: u64,
        #[cfg(unix)]
        identity: (u64, u64, i64, i64),
        content: Option<u64>,
    },
}

enum StopSignal<'a> {
    Channel(&'a mpsc::Receiver<()>),
    Flag(&'a AtomicBool),
}

impl StopSignal<'_> {
    fn is_stopped(&self) -> bool {
        match self {
            Self::Channel(rx) => stop_requested(rx),
            Self::Flag(flag) => flag.load(Ordering::Acquire),
        }
    }
}

fn check(stop: &StopSignal<'_>) -> io::Result<()> {
    if stop.is_stopped() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn stamp(path: &Path, metadata: fs::Metadata, stop: &StopSignal<'_>) -> io::Result<Stamp> {
    if metadata.is_dir() {
        return Ok(Stamp::Directory);
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    let coarse = metadata.ctime_nsec() % 1000 == 0;
    #[cfg(not(unix))]
    let coarse = true;
    let content = if coarse && metadata.is_file() {
        let mut file = fs::File::open(path)?;
        let mut hasher = std::hash::DefaultHasher::new();
        let mut buffer = [0; 8192];
        loop {
            check(stop)?;
            match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => hasher.write(&buffer[..n]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Some(hasher.finish())
    } else {
        None
    };
    Ok(Stamp::Leaf {
        modified: metadata.modified().ok(),
        length: metadata.len(),
        #[cfg(unix)]
        identity: (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ),
        content,
    })
}

struct Poll {
    input: Input,
    matcher: IgnoreMatcher,
    known: HashMap<PathBuf, Stamp>,
}

impl Poll {
    fn snapshot(&mut self, stop: &StopSignal<'_>) -> io::Result<HashMap<PathBuf, Stamp>> {
        let mut next = HashMap::with_capacity(self.known.len());
        let root = &self.input.path;
        check(stop)?;
        if self.input.kind == Kind::File {
            match fs::symlink_metadata(root) {
                Ok(metadata) => {
                    next.insert(root.clone(), stamp(root, metadata, stop)?);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let parent = root.parent().ok_or(io::ErrorKind::NotFound)?;
                    if !fs::metadata(parent)?.is_dir() {
                        return Err(io::ErrorKind::NotADirectory.into());
                    }
                }
                Err(error) => return Err(error),
            }
            return Ok(next);
        }
        let mut pending = vec![root.clone()];
        while let Some(directory) = pending.pop() {
            check(stop)?;
            let entries = match fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if directory != *root && error.kind() == io::ErrorKind::NotFound => {
                    continue;
                }
                Err(error) => return Err(error),
            };
            for entry in entries {
                check(stop)?;
                let entry = entry?;
                let path = entry.path();
                if self.matcher.matches(root, &path)? {
                    continue;
                }
                let value = match entry.metadata().and_then(|meta| stamp(&path, meta, stop)) {
                    Ok(value) => value,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if value == Stamp::Directory {
                    pending.push(path.clone());
                }
                next.insert(path, value);
            }
        }
        Ok(next)
    }

    fn scan(
        &mut self,
        stop: &StopSignal<'_>,
        subscribers: &Mutex<Subscribers>,
    ) -> io::Result<bool> {
        let next = self.snapshot(stop)?;
        let mut changed = false;
        let mut publish = |path: &Path, kind| -> io::Result<()> {
            changed = true;
            subscribers
                .lock()
                .map_err(|_| io::Error::other("Watcher subscriber lock poisoned"))?
                .publish(Update {
                    path: path.to_owned(),
                    kind: if self.input.kind == Kind::File {
                        UpdateKind::Update
                    } else {
                        kind
                    },
                });
            Ok(())
        };
        for (path, current) in &next {
            check(stop)?;
            match self.known.remove(path) {
                None => publish(path, UpdateKind::Create)?,
                Some(old) if old != *current => publish(path, UpdateKind::Update)?,
                Some(_) => {}
            }
        }
        for path in self.known.keys() {
            check(stop)?;
            publish(path, UpdateKind::Delete)?;
        }
        self.known = next;
        Ok(changed)
    }
}

struct PollTask {
    poll: Poll,
    subscribers: Arc<Mutex<Subscribers>>,
    interval: Duration,
    next_due: Instant,
    cancelled: Arc<AtomicBool>,
    dispatch: tracing::Dispatch,
}

#[derive(Default)]
struct CoordinatorState {
    next_id: u64,
    tasks: HashMap<u64, PollTask>,
    active_flags: HashMap<u64, Arc<AtomicBool>>,
    running: bool,
    spawns: u64,
}

struct PollCoordinator {
    state: Mutex<CoordinatorState>,
    wake: Condvar,
}

static COORDINATOR: LazyLock<PollCoordinator> = LazyLock::new(|| PollCoordinator {
    state: Mutex::new(CoordinatorState::default()),
    wake: Condvar::new(),
});

pub(super) struct PollHandle {
    id: u64,
    cancelled: Arc<AtomicBool>,
}

impl Drop for PollHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let mut state = COORDINATOR
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.tasks.remove(&self.id);
        state.active_flags.remove(&self.id);
        COORDINATOR.wake.notify_all();
    }
}

impl PollCoordinator {
    fn register(&self, poll: Poll, subscribers: Arc<Mutex<Subscribers>>) -> io::Result<PollHandle> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);
        state.active_flags.insert(id, cancelled.clone());
        state.tasks.insert(
            id,
            PollTask {
                poll,
                subscribers,
                interval: ACTIVE,
                next_due: Instant::now() + ACTIVE,
                cancelled: cancelled.clone(),
                dispatch,
            },
        );
        if !state.running {
            WorkerThread::spawn(
                std::thread::Builder::new().name("ycoding-watch-poll".into()),
                || COORDINATOR.run(),
            )
            .inspect_err(|_| {
                state.tasks.remove(&id);
                state.active_flags.remove(&id);
            })?;
            state.running = true;
            state.spawns = state.spawns.saturating_add(1);
        }
        self.wake.notify_all();
        Ok(PollHandle { id, cancelled })
    }

    fn run(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            state
                .tasks
                .retain(|_, task| !task.cancelled.load(Ordering::Acquire));
            let Some((&due_id, &earliest)) = state
                .tasks
                .iter()
                .map(|(id, task)| (id, &task.next_due))
                .min_by_key(|(_, due)| **due)
            else {
                state.running = false;
                return;
            };
            let now = Instant::now();
            if earliest > now {
                let wait = earliest.saturating_duration_since(now);
                let (next, _) = self
                    .wake
                    .wait_timeout(state, wait)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state = next;
                continue;
            }
            let Some(mut task) = state.tasks.remove(&due_id) else {
                continue;
            };
            drop(state);

            let stop = StopSignal::Flag(&task.cancelled);
            let outcome = tracing::dispatcher::with_default(&task.dispatch, || {
                task.poll.scan(&stop, &task.subscribers)
            });

            let max_idle = if Governor::global().current().pressure >= PressureBand::High {
                PRESSURED_IDLE
            } else {
                IDLE
            };

            let failed = match outcome {
                Ok(true) => {
                    task.interval = ACTIVE;
                    false
                }
                Ok(false) => {
                    task.interval = (task.interval * 2).min(max_idle);
                    false
                }
                Err(_) if task.cancelled.load(Ordering::Acquire) => true,
                Err(error) => {
                    tracing::dispatcher::with_default(&task.dispatch, || {
                        task.subscribers
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .fail(error);
                    });
                    true
                }
            };

            state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !failed
                && !task.cancelled.load(Ordering::Acquire)
                && state.active_flags.contains_key(&due_id)
            {
                task.next_due = Instant::now() + task.interval;
                state.tasks.insert(due_id, task);
            } else {
                state.active_flags.remove(&due_id);
            }
        }
    }
}

#[cfg(test)]
pub(super) fn coordinator_stats() -> (usize, bool, u64) {
    let state = COORDINATOR
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (state.active_flags.len(), state.running, state.spawns)
}

pub(super) fn initialize(input: &Input, stop: &mpsc::Receiver<()>) -> io::Result<Arc<Entry>> {
    let signal = StopSignal::Channel(stop);
    let mut poll = Poll {
        input: input.clone(),
        matcher: IgnoreMatcher::compile(&input.ignore)?,
        known: HashMap::new(),
    };
    poll.known = poll.snapshot(&signal)?;
    check(&signal)?;
    let subscribers = Arc::new(Mutex::new(Subscribers::default()));
    let handle = COORDINATOR.register(poll, subscribers.clone())?;
    Ok(Arc::new(Entry::new(
        subscribers,
        Some(WatcherOwner::Poll { _handle: handle }),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn shared_polling_coordinator_multiplexes_watches_and_exits_when_idle() {
        let root = std::env::temp_dir().join(format!(
            "ycoding-poll-coord-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        let (_stop_tx, stop_rx) = mpsc::sync_channel(1);
        let entry_a = initialize(
            &Input {
                path: dir_a.clone(),
                kind: Kind::Directory,
                ignore: Vec::new(),
            },
            &stop_rx,
        )
        .unwrap();
        let (active_after_a, running_after_a, spawns_after_a) = coordinator_stats();
        assert!(active_after_a >= 1);
        assert!(running_after_a);

        let entry_b = initialize(
            &Input {
                path: dir_b.clone(),
                kind: Kind::Directory,
                ignore: Vec::new(),
            },
            &stop_rx,
        )
        .unwrap();
        let (active_after_b, running_after_b, spawns_after_b) = coordinator_stats();
        assert!(active_after_b > active_after_a);
        assert!(running_after_b);
        assert_eq!(spawns_after_b, spawns_after_a);

        let rx_a = entry_a.subscribers.lock().unwrap().subscribe();
        let rx_b = entry_b.subscribers.lock().unwrap().subscribe();
        fs::write(dir_a.join("one.txt"), "1").unwrap();
        fs::write(dir_b.join("two.txt"), "2").unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_a = false;
        let mut saw_b = false;
        while Instant::now() < deadline && !(saw_a && saw_b) {
            if !saw_a && rx_a.try_recv().is_ok() {
                saw_a = true;
            }
            if !saw_b && rx_b.try_recv().is_ok() {
                saw_b = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_a, "first polled watch must emit updates");
        assert!(saw_b, "second polled watch must emit updates");

        drop(rx_a);
        drop(rx_b);
        drop(entry_a);
        drop(entry_b);

        let exit_deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (active, running, _) = coordinator_stats();
            if active == 0 && !running {
                break;
            }
            assert!(
                Instant::now() < exit_deadline,
                "polling coordinator did not exit when idle: active={active}, running={running}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = fs::remove_dir_all(&root);
    }
}
