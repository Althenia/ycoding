use super::*;
use ycoding_core::{
    session::review::{
        self, ChildAnswer, Delivery, DeliveryError, DeliveryFuture, RecoveryResolution,
    },
    tools::policy::Reviews,
};
use ycoding_schema::{
    domain,
    session_review::{Kind, Origin, Payload, Reason, SubagentQuestionPayload},
    stringify_json,
};

#[derive(Default)]
struct NoDelivery;
impl Delivery for NoDelivery {
    fn wake(&self, _: &session::Id) {}
    fn answer_child<'a>(&'a self, _: ChildAnswer) -> DeliveryFuture<'a> {
        Box::pin(async { Err(DeliveryError::Conflict("unexpected review delivery".into())) })
    }
    fn resolve_recovery<'a>(&'a self, _: RecoveryResolution) -> DeliveryFuture<'a> {
        Box::pin(async {
            Err(DeliveryError::Conflict(
                "unexpected recovery delivery".into(),
            ))
        })
    }
}

fn assert_child_reason(
    harness: &Harness,
    reviews: &review::Service,
    child: &session::Id,
    expected: &str,
) {
    let items = reviews.list(child).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].session_id, *child);
    assert_eq!(
        items[0].deferral.reason.encode(),
        JsonValue::String(expected.into())
    );
    assert!(items[0].deferral.choice.is_none());
    assert!(items[0].deferral.confidence.is_none());
    assert_eq!(
        harness.service.get(&id("ses_one"), child).unwrap().state,
        State::Waiting
    );
    assert_eq!(harness.sessions.pending_list(child).unwrap().len(), 1);
}

fn reviews(harness: &mut Harness) -> review::Service {
    let reviews = review::Service::new(harness.sessions.clone(), Arc::new(NoDelivery));
    harness.service = harness.service.clone().with_reviews(Reviews {
        service: reviews.clone(),
        limit: 16,
    });
    reviews
}

async fn sleep(harness: &Harness, child: &session::Id, auto: bool) {
    let autonomy = Autonomy::new(harness.store.client());
    modes::answers(&autonomy, child, modes::auto(auto)).await;
    autonomy.set_defer(&id("ses_one"), true).await.unwrap();
}

#[compio::test]
async fn an_unanswered_question_stays_waiting_until_its_matching_answer() {
    let harness = harness();
    let child = launched(&harness, "waiting").await;
    let asked = harness
        .service
        .question(&child, "Which cache?", None)
        .await
        .unwrap();
    let task = harness.service.get(&id("ses_one"), &child).unwrap();
    assert_eq!(task.state, State::Waiting);
    assert_eq!(task.question.unwrap().id, asked.question.id);
    assert_eq!(harness.sessions.pending_list(&child).unwrap().len(), 1);
    harness
        .service
        .answer(
            &id("ses_one"),
            &child,
            &asked.question.id,
            Some("Redis"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Running
    );
    let pending = harness.sessions.pending_list(&child).unwrap();
    assert_eq!(pending.len(), 2);
    let payload = stringify_json(&pending[1].data);
    assert!(payload.contains("Redis"), "{payload}");
    assert!(payload.contains("Subagent answer"), "{payload}");
    assert!(!payload.contains("Parent answer:"), "{payload}");
    assert!(!payload.contains("own best judgment"), "{payload}");
    assert!(matches!(
        harness
            .service
            .answer(
                &id("ses_one"),
                &child,
                &asked.question.id,
                Some("late"),
                None
            )
            .await,
        Err(Error::QuestionNotFound { .. })
    ));
}

#[compio::test]
async fn pending_child_auto_reconciliation_is_session_owned_and_settles_once() {
    let mut harness = harness();
    let reviews = reviews(&mut harness);
    let child = launched(&harness, "reconcile-child").await;
    let other = launched(&harness, "unrelated-child").await;
    let asked = harness
        .service
        .question(
            &child,
            "Which cache?",
            Some(
                domain::Json::decode(
                    &parse_json(r#"{"options":["Redis (Recommended)","Memory"]}"#).unwrap(),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    assert!(!asked.auto_answered);
    let before = harness.sessions.pending_list(&child).unwrap().len();
    let autonomy = Autonomy::new(harness.store.client());
    modes::answers(&autonomy, &child, modes::auto(true)).await;
    assert!(!harness.service.reconcile_autonomy(&other).await.unwrap());
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Waiting
    );
    assert!(harness.service.reconcile_autonomy(&child).await.unwrap());
    assert!(!harness.service.reconcile_autonomy(&child).await.unwrap());
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Running
    );
    let pending = harness.sessions.pending_list(&child).unwrap();
    assert_eq!(pending.len(), before + 1);
    assert!(stringify_json(&pending.last().unwrap().data).contains("Redis (Recommended)"));
    assert!(reviews.list(&child).unwrap().is_empty());
}

#[compio::test]
async fn review_owned_questions_stay_waiting_and_reject_parent_answers() {
    let mut harness = harness();
    let reviews = reviews(&mut harness);
    let child = launched(&harness, "held").await;
    let asked = harness
        .service
        .question(&child, "Which?", None)
        .await
        .unwrap();
    reviews
        .open(review::OpenInput {
            session_id: child.clone(),
            kind: Kind::SubagentQuestion,
            reason: Reason::DeferEntry,
            choice: None,
            confidence: None,
            grades: None,
            origin: Origin::Question {
                question_id: asked.question.id.clone(),
            },
            payload: Payload::SubagentQuestion(SubagentQuestionPayload {
                text: "Which?".into(),
                data: None,
            }),
            limit: 16,
            conversion: true,
            created: 10,
        })
        .await
        .unwrap();
    let error = harness
        .service
        .answer(
            &id("ses_one"),
            &child,
            &asked.question.id,
            Some("parent"),
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        Error::Conflict(message) if message == format!("Question {} awaits review", asked.question.id.0.as_str().unwrap())
    ));
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Waiting
    );
    assert_eq!(harness.sessions.pending_list(&child).unwrap().len(), 1);
}

#[compio::test]
async fn a_deferred_child_question_reports_an_unavailable_review_box() {
    let harness = harness();
    let child = launched(&harness, "review-unavailable").await;
    sleep(&harness, &child, false).await;
    let error = harness
        .service
        .question(&child, "Which?", None)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(error, Error::Conflict(message) if message == "The review box is unavailable")
    );
}

#[compio::test]
async fn stale_reconciliation_preserves_waiting_questions_of_any_age_and_owner() {
    let harness = harness();
    let current = launched(&harness, "waiting-current").await;
    let dead = launched(&harness, "waiting-dead").await;
    let live = launched(&harness, "waiting-live").await;
    for (index, child) in [&current, &dead, &live].into_iter().enumerate() {
        raw_change(&harness, child, &format!("evt_waiting_{index}"), &format!(r#"{{"type":"question_asked","question":{{"id":"qst_waiting_{index}","text":"Which?","time":1}}}}"#)).await.unwrap();
    }
    set_owner(&harness, &dead, Some(2_000_000_000), Some("dead")).await;
    set_owner(&harness, &live, Some(2_000_000_001), Some("live")).await;
    assert_eq!(
        harness
            .service
            .reconcile_stale_with_processes(|| async {
                Ok(vec![ledger::Process {
                    pid: 2_000_000_001,
                    pgid: 2_000_000_001,
                    started: "live".into(),
                }])
            })
            .await
            .unwrap(),
        0
    );
    for child in [&current, &dead, &live] {
        assert_eq!(
            harness.service.get(&id("ses_one"), child).unwrap().state,
            State::Waiting
        );
        assert_eq!(harness.sessions.pending_list(child).unwrap().len(), 1);
    }
    assert!(restart_events(&harness).is_empty());
    harness
        .service
        .answer(
            &id("ses_one"),
            &dead,
            &QuestionId("qst_waiting_1".into()),
            Some("Redis"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        harness.service.get(&id("ses_one"), &dead).unwrap().state,
        State::Running
    );
}

#[compio::test]
async fn restart_recovery_questions_are_never_automatically_closed() {
    let mut harness = harness();
    let reviews = reviews(&mut harness);
    let child = launched(&harness, "recovery-question").await;
    let asked = harness
        .service
        .question(&child, "Continue interrupted tools?", None)
        .await
        .unwrap();
    reviews.open(review::OpenInput {
        session_id: child.clone(), kind: Kind::Recovery, reason: Reason::Restart,
        choice: None, confidence: None, grades: None,
        origin: Origin::Question { question_id: asked.question.id.clone() },
        payload: Payload::decode(&parse_json(r#"{"type":"recovery","tools":[{"messageID":"msg_parent","callID":"call_interrupted","name":"shell"}]}"#).unwrap()).unwrap(),
        limit: 16, conversion: true, created: 10,
    }).await.unwrap();
    assert_eq!(
        harness
            .service
            .reconcile_stale_with_processes(|| async { Ok(vec![]) })
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Waiting
    );
    assert_eq!(harness.sessions.pending_list(&child).unwrap().len(), 1);
}

#[compio::test]
async fn auto_child_questions_keep_unresolved_answers_open_without_a_helper() {
    for (index, data, expected) in [
        (
            0,
            r#"{"options":["Memory","Redis (Recommended)"]}"#,
            Some("Redis (Recommended)"),
        ),
        (1, r#"{"options":["Redis","Memory"]}"#, None),
        (2, r#"{"options":[]}"#, None),
    ] {
        for asleep in [false, true] {
            let mut harness = harness();
            let reviews = reviews(&mut harness);
            let child = launched(&harness, &format!("auto-{index}-{asleep}")).await;
            let autonomy = Autonomy::new(harness.store.client());
            modes::answers(&autonomy, &child, modes::auto(true)).await;
            if asleep {
                autonomy.set_defer(&id("ses_one"), true).await.unwrap();
            }
            let asked = harness
                .service
                .question(
                    &child,
                    "Which?",
                    Some(domain::Json::decode(&parse_json(data).unwrap()).unwrap()),
                )
                .await
                .unwrap();
            let Some(expected) = expected else {
                assert!(!asked.auto_answered);
                assert_eq!(
                    harness.service.get(&id("ses_one"), &child).unwrap().state,
                    State::Waiting
                );
                let items = reviews.list(&child).unwrap();
                assert_eq!(items.len(), usize::from(asleep));
                if asleep {
                    assert_eq!(items[0].deferral.reason, Reason::Unavailable);
                }
                continue;
            };
            assert!(asked.auto_answered, "{index} {asleep}");
            assert!(reviews.list(&child).unwrap().is_empty());
            assert_eq!(
                harness.service.get(&id("ses_one"), &child).unwrap().state,
                State::Running
            );
            let pending = harness.sessions.pending_list(&child).unwrap();
            let steer = stringify_json(&pending.last().unwrap().data);
            assert!(steer.contains(expected), "{steer}");
            assert!(steer.contains("Subagent answer"), "{steer}");
            assert!(!steer.contains("Parent answer:"), "{steer}");
            assert!(!steer.contains("Autonomous"), "{steer}");
        }
    }
}

#[compio::test]
async fn manual_child_questions_defer_while_asleep() {
    for (index, data) in [(0, r#"{"options":["Redis"]}"#), (1, r#"{"options":[]}"#)] {
        let mut harness = harness();
        let reviews = reviews(&mut harness);
        let child = launched(&harness, &format!("manual-{index}")).await;
        sleep(&harness, &child, false).await;
        let asked = harness
            .service
            .question(
                &child,
                "Which?",
                Some(domain::Json::decode(&parse_json(data).unwrap()).unwrap()),
            )
            .await
            .unwrap();
        assert!(!asked.auto_answered);
        assert_child_reason(&harness, &reviews, &child, "disabled");
    }
}
