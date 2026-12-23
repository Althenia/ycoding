use super::{
    document::{Document, Fields},
    error::Error,
    markdown,
    provision::{self, Pin},
    vectors::{VectorCache, cosine, normalized},
};
use fastembed::{
    AutoDevicePolicy, InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles,
    UserDefinedEmbeddingModel,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
};

pub const QUERY_INSTRUCTION: &str = "Represent this sentence for searching relevant passages: ";
const BATCH: usize = 8;
const MAX_TEXT_CHARS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Starting,
    Ready,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub models: PathBuf,
    pub vectors: Option<PathBuf>,
    pub pin: Pin,
    pub base_url: Option<String>,
    pub threads: usize,
}

impl Config {
    pub fn new(models: PathBuf, vectors: Option<PathBuf>) -> Self {
        Self {
            models,
            vectors,
            pin: provision::BGE_SMALL,
            base_url: None,
            threads: 2,
        }
    }
}

pub trait Embedder: Send {
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error>;
}

struct Onnx(TextEmbedding);

impl Embedder for Onnx {
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
        self.0
            .embed(texts, Some(BATCH))
            .map_err(|e| Error::Model(e.to_string()))
    }
}

enum Job {
    Warm,
    Embed(String, String),
}

struct Shared {
    config: Config,
    cache: VectorCache,
    status: AtomicU8,
    probing: AtomicBool,
    model: Mutex<Option<Box<dyn Embedder>>>,
    queued: Mutex<HashSet<String>>,
    owners: Mutex<HashMap<u64, HashSet<String>>>,
    next_owner: AtomicU64,
}

pub struct Semantic {
    shared: Arc<Shared>,
    sender: Arc<Mutex<Option<mpsc::Sender<Job>>>>,
}

pub fn embedding_chunks(doc: &Document) -> Vec<(String, String)> {
    markdown::parse(doc)
        .chunks
        .into_iter()
        .map(|chunk| (chunk.hash, chunk.text))
        .collect()
}

pub fn embedding_text(fields: &Fields) -> String {
    let mut text = String::new();
    let description = markdown::positive_description(&fields.description);
    for part in [fields.title.as_str(), description] {
        if !part.is_empty() {
            text.push_str(part);
            text.push_str(". ");
        }
    }
    let tags = fields.tags.join(", ");
    if !tags.is_empty() {
        text.push_str(&tags);
        text.push_str(". ");
    }
    text.push_str(&fields.body);
    text.chars().take(MAX_TEXT_CHARS).collect()
}

impl Semantic {
    pub fn new(config: Config) -> Arc<Self> {
        let cache = VectorCache::open_lazy(
            config.vectors.clone(),
            &format!("{}@{}", provision::MODEL_ID, config.pin.revision),
        );
        Arc::new(Self {
            shared: Arc::new(Shared {
                config,
                cache,
                status: AtomicU8::new(0),
                probing: AtomicBool::new(false),
                model: Mutex::new(None),
                queued: Mutex::default(),
                owners: Mutex::default(),
                next_owner: AtomicU64::new(1),
            }),
            sender: Arc::new(Mutex::new(None)),
        })
    }

    pub fn allocate_owner(&self) -> u64 {
        self.shared.next_owner.fetch_add(1, Ordering::Relaxed)
    }

    pub fn update_owner_hashes(&self, owner: u64, live: HashSet<String>) {
        let evicted = {
            let Ok(mut owners) = self.shared.owners.lock() else {
                return;
            };
            let previous = owners.insert(owner, live.clone()).unwrap_or_default();
            if previous.is_empty() {
                return;
            }
            let mut evicted = HashSet::new();
            for hash in previous {
                if live.contains(&hash) {
                    continue;
                }
                let shared_elsewhere = owners
                    .iter()
                    .any(|(&other, set)| other != owner && set.contains(&hash));
                if !shared_elsewhere {
                    evicted.insert(hash);
                }
            }
            evicted
        };
        if !evicted.is_empty() && self.shared.cache.remove_many(&evicted) {
            let _ = self.shared.cache.persist();
        }
    }

    pub fn status(&self) -> Status {
        match self.shared.status.load(Ordering::Acquire) {
            0 => Status::Idle,
            1 => Status::Starting,
            2 => Status::Ready,
            _ => Status::Failed,
        }
    }

    pub fn with_embedder(config: Config, embedder: Box<dyn Embedder>) -> Arc<Self> {
        let semantic = Self::new(config);
        if let Ok(mut model) = semantic.shared.model.lock() {
            *model = Some(embedder);
            semantic.shared.status.store(2, Ordering::Release);
        }
        semantic
    }

    pub fn cache(&self) -> &VectorCache {
        &self.shared.cache
    }

    fn send(&self, job: Job) {
        send_job(&self.shared, &self.sender, job);
    }

    pub fn warm(&self) {
        self.send(Job::Warm);
    }

    pub fn warm_if_provisioned(&self) {
        if self.status() != Status::Idle {
            return;
        }
        let dir = provision::directory(&self.shared.config.models, &self.shared.config.pin);
        if !dir.join("model.onnx").is_file() {
            return;
        }
        if self
            .shared
            .probing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let shared = self.shared.clone();
        let sender = self.sender.clone();
        let spawned = std::thread::Builder::new()
            .name("cue-warm-probe".into())
            .spawn(move || {
                let provisioned = provision::is_provisioned(&dir, &shared.config.pin);
                shared.probing.store(false, Ordering::Release);
                if provisioned {
                    shared.cache.load();
                    send_job(&shared, &sender, Job::Warm);
                }
            });
        if spawned.is_err() {
            self.shared.probing.store(false, Ordering::Release);
        }
    }

    pub async fn install(&self) -> Result<PathBuf, Error> {
        let config = &self.shared.config;
        let directory =
            provision::provision(&config.models, &config.pin, config.base_url.as_deref()).await?;
        if self.status() == Status::Failed
            && let Ok(mut sender) = self.sender.lock()
        {
            *sender = None;
            self.shared.status.store(0, Ordering::Release);
        }
        Ok(directory)
    }

    pub fn installed(&self) -> bool {
        let config = &self.shared.config;
        provision::is_marked(
            &provision::directory(&config.models, &config.pin),
            &config.pin,
        )
    }

    pub fn model(&self) -> (&'static str, &'static str) {
        (provision::MODEL_ID, self.shared.config.pin.revision)
    }

    pub fn enqueue(&self, hash: &str, text: String) {
        if self.shared.cache.contains(hash) {
            return;
        }
        let Ok(mut queued) = self.shared.queued.lock() else {
            return;
        };
        if queued.insert(hash.to_owned()) {
            drop(queued);
            self.send(Job::Embed(hash.to_owned(), text));
        }
    }

    pub fn pending(&self) -> usize {
        self.shared.queued.lock().map_or(0, |q| q.len())
    }

    pub fn query_vector(&self, text: &str) -> Option<Vec<f32>> {
        if self.status() != Status::Ready {
            return None;
        }
        let mut guard = self.shared.model.lock().ok()?;
        let model = guard.as_mut()?;
        let prompt = if text.starts_with(QUERY_INSTRUCTION) {
            text.to_owned()
        } else {
            format!("{QUERY_INSTRUCTION}{text}")
        };
        let vector = model.embed(&[prompt]).ok()?.into_iter().next()?;
        normalized(vector)
    }

    pub fn nearest<'a>(
        &self,
        query: &[f32],
        candidates: impl Iterator<Item = (&'a str, &'a str)>,
        floor: f32,
        limit: usize,
    ) -> Vec<(String, f32)> {
        let mut scored: Vec<(String, f32)> = candidates
            .filter_map(|(key, hash)| {
                let vector = self.shared.cache.get(hash)?;
                let similarity = cosine(query, &vector);
                (similarity >= floor).then(|| (key.to_owned(), similarity))
            })
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scored.truncate(limit);
        scored
    }

    pub fn score_chunks<'a>(
        &self,
        query: &[f32],
        candidates: impl Iterator<Item = (&'a str, &'a str, &'a [String])>,
    ) -> (HashMap<String, f32>, usize) {
        let mut out = HashMap::new();
        let mut eligible = 0;
        for (key, doc_hash, chunks) in candidates {
            eligible += 1;
            let mut best: Option<f32> = None;
            for hash in chunks {
                if let Some(vector) = self.shared.cache.get(hash) {
                    let sim = cosine(query, &vector);
                    best = Some(best.map_or(sim, |prev| prev.max(sim)));
                }
            }
            if best.is_none()
                && let Some(vector) = self.shared.cache.get(doc_hash)
            {
                best = Some(cosine(query, &vector));
            }
            if let Some(score) = best {
                out.insert(key.to_owned(), score);
            }
        }
        (out, eligible)
    }
}

fn load(config: &Config) -> Result<Box<dyn Embedder>, Error> {
    let dir = provision::directory(&config.models, &config.pin);
    if !provision::is_provisioned(&dir, &config.pin) {
        return Err(Error::Model("model is not provisioned".into()));
    }
    let read = |name: &str| provision::read_artifact(&dir, &config.pin, name);
    let model = UserDefinedEmbeddingModel::new(
        read("model.onnx")?,
        TokenizerFiles {
            tokenizer_file: read("tokenizer.json")?,
            config_file: read("config.json")?,
            special_tokens_map_file: read("special_tokens_map.json")?,
            tokenizer_config_file: read("tokenizer_config.json")?,
        },
    )
    .with_pooling(Pooling::Cls);
    let embedder = TextEmbedding::try_new_from_user_defined(
        model,
        InitOptionsUserDefined::new()
            .with_max_length(512)
            .with_intra_threads(config.threads.max(1))
            .with_auto_device(AutoDevicePolicy::PreferCPU),
    )
    .map_err(|e| Error::Model(e.to_string()))?;
    Ok(Box::new(Onnx(embedder)))
}

fn send_job(shared: &Arc<Shared>, sender: &Mutex<Option<mpsc::Sender<Job>>>, job: Job) {
    let Ok(mut sender) = sender.lock() else {
        return;
    };
    if shared.status.load(Ordering::Acquire) == 3 {
        return;
    }
    let tx = sender.get_or_insert_with(|| {
        let (tx, rx) = mpsc::channel();
        let shared = shared.clone();
        if shared.status.load(Ordering::Acquire) != 2 {
            shared.status.store(1, Ordering::Release);
        }
        let _ = std::thread::Builder::new()
            .name("cue-embedding".into())
            .spawn(move || worker(shared, rx));
        tx
    });
    let _ = tx.send(job);
}

fn worker(shared: Arc<Shared>, rx: mpsc::Receiver<Job>) {
    let loaded = shared.model.lock().is_ok_and(|model| model.is_some());
    match if loaded {
        Ok(None)
    } else {
        load(&shared.config).map(Some)
    } {
        Ok(model) => {
            shared.cache.load();
            if let Some(model) = model
                && let Ok(mut slot) = shared.model.lock()
            {
                *slot = Some(model);
            }
            shared.status.store(2, Ordering::Release);
        }
        Err(_) => {
            shared.status.store(3, Ordering::Release);
            return;
        }
    }
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while batch.len() < BATCH
            && let Ok(job) = rx.try_recv()
        {
            batch.push(job);
        }
        let jobs: Vec<(String, String)> = batch
            .into_iter()
            .filter_map(|job| match job {
                Job::Embed(hash, text) => Some((hash, text)),
                Job::Warm => None,
            })
            .collect();
        if !jobs.is_empty() {
            let texts: Vec<String> = jobs.iter().map(|(_, t)| t.clone()).collect();
            let result = shared
                .model
                .lock()
                .ok()
                .and_then(|mut guard| guard.as_mut()?.embed(&texts).ok());
            if let Some(vectors) = result {
                for ((hash, _), vector) in jobs.iter().zip(vectors) {
                    shared.cache.insert(hash, vector);
                }
            }
            if let Ok(mut queued) = shared.queued.lock() {
                for (hash, _) in &jobs {
                    queued.remove(hash);
                }
            }
        }
        if shared.queued.lock().is_ok_and(|q| q.is_empty()) {
            let _ = shared.cache.persist();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::provision::tests::{FIXTURE, scratch, serve};
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn score_chunks_reports_eligible_and_cached_documents() {
        let semantic = Semantic::new(Config::new(PathBuf::new(), None));
        semantic
            .cache()
            .insert("chunk", vec![1.0; provision::DIMENSIONS]);
        let chunks = vec!["chunk".to_owned()];
        let missing: Vec<String> = Vec::new();
        let (scores, eligible) = semantic.score_chunks(
            &[1.0; provision::DIMENSIONS],
            [
                ("cached", "document", chunks.as_slice()),
                ("missing", "absent", missing.as_slice()),
            ]
            .into_iter(),
        );
        assert_eq!(eligible, 2);
        assert_eq!(scores.len(), 1);
        assert!(scores.contains_key("cached"));
        let (scores, eligible) = semantic.score_chunks(&[], std::iter::empty());
        assert_eq!(eligible, 0);
        assert!(scores.is_empty());
    }

    #[compio::test]
    async fn install_provisions_the_pin_and_lets_a_failed_load_retry() {
        let (base, _) = serve(vec![("onnx/model.onnx", b"abc"), ("config.json", b"hello")]);
        let root = scratch("semantic-install");
        let mut config = Config::new(root.0.clone(), None);
        config.pin = FIXTURE;
        config.base_url = Some(base);
        let semantic = Semantic::new(config);
        semantic.warm();
        let started = Instant::now();
        while semantic.status() != Status::Failed {
            assert!(started.elapsed() < Duration::from_secs(10));
            crate::exec::sleep(Duration::from_millis(10)).await;
        }
        let directory = semantic.install().await.unwrap();
        assert_eq!(directory, provision::directory(&root.0, &FIXTURE));
        assert!(provision::is_provisioned(&directory, &FIXTURE));
        assert_eq!(semantic.status(), Status::Idle);
    }

    #[compio::test]
    async fn new_is_lazy_and_warm_if_provisioned_stays_idle_when_unprovisioned() {
        let root = scratch("semantic-warm-if-provisioned");
        let vectors = root.0.join("vectors.bin");
        let mut config = Config::new(root.0.clone(), Some(vectors.clone()));
        config.pin = FIXTURE;
        let started = Instant::now();
        let semantic = Semantic::new(config);
        semantic.warm_if_provisioned();
        assert!(started.elapsed() < Duration::from_millis(200));
        assert_eq!(semantic.status(), Status::Idle);

        let dir = provision::directory(&root.0, &FIXTURE);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.onnx"), b"tampered").unwrap();
        let probe_started = Instant::now();
        semantic.warm_if_provisioned();
        assert!(probe_started.elapsed() < Duration::from_millis(200));
        let wait = Instant::now();
        while semantic.shared.probing.load(Ordering::Acquire) {
            assert!(wait.elapsed() < Duration::from_secs(5));
            crate::exec::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(semantic.status(), Status::Idle);

        let revision = format!("{}@{}", provision::MODEL_ID, FIXTURE.revision);
        let writer = VectorCache::open(Some(vectors), &revision);
        writer.insert("lazy-doc", vec![1.0; provision::DIMENSIONS]);
        writer.persist().unwrap();
        assert!(semantic.cache().contains("lazy-doc"));
    }
}
