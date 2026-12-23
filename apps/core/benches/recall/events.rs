use super::{latency, memory_set};
use serde_json::{Value, json};
use std::{path::Path, time::Instant};
use ycoding_core::resources::{
    memory::Scope,
    recall::event::{Event, Failure, Kind, NormalizedError},
};

const AREAS: [&str; 20] = [
    "amber", "birch", "cobalt", "cedar", "delta", "ember", "falcon", "garnet", "harbor", "indigo",
    "juniper", "kestrel", "lagoon", "maple", "nickel", "onyx", "pewter", "quartz", "raven",
    "saffron",
];

pub async fn run(root: &Path) -> Value {
    let symptom = |area: &str| format!("error: {area} lease expired");
    let documents = AREAS
        .iter()
        .map(|area| {
            (
                format!("troubleshooting/{area}"),
                format!(
                    "---\ntype: Troubleshooting\nx-ycoding-symptom: '{}'\n---\nRenew the {area} lease.\n",
                    symptom(area)
                ),
            )
        })
        .collect::<Vec<_>>();
    let set = memory_set::build(root, &documents).await;
    let state = set.recall.memory.status(Scope::Repository).expect("state");
    let event = |text: String| Event {
        session: set.session.clone(),
        agent: "build".into(),
        call: "call_bench".into(),
        tool: "shell".into(),
        kind: Kind::ToolFailure,
        paths: Vec::new(),
        failure: Some(Failure {
            error: NormalizedError::of(&text).expect("error"),
            text,
        }),
    };
    let (mut found, mut false_hits) = (0, 0);
    let mut samples = Vec::new();
    for area in AREAS {
        let cases = [
            (
                format!("run 7 failed\n{} at /tmp/a/{area}.db", symptom(area)),
                true,
            ),
            (format!("error: {area} quota exhausted"), false),
        ];
        for (text, expected) in cases {
            let event = event(text);
            let started = Instant::now();
            let hits = set.recall.memory.event_at(&state, &event).expect("events");
            samples.push(started.elapsed().as_micros());
            let id = format!("troubleshooting/{area}");
            if expected {
                found += usize::from(hits.iter().any(|hit| hit.summary.id == id));
            } else {
                false_hits += usize::from(!hits.is_empty());
            }
        }
    }
    samples.sort_unstable();
    json!({
        "positives": AREAS.len(),
        "recall": found as f64 / AREAS.len() as f64,
        "negatives": AREAS.len(),
        "false_hits": false_hits,
        "latency": latency(&samples),
    })
}
