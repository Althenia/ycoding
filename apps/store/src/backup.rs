use crate::budget::{Backend, Budget};
use crate::{Catalog, Error, Metadata, Snapshot, catalog::definition, metadata::inspect};
use redb::{
    Database, DatabaseError, ReadOnlyDatabase, ReadTransaction, ReadableDatabase, ReadableTable,
    StorageBackend, backends::FileBackend,
};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    ops::Bound,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub const HEADROOM_BYTES: u64 = 1024 * 1024 * 1024;
const BYTE_BUDGET: usize = 4 * 1024 * 1024;
const COPY_BATCH_ROWS: usize = 1024;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const NOTICE_INTERVAL: i64 = 60 * 60 * 1000;

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Blocked { notice: Option<String> },
}

pub(crate) struct State {
    path: Option<PathBuf>,
    verified: bool,
    notified: Option<i64>,
}

pub fn path(database: &Path) -> PathBuf {
    suffix(database, ".pre-prune-backup")
}

pub fn marker(database: &Path) -> PathBuf {
    suffix(&path(database), ".complete")
}

pub fn upgrade_path(database: &Path) -> PathBuf {
    suffix(database, ".pre-upgrade-backup")
}

pub(crate) fn catalog_upgrade_path(database: &Path, version: u64) -> PathBuf {
    suffix(database, &format!(".pre-upgrade-v{version}-backup"))
}

pub(crate) fn coverage_upgrade_path(database: &Path) -> PathBuf {
    suffix(database, ".pre-upgrade-v14-backup-usage")
}

#[cfg(unix)]
const RECOVERY_LEASE: &str = ".storage-recovery.lock";
#[cfg(unix)]
const RECOVERY_OWNER: &[u8] = b"ycoding-redb-recovery\x01";

pub(crate) fn recover<T>(
    database: &Path,
    budget: &Budget,
    prepare: impl FnOnce(&Path) -> Result<T, Error>,
) -> Result<T, Error> {
    #[cfg(unix)]
    let _owner = Budget::canonical(database)?.lock_file(RECOVERY_LEASE)?;
    if !std::fs::symlink_metadata(database)?.is_file() {
        return Err(Error::Rejected("recovery source is not a regular file"));
    }
    let mut source = OpenOptions::new().read(true).write(true).open(database)?;
    let locked = FileBackend::new(source.try_clone()?);
    if !locked
        .try_lock_range(Bound::Unbounded, Bound::Unbounded)
        .map_err(DatabaseError::from)?
    {
        return Err(DatabaseError::DatabaseAlreadyOpen.into());
    }
    let directory = temporary(database);
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&directory)?;
    let staged = directory.join(crate::budget::RECOVERY_STAGE_FILE);
    #[cfg(unix)]
    let marker = directory.join(".owned");
    let result = (|| -> Result<T, Error> {
        #[cfg(unix)]
        {
            let mut owner = open_private(&marker)?;
            budget.publish(|| {
                owner.write_all(RECOVERY_OWNER)?;
                owner.sync_all()
            })?;
            sync_parent(&marker)?;
            sync_parent(&directory)?;
        }
        let bytes = source.metadata()?.len();
        budget.publish(|| stage_recovery(&mut source, &staged, bytes))?;
        let outcome = prepare(&staged)?;
        sync_staged_file(&staged)?;
        budget.publish(|| {
            crate::budget::check_identity(database, &source)?;
            std::fs::rename(&staged, database)?;
            drop(locked);
            drop(source);
            Ok(())
        })?;
        Ok(outcome)
    })();
    let stage_empty = result.is_ok()
        || match std::fs::remove_file(staged) {
            Ok(()) => true,
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
    if stage_empty {
        #[cfg(unix)]
        let _ = std::fs::remove_file(marker);
        let _ = std::fs::remove_dir(directory);
    }
    let outcome = result?;
    sync_parent(database)?;
    Ok(outcome)
}

#[cfg(unix)]
pub(crate) fn reclaim_recovery_stages(database: &Path, budget: &Budget) -> Result<(), Error> {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    let parent = fs::canonicalize(
        database
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?;
    let name = database
        .file_name()
        .ok_or(Error::Rejected("database filename missing"))?;
    let database = parent.join(name);
    let original = fs::symlink_metadata(&database)?;
    let directory = fs::symlink_metadata(&parent)?;
    if !original.is_file()
        || !directory.is_dir()
        || directory.uid() != original.uid()
        || directory.mode() & 0o022 != 0
    {
        return Ok(());
    }
    reclaim_backup_temporaries(&parent, &database, name, &original, budget)?;
    let mut prefix = name.as_encoded_bytes().to_vec();
    prefix.extend(b".tmp-");
    let owned_name = |name: &std::ffi::OsStr| {
        let Some((pid, counter)) = name
            .as_encoded_bytes()
            .strip_prefix(prefix.as_slice())
            .and_then(|name| std::str::from_utf8(name).ok())
            .and_then(|name| name.split_once('-'))
        else {
            return false;
        };
        pid.parse::<u32>()
            .is_ok_and(|n| n > 0 && n.to_string() == pid)
            && counter
                .parse::<u64>()
                .is_ok_and(|n| n.to_string() == counter)
    };
    let eligible = |meta: &fs::Metadata| meta.uid() == original.uid() && meta.mode() & 0o077 == 0;
    let same = |a: &fs::Metadata, b: &fs::Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
    let mut entries = fs::read_dir(&parent)?;
    let mut lease = None;
    let mut removed = 0;
    for entry in &mut entries {
        let entry = entry?;
        if !owned_name(&entry.file_name()) {
            continue;
        }
        let stage = entry.path();
        let meta = match fs::symlink_metadata(&stage) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if !meta.is_dir() || !eligible(&meta) {
            continue;
        }
        if lease.is_none() {
            let Some(owner) = Budget::canonical(&database)?.try_lock_file(RECOVERY_LEASE)? else {
                return Ok(());
            };
            let source = OpenOptions::new().read(true).write(true).open(&database)?;
            if !same(&original, &source.metadata()?) {
                return Ok(());
            }
            let locked = FileBackend::new(source);
            if !locked
                .try_lock_range(Bound::Unbounded, Bound::Unbounded)
                .map_err(DatabaseError::from)?
            {
                return Ok(());
            }
            lease = Some((owner, locked));
        }
        let unlinked = budget.publish(|| {
            let current = fs::symlink_metadata(&stage)?;
            if !same(&original, &fs::symlink_metadata(&database)?)
                || !same(&directory, &fs::symlink_metadata(&parent)?)
                || !same(&meta, &current)
                || !current.is_dir()
                || !eligible(&current)
            {
                return Ok(false);
            }
            let mut has_marker = false;
            let mut recovered = None;
            for member in fs::read_dir(&stage)? {
                let member = member?;
                let file = fs::symlink_metadata(member.path())?;
                if !file.is_file() || file.nlink() != 1 || !eligible(&file) {
                    return Ok(false);
                }
                match member.file_name().to_str() {
                    Some(".owned") if file.len() == RECOVERY_OWNER.len() as u64 => {
                        has_marker = true
                    }
                    Some(crate::budget::RECOVERY_STAGE_FILE) => recovered = Some(member.path()),
                    _ => return Ok(false),
                }
            }
            let marker = stage.join(".owned");
            if !has_marker {
                return Ok(false);
            }
            let mut bytes = [0_u8; RECOVERY_OWNER.len()];
            File::open(&marker)?.read_exact(&mut bytes)?;
            if bytes.as_slice() != RECOVERY_OWNER {
                return Ok(false);
            }
            if let Some(recovered) = recovered {
                fs::remove_file(recovered)?;
            }
            fs::remove_file(marker)?;
            fs::remove_dir(&stage)?;
            Ok(true)
        });
        match unlinked {
            Ok(true) => {
                removed += 1;
                if removed == 64 {
                    break;
                }
            }
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if removed > 0 {
        sync_parent(&database)?;
    }
    Ok(())
}

// Backup and marker staging files are named `<target>.tmp-<pid>-<counter>` and are
// written only by their owning process, so a dead owner proves abandonment.
#[cfg(unix)]
fn reclaim_backup_temporaries(
    parent: &Path,
    database: &Path,
    name: &std::ffi::OsStr,
    original: &std::fs::Metadata,
    budget: &Budget,
) -> Result<(), Error> {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    let same = |a: &fs::Metadata, b: &fs::Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
    let mut removed = 0_usize;
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let Some(pid) = backup_temporary_owner(name, &entry.file_name()) else {
            continue;
        };
        if process_alive(pid) {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if !meta.is_file() || meta.uid() != original.uid() || meta.mode() & 0o077 != 0 {
            continue;
        }
        let unlinked = budget.publish(|| {
            let current = fs::symlink_metadata(&path)?;
            if !same(&meta, &current)
                || !same(original, &fs::symlink_metadata(database)?)
                || process_alive(pid)
            {
                return Ok(false);
            }
            fs::remove_file(&path)?;
            Ok(true)
        });
        match unlinked {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if removed > 0 {
        sync_parent(database)?;
    }
    Ok(())
}

#[cfg(unix)]
fn backup_temporary_owner(database: &std::ffi::OsStr, name: &std::ffi::OsStr) -> Option<u32> {
    let suffix = name
        .as_encoded_bytes()
        .strip_prefix(database.as_encoded_bytes())?;
    let (target, owner) = std::str::from_utf8(suffix).ok()?.rsplit_once(".tmp-")?;
    if !(target.starts_with(".pre-prune-backup") || target.starts_with(".pre-upgrade"))
        || target.contains(".tmp-")
    {
        return None;
    }
    let (pid, counter) = owner.split_once('-')?;
    counter
        .parse::<u64>()
        .ok()
        .filter(|n| n.to_string() == counter)?;
    pid.parse::<u32>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == pid)
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const ESRCH: i32 = 3;
    if pid == std::process::id() {
        return true;
    }
    let Ok(pid) = i32::try_from(pid) else {
        return true;
    };
    if unsafe { kill(pid, 0) } == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() != Some(ESRCH)
}

fn stage_recovery(source: &mut File, staged: &Path, bytes: u64) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    if clone_recovery(source, staged)? {
        return Ok(());
    }
    io::copy(&mut source.take(bytes), &mut open_private(staged)?)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_recovery(source: &File, staged: &Path) -> io::Result<bool> {
    use std::{
        ffi::{CString, c_char, c_int},
        os::{
            fd::AsRawFd,
            unix::{ffi::OsStrExt, fs::PermissionsExt},
        },
    };

    unsafe extern "C" {
        fn fclonefileat(srcfd: c_int, dst_dirfd: c_int, dst: *const c_char, flags: u32) -> c_int;
    }
    const CLONE_NOOWNERCOPY: u32 = 0x0002;

    let (Some(parent), Some(name)) = (staged.parent(), staged.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let parent = File::open(parent)?;
    let name = CString::new(name.as_bytes())?;
    if unsafe {
        fclonefileat(
            source.as_raw_fd(),
            parent.as_raw_fd(),
            name.as_ptr(),
            CLONE_NOOWNERCOPY,
        )
    } == 0
    {
        std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o600))?;
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.kind() {
        io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices => Ok(false),
        _ => Err(error),
    }
}

pub(crate) fn preserve(
    source: &ReadTransaction,
    source_path: &Path,
    target: &Path,
    catalog: Catalog,
    metadata: &Metadata,
    free_bytes: &dyn Fn(&Path) -> Result<u64, Error>,
    budget: &Budget,
) -> Result<(), Error> {
    if target.try_exists()? {
        return proven(source, target, catalog, metadata);
    }
    let mut source_file = File::open(source_path)?;
    let locked = FileBackend::new(source_file.try_clone()?);
    if !locked
        .try_lock_shared_range(Bound::Unbounded, Bound::Unbounded)
        .map_err(DatabaseError::from)?
    {
        return Err(DatabaseError::DatabaseAlreadyOpen.into());
    }
    let bytes = source_file.metadata()?.len();
    let required = bytes.saturating_add(HEADROOM_BYTES);
    let available = free_bytes(
        target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )?;
    if available < required {
        return Err(Error::Domain {
            kind: "backup_space",
            message: "pre-upgrade copy requires database size plus 1 GiB of free space",
        });
    }
    let temporary = temporary(target);
    let result = (|| {
        #[cfg(target_os = "macos")]
        let cloned = budget.with_growth(bytes, || clone_recovery(&source_file, &temporary))?;
        #[cfg(not(target_os = "macos"))]
        let cloned = false;
        if !cloned {
            copy_reserved(&mut source_file, &temporary, bytes, budget)?;
        }
        let copied = open_copy(&temporary)?;
        let read = copied.begin_read()?;
        if inspect(&read, catalog)? != *metadata {
            return Err(Error::Rejected("pre-upgrade copy identity mismatch"));
        }
        drop(read);
        drop(copied);
        sync_staged_file(&temporary)?;
        publish_link(budget, &temporary, target)?;
        sync_parent(target)
    })();
    drop(locked);
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

pub(crate) fn proven(
    source: &ReadTransaction,
    copy: &Path,
    catalog: Catalog,
    metadata: &Metadata,
) -> Result<(), Error> {
    let database = open_copy(copy)?;
    let read = database.begin_read()?;
    if inspect(&read, catalog)? != *metadata {
        return Err(Error::Rejected("pre-upgrade copy identity mismatch"));
    }
    same_rows(source, &read, catalog)
}

pub(crate) fn open_copy(copy: &Path) -> Result<ReadOnlyDatabase, Error> {
    if !std::fs::symlink_metadata(copy)?.is_file() {
        return Err(Error::Rejected("pre-upgrade copy is not a regular file"));
    }
    Ok(Database::builder()
        .set_cache_size(CACHE_BYTES)
        .open_read_only(copy)?)
}

pub(crate) fn sealed(database: &Path, metadata: &Metadata) -> Result<Option<bool>, Error> {
    let completion = marker(database);
    if !completion.try_exists()? {
        return Ok(None);
    }
    if !std::fs::symlink_metadata(&completion)?.is_file() {
        return Ok(Some(false));
    }
    let expected = seal(metadata, std::fs::metadata(path(database))?.len());
    let file = File::open(completion)?;
    if file.metadata()?.len() != expected.len() as u64 {
        return Ok(Some(false));
    }
    let mut actual = Vec::with_capacity(expected.len() + 1);
    file.take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    Ok(Some(actual == expected))
}

pub(crate) fn reseal(
    database: &Path,
    catalog: Catalog,
    metadata: &Metadata,
    budget: &Budget,
) -> Result<(), Error> {
    verify(&path(database), catalog, metadata, budget, None)?;
    let completion = marker(database);
    let expected = seal(metadata, std::fs::metadata(path(database))?.len());
    let temporary = temporary(&completion);
    let file = private_file(&temporary)?;
    let result = (|| {
        write_marker(budget, file, &expected)?;
        budget.publish(|| std::fs::rename(&temporary, &completion))?;
        sync_parent(&completion)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

pub(crate) fn seal_first_backup(
    database: &Path,
    source: &ReadTransaction,
    catalog: Catalog,
    metadata: &Metadata,
    budget: &Budget,
) -> Result<(), Error> {
    let (bytes, _locked) = verify(&path(database), catalog, metadata, budget, Some(source))?;
    publish_marker(&marker(database), &seal(metadata, bytes), budget)
}

fn suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

impl State {
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            verified: false,
            notified: None,
        }
    }

    pub(crate) fn prepare(
        &mut self,
        now: i64,
        free_bytes: impl FnOnce(&Path) -> Result<u64, Error>,
        catalog: Catalog,
        metadata: &Metadata,
        snapshot: impl FnOnce() -> Result<Snapshot, Error>,
    ) -> Result<Status, Error> {
        let Some(source) = &self.path else {
            return Ok(Status::Ready);
        };
        let target = path(source);
        let completion = marker(source);
        let result = (|| {
            let budget = Budget::for_store(source)?;
            if target.try_exists()? {
                if !completion.try_exists()? {
                    let snapshot = snapshot()?;
                    let (bytes, _locked) =
                        verify(&target, catalog, metadata, &budget, Some(&snapshot.read))?;
                    drop(snapshot);
                    publish_marker(&completion, &seal(metadata, bytes), &budget)?;
                    self.verified = true;
                    return Ok(());
                }
                if !std::fs::symlink_metadata(&target)?.is_file() {
                    return Err(Error::Rejected("backup is not a regular file"));
                }
                if !self.verified {
                    verify(&target, catalog, metadata, &budget, None)?;
                }
                let seal = seal(metadata, std::fs::metadata(&target)?.len());
                if !std::fs::symlink_metadata(&completion)?.is_file()
                    || std::fs::metadata(&completion)?.len() != seal.len() as u64
                    || std::fs::read(&completion)? != seal
                {
                    return Err(Error::Rejected("backup completion marker mismatch"));
                }
                self.verified = true;
                return Ok(());
            }
            if completion.try_exists()? {
                return Err(Error::Rejected("completed backup is missing"));
            }
            let required = std::fs::metadata(source)?
                .len()
                .saturating_add(HEADROOM_BYTES);
            let available = free_bytes(
                source
                    .parent()
                    .ok_or(Error::Rejected("database directory missing"))?,
            )?;
            if available < required {
                return Err(Error::Domain {
                    kind: "backup_space",
                    message: "pre-prune backup requires database size plus 1 GiB of free space",
                });
            }
            let temporary = temporary(&target);
            let file = private_file(&temporary)?;
            let result = (|| {
                let snapshot = snapshot()?;
                copy(&snapshot.read, &temporary, file, catalog, metadata, &budget)?;
                drop(snapshot);
                sync_staged_file(&temporary)?;
                publish_link(&budget, &temporary, &target)?;
                sync_parent(&target)?;
                publish_marker(
                    &completion,
                    &seal(metadata, std::fs::metadata(&target)?.len()),
                    &budget,
                )?;
                self.verified = true;
                Ok(())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(&temporary);
            }
            result
        })();
        match result {
            Ok(()) => Ok(Status::Ready),
            Err(error) => {
                self.verified = false;
                let notify = self
                    .notified
                    .is_none_or(|previous| now.saturating_sub(previous) >= NOTICE_INTERVAL);
                if notify {
                    self.notified = Some(now);
                }
                Ok(Status::Blocked {
                    notice: notify.then(|| error.to_string()),
                })
            }
        }
    }
}

fn temporary(target: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    suffix(
        target,
        &format!(
            ".tmp-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ),
    )
}

fn seal(metadata: &Metadata, bytes: u64) -> Vec<u8> {
    let mut seal = b"ycoding-pre-prune-backup\x01".to_vec();
    seal.extend_from_slice(&metadata.database_identity);
    seal.extend_from_slice(&metadata.generation.to_be_bytes());
    seal.extend_from_slice(&bytes.to_be_bytes());
    seal
}

fn publish_marker(target: &Path, bytes: &[u8], budget: &Budget) -> Result<(), Error> {
    let temporary = temporary(target);
    let file = private_file(&temporary)?;
    let result = (|| {
        write_marker(budget, file, bytes)?;
        publish_link(budget, &temporary, target)?;
        sync_parent(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

pub(crate) fn private_file(path: &Path) -> Result<File, Error> {
    Ok(open_private(path)?)
}

fn open_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn write_marker(budget: &Budget, mut file: File, bytes: &[u8]) -> io::Result<()> {
    budget.with_growth(bytes.len() as u64, || {
        file.write_all(bytes)?;
        file.sync_all()
    })
}

fn sync_staged_file(path: &Path) -> io::Result<()> {
    // Windows requires write access when flushing a file before publication.
    OpenOptions::new().write(true).open(path)?.sync_all()
}

fn publish_link(budget: &Budget, source: &Path, target: &Path) -> io::Result<()> {
    budget.publish(|| {
        std::fs::hard_link(source, target)?;
        std::fs::remove_file(source)
    })
}

pub(crate) fn sync_parent(path: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    File::open(
        path.parent()
            .ok_or(Error::Rejected("backup directory missing"))?,
    )?
    .sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn verify(
    path: &Path,
    catalog: Catalog,
    metadata: &Metadata,
    budget: &Budget,
    source_rows: Option<&ReadTransaction>,
) -> Result<(u64, FileBackend), Error> {
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(Error::Rejected("backup is not a regular file"));
    }
    let mut source = File::open(path)?;
    let locked = FileBackend::new(source.try_clone()?);
    if !locked
        .try_lock_shared_range(Bound::Unbounded, Bound::Unbounded)
        .map_err(DatabaseError::from)?
    {
        return Err(DatabaseError::DatabaseAlreadyOpen.into());
    }
    let temporary = temporary(path);
    let result = (|| -> Result<u64, Error> {
        let bytes = source.metadata()?.len();
        #[cfg(target_os = "macos")]
        let cloned = budget.with_growth(bytes, || clone_recovery(&source, &temporary))?;
        #[cfg(not(target_os = "macos"))]
        let cloned = false;
        if !cloned {
            copy_reserved(&mut source, &temporary, bytes, budget)?;
        }
        let candidate = budget.open(
            &temporary,
            Database::builder()
                .set_cache_size(CACHE_BYTES)
                .set_repair_callback(redb::RepairSession::abort),
        )?;
        let candidate = verify_candidate(candidate, catalog, metadata)?;
        let read = candidate.begin_read()?;
        let target = crate::native::catalog(crate::native::DatabaseKind::Core);
        if catalog.version == target.version && catalog.tables() == target.tables() {
            crate::upgrade::decimal::validate_current_decimal(&read)?;
            if crate::usage_cells::rebuilding(&read)? {
                return Err(Error::Rejected(
                    "pre-prune backup contains an unfinished Usage rebuild",
                ));
            }
        }
        if let Some(source_rows) = source_rows {
            same_rows(source_rows, &read, catalog)?;
        }
        Ok(bytes)
    })();
    let cleanup = std::fs::remove_file(&temporary);
    let bytes = result?;
    cleanup?;
    Ok((bytes, locked))
}

fn copy_reserved(
    source: &mut impl Read,
    temporary: &Path,
    bytes: u64,
    budget: &Budget,
) -> Result<(), Error> {
    let mut file = private_file(temporary)?;
    budget.with_growth(bytes, || file.set_len(bytes))?;
    let copied = io::copy(&mut Read::by_ref(source).take(bytes), &mut file)?;
    if copied != bytes {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok(())
}

fn verify_candidate(
    mut database: Database,
    catalog: Catalog,
    metadata: &Metadata,
) -> Result<Database, Error> {
    if !database.check_integrity()? {
        return Err(Error::Rejected("pre-prune backup integrity mismatch"));
    }
    if inspect(&database.begin_read()?, catalog)? != *metadata {
        return Err(Error::Rejected("pre-prune backup identity mismatch"));
    }
    Ok(database)
}

fn exceeds_byte_budget(count: usize, bytes: usize, size: usize) -> bool {
    count > 0 && bytes + size > BYTE_BUDGET
}

fn copy(
    source: &ReadTransaction,
    path: &Path,
    file: File,
    catalog: Catalog,
    metadata: &Metadata,
    budget: &Budget,
) -> Result<(), Error> {
    let database = Database::builder()
        .set_cache_size(CACHE_BYTES)
        .create_with_backend(Backend::new(budget.clone(), path, file)?)?;
    for name in catalog.names() {
        let table = source.open_table(definition(name))?;
        let mut rows = table.iter()?;
        let mut pending = rows.next().transpose()?;
        loop {
            let mut transaction = database.begin_write()?;
            transaction.set_durability(redb::Durability::None)?;
            {
                let mut target = transaction.open_table(definition(name))?;
                let mut bytes = 0;
                let mut count = 0;
                while let Some((key, value)) = pending.take() {
                    let size = key.value().len().saturating_add(value.value().len());
                    if exceeds_byte_budget(count, bytes, size) {
                        pending = Some((key, value));
                        break;
                    }
                    target.insert(key.value(), value.value())?;
                    bytes += size;
                    count += 1;
                    pending = rows.next().transpose()?;
                    if count == COPY_BATCH_ROWS {
                        break;
                    }
                }
            }
            transaction
                .commit()
                .map_err(crate::metadata::commit_error)?;
            if pending.is_none() {
                break;
            }
            std::thread::yield_now();
        }
    }
    let mut final_tx = database.begin_write()?;
    final_tx.set_durability(redb::Durability::Immediate)?;
    final_tx.set_quick_repair(true);
    final_tx.commit().map_err(crate::metadata::commit_error)?;
    database.close()?;
    let candidate = budget.open(path, Database::builder().set_cache_size(CACHE_BYTES))?;
    let candidate = verify_candidate(candidate, catalog, metadata)?;
    same_rows(source, &candidate.begin_read()?, catalog)
}

pub(crate) fn same_rows(
    source: &ReadTransaction,
    target: &ReadTransaction,
    catalog: Catalog,
) -> Result<(), Error> {
    for name in catalog.names() {
        let source = source.open_table(definition(name))?;
        let target = target.open_table(definition(name))?;
        let mut source = source.iter()?;
        let mut target = target.iter()?;
        loop {
            match (source.next().transpose()?, target.next().transpose()?) {
                (None, None) => break,
                (Some((a, b)), Some((c, d)))
                    if a.value() == c.value() && b.value() == d.value() => {}
                _ => return Err(Error::Rejected("pre-prune backup row mismatch")),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{BYTE_BUDGET, Budget, copy, exceeds_byte_budget, private_file, recover};
    use crate::{
        Catalog, Metadata, Options, Store, TableDeclaration,
        resources::{Kv, KvTable},
        session::Document,
    };
    use std::{
        io::Write,
        ops::Bound,
        sync::{Arc, Barrier},
    };
    use ycoding_schema::JsonValue;

    #[test]
    fn byte_budget_admits_a_row_that_reaches_exactly_the_limit() {
        assert!(!exceeds_byte_budget(1, BYTE_BUDGET - 10, 10));
        assert!(!exceeds_byte_budget(99, 0, BYTE_BUDGET));
    }

    #[test]
    fn byte_budget_defers_a_row_one_byte_past_the_limit() {
        assert!(exceeds_byte_budget(1, BYTE_BUDGET - 10, 11));
        assert!(exceeds_byte_budget(99, BYTE_BUDGET, 1));
    }

    #[test]
    fn byte_budget_always_admits_the_first_row_even_when_oversized() {
        assert!(!exceeds_byte_budget(0, 0, BYTE_BUDGET + 1));
        assert!(!exceeds_byte_budget(0, 0, usize::MAX));
    }

    #[test]
    fn recovery_stage_is_charged_as_the_database_successor() {
        let dir =
            std::env::temp_dir().join(format!("storage-bounds-recovery-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("core.redb");
        let data = [61_u8; 8192];
        std::fs::write(&path, data).unwrap();
        #[cfg(unix)]
        let marker_bytes = super::RECOVERY_OWNER.len() as u64;
        #[cfg(not(unix))]
        let marker_bytes = 0;
        let bytes = data.len() as u64;
        for limit in [bytes - 1, bytes + marker_bytes] {
            let budget = Budget::new(&path, limit).unwrap();
            recover(&path, &budget, |staged| {
                assert_eq!(budget.used()?, bytes + marker_bytes);
                assert_eq!(std::fs::read(staged)?, data);
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(staged)?
                    .write_all(&[0; 4096])?;
                assert_eq!(budget.used()?, bytes + marker_bytes + 4096);
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(staged)?
                    .set_len(bytes)?;
                Ok(())
            })
            .unwrap();
            assert_eq!(budget.used().unwrap(), bytes);
            assert_eq!(std::fs::read(&path).unwrap(), data);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_database_larger_than_half_the_family_budget_recovers() {
        const CATALOG: Catalog = Catalog::new(1, &[TableDeclaration::of::<KvTable>()]);
        let dir =
            std::env::temp_dir().join(format!("storage-bounds-interrupted-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("core.redb");
        let store =
            Store::initialize(&path, Options::core(), CATALOG, Metadata::new([71; 16], 1)).unwrap();
        store
            .submit(|tx| {
                for index in 0..64 {
                    KvTable::put(
                        tx,
                        &Kv {
                            key: format!("key_{index:02}").into(),
                            value: Document::new(JsonValue::String("v".repeat(4096).into()))?,
                            time_created: 0,
                            time_updated: 0,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        store.shutdown().unwrap();
        {
            use std::io::{Read, Seek, SeekFrom};
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            let mut god = [0_u8; 1];
            file.seek(SeekFrom::Start(9)).unwrap();
            file.read_exact(&mut god).unwrap();
            file.seek(SeekFrom::Start(9)).unwrap();
            file.write_all(&[god[0] | 2]).unwrap();
            file.sync_all().unwrap();
        }
        assert!(matches!(
            redb::Database::builder().open_read_only(&path),
            Err(redb::DatabaseError::RepairAborted)
        ));
        let bytes = std::fs::metadata(&path).unwrap().len();
        let budget = Budget::new(&path, bytes + bytes / 2).unwrap();
        recover(&path, &budget, |staged| {
            drop(budget.open(staged, &redb::Database::builder())?);
            Ok(())
        })
        .unwrap();
        drop(redb::Database::builder().open_read_only(&path).unwrap());
        let restored = Store::open(&path, Options::core(), CATALOG).unwrap();
        assert_eq!(
            restored
                .snapshot()
                .unwrap()
                .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 1000)
                .unwrap()
                .len(),
            64
        );
        restored.shutdown().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn snapshot_copy_preserves_rows_across_concurrent_writer_commits() {
        const CATALOG: Catalog = Catalog::new(1, &[TableDeclaration::of::<KvTable>()]);
        let metadata = Metadata::new([73; 16], 1);
        let store = Store::disposable(Options::core(), CATALOG, metadata.clone()).unwrap();
        store
            .submit(|tx| {
                for index in 0..230 {
                    KvTable::put(
                        tx,
                        &Kv {
                            key: format!("key_{index:03}").into(),
                            value: Document::new(JsonValue::String("a".repeat(12 * 1024).into()))?,
                            time_created: 0,
                            time_updated: 0,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        let expected = snapshot
            .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 1000)
            .unwrap();
        let dir =
            std::env::temp_dir().join(format!("storage-bounds-backup-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("backup.redb");
        let candidate = path.clone();
        let start = Arc::new(Barrier::new(2));
        let started = start.clone();
        let worker = std::thread::spawn(move || {
            started.wait();
            let budget = Budget::canonical(&candidate).unwrap();
            let file = private_file(&candidate).unwrap();
            copy(
                &snapshot.read,
                &candidate,
                file,
                CATALOG,
                &metadata,
                &budget,
            )
            .unwrap();
        });
        start.wait();
        store
            .submit(|tx| {
                KvTable::put(
                    tx,
                    &Kv {
                        key: "key_000".into(),
                        value: Document::new(JsonValue::String("changed".into()))?,
                        time_created: 0,
                        time_updated: 1,
                    },
                )?;
                tx.delete::<KvTable>(&crate::tuple_key(&[crate::KeyPart::String(
                    &"key_001".into(),
                )]))?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        worker.join().unwrap();
        let restored = Store::open(&path, Options::core(), CATALOG).unwrap();
        assert_eq!(
            restored
                .snapshot()
                .unwrap()
                .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 1000)
                .unwrap(),
            expected
        );
        assert_eq!(
            store
                .snapshot()
                .unwrap()
                .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 1000)
                .unwrap()
                .len(),
            229
        );
        restored.shutdown().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn verify_fallback_copy_releases_budget_lock_while_reserving_bytes() {
        use std::io::{self, Read};

        struct PausingReader {
            data: Vec<u8>,
            offset: usize,
            entered: Option<std::sync::mpsc::Sender<()>>,
            release: Option<std::sync::mpsc::Receiver<()>>,
        }

        impl Read for PausingReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if let Some(entered) = self.entered.take() {
                    entered.send(()).unwrap();
                }
                if let Some(release) = self.release.take() {
                    release
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .unwrap();
                }
                let remaining = &self.data[self.offset..];
                let n = remaining.len().min(buf.len());
                buf[..n].copy_from_slice(&remaining[..n]);
                self.offset += n;
                Ok(n)
            }
        }

        let dir =
            std::env::temp_dir().join(format!("storage-bounds-verify-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("core.redb");
        std::fs::write(&path, [0_u8; 4096]).unwrap();
        let temporary = dir.join("core.redb.pre-prune-backup.tmp-1-1");
        let payload = vec![0x5a_u8; 8192];
        let budget = Budget::new(&path, 4096 + payload.len() as u64).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let copy_budget = budget.clone();
        let copy_temp = temporary.clone();
        let copy_payload = payload.clone();
        let worker = std::thread::spawn(move || {
            let mut reader = PausingReader {
                data: copy_payload,
                offset: 0,
                entered: Some(entered_tx),
                release: Some(release_rx),
            };
            super::copy_reserved(&mut reader, &copy_temp, 8192, &copy_budget)
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        budget.admit().unwrap();
        assert_eq!(budget.used().unwrap(), 4096 + 8192);
        release_tx.send(()).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(std::fs::read(&temporary).unwrap(), payload);

        let over = dir.join("core.redb.pre-prune-backup.tmp-1-2");
        let mut cursor = io::Cursor::new(vec![1_u8; 64]);
        assert!(matches!(
            super::copy_reserved(&mut cursor, &over, 64, &budget),
            Err(crate::Error::StorageBudgetExceeded)
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn fresh_abandoned_recovery_stage_is_reclaimed_immediately_when_unlocked() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

        let dir = std::env::temp_dir().join(format!(
            "storage-bounds-reclaim-fresh-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("core.redb");
        std::fs::write(&path, [0_u8; 4096]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let stage = dir.join("core.redb.tmp-999-1");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage)
            .unwrap();
        let marker = stage.join(".owned");
        std::fs::write(&marker, super::RECOVERY_OWNER).unwrap();
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600)).unwrap();
        let recovered = stage.join(crate::budget::RECOVERY_STAGE_FILE);
        std::fs::write(&recovered, [0x33_u8; 4096]).unwrap();
        std::fs::set_permissions(&recovered, std::fs::Permissions::from_mode(0o600)).unwrap();

        let budget = Budget::canonical(&path).unwrap();
        let lease = budget.lock_file(super::RECOVERY_LEASE).unwrap();
        super::reclaim_recovery_stages(&path, &budget).unwrap();
        assert!(stage.exists());
        drop(lease);

        super::reclaim_recovery_stages(&path, &budget).unwrap();
        assert!(!stage.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
