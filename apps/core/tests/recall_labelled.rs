pub mod filesystem_fixture;
mod policy_fixture;

use std::{fs, sync::Arc};
use ycoding_ai::{llm, route::Route};
use ycoding_core::{
    resources::memory::{Limits, Options, Repository, Scope, Service},
    session::{recall::Context, skill},
};
use ycoding_schema::{DomainDecode, JsonObject, parse_json, permission, provider, session_message};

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
    async fn memories(&self, prompt: &str) -> Vec<String> {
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
        self.recall
            .append(
                &self.session,
                &"test".into(),
                &[user],
                &mut request,
                ycoding_core::session::recall::Window {
                    input_limit: 100_000,
                    automatic_budget: 768,
                },
                &[],
            )
            .await
            .items
            .iter()
            .filter(|item| item.stage == ycoding_schema::recall::Stage::Injected)
            .map(|item| item.id.to_utf8().unwrap())
            .collect()
    }
}

#[compio::test]
async fn labelled_prompts_recall_what_fits_and_stay_quiet_otherwise() {
    let set: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/recall-labelled.json")).unwrap();
    let fixture = fixture(set["memories"].as_array().unwrap()).await;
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
    for entry in set["prompts"].as_array().unwrap() {
        let prompt = entry["text"].as_str().unwrap();
        let memories = fixture.memories(prompt).await;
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
    let mut found = 0;
    for (prompt, expected) in &cases {
        let long = format!("{filler}{prompt}\n{filler}");
        assert!(long.encode_utf16().count() > 1024);
        found += usize::from(
            fixture
                .memories(&long)
                .await
                .iter()
                .any(|id| id == expected),
        );
    }
    assert!(
        found * 4 >= cases.len() * 3,
        "found {found}/{}",
        cases.len()
    );
    drop(fixture.recall);
    drop(fixture.root);
}
