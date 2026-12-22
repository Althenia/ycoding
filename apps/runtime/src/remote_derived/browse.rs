use super::target;
use crate::{
    convert,
    dispatch::{Failure, Invocation},
};
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BinaryHeap, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Arc, Condvar, LazyLock, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use ycoding_core::{
    exec::{self, spawn_blocking},
    ycoding_schema::LosslessString,
    ycoding_store::workspace_view,
};
use ycoding_protocol::v5;

const MAX_PATH_BYTES: usize = 4096;
const MAX_ENTRIES: usize = 500;
const MAX_BROWSE_WORKERS: usize = 4;
const MAX_BROWSE_QUEUE: usize = 16;
const BROWSE_WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_BROWSE_DEADLINE: Duration = Duration::from_secs(5);
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);
const CHECK_STRIDE: usize = 64;

type BrowseJob = Box<dyn FnOnce() + Send + 'static>;

struct BrowsePoolState {
    queue: VecDeque<BrowseJob>,
    workers: usize,
    idle: usize,
}

struct BrowsePool {
    state: Mutex<BrowsePoolState>,
    available: Condvar,
}

static BROWSE_POOL: LazyLock<BrowsePool> = LazyLock::new(|| BrowsePool {
    state: Mutex::new(BrowsePoolState {
        queue: VecDeque::new(),
        workers: 0,
        idle: 0,
    }),
    available: Condvar::new(),
});

impl BrowsePool {
    fn submit<T: Send + 'static>(
        &'static self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<oneshot::Receiver<T>, Failure> {
        let (tx, rx) = oneshot::channel();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.queue.len() >= MAX_BROWSE_QUEUE {
            return Err(target::error(
                10,
                "Too many concurrent directory browse requests; try again shortly",
            ));
        }
        state.queue.push_back(Box::new(move || {
            let _ = tx.send(work());
        }));
        if state.queue.len() > state.idle && state.workers < MAX_BROWSE_WORKERS {
            state.workers += 1;
            let spawned = thread::Builder::new()
                .name("ycoding-fs-browse".into())
                .spawn(move || self.worker_loop());
            if spawned.is_err() {
                state.workers -= 1;
                state.queue.pop_back();
                return Err(target::error(10, "Directory browse worker unavailable"));
            }
        }
        self.available.notify_one();
        Ok(rx)
    }

    fn worker_loop(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(job) = state.queue.pop_front() {
                drop(state);
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            state.idle += 1;
            let (next, timeout) = self
                .available
                .wait_timeout_while(state, BROWSE_WORKER_IDLE_TIMEOUT, |s| s.queue.is_empty())
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
            state.idle -= 1;
            if state.queue.is_empty() && timeout.timed_out() {
                state.workers -= 1;
                return;
            }
        }
    }

    #[cfg(test)]
    fn active_workers(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .workers
    }
}

#[derive(Eq, PartialEq)]
struct Candidate {
    is_dir: bool,
    folded: String,
    name: String,
    size: Option<u64>,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        (!self.is_dir)
            .cmp(&(!other.is_dir))
            .then_with(|| self.folded.cmp(&other.folded))
            .then_with(|| self.name.cmp(&other.name))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

fn fold_case(name: &str) -> String {
    if name.is_ascii() {
        name.to_ascii_lowercase()
    } else {
        name.to_lowercase()
    }
}

fn compare_key(is_dir: bool, folded: &str, name: &str, worst: &Candidate) -> CmpOrdering {
    (!is_dir)
        .cmp(&(!worst.is_dir))
        .then_with(|| folded.cmp(worst.folded.as_str()))
        .then_with(|| name.cmp(worst.name.as_str()))
}

fn machine_home(core: &crate::Core) -> Result<PathBuf, Failure> {
    core.roots
        .as_ref()
        .map(|roots| roots.home.clone())
        .or_else(std::env::home_dir)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| target::error(10, "Machine home directory is unavailable"))
}

fn expand_directory(raw: &str, home: &Path) -> Result<PathBuf, Failure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PATH_BYTES || trimmed.chars().any(char::is_control)
    {
        return Err(target::error(
            1,
            "Choose an absolute directory of at most 4096 UTF-8 bytes",
        ));
    }
    let expanded = match trimmed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            home.join(rest.trim_start_matches(['/', '\\']))
        }
        Some(_) => {
            return Err(target::error(
                1,
                "Choose an absolute directory or one starting with ~",
            ));
        }
        None => PathBuf::from(trimmed),
    };
    if !expanded.is_absolute() {
        return Err(target::error(
            1,
            "Choose an absolute directory or one starting with ~",
        ));
    }
    let normalized = ycoding_core::platform::filesystem::normalize(&expanded);
    let text = normalized
        .to_str()
        .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
    if text.len() > MAX_PATH_BYTES {
        return Err(target::error(1, "Directory path exceeds 4096 UTF-8 bytes"));
    }
    Ok(normalized)
}

fn validate_folder_name(raw: &str) -> Result<String, Failure> {
    let name = raw.trim();
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(target::error(
            1,
            "Enter a folder name of 1–255 UTF-8 bytes without path separators or control characters",
        ));
    }
    Ok(name.to_owned())
}

fn fs_failure(err: io::Error) -> Failure {
    match err.kind() {
        io::ErrorKind::NotFound => target::error(7, "Directory does not exist"),
        io::ErrorKind::PermissionDenied => {
            target::error(12, "Permission denied for this directory")
        }
        io::ErrorKind::AlreadyExists => target::error(1, "That folder already exists"),
        _ => target::error(10, "Filesystem operation failed"),
    }
}

struct BrowseControl<'a> {
    cancelled: &'a AtomicBool,
    timed_out: &'a AtomicBool,
    deadline: Instant,
}

impl BrowseControl<'_> {
    fn check_active(&self) -> Result<(), Failure> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(target::error(10, "Directory browse cancelled"));
        }
        if self.timed_out.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            self.timed_out.store(true, Ordering::Release);
            return Err(target::error(10, "Directory browse timed out"));
        }
        Ok(())
    }
}

fn browse_directory_sync(
    directory: &Path,
    home_text: &str,
    show_hidden: bool,
    include_files: bool,
    control: &BrowseControl<'_>,
    metadata_fn: impl Fn(&Path) -> io::Result<fs::Metadata>,
) -> Result<v5::FsBrowseResultData, Failure> {
    control.check_active()?;
    let dir_str = directory
        .to_str()
        .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
    let meta = metadata_fn(directory).map_err(fs_failure)?;
    if !meta.is_dir() {
        return Err(target::error(1, "The selected path is not a directory"));
    }
    let dir_prefix_bytes = dir_str.len() + usize::from(!dir_str.ends_with(['/', '\\']));
    let mut heap: BinaryHeap<Candidate> = BinaryHeap::with_capacity(MAX_ENTRIES + 1);
    let mut truncated = false;
    let mut seen = 0usize;

    for item in fs::read_dir(directory).map_err(fs_failure)? {
        seen += 1;
        if seen.is_multiple_of(CHECK_STRIDE) {
            control.check_active()?;
        }
        let Ok(item) = item else {
            continue;
        };
        let raw_name = item.file_name();
        let Some(name_str) = raw_name.to_str() else {
            continue;
        };
        if !show_hidden && name_str.starts_with('.') {
            continue;
        }
        if name_str.len() > 255 || dir_prefix_bytes + name_str.len() > MAX_PATH_BYTES {
            continue;
        }

        let file_type = item.file_type().ok();
        let (is_dir, needs_metadata) = match file_type {
            Some(ft) if ft.is_dir() => (Some(true), false),
            Some(ft) if ft.is_file() => {
                if !include_files {
                    continue;
                }
                (Some(false), true)
            }
            _ => (None, true),
        };

        if let Some(known_dir) = is_dir {
            if heap.len() == MAX_ENTRIES
                && let Some(worst) = heap.peek()
            {
                if !known_dir && worst.is_dir {
                    truncated = true;
                    continue;
                }
                let folded = fold_case(name_str);
                if compare_key(known_dir, &folded, name_str, worst) != CmpOrdering::Less {
                    truncated = true;
                    continue;
                }
                let size = if needs_metadata {
                    control.check_active()?;
                    let path = directory.join(name_str);
                    let Ok(m) = metadata_fn(&path) else {
                        continue;
                    };
                    if !m.is_file() {
                        continue;
                    }
                    Some(m.len())
                } else {
                    None
                };
                heap.pop();
                truncated = true;
                heap.push(Candidate {
                    is_dir: known_dir,
                    folded,
                    name: name_str.to_owned(),
                    size,
                });
                continue;
            }
            let size = if needs_metadata {
                control.check_active()?;
                let path = directory.join(name_str);
                let Ok(m) = metadata_fn(&path) else {
                    continue;
                };
                if !m.is_file() {
                    continue;
                }
                Some(m.len())
            } else {
                None
            };
            heap.push(Candidate {
                is_dir: known_dir,
                folded: fold_case(name_str),
                name: name_str.to_owned(),
                size,
            });
            continue;
        }

        let folded = fold_case(name_str);
        if heap.len() == MAX_ENTRIES
            && truncated
            && let Some(worst) = heap.peek()
            && compare_key(true, &folded, name_str, worst) != CmpOrdering::Less
        {
            continue;
        }
        control.check_active()?;
        let path = directory.join(name_str);
        let Ok(m) = metadata_fn(&path) else {
            continue;
        };
        let (resolved_dir, size) = if m.is_dir() {
            (true, None)
        } else if include_files && m.is_file() {
            (false, Some(m.len()))
        } else {
            continue;
        };
        if heap.len() == MAX_ENTRIES {
            truncated = true;
            if let Some(worst) = heap.peek()
                && compare_key(resolved_dir, &folded, name_str, worst) != CmpOrdering::Less
            {
                continue;
            }
            heap.pop();
        }
        heap.push(Candidate {
            is_dir: resolved_dir,
            folded,
            name: name_str.to_owned(),
            size,
        });
    }

    control.check_active()?;
    let sorted = heap.into_sorted_vec();
    let parent = directory
        .parent()
        .filter(|p| *p != directory)
        .and_then(Path::to_str)
        .map(convert::text);
    let mut entries = Vec::with_capacity(sorted.len());
    for candidate in sorted {
        let full_path = directory.join(&candidate.name);
        let Some(path_str) = full_path.to_str().filter(|p| p.len() <= MAX_PATH_BYTES) else {
            continue;
        };
        entries.push(v5::ConnectorFsBrowseEntry {
            name: convert::text(&candidate.name),
            path: convert::text(path_str),
            r#type: if candidate.is_dir {
                v5::ConnectorFsBrowseEntryType::ConnectorFsbrowseentrytypeDirectory as i32
            } else {
                v5::ConnectorFsBrowseEntryType::ConnectorFsbrowseentrytypeFile as i32
            },
            size: candidate.size,
        });
    }
    Ok(v5::FsBrowseResultData {
        directory: convert::text(dir_str),
        parent,
        home: convert::text(home_text),
        entries,
        truncated,
    })
}

async fn run_browse_isolated(
    directory: PathBuf,
    home_text: String,
    show_hidden: bool,
    include_files: bool,
    cancelled: Arc<AtomicBool>,
    deadline_duration: Duration,
) -> Result<v5::FsBrowseResultData, Failure> {
    if cancelled.load(Ordering::Acquire) {
        return Err(target::error(10, "Directory browse cancelled"));
    }
    let deadline = Instant::now() + deadline_duration;
    let timed_out = Arc::new(AtomicBool::new(false));
    let worker_cancelled = cancelled.clone();
    let worker_timed_out = timed_out.clone();
    let rx = BROWSE_POOL.submit(move || {
        let control = BrowseControl {
            cancelled: &worker_cancelled,
            timed_out: &worker_timed_out,
            deadline,
        };
        browse_directory_sync(
            &directory,
            &home_text,
            show_hidden,
            include_files,
            &control,
            |path| fs::metadata(path),
        )
    })?;

    let cancel_watch = async {
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err(target::error(10, "Directory browse cancelled"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                timed_out.store(true, Ordering::Release);
                return Err(target::error(10, "Directory browse timed out"));
            }
            exec::sleep(remaining.min(CANCEL_POLL_INTERVAL)).await;
        }
    };
    let rx = pin!(rx);
    let watch = pin!(cancel_watch);
    match select(rx, watch).await {
        Either::Left((Ok(result), _)) => result,
        Either::Left((Err(_), _)) => Err(target::error(10, "Directory browse worker failed")),
        Either::Right((err, _)) => err,
    }
}

pub async fn browse(
    invocation: Invocation,
    request: v5::FsBrowseRequest,
) -> Result<v5::FsBrowseResult, Failure> {
    let core = invocation.core()?;
    let home = machine_home(core)?;
    let requested = request
        .payload
        .directory
        .as_ref()
        .map(convert::domain)
        .transpose()?
        .map(|value| {
            value
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid directory path"))
        })
        .transpose()?;
    let directory = match requested
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => expand_directory(raw, &home)?,
        None => ycoding_core::platform::filesystem::normalize(&home),
    };
    let show_hidden = request.payload.show_hidden.unwrap_or(false);
    let include_files = request.payload.include_files.unwrap_or(true);
    let home_text = home
        .to_str()
        .ok_or_else(|| target::error(10, "Machine home directory is not valid UTF-8"))?
        .to_owned();

    let data = run_browse_isolated(
        directory,
        home_text,
        show_hidden,
        include_files,
        invocation.cancelled,
        DEFAULT_BROWSE_DEADLINE,
    )
    .await?;

    Ok(v5::FsBrowseResult { data })
}

pub async fn open_workspace(
    invocation: Invocation,
    request: v5::WorkspaceOpenRequest,
) -> Result<v5::WorkspaceOpenResult, Failure> {
    let core = invocation.core()?.clone();
    let home = machine_home(&core)?;
    let create = request.payload.create.unwrap_or(false);
    let directory = match (
        request.payload.directory.as_ref(),
        request.payload.parent.as_ref(),
        request.payload.name.as_ref(),
    ) {
        (None, Some(parent), Some(name)) => {
            let parent_raw = convert::domain(parent)?
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid parent directory"))?;
            let parent_path = expand_directory(&parent_raw, &home)?;
            let name_raw = convert::domain(name)?
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid folder name"))?;
            let folder_name = validate_folder_name(&name_raw)?;
            let target_path = parent_path.join(&folder_name);
            let target_text = target_path
                .to_str()
                .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
            if target_text.len() > MAX_PATH_BYTES {
                return Err(target::error(1, "Directory path exceeds 4096 UTF-8 bytes"));
            }
            let target_lossless = LosslessString::from(target_text);
            let state = core.state.clone();
            let create_path = target_path.clone();
            let parent_check = parent_path.clone();
            spawn_blocking(move || -> Result<(), Failure> {
                if !fs::metadata(&parent_check).map_err(fs_failure)?.is_dir() {
                    return Err(target::error(1, "Parent path is not a directory"));
                }
                crate::session_placement::bound(&state, &target_lossless).map_err(|_| {
                    target::error(12, "Directory is inside protected runtime state")
                })?;
                fs::create_dir(&create_path).map_err(fs_failure)?;
                Ok(())
            })
            .await
            .map_err(|_| target::error(10, "Folder creation worker failed"))??;
            target_path
        }
        (Some(dir), None, None) => {
            let raw = convert::domain(dir)?
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid directory path"))?;
            let target_path = expand_directory(&raw, &home)?;
            let target_text = target_path
                .to_str()
                .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
            let target_lossless = LosslessString::from(target_text);
            let state = core.state.clone();
            let check_path = target_path.clone();
            spawn_blocking(move || -> Result<(), Failure> {
                crate::session_placement::bound(&state, &target_lossless).map_err(|_| {
                    target::error(12, "Directory is inside protected runtime state")
                })?;
                match fs::metadata(&check_path) {
                    Ok(meta) if meta.is_dir() => Ok(()),
                    Ok(_) => Err(target::error(1, "The selected path is not a directory")),
                    Err(err) if err.kind() == io::ErrorKind::NotFound && create => {
                        fs::create_dir_all(&check_path).map_err(fs_failure)
                    }
                    Err(err) => Err(fs_failure(err)),
                }
            })
            .await
            .map_err(|_| target::error(10, "Directory validation worker failed"))??;
            target_path
        }
        _ => {
            return Err(target::error(
                1,
                "Provide either directory or parent and name",
            ));
        }
    };

    let dir_lossless = LosslessString::from(
        directory
            .to_str()
            .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?,
    );
    let services = core
        .locations
        .location_async(&dir_lossless, None)
        .await
        .map_err(|_| target::error(10, "Directory could not be opened as a workspace"))?;
    core.locations
        .record(&services.info, true)
        .await
        .map_err(|_| target::error(10, "Workspace could not be recorded"))?;

    let normalized_dir = workspace_view::normalize(services.info.directory.as_lossless())
        .unwrap_or_else(|| services.info.directory.as_lossless().clone());
    let view_id = workspace_view::view_id(
        services.info.project.id.as_lossless(),
        &normalized_dir,
        services
            .info
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless()),
    );
    let name = Path::new(convert::readable(&normalized_dir).as_str())
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(convert::text);

    Ok(v5::WorkspaceOpenResult {
        data: v5::WorkspaceOpenResultData {
            workspace: v5::ConnectorWorkspace {
                id: convert::wire(&view_id),
                project_id: convert::wire(services.info.project.id.as_lossless()),
                directory: convert::wire(&normalized_dir),
                workspace_id: services
                    .info
                    .workspace_id
                    .as_ref()
                    .map(|id| convert::wire(id.as_lossless())),
                name,
                branch: None,
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ycoding-browse-test-{}-{label}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn utf8(value: &v5::LosslessString) -> String {
        match &value.encoding {
            Some(v5::lossless_string::Encoding::Utf8(text)) => text.clone(),
            other => panic!("expected utf8 lossless string, got {other:?}"),
        }
    }

    #[test]
    fn browse_top_k_ordering_and_metadata_reduction_across_sizes() {
        for count in [100usize, 1_000, 10_000] {
            let dir = TempDir::new(&format!("count-{count}"));
            fs::create_dir(dir.0.join("DirZ")).unwrap();
            fs::create_dir(dir.0.join("dira")).unwrap();
            fs::create_dir(dir.0.join(".hidden-dir")).unwrap();
            for i in 0..count {
                let name = format!("file_{i:06}.txt");
                fs::File::create(dir.0.join(name)).unwrap();
            }
            let stat_calls = AtomicUsize::new(0);
            let cancelled = AtomicBool::new(false);
            let timed_out = AtomicBool::new(false);
            let control = BrowseControl {
                cancelled: &cancelled,
                timed_out: &timed_out,
                deadline: Instant::now() + Duration::from_secs(10),
            };
            let result = browse_directory_sync(
                &dir.0,
                dir.0.to_str().unwrap(),
                false,
                true,
                &control,
                |path| {
                    stat_calls.fetch_add(1, Ordering::Relaxed);
                    fs::metadata(path)
                },
            )
            .unwrap();
            let expected_len = (count + 2).min(MAX_ENTRIES);
            assert_eq!(result.entries.len(), expected_len);
            assert_eq!(result.truncated, count + 2 > MAX_ENTRIES);
            assert_eq!(utf8(&result.entries[0].name), "dira");
            assert_eq!(
                result.entries[0].r#type,
                v5::ConnectorFsBrowseEntryType::ConnectorFsbrowseentrytypeDirectory as i32
            );
            assert_eq!(utf8(&result.entries[1].name), "DirZ");
            assert_eq!(utf8(&result.entries[2].name), "file_000000.txt");
            assert_eq!(
                utf8(&result.entries[expected_len - 1].name),
                format!("file_{:06}.txt", expected_len - 3)
            );
            if count == 10_000 {
                let calls = stat_calls.load(Ordering::Relaxed);
                assert!(
                    calls < count,
                    "top-K selection should avoid stat on every file (got {calls} for {count} files)"
                );
            }
        }
    }

    #[test]
    fn browse_handles_100k_entries_bounded_fast() {
        let dir = TempDir::new("100k");
        for i in 0..100_000usize {
            let name = format!("f_{i:06}");
            fs::File::create(dir.0.join(name)).unwrap();
        }
        let stat_calls = AtomicUsize::new(0);
        let cancelled = AtomicBool::new(false);
        let timed_out = AtomicBool::new(false);
        let started = Instant::now();
        let control = BrowseControl {
            cancelled: &cancelled,
            timed_out: &timed_out,
            deadline: Instant::now() + Duration::from_secs(30),
        };
        let result = browse_directory_sync(
            &dir.0,
            dir.0.to_str().unwrap(),
            false,
            true,
            &control,
            |path| {
                stat_calls.fetch_add(1, Ordering::Relaxed);
                fs::metadata(path)
            },
        )
        .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(result.entries.len(), MAX_ENTRIES);
        assert!(result.truncated);
        assert_eq!(utf8(&result.entries[0].name), "f_000000");
        assert_eq!(utf8(&result.entries[MAX_ENTRIES - 1].name), "f_000499");
        let calls = stat_calls.load(Ordering::Relaxed);
        assert!(
            calls < 20_000,
            "100k browse should avoid full metadata scan (got {calls} stats in {elapsed:?})"
        );
    }

    #[test]
    fn browse_handles_deep_paths_long_names_disappearing_and_permissions() {
        let dir = TempDir::new("edges");
        let long_name = "a".repeat(250);
        fs::File::create(dir.0.join(&long_name)).unwrap();
        fs::File::create(dir.0.join("vanished.txt")).unwrap();
        fs::File::create(dir.0.join("surviving.txt")).unwrap();

        let cancelled = AtomicBool::new(false);
        let timed_out = AtomicBool::new(false);
        let control = BrowseControl {
            cancelled: &cancelled,
            timed_out: &timed_out,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        let result = browse_directory_sync(
            &dir.0,
            dir.0.to_str().unwrap(),
            false,
            true,
            &control,
            |path| {
                if path.file_name().and_then(|n| n.to_str()) == Some("vanished.txt") {
                    return Err(io::Error::new(io::ErrorKind::NotFound, "disappeared"));
                }
                fs::metadata(path)
            },
        )
        .unwrap();
        let names: Vec<String> = result.entries.iter().map(|e| utf8(&e.name)).collect();
        assert_eq!(names, vec![long_name, "surviving.txt".to_owned()]);

        let mut deep = dir.0.clone();
        for i in 0..20 {
            deep = deep.join(format!("seg_{i:02}_{}", "d".repeat(32)));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::File::create(deep.join("leaf.txt")).unwrap();
        let deep_res = browse_directory_sync(
            &deep,
            dir.0.to_str().unwrap(),
            false,
            true,
            &control,
            |path| fs::metadata(path),
        )
        .unwrap();
        assert_eq!(deep_res.entries.len(), 1);
        assert_eq!(utf8(&deep_res.entries[0].name), "leaf.txt");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = TempDir::new("noperm");
            fs::set_permissions(&locked.0, fs::Permissions::from_mode(0o000)).unwrap();
            let err = browse_directory_sync(
                &locked.0,
                dir.0.to_str().unwrap(),
                false,
                true,
                &control,
                |path| fs::metadata(path),
            )
            .unwrap_err();
            assert_eq!(
                err,
                target::error(12, "Permission denied for this directory")
            );
        }
    }

    #[test]
    fn browse_respects_cancellation_and_slow_metadata_deadline() {
        let dir = TempDir::new("cancel-deadline");
        for i in 0..200usize {
            fs::File::create(dir.0.join(format!("item_{i:04}.txt"))).unwrap();
        }
        let cancelled = AtomicBool::new(true);
        let timed_out = AtomicBool::new(false);
        let cancelled_control = BrowseControl {
            cancelled: &cancelled,
            timed_out: &timed_out,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        let err = browse_directory_sync(
            &dir.0,
            dir.0.to_str().unwrap(),
            false,
            true,
            &cancelled_control,
            |path| fs::metadata(path),
        )
        .unwrap_err();
        assert_eq!(err, target::error(10, "Directory browse cancelled"));

        let cancelled = AtomicBool::new(false);
        let timed_out = AtomicBool::new(false);
        let timeout_control = BrowseControl {
            cancelled: &cancelled,
            timed_out: &timed_out,
            deadline: Instant::now() + Duration::from_millis(20),
        };
        let err = browse_directory_sync(
            &dir.0,
            dir.0.to_str().unwrap(),
            false,
            true,
            &timeout_control,
            |path| {
                thread::sleep(Duration::from_millis(5));
                fs::metadata(path)
            },
        )
        .unwrap_err();
        assert_eq!(err, target::error(10, "Directory browse timed out"));
    }

    #[test]
    fn queued_browse_reserves_the_idle_worker_before_it_wakes() {
        static POOL: LazyLock<BrowsePool> = LazyLock::new(|| BrowsePool {
            state: Mutex::new(BrowsePoolState {
                queue: VecDeque::from([Box::new(|| {}) as BrowseJob]),
                workers: 1,
                idle: 1,
            }),
            available: Condvar::new(),
        });
        let _second = POOL.submit(|| ()).unwrap();
        assert_eq!(POOL.active_workers(), 2);
    }

    #[compio::test]
    async fn stalled_browse_does_not_block_spawn_read_blocking() {
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let mut guards = Vec::new();
        for _ in 0..MAX_BROWSE_WORKERS {
            let signal = release.clone();
            guards.push(
                BROWSE_POOL
                    .submit(move || {
                        let (lock, cvar) = &*signal;
                        let mut done = lock.lock().unwrap();
                        while !*done {
                            done = cvar.wait(done).unwrap();
                        }
                    })
                    .unwrap(),
            );
        }

        let started = Instant::now();
        let read_result = exec::spawn_read_blocking(|| 42usize).await.unwrap();
        assert_eq!(read_result, 42);
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "ordinary read blocking pool was delayed by stalled browse pool"
        );
        assert_eq!(BROWSE_POOL.active_workers(), MAX_BROWSE_WORKERS);

        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        for rx in guards {
            rx.await.unwrap();
        }
    }
}
