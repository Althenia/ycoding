use super::{
    corpus::Corpus,
    eligibility::{self, Delivery, Score},
    latency, memory_set,
    memory_set::MemorySet,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Instant};
use ycoding_ai::{llm, route::Route};
use ycoding_core::session::recall::Window;
use ycoding_schema::{DomainDecode, LosslessString, parse_json, provider, session_message};

async fn ask(set: &MemorySet, prompt: &str) -> (Delivery, u128) {
    let agent = LosslessString::from("test");
    if !eligibility::permitted(&set.recall, &set.session, &agent).expect("recall authority") {
        return (Delivery::Denied, 0);
    }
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
    let started = Instant::now();
    let appended = set
        .recall
        .append(
            &set.session,
            &agent,
            &[user],
            &mut request,
            Window {
                input_limit: 100_000,
                automatic_budget: 768,
            },
            &[],
        )
        .await;
    let elapsed = started.elapsed().as_micros();
    (eligibility::delivery(appended), elapsed)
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
    let known = queries
        .iter()
        .find(|query| query.category == "exact-id" && !query.relevant.is_empty())
        .expect("known positive");
    let (probe, _) = ask(&set, &known.text).await;
    assert!(
        matches!(&probe, Delivery::Searched(ids) if ids.iter().any(|id| known.relevant.contains_key(id))),
        "recall is not eligible: known positive {} gave {probe:?}",
        known.id
    );
    let mut report = serde_json::Map::new();
    for (name, long) in [("short", false), ("long", true)] {
        let mut score = Score::default();
        let mut samples = Vec::new();
        let mut records = Vec::new();
        for query in &queries {
            let prompt = if long {
                format!("{filler}{}\n{filler}", query.text)
            } else {
                query.text.clone()
            };
            let (delivery, elapsed) = ask(&set, &prompt).await;
            let outcome = match &delivery {
                Delivery::Denied => "denied",
                Delivery::Skipped => "skipped",
                Delivery::Budget => "budget",
                Delivery::Searched(_) => "searched",
            };
            if matches!(delivery, Delivery::Searched(_)) {
                samples.push(elapsed);
            }
            records.push(json!({
                "id": query.id,
                "outcome": outcome,
                "positive": !query.relevant.is_empty(),
                "hit": delivery.hit(&query.relevant),
                "latency_us": u64::try_from(elapsed).unwrap_or(u64::MAX),
            }));
            score.add(&query.relevant, delivery);
        }
        samples.sort_unstable();
        let mut shape = score.json();
        shape["latency"] = json!((!samples.is_empty()).then(|| latency(&samples)));
        shape["queries"] = Value::Array(records);
        report.insert(name.into(), shape);
    }
    Value::Object(report)
}
