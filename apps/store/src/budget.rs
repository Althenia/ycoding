use redb::{BackendError, Database, StorageBackend, backends::FileBackend};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    ops::Bound,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(test)]
mod tests;

const DEFAULT_LIMIT: u64 = 64 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Budget {
    root: PathBuf,
    limit: u64,
}

#[derive(Debug)]
pub(crate) struct Backend {
    inner: FileBackend,
    file: File,
    budget: Budget,
    path: PathBuf,
    existing_only: bool,
    cached_len: AtomicU64,
}

#[derive(Debug)]
pub(crate) struct Exhausted;

impl std::fmt::Display for Exhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("canonical storage budget exhausted")
    }
}

impl std::error::Error for Exhausted {}

impl Budget {
    pub(crate) fn new(path: &Path, limit: u64) -> io::Result<Self> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let root = fs::canonicalize(parent.unwrap_or(Path::new(".")))?.join(name);
        Ok(Self { root, limit })
    }

    pub(crate) fn canonical(path: &Path) -> io::Result<Self> {
        Self::new(path, DEFAULT_LIMIT)
    }

    pub(crate) fn for_store(path: &Path) -> io::Result<Self> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(stage) = parent {
            let name = path.file_name().and_then(|name| name.to_str());
            let extension = stage.extension().and_then(|ext| ext.to_str());
            if (extension == Some("bun-import-v1") && name == Some("candidate.redb"))
                || (extension == Some("erasure")
                    && name.is_some_and(|name| {
                        name.starts_with("candidate-") && name.ends_with(".redb")
                    }))
            {
                let root = stage.with_extension("");
                return Self::canonical(&root);
            }
        }
        Self::canonical(path)
    }

    #[cfg(test)]
    pub(crate) fn used(&self) -> io::Result<u64> {
        let _lock = self.lock()?;
        self.used_locked()
    }

    pub(crate) fn admit(&self) -> io::Result<()> {
        self.with_growth(0, || Ok(()))
    }

    pub(crate) fn with_growth<T>(
        &self,
        additional: u64,
        operation: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let _lock = self.lock()?;
        self.check_growth(additional)?;
        operation()
    }

    pub(crate) fn publish<T>(&self, operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let _lock = self.lock()?;
        operation()
    }

    pub(crate) fn open(
        &self,
        path: &Path,
        builder: &redb::Builder,
    ) -> Result<Database, crate::Error> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(redb::DatabaseError::from)?;
        let mut backend = Backend::new(self.clone(), path, file)?;
        backend.existing_only = true;
        Ok(builder.create_with_backend(backend)?)
    }

    fn lock(&self) -> io::Result<File> {
        self.lock_file(".storage-budget.lock")
    }

    pub(crate) fn lock_file(&self, suffix: &str) -> io::Result<File> {
        self.acquire(suffix, File::lock)?
            .ok_or_else(|| io::ErrorKind::WouldBlock.into())
    }

    #[cfg(unix)]
    pub(crate) fn try_lock_file(&self, suffix: &str) -> io::Result<Option<File>> {
        self.acquire(suffix, |file| match file.try_lock() {
            Ok(()) => Ok(()),
            Err(fs::TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
            Err(fs::TryLockError::Error(error)) => Err(error),
        })
    }

    fn acquire(
        &self,
        suffix: &str,
        lock: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<Option<File>> {
        let mut name = self.root.as_os_str().to_owned();
        name.push(suffix);
        let path = PathBuf::from(name);
        let mut opts = OpenOptions::new();
        opts.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => opts.open(&path)?,
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match opts.clone().create_new(true).open(&path) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        if !fs::symlink_metadata(&path)?.is_file() {
                            return Err(io::ErrorKind::InvalidData.into());
                        }
                        opts.open(&path)?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        check_identity(&path, &file)?;
        match lock(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(error),
        }
        if check_identity(&path, &file)?.len() != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(file))
    }

    fn check_growth(&self, additional: u64) -> io::Result<()> {
        if self
            .used_locked()?
            .checked_add(additional)
            .is_none_or(|bytes| bytes > self.limit)
        {
            Err(io::Error::other(Exhausted))
        } else {
            Ok(())
        }
    }

    fn used_locked(&self) -> io::Result<u64> {
        let parent = self.root.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let primary = match fs::symlink_metadata(&self.root) {
            Ok(metadata) if metadata.is_file() => metadata.len(),
            Ok(_) => 0,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        let mut total = 0_u64;
        let mut successor = 0_u64;
        let mut inodes = std::collections::HashSet::new();
        let mut directories = vec![(parent.to_owned(), true, false)];
        while let Some((directory, top, recovery)) = directories.pop() {
            let entries = match fs::read_dir(directory) {
                Ok(entries) => entries,
                Err(error) if !top && error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                let path = entry.path();
                if top && !self.contains(&path) {
                    continue;
                }
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if metadata.is_dir() && top && is_stage(&path, &self.root) {
                    let recovery = is_recovery_stage(&path, &self.root);
                    directories.push((path, false, recovery));
                } else if metadata.is_dir() && top && path == crate::backup::marker(&self.root) {
                    continue;
                } else if metadata.is_file() {
                    let id = match identity(&path, None, &metadata) {
                        Ok(id) => id,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    if !inodes.insert(id) {
                        continue;
                    }
                    if recovery && entry.file_name() == RECOVERY_STAGE_FILE {
                        successor = successor.max(metadata.len());
                    }
                    total = total
                        .checked_add(metadata.len())
                        .ok_or_else(|| io::Error::other(Exhausted))?;
                } else {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
        Ok(total - primary.min(successor))
    }

    pub(crate) fn create_store_file(&self, path: &Path) -> Result<File, crate::Error> {
        // Backup publication and primary initialization must agree on whether
        // a missing primary already has a store family.
        let _lock = self.lock()?;
        if !path.try_exists()? && *self == Self::canonical(path)? {
            let parent = self
                .root
                .parent()
                .ok_or(io::Error::from(io::ErrorKind::InvalidInput))?;
            for entry in fs::read_dir(parent)? {
                if self.contains(&entry?.path()) {
                    return Err(crate::Error::Rejected(
                        "primary store is missing but backup or recovery files exist",
                    ));
                }
            }
        }
        self.check_growth(0)?;
        Ok(OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?)
    }

    fn contains(&self, path: &Path) -> bool {
        let (Some(root), Some(name)) = (self.root.file_name(), path.file_name()) else {
            return false;
        };
        path.parent() == self.root.parent()
            && name
                .as_encoded_bytes()
                .strip_prefix(root.as_encoded_bytes())
                .is_some_and(|suffix| {
                    suffix.is_empty()
                        || suffix.starts_with(b".pre-prune-backup")
                        || suffix.starts_with(b".pre-upgrade-backup")
                        || is_versioned_upgrade_backup(suffix)
                        || suffix.starts_with(b".tmp-")
                        || suffix == b".bun-import-v1"
                        || suffix == b".erasure"
                })
    }

    fn check_file(&self, path: &Path, file: &File) -> io::Result<PathBuf> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let path = fs::canonicalize(parent.unwrap_or(Path::new(".")))?.join(name);
        let contained = self.contains(&path)
            || path
                .parent()
                .is_some_and(|parent| self.contains(parent) && is_stage(parent, &self.root));
        if !contained {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        check_identity(&path, file)?;
        Ok(path)
    }
}

fn is_versioned_upgrade_backup(suffix: &[u8]) -> bool {
    suffix.strip_prefix(b".pre-upgrade-v").is_some_and(|rest| {
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        digits > 0 && rest[digits..].starts_with(b"-backup")
    })
}

pub(crate) const RECOVERY_STAGE_FILE: &str = "recovered.redb";

fn is_recovery_stage(path: &Path, root: &Path) -> bool {
    let (Some(root), Some(name)) = (root.file_name(), path.file_name()) else {
        return false;
    };
    name.as_encoded_bytes()
        .strip_prefix(root.as_encoded_bytes())
        .is_some_and(|suffix| suffix.starts_with(b".tmp-"))
}

fn is_stage(path: &Path, root: &Path) -> bool {
    let (Some(root), Some(name)) = (root.file_name(), path.file_name()) else {
        return false;
    };
    name.as_encoded_bytes()
        .strip_prefix(root.as_encoded_bytes())
        .is_some_and(|suffix| {
            suffix == b".bun-import-v1"
                || suffix == b".erasure"
                || suffix.starts_with(b".tmp-")
                || suffix.starts_with(b".pre-prune-backup.tmp-")
        })
}

pub(crate) fn check_identity(path: &Path, file: &File) -> io::Result<Metadata> {
    let path_metadata = fs::symlink_metadata(path)?;
    let file_metadata = file.metadata()?;
    if path_metadata.is_file()
        && file_metadata.is_file()
        && identity(path, None, &path_metadata)? == identity(path, Some(file), &file_metadata)?
    {
        Ok(file_metadata)
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

#[cfg(unix)]
fn identity(_: &Path, _: Option<&File>, metadata: &Metadata) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn identity(path: &Path, file: Option<&File>, _: &Metadata) -> io::Result<(u64, [u8; 16])> {
    use std::{
        ffi::c_void,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };

    const FILE_ID_INFO_CLASS: i32 = 18;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    #[repr(C)]
    #[derive(Default)]
    struct FileIdInfo {
        volume: u64,
        id: [u8; 16],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut c_void,
            class: i32,
            info: *mut c_void,
            bytes: u32,
        ) -> i32;
    }

    let opened;
    let file = match file {
        Some(file) => file,
        None => {
            opened = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            if !opened.metadata()?.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            &opened
        }
    };
    let mut info = FileIdInfo::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of::<FileIdInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((info.volume, info.id))
}

impl Backend {
    pub(crate) fn new(budget: Budget, path: &Path, file: File) -> io::Result<Self> {
        let path = budget.check_file(path, &file)?;
        let len = file.metadata()?.len();
        let inner = FileBackend::new(file.try_clone()?);
        Ok(Self {
            inner,
            file,
            budget,
            path,
            existing_only: false,
            cached_len: AtomicU64::new(len),
        })
    }

    fn change(
        &self,
        end: u64,
        exact: bool,
        operation: impl FnOnce() -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
        let _lock = self.budget.lock()?;
        let current = match check_identity(&self.path, &self.file) {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                self.cached_len.store(0, Ordering::Release);
                return Err(error.into());
            }
        };
        if end > current {
            self.budget.check_growth(end - current)?;
        }
        if exact && end < current {
            self.cached_len.fetch_min(end, Ordering::AcqRel);
        }
        operation()?;
        let updated = if exact { end } else { current.max(end) };
        self.cached_len.store(updated, Ordering::Release);
        Ok(())
    }
}

impl StorageBackend for Backend {
    fn len(&self) -> Result<u64, BackendError> {
        let len = self.inner.len()?;
        if self.existing_only && len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "existing redb database is empty",
            )
            .into());
        }
        Ok(len)
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
        self.inner.read(offset, out)
    }

    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        self.change(len, true, || self.inner.set_len(len))
    }

    fn sync_data(&self) -> Result<(), BackendError> {
        self.inner.sync_data()
    }

    fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
        if data.is_empty() {
            return self.inner.write(offset, data);
        }
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(io::Error::from(io::ErrorKind::InvalidInput))?;
        if end <= self.cached_len.load(Ordering::Acquire) {
            return self.inner.write(offset, data);
        }
        self.change(end, false, || self.inner.write(offset, data))
    }

    fn close(&self) -> Result<(), BackendError> {
        self.inner.close()
    }

    fn try_lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<bool, BackendError> {
        self.inner.try_lock_range(start, end)
    }

    fn try_lock_shared_range(
        &self,
        start: Bound<u64>,
        end: Bound<u64>,
    ) -> Result<bool, BackendError> {
        self.inner.try_lock_shared_range(start, end)
    }

    fn lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<(), BackendError> {
        self.inner.lock_range(start, end)
    }

    fn lock_shared_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<(), BackendError> {
        self.inner.lock_shared_range(start, end)
    }

    fn unlock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<(), BackendError> {
        self.inner.unlock_range(start, end)
    }

    fn query_lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<bool, BackendError> {
        self.inner.query_lock_range(start, end)
    }
}

#[cfg(test)]
mod fast_path_tests {
    use super::*;

    #[test]
    fn inplace_write_skips_budget_lock_and_extending_write_enforces_budget() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "storage-bounds-fast-path-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("core.redb");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let budget = Budget::new(&path, 2048).unwrap();
        let backend = Backend::new(budget.clone(), &path, file).unwrap();
        backend.set_len(1024).unwrap();

        let held_lock = budget.lock().unwrap();
        backend.write(16, b"inplace-fast").unwrap();
        drop(held_lock);

        let mut out = [0_u8; 12];
        backend.read(16, &mut out).unwrap();
        assert_eq!(&out, b"inplace-fast");

        backend.write(1024, &[7_u8; 1024]).unwrap();
        assert_eq!(backend.len().unwrap(), 2048);

        let error = backend.write(2048, &[1]).unwrap_err();
        assert!(matches!(
            crate::Error::from(error),
            crate::Error::StorageBudgetExceeded
        ));

        backend.set_len(512).unwrap();
        let error = backend.write(2048, &[1]).unwrap_err();
        assert!(matches!(
            crate::Error::from(error),
            crate::Error::StorageBudgetExceeded
        ));

        drop(backend);
        fs::remove_dir_all(dir).unwrap();
    }
}
