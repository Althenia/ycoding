use super::{digest, eligibility, metrics, ranked_calibration, sync};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, time::Instant};
use ycoding_core::resources::recall::{
    candidate::Query,
    document::{Document, Fields, Kind, Lifecycle, Scope, Source},
    hybrid::Retriever,
};

const QUERY_LIMIT: usize = 5;
const CONTEXT_BYTES: usize = 512;

const EXCHANGES: [(&str, &str); 8] = [
    (
        "The atlas scheduler misses a deadline when a worker pauses.",
        "Record the delayed wake and discard that sample before deciding a wedge.",
    ),
    (
        "The birch cache returns stale entries after a revision changes.",
        "Invalidate the matching revision before publishing the replacement.",
    ),
    (
        "The copper stream can overflow while its consumer is slow.",
        "End only the affected stream and resume from a fresh snapshot.",
    ),
    (
        "The delta archive must survive a cancelled cleanup.",
        "Commit the backup before deleting expired records.",
    ),
    (
        "The elm connector has an expired credential during startup.",
        "Stop retries until enrollment supplies a fresh credential.",
    ),
    (
        "The fern search index receives an oversized document.",
        "Split the record into bounded fragments and preserve their order.",
    ),
    (
        "The granite queue cannot accept another request.",
        "Reject that request without closing unrelated connections.",
    ),
    (
        "The harbor projection is behind committed events.",
        "Track the durable cursor and resume from the last committed position.",
    ),
];

const QUERIES: [(&str, &[usize]); 8] = [
    ("atlas worker deadline delayed sample", &[0, 1]),
    ("birch stale revision invalidate", &[2, 3]),
    ("copper slow consumer snapshot", &[4, 5]),
    ("delta cleanup backup", &[6, 7]),
    ("elm expired credential enrollment", &[8, 9]),
    ("fern oversized document fragments", &[10, 11]),
    ("granite queue reject request", &[12, 13]),
    ("harbor projection durable cursor", &[14, 15]),
];

fn documents(exchange: bool) -> (Vec<Document>, Vec<Vec<usize>>) {
    let messages: Vec<&str> = EXCHANGES.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let groups: Vec<Vec<usize>> = if exchange {
        (0..EXCHANGES.len())
            .map(|i| vec![i * 2, i * 2 + 1])
            .collect()
    } else {
        (0..messages.len()).map(|i| vec![i]).collect()
    };
    let docs = groups
        .iter()
        .enumerate()
        .map(|(i, group)| {
            let body = group
                .iter()
                .map(|n| messages[*n])
                .collect::<Vec<_>>()
                .join("\n");
            let id = format!("fixture-{i:02}");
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
                    body,
                    ..Fields::default()
                },
                lifecycle: Lifecycle::default(),
            }
        })
        .collect();
    (docs, groups)
}

fn evaluate(root: &Path, exchange: bool) -> Value {
    let (docs, groups) = documents(exchange);
    let index = root.join(if exchange { "exchange" } else { "message" });
    let retriever = Retriever::open(Some(index.clone()), None, ranked_calibration());
    let build_us = sync(&retriever, &docs);
    let mut recovered = 0usize;
    let mut relevant = 0usize;
    let mut context_bytes = 0usize;
    let mut complete = 0usize;
    let mut samples = Vec::new();
    for (text, evidence) in QUERIES {
        let query = Query {
            text: text.into(),
            kinds: vec![Kind::Concept],
            limit: QUERY_LIMIT,
            ..Query::default()
        };
        let started = Instant::now();
        let results = retriever.search(&query);
        samples.push(started.elapsed().as_micros());
        let mut remaining = CONTEXT_BYTES;
        let mut found = BTreeSet::new();
        for candidate in results.candidates {
            let Some(index) = docs.iter().position(|doc| doc.id == candidate.id) else {
                panic!("unknown candidate")
            };
            let size = docs[index].fields.body.len();
            if size > remaining {
                continue;
            }
            remaining -= size;
            found.extend(groups[index].iter().copied());
        }
        let hits = evidence.iter().filter(|id| found.contains(id)).count();
        recovered += hits;
        relevant += evidence.len();
        complete += usize::from(hits == evidence.len());
        context_bytes += CONTEXT_BYTES - remaining;
    }
    samples.sort_unstable();
    json!({"documents": docs.len(), "source_messages": groups.iter().map(Vec::len).sum::<usize>(),
        "queries": QUERIES.len(), "recovered_evidence": recovered, "total_evidence": relevant,
        "complete_queries": complete, "context_bytes": context_bytes,
        "index_build_us": build_us, "index_disk_bytes": metrics::directory_bytes(&index),
        "query_p50_us": eligibility::percentile(&samples, 50), "query_p95_us": eligibility::percentile(&samples, 95)})
}

pub(crate) fn run(root: &Path) -> Value {
    json!({"variant": "exchange", "evidence": "synthetic_fixture", "query_limit": QUERY_LIMIT,
        "context_limit_bytes": CONTEXT_BYTES, "ranking": "bm25_ranked_calibration",
        "message": evaluate(root, false), "exchange": evaluate(root, true)})
}
