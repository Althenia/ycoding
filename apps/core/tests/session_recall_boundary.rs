pub mod filesystem_fixture;
mod policy_fixture;

use std::{fs, sync::Arc};
use ycoding_ai::{llm, route::Route};
use ycoding_core::{
    resources::memory::{Limits, Options, Repository, Scope, Service},
    session::recall::Context,
};
use ycoding_schema::{DomainDecode, parse_json, permission, provider, session_message};

#[compio::test]
async fn repository_references_obey_current_authority_and_never_modify_the_stable_prefix() {
    let root = filesystem_fixture::Fixture::new();
    let path = &root.0;
    let git = path.join(".git");
    fs::create_dir(&git).unwrap();
    let service = Arc::new(
        Service::with_clock(
            Options {
                home: path.clone(),
                data: path.join("data"),
                directory: path.clone(),
                repository: Some(Repository {
                    directory: path.clone(),
                    common_directory: git,
                    worktrees: vec![path.clone()],
                }),
                limits: Limits::default(),
            },
            Box::new(|| {
                chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc)
            }),
        )
        .unwrap(),
    );
    let bytes = "---\ntype: Decision\n---\nThe cobalt canary is ready.\n";
    for id in ["checks/first", "checks/second"] {
        service
            .write(Scope::Repository, id, bytes, None, false)
            .await
            .unwrap();
    }
    service
        .write(
            Scope::Knowledge,
            "other",
            "---\ntype: Decision\n---\ncobalt canary shared-only marker\n",
            None,
            false,
        )
        .await
        .unwrap();
    let p = policy_fixture::Fixture::default();
    let session = p.session("ses_recall", None, 0, false, None);
    let recall = Context {
        memory: service.clone(),
        ranking: None,
        permissions: p.permissions(),
    };
    let mut prefix = llm::Request::new(llm::Model {
        id: "fixture".into(),
        provider: provider::Id("fixture".into()),
        route: Arc::new(Route::openai_chat()),
        defaults: Default::default(),
        tool_schema: None,
        supports_temperature: true,
    });
    prefix.messages.push(llm::Message::user("cobalt canary"));
    prefix.tools.push(llm::ToolDefinition {
        name: "memory".into(),
        description: "Read references".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    let user=session_message::Info::decode(&parse_json(r#"{"type":"user","id":"msg_cobalt","time":{"created":1,"consumed":2},"text":"cobalt canary"}"#).unwrap()).unwrap();
    let rules = |effect: &str| {
        *p.rules.lock().unwrap()=permission::Ruleset::decode(&parse_json(&format!(r#"[{{"action":"memory","resource":"*","effect":"allow"}},{{"action":"memory_read","resource":"*","effect":"{effect}"}}]"#)).unwrap()).unwrap();
    };
    rules("allow");
    let mut request = prefix.clone();
    let appended = recall
        .append(
            &session,
            &"test".into(),
            std::slice::from_ref(&user),
            &mut request,
            ycoding_core::session::recall::Window {
                input_limit: 4096,
                automatic_budget: 2048,
            },
            &[],
        )
        .await;
    assert!(appended.injected);
    assert!(
        appended
            .items
            .iter()
            .all(|item| item.stage == ycoding_schema::recall::Stage::Injected)
    );
    assert_eq!(request.messages.len(), 2);
    assert_eq!(request.messages[0], prefix.messages[0]);
    assert_eq!(request.tools, prefix.tools);
    let [llm::Part::Text(text)] = request.messages[1].content.as_slice() else {
        panic!("expected a single reference message")
    };
    let text = text.text.to_utf8().unwrap();
    assert_eq!(text.matches("The cobalt canary is ready.").count(), 1);
    assert!(text.contains("checks/first") && text.contains("checks/second"));
    assert!(!text.contains("shared-only marker"));
    assert!(text.contains("body-phrase") && text.contains("lexical"));
    let root = service.status(Scope::Repository).unwrap().root;
    for (id, metadata) in [
        ("old", "status: deprecated\n"),
        ("replaced", "status: deprecated\nsuperseded_by: old.md\n"),
        ("stale", "stale_after: 2000-01-01\n"),
    ] {
        fs::write(
            root.join(format!("{id}.md")),
            format!("---\ntype: Decision\n{metadata}---\nvermillion kestrel {id}\n"),
        )
        .unwrap();
    }
    let mut lifecycle_user = user.clone();
    if let session_message::Info::User(item) = &mut lifecycle_user {
        item.text = "vermillion kestrel".into();
    }
    let mut lifecycle_request = prefix.clone();
    let lifecycle = recall
        .append(
            &session,
            &"test".into(),
            &[lifecycle_user],
            &mut lifecycle_request,
            ycoding_core::session::recall::Window {
                input_limit: 4096,
                automatic_budget: 2048,
            },
            &[],
        )
        .await;
    assert!(!lifecycle.injected);
    assert_eq!(lifecycle.items.len(), 3);
    assert!(
        lifecycle
            .items
            .iter()
            .all(|item| item.stage == ycoding_schema::recall::Stage::Rejected)
    );
    let mut weak = user.clone();
    if let session_message::Info::User(item) = &mut weak {
        item.text = "ready".into();
    }
    let mut abstained = prefix.clone();
    let appended = recall
        .append(
            &session,
            &"test".into(),
            &[weak],
            &mut abstained,
            ycoding_core::session::recall::Window {
                input_limit: 4096,
                automatic_budget: 2048,
            },
            &[],
        )
        .await;
    assert!(!appended.injected);
    assert_eq!(abstained.messages, prefix.messages);
    let mut clipped = prefix.clone();
    let appended = recall
        .append(
            &session,
            &"test".into(),
            std::slice::from_ref(&user),
            &mut clipped,
            ycoding_core::session::recall::Window {
                input_limit: 4096,
                automatic_budget: 8,
            },
            &[],
        )
        .await;
    assert!(!appended.injected);
    assert_eq!(clipped.messages, prefix.messages);
    for effect in ["ask", "deny"] {
        rules(effect);
        let mut request = prefix.clone();
        recall
            .append(
                &session,
                &"test".into(),
                std::slice::from_ref(&user),
                &mut request,
                ycoding_core::session::recall::Window {
                    input_limit: 4096,
                    automatic_budget: 2048,
                },
                &[],
            )
            .await;
        assert_eq!(request.messages, prefix.messages);
    }
    assert!(p.events.lock().unwrap().is_empty());
    rules("deny");
    let denied = recall
        .append(
            &session,
            &"test".into(),
            std::slice::from_ref(&user),
            &mut prefix.clone(),
            ycoding_core::session::recall::Window {
                input_limit: 4096,
                automatic_budget: 768,
            },
            &[],
        )
        .await;
    assert_eq!(
        denied.abstention,
        Some(ycoding_schema::recall::Abstention::Denied)
    );
    rules("allow");
    service
        .configure(Limits {
            enabled: false,
            ..Limits::default()
        })
        .unwrap();
    let mut request = prefix.clone();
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
    assert_eq!(request.messages, prefix.messages);
}

#[compio::test]
async fn rejected_and_duplicate_entries_do_not_hide_smaller_authorized_references() {
    use ycoding_core::session::recall::{Window, message_tokens};
    use ycoding_schema::recall::{Rejection, Stage};
    let root = filesystem_fixture::Fixture::new();
    let git = root.0.join(".git");
    fs::create_dir(&git).unwrap();
    let memory = Arc::new(
        Service::new(Options {
            directory: root.0.clone(),
            home: root.0.clone(),
            data: root.0.join("data"),
            repository: Some(Repository {
                directory: root.0.clone(),
                common_directory: git,
                worktrees: vec![root.0.clone()],
            }),
            limits: Limits::default(),
        })
        .unwrap(),
    );
    let path = memory.status(Scope::Repository).unwrap().root;
    fs::create_dir_all(&path).unwrap();
    for index in 0..36 {
        let stale = if index < 33 {
            "status: deprecated\n"
        } else {
            ""
        };
        let text = if index == 34 {
            "x".repeat(8000)
        } else {
            format!("Eligible context {index}")
        };
        fs::write(
            path.join(format!("case{index}.md")),
            format!("---\ntype: Fact\ntitle: Quartz status\n{stale}---\n{text}\n"),
        )
        .unwrap();
    }
    let seen = memory.read(Scope::Repository, "case33").unwrap();
    let delivered = [(seen.id, format!("sha256:{}", seen.digest))];
    let p = policy_fixture::Fixture::default();
    let session = p.session("ses_fitting", None, 0, false, None);
    *p.rules.lock().unwrap()=permission::Ruleset::decode(&parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
    let recall = Context {
        memory,
        ranking: None,
        permissions: p.permissions(),
    };
    let user=session_message::Info::decode(&parse_json(r#"{"type":"user","id":"msg_fit","time":{"created":1,"consumed":2},"text":"Quartz status"}"#).unwrap()).unwrap();
    let mut request = llm::Request::new(Route::openai_chat().model("fixture"));
    request.messages.push(llm::Message::user("Quartz status"));
    request.tools.push(llm::ToolDefinition {
        name: "memory".into(),
        description: "Read".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    });
    let mut cost = 0;
    for i in 0..4 {
        let mut prepared = request.clone();
        let budget = match i {
            0 => 768,
            1 => cost,
            2 => cost - 1,
            _ => 0,
        };
        let result = recall
            .append(
                &session,
                &"test".into(),
                std::slice::from_ref(&user),
                &mut prepared,
                Window {
                    input_limit: 4096,
                    automatic_budget: budget,
                },
                &delivered,
            )
            .await;
        assert_eq!(result.injected, i < 2);
        if i < 2 {
            assert_eq!(
                result
                    .items
                    .iter()
                    .filter(|item| item.stage == Stage::Injected)
                    .map(|item| item.id.as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["case35"]
            );
            assert!(
                result
                    .items
                    .iter()
                    .any(|item| item.rejection == Some(Rejection::Duplicate))
            );
            assert!(
                result
                    .items
                    .iter()
                    .any(|item| item.rejection == Some(Rejection::OverBudget))
            );
            cost = message_tokens(prepared.messages.last().unwrap());
            assert!(cost <= budget);
        } else {
            assert_eq!(request.messages, prepared.messages);
        }
    }
}
