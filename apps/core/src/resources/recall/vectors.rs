mod journal;

use super::provision::DIMENSIONS;
use crate::exec::budgets::{AllocationLease, BudgetRegistry, CacheOwner, MIB};
use journal::Journal;
#[cfg(test)]
use std::fs;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, Once, RwLock,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Instant,
};

const MAX_ENTRIES: usize = 50_000;
const MAX_BYTES: usize = 96 * MIB as usize;
const SHARDS: usize = 64;
pub(super) const MAX_DIMENSIONS: usize = 4096;
const MAX_KEY: usize = 128;
const RECORD_OVERHEAD: usize = 320;

pub fn normalized(vector: Vec<f32>) -> Option<Vec<f32>> {
    normalize(vector, DIMENSIONS)
}

pub(super) fn normalize(mut vector: Vec<f32>, dimensions: usize) -> Option<Vec<f32>> {
    if vector.len() != dimensions || !(1..=MAX_DIMENSIONS).contains(&dimensions) {
        return None;
    }
    let norm = vector
        .iter()
        .map(|&v| f64::from(v).powi(2))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    for value in &mut vector {
        *value = (f64::from(*value) / norm) as f32;
    }
    vector.shrink_to_fit();
    Some(vector)
}

pub(super) fn valid_query(query: &[f32], dimensions: usize) -> bool {
    query.len() == dimensions
        && query.iter().any(|&value| value != 0.0)
        && query.iter().all(|value| value.is_finite())
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return f32::NAN;
    }
    let (a, tail_a) = a.as_chunks::<8>();
    let (b, tail_b) = b.as_chunks::<8>();
    let mut lanes = [0.0; 8];
    for (x, y) in a.iter().zip(b) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    lanes.into_iter().sum::<f32>() + tail_a.iter().zip(tail_b).map(|(x, y)| x * y).sum::<f32>()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Missing {
    Interrupted = 1,
    QueueBudget = 2,
    VectorBudget = 3,
    Evicted = 4,
    InputLimit = 5,
    Inference = 6,
    InvalidVector = 7,
    BatchLength = 8,
    Deadline = 9,
    ModelUnavailable = 10,
    WorkerUnavailable = 11,
}

impl Missing {
    pub fn dropped(self) -> bool {
        matches!(
            self,
            Self::QueueBudget | Self::VectorBudget | Self::Evicted | Self::InputLimit
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheHealth {
    pub entries: usize,
    pub bytes: usize,
    pub byte_limit: usize,
    pub dirty: usize,
    pub packed_bytes: usize,
    pub evictions: u64,
    pub recovered: bool,
    pub persistence_errors: u64,
    pub bytes_written: u64,
    pub compactions: u64,
    pub compaction_micros: u64,
    pub lock_wait_micros: u64,
}

#[derive(Clone)]
enum Value {
    Vector(Arc<Vec<f32>>),
    Missing(Missing),
}

type Changes = HashMap<Arc<str>, Option<Arc<Record>>>;
type Shard = HashMap<Arc<str>, Arc<Record>>;

struct Record {
    value: Value,
    frequency: AtomicU32,
    serial: u64,
    bytes: usize,
    _lease: Option<AllocationLease<'static>>,
}

#[derive(Clone)]
pub struct Snapshot {
    hasher: RandomState,
    shards: [Arc<Shard>; SHARDS],
    dimensions: usize,
    revision: u64,
    packed: Option<Arc<Matrix>>,
}

impl Snapshot {
    fn bucket(&self, key: &str) -> usize {
        self.hasher.hash_one(key) as usize % SHARDS
    }

    fn record(&self, key: &str) -> Option<&Record> {
        self.shards[self.bucket(key)].get(key).map(AsRef::as_ref)
    }

    pub fn version(&self) -> u64 {
        self.revision
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.packed = None;
    }

    pub fn dimensions(&self) -> usize {
        self.dimensions
    }

    pub fn vector(&self, hash: &str) -> Option<&[f32]> {
        if let Some(matrix) = &self.packed {
            return matrix.get(hash);
        }
        let record = self.record(hash)?;
        let Value::Vector(vector) = &record.value else {
            return None;
        };
        record.frequency.fetch_add(1, Ordering::Relaxed);
        Some(vector.as_slice())
    }

    pub fn contains(&self, hash: &str) -> bool {
        self.record(hash)
            .is_some_and(|r| matches!(r.value, Value::Vector(_)))
    }

    pub fn missing(&self, hash: &str) -> Option<Missing> {
        match &self.record(hash)?.value {
            Value::Missing(reason) => Some(*reason),
            Value::Vector(_) => None,
        }
    }

    pub fn best_passage<'a>(
        &self,
        query: &[f32],
        document: &'a str,
        chunks: &'a [String],
    ) -> Option<(&'a str, f32)> {
        if query.len() != self.dimensions {
            return None;
        }
        let score = |hash: &'a str| {
            let value = cosine(query, self.vector(hash)?);
            value.is_finite().then_some((hash, value))
        };
        if chunks.is_empty() {
            return score(document);
        }
        chunks
            .iter()
            .filter_map(|hash| score(hash))
            .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))
    }

    fn keys(&self) -> impl Iterator<Item = &Arc<str>> {
        self.shards.iter().flat_map(|shard| shard.keys())
    }
}

pub(super) struct Matrix {
    pub version: u64,
    pub dimensions: usize,
    pub bytes: usize,
    values: Vec<f32>,
    keys: HashMap<Arc<str>, (usize, Arc<Record>)>,
    _lease: AllocationLease<'static>,
}

impl Matrix {
    fn build(snapshot: &Snapshot, count: usize) -> Option<Self> {
        let cells = count.checked_mul(snapshot.dimensions)?;
        let bytes = cells.checked_mul(4)?.checked_add(count.checked_mul(96)?)?;
        let lease = BudgetRegistry::global()
            .try_reserve(
                CacheOwner::PreparedQueries,
                bytes as u64,
                bytes as u64,
                false,
            )
            .ok()?;
        let mut values = Vec::with_capacity(cells);
        let mut keys = HashMap::with_capacity(count);
        for shard in &snapshot.shards {
            for (key, record) in shard.iter() {
                if let Value::Vector(vector) = &record.value {
                    keys.insert(key.clone(), (values.len(), record.clone()));
                    values.extend_from_slice(vector);
                }
            }
        }
        Some(Self {
            version: snapshot.revision,
            dimensions: snapshot.dimensions,
            values,
            keys,
            bytes,
            _lease: lease,
        })
    }

    pub fn get(&self, hash: &str) -> Option<&[f32]> {
        let (start, record) = self.keys.get(hash)?;
        record.frequency.fetch_add(1, Ordering::Relaxed);
        Some(self.row(*start))
    }

    pub fn offset(&self, hash: &str) -> Option<usize> {
        self.keys.get(hash).map(|(start, _)| *start)
    }

    pub fn row(&self, start: usize) -> &[f32] {
        &self.values[start..start + self.dimensions]
    }
}

struct Entries {
    snapshot: Snapshot,
    order: BTreeSet<(u64, Arc<str>)>,
    limit: usize,
    bytes: usize,
    serial: u64,
    evictions: u64,
    markers: usize,
    dirty: Changes,
    rebuild: bool,
    managed: bool,
    durable: bool,
}

impl Entries {
    fn dirty(&mut self, key: Arc<str>, value: Option<Arc<Record>>) {
        if !self.durable || self.rebuild {
            return;
        }
        if self.dirty.len() >= 2 * MAX_ENTRIES {
            self.dirty.clear();
            self.rebuild = true;
            return;
        }
        self.dirty.insert(key, value);
    }

    fn remove(&mut self, key: &str, dirty: bool) -> bool {
        let slot = self.snapshot.bucket(key);
        let Some((key, old)) = Arc::make_mut(&mut self.snapshot.shards[slot]).remove_entry(key)
        else {
            return false;
        };
        self.snapshot.changed();
        self.bytes -= old.bytes;
        if matches!(old.value, Value::Vector(_)) {
            self.order.remove(&(old.serial, key.clone()));
        } else {
            self.markers -= 1;
        }
        if dirty {
            self.dirty(key, None);
        }
        true
    }

    fn evict(&mut self, dirty: bool) -> Option<Arc<str>> {
        let (_, key) = self
            .order
            .iter()
            .take(16)
            .min_by_key(|(_, key)| {
                self.snapshot
                    .record(key)
                    .map(|record| record.frequency.load(Ordering::Relaxed))
            })
            .cloned()?;
        self.remove(&key, dirty);
        self.evictions += 1;
        if self.managed {
            BudgetRegistry::global().record_eviction(CacheOwner::PreparedQueries, 1);
            self.put(key.clone(), Value::Missing(Missing::Evicted), dirty, false);
        }
        Some(key)
    }

    fn put(&mut self, key: Arc<str>, value: Value, dirty: bool, evict: bool) -> bool {
        let vector = matches!(value, Value::Vector(_));
        let bytes = RECORD_OVERHEAD
            + key.len()
            + if vector {
                self.snapshot.dimensions * 4
            } else {
                0
            };
        if self.snapshot.record(&key).is_some() {
            self.remove(&key, dirty);
        }
        if vector {
            while self.order.len() >= MAX_ENTRIES || self.bytes.saturating_add(bytes) > self.limit {
                if !evict || self.evict(dirty).is_none() {
                    return false;
                }
            }
        } else if self.markers >= MAX_ENTRIES || self.bytes.saturating_add(bytes) > self.limit {
            return false;
        }
        let lease = if self.managed {
            let Ok(lease) = BudgetRegistry::global().try_reserve(
                CacheOwner::PreparedQueries,
                bytes as u64,
                bytes as u64,
                false,
            ) else {
                return false;
            };
            Some(lease)
        } else {
            None
        };
        self.snapshot.changed();
        self.serial += 1;
        if vector {
            self.order.insert((self.serial, key.clone()));
        } else {
            self.markers += 1;
        }
        self.bytes += bytes;
        let record = Arc::new(Record {
            value,
            frequency: AtomicU32::new(0),
            serial: self.serial,
            bytes,
            _lease: lease,
        });
        if dirty {
            self.dirty(key.clone(), Some(record.clone()));
        }
        let slot = self.snapshot.bucket(&key);
        Arc::make_mut(&mut self.snapshot.shards[slot]).insert(key, record);
        true
    }
}

pub struct VectorCache {
    revision: String,
    dimensions: usize,
    scoped: bool,
    loaded: Once,
    entries: RwLock<Entries>,
    journal: Option<Mutex<Journal>>,
    lock_wait_micros: AtomicU64,
    persistence_errors: AtomicU64,
    written: AtomicU64,
    compactions: AtomicU64,
    compaction_micros: AtomicU64,
    recovered: std::sync::atomic::AtomicBool,
}

impl VectorCache {
    pub fn open(path: Option<PathBuf>, revision: &str) -> Self {
        Self::open_with_dimensions(path, revision, DIMENSIONS)
    }

    pub fn open_with_dimensions(path: Option<PathBuf>, revision: &str, dimensions: usize) -> Self {
        let cache = Self::lazy(path, revision, dimensions, false, false);
        cache.load();
        cache
    }

    pub fn open_lazy(path: Option<PathBuf>, revision: &str) -> Self {
        Self::lazy(path, revision, DIMENSIONS, false, false)
    }

    pub(super) fn lazy(
        path: Option<PathBuf>,
        revision: &str,
        dimensions: usize,
        managed: bool,
        scoped: bool,
    ) -> Self {
        let limit = if managed {
            CacheOwner::PreparedQueries.budget().active_bytes as usize
        } else {
            MAX_BYTES
        };
        Self {
            revision: revision.to_owned(),
            dimensions,
            scoped,
            loaded: Once::new(),
            entries: RwLock::new(Entries {
                snapshot: Snapshot {
                    hasher: RandomState::new(),
                    shards: std::array::from_fn(|_| Arc::default()),
                    dimensions,
                    revision: 0,
                    packed: None,
                },
                order: BTreeSet::new(),
                limit,
                bytes: 0,
                serial: 0,
                evictions: 0,
                markers: 0,
                dirty: Changes::new(),
                rebuild: false,
                managed,
                durable: path.is_some(),
            }),
            journal: path.map(|p| Mutex::new(Journal::new(p, revision, dimensions, scoped))),
            lock_wait_micros: AtomicU64::new(0),
            persistence_errors: AtomicU64::new(0),
            written: AtomicU64::new(0),
            compactions: AtomicU64::new(0),
            compaction_micros: AtomicU64::new(0),
            recovered: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(super) fn checkpoint(&self, path: PathBuf) -> io::Result<(String, u64)> {
        let snapshot = self.snapshot();
        let mut journal = Journal::new(path.clone(), self.revision(), self.dimensions, true);
        journal.commit(&Changes::new(), Some(&snapshot), self.health().bytes)?;
        Self::read_seal(path, self.revision(), self.dimensions, Some(&snapshot))
            .ok_or_else(|| io::Error::other("staged vector checkpoint changed"))
    }

    pub(crate) fn persisted_seal(
        path: PathBuf,
        revision: &str,
        dimensions: usize,
    ) -> Option<(String, u64)> {
        Self::read_seal(path, revision, dimensions, None)
    }

    fn read_seal(
        path: PathBuf,
        revision: &str,
        dimensions: usize,
        original: Option<&Snapshot>,
    ) -> Option<(String, u64)> {
        use ring::digest::{Context, SHA256};
        let mut journal = Journal::new(path, revision, dimensions, true);
        let values = journal.read().ok()?;
        if journal.recovered() || values.is_empty() || values.len() > MAX_ENTRIES {
            return None;
        }
        if original.is_some_and(|snapshot| snapshot.keys().count() != values.len()) {
            return None;
        }
        let mut rows = values.into_iter().collect::<Vec<_>>();
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut seal = Context::new(&SHA256);
        seal.update(revision.as_bytes());
        let count = rows.len() as u64;
        for (hash, record) in rows {
            let Value::Vector(vector) = record else {
                return None;
            };
            if original.is_some_and(|snapshot| snapshot.vector(&hash) != Some(vector.as_slice())) {
                return None;
            }
            seal.update(&(hash.len() as u64).to_le_bytes());
            seal.update(hash.as_bytes());
            for scalar in vector.iter() {
                seal.update(&scalar.to_le_bytes());
            }
        }
        Some((super::provision::hex(seal.finish().as_ref()), count))
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn load(&self) {
        self.loaded.call_once(|| {
            let Some(journal) = &self.journal else { return };
            let Ok(mut journal) = journal.lock() else {
                return;
            };
            match journal.read() {
                Ok(values) => {
                    self.recovered.store(journal.recovered(), Ordering::Release);
                    if let Ok(mut entries) = self.entries.write() {
                        let mut ordered = values.into_iter().collect::<Vec<_>>();
                        ordered.sort_unstable_by(|a, b| {
                            matches!(b.1, Value::Vector(_))
                                .cmp(&matches!(a.1, Value::Vector(_)))
                                .then_with(|| a.0.cmp(&b.0))
                        });
                        for (key, value) in ordered {
                            if !entries.put(key.clone(), value, false, false) {
                                entries.put(
                                    key,
                                    Value::Missing(Missing::VectorBudget),
                                    false,
                                    false,
                                );
                            }
                        }
                    }
                }
                Err(_) => {
                    self.persistence_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Entries> {
        let started = Instant::now();
        let reader = self.entries.read().unwrap_or_else(|e| e.into_inner());
        self.lock_wait_micros
            .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        reader
    }

    pub fn snapshot(&self) -> Snapshot {
        self.load();
        self.read().snapshot.clone()
    }

    pub(super) fn version(&self) -> u64 {
        self.read().snapshot.revision
    }

    pub(super) fn pack(&self) -> Option<Arc<Matrix>> {
        self.load();
        let (snapshot, count) = {
            let entries = self.read();
            if let Some(matrix) = &entries.snapshot.packed {
                return Some(matrix.clone());
            }
            (entries.snapshot.clone(), entries.order.len())
        };
        let matrix = Arc::new(Matrix::build(&snapshot, count)?);
        let mut entries = self.entries.write().ok()?;
        if entries.snapshot.revision != snapshot.revision {
            return None;
        }
        Some(entries.snapshot.packed.get_or_insert(matrix).clone())
    }

    pub fn get(&self, hash: &str) -> Option<Arc<Vec<f32>>> {
        self.load();
        let entries = self.read();
        let record = entries.snapshot.record(hash)?;
        let Value::Vector(vector) = &record.value else {
            return None;
        };
        record.frequency.fetch_add(1, Ordering::Relaxed);
        Some(vector.clone())
    }

    pub fn contains(&self, hash: &str) -> bool {
        self.load();
        self.read().snapshot.contains(hash)
    }

    pub fn missing(&self, hash: &str) -> Option<Missing> {
        self.load();
        self.read().snapshot.missing(hash)
    }

    pub fn insert(&self, hash: &str, vector: Vec<f32>) {
        if let Some(vector) = normalize(vector, self.dimensions) {
            self.store(hash, vector, true);
        }
    }

    pub(super) fn store(&self, hash: &str, vector: Vec<f32>, evict: bool) -> bool {
        if hash.is_empty() || hash.len() > MAX_KEY || vector.len() != self.dimensions {
            return false;
        }
        self.load();
        self.entries.write().is_ok_and(|mut entries| {
            entries.put(hash.into(), Value::Vector(Arc::new(vector)), true, evict)
        })
    }

    pub(super) fn note(&self, hash: &str, reason: Missing) {
        if hash.is_empty() || hash.len() > MAX_KEY {
            return;
        }
        self.load();
        if let Ok(mut entries) = self.entries.write()
            && !entries.snapshot.contains(hash)
            && entries.snapshot.missing(hash) != Some(reason)
        {
            entries.put(hash.into(), Value::Missing(reason), true, false);
        }
    }

    pub(super) fn set_limit(&self, bytes: usize) -> Vec<Arc<str>> {
        let Ok(mut entries) = self.entries.write() else {
            return Vec::new();
        };
        entries.limit = bytes.min(MAX_BYTES);
        let mut evicted = Vec::new();
        while entries.bytes > entries.limit {
            let Some(key) = entries.evict(true) else {
                break;
            };
            evicted.push(key);
        }
        evicted
    }

    pub(super) fn persisted_scope(&self) -> bool {
        self.scoped && self.journal.is_some()
    }

    pub(super) fn retain_manifest(&self, live: &HashSet<Arc<str>>) {
        let stale = self
            .snapshot()
            .keys()
            .filter(|key| !live.contains(*key))
            .map(ToString::to_string)
            .collect();
        self.remove_many(&stale);
    }

    pub fn retain(&self, live: &HashSet<String>) {
        let stale = self
            .snapshot()
            .keys()
            .filter(|key| !live.contains(key.as_ref()))
            .map(ToString::to_string)
            .collect();
        self.remove_many(&stale);
    }

    pub fn remove_many(&self, stale: &HashSet<String>) -> bool {
        self.forget(stale, true)
    }

    pub(super) fn forget(&self, stale: &HashSet<String>, dirty: bool) -> bool {
        if stale.is_empty() {
            return false;
        }
        self.load();
        let Ok(mut entries) = self.entries.write() else {
            return false;
        };
        let mut removed = false;
        for hash in stale {
            removed |= entries.remove(hash, dirty);
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.load();
        self.read().order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn health(&self) -> CacheHealth {
        let entries = self.read();
        CacheHealth {
            entries: entries.order.len(),
            bytes: entries.bytes,
            byte_limit: entries.limit,
            packed_bytes: entries
                .snapshot
                .packed
                .as_ref()
                .map_or(0, |matrix| matrix.bytes),
            dirty: if entries.rebuild {
                entries.order.len() + entries.markers + 1
            } else {
                entries.dirty.len()
            },
            evictions: entries.evictions,
            recovered: self.recovered.load(Ordering::Acquire),
            persistence_errors: self.persistence_errors.load(Ordering::Relaxed),
            bytes_written: self.written.load(Ordering::Relaxed),
            compactions: self.compactions.load(Ordering::Relaxed),
            compaction_micros: self.compaction_micros.load(Ordering::Relaxed),
            lock_wait_micros: self.lock_wait_micros.load(Ordering::Relaxed),
        }
    }

    pub fn persist(&self) -> io::Result<()> {
        let Some(journal) = &self.journal else {
            return Ok(());
        };
        self.load();
        let mut journal = journal
            .lock()
            .map_err(|_| io::Error::other("vector journal unavailable"))?;
        let (changes, rebuild) = {
            let mut entries = self
                .entries
                .write()
                .map_err(|_| io::Error::other("vector snapshot unavailable"))?;
            if !entries.rebuild && entries.dirty.is_empty() {
                return Ok(());
            }
            let rebuild = std::mem::take(&mut entries.rebuild).then(|| entries.snapshot.clone());
            (std::mem::take(&mut entries.dirty), rebuild)
        };
        let started = Instant::now();
        let live_bytes = self.read().bytes;
        match journal.commit(&changes, rebuild.as_ref(), live_bytes) {
            Ok(report) => {
                self.written.fetch_add(report.written, Ordering::Relaxed);
                if report.compacted {
                    self.compactions.fetch_add(1, Ordering::Relaxed);
                    self.compaction_micros
                        .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                }
                self.recovered.store(journal.recovered(), Ordering::Release);
                Ok(())
            }
            Err(error) => {
                self.persistence_errors.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut entries) = self.entries.write() {
                    if rebuild.is_some() || entries.dirty.len() + changes.len() > 2 * MAX_ENTRIES {
                        entries.dirty.clear();
                        entries.rebuild = true;
                    } else if !entries.rebuild {
                        for (key, value) in changes {
                            entries.dirty.entry(key).or_insert(value);
                        }
                    }
                }
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_shared_cache_accepts_new_vectors_at_capacity() {
        let cache = VectorCache::open(None, "fixture");
        for i in 0..MAX_ENTRIES {
            cache.insert(&format!("old-{i}"), vec![1.0; DIMENSIONS]);
        }
        cache.insert("new", vec![1.0; DIMENSIONS]);
        assert!(cache.contains("new"));
        assert_eq!(cache.len(), MAX_ENTRIES);
    }

    #[test]
    fn concurrent_persists_each_succeed_and_leave_a_loadable_file() {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-vectors-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let path = directory.join("nested").join("vectors.bin");
        let cache = Arc::new(VectorCache::open(Some(path.clone()), "fixture"));
        for i in 0..200 {
            cache.insert(&format!("doc-{i}"), vec![1.0; DIMENSIONS]);
        }
        let workers = (0..8)
            .map(|_| {
                let cache = cache.clone();
                std::thread::spawn(move || (0..25).try_for_each(|_| cache.persist()))
            })
            .collect::<Vec<_>>();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        let reopened = VectorCache::open(Some(path), "fixture");
        assert_eq!(reopened.len(), 200);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn open_lazy_defers_disk_load_until_first_access() {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-vectors-lazy-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let path = directory.join("vectors.bin");
        let lazy = VectorCache::open_lazy(Some(path.clone()), "fixture");
        let writer = VectorCache::open(Some(path.clone()), "fixture");
        writer.insert("doc-1", vec![1.0; DIMENSIONS]);
        writer.persist().unwrap();

        assert!(lazy.contains("doc-1"));
        assert_eq!(lazy.len(), 1);
        assert!(lazy.get("doc-1").is_some());

        writer.insert("doc-2", vec![1.0; DIMENSIONS]);
        writer.persist().unwrap();
        assert!(!lazy.contains("doc-2"));
        fs::remove_dir_all(directory).unwrap();
    }
}
