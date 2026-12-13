use crate::platform::{filesystem, git, worktree};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{self, Read},
    ops::Bound,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use ycoding_schema::{LosslessString, session};
use ycoding_store::{
    Client, Error as StoreError, Snapshot, TableSpec,
    project::{DirectoryTable, ProjectTable, WorkspaceTable},
    resources::ShellTable,
    session::SessionTable,
};

const PAGE: usize = 200;
const TASKS_LIMIT: usize = 32;
const DECISION_FOLLOW_LIMIT: usize = 128;
const SHELL_OUTPUTS_LIMIT: usize = 256;
const SNAPSHOTS_LIMIT: usize = 32;
const WORKTREES_LIMIT: usize = 8;
const LOCK_PID_MAX_BYTES: u64 = 64;

#[derive(Default)]
pub(crate) struct WorktreeSweep {
    pub removed: usize,
    pub stale_copy_rows: Vec<(LosslessString, LosslessString)>,
}

pub(crate) fn has_table<T: TableSpec>(client: &Client) -> bool {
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

fn tree_strictly_older(path: &Path, cutoff: SystemTime) -> io::Result<bool> {
    let meta = fs::symlink_metadata(path)?;
    if meta.modified()? >= cutoff {
        return Ok(false);
    }
    if !meta.is_dir() {
        return Ok(true);
    }
    let mut stack = vec![path.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let dir_meta = fs::symlink_metadata(&directory)?;
        if !dir_meta.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let child = entry.path();
            let child_meta = fs::symlink_metadata(&child)?;
            if child_meta.modified()? >= cutoff {
                return Ok(false);
            }
            if child_meta.is_dir() {
                stack.push(child);
            }
        }
    }
    Ok(true)
}

fn remove_tree_nofollow(parent_canonical: &Path, target: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let Some(file_name) = target.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing target file name",
        ));
    };
    let actual_parent = target
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing target parent"))?;
    if fs::canonicalize(actual_parent)? != parent_canonical {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "target escaped parent directory",
        ));
    }
    if !meta.is_dir() {
        return match fs::remove_file(target) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
    }
    let expected_target = parent_canonical.join(file_name);
    if fs::canonicalize(target)? != expected_target {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "directory target escaped parent directory",
        ));
    }
    let mut stack = vec![(expected_target, false)];
    while let Some((directory, visited)) = stack.pop() {
        if visited {
            match fs::remove_dir(&directory) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            continue;
        }
        let dir_meta = match fs::symlink_metadata(&directory) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !dir_meta.is_dir() {
            continue;
        }
        stack.push((directory.clone(), true));
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let child = entry.path();
            let child_meta = match fs::symlink_metadata(&child) {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if child_meta.is_dir() {
                stack.push((child, false));
            } else {
                match fs::remove_file(&child) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(())
}

fn remove_empty_dir(path: &Path) {
    let _ = fs::remove_dir(path);
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(crate) fn canonical_or_normalized(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| filesystem::normalize(path))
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

fn visit<T: TableSpec>(
    snapshot: &Snapshot,
    mut f: impl FnMut(T::Record) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let mut after: Option<Vec<u8>> = None;
    loop {
        let page = snapshot.scan::<T>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            PAGE,
        )?;
        let Some(last) = page.last() else {
            return Ok(());
        };
        after = Some(T::primary_key(last));
        for row in page {
            f(row)?;
        }
    }
}

fn live_session_ids(client: &Client, active: &[session::Id]) -> io::Result<BTreeSet<String>> {
    let mut live = BTreeSet::new();
    for id in active {
        if let Ok(text) = id.as_lossless().to_utf8() {
            live.insert(text);
        }
    }
    let snapshot = client.snapshot().map_err(io::Error::other)?;
    visit::<SessionTable>(&snapshot, |row| {
        if let Ok(id) = row.id.to_utf8() {
            live.insert(id);
        }
        Ok(())
    })
    .map_err(io::Error::other)?;
    drop(snapshot);
    Ok(live)
}

fn sorted_entries(directory: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory)? {
        entries.push(entry?);
    }
    entries.sort_by_key(|entry| entry.file_name());
    Ok(entries)
}

pub(crate) fn prune_tasks(
    data: &Path,
    client: &Client,
    active: &[session::Id],
    cutoff: SystemTime,
) -> io::Result<usize> {
    let live_sessions = live_session_ids(client, active)?;
    let Some(tasks_dir) = managed_dir(data, &["tasks"])? else {
        return Ok(0);
    };
    let tasks_canonical = fs::canonicalize(&tasks_dir)?;
    let mut removed = 0;
    for entry in sorted_entries(&tasks_dir)? {
        if removed >= TASKS_LIMIT {
            break;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name == "decision-follow" || name.starts_with('.') || live_sessions.contains(name) {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                tracing::warn!(
                    cause = "task_metadata_failed",
                    kind = ?error.kind(),
                    "Skipping task directory cleanup entry"
                );
                continue;
            }
        };
        if meta.is_symlink() || !operator_owned(&meta) {
            continue;
        }
        match tree_strictly_older(&path, cutoff) {
            Ok(true) => match remove_tree_nofollow(&tasks_canonical, &path) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(
                        cause = "task_removal_failed",
                        kind = ?error.kind(),
                        "Skipping task directory cleanup entry"
                    );
                }
            },
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(
                    cause = "task_inspection_failed",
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

pub(crate) fn prune_decision_follow(
    data: &Path,
    client: &Client,
    active: &[session::Id],
    cutoff: SystemTime,
) -> io::Result<usize> {
    let live_sessions = live_session_ids(client, active)?;
    let Some(base) = managed_dir(data, &["tasks", "decision-follow"])? else {
        return Ok(0);
    };
    let base_canonical = fs::canonicalize(&base)?;
    let mut removed = 0;
    for server_entry in sorted_entries(&base)? {
        if removed >= DECISION_FOLLOW_LIMIT {
            break;
        }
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
        let Ok(entries) = sorted_entries(&server_dir) else {
            continue;
        };
        for entry in entries {
            if removed >= DECISION_FOLLOW_LIMIT {
                break;
            }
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
                if root.is_empty() || live_sessions.contains(root) {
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
                            if fs::remove_file(&path).is_ok() {
                                removed += 1;
                            }
                        }
                    }
                }
            } else if let Some(root) = name.strip_suffix(".json.lock") {
                if root.is_empty() || live_sessions.contains(root) {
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
        remove_empty_dir(&server_dir);
    }
    Ok(removed)
}

pub(crate) fn prune_shell_outputs(
    data: &Path,
    client: &Client,
    cutoff: SystemTime,
) -> io::Result<usize> {
    if !has_table::<ShellTable>(client) {
        return Ok(0);
    }
    let snapshot = client.snapshot().map_err(io::Error::other)?;
    let mut live_shells = BTreeSet::new();
    visit::<ShellTable>(&snapshot, |row| {
        if let Ok(id) = row.id.to_utf8() {
            live_shells.insert(id);
        }
        Ok(())
    })
    .map_err(io::Error::other)?;
    let has_projects = has_table::<ProjectTable>(client);
    let mut live_projects = BTreeSet::new();
    if has_projects {
        visit::<ProjectTable>(&snapshot, |row| {
            if let Ok(id) = row.id.to_utf8() {
                live_projects.insert(id);
            }
            Ok(())
        })
        .map_err(io::Error::other)?;
    }
    drop(snapshot);

    let Some(shell_root) = managed_dir(data, &["shell"])? else {
        return Ok(0);
    };
    let shell_canonical = fs::canonicalize(&shell_root)?;
    let mut removed = 0;
    for project_entry in sorted_entries(&shell_root)? {
        if removed >= SHELL_OUTPUTS_LIMIT {
            break;
        }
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
        let Ok(entries) = sorted_entries(&project_dir) else {
            continue;
        };
        for entry in entries {
            if removed >= SHELL_OUTPUTS_LIMIT {
                break;
            }
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(shell_id) = name.strip_suffix(".out").filter(|id| id.starts_with("sh_"))
            else {
                continue;
            };
            let path = entry.path();
            if live_shells.contains(shell_id) || crate::platform::shell::is_output_held(&path) {
                continue;
            }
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
        }
        if has_projects
            && !live_projects.contains(project_name)
            && project_meta
                .modified()
                .is_ok_and(|modified| modified < cutoff)
        {
            remove_empty_dir(&project_dir);
        }
    }
    Ok(removed)
}

fn collect_dir_hashes(
    directory: &Path,
    git: &git::Service,
    git_root_cache: &mut HashMap<PathBuf, Option<PathBuf>>,
    out: &mut BTreeSet<String>,
) {
    out.insert(super::snapshot::worktree_hash(directory));
    let normalized = filesystem::normalize(directory);
    out.insert(super::snapshot::worktree_hash(&normalized));
    if let Ok(canon) = fs::canonicalize(directory) {
        out.insert(super::snapshot::worktree_hash(&canon));
        let root = git_root_cache
            .entry(canon.clone())
            .or_insert_with(|| {
                if !canon
                    .ancestors()
                    .any(|ancestor| ancestor.join(".git").exists())
                {
                    return None;
                }
                git.discover(&canon)
                    .ok()
                    .flatten()
                    .and_then(|repository| fs::canonicalize(&repository.worktree).ok())
            })
            .clone();
        if let Some(worktree) = root {
            out.insert(super::snapshot::worktree_hash(&worktree));
        }
    }
}

pub(crate) fn prune_snapshots(
    data: &Path,
    client: &Client,
    loaded_directories: &[PathBuf],
    git: &git::Service,
    cutoff: SystemTime,
) -> io::Result<usize> {
    let snapshot = client.snapshot().map_err(io::Error::other)?;
    let mut live_projects = BTreeSet::new();
    let mut project_dirs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    visit::<SessionTable>(&snapshot, |row| {
        if let Ok(project_id) = row.project_id.to_utf8() {
            live_projects.insert(project_id.clone());
            if let Ok(directory) = row.directory.to_utf8() {
                project_dirs
                    .entry(project_id)
                    .or_default()
                    .insert(directory);
            }
        }
        Ok(())
    })
    .map_err(io::Error::other)?;
    if has_table::<ProjectTable>(client) {
        visit::<ProjectTable>(&snapshot, |row| {
            if let Ok(project_id) = row.id.to_utf8() {
                live_projects.insert(project_id.clone());
                let entry = project_dirs.entry(project_id).or_default();
                if let Ok(worktree) = row.worktree.to_utf8() {
                    entry.insert(worktree);
                }
                for sandbox in row.sandboxes {
                    if let Ok(dir) = sandbox.to_utf8() {
                        entry.insert(dir);
                    }
                }
            }
            Ok(())
        })
        .map_err(io::Error::other)?;
    }
    if has_table::<DirectoryTable>(client) {
        visit::<DirectoryTable>(&snapshot, |row| {
            if let (Ok(project_id), Ok(directory)) =
                (row.project_id.to_utf8(), row.directory.to_utf8())
            {
                live_projects.insert(project_id.clone());
                project_dirs
                    .entry(project_id)
                    .or_default()
                    .insert(directory);
            }
            Ok(())
        })
        .map_err(io::Error::other)?;
    }
    if has_table::<WorkspaceTable>(client) {
        visit::<WorkspaceTable>(&snapshot, |row| {
            if let (Ok(project_id), Some(directory)) = (
                row.project_id.to_utf8(),
                row.directory.and_then(|dir| dir.to_utf8().ok()),
            ) {
                live_projects.insert(project_id.clone());
                project_dirs
                    .entry(project_id)
                    .or_default()
                    .insert(directory);
            }
            Ok(())
        })
        .map_err(io::Error::other)?;
    }
    drop(snapshot);

    let Some(snapshot_root) = managed_dir(data, &["snapshot"])? else {
        return Ok(0);
    };
    let snapshot_canonical = fs::canonicalize(&snapshot_root)?;
    let mut git_root_cache = HashMap::new();
    let mut global_live_hashes = BTreeSet::new();
    for directory in loaded_directories {
        collect_dir_hashes(directory, git, &mut git_root_cache, &mut global_live_hashes);
    }
    let mut live_hashes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (project_id, directories) in project_dirs {
        let hashes = live_hashes.entry(project_id).or_default();
        for directory in directories {
            collect_dir_hashes(Path::new(&directory), git, &mut git_root_cache, hashes);
        }
    }

    let mut removed = 0;
    for project_entry in sorted_entries(&snapshot_root)? {
        if removed >= SNAPSHOTS_LIMIT {
            break;
        }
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
        let Ok(entries) = sorted_entries(&project_dir) else {
            continue;
        };
        for entry in entries {
            if removed >= SNAPSHOTS_LIMIT {
                break;
            }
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
            let is_live = global_live_hashes.contains(hash)
                || (live_projects.contains(project_id)
                    && live_hashes
                        .get(project_id)
                        .is_some_and(|set| set.contains(hash)));
            if is_live {
                continue;
            }
            match tree_strictly_older(&hash_dir, cutoff) {
                Ok(true) => match remove_tree_nofollow(&project_canonical, &hash_dir) {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => {
                        tracing::warn!(
                            cause = "snapshot_removal_failed",
                            kind = ?error.kind(),
                            "Skipping snapshot directory cleanup entry"
                        );
                    }
                },
                Ok(false) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(
                        cause = "snapshot_inspection_failed",
                        kind = ?error.kind(),
                        "Skipping snapshot directory cleanup entry"
                    );
                }
            }
        }
        if !live_projects.contains(project_id) {
            remove_empty_dir(&project_dir);
        }
    }
    Ok(removed)
}

fn worktree_last_activity(canonical_wt: &Path, git_directory: &Path) -> Option<SystemTime> {
    let mut latest: Option<SystemTime> = None;
    let mut observe = |path: &Path| -> Option<()> {
        let modified = fs::symlink_metadata(path).ok()?.modified().ok()?;
        latest = Some(match latest {
            Some(current) => current.max(modified),
            None => modified,
        });
        Some(())
    };
    observe(canonical_wt)?;
    for entry in fs::read_dir(canonical_wt).ok()? {
        let entry = entry.ok()?;
        let _ = observe(&entry.path());
    }
    let _ = observe(&canonical_wt.join(".git"));
    observe(git_directory)?;
    for entry in fs::read_dir(git_directory).ok()? {
        let entry = entry.ok()?;
        let _ = observe(&entry.path());
    }
    let logs_head = git_directory.join("logs/HEAD");
    if fs::symlink_metadata(&logs_head).is_ok() {
        let _ = observe(&logs_head);
    }
    latest
}

fn has_referencing_session(client: &Client, canonical_wt: &Path) -> io::Result<bool> {
    let snapshot = client.snapshot().map_err(io::Error::other)?;
    let mut referenced = false;
    visit::<SessionTable>(&snapshot, |row| {
        if referenced {
            return Ok(());
        }
        if let Ok(directory) = row.directory.to_utf8() {
            let path = canonical_or_normalized(Path::new(&directory));
            if filesystem::contains(canonical_wt, &path) {
                referenced = true;
            }
        }
        Ok(())
    })
    .map_err(io::Error::other)?;
    drop(snapshot);
    Ok(referenced)
}

pub(crate) fn prune_worktrees(
    data: &Path,
    client: &Client,
    loaded_directories: &Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    git: &git::Service,
    cutoff: SystemTime,
) -> io::Result<WorktreeSweep> {
    let snapshot = client.snapshot().map_err(io::Error::other)?;
    let mut protected_dirs = Vec::new();
    visit::<SessionTable>(&snapshot, |row| {
        if let Ok(directory) = row.directory.to_utf8() {
            protected_dirs.push(canonical_or_normalized(Path::new(&directory)));
        }
        Ok(())
    })
    .map_err(io::Error::other)?;
    if has_table::<WorkspaceTable>(client) {
        visit::<WorkspaceTable>(&snapshot, |row| {
            if let Some(directory) = row.directory.and_then(|dir| dir.to_utf8().ok()) {
                protected_dirs.push(canonical_or_normalized(Path::new(&directory)));
            }
            Ok(())
        })
        .map_err(io::Error::other)?;
    }
    if has_table::<ProjectTable>(client) {
        visit::<ProjectTable>(&snapshot, |row| {
            if let Ok(worktree) = row.worktree.to_utf8() {
                protected_dirs.push(canonical_or_normalized(Path::new(&worktree)));
            }
            Ok(())
        })
        .map_err(io::Error::other)?;
    }
    let mut copy_rows = Vec::new();
    if has_table::<DirectoryTable>(client) {
        visit::<DirectoryTable>(&snapshot, |row| {
            if row.type_.as_ref().and_then(LosslessString::as_str) == Some("copy")
                && row.strategy.as_ref().and_then(LosslessString::as_str) == Some("git_worktree")
            {
                if let Ok(directory) = row.directory.to_utf8() {
                    copy_rows.push((
                        row.project_id,
                        row.directory,
                        canonical_or_normalized(Path::new(&directory)),
                    ));
                }
            } else if let Ok(directory) = row.directory.to_utf8() {
                protected_dirs.push(canonical_or_normalized(Path::new(&directory)));
            }
            Ok(())
        })
        .map_err(io::Error::other)?;
    }
    drop(snapshot);

    for loaded in (loaded_directories)() {
        protected_dirs.push(canonical_or_normalized(&loaded));
    }

    let Some(worktrees_root) = managed_dir(data, &["worktrees"])? else {
        return Ok(WorktreeSweep::default());
    };
    let worktrees_canonical = fs::canonicalize(&worktrees_root)?;
    let mut sweep = WorktreeSweep::default();

    for repo_entry in sorted_entries(&worktrees_root)? {
        if sweep.removed >= WORKTREES_LIMIT {
            break;
        }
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
        let Ok(entries) = sorted_entries(&repo_dir) else {
            continue;
        };
        let mut removed_in_repo = 0;
        for entry in entries {
            if sweep.removed >= WORKTREES_LIMIT {
                break;
            }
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
            if protected_dirs
                .iter()
                .any(|dir| filesystem::contains(&canonical_wt, dir))
            {
                continue;
            }
            let repository = match git.discover(&canonical_wt) {
                Ok(Some(repository)) => repository,
                Ok(None) | Err(_) => {
                    tracing::warn!(
                        cause = "parent_repository_unavailable",
                        "Skipping managed worktree housekeeping"
                    );
                    continue;
                }
            };
            if repository.git_directory == repository.common_directory
                || fs::canonicalize(&repository.worktree).ok().as_deref()
                    != Some(canonical_wt.as_path())
                || worktree::repository_key(&repository, "housekeeping", &canonical_wt)
                    .ok()
                    .as_deref()
                    != Some(repo_key)
            {
                continue;
            }
            if worktree::has_active_locks(&repository)
                || worktree::has_in_progress_operation(&repository)
            {
                continue;
            }
            if !worktree_last_activity(&canonical_wt, &repository.git_directory)
                .is_some_and(|modified| modified < cutoff)
            {
                continue;
            }
            if !matches!(worktree::is_clean(git, &repository), Ok(true)) {
                continue;
            }
            if !matches!(worktree::is_merged_into_default(git, &repository), Ok(true)) {
                continue;
            }
            let current_branch = git.branch(&repository).ok().flatten();
            if (loaded_directories)()
                .into_iter()
                .map(|dir| canonical_or_normalized(&dir))
                .any(|dir| filesystem::contains(&canonical_wt, &dir))
            {
                continue;
            }
            if has_referencing_session(client, &canonical_wt).unwrap_or(true) {
                continue;
            }
            if let Err(error) = worktree::remove(git, &repository, &canonical_wt, false) {
                tracing::warn!(
                    force_required = error.force_required,
                    "Managed worktree removal skipped"
                );
                continue;
            }
            if current_branch.as_deref() == Some(name) {
                let _ = worktree::delete_merged_branch(git, &repository, name);
            }
            let _ = worktree::prune_metadata(git, &repository);
            sweep.removed += 1;
            removed_in_repo += 1;
            for (project_id, raw_directory, canonical_row) in &copy_rows {
                if canonical_row == &canonical_wt {
                    sweep
                        .stale_copy_rows
                        .push((project_id.clone(), raw_directory.clone()));
                }
            }
        }
        if removed_in_repo > 0 || repo_meta.modified().is_ok_and(|modified| modified < cutoff) {
            remove_empty_dir(&repo_dir);
        }
    }
    Ok(sweep)
}
