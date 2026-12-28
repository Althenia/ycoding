use super::provision::DIMENSIONS;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Once, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

const MAGIC: &[u8; 8] = b"CUEVEC01";
const MAX_ENTRIES: usize = 50_000;
const MAX_FILE_BYTES: u64 = 96 * 1024 * 1024;

pub fn normalized(mut vector: Vec<f32>) -> Option<Vec<f32>> {
    if vector.len() != DIMENSIONS || vector.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm == 0.0 {
        return None;
    }
    vector.iter_mut().for_each(|v| *v /= norm);
    Some(vector)
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub struct VectorCache {
    path: Option<PathBuf>,
    revision: String,
    loaded: Once,
    entries: RwLock<Entries>,
}

struct Entries {
    vectors: HashMap<String, Arc<Vec<f32>>>,
    order: VecDeque<String>,
}

impl VectorCache {
    pub fn open(path: Option<PathBuf>, revision: &str) -> Self {
        let cache = Self::open_lazy(path, revision);
        cache.load();
        cache
    }

    pub fn open_lazy(path: Option<PathBuf>, revision: &str) -> Self {
        Self {
            path,
            revision: revision.to_owned(),
            loaded: Once::new(),
            entries: RwLock::new(Entries {
                vectors: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    pub fn load(&self) {
        self.loaded.call_once(|| {
            let Some(entries) = self
                .path
                .as_deref()
                .filter(|p| {
                    fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE_BYTES)
                })
                .and_then(|p| fs::read(p).ok())
                .and_then(|bytes| decode(&bytes, &self.revision))
            else {
                return;
            };
            let mut order: Vec<_> = entries.keys().cloned().collect();
            order.sort();
            if let Ok(mut slot) = self.entries.write() {
                slot.vectors = entries;
                slot.order = order.into();
            }
        });
    }

    fn key(&self, hash: &str) -> String {
        format!("{}:{hash}", self.revision)
    }

    pub fn get(&self, hash: &str) -> Option<Arc<Vec<f32>>> {
        self.load();
        self.entries
            .read()
            .ok()?
            .vectors
            .get(&self.key(hash))
            .cloned()
    }

    pub fn contains(&self, hash: &str) -> bool {
        self.load();
        self.entries
            .read()
            .is_ok_and(|e| e.vectors.contains_key(&self.key(hash)))
    }

    pub fn insert(&self, hash: &str, vector: Vec<f32>) {
        if hash.len() > 128 {
            return;
        }
        self.load();
        if let (Some(vector), Ok(mut entries)) = (normalized(vector), self.entries.write()) {
            let key = self.key(hash);
            if !entries.vectors.contains_key(&key) {
                if entries.vectors.len() >= MAX_ENTRIES
                    && let Some(oldest) = entries.order.pop_front()
                {
                    entries.vectors.remove(&oldest);
                }
                entries.order.push_back(key.clone());
            }
            entries.vectors.insert(key, Arc::new(vector));
        }
    }

    pub fn retain(&self, live: &HashSet<String>) {
        self.load();
        if let Ok(mut entries) = self.entries.write() {
            let keep: HashSet<String> = live.iter().map(|h| self.key(h)).collect();
            entries.vectors.retain(|k, _| keep.contains(k));
            entries.order.retain(|k| keep.contains(k));
        }
    }

    pub fn remove_many(&self, stale: &HashSet<String>) -> bool {
        if stale.is_empty() {
            return false;
        }
        self.load();
        let Ok(mut entries) = self.entries.write() else {
            return false;
        };
        let remove: HashSet<String> = stale.iter().map(|h| self.key(h)).collect();
        let before = entries.vectors.len();
        entries.vectors.retain(|k, _| !remove.contains(k));
        entries.order.retain(|k| !remove.contains(k));
        entries.vectors.len() != before
    }

    pub fn len(&self) -> usize {
        self.load();
        self.entries.read().map_or(0, |e| e.vectors.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn persist(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        self.load();
        let entries = self
            .entries
            .read()
            .map_err(|_| std::io::Error::other("poisoned"))?;
        let mut buffer = Vec::with_capacity(16 + entries.vectors.len() * (DIMENSIONS * 4 + 80));
        buffer.extend_from_slice(MAGIC);
        buffer.extend_from_slice(&(entries.vectors.len() as u32).to_le_bytes());
        let mut keys: Vec<_> = entries.vectors.keys().collect();
        keys.sort();
        for key in keys {
            buffer.extend_from_slice(&(key.len() as u16).to_le_bytes());
            buffer.extend_from_slice(key.as_bytes());
            for value in entries.vectors[key].iter() {
                buffer.extend_from_slice(&value.to_le_bytes());
            }
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temporary = path.with_extension(format!(
            "{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let written = fs::File::create(&temporary).and_then(|mut file| {
            file.write_all(&buffer)?;
            file.sync_all()
        });
        match written.and_then(|()| fs::rename(&temporary, path)) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&temporary);
                Err(error)
            }
        }
    }
}

fn decode(bytes: &[u8], revision: &str) -> Option<HashMap<String, Arc<Vec<f32>>>> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let count = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    if count > MAX_ENTRIES {
        return None;
    }
    let mut cursor = &rest[4..];
    let mut out = HashMap::with_capacity(count);
    for _ in 0..count {
        let len = u16::from_le_bytes(cursor.get(..2)?.try_into().ok()?) as usize;
        let key = std::str::from_utf8(cursor.get(2..2 + len)?)
            .ok()?
            .to_owned();
        cursor = &cursor[2 + len..];
        let raw = cursor.get(..DIMENSIONS * 4)?;
        cursor = &cursor[DIMENSIONS * 4..];
        if key.starts_with(&format!("{revision}:")) {
            let vector = raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect();
            out.insert(key, Arc::new(normalized(vector)?));
        }
    }
    cursor.is_empty().then_some(out)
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
