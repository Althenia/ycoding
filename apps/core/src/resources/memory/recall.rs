use super::{
    Concept, Error, Limits, Scope, Service, State, Warning, bundle, canonical, events::Cues,
    format::sha256, okf, read_content, retrieval,
};
use crate::{
    exec::{
        budgets::{AllocationLease, BudgetRegistry, CacheOwner},
        governor::{Governor, PressureBand},
    },
    resources::recall::{
        analysis, document::Document, evidence::Evidence, hybrid::Retriever, index::Entry,
        semantic::Status,
    },
};
use chrono::{DateTime, Utc};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, Instant, SystemTime},
};

const MAX_COLLECTIONS: usize = 32;
const SLICE: Duration = Duration::from_secs(60);
const DISK_BYTES: u64 = 512 * 1024 * 1024;
static INDEX_JOB: Mutex<()> = Mutex::new(());
type Shared = Arc<Mutex<Cache>>;
type CollectionKey = (PathBuf, usize);
type Collections = HashMap<CollectionKey, Weak<Mutex<Cache>>>;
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
pub(super) struct Stamps(BTreeMap<PathBuf, Option<Stamp>>);
impl Stamps {
    pub fn track(&mut self, path: &Path) -> Result<usize, Error> {
        let stamp = Stamp::read(path)?;
        let bytes = stamp.as_ref().map_or(0, |s| s.size as usize);
        self.0.insert(path.to_owned(), stamp);
        Ok(bytes)
    }
    fn unchanged(&self) -> bool {
        self.0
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
    stamps: Stamps,
    limits: Limits,
    pub records: BTreeMap<String, Record>,
    pub warnings: Vec<Warning>,
    revision: String,
    deadlines: BTreeSet<DateTime<Utc>>,
    pub evidence: Evidence,
    pub cues: Cues,
    pub retriever: Retriever,
    semantic_ready: bool,
    _lease: AllocationLease<'static>,
}
impl Generation {
    pub fn reuse(&self, stamps: &Stamps, target: &Path, id: &str) -> Option<Concept> {
        if self.stamps.0.get(target) != stamps.0.get(target) {
            return None;
        }
        Some(self.records.get(id)?.concept.clone())
    }
    pub fn revision(&self, now: DateTime<Utc>) -> String {
        match self.deadlines.range(..=now).next_back() {
            Some(deadline) => sha256(format!("{}:{deadline}", self.revision)),
            None => self.revision.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Slot(Option<(CollectionKey, Shared)>);
impl Slot {
    fn acquire(&mut self, key: CollectionKey) -> Result<Shared, Error> {
        if let Some((active, current)) = &self.0
            && active == &key
        {
            return Ok(current.clone());
        }
        self.0 = None;
        let mut collections = COLLECTIONS.lock().map_err(|_| Error::Unavailable)?;
        collections.retain(|_, cache| cache.strong_count() > 0);
        let shared = if let Some(current) = collections.get(&key).and_then(Weak::upgrade) {
            current
        } else {
            if collections.len() >= MAX_COLLECTIONS {
                return Err(Error::Unavailable);
            }
            let current = Arc::new(Mutex::new(Cache::default()));
            collections.insert(key.clone(), Arc::downgrade(&current));
            current
        };
        self.0 = Some((key, shared.clone()));
        Ok(shared)
    }
}
#[derive(Default)]
struct Cache {
    generation: Option<Generation>,
    work: RetrievalWork,
}

impl Service {
    pub fn retrieval_work(&self, scope: Scope) -> RetrievalWork {
        self.indexes[usize::from(scope == Scope::Knowledge)]
            .lock()
            .ok()
            .and_then(|slot| slot.0.as_ref().map(|(_, cache)| cache.clone()))
            .and_then(|cache| cache.lock().ok().map(|c| c.work))
            .unwrap_or_default()
    }
    pub(super) fn projected<T>(
        &self,
        state: &State,
        read: impl FnOnce(&Generation, &mut RetrievalWork) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.require_current(state)?;
        let data = self
            .options
            .read()
            .map_err(|_| Error::Unavailable)?
            .data
            .clone();
        let location = canonical(
            &data
                .join("recall/index")
                .join(sha256(state.root.as_os_str().as_encoded_bytes())),
        )?;
        if location.starts_with(&state.root) || location.starts_with(&state.knowledge_root) {
            return Err(Error::UnsafePath);
        }
        let key = (
            location.clone(),
            self.semantic
                .as_ref()
                .map_or(0, |s| Arc::as_ptr(s) as usize),
        );
        let cache = self.indexes[usize::from(state.scope == Scope::Knowledge)]
            .lock()
            .map_err(|_| Error::Unavailable)?
            .acquire(key)?;
        let mut cache = cache.lock().map_err(|_| Error::Unavailable)?;
        let Cache { generation, work } = &mut *cache;
        let ready = self.semantic.as_ref().is_some_and(|s| {
            matches!(s.status(), Status::Ready | Status::Starting)
                || s.status() == Status::Idle && s.installed()
        });
        if generation.as_ref().is_some_and(|g| {
            g.limits == state.limits && ready == g.semantic_ready && g.stamps.unchanged()
        }) {
            work.hits += 1;
            crate::observability::retrieval::Work::CacheHit.record(1);
        } else {
            let started = Instant::now();
            let _job = INDEX_JOB.lock().map_err(|_| Error::Unavailable)?;
            let previous = generation.take();
            let before = *work;
            let built = build(self, state, &location, previous, work, started + SLICE);
            use crate::observability::retrieval::Work;
            Work::CollectionScan.record(work.scans - before.scans);
            Work::ConceptParsed.record(work.parsed - before.parsed);
            Work::DocumentProjected.record(work.projected - before.projected);
            if built.is_err() {
                Work::Skipped.record(1);
            }
            crate::observability::retrieval::sync(started, false, built.is_ok());
            *generation = Some(built?);
        }
        let generation = generation.as_ref().ok_or(Error::Unavailable)?;
        if let Some(semantic) = generation.retriever.semantic() {
            crate::observability::retrieval::Work::QueueDepth.record(semantic.pending() as u64);
        }
        read(generation, work)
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
fn disk_size(directory: &Path) -> Option<u64> {
    let mut total = 0u64;
    if !directory.exists() {
        return Some(0);
    }
    for item in fs::read_dir(directory).ok()? {
        let info = fs::symlink_metadata(item.ok()?.path()).ok()?;
        if !info.is_file() {
            return None;
        }
        total = total.checked_add(info.len())?;
    }
    Some(total)
}
fn build(
    service: &Service,
    state: &State,
    directory: &Path,
    prior: Option<Generation>,
    work: &mut RetrievalWork,
    deadline: Instant,
) -> Result<Generation, Error> {
    if Governor::global().current().pressure == PressureBand::Critical {
        return Err(Error::Unavailable);
    }
    let governor = Governor::global();
    let started = Instant::now();
    let _permit = loop {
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
    let now = service.now();
    let previous = prior.as_ref().filter(|g| g.limits == state.limits);
    work.scans += 1;
    let bundle = bundle::reconcile(state, now, previous)?;
    let bytes = bundle.bytes as u64;
    let semantic = service
        .semantic
        .as_ref()
        .filter(|s| {
            matches!(s.status(), Status::Starting | Status::Ready)
                || s.status() == Status::Idle && s.installed()
        })
        .cloned();
    let index_path = directory.join("tantivy-v1");
    let disk = fs::symlink_metadata(&index_path).map_or_else(
        |error| error.kind() == io::ErrorKind::NotFound,
        |m| m.is_dir(),
    ) && disk_size(&index_path).is_some_and(|n| {
        n.saturating_add(bytes.saturating_mul(12))
            .saturating_add(32 * 1024 * 1024)
            <= DISK_BYTES
    });
    let mut changed = HashMap::new();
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
    let (mut evidence, retriever) = match prior {
        Some(old) => {
            let mut evidence = old.evidence;
            for id in old.records.keys().filter(|id| !records.contains_key(*id)) {
                evidence.remove(id);
            }
            let retriever = if old.retriever.engine().directory().is_some() == disk
                && old.retriever.semantic().is_some() == semantic.is_some()
            {
                Some(old.retriever)
            } else {
                None
            };
            (evidence, retriever)
        }
        None => (Evidence::default(), None),
    };
    for doc in changed.values() {
        evidence.insert(doc);
    }
    let reserved = bytes.saturating_add((records.len() * 1024) as u64);
    let lease = BudgetRegistry::global()
        .try_reserve(CacheOwner::PreparedQueries, bytes, reserved, false)
        .map_err(|_| Error::Unavailable)?;
    let semantic_ready = semantic.is_some();
    let retriever = retriever.unwrap_or_else(|| {
        Retriever::open(disk.then_some(index_path), semantic, Default::default())
    });
    let manifest = records
        .values()
        .map(|r| r.entry.clone())
        .collect::<Vec<_>>();
    if !bundle.stamps.unchanged() || Instant::now() >= deadline {
        return Err(Error::StaleContent);
    }
    let mut failed = false;
    work.syncs += 1;
    retriever
        .sync(
            &manifest,
            |entry| {
                if let Some(doc) = changed.get(&entry.id) {
                    return Some(doc.clone());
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
    service.require_current(state)?;
    if failed
        || retriever.engine().len() != records.len()
        || !bundle.stamps.unchanged()
        || Instant::now() >= deadline
    {
        return Err(Error::StaleContent);
    }
    Ok(Generation {
        stamps: bundle.stamps,
        records,
        warnings: bundle.warnings,
        limits: state.limits.clone(),
        revision: sha256(revision),
        deadlines,
        evidence,
        cues,
        retriever,
        semantic_ready,
        _lease: lease,
    })
}
