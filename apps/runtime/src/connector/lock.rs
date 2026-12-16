use std::{
    collections::BTreeSet,
    fs::{File, OpenOptions, TryLockError},
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

static HELD: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();

fn held() -> &'static Mutex<BTreeSet<PathBuf>> {
    HELD.get_or_init(|| Mutex::new(BTreeSet::new()))
}

pub(super) enum Acquisition {
    Owned(Lease),
    Contended,
}

pub(super) struct Lease {
    key: PathBuf,
    file: File,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.file.unlock();
        if let Ok(mut set) = held().lock() {
            set.remove(&self.key);
        }
    }
}

pub(super) fn acquire(path: &Path) -> Result<Acquisition, ()> {
    let parent = path.parent().ok_or(())?;
    let name = path.file_name().ok_or(())?;
    std::fs::create_dir_all(parent).map_err(|_| ())?;
    if std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.file_type().is_symlink() || !metadata.is_file())
    {
        return Err(());
    }
    let key = std::fs::canonicalize(parent).map_err(|_| ())?.join(name);
    {
        let mut set = held().lock().map_err(|_| ())?;
        if !set.insert(key.clone()) {
            return Ok(Acquisition::Contended);
        }
    }
    let result = (|| {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).map_err(|_| ())?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(Acquisition::Contended),
            Err(_) => return Err(()),
        }
        file.set_len(0).map_err(|_| ())?;
        file.seek(SeekFrom::Start(0)).map_err(|_| ())?;
        write!(file, "{}", std::process::id()).map_err(|_| ())?;
        file.sync_data().map_err(|_| ())?;
        Ok(Acquisition::Owned(Lease {
            key: key.clone(),
            file,
        }))
    })();
    if !matches!(result, Ok(Acquisition::Owned(_)))
        && let Ok(mut set) = held().lock()
    {
        set.remove(&key);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_process_acquisition_is_exclusive_until_lease_drops() {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-connector-lock-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("remote-connector.lock");

        let first = match acquire(&path).unwrap() {
            Acquisition::Owned(lease) => lease,
            Acquisition::Contended => panic!("expected first acquisition to succeed"),
        };
        assert!(matches!(acquire(&path).unwrap(), Acquisition::Contended));
        drop(first);
        let second = match acquire(&path).unwrap() {
            Acquisition::Owned(lease) => lease,
            Acquisition::Contended => panic!("expected re-acquisition after drop to succeed"),
        };
        drop(second);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
