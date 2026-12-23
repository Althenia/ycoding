include!("policy_fixture.rs");

use std::{sync::Arc, time::Duration};
use ycoding_core::tools::policy::{Event, Publisher, permissions::Permissions};
use ycoding_schema::{DomainDecode, permission, project_id::ProjectId};

const BOUND: Duration = Duration::from_secs(10);

fn ask_rule() -> permission::Rule {
    permission::Rule {
        action: "read".into(),
        resource: "*".into(),
        effect: permission::Effect("ask".into()),
    }
}

fn request(session: &ycoding_schema::session_id::SessionId, explicit: bool) -> permission::Request {
    permission::Request {
        id: permission::Id::new("per_modes").unwrap(),
        session_id: session.clone(),
        action: "read".into(),
        resources: vec!["notes/plan.md".into()],
        save: None,
        metadata: explicit.then(|| {
            let ycoding_schema::JsonValue::Object(metadata) =
                ycoding_schema::parse_json(r#"{"requireExplicitDecision":true}"#).unwrap()
            else {
                unreachable!()
            };
            metadata
        }),
        source: None,
        escalation: None,
        coordination_escalation: None,
        root_session_id: None,
        created: None,
    }
}

struct Run {
    finished: bool,
    pending: usize,
    asked: Option<permission::Request>,
    emitted: Vec<String>,
    assessed: Vec<serde_json::Value>,
}

async fn settle(explicit: bool, permissions: &str) -> Run {
    let fixture = Fixture::default();
    fixture.rules.lock().unwrap().push(ask_rule());
    let root = fixture.session_with(
        "ses_root",
        None,
        [permissions, "manual", "manual"],
        false,
        None,
    );
    let (sender, receiver) = async_channel::unbounded::<Event>();
    let publish: Publisher = Arc::new(move |event| {
        let _ = sender.try_send(event);
        Ok(())
    });
    let service = Permissions::new(
        fixture.authority(),
        ProjectId::new("project").unwrap(),
        publish,
    );
    let mut waiting = ycoding_core::exec::spawn({
        let service = service.clone();
        let request = request(&root, explicit);
        async move { service.assert(request, None).await }
    });
    let mut emitted = Vec::new();
    if permissions == "auto" {
        let outcome = ycoding_core::exec::timeout(BOUND, waiting)
            .await
            .expect("an auto ask settles without a human")
            .unwrap();
        assert!(outcome.is_ok());
        while let Ok(event) = receiver.try_recv() {
            emitted.push(event.type_.to_string());
        }
        return Run {
            finished: true,
            pending: service.list().len(),
            asked: None,
            emitted,
            assessed: fixture
                .store
                .snapshot()
                .unwrap()
                .scan::<ycoding_store::session::EventTable>(
                    std::ops::Bound::Unbounded,
                    std::ops::Bound::Unbounded,
                    100,
                )
                .unwrap()
                .into_iter()
                .filter(|event| event.type_.as_str() == Some("session.permission.assessed.1"))
                .map(|event| {
                    serde_json::from_str(&ycoding_schema::stringify_json(&event.data)).unwrap()
                })
                .collect(),
        };
    }
    let asked = ycoding_core::exec::timeout(BOUND, async {
        while let Ok(event) = receiver.recv().await {
            emitted.push(event.type_.to_string());
            if event.type_ == "permission.asked" {
                return permission::Request::decode(&event.data).unwrap();
            }
        }
        panic!("the ask was never published")
    })
    .await
    .expect("the ask reaches a human");
    let run = Run {
        finished: waiting.is_finished(),
        pending: service.list().len(),
        asked: Some(asked),
        emitted,
        assessed: vec![],
    };
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    run
}

#[compio::test]
async fn manual_permissions_wait_for_a_human() {
    for explicit in [false, true] {
        let run = settle(explicit, "manual").await;
        assert!(!run.finished, "the ask waits for a human");
        assert_eq!(run.pending, 1);
        assert!(run.asked.unwrap().escalation.is_none());
        assert_eq!(run.emitted, ["permission.asked"]);
    }
}

#[compio::test]
async fn auto_permissions_approve_ordinary_and_explicit_decision_asks_once() {
    for explicit in [false, true] {
        let run = settle(explicit, "auto").await;
        assert!(run.finished);
        assert_eq!(run.pending, 0);
        assert!(run.asked.is_none());
        assert!(!run.emitted.iter().any(|kind| kind == "permission.asked"));
        assert_eq!(run.assessed.len(), 1);
        assert_eq!(run.assessed[0]["outcome"], "allow");
        assert_eq!(run.assessed[0]["via"], "auto-permission");
        assert_eq!(run.assessed[0]["reply"], "once");
    }
}
