use super::{BATCH, Document, Error, Scope, Semantic, Status, VectorCache, embedding_chunks};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

impl Semantic {
    pub(crate) fn prepare_generation(
        &self,
        revision: &str,
        documents: &[Document],
        allowed: impl Fn() -> bool,
    ) -> Result<(String, u64), Error> {
        let deadline = Instant::now() + Duration::from_secs(900);
        let ensure = || {
            if Instant::now() >= deadline || !allowed() {
                return Err(Error::Deadline);
            }
            if self.status() != Status::Ready
                || self.health().paused
                || crate::exec::CorePool::current_core_id().is_some()
            {
                return Err(Error::Busy);
            }
            Ok(())
        };
        ensure()?;
        let path = self.vector_path(revision).ok_or(Error::Busy)?;
        let cache = VectorCache::lazy(None, revision, self.profile().dimensions, true, false);
        let work = Scope::new(cache, self.shared.paused.clone());
        let drain = || -> Result<(), Error> {
            while work.plan.lock().map_err(|_| Error::Busy)?.pending() > 0 {
                ensure()?;
                if !self.shared.batch(&work) {
                    std::thread::park_timeout(Duration::from_millis(5));
                }
            }
            if work.plan.lock().map_err(|_| Error::Busy)?.degraded() {
                return Err(Error::Busy);
            }
            Ok(())
        };
        let mut expected = BTreeSet::new();
        for doc in documents {
            ensure()?;
            let chunks = embedding_chunks(doc);
            if chunks.is_empty() {
                return Err(Error::Busy);
            }
            for (hash, text) in chunks {
                if !expected.insert(hash.clone()) {
                    continue;
                }
                let mut plan = work.plan.lock().map_err(|_| Error::Busy)?;
                if !plan.enqueue(&work.cache, &hash, text, self.profile(), BATCH) {
                    return Err(Error::Busy);
                }
                let full = plan.pending() == BATCH;
                drop(plan);
                if full {
                    drain()?;
                }
            }
        }
        drain()?;
        ensure()?;
        let health = work.cache.health();
        if expected.is_empty()
            || health.entries != expected.len()
            || health.evictions != 0
            || expected.iter().any(|hash| !work.cache.contains(hash))
        {
            return Err(Error::Busy);
        }
        let seal = work.cache.checkpoint(path)?;
        ensure()?;
        let checkpoint = self.checkpoint_path(revision).ok_or(Error::Busy)?;
        if work.cache.checkpoint(checkpoint)? != seal {
            return Err(Error::Busy);
        }
        Ok(seal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::recall::semantic::Config;

    #[test]
    fn prepare_generation_rejects_disallowed_or_unready_semantic_without_creating_files() {
        let root = std::env::temp_dir().join(format!(
            "ycoding-staging-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let models = root.join("models");
        let vectors = root.join("vectors");
        let semantic = Semantic::new(Config::new(models, Some(vectors.clone())));

        assert!(matches!(
            semantic.prepare_generation("rev-1", &[], || false),
            Err(Error::Deadline)
        ));
        assert!(matches!(
            semantic.prepare_generation("rev-1", &[], || true),
            Err(Error::Busy)
        ));
        assert!(!vectors.exists());
    }
}
