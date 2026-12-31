#[path = "recall/auto.rs"]
mod auto;
#[path = "recall/compare.rs"]
mod compare;
#[path = "recall/corpus.rs"]
mod corpus;
#[path = "recall/delivery.rs"]
mod delivery;
#[path = "recall/eligibility.rs"]
mod eligibility;
#[path = "recall/events.rs"]
mod events;
#[path = "recall/exchange.rs"]
pub(crate) mod exchange;
#[path = "recall/memory_set.rs"]
mod memory_set;
#[path = "recall/metrics.rs"]
mod metrics;
#[path = "../tests/policy_fixture.rs"]
mod policy_fixture;
#[path = "recall/real.rs"]
pub(crate) mod real;

use corpus::{Corpus, Query as Labelled};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_core::resources::recall::{
    candidate::{Method, Query},
    document::{Activation, Document, Fields, Kind, Lifecycle, Scope, Source},
    hybrid::{Calibration, Retriever},
    index::{Entry, Publication},
    semantic::{Config, Semantic, Status},
};

struct Scratch(PathBuf);

fn scratch(parent: &Path, variant: &str) -> std::io::Result<Scratch> {
    let path =
        fs::canonicalize(parent)?.join(format!("cue-recall-{variant}-{}", std::process::id()));
    fs::create_dir(&path)?;
    Ok(Scratch(path))
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn digest(text: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, text.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn documents(corpus: &Corpus) -> Vec<Document> {
    let concepts = corpus.concepts.iter().map(|c| {
        let hash = digest(&format!("{}{}{}{}", c.id, c.title, c.description, c.body));
        (
            Kind::Concept,
            c.id.clone(),
            Fields {
                title: c.title.clone(),
                description: c.description.clone(),
                body: c.body.clone(),
                tags: c.tags.clone(),
                identifiers: c.identifiers.clone(),
                ..Fields::default()
            },
            None,
            hash,
        )
    });
    let skills = corpus.skills.iter().map(|s| {
        let hash = digest(&format!("{}{}{}", s.id, s.description, s.keywords));
        (
            Kind::Skill,
            s.id.clone(),
            Fields {
                title: s.name.clone(),
                description: s.description.clone(),
                keywords: s.keywords.split(',').map(|k| k.trim().to_owned()).collect(),
                ..Fields::default()
            },
            Some(if s.auto {
                Activation::Auto
            } else {
                Activation::Manual
            }),
            hash,
        )
    });
    concepts
        .chain(skills)
        .map(|(kind, id, fields, activation, hash)| Document {
            source: Source {
                path: format!("{id}.md"),
                revision: "1".into(),
                content_hash: hash,
            },
            id,
            kind,
            scope: Scope::Knowledge,
            fields,
            lifecycle: Lifecycle {
                activation,
                ..Lifecycle::default()
            },
        })
        .collect()
}

fn manifest(docs: &[Document]) -> Vec<Entry> {
    docs.iter()
        .map(|d| Entry {
            scope: d.scope,
            kind: d.kind,
            id: d.id.clone(),
            hash: d.source.content_hash.clone(),
        })
        .collect()
}

fn sync(retriever: &Retriever, docs: &[Document]) -> u128 {
    synchronize(retriever, docs, Duration::from_secs(600))
        .expect("benchmark indexing")
        .1
}

fn synchronize(
    retriever: &Retriever,
    docs: &[Document],
    limit: Duration,
) -> Result<(Publication, u128), &'static str> {
    let started = Instant::now();
    let by_key: std::collections::HashMap<_, _> = docs.iter().map(|d| (d.key(), d)).collect();
    if by_key.len() != docs.len() {
        return Err("duplicate scoped document");
    }
    let publication = retriever
        .sync(
            &manifest(docs),
            |entry| {
                by_key
                    .get(&(entry.scope, entry.kind, entry.id.as_str()))
                    .copied()
                    .cloned()
            },
            started + limit,
        )
        .map_err(|_| "index synchronization failed")?;
    Ok((publication, started.elapsed().as_micros()))
}

fn query_for(item: &Labelled, limit: usize) -> Query {
    Query {
        text: item.text.clone(),
        kinds: vec![if item.skill {
            Kind::Skill
        } else {
            Kind::Concept
        }],
        implicit: item.skill,
        limit,
        ..Query::default()
    }
}

fn ids(retriever: &Retriever, item: &Labelled) -> Vec<String> {
    retriever
        .search(&query_for(item, 10))
        .candidates
        .into_iter()
        .map(|c| c.id)
        .collect()
}

fn wait_ready(semantic: &Semantic, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        match semantic.status() {
            Status::Ready => return true,
            Status::Failed => return false,
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    false
}

fn wait_embedded(semantic: &Semantic, limit: Duration) {
    let deadline = Instant::now() + limit;
    while semantic.pending() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn estimated_candidate_tokens<'a>(
    corpus: &Corpus,
    ids: impl Iterator<Item = &'a String>,
    skill: bool,
) -> usize {
    ids.map(|id| {
        if skill {
            corpus
                .skills
                .iter()
                .find(|s| &s.id == id)
                .map_or(0, |s| s.description.len() + s.name.len())
        } else {
            corpus
                .concepts
                .iter()
                .find(|c| &c.id == id)
                .map_or(0, |c| c.title.len() + c.body.len())
        }
    })
    .sum::<usize>()
    .div_ceil(4)
}

type Views = (Vec<String>, Vec<String>);

struct Run<'a> {
    corpus: &'a Corpus,
    results: Vec<Views>,
}

impl Run<'_> {
    fn report(&self) -> Value {
        let rows = |pick: fn(&Views) -> &Vec<String>| {
            metrics::summarize(
                self.corpus
                    .queries
                    .iter()
                    .zip(self.results.iter().map(pick)),
            )
        };
        const TOKEN_SAMPLE: usize = 3;
        let (mut tokens, mut irrelevant_tokens) = (0, 0);
        for (query, (_, auto)) in self.corpus.queries.iter().zip(&self.results) {
            let top = auto.iter().take(TOKEN_SAMPLE);
            tokens += estimated_candidate_tokens(self.corpus, top.clone(), query.skill);
            irrelevant_tokens += estimated_candidate_tokens(
                self.corpus,
                top.filter(|id| !query.relevant.contains_key(*id)),
                query.skill,
            );
        }
        json!({
            "ranked": rows(|r| &r.0),
            "auto": rows(|r| &r.1),
            "candidate_token_proxy": {
                "top_k": TOKEN_SAMPLE,
                "estimated_tokens": tokens,
                "estimated_irrelevant_tokens": irrelevant_tokens,
            },
        })
    }
}

fn ranked_calibration() -> Calibration {
    Calibration {
        bm25_floor: 0.0,
        cosine_floor: -1.0,
        lexical_sufficient: f64::MAX,
        ..Calibration::default()
    }
}

fn passes(
    corpus: &Corpus,
    mut search: impl FnMut(&Labelled) -> Vec<String>,
) -> (Vec<u128>, u128, u128) {
    let mut samples = Vec::new();
    let first = Instant::now();
    let mut first_query = 0;
    for (index, item) in corpus.queries.iter().enumerate() {
        let started = Instant::now();
        search(item);
        if index == 0 {
            first_query = started.elapsed().as_micros();
        }
    }
    let cold = first.elapsed().as_micros();
    for _ in 0..5 {
        for item in &corpus.queries {
            let started = Instant::now();
            search(item);
            samples.push(started.elapsed().as_micros());
        }
    }
    samples.sort_unstable();
    (samples, cold, first_query)
}

fn latency(samples: &[u128]) -> Value {
    json!({
        "samples": samples.len(),
        "p50_us": eligibility::percentile(samples, 50),
        "p95_us": eligibility::percentile(samples, 95),
        "p99_us": eligibility::percentile(samples, 99),
    })
}

fn semantic_for(root: &Path, models: &Path) -> Arc<Semantic> {
    Semantic::new(Config::new(
        models.to_owned(),
        Some(root.join("vectors.bin")),
    ))
}

fn dump(corpus: &Corpus, ranked: &Retriever) -> Value {
    Value::Array(
        corpus
            .queries
            .iter()
            .map(|q| {
                let result = ranked.search(&query_for(q, 50));
                json!({
                    "id": q.id, "skill": q.skill, "category": q.category, "holdout": q.holdout,
                    "relevant": q.relevant, "terms": result.signals.query_terms,
                    "matched": result.signals.matched_terms, "top_bm25": result.signals.top_bm25,
                    "second_bm25": result.signals.second_bm25,
                    "candidates": result.candidates.iter().map(|c| json!({
                        "id": c.id, "method": c.method.as_str(),
                        "bm25": c.score(Method::Bm25).map(|s| s.score),
                        "cosine": c.score(Method::Semantic).map(|s| s.score),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn variant_bm25(corpus: &Corpus, root: &Path) -> Value {
    let docs = documents(corpus);
    let index = root.join("bm25");
    let auto = Retriever::open(Some(index.clone()), None, Calibration::default());
    let build_us = sync(&auto, &docs);
    let ranked = Retriever::open(Some(index.clone()), None, ranked_calibration());
    let reopen_us = sync(
        &Retriever::open(Some(index.clone()), None, Calibration::default()),
        &docs,
    );
    let (samples, cold, first_query) = passes(corpus, |q| ids(&auto, q));
    let results: Vec<_> = corpus
        .queries
        .iter()
        .map(|q| (ids(&ranked, q), ids(&auto, q)))
        .collect();
    let input_bytes: usize = docs
        .iter()
        .map(|d| d.fields.title.len() + d.fields.description.len() + d.fields.body.len())
        .sum();
    let secs = (build_us as f64 / 1_000_000.0).max(1e-6);
    json!({
        "variant": "bm25", "index_build_us": build_us, "reopen_sync_us": reopen_us,
        "indexing_docs_per_sec": (docs.len() as f64 / secs).round(),
        "indexing_mb_per_sec": ((input_bytes as f64 / (1024.0 * 1024.0)) / secs * 100.0).round() / 100.0,
        "first_query_us": first_query, "first_pass_us": cold,
        "latency": latency(&samples), "index_disk_bytes": metrics::directory_bytes(&index),
        "quality": Run { corpus, results }.report(), "dump": dump(corpus, &ranked),
    })
}

fn dense(semantic: &Semantic, retriever: &Retriever, item: &Labelled, floor: f32) -> Vec<String> {
    let vector = semantic
        .query_vector(&item.text)
        .expect("dense query inference failed");
    let kind = if item.skill {
        Kind::Skill
    } else {
        Kind::Concept
    };
    let candidates = retriever.engine().metas();
    let eligible = candidates
        .iter()
        .filter(|(_, m)| m.kind == kind && !(item.skill && m.manual))
        .map(|(key, meta)| {
            (
                key.as_str(),
                meta.hash.as_str(),
                meta.chunk_hashes.as_slice(),
            )
        });
    let (scores, expected) = semantic.score_chunks(&vector, eligible);
    assert_eq!(
        scores.len(),
        expected,
        "dense result omitted eligible documents"
    );
    let mut ranked: Vec<_> = candidates
        .iter()
        .filter_map(|(key, meta)| {
            let score = *scores.get(key)?;
            (score >= floor).then_some((key, &meta.id, score))
        })
        .collect();
    ranked.sort_unstable_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(b.0)));
    ranked
        .into_iter()
        .take(10)
        .map(|(_, id, _)| id.clone())
        .collect()
}

fn embedding_keys(document: &Document) -> Vec<String> {
    ycoding_core::resources::recall::semantic::embedding_chunks(document)
        .into_iter()
        .map(|(hash, _)| hash)
        .collect()
}

#[cfg(test)]
#[test]
fn benchmark_uses_the_same_passage_keys_as_the_index() {
    use std::collections::BTreeSet;
    use ycoding_core::resources::recall::semantic::embedding_chunks;

    let docs = documents(&corpus::load());
    let retriever = Retriever::open(None, None, Calibration::default());
    sync(&retriever, &docs);
    let metadata = retriever.engine().metas();
    assert_eq!(metadata.len(), docs.len());
    let mut expected = BTreeSet::new();
    let mut observed = BTreeSet::new();
    let mut divergent = 0;
    for doc in &docs {
        let chunks: Vec<_> = embedding_chunks(doc)
            .into_iter()
            .map(|(hash, _)| hash)
            .collect();
        let indexed = metadata
            .iter()
            .find(|(_, m)| m.kind == doc.kind && m.id == doc.id)
            .unwrap();
        assert_eq!(chunks, indexed.1.chunk_hashes);
        assert!(!chunks.is_empty());
        let requested = embedding_keys(doc);
        divergent += usize::from(requested != chunks);
        expected.extend(chunks);
        observed.extend(requested);
    }
    eprintln!(
        "documents={}, unique_chunks={}, matched_keys={}, divergent={divergent}",
        docs.len(),
        expected.len(),
        observed.intersection(&expected).count()
    );
    assert_eq!(
        divergent, 0,
        "benchmark bypasses the production passage keys"
    );
    assert_eq!(expected, observed);
}

fn prepared_semantic(
    corpus: &Corpus,
    root: &Path,
    models: &Path,
) -> (Arc<Semantic>, Retriever, Value) {
    let docs = documents(corpus);
    let semantic = semantic_for(root, models);
    let started = Instant::now();
    semantic.warm();
    let ready = wait_ready(&semantic, Duration::from_secs(900));
    let load_ms = started.elapsed().as_millis();
    assert!(ready, "embedding model unavailable");
    let retriever = Retriever::open(
        Some(root.join("hybrid")),
        Some(semantic.clone()),
        Calibration::default(),
    );
    let sync_started = Instant::now();
    let build_us = sync(&retriever, &docs);
    let embed_started = Instant::now();
    wait_embedded(&semantic, Duration::from_secs(900));
    let embedding_wait_ms = embed_started.elapsed().as_millis();
    let sync_to_embeddings_ready_ms = sync_started.elapsed().as_millis();
    let keys: Vec<_> = docs.iter().map(embedding_keys).collect();
    let chunks: std::collections::BTreeSet<_> = keys.iter().flatten().collect();
    let coverage = |model: &Semantic| {
        let complete = keys
            .iter()
            .filter(|group| {
                !group.is_empty() && group.iter().all(|hash| model.cache().contains(hash))
            })
            .count();
        let cached = chunks
            .iter()
            .filter(|hash| model.cache().contains(hash))
            .count();
        (complete, cached)
    };
    let (complete, cached) = coverage(&semantic);
    assert_eq!(semantic.pending(), 0, "embedding jobs still pending");
    assert_eq!(cached, chunks.len(), "missing production passage vectors");
    assert_eq!(complete, docs.len(), "incomplete document coverage");
    semantic.cache().persist().expect("persist vector cache");
    let reopened = semantic_for(root, models);
    assert_eq!(
        coverage(&reopened),
        (complete, cached),
        "persisted passage coverage drift"
    );
    let (model, revision) = semantic.model();
    let info = json!({
        "provision_and_load_ms": load_ms, "lexical_sync_us": build_us,
        "document_embedding_ms": embedding_wait_ms,
        "document_embedding_ms_basis": "wait after lexical sync; excludes overlapping embedding work",
        "embedding_wait_after_sync_ms": embedding_wait_ms, "sync_to_embeddings_ready_ms": sync_to_embeddings_ready_ms,
        "documents_embedded": complete, "unique_chunks": chunks.len(), "cached_chunks": cached,
        "reopened_chunks": cached, "model":model, "model_revision":revision, "vector_cache_bytes": fs::metadata(root.join("vectors.bin")).expect("vector cache metadata").len(),
    });
    (semantic, retriever, info)
}

fn query_embedding_latency(corpus: &Corpus, semantic: &Semantic) -> Value {
    let mut query_us: Vec<u128> = corpus
        .queries
        .iter()
        .map(|q| {
            let t = Instant::now();
            semantic.query_vector(&q.text).unwrap();
            t.elapsed().as_micros()
        })
        .collect();
    query_us.sort_unstable();
    latency(&query_us)
}

fn variant_bge(corpus: &Corpus, root: &Path, models: &Path) -> Value {
    let (semantic, retriever, mut overhead) = prepared_semantic(corpus, root, models);
    let floor = Calibration::default().cosine_floor;
    let (samples, cold, first_query) = passes(corpus, |q| dense(&semantic, &retriever, q, floor));
    overhead["query_embedding"] = query_embedding_latency(corpus, &semantic);
    let results: Vec<_> = corpus
        .queries
        .iter()
        .map(|q| {
            (
                dense(&semantic, &retriever, q, -1.0),
                dense(&semantic, &retriever, q, floor),
            )
        })
        .collect();
    json!({"variant": "bge", "overhead": overhead, "first_query_us": first_query, "first_pass_us": cold, "latency": latency(&samples),
           "quality": Run { corpus, results }.report()})
}

fn variant_hybrid(corpus: &Corpus, root: &Path, models: &Path) -> Value {
    let (semantic, auto, mut overhead) = prepared_semantic(corpus, root, models);
    let ranked = Retriever::open(
        Some(root.join("hybrid")),
        Some(semantic.clone()),
        ranked_calibration(),
    );
    sync(&ranked, &documents(corpus));
    let (samples, cold, first_query) = passes(corpus, |q| ids(&auto, q));
    overhead["query_embedding"] = query_embedding_latency(corpus, &semantic);
    let results: Vec<_> = corpus
        .queries
        .iter()
        .map(|q| (ids(&ranked, q), ids(&auto, q)))
        .collect();
    let skipped = corpus
        .queries
        .iter()
        .filter(|q| {
            auto.search(&query_for(q, 10)).signals.semantic
                == ycoding_core::resources::recall::candidate::Semantic::NotNeeded
        })
        .count();
    json!({"variant": "hybrid", "overhead": overhead, "queries_without_inference": [skipped, corpus.queries.len()],
           "first_query_us": first_query, "first_pass_us": cold, "latency": latency(&samples),
           "index_disk_bytes": metrics::directory_bytes(&root.join("hybrid")),
           "quality": Run { corpus, results }.report(), "dump": dump(corpus, &ranked)})
}

fn variant_scale(root: &Path, count: usize) -> Value {
    let corpus = corpus::load();
    let sentences: Vec<String> = corpus
        .concepts
        .iter()
        .flat_map(|c| c.body.split(". ").map(str::to_owned).collect::<Vec<_>>())
        .collect();
    let mut seed = 0x2545F491u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    let docs: Vec<Document> = (0..count)
        .map(|i| {
            let mut body = String::new();
            while body.len() < 8_000 {
                body.push_str(&sentences[next() % sentences.len()]);
                body.push_str(". ");
            }
            let id = format!("scale/doc-{i:05}");
            Document {
                source: Source {
                    path: format!("{id}.md"),
                    revision: "1".into(),
                    content_hash: digest(&body),
                },
                id,
                kind: Kind::Concept,
                scope: Scope::Knowledge,
                fields: Fields {
                    title: format!("note {i}"),
                    body,
                    ..Fields::default()
                },
                lifecycle: Lifecycle::default(),
            }
        })
        .collect();
    let index = root.join("scale");
    let retriever = Retriever::open(Some(index.clone()), None, Calibration::default());
    let build_us = sync(&retriever, &docs);
    let disk = metrics::directory_bytes(&index);
    let queries: Vec<String> = (0..100)
        .map(|_| {
            let s = &sentences[next() % sentences.len()];
            s.split_whitespace().take(5).collect::<Vec<_>>().join(" ")
        })
        .collect();
    let mut samples: Vec<u128> = queries
        .iter()
        .map(|q| {
            let t = Instant::now();
            retriever.search(&Query {
                text: q.clone(),
                limit: 5,
                ..Query::default()
            });
            t.elapsed().as_micros()
        })
        .collect();
    samples.sort_unstable();
    let mut changed = docs.clone();
    changed[0].fields.body.push_str(" additional note");
    changed[0].source.content_hash = digest(&changed[0].fields.body);
    let update_us = sync(&retriever, &changed);
    let reopened = Retriever::open(Some(index), None, Calibration::default());
    let reopen_us = sync(&reopened, &changed);
    json!({"variant": "scale", "documents": count, "input_bytes": docs.iter().map(|d| d.fields.body.len()).sum::<usize>(),
           "index_build_us": build_us, "index_disk_bytes": disk, "query_latency": latency(&samples),
           "single_document_update_us": update_us, "cold_reopen_sync_us": reopen_us})
}

pub(crate) fn variant_precision(root: &Path) -> Value {
    use std::collections::BTreeMap;
    use ycoding_core::resources::recall::{
        document::Status as DocStatus,
        provision::DIMENSIONS,
        semantic::{Embedder, QUERY_INSTRUCTION},
    };

    fn unit(angles: &[(usize, f32)]) -> Vec<f32> {
        let mut v = vec![0.0f32; DIMENSIONS];
        for &(i, w) in angles {
            v[i % DIMENSIONS] += w;
        }
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if n > 0.0 {
            v.iter_mut().for_each(|x| *x /= n);
        }
        v
    }

    struct PrecisionEmbedder;
    impl Embedder for PrecisionEmbedder {
        fn embed(
            &mut self,
            texts: &[String],
        ) -> Result<Vec<Vec<f32>>, ycoding_core::resources::recall::error::Error> {
            let map = |t: &str| -> Vec<f32> {
                let l = t.to_ascii_lowercase();
                if l.contains("prompt-cache")
                    || l.contains("prefix stability")
                    || l.contains("stable cache prefix")
                    || l.contains("avoid re-sending unchanged system instructions")
                {
                    unit(&[(0, 1.0)])
                } else if l.contains("ycoding_retry_budget")
                    || l.contains("strict retry cap")
                    || l.contains("transient backoff ceiling")
                {
                    unit(&[(1, 1.0)])
                } else if l.contains("oauth refresh")
                    || l.contains("rotating refresh tokens")
                    || l.contains("expired access credential renewal")
                {
                    unit(&[(2, 1.0)])
                } else if l.contains("java and spring boot")
                    || l.contains("spring boot")
                    || l.contains("junit")
                {
                    unit(&[(3, 0.90), (7, 0.4359)])
                } else if l.contains("delegate to subagents") || l.contains("member sessions") {
                    unit(&[(3, 0.64), (4, 0.7684)])
                } else if l.contains("borderline unrelated") || l.contains("cooking pasta") {
                    unit(&[(0, 0.65), (5, 0.7599)])
                } else if l.contains("hardware canary") {
                    unit(&[(6, 0.97), (0, 0.2431)])
                } else if l.contains("other_project_key") || l.contains("isolated project") {
                    unit(&[(9, 1.0)])
                } else if t.starts_with(QUERY_INSTRUCTION) {
                    unit(&[(10, 1.0)])
                } else {
                    unit(&[(8, 1.0)])
                }
            };
            Ok(texts
                .iter()
                .map(|t| map(t.strip_prefix(QUERY_INSTRUCTION).unwrap_or(t)))
                .collect())
        }
    }

    let make_doc = |kind: Kind,
                    scope: Scope,
                    id: &str,
                    title: &str,
                    desc: &str,
                    body: &str,
                    keywords: &[&str],
                    identifiers: &[&str],
                    status: DocStatus,
                    superseded: Option<&str>| {
        Document {
            id: id.into(),
            kind,
            scope,
            source: Source {
                path: format!("{id}.md"),
                revision: "1".into(),
                content_hash: digest(&format!("{id}\0{title}\0{desc}\0{body}")),
            },
            fields: Fields {
                title: title.into(),
                description: desc.into(),
                body: body.into(),
                keywords: keywords.iter().map(|s| (*s).into()).collect(),
                identifiers: identifiers.iter().map(|s| (*s).into()).collect(),
                ..Fields::default()
            },
            lifecycle: Lifecycle {
                status,
                superseded_by: superseded.map(str::to_owned),
                activation: (kind == Kind::Skill).then_some(Activation::Auto),
                ..Lifecycle::default()
            },
        }
    };

    let long_md = format!(
        "# Runtime Guide\n\n## Overview\n\n{}\n\n## Retry Caps\n\n```toml\n# comment not heading\nYCODING_RETRY_BUDGET = 3\n```\n\nSet `YCODING_RETRY_BUDGET` to bound transient backoff ceiling.\n",
        "General local orchestration background details without retry caps. ".repeat(45)
    );
    let docs = vec![
        make_doc(
            Kind::Concept,
            Scope::Workspace,
            "runtime/prompt-cache",
            "Prompt cache prefix stability",
            "Keep tools and system prompts canonical across turns.",
            "# Prompt Cache\n\n## Prefix Stability\n\nKeep canonical tools and pinned system instructions stable so providers reuse the cached prefix.",
            &["prompt-cache", "prefix stability"],
            &["session-prompt-cache/v2"],
            DocStatus::Active,
            None,
        ),
        make_doc(
            Kind::Concept,
            Scope::Workspace,
            "runtime/prompt-cache-dup",
            "Prompt cache prefix stability",
            "Keep tools and system prompts canonical across turns.",
            "# Prompt Cache\n\n## Prefix Stability\n\nKeep canonical tools and pinned system instructions stable so providers reuse the cached prefix.",
            &["prompt-cache", "prefix stability"],
            &["session-prompt-cache/v2"],
            DocStatus::Active,
            None,
        ),
        make_doc(
            Kind::Concept,
            Scope::Workspace,
            "runtime/long-config",
            "Long Runtime Config",
            "Multi-section runtime guide.",
            &long_md,
            &["retry budget"],
            &["YCODING_RETRY_BUDGET"],
            DocStatus::Active,
            None,
        ),
        make_doc(
            Kind::Concept,
            Scope::Workspace,
            "auth/oauth-current",
            "OAuth Refresh Policy",
            "Current OAuth refresh rules.",
            "# OAuth\n\nOAuth refresh rotates refresh tokens on every renewal.",
            &["oauth refresh"],
            &["OAUTH_REFRESH_TTL"],
            DocStatus::Active,
            None,
        ),
        make_doc(
            Kind::Concept,
            Scope::Workspace,
            "auth/oauth-legacy",
            "OAuth Refresh Policy",
            "Deprecated OAuth refresh rules.",
            "# OAuth\n\nOAuth refresh uses static tokens.",
            &["oauth refresh"],
            &[],
            DocStatus::Deprecated,
            Some("auth/oauth-current"),
        ),
        make_doc(
            Kind::Concept,
            Scope::Project,
            "other-project/secret-note",
            "Other Project Secret",
            "Project-scoped only.",
            "# Secret\n\nIsolated project token policy.",
            &["isolated project"],
            &["OTHER_PROJECT_KEY"],
            DocStatus::Active,
            None,
        ),
        make_doc(
            Kind::Concept,
            Scope::Workspace,
            "hardware/canary-trap",
            "Hardware canary board",
            "Hardware canary deployment.",
            "Hardware canary board prefix stability test fixture.",
            &[],
            &[],
            DocStatus::Active,
            None,
        ),
        make_doc(
            Kind::Skill,
            Scope::Workspace,
            "java-developer",
            "java-developer",
            "Implement, fix, test or review Java and Spring Boot services: JUnit 5 and Spring slice tests. Use when touching pom.xml or Java source. Not for Kotlin code (kotlin-developer) or SQL tuning (sql-best-practices).",
            "",
            &["java", "spring boot", "junit 5", "maven"],
            &[],
            DocStatus::Active,
            None,
        ),
    ];

    struct Case {
        id: &'static str,
        category: &'static str,
        holdout: bool,
        skill: bool,
        scope: Scope,
        now: Option<i64>,
        text: &'static str,
        relevant: &'static [&'static str],
    }

    let cases = [
        Case {
            id: "p01",
            category: "exact-keyword",
            holdout: false,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "prompt-cache prefix stability",
            relevant: &["runtime/prompt-cache"],
        },
        Case {
            id: "p02",
            category: "identifier",
            holdout: false,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "YCODING_RETRY_BUDGET",
            relevant: &["runtime/long-config"],
        },
        Case {
            id: "p03",
            category: "semantic-paraphrase",
            holdout: false,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "avoid re-sending unchanged system instructions",
            relevant: &["runtime/prompt-cache"],
        },
        Case {
            id: "p04",
            category: "long-code-markdown",
            holdout: false,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "strict retry cap",
            relevant: &["runtime/long-config"],
        },
        Case {
            id: "p05",
            category: "outdated-superseded",
            holdout: false,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "oauth refresh",
            relevant: &["auth/oauth-current"],
        },
        Case {
            id: "p06",
            category: "hard-negative",
            holdout: false,
            skill: true,
            scope: Scope::Workspace,
            now: Some(1),
            text: "delegate to subagents use 5.6 sol fast from openai to handle member sessions",
            relevant: &[],
        },
        Case {
            id: "p07",
            category: "hard-negative",
            holdout: false,
            skill: true,
            scope: Scope::Workspace,
            now: Some(1),
            text: "kotlin code sql tuning",
            relevant: &[],
        },
        Case {
            id: "p08",
            category: "short-ambiguous",
            holdout: false,
            skill: true,
            scope: Scope::Workspace,
            now: Some(1),
            text: "boot",
            relevant: &[],
        },
        Case {
            id: "p09",
            category: "unanswerable",
            holdout: false,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "cooking pasta recipe",
            relevant: &[],
        },
        Case {
            id: "p10",
            category: "cross-scope",
            holdout: false,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "OTHER_PROJECT_KEY",
            relevant: &[],
        },
        Case {
            id: "p11",
            category: "exact-keyword",
            holdout: true,
            skill: true,
            scope: Scope::Workspace,
            now: Some(1),
            text: "fix spring boot junit 5 maven test",
            relevant: &["java-developer"],
        },
        Case {
            id: "p12",
            category: "identifier",
            holdout: true,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "OAUTH_REFRESH_TTL",
            relevant: &["auth/oauth-current"],
        },
        Case {
            id: "p13",
            category: "semantic-paraphrase",
            holdout: true,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "expired access credential renewal",
            relevant: &["auth/oauth-current"],
        },
        Case {
            id: "p14",
            category: "long-code-markdown",
            holdout: true,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "transient backoff ceiling",
            relevant: &["runtime/long-config"],
        },
        Case {
            id: "p15",
            category: "hard-negative",
            holdout: true,
            skill: true,
            scope: Scope::Workspace,
            now: Some(1),
            text: "bump version 5 and use member sessions",
            relevant: &[],
        },
        Case {
            id: "p16",
            category: "unanswerable",
            holdout: true,
            skill: false,
            scope: Scope::Workspace,
            now: Some(1),
            text: "borderline unrelated query",
            relevant: &[],
        },
        Case {
            id: "p17",
            category: "short-ambiguous",
            holdout: true,
            skill: true,
            scope: Scope::Workspace,
            now: Some(1),
            text: "use",
            relevant: &[],
        },
        Case {
            id: "p18",
            category: "cross-scope",
            holdout: true,
            skill: false,
            scope: Scope::Knowledge,
            now: Some(1),
            text: "YCODING_RETRY_BUDGET",
            relevant: &[],
        },
    ];

    let semantic = Semantic::with_embedder(
        Config::new(root.join("models"), Some(root.join("vectors.bin"))),
        Box::new(PrecisionEmbedder),
    );
    let index = root.join("precision");
    let retriever = Retriever::open(
        Some(index.clone()),
        Some(semantic.clone()),
        Calibration::default(),
    );
    let build_us = sync(&retriever, &docs);
    wait_embedded(&semantic, Duration::from_secs(30));

    let eval_with = |cal: Calibration| {
        let mut samples = Vec::new();
        let mut pairs: Vec<(Labelled, Vec<String>)> = Vec::new();
        for case in &cases {
            let q = Query {
                text: case.text.into(),
                kinds: vec![if case.skill {
                    Kind::Skill
                } else {
                    Kind::Concept
                }],
                scopes: vec![case.scope],
                implicit: true,
                now: case.now,
                limit: 5,
                ..Query::default()
            };
            let t = Instant::now();
            let ids: Vec<String> = retriever
                .search_with(&q, &cal)
                .candidates
                .into_iter()
                .map(|c| c.id)
                .collect();
            samples.push(t.elapsed().as_micros());
            let relevant: BTreeMap<String, u32> = case
                .relevant
                .iter()
                .map(|id| ((*id).to_owned(), 2))
                .collect();
            pairs.push((
                Labelled {
                    id: case.id.into(),
                    skill: case.skill,
                    category: case.category.into(),
                    text: case.text.into(),
                    holdout: case.holdout,
                    relevant,
                },
                ids,
            ));
        }
        samples.sort_unstable();
        let summary = metrics::summarize(pairs.iter().map(|(q, r)| (q, r)));
        (summary, latency(&samples), pairs)
    };

    let legacy_cal = Calibration {
        cosine_floor: 0.60,
        semantic_confirm_floor: -1.0,
        ..Calibration::default()
    };
    let (legacy_summary, legacy_latency, baseline) = eval_with(legacy_cal);
    let (precision_summary, precision_latency, candidate) = eval_with(Calibration::default());
    let mut fixed = Vec::new();
    let mut regressed = Vec::new();
    let mut gaps = Vec::new();
    let mut paired = 0;
    for ((case, before), (other, after)) in baseline.iter().zip(&candidate) {
        assert_eq!(case.id, other.id);
        if !case.holdout {
            continue;
        }
        paired += 1;
        let correct = |ids: &[String]| match ids.first() {
            None => case.relevant.is_empty(),
            Some(id) => case.relevant.contains_key(id),
        };
        match (correct(before), correct(after)) {
            (false, true) => fixed.push(&case.id),
            (true, false) => regressed.push(&case.id),
            (false, false) => gaps.push(&case.id),
            (true, true) => (),
        }
    }
    let verdict = if paired == 0 {
        "insufficient_evidence"
    } else if !regressed.is_empty() {
        "reject_regression"
    } else if fixed.is_empty() {
        "no_demonstrated_gain"
    } else {
        "improved_on_fixture"
    };
    json!({
        "variant": "precision",
        "evidence": "synthetic_fixture",
        "calibration_evaluation": {
            "component": "semantic relevance gates", "baseline": "legacy_calibration", "candidate": "precision_calibration",
            "acceptance": "correct at least one held-out top match or abstention, regress none",
            "paired_holdout_queries": paired, "fixed_case_ids": fixed, "regressed_case_ids": regressed,
            "unresolved_case_ids": gaps, "verdict": verdict, "production_effect": null,
        },
        "index_build_us": build_us,
        "index_disk_bytes": metrics::directory_bytes(&index),
        "legacy_calibration": { "summary": legacy_summary, "latency": legacy_latency },
        "precision_calibration": { "summary": precision_summary, "latency": precision_latency },
    })
}

pub(crate) fn real_route(args: &[String]) -> Result<Option<String>, &'static str> {
    let mut flags = std::collections::BTreeMap::new();
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err("missing benchmark argument");
        };
        if !matches!(
            flag.as_str(),
            "--variant"
                | "--scratch"
                | "--models"
                | "--corpus"
                | "--observations"
                | "--algorithm"
                | "--profile"
                | "--documents"
                | "--split"
                | "--old"
                | "--new"
                | "--executable"
        ) || value.is_empty()
            || value.starts_with("--")
            || flags.insert(flag.as_str(), value.as_str()).is_some()
        {
            return Err("invalid or duplicate benchmark argument");
        }
    }
    let variant = *flags.get("--variant").ok_or("missing benchmark variant")?;
    if !flags.contains_key("--corpus") {
        if variant == "real"
            || ["--observations", "--profile", "--algorithm"]
                .iter()
                .any(|key| flags.contains_key(key))
        {
            return Err("real measurements require --corpus <OKF directory>");
        }
        return Ok(None);
    }
    let algorithm = match (variant, flags.get("--algorithm")) {
        ("real", Some(value)) => *value,
        ("real", None) => return Err("missing real --algorithm"),
        (other, None) => other,
        _ => return Err("choose one algorithm"),
    };
    let paired = algorithm == "compare";
    if flags.contains_key("--documents")
        || flags.contains_key("--split")
        || (flags.contains_key("--profile") && !flags.contains_key("--models"))
        || (flags.contains_key("--observations") == (algorithm == "inventory"))
        || flags.contains_key("--old") != paired
        || flags.contains_key("--new") != paired
        || paired && flags.contains_key("--models")
    {
        return Err("arguments do not match the real corpus measurement");
    }
    Ok(Some(algorithm.to_owned()))
}

#[compio::main]
async fn main() {
    let args: Vec<String> = env::args().skip(1).filter(|a| a != "--bench").collect();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let parent = flag("--scratch").expect("--scratch <dir>");
    let real_algorithm = real_route(&args).unwrap_or_else(|reason| panic!("{reason}"));
    let variant = if real_algorithm.is_some() {
        "real".to_owned()
    } else {
        flag("--variant").expect("--variant <name>")
    };
    assert!(
        matches!(
            variant.as_str(),
            "real"
                | "bm25"
                | "bge"
                | "hybrid"
                | "scale"
                | "prefix"
                | "precision"
                | "exchange"
                | "auto"
                | "compare"
                | "events"
                | "delivery"
                | "delivery-compare"
        ),
        "unknown benchmark variant"
    );
    let models = flag("--models").map(PathBuf::from);
    let source = flag("--corpus").map(PathBuf::from);
    if let Some(path) = &source {
        real::check_layout(Path::new(&parent), path, models.as_deref())
            .unwrap_or_else(|reason| panic!("{reason}"));
    }
    let root = scratch(Path::new(&parent), &variant).expect("create benchmark scratch directory");
    let mut report = match variant.as_str() {
        "real" => {
            let input = source.expect("--corpus <OKF directory>");
            let observations = flag("--observations").map(PathBuf::from);
            let algorithm = real_algorithm.expect("real algorithm");
            let profile = flag("--profile");
            let pair = flag("--old").zip(flag("--new"));
            let scratch = root.0.clone();
            std::thread::spawn(move || {
                if let Some((old, new)) = pair {
                    return real::compare(
                        &input,
                        observations
                            .as_deref()
                            .ok_or("missing paired observations")?,
                        Path::new(&old),
                        Path::new(&new),
                    );
                }
                real::run(
                    &scratch,
                    &input,
                    &algorithm,
                    models
                        .as_deref()
                        .map(|path| real::LocalModel::select(path, profile.as_deref()))
                        .transpose()?,
                    observations.as_deref(),
                )
            })
            .join()
            .expect("local benchmark worker failed")
            .unwrap_or_else(|reason| panic!("{reason}"))
        }
        "exchange" => exchange::run(&root.0),
        "auto" => auto::run(&root.0, &corpus::load()).await,
        "delivery" => {
            delivery::run(&root.0, flag("--split").as_deref().unwrap_or("development")).await
        }
        "compare" | "delivery-compare" => {
            let report = |name: &str| -> Value {
                let path = flag(name).expect("--old <report> and --new <report>");
                serde_json::from_slice(&fs::read(path).expect("benchmark report"))
                    .expect("benchmark report JSON")
            };
            let old = report("--old");
            let new = report("--new");
            if variant == "delivery-compare" {
                delivery::compare(&old, &new)
            } else {
                compare::compare(&old, &new).expect("comparison")
            }
        }
        "events" => events::run(&root.0).await,
        "prefix" => prefix_metrics(&root.0).await,
        "bm25" | "bge" | "hybrid" | "scale" | "precision" => {
            let name = variant.clone();
            let scratch = root.0.clone();
            let documents = flag("--documents").map_or(1000, |n| n.parse().unwrap());
            std::thread::spawn(move || match name.as_str() {
                "bm25" => variant_bm25(&corpus::load(), &scratch),
                "bge" => variant_bge(
                    &corpus::load(),
                    &scratch,
                    models.as_deref().expect("--models <dir>"),
                ),
                "hybrid" => variant_hybrid(
                    &corpus::load(),
                    &scratch,
                    models.as_deref().expect("--models <dir>"),
                ),
                "scale" => variant_scale(&scratch, documents),
                "precision" => variant_precision(&scratch),
                _ => unreachable!(),
            })
            .join()
            .expect("local benchmark worker failed")
        }
        other => panic!("unknown variant {other}"),
    };
    if variant != "real" {
        report["evidence"] = json!("synthetic_fixture");
    }
    report["process"] = metrics::measured_usage().map(|usage| json!({"cpu_ms":usage.cpu_ms,"cpu_us":usage.cpu_us,
        "peak_rss_bytes":usage.peak_rss_bytes,"read_blocks":usage.read_blocks,"written_blocks":usage.written_blocks
    })).unwrap_or(Value::Null);
    report["build"] = json!({"version":env!("CARGO_PKG_VERSION"),"os":env::consts::OS,"arch":env::consts::ARCH,
        "debug_assertions":cfg!(debug_assertions),"parallelism":std::thread::available_parallelism().ok().map(usize::from)});
    let benchmark_executable = env::current_exe().expect("benchmark executable path");
    report["benchmark_executable_bytes"] = json!(
        fs::metadata(benchmark_executable)
            .expect("benchmark executable metadata")
            .len()
    );
    report["target_executable_bytes"] = flag("--executable")
        .map(|path| {
            let metadata = fs::metadata(path).expect("target executable metadata");
            assert!(metadata.is_file(), "target executable must be a file");
            json!(metadata.len())
        })
        .unwrap_or(Value::Null);
    report["unmeasured"] = json!([
        "transient and staging peak disk bytes",
        "provider cache billing",
        "provider delivery and verified task benefit",
        "operating-system cold cache"
    ]);
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}

async fn prefix_metrics(root: &std::path::Path) -> Value {
    use std::sync::Arc;
    use ycoding_ai::{llm, openai_chat, route::Route};
    use ycoding_core::{
        resources::memory::{Limits, Options, Repository, Scope, Service},
        session::{compaction_gate, recall::Context},
    };
    use ycoding_schema::{
        DomainDecode, parse_json, permission, provider, session_message, stringify_json,
    };

    let repo = root.join("prefix-repository");
    let git = repo.join(".git");
    fs::create_dir_all(&git).unwrap();
    let service = Arc::new(
        Service::new(Options {
            directory: repo.clone(),
            data: root.join("prefix-data"),
            home: root.to_owned(),
            repository: Some(Repository {
                directory: repo.clone(),
                common_directory: git,
                worktrees: vec![repo],
            }),
            limits: Limits::default(),
        })
        .unwrap(),
    );
    service
        .write(
            Scope::Repository,
            "fixture/cobalt",
            "---\ntype: Decision\n---\ncobalt canary details.\n",
            None,
            false,
        )
        .await
        .unwrap();
    service
        .write(
            Scope::Repository,
            "fixture/amber",
            "---\ntype: Decision\n---\namber heron details.\n",
            None,
            false,
        )
        .await
        .unwrap();
    let policy = policy_fixture::Fixture::default();
    *policy.rules.lock().unwrap() = permission::Ruleset::decode(&parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
    let session = policy.session("ses_fixture_prefix", None, 0, false, None);
    let recall = Context {
        memory: service,
        permissions: policy.permissions(),
        ranking: None,
    };
    let mut base = llm::Request::new(llm::Model {
        id: "fixture".into(),
        provider: provider::Id("fixture".into()),
        route: Arc::new(Route::openai_chat()),
        defaults: Default::default(),
        tool_schema: None,
        supports_temperature: true,
    });
    base.messages
        .push(llm::Message::user("fixed synthetic task"));
    base.tools.push(llm::ToolDefinition {
        name: "memory".into(),
        description: "Read references".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    let mut wires = Vec::new();
    let mut estimates = Vec::new();
    let mut added = Vec::new();
    for text in ["cobalt canary", "cobalt canary", "amber heron"] {
        let user = session_message::Info::decode(&parse_json(&format!(r#"{{"type":"user","id":"msg_fixture","time":{{"created":1,"consumed":2}},"text":"{text}"}}"#)).unwrap()).unwrap();
        let mut request = base.clone();
        recall
            .append(
                &session,
                &"test".into(),
                &[user],
                &mut request,
                ycoding_core::session::recall::Window {
                    input_limit: 4096,
                    automatic_budget: 2048,
                },
                &[],
            )
            .await;
        added.push(request.messages.len() - base.messages.len());
        estimates.push(compaction_gate::estimated_provider_input_tokens(&request));
        wires.push(stringify_json(&openai_chat::lower(&request).unwrap()));
    }
    let shared = |a: &str, b: &str| a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    assert_eq!(added, [1, 1, 1]);
    assert_eq!(wires[0], wires[1]);
    assert_ne!(wires[0], wires[2]);
    json!({"wire_bytes":wires.iter().map(String::len).collect::<Vec<_>>(),"identical_equal":wires[0] == wires[1],"identical_common_prefix_bytes":shared(&wires[0],&wires[1]),"changed_suffix_common_prefix_bytes":shared(&wires[0],&wires[2]),"changed_suffix_distinct":wires[0] != wires[2],"added_messages":added,"estimated_input_tokens":estimates})
}

#[cfg(test)]
mod tests {
    #[test]
    fn audit_benchmark_rejects_existing_scratch_directory() {
        use super::*;
        let parent =
            std::env::temp_dir().join(format!("cue-bench-scratch-test-{}", std::process::id()));
        fs::create_dir(&parent).unwrap();
        let parent = Scratch(parent);
        let existing = parent
            .0
            .join(format!("cue-recall-test-{}", std::process::id()));
        fs::create_dir(&existing).unwrap();
        fs::write(existing.join("sentinel"), b"keep").unwrap();
        let result = scratch(&parent.0, "test");
        assert!(result.is_err());
        assert_eq!(fs::read(existing.join("sentinel")).unwrap(), b"keep");
    }

    #[test]
    fn audit_benchmark_token_proxy_only_considers_the_labelled_cutoff() {
        use super::*;
        let corpus = Corpus {
            concepts: Vec::new(),
            skills: ["a", "b", "c", "d"]
                .into_iter()
                .map(|id| corpus::Skill {
                    id: id.into(),
                    name: String::new(),
                    description: "abcd".into(),
                    keywords: String::new(),
                    auto: true,
                })
                .collect(),
            queries: vec![Labelled {
                id: "query".into(),
                skill: true,
                category: "fixture".into(),
                text: "query".into(),
                holdout: false,
                relevant: [("d".into(), 1)].into_iter().collect(),
            }],
        };
        let report = Run {
            corpus: &corpus,
            results: vec![(Vec::new(), ["a", "b", "c", "d"].map(String::from).to_vec())],
        }
        .report();
        assert_eq!(report["candidate_token_proxy"]["top_k"], 3);
        assert_eq!(report["candidate_token_proxy"]["estimated_tokens"], 3);
        assert_eq!(
            report["candidate_token_proxy"]["estimated_irrelevant_tokens"],
            3
        );
    }
}
