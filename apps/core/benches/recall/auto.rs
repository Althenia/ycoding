use super::{corpus::Corpus, latency, memory_set, memory_set::MemorySet};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Instant};
use ycoding_ai::{llm, route::Route};
use ycoding_core::session::recall::Window;
use ycoding_schema::{DomainDecode, parse_json, provider, recall, session_message};

async fn delivered(set: &MemorySet, prompt: &str) -> Vec<String> {
    let mut request = llm::Request::new(llm::Model {
        id: "fixture".into(),
        provider: provider::Id("fixture".into()),
        route: Arc::new(Route::openai_chat()),
        defaults: Default::default(),
        tool_schema: None,
        supports_temperature: true,
    });
    request.messages.push(llm::Message::user(prompt));
    request.tools.push(llm::ToolDefinition {
        name: "memory".into(),
        description: "Read references".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    let user =
        json!({"type":"user","id":"msg_bench","time":{"created":1,"consumed":2},"text":prompt});
    let user = session_message::Info::decode(&parse_json(&user.to_string()).unwrap()).unwrap();
    set.recall
        .append(
            &set.session,
            &"build".into(),
            &[user],
            &mut request,
            Window {
                input_limit: 100_000,
                automatic_budget: 768,
            },
            &[],
        )
        .await
        .items
        .iter()
        .filter(|item| item.stage == recall::Stage::Injected)
        .map(|item| item.id.to_utf8().unwrap())
        .collect()
}

pub async fn run(root: &Path, corpus: &Corpus) -> Value {
    let documents = corpus
        .concepts
        .iter()
        .map(|concept| {
            (
                concept.id.clone(),
                format!(
                    "---\ntype: Reference\ntitle: {}\ndescription: {}\ntags: {}\nidentifiers: {}\n---\n{}\n",
                    json!(concept.title),
                    json!(concept.description),
                    json!(concept.tags),
                    json!(concept.identifiers),
                    concept.body
                ),
            )
        })
        .collect::<Vec<_>>();
    let set = memory_set::build(root, &documents).await;
    let filler = "Context from the earlier run, nothing here matters for the request.\n".repeat(20);
    let queries = corpus
        .queries
        .iter()
        .filter(|query| !query.skill)
        .collect::<Vec<_>>();
    let mut report = serde_json::Map::new();
    for (name, long) in [("short", false), ("long", true)] {
        let (mut found, mut positives, mut false_hits, mut negatives) = (0, 0, 0, 0);
        let mut samples = Vec::new();
        for query in &queries {
            let prompt = if long {
                format!("{filler}{}\n{filler}", query.text)
            } else {
                query.text.clone()
            };
            let started = Instant::now();
            let ids = delivered(&set, &prompt).await;
            samples.push(started.elapsed().as_micros());
            if query.relevant.is_empty() {
                negatives += 1;
                false_hits += usize::from(!ids.is_empty());
            } else {
                positives += 1;
                found += usize::from(ids.iter().any(|id| query.relevant.contains_key(id)));
            }
        }
        samples.sort_unstable();
        report.insert(
            name.into(),
            json!({
                "positives": positives,
                "recall_at_5": found as f64 / positives.max(1) as f64,
                "negatives": negatives,
                "false_hits": false_hits,
                "latency": latency(&samples),
            }),
        );
    }
    Value::Object(report)
}
