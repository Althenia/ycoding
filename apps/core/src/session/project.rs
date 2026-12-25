use super::{
    cow_btree::{CowBTreeMap, CowBTreeSet},
    index::{SessionEntry, SessionKey},
    store::Service,
};
use futures_util::future::BoxFuture;
use maitake_sync::WaitQueue;
use std::{
    cmp::Reverse,
    collections::BTreeSet,
    ops::Bound,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll},
    time::{Duration, Instant},
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, project as contract, schema::NonNegativeInt,
};
use ycoding_store::{
    Error, KeyPart,
    project::{Directory, DirectoryTable, Project, ProjectTable},
    session::{self, SessionTable},
    tuple_key,
};

pub struct InventoryQuery {
    pub limit: usize,
    pub search: Option<LosslessString>,
    pub after: Option<contract::InventoryAnchor>,
}

pub struct InventoryPage {
    pub data: Vec<contract::InventoryEntry>,
    pub next: Option<contract::InventoryAnchor>,
}

const PROBE_CONCURRENCY: usize = 8;
const PROBE_WAIT: Duration = Duration::from_secs(1);
const MAX_GIT_METADATA_BYTES: usize = 4096;
const MAX_BRANCH_UTF16_UNITS: usize = 255;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DirectoryObservation {
    available: bool,
    branch: Option<LosslessString>,
}

struct DirectoryProbe {
    started: Instant,
    observation: Arc<Availability>,
    result: BoxFuture<'static, Result<Option<DirectoryObservation>, Error>>,
}

#[cfg(test)]
type StatGate = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
pub(super) struct DirectoryProbes {
    active: Mutex<Vec<(Arc<str>, Instant)>>,
    released: WaitQueue,
    #[cfg(test)]
    stat_gate: Mutex<Option<StatGate>>,
}

struct ProbeLease {
    owner: Arc<DirectoryProbes>,
    path: Arc<str>,
}

impl Drop for ProbeLease {
    fn drop(&mut self) {
        self.owner
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(path, _)| !Arc::ptr_eq(path, &self.path));
        self.owner.released.wake_all();
    }
}

fn outside_active_roots(active: &[(Arc<str>, Instant)], path: &str) -> bool {
    let first = Path::new(active[0].0.as_ref());
    let shared_depth = |other: &str| {
        first
            .components()
            .zip(Path::new(other).components())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let split = active[1..]
        .iter()
        .map(|(held, _)| shared_depth(held))
        .min()
        .expect("last slot requires other active probes");
    if shared_depth(path) < split {
        return true;
    }
    let Some(candidate) = Path::new(path).components().nth(split) else {
        return false;
    };
    let mut roots = BTreeSet::new();
    let mut grouped = false;
    for root in active
        .iter()
        .filter_map(|(held, _)| Path::new(held.as_ref()).components().nth(split))
    {
        if root == candidate {
            return false;
        }
        grouped |= !roots.insert(root);
    }
    grouped
}

impl DirectoryProbes {
    async fn reserve(self: &Arc<Self>, path: &str) -> Result<Option<ProbeLease>, Error> {
        loop {
            let mut released = std::pin::pin!(self.released.wait());
            {
                let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
                if active.iter().any(|(held, _)| held.as_ref() == path) {
                    return Ok(None);
                }
                if active.len() < PROBE_CONCURRENCY - 1
                    || (active.len() == PROBE_CONCURRENCY - 1
                        && outside_active_roots(&active, path))
                {
                    let path: Arc<str> = path.into();
                    active.push((path.clone(), Instant::now()));
                    return Ok(Some(ProbeLease {
                        owner: self.clone(),
                        path,
                    }));
                }
                if active
                    .iter()
                    .all(|(_, since)| since.elapsed() >= PROBE_WAIT)
                {
                    return Ok(None);
                }
                let _ = released.as_mut().subscribe();
            }
            released.await.map_err(|_| Error::Closed)?;
        }
    }

    async fn available(
        self: &Arc<Self>,
        path: &str,
    ) -> Result<Option<DirectoryObservation>, Error> {
        let Some(lease) = self.reserve(path).await? else {
            return Ok(None);
        };
        #[cfg(test)]
        let gate = self.stat_gate.lock().unwrap().clone();
        crate::exec::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(gate) = gate {
                gate(&lease.path);
            }
            let directory = Path::new(lease.path.as_ref());
            let available = directory.is_dir();
            let branch = if available {
                read_branch(directory)
            } else {
                None
            };
            Some(DirectoryObservation { available, branch })
        })
        .await
        .map_err(|error| {
            if error.is_overloaded() {
                Error::QueueFull
            } else {
                Error::Closed
            }
        })
    }
}

pub(super) const RECONCILE_INTERVAL: Duration = Duration::from_secs(5);
const MAX_AGE: Duration = Duration::from_secs(30);
const OBSERVATION_BATCH: usize = 64;

fn strip_single_newline(text: &str) -> Option<&str> {
    text.strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .or(Some(text))
        .filter(|line| !line.contains(['\r', '\n']))
}

fn read_regular_bounded(path: &Path, max_bytes: usize) -> Option<String> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > max_bytes as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > max_bytes || bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn same_file(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (left, right);
        true
    }
}

fn parse_head_branch(text: &str) -> Option<LosslessString> {
    let line = strip_single_newline(text)?;
    let branch = line.strip_prefix("ref: refs/heads/")?;
    if branch.is_empty()
        || branch.encode_utf16().count() > MAX_BRANCH_UTF16_UNITS
        || branch.chars().any(char::is_control)
    {
        return None;
    }
    Some(LosslessString::from(branch))
}

fn read_branch(directory: &Path) -> Option<LosslessString> {
    let dot_git = directory.join(".git");
    let dot_meta = std::fs::symlink_metadata(&dot_git).ok()?;
    if dot_meta.file_type().is_symlink() {
        return None;
    }
    let head_path = if dot_meta.is_dir() {
        dot_git.join("HEAD")
    } else if dot_meta.is_file() {
        let content = read_regular_bounded(&dot_git, MAX_GIT_METADATA_BYTES)?;
        let target = strip_single_newline(&content)?.strip_prefix("gitdir: ")?;
        if target.is_empty() {
            return None;
        }
        let raw_gitdir = if Path::new(target).is_absolute() {
            Path::new(target).to_path_buf()
        } else {
            directory.join(target)
        };
        let gitdir_meta = std::fs::symlink_metadata(&raw_gitdir).ok()?;
        if !gitdir_meta.is_dir() {
            return None;
        }
        let gitdir = std::fs::canonicalize(&raw_gitdir).ok()?;
        let dir_canon = std::fs::canonicalize(directory).ok()?;
        let expected_link = dir_canon.join(".git");

        let back_text = read_regular_bounded(&gitdir.join("gitdir"), MAX_GIT_METADATA_BYTES)?;
        let back_target = strip_single_newline(&back_text)?;
        if back_target.is_empty() {
            return None;
        }
        let back_raw = if Path::new(back_target).is_absolute() {
            Path::new(back_target).to_path_buf()
        } else {
            gitdir.join(back_target)
        };
        let back_meta = std::fs::symlink_metadata(&back_raw).ok()?;
        if back_meta.file_type().is_symlink() || !back_meta.is_file() {
            return None;
        }
        let back_parent = std::fs::canonicalize(back_raw.parent()?).ok()?;
        if back_parent.join(back_raw.file_name()?) != expected_link
            || !same_file(&dot_meta, &back_meta)
        {
            return None;
        }

        let common_text = read_regular_bounded(&gitdir.join("commondir"), MAX_GIT_METADATA_BYTES)?;
        let common_target = strip_single_newline(&common_text)?;
        if common_target.is_empty() {
            return None;
        }
        let common_raw = if Path::new(common_target).is_absolute() {
            Path::new(common_target).to_path_buf()
        } else {
            gitdir.join(common_target)
        };
        let common_meta = std::fs::symlink_metadata(&common_raw).ok()?;
        if !common_meta.is_dir() {
            return None;
        }
        let common = std::fs::canonicalize(&common_raw).ok()?;
        if gitdir.parent() != Some(common.join("worktrees").as_path()) {
            return None;
        }
        gitdir.join("HEAD")
    } else {
        return None;
    };
    let head = read_regular_bounded(&head_path, MAX_GIT_METADATA_BYTES)?;
    parse_head_branch(&head)
}

#[derive(Clone)]
struct Observed {
    at: Instant,
    available: bool,
    branch: Option<LosslessString>,
}

#[derive(Default)]
struct Availability(Mutex<Option<Observed>>);

impl Availability {
    fn published_state(&self) -> (bool, Option<LosslessString>) {
        let guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(observed) = guard.as_ref() else {
            return (false, None);
        };
        if observed.available && observed.at.elapsed() <= MAX_AGE {
            (true, observed.branch.clone())
        } else {
            (false, None)
        }
    }

    #[cfg(test)]
    fn published(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|observed| observed.available && observed.at.elapsed() <= MAX_AGE)
    }

    fn published_branch(&self) -> Option<LosslessString> {
        let guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let observed = guard.as_ref()?;
        if observed.available && observed.at.elapsed() <= MAX_AGE {
            observed.branch.clone()
        } else {
            None
        }
    }
}

pub(super) struct ObservationBatch {
    paths: std::vec::IntoIter<(LosslessString, Arc<Availability>)>,
    running: Vec<DirectoryProbe>,
    pub(super) next: Option<LosslessString>,
}

impl ObservationBatch {
    pub(super) fn is_empty(&self) -> bool {
        self.paths.len() == 0 && self.running.is_empty()
    }

    pub(super) fn advance(
        &mut self,
        probes: &Arc<DirectoryProbes>,
        context: &mut Context<'_>,
    ) -> Result<Option<Instant>, Error> {
        let mut cursor = 0;
        loop {
            while self.running.len() < PROBE_CONCURRENCY {
                let Some((path, observation)) = self.paths.next() else {
                    break;
                };
                let probes = probes.clone();
                self.running.push(DirectoryProbe {
                    started: Instant::now(),
                    observation,
                    result: Box::pin(async move { probes.available(&text(&path)).await }),
                });
            }
            let Some(probe) = self.running.get_mut(cursor) else {
                break;
            };
            if probe.started.elapsed() < PROBE_WAIT {
                let Poll::Ready(result) = probe.result.as_mut().poll(context) else {
                    cursor += 1;
                    continue;
                };
                if let Some(observed) = result? {
                    let mut current = probe
                        .observation
                        .0
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if current
                        .as_ref()
                        .is_none_or(|previous| probe.started > previous.at)
                    {
                        *current = Some(Observed {
                            at: probe.started,
                            available: observed.available,
                            branch: observed.branch,
                        });
                    }
                }
            }
            self.running.swap_remove(cursor);
        }
        Ok(self
            .running
            .iter()
            .map(|probe| probe.started + PROBE_WAIT)
            .min())
    }
}

type Place = (LosslessString, LosslessString);
type InventoryKey = (SessionKey, SessionKey, SessionKey);
type ListingKey = (Reverse<i64>, SessionKey);

#[derive(Clone, Default)]
pub(super) struct ProjectIndex {
    projects: CowBTreeMap<LosslessString, Arc<Project>>,
    order: CowBTreeMap<ListingKey, Arc<Project>>,
    directories: CowBTreeMap<LosslessString, CowBTreeMap<ListingKey, Arc<Directory>>>,
    directory_keys: CowBTreeMap<Vec<u8>, Place>,
    places: CowBTreeMap<LosslessString, CowBTreeMap<LosslessString, Activity>>,
    candidates: CowBTreeMap<InventoryKey, Arc<InventoryCandidate>>,
    paths: CowBTreeMap<LosslessString, (usize, Arc<Availability>)>,
    pub(super) paths_revision: u64,
    search: CowBTreeMap<u32, CowBTreeSet<InventoryKey>>,
}

#[derive(Clone, Default)]
struct Activity {
    directory: Option<Arc<Directory>>,
    times: CowBTreeMap<i64, u64>,
    count: u64,
}

#[derive(Clone)]
struct InventoryCandidate {
    project_id: LosslessString,
    project_name: Option<LosslessString>,
    project_worktree: LosslessString,
    directory: LosslessString,
    strategy: Option<LosslessString>,
    sessions: u64,
    time_active: i64,
    availability: Arc<Availability>,
    search_directory: String,
    search_name: Option<String>,
}

fn ordered(value: &LosslessString) -> SessionKey {
    SessionKey::new(value.clone(), text(value))
}

impl InventoryCandidate {
    fn grams(&self) -> BTreeSet<u32> {
        std::iter::once(self.search_directory.as_str())
            .chain(self.search_name.as_deref())
            .flat_map(|s| (1..=3).flat_map(move |width| grams(s.as_bytes(), width)))
            .collect()
    }
}

impl ProjectIndex {
    pub(super) fn observations(&self, after: Option<&LosslessString>) -> ObservationBatch {
        let mut paths = self.paths.range((
            after.map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
        ));
        let batch = paths
            .by_ref()
            .take(OBSERVATION_BATCH)
            .map(|(path, (_, state))| (path.clone(), state.clone()))
            .collect::<Vec<_>>();
        let next = paths
            .next()
            .and_then(|_| batch.last().map(|(path, _)| path.clone()));
        ObservationBatch {
            paths: batch.into_iter(),
            running: Vec::with_capacity(PROBE_CONCURRENCY),
            next,
        }
    }

    pub(super) fn recorded(&self, id: &LosslessString) -> bool {
        self.projects.contains_key(id)
    }

    pub(super) fn project(&mut self, id: &LosslessString, row: Option<Project>) {
        let previous = self.projects.remove(id);
        let moved = previous.as_ref().map(|p| (&p.worktree, &p.name))
            != row.as_ref().map(|p| (&p.worktree, &p.name));
        if let Some(old) = previous {
            self.order.remove(&(Reverse(old.time_updated), ordered(id)));
            if moved && let Some(places) = self.places.get(id).cloned() {
                for dir in places.keys() {
                    self.remove_candidate(&(ordered(&old.worktree), ordered(id), ordered(dir)));
                }
            }
        }
        if let Some(project) = row {
            let project = Arc::new(project);
            self.order.insert(
                (Reverse(project.time_updated), ordered(id)),
                project.clone(),
            );
            self.projects.insert(id.clone(), project);
            if moved && let Some(places) = self.places.get(id).cloned() {
                for dir in places.keys() {
                    self.refresh(id, dir);
                }
            }
        }
    }

    pub(super) fn directory(&mut self, key: &[u8], row: Option<Directory>) {
        if let Some((id, dir)) = self.directory_keys.remove(key) {
            if let Some(old) = self.activity(&id, &dir).directory.take()
                && let Some(dirs) = self.directories.get_mut(&id)
            {
                dirs.remove(&(Reverse(old.time_created), ordered(&dir)));
                if dirs.is_empty() {
                    self.directories.remove(&id);
                }
            }
            if row.is_none() {
                self.refresh(&id, &dir);
            }
        }
        if let Some(row) = row {
            let id = row.project_id.clone();
            let dir = row.directory.clone();
            let row = Arc::new(row);
            self.directory_keys
                .insert(key.to_vec(), (id.clone(), dir.clone()));
            self.activity(&id, &dir).directory = Some(row.clone());
            let mut dirs = self.directories.remove(&id).unwrap_or_default();
            dirs.insert((Reverse(row.time_created), ordered(&dir)), row);
            self.directories.insert(id.clone(), dirs);
            self.refresh(&id, &dir);
        }
    }

    fn activity(&mut self, id: &LosslessString, dir: &LosslessString) -> &mut Activity {
        if !self.places.contains_key(id) {
            self.places.insert(id.clone(), CowBTreeMap::new());
        }
        let places = self.places.get_mut(id).expect("project places");
        if !places.contains_key(dir) {
            places.insert(dir.clone(), Activity::default());
        }
        places.get_mut(dir).expect("directory activity")
    }

    pub(super) fn session(&mut self, old: Option<&SessionEntry>, new: Option<&SessionEntry>) {
        fn place(entry: &SessionEntry) -> (&LosslessString, &LosslessString, i64) {
            (
                entry.info.project_id.as_lossless(),
                entry.info.location.directory.as_lossless(),
                entry.updated,
            )
        }
        let old = old.map(place);
        let new = new.map(place);
        if old == new {
            return;
        }
        if let Some((id, dir, time)) = old {
            let state = self.activity(id, dir);
            state.count -= 1;
            let n = state.times.get_mut(&time).expect("indexed session time");
            *n -= 1;
            if *n == 0 {
                state.times.remove(&time);
            }
            if !new.is_some_and(|(p, d, _)| id == p && dir == d) {
                self.refresh(id, dir);
            }
        }
        if let Some((id, dir, time)) = new {
            let state = self.activity(id, dir);
            state.count += 1;
            if let Some(n) = state.times.get_mut(&time) {
                *n += 1;
            } else {
                state.times.insert(time, 1);
            }
            self.refresh(id, dir);
        }
    }

    fn remove_candidate(&mut self, key: &InventoryKey) {
        if let Some(candidate) = self.candidates.remove(key) {
            let (count, _) = self
                .paths
                .get_mut(&candidate.directory)
                .expect("indexed directory");
            *count -= 1;
            if *count == 0 {
                self.paths.remove(&candidate.directory);
                self.paths_revision += 1;
            }
            for gram in candidate.grams() {
                if let Some(items) = self.search.get_mut(&gram) {
                    items.remove(key);
                    if items.is_empty() {
                        self.search.remove(&gram);
                    }
                }
            }
        }
    }

    fn refresh(&mut self, id: &LosslessString, dir: &LosslessString) {
        let Some(places) = self.places.get(id) else {
            return;
        };
        let Some(state) = places.get(dir) else { return };
        let key = self
            .projects
            .get(id)
            .map(|p| (ordered(&p.worktree), ordered(id), ordered(dir)));
        if state.count == 0 && state.directory.is_none() {
            let places = self.places.get_mut(id).expect("project places");
            places.remove(dir);
            if places.is_empty() {
                self.places.remove(id);
            }
            if let Some(key) = key {
                self.remove_candidate(&key);
            }
            return;
        }
        let Some(key) = key else { return };
        let project = self.projects.get(id).expect("recorded project");
        let row = state.directory.as_deref();
        let time_active = state
            .times
            .last_key_value()
            .map_or(0, |(time, _)| *time)
            .max(row.map_or(0, |d| d.time_created));
        let strategy = row.and_then(|d| d.strategy.clone());
        if let Some(candidate) = self.candidates.get_mut(&key) {
            let candidate = Arc::make_mut(candidate);
            candidate.strategy = strategy;
            candidate.sessions = state.count;
            candidate.time_active = time_active;
            return;
        }
        let availability = if let Some((count, observation)) = self.paths.get_mut(dir) {
            *count += 1;
            observation.clone()
        } else {
            self.paths_revision += 1;
            let observation = Arc::new(Availability::default());
            self.paths.insert(dir.clone(), (1, observation.clone()));
            observation
        };
        let candidate = InventoryCandidate {
            availability,
            project_id: id.clone(),
            project_name: project.name.clone(),
            project_worktree: project.worktree.clone(),
            directory: dir.clone(),
            strategy,
            sessions: state.count,
            time_active,
            search_directory: key.2.text().to_ascii_lowercase(),
            search_name: project
                .name
                .as_ref()
                .map(|name| text(name).to_ascii_lowercase()),
        };
        for gram in candidate.grams() {
            if let Some(items) = self.search.get_mut(&gram) {
                items.insert(key.clone());
            } else {
                let mut items = CowBTreeSet::new();
                items.insert(key.clone());
                self.search.insert(gram, items);
            }
        }
        self.candidates.insert(key, Arc::new(candidate));
    }

    fn page(&self, query: &InventoryQuery) -> Result<InventoryPage, Error> {
        let after = query.after.as_ref().map(|a| {
            (
                ordered(a.project_worktree.as_lossless()),
                ordered(a.project_id.as_lossless()),
                ordered(a.directory.as_lossless()),
            )
        });
        let bounds = (
            after.as_ref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
        );
        let search = query
            .search
            .as_ref()
            .map(|s| text(s).trim().to_ascii_lowercase())
            .unwrap_or_default();
        if search.is_empty() {
            return inventory_page(
                self.candidates.range(bounds).map(|(_, v)| v.as_ref()),
                query,
            );
        }
        let empty = CowBTreeSet::new();
        let postings = grams(search.as_bytes(), search.len().min(3))
            .map(|gram| self.search.get(&gram).unwrap_or(&empty))
            .min_by_key(|rows| rows.len())
            .unwrap_or(&empty);
        inventory_page(
            postings
                .range(bounds)
                .filter_map(|key| self.candidates.get(key))
                .map(Arc::as_ref)
                .filter(|c| {
                    c.search_directory.contains(&search)
                        || c.search_name
                            .as_ref()
                            .is_some_and(|name| name.contains(&search))
                }),
            query,
        )
    }

    pub(super) fn directory_branch(&self, directory: &LosslessString) -> Option<LosslessString> {
        self.paths
            .get(directory)
            .and_then(|(_, observation)| observation.published_branch())
    }
}

pub struct DirectoryBranches(Arc<super::index::SessionIndexSnapshot>);

impl DirectoryBranches {
    pub fn get(&self, directory: &LosslessString) -> Option<LosslessString> {
        self.0.projects.directory_branch(directory)
    }
}

impl Service {
    pub fn directory_branches_snapshot(&self) -> Result<DirectoryBranches, Error> {
        Ok(DirectoryBranches(self.index_snapshot()?))
    }
    pub fn project_list(&self) -> Result<Vec<contract::Info>, Error> {
        self.index_snapshot()?
            .projects
            .order
            .values()
            .map(|p| project_info(p))
            .collect()
    }
    pub fn project_directories(
        &self,
        id: &LosslessString,
    ) -> Result<Vec<contract::Directory>, Error> {
        self.index_snapshot()?
            .projects
            .directories
            .get(id)
            .into_iter()
            .flat_map(|dirs| dirs.values())
            .map(|dir| project_directory(dir))
            .collect()
    }
    pub fn project_inventory(&self, query: &InventoryQuery) -> Result<InventoryPage, Error> {
        self.index_snapshot()?.projects.page(query)
    }
    pub async fn project_list_staged_async(&self) -> Result<Vec<contract::Info>, Error> {
        self.project_list()
    }
    pub async fn project_directories_staged_async(
        &self,
        id: &LosslessString,
    ) -> Result<Vec<contract::Directory>, Error> {
        self.project_directories(id)
    }
    pub async fn project_inventory_staged_async(
        &self,
        query: &InventoryQuery,
    ) -> Result<InventoryPage, Error> {
        self.project_inventory(query)
    }
}

fn grams(bytes: &[u8], width: usize) -> impl Iterator<Item = u32> + '_ {
    bytes.windows(width).map(move |window| {
        window
            .iter()
            .fold(width as u32, |key, byte| (key << 8) | u32::from(*byte))
    })
}

fn inventory_page<'a>(
    mut candidates: impl Iterator<Item = &'a InventoryCandidate>,
    query: &InventoryQuery,
) -> Result<InventoryPage, Error> {
    let page = candidates.by_ref().take(query.limit).collect::<Vec<_>>();
    let has_more = candidates.next().is_some();
    let next = if has_more {
        page.last()
            .map(|candidate| {
                Ok::<_, Error>(contract::InventoryAnchor {
                    project_worktree: ycoding_schema::schema::AbsolutePath::new(
                        candidate.project_worktree.clone(),
                    )
                    .map_err(|error| Error::Record(Box::new(error)))?,
                    project_id: contract::Id::new(candidate.project_id.clone())
                        .map_err(|error| Error::Record(Box::new(error)))?,
                    directory: ycoding_schema::schema::AbsolutePath::new(
                        candidate.directory.clone(),
                    )
                    .map_err(|error| Error::Record(Box::new(error)))?,
                })
            })
            .transpose()?
    } else {
        None
    };
    let data = page
        .into_iter()
        .map(|candidate| {
            let sessions = i64::try_from(candidate.sessions)
                .map_err(|_| Error::Rejected("project session count exceeds supported range"))?;
            let time_active = candidate.time_active.max(0);
            let (available, branch) = candidate.availability.published_state();
            Ok(contract::InventoryEntry {
                project_id: contract::Id::new(candidate.project_id.clone())
                    .map_err(|error| Error::Record(Box::new(error)))?,
                project_name: candidate.project_name.clone(),
                project_worktree: ycoding_schema::schema::AbsolutePath::new(
                    candidate.project_worktree.clone(),
                )
                .map_err(|error| Error::Record(Box::new(error)))?,
                directory: ycoding_schema::schema::AbsolutePath::new(candidate.directory.clone())
                    .map_err(|error| Error::Record(Box::new(error)))?,
                strategy: candidate.strategy.clone(),
                sessions: NonNegativeInt::new(sessions)
                    .map_err(|error| Error::Record(Box::new(error)))?,
                time_active: NonNegativeInt::new(time_active)
                    .map_err(|error| Error::Record(Box::new(error)))?,
                available,
                branch,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(InventoryPage { data, next })
}

impl Service {
    pub async fn project_forget(
        &self,
        project_id: &LosslessString,
        directory: &LosslessString,
    ) -> Result<bool, Error> {
        let sessions = {
            let index = self.index_snapshot()?;
            index
                .scope_orders_for_directory(directory)
                .into_iter()
                .flat_map(|orders| orders.by_updated.iter())
                .map(|entry| entry.key.id())
                .filter(|id| {
                    index
                        .get(id)
                        .is_some_and(|entry| entry.info.project_id.as_lossless() == project_id)
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        for id in &sessions {
            for member in super::removal::family_in_snapshot(&self.client.snapshot()?, id)? {
                let member = ycoding_schema::session::Id::new(member)
                    .map_err(|error| Error::Record(Box::new(error)))?;
                self.forks_ready(&member).await?;
            }
        }
        let project_id = project_id.clone();
        let directory = directory.clone();
        let created = chrono::Utc::now().timestamp_millis();
        let forgotten = self
            .client
            .submit(move |tx| {
                for id in sessions {
                    if tx.get::<SessionTable>(&super::key(&id))?.is_none_or(|row| {
                        row.project_id != project_id || row.directory != directory
                    }) {
                        continue;
                    }
                    let family = super::removal::family(tx, &id)?;
                    super::removal::delete(tx, &family, created)?;
                    for member in family {
                        session::delete(tx, &member)?;
                    }
                }
                tx.delete::<DirectoryTable>(&tuple_key(&[
                    KeyPart::String(&project_id),
                    KeyPart::String(&directory),
                ]))
            })?
            .await?;
        let client = self.client.clone();
        crate::exec::spawn(async move { super::removal::finish(&client).await }).detach();
        Ok(forgotten)
    }

    pub async fn record_project(
        &self,
        project: Project,
        directory: Option<LosslessString>,
    ) -> Result<(), Error> {
        self.client
            .submit(move |tx| {
                if tx.get::<ProjectTable>(&super::key(&project.id))?.is_none() {
                    ProjectTable::insert(tx, &project)?;
                }
                let Some(directory) = directory else {
                    return Ok(());
                };
                let key = tuple_key(&[KeyPart::String(&project.id), KeyPart::String(&directory)]);
                if tx.get::<DirectoryTable>(&key)?.is_none() {
                    tx.put::<DirectoryTable>(&Directory {
                        project_id: project.id.clone(),
                        directory,
                        type_: None,
                        strategy: None,
                        time_created: project.time_created,
                    })?;
                }
                Ok(())
            })?
            .await
    }
}

fn project_info(row: &Project) -> Result<contract::Info, Error> {
    let icon =
        (row.icon_url.is_some() || row.icon_url_override.is_some() || row.icon_color.is_some())
            .then(|| contract::Icon {
                url: row.icon_url.clone(),
                override_: row.icon_url_override.clone(),
                color: row.icon_color.clone(),
            });
    let time = contract::Time {
        created: nonnegative(row.time_created)?,
        updated: nonnegative(row.time_updated)?,
        initialized: row.time_initialized.map(nonnegative).transpose()?,
    };
    Ok(contract::Info {
        id: contract::Id::new(row.id.clone()).map_err(|error| Error::Record(Box::new(error)))?,
        worktree: row.worktree.clone(),
        vcs: row
            .vcs
            .as_ref()
            .map(|value| contract::Vcs::decode(&JsonValue::String(value.clone())))
            .transpose()
            .map_err(|error| Error::Record(Box::new(error)))?,
        name: row.name.clone(),
        icon,
        commands: row
            .commands
            .as_ref()
            .map(|commands| commands.domain())
            .transpose()?,
        time,
        sandboxes: row.sandboxes.clone(),
    })
}

fn project_directory(row: &Directory) -> Result<contract::Directory, Error> {
    Ok(contract::Directory {
        directory: ycoding_schema::schema::AbsolutePath::new(row.directory.clone())
            .map_err(|error| Error::Record(Box::new(error)))?,
        strategy: row.strategy.clone(),
    })
}

fn nonnegative(value: i64) -> Result<NonNegativeInt, Error> {
    NonNegativeInt::new(value).map_err(|error| Error::Record(Box::new(error)))
}

fn text(value: &LosslessString) -> String {
    value.as_str().map_or_else(
        || String::from_utf16_lossy(value.as_utf16_units().expect("UTF-16 text")),
        str::to_owned,
    )
}

#[compio::test]
async fn stalled_directory_does_not_expire_healthy_paths_in_later_batches() {
    check_stalled_directories(1).await;
}

#[compio::test]
async fn stalled_mount_does_not_starve_a_later_independent_directory() {
    check_stalled_directories(PROBE_CONCURRENCY).await;
}

#[test]
fn independent_root_can_use_the_last_slot_with_two_stalled_roots() {
    use futures_util::FutureExt;

    for parent in ["/Volumes", "/srv/arbitrary/nested"] {
        for first in [false, true] {
            let probes = Arc::new(DirectoryProbes::default());
            let mut paths = (0..PROBE_CONCURRENCY - 2)
                .map(|i| format!("{parent}/A/{i}"))
                .collect::<Vec<_>>();
            paths.push(format!("{parent}/B/repo"));
            if first {
                paths.reverse();
            }
            let held = paths
                .iter()
                .map(|path| {
                    probes
                        .reserve(path)
                        .now_or_never()
                        .unwrap()
                        .unwrap()
                        .unwrap()
                })
                .collect::<Vec<_>>();
            let ready = |path: &str| probes.reserve(&format!("{parent}/{path}")).now_or_never();
            assert!(ready("A/new").is_none());
            assert!(ready("B/other").is_none());
            let independent = ready("C/healthy")
                .expect("an independent root could not use the free probe slot")
                .unwrap()
                .unwrap();
            assert!(ready("D/extra").is_none());
            drop(independent);
            assert!(matches!(ready("D/extra"), Some(Ok(Some(_)))));
            drop(held);
        }
    }
}

#[test]
fn simultaneous_probes_reserve_the_last_slot_before_any_timeout() {
    use futures_util::FutureExt;

    let probes = Arc::new(DirectoryProbes::default());
    let reserve = |path: &str| {
        probes
            .reserve(path)
            .now_or_never()
            .unwrap()
            .unwrap()
            .unwrap()
    };
    let mut held = (0..PROBE_CONCURRENCY - 1)
        .map(|i| reserve(&format!("/mnt/remote/{i}/repo")))
        .collect::<Vec<_>>();
    let mut sibling = std::pin::pin!(probes.reserve("/mnt/remote/last/repo"));
    assert!(sibling.as_mut().now_or_never().is_none());
    let independent = reserve("/mnt/remote-local/healthy");
    assert!(probes.reserve("/local/extra").now_or_never().is_none());
    drop(held.pop());
    drop(independent);
    assert!(sibling.now_or_never().unwrap().unwrap().is_some());
}

#[cfg(test)]
async fn check_stalled_directories(stalled: usize) {
    use std::sync::mpsc;
    use ycoding_store::{Metadata, Options, Store, native};
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([74; 16], 1),
    )
    .unwrap();
    let root = std::env::temp_dir().join(format!(
        "ycoding-stalled-stat-{stalled}-{}",
        std::process::id()
    ));
    std::fs::create_dir(&root).unwrap();
    let paths = (0..=OBSERVATION_BATCH)
        .map(|position| {
            let name = format!("{position:03}");
            if stalled == 1 {
                root.join(name)
            } else if position < stalled {
                root.join("offline").join(name).join("repo")
            } else {
                root.join("online").join(name)
            }
        })
        .collect::<Vec<_>>();
    for path in paths[..stalled].iter().chain(&paths[OBSERVATION_BATCH..]) {
        std::fs::create_dir_all(path).unwrap();
    }
    let held = paths[..stalled].to_vec();
    let parent = root.clone();
    store
        .submit(move |tx| {
            ProjectTable::insert(
                tx,
                &Project {
                    id: "prj_probe".into(),
                    worktree: parent.to_str().unwrap().into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            for path in paths {
                DirectoryTable::insert(
                    tx,
                    &Directory {
                        project_id: "prj_probe".into(),
                        directory: path.to_str().unwrap().into(),
                        type_: None,
                        strategy: None,
                        time_created: 1,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let service = Service::new(store.client());
    let pipeline = &service.pipeline;
    pipeline.reconcile_directories().await.unwrap();
    let query = InventoryQuery {
        limit: OBSERVATION_BATCH + 1,
        search: None,
        after: None,
    };
    let available = || {
        let page = service.project_inventory(&query).unwrap();
        (
            page.data[..stalled]
                .iter()
                .filter(|entry| entry.available)
                .count(),
            page.data[OBSERVATION_BATCH].available,
        )
    };
    assert_eq!(available(), (stalled, true));
    let (release, blocked) = mpsc::channel::<()>();
    let blocked = Mutex::new(blocked);
    let attempts = Arc::new(Mutex::new(vec![0; stalled]));
    let calls = attempts.clone();
    *pipeline.directory_probes().stat_gate.lock().unwrap() = Some(Arc::new(move |path| {
        if let Some(index) = held.iter().position(|item| item == Path::new(path)) {
            calls.lock().unwrap()[index] += 1;
            let _ = blocked
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10));
        }
    }));
    let mut refreshed = true;
    for _ in 0..2 {
        for (_, state) in service.index_snapshot().unwrap().projects.paths.values() {
            *state.0.lock().unwrap() = Some(Observed {
                at: Instant::now() - MAX_AGE,
                available: true,
                branch: None,
            });
        }
        assert_eq!(available(), (0, false));
        let result =
            crate::exec::timeout(Duration::from_secs(3), pipeline.reconcile_directories()).await;
        if !matches!(result, Ok(Ok(()))) || available() != (0, true) {
            refreshed = false;
            break;
        }
    }
    let was_blocked = release.send(()).is_ok();
    drop(release);
    *pipeline.directory_probes().stat_gate.lock().unwrap() = None;
    store.shutdown().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(was_blocked);
    let attempts = attempts.lock().unwrap();
    assert_eq!(
        attempts.iter().sum::<usize>(),
        stalled.min(PROBE_CONCURRENCY - 1)
    );
    assert!(
        attempts.iter().all(|count| *count <= 1),
        "duplicate stat on blocked path"
    );
    assert!(
        refreshed,
        "stalled directory blocked refresh of the expired healthy entry beyond the first batch"
    );
}

#[test]
fn final_review_unobserved_and_expired_directory_availability_is_conservative() {
    let availability = Availability::default();
    assert!(!availability.published());
    assert_eq!(availability.published_branch(), None);
    *availability.0.lock().unwrap() = Some(Observed {
        at: Instant::now(),
        available: true,
        branch: Some(LosslessString::from("feature/parity")),
    });
    assert!(availability.published());
    assert_eq!(
        availability.published_branch(),
        Some(LosslessString::from("feature/parity"))
    );
    *availability.0.lock().unwrap() = Some(Observed {
        at: Instant::now(),
        available: false,
        branch: Some(LosslessString::from("stale")),
    });
    assert!(!availability.published());
    assert_eq!(availability.published_branch(), None);
    *availability.0.lock().unwrap() = Some(Observed {
        at: Instant::now() - MAX_AGE,
        available: true,
        branch: Some(LosslessString::from("expired")),
    });
    assert!(!availability.published());
    assert_eq!(availability.published_branch(), None);
}

#[compio::test]
async fn final_review_completed_directory_stat_expires_before_caller_repoll() {
    use std::{
        pin::pin,
        sync::mpsc,
        task::{Context, Wake, Waker},
        time::Duration,
    };

    struct Completed(mpsc::Sender<()>);
    impl Wake for Completed {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }

    let root = std::env::temp_dir().join(format!("ycoding-stat-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.to_str().unwrap();
    let gate = Arc::new(Mutex::new(()));
    let probes = Arc::new(DirectoryProbes {
        stat_gate: Mutex::new(Some(Arc::new({
            let gate = gate.clone();
            move |_| drop(gate.lock().unwrap())
        }))),
        ..Default::default()
    });
    let (notify, ready) = mpsc::channel();
    let waker = Waker::from(Arc::new(Completed(notify)));
    let mut first = pin!(probes.available(path));
    {
        let _hold = gate.lock().unwrap();
        assert!(
            first
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
    }
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    std::fs::remove_dir(&root).unwrap();
    let (second, first) = futures_util::join!(probes.available(path), first);
    assert_eq!(
        first.unwrap(),
        Some(DirectoryObservation {
            available: true,
            branch: None,
        })
    );
    assert_eq!(
        second.unwrap(),
        Some(DirectoryObservation {
            available: false,
            branch: None,
        }),
        "later query reused a completed stat"
    );
}

#[cfg(test)]
struct OwnedTempDir(std::path::PathBuf);

#[cfg(test)]
impl OwnedTempDir {
    fn create(prefix: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let candidate = base.join(format!("{prefix}-{pid}-{nanos}-{seq}"));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Self(candidate),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    panic!("failed to create temp dir {}: {error}", candidate.display());
                }
            }
        }
        panic!("failed to allocate unique temp dir for {prefix}");
    }
}

#[cfg(test)]
impl Drop for OwnedTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn read_branch_handles_regular_repos_linked_worktrees_and_rejects_adverse_paths() {
    let owned_base = OwnedTempDir::create("ycoding-branch-test");
    let base = owned_base.0.as_path();

    let repo = base.join("repo");
    let git_dir = repo.join(".git");
    std::fs::create_dir_all(&git_dir).unwrap();
    assert_eq!(read_branch(base), None);
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_eq!(read_branch(&repo), Some(LosslessString::from("main")));

    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/feat/parity\r\n").unwrap();
    assert_eq!(
        read_branch(&repo),
        Some(LosslessString::from("feat/parity"))
    );

    std::fs::write(
        git_dir.join("HEAD"),
        "0123456789abcdef0123456789abcdef01234567\n",
    )
    .unwrap();
    assert_eq!(read_branch(&repo), None);
    std::fs::write(git_dir.join("HEAD"), "ref: refs/tags/v1.0\n").unwrap();
    assert_eq!(read_branch(&repo), None);
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/\n").unwrap();
    assert_eq!(read_branch(&repo), None);
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/bad\nline\n").unwrap();
    assert_eq!(read_branch(&repo), None);
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/bad\x07ctrl\n").unwrap();
    assert_eq!(read_branch(&repo), None);
    std::fs::write(
        git_dir.join("HEAD"),
        format!("ref: refs/heads/{}\n", "a".repeat(256)),
    )
    .unwrap();
    assert_eq!(read_branch(&repo), None);
    std::fs::write(
        git_dir.join("HEAD"),
        format!("ref: refs/heads/{}\n", "a".repeat(MAX_GIT_METADATA_BYTES)),
    )
    .unwrap();
    assert_eq!(read_branch(&repo), None);

    let wt = base.join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    let wt_gitdir = git_dir.join("worktrees").join("wt");
    std::fs::create_dir_all(&wt_gitdir).unwrap();
    let wt_canon = std::fs::canonicalize(&wt).unwrap();
    let wt_gitdir_canon = std::fs::canonicalize(&wt_gitdir).unwrap();
    std::fs::write(
        wt.join(".git"),
        format!("gitdir: {}\n", wt_gitdir_canon.display()),
    )
    .unwrap();
    std::fs::write(
        wt_gitdir.join("gitdir"),
        format!("{}\n", wt_canon.join(".git").display()),
    )
    .unwrap();
    std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
    std::fs::write(wt_gitdir.join("HEAD"), "ref: refs/heads/linked-topic\n").unwrap();
    assert_eq!(read_branch(&wt), Some(LosslessString::from("linked-topic")));

    std::fs::write(wt.join(".git"), "gitdir: repo/.git/worktrees/wt\n").unwrap();
    assert_eq!(read_branch(&wt), None);
    std::fs::write(wt.join(".git"), "gitdir: ../repo/.git/worktrees/wt\n").unwrap();
    assert_eq!(read_branch(&wt), Some(LosslessString::from("linked-topic")));

    std::fs::write(wt_gitdir.join("gitdir"), "/nonexistent/.git\n").unwrap();
    assert_eq!(read_branch(&wt), None);
    std::fs::write(
        wt_gitdir.join("gitdir"),
        format!("{}\n", wt_canon.join(".git").display()),
    )
    .unwrap();
    std::fs::write(wt_gitdir.join("commondir"), "..").unwrap();
    assert_eq!(read_branch(&wt), None);

    let external = base.join("external");
    let ext_git = external.join(".git");
    std::fs::create_dir_all(&ext_git).unwrap();
    std::fs::write(ext_git.join("HEAD"), "ref: refs/heads/secret\n").unwrap();
    let spoof = base.join("spoof");
    std::fs::create_dir_all(&spoof).unwrap();
    std::fs::write(
        spoof.join(".git"),
        format!("gitdir: {}\n", ext_git.display()),
    )
    .unwrap();
    assert_eq!(read_branch(&spoof), None);

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_repo = base.join("sym-repo");
        std::fs::create_dir_all(&sym_repo).unwrap();
        symlink(&ext_git, sym_repo.join(".git")).unwrap();
        assert_eq!(read_branch(&sym_repo), None);

        let sym_head_repo = base.join("sym-head-repo");
        let sym_head_git = sym_head_repo.join(".git");
        std::fs::create_dir_all(&sym_head_git).unwrap();
        symlink(ext_git.join("HEAD"), sym_head_git.join("HEAD")).unwrap();
        assert_eq!(read_branch(&sym_head_repo), None);

        let sym_wt = base.join("sym-wt");
        std::fs::create_dir_all(&sym_wt).unwrap();
        let sym_target = base.join("sym-gitdir-link");
        symlink(&wt_gitdir, &sym_target).unwrap();
        std::fs::write(
            sym_wt.join(".git"),
            format!("gitdir: {}\n", sym_target.display()),
        )
        .unwrap();
        assert_eq!(read_branch(&sym_wt), None);
    }
}

#[compio::test]
async fn staged_branch_shared_between_inventory_and_directory_branches_snapshot() {
    use ycoding_store::{Metadata, Options, Store, native};

    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([75; 16], 1),
    )
    .unwrap();
    let owned_root = OwnedTempDir::create("ycoding-shared-branch");
    let root = owned_root.0.as_path();
    let repo = root.join("repo");
    let plain = root.join("plain");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feat/shared\n").unwrap();
    std::fs::create_dir_all(&plain).unwrap();
    let repo_key = LosslessString::from(repo.to_str().unwrap());
    let plain_key = LosslessString::from(plain.to_str().unwrap());
    let worktree = LosslessString::from(root.to_str().unwrap());
    let repo_insert = repo_key.clone();
    let plain_insert = plain_key.clone();
    let service = Service::new(store.client());
    let (release, unread) = std::sync::mpsc::channel::<()>();
    let unread = Mutex::new(unread);
    *service
        .pipeline
        .directory_probes()
        .stat_gate
        .lock()
        .unwrap() = Some(Arc::new(move |_| {
        let _ = unread.lock().unwrap().recv_timeout(Duration::from_secs(10));
    }));
    store
        .submit(move |tx| {
            ProjectTable::insert(
                tx,
                &Project {
                    id: "prj_branch".into(),
                    worktree,
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            for dir in [repo_insert, plain_insert] {
                DirectoryTable::insert(
                    tx,
                    &Directory {
                        project_id: "prj_branch".into(),
                        directory: dir,
                        type_: None,
                        strategy: None,
                        time_created: 1,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();

    let query = InventoryQuery {
        limit: 10,
        search: None,
        after: None,
    };
    let unobserved = service.project_inventory(&query).unwrap();
    assert!(unobserved.data.iter().all(|entry| entry.branch.is_none()));
    let unobserved_branches = service.directory_branches_snapshot().unwrap();
    assert_eq!(unobserved_branches.get(&repo_key), None);
    assert_eq!(unobserved_branches.get(&plain_key), None);

    drop(release);
    service.pipeline.reconcile_directories().await.unwrap();
    let observed = service.project_inventory(&query).unwrap();
    let repo_entry = observed
        .data
        .iter()
        .find(|entry| entry.directory.as_lossless() == &repo_key)
        .unwrap();
    let plain_entry = observed
        .data
        .iter()
        .find(|entry| entry.directory.as_lossless() == &plain_key)
        .unwrap();
    assert!(repo_entry.available);
    assert_eq!(repo_entry.branch, Some(LosslessString::from("feat/shared")));
    assert!(plain_entry.available);
    assert_eq!(plain_entry.branch, None);

    let branches = service.directory_branches_snapshot().unwrap();
    assert_eq!(
        branches.get(&repo_key),
        Some(LosslessString::from("feat/shared"))
    );
    assert_eq!(branches.get(&plain_key), None);

    for (_, state) in service.index_snapshot().unwrap().projects.paths.values() {
        *state.0.lock().unwrap() = Some(Observed {
            at: Instant::now() - MAX_AGE,
            available: true,
            branch: Some(LosslessString::from("feat/shared")),
        });
    }
    let expired = service.project_inventory(&query).unwrap();
    assert!(
        expired
            .data
            .iter()
            .all(|entry| !entry.available && entry.branch.is_none())
    );
    assert_eq!(
        service
            .directory_branches_snapshot()
            .unwrap()
            .get(&repo_key),
        None
    );

    store.shutdown().unwrap();
}
