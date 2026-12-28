#[path = "../benches/recall/compare.rs"]
mod compare;
#[path = "../benches/recall/eligibility.rs"]
mod eligibility;
pub mod filesystem_fixture;
mod policy_fixture;

use eligibility::{Delivery, Opportunities, Score};
use std::{collections::BTreeMap, fs, sync::Arc};
use ycoding_ai::{llm, route::Route};
use ycoding_core::{
    resources::memory::{Limits, Options, Repository, Scope, Service},
    session::{recall::Context, skill},
};
use ycoding_schema::{
    DomainDecode, JsonObject, LosslessString, parse_json, permission, provider, session_message,
};

struct Fixture {
    root: filesystem_fixture::Fixture,
    recall: Context,
    session: ycoding_schema::session_id::SessionId,
    _policy: policy_fixture::Fixture,
}

async fn fixture(memories: &[serde_json::Value]) -> Fixture {
    let root = filesystem_fixture::Fixture::new();
    let path = root.0.clone();
    let git = path.join(".git");
    fs::create_dir(&git).unwrap();
    let service = Arc::new(
        Service::new(Options {
            home: path.clone(),
            data: path.join("data"),
            directory: path.clone(),
            repository: Some(Repository {
                directory: path.clone(),
                common_directory: git,
                worktrees: vec![path.clone()],
            }),
            limits: Limits::default(),
        })
        .unwrap(),
    );
    for memory in memories {
        let text = |key: &str| memory[key].as_str().unwrap();
        let content = format!(
            "---\ntype: {}\ntitle: {}\ndescription: {}\ntags: {}\n---\n{}\n",
            text("type"),
            text("title"),
            text("description"),
            memory["tags"],
            text("body"),
        );
        service
            .write(Scope::Repository, text("id"), &content, None, false)
            .await
            .unwrap();
    }
    let policy = policy_fixture::Fixture::default();
    let session = policy.session("ses_labelled", None, 0, false, None);
    *policy.rules.lock().unwrap() = permission::Ruleset::decode(
        &parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"allow"}]"#).unwrap(),
    )
    .unwrap();
    let recall = Context {
        memory: service,
        ranking: None,
        permissions: policy.permissions(),
    };
    Fixture {
        root,
        recall,
        session,
        _policy: policy,
    }
}

impl Fixture {
    async fn known_positive(&self, memories: &[serde_json::Value]) {
        let id = memories[0]["id"].as_str().unwrap();
        let delivery = self.ask("test", id).await.expect("recall authority");
        assert!(
            matches!(&delivery, Delivery::Searched(ids) if ids.iter().any(|found| found == id)),
            "recall is not eligible: known positive {id} gave {delivery:?}"
        );
    }

    async fn ask(
        &self,
        agent: &str,
        prompt: &str,
    ) -> Result<Delivery, ycoding_core::tools::policy::permissions::Error> {
        let agent = LosslessString::from(agent);
        if !eligibility::permitted(&self.recall, &self.session, &agent)? {
            return Ok(Delivery::Denied);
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
        let user = serde_json::json!({"type":"user","id":"msg_prompt","time":{"created":1,"consumed":2},"text":prompt});
        let user = session_message::Info::decode(&parse_json(&user.to_string()).unwrap()).unwrap();
        let appended = self
            .recall
            .append(
                &self.session,
                &agent,
                &[user],
                &mut request,
                ycoding_core::session::recall::Window {
                    input_limit: 100_000,
                    automatic_budget: 768,
                },
                &[],
            )
            .await;
        Ok(eligibility::delivery(appended))
    }
}

#[compio::test]
async fn a_prompt_that_is_exactly_a_tag_recalls_that_memory_unless_the_tag_is_a_common_word() {
    let memory = |id: &str, tag: &str, body: &str| serde_json::json!({"id":id,"type":"Reference","title":format!("Note {id}"),"description":"Operator note","tags":[tag],"body":body});
    let mut memories = vec![
        memory("alerts", "on-call", "Page only for symptoms people feel."),
        memory(
            "unification",
            "features",
            "One resolver joins what members ask for.",
        ),
        memory("artifacts", "build", "Artifacts live for a month."),
    ];
    memories.extend((0..4).map(|index| {
        memory(
            &format!("diary/{index}"),
            "garden",
            "Call the grower about the frost feature of the glasshouse.",
        )
    }));
    let fixture = fixture(&memories).await;
    for (prompt, expected) in [
        ("on-call", &["alerts"][..]),
        ("features", &["unification"][..]),
        ("build", &[][..]),
        ("translate the marketing copy into French", &[][..]),
    ] {
        let delivery = fixture.ask("test", prompt).await.expect("recall authority");
        assert!(
            matches!(&delivery, Delivery::Searched(ids) if ids == expected),
            "{prompt}: {delivery:?}"
        );
    }
}

#[compio::test]
async fn labelled_prompts_recall_what_fits_and_stay_quiet_otherwise() {
    let set: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/recall-labelled.json")).unwrap();
    let fixture = fixture(set["memories"].as_array().unwrap()).await;
    fixture
        .known_positive(set["memories"].as_array().unwrap())
        .await;
    let skills = set["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let id = entry["id"].as_str().unwrap();
            let info = serde_json::json!({"id":id,"name":id,"description":entry["description"],"location":format!("/skills/{id}/SKILL.md"),"content":"guidance","autoinvoke":true});
            (
                ycoding_schema::skill::Info::decode(&parse_json(&info.to_string()).unwrap())
                    .unwrap(),
                JsonObject::decode(&parse_json(r#"{"activation":"auto"}"#).unwrap()).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let (mut found, mut noisy_skills, mut noisy_memories) = (Vec::new(), Vec::new(), Vec::new());
    let mut opportunities = Opportunities::default();
    for entry in set["prompts"].as_array().unwrap() {
        let prompt = entry["text"].as_str().unwrap();
        let delivery = fixture.ask("test", prompt).await.expect("recall authority");
        let Some(memories) = opportunities.count(delivery) else {
            continue;
        };
        let ranked = skill::ranked_implicit_async(skills.clone(), prompt.to_owned(), None).await;
        let chosen = ranked
            .first()
            .map(|(index, _, _, _)| skills[*index].0.id.as_str().unwrap().to_owned());
        let (skill, memory) = (entry["skill"].as_str(), entry["memory"].as_str());
        let tail = prompt.chars().rev().take(80).collect::<String>();
        let tail = tail.chars().rev().collect::<String>();
        if skill.is_none() && memory.is_none() {
            if let Some(chosen) = chosen {
                noisy_skills.push(format!("{chosen}: {tail}"));
            }
            if !memories.is_empty() {
                noisy_memories.push(format!("{memories:?}: {tail}"));
            }
        } else if memory.is_some_and(|expected| memories.iter().any(|id| id == expected))
            || skill.is_some_and(|expected| chosen.as_deref() == Some(expected))
        {
            found.push(tail);
        }
    }
    let Opportunities {
        eligible,
        denied,
        skipped,
        budget,
    } = opportunities;
    println!(
        "labelled: eligible {eligible}, denied {denied}, skipped {skipped}, budget {budget}, found {}, irrelevant skills {}, irrelevant memories {}",
        found.len(),
        noisy_skills.len(),
        noisy_memories.len()
    );
    assert!(
        denied == 0 && skipped == 0 && budget == 0,
        "recall is not eligible: eligible {eligible}, denied {denied}, skipped {skipped}, budget {budget}"
    );
    assert!(
        found.len() >= 16 && noisy_skills.len() <= 4 && noisy_memories.len() <= 5,
        "found {}/20, irrelevant skills {}/20, irrelevant memories {}/20\nfound: {found:#?}\nskills: {noisy_skills:#?}\nmemories: {noisy_memories:#?}",
        found.len(),
        noisy_skills.len(),
        noisy_memories.len()
    );
    drop(fixture.recall);
    drop(fixture.root);
}

#[compio::test]
async fn long_prompts_still_find_the_memory_they_name() {
    let set: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/recall-labelled.json")).unwrap();
    let fixture = fixture(set["memories"].as_array().unwrap()).await;
    fixture
        .known_positive(set["memories"].as_array().unwrap())
        .await;
    let filler = "Context from the earlier run, nothing here matters for the request.\n".repeat(20);
    let cases = set["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| Some((entry["text"].as_str()?, entry["memory"].as_str()?)))
        .filter(|(prompt, _)| {
            prompt.split_whitespace().count() > 6 && prompt.encode_utf16().count() <= 1024
        })
        .collect::<Vec<_>>();
    let mut opportunities = Opportunities::default();
    let mut found = 0;
    for (prompt, expected) in &cases {
        let long = format!("{filler}{prompt}\n{filler}");
        assert!(long.encode_utf16().count() > 1024);
        let delivery = fixture.ask("test", &long).await.expect("recall authority");
        let Some(memories) = opportunities.count(delivery) else {
            continue;
        };
        found += usize::from(memories.iter().any(|id| id == expected));
    }
    let Opportunities {
        eligible,
        denied,
        skipped,
        budget,
    } = opportunities;
    println!(
        "long: eligible {eligible}, denied {denied}, skipped {skipped}, budget {budget}, found {found}"
    );
    assert!(
        denied == 0 && skipped == 0 && budget == 0,
        "recall is not eligible: eligible {eligible}, denied {denied}, skipped {skipped}, budget {budget}"
    );
    assert!(found * 4 >= eligible * 3, "found {found}/{eligible}");
    drop(fixture.recall);
    drop(fixture.root);
}

#[compio::test]
async fn an_unknown_agent_is_counted_denied_and_leaves_the_rates_unchanged() {
    let set: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/recall-labelled.json")).unwrap();
    let fixture = fixture(set["memories"].as_array().unwrap()).await;
    let known = set["memories"][0]["id"].as_str().unwrap();
    let relevant = BTreeMap::from([(known.to_owned(), 1)]);
    let mut score = Score::default();
    score.add(&relevant, fixture.ask("test", known).await.unwrap());
    let before = score.json();
    score.add(&relevant, fixture.ask("build", known).await.unwrap());
    let after = score.json();
    assert_eq!(before["eligible"], 1);
    assert_eq!(before["recall_at_5"], 1.0);
    assert_eq!(after["eligible"], 1);
    assert_eq!(after["denied"], 1);
    for rate in ["positives", "recall_at_5", "negatives", "false_hits"] {
        assert_eq!(after[rate], before[rate], "{rate}");
    }
}

#[compio::test]
async fn a_dropped_policy_fixture_is_an_error_instead_of_no_hits() {
    let set: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/recall-labelled.json")).unwrap();
    let mut fixture = fixture(set["memories"].as_array().unwrap()).await;
    let known = set["memories"][0]["id"].as_str().unwrap();
    drop(std::mem::take(&mut fixture._policy));
    assert!(fixture.ask("test", known).await.is_err());
}

mod comparison {
    use crate::compare::compare;
    use serde_json::{Value, json};

    fn record(id: &str, outcome: &str, positive: bool, hit: bool) -> Value {
        json!({
            "id": id,
            "outcome": outcome,
            "positive": positive,
            "hit": (outcome == "searched").then_some(hit),
            "latency_us": 10,
        })
    }

    fn report(records: Vec<Value>) -> Value {
        json!({"short": {"queries": records.clone()}, "long": {"queries": records}})
    }

    fn short(old: Vec<Value>, new: Vec<Value>) -> Value {
        compare(&report(old), &report(new)).unwrap()["short"].clone()
    }

    #[test]
    fn a_budget_refusal_on_one_side_is_left_out_of_both_and_listed_apart() {
        let shape = short(
            vec![
                record("q1", "searched", true, true),
                record("q2", "budget", true, false),
            ],
            vec![
                record("q1", "searched", true, false),
                record("q2", "searched", true, true),
            ],
        );
        assert_eq!(shape["compared"], 1);
        assert_eq!(shape["old"]["recall_at_5"], 1.0);
        assert_eq!(shape["new"]["recall_at_5"], 0.0);
        assert_eq!(shape["old"]["budget"], json!(["q2"]));
        assert_eq!(shape["new"]["budget"], json!([]));
        assert_eq!(shape["old"]["skipped"], json!([]));
    }

    #[test]
    fn a_denial_on_one_side_is_left_out_of_both_and_is_no_correct_silence() {
        let shape = short(
            vec![
                record("q1", "searched", true, true),
                record("q2", "searched", false, true),
            ],
            vec![
                record("q1", "searched", true, true),
                record("q2", "denied", false, false),
            ],
        );
        assert_eq!(shape["compared"], 1);
        assert_eq!(shape["negatives"], 0);
        assert_eq!(shape["old"]["false_hits"], 0);
        assert_eq!(shape["new"]["denied"], json!(["q2"]));
    }

    #[test]
    fn an_id_missing_on_one_side_is_reported_and_not_compared() {
        let shape = short(
            vec![record("q1", "searched", true, true)],
            vec![
                record("q1", "searched", true, true),
                record("q2", "searched", true, true),
            ],
        );
        assert_eq!(shape["questions"], 2);
        assert_eq!(shape["compared"], 1);
        assert_eq!(shape["old"]["missing"], json!(["q2"]));
        assert_eq!(shape["new"]["missing"], json!([]));
    }

    #[test]
    fn a_zero_denominator_has_no_rate() {
        let shape = short(
            vec![record("q1", "skipped", true, false)],
            vec![record("q1", "searched", true, true)],
        );
        assert_eq!(shape["compared"], 0);
        for side in ["old", "new"] {
            assert_eq!(shape[side]["recall_at_5"], "no rate");
            assert_eq!(shape[side]["false_hit_rate"], "no rate");
            assert_eq!(shape[side]["latency"], Value::Null);
        }
    }

    #[test]
    fn a_duplicate_id_stops_the_comparison() {
        let twice = report(vec![
            record("q1", "searched", true, true),
            record("q1", "searched", true, false),
        ]);
        let once = report(vec![record("q1", "searched", true, true)]);
        assert_eq!(
            compare(&twice, &once),
            Err("short: duplicate ID q1".to_owned())
        );
        assert_eq!(
            compare(&once, &twice),
            Err("short: duplicate ID q1".to_owned())
        );
    }
}

#[compio::test]
async fn ambiguous_followups_use_the_current_task_only_and_keep_the_wire_prefix() {
    let corpus = serde_json::json!([
        {"id":"notes/delete","type":"Decision","title":"Session delete","description":"ยังลบ session ไม่ได้","tags":["tombstone"],"body":"Removal records a tombstone."},
        {"id":"notes/web","type":"Decision","title":"Web rendering","description":"A canvas flickers","tags":["canvas"],"body":"Schedule one frame."}
    ]);
    let fixture = fixture(corpus.as_array().unwrap()).await;
    for (turns, expected) in [
        (
            vec!["Fix session delete", "still comes back after reconnect"],
            Some("notes/delete"),
        ),
        (vec!["ยังลบ session ไม่ได้", "ทำต่อ"], Some("notes/delete")),
        (vec!["ทำต่อ"], None),
        (
            vec!["Fix session delete", "Web rendering", "continue"],
            Some("notes/web"),
        ),
        (vec!["Fix session delete", "not session delete"], None),
        (
            vec![
                "Fix session delete",
                "instead, write about baking",
                "continue",
            ],
            None,
        ),
        (vec!["Fix session delete", "notes/web"], Some("notes/web")),
    ] {
        let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
        request.tools.push(llm::ToolDefinition {
            name: "memory".into(),
            description: "Repository knowledge".into(),
            input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        });
        let mut history = Vec::new();
        for (i, token) in turns.iter().enumerate() {
            let message = serde_json::json!({"type":"user","id":format!("msg_{i}"),"time":{"created":1,"consumed":2},"text":token});
            history.push(
                session_message::Info::decode(&parse_json(&message.to_string()).unwrap()).unwrap(),
            );
            request.messages.push(llm::Message::user(*token));
        }
        let wire = |request: &llm::Request| {
            serde_json::from_str::<serde_json::Value>(&ycoding_schema::stringify_json(
                &ycoding_ai::openai_chat::lower(request).unwrap(),
            ))
            .unwrap()
        };
        let prefix = wire(&request);
        let appended = fixture
            .recall
            .append(
                &fixture.session,
                &"test".into(),
                &history,
                &mut request,
                ycoding_core::session::recall::Window {
                    input_limit: 4096,
                    automatic_budget: 768,
                },
                &[],
            )
            .await;
        let mut continuation = llm::Request::new(Route::openai_chat().model("fixture"));
        continuation.tools = request.tools.clone();
        continuation
            .messages
            .extend(turns.iter().map(|turn| llm::Message::user(*turn)));
        let again = fixture
            .recall
            .append_again(
                &fixture.session,
                &"test".into(),
                &mut continuation,
                ycoding_core::session::recall::Again {
                    text: turns.last().unwrap().to_string(),
                    history: &history,
                    window: ycoding_core::session::recall::Window {
                        input_limit: 4096,
                        automatic_budget: 768,
                    },
                    delivered: &[],
                    searched: &Default::default(),
                },
            )
            .await;
        assert_eq!(again.injected, expected.is_some());
        assert_eq!(wire(&continuation), wire(&request));
        let after = wire(&request);
        let sent = after["messages"].as_array().unwrap();
        assert!(sent.starts_with(prefix["messages"].as_array().unwrap()));
        assert_eq!(prefix["tools"], after["tools"]);
        let ids = appended
            .items
            .iter()
            .filter(|item| item.stage == ycoding_schema::recall::Stage::Injected)
            .map(|item| item.id.as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, expected.into_iter().collect::<Vec<_>>(), "{turns:?}");
        assert_eq!(appended.injected, expected.is_some());
        if let Some(id) = expected {
            assert!(sent.last().unwrap().to_string().contains(id));
        } else {
            assert_eq!(after, prefix);
        }
    }
}
