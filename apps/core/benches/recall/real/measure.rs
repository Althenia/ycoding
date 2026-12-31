use super::{K, Labelled, Outcome, metrics, query_for, timings};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};
use ycoding_core::resources::recall::{
    candidate::{Method, Query, Retrieval, Semantic as Usage},
    document::{Document, Trust},
    hybrid::{Calibration, Retriever},
    index::Filter,
    markdown,
    router::{self, Intent, Profile, Route},
    semantic::{Health, Semantic},
};

#[derive(Default)]
pub(super) struct Measurements {
    outcomes: Vec<Vec<String>>,
    pub(super) latency: Vec<u128>,
}

impl Measurements {
    pub(super) fn push(&mut self, ids: Vec<String>, micros: u128) {
        self.outcomes.push(ids);
        self.latency.push(micros);
    }

    pub(super) fn quality(&self, queries: &[Labelled]) -> Value {
        metrics::summarize(queries.iter().zip(&self.outcomes))
    }

    pub(super) fn record(&self, queries: &[Labelled], report: &mut Value) -> Outcome<()> {
        if self.outcomes.len() != queries.len() || self.latency.len() != queries.len() {
            return Err("missing observations");
        }
        let mut groups = BTreeMap::<&str, Vec<u128>>::new();
        let mut intents = BTreeMap::<&str, (Vec<_>, Vec<u128>)>::new();
        let mut pairs = Vec::with_capacity(queries.len());
        for ((query, ids), &us) in queries.iter().zip(&self.outcomes).zip(&self.latency) {
            if ids.len() > K || ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id)) {
                return Err("duplicate or excessive ranked results");
            }
            groups.entry(&query.category).or_default().push(us);
            let rows = intents
                .entry(Intent::classify(&query.text).as_str())
                .or_default();
            rows.0.push((query, ids));
            rows.1.push(us);
            let correct = ids.first().map_or_else(
                || query.relevant.is_empty(),
                |id| query.relevant.contains_key(id),
            );
            pairs.push(json!({"correct":correct,"elapsed_us":(report["algorithm"] != "off").then_some(us)}));
        }
        report["pairs"] = json!(pairs);
        report["quality"] = self.quality(queries);
        report["by_intent"] = json!(
            intents
                .into_iter()
                .map(|(name, (cases, times))| {
                    (
                        name,
                        json!({"quality": metrics::summarize(cases.into_iter()),
                "latency": (report["algorithm"] != "off").then(|| timings(&times))}),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        );
        report["latency"] = timings(&self.latency);
        report["latency_by_group"] = json!(
            groups
                .into_iter()
                .map(|(name, samples)| (name, timings(&samples)))
                .collect::<BTreeMap<_, _>>()
        );
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct QueryCosts {
    pub(super) used: usize,
    skipped: usize,
    pub(super) fallbacks: BTreeMap<String, usize>,
    scoring: Vec<u128>,
    compute: Vec<u128>,
    wait: Vec<u128>,
    cache: Vec<u128>,
    repeat: Vec<u128>,
    methods: BTreeMap<&'static str, usize>,
}

impl QueryCosts {
    pub(super) fn observe(
        &mut self,
        model: &Semantic,
        before: Health,
        text: &str,
        used: bool,
    ) -> Outcome<()> {
        let after = model.health();
        let calls = after.query_calls - before.query_calls;
        let hits = after.query_hits - before.query_hits;
        if calls + hits != u64::from(used) || after.query_failures != before.query_failures {
            return Err("query execution disagrees with semantic signals");
        }
        if !used {
            self.skipped += 1;
            return Ok(());
        }
        self.used += 1;
        self.cache.push(u128::from(
            after.query_cache_micros - before.query_cache_micros,
        ));
        if calls > 0 {
            self.compute.push(u128::from(
                after.query_inference_micros - before.query_inference_micros,
            ));
            self.wait.push(u128::from(
                after.query_wait_micros - before.query_wait_micros,
            ));
        }
        let start = Instant::now();
        let cached = model.query_vector(text).ok_or("warm query lookup failed")?;
        self.repeat.push(start.elapsed().as_micros());
        let second = model.health();
        if second.query_calls != after.query_calls
            || second.query_hits != after.query_hits + 1
            || cached.len() != model.profile().dimensions
            || !cached.iter().all(|value| value.is_finite())
        {
            return Err("repeated query was not served by the model-bound cache");
        }
        Ok(())
    }

    fn hybrid(&mut self, result: &Retrieval, eligible: usize) -> Outcome<()> {
        match (result.signals.semantic, result.signals.semantic_coverage) {
            (Usage::NotNeeded, None) if result.signals.query_embedding_micros.is_none() => {}
            (Usage::Used, Some(coverage))
                if coverage.scored_documents == eligible
                    && coverage.eligible_documents == eligible =>
            {
                self.scoring.push(u128::from(coverage.scoring_micros));
            }
            _ => return Err("hybrid inference unavailable or incomplete"),
        }
        for hit in &result.candidates {
            let cosine = hit.contribution(Method::Semantic);
            if hit.contribution(Method::Rrf).is_some()
                && (cosine.is_none() || hit.contribution(Method::Bm25).is_none())
                || cosine.is_some()
                    && (result.signals.semantic != Usage::Used || hit.winning_chunk.is_none())
            {
                return Err("hybrid method attribution lacks candidate evidence");
            }
            *self.methods.entry(hit.method.as_str()).or_default() += 1;
        }
        Ok(())
    }

    pub(super) fn report(&self, model: &Semantic) -> Value {
        let health = model.health();
        json!({
            "used":self.used,"skipped":self.skipped,"fallbacks":self.fallbacks.values().sum::<usize>(),
            "fallback_reasons":self.fallbacks,"methods":self.methods,
            "calls":health.query_calls,"hits":health.query_hits,"misses":health.query_misses,
            "cache_probes":self.repeat.len(),"coalesced":health.query_coalesced,"failures":health.query_failures,
            "inference_us":health.query_inference_micros,"wait_us":health.query_wait_micros,
            "cache_lookup_us":health.query_cache_micros,"lock_wait_us":health.cache.lock_wait_micros,
            "inference":timings(&self.compute),"queue_wait":timings(&self.wait),
            "cache_lookup":timings(&self.cache),"verified_cache_hit":timings(&self.repeat),
            "hybrid_vector_scoring":timings(&self.scoring)
        })
    }
}

#[derive(Default)]
struct Local {
    changes: usize,
    elapsed: Vec<u128>,
    fallback: BTreeMap<&'static str, usize>,
}

impl Local {
    fn rank(
        &mut self,
        intent: Intent,
        query: &str,
        hits: &Retrieval,
        docs: &BTreeMap<&str, &Document>,
    ) -> Outcome<Vec<String>> {
        let start = Instant::now();
        let terms = router::Terms::new(query);
        let mut choices = Vec::new();
        let mut distinct = Vec::new();
        let mut hashes = std::collections::BTreeSet::new();
        let first = hits
            .candidates
            .first()
            .and_then(|c| docs.get(c.id.as_str()));
        for c in &hits.candidates {
            let doc = docs.get(c.id.as_str()).ok_or("unknown reranking source")?;
            if doc.key() != (c.scope, c.kind, c.id.as_str())
                || doc.source.content_hash != c.content_hash
            {
                return Err("reranking source changed");
            }
            if !hashes.insert(&c.content_hash) {
                continue;
            }
            let linked = intent == Intent::Relationship
                && first.is_some_and(|anchor| {
                    anchor.id != doc.id
                        && (anchor.fields.relationships.contains(&doc.id)
                            || doc.fields.relationships.contains(&anchor.id))
                });
            choices.push(terms.evidence(
                c,
                &doc.fields.title,
                linked,
                doc.lifecycle.trust == Trust::Verified,
                markdown::estimate_tokens(&doc.fields.body).max(1),
            ));
            distinct.push(&c.id);
        }
        let submitted = Instant::now();
        let result = router::rerank(
            intent,
            &choices,
            usize::MAX,
            K,
            submitted + router::LOCAL_LIMIT,
        );
        self.elapsed.push(start.elapsed().as_micros());
        match result {
            Ok(order) => {
                if order.len() != choices.len()
                    || order
                        .iter()
                        .copied()
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .ne(0..choices.len())
                    || choices
                        .iter()
                        .enumerate()
                        .any(|(i, c)| c.protected() && order[i] != i)
                {
                    return Err("local reranker changed membership or protected priority");
                }
                self.changes += 1;
                Ok(order
                    .into_iter()
                    .take(K)
                    .map(|i| distinct[i].clone())
                    .collect())
            }
            Err(reason) => {
                *self.fallback.entry(reason.as_str()).or_default() += 1;
                Ok(distinct.into_iter().take(K).cloned().collect())
            }
        }
    }
}

fn precision_control(retriever: &Retriever, request: &Query, old: &Calibration) -> Retrieval {
    retriever.search_calibrated(request, Profile::Scaled, old).0
}

#[cfg(test)]
#[test]
fn precision_changes_calibration_without_changing_the_route() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = root.join("../../docs/okf").canonicalize().unwrap();
    let docs =
        super::document_snapshot(&source, super::Limits::default(), chrono::Utc::now()).unwrap();
    let doc = docs
        .iter()
        .find(|doc| doc.id == "repository-preference")
        .unwrap();
    let retriever = Retriever::open(None, None, Calibration::default());
    super::synchronize(
        &retriever,
        std::slice::from_ref(doc),
        std::time::Duration::from_secs(10),
    )
    .unwrap();
    let file = root.join("benches/recall/real/measure.rs");
    assert!(file.is_file());
    let request = Query {
        text: file
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
        limit: K,
        ..Query::default()
    };
    let (subject, plan) = retriever.search_profile(&request, Profile::Scaled);
    assert_eq!(plan.intent, Intent::Path);
    assert_eq!(plan.route, Route::Hybrid);
    assert_eq!(subject.signals.semantic, Usage::Unavailable);
    assert_eq!(
        retriever.search_profile(&request, Profile::Routed).1.route,
        Route::Lexical
    );
    let old = Calibration {
        cosine_floor: 0.60,
        semantic_confirm_floor: -1.0,
        ..Calibration::default()
    };
    let control = precision_control(&retriever, &request, &old);
    assert_eq!(control.signals.semantic, subject.signals.semantic);
}

pub(super) fn rank(
    algorithm: &str,
    retriever: &Retriever,
    documents: &[Document],
    queries: &[Labelled],
    costs: &mut QueryCosts,
    report: &mut Value,
) -> Outcome<Measurements> {
    let mut rows = Measurements::default();
    let mut baseline = Measurements::default();
    let profile = match algorithm {
        "hybrid-routed" | "hybrid-rerank" => Profile::Routed,
        _ => Profile::Scaled,
    };
    let rerank = algorithm == "hybrid-rerank";
    let docs = documents
        .iter()
        .filter(|_| rerank)
        .map(|d| (d.id.as_str(), d))
        .collect::<BTreeMap<_, _>>();
    let mut local = Local::default();
    let mut routes = BTreeMap::<String, usize>::new();
    let mut thresholds = None;
    let calibration = Calibration::default();
    let old = Calibration {
        cosine_floor: 0.60,
        semantic_confirm_floor: -1.0,
        ..calibration
    };
    for query in queries {
        if algorithm == "bm25" {
            let start = Instant::now();
            let hits = retriever
                .engine()
                .search(&query.text, &Filter::default(), K)
                .bm25;
            rows.push(
                hits.into_iter().map(|hit| hit.id).collect(),
                start.elapsed().as_micros(),
            );
            continue;
        }
        let model = retriever.semantic().ok_or("missing model")?;
        let request = query_for(query, if rerank { router::SHORTLIST } else { K });
        let before = model.health();
        let start = Instant::now();
        let (result, plan) = retriever.search_profile(&request, profile);
        let ids = if rerank {
            local.rank(plan.intent, &query.text, &result, &docs)?
        } else {
            result.candidates.iter().map(|c| c.id.clone()).collect()
        };
        let elapsed = start.elapsed().as_micros();
        if (plan.route == Route::Hybrid) != (result.signals.semantic == Usage::Used)
            || plan.route == Route::Hybrid && plan.scaled != Route::Hybrid
        {
            return Err("route disagrees with observed inference or added a query call");
        }
        thresholds = Some(plan.thresholds);
        *routes
            .entry(format!(
                "{}/{}/{}",
                plan.intent.as_str(),
                plan.scaled.as_str(),
                plan.route.as_str()
            ))
            .or_default() += 1;
        costs.hybrid(&result, retriever.engine().len())?;
        costs.observe(
            model,
            before,
            &query.text,
            result.signals.semantic == Usage::Used,
        )?;
        rows.push(ids, elapsed);
        if algorithm == "precision" {
            let start = Instant::now();
            let prior = precision_control(retriever, &request, &old);
            let elapsed = start.elapsed().as_micros();
            if prior.signals.semantic != result.signals.semantic {
                return Err("calibration control changed inference for the observed query");
            }
            baseline.push(
                prior.candidates.into_iter().map(|c| c.id).collect(),
                elapsed,
            );
        }
    }
    if algorithm != "bm25" {
        let effective = thresholds.ok_or("missing hybrid route measurements")?;
        report["routing"] = json!({
            "revision":profile.revision(), "intent_control_actual":routes,
            "scaled_bm25_floor":effective.bm25_floor, "scaled_lexical_sufficient":effective.lexical_sufficient,
            "promotion":null
        });
        report["calibration"] = json!({
            "cosine_floor":calibration.cosine_floor,"confirmation_floor":calibration.semantic_confirm_floor,
            "bm25_floor_before_scale":calibration.bm25_floor,"lexical_sufficient_before_scale":calibration.lexical_sufficient,
            "rrf_k":calibration.rrf_k,"pool":calibration.pool
        });
    }
    if rerank {
        report["reranking"] = json!({
            "revision":router::LOCAL_REVISION,"max_candidates":router::SHORTLIST,
            "ordering_limit_us":router::LOCAL_LIMIT.as_micros(),"latency_including_features":timings(&local.elapsed),
            "order_changed":local.changes,"kept_order":local.fallback,"promotion":null
        });
    }
    if algorithm == "precision" {
        report["calibration_control"] = json!({
            "cosine_floor":old.cosine_floor,"confirmation_floor":old.semantic_confirm_floor,
            "quality":baseline.quality(queries),"warm_latency":timings(&baseline.latency),"promotion":null
        });
    }
    Ok(rows)
}
