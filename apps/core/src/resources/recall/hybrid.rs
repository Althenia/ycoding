use super::{
    SearchControl,
    candidate::{
        Budget, Candidate, Method, MethodScore, Query, Reason, Retrieval, Semantic as Used,
        SemanticCoverage, Signals,
    },
    document::{Document, Kind, Scope},
    error::Error,
    index::{Engine, Entry, Filter, Hit, Publication},
    markdown,
    router::{Lexical, Plan, Profile, Route},
    semantic::{Semantic, Status, embedding_chunks},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use ycoding_schema::recall::Decision;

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
    publication: std::sync::Mutex<()>,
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
            publication: Default::default(),
            calibration,
        }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn semantic(&self) -> Option<&Arc<Semantic>> {
        self.semantic.as_ref()
    }

    pub fn owner_id(&self) -> u64 {
        self.owner_id
    }

    pub fn coverage(&self) -> Option<super::semantic::Coverage> {
        self.semantic
            .as_ref()
            .map(|model| model.coverage(self.owner_id))
    }

    pub fn sync(
        &self,
        manifest: &[Entry],
        load: impl FnMut(&Entry) -> Option<Document>,
        deadline: Instant,
    ) -> Result<Publication, Error> {
        self.sync_until(manifest, load, deadline, None)
    }

    pub(crate) fn sync_until(
        &self,
        manifest: &[Entry],
        load: impl FnMut(&Entry) -> Option<Document>,
        deadline: Instant,
        search: Option<SearchControl<'_>>,
    ) -> Result<Publication, Error> {
        let _writer = match search {
            Some(control) => control.lock(&self.publication).ok_or(Error::Deadline)?,
            None => self
                .publication
                .lock()
                .map_err(|_| Error::Index("publication".into()))?,
        };
        let semantic = self.semantic.as_deref();
        let (publication, loaded) = self.engine.sync_until(
            manifest,
            load,
            |meta| {
                semantic.is_some_and(|model| {
                    meta.chunk_hashes
                        .iter()
                        .any(|hash| model.needs_embedding(hash))
                })
            },
            deadline,
            search,
        )?;
        if let Some(model) = semantic {
            let generation = self.engine.with_metadata(|docs| {
                model.update_owner_documents(
                    self.owner_id,
                    docs.iter()
                        .map(|(key, m)| (key.as_str(), m.hash.as_str(), m.chunk_hashes.as_slice())),
                )
            });
            if generation == 0 {
                return Err(Error::Index("missing publication".into()));
            }
            for document in &loaded {
                if search.is_some_and(|control| !control.active()) {
                    return Err(Error::Deadline);
                }
                for (hash, text) in embedding_chunks(document) {
                    if model.needs_embedding(&hash) {
                        model.enqueue_owned(self.owner_id, generation, &hash, text);
                    }
                }
            }
        }
        Ok(publication)
    }

    fn select(
        &self,
        ranked: Vec<(String, Candidate)>,
        query: &Query,
        control: SearchControl<'_>,
    ) -> Option<Vec<(String, Candidate)>> {
        let mut distinct: Vec<(String, Candidate, Vec<String>)> = Vec::new();
        for (key, mut candidate) in ranked {
            if !control.active() {
                return None;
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
        Some(within(&query.budget, plain))
    }

    fn unscored(&self, key: &str, evaluated: bool) -> Decision {
        use super::vectors::Missing;
        let Some(model) = &self.semantic else {
            return Decision::Unavailable;
        };
        let Some(meta) = self.engine.meta(key) else {
            return Decision::Missing;
        };
        if meta
            .chunk_hashes
            .iter()
            .any(|chunk| model.pending_for(self.owner_id, chunk))
        {
            return Decision::Pending;
        }
        let snapshot = model.cache().snapshot();
        let mut missing = meta
            .chunk_hashes
            .iter()
            .filter_map(|hash| snapshot.missing(hash));
        match missing.next() {
            Some(Missing::Evicted) => Decision::Evicted,
            Some(Missing::QueueBudget | Missing::VectorBudget | Missing::InputLimit) => {
                Decision::Missing
            }
            Some(Missing::ModelUnavailable | Missing::WorkerUnavailable) => Decision::Unavailable,
            Some(_) => Decision::Failed,
            None if evaluated => Decision::Missing,
            None if model.status() == Status::Failed => Decision::Failed,
            None => Decision::Unavailable,
        }
    }

    pub fn search(&self, query: &Query) -> Retrieval {
        self.search_with(query, &self.calibration)
    }

    pub fn search_with(&self, query: &Query, calibration: &Calibration) -> Retrieval {
        self.search_calibrated(query, Profile::Routed, calibration)
            .0
    }

    pub fn search_profile(&self, query: &Query, profile: Profile) -> (Retrieval, Plan) {
        self.search_calibrated(query, profile, &self.calibration)
    }

    pub fn search_calibrated(
        &self,
        query: &Query,
        profile: Profile,
        calibration: &Calibration,
    ) -> (Retrieval, Plan) {
        if let Some((result, _, plan)) =
            self.retrieve(query, calibration, None, profile, SearchControl::default())
        {
            return (result, plan);
        }
        let plan = Lexical {
            exact: false,
            direct: false,
            unverified: false,
            top: 0.0,
            second: 0.0,
            terms: 0,
            matched: 0,
        }
        .plan(query, *calibration, profile);
        (
            Retrieval {
                candidates: Vec::new(),
                signals: Signals {
                    query_terms: 0,
                    matched_terms: 0,
                    top_bm25: 0.0,
                    second_bm25: 0.0,
                    top_cosine: None,
                    semantic: Used::Unavailable,
                    query_embedding_micros: None,
                    semantic_coverage: None,
                },
            },
            plan,
        )
    }

    pub(crate) fn search_filtered(
        &self,
        query: &Query,
        calibration: &Calibration,
        permitted: Option<&dyn Fn(&str) -> bool>,
        control: SearchControl<'_>,
    ) -> Option<(Retrieval, Vec<Candidate>, Plan)> {
        self.retrieve(query, calibration, permitted, Profile::Routed, control)
    }

    fn retrieve(
        &self,
        query: &Query,
        calibration: &Calibration,
        permitted: Option<&dyn Fn(&str) -> bool>,
        profile: Profile,
        control: SearchControl<'_>,
    ) -> Option<(Retrieval, Vec<Candidate>, Plan)> {
        if !control.active() {
            return None;
        }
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
            seen: query.seen.iter().cloned().collect(),
            implicit: query.implicit,
            now: query.now,
        };
        let limit = query.limit.max(1);
        let mut lexical = self.engine.search_filtered(
            &query.text,
            &filter,
            calibration.pool.max(limit),
            permitted,
            control,
        );
        if !control.active() {
            return None;
        }
        let mut excluded = Vec::new();
        if let Some(allowed) = permitted {
            let mut keep = |hit: &Hit, method: Method, reason: Reason| {
                if allowed(&hit.id) {
                    return true;
                }
                if excluded.len() < 64
                    && !excluded.iter().any(|c: &Candidate| c.id == hit.id)
                    && (method == Method::Exact || hit.score >= calibration.bm25_floor)
                {
                    excluded.push(Candidate {
                        id: hit.id.clone(),
                        kind: hit.kind,
                        scope: hit.scope,
                        content_hash: hit.hash.clone(),
                        bytes: 0,
                        aliases: Vec::new(),
                        winning_chunk: None,
                        activation_rank: None,
                        unranked_cosine: None,
                        decision: Some(Decision::Excluded),
                        method,
                        reason,
                        scores: vec![MethodScore {
                            method,
                            score: hit.score,
                            rank: 0,
                        }],
                    });
                }
                false
            };
            lexical
                .exact
                .retain(|(hit, reason)| keep(hit, Method::Exact, *reason));
            lexical
                .bm25
                .retain(|hit| keep(hit, Method::Bm25, Reason::Lexical));
            lexical.bm25.truncate(calibration.pool);
        }
        let mut bm25: Vec<&Hit> = lexical
            .bm25
            .iter()
            .filter(|hit| hit.score >= calibration.bm25_floor)
            .collect();
        if query.implicit && gated && lexical.terms.len() >= 2 {
            bm25.retain(|hit| {
                lexical.keyword_phrase_hits.contains(&hit.key)
                    || self
                        .engine
                        .matched_terms_until(&hit.key, &lexical.terms, control)
                        >= 2
            });
        }
        let top = lexical.bm25.first().map_or(0.0, |h| h.score);
        let second = lexical.bm25.get(1).map_or(0.0, |h| h.score);
        let matched = lexical.bm25.first().map_or(0, |h| {
            self.engine
                .matched_terms_until(&h.key, &lexical.terms, control)
        });
        if !control.active() {
            return None;
        }

        let exact_keys: HashSet<&str> = lexical
            .exact
            .iter()
            .map(|(hit, _)| hit.key.as_str())
            .collect();
        let has_unverified_bm25 = bm25
            .iter()
            .any(|hit| !exact_keys.contains(hit.key.as_str()));

        let plan = Lexical {
            exact: !lexical.exact.is_empty(),
            direct: lexical.exact.first().is_some_and(|(_, reason)| {
                matches!(
                    reason,
                    Reason::ExactId | Reason::ExactIdentifier | Reason::ExactTitle
                )
            }),
            unverified: has_unverified_bm25,
            top,
            second,
            terms: lexical.terms.len(),
            matched,
        }
        .plan(query, calibration, profile);
        let sufficient = plan.route != Route::Hybrid;
        let mut state = if sufficient {
            Used::NotNeeded
        } else {
            Used::Unavailable
        };
        let mut semantic_hits = Vec::new();
        let mut measured = HashMap::new();
        let mut top_cosine = None;
        let mut query_embedding_micros = None;
        let mut semantic_coverage = None;
        if !sufficient
            && let Some(semantic) = &self.semantic
            && semantic.status() == Status::Ready
            && let Some(vector) = {
                let started = Instant::now();
                let vector = semantic.query_controlled(&query.text, control);
                query_embedding_micros =
                    Some(started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64);
                vector
            }
        {
            let started = Instant::now();
            let (all_scores, eligible_documents) = self.engine.with_metadata(|meta| {
                let candidates = meta
                    .iter()
                    .take_while(|_| control.active())
                    .filter(|(_, m)| {
                        filter.permits(m) && permitted.is_none_or(|allowed| allowed(&m.id))
                    })
                    .map(|(key, m)| (key.as_str(), m.hash.as_str(), m.chunk_hashes.as_slice()));
                semantic.score_passages_until(&vector, candidates, control)
            })?;
            if !control.active() {
                return None;
            }
            semantic_coverage = Some(SemanticCoverage {
                eligible_documents,
                scored_documents: all_scores.len(),
                scoring_micros: started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
            });
            top_cosine = all_scores
                .values()
                .map(|(_, score)| *score)
                .max_by(f32::total_cmp);
            if gated {
                bm25.retain(|hit| {
                    exact_keys.contains(hit.key.as_str())
                        || all_scores
                            .get(&hit.key)
                            .is_none_or(|(_, cos)| *cos >= confirm_floor)
                });
            }
            let bm25_keys: HashSet<&str> = bm25.iter().map(|h| h.key.as_str()).collect();
            for key in &bm25_keys {
                if let Some((_, score)) = all_scores.get(*key) {
                    measured.insert(*key, *score);
                }
            }
            let mut scored: Vec<_> = all_scores
                .into_iter()
                .filter(|(key, (_, cos))| {
                    *cos >= calibration.cosine_floor
                        || (bm25_keys.contains(key.as_str()) && *cos >= confirm_floor)
                })
                .collect();
            self.engine.with_metadata(|meta| {
                scored.sort_by(|(a, (_, x)), (b, (_, y))| {
                    y.total_cmp(x)
                        .then_with(|| meta.get(a).map(|m| &m.id).cmp(&meta.get(b).map(|m| &m.id)))
                        .then_with(|| a.cmp(b))
                });
            });
            scored.truncate(calibration.pool);
            semantic_hits = scored;
            if top_cosine.is_some() {
                state = Used::Used;
            }
        }

        if !control.active() {
            return None;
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
        for (rank, (key, (chunk, cosine))) in semantic_hits.iter().enumerate() {
            let Some(m) = self.engine.meta(key) else {
                continue;
            };
            let c = place(&mut by_key, key, &m.id, m.kind, m.scope, &m.hash);
            c.winning_chunk = Some(chunk.clone());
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
                if c.score(Method::Bm25).is_none() {
                    c.method = Method::Semantic;
                    continue;
                }
                if c.score(Method::Semantic).is_none() {
                    continue;
                }
                let fused = rrf_score(c.scores.iter().map(|s| s.rank), calibration.rrf_k);
                let rank = 0;
                c.scores.push(MethodScore {
                    method: Method::Rrf,
                    score: fused,
                    rank,
                });
                c.method = Method::Rrf;
                c.reason = Reason::Fused;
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
                    } else if state == Used::Used && c.method != Method::Rrf {
                        rrf_score([s.rank], calibration.rrf_k)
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
        let mut candidates = self.select(candidates, query, control)?;
        candidates.truncate(limit);
        let mut out = Vec::with_capacity(candidates.len());
        for (key, mut c) in candidates {
            if !control.active() {
                return None;
            }
            if let Some(s) = c.scores.iter_mut().find(|s| s.method == Method::Rrf) {
                s.rank = out.len() + 1;
            }
            c.decision = Some(match c.method {
                Method::Exact => Decision::Exact,
                Method::Semantic => Decision::Semantic,
                Method::Rrf => Decision::Fused,
                _ if sufficient => Decision::Skipped,
                _ if let Some(score) = measured.get(key.as_str()) => {
                    c.unranked_cosine = Some(*score);
                    if *score < confirm_floor {
                        Decision::BelowThreshold
                    } else {
                        Decision::Measured
                    }
                }
                _ => self.unscored(&key, semantic_coverage.is_some()),
            });
            out.push(c);
        }
        control.active().then_some((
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
            },
            excluded,
            plan,
        ))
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
        winning_chunk: None,
        activation_rank: None,
        unranked_cosine: None,
        decision: None,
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
        let mut keys = Vec::new();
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
                fields: Fields {
                    body: format!("Owner: {id}"),
                    ..Fields::default()
                },
                lifecycle: Lifecycle::default(),
            };
            let chunks = embedding_chunks(&doc);
            assert_eq!(chunks.len(), 1);
            let hash = &chunks[0].0;
            assert_ne!(hash, id);
            semantic
                .cache()
                .insert(hash, vec![1.0; semantic.profile().dimensions]);
            keys.push(hash.clone());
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
        assert_ne!(keys[0], keys[1]);
        assert!(semantic.cache().contains(&keys[0]));
        assert!(semantic.cache().contains(&keys[1]));
        assert_eq!(semantic.cache().len(), 2);
        assert_eq!(first.coverage().unwrap().documents.complete, 1);
        assert_eq!(second.coverage().unwrap().documents.complete, 1);
    }
}
