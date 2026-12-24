use crate::{
    exec::CancellationToken,
    platform::{filesystem, git, worktree},
    skip,
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    ops::Bound,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};
use ycoding_schema::{LosslessString, session};
use ycoding_store::{
    Client, KeyPart, TableSpec, Versions,
    project::{Directory, DirectoryTable, ProjectTable, WorkspaceTable},
    resources::ShellTable,
    session::SessionTable,
    tuple_key,
};

const PAGE: usize = 64;
const STAGE: &str = "session housekeeping";
const TASKS_LIMIT: usize = 32;
const DECISION_FOLLOW_LIMIT: usize = 128;
const SHELL_OUTPUTS_LIMIT: usize = 256;
const SNAPSHOTS_LIMIT: usize = 32;
const WORKTREES_LIMIT: usize = 8;
const LOCK_PID_MAX_BYTES: u64 = 64;
const MAX_ENTRIES: usize = 4096;
const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
pub(super) const PASS_TIME: Duration = Duration::from_secs(3);
const SETTLEMENT_TIME: Duration = Duration::from_secs(10);

pub(super) struct Pass {
    deadline: Instant,
    cancel: CancellationToken,
    entries_left: Cell<usize>,
    bytes_left: Cell<usize>,
    empty_dirs_left: Cell<usize>,
}

impl Pass {
    pub(super) fn new(cancel: CancellationToken, time: Duration) -> Self {
        Self {
            deadline: Instant::now() + time,
            cancel,
            entries_left: Cell::new(MAX_ENTRIES),
            bytes_left: Cell::new(MAX_PATH_BYTES),
            empty_dirs_left: Cell::new(32),
        }
    }

    fn active(&self) -> bool {
        !self.cancel.is_cancelled() && Instant::now() < self.deadline
    }

    fn charge(&self, bytes: usize) -> bool {
        if !self.active() || self.entries_left.get() == 0 || bytes > self.bytes_left.get() {
            return false;
        }
        self.entries_left.set(self.entries_left.get() - 1);
        self.bytes_left.set(self.bytes_left.get() - bytes);
        true
    }

    fn entries(
        &self,
        directory: &Path,
    ) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>> + '_> {
        Ok(fs::read_dir(directory)?.take_while(|_| self.charge(0)))
    }

    fn remove_empty_dir(&self, path: &Path) {
        if self.active() && self.empty_dirs_left.get() > 0 && fs::remove_dir(path).is_ok() {
            self.empty_dirs_left.set(self.empty_dirs_left.get() - 1);
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Worktrees {
    pub(super) leases: super::cleanups::DirectoryLeases,
    scanner: ReferenceScanner,
    pending: Arc<Mutex<Vec<OrphanedMetadata>>>,
    deferred_copies: Arc<Mutex<BTreeMap<PathBuf, Directory>>>,
}

struct OrphanedMetadata {
    checkout: PathBuf,
    path: PathBuf,
    identity: fs::Metadata,
}

fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

impl Worktrees {
    fn defer_metadata(&self, orphan: OrphanedMetadata) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(orphan);
    }

    fn settle_metadata(&self, orphan: OrphanedMetadata) {
        match fs::symlink_metadata(&orphan.checkout) {
            Ok(_) => return,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return self.defer_metadata(orphan),
        }
        let current = match fs::symlink_metadata(&orphan.path) {
            Ok(current) => current,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(_) => return self.defer_metadata(orphan),
        };
        if !current.is_dir() || !same_identity(&current, &orphan.identity) {
            return;
        }
        if !operator_owned(&current)
            || fs::canonicalize(&orphan.path).ok().as_ref() != Some(&orphan.path)
        {
            return self.defer_metadata(orphan);
        }
        if let Err(error) = fs::remove_dir(&orphan.path) {
            tracing::warn!(kind = ?error.kind(), "Managed worktree metadata retained after removal");
            if error.kind() != io::ErrorKind::NotFound {
                self.defer_metadata(orphan);
            }
        }
    }
}

fn has_table<T: TableSpec>(client: &Client) -> bool {
    client
        .catalog()
        .tables()
        .iter()
        .any(|table| table.name == T::NAME)
}

#[cfg(unix)]
fn operator_owned(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o022 == 0
}

#[cfg(not(unix))]
fn operator_owned(_metadata: &fs::Metadata) -> bool {
    true
}

fn managed_dir(root: &Path, parts: &[&str]) -> io::Result<Option<PathBuf>> {
    let root_meta = match fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !root_meta.is_dir() || !operator_owned(&root_meta) {
        return Ok(None);
    }
    let mut expected = fs::canonicalize(root)?;
    let mut current = root.to_path_buf();
    for part in parts {
        current.push(part);
        expected.push(part);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !meta.is_dir() || !operator_owned(&meta) {
            return Ok(None);
        }
        if fs::canonicalize(&current)? != expected {
            return Ok(None);
        }
    }
    Ok(Some(current))
}

fn visit_expired_tree(
    path: &Path,
    cutoff: SystemTime,
    pass: &Pass,
    depth: usize,
    visit: &mut impl FnMut(&Path, &fs::Metadata) -> io::Result<bool>,
) -> io::Result<bool> {
    if depth > MAX_DEPTH || !pass.charge(path.as_os_str().len()) {
        return Ok(false);
    }
    let meta = fs::symlink_metadata(path)?;
    if !operator_owned(&meta) || meta.modified()? >= cutoff || (!meta.is_dir() && !meta.is_file()) {
        return Ok(false);
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            if !visit_expired_tree(&entry?.path(), cutoff, pass, depth + 1, visit)? {
                return Ok(false);
            }
        }
    }
    visit(path, &meta)
}

fn remove_expired_tree(
    parent: &Path,
    target: &Path,
    cutoff: SystemTime,
    pass: &Pass,
    still_unreferenced: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    let Some(name) = target.file_name() else {
        return Ok(false);
    };
    let root = parent.join(name);
    if fs::symlink_metadata(target)?.is_symlink() || fs::canonicalize(target)? != root {
        return Ok(false);
    }
    let mut plan = Vec::new();
    if !visit_expired_tree(&root, cutoff, pass, 0, &mut |path, meta| {
        plan.push((path.to_owned(), meta.clone()));
        Ok(true)
    })? || !still_unreferenced()?
        || !pass.active()
    {
        return Ok(false);
    }
    for (path, expected) in plan {
        let current = fs::symlink_metadata(&path)?;
        if !pass.active()
            || current.file_type() != expected.file_type()
            || !operator_owned(&current)
            || fs::canonicalize(&path)? != path
        {
            return Ok(false);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if current.dev() != expected.dev() || current.ino() != expected.ino() {
                return Ok(false);
            }
        }
        if current.is_dir() {
            fs::remove_dir(path)?;
        } else if current.len() == expected.len() && current.modified()? == expected.modified()? {
            fs::remove_file(path)?;
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

#[cfg(unix)]
fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn pid_alive(_pid: i32) -> bool {
    true
}

fn reference_versions(client: &Client) -> io::Result<Option<Versions>> {
    let tables = [
        SessionTable::NAME,
        WorkspaceTable::NAME,
        ProjectTable::NAME,
        DirectoryTable::NAME,
    ];
    let catalog = client.catalog();
    let tracked = tables
        .into_iter()
        .filter(|name| catalog.tables().iter().any(|table| table.name == *name))
        .collect::<Vec<_>>();
    Ok(client
        .snapshot()
        .map_err(io::Error::other)?
        .versions(&tracked))
}

fn session_orders(
    client: &Client,
    pass: &Pass,
) -> io::Result<Option<Arc<super::index::OrdersPartition>>> {
    let index = super::index::SessionIndex::for_client(client);
    let reader = index.clone();
    let read = client
        .submit_background(move |tx| {
            let indexed = reader.snapshot()?;
            let complete = tx.table_len::<SessionTable>()? == indexed.len() as u64;
            Ok(complete.then(|| indexed.orders.clone()))
        })
        .map_err(io::Error::other)?
        .wait_timeout(pass.deadline.saturating_duration_since(Instant::now()))
        .transpose()
        .map_err(io::Error::other)?;
    if matches!(read, Some(None)) {
        skip::report(STAGE, "session", skip::UNREADABLE);
    }
    Ok(read.flatten())
}

enum Reference {
    Live,
    Projects(BTreeSet<String>),
    Copy(Directory),
}

impl Reference {
    fn bytes(&self) -> usize {
        match self {
            Self::Live => 0,
            Self::Projects(ids) => ids.len() * 40,
            Self::Copy(row) => row.directory.heap_bytes() + row.project_id.heap_bytes(),
        }
    }
}

struct DirectoryStamp {
    canonical: PathBuf,
    identity: fs::Metadata,
}

impl DirectoryStamp {
    fn current(&self, path: &Path) -> bool {
        fs::canonicalize(path).is_ok_and(|target| target == self.canonical)
            && fs::metadata(path).is_ok_and(|current| same_metadata(&current, &self.identity))
    }
}

#[derive(Default)]
struct ReferenceWindow {
    start: Option<String>,
    end: Option<String>,
    hashes: BTreeMap<String, Reference>,
    bytes: usize,
    stamps: BTreeMap<PathBuf, DirectoryStamp>,
    stamp_bytes: usize,
    uncertain: bool,
}

impl ReferenceWindow {
    fn covers(&self, hash: &str) -> bool {
        self.start.as_deref().is_none_or(|start| hash >= start)
            && self.end.as_deref().is_none_or(|end| hash < end)
    }

    fn insert(&mut self, hash: String, mut reference: Reference) {
        if !self.covers(&hash) {
            return;
        }
        if let Some(previous) = self.hashes.remove(&hash) {
            self.bytes -= previous.bytes();
            reference = match (previous, reference) {
                (Reference::Projects(mut old), Reference::Projects(new)) => {
                    old.extend(new);
                    Reference::Projects(old)
                }
                _ => Reference::Live,
            };
        }
        if reference.bytes() > MAX_PATH_BYTES {
            reference = Reference::Live;
        }
        self.bytes += reference.bytes();
        self.hashes.insert(hash, reference);
        while self.hashes.len() > MAX_ENTRIES || self.bytes > MAX_PATH_BYTES {
            let Some((end, entry)) = self.hashes.pop_last() else {
                break;
            };
            self.end = Some(end);
            self.bytes -= entry.bytes();
        }
    }

    fn protects_snapshot(&self, hash: &str, project: &str) -> bool {
        !self.covers(hash)
            || match self.hashes.get(hash) {
                Some(Reference::Projects(ids)) => {
                    ids.contains(&super::snapshot::worktree_hash(Path::new(project)))
                }
                Some(_) => true,
                None => false,
            }
    }

    fn protects(&self, path: &Path) -> bool {
        let hash = super::snapshot::worktree_hash(path);
        !self.covers(&hash)
            || match self.hashes.get(&hash) {
                Some(Reference::Copy(row)) => row.directory.as_str().map(Path::new) != Some(path),
                Some(_) => true,
                None => false,
            }
    }

    fn copy(&self, path: &Path) -> Option<&Directory> {
        match self.hashes.get(&super::snapshot::worktree_hash(path)) {
            Some(Reference::Copy(row)) if row.directory.as_str().map(Path::new) == Some(path) => {
                Some(row)
            }
            _ => None,
        }
    }

    fn observe(&mut self, path: &Path) -> io::Result<PathBuf> {
        let absolute = std::path::absolute(path)?;
        for existing in absolute.ancestors().take(MAX_DEPTH) {
            let meta = match fs::symlink_metadata(existing) {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let anchor =
                if existing == absolute && meta.is_dir() && !existing.join(".git").try_exists()? {
                    existing.parent().unwrap_or(existing)
                } else {
                    existing
                };
            if !self.stamps.contains_key(anchor) {
                let Ok(canonical) = fs::canonicalize(anchor) else {
                    break;
                };
                let identity = fs::metadata(anchor)?;
                if !identity.is_dir() {
                    break;
                }
                self.stamp_bytes += anchor.as_os_str().len() + canonical.as_os_str().len();
                self.stamps.insert(
                    anchor.to_owned(),
                    DirectoryStamp {
                        canonical,
                        identity,
                    },
                );
            }
            let suffix = absolute.strip_prefix(anchor).map_err(io::Error::other)?;
            let resolved = filesystem::normalize(&self.stamps[anchor].canonical.join(suffix));
            if resolved == resolved_reference(path)? {
                return Ok(resolved);
            }
            break;
        }
        self.uncertain = true;
        Ok(absolute)
    }

    fn can_revalidate(&self) -> bool {
        !self.uncertain
            && self.stamps.len() <= MAX_ENTRIES / 8
            && self.stamp_bytes <= MAX_PATH_BYTES / 4
    }

    fn current(&self, pass: &Pass) -> bool {
        self.stamps
            .iter()
            .all(|(path, stamp)| pass.charge(0) && stamp.current(path))
    }
}

#[derive(Default)]
struct TableCursor {
    after: Option<Vec<u8>>,
    complete: bool,
}

impl TableCursor {
    fn visit<T: TableSpec>(
        &mut self,
        client: &Client,
        pass: &Pass,
        mut record: impl FnMut(&T::Record) -> io::Result<bool>,
    ) -> io::Result<bool> {
        if self.complete || !has_table::<T>(client) {
            return Ok(true);
        }
        while pass.active() && pass.entries_left.get() > MAX_ENTRIES / 4 {
            let limit = PAGE.min(pass.entries_left.get() - MAX_ENTRIES / 4);
            let page = client
                .snapshot()
                .map_err(io::Error::other)?
                .scan_each::<T>(
                    self.after
                        .as_deref()
                        .map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )
                .map_err(io::Error::other)?;
            for (key, row) in &page {
                let Ok(row) = row else {
                    skip::report(STAGE, &skip::item(key), skip::UNREADABLE);
                    return Ok(false);
                };
                if !record(row)? {
                    return Ok(false);
                }
                self.after = Some(key.clone());
            }
            if page.len() < limit {
                self.complete = true;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct ReferenceScan {
    versions: Versions,
    root: PathBuf,
    session_after: Option<LosslessString>,
    sessions_complete: bool,
    projects: TableCursor,
    project_offset: usize,
    directories: TableCursor,
    workspaces: TableCursor,
    window: ReferenceWindow,
}

impl ReferenceScan {
    fn advance(
        &mut self,
        client: &Client,
        pass: &Pass,
        mut record: impl FnMut(
            &Path,
            Option<&str>,
            Option<&Directory>,
            &mut ReferenceWindow,
        ) -> io::Result<()>,
    ) -> io::Result<bool> {
        let mut visit = |directory: &LosslessString,
                         project: Option<&LosslessString>,
                         copy: Option<&Directory>| {
            let Some(path) = directory.as_str() else {
                return Ok(false);
            };
            let project = match project {
                Some(id) => Some(
                    id.as_str()
                        .ok_or_else(|| io::Error::other("invalid project id"))?,
                ),
                None => None,
            };
            if pass.entries_left.get() <= MAX_ENTRIES / 4
                || !pass.charge(path.len() + project.map_or(0, str::len))
            {
                return Ok(false);
            }
            record(Path::new(path), project, copy, &mut self.window)?;
            Ok::<_, io::Error>(pass.active() && self.window.can_revalidate())
        };
        if !self.sessions_complete {
            let Some(orders) = session_orders(client, pass)? else {
                return Ok(false);
            };
            let after = self
                .session_after
                .as_ref()
                .map_or(Bound::Unbounded, Bound::Excluded);
            for (directory, _) in orders
                .by_directory
                .range::<LosslessString, _>((after, Bound::Unbounded))
            {
                if !visit(directory, None, None)? {
                    return Ok(false);
                }
                self.session_after = Some(directory.clone());
            }
            self.sessions_complete = true;
        }
        if !self.projects.visit::<ProjectTable>(client, pass, |row| {
            if self.project_offset == 0 {
                if !visit(&row.worktree, Some(&row.id), None)? {
                    return Ok(false);
                }
                self.project_offset = 1;
            }
            for dir in row.sandboxes.iter().skip(self.project_offset - 1) {
                if !visit(dir, Some(&row.id), None)? {
                    return Ok(false);
                }
                self.project_offset += 1;
            }
            self.project_offset = 0;
            Ok(true)
        })? || !self
            .directories
            .visit::<DirectoryTable>(client, pass, |row| {
                let copy = row.type_.as_ref().and_then(LosslessString::as_str) == Some("copy")
                    && row.strategy.as_ref().and_then(LosslessString::as_str)
                        == Some("git_worktree");
                visit(&row.directory, Some(&row.project_id), copy.then_some(row))
            })?
        {
            return Ok(false);
        }
        self.workspaces
            .visit::<WorkspaceTable>(client, pass, |row| match &row.directory {
                Some(directory) => visit(directory, Some(&row.project_id), None),
                None => Ok(pass.charge(0)),
            })
    }
}

#[derive(Default)]
struct ReferenceProgress {
    next: Option<String>,
    scan: Option<ReferenceScan>,
}

#[derive(Clone, Default)]
pub(super) struct ReferenceScanner(Arc<Mutex<ReferenceProgress>>);

impl ReferenceScanner {
    fn prepare(
        &self,
        client: &Client,
        versions: &Versions,
        root: &Path,
        pass: &Pass,
        record: impl FnMut(
            &Path,
            Option<&str>,
            Option<&Directory>,
            &mut ReferenceWindow,
        ) -> io::Result<()>,
    ) -> io::Result<Option<ReferenceWindow>> {
        let Ok(mut progress) = self.0.try_lock() else {
            return Ok(None);
        };
        let mut scan = progress
            .scan
            .take()
            .filter(|scan| scan.root == root && client.versions_current(&scan.versions))
            .unwrap_or_else(|| ReferenceScan {
                versions: versions.clone(),
                root: root.to_owned(),
                session_after: None,
                sessions_complete: false,
                projects: TableCursor::default(),
                project_offset: 0,
                directories: TableCursor::default(),
                workspaces: TableCursor::default(),
                window: ReferenceWindow {
                    start: progress.next.clone(),
                    ..ReferenceWindow::default()
                },
            });
        let complete = scan.advance(client, pass, record)?;
        if !scan.window.can_revalidate() {
            return Ok(None);
        }
        if !complete {
            progress.scan = Some(scan);
            return Ok(None);
        }
        if !client.versions_current(&scan.versions) || !client.versions_current(versions) {
            return Ok(None);
        }
        progress.next.clone_from(&scan.window.end);
        Ok(Some(scan.window))
    }
}

fn exists<T: TableSpec>(client: &Client, id: &str) -> io::Result<bool> {
    let key = tuple_key(&[KeyPart::String(&id.into())]);
    match client.snapshot().map_err(io::Error::other)?.get::<T>(&key) {
        Ok(record) => Ok(record.is_some()),
        Err(error) if error.stops_start() => Err(io::Error::other(error)),
        Err(_) => {
            skip::report(STAGE, id, skip::UNREADABLE);
            Ok(true)
        }
    }
}

fn live_session(client: &Client, active: &[session::Id], id: &str) -> io::Result<bool> {
    Ok(active.len() > MAX_ENTRIES
        || active.iter().any(|s| s.as_lossless().as_str() == Some(id))
        || exists::<SessionTable>(client, id)?)
}

pub(super) fn prune_tasks(
    data: &Path,
    client: &Client,
    active: &[session::Id],
    cutoff: SystemTime,
    pass: &Pass,
) -> io::Result<usize> {
    let Some(tasks_dir) = managed_dir(data, &["tasks"])? else {
        return Ok(0);
    };
    let tasks_canonical = fs::canonicalize(&tasks_dir)?;
    let mut removed = 0;
    for entry in pass.entries(&tasks_dir)? {
        if removed >= TASKS_LIMIT {
            break;
        }
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name == "decision-follow" || name.starts_with('.') {
            continue;
        }
        match remove_expired_tree(&tasks_canonical, &entry.path(), cutoff, pass, || {
            Ok(!live_session(client, active, name)?)
        }) {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(
                    cause = "task_removal_failed",
                    kind = ?error.kind(),
                    "Skipping task directory cleanup entry"
                );
            }
        }
    }
    Ok(removed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LockState {
    Absent,
    Active,
    StaleDead,
}

fn open_readonly_nofollow(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)
}

fn lock_state(path: &Path, cutoff: SystemTime) -> LockState {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return LockState::Absent,
        Err(_) => return LockState::Active,
    };
    if !meta.is_file()
        || !operator_owned(&meta)
        || !meta.modified().is_ok_and(|modified| modified < cutoff)
    {
        return LockState::Active;
    }
    let Ok(file) = open_readonly_nofollow(path) else {
        return LockState::Active;
    };
    let mut bytes = Vec::new();
    if file
        .take(LOCK_PID_MAX_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return LockState::Active;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return LockState::Active;
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return LockState::StaleDead;
    }
    match trimmed.parse::<i32>() {
        Ok(pid) if !pid_alive(pid) => LockState::StaleDead,
        _ => LockState::Active,
    }
}

pub(super) fn prune_decision_follow(
    data: &Path,
    client: &Client,
    active: &[session::Id],
    cutoff: SystemTime,
    pass: &Pass,
) -> io::Result<usize> {
    let Some(base) = managed_dir(data, &["tasks", "decision-follow"])? else {
        return Ok(0);
    };
    let base_canonical = fs::canonicalize(&base)?;
    let mut removed = 0;
    for server_entry in pass.entries(&base)? {
        if removed >= DECISION_FOLLOW_LIMIT {
            break;
        }
        let server_entry = server_entry?;
        let server_file_name = server_entry.file_name();
        let Some(server_name) = server_file_name.to_str() else {
            continue;
        };
        if !is_hex(server_name, 64) {
            continue;
        }
        let server_dir = server_entry.path();
        let Ok(server_meta) = fs::symlink_metadata(&server_dir) else {
            continue;
        };
        if !server_meta.is_dir() || !operator_owned(&server_meta) {
            continue;
        }
        if fs::canonicalize(&server_dir).ok().as_deref()
            != Some(base_canonical.join(server_name).as_path())
        {
            continue;
        }
        let Ok(entries) = pass.entries(&server_dir) else {
            continue;
        };
        for entry in entries {
            if removed >= DECISION_FOLLOW_LIMIT {
                break;
            }
            let entry = entry?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let path = entry.path();
            if let Some(stem) = name.strip_suffix(".tmp")
                && let Some((root, hex_part)) = stem.rsplit_once(".json.")
                && !root.is_empty()
                && !hex_part.is_empty()
                && is_hex(hex_part, hex_part.len())
            {
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.is_file()
                    && operator_owned(&meta)
                    && meta.modified().is_ok_and(|modified| modified < cutoff)
                    && fs::remove_file(&path).is_ok()
                {
                    removed += 1;
                }
            } else if let Some(root) = name.strip_suffix(".json") {
                if root.is_empty() || live_session(client, active, root)? {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !meta.is_file()
                    || !operator_owned(&meta)
                    || !meta.modified().is_ok_and(|modified| modified < cutoff)
                {
                    continue;
                }
                let lock_path = server_dir.join(format!("{root}.json.lock"));
                match lock_state(&lock_path, cutoff) {
                    LockState::Active => continue,
                    LockState::Absent => {
                        if fs::remove_file(&path).is_ok() {
                            removed += 1;
                        }
                    }
                    LockState::StaleDead => {
                        if fs::remove_file(&lock_path).is_ok() {
                            removed += 1;
                            if removed < DECISION_FOLLOW_LIMIT && fs::remove_file(&path).is_ok() {
                                removed += 1;
                            }
                        }
                    }
                }
            } else if let Some(root) = name.strip_suffix(".json.lock") {
                if root.is_empty() || live_session(client, active, root)? {
                    continue;
                }
                let state_path = server_dir.join(format!("{root}.json"));
                match fs::symlink_metadata(&state_path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    _ => continue,
                }
                if lock_state(&path, cutoff) == LockState::StaleDead
                    && fs::remove_file(&path).is_ok()
                {
                    removed += 1;
                }
            }
        }
        pass.remove_empty_dir(&server_dir);
    }
    Ok(removed)
}

pub(super) fn prune_shell_outputs(
    data: &Path,
    client: &Client,
    cutoff: SystemTime,
    pass: &Pass,
) -> io::Result<usize> {
    if !has_table::<ShellTable>(client) {
        return Ok(0);
    }
    let has_projects = has_table::<ProjectTable>(client);
    let Some(shell_root) = managed_dir(data, &["shell"])? else {
        return Ok(0);
    };
    let shell_canonical = fs::canonicalize(&shell_root)?;
    let mut removed = 0;
    for project_entry in pass.entries(&shell_root)? {
        if removed >= SHELL_OUTPUTS_LIMIT {
            break;
        }
        let project_entry = project_entry?;
        let project_file_name = project_entry.file_name();
        let Some(project_name) = project_file_name.to_str() else {
            continue;
        };
        if project_name.starts_with('.') {
            continue;
        }
        let project_dir = project_entry.path();
        let Ok(project_meta) = fs::symlink_metadata(&project_dir) else {
            continue;
        };
        if !project_meta.is_dir() || !operator_owned(&project_meta) {
            continue;
        }
        if fs::canonicalize(&project_dir).ok().as_deref()
            != Some(shell_canonical.join(project_name).as_path())
        {
            continue;
        }
        let Ok(entries) = pass.entries(&project_dir) else {
            continue;
        };
        for entry in entries {
            if removed >= SHELL_OUTPUTS_LIMIT {
                break;
            }
            let entry = entry?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(shell_id) = name.strip_suffix(".out").filter(|id| id.starts_with("sh_"))
            else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_file()
                && operator_owned(&meta)
                && meta.modified().is_ok_and(|modified| modified < cutoff)
                && !exists::<ShellTable>(client, shell_id)?
                && !crate::platform::shell::is_output_held(&path)
                && pass.active()
                && fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
        if has_projects
            && !exists::<ProjectTable>(client, project_name)?
            && project_meta
                .modified()
                .is_ok_and(|modified| modified < cutoff)
        {
            pass.remove_empty_dir(&project_dir);
        }
    }
    Ok(removed)
}

fn collect_dir_hashes(directory: &Path, resolved: &Path, mut insert: impl FnMut(String)) -> bool {
    let normalized = filesystem::normalize(directory);
    if directory != normalized {
        insert(super::snapshot::worktree_hash(directory));
    }
    for path in
        std::iter::once(resolved).chain((normalized != resolved).then_some(normalized.as_path()))
    {
        for (depth, ancestor) in path.ancestors().enumerate() {
            if depth >= MAX_DEPTH {
                return false;
            }
            insert(super::snapshot::worktree_hash(ancestor));
        }
    }
    true
}

pub(super) fn prune_snapshots(
    data: &Path,
    client: &Client,
    scanner: &ReferenceScanner,
    loaded_directories: &[PathBuf],
    cutoff: SystemTime,
    pass: &Pass,
) -> io::Result<usize> {
    let Some(snapshot_root) = managed_dir(data, &["snapshot"])? else {
        return Ok(0);
    };
    let Some(versions) = reference_versions(client)? else {
        return Ok(0);
    };
    let snapshot_canonical = fs::canonicalize(&snapshot_root)?;
    let Some(references) = scanner.prepare(
        client,
        &versions,
        &snapshot_canonical,
        pass,
        |path, project, _, window| {
            let resolved = window.observe(path)?;
            let project = project.map(|id| super::snapshot::worktree_hash(Path::new(id)));
            if !collect_dir_hashes(path, &resolved, |hash| {
                let reference = match &project {
                    Some(id) => Reference::Projects(BTreeSet::from([id.clone()])),
                    None => Reference::Live,
                };
                window.insert(hash, reference);
            }) {
                window.uncertain = true;
            }
            Ok(())
        },
    )?
    else {
        return Ok(0);
    };
    let mut global_live_hashes = BTreeSet::new();
    for directory in loaded_directories {
        if !pass.charge(directory.as_os_str().len()) {
            return Ok(0);
        }
        let current = resolved_reference(directory)?;
        if !collect_dir_hashes(directory, &current, |hash| {
            global_live_hashes.insert(hash);
        }) || global_live_hashes.len() > MAX_ENTRIES
        {
            return Ok(0);
        }
    }

    let mut removed = 0;
    for project_entry in pass.entries(&snapshot_root)? {
        if removed >= SNAPSHOTS_LIMIT {
            break;
        }
        let project_entry = project_entry?;
        let project_file_name = project_entry.file_name();
        let Some(project_id) = project_file_name.to_str() else {
            continue;
        };
        if project_id.starts_with('.') {
            continue;
        }
        let project_dir = project_entry.path();
        let Ok(project_meta) = fs::symlink_metadata(&project_dir) else {
            continue;
        };
        if !project_meta.is_dir() || !operator_owned(&project_meta) {
            continue;
        }
        let project_canonical = snapshot_canonical.join(project_id);
        if fs::canonicalize(&project_dir).ok().as_ref() != Some(&project_canonical) {
            continue;
        }
        let Ok(entries) = pass.entries(&project_dir) else {
            continue;
        };
        for entry in entries {
            if removed >= SNAPSHOTS_LIMIT {
                break;
            }
            let entry = entry?;
            let hash_file_name = entry.file_name();
            let Some(hash) = hash_file_name.to_str() else {
                continue;
            };
            if !is_hex(hash, 40) {
                continue;
            }
            let hash_dir = entry.path();
            let Ok(hash_meta) = fs::symlink_metadata(&hash_dir) else {
                continue;
            };
            if !hash_meta.is_dir() || !operator_owned(&hash_meta) {
                continue;
            }
            if fs::canonicalize(&hash_dir).ok().as_deref()
                != Some(project_canonical.join(hash).as_path())
            {
                continue;
            }
            if references.protects_snapshot(hash, project_id) || global_live_hashes.contains(hash) {
                continue;
            }
            match remove_expired_tree(&project_canonical, &hash_dir, cutoff, pass, || {
                Ok(references.current(pass) && client.versions_current(&versions))
            }) {
                Ok(true) => removed += 1,
                Ok(false) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(
                        cause = "snapshot_removal_failed",
                        kind = ?error.kind(),
                        "Skipping snapshot directory cleanup entry"
                    );
                }
            }
        }
        if (!has_table::<ProjectTable>(client) || !exists::<ProjectTable>(client, project_id)?)
            && client.versions_current(&versions)
        {
            pass.remove_empty_dir(&project_dir);
        }
    }
    Ok(removed)
}

pub(super) fn resolved_reference(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    for parent in absolute.ancestors() {
        match fs::canonicalize(parent) {
            Ok(canon) => {
                let suffix = absolute.strip_prefix(parent).map_err(io::Error::other)?;
                return Ok(filesystem::normalize(&canon.join(suffix)));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("unresolved directory reference"))
}

fn link_target(file: &Path, prefix: &str, expected: &Path) -> io::Result<bool> {
    let meta = fs::symlink_metadata(file)?;
    if !meta.is_file() || !operator_owned(&meta) || meta.len() > 8192 {
        return Ok(false);
    }
    let mut text = String::new();
    open_readonly_nofollow(file)?
        .take(8193)
        .read_to_string(&mut text)?;
    let Some(path) = text.trim_end_matches(['\r', '\n']).strip_prefix(prefix) else {
        return Ok(false);
    };
    let Some(parent) = file.parent() else {
        return Ok(false);
    };
    Ok(text.len() <= 8192 && filesystem::normalize(&parent.join(path)) == expected)
}

fn linked(repository: &git::Repository, path: &Path, key: &str) -> bool {
    let common = &repository.common_directory;
    let metadata = &repository.git_directory;
    let link = path.join(".git");
    repository.worktree == path
        && metadata.parent() == Some(common.join("worktrees").as_path())
        && fs::canonicalize(metadata).ok().as_ref() == Some(metadata)
        && fs::canonicalize(path).ok().as_deref() == Some(path)
        && worktree::repository_key(repository, "housekeeping", path)
            .ok()
            .as_deref()
            == Some(key)
        && link_target(&link, "gitdir: ", metadata).unwrap_or(false)
        && link_target(&metadata.join("gitdir"), "", &link).unwrap_or(false)
        && link_target(&metadata.join("commondir"), "", common).unwrap_or(false)
}

fn same_identity(current: &fs::Metadata, expected: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        current.dev() == expected.dev() && current.ino() == expected.ino()
    }
    #[cfg(not(unix))]
    {
        current
            .created()
            .is_ok_and(|time| expected.created().ok() == Some(time))
    }
}

fn unchanged(path: &Path, expected: &fs::Metadata) -> bool {
    let Ok(current) = fs::symlink_metadata(path) else {
        return false;
    };
    operator_owned(&current) && same_metadata(&current, expected)
}

fn same_metadata(current: &fs::Metadata, expected: &fs::Metadata) -> bool {
    if current.file_type() != expected.file_type()
        || current.len() != expected.len()
        || !current
            .modified()
            .is_ok_and(|time| expected.modified().ok() == Some(time))
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if current.ctime() != expected.ctime() || current.ctime_nsec() != expected.ctime_nsec() {
            return false;
        }
    }
    same_identity(current, expected)
}

fn clean_blob(path: &Path, meta: &fs::Metadata, blob: &str, pass: &Pass) -> io::Result<bool> {
    use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
    let mut file = open_readonly_nofollow(path)?.take(meta.len() + 1);
    let mut hash = Context::new(if blob.len() == 40 {
        &SHA1_FOR_LEGACY_USE_ONLY
    } else {
        &SHA256
    });
    hash.update(format!("blob {}\0", meta.len()).as_bytes());
    let mut buffer = [0; 16384];
    loop {
        if !pass.active() {
            return Ok(false);
        }
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let actual = hash
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(actual == blob)
}

fn reproducible(
    repository: &git::Repository,
    mut files: BTreeMap<PathBuf, String>,
    cutoff: SystemTime,
    pass: &Pass,
) -> io::Result<bool> {
    let metadata = &repository.git_directory;
    if !visit_expired_tree(metadata, cutoff, pass, 0, &mut |path, meta| {
        let Some(name) = path.strip_prefix(metadata).ok().and_then(Path::to_str) else {
            return Ok(false);
        };
        Ok(if meta.is_dir() {
            matches!(name, "" | "logs" | "refs")
        } else {
            matches!(
                name,
                "HEAD" | "ORIG_HEAD" | "COMMIT_EDITMSG" | "index" | "gitdir" | "commondir"
            ) || Path::new(name) == Path::new("logs/HEAD")
        })
    })? {
        return Ok(false);
    }
    let root = &repository.worktree;
    let mut bytes = 32 * 1024 * 1024_u64;
    let clean = visit_expired_tree(root, cutoff, pass, 0, &mut |path, meta| {
        if meta.is_dir() {
            return Ok(true);
        }
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        if relative == Path::new(".git") {
            return Ok(true);
        }
        let Some(blob) = files.remove(relative) else {
            return Ok(false);
        };
        if meta.len() > bytes {
            return Ok(false);
        }
        bytes -= meta.len();
        clean_blob(path, meta, &blob, pass)
    })?;
    Ok(clean && files.is_empty())
}

pub(super) fn prune_worktrees(
    data: &Path,
    client: &Client,
    loaded_directories: &dyn Fn() -> Vec<PathBuf>,
    worktrees: &Worktrees,
    git: &git::Service,
    cutoff: SystemTime,
    pass: &Pass,
) -> io::Result<usize> {
    let Ok(mut deferred) = worktrees.deferred_copies.try_lock() else {
        return Ok(0);
    };
    let Some(worktrees_root) = managed_dir(data, &["worktrees"])? else {
        return Ok(0);
    };
    let git = &git.for_housekeeping(pass.deadline, pass.cancel.clone());
    let worktrees_canonical = fs::canonicalize(&worktrees_root)?;
    let Some(versions) = reference_versions(client)? else {
        return Ok(0);
    };
    let Some(references) = worktrees.scanner.prepare(
        client,
        &versions,
        &worktrees_canonical,
        pass,
        |path, _, copy, window| {
            let resolved = window.observe(path)?;
            let normalized = filesystem::normalize(path);
            let checkout = |dir: &Path| {
                let mut parts = dir.strip_prefix(&worktrees_canonical).ok()?.iter();
                Some(worktrees_canonical.join(parts.next()?).join(parts.next()?))
            };
            if let Some(root) = checkout(&resolved) {
                let reference = match copy {
                    Some(row) if path == root && resolved == root => Reference::Copy(row.clone()),
                    _ => Reference::Live,
                };
                window.insert(super::snapshot::worktree_hash(&root), reference);
            }
            if normalized != resolved
                && let Some(root) = checkout(&normalized)
            {
                window.insert(super::snapshot::worktree_hash(&root), Reference::Live);
            }
            Ok(())
        },
    )?
    else {
        return Ok(0);
    };
    let mut protected = BTreeSet::new();
    for loaded in loaded_directories() {
        if !pass.charge(loaded.as_os_str().len()) {
            return Ok(0);
        }
        protected.insert(filesystem::normalize(&loaded));
        protected.insert(resolved_reference(&loaded)?);
    }
    let protects = |path: &Path| {
        references.protects(path)
            || protected
                .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
                .next()
                .is_some_and(|dir| dir.starts_with(path))
    };
    let pending = std::mem::take(
        &mut *worktrees
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
    );
    for orphan in pending {
        if pass.active()
            && client.versions_current(&versions)
            && !protects(&orphan.checkout)
            && let Some(_guard) = worktrees.leases.try_remove(&orphan.checkout)
            && references.current(pass)
        {
            worktrees.settle_metadata(orphan);
        } else {
            worktrees.defer_metadata(orphan);
        }
    }
    let mut removed = 0;
    let mut stale_copy_rows = Vec::new();
    if !client.versions_current(&versions) {
        return Ok(0);
    }
    deferred.retain(|path, expected| {
        if !path.starts_with(&worktrees_canonical) || protects(path) {
            return true;
        }
        if references.copy(path) != Some(expected) {
            return false;
        }
        match fs::symlink_metadata(path) {
            Ok(_) => return false,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return true,
        }
        if stale_copy_rows.len() < WORKTREES_LIMIT
            && pass.active()
            && let Some(lease) = worktrees.leases.try_remove(path)
            && references.current(pass)
        {
            stale_copy_rows.push((expected.clone(), lease));
        }
        true
    });

    for repo_entry in pass.entries(&worktrees_root)? {
        if removed >= WORKTREES_LIMIT {
            break;
        }
        let Ok(repo_entry) = repo_entry else { continue };
        let repo_file_name = repo_entry.file_name();
        let Some(repo_key) = repo_file_name.to_str() else {
            continue;
        };
        if !repo_key
            .strip_prefix("repo_")
            .is_some_and(|hex| is_hex(hex, 64))
        {
            continue;
        }
        let repo_dir = repo_entry.path();
        let Ok(repo_meta) = fs::symlink_metadata(&repo_dir) else {
            continue;
        };
        if !repo_meta.is_dir() || !operator_owned(&repo_meta) {
            continue;
        }
        let canonical_repo_dir = worktrees_canonical.join(repo_key);
        if fs::canonicalize(&repo_dir).ok().as_ref() != Some(&canonical_repo_dir) {
            continue;
        }
        let Ok(entries) = pass.entries(&repo_dir) else {
            continue;
        };
        let mut removed_in_repo = 0;
        for entry in entries {
            if removed >= WORKTREES_LIMIT
                || worktrees
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .len()
                    >= WORKTREES_LIMIT
            {
                break;
            }
            let Ok(entry) = entry else { continue };
            let wt_file_name = entry.file_name();
            let Some(name) = wt_file_name.to_str() else {
                continue;
            };
            if !worktree::valid_name(name) {
                continue;
            }
            let wt_path = entry.path();
            let Ok(wt_meta) = fs::symlink_metadata(&wt_path) else {
                continue;
            };
            if !wt_meta.is_dir() || !operator_owned(&wt_meta) {
                continue;
            }
            let Ok(canonical_wt) = fs::canonicalize(&wt_path) else {
                continue;
            };
            if canonical_wt != canonical_repo_dir.join(name) {
                continue;
            }
            if protects(&canonical_wt)
                || !wt_meta.modified().is_ok_and(|time| time < cutoff)
                || !client.versions_current(&versions)
                || (references.copy(&canonical_wt).is_some()
                    && (deferred.len() >= PAGE || stale_copy_rows.len() >= WORKTREES_LIMIT))
            {
                continue;
            }
            let Ok(Some(repository)) = git.discover(&canonical_wt) else {
                continue;
            };
            if !linked(&repository, &canonical_wt, repo_key) || worktree::busy(&repository, name) {
                continue;
            }
            let metadata = &repository.git_directory;
            let backlink = metadata.join("gitdir");
            let head_path = metadata.join("HEAD");
            let index_path = metadata.join("index");
            let Ok(lock) = open_readonly_nofollow(&backlink) else {
                continue;
            };
            if lock.try_lock().is_err() {
                continue;
            }
            let (Ok(dir_meta), Ok(lock_meta), Ok(head_meta), Ok(index_meta)) = (
                fs::symlink_metadata(metadata),
                lock.metadata(),
                fs::symlink_metadata(&head_path),
                fs::symlink_metadata(&index_path),
            ) else {
                continue;
            };
            let original = || {
                unchanged(&canonical_wt, &wt_meta)
                    && unchanged(metadata, &dir_meta)
                    && unchanged(&backlink, &lock_meta)
                    && unchanged(&head_path, &head_meta)
                    && unchanged(&index_path, &index_meta)
                    && linked(&repository, &canonical_wt, repo_key)
                    && !worktree::busy(&repository, name)
            };
            let Ok(Some(head)) = worktree::merged_head(git, &repository, name) else {
                continue;
            };
            let tracked = || worktree::tracked_files(git, &repository, pass.entries_left.get());
            let Some(files) = tracked() else {
                continue;
            };
            if !reproducible(&repository, files, cutoff, pass).unwrap_or(false)
                || !matches!(worktree::is_clean(git, &repository), Ok(true))
            {
                continue;
            }
            let loaded = || {
                loaded_directories().iter().any(|dir| {
                    !pass.charge(dir.as_os_str().len())
                        || filesystem::contains(&canonical_wt, dir)
                        || resolved_reference(dir)
                            .ok()
                            .is_none_or(|dir| dir.starts_with(&canonical_wt))
                })
            };
            if loaded()
                || !pass.active()
                || !client.versions_current(&versions)
                || !original()
                || !matches!(worktree::merged_head(git, &repository, name), Ok(Some(current)) if current == head)
            {
                continue;
            }
            let Some(files) = tracked() else {
                continue;
            };
            if !worktree::unfiltered(git, &repository, &files)
                || !matches!(worktree::is_clean(git, &repository), Ok(true))
                || loaded()
                || !reproducible(&repository, files, cutoff, pass).unwrap_or(false)
            {
                continue;
            }
            let Some(lease) = worktrees.leases.try_remove(&canonical_wt) else {
                continue;
            };
            if !references.current(pass)
                || !original()
                || !pass.active()
                || !client.versions_current(&versions)
            {
                continue;
            }
            let settlement =
                git.for_housekeeping(Instant::now() + SETTLEMENT_TIME, CancellationToken::new());
            let outcome = worktree::remove(&settlement, &repository, &canonical_wt, false);
            drop(lock);
            if let Err(error) = &outcome {
                tracing::warn!(
                    force_required = error.force_required,
                    unknown_outcome = error.unknown_outcome,
                    "Checking managed worktree after Git removal failure"
                );
            }
            if !absent(&canonical_wt) {
                continue;
            }
            if !absent(metadata) {
                worktrees.settle_metadata(OrphanedMetadata {
                    checkout: canonical_wt.clone(),
                    path: metadata.clone(),
                    identity: dir_meta,
                });
            } else if outcome.is_ok()
                && !pass.cancel.is_cancelled()
                && client.versions_current(&versions)
            {
                let _ = worktree::delete_merged_branch(&settlement, &repository, name, &head);
            }
            removed += 1;
            removed_in_repo += 1;
            if let Some(row) = references.copy(&canonical_wt).cloned() {
                deferred.insert(canonical_wt, row.clone());
                stale_copy_rows.push((row, lease));
            }
        }
        if removed_in_repo > 0 || repo_meta.modified().is_ok_and(|modified| modified < cutoff) {
            pass.remove_empty_dir(&repo_dir);
        }
    }
    stale_copy_rows.retain(|(row, _)| {
        row.directory
            .as_str()
            .is_some_and(|dir| absent(Path::new(dir)))
    });
    if !stale_copy_rows.is_empty() {
        let (rows, leases): (Vec<_>, Vec<_>) = stale_copy_rows.into_iter().unzip();
        let guard = client.clone();
        let (settled, _leases) = client
            .submit_reclaim(move |tx| {
                if !guard.versions_current(&versions) {
                    return Ok((Vec::new(), leases));
                }
                for expected in &rows {
                    let key = DirectoryTable::primary_key(expected);
                    if tx.get::<DirectoryTable>(&key)?.as_ref() == Some(expected) {
                        tx.delete::<DirectoryTable>(&key)?;
                    }
                }
                Ok((rows, leases))
            })
            .map_err(io::Error::other)?
            .wait_timeout(SETTLEMENT_TIME)
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?
            .map_err(io::Error::other)?;
        for row in settled {
            if let Some(path) = row.directory.as_str() {
                deferred.remove(Path::new(path));
            }
        }
    }
    Ok(removed)
}
