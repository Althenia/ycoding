use super::{
    AutoDevicePolicy, BATCH, Embedder, InitOptionsUserDefined, Missing, ModelFailure, ModelState,
    Onnx, Scope, Shared, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel, micros,
    provision,
};
use crate::exec::{
    self, WorkerThread,
    budgets::CacheOwner,
    governor::{Governor, PressureBand},
    lifecycle::{ResourceClass, ResourceGuard},
};
use std::{
    sync::{Arc, Weak, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

const QUERY_BURST: usize = 8;
const FLUSH_RECORDS: usize = 128;
const FLUSH_DELAY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Flush {
    active: bool,
    last: Option<Instant>,
    failures: u8,
}

impl Flush {
    pub fn reset(&mut self) {
        self.failures = 0;
        self.last = None;
    }
    fn next(&self) -> Option<Instant> {
        if self.active || self.failures >= 4 {
            return None;
        }
        self.last
            .map(|last| last + FLUSH_DELAY * (1 << self.failures))
    }
}

impl Scope {
    pub(super) fn wake_reconciliation(&self) {
        let wakes = self
            .plan
            .lock()
            .map(|mut plan| plan.reconciliation_wakes())
            .unwrap_or_default();
        for wake in wakes {
            wake();
        }
    }

    pub fn flush_if_due(self: &Arc<Self>, shared: &Arc<Shared>, force: bool) -> Option<Instant> {
        let dirty = self.cache.health().dirty;
        if dirty == 0 {
            return None;
        }
        let mut flush = self.flush.lock().ok()?;
        if flush.active || flush.failures >= 4 {
            return None;
        }
        if !force && flush.failures == 0 && dirty < FLUSH_RECORDS && flush.last.is_none() {
            flush.last = Some(Instant::now());
        }
        if let Some(next) = flush.next()
            && next > Instant::now()
            && (flush.failures > 0 || !force && dirty < FLUSH_RECORDS)
        {
            return Some(next);
        }
        flush.active = true;
        let scope = self.clone();
        let weak = Arc::downgrade(shared);
        let task = exec::submit_projection(move || {
            let result = scope.cache.persist();
            if let Ok(mut state) = scope.flush.lock() {
                state.active = false;
                state.last = Some(Instant::now());
                if result.is_err() {
                    state.failures = state.failures.saturating_add(1);
                } else {
                    state.failures = 0;
                }
            }
            if scope.cache.health().dirty > 0
                && let Some(shared) = weak.upgrade()
            {
                shared.notify();
            }
        });
        if task.is_err() {
            flush.active = false;
            flush.last = Some(Instant::now());
            flush.failures = flush.failures.saturating_add(1);
            return flush.next();
        }
        None
    }
}

impl Shared {
    pub(super) fn active_scopes(&self) -> Vec<Arc<Scope>> {
        self.scopes
            .lock()
            .map(|scopes| {
                scopes
                    .values()
                    .filter_map(Weak::upgrade)
                    .map(|s| s.scope.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn notify(self: &Arc<Self>) {
        let Ok(mut wake) = self.wake.lock() else {
            return;
        };
        if let Some(sender) = wake.as_ref() {
            match sender.try_send(()) {
                Ok(()) | Err(mpsc::TrySendError::Full(_)) => return,
                Err(mpsc::TrySendError::Disconnected(_)) => *wake = None,
            }
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let weak = Arc::downgrade(self);
        let builder = std::thread::Builder::new().name("cue-embedding".into());
        if WorkerThread::spawn(builder, move || run(weak, receiver)).is_ok() {
            *wake = Some(sender);
        } else {
            drop(wake);
            self.fail(ModelFailure::Worker);
        }
    }

    pub(super) fn fail(&self, reason: ModelFailure) {
        if let Ok(mut evidence) = self.evidence.lock() {
            evidence.state = if reason == ModelFailure::NotInstalled {
                ModelState::Missing
            } else {
                ModelState::Failed
            };
            evidence.failure = Some(reason);
            evidence.loaded_revision = None;
            evidence.installed = matches!(reason, ModelFailure::Initialization);
            self.status.store(3, Ordering::Release);
        }
        self.probing.store(false, Ordering::Release);
        for scope in self.active_scopes() {
            if let Ok(mut plan) = scope.plan.lock() {
                plan.unavailable(
                    &scope.cache,
                    if reason == ModelFailure::Worker {
                        Missing::WorkerUnavailable
                    } else {
                        Missing::ModelUnavailable
                    },
                );
            }
            if let Ok(mut queries) = scope.queries.lock() {
                queries.clear();
            }
        }
    }

    fn load(&self) -> Result<Box<dyn Embedder>, ModelFailure> {
        let config = &self.config;
        let profile = &self.profile;
        if !profile.valid_for(&config.pin) {
            return Err(ModelFailure::Configuration);
        }
        let dir = provision::profile_directory(&config.models, &config.pin, profile.model_id);
        if let Err(error) = provision::model_directory(&config.models, &dir, false) {
            return Err(if error.kind() == std::io::ErrorKind::NotFound {
                ModelFailure::NotInstalled
            } else {
                ModelFailure::Integrity
            });
        }
        if !provision::is_marked(&dir, &config.pin) {
            return Err(
                if std::fs::symlink_metadata(dir.join(".verified")).is_ok() {
                    ModelFailure::Integrity
                } else {
                    ModelFailure::NotInstalled
                },
            );
        }
        if let Ok(mut evidence) = self.evidence.lock() {
            evidence.state = ModelState::Verifying;
            evidence.failure = None;
        }
        let mut files = std::collections::HashMap::new();
        for artifact in config.pin.artifacts {
            let bytes = provision::read_artifact(&dir, &config.pin, artifact.name)
                .map_err(|_| ModelFailure::Integrity)?;
            files.insert(artifact.name, bytes);
        }
        let configuration = files
            .get("config.json")
            .ok_or(ModelFailure::Configuration)?;
        let configuration: serde_json::Value =
            serde_json::from_slice(configuration).map_err(|_| ModelFailure::Configuration)?;
        if configuration
            .get("hidden_size")
            .and_then(serde_json::Value::as_u64)
            != Some(profile.dimensions as u64)
        {
            return Err(ModelFailure::Configuration);
        }
        let mut read = |name: &str| files.remove(name).ok_or(ModelFailure::Configuration);
        let model = UserDefinedEmbeddingModel::new(
            read("model.onnx")?,
            TokenizerFiles {
                tokenizer_file: read("tokenizer.json")?,
                config_file: read("config.json")?,
                special_tokens_map_file: read("special_tokens_map.json")?,
                tokenizer_config_file: read("tokenizer_config.json")?,
            },
        )
        .with_pooling(profile.pooling.clone());
        if let Ok(mut evidence) = self.evidence.lock() {
            evidence.state = ModelState::Loading;
            evidence.installed = true;
        }
        self.status.store(1, Ordering::Release);
        let embedder = TextEmbedding::try_new_from_user_defined(
            model,
            InitOptionsUserDefined::new()
                .with_max_length(profile.max_length)
                .with_intra_threads(config.threads.clamp(1, 2))
                .with_auto_device(AutoDevicePolicy::PreferCPU),
        )
        .map_err(|_| ModelFailure::Initialization)?;
        if embedder
            .tokenizer
            .get_truncation()
            .is_none_or(|policy| policy.max_length != profile.max_length)
        {
            return Err(ModelFailure::Configuration);
        }
        Ok(Box::new(Onnx(embedder)))
    }

    pub(super) fn ensure_model(&self) {
        let status = self.status.load(Ordering::Acquire);
        if status != 1 && !(status == 0 && self.probing.load(Ordering::Acquire)) {
            return;
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.load()))
            .unwrap_or(Err(ModelFailure::Initialization))
        {
            Ok(embedder) => {
                let Ok(mut model) = self.model.lock() else {
                    self.fail(ModelFailure::Worker);
                    return;
                };
                *model = Some(embedder);
                drop(model);
                if let Ok(mut evidence) = self.evidence.lock() {
                    evidence.state = ModelState::Ready;
                    evidence.loaded_revision = Some(self.config.pin.revision);
                    evidence.failure = None;
                    self.status.store(2, Ordering::Release);
                }
                self.probing.store(false, Ordering::Release);
            }
            Err(ModelFailure::NotInstalled) if self.status.load(Ordering::Acquire) == 0 => {
                if let Ok(mut evidence) = self.evidence.lock() {
                    evidence.state = ModelState::Missing;
                    evidence.failure = Some(ModelFailure::NotInstalled);
                    evidence.installed = false;
                }
                self.probing.store(false, Ordering::Release);
            }
            Err(reason) => self.fail(reason),
        }
    }

    fn embed(&self, texts: &[String]) -> Option<Vec<Vec<f32>>> {
        let mut model = self.model.lock().ok()?;
        let embedder = model.as_mut()?;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| embedder.embed(texts)))
            .ok()?
            .ok()
    }

    fn query(&self, scopes: &[Arc<Scope>]) -> bool {
        for scope in scopes {
            let Some(request) = scope
                .queries
                .lock()
                .ok()
                .and_then(|mut queries| queries.take())
            else {
                continue;
            };
            let started = Instant::now();
            let result = self.embed(std::slice::from_ref(&request.prompt));
            if let Ok(mut queries) = scope.queries.lock() {
                queries.finish(request, result, started.elapsed(), self.profile.dimensions);
            }
            return true;
        }
        false
    }

    pub(super) fn batch(&self, scope: &Scope) -> bool {
        let Ok(mut plan) = scope.plan.lock() else {
            return false;
        };
        let Some(ready) = plan.ready() else {
            return false;
        };
        let now = Instant::now();
        if ready > now {
            return false;
        }
        let governor = Governor::global();
        let Ok(permit) = governor.acquire_optional_cpu_or_starved(now.duration_since(ready)) else {
            return false;
        };
        let limit = match governor.current().pressure {
            PressureBand::Critical => 1,
            PressureBand::High => 2,
            PressureBand::Elevated => BATCH / 2,
            PressureBand::Normal => BATCH,
        };
        let batch = plan.take(limit);
        drop(plan);
        if batch.texts.is_empty() {
            return false;
        }
        let started = Instant::now();
        let output = self.embed(&batch.texts).ok_or(Missing::Inference);
        let elapsed = started.elapsed();
        drop(permit);
        scope.batch_calls.fetch_add(1, Ordering::Relaxed);
        scope
            .batch_inference_micros
            .fetch_add(micros(elapsed), Ordering::Relaxed);
        if let Ok(mut plan) = scope.plan.lock() {
            plan.finish(scope, batch, output, elapsed, self.profile.dimensions);
            let drained = plan.pending() == 0;
            drop(plan);
            if drained {
                scope.wake_reconciliation();
            }
        }
        true
    }
}

fn run(shared: Weak<Shared>, receiver: mpsc::Receiver<()>) {
    let mut cursor = 0usize;
    let mut foreground = 0usize;
    while let Some(runtime) = shared.upgrade() {
        let guard = ResourceGuard::new(ResourceClass::BlockingJob, 0);
        runtime.ensure_model();
        let mut scopes = runtime.active_scopes();
        let count = scopes.len();
        if count > 0 {
            scopes.rotate_left(cursor % count);
        }
        let mut next = None;
        let mut active = 0;
        for scope in &scopes {
            let (pending, owner, ready) = scope
                .plan
                .lock()
                .map(|plan| (plan.pending(), !plan.empty(), plan.ready()))
                .unwrap_or_default();
            active += usize::from(owner || pending > 0 || scope.cache.health().entries > 0);
            let flush = scope.flush_if_due(&runtime, pending == 0);
            next = [next, ready, flush].into_iter().flatten().min();
        }
        let bytes = CacheOwner::PreparedQueries.budget().active_bytes as usize / active.max(1);
        for scope in &scopes {
            let previous = scope.cache.health().byte_limit;
            if previous != bytes
                && let Ok(mut plan) = scope.plan.lock()
            {
                let evicted = scope.cache.set_limit(bytes);
                if bytes > previous {
                    plan.retry_capacity();
                }
                if !evicted.is_empty() {
                    plan.reschedule_evictions(evicted);
                    next = Some(Instant::now());
                }
            }
            scope.wake_reconciliation();
        }
        if runtime.status.load(Ordering::Acquire) == 2 {
            if foreground < QUERY_BURST && runtime.query(&scopes) {
                foreground += 1;
                cursor = cursor.wrapping_add(1);
                continue;
            }
            if let Some(index) = scopes.iter().position(|scope| runtime.batch(scope)) {
                foreground = 0;
                cursor = cursor.wrapping_add(index + 1);
                continue;
            }
            if foreground >= QUERY_BURST && runtime.query(&scopes) {
                cursor = cursor.wrapping_add(1);
                continue;
            }
            foreground = 0;
        }
        if next.is_none() && Governor::global().current().cache_regrowth_allowed {
            for scope in &scopes {
                let cache = scope.cache.health();
                if cache.entries > 0
                    && cache.packed_bytes == 0
                    && scope
                        .plan
                        .lock()
                        .is_ok_and(|plan| plan.pending() == 0 && !plan.empty())
                {
                    let _ = scope.cache.pack();
                }
            }
        }
        drop(scopes);
        drop(runtime);
        drop(guard);
        if let Some(next) = next {
            let wait = next
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(5));
            if matches!(
                receiver.recv_timeout(wait),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                break;
            }
        } else if receiver.recv().is_err() {
            break;
        }
    }
}
