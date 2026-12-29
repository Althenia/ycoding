#[path = "guardrail_service_decisions_support/autonomy.rs"]
mod autonomy_support;
mod support {
    include!("guardrail_service_decisions_support/mod.rs");
    include!("guardrail_service_decisions_support/events.rs");
}

use std::{ops::Bound, sync::Arc, time::Duration};
use support::Harness;
use ycoding_core::{
    process::guardrails::{self, CustomLayer, Guardrails, Input, Limits, Settings},
    tools::policy::{Effect, Wait, permissions},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, guardrail, parse_json, permission,
    session_id::SessionId,
    session_review::{Payload, Reason},
    stringify_json,
};
use ycoding_store::{IndexOrder, IndexQuery, KeyPart, session::EventTable, tuple_key};

const COMMAND: &str = "TOKEN=synthetic-secret touch /outside/private-target";

fn custom(config: &mut Settings, decision: &str, action: &str, resource: &str) {
    let rule = guardrail::Rule::decode(&parse_json(&format!(
        r#"{{"id":"custom.boundary","source":"custom","decision":"{decision}","actions":["{action}"],"resources":["{resource}"],"reason":"Synthetic policy","priority":0}}"#
    )).unwrap()).unwrap();
    config.custom = Arc::new(move || {
        vec![CustomLayer {
            rules: vec![rule.clone()],
            invalid_files: vec![],
        }]
    });
}

fn settings() -> Settings {
    let mut settings = Settings {
        workdir: "/workspace/project".into(),
        custom: Arc::new(Vec::new),
        enabled: true,
        limits: Limits::default(),
    };
    custom(&mut settings, "ask", "shell", "*touch /outside/*");
    settings
}

fn invalid() -> Settings {
    Settings {
        custom: Arc::new(|| {
            vec![CustomLayer {
                rules: vec![],
                invalid_files: vec!["/synthetic/invalid-rule.md".into()],
            }]
        }),
        ..settings()
    }
}

fn service(harness: &Harness, settings: Settings) -> Guardrails {
    Guardrails::new(
        harness.fixture.authority(),
        settings,
        harness.publish.clone(),
    )
    .with_reviews(harness.review_policy())
}

fn input(session: &SessionId, command: &str) -> Input {
    Input {
        session_id: session.clone(),
        action: "shell".into(),
        resources: vec![command.into()],
        metadata: None,
        skip_review: false,
        holder: None,
        source: Some(guardrail::Source::Assistant(
            ycoding_schema::tool_invocation::AssistantSource {
                message_id: ycoding_schema::session_message::Id::new("msg_synthetic_source")
                    .unwrap(),
                call_id: "call_synthetic_source".into(),
            },
        )),
    }
}

async fn settled(
    wait: Wait<Result<guardrails::Reservation, guardrails::Error>>,
) -> Result<guardrails::Reservation, guardrails::Error> {
    ycoding_core::exec::timeout(Duration::from_secs(5), wait)
        .await
        .expect("guardrail settlement timed out")
        .expect("guardrail sender dropped")
}

fn durable(harness: &Harness, session: &SessionId, kind: &str) -> Vec<JsonValue> {
    let prefix = tuple_key(&[
        KeyPart::String(session.as_lossless()),
        KeyPart::String(&kind.into()),
    ]);
    harness
        .fixture
        .store
        .snapshot()
        .unwrap()
        .index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 128,
            },
        )
        .unwrap()
        .into_iter()
        .map(|row| row.record.data)
        .collect()
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = value else {
        panic!("expected object")
    };
    object
        .get(&key.into())
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn private_provenance(events: &[JsonValue]) {
    for event in events {
        let text = stringify_json(event);
        for excluded in ["synthetic-secret", COMMAND, "/outside/private-target"] {
            assert!(
                !text.contains(excluded),
                "durable provenance leaked {excluded}"
            );
        }
    }
}

#[compio::test]
async fn manual_waits_for_a_human_and_auto_approves_every_ask_from_readable_rules() {
    for (mode, deferred) in [("manual", false), ("auto", false), ("auto", true)] {
        for (config, readable) in [(settings(), true), (invalid(), false)] {
            let harness = Harness::new();
            let root = harness.fixture.session_with(
                "ses_root",
                None,
                ["manual", mode, "manual"],
                false,
                None,
            );
            if deferred {
                harness.autonomy().set_defer(&root, true).await.unwrap();
            }
            let service = service(&harness, config);
            let admission = service.assert(input(&root, COMMAND)).unwrap();
            if mode == "auto" && readable {
                assert_eq!(admission.effect, Effect::Allow, "{mode} {deferred}");
                assert!(admission.request.is_none());
                admission.reservation.unwrap().release();
                let decided =
                    guardrail::DecidedData::decode(&harness.event("guardrail.decided").await)
                        .unwrap();
                assert_eq!(decided.decision, guardrail::Decision::Allow);
            } else if deferred {
                assert_eq!(admission.effect, Effect::Ask, "{mode} {readable}");
                assert!(matches!(
                    settled(admission.wait.unwrap()).await,
                    Err(guardrails::Error::Deferred { .. })
                ));
                assert_eq!(harness.reviews.list(&root).unwrap().len(), 1);
                assert!(durable(&harness, &root, "session.guardrail.approved.1").is_empty());
                assert!(durable(&harness, &root, "session.guardrail.approved.2").is_empty());
                continue;
            } else {
                assert_eq!(admission.effect, Effect::Ask);
                let request = admission.request.unwrap();
                assert!(request.escalation.is_none());
                service
                    .reply(&root, &request.id, guardrail::Reply::Once)
                    .unwrap();
                settled(admission.wait.unwrap()).await.unwrap().release();
            }
            assert!(harness.reviews.list(&root).unwrap().is_empty());
            assert!(durable(&harness, &root, "session.guardrail.escalated.1").is_empty());
            assert!(durable(&harness, &root, "session.guardrail.approved.1").is_empty());
            assert!(durable(&harness, &root, "session.guardrail.approved.2").is_empty());
        }
    }
}

#[compio::test]
async fn manual_with_defer_moves_the_review_to_the_review_box() {
    let harness = Harness::new();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    harness.autonomy().set_defer(&root, true).await.unwrap();
    let service = service(&harness, settings());
    let admission = service.assert(input(&root, COMMAND)).unwrap();
    assert!(matches!(
        settled(admission.wait.unwrap()).await,
        Err(guardrails::Error::Deferred { .. })
    ));
    let items = harness.reviews.list(&root).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].deferral.reason, Reason::Disabled);
    let Payload::Guardrail(payload) = &items[0].deferral.payload else {
        panic!("guardrail payload")
    };
    assert!(!payload.hard_review);
    assert!(payload.directories.is_empty());
    assert_eq!(
        payload.rule_ids,
        vec![LosslessString::from("custom.boundary")]
    );
    assert!(service.for_session(&root).unwrap().is_empty());
    assert_eq!(
        payload.resources,
        vec![LosslessString::from(
            "TOKEN=[redacted] touch /outside/private-target"
        )]
    );
}

#[compio::test]
async fn deny_rules_block_in_every_mode_even_with_skip_review() {
    for mode in ["manual", "auto"] {
        for deferred in [false, true] {
            let harness = Harness::new();
            let root =
                harness
                    .fixture
                    .session_with("ses_root", None, ["auto", mode, "auto"], true, None);
            if deferred {
                harness.autonomy().set_defer(&root, true).await.unwrap();
            }
            let mut config = settings();
            custom(&mut config, "deny", "shell", "*");
            let service = service(&harness, config);
            let mut request = input(&root, COMMAND);
            request.skip_review = true;
            assert!(matches!(
                service.assert(request),
                Err(guardrails::Error::Blocked(_))
            ));
            assert!(harness.reviews.list(&root).unwrap().is_empty());
        }
    }
}

#[compio::test]
async fn always_from_the_review_box_approves_the_rule_ids_for_the_whole_family() {
    let harness = Harness::new();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    let child = harness
        .fixture
        .session("ses_child", Some("ses_root"), 0, false, None);
    harness.autonomy().set_defer(&child, true).await.unwrap();
    let service = service(&harness, settings());
    let admission = service.assert(input(&child, COMMAND)).unwrap();
    assert!(matches!(
        settled(admission.wait.unwrap()).await,
        Err(guardrails::Error::Deferred { .. })
    ));
    let item = harness.reviews.list(&child).unwrap().pop().unwrap();
    harness
        .reviews
        .decide(ycoding_core::session::review::DecideInput {
            session_id: child.clone(),
            item_id: item.deferral.item_id,
            decision: ycoding_schema::session_review::Decision::decode(
                &parse_json(r#"{"kind":"guardrail","reply":"always"}"#).unwrap(),
            )
            .unwrap(),
            now: 40,
        })
        .await
        .unwrap();
    assert!(durable(&harness, &root, "session.guardrail.approved.1").is_empty());
    let approved = durable(&harness, &root, "session.guardrail.approved.2");
    assert_eq!(approved.len(), 1);
    assert_eq!(
        field(&approved[0], "ruleIDs"),
        &parse_json(r#"["custom.boundary"]"#).unwrap()
    );
    for session in [&root, &child] {
        let admitted = service
            .assert(input(session, "touch /outside/other"))
            .unwrap();
        assert_eq!(admitted.effect, Effect::Allow);
        admitted.reservation.unwrap().release();
        assert_eq!(
            service
                .evaluate(&input(session, "other && touch /outside/other"))
                .unwrap()
                .effect,
            Effect::Ask
        );
    }
    assert!(!stringify_json(&approved[0]).contains("synthetic-secret"));
}

#[compio::test]
async fn auto_reconciles_a_pending_child_once_without_crossing_session_ownership() {
    let harness = Harness::new();
    let root = harness.fixture.session_with(
        "ses_root",
        None,
        ["manual", "manual", "manual"],
        false,
        None,
    );
    let child = harness
        .fixture
        .session("ses_child", Some("ses_root"), 0, false, None);
    let unrelated = harness
        .fixture
        .session("ses_unrelated", None, 0, false, None);
    let service = service(&harness, settings());
    let admission = service.assert(input(&child, COMMAND)).unwrap();
    let asked = admission.request.unwrap();
    assert!(matches!(
        service.reply(&unrelated, &asked.id, guardrail::Reply::Once),
        Err(guardrails::Error::NotFound)
    ));
    assert_eq!(service.reconcile_autonomy(&unrelated).unwrap(), 0);
    assert_eq!(service.for_session(&root).unwrap().len(), 1);
    harness
        .autonomy()
        .set_decisions(
            &root,
            ycoding_core::session::autonomy::DecisionChange::new(
                None,
                Some(ycoding_core::session::autonomy::DecisionMode::Auto),
                None,
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(service.reconcile_autonomy(&child).unwrap(), 1);
    assert_eq!(service.reconcile_autonomy(&child).unwrap(), 0);
    settled(admission.wait.unwrap()).await.unwrap().release();
    let replied =
        guardrail::RepliedData::decode(&harness.event("guardrail.replied").await).unwrap();
    assert_eq!(replied.session_id, child);
    assert_eq!(replied.request_id, asked.id);
    assert_eq!(replied.reply, guardrail::Reply::Once);
    assert!(replied.decided_by.is_none());
    assert!(replied.authority.is_none());
    assert!(replied.choice.is_none());
    assert!(replied.grades.is_none());
    assert!(matches!(
        service.reply(&root, &asked.id, guardrail::Reply::Reject),
        Err(guardrails::Error::NotFound)
    ));
    assert!(service.for_session(&root).unwrap().is_empty());
    assert!(durable(&harness, &root, "session.guardrail.decided.1").is_empty());
    assert!(durable(&harness, &root, "session.guardrail.approved.1").is_empty());
    assert!(durable(&harness, &root, "session.guardrail.approved.2").is_empty());
}

#[compio::test]
async fn guardrails_auto_does_not_change_manual_permission_asks_or_denies() {
    let harness = Harness::new();
    let root =
        harness
            .fixture
            .session_with("ses_root", None, ["manual", "auto", "manual"], false, None);
    let service = service(&harness, settings());
    let admission = service.assert(input(&root, COMMAND)).unwrap();
    assert_eq!(admission.effect, Effect::Allow);
    let reservation = admission.reservation.unwrap();
    let permissions = harness.fixture.permissions();
    let request = |id: &str| permission::Request {
        id: permission::Id::new(id).unwrap(),
        session_id: root.clone(),
        action: "shell".into(),
        resources: vec![COMMAND.into()],
        save: None,
        metadata: None,
        source: None,
        escalation: None,
        coordination_escalation: None,
        root_session_id: None,
        created: None,
    };
    let pending = permissions.ask(request("per_ask"), None).unwrap();
    assert_eq!(pending.effect, Effect::Ask);
    drop(pending);
    harness
        .fixture
        .rules
        .lock()
        .unwrap()
        .push(permission::Rule {
            action: "shell".into(),
            resource: "*".into(),
            effect: permission::Effect("deny".into()),
        });
    assert!(matches!(
        permissions.assert(request("per_deny"), None).await,
        Err(permissions::Error::Blocked { .. })
    ));
    reservation.release();
}

#[compio::test]
async fn auto_waits_for_shell_capacity_and_cannot_exceed_subagent_capacity() {
    let harness = Harness::new();
    let root =
        harness
            .fixture
            .session_with("ses_root", None, ["manual", "auto", "manual"], false, None);
    let mut config = settings();
    config.limits.shells = 1;
    config.limits.subagents = 1;
    custom(&mut config, "ask", "subagent", "reviewed");
    let service = service(&harness, config);
    let running = service
        .assert(input(&root, "echo ready"))
        .unwrap()
        .reservation
        .unwrap();
    let admission = service.assert(input(&root, COMMAND)).unwrap();
    assert_eq!(admission.effect, Effect::Allow);
    assert!(admission.request.is_none());
    let mut wait = admission.wait.unwrap();
    assert!(
        std::future::poll_fn(|context| std::task::Poll::Ready(
            std::future::Future::poll(std::pin::Pin::new(&mut wait), context).is_pending()
        ))
        .await
    );
    running.release();
    settled(wait).await.unwrap().release();
    let subagent = |resource: &str| Input {
        action: "subagent".into(),
        ..input(&root, resource)
    };
    let running = service
        .assert(subagent("running"))
        .unwrap()
        .reservation
        .unwrap();
    assert!(matches!(
        service.assert(subagent("reviewed")),
        Err(guardrails::Error::CapExceeded {
            counter: "subagents",
            current: 1,
            limit: 1,
            ..
        })
    ));
    running.release();
}

#[compio::test]
async fn auto_withdraws_deferred_guardrails_even_while_defer_stays_on_without_replay_or_a_grant() {
    let harness = Harness::new();
    let root = harness.fixture.session_with(
        "ses_root",
        None,
        ["manual", "manual", "manual"],
        false,
        None,
    );
    harness.autonomy().set_defer(&root, true).await.unwrap();
    let service = service(&harness, settings());
    let admission = service.assert(input(&root, COMMAND)).unwrap();
    assert!(matches!(
        settled(admission.wait.unwrap()).await,
        Err(guardrails::Error::Deferred { .. })
    ));
    let items = harness.reviews.list(&root).unwrap();
    assert_eq!(items.len(), 1);
    harness
        .autonomy()
        .set_decisions(
            &root,
            ycoding_core::session::autonomy::DecisionChange::new(
                None,
                Some(ycoding_core::session::autonomy::DecisionMode::Auto),
                None,
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        harness.reviews.reconcile_autonomy(&root, 20).await.unwrap(),
        1
    );
    assert_eq!(
        harness.reviews.reconcile_autonomy(&root, 21).await.unwrap(),
        0
    );
    assert!(harness.reviews.list(&root).unwrap().is_empty());
    let withdrawn = durable(&harness, &root, "session.review.withdrawn.1");
    assert_eq!(withdrawn.len(), 1);
    assert_eq!(
        field(&withdrawn[0], "reason"),
        &JsonValue::String("autonomy".into())
    );
    assert_eq!(
        field(&withdrawn[0], "itemID"),
        &items[0].deferral.item_id.encode()
    );
    private_provenance(&withdrawn);
    let decision = ycoding_schema::session_review::Decision::decode(
        &parse_json(r#"{"kind":"guardrail","reply":"once"}"#).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        harness
            .reviews
            .decide(ycoding_core::session::review::DecideInput {
                session_id: root.clone(),
                item_id: items[0].deferral.item_id.clone(),
                decision,
                now: 22,
            })
            .await,
        Err(ycoding_core::session::review::Error::Conflict {
            reason: ycoding_core::session::review::Conflict::Withdrawn,
            ..
        })
    ));
    assert!(service.for_session(&root).unwrap().is_empty());
    assert!(durable(&harness, &root, "session.guardrail.approved.1").is_empty());
    assert!(durable(&harness, &root, "session.guardrail.approved.2").is_empty());
    assert!(durable(&harness, &root, "session.review.consumed.1").is_empty());
}
