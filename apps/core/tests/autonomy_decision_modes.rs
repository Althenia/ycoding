use ycoding_core::session::autonomy::{DecisionChange, DecisionMode, Error, Service, State};
use ycoding_schema::{parse_json, session};
use ycoding_store::{
    Store,
    session::{Document, Task, TaskTable},
};

#[path = "autonomy_support/mod.rs"]
mod support;

use DecisionMode::{Auto, Manual};

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn family(depth: usize) -> Store {
    let store = support::store();
    let names = ["ses_root", "ses_child", "ses_grand"];
    store
        .submit(move |tx| {
            for index in 0..depth {
                let mut row = support::record(names[index]);
                row.parent_id = (index > 0).then(|| names[index - 1].into());
                ycoding_store::session::SessionTable::insert(tx, &row)?;
                if index == 0 {
                    continue;
                }
                TaskTable::insert(
                    tx,
                    &Task {
                        session_id: names[index].into(),
                        parent_id: names[index - 1].into(),
                        parent_assistant_message_id: Some("msg_parent".into()),
                        tool_call_id: Some(format!("call_{index}").as_str().into()),
                        source: Some(
                            ycoding_store::session::Document::from_domain(
                                &ycoding_schema::tool_invocation::Source::Assistant(
                                    ycoding_schema::tool_invocation::AssistantSource {
                                        message_id: ycoding_schema::session_message::Id::new(
                                            "msg_parent",
                                        )
                                        .unwrap(),
                                        call_id: format!("call_{index}").as_str().into(),
                                    },
                                ),
                            )
                            .unwrap(),
                        ),
                        invocation_id: Some(format!("call_{index}").as_str().into()),
                        input_id: format!("msg_input_{index}").as_str().into(),
                        description: "Work".into(),
                        agent: "test".into(),
                        model: Document::<ycoding_schema::model::Ref>::new(
                            parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap(),
                        )?,
                        prompt_digest: "0".repeat(64).as_str().into(),
                        background: 1,
                        delivery: "steer".into(),
                        state: "running".into(),
                        progress: None,
                        progress_time: None,
                        question_id: None,
                        question: None,
                        question_data: None,
                        question_time: None,
                        usage_anchor: None,
                        attempt_started: 0,
                        owner_pid: None,
                        owner_started: None,
                        revision: 0,
                        time_created: 1,
                        time_updated: 1,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}

#[compio::test]
async fn autonomy_changes_reach_managed_descendants_without_session_family_edges() {
    let store = family(3);
    store
        .submit(|tx| {
            for name in ["ses_child", "ses_grand"] {
                let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&name.into())]);
                let mut row = tx
                    .get::<ycoding_store::session::SessionTable>(&key)?
                    .unwrap();
                row.parent_id = None;
                tx.put::<ycoding_store::session::SessionTable>(&row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    let mut changes = service.changes();
    assign(&service, "ses_root", Auto, Manual, Auto).await;
    let mut notified = std::collections::BTreeSet::new();
    for _ in 0..3 {
        let changed =
            ycoding_core::exec::timeout(std::time::Duration::from_secs(5), changes.next())
                .await
                .unwrap()
                .unwrap();
        assert!(notified.insert(changed.as_lossless().clone()));
    }
    assert_eq!(
        notified,
        ["ses_root", "ses_child", "ses_grand"]
            .map(ycoding_schema::LosslessString::from)
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
    );
    assert_eq!(service.effective(&id("ses_grand")).unwrap().answers, Auto);
}

async fn assign(
    service: &Service,
    name: &str,
    permissions: DecisionMode,
    guardrails: DecisionMode,
    answers: DecisionMode,
) {
    service
        .set_decisions(
            &id(name),
            DecisionChange::new(Some(permissions), Some(guardrails), Some(answers)).unwrap(),
        )
        .await
        .unwrap();
}

fn source(value: &Option<ycoding_schema::LosslessString>) -> Option<&str> {
    value.as_ref().and_then(|value| value.as_str())
}

#[compio::test]
async fn a_new_session_resolves_every_category_to_manual_without_inheritance() {
    let store = family(3);
    let service = Service::new(store.client());
    for name in ["ses_root", "ses_child", "ses_grand"] {
        let resolved = service.resolve(&id(name)).unwrap();
        assert_eq!(
            (
                resolved.effective.permissions,
                resolved.effective.guardrails,
                resolved.effective.answers
            ),
            (Manual, Manual, Manual),
            "{name}"
        );
        assert_eq!(source(&resolved.inherited.permissions), None, "{name}");
        assert_eq!(source(&resolved.inherited.answers), None, "{name}");
        assert_eq!(service.get(&id(name)).unwrap(), State::default(), "{name}");
    }
    assert_eq!(
        source(
            &service
                .resolve(&id("ses_root"))
                .unwrap()
                .inherited
                .guardrails
        ),
        None
    );
    for name in ["ses_child", "ses_grand"] {
        assert_eq!(
            source(&service.resolve(&id(name)).unwrap().inherited.guardrails),
            Some("ses_root"),
            "{name}"
        );
    }
}

#[compio::test]
async fn permissions_resolve_auto_over_manual_with_the_local_session_winning_ties() {
    let store = family(3);
    let service = Service::new(store.client());
    let cases = [
        (Auto, Manual, Auto, Some("ses_root")),
        (Manual, Auto, Auto, None),
        (Auto, Auto, Auto, None),
        (Manual, Manual, Manual, None),
    ];
    for (root, child, expected, from) in cases {
        assign(&service, "ses_root", root, Manual, Manual).await;
        assign(&service, "ses_child", child, Manual, Manual).await;
        let resolved = service.resolve(&id("ses_child")).unwrap();
        assert_eq!(
            resolved.effective.permissions, expected,
            "{root:?} {child:?}"
        );
        assert_eq!(
            source(&resolved.inherited.permissions),
            from,
            "{root:?} {child:?}"
        );
        assert_eq!(
            service.effective(&id("ses_child")).unwrap(),
            resolved.effective
        );
    }
    assign(&service, "ses_root", Manual, Manual, Manual).await;
    assign(&service, "ses_child", Auto, Manual, Manual).await;
    assign(&service, "ses_grand", Manual, Manual, Manual).await;
    let grand = service.resolve(&id("ses_grand")).unwrap();
    assert_eq!(grand.effective.permissions, Auto);
    assert_eq!(source(&grand.inherited.permissions), Some("ses_child"));
    assign(&service, "ses_root", Auto, Manual, Manual).await;
    let grand = service.resolve(&id("ses_grand")).unwrap();
    assert_eq!(grand.effective.permissions, Auto);
    assert_eq!(source(&grand.inherited.permissions), Some("ses_child"));
}

#[compio::test]
async fn guardrails_always_follow_the_root_family_choice() {
    let store = family(3);
    let service = Service::new(store.client());
    for root in [Manual, Auto] {
        for local in [Manual, Auto] {
            assign(&service, "ses_root", Manual, root, Manual).await;
            assign(&service, "ses_child", Manual, local, Manual).await;
            assign(&service, "ses_grand", Manual, local, Manual).await;
            for name in ["ses_child", "ses_grand"] {
                let resolved = service.resolve(&id(name)).unwrap();
                assert_eq!(
                    resolved.effective.guardrails, root,
                    "{name} {root:?} {local:?}"
                );
                assert_eq!(source(&resolved.inherited.guardrails), Some("ses_root"));
            }
            assert_eq!(
                service
                    .resolve(&id("ses_root"))
                    .unwrap()
                    .effective
                    .guardrails,
                root
            );
        }
    }
}

#[compio::test]
async fn answers_take_local_or_ancestor_auto() {
    let store = family(3);
    let service = Service::new(store.client());
    let cases = [
        (Auto, Manual, Auto, Some("ses_root")),
        (Manual, Auto, Auto, None),
        (Auto, Auto, Auto, None),
        (Manual, Manual, Manual, None),
    ];
    for (root, child, expected, from) in cases {
        assign(&service, "ses_root", Manual, Manual, root).await;
        assign(&service, "ses_child", Manual, Manual, child).await;
        let resolved = service.resolve(&id("ses_child")).unwrap();
        assert_eq!(resolved.effective.answers, expected, "{root:?} {child:?}");
        assert_eq!(
            source(&resolved.inherited.answers),
            from,
            "{root:?} {child:?}"
        );
        assert_eq!(
            resolved.effective.can_auto_answer(),
            expected == Auto,
            "{root:?} {child:?}"
        );
    }
    assign(&service, "ses_root", Manual, Manual, Auto).await;
    assign(&service, "ses_child", Manual, Manual, Manual).await;
    assign(&service, "ses_grand", Manual, Manual, Manual).await;
    let grand = service.resolve(&id("ses_grand")).unwrap();
    assert_eq!(grand.effective.answers, Auto);
    assert_eq!(source(&grand.inherited.answers), Some("ses_root"));
}

#[compio::test]
async fn categories_resolve_independently_of_each_other() {
    let store = family(2);
    let service = Service::new(store.client());
    assign(&service, "ses_root", Auto, Manual, Auto).await;
    assign(&service, "ses_child", Manual, Manual, Manual).await;
    let child = service.resolve(&id("ses_child")).unwrap().effective;
    assert_eq!(
        (child.permissions, child.guardrails, child.answers),
        (Auto, Manual, Auto)
    );
    assert!(child.can_auto_permission());
    assert!(!child.can_auto_guardrail());
    assert!(child.can_auto_answer());
}

#[compio::test]
async fn a_partial_write_changes_only_the_selected_categories_in_one_revision() {
    let store = support::store();
    let service = Service::new(store.client());
    let before = service.snapshot(&id("ses_one")).unwrap();
    let state = service
        .set_decisions(
            &id("ses_one"),
            DecisionChange::new(Some(Auto), None, Some(Auto)).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        (state.permissions, state.guardrails, state.answers),
        (Auto, Manual, Auto)
    );
    let after = service.snapshot(&id("ses_one")).unwrap();
    assert_eq!(after.sequence, before.sequence + 1);
    assert_eq!(after.state, state);

    let repeated = service
        .set_decisions(
            &id("ses_one"),
            DecisionChange::new(Some(Auto), None, Some(Auto)).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(repeated, state);
    assert_eq!(service.snapshot(&id("ses_one")).unwrap(), after);

    let guardrails = service
        .set_decisions(
            &id("ses_one"),
            DecisionChange::new(None, Some(Auto), None).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            guardrails.permissions,
            guardrails.guardrails,
            guardrails.answers
        ),
        (Auto, Auto, Auto)
    );
    assert_eq!(
        service.snapshot(&id("ses_one")).unwrap().sequence,
        after.sequence + 1
    );
    assert_eq!(service.get(&id("ses_two")).unwrap(), State::default());
}

#[compio::test]
async fn an_empty_change_is_unrepresentable_and_an_unknown_session_is_not_found() {
    assert_eq!(DecisionChange::new(None, None, None), None);
    let store = support::store();
    let service = Service::new(store.client());
    assert!(matches!(
        service
            .set_decisions(
                &id("ses_missing"),
                DecisionChange::new(Some(Auto), None, None).unwrap()
            )
            .await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        service.resolve(&id("ses_missing")),
        Err(Error::NotFound(_))
    ));
}

#[compio::test]
async fn decision_writes_keep_the_goal_and_the_goal_writes_keep_the_decisions() {
    let store = support::store();
    let service = Service::new(store.client());
    assign(&service, "ses_one", Auto, Auto, Manual).await;
    let goal = ycoding_core::session::autonomy::Goal::new("Finish safely", None, None);
    let state = service.set_goal(&id("ses_one"), goal).await.unwrap();
    assert_eq!(
        (state.permissions, state.guardrails, state.answers),
        (Auto, Auto, Manual)
    );
    let changed = service
        .set_decisions(
            &id("ses_one"),
            DecisionChange::new(Some(Manual), None, None).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(changed.goal, state.goal);
    let effective = service.effective(&id("ses_one")).unwrap();
    assert!(effective.goal_active);
    assert!(!effective.can_auto_permission() && effective.can_auto_guardrail());
}

#[compio::test]
async fn persisted_yolo_categories_decode_as_auto_and_writes_never_contain_yolo() {
    let store = support::store();
    store
        .submit(|tx| {
            let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_one".into())]);
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            row.autonomy = Some(
                ycoding_schema::parse_json(
                    r#"{"mode":"normal","permissions":"yolo","guardrails":"manual","answers":"yolo"}"#,
                )
                .unwrap(),
            );
            tx.put::<ycoding_store::session::SessionTable>(&row)?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    let state = service.get(&id("ses_one")).unwrap();
    assert_eq!(
        (state.permissions, state.guardrails, state.answers),
        (Auto, Manual, Auto)
    );
    let effective = service.effective(&id("ses_one")).unwrap();
    assert!(effective.can_auto_permission() && effective.can_auto_answer());
    let written = service
        .set_decisions(
            &id("ses_one"),
            DecisionChange::new(None, Some(Auto), None).unwrap(),
        )
        .await
        .unwrap();
    let encoded = ycoding_schema::stringify_json(&written.encode());
    assert!(!encoded.contains("yolo"), "{encoded}");
    for category in ["permissions", "guardrails", "answers"] {
        assert!(
            encoded.contains(&format!(r#""{category}":"auto""#)),
            "{encoded}"
        );
    }
}

#[compio::test]
async fn approve_for_me_round_trips_and_follows_auto_over_approve_for_me_over_manual_precedence() {
    use ycoding_core::session::autonomy::DecisionMode::ApproveForMe;

    assert_eq!(ApproveForMe.as_str(), "approve_for_me");
    assert_eq!(DecisionMode::parse("approve_for_me"), Some(ApproveForMe));

    let store = family(3);
    let service = Service::new(store.client());
    let mut changes = service.changes();

    let updated = service
        .set_decisions(
            &id("ses_root"),
            DecisionChange::new(Some(ApproveForMe), Some(ApproveForMe), Some(ApproveForMe))
                .unwrap(),
        )
        .await
        .unwrap();
    let encoded = ycoding_schema::stringify_json(&updated.encode());
    for category in ["permissions", "guardrails", "answers"] {
        assert!(
            encoded.contains(&format!(r#""{category}":"approve_for_me""#)),
            "{encoded}"
        );
    }
    assert_eq!(changes.next().await, Some(id("ses_root")));
    let effective = service.effective(&id("ses_root")).unwrap();
    assert!(effective.can_review_permission());
    assert!(effective.can_review_guardrail());
    assert!(effective.can_review_answer());
    assert!(!effective.can_auto_permission());
    assert!(!effective.can_auto_guardrail());
    assert!(!effective.can_auto_answer());
    assert!(
        updated
            .approve_for_me_notice()
            .is_some_and(|text| text.contains("reviewer model") && text.contains("escalates"))
    );
    let with_goal = service
        .set_goal(
            &id("ses_root"),
            ycoding_core::session::autonomy::Goal::new("Ship feature", None, None),
        )
        .await
        .unwrap();
    let reminder = with_goal.goal_reminder().unwrap();
    assert!(
        reminder.contains("Answers are Approve for me"),
        "{reminder}"
    );
    assert!(reminder.contains("reviewer model"), "{reminder}");

    let permission_cases = [
        (Manual, ApproveForMe, ApproveForMe, None),
        (ApproveForMe, Manual, ApproveForMe, Some("ses_root")),
        (ApproveForMe, ApproveForMe, ApproveForMe, None),
        (Auto, ApproveForMe, Auto, Some("ses_root")),
        (ApproveForMe, Auto, Auto, None),
    ];
    for (root, child, expected, from) in permission_cases {
        assign(&service, "ses_root", root, Manual, root).await;
        assign(&service, "ses_child", child, Manual, child).await;
        let resolved = service.resolve(&id("ses_child")).unwrap();
        assert_eq!(
            resolved.effective.permissions, expected,
            "{root:?} {child:?}"
        );
        assert_eq!(
            source(&resolved.inherited.permissions),
            from,
            "{root:?} {child:?}"
        );
        assert_eq!(resolved.effective.answers, expected, "{root:?} {child:?}");
        assert_eq!(
            source(&resolved.inherited.answers),
            from,
            "{root:?} {child:?}"
        );
    }

    assign(&service, "ses_root", Manual, ApproveForMe, Manual).await;
    assign(&service, "ses_child", ApproveForMe, Auto, ApproveForMe).await;
    assign(&service, "ses_grand", Manual, Manual, Manual).await;
    let grand = service.resolve(&id("ses_grand")).unwrap();
    assert_eq!(grand.effective.permissions, ApproveForMe);
    assert_eq!(source(&grand.inherited.permissions), Some("ses_child"));
    assert_eq!(grand.effective.answers, ApproveForMe);
    assert_eq!(source(&grand.inherited.answers), Some("ses_child"));
    assert_eq!(grand.effective.guardrails, ApproveForMe);
    assert_eq!(source(&grand.inherited.guardrails), Some("ses_root"));

    assign(&service, "ses_root", Auto, ApproveForMe, Auto).await;
    let grand = service.resolve(&id("ses_grand")).unwrap();
    assert_eq!(grand.effective.permissions, Auto);
    assert_eq!(source(&grand.inherited.permissions), Some("ses_root"));
    assert_eq!(grand.effective.answers, Auto);
    assert_eq!(source(&grand.inherited.answers), Some("ses_root"));
}

#[compio::test]
async fn committed_policy_survives_a_full_notification_snapshot_pool() {
    let store = family(3);
    let client = store.client();
    let service = Service::new(client.clone());
    let mut changes = service.changes();
    let mut held = Vec::new();
    loop {
        match client.snapshot() {
            Ok(snapshot) => held.push(snapshot),
            Err(ycoding_store::Error::SnapshotLimit) => break,
            Err(error) => panic!("unexpected snapshot failure: {error}"),
        }
    }
    let change = DecisionChange::new(Some(Auto), Some(Manual), Some(Auto)).unwrap();
    let receipt = service.set_decisions(&id("ses_root"), change).await;
    drop(held);
    assert_eq!(service.effective(&id("ses_grand")).unwrap().answers, Auto);
    assert!(receipt.is_ok(), "commit reported as failed: {receipt:?}");
    for member in ["ses_root", "ses_child", "ses_grand"] {
        assert_eq!(
            ycoding_core::exec::timeout(std::time::Duration::from_secs(2), changes.next())
                .await
                .unwrap(),
            Some(id(member))
        );
    }
}
