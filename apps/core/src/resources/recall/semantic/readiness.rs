use super::{
    Context, Error, ModelState, Profile, SHA256, Semantic, analysis, feed, markdown, provision,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Readiness {
    schema: u32,
    recorded_at_ms: i64,
    generation: u64,
    membership: String,
    binding: String,
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Readiness {
    fn bind(&self, model: &Semantic, corpus: &str, observations: &str, counts: [u64; 5]) -> String {
        let mut hash = Context::new(&SHA256);
        for field in [
            "cue-hybrid-proof-v1",
            analysis::REVISION,
            markdown::CHUNK_REVISION,
            model.model().0,
            model.model().1,
            model.space_id(),
            corpus,
            observations,
            &self.membership,
        ] {
            feed(&mut hash, field.as_bytes());
        }
        hash.update(&self.recorded_at_ms.to_le_bytes());
        hash.update(&self.generation.to_le_bytes());
        for count in counts {
            hash.update(&count.to_le_bytes());
        }
        provision::hex(hash.finish().as_ref())
    }
}

impl Semantic {
    pub fn readiness_receipt(
        &self,
        owner: u64,
        corpus_sha256: &str,
        observations_sha256: &str,
    ) -> Result<Value, Error> {
        let unavailable = || Error::Model("no complete pinned hybrid measurement".into());
        let pinned = (self.profile() == &Profile::BGE_SMALL
            && self.config().pin == provision::BGE_SMALL)
            || (self.profile() == &Profile::MULTILINGUAL_E5_SMALL
                && self.config().pin == provision::MULTILINGUAL_E5_SMALL);
        if !pinned
            || !digest(self.space_id())
            || !digest(corpus_sha256)
            || !digest(observations_sha256)
            || !self.cache().persisted_scope()
            || crate::exec::CorePool::current_core_id().is_some()
        {
            return Err(unavailable());
        }
        let health = self.health();
        let (generation, manifest) = self
            .scope
            .plan
            .lock()
            .ok()
            .and_then(|plan| plan.manifest(owner))
            .ok_or_else(unavailable)?;
        let coverage = self.coverage(owner);
        let chunks = coverage.chunks.eligible;
        if health.model_state != ModelState::Ready
            || health.loaded_revision != Some(self.model().1)
            || !self.installed()
            || health.paused
            || health.pending != 0
            || health.failed != 0
            || health.dropped != 0
            || health.batch_calls == 0
            || health.query_calls == 0
            || health.query_failures != 0
            || health.cache.dirty != 0
            || health.cache.evictions != 0
            || health.cache.bytes_written == 0
            || generation != coverage.generation
            || generation == 0
            || manifest.documents.is_empty()
            || coverage.documents.complete != manifest.documents.len()
            || chunks == 0
            || coverage.chunks.complete != chunks
            || health.cache.entries != chunks
            || health.completed != chunks as u64
        {
            return Err(unavailable());
        }
        let mut entries = manifest.documents.iter().collect::<Vec<_>>();
        entries.sort_unstable_by_key(|(key, _)| key.as_str());
        let mut hash = Context::new(&SHA256);
        for (key, (content, passages)) in entries {
            if !digest(content)
                || passages.is_empty()
                || passages.iter().any(|p| !digest(p) || p.as_ref() == content)
            {
                return Err(unavailable());
            }
            feed(&mut hash, key.as_bytes());
            feed(&mut hash, content.as_bytes());
            hash.update(&(passages.len() as u64).to_le_bytes());
            for passage in passages {
                feed(&mut hash, passage.as_bytes());
            }
        }
        let mut evidence = Readiness {
            schema: 1,
            recorded_at_ms: chrono::Utc::now().timestamp_millis(),
            generation,
            membership: provision::hex(hash.finish().as_ref()),
            binding: String::new(),
        };
        evidence.binding = evidence.bind(
            self,
            corpus_sha256,
            observations_sha256,
            [
                manifest.documents.len() as u64,
                chunks as u64,
                health.batch_calls,
                health.query_calls,
                health.query_hits,
            ],
        );
        if !self.scope.plan.lock().is_ok_and(|plan| {
            plan.manifest(owner)
                .is_some_and(|(current, _)| current == generation)
        }) {
            return Err(unavailable());
        }
        serde_json::to_value(evidence).map_err(|_| unavailable())
    }

    pub(crate) fn validate_readiness(&self, report: &Value) -> Option<i64> {
        let proof: Readiness = serde_json::from_value(report.get("readiness")?.clone()).ok()?;
        let corpus = report["corpus_sha256"].as_str()?;
        let observations = report["observations_sha256"].as_str()?;
        let counts = [
            report["eligible_documents"].as_u64()?,
            report["unique_chunks"].as_u64()?,
            report["inference"]["batch_calls"].as_u64()?,
            report["queries"]["calls"].as_u64()?,
            report["queries"]["hits"].as_u64()?,
        ];
        (proof.schema == 1
            && proof.generation > 0
            && proof.recorded_at_ms > 0
            && digest(corpus)
            && digest(observations)
            && digest(&proof.membership)
            && proof.binding == proof.bind(self, corpus, observations, counts))
        .then_some(proof.recorded_at_ms)
    }
}
