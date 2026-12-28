use super::{
    candidate::{
        Budget, Candidate, Method, MethodScore, Query, Reason, Retrieval, Semantic as Used,
        SemanticCoverage, Signals,
    },
    document::{Document, Kind, Scope},
    error::Error,
    index::{Engine, Entry, Filter, Hit, Meta, Publication},
    markdown,
    semantic::{Semantic, Status, embedding_chunks},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

const IMPLICIT_CHUNK_OVERLAP_THRESHOLD: f64 = 0.80;

#[derive(Clone, Copy, Debug)]
pub struct Calibration {
    pub bm25_floor: f64,
    pub cosine_floor: f32,
    pub semantic_confirm_floor: f32,
    pub lexical_sufficient: f64,
    pub rrf_k: f64,
    pub pool: usize,
}

impl Default for Calibration {
    fn default() -> Self {
        Self {
            bm25_floor: 3.1,
            cosine_floor: 0.72,
            semantic_confirm_floor: 0.62,
            lexical_sufficient: 3.7,
            rrf_k: 60.0,
            pool: 50,
        }
    }
}

pub fn rrf_score(ranks: impl IntoIterator<Item = usize>, k: f64) -> f64 {
    ranks.into_iter().map(|rank| 1.0 / (k + rank as f64)).sum()
}

pub struct Retriever {
    engine: Engine,
    semantic: Option<Arc<Semantic>>,
    owner_id: u64,
    calibration: Calibration,
}

impl Drop for Retriever {
    fn drop(&mut self) {
        if let Some(semantic) = &self.semantic {
            semantic.release_owner(self.owner_id);
        }
    }
}

impl Retriever {
    pub fn open(
        index: Option<PathBuf>,
        semantic: Option<Arc<Semantic>>,
        calibration: Calibration,
    ) -> Self {
        let owner_id = semantic.as_deref().map_or(0, Semantic::allocate_owner);
        Self {
            engine: Engine::open(index),
            semantic,
            owner_id,
            calibration,
        }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn semantic(&self) -> Option<&Arc<Semantic>> {
        self.semantic.as_ref()
    }

    pub fn sync(
        &self,
        manifest: &[Entry],
        load: impl FnMut(&Entry) -> Option<Document>,
        deadline: Instant,
    ) -> Result<Publication, Error> {
        let semantic = self.semantic.as_deref();
        let (publication, loaded) = self.engine.sync(
            manifest,
            load,
            |entry| {
                let Some(s) = semantic else {
                    return false;
                };
                if s.cache().contains(&entry.hash) {
                    return false;
                }
                match self.engine.meta(&entry.key()) {
                    Some(meta) if !meta.chunk_hashes.is_empty() => meta
                        .chunk_hashes
                        .iter()
                        .any(|chunk_hash| !s.cache().contains(chunk_hash)),
                    _ => true,
                }
            },
            deadline,
        )?;
        if let Some(semantic) = semantic {
            for document in &loaded {
                if semantic.cache().contains(&document.source.content_hash) {
                    continue;
                }
                for (chunk_hash, chunk_text) in embedding_chunks(document) {
                    semantic.enqueue(&chunk_hash, chunk_text);
                }
            }
            let mut live_hashes = HashSet::new();
            for (_, meta) in self.engine.metas() {
                if semantic.cache().contains(&meta.hash) {
                    live_hashes.insert(meta.hash);
                }
                for chunk_hash in meta.chunk_hashes {
                    live_hashes.insert(chunk_hash);
                }
            }
            semantic.update_owner_hashes(self.owner_id, live_hashes);
        }
        Ok(publication)
    }

    fn select(&self, ranked: Vec<(String, Candidate)>, query: &Query) -> Vec<(String, Candidate)> {
        let seen: HashSet<&str> = query.seen.iter().map(String::as_str).collect();
        let mut distinct: Vec<(String, Candidate, Vec<String>)> = Vec::new();
        for (key, mut candidate) in ranked {
            if seen.contains(candidate.content_hash.as_str()) {
                continue;
            }
            let meta = self.engine.meta(&key);
            let bytes = meta.as_ref().map_or(0, |m| m.bytes);
            let chunk_hashes = meta.map(|m| m.chunk_hashes).unwrap_or_default();
            if query.implicit
                && let Some((_, first, _)) = distinct.iter_mut().find(|(_, first, first_chunks)| {
                    first.content_hash == candidate.content_hash
                        || (!chunk_hashes.is_empty()
                            && markdown::chunk_hash_overlap(first_chunks, &chunk_hashes)
                                >= IMPLICIT_CHUNK_OVERLAP_THRESHOLD)
                })
            {
                first.aliases.push(key);
                continue;
            }
            candidate.bytes = bytes;
            distinct.push((key, candidate, chunk_hashes));
        }
        let plain: Vec<(String, Candidate)> =
            distinct.into_iter().map(|(k, c, _)| (k, c)).collect();
        within(&query.budget, plain)
    }

    pub fn search(&self, query: &Query) -> Retrieval {
        self.search_with(query, &self.calibration)
    }

    pub fn search_with(&self, query: &Query, calibration: &Calibration) -> Retrieval {
        let scale = (1.0 + (self.engine.len().max(2) as f64 - 0.5) / 1.5).ln();
        let gated = calibration.bm25_floor > 0.0;
        let confirm_floor = calibration
            .semantic_confirm_floor
            .min(calibration.cosine_floor);
        let calibration = Calibration {
            bm25_floor: calibration.bm25_floor * scale,
            lexical_sufficient: calibration.lexical_sufficient * scale,
            ..*calibration
        };
        let filter = Filter {
            kinds: query.kinds.clone(),
            scopes: query.scopes.clone(),
            tags: query.tags.clone(),
            types: query.types.clone(),
            implicit: query.implicit,
            now: query.now,
        };
        let limit = query.limit.max(1);
        let lexical = self.engine.search(&query.text, &filter, calibration.pool);
        let mut bm25: Vec<&Hit> = lexical
            .bm25
            .iter()
            .filter(|hit| hit.score >= calibration.bm25_floor)
            .collect();
        if query.implicit && gated && lexical.terms.len() >= 2 {
            bm25.retain(|hit| {
                lexical.keyword_phrase_hits.contains(&hit.key)
                    || self.engine.matched_terms(&hit.key, &lexical.terms) >= 2
            });
        }
        let top = lexical.bm25.first().map_or(0.0, |h| h.score);
        let second = lexical.bm25.get(1).map_or(0.0, |h| h.score);
        let matched = lexical
            .bm25
            .first()
            .map_or(0, |h| self.engine.matched_terms(&h.key, &lexical.terms));

        let exact_keys: HashSet<&str> = lexical
            .exact
            .iter()
            .map(|(hit, _)| hit.key.as_str())
            .collect();
        let has_unverified_bm25 = bm25
            .iter()
            .any(|hit| !exact_keys.contains(hit.key.as_str()));

        let need_semantic_verify =
            query.implicit && gated && (lexical.exact.is_empty() || has_unverified_bm25);
        let sufficient = !need_semantic_verify
            && (!lexical.exact.is_empty() || top >= calibration.lexical_sufficient);
        let mut state = if sufficient {
            Used::NotNeeded
        } else {
            Used::Unavailable
        };
        let mut semantic_hits: Vec<(String, f32)> = Vec::new();
        let mut top_cosine = None;
        let mut query_embedding_micros = None;
        let mut semantic_coverage = None;
        if !sufficient
            && let Some(semantic) = &self.semantic
            && semantic.status() == Status::Ready
            && let Some(vector) = {
                let started = Instant::now();
                let vector = semantic.query_vector(&query.text);
                query_embedding_micros =
                    Some(started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64);
                vector
            }
        {
            let started = Instant::now();
            let (all_scores, eligible_documents) = self.engine.with_metadata(|meta| {
                let candidates = meta
                    .iter()
                    .filter(|(_, m)| eligible(m, &filter))
                    .map(|(key, m)| (key.as_str(), m.hash.as_str(), m.chunk_hashes.as_slice()));
                semantic.score_chunks(&vector, candidates)
            });
            semantic_coverage = Some(SemanticCoverage {
                eligible_documents,
                scored_documents: all_scores.len(),
                scoring_micros: started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
            });
            top_cosine = all_scores.values().copied().max_by(|a, b| a.total_cmp(b));
            if gated {
                bm25.retain(|hit| {
                    exact_keys.contains(hit.key.as_str())
                        || all_scores
                            .get(&hit.key)
                            .is_none_or(|&cos| cos >= confirm_floor)
                });
            }
            let bm25_keys: HashSet<&str> = bm25.iter().map(|h| h.key.as_str()).collect();
            let mut scored: Vec<(String, f32)> = all_scores
                .into_iter()
                .filter(|(key, cos)| {
                    *cos >= calibration.cosine_floor
                        || (bm25_keys.contains(key.as_str()) && *cos >= confirm_floor)
                })
                .collect();
            scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            scored.truncate(calibration.pool);
            semantic_hits = scored;
            state = Used::Used;
        }

        let mut by_key: BTreeMap<String, Candidate> = BTreeMap::new();
        for (rank, hit) in bm25.iter().enumerate() {
            let c = place(
                &mut by_key,
                &hit.key,
                &hit.id,
                hit.kind,
                hit.scope,
                &hit.hash,
            );
            c.scores.push(MethodScore {
                method: Method::Bm25,
                score: hit.score,
                rank: rank + 1,
            });
        }
        for (rank, (key, cosine)) in semantic_hits.iter().enumerate() {
            let Some(m) = self.engine.meta(key) else {
                continue;
            };
            let c = place(&mut by_key, key, &m.id, m.kind, m.scope, &m.hash);
            c.scores.push(MethodScore {
                method: Method::Semantic,
                score: f64::from(*cosine),
                rank: rank + 1,
            });
            if !c.scores.iter().any(|s| s.method == Method::Bm25) {
                c.reason = Reason::Semantic;
            }
        }
        if state == Used::Used {
            for c in by_key.values_mut() {
                let fused = rrf_score(c.scores.iter().map(|s| s.rank), calibration.rrf_k);
                let rank = 0;
                c.scores.push(MethodScore {
                    method: Method::Rrf,
                    score: fused,
                    rank,
                });
                c.method = Method::Rrf;
                if c.scores
                    .iter()
                    .filter(|s| matches!(s.method, Method::Bm25 | Method::Semantic))
                    .count()
                    == 2
                    && c.reason != Reason::BodyPhrase
                {
                    c.reason = Reason::Fused;
                }
            }
        }
        for (rank, (hit, reason)) in lexical.exact.iter().enumerate() {
            let c = place(
                &mut by_key,
                &hit.key,
                &hit.id,
                hit.kind,
                hit.scope,
                &hit.hash,
            );
            c.scores.insert(
                0,
                MethodScore {
                    method: Method::Exact,
                    score: 1.0,
                    rank: rank + 1,
                },
            );
            c.method = Method::Exact;
            c.reason = *reason;
        }
        let mut candidates: Vec<(String, Candidate)> = by_key.into_iter().collect();
        let primary = |c: &Candidate| {
            c.scores
                .iter()
                .find(|s| s.method == c.method)
                .map_or(0.0, |s| {
                    if c.method == Method::Exact {
                        -(s.rank as f64)
                    } else {
                        s.score
                    }
                })
        };
        self.engine.with_metadata(|meta| {
            let inactive_rank = |key: &str| u8::from(meta.get(key).is_some_and(|m| !m.active));
            candidates.sort_by(|a, b| {
                let exact = |c: &Candidate| u8::from(c.method != Method::Exact);
                inactive_rank(&a.0)
                    .cmp(&inactive_rank(&b.0))
                    .then_with(|| exact(&a.1).cmp(&exact(&b.1)))
                    .then_with(|| primary(&b.1).total_cmp(&primary(&a.1)))
                    .then_with(|| a.1.id.cmp(&b.1.id))
                    .then_with(|| a.0.cmp(&b.0))
            });
        });
        let mut candidates = self.select(candidates, query);
        candidates.truncate(limit);
        let mut out: Vec<Candidate> = candidates.into_iter().map(|(_, c)| c).collect();
        if state == Used::Used {
            for (i, c) in out.iter_mut().enumerate() {
                if let Some(s) = c.scores.iter_mut().find(|s| s.method == Method::Rrf) {
                    s.rank = i + 1;
                }
            }
        }
        Retrieval {
            candidates: out,
            signals: Signals {
                query_terms: lexical.terms.len(),
                matched_terms: matched,
                top_bm25: top,
                second_bm25: second,
                top_cosine,
                semantic: state,
                query_embedding_micros,
                semantic_coverage,
            },
        }
    }
}

fn within(budget: &Budget, ranked: Vec<(String, Candidate)>) -> Vec<(String, Candidate)> {
    let mut total = 0;
    let mut kinds: HashMap<Kind, (usize, usize)> = HashMap::new();
    let mut kept = Vec::new();
    for (key, candidate) in ranked {
        let (bytes, count) = kinds.get(&candidate.kind).copied().unwrap_or_default();
        if budget.per_kind_candidates.is_some_and(|max| count >= max)
            || budget
                .per_kind_bytes
                .is_some_and(|max| bytes + candidate.bytes > max)
            || budget
                .total_bytes
                .is_some_and(|max| total + candidate.bytes > max)
        {
            continue;
        }
        total += candidate.bytes;
        kinds.insert(candidate.kind, (bytes + candidate.bytes, count + 1));
        kept.push((key, candidate));
    }
    kept
}

fn eligible(meta: &Meta, filter: &Filter) -> bool {
    (filter.kinds.is_empty() || filter.kinds.contains(&meta.kind))
        && (filter.scopes.is_empty() || filter.scopes.contains(&meta.scope))
        && (filter.types.is_empty() || filter.types.contains(&meta.doc_type))
        && filter.tags.iter().all(|t| meta.tags.contains(t))
        && !(filter.implicit && meta.manual)
        && filter
            .now
            .is_none_or(|now| meta.active && now <= meta.eligible_until)
}

fn place<'a>(
    by_key: &'a mut BTreeMap<String, Candidate>,
    key: &str,
    id: &str,
    kind: Kind,
    scope: Scope,
    hash: &str,
) -> &'a mut Candidate {
    by_key.entry(key.to_owned()).or_insert_with(|| Candidate {
        id: id.to_owned(),
        kind,
        scope,
        content_hash: hash.to_owned(),
        bytes: 0,
        aliases: Vec::new(),
        method: Method::Bm25,
        scores: Vec::new(),
        reason: Reason::Lexical,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::recall::{
        document::{Fields, Lifecycle, Source},
        semantic::Config,
    };
    use std::time::Duration;

    #[test]
    fn audit_shared_semantic_keeps_vectors_for_other_retrievers() {
        let semantic = Semantic::new(Config::new(PathBuf::new(), None));
        let first = Retriever::open(None, Some(semantic.clone()), Calibration::default());
        let second = Retriever::open(None, Some(semantic.clone()), Calibration::default());
        for (retriever, id) in [(&first, "first"), (&second, "second")] {
            let doc = Document {
                id: id.into(),
                kind: Kind::Concept,
                scope: Scope::Knowledge,
                source: Source {
                    path: id.into(),
                    revision: id.into(),
                    content_hash: id.into(),
                },
                fields: Fields::default(),
                lifecycle: Lifecycle::default(),
            };
            semantic.cache().insert(id, vec![1.0; 384]);
            retriever
                .sync(
                    &[Entry {
                        scope: doc.scope,
                        kind: doc.kind,
                        id: doc.id.clone(),
                        hash: id.into(),
                    }],
                    |_| Some(doc.clone()),
                    Instant::now() + Duration::from_secs(30),
                )
                .unwrap();
        }
        assert!(semantic.cache().contains("first"));
        assert!(semantic.cache().contains("second"));
    }
}
