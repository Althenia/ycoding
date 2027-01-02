use super::{K, Labelled, Measurements, Outcome, QueryCosts, metrics, timings};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};
use ycoding_core::resources::recall::{
    hybrid::{Calibration, Retriever},
    index::{Filter, Meta},
    semantic::{SearchIndex, SearchMode, SearchResult, Semantic},
    vectors::Snapshot,
};

struct Index {
    mode: SearchMode,
    index: SearchIndex,
    build_us: u128,
    query: Measurements,
    scoring: Vec<u128>,
    fallback: BTreeMap<String, usize>,
    rescored: usize,
    returned: usize,
    possible: usize,
    matched: usize,
    identical: usize,
}

impl Index {
    fn build(model: &Semantic, owner: u64, mode: SearchMode) -> Outcome<Self> {
        let started = Instant::now();
        let index = model
            .prepare_search(owner, mode)
            .map_err(|_| "vector projection unavailable")?;
        let build_us = started.elapsed().as_micros();
        if index.is_empty()
            || index.len() != model.cache().len()
            || index.generation() != model.coverage(owner).generation
        {
            return Err("incorrect search projection membership");
        }
        Ok(Self {
            mode,
            index,
            build_us,
            query: Measurements::default(),
            scoring: Vec::new(),
            fallback: BTreeMap::new(),
            rescored: 0,
            returned: 0,
            possible: 0,
            matched: 0,
            identical: 0,
        })
    }

    fn record(
        &mut self,
        result: &SearchResult,
        exact: &SearchResult,
        keys: &BTreeMap<String, Meta>,
        query_us: u128,
        floor: f32,
    ) -> Outcome<()> {
        if let Some(reason) = result.fallback {
            if result.used != SearchMode::Exact
                || self.mode == SearchMode::Exact
                || result.hits != exact.hits
            {
                return Err("invalid exhaustive fallback");
            }
            *self.fallback.entry(format!("{reason:?}")).or_default() += 1;
        } else {
            if result.used != self.mode {
                return Err("requested vector algorithm did not execute");
            }
            self.scoring.push(u128::from(result.scoring_micros));
            self.rescored += result.examined;
            self.returned += result.hits.len();
            if self.mode != SearchMode::Exact {
                self.possible += exact.hits.len();
                self.matched += result
                    .hits
                    .iter()
                    .filter(|hit| exact.hits.iter().any(|reference| reference.0 == hit.0))
                    .count();
                self.identical += usize::from(exact.hits == result.hits);
            }
        }
        let ids = result
            .hits
            .iter()
            .filter(|hit| hit.2 >= floor)
            .map(|hit| keys[&hit.0].id.clone())
            .collect();
        self.query
            .push(ids, query_us + u128::from(result.scoring_micros));
        Ok(())
    }

    fn report(&self, queries: &[Labelled], oracle: &Index) -> Outcome<Value> {
        if self.scoring.is_empty() {
            return Err("all vector searches fell back; requested algorithm unmeasured");
        }
        let micros = self.scoring.iter().sum::<u128>();
        let exhaustive = self.mode == SearchMode::Exact;
        Ok(json!({
            "algorithm":format!("{:?}",self.mode), "build_us":self.build_us,"bytes":self.index.bytes(),
            "chunks":self.index.len(),"generation":self.index.generation(),"used":self.scoring.len(),
            "fallbacks":self.fallback,"scoring":timings(&self.scoring),
            "exhaustive_scoring":timings(&oracle.scoring),"exhaustive_build_us":oracle.build_us,"exhaustive_bytes":oracle.index.bytes(),
            "scoring_queries_per_second":(micros!=0).then_some(self.scoring.len() as f64 * 1_000_000.0 / micros as f64),
            "full_precision_scores":self.rescored,"verified_winning_passages":self.returned,
            "matched":self.matched,"possible":self.possible,
            "recall_at_5":(self.possible!=0).then_some(self.matched as f64/self.possible as f64),
            "identical_order_and_scores":(!exhaustive).then_some(self.identical),
            "identical_wilson_95":(!exhaustive).then(|| metrics::wilson(self.identical, self.scoring.len())),
            "quality_including_fallbacks":self.query.quality(queries)
        }))
    }
}

fn verify(
    result: &SearchResult,
    query: &[f32],
    cache: &Snapshot,
    keys: &BTreeMap<String, Meta>,
) -> Outcome<()> {
    if result.hits.len() != K.min(keys.len()) || result.examined < result.hits.len() {
        return Err("incomplete vector results");
    }
    let mut seen = BTreeSet::new();
    for (id, chunk, score) in &result.hits {
        let metadata = keys.get(id).ok_or("out-of-scope search result")?;
        if !seen.insert(id)
            || !score.is_finite()
            || cache.best_passage(query, &metadata.hash, &metadata.chunk_hashes)
                != Some((chunk.as_str(), *score))
        {
            return Err("winning passage or exact rescore differs from production");
        }
    }
    if result.hits.windows(2).any(|pair| {
        pair[0]
            .2
            .total_cmp(&pair[1].2)
            .then_with(|| pair[1].0.cmp(&pair[0].0))
            .is_lt()
    }) {
        return Err("nondeterministic vector ordering");
    }
    Ok(())
}

pub(super) fn run(
    algorithm: &str,
    retriever: &Retriever,
    queries: &[Labelled],
    costs: &mut QueryCosts,
    report: &mut Value,
) -> Outcome<Measurements> {
    let model = retriever
        .semantic()
        .ok_or("vector algorithm requires a model")?;
    let owner = retriever.owner_id();
    let keys = retriever
        .engine()
        .metas()
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let exact_rows = keys
        .values()
        .map(|m| m.chunk_hashes.iter().collect::<BTreeSet<_>>().len())
        .sum::<usize>();
    let mut exact = Index::build(model, owner, SearchMode::Exact)?;
    let modes: &[(SearchMode, &str)] = match algorithm {
        "scale" => &[
            (SearchMode::Hnsw, "hnsw"),
            (SearchMode::Quantized, "quantized"),
        ],
        "hnsw" => &[(SearchMode::Hnsw, "hnsw")],
        "quantized" => &[(SearchMode::Quantized, "quantized")],
        "bge" | "dense" | "exact" => &[],
        _ => return Err("unsupported vector algorithm"),
    };
    let mut alternatives = modes
        .iter()
        .map(|&(mode, name)| Ok((name, Index::build(model, owner, mode)?)))
        .collect::<Outcome<Vec<_>>>()?;
    let cache = model.cache().snapshot();
    let floor = if matches!(algorithm, "dense" | "bge") {
        Calibration::default().cosine_floor
    } else {
        -1.0
    };
    let mut lexical = Measurements::default();
    for (position, item) in queries.iter().enumerate() {
        if algorithm == "scale" {
            let started = Instant::now();
            let lexical_hits = retriever.engine().search(&item.text, &Filter::default(), K);
            lexical.push(
                lexical_hits.bm25.into_iter().map(|hit| hit.id).collect(),
                started.elapsed().as_micros(),
            );
        }
        let before = model.health();
        let started = Instant::now();
        let query = model
            .query_vector(&item.text)
            .ok_or("missing query embedding")?;
        let query_us = started.elapsed().as_micros();
        costs.observe(model, before, &item.text, true)?;
        let search = |index: &Index| {
            index
                .index
                .search(&query, keys.keys().map(String::as_str), K)
        };
        let mut rows = Vec::new();
        let mut reference = None;
        let count = alternatives.len() + 1;
        for offset in 0..count {
            match (position + offset) % count {
                0 => reference = Some(search(&exact)),
                index => rows.push((index - 1, search(&alternatives[index - 1].1))),
            }
        }
        let reference = reference.ok_or("missing exact reference")?;
        verify(&reference, &query, &cache, &keys)?;
        if reference.examined != exact_rows {
            return Err("exhaustive path skipped eligible passage scores");
        }
        exact.record(&reference, &reference, &keys, query_us, floor)?;
        for (position, row) in rows {
            verify(&row, &query, &cache, &keys)?;
            alternatives[position]
                .1
                .record(&row, &reference, &keys, query_us, floor)?;
        }
    }
    report["cosine_floor"] = json!(floor);
    report["latency_basis"] = json!(
        "query vector lookup plus native scoring; excludes paired oracle, validation and cache probe"
    );
    report["packed_matrix_bytes"] = json!(model.cache().health().packed_bytes);
    if algorithm == "scale" {
        report["scale"] = json!({
            "documents":keys.len(),"unique_chunks":exact.index.len(),"replicated_documents":0,
            "lexical":{"latency":timings(&lexical.latency),"quality":lexical.quality(queries)},
            "exact":exact.report(queries,&exact)?,"crossover":null,"default_change":null,
        });
        for (name, alternative) in alternatives {
            report["scale"][name] = alternative.report(queries, &exact)?;
        }
        report["primary"] = json!("exact");
    } else if let Some((_, alternative)) = alternatives.pop() {
        report["vector_index"] = alternative.report(queries, &exact)?;
        costs.fallbacks = alternative.fallback;
        return Ok(alternative.query);
    }
    report["vector_index"] = exact.report(queries, &exact)?;
    Ok(exact.query)
}
