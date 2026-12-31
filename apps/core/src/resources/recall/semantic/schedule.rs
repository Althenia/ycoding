use super::{
    BATCH, MAX_TEXT_CHARS, Profile, Scope, micros,
    vectors::{Missing, Snapshot, VectorCache, normalize},
};
use crate::exec::budgets::{AllocationLease, BudgetRegistry, CacheOwner, MIB};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_SCHEDULED: usize = 4096;
pub(super) const MAX_JOBS: usize = 50_000;
const MAX_QUEUE_BYTES: usize = 16 * MIB as usize;
const MAX_RETRIES: u8 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(25);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub eligible: usize,
    pub complete: usize,
    pub partial: usize,
    pub queued: usize,
    pub dropped: usize,
    pub failed: usize,
    pub missing: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Coverage {
    pub generation: u64,
    pub documents: Counts,
    pub chunks: Counts,
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Manifest {
    pub(super) documents: HashMap<String, (String, Vec<Arc<str>>)>,
    live: HashSet<Arc<str>>,
}

impl Manifest {
    pub fn documents<'a>(
        docs: impl Iterator<Item = (&'a str, &'a str, &'a [String])>,
        cache: &Snapshot,
    ) -> Self {
        let mut manifest = Self::default();
        for (key, hash, chunks) in docs {
            let mut keys = Vec::with_capacity(chunks.len());
            for chunk in chunks {
                let key = manifest
                    .live
                    .get(chunk.as_str())
                    .cloned()
                    .unwrap_or_else(|| {
                        let key = Arc::<str>::from(chunk.as_str());
                        manifest.live.insert(key.clone());
                        key
                    });
                keys.push(key);
            }
            if chunks.is_empty() && cache.contains(hash) {
                let key = Arc::<str>::from(hash);
                manifest.live.insert(key.clone());
                keys.push(key);
            }
            manifest
                .documents
                .insert(key.to_owned(), (hash.to_owned(), keys));
        }
        manifest
    }

    pub fn hashes(live: HashSet<String>) -> Self {
        Self {
            live: live.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

struct Owner {
    generation: u64,
    manifest: Arc<Manifest>,
    wake: Option<Wake>,
    refill: bool,
    notified: bool,
}

struct Job {
    ticket: u64,
    text: Option<String>,
    born: Instant,
    ready: Instant,
    attempts: u8,
    bytes: usize,
    _lease: AllocationLease<'static>,
}

#[derive(Default)]
pub(super) struct Batch {
    keys: Vec<(Arc<str>, u64)>,
    pub texts: Vec<String>,
}

#[derive(Default)]
pub(super) struct Plan {
    serial: u64,
    owners: HashMap<u64, Owner>,
    jobs: HashMap<Arc<str>, Job>,
    schedule: BTreeSet<(Instant, Arc<str>)>,
    deferred: BTreeSet<(Instant, Arc<str>)>,
    running: usize,
    oldest: BTreeSet<(Instant, Arc<str>)>,
    terminal: HashMap<Arc<str>, Missing>,
    queue_blocked: Option<u64>,
    pub bytes: usize,
    pub stale: u64,
    pub dropped: u64,
    pub failed: u64,
    pub retries: u64,
    pub completed: u64,
    pub last_failure: Option<Missing>,
    pub paused: Arc<AtomicBool>,
}

impl Plan {
    pub fn new(paused: Arc<AtomicBool>) -> Self {
        Self {
            paused,
            ..Self::default()
        }
    }

    pub fn pending(&self) -> usize {
        self.jobs.len()
    }

    pub fn pending_for(&self, owner: u64, key: &str) -> bool {
        self.jobs.contains_key(key)
            && self
                .owners
                .get(&owner)
                .is_some_and(|binding| binding.manifest.live.contains(key))
    }

    pub fn oldest(&self) -> Option<Instant> {
        self.oldest.first().map(|(born, _)| *born)
    }

    pub fn scheduled(&self) -> usize {
        self.schedule.len() + self.running
    }

    pub fn deferred(&self) -> usize {
        self.deferred.len()
    }

    fn schedule(&mut self, at: Instant, key: Arc<str>) {
        let item = (at, key);
        if self.scheduled() < MAX_SCHEDULED {
            if self.deferred.is_empty() {
                self.schedule.insert(item);
            } else {
                self.deferred.insert(item);
                self.fill();
            }
            return;
        }
        if self.schedule.last().is_some_and(|last| item < *last) {
            if let Some(last) = self.schedule.pop_last() {
                self.deferred.insert(last);
            }
            self.schedule.insert(item);
        } else {
            self.deferred.insert(item);
        }
    }

    fn fill(&mut self) {
        while self.scheduled() < MAX_SCHEDULED
            && let Some(next) = self.deferred.pop_first()
        {
            self.schedule.insert(next);
        }
    }

    pub fn reschedule_evictions(&mut self, evicted: Vec<Arc<str>>) {
        for hash in evicted {
            if self
                .owners
                .values()
                .any(|owner| owner.manifest.live.contains(&hash))
            {
                self.terminal.insert(hash, Missing::Evicted);
                self.dropped += 1;
                self.last_failure = Some(Missing::Evicted);
            }
        }
    }

    pub fn ready(&self) -> Option<Instant> {
        if self.paused.load(Ordering::Acquire) {
            return None;
        }
        self.schedule.first().map(|(at, _)| *at)
    }

    pub fn on_reconciliation(&mut self, owner: u64, wake: Wake) {
        if let Some(binding) = self.owners.get_mut(&owner) {
            binding.wake = Some(wake);
        }
    }

    pub fn reconciliation_wakes(&mut self) -> Vec<Wake> {
        if self.paused.load(Ordering::Acquire) || !self.jobs.is_empty() {
            return Vec::new();
        }
        if self.queue_recovered() {
            self.refill_queue();
        }
        let mut wakes = Vec::new();
        for owner in self.owners.values_mut() {
            if owner.refill
                && !owner.notified
                && let Some(wake) = &owner.wake
            {
                wakes.push(wake.clone());
                owner.notified = true;
            }
        }
        wakes
    }

    pub fn manifest(&self, owner: u64) -> Option<(u64, Arc<Manifest>)> {
        let state = self.owners.get(&owner)?;
        Some((state.generation, state.manifest.clone()))
    }

    pub fn accepts(&self, owner: u64, generation: u64, hash: &str) -> bool {
        self.owners.get(&owner).is_some_and(|state| {
            state.generation == generation && state.manifest.live.contains(hash)
        })
    }

    fn queue_recovered(&self) -> bool {
        let Some(bytes) = self.queue_blocked else {
            return false;
        };
        if !self.jobs.is_empty() || self.paused.load(Ordering::Acquire) {
            return false;
        }
        let budget = BudgetRegistry::global();
        let owner = CacheOwner::EventAndQueueBuffers;
        let headroom = crate::exec::budgets::EventLane::Controls.budget().max_bytes;
        budget.owner_usage(owner).logical_bytes + bytes + headroom <= owner.budget().hard_bytes
            && budget.total_physical_bytes().saturating_add(bytes) <= budget.total_hard_bytes()
    }

    pub fn needs_reconciliation(&self) -> bool {
        self.owners.values().any(|owner| owner.refill) || self.queue_recovered()
    }

    pub fn needs(&self, hash: &str) -> bool {
        !self.jobs.contains_key(hash)
            && match self.terminal.get(hash) {
                Some(Missing::QueueBudget) => self.queue_recovered(),
                Some(_) => false,
                None => true,
            }
    }

    fn refill_queue(&mut self) {
        self.refill(&[Missing::QueueBudget]);
    }

    pub(super) fn retry_capacity(&mut self) {
        self.refill(&[
            Missing::QueueBudget,
            Missing::VectorBudget,
            Missing::Evicted,
        ]);
    }

    fn refill(&mut self, reasons: &[Missing]) {
        self.queue_blocked = None;
        self.terminal.retain(|key, reason| {
            if !reasons.contains(reason) {
                return true;
            }
            for owner in self.owners.values_mut() {
                if owner.manifest.live.contains(key) {
                    owner.refill = true;
                }
            }
            false
        });
    }

    pub fn empty(&self) -> bool {
        self.owners.is_empty()
    }
    pub fn degraded(&self) -> bool {
        !self.terminal.is_empty() || self.needs_reconciliation()
    }

    fn remove_job(&mut self, hash: &str) {
        if let Some((key, job)) = self.jobs.remove_entry(hash) {
            self.bytes -= job.bytes;
            self.oldest.remove(&(job.born, key.clone()));
            if job.text.is_none() {
                self.running -= 1;
            } else if !self.schedule.remove(&(job.ready, key.clone())) {
                self.deferred.remove(&(job.ready, key));
            }
            self.fill();
        }
    }

    pub fn replace(&mut self, cache: &VectorCache, owner: u64, manifest: Option<Manifest>) -> u64 {
        if manifest.is_some() && self.queue_recovered() {
            self.refill_queue();
        }
        let changed = manifest.is_some();
        if let Some(old) = self.owners.get_mut(&owner)
            && manifest.as_ref() == Some(old.manifest.as_ref())
        {
            old.refill = false;
            old.notified = false;
            return old.generation;
        }
        let previous = self.owners.remove(&owner);
        self.serial += 1;
        let generation = self.serial;
        if let Some(manifest) = manifest {
            self.owners.insert(
                owner,
                Owner {
                    generation,
                    manifest: Arc::new(manifest),
                    wake: previous.as_ref().and_then(|state| state.wake.clone()),
                    refill: false,
                    notified: false,
                },
            );
        }
        if let Some(previous) = previous {
            let retired = previous
                .manifest
                .live
                .iter()
                .filter(|key| {
                    !self
                        .owners
                        .values()
                        .any(|other| other.manifest.live.contains(*key))
                })
                .map(ToString::to_string)
                .collect::<HashSet<_>>();
            for hash in &retired {
                self.remove_job(hash);
                self.terminal.remove(hash.as_str());
            }
            if cache.forget(&retired, changed) {
                self.retry_capacity();
            }
        } else if self.owners.len() == 1 && changed && cache.persisted_scope() {
            let owner = &self.owners[&owner];
            cache.retain_manifest(&owner.manifest.live);
        }
        generation
    }

    pub fn retry_model(&mut self) {
        let before = self.terminal.len();
        self.terminal.retain(|_, reason| {
            !matches!(
                reason,
                Missing::ModelUnavailable | Missing::WorkerUnavailable
            )
        });
        if self.terminal.len() != before {
            self.request_retry();
        }
    }

    pub fn retry_failed(&mut self) {
        self.terminal.clear();
        self.queue_blocked = None;
        self.last_failure = None;
        self.request_retry();
    }

    fn request_retry(&mut self) {
        for owner in self.owners.values_mut() {
            owner.refill = true;
            owner.notified = false;
        }
    }

    fn fail(&mut self, cache: &VectorCache, key: Arc<str>, reason: Missing) {
        cache.note(&key, reason);
        self.last_failure = Some(reason);
        if reason.dropped() {
            self.dropped += 1;
        } else {
            self.failed += 1;
        }
        if self.terminal.len() < MAX_JOBS {
            self.terminal.insert(key, reason);
        }
    }

    pub fn unavailable(&mut self, cache: &VectorCache, reason: Missing) {
        if self.jobs.is_empty() {
            return;
        }
        self.schedule.clear();
        self.deferred.clear();
        self.oldest.clear();
        self.running = 0;
        self.bytes = 0;
        for (key, _) in std::mem::take(&mut self.jobs) {
            self.fail(cache, key, reason);
        }
    }

    pub fn enqueue(
        &mut self,
        cache: &VectorCache,
        hash: &str,
        mut text: String,
        profile: &Profile,
        max_jobs: usize,
    ) -> bool {
        if !self.needs(hash) || cache.contains(hash) {
            return false;
        }
        if self.queue_recovered() {
            self.refill_queue();
        }
        if hash.is_empty() || hash.len() > 128 {
            self.dropped += 1;
            self.last_failure = Some(Missing::InputLimit);
            return false;
        }
        let key: Arc<str> = hash.into();
        if text.is_empty() || text.len() > MAX_TEXT_CHARS * 4 {
            self.fail(cache, key, Missing::InputLimit);
            return false;
        }
        if !profile.document_prefix.is_empty() {
            text.insert_str(0, profile.document_prefix);
        }
        text.shrink_to_fit();
        let bytes = text.capacity() + hash.len() + 448;
        if self.jobs.len() >= max_jobs || self.bytes + bytes > MAX_QUEUE_BYTES {
            self.fail(cache, key, Missing::QueueBudget);
            return false;
        }
        let Ok(lease) = BudgetRegistry::global().try_reserve(
            CacheOwner::EventAndQueueBuffers,
            bytes as u64,
            bytes as u64,
            false,
        ) else {
            self.queue_blocked = Some(
                self.queue_blocked
                    .map_or(bytes as u64, |old| old.min(bytes as u64)),
            );
            self.fail(cache, key, Missing::QueueBudget);
            return false;
        };
        self.serial += 1;
        self.bytes += bytes;
        let now = Instant::now();
        cache.note(&key, Missing::Interrupted);
        self.oldest.insert((now, key.clone()));
        self.schedule(now, key.clone());
        self.jobs.insert(
            key,
            Job {
                ticket: self.serial,
                text: Some(text),
                born: now,
                ready: now,
                attempts: 0,
                bytes,
                _lease: lease,
            },
        );
        true
    }

    pub fn take(&mut self, limit: usize) -> Batch {
        let mut batch = Batch::default();
        let now = Instant::now();
        while batch.texts.len() < limit.min(BATCH) && self.ready().is_some_and(|ready| ready <= now)
        {
            let Some((_, key)) = self.schedule.pop_first() else {
                break;
            };
            if let Some(job) = self.jobs.get_mut(&key)
                && let Some(text) = job.text.take()
            {
                self.running += 1;
                batch.keys.push((key, job.ticket));
                batch.texts.push(text);
            }
        }
        batch
    }

    pub fn finish(
        &mut self,
        scope: &Scope,
        batch: Batch,
        output: Result<Vec<Vec<f32>>, Missing>,
        elapsed: Duration,
        dimensions: usize,
    ) {
        let error = match &output {
            Err(reason) => Some(*reason),
            Ok(_) if elapsed >= Duration::from_secs(60) => Some(Missing::Deadline),
            Ok(vectors) if vectors.len() != batch.keys.len() => Some(Missing::BatchLength),
            Ok(_) => None,
        };
        let mut vectors = output.into_iter().flatten();
        let now = Instant::now();
        for ((key, ticket), text) in batch.keys.into_iter().zip(batch.texts) {
            let vector = vectors.next();
            let Some(job) = self.jobs.get_mut(&key).filter(|job| job.ticket == ticket) else {
                self.stale += 1;
                continue;
            };
            scope.queue_wait_micros.fetch_add(
                micros(
                    now.saturating_duration_since(job.ready)
                        .saturating_sub(elapsed),
                ),
                Ordering::Relaxed,
            );
            let outcome = match error {
                Some(reason) => Err(reason),
                None => vector
                    .and_then(|v| normalize(v, dimensions))
                    .ok_or(Missing::InvalidVector),
            };
            match outcome {
                Ok(vector) => {
                    self.remove_job(&key);
                    if scope.cache.store(&key, vector, false) {
                        self.completed += 1;
                    } else {
                        self.fail(&scope.cache, key, Missing::VectorBudget);
                    }
                }
                Err(reason) if job.attempts < MAX_RETRIES => {
                    job.ready = now + RETRY_DELAY * (1 << job.attempts);
                    job.attempts += 1;
                    job.text = Some(text);
                    let ready = job.ready;
                    self.running -= 1;
                    self.schedule(ready, key);
                    self.retries += 1;
                    self.last_failure = Some(reason);
                }
                Err(reason) => {
                    self.remove_job(&key);
                    self.fail(&scope.cache, key, reason);
                }
            }
        }
        if self.pending() == 0
            && !self.terminal.is_empty()
            && (self.queue_blocked.is_none() || self.queue_recovered())
        {
            self.refill_queue();
        }
    }

    pub fn coverage(&self, cache: &Snapshot, owner: u64) -> Coverage {
        let Some(owner) = self.owners.get(&owner) else {
            return Coverage::default();
        };
        let mut result = Coverage {
            generation: owner.generation,
            ..Coverage::default()
        };
        let mut chunks = HashSet::new();
        let record = |counts: &mut Counts, hash: &str| {
            counts.eligible += 1;
            if cache.contains(hash) {
                counts.complete += 1;
                return;
            }
            counts.missing += 1;
            if self.jobs.contains_key(hash) {
                counts.queued += 1;
            } else if let Some(reason) = self
                .terminal
                .get(hash)
                .copied()
                .or_else(|| cache.missing(hash))
            {
                if reason.dropped() {
                    counts.dropped += 1;
                } else if reason != Missing::Interrupted {
                    counts.failed += 1;
                }
            }
        };
        for (_, keys) in owner.manifest.documents.values() {
            let mut evidence = Counts::default();
            for hash in keys {
                record(&mut evidence, hash);
                if chunks.insert(hash) {
                    record(&mut result.chunks, hash);
                }
            }
            let counts = &mut result.documents;
            counts.eligible += 1;
            if evidence.complete > 0 && evidence.missing == 0 {
                counts.complete += 1;
            } else {
                counts.missing += 1;
                counts.partial += usize::from(evidence.complete > 0);
                counts.queued += usize::from(evidence.queued > 0);
                counts.dropped += usize::from(evidence.dropped > 0);
                counts.failed += usize::from(evidence.failed > 0);
            }
        }
        if owner.manifest.documents.is_empty() {
            for hash in &owner.manifest.live {
                record(&mut result.chunks, hash);
            }
        }
        result
    }
}
