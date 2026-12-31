use super::{Outcome, check_vectors, publish, wait_embedded, wait_ready};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_core::resources::recall::{
    document::Document,
    hybrid::{Calibration, Retriever},
    index::Publication,
    provision::{self, Pin},
    semantic::{Config, ModelState, Profile, Semantic},
};

pub(crate) struct LocalModel<'a> {
    pub(super) root: &'a Path,
    profile: Profile,
    pin: Pin,
}

impl<'a> LocalModel<'a> {
    pub(crate) fn select(root: &'a Path, name: Option<&str>) -> Outcome<Self> {
        let (profile, pin) = match name {
            None | Some("bge-small-en-v1.5") => (Profile::BGE_SMALL, provision::BGE_SMALL),
            Some("multilingual-e5-small") => (
                Profile::MULTILINGUAL_E5_SMALL,
                provision::MULTILINGUAL_E5_SMALL,
            ),
            _ => return Err("unsupported local embedding profile"),
        };
        Ok(Self { root, profile, pin })
    }

    pub(super) fn bge(&self) -> bool {
        self.pin == provision::BGE_SMALL
    }

    fn open(&self, scratch: &Path, identity: &[u8]) -> Arc<Semantic> {
        let mut config = Config::new(self.root.into(), Some(scratch.join("vectors.bin")));
        config.pin = self.pin;
        Semantic::new_with_profile(config, self.profile.clone()).scoped(identity)
    }

    pub(super) fn load(&self, scratch: &Path, identity: &[u8]) -> Outcome<Arc<Semantic>> {
        let directory = provision::directory(self.root, &self.pin);
        let canonical = self
            .root
            .canonicalize()
            .map_err(|_| "model root unavailable")?;
        if directory.canonicalize().ok().as_ref()
            != Some(&provision::directory(&canonical, &self.pin))
            || !provision::is_marked(&directory, &self.pin)
        {
            return Err("missing, redirected or unmarked pinned artifact directory");
        }
        let model = self.open(scratch, identity);
        if !model.cache().is_empty() || model.cache().health().persistence_errors != 0 {
            return Err("cold run found prior vector state");
        }
        model.warm();
        if !wait_ready(&model, Duration::from_secs(120)) {
            return Err("pinned offline inference did not load");
        }
        self.verify_loaded(&model)?;
        Ok(model)
    }

    pub(super) fn verify_loaded(&self, model: &Semantic) -> Outcome<()> {
        let health = model.health();
        if model.model() != (self.profile.model_id, self.pin.revision)
            || model.profile() != &self.profile
            || model.space_id().starts_with("injected:")
            || !model.installed()
            || health.model_state != ModelState::Ready
            || health.loaded_revision != Some(self.pin.revision)
            || health.model_failure.is_some()
            || health.query_failures != 0
        {
            return Err("profile, loaded revision or inference health mismatch");
        }
        Ok(())
    }

    pub(super) fn verify_files(&self) -> Outcome<()> {
        if !provision::is_provisioned(&provision::directory(self.root, &self.pin), &self.pin) {
            return Err("pinned model artifacts changed or are incomplete");
        }
        Ok(())
    }

    pub(super) fn measure(
        &self,
        retriever: &Retriever,
        docs: &[Document],
        chunks: &BTreeSet<String>,
        identity: &[u8],
        scratch: &Path,
        load_us: u128,
    ) -> Outcome<Value> {
        let model = retriever.semantic().ok_or("no loaded model")?;
        let wait = Instant::now();
        wait_embedded(model, Duration::from_secs(900));
        let wait_us = wait.elapsed().as_micros();
        check_vectors(model, retriever, chunks, docs.len())?;
        self.verify_loaded(model)?;
        let before = model.health();
        if before.batch_calls == 0 || before.completed == 0 {
            return Err("cold run did not embed any passages");
        }
        let persist = Instant::now();
        model
            .cache()
            .persist()
            .map_err(|_| "cannot persist vector cache")?;
        let persist_us = persist.elapsed().as_micros();
        let unchanged_us = publish(retriever, docs, Publication::Unchanged)?;
        check_vectors(model, retriever, chunks, docs.len())?;
        let health = model.health();
        if health.batch_calls != before.batch_calls
            || health.cache.dirty != 0
            || health.cache.bytes_written == 0
        {
            return Err("unchanged membership was re-embedded or not persisted");
        }
        let reopened_at = Instant::now();
        let reopened = self.open(scratch, identity);
        let stored = reopened.cache().snapshot();
        let original = model.cache().snapshot();
        if reopened.cache().revision() != model.cache().revision()
            || stored.dimensions() != self.profile.dimensions
            || reopened.cache().len() != chunks.len()
            || chunks.iter().any(|hash| {
                let Some(vector) = original.vector(hash) else {
                    return true;
                };
                stored.vector(hash) != Some(vector)
            })
        {
            return Err("persisted vector membership or values drifted");
        }
        let fresh = Retriever::open(
            Some(scratch.join("index")),
            Some(reopened.clone()),
            Calibration::default(),
        );
        let reopened_sync_us = publish(&fresh, docs, Publication::Unchanged)?;
        check_vectors(&reopened, &fresh, chunks, docs.len())?;
        if reopened.health().batch_calls != 0 || reopened.health().completed != 0 {
            return Err("reopened index did not reuse persisted passage vectors");
        }
        let reopen_us = reopened_at.elapsed().as_micros();
        let artifacts = self
            .pin
            .artifacts
            .iter()
            .map(|file| {
                json!({
                    "file":file.name,"sha256":file.sha256,"bytes":file.size
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "model": model.model().0, "revision": health.loaded_revision, "repository":self.pin.repository,
            "profile":self.profile.revision, "space":model.space_id(),"dimensions":self.profile.dimensions,
            "pooling":format!("{:?}",self.profile.pooling),"normalization":"l2-f64-v1",
            "max_length":self.profile.max_length,"artifacts":artifacts,
            "query_prefix":self.profile.query_prefix,"document_prefix":self.profile.document_prefix,
            "load_us":load_us,"embedding_wait_us":wait_us,"batch_compute_us":health.batch_inference_micros,
            "batch_calls":health.batch_calls,"queue_wait_us":health.queue_wait_micros,"completed":health.completed,
            "retries":health.retries,"failed":health.failed,"dropped":health.dropped,"pending":health.pending,
            "persist_us":persist_us,"written_bytes":health.cache.bytes_written,"evictions":health.cache.evictions,
            "unchanged_sync_us":unchanged_us,"reopened_chunks":chunks.len(),"reopened_documents":fresh.engine().len(),
            "reopen_us":reopen_us,"reopened_sync_us":reopened_sync_us,"reopened_batch_calls":reopened.health().batch_calls
        }))
    }
}
