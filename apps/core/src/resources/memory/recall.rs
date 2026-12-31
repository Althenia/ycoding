mod watch;
use super::{
    Concept, Error, Limits, Scope, Service, State, Warning, bundle, canonical, events::Cues,
    format::sha256, okf, read_content, retrieval,
};
use crate::observability::retrieval::Work;
use crate::{
    exec::{
        budgets::{AllocationLease, BudgetRegistry, CacheOwner},
        governor::{Governor, PressureBand},
    },
    resources::recall::{
        SearchControl, analysis, document::Document, evidence::Evidence, hybrid::Retriever,
        index::Entry, semantic::Status,
    },
};
use chrono::{DateTime, Utc};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};
use watch::Collection;

const MAX_COLLECTIONS: usize = 32;
const SLICE: Duration = Duration::from_secs(60);
const DISK_BYTES: u64 = 512 * 1024 * 1024;
type Shared = Arc<Collection>;
type CollectionKey = (PathBuf, usize);
type Collections = HashMap<CollectionKey, Weak<Collection>>;
static COLLECTIONS: LazyLock<Mutex<Collections>> = LazyLock::new(Default::default);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetrievalWork {
    pub scans: u64,
    pub parsed: u64,
    pub parsed_bytes: u64,
    pub projected: u64,
    pub syncs: u64,
    pub hits: u64,
    pub event_batches: u64,
}

impl std::ops::AddAssign for RetrievalWork {
    fn add_assign(&mut self, other: Self) {
        self.scans += other.scans;
        self.parsed += other.parsed;
        self.parsed_bytes += other.parsed_bytes;
        self.projected += other.projected;
        self.syncs += other.syncs;
        self.hits += other.hits;
        self.event_batches += other.event_batches;
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    modified: SystemTime,
    size: u64,
    kind: fs::FileType,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
impl Stamp {
    fn read(path: &Path) -> Result<Option<Self>, Error> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let info = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        Ok(Some(Self {
            modified: info.modified()?,
            size: info.len(),
            kind: info.file_type(),
            #[cfg(unix)]
            identity: (info.dev(), info.ino(), info.ctime(), info.ctime_nsec()),
        }))
    }
}

#[derive(Default)]
pub(super) struct Stamps {
    entries: BTreeMap<PathBuf, Option<Stamp>>,
    paths: Vec<PathBuf>,
    bytes: u64,
}
impl Stamps {
    pub fn track(&mut self, path: &Path) -> Result<usize, Error> {
        let stamp = Stamp::read(path)?;
        let bytes = stamp.as_ref().map_or(0, |s| s.size as usize);
        self.bytes = self.bytes.saturating_add(
            (path.as_os_str().len() * 2 + std::mem::size_of::<Stamp>() + 128) as u64,
        );
        if self.bytes > 4 * 1024 * 1024 {
            return Err(Error::TooLarge);
        }
        self.paths.push(path.to_owned());
        self.entries.insert(path.to_owned(), stamp);
        Ok(bytes)
    }
    fn matches(&self, path: &Path) -> bool {
        self.entries
            .get(path)
            .is_some_and(|stamp| Stamp::read(path).as_ref() == Ok(stamp))
    }
    fn probe(&self, root: &Path, position: &mut usize) -> bool {
        if !self.matches(root) {
            return false;
        }
        let len = self.paths.len();
        for _ in 0..len.min(16) {
            let path = &self.paths[*position % len];
            *position = (*position + 1) % len;
            if path != root && !self.matches(path) {
                return false;
            }
        }
        true
    }
    fn unchanged(&self) -> bool {
        self.entries
            .iter()
            .all(|(path, stamp)| Stamp::read(path).as_ref() == Ok(stamp))
    }
}

pub(super) struct Record {
    pub concept: Concept,
    pub entry: Entry,
    pub edges: BTreeSet<String>,
}

pub(super) struct Generation {
    projection: Arc<Projection>,
    pub retriever: Retriever,
    semantic_ready: bool,
}

pub(super) struct Projection {
    stamps: Stamps,
    bytes: u64,
    limits: Limits,
    pub records: BTreeMap<String, Record>,
    pub warnings: Vec<Warning>,
    revision: String,
    deadlines: BTreeSet<DateTime<Utc>>,
    pub evidence: Evidence,
    pub cues: Cues,
    _lease: AllocationLease<'static>,
}

impl std::ops::Deref for Generation {
    type Target = Projection;

    fn deref(&self) -> &Self::Target {
        &self.projection
    }
}

impl Generation {
    pub fn reuse(&self, stamps: &Stamps, target: &Path, id: &str) -> Option<Concept> {
        if self.stamps.entries.get(target) != stamps.entries.get(target) {
            return None;
        }
        Some(self.records.get(id)?.concept.clone())
    }
    pub(super) fn current(&self, root: &Path, id: &str) -> bool {
        self.stamps.matches(&root.join(format!("{id}.md")))
    }
    pub fn revision(&self, now: DateTime<Utc>) -> String {
        match self.deadlines.range(..=now).next_back() {
            Some(deadline) => sha256(format!("{}:{deadline}", self.revision)),
            None => self.revision.clone(),
        }
    }
}

struct Source {
    active: AtomicBool,
    options: Weak<std::sync::RwLock<super::Options>>,
    state: State,
    clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    semantic: Option<Arc<crate::resources::recall::semantic::Semantic>>,
}

impl Source {
    fn check_active(&self) -> Result<(), Error> {
        if !self.active.load(Ordering::Acquire) {
            Work::Cancelled.record(1);
            return Err(Error::Disabled);
        }
        Ok(())
    }
    fn check(&self) -> Result<(), Error> {
        self.check_active()?;
        let options = self.options.upgrade().ok_or(Error::Disabled)?;
        let options = options.read().map_err(|_| Error::Unavailable)?.clone();
        if !options.limits.enabled {
            return Err(Error::Disabled);
        }
        if options.resolve(self.state.scope, true)? != self.state {
            return Err(Error::UnsafePath);
        }
        self.check_active()
    }
    fn scoped_model(&self) -> Option<Arc<crate::resources::recall::semantic::Semantic>> {
        let model = self.semantic.as_ref()?;
        let root = self.state.root.as_os_str().as_encoded_bytes();
        Some(model.scoped(&[b"okf\0".as_slice(), root].concat()))
    }
    fn ready(&self) -> bool {
        self.semantic.as_ref().is_some_and(|s| match s.status() {
            Status::Ready | Status::Starting => true,
            Status::Idle => s.installed(),
            Status::Failed => false,
        })
    }
}

struct Binding {
    source: Arc<Source>,
    shared: Shared,
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.source.active.store(false, Ordering::Release);
        self.shared.cancel_waits();
    }
}

#[derive(Default)]
pub(super) struct Slot(Option<Binding>);
impl Slot {
    fn bound(&self, service: &Service, state: &State) -> Option<(Shared, Arc<Source>)> {
        let bound = self.0.as_ref()?;
        (bound.source.state == *state
            && bound.source.semantic.as_ref().map(Arc::as_ptr)
                == service.semantic.as_ref().map(Arc::as_ptr))
        .then(|| (bound.shared.clone(), bound.source.clone()))
    }
}

impl Service {
    fn binding(&self, state: &State) -> Result<(Shared, Arc<Source>), Error> {
        self.require_current(state)?;
        let slot = &self.indexes[usize::from(state.scope == Scope::Knowledge)];
        if let Some(bound) = slot
            .lock()
            .map_err(|_| Error::Unavailable)?
            .bound(self, state)
        {
            return Ok(bound);
        }
        let data = self
            .options
            .read()
            .map_err(|_| Error::Unavailable)?
            .data
            .clone();
        let location = canonical(&data)?
            .join("recall/index")
            .join(sha256(state.root.as_os_str().as_encoded_bytes()));
        if location.starts_with(&state.root)
            || location.starts_with(&state.knowledge_root)
            || canonical(&location)? != location
        {
            return Err(Error::UnsafePath);
        }
        let key = (
            location.clone(),
            self.semantic
                .as_ref()
                .map_or(0, |s| Arc::as_ptr(s) as usize),
        );
        let mut collections = COLLECTIONS.lock().map_err(|_| Error::Unavailable)?;
        collections.retain(|_, cache| cache.strong_count() > 0);
        let shared = if let Some(current) = collections.get(&key).and_then(Weak::upgrade) {
            current
        } else {
            if collections.len() >= MAX_COLLECTIONS {
                return Err(Error::Unavailable);
            }
            let current = Collection::new(state.root.clone(), location);
            collections.insert(key, Arc::downgrade(&current));
            current
        };
        drop(collections);
        let source = Arc::new(Source {
            active: AtomicBool::new(true),
            options: Arc::downgrade(&self.options),
            state: state.clone(),
            clock: self.clock.clone(),
            semantic: self.semantic.clone(),
        });
        let mut slot = slot.lock().map_err(|_| Error::Unavailable)?;
        if let Some(bound) = slot.bound(self, state) {
            return Ok(bound);
        }
        if self.options.read().map_err(|_| Error::Unavailable)?.limits != state.limits {
            return Err(Error::Disabled);
        }
        shared.subscribe(&source);
        let previous = slot.0.replace(Binding {
            source: source.clone(),
            shared: shared.clone(),
        });
        drop(slot);
        drop(previous);
        Ok((shared, source))
    }
}

pub(super) fn changed(state: &State) {
    let Ok(collections) = COLLECTIONS.lock() else {
        return;
    };
    let active = collections
        .values()
        .filter_map(Weak::upgrade)
        .collect::<Vec<_>>();
    drop(collections);
    for collection in active {
        if collection.root == state.root {
            collection.changed();
        }
    }
}

#[derive(Default)]
struct Cache {
    generation: Option<Arc<Generation>>,
    work: RetrievalWork,
    observed: u64,
    probe: usize,
    watch: Option<watch::Watch>,
}

impl Collection {
    fn snapshot(&self, source: &Source) -> Result<Option<Arc<Generation>>, Error> {
        let (generation, mut probe) = {
            let mut cache = self.cache.lock().map_err(|_| Error::Unavailable)?;
            if cache.observed != self.revision() {
                return Ok(None);
            }
            let Some(generation) = cache.generation.clone() else {
                return Ok(None);
            };
            if generation.limits != source.state.limits {
                return Ok(None);
            }
            let probe = cache.probe;
            cache.probe = probe.wrapping_add(16);
            (generation, probe)
        };
        if !generation.stamps.probe(&self.root, &mut probe) {
            self.invalidate(&generation)?;
            return Ok(None);
        }
        if generation.semantic_ready != source.ready() {
            return Ok(None);
        }
        Ok(Some(generation))
    }

    fn invalidate(&self, snapshot: &Arc<Generation>) -> Result<(), Error> {
        let current = {
            let cache = self.cache.lock().map_err(|_| Error::Unavailable)?;
            cache.observed == self.revision()
                && cache
                    .generation
                    .as_ref()
                    .is_some_and(|g| Arc::ptr_eq(g, snapshot))
        };
        if current {
            self.changed();
        }
        Ok(())
    }

    fn refresh(&self, source: &Source, deadline: Instant) -> Result<(), Error> {
        source.check()?;
        self.watch(source)?;
        let revision = self.revision();
        let existing = self
            .cache
            .lock()
            .map_err(|_| Error::Unavailable)?
            .generation
            .clone();
        let same = existing
            .as_ref()
            .is_some_and(|g| g.limits == source.state.limits && g.stamps.unchanged());
        if same
            && let Some(generation) = &existing
            && generation.semantic_ready == source.ready()
            && !generation
                .retriever
                .semantic()
                .is_some_and(|m| m.health().needs_reconciliation)
        {
            source.check()?;
            let mut cache = self.cache.lock().map_err(|_| Error::Unavailable)?;
            source.check_active()?;
            if revision != self.revision() {
                return Err(Error::StaleContent);
            }
            cache.observed = revision;
            return Ok(());
        }
        drop(existing);
        let started = Instant::now();
        let _permit = permit(source, deadline)?;
        source.check()?;
        if canonical(&self.directory)? != self.directory {
            return Err(Error::UnsafePath);
        }
        let lock = self.root.join(".locks/collection.lock");
        let reader = if super::safe_path(&self.root, &lock)? {
            let file = fs::File::open(&lock)?;
            file.try_lock_shared().map_err(|_| Error::Unavailable)?;
            Some(file)
        } else {
            None
        };
        if self.revision() != revision {
            return Err(Error::StaleContent);
        }
        let prior = {
            let mut cache = self.cache.lock().map_err(|_| Error::Unavailable)?;
            if same {
                cache.generation.clone()
            } else {
                cache.generation.take()
            }
        };
        let mut work = RetrievalWork::default();
        let built = build(source, &self.directory, prior, same, &mut work, deadline).and_then(
            |generation| {
                source.check()?;
                let missing_watch = self
                    .cache
                    .lock()
                    .map_err(|_| Error::Unavailable)?
                    .watch
                    .is_none();
                if missing_watch {
                    self.watch(source)?;
                }
                let observed = self.revision();
                if (observed != revision || missing_watch) && !generation.stamps.unchanged() {
                    return Err(Error::StaleContent);
                }
                drop(reader);
                let generation = Arc::new(generation);
                let previous = {
                    let mut cache = self.cache.lock().map_err(|_| Error::Unavailable)?;
                    if self.revision() != observed || Instant::now() >= deadline {
                        return Err(Error::StaleContent);
                    }
                    source.check_active()?;
                    cache.observed = observed;
                    cache.probe = 0;
                    cache.work += work;
                    cache.generation.replace(generation.clone())
                };
                drop(previous);
                self.observe_model(&generation);
                Ok(())
            },
        );
        Work::CollectionScan.record(work.scans);
        Work::ConceptParsed.record(work.parsed);
        Work::DocumentProjected.record(work.projected);
        Work::IndexInputBytes.record(work.parsed_bytes);
        if built.is_err() {
            Work::Skipped.record(1);
        }
        crate::observability::retrieval::sync(started, false, built.is_ok());
        built
    }
}

impl Service {
    pub fn retrieval_status(&self, state: &State) -> Result<Option<serde_json::Value>, Error> {
        use crate::resources::recall::semantic::{Counts, ModelFailure, ModelState};
        use serde_json::json;
        let Some(model) = self.semantic() else {
            return Ok(None);
        };
        if !state.enabled {
            return Ok(None);
        }
        self.require_current(state)?;
        let shared = self.indexes[usize::from(state.scope == Scope::Knowledge)]
            .lock()
            .map_err(|_| Error::Unavailable)?
            .0
            .as_ref()
            .filter(|binding| {
                binding.source.state == *state
                    && binding
                        .source
                        .semantic
                        .as_ref()
                        .is_some_and(|source| Arc::ptr_eq(source, model))
            })
            .map(|binding| binding.shared.clone());
        let active = shared.as_ref().and_then(|shared| {
            let cache = shared.cache.try_lock().ok()?;
            if shared.revision() != cache.observed {
                return None;
            }
            let retriever = &cache.generation.as_ref()?.retriever;
            Some((retriever.semantic()?.clone(), retriever.owner_id()))
        });
        let selected = active.as_ref().map_or(model, |(scoped, _)| scoped);
        let health = selected.health();
        let state_name = match health.model_state {
            ModelState::Unknown => "unknown",
            ModelState::Missing => "missing",
            ModelState::Verifying => "verifying",
            ModelState::Loading => "loading",
            ModelState::Ready => "ready",
            ModelState::Installed => "installed",
            ModelState::Degraded => "degraded",
            ModelState::Failed => "failed",
        };
        let available = matches!(health.model_state, ModelState::Ready | ModelState::Degraded)
            && health.loaded_revision == Some(model.model().1);
        let mut result = json!({"model":model.model().0,"revision":model.model().1,"dimensions":model.profile().dimensions,
        "state":state_name,"lexicalOnly":!available || active.is_none(),"paused":health.paused});
        if let Some(revision) = health.loaded_revision {
            result["loadedRevision"] = json!(revision);
        }
        if let Some(failure) = health.model_failure {
            result["fallback"] = json!(match failure {
                ModelFailure::NotInstalled => "not_installed",
                ModelFailure::Integrity => "integrity",
                ModelFailure::Configuration => "configuration",
                ModelFailure::Initialization => "initialization",
                ModelFailure::Worker => "worker",
            });
        } else if !available {
            result["fallback"] = json!("not_ready");
        } else if active.is_none() {
            result["fallback"] = json!("unprepared");
        }
        if let Some((_, owner)) = &active {
            let coverage = selected.coverage(*owner);
            if coverage.generation != 0 {
                let counts = |c: Counts| json!({"eligible":c.eligible,"complete":c.complete,"partial":c.partial,"queued":c.queued,"dropped":c.dropped,"failed":c.failed,"missing":c.missing});
                result["coverage"] = json!({"generation":coverage.generation,"documents":counts(coverage.documents),"chunks":counts(coverage.chunks)});
                result["queue"] = json!({"pending":health.pending,"bytes":health.queue_bytes,"retries":health.retries,"stale":health.stale,"failures":health.failed,"dropped":health.dropped});
                if let Some(age) = health.oldest_micros {
                    result["queue"]["oldestMicros"] = json!(age);
                }
                result["cache"] = json!({"entries":health.cache.entries,"bytes":health.cache.bytes,"budget":health.cache.byte_limit,"evictions":health.cache.evictions,"queryHits":health.query_hits,"queryMisses":health.query_misses,"coalesced":health.query_coalesced,"writeErrors":health.cache.persistence_errors,"compactions":health.cache.compactions,"lockWaitMicros":health.cache.lock_wait_micros});
                if coverage.chunks.complete == 0 {
                    result["lexicalOnly"] = json!(true);
                }
                if coverage.chunks.missing > 0 && result.get("fallback").is_none() {
                    result["fallback"] = json!("incomplete_coverage");
                }
            }
        }
        self.require_current(state)?;
        Ok(Some(result))
    }

    pub fn retrieval_work(&self, scope: Scope) -> RetrievalWork {
        self.indexes[usize::from(scope == Scope::Knowledge)]
            .lock()
            .ok()
            .and_then(|slot| slot.0.as_ref().map(|binding| binding.shared.clone()))
            .and_then(|shared| shared.cache.lock().ok().map(|c| c.work))
            .unwrap_or_default()
    }
    pub(super) fn projected<T>(
        &self,
        state: &State,
        read: impl Fn(&Generation, &mut RetrievalWork) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.projected_until(state, SearchControl::default(), |generation, work, _| {
            read(generation, work)
        })
    }

    pub(crate) fn revision_until(
        &self,
        state: &State,
        control: SearchControl<'_>,
    ) -> Result<String, Error> {
        self.projected_until(state, control, |generation, _, _| {
            Ok(generation.revision(self.now()))
        })
    }

    pub(super) fn projected_until<T>(
        &self,
        state: &State,
        control: SearchControl<'_>,
        read: impl Fn(&Generation, &mut RetrievalWork, SearchControl<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if !control.active() {
            return Err(Error::Unavailable);
        }
        let (shared, source) = self.binding(state)?;
        let cancelled = || !source.active.load(Ordering::Acquire) || control.cancelled();
        let current = SearchControl::new(control.deadline, &cancelled);
        let mut warm = true;
        for _ in 0..3 {
            source.check_active()?;
            if !control.active() {
                return Err(Error::Unavailable);
            }
            let Some(generation) = shared.snapshot(&source)? else {
                warm = false;
                shared.prepare(&source, current)?;
                continue;
            };
            if let Some(semantic) = generation.retriever.semantic() {
                Work::QueueDepth.record(semantic.pending() as u64);
            }
            let mut work = RetrievalWork::default();
            let result = read(&generation, &mut work, current);
            source.check_active()?;
            if !control.active() {
                return Err(Error::Unavailable);
            }
            source.check()?;
            if matches!(result, Err(Error::StaleContent)) {
                shared.invalidate(&generation)?;
                continue;
            }
            let mut cache = shared.cache.lock().map_err(|_| Error::Unavailable)?;
            if cache.observed != shared.revision()
                || !cache
                    .generation
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &generation))
            {
                continue;
            }
            source.check_active()?;
            if !control.active() {
                return Err(Error::Unavailable);
            }
            work.hits = u64::from(warm);
            cache.work += work;
            drop(cache);
            Work::CacheHit.record(work.hits);
            Work::EventBatch.record(work.event_batches);
            return result;
        }
        Err(Error::StaleContent)
    }
}

fn document(concept: &Concept, state: &State, edges: &BTreeSet<String>) -> Document {
    let mut doc = retrieval::project(concept, state.scope, Some(edges));
    if !doc.fields.relationships.is_empty() {
        doc.source.content_hash = sha256(format!(
            "{}\0{}",
            doc.source.content_hash,
            doc.fields.relationships.join("\0")
        ));
    }
    doc
}
pub fn document_snapshot(
    root: &Path,
    limits: Limits,
    now: DateTime<Utc>,
) -> Result<Vec<Document>, Error> {
    if !limits.enabled {
        return Err(Error::Disabled);
    }
    if !root.is_absolute() || !fs::symlink_metadata(root)?.is_dir() || root.canonicalize()? != root
    {
        return Err(Error::UnsafePath);
    }
    let state = State {
        enabled: true,
        scope: Scope::Repository,
        directory: root.into(),
        base: root.into(),
        root: root.into(),
        knowledge_root: root.into(),
        repository: None,
        limits,
    };
    let bundle = bundle::scan(&state, now)?;
    if !bundle.warnings.is_empty() || bundle.concepts.len() != bundle.count {
        return Err(Error::InvalidConcept);
    }
    if !bundle.stamps.unchanged() {
        return Err(Error::StaleContent);
    }
    bundle
        .concepts
        .iter()
        .map(|concept| {
            let edges = bundle
                .edges
                .get(&concept.summary.id)
                .ok_or(Error::InvalidConcept)?;
            Ok(document(concept, &state, edges))
        })
        .collect()
}

fn disk_size(directory: &Path) -> Option<u64> {
    match fs::symlink_metadata(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(0),
        Ok(metadata) if metadata.is_dir() => {}
        _ => return None,
    }
    let mut total = 0u64;
    for item in fs::read_dir(directory).ok()? {
        let info = fs::symlink_metadata(item.ok()?.path()).ok()?;
        if !info.is_file() {
            return None;
        }
        total = total.checked_add(info.len())?;
        if total > DISK_BYTES {
            return None;
        }
    }
    Some(total)
}

fn permit(
    source: &Source,
    deadline: Instant,
) -> Result<crate::exec::governor::OptionalCpuPermit<'static>, Error> {
    if Governor::global().current().pressure == PressureBand::Critical {
        return Err(Error::Unavailable);
    }
    let governor = Governor::global();
    let started = Instant::now();
    let permit = loop {
        source.check_active()?;
        match governor.acquire_optional_cpu_or_starved(started.elapsed()) {
            Ok(permit) => break permit,
            Err(crate::exec::governor::PermitError::Exhausted)
                if Instant::now() < deadline
                    && governor.current().pressure != PressureBand::Critical =>
            {
                std::thread::park_timeout(Duration::from_millis(2))
            }
            Err(_) => return Err(Error::Unavailable),
        }
    };
    if Instant::now() >= deadline || Governor::global().current().pressure == PressureBand::Critical
    {
        return Err(Error::Unavailable);
    }
    Ok(permit)
}

fn build(
    source: &Source,
    directory: &Path,
    prior: Option<Arc<Generation>>,
    same: bool,
    work: &mut RetrievalWork,
    deadline: Instant,
) -> Result<Generation, Error> {
    let state = &source.state;
    let now = (source.clock)();
    source.check_active()?;
    let mut changed = HashMap::new();
    let mut reusable = None;
    let projection = if let Some(previous) = prior.as_ref().filter(|_| same) {
        previous.projection.clone()
    } else {
        let previous = prior.as_deref().filter(|g| g.limits == state.limits);
        work.scans += 1;
        let bundle = bundle::reconcile(state, now, previous)?;
        let bytes = bundle.bytes as u64;
        let reserved = bytes
            .saturating_add((bundle.concepts.len() * 1024) as u64)
            .saturating_add(bundle.stamps.bytes);
        let lease = BudgetRegistry::global()
            .try_reserve(CacheOwner::PreparedQueries, bytes, reserved, false)
            .map_err(|_| Error::Unavailable)?;
        let mut records = BTreeMap::new();
        let mut deadlines = BTreeSet::new();
        let mut revision = format!(
            "{}:{}:{}",
            analysis::REVISION,
            state.scope == Scope::Knowledge,
            sha256(state.root.as_os_str().as_encoded_bytes())
        );
        let mut cues = Cues::default();
        for mut concept in bundle.concepts {
            if Instant::now() >= deadline {
                return Err(Error::Unavailable);
            }
            source.check_active()?;
            let id = concept.summary.id.clone();
            let edges = bundle.edges.get(&id).cloned().unwrap_or_default();
            if !concept.content.is_empty() {
                work.parsed += 1;
                work.parsed_bytes += concept.content.len() as u64;
            }
            let old = previous.and_then(|g| g.records.get(&id)).filter(|r| {
                r.concept.summary.digest == concept.summary.digest
                    && r.edges == edges
                    && r.concept.summary.signals.replacement == concept.summary.signals.replacement
            });
            let entry = if let Some(old) = old {
                old.entry.clone()
            } else {
                if concept.content.is_empty() {
                    let content = read_content(state, &state.root.join(format!("{id}.md")))?;
                    if sha256(&content) != concept.summary.digest {
                        return Err(Error::StaleContent);
                    }
                    concept.body = super::parse(&id, &content, now)?.body;
                    work.parsed += 1;
                    work.parsed_bytes += content.len() as u64;
                }
                let doc = document(&concept, state, &edges);
                let entry = Entry {
                    id: id.clone(),
                    scope: doc.scope,
                    kind: doc.kind,
                    hash: doc.source.content_hash.clone(),
                };
                changed.insert(id.clone(), doc);
                work.projected += 1;
                entry
            };
            if let okf::Deadline::At(time) = &concept.summary.meta.stale_after {
                deadlines.insert(*time);
            }
            revision.push('\n');
            revision.push_str(&id);
            revision.push(':');
            revision.push_str(&entry.hash);
            cues.add(&concept);
            concept.content = String::new();
            concept.body = String::new();
            concept.doc.body = String::new();
            records.insert(
                id,
                Record {
                    concept,
                    entry,
                    edges,
                },
            );
        }
        source.check()?;
        if !bundle.stamps.unchanged() || Instant::now() >= deadline {
            return Err(Error::StaleContent);
        }
        let removed = prior
            .as_ref()
            .into_iter()
            .flat_map(|old| old.records.keys())
            .filter(|id| !records.contains_key(*id))
            .cloned()
            .collect::<Vec<_>>();
        let mut evidence = match prior {
            Some(old) => {
                let mut evidence = match Arc::try_unwrap(old) {
                    Ok(old) => {
                        reusable = Some(old.retriever);
                        match Arc::try_unwrap(old.projection) {
                            Ok(old) => old.evidence,
                            Err(old) => old.evidence.clone(),
                        }
                    }
                    Err(old) => old.evidence.clone(),
                };
                for id in removed {
                    evidence.remove(&id);
                }
                evidence
            }
            None => Evidence::default(),
        };
        for doc in changed.values() {
            evidence.insert(doc);
        }
        Arc::new(Projection {
            stamps: bundle.stamps,
            records,
            warnings: bundle.warnings,
            limits: state.limits.clone(),
            revision: sha256(revision),
            deadlines,
            evidence,
            cues,
            bytes,
            _lease: lease,
        })
    };
    let semantic = source.ready().then(|| source.scoped_model()).flatten();
    let semantic_ready = semantic.is_some();
    let index_path = directory.join("tantivy-v2");
    let disk = disk_size(&directory.join("tantivy-v1"))
        .zip(disk_size(&index_path))
        .is_some_and(|(legacy, current)| {
            legacy
                .saturating_add(current)
                .saturating_add(projection.bytes.saturating_mul(12))
                .saturating_add(32 * 1024 * 1024)
                <= DISK_BYTES
        });
    let retriever = reusable
        .filter(|old| {
            old.engine().directory().is_some() == disk && old.semantic().is_some() == semantic_ready
        })
        .unwrap_or_else(|| {
            Retriever::open(disk.then_some(index_path), semantic, Default::default())
        });
    let records = &projection.records;
    let manifest = records
        .values()
        .map(|r| r.entry.clone())
        .collect::<Vec<_>>();
    source.check_active()?;
    let mut failed = false;
    work.syncs += 1;
    retriever
        .sync(
            &manifest,
            |entry| {
                if !source.active.load(Ordering::Acquire) || Instant::now() >= deadline {
                    failed = true;
                    return None;
                }
                if let Some(doc) = changed.remove(&entry.id) {
                    return Some(doc);
                }
                let load = || {
                    let record = records.get(&entry.id)?;
                    let content =
                        read_content(state, &state.root.join(format!("{}.md", entry.id))).ok()?;
                    if sha256(&content) != record.concept.summary.digest {
                        return None;
                    }
                    let mut concept = record.concept.clone();
                    concept.body = super::parse(&entry.id, &content, now).ok()?.body;
                    Some(document(&concept, state, &record.edges))
                };
                let doc = load();
                failed |= doc.is_none();
                doc
            },
            deadline,
        )
        .map_err(|_| Error::Unavailable)?;
    source.check()?;
    if failed
        || retriever.engine().len() != records.len()
        || !projection.stamps.unchanged()
        || Instant::now() >= deadline
    {
        return Err(Error::StaleContent);
    }
    Ok(Generation {
        projection,
        retriever,
        semantic_ready,
    })
}
