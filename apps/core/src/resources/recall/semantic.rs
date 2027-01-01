mod query;
mod readiness;
mod schedule;
mod search;
mod staging;
mod worker;

pub use search::{SearchFallback, SearchIndex, SearchMode, SearchResult};

use super::{
    SearchControl, analysis,
    document::{Document, Fields},
    error::Error,
    markdown,
    provision::{self, Pin},
    vectors::{self, CacheHealth, Missing, VectorCache, cosine},
};
pub use fastembed::Pooling;
use fastembed::{
    AutoDevicePolicy, InitOptionsUserDefined, TextEmbedding, TokenizerFiles,
    UserDefinedEmbeddingModel,
};
use query::Queries;
use ring::digest::{Context, SHA256};
pub use schedule::{Counts, Coverage};
use schedule::{Manifest, Plan};
use std::{
    cmp::Ordering as Cmp,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use worker::Flush;

pub const QUERY_INSTRUCTION: &str = "Represent this sentence for searching relevant passages: ";
const BATCH: usize = 8;
const MAX_TEXT_CHARS: usize = 2000;
type PassageScores = (HashMap<String, (String, f32)>, usize);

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub model_id: &'static str,
    pub revision: &'static str,
    pub dimensions: usize,
    pub max_length: usize,
    pub query_prefix: &'static str,
    pub document_prefix: &'static str,
    pub pooling: Pooling,
}

impl Profile {
    pub const BGE_SMALL: Self = Self {
        model_id: provision::MODEL_ID,
        revision: "bge-small-en-v1.5:1",
        dimensions: provision::DIMENSIONS,
        max_length: 512,
        query_prefix: QUERY_INSTRUCTION,
        document_prefix: "",
        pooling: Pooling::Cls,
    };

    pub const MULTILINGUAL_E5_SMALL: Self = Self {
        model_id: provision::MULTILINGUAL_E5_SMALL.repository,
        revision: "multilingual-e5-small:1",
        dimensions: 384,
        max_length: 512,
        query_prefix: "query: ",
        document_prefix: "passage: ",
        pooling: Pooling::Mean,
    };

    fn valid_for(&self, pin: &Pin) -> bool {
        if !provision::valid_pin(pin) {
            return false;
        }
        if self.model_id == Self::MULTILINGUAL_E5_SMALL.model_id
            || *pin == provision::MULTILINGUAL_E5_SMALL
        {
            return *self == Self::MULTILINGUAL_E5_SMALL
                && *pin == provision::MULTILINGUAL_E5_SMALL;
        }
        if self.model_id == Self::BGE_SMALL.model_id || *pin == provision::BGE_SMALL {
            return *self == Self::BGE_SMALL;
        }
        !self.model_id.is_empty()
            && !self.revision.is_empty()
            && (1..=vectors::MAX_DIMENSIONS).contains(&self.dimensions)
            && (1..=8192).contains(&self.max_length)
            && self.query_prefix.len() <= 4096
            && self.document_prefix.len() <= 4096
    }

    fn identity(&self, pin: &Pin) -> String {
        let pooling = match self.pooling {
            Pooling::Cls => "cls",
            Pooling::Mean => "mean",
        };
        let mut hash = Context::new(&SHA256);
        for field in [
            "cue-vectors-v2",
            self.model_id,
            self.revision,
            pin.repository,
            pin.revision,
            self.query_prefix,
            self.document_prefix,
            pooling,
            "l2-f64-v1",
            markdown::CHUNK_REVISION,
            analysis::REVISION,
            "fastembed-7.8.0:cpu",
        ] {
            feed(&mut hash, field.as_bytes());
        }
        hash.update(&(self.dimensions as u64).to_le_bytes());
        hash.update(&(self.max_length as u64).to_le_bytes());
        for artifact in pin.artifacts {
            feed(&mut hash, artifact.name.as_bytes());
            feed(&mut hash, artifact.remote.as_bytes());
            feed(&mut hash, artifact.sha256.as_bytes());
            hash.update(&artifact.size.to_le_bytes());
        }
        provision::hex(hash.finish().as_ref())
    }
}

fn feed(hash: &mut Context, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn micros(duration: Duration) -> u64 {
    duration.as_micros().min(u128::from(u64::MAX)) as u64
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelState {
    #[default]
    Unknown,
    Missing,
    Installed,
    Verifying,
    Loading,
    Ready,
    Degraded,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelFailure {
    NotInstalled,
    Integrity,
    Configuration,
    Initialization,
    Worker,
}

#[derive(Default)]
struct Evidence {
    state: ModelState,
    failure: Option<ModelFailure>,
    installed: bool,
    loaded_revision: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub struct Health {
    pub model_state: ModelState,
    pub model_failure: Option<ModelFailure>,
    pub loaded_revision: Option<&'static str>,
    pub pending: usize,
    pub queue_bytes: usize,
    pub scheduled: usize,
    pub deferred: usize,
    pub oldest_micros: Option<u64>,
    pub retries: u64,
    pub stale: u64,
    pub dropped: u64,
    pub failed: u64,
    pub completed: u64,
    pub last_failure: Option<Missing>,
    pub paused: bool,
    pub needs_reconciliation: bool,
    pub cache: CacheHealth,
    pub query_hits: u64,
    pub query_misses: u64,
    pub query_coalesced: u64,
    pub query_failures: u64,
    pub query_calls: u64,
    pub batch_calls: u64,
    pub query_inference_micros: u64,
    pub batch_inference_micros: u64,
    pub query_wait_micros: u64,
    pub query_cache_micros: u64,
    pub queue_wait_micros: u64,
    pub scoring_micros: u64,
}

struct Shared {
    config: Config,
    profile: Profile,
    space_id: String,
    status: AtomicU8,
    probing: AtomicBool,
    paused: Arc<AtomicBool>,
    evidence: Mutex<Evidence>,
    model: Mutex<Option<Box<dyn Embedder>>>,
    scopes: Mutex<BTreeMap<String, Weak<Semantic>>>,
    wake: Mutex<Option<mpsc::SyncSender<()>>>,
    next_owner: AtomicU64,
    control: Arc<async_lock::Mutex<()>>,
}

struct Scope {
    cache: VectorCache,
    plan: Mutex<Plan>,
    queries: Mutex<Queries>,
    flush: Mutex<Flush>,
    queue_wait_micros: AtomicU64,
    batch_calls: AtomicU64,
    batch_inference_micros: AtomicU64,
    scoring_micros: AtomicU64,
}

pub struct Semantic {
    shared: Arc<Shared>,
    scope: Arc<Scope>,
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

impl Scope {
    fn new(cache: VectorCache, paused: Arc<AtomicBool>) -> Self {
        Self {
            cache,
            plan: Mutex::new(Plan::new(paused)),
            queries: Mutex::default(),
            flush: Mutex::default(),
            queue_wait_micros: AtomicU64::new(0),
            batch_calls: AtomicU64::new(0),
            batch_inference_micros: AtomicU64::new(0),
            scoring_micros: AtomicU64::new(0),
        }
    }
}

impl Semantic {
    pub fn new(config: Config) -> Arc<Self> {
        Self::new_with_profile(config, Profile::BGE_SMALL)
    }

    pub fn new_with_profile(config: Config, profile: Profile) -> Arc<Self> {
        Self::create(config, profile, false)
    }

    fn create(config: Config, profile: Profile, injected: bool) -> Arc<Self> {
        let mut space_id = profile.identity(&config.pin);
        if injected {
            space_id.insert_str(0, "injected:");
        }
        let path = config.vectors.clone();
        let shared = Arc::new(Shared {
            config,
            profile,
            space_id,
            status: AtomicU8::new(0),
            probing: AtomicBool::new(false),
            paused: Arc::default(),
            evidence: Mutex::default(),
            model: Mutex::new(None),
            scopes: Mutex::default(),
            wake: Mutex::default(),
            next_owner: AtomicU64::new(1),
            control: Arc::new(async_lock::Mutex::new(())),
        });
        Self::open_scope(&shared, shared.space_id.clone(), path)
    }

    fn open_scope(shared: &Arc<Shared>, identity: String, path: Option<PathBuf>) -> Arc<Self> {
        let mut scopes = shared.scopes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = scopes.get(&identity).and_then(Weak::upgrade) {
            return existing;
        }
        scopes.retain(|_, scope| scope.strong_count() > 0);
        let cache = VectorCache::lazy(
            path,
            &identity,
            shared.profile.dimensions,
            true,
            identity != shared.space_id,
        );
        let semantic = Arc::new(Self {
            shared: shared.clone(),
            scope: Arc::new(Scope::new(cache, shared.paused.clone())),
        });
        scopes.insert(identity, Arc::downgrade(&semantic));
        semantic
    }

    pub fn scoped(&self, identity: &[u8]) -> Arc<Self> {
        self.namespace(self.cache().revision(), identity)
    }

    pub(crate) fn scope_revision(&self, identity: &[u8]) -> String {
        Self::revision(self.cache().revision(), identity)
    }

    pub(crate) fn generation(&self, number: u64) -> Arc<Self> {
        self.namespace(
            self.space_id(),
            format!("cue-generation-v1:{number}").as_bytes(),
        )
    }

    fn revision(parent: &str, identity: &[u8]) -> String {
        let mut hash = Context::new(&SHA256);
        feed(&mut hash, parent.as_bytes());
        feed(&mut hash, identity);
        provision::hex(hash.finish().as_ref())
    }

    fn namespace(&self, parent: &str, identity: &[u8]) -> Arc<Self> {
        let scope = Self::revision(parent, identity);
        let path = self.vector_path(&scope);
        Self::open_scope(&self.shared, scope, path)
    }

    pub(crate) fn vector_path(&self, scope: &str) -> Option<PathBuf> {
        self.shared.config.vectors.as_ref().map(|base| {
            base.with_added_extension("scopes")
                .join(scope)
                .join("vectors.bin")
        })
    }

    pub(crate) fn checkpoint_path(&self, scope: &str) -> Option<PathBuf> {
        Some(self.vector_path(scope)?.with_added_extension("checkpoint"))
    }

    pub(crate) fn try_control(&self) -> Option<async_lock::MutexGuardArc<()>> {
        self.shared.control.try_lock_arc()
    }

    pub fn space_id(&self) -> &str {
        &self.shared.space_id
    }
    pub(crate) fn config(&self) -> &Config {
        &self.shared.config
    }

    pub(crate) fn directory(&self) -> PathBuf {
        provision::profile_directory(
            &self.config().models,
            &self.config().pin,
            self.profile().model_id,
        )
    }

    pub(crate) fn model_files(&self) -> impl Iterator<Item = PathBuf> {
        let dir = self.directory();
        std::iter::once(provision::verified_marker(&dir)).chain(
            self.config()
                .pin
                .artifacts
                .iter()
                .map(move |artifact| dir.join(artifact.name)),
        )
    }

    pub(crate) fn disable(&self) {
        self.shared.fail(ModelFailure::Configuration);
        self.set_paused(true);
    }

    pub(crate) fn load_for_activation(&self) -> bool {
        if crate::exec::CorePool::current_core_id().is_some()
            || self
                .shared
                .status
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return false;
        }
        self.shared.ensure_model();
        self.status() == Status::Ready && self.health().loaded_revision == Some(self.model().1)
    }

    pub fn profile(&self) -> &Profile {
        &self.shared.profile
    }

    pub fn allocate_owner(&self) -> u64 {
        self.shared.next_owner.fetch_add(1, Ordering::Relaxed)
    }

    pub(super) fn release_owner(&self, owner: u64) {
        self.replace_owner(owner, None);
    }

    pub(crate) fn on_reconciliation(&self, owner: u64, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut plan) = self.scope.plan.lock() {
            plan.on_reconciliation(owner, wake);
        }
        self.scope.wake_reconciliation();
    }

    pub fn update_owner_hashes(&self, owner: u64, live: HashSet<String>) {
        self.cache().load();
        self.replace_owner(owner, Some(Manifest::hashes(live)));
    }

    pub fn update_owner_documents<'a>(
        &self,
        owner: u64,
        docs: impl Iterator<Item = (&'a str, &'a str, &'a [String])>,
    ) -> u64 {
        let manifest = Manifest::documents(docs, &self.cache().snapshot());
        self.replace_owner(owner, Some(manifest))
    }

    fn replace_owner(&self, owner: u64, manifest: Option<Manifest>) -> u64 {
        let (generation, empty) = {
            let Ok(mut plan) = self.scope.plan.lock() else {
                return 0;
            };
            let generation = plan.replace(self.cache(), owner, manifest);
            let empty = plan.empty();
            if empty && let Ok(mut queries) = self.scope.queries.lock() {
                queries.clear();
            }
            (generation, empty)
        };
        self.scope.wake_reconciliation();
        let retry_flush = self.cache().health().dirty != 0
            && self.scope.flush_if_due(&self.shared, true).is_some();
        if retry_flush || self.status() == Status::Ready {
            self.shared.notify();
        } else if !empty && self.status() == Status::Idle && self.installed() {
            self.warm();
        }
        generation
    }

    pub fn coverage(&self, owner: u64) -> Coverage {
        self.cache().load();
        self.scope
            .plan
            .lock()
            .map(|plan| plan.coverage(&self.cache().snapshot(), owner))
            .unwrap_or_default()
    }

    pub fn health(&self) -> Health {
        let model = self
            .shared
            .evidence
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let plan = self.scope.plan.lock().unwrap_or_else(|e| e.into_inner());
        let queries = self.scope.queries.lock().unwrap_or_else(|e| e.into_inner());
        let cache = self.cache().health();
        let model_state = if model.state == ModelState::Ready
            && (plan.degraded() || cache.recovered || cache.persistence_errors > 0)
        {
            ModelState::Degraded
        } else {
            model.state
        };
        Health {
            model_state,
            model_failure: model.failure,
            loaded_revision: model.loaded_revision,
            pending: plan.pending(),
            queue_bytes: plan.bytes,
            scheduled: plan.scheduled(),
            deferred: plan.deferred(),
            oldest_micros: plan.oldest().map(|t| micros(t.elapsed())),
            retries: plan.retries,
            stale: plan.stale,
            dropped: plan.dropped,
            failed: plan.failed,
            completed: plan.completed,
            last_failure: plan.last_failure,
            paused: self.shared.paused.load(Ordering::Acquire),
            needs_reconciliation: plan.needs_reconciliation(),
            cache,
            query_hits: queries.hits,
            query_misses: queries.misses,
            query_coalesced: queries.coalesced,
            query_failures: queries.failures,
            query_calls: queries.calls,
            batch_calls: self.scope.batch_calls.load(Ordering::Relaxed),
            query_inference_micros: queries.inference_micros,
            batch_inference_micros: self.scope.batch_inference_micros.load(Ordering::Relaxed),
            query_wait_micros: queries.wait_micros,
            query_cache_micros: queries.cache_micros,
            queue_wait_micros: self.scope.queue_wait_micros.load(Ordering::Relaxed),
            scoring_micros: self.scope.scoring_micros.load(Ordering::Relaxed),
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
        let semantic = Self::create(config, Profile::BGE_SMALL, true);
        if let Ok(mut model) = semantic.shared.model.lock() {
            *model = Some(embedder);
            if let Ok(mut evidence) = semantic.shared.evidence.lock() {
                evidence.state = ModelState::Ready;
            }
            semantic.shared.status.store(2, Ordering::Release);
        }
        semantic
    }

    pub fn cache(&self) -> &VectorCache {
        &self.scope.cache
    }

    pub fn warm(&self) {
        if self
            .shared
            .status
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.shared.notify();
        }
    }

    pub fn warm_if_provisioned(&self) {
        if self.status() == Status::Idle && !self.shared.probing.swap(true, Ordering::AcqRel) {
            self.shared.notify();
        }
    }

    pub async fn install(&self) -> Result<PathBuf, Error> {
        let config = &self.shared.config;
        if !self.profile().valid_for(&config.pin) {
            return Err(Error::Provision(
                "incompatible embedding profile and model pin".into(),
            ));
        }
        let directory = provision::provision_for(
            &config.models,
            &config.pin,
            config.base_url.as_deref(),
            self.profile().model_id,
        )
        .await?;
        if let Ok(mut evidence) = self.shared.evidence.lock() {
            evidence.installed = true;
            if matches!(self.status(), Status::Idle | Status::Failed) {
                evidence.state = ModelState::Installed;
                evidence.failure = None;
                self.shared.status.store(0, Ordering::Release);
            }
        }
        for scope in self.shared.active_scopes() {
            if let Ok(mut plan) = scope.plan.lock() {
                plan.retry_model();
            }
            scope.wake_reconciliation();
        }
        Ok(directory)
    }

    pub fn installed(&self) -> bool {
        self.shared.evidence.lock().is_ok_and(|e| e.installed)
    }

    pub fn model(&self) -> (&'static str, &'static str) {
        (self.profile().model_id, self.shared.config.pin.revision)
    }

    pub fn needs_embedding(&self, hash: &str) -> bool {
        !self.cache().contains(hash) && self.scope.plan.lock().is_ok_and(|plan| plan.needs(hash))
    }

    pub fn enqueue(&self, hash: &str, text: String) {
        self.schedule(None, hash, text);
    }

    pub fn enqueue_owned(&self, owner: u64, generation: u64, hash: &str, text: String) {
        self.schedule(Some((owner, generation)), hash, text);
    }

    fn schedule(&self, owner: Option<(u64, u64)>, hash: &str, text: String) {
        self.cache().load();
        let Ok(mut plan) = self.scope.plan.lock() else {
            return;
        };
        if let Some((owner, generation)) = owner
            && !plan.accepts(owner, generation, hash)
        {
            plan.stale += 1;
            return;
        }
        let queued = plan.enqueue(self.cache(), hash, text, self.profile(), schedule::MAX_JOBS);
        if self.status() == Status::Failed {
            plan.unavailable(self.cache(), Missing::ModelUnavailable);
            drop(plan);
            if self.scope.flush_if_due(&self.shared, true).is_some() {
                self.shared.notify();
            }
            return;
        }
        drop(plan);
        if queued {
            let _ = self
                .shared
                .status
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
            self.shared.notify();
        } else if self.pending() == 0
            && self.cache().health().dirty > 0
            && self.scope.flush_if_due(&self.shared, true).is_some()
        {
            self.shared.notify();
        }
    }

    pub fn pending(&self) -> usize {
        self.scope.plan.lock().map_or(0, |p| p.pending())
    }

    pub fn pending_for(&self, owner: u64, key: &str) -> bool {
        self.scope
            .plan
            .lock()
            .is_ok_and(|plan| plan.pending_for(owner, key))
    }

    pub fn set_paused(&self, paused: bool) {
        if self.shared.paused.swap(paused, Ordering::AcqRel) == paused || paused {
            return;
        }
        for scope in self.shared.active_scopes() {
            scope.wake_reconciliation();
        }
        self.shared.notify();
    }

    pub fn retry_failed(&self) {
        let _ = self
            .shared
            .status
            .compare_exchange(3, 1, Ordering::AcqRel, Ordering::Acquire);
        for scope in self.shared.active_scopes() {
            if let Ok(mut plan) = scope.plan.lock() {
                plan.retry_failed();
            }
            if let Ok(mut flush) = scope.flush.lock() {
                flush.reset();
            }
            scope.wake_reconciliation();
        }
        self.warm_if_provisioned();
        self.shared.notify();
    }

    pub fn nearest<'a>(
        &self,
        query: &[f32],
        candidates: impl Iterator<Item = (&'a str, &'a str)>,
        floor: f32,
        limit: usize,
    ) -> Vec<(String, f32)> {
        if limit == 0 || !vectors::valid_query(query, self.profile().dimensions) {
            return Vec::new();
        }
        let snapshot = self.cache().snapshot();
        let mut best = BinaryHeap::new();
        for (key, hash) in candidates {
            let Some(vector) = snapshot.vector(hash) else {
                continue;
            };
            let score = cosine(query, vector);
            if score.is_finite() && score >= floor {
                let candidate = Match { key, score };
                if best.len() < limit {
                    best.push(candidate);
                } else if let Some(mut last) = best.peek_mut()
                    && candidate < *last
                {
                    *last = candidate;
                }
            }
        }
        best.into_sorted_vec()
            .into_iter()
            .map(|hit| (hit.key.to_owned(), hit.score))
            .collect()
    }

    pub fn score_passages<'a>(
        &self,
        query: &[f32],
        candidates: impl Iterator<Item = (&'a str, &'a str, &'a [String])>,
    ) -> PassageScores {
        self.score_passages_until(query, candidates, SearchControl::default())
            .unwrap_or_default()
    }

    pub(super) fn score_passages_until<'a>(
        &self,
        query: &[f32],
        mut candidates: impl Iterator<Item = (&'a str, &'a str, &'a [String])>,
        control: SearchControl<'_>,
    ) -> Option<PassageScores> {
        if !control.active() {
            return None;
        }
        let started = Instant::now();
        let snapshot = self.cache().snapshot();
        let mut scores = HashMap::new();
        let mut eligible = 0;
        let valid = vectors::valid_query(query, self.profile().dimensions);
        while control.active()
            && let Some((key, hash, chunks)) = candidates.next()
        {
            eligible += 1;
            if valid && let Some((passage, score)) = snapshot.best_passage(query, hash, chunks) {
                scores.insert(key.to_owned(), (passage.to_owned(), score));
            }
        }
        self.scope
            .scoring_micros
            .fetch_add(micros(started.elapsed()), Ordering::Relaxed);
        control.active().then_some((scores, eligible))
    }

    pub fn score_chunks<'a>(
        &self,
        query: &[f32],
        candidates: impl Iterator<Item = (&'a str, &'a str, &'a [String])>,
    ) -> (HashMap<String, f32>, usize) {
        let (scores, eligible) = self.score_passages(query, candidates);
        (
            scores
                .into_iter()
                .map(|(key, (_, score))| (key, score))
                .collect(),
            eligible,
        )
    }
}

struct Match<'a> {
    key: &'a str,
    score: f32,
}
impl PartialEq for Match<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Cmp::Equal
    }
}
impl Eq for Match<'_> {}
impl Ord for Match<'_> {
    fn cmp(&self, other: &Self) -> Cmp {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.key.cmp(other.key))
    }
}
impl PartialOrd for Match<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Cmp> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::super::provision::tests::{FIXTURE, scratch, serve};
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn multilingual_e5_requires_its_matching_pin_before_local_access() {
        let root = scratch("e5-profile");
        let config = Config::new(root.0.join("models"), Some(root.0.join("vectors.bin")));
        let e5 = Profile {
            model_id: "intfloat/multilingual-e5-small",
            revision: "multilingual-e5-small:1",
            dimensions: 384,
            max_length: 512,
            query_prefix: "query: ",
            document_prefix: "passage: ",
            pooling: Pooling::Mean,
        };
        assert_eq!(e5, Profile::MULTILINGUAL_E5_SMALL);
        let mismatched = Semantic::new_with_profile(config.clone(), e5);
        mismatched.warm();
        let deadline = Instant::now() + Duration::from_secs(5);
        while mismatched.status() == Status::Starting {
            assert!(Instant::now() < deadline);
            std::thread::park_timeout(Duration::from_millis(5));
        }
        assert_eq!(mismatched.status(), Status::Failed);
        assert_eq!(
            mismatched.health().model_failure,
            Some(ModelFailure::Configuration),
            "BGE artifacts cannot be loaded as multilingual E5, even with equal dimensions"
        );
        assert_eq!(mismatched.health().loaded_revision, None);
        assert!(!mismatched.installed());
        assert!(!config.models.exists());
        assert!(!config.vectors.as_ref().unwrap().exists());
    }

    #[compio::test]
    async fn built_in_embedding_profiles_are_bound_before_install_and_have_separate_caches() {
        let root = scratch("profile-pair");
        let mut config = Config::new(root.0.join("models"), Some(root.0.join("vectors.bin")));
        config.base_url = Some(String::new());
        let bge = Semantic::new(config.clone());
        assert_eq!(bge.profile(), &Profile::BGE_SMALL);
        let e5 = Profile::MULTILINGUAL_E5_SMALL;
        let mismatch = Semantic::new_with_profile(config.clone(), e5.clone());
        assert!(matches!(mismatch.install().await, Err(Error::Provision(_))));
        config.pin = provision::MULTILINGUAL_E5_SMALL;
        for wrong in [
            Profile::BGE_SMALL,
            Profile {
                pooling: Pooling::Cls,
                ..e5.clone()
            },
            Profile {
                query_prefix: QUERY_INSTRUCTION,
                ..e5.clone()
            },
            Profile {
                document_prefix: "",
                ..e5.clone()
            },
            Profile {
                max_length: 256,
                ..e5.clone()
            },
            Profile {
                dimensions: e5.dimensions + 1,
                ..e5.clone()
            },
            Profile {
                revision: Profile::BGE_SMALL.revision,
                ..e5.clone()
            },
        ] {
            let mismatch = Semantic::new_with_profile(config.clone(), wrong);
            assert!(matches!(mismatch.install().await, Err(Error::Provision(_))));
            assert!(!mismatch.installed());
        }
        let matching = Semantic::new_with_profile(config.clone(), e5.clone());
        assert_eq!(matching.model(), (e5.model_id, config.pin.revision));
        assert_ne!(matching.space_id(), bge.space_id());
        assert_ne!(
            matching.scoped(b"docs/okf").cache().revision(),
            bge.scoped(b"docs/okf").cache().revision()
        );
        assert_eq!(
            provision::directory(&config.models, &config.pin),
            provision::profile_directory(&config.models, &config.pin, e5.model_id)
        );
        assert_ne!(
            provision::directory(&config.models, &config.pin),
            provision::directory(&config.models, &provision::BGE_SMALL)
        );
        matching.warm();
        let deadline = Instant::now() + Duration::from_secs(5);
        while matching.status() == Status::Starting {
            assert!(Instant::now() < deadline);
            crate::exec::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            matching.health().model_failure,
            Some(ModelFailure::NotInstalled)
        );
        assert_eq!(matching.health().loaded_revision, None);
        assert!(!matching.installed());
        assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 0);
    }

    #[test]
    fn indexing_controls_cover_current_and_late_memory_and_skill_scopes() {
        let root = scratch("shared-controls");
        let service = Semantic::new(Config::new(root.0.join("models"), None));
        let memory = service.scoped(b"okf\0repository");
        let skills = service.scoped(b"skills\0location");
        assert!(!memory.health().paused);
        service.set_paused(true);
        let late = service.scoped(b"okf\0knowledge");
        for model in [&service, &memory, &skills, &late] {
            assert!(model.health().paused, "a shared handle escaped the pause");
            assert_eq!(model.health().batch_calls, 0);
        }
        service.set_paused(true);
        service.set_paused(false);
        for model in [&service, &memory, &skills, &late] {
            assert!(!model.health().paused);
            assert_eq!(model.status(), Status::Idle);
        }
        assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 0);
    }

    fn okf_chunks() -> Vec<(String, String)> {
        use super::super::document::{Kind, Lifecycle, Scope as SourceScope, Source};
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/okf/cue-recall.md"
        ));
        let digest = provision::hex(ring::digest::digest(&SHA256, text.as_bytes()).as_ref());
        let doc = Document {
            id: "cue-recall".into(),
            kind: Kind::Concept,
            scope: SourceScope::Knowledge,
            source: Source {
                path: "docs/okf/cue-recall.md".into(),
                revision: digest.clone(),
                content_hash: digest,
            },
            fields: Fields {
                body: text.to_owned(),
                ..Fields::default()
            },
            lifecycle: Lifecycle::default(),
        };
        embedding_chunks(&doc)
    }

    fn reconciliation_wake(
        semantic: &Semantic,
        tx: &mpsc::Sender<u64>,
        id: u64,
    ) -> Arc<dyn Fn() + Send + Sync> {
        let sender = tx.clone();
        let scope = Arc::downgrade(&semantic.scope);
        Arc::new(move || {
            let scope = scope.upgrade().unwrap();
            let plan = scope
                .plan
                .try_lock()
                .expect("callback cannot hold scheduling lock");
            assert_eq!(plan.pending(), 0);
            assert!(plan.needs_reconciliation());
            sender.send(id).unwrap();
        })
    }

    #[test]
    fn reconciliation_wakes_only_live_owners_after_queue_drain() {
        let chunks = okf_chunks();
        let pending = &chunks[0];
        let blocked = &chunks[1];
        let semantic = Semantic::new(Config::new(PathBuf::new(), None)).scoped(b"docs/okf");
        let owner = semantic.allocate_owner();
        let late = semantic.allocate_owner();
        let retired = semantic.allocate_owner();
        let unrelated = semantic.allocate_owner();
        semantic.update_owner_hashes(unrelated, HashSet::from([chunks[2].0.clone()]));
        let membership = HashSet::from([pending.0.clone(), blocked.0.clone()]);
        for id in [owner, late, retired] {
            semantic.update_owner_hashes(id, membership.clone());
        }
        let (tx, rx) = mpsc::channel();
        let wake = |id| reconciliation_wake(&semantic, &tx, id);
        let old = wake(retired);
        semantic.on_reconciliation(owner, old.clone());
        semantic.on_reconciliation(owner, wake(owner));
        assert_eq!(Arc::strong_count(&old), 1);
        semantic.on_reconciliation(retired, old.clone());
        semantic.release_owner(retired);
        assert_eq!(Arc::strong_count(&old), 1);
        {
            let mut plan = semantic.scope.plan.lock().unwrap();
            let limit = 1;
            assert!(plan.enqueue(
                semantic.cache(),
                &pending.0,
                pending.1.clone(),
                semantic.profile(),
                limit
            ));
            assert!(!plan.enqueue(
                semantic.cache(),
                &blocked.0,
                blocked.1.clone(),
                semantic.profile(),
                limit
            ));
        }
        assert_eq!(
            semantic.cache().missing(&blocked.0),
            Some(Missing::QueueBudget)
        );
        assert!(semantic.pending_for(owner, &pending.0));
        assert!(semantic.pending_for(late, &pending.0));
        assert!(!semantic.pending_for(owner, &blocked.0));
        assert!(!semantic.pending_for(unrelated, &pending.0));
        assert!(!semantic.pending_for(retired, &pending.0));
        assert!(rx.try_recv().is_err());
        let deadline = Instant::now() + Duration::from_secs(5);
        while semantic.pending() > 0 {
            assert!(Instant::now() < deadline);
            if !semantic.shared.batch(&semantic.scope) {
                std::thread::park_timeout(Duration::from_millis(5));
            }
        }
        assert_eq!(
            semantic.cache().missing(&pending.0),
            Some(Missing::Inference)
        );
        assert!(!semantic.pending_for(owner, &pending.0));
        assert!(!semantic.needs_embedding(&pending.0));
        assert!(semantic.needs_embedding(&blocked.0));
        assert!(semantic.health().needs_reconciliation);
        assert_eq!(rx.try_recv(), Ok(owner));
        semantic.on_reconciliation(late, wake(late));
        assert_eq!(rx.try_recv(), Ok(late));
        for id in [late, owner] {
            semantic.update_owner_hashes(id, membership.clone());
            semantic.on_reconciliation(id, wake(id));
        }
        assert!(!semantic.shared.batch(&semantic.scope));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn capacity_recovery_wakes_only_live_owners_before_idle() {
        let chunks = okf_chunks();
        let membership = HashSet::from([chunks[0].0.clone(), chunks[1].0.clone()]);
        assert_eq!(membership.len(), 2);
        assert!(!membership.contains(&chunks[2].0));
        for paused in [false, true] {
            let semantic = Semantic::new(Config::new(PathBuf::new(), None)).scoped(b"docs/okf");
            let other = semantic.scoped(b"docs/okf/cue-recall.md");
            let competing = other.allocate_owner();
            other.update_owner_hashes(competing, membership.clone());
            let first = semantic.allocate_owner();
            let second = semantic.allocate_owner();
            let retired = semantic.allocate_owner();
            let unrelated = semantic.allocate_owner();
            let (tx, rx) = mpsc::channel();
            for id in [first, second, retired, unrelated] {
                let keys = if id == unrelated {
                    HashSet::from([chunks[2].0.clone()])
                } else {
                    membership.clone()
                };
                semantic.update_owner_hashes(id, keys);
                semantic.on_reconciliation(id, reconciliation_wake(&semantic, &tx, id));
            }
            let generations = [first, second].map(|id| semantic.coverage(id).generation);
            let full = semantic.cache().health().byte_limit;
            let rebalance = |limit| {
                semantic.shared.notify();
                let deadline = Instant::now() + Duration::from_secs(5);
                while semantic.cache().health().byte_limit != limit
                    || Arc::strong_count(&semantic.scope) != 1
                {
                    assert!(
                        Instant::now() < deadline,
                        "worker did not finish rebalancing"
                    );
                    std::thread::park_timeout(Duration::from_millis(1));
                }
            };
            rebalance(full / 2);
            semantic.scope.plan.lock().unwrap().reschedule_evictions(
                membership
                    .iter()
                    .map(|key| Arc::from(key.as_str()))
                    .collect(),
            );
            semantic.release_owner(retired);
            assert_eq!(semantic.coverage(first).chunks.dropped, 2);
            assert!(membership.iter().all(|key| !semantic.needs_embedding(key)));
            assert_eq!(semantic.pending(), 0);
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
            semantic.set_paused(paused);
            other.release_owner(competing);
            drop(other);
            rebalance(full);
            if paused {
                assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
                semantic.set_paused(false);
            }
            let mut woke = rx.try_iter().collect::<Vec<_>>();
            woke.sort_unstable();
            assert_eq!(woke, [first, second], "paused during recovery: {paused}");
            assert!(membership.iter().all(|key| semantic.needs_embedding(key)));
            semantic.scope.wake_reconciliation();
            for id in [first, second] {
                semantic.update_owner_hashes(id, membership.clone());
                semantic.on_reconciliation(id, reconciliation_wake(&semantic, &tx, id));
            }
            assert_eq!(
                generations,
                [first, second].map(|id| semantic.coverage(id).generation)
            );
            let health = semantic.health();
            assert!(!health.needs_reconciliation);
            assert_eq!(
                (health.pending, health.query_calls, health.batch_calls),
                (0, 0, 0)
            );
            assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        }
    }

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

        let writer = VectorCache::open(Some(vectors), semantic.cache().revision());
        writer.insert("lazy-doc", vec![1.0; provision::DIMENSIONS]);
        writer.persist().unwrap();
        assert!(semantic.cache().contains("lazy-doc"));
    }
}
