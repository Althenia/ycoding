#[path = "real/measure.rs"]
mod measure;
#[path = "real/model.rs"]
mod model;
#[path = "real/observed.rs"]
mod observed;
#[path = "real/vector.rs"]
mod vector;
use super::{
    Labelled, digest, embedding_keys, latency, metrics, query_for, synchronize, wait_embedded,
    wait_ready,
};
use measure::{Measurements, QueryCosts};
pub(crate) use model::LocalModel;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};
use ycoding_core::resources::{
    memory::{Limits, document_snapshot, format::sha256},
    recall::{
        analysis::REVISION,
        document::Document,
        hybrid::{Calibration, Retriever},
        index::{Publication, key},
        markdown::CHUNK_REVISION,
        semantic::Semantic,
    },
};

type Outcome<T> = Result<T, &'static str>;
const K: usize = 5;
const LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evaluation {
    corpus_sha256: String,
    observations: Vec<Observation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    id: String,
    family: String,
    group: String,
    text: String,
    holdout: bool,
    relevant: BTreeMap<String, u32>,
    evidence: Option<observed::Evidence>,
}

#[derive(Default)]
struct Input {
    hash: Option<String>,
    queries: Vec<Labelled>,
    evidence: Vec<Option<observed::Evidence>>,
}

fn fingerprint(documents: &[Document]) -> String {
    let mut bytes = String::new();
    for doc in documents {
        bytes.push_str(&digest(&key(doc.scope, doc.kind, &doc.id)));
        bytes.push_str(&doc.source.content_hash);
    }
    digest(&bytes)
}

fn read_input(path: &Path) -> Outcome<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(|_| "input unavailable")?;
    if !meta.is_file() || !(1..=LIMIT).contains(&meta.len()) {
        return Err("unsafe or oversized input");
    }
    let mut bytes = Vec::new();
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options
        .open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|_| "input read failed")?;
    if bytes.len() as u64 != meta.len() {
        return Err("input changed");
    }
    Ok(bytes)
}

fn observations(path: &Path, fingerprint: &str, available: &BTreeSet<&str>) -> Outcome<Input> {
    let bytes = read_input(path)?;
    let set: Evaluation =
        serde_json::from_slice(&bytes).map_err(|_| "invalid observation schema")?;
    if set.corpus_sha256 != fingerprint || !(1..=4096).contains(&set.observations.len()) {
        return Err("observations do not bind this snapshot");
    }
    let mut input = Input {
        hash: Some(sha256(&bytes)),
        ..Input::default()
    };
    let mut ids = BTreeSet::new();
    let mut families = BTreeMap::new();
    let mut prompts = BTreeSet::new();
    for row in set.observations {
        if !matches!(
            row.group.as_str(),
            "th-th" | "th-en" | "en-th" | "en-en" | "mixed"
        ) || row.id.trim().is_empty()
            || row.id.trim() != row.id
            || row.id.len() > 256
            || row.family.trim().is_empty()
            || row.family.trim() != row.family
            || row.family.len() > 256
            || !ids.insert(row.id.clone())
            || row.text.trim().is_empty()
            || row.text.len() > 64 * 1024
            || !prompts.insert(digest(
                &row.text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase(),
            ))
            || families
                .insert(row.family, row.holdout)
                .is_some_and(|split| split != row.holdout)
            || row
                .relevant
                .iter()
                .any(|(id, grade)| !available.contains(id.as_str()) || !(1..=3).contains(grade))
        {
            return Err("invalid, duplicate, leaked or ineligible observation");
        }
        input.evidence.push(row.evidence);
        input.queries.push(Labelled {
            id: row.id,
            skill: false,
            category: row.group,
            text: row.text,
            holdout: row.holdout,
            relevant: row.relevant,
        });
    }
    Ok(input)
}

fn check_vectors(
    model: &Semantic,
    retriever: &Retriever,
    expected: &BTreeSet<String>,
    count: usize,
) -> Outcome<()> {
    let stats = retriever.coverage().ok_or("no scoped coverage")?;
    let cache = model.cache().snapshot();
    let health = model.health();
    if stats.generation == 0
        || stats.documents.complete != count
        || stats.documents.eligible != count
        || stats.chunks.eligible != expected.len()
        || stats.chunks.complete != expected.len()
        || health.pending != 0
        || health.needs_reconciliation
        || health.failed != 0
        || health.dropped != 0
        || health.cache.evictions != 0
        || health.cache.recovered
        || health.cache.persistence_errors != 0
        || health.cache.entries != expected.len()
        || cache.dimensions() != model.profile().dimensions
        || stats.chunks.failed != 0
        || stats.chunks.dropped != 0
        || expected.iter().any(|key| !cache.contains(key))
    {
        return Err("incomplete document or passage coverage");
    }
    Ok(())
}

fn timings(samples: &[u128]) -> Value {
    if samples.is_empty() {
        return Value::Null;
    }
    let mut samples = samples.to_vec();
    samples.sort_unstable();
    latency(&samples)
}

fn publish(retriever: &Retriever, docs: &[Document], expected: Publication) -> Outcome<u128> {
    let (actual, elapsed) = synchronize(retriever, docs, Duration::from_secs(60))?;
    if actual != expected || retriever.engine().len() != docs.len() {
        return Err("incorrect index publication or membership");
    }
    Ok(elapsed)
}

fn directory(path: &Path) -> Outcome<std::path::PathBuf> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err("expected a local directory, not a link");
    }
    path.canonicalize().map_err(|_| "inaccessible directory")
}

pub(crate) fn check_layout(scratch: &Path, source: &Path, models: Option<&Path>) -> Outcome<()> {
    let scratch = directory(scratch)?;
    let source = directory(source)?;
    if scratch.starts_with(&source) {
        return Err("scratch is inside corpus");
    }
    if let Some(path) = models {
        let path = directory(path)?;
        if source.starts_with(&path) || path.starts_with(&source) || scratch.starts_with(&path) {
            return Err("corpus, model and scratch roots must be separate");
        }
    }
    Ok(())
}

fn passages(retriever: &Retriever, docs: &[Document]) -> Outcome<BTreeSet<String>> {
    let mut chunks = BTreeSet::new();
    for doc in docs {
        let id = key(doc.scope, doc.kind, &doc.id);
        let expected = embedding_keys(doc);
        let meta = retriever.engine().meta(&id).ok_or("absent document")?;
        if doc.key() != (meta.scope, meta.kind, meta.id.as_str())
            || meta.hash != doc.source.content_hash
            || expected.is_empty()
            || meta.chunk_hashes != expected
        {
            return Err("index passage membership differs");
        }
        chunks.extend(expected);
    }
    Ok(chunks)
}

fn eligible_for_proof(queries: &[Labelled]) -> bool {
    ["th-th", "th-en", "en-th", "en-en", "mixed"]
        .into_iter()
        .all(|group| {
            [false, true].into_iter().all(|negative| {
                queries.iter().any(|query| {
                    query.holdout
                        && query.category == group
                        && query.relevant.is_empty() == negative
                })
            })
        })
}

pub(crate) fn compare(source: &Path, labels: &Path, old: &Path, new: &Path) -> Outcome<Value> {
    let source = directory(source)?;
    let now = chrono::Utc::now();
    let mut docs =
        document_snapshot(&source, Limits::default(), now).map_err(|_| "invalid paired corpus")?;
    let seal = fingerprint(&docs);
    docs.retain(|d| d.lifecycle.eligible(now.timestamp()));
    let eligible = fingerprint(&docs);
    let ids = docs.iter().map(|doc| doc.id.as_str()).collect();
    let input = observations(labels, &seal, &ids)?;
    let read = |path: &Path| -> Outcome<(String, Value)> {
        let bytes = read_input(path)?;
        let report: Value =
            serde_json::from_slice(&bytes).map_err(|_| "invalid measurement JSON")?;
        if report["variant"] != "real"
            || report["corpus_sha256"] != seal
            || report["eligible_sha256"] != eligible
            || report["observations_sha256"].as_str() != input.hash.as_deref()
            || report["analyzer"] != REVISION
            || report["chunk_revision"] != CHUNK_REVISION
            || report["cutoff"] != K
            || report["observations"] != input.queries.len()
            || report["quality"]["all"]["queries"] != input.queries.len()
            || report["pairs"].as_array().map(Vec::len) != Some(input.queries.len())
            || !matches!(
                report["evidence"].as_str(),
                Some("local_okf_snapshot" | "observed_offline_wire_receipts")
            )
            || !matches!(
                report["level"].as_str(),
                Some("ranking" | "repository_candidate_ranking" | "offline_wire_validation")
            )
        {
            return Err("mismatched snapshot, cohort, measurement level or report format");
        }
        Ok((sha256(bytes), report))
    };
    let (before_hash, before) = read(old)?;
    let (after_hash, after) = read(new)?;
    if before_hash == after_hash
        || before["evidence"] != after["evidence"]
        || before["level"] != after["level"]
    {
        return Err("need independent comparable real measurements");
    }
    let mut groups = BTreeMap::<String, [usize; 4]>::new();
    let mut deltas = Vec::new();
    for (index, query) in input.queries.iter().enumerate() {
        let left = &before["pairs"][index];
        let right = &after["pairs"][index];
        let state = match (left["correct"].as_bool(), right["correct"].as_bool()) {
            (Some(false), Some(true)) => 0,
            (Some(true), Some(false)) => 1,
            (Some(true), Some(true)) => 2,
            (Some(false), Some(false)) => 3,
            _ => return Err("missing paired outcome"),
        };
        let split = if query.holdout {
            "holdout"
        } else {
            "development"
        };
        for name in [
            "all".to_owned(),
            split.to_owned(),
            format!("{split}/{}", query.category),
        ] {
            groups.entry(name).or_default()[state] += 1;
        }
        if let (Some(old), Some(new)) = (left["elapsed_us"].as_u64(), right["elapsed_us"].as_u64())
        {
            deltas.push(i128::from(new) - i128::from(old));
        } else if before["algorithm"] != "off" && after["algorithm"] != "off" {
            return Err("unpaired measurement time");
        }
    }
    let groups = groups.into_iter().map(|(name,[fixed,regressed,correct,missed])| {
        let total = fixed+regressed+correct+missed;
        (name,json!({"pairs":total,"fixed":fixed,"regressed":regressed,"both_correct":correct,"both_wrong":missed,
            "before_correct_wilson_95":metrics::wilson(correct+regressed,total),"after_correct_wilson_95":metrics::wilson(correct+fixed,total)}))
    }).collect::<BTreeMap<_,_>>();
    deltas.sort_unstable();
    Ok(
        json!({"variant":"real","algorithm":"compare","evidence":"paired_local_reports",
        "corpus_sha256":seal,"observations_sha256":input.hash,"before_sha256":before_hash,"after_sha256":after_hash,
        "paired_top_match_or_abstention":groups,"paired_latency_samples":deltas.len(),
        "median_delta_us":deltas.get(deltas.len()/2),"task_benefit":null,"promotion":null}),
    )
}

pub(crate) fn run(
    root: &Path,
    source: &Path,
    algorithm: &str,
    models: Option<LocalModel<'_>>,
    labels: Option<&Path>,
) -> Outcome<Value> {
    let vector = matches!(
        algorithm,
        "dense"
            | "bge"
            | "hybrid"
            | "hybrid-routed"
            | "hybrid-rerank"
            | "precision"
            | "exact"
            | "hnsw"
            | "quantized"
            | "scale"
    );
    let capture = matches!(algorithm, "delivery" | "events" | "prefix");
    if !vector && !capture && !matches!(algorithm, "inventory" | "bm25" | "off" | "auto") {
        return Err("unsupported local algorithm");
    }
    if vector != models.is_some()
        || (algorithm == "inventory") != labels.is_none()
        || algorithm == "bge" && models.as_ref().is_some_and(|m| !m.bge())
    {
        return Err("model and observation arguments do not match algorithm");
    }
    check_layout(root, source, models.as_ref().map(|m| m.root))?;
    let source = directory(source)?;
    let root = directory(root)?;
    if source.starts_with(&root)
        || fs::read_dir(&root)
            .map_err(|_| "scratch unavailable")?
            .next()
            .is_some()
    {
        return Err("scratch must be fresh and isolated");
    }
    if let Some(path) = labels
        && path
            .canonicalize()
            .map_err(|_| "observations unavailable")?
            .starts_with(&source)
    {
        return Err("observations must be outside the indexed corpus");
    }
    let snapshot = || {
        document_snapshot(&source, Limits::default(), chrono::Utc::now())
            .map_err(|_| "incomplete or unsafe OKF source")
    };
    let scan = Instant::now();
    let all = snapshot()?;
    let scan_us = scan.elapsed().as_micros();
    let seal = fingerprint(&all);
    let now = chrono::Utc::now().timestamp();
    let docs = all
        .iter()
        .filter(|d| d.lifecycle.eligible(now))
        .cloned()
        .collect::<Vec<_>>();
    if docs.is_empty() {
        return Err("no eligible documents");
    }
    let ids = docs.iter().map(|doc| doc.id.as_str()).collect();
    let input = labels
        .map(|file| observations(file, &seal, &ids))
        .transpose()?
        .unwrap_or_default();
    let queries = &input.queries;
    let check = || -> Outcome<()> {
        let after = snapshot()?;
        let now = chrono::Utc::now().timestamp();
        if fingerprint(&after) != seal
            || after
                .iter()
                .filter(|d| d.lifecycle.eligible(now))
                .ne(docs.iter())
        {
            return Err("corpus or eligibility changed during measurement");
        }
        if let Some(path) = labels
            && input.hash != Some(sha256(read_input(path)?))
        {
            return Err("observations changed during measurement");
        }
        Ok(())
    };
    let mut report = json!({
        "variant":"real","evidence":"local_okf_snapshot","algorithm":algorithm,"corpus_sha256":seal,
        "analyzer":REVISION,"chunk_revision":CHUNK_REVISION,"scan_us":scan_us,
        "observations_sha256":input.hash,"observations":queries.len(),"documents":all.len(),
        "eligible_documents":docs.len(),"eligible_sha256":fingerprint(&docs),
        "indexed_documents":0,"unique_chunks":null,"index_us":null,"quality":null,"inference":null,
        "task_benefit":null,"live_delivery":null,"cutoff":K,"level":"ranking"
    });
    if matches!(algorithm, "off" | "auto") || capture {
        let rows = match algorithm {
            "off" => {
                let mut rows = Measurements::default();
                for _ in queries {
                    let start = Instant::now();
                    rows.push(Vec::new(), start.elapsed().as_micros());
                }
                rows
            }
            "auto" => observed::automatic(&root, &source, &all, queries, &mut report)?,
            _ => observed::wire(algorithm, &source, &docs, &input, &mut report)?,
        };
        rows.record(queries, &mut report)?;
        if algorithm == "off" {
            report["latency"] = Value::Null;
            report["latency_by_group"] = Value::Null;
            report["latency_basis"] = json!("optional ranking disabled; no request measured");
        }
        check()?;
    } else {
        let identity = [b"okf\0".as_slice(), source.as_os_str().as_encoded_bytes()].concat();
        let started = Instant::now();
        let model = models
            .as_ref()
            .map(|spec| spec.load(&root, &identity))
            .transpose()?;
        let load_us = started.elapsed().as_micros();
        let retriever = Retriever::open(
            Some(root.join("index")),
            model.clone(),
            Calibration::default(),
        );
        report["index_us"] = json!(publish(&retriever, &docs, Publication::Committed)?);
        let chunks = passages(&retriever, &docs)?;
        report["unique_chunks"] = json!(chunks.len());
        report["indexed_documents"] = json!(retriever.engine().len());
        report["passage_membership_sha256"] = json!(digest(
            &chunks.iter().map(String::as_str).collect::<String>()
        ));
        if let Some(spec) = &models {
            report["inference"] =
                spec.measure(&retriever, &docs, &chunks, &identity, &root, load_us)?;
        } else {
            let reopened = Retriever::open(Some(root.join("index")), None, Calibration::default());
            report["reopen_sync_us"] = json!(publish(&reopened, &docs, Publication::Unchanged)?);
            if passages(&reopened, &docs)? != chunks {
                return Err("reopened index passage drift");
            }
        }
        let mut costs = QueryCosts::default();
        if !queries.is_empty() {
            let before = metrics::measured_usage();
            let rows = match algorithm {
                "bm25" | "hybrid" | "hybrid-routed" | "hybrid-rerank" | "precision" => {
                    measure::rank(
                        algorithm,
                        &retriever,
                        &docs,
                        queries,
                        &mut costs,
                        &mut report,
                    )?
                }
                _ => vector::run(algorithm, &retriever, queries, &mut costs, &mut report)?,
            };
            let after = metrics::measured_usage();
            report["evaluation_cpu_us"] = json!(
                before
                    .zip(after)
                    .and_then(|(a, b)| b.cpu_us.checked_sub(a.cpu_us))
            );
            rows.record(queries, &mut report)?;
        } else {
            report["level"] = json!("inventory");
        }
        if let (Some(model), Some(spec)) = (&model, &models) {
            spec.verify_loaded(model)?;
            spec.verify_files()?;
            check_vectors(model, &retriever, &chunks, docs.len())?;
            report["queries"] = costs.report(model);
        }
        check()?;
        if algorithm == "hybrid"
            && costs.used > 0
            && eligible_for_proof(queries)
            && let (Some(model), Some(hash)) = (&model, input.hash.as_deref())
            && model.health().query_calls > 0
            && costs.fallbacks.is_empty()
        {
            report["readiness"] = model
                .readiness_receipt(retriever.owner_id(), &seal, hash)
                .map_err(|_| "profile readiness proof unavailable")?;
        }
    }
    report["disk_bytes"] =
        json!(metrics::measured_bytes(&root).map_err(|_| "scratch inventory failed")?);
    Ok(report)
}
