use super::{
    Arc, Entry, HashMap, IgnoreMatcher, Input, Kind, Mutex, Path, PathBuf, Subscribers, Update,
    UpdateKind, WatcherOwner, fs, io, mpsc, stop_requested,
};
use std::{
    hash::Hasher,
    io::Read,
    time::{Duration, SystemTime},
};

const ACTIVE: Duration = Duration::from_millis(100);
const IDLE: Duration = Duration::from_secs(1);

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

fn check(stop: &mpsc::Receiver<()>) -> io::Result<()> {
    if stop_requested(stop) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn stamp(path: &Path, metadata: fs::Metadata, stop: &mpsc::Receiver<()>) -> io::Result<Stamp> {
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
    fn snapshot(&mut self, stop: &mpsc::Receiver<()>) -> io::Result<HashMap<PathBuf, Stamp>> {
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
        stop: &mpsc::Receiver<()>,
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

pub(super) fn initialize(input: &Input, stop: &mpsc::Receiver<()>) -> io::Result<Arc<Entry>> {
    let mut poll = Poll {
        input: input.clone(),
        matcher: IgnoreMatcher::compile(&input.ignore)?,
        known: HashMap::new(),
    };
    poll.known = poll.snapshot(stop)?;
    check(stop)?;
    let subscribers = Arc::new(Mutex::new(Subscribers::default()));
    let updates = subscribers.clone();
    let worker = WatcherOwner::spawn(move |stop| {
        let mut interval = ACTIVE;
        while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(interval) {
            interval = match poll.scan(&stop, &updates) {
                Ok(true) => ACTIVE,
                Ok(false) => (interval * 2).min(IDLE),
                Err(error) => {
                    updates
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .fail(error);
                    break;
                }
            };
        }
    })?;
    Ok(Arc::new(Entry {
        subscribers,
        _watcher: Some(worker),
    }))
}
