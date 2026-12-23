#[path = "session_support/deferred.rs"]
mod deferred;
use std::{
    ops::Bound,
    sync::{Arc, Mutex},
};
#[path = "decision_support/mod.rs"]
mod modes;

use ycoding_core::{
    platform::shell::ledger,
    process::guardrails::{Guardrails, Limits, Reservation, Settings},
    session::{
        autonomy::{Goal, Service as Autonomy},
        lifecycle::Change,
        orchestration::{
            Error, Execution, Launch, LaunchInput, Prepared, Service, Settlement,
            TEAM_OBSERVATION_BYTES, TEAM_VIEW_BYTES, ToolCall, render_team_observation,
            render_team_view, reserve,
        },
        run_coordinator::{Outcome, RunFuture},
        runner::mcp_notifier,
        store,
        usage_attribution::Attribution,
    },
    tools::{
        builtin::mcp::Notification,
        policy::{Authority, Publisher},
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, model, parse_json, permission, session,
    session_message,
    session_orchestration::{NotificationType, QuestionId, State, Task},
};
use ycoding_store::{
    KeyPart, Store,
    session::{Document, EventTable, NewEvent, NotificationTable, SessionTable, TaskTable},
    tuple_key,
};

#[path = "autonomy_support/mod.rs"]
mod support;

#[derive(Default)]
struct Recorder {
    woken: Mutex<Vec<String>>,
    interrupted: Mutex<Vec<String>>,
}

impl Recorder {
    fn woken(&self) -> Vec<String> {
        self.woken.lock().unwrap().clone()
    }
}

impl Execution for Recorder {
    fn resume(&self, _: &session::Id) -> RunFuture {
        panic!("unexpected explicit resumption")
    }

    fn wake(&self, id: &session::Id) -> Outcome {
        self.woken
            .lock()
            .unwrap()
            .push(id.as_lossless().as_str().unwrap().into());
        Ok(())
    }
    fn interrupt(&self, id: &session::Id) -> RunFuture {
        self.interrupted
            .lock()
            .unwrap()
            .push(id.as_lossless().as_str().unwrap().into());
        Box::pin(async { Ok(()) })
    }
}

struct Harness {
    store: Store,
    sessions: store::Service,
    service: Service,
    recorder: Arc<Recorder>,
}

fn harness() -> Harness {
    let store = support::store();
    let sessions = store::Service::new(store.client());
    let recorder = Arc::new(Recorder::default());
    Harness {
        service: Service::new(sessions.clone(), recorder.clone()),
        store,
        sessions,
        recorder,
    }
}

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn message(value: &str) -> session_message::Id {
    session_message::Id::new(value).unwrap()
}

fn ruleset(json: &str) -> permission::Ruleset {
    permission::Ruleset::decode(&parse_json(json).unwrap()).unwrap()
}

fn input(
    harness: &Harness,
    parent: &str,
    call: &str,
    prompt: &str,
    depth_limit: usize,
    caller: &str,
) -> LaunchInput {
    LaunchInput {
        parent_id: id(parent),
        source: ycoding_schema::tool_invocation::Source::Assistant(
            ycoding_schema::tool_invocation::AssistantSource {
                message_id: message("msg_parent"),
                call_id: call.into(),
            },
        ),
        invocation_id: call.into(),
        description: "Explore".into(),
        prompt: prompt.into(),
        depth_limit,
        prepared: Prepared {
            agent: "explore".into(),
            caller_permissions: ruleset(caller),
            model: model::Ref::decode(
                &parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            profile_binding: None,
        },
        guardrails: guarded(&harness.store, 8),
    }
}

fn child_of(parent: &str, call: &str) -> session::Id {
    assistant_launch(&id(parent), &message("msg_parent"), call).child_id
}

fn assistant_launch(parent: &session::Id, message: &session_message::Id, call: &str) -> Launch {
    let call = LosslessString::from(call);
    Launch::new(
        parent,
        &ycoding_schema::tool_invocation::Source::Assistant(
            ycoding_schema::tool_invocation::AssistantSource {
                message_id: message.clone(),
                call_id: call.clone(),
            },
        ),
        &call,
    )
}

async fn launched(harness: &Harness, call: &str) -> session::Id {
    harness
        .service
        .launch(input(harness, "ses_one", call, "Look around", 1, "[]"))
        .await
        .unwrap()
        .session_id
}

fn session_of(value: &JsonValue) -> &str {
    let JsonValue::Object(fields) = value else {
        panic!()
    };
    let Some(JsonValue::String(id)) = fields.get(&"sessionID".into()) else {
        panic!()
    };
    id.as_str().unwrap()
}

fn notifications(store: &Store) -> Vec<ycoding_store::session::Notification> {
    store
        .snapshot()
        .unwrap()
        .scan::<NotificationTable>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap()
}

fn orchestration_revision(store: &Store, session: &str) -> i64 {
    store
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(&session.into())]))
        .unwrap()
        .unwrap()
        .orchestration_revision
}

async fn raw_change(
    harness: &Harness,
    child: &session::Id,
    event: &str,
    change: &str,
) -> Result<(), ycoding_store::Error> {
    harness
        .sessions
        .publish(NewEvent {
            id: event.into(),
            aggregate_id: child.as_lossless().clone(),
            created: 99,
            type_: "session.task.updated.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{}","change":{change}}}"#,
                child.as_lossless().as_str().unwrap()
            ))
            .unwrap(),
        })
        .await
        .map(|_| ())
}

#[compio::test]
async fn a_child_goal_ends_with_its_task_and_the_parent_goal_stays() {
    use ycoding_core::session::autonomy::{Goal, GoalStatus, Service};
    let harness = harness();
    let autonomy = Service::new(harness.store.client());
    let parent = id("ses_one");
    autonomy
        .set_goal(&parent, Goal::new("Parent objective", None, None))
        .await
        .unwrap();
    for (call, ending) in [
        ("call_done", "completed"),
        ("call_failed", "failed"),
        ("call_cancel", "cancelled"),
    ] {
        let child = launched(&harness, call).await;
        autonomy
            .set_goal(&child, Goal::new("Child objective", None, None))
            .await
            .unwrap();
        assert!(autonomy.get(&child).unwrap().goal.unwrap().is_active());
        match ending {
            "cancelled" => {
                harness.service.cancel(&parent, &child).await.unwrap();
            }
            "completed" => {
                harness
                    .service
                    .settle(&child, Settlement::Completed { excerpt: None })
                    .await
                    .unwrap();
            }
            _ => {
                harness
                    .service
                    .settle(
                        &child,
                        Settlement::Failed {
                            error: "boom".into(),
                            excerpt: None,
                        },
                    )
                    .await
                    .unwrap();
            }
        }
        let goal = autonomy.get(&child).unwrap().goal.unwrap();
        assert_eq!(goal.status, GoalStatus::Stopped, "{ending}");
        assert!(autonomy.get(&parent).unwrap().goal.unwrap().is_active());
    }
}

#[compio::test]
async fn launch_creates_a_background_child_session_with_durable_task_and_pending_input() {
    let harness = harness();
    let parent_ceiling = ruleset(r#"[{"action":"question","resource":"*","effect":"deny"}]"#);
    harness
        .store
        .submit(move |tx| {
            let key = tuple_key(&[KeyPart::String(&"ses_one".into())]);
            let mut row = tx.get::<SessionTable>(&key)?.unwrap();
            row.permission = Some(Document::from_domain(&parent_ceiling)?);
            SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let task = harness
        .service
        .launch(input(
            &harness,
            "ses_one",
            "call_1",
            "Look around",
            1,
            r#"[{"action":"bash","resource":"*","effect":"deny"},{"action":"read","resource":"*","effect":"allow"},{"action":"question","resource":"*","effect":"deny"}]"#,
        ))
        .await
        .unwrap();

    let child = child_of("ses_one", "call_1");
    assert_eq!(task.session_id, child);
    assert_eq!(task.state, State::Running);
    assert!(task.background);
    assert_eq!(task.revision.get(), 1);
    assert_eq!(
        harness.recorder.woken(),
        [child.as_lossless().as_str().unwrap()]
    );

    let info = harness.sessions.get(&child).unwrap().unwrap();
    assert_eq!(info.parent_id, Some(id("ses_one")));
    assert_eq!(info.agent.unwrap().as_str(), Some("explore"));
    let created = harness
        .store
        .snapshot()
        .unwrap()
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 256)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.type_.as_str() == Some("session.created.2")
                && event.aggregate_id == *child.as_lossless()
        })
        .collect::<Vec<_>>();
    assert_eq!(created.len(), 1);
    let created_json = ycoding_schema::stringify_json(&created[0].data);
    assert!(
        created_json.contains(r#""scope":"bound""#),
        "{created_json}"
    );
    assert_eq!(
        info.permission_ceiling.unwrap().encode(),
        parse_json(
            r#"[{"action":"question","resource":"*","effect":"deny"},{"action":"bash","resource":"*","effect":"deny"}]"#
        )
        .unwrap()
    );
    let pending = harness.sessions.pending_list(&child).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].type_.as_str(), Some("user"));
    assert_eq!(orchestration_revision(&harness.store, "ses_one"), 2);
    assert_eq!(harness.service.list(&id("ses_one")).unwrap(), vec![task]);
}

#[compio::test]
async fn selected_context_is_admitted_once_and_launch_retries_do_not_reread_parent_messages() {
    let harness = harness();
    let selected_id = message("msg_selected");
    harness.sessions.admit(ycoding_core::session::pending::Request {
        id: selected_id.clone(), session_id: id("ses_one"),
        event_id: ycoding_schema::event::Id::new("evt_selected").unwrap(), created: 10,
        input: ycoding_schema::session_pending::Message::decode(&parse_json(r#"{"type":"user","data":{"text":"Verified fact 😀 @skill:historical"},"delivery":"steer"}"#).unwrap()).unwrap(),
    }).await.unwrap();
    harness
        .sessions
        .promote_input(&id("ses_one"), selected_id.as_lossless(), 11)
        .await
        .unwrap();
    let selected = ycoding_core::session::shared_context::Selection::decode(
        &parse_json(r#"{"message_ids":["msg_selected"]}"#).unwrap(),
    )
    .unwrap();
    let task = harness
        .service
        .launch_attributed_with_context(
            input(&harness, "ses_one", "context", "Inspect the code", 1, "[]"),
            &ycoding_core::tools::code_mode::Cancellation::default(),
            &Attribution::Unset,
            Some(&selected),
        )
        .await
        .unwrap();
    let pending = harness.sessions.pending_list(&task.session_id).unwrap();
    let original = pending[0].data.clone();
    let data = ycoding_schema::session_pending::UserData::decode(&original).unwrap();
    let split =
        ycoding_core::session::shared_context::split(&data.text, data.metadata.as_ref()).unwrap();
    assert!(split.prefix.contains("Verified fact 😀 @skill:historical"));
    assert_eq!(split.task, "Inspect the code");
    assert!(data.metadata.unwrap().get(&"skills".into()).is_none());
    harness
        .store
        .submit(move |tx| {
            tx.delete::<ycoding_store::session::MessageTable>(&tuple_key(&[KeyPart::String(
                selected_id.as_lossless(),
            )]))?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let retry = harness
        .service
        .launch_attributed_with_context(
            input(&harness, "ses_one", "context", "Inspect the code", 1, "[]"),
            &ycoding_core::tools::code_mode::Cancellation::default(),
            &Attribution::Unset,
            Some(&selected),
        )
        .await
        .unwrap();
    assert_eq!(retry.session_id, task.session_id);
    assert_eq!(
        harness.sessions.pending_list(&task.session_id).unwrap()[0].data,
        original
    );
    assert!(matches!(
        harness
            .service
            .launch_attributed_with_context(
                input(&harness, "ses_one", "context", "Changed task", 1, "[]"),
                &ycoding_core::tools::code_mode::Cancellation::default(),
                &Attribution::Unset,
                Some(&selected),
            )
            .await,
        Err(Error::Conflict(_))
    ));
}

#[compio::test]
async fn an_unavailable_selected_message_fails_before_child_creation() {
    let harness = harness();
    let selected = ycoding_core::session::shared_context::Selection::decode(
        &parse_json(r#"{"message_ids":["msg_missing"]}"#).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        harness
            .service
            .launch_attributed_with_context(
                input(&harness, "ses_one", "missing-context", "Inspect", 1, "[]"),
                &ycoding_core::tools::code_mode::Cancellation::default(),
                &Attribution::Unset,
                Some(&selected),
            )
            .await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(
        harness
            .sessions
            .get(&child_of("ses_one", "missing-context"))
            .unwrap()
            .is_none()
    );
}

#[compio::test]
async fn identical_launch_retries_return_the_task_and_conflicting_retries_are_rejected() {
    let harness = harness();
    let first = harness
        .service
        .launch(input(&harness, "ses_one", "call_1", "Look around", 1, "[]"))
        .await
        .unwrap();
    let retry = harness
        .service
        .launch(input(&harness, "ses_one", "call_1", "Look around", 1, "[]"))
        .await
        .unwrap();
    assert_eq!(retry, first);
    assert_eq!(
        harness
            .sessions
            .pending_list(&first.session_id)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(harness.recorder.woken().len(), 1);
    assert!(matches!(
        harness
            .service
            .launch(input(
                &harness,
                "ses_one",
                "call_1",
                "Different prompt",
                1,
                "[]"
            ))
            .await,
        Err(Error::Conflict(_))
    ));
}

#[compio::test]
async fn nesting_is_bounded_and_the_ceiling_inherits_transitively_without_escalation() {
    let harness = harness();
    let child = harness
        .service
        .launch(input(
            &harness,
            "ses_one",
            "call_1",
            "Look around",
            2,
            r#"[{"action":"bash","resource":"*","effect":"deny"}]"#,
        ))
        .await
        .unwrap()
        .session_id;
    let child_name = child.as_lossless().as_str().unwrap().to_owned();
    assert!(matches!(
        harness
            .service
            .launch(input(&harness, &child_name, "call_2", "Deeper", 1, "[]"))
            .await,
        Err(Error::DepthLimit(1))
    ));
    let grandchild = harness
        .service
        .launch(input(
            &harness,
            &child_name,
            "call_2",
            "Deeper",
            2,
            r#"[{"action":"write","resource":"*","effect":"deny"},{"action":"read","resource":"*","effect":"allow"}]"#,
        ))
        .await
        .unwrap()
        .session_id;
    assert_eq!(harness.service.depth(&grandchild).unwrap(), 2);
    assert_eq!(
        harness
            .sessions
            .get(&grandchild)
            .unwrap()
            .unwrap()
            .permission_ceiling
            .unwrap()
            .encode(),
        parse_json(
            r#"[{"action":"bash","resource":"*","effect":"deny"},{"action":"write","resource":"*","effect":"deny"}]"#
        )
        .unwrap()
    );
}

#[compio::test]
async fn ownership_is_enforced_for_every_parent_control() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let unknown = id("ses_unknown");
    for result in [
        harness.service.get(&id("ses_two"), &child).map(|_| ()),
        harness
            .service
            .cancel(&id("ses_two"), &child)
            .await
            .map(|_| ()),
        harness
            .service
            .resume(&id("ses_two"), &child)
            .await
            .map(|_| ()),
        harness
            .service
            .send(&id("ses_two"), &child, &message("msg_x"), "hi", "steer")
            .await
            .map(|_| ()),
    ] {
        assert!(matches!(result, Err(Error::Forbidden { .. })));
    }
    assert!(matches!(
        harness.service.get(&id("ses_one"), &unknown),
        Err(Error::NotFound { .. })
    ));
    assert!(matches!(
        harness.service.get(&unknown, &child),
        Err(Error::SessionNotFound(_))
    ));
    assert!(harness.service.get(&id("ses_one"), &child).is_ok());
}

#[compio::test]
async fn questions_wait_for_a_human_unless_the_family_is_autonomous() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let asked = harness
        .service
        .question(&child, "Which database?", None)
        .await
        .unwrap();
    assert!(!asked.auto_answered);
    let waiting = harness.service.get(&id("ses_one"), &child).unwrap();
    assert_eq!(waiting.state, State::Waiting);
    assert_eq!(waiting.question.unwrap().id, asked.question.id);
    assert_eq!(notifications(&harness.store).len(), 1);

    assert!(matches!(
        harness
            .service
            .answer(
                &id("ses_one"),
                &child,
                &QuestionId("qst_other".into()),
                Some("x"),
                None
            )
            .await,
        Err(Error::QuestionNotFound { .. })
    ));
    assert!(matches!(
        harness
            .service
            .answer(&id("ses_one"), &child, &asked.question.id, None, None)
            .await,
        Err(Error::InvalidRequest(_))
    ));
    let answered = harness
        .service
        .answer(
            &id("ses_one"),
            &child,
            &asked.question.id,
            Some("Postgres"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(answered.state, State::Running);
    assert!(answered.question.is_none());
    assert_eq!(harness.sessions.pending_list(&child).unwrap().len(), 2);

    modes::answers(
        &Autonomy::new(harness.store.client()),
        &child,
        modes::auto(true),
    )
    .await;
    let automatic = harness
        .service
        .question_attributed(
            &child,
            "Which cache?",
            Some(
                ycoding_schema::domain::Json::decode(
                    &parse_json(r#"{"options":["Redis (Recommended)","Memory"]}"#).unwrap(),
                )
                .unwrap(),
            ),
            &Attribution::Unset,
        )
        .await
        .unwrap();
    assert!(automatic.auto_answered);
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Running
    );
    let pending = harness.sessions.pending_list(&child).unwrap();
    assert_eq!(pending.len(), 3);
    assert!(
        pending.iter().any(|row| {
            ycoding_schema::stringify_json(&row.data).contains("Redis (Recommended)")
        })
    );
}

#[compio::test]
async fn an_active_parent_goal_never_answers_child_questions() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    Autonomy::new(harness.store.client())
        .set_goal(&id("ses_one"), Goal::new("Finish", None, None))
        .await
        .unwrap();
    assert!(
        !harness
            .service
            .question_attributed(&child, "Which?", None, &Attribution::Unset)
            .await
            .unwrap()
            .auto_answered
    );
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Waiting
    );
}

#[compio::test]
async fn a_waiting_child_question_notifies_the_parent_once_and_the_answer_resumes_the_child_with_provenance()
 {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let asked = harness
        .service
        .question(&child, "Proceed?", None)
        .await
        .unwrap();
    let waiting = harness.service.get(&id("ses_one"), &child).unwrap();
    assert_eq!(waiting.state, State::Waiting);
    assert_eq!(waiting.question.unwrap().id, asked.question.id);

    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 1);
    let woken = |session: &str| {
        harness
            .recorder
            .woken()
            .iter()
            .filter(|id| *id == session)
            .count()
    };
    assert_eq!(woken("ses_one"), 1);
    let notices = harness.sessions.pending_list(&id("ses_one")).unwrap();
    assert_eq!(notices.len(), 1);
    let notice = ycoding_schema::stringify_json(&notices[0].data);
    assert!(notice.contains("subagent_notification"), "{notice}");
    assert!(
        notice.contains(child.as_lossless().as_str().unwrap()),
        "{notice}"
    );
    assert!(notice.contains("question"), "{notice}");

    let child_wakes = woken(child.as_lossless().as_str().unwrap());
    let answered = harness
        .service
        .answer(
            &id("ses_one"),
            &child,
            &asked.question.id,
            Some("yes"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(answered.state, State::Running);
    assert!(answered.question.is_none());
    assert_eq!(
        woken(child.as_lossless().as_str().unwrap()),
        child_wakes + 1
    );
    let answers = harness
        .sessions
        .pending_list(&child)
        .unwrap()
        .into_iter()
        .map(|row| ycoding_schema::stringify_json(&row.data))
        .filter(|data| data.contains(r#""kind":"answer""#))
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 1);
    assert!(
        answers[0].contains(r#""parentID":"ses_one""#),
        "{}",
        answers[0]
    );
    assert!(answers[0].contains(child.as_lossless().as_str().unwrap()));
    assert!(answers[0].contains(&asked.question.id.0.to_utf8().unwrap()));
    assert!(matches!(
        harness
            .service
            .answer(
                &id("ses_one"),
                &child,
                &asked.question.id,
                Some("again"),
                None
            )
            .await,
        Err(Error::QuestionNotFound { .. })
    ));
}

#[compio::test]
async fn settlement_notifies_the_parent_once_and_is_idempotent() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let done = harness
        .service
        .settle(
            &child,
            Settlement::Completed {
                excerpt: Some("All done".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(done.state, State::Completed);
    assert_eq!(
        harness
            .service
            .settle(
                &child,
                Settlement::Failed {
                    error: "late".into(),
                    excerpt: None
                }
            )
            .await
            .unwrap(),
        done
    );
    assert_eq!(notifications(&harness.store).len(), 1);

    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 1);
    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 0);
    let expected = assistant_launch(&id("ses_one"), &message("msg_parent"), "call_1")
        .notification(done.revision.get(), &NotificationType::Completed);
    let notice = harness.sessions.pending(&expected).unwrap().unwrap();
    assert_eq!(notice.session_id.as_str(), Some("ses_one"));
    assert!(ycoding_schema::stringify_json(&notice.data).contains("All done"));
    assert_eq!(
        harness
            .recorder
            .woken()
            .iter()
            .filter(|id| *id == "ses_one")
            .count(),
        1
    );
    assert!(notifications(&harness.store)[0].delivered == 1);
}

#[compio::test]
async fn cancel_interrupts_once_and_rejects_settled_tasks() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let cancelled = harness
        .service
        .cancel(&id("ses_one"), &child)
        .await
        .unwrap();
    assert_eq!(cancelled.state, State::Cancelled);
    assert_eq!(harness.recorder.interrupted.lock().unwrap().len(), 1);
    assert_eq!(
        harness
            .service
            .cancel(&id("ses_one"), &child)
            .await
            .unwrap(),
        cancelled
    );
    assert_eq!(harness.recorder.interrupted.lock().unwrap().len(), 1);

    let second = launched(&harness, "call_2").await;
    harness
        .service
        .settle(&second, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert!(matches!(
        harness.service.cancel(&id("ses_one"), &second).await,
        Err(Error::Conflict(_))
    ));
}

#[compio::test]
async fn notification_wake_storage_failures_propagate_and_leave_the_original_notice_retryable() {
    struct FailedWake;
    impl Execution for FailedWake {
        fn resume(&self, _: &session::Id) -> RunFuture {
            panic!("unexpected explicit resumption")
        }

        fn wake(&self, _: &session::Id) -> Outcome {
            Err(ycoding_core::session::run_coordinator::Error::Store(
                Arc::new(ycoding_store::Error::Rejected("parent wake storage failed")),
            ))
        }

        fn interrupt(&self, _: &session::Id) -> RunFuture {
            Box::pin(async { Ok(()) })
        }
    }
    let harness = harness();
    let child = launched(&harness, "call_notify_failure").await;
    let cancelled = harness
        .service
        .cancel(&id("ses_one"), &child)
        .await
        .unwrap();
    let failing = Service::new(harness.sessions.clone(), Arc::new(FailedWake));
    let error = failing.dispatch_notifications().await.unwrap_err();
    assert!(
        matches!(error, Error::Execution(ycoding_core::session::run_coordinator::Error::Store(error)) if matches!(&*error, ycoding_store::Error::Rejected("parent wake storage failed")))
    );
    let notice = assistant_launch(
        &id("ses_one"),
        &message("msg_parent"),
        "call_notify_failure",
    )
    .notification(cancelled.revision.get(), &NotificationType::Cancelled);
    assert!(harness.sessions.pending(&notice).unwrap().is_some());
    assert_eq!(notifications(&harness.store)[0].delivered, 0);
    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 1);
    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 0);
    assert_eq!(
        harness.sessions.pending_list(&id("ses_one")).unwrap().len(),
        1
    );
    assert_eq!(notifications(&harness.store)[0].delivered, 1);
}

#[compio::test]
async fn parent_messages_restart_a_terminal_child_only_for_new_pending_work() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    let woken = harness.recorder.woken().len();
    let restarted = harness
        .service
        .send(
            &id("ses_one"),
            &child,
            &message("msg_follow"),
            "One more thing",
            "steer",
        )
        .await
        .unwrap();
    assert_eq!(restarted.state, State::Running);
    assert_eq!(harness.recorder.woken().len(), woken + 1);
    assert!(
        harness
            .sessions
            .pending(&message("msg_follow"))
            .unwrap()
            .is_some()
    );
    assert!(harness.service.resume(&id("ses_one"), &child).await.is_ok());
}

#[compio::test]
async fn parent_input_is_held_behind_a_staged_child_revert_without_waking_it() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    support::stage_revert(&harness.sessions, child.as_lossless().as_str().unwrap()).await;
    let woken = harness.recorder.woken().len();

    harness
        .service
        .send(
            &id("ses_one"),
            &child,
            &message("msg_held"),
            "Hold this",
            "steer",
        )
        .await
        .unwrap();
    modes::answers(
        &Autonomy::new(harness.store.client()),
        &child,
        modes::auto(true),
    )
    .await;
    assert!(
        harness
            .service
            .question_attributed(
                &child,
                "Which cache?",
                Some(
                    ycoding_schema::domain::Json::decode(
                        &parse_json(r#"{"options":["Redis (Recommended)","Memory"]}"#).unwrap(),
                    )
                    .unwrap(),
                ),
                &Attribution::Unset
            )
            .await
            .unwrap()
            .auto_answered
    );

    assert_eq!(harness.sessions.pending_list(&child).unwrap().len(), 3);
    assert!(
        harness
            .sessions
            .get(&child)
            .unwrap()
            .unwrap()
            .revert
            .is_some()
    );
    assert_eq!(harness.recorder.woken().len(), woken);
}

#[compio::test]
async fn an_answer_to_a_waiting_child_is_held_behind_a_staged_revert_without_waking_it() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let asked = harness
        .service
        .question(&child, "Which database?", None)
        .await
        .unwrap();
    support::stage_revert(&harness.sessions, child.as_lossless().as_str().unwrap()).await;
    let woken = harness.recorder.woken().len();

    harness
        .service
        .answer(
            &id("ses_one"),
            &child,
            &asked.question.id,
            Some("Postgres"),
            None,
        )
        .await
        .unwrap();

    assert_eq!(harness.sessions.pending_list(&child).unwrap().len(), 2);
    assert_eq!(harness.recorder.woken().len(), woken);
}

#[compio::test]
async fn a_notification_is_held_behind_a_staged_parent_revert_without_waking_the_parent() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    support::stage_revert(&harness.sessions, "ses_one").await;
    let woken = harness.recorder.woken().len();
    let done = harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();

    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 1);

    let expected = assistant_launch(&id("ses_one"), &message("msg_parent"), "call_1")
        .notification(done.revision.get(), &NotificationType::Completed);
    assert!(harness.sessions.pending(&expected).unwrap().is_some());
    assert!(notifications(&harness.store)[0].delivered == 1);
    assert_eq!(harness.recorder.woken().len(), woken);
}

#[compio::test]
async fn progress_is_bounded_and_rejected_outside_running() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let long = "é".repeat(4000);
    let task = harness.service.progress(&child, &long).await.unwrap();
    let progress = task.progress.unwrap();
    assert!(progress.text.as_str().unwrap().len() <= 4096);
    harness
        .service
        .settle(&child, Settlement::Lost { excerpt: None })
        .await
        .unwrap();
    assert!(matches!(
        harness.service.progress(&child, "late").await,
        Err(Error::Conflict(_))
    ));
}

#[compio::test]
async fn invalid_projected_transitions_are_rejected_without_changing_the_task() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let before = harness.service.get(&id("ses_one"), &child).unwrap();
    for (event, change) in [
        ("evt_bad_cancelled", r#"{"type":"cancelled"}"#),
        (
            "evt_bad_answer",
            r#"{"type":"question_answered","answer":{"questionID":"qst_x","text":"x"}}"#,
        ),
        ("evt_bad_started", r#"{"type":"started"}"#),
    ] {
        assert!(
            raw_change(&harness, &child, event, change).await.is_err(),
            "{event}"
        );
    }
    assert_eq!(harness.service.get(&id("ses_one"), &child).unwrap(), before);
    assert!(
        raw_change(
            &harness,
            &child,
            "evt_valid_completed",
            r#"{"type":"completed"}"#
        )
        .await
        .is_ok()
    );
}

#[compio::test]
async fn isolation_team_reads_share_the_published_task_and_review_revision() {
    let harness = harness();
    let first = launched(&harness, "call_a").await;
    let second = launched(&harness, "call_b").await;
    let parent = id("ses_one");
    let reads = harness.store.read_statement(usize::MAX);
    let reader = Service::new(
        store::Service::new(reads.client().clone()),
        Arc::new(Recorder::default()),
    );
    let initial = reader.list(&parent).unwrap();
    assert_eq!(initial.len(), 2);
    assert!(initial.iter().all(|task| task.state == State::Running));
    harness
        .service
        .settle(&second, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    harness
        .service
        .question(&first, "Pick one", None)
        .await
        .unwrap();
    let tasks = reader.list(&parent).unwrap();
    let waiting = reader.get(&parent, &first).unwrap();
    let completed = reader.get(&parent, &second).unwrap();
    assert_eq!(waiting.state, State::Waiting);
    assert_eq!(completed.state, State::Completed);
    assert!(tasks.contains(&waiting) && tasks.contains(&completed));
    assert_eq!(
        reader.team_view(&parent).unwrap(),
        render_team_view(&tasks, TEAM_VIEW_BYTES).unwrap()
    );
    assert!(reader.team_observation(&parent).unwrap().is_some());
    let questions = reader.question_snapshots(&parent).unwrap();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].task, waiting);
    assert!(matches!(
        reader.get(&id("ses_two"), &first),
        Err(Error::Forbidden { .. })
    ));
    assert!(reader.list(&id("ses_two")).unwrap().is_empty());
    assert_eq!(
        reads.usage(),
        Default::default(),
        "task reads reopened task or review history"
    );
}

#[compio::test]
async fn team_view_rehydrates_from_durable_state_and_observations_ignore_clocks() {
    let harness = harness();
    let first = launched(&harness, "call_1").await;
    let second = launched(&harness, "call_2").await;
    harness
        .service
        .settle(&second, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    harness
        .service
        .question(&first, "Pick one", None)
        .await
        .unwrap();

    let reconnected = Service::new(harness.sessions.clone(), Arc::new(Recorder::default()));
    let view = harness.service.team_view(&id("ses_one")).unwrap();
    assert_eq!(reconnected.team_view(&id("ses_one")).unwrap(), view);
    assert!(
        view.text
            .starts_with("Internal orchestration context (JSON).")
    );
    let JsonValue::Object(fields) = &view.view else {
        panic!()
    };
    let JsonValue::Array(children) = fields.get(&"children".into()).unwrap() else {
        panic!()
    };
    assert_eq!(children.len(), 2);
    assert_eq!(
        session_of(&children[0]),
        first.as_lossless().as_str().unwrap(),
        "active children precede terminal ones"
    );

    let observation = harness
        .service
        .team_observation(&id("ses_one"))
        .unwrap()
        .unwrap();
    assert!(!observation.text.contains("revision"));
    assert!(!observation.text.contains("\"time\""));
    assert!(
        observation.text.find("qst_").unwrap()
            < observation
                .text
                .find(second.as_lossless().as_str().unwrap())
                .unwrap()
    );
    assert!(
        harness
            .service
            .team_observation(&id("ses_two"))
            .unwrap()
            .is_none()
    );

    let tasks = harness.service.list(&id("ses_one")).unwrap();
    let active = tasks
        .iter()
        .find(|task| task.state == State::Waiting)
        .unwrap();
    let budget = render_team_view(std::slice::from_ref(active), TEAM_VIEW_BYTES)
        .unwrap()
        .text
        .len();
    let narrow = render_team_view(&tasks, budget).unwrap();
    let JsonValue::Object(narrow_fields) = &narrow.view else {
        panic!()
    };
    let JsonValue::Array(kept) = narrow_fields.get(&"children".into()).unwrap() else {
        panic!()
    };
    assert_eq!(kept.len(), 1);
    assert_eq!(
        narrow_fields.get(&"omitted".into()),
        Some(&JsonValue::Number(1.0))
    );
    assert!(narrow.text.len() <= budget);
    assert!(view.text.len() <= TEAM_VIEW_BYTES);
}

#[compio::test]
async fn live_task_owner_survives_startup() {
    let harness = harness();
    let child = launched(&harness, "call_live").await;
    let before = task_row(&harness.store, &child);
    let woken = harness.recorder.woken();
    assert_eq!(harness.service.reconcile_stale().await.unwrap(), 0);
    assert_eq!(task_row(&harness.store, &child), before);
    assert!(notifications(&harness.store).is_empty());
    assert_eq!(harness.recorder.woken(), woken);
}

struct TaskDatabase(std::path::PathBuf);

impl TaskDatabase {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "ycoding-{name}-{}-{}.redb",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )))
    }
}

impl Drop for TaskDatabase {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).unwrap();
    }
}

fn persistent_harness(path: &std::path::Path, fresh: bool) -> Harness {
    let catalog = ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core);
    let store = if fresh {
        let store = Store::initialize(
            path,
            ycoding_store::Options::core(),
            catalog,
            ycoding_store::Metadata::new([99; 16], 1),
        )
        .unwrap();
        let seed = support::store();
        let snapshot = seed.snapshot().unwrap();
        let project = snapshot
            .scan::<ycoding_store::project::ProjectTable>(Bound::Unbounded, Bound::Unbounded, 1)
            .unwrap()
            .pop()
            .unwrap();
        let sessions = snapshot
            .scan::<SessionTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap();
        store
            .submit(move |tx| {
                ycoding_store::project::ProjectTable::insert(tx, &project)?;
                for session in sessions {
                    SessionTable::insert(tx, &session)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        store
    } else {
        Store::open(path, ycoding_store::Options::core(), catalog).unwrap()
    };
    let sessions = store::Service::new(store.client());
    let recorder = Arc::new(Recorder::default());
    Harness {
        service: Service::new(sessions.clone(), recorder.clone()),
        store,
        sessions,
        recorder,
    }
}

fn close(harness: Harness) {
    drop(harness.service);
    drop(harness.sessions);
    harness.store.shutdown().unwrap();
}

async fn set_owner(
    harness: &Harness,
    child: &session::Id,
    pid: Option<i64>,
    started: Option<&str>,
) {
    let mut row = task_row(&harness.store, child);
    row.owner_pid = pid;
    row.owner_started = started.map(Into::into);
    harness
        .store
        .submit(move |tx| TaskTable::put(tx, &row))
        .unwrap()
        .await
        .unwrap();
}

fn restart_events(harness: &Harness) -> Vec<ycoding_store::session::Event> {
    harness
        .store
        .snapshot()
        .unwrap()
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event
                .id
                .as_str()
                .unwrap()
                .starts_with("evt_task_restart_lost_")
        })
        .collect()
}

#[cfg(unix)]
#[compio::test]
async fn live_external_task_owner_survives_reopen_and_is_lost_after_exit() {
    let path = TaskDatabase::new("owner-fence");
    let mut owner = compio::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let identity = ledger::identify(owner.id()).await.unwrap();
    let harness = persistent_harness(&path.0, true);
    let child = launched(&harness, "call_external").await;
    set_owner(
        &harness,
        &child,
        Some(i64::from(identity.pid)),
        Some(&identity.started),
    )
    .await;
    let before = task_row(&harness.store, &child);
    close(harness);

    let harness = persistent_harness(&path.0, false);
    assert_eq!(harness.service.reconcile_stale().await.unwrap(), 0);
    assert_eq!(task_row(&harness.store, &child), before);
    assert!(restart_events(&harness).is_empty());
    assert!(harness.recorder.woken().is_empty());
    owner.kill().unwrap();
    owner.wait().await.unwrap();
    assert_eq!(
        harness.service.reconcile_stale().await.unwrap(),
        0,
        "one check per open Store even after owner exits"
    );
    close(harness);

    let harness = persistent_harness(&path.0, false);
    assert_eq!(harness.service.reconcile_stale().await.unwrap(), 1);
    assert_eq!(
        harness.service.get(&id("ses_one"), &child).unwrap().state,
        State::Lost
    );
    assert_eq!(
        task_row(&harness.store, &child).revision,
        before.revision + 1
    );
    assert_eq!(
        restart_events(&harness)[0].id,
        LosslessString::from(format!(
            "evt_task_restart_lost_{}_{}",
            child.as_lossless().as_str().unwrap(),
            before.revision + 1
        ))
    );
    assert_eq!(notifications(&harness.store).len(), 1);
    assert_eq!(notifications(&harness.store)[0].delivered, 0);
    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 0);
    assert!(harness.recorder.woken().is_empty());
    close(harness);

    let harness = persistent_harness(&path.0, false);
    assert_eq!(harness.service.reconcile_stale().await.unwrap(), 0);
    assert_eq!(restart_events(&harness).len(), 1);
    assert_eq!(notifications(&harness.store).len(), 1);
    assert!(harness.recorder.woken().is_empty());
    close(harness);
}

#[compio::test]
async fn missing_dead_and_reused_pid_owners_become_lost_once() {
    let harness = harness();
    let identity = ledger::identify(std::process::id()).await.unwrap();
    let owners = [
        ("missing", "starting", None, None),
        ("dead", "running", Some(2_000_000_000), Some("dead")),
        (
            "reused",
            "waiting",
            Some(i64::from(identity.pid)),
            Some("different start"),
        ),
        (
            "partial_pid",
            "cancelling",
            Some(i64::from(identity.pid)),
            None,
        ),
        (
            "partial_started",
            "running",
            None,
            Some(identity.started.as_str()),
        ),
    ];
    let mut children = Vec::new();
    for (call, state, pid, started) in owners {
        let child = launched(&harness, call).await;
        set_owner(&harness, &child, pid, started).await;
        let mut row = task_row(&harness.store, &child);
        row.state = state.into();
        harness
            .store
            .submit(move |tx| TaskTable::put(tx, &row))
            .unwrap()
            .await
            .unwrap();
        children.push(child);
    }
    let terminal = launched(&harness, "completed").await;
    harness
        .service
        .settle(&terminal, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    let before_terminal = task_row(&harness.store, &terminal);
    let woken = harness.recorder.woken();
    let revision = orchestration_revision(&harness.store, "ses_one");
    let other = Service::new(harness.sessions.clone(), harness.recorder.clone());
    let (first, second) =
        futures_util::join!(harness.service.reconcile_stale(), other.reconcile_stale());
    assert_eq!(first.unwrap() + second.unwrap(), children.len());
    for child in &children {
        let row = task_row(&harness.store, child);
        assert_eq!(row.state.as_str(), Some("lost"));
        assert_eq!(row.revision, 2);
        assert!(restart_events(&harness).iter().any(|event| event.id
            == LosslessString::from(format!(
                "evt_task_restart_lost_{}_2",
                child.as_lossless().as_str().unwrap()
            ))));
    }
    assert_eq!(
        orchestration_revision(&harness.store, "ses_one"),
        revision + children.len() as i64
    );
    assert_eq!(task_row(&harness.store, &terminal), before_terminal);
    assert_eq!(restart_events(&harness).len(), children.len());
    assert_eq!(
        notifications(&harness.store)
            .iter()
            .filter(|notice| notice.type_.as_str() == Some("lost") && notice.delivered == 0)
            .count(),
        children.len()
    );
    assert_eq!(harness.recorder.woken(), woken);
    let new = launched(&harness, "new_after_reconciliation").await;
    set_owner(&harness, &new, None, None).await;
    let woken_after_launch = harness.recorder.woken();
    assert_eq!(woken_after_launch.len(), woken.len() + 1);
    let recreated = Service::new(harness.sessions.clone(), harness.recorder.clone());
    assert_eq!(
        recreated
            .reconcile_stale_with_processes(|| async { panic!("already reconciled") })
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        task_row(&harness.store, &new).state.as_str(),
        Some("running")
    );
    assert_eq!(harness.recorder.woken(), woken_after_launch);
}

#[compio::test]
async fn process_list_failure_defers_reconciliation() {
    let harness = harness();
    let child = launched(&harness, "call_unreadable").await;
    set_owner(&harness, &child, None, None).await;
    let before = task_row(&harness.store, &child);
    let parent_revision = orchestration_revision(&harness.store, "ses_one");
    let woken = harness.recorder.woken();
    assert_eq!(
        harness
            .service
            .reconcile_stale_with_processes(|| async {
                Err(std::io::Error::other("ps unavailable"))
            })
            .await
            .unwrap(),
        0
    );
    assert_eq!(task_row(&harness.store, &child), before);
    assert_eq!(
        orchestration_revision(&harness.store, "ses_one"),
        parent_revision
    );
    assert!(notifications(&harness.store).is_empty());
    assert!(restart_events(&harness).is_empty());
    let retry = Service::new(harness.sessions.clone(), harness.recorder.clone());
    assert_eq!(
        retry
            .reconcile_stale_with_processes(|| async { Ok(Vec::new()) })
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        task_row(&harness.store, &child).state.as_str(),
        Some("lost")
    );
    assert_eq!(harness.recorder.woken(), woken);
}

#[compio::test]
async fn restart_loss_rebuilds_task_projection_and_outbox_from_durable_history() {
    let original = harness();
    let child = raw_launch(&original, "ses_two", "call_rebuild").await;
    raw_change(
        &original,
        &child,
        "evt_rebuild_started",
        r#"{"type":"started"}"#,
    )
    .await
    .unwrap();
    set_owner(&original, &child, None, None).await;
    assert_eq!(original.service.reconcile_stale().await.unwrap(), 1);
    let mut expected = task_row(&original.store, &child);
    let expected_notifications = notifications(&original.store);
    let mut history = original
        .store
        .snapshot()
        .unwrap()
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap();
    history.sort_by_key(|event| event.seq);
    let rebuilt = harness();
    rebuilt
        .store
        .submit(move |tx| {
            for event in history {
                ycoding_core::session::projector::fold(tx, &event)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let mut actual = task_row(&rebuilt.store, &child);
    expected.owner_pid = None;
    expected.owner_started = None;
    actual.owner_pid = None;
    actual.owner_started = None;
    assert_eq!(
        actual, expected,
        "ownership is local projection context, not a replayed event fact"
    );
    assert_eq!(notifications(&rebuilt.store), expected_notifications);
    assert_eq!(
        orchestration_revision(&rebuilt.store, "ses_one"),
        orchestration_revision(&original.store, "ses_one")
    );
    assert!(original.recorder.woken().is_empty());
    assert!(rebuilt.recorder.woken().is_empty());
}

#[compio::test]
async fn empty_startup_skips_process_listing_and_settles_once() {
    let harness = harness();
    assert_eq!(
        harness
            .service
            .reconcile_stale_with_processes(|| async { panic!("no active rows") })
            .await
            .unwrap(),
        0
    );
    let child = launched(&harness, "call_after_empty_startup").await;
    set_owner(&harness, &child, None, None).await;
    let Harness {
        service,
        sessions,
        store,
        recorder,
    } = harness;
    drop(service);
    assert_eq!(
        Service::new(sessions, recorder)
            .reconcile_stale_with_processes(|| async { panic!("Store already reconciled") })
            .await
            .unwrap(),
        0
    );
    assert_eq!(task_row(&store, &child).state.as_str(), Some("running"));
}

#[compio::test]
async fn launch_start_answer_claim_owner_other_changes_preserve_it() {
    let harness = harness();
    let child = raw_launch(&harness, "ses_two", "call_claims").await;
    let identity = ledger::identify(std::process::id()).await.unwrap();
    let mine = (
        Some(i64::from(identity.pid)),
        Some(LosslessString::from(identity.started)),
    );
    let owner = || {
        let row = task_row(&harness.store, &child);
        (row.owner_pid, row.owner_started)
    };
    assert_eq!(owner(), mine);
    set_owner(&harness, &child, Some(2_000_000_000), Some("dead")).await;
    raw_change(
        &harness,
        &child,
        "evt_owner_started",
        r#"{"type":"started"}"#,
    )
    .await
    .unwrap();
    assert_eq!(owner(), mine);
    set_owner(&harness, &child, Some(2_000_000_000), Some("dead")).await;
    let stale = owner();
    let mut row = task_row(&harness.store, &child);
    row.background = 0;
    harness
        .store
        .submit(move |tx| TaskTable::put(tx, &row))
        .unwrap()
        .await
        .unwrap();
    raw_change(
        &harness,
        &child,
        "evt_owner_background",
        r#"{"type":"backgrounded"}"#,
    )
    .await
    .unwrap();
    assert_eq!(owner(), stale);
    raw_change(
        &harness,
        &child,
        "evt_owner_progress",
        r#"{"type":"progressed","progress":{"text":"still","time":99}}"#,
    )
    .await
    .unwrap();
    assert_eq!(owner(), stale);
    step(
        &harness,
        &child,
        "session.step.started",
        "evt_owner_step_start",
        r#","agent":"build","model":{"providerID":"local","id":"test"}"#,
    )
    .await;
    assert_eq!(owner(), stale);
    step(&harness, &child, "session.step.ended", "evt_owner_step_end", r#","finish":"stop","cost":0,"tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#).await;
    assert_eq!(owner(), stale);
    raw_change(
        &harness,
        &child,
        "evt_owner_question",
        r#"{"type":"question_asked","question":{"id":"qst_owner","text":"which?","time":99}}"#,
    )
    .await
    .unwrap();
    assert_eq!(owner(), stale);
    raw_change(
        &harness,
        &child,
        "evt_owner_answer",
        r#"{"type":"question_answered","answer":{"questionID":"qst_owner","text":"this"}}"#,
    )
    .await
    .unwrap();
    assert_eq!(owner(), mine);
    for (index, changes) in [
        vec![r#"{"type":"lost","excerpt":"gone"}"#],
        vec![r#"{"type":"cancel_requested"}"#, r#"{"type":"cancelled"}"#],
        vec![r#"{"type":"completed"}"#],
        vec![r#"{"type":"failed","error":"boom"}"#],
    ]
    .into_iter()
    .enumerate()
    {
        set_owner(&harness, &child, Some(2_000_000_000), Some("dead")).await;
        for (ordinal, change) in changes.into_iter().enumerate() {
            raw_change(
                &harness,
                &child,
                &format!("evt_owner_terminal_{index}_{ordinal}"),
                change,
            )
            .await
            .unwrap();
            assert_eq!(owner(), stale);
        }
        raw_change(
            &harness,
            &child,
            &format!("evt_owner_restart_{index}"),
            r#"{"type":"started"}"#,
        )
        .await
        .unwrap();
        assert_eq!(owner(), mine);
    }
    let events = harness
        .store
        .snapshot()
        .unwrap()
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap();
    assert!(
        events
            .iter()
            .all(|event| !ycoding_schema::stringify_json(&event.data).contains("owner_")),
        "owner stays out of event payloads"
    );
}

#[compio::test]
async fn restart_reconciliation_marks_active_tasks_lost_without_waking_the_parent() {
    let harness = harness();
    let running = launched(&harness, "call_1").await;
    set_owner(&harness, &running, None, None).await;
    let done = launched(&harness, "call_2").await;
    harness
        .service
        .settle(&done, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    harness.service.dispatch_notifications().await.unwrap();
    let woken = harness.recorder.woken().len();

    assert_eq!(harness.service.reconcile_stale().await.unwrap(), 1);
    assert_eq!(harness.service.reconcile_stale().await.unwrap(), 0);
    assert_eq!(
        harness.service.lost_sessions().unwrap(),
        std::collections::BTreeSet::from([ycoding_schema::LosslessString::from("ses_one")])
    );
    let lost = harness.service.get(&id("ses_one"), &running).unwrap();
    assert_eq!(lost.state, State::Lost);
    assert_eq!(
        harness.service.get(&id("ses_one"), &done).unwrap().state,
        State::Completed
    );

    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 0);
    assert_eq!(harness.recorder.woken().len(), woken);
    assert_eq!(
        harness
            .service
            .dispatch_restart_losses(&id("ses_two"))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        harness
            .service
            .dispatch_restart_losses(&id("ses_one"))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        harness.recorder.woken().len(),
        woken,
        "restart-loss delivery never drives provider work"
    );
    assert!(harness.service.lost_sessions().unwrap().is_empty());
    let expected = assistant_launch(&id("ses_one"), &message("msg_parent"), "call_1")
        .notification(lost.revision.get(), &NotificationType::Lost);
    assert!(harness.sessions.pending(&expected).unwrap().is_some());
}

#[compio::test]
async fn child_autonomy_inherits_the_strongest_ancestor_level_but_no_goal_authority() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let autonomy = Autonomy::new(harness.store.client());
    assert!(!autonomy.effective(&child).unwrap().can_auto_permission());
    set_rules(&autonomy, &id("ses_one"), 1).await;
    let inherited = autonomy.effective(&child).unwrap();
    assert!(inherited.can_auto_permission() && !inherited.can_auto_guardrail());
    assert!(!inherited.can_auto_answer());
    set_rules(&autonomy, &id("ses_one"), 2).await;
    let reviews = autonomy.effective(&child).unwrap();
    assert!(reviews.can_auto_permission() && reviews.can_auto_guardrail());
    set_rules(&autonomy, &id("ses_one"), 0).await;
    autonomy
        .set_goal(&id("ses_one"), Goal::new("Finish", None, None))
        .await
        .unwrap();
    let goal = autonomy.effective(&child).unwrap();
    assert!(
        goal.goal_active
            && !goal.can_auto_answer()
            && !goal.can_auto_permission()
            && !goal.can_auto_guardrail()
    );
}

#[compio::test]
async fn goal_continuation_waits_for_active_children() {
    use ycoding_core::session::autonomy::{
        Steer, SteerDecision, SteerFuture, SteerRequest, continue_goal,
    };
    struct Next;
    impl Steer for Next {
        fn steer(&self, _: SteerRequest) -> SteerFuture<'_> {
            Box::pin(async { SteerDecision::continue_with("next") })
        }
    }
    let harness = harness();
    let autonomy = Autonomy::new(harness.store.client());
    autonomy
        .set_goal(&id("ses_one"), Goal::new("Finish", None, None))
        .await
        .unwrap();
    let child = launched(&harness, "call_1").await;
    assert!(
        continue_goal(
            &autonomy,
            &harness.sessions,
            &Next,
            &id("ses_one"),
            None,
            false
        )
        .await
        .unwrap()
        .is_none()
    );
    own_member(&harness, &child, "ses_two", true);
    harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert_eq!(task_state(&harness, &child), State::Supervising);
    assert!(
        continue_goal(
            &autonomy,
            &harness.sessions,
            &Next,
            &id("ses_one"),
            None,
            false
        )
        .await
        .unwrap()
        .is_none()
    );
    own_member(&harness, &child, "ses_two", false);
    harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert!(
        continue_goal(
            &autonomy,
            &harness.sessions,
            &Next,
            &id("ses_one"),
            None,
            false
        )
        .await
        .unwrap()
        .is_some()
    );
}

fn task_row(store: &Store, session: &session::Id) -> ycoding_store::session::Task {
    store
        .snapshot()
        .unwrap()
        .get::<TaskTable>(&tuple_key(&[KeyPart::String(session.as_lossless())]))
        .unwrap()
        .unwrap()
}

async fn step(harness: &Harness, child: &session::Id, kind: &str, event: &str, fields: &str) {
    harness
        .sessions
        .publish(NewEvent {
            id: event.into(),
            aggregate_id: child.as_lossless().clone(),
            created: 70,
            type_: format!("{kind}.1").into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{}","assistantMessageID":"msg_asst"{fields}}}"#,
                child.as_lossless().as_str().unwrap()
            ))
            .unwrap(),
        })
        .await
        .unwrap();
}

async fn raw_launch(harness: &Harness, child: &str, call: &str) -> session::Id {
    let child = id(child);
    raw_change(
        harness,
        &child,
        &format!("evt_launch_{call}"),
        &format!(
            r#"{{"type":"launched","parentID":"ses_one","parentAssistantMessageID":"msg_parent","toolCallID":"{call}","inputID":"msg_input_{call}","description":"Raw","agent":"explore","model":{{"providerID":"local","id":"test"}},"promptDigest":"{}","background":true,"delivery":"steer"}}"#,
            "0".repeat(64)
        ),
    )
    .await
    .unwrap();
    child
}

async fn admit(harness: &Harness, child: &session::Id, message_id: &str) {
    harness
        .sessions
        .admit(ycoding_core::session::pending::Request {
            id: message(message_id),
            session_id: child.clone(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"work"},"delivery":"steer"}"#)
                    .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new(format!("evt_{message_id}")).unwrap(),
            created: 60,
        })
        .await
        .unwrap();
}

#[compio::test]
async fn deleting_a_child_session_removes_its_task_and_bumps_the_parent_revision() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    let before = orchestration_revision(&harness.store, "ses_one");
    let delete = |session: &session::Id, event: &str| NewEvent {
        id: event.into(),
        aggregate_id: session.as_lossless().clone(),
        created: 80,
        type_: "session.deleted.2".into(),
        data: parse_json(&format!(
            r#"{{"sessionID":"{}"}}"#,
            session.as_lossless().as_str().unwrap()
        ))
        .unwrap(),
    };
    harness
        .sessions
        .publish(delete(&child, "evt_delete_child"))
        .await
        .unwrap();
    assert!(harness.sessions.get(&child).unwrap().is_none());
    assert!(harness.service.list(&id("ses_one")).unwrap().is_empty());
    assert_eq!(
        orchestration_revision(&harness.store, "ses_one"),
        before + 1
    );

    harness
        .sessions
        .publish(delete(&id("ses_two"), "evt_delete_other"))
        .await
        .unwrap();
    assert_eq!(
        orchestration_revision(&harness.store, "ses_one"),
        before + 1
    );
}

#[compio::test]
async fn step_events_mark_and_clear_the_in_flight_attempt() {
    let harness = harness();
    let child = launched(&harness, "call_1").await;
    assert_eq!(task_row(&harness.store, &child).attempt_started, 0);
    step(
        &harness,
        &child,
        "session.step.started",
        "evt_step_start",
        r#","agent":"build","model":{"providerID":"local","id":"test"}"#,
    )
    .await;
    assert_eq!(task_row(&harness.store, &child).attempt_started, 1);
    step(
        &harness,
        &child,
        "session.step.ended",
        "evt_step_end",
        r#","finish":"stop","cost":0,"tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#,
    )
    .await;
    assert_eq!(task_row(&harness.store, &child).attempt_started, 0);
}

#[compio::test]
async fn recovery_never_replays_an_in_flight_attempt_and_drains_only_durable_pending_work() {
    let harness = harness();
    let cancelling = launched(&harness, "call_cancelling").await;
    raw_change(
        &harness,
        &cancelling,
        "evt_cancel_requested",
        r#"{"type":"cancel_requested"}"#,
    )
    .await
    .unwrap();
    let in_flight = launched(&harness, "call_in_flight").await;
    step(
        &harness,
        &in_flight,
        "session.step.started",
        "evt_in_flight",
        r#","agent":"build","model":{"providerID":"local","id":"test"}"#,
    )
    .await;
    let pending = launched(&harness, "call_pending").await;
    let bare = launched(&harness, "call_bare").await;
    harness.sessions.promote_steers(&bare, 90).await.unwrap();
    let woken_before = harness.recorder.woken().len();

    assert_eq!(harness.service.recover().await.unwrap(), 4);
    let state = |child: &session::Id| harness.service.get(&id("ses_one"), child).unwrap().state;
    assert_eq!(state(&cancelling), State::Cancelled);
    assert_eq!(state(&in_flight), State::Lost);
    assert_eq!(state(&pending), State::Running);
    assert_eq!(state(&bare), State::Lost);
    let excerpts = notifications(&harness.store)
        .into_iter()
        .filter_map(|row| row.excerpt)
        .map(|text| text.to_utf8().unwrap())
        .collect::<Vec<_>>();
    assert!(
        excerpts
            .iter()
            .any(|text| text.contains("in-flight model attempt"))
    );
    assert!(
        excerpts
            .iter()
            .any(|text| text.contains("without durable pending work"))
    );
    assert_eq!(
        harness.recorder.woken()[woken_before..],
        [pending.as_lossless().as_str().unwrap()]
    );
}

#[compio::test]
async fn recovery_restarts_terminal_and_starting_tasks_only_with_durable_pending_work() {
    let harness = harness();
    let finished = launched(&harness, "call_finished").await;
    let idle = launched(&harness, "call_idle").await;
    for child in [&finished, &idle] {
        harness.sessions.promote_steers(child, 90).await.unwrap();
        harness
            .service
            .settle(child, Settlement::Completed { excerpt: None })
            .await
            .unwrap();
    }
    admit(&harness, &finished, "msg_follow_up").await;
    let starting = raw_launch(&harness, "ses_two", "call_starting").await;
    admit(&harness, &starting, "msg_starting_work").await;
    let woken_before = harness.recorder.woken().len();

    assert_eq!(harness.service.recover().await.unwrap(), 2);
    let state = |child: &session::Id| harness.service.get(&id("ses_one"), child).unwrap().state;
    assert_eq!(state(&finished), State::Running);
    assert_eq!(state(&idle), State::Completed);
    assert_eq!(state(&starting), State::Running);
    assert_eq!(harness.recorder.woken().len(), woken_before + 2);
}

#[compio::test]
async fn a_starting_task_without_durable_pending_work_is_started_then_lost() {
    let harness = harness();
    let starting = raw_launch(&harness, "ses_two", "call_starting").await;
    assert_eq!(harness.service.recover().await.unwrap(), 1);
    assert_eq!(
        harness
            .service
            .get(&id("ses_one"), &starting)
            .unwrap()
            .state,
        State::Lost
    );
    assert_eq!(task_row(&harness.store, &starting).revision, 2);
    assert!(harness.recorder.woken().is_empty());
}

async fn pin(harness: &Harness, child: &session::Id, event: &str, time: i64) {
    harness
        .sessions
        .publish(NewEvent {
            id: event.into(),
            aggregate_id: child.as_lossless().clone(),
            created: time,
            type_: "session.pinned.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{}"}}"#,
                child.as_lossless().as_str().unwrap()
            ))
            .unwrap(),
        })
        .await
        .unwrap();
}

fn names(tasks: &[ycoding_schema::session_orchestration::Task]) -> Vec<String> {
    tasks
        .iter()
        .map(|task| task.session_id.as_lossless().as_str().unwrap().to_owned())
        .collect()
}

#[compio::test]
async fn archived_terminal_child_leaves_the_team_until_restored_without_restarting_work() {
    let path = TaskDatabase::new("archive-child");
    let parent = id("ses_one");
    let harness = persistent_harness(&path.0, true);
    let child = launched(&harness, "call_archive").await;
    let sibling = launched(&harness, "call_sibling").await;
    harness.service.cancel(&parent, &child).await.unwrap();
    pin(&harness, &child, "evt_archive_pinned", 100).await;
    let task = harness.service.get(&parent, &child).unwrap();
    let original = harness.service.page(&parent, Some(1), None).unwrap();
    assert_eq!(original.data.as_slice(), std::slice::from_ref(&task));
    assert!(original.next.is_some());
    let sibling_task = harness.service.get(&parent, &sibling).unwrap();
    let stored = task_row(&harness.store, &child);
    let notices = notifications(&harness.store);
    let wakes = harness.recorder.woken();
    let events = harness
        .sessions
        .log(&child, None, 100)
        .unwrap()
        .events
        .len();
    for _ in 0..2 {
        assert!(
            harness
                .sessions
                .change(&child, Change::Archive)
                .await
                .unwrap()
        );
        let visible = harness
            .service
            .page_staged_async(&parent, Some(1), None)
            .await
            .unwrap();
        assert_eq!(visible.data.as_slice(), std::slice::from_ref(&sibling_task));
        assert_eq!(visible.summary.total.get(), 1);
        assert_eq!(visible.summary.running.get(), 1);
        assert_eq!(visible.summary.active.get(), 1);
        assert!(visible.next.is_none() && visible.previous.is_none());
    }
    assert_eq!(harness.recorder.woken(), wakes);
    assert_eq!(harness.recorder.interrupted.lock().unwrap().len(), 1);
    close(harness);

    let harness = persistent_harness(&path.0, false);
    assert_eq!(
        harness.service.list(&parent).unwrap().as_slice(),
        std::slice::from_ref(&sibling_task)
    );
    assert_eq!(
        harness.service.team_view(&parent).unwrap(),
        render_team_view(&[sibling_task], TEAM_VIEW_BYTES).unwrap()
    );
    assert!(harness.service.managed(&child).unwrap());
    assert_eq!(harness.service.get(&parent, &child).unwrap(), task);
    assert!(matches!(
        harness.service.get(&id("ses_two"), &child),
        Err(Error::Forbidden { .. })
    ));
    for _ in 0..2 {
        assert!(
            harness
                .sessions
                .change(&child, Change::Unarchive)
                .await
                .unwrap()
        );
        assert_eq!(
            harness.service.page(&parent, Some(1), None).unwrap(),
            original
        );
    }
    assert_eq!(task_row(&harness.store, &child), stored);
    assert_eq!(notifications(&harness.store), notices);
    assert_eq!(
        harness
            .sessions
            .log(&child, None, 100)
            .unwrap()
            .events
            .len(),
        events + 2
    );
    assert!(harness.recorder.woken().is_empty());
    assert!(harness.recorder.interrupted.lock().unwrap().is_empty());
    close(harness);
}

#[compio::test]
async fn archiving_a_running_session_keeps_owned_work_visible_until_it_settles() {
    let harness = harness();
    let parent = id("ses_one");
    let child = launched(&harness, "call_running").await;
    let running = harness.service.page(&parent, None, None).unwrap();
    assert_eq!(running.summary.running.get(), 1);
    assert!(
        harness
            .sessions
            .change(&child, Change::Archive)
            .await
            .unwrap()
    );
    assert_eq!(harness.service.page(&parent, None, None).unwrap(), running);
    let settled = harness
        .service
        .settle(
            &child,
            Settlement::Completed {
                excerpt: Some("Done".into()),
            },
        )
        .await
        .unwrap();
    assert!(harness.service.team_observation(&parent).unwrap().is_none());
    assert_eq!(
        harness
            .service
            .page(&parent, None, None)
            .unwrap()
            .summary
            .total
            .get(),
        0
    );
    assert!(
        harness
            .sessions
            .change(&child, Change::Unarchive)
            .await
            .unwrap()
    );
    assert_eq!(harness.service.list(&parent).unwrap(), [settled]);
}

#[compio::test]
async fn pages_rank_pinned_then_waiting_starting_running_cancelling_and_settled_with_symmetric_cursors()
 {
    let harness = harness();
    let mut children = Vec::new();
    for index in 0..12 {
        children.push(launched(&harness, &format!("call_{index:02}")).await);
    }
    harness
        .service
        .question(&children[1], "Pick", None)
        .await
        .unwrap();
    harness
        .service
        .settle(&children[2], Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    raw_change(
        &harness,
        &children[3],
        "evt_cancelling",
        r#"{"type":"cancel_requested"}"#,
    )
    .await
    .unwrap();
    pin(&harness, &children[5], "evt_pin_late", 200).await;
    pin(&harness, &children[4], "evt_pin_early", 100).await;
    let starting = raw_launch(&harness, "ses_two", "call_starting").await;

    let first = harness.service.page(&id("ses_one"), None, None).unwrap();
    assert_eq!(first.data.len(), 10);
    assert_eq!(
        (
            first.summary.total.get(),
            first.summary.active.get(),
            first.summary.running.get(),
            first.summary.waiting.get()
        ),
        (13, 12, 9, 1)
    );
    assert_eq!(
        names(&first.data)[..4],
        names(&[
            harness.service.get(&id("ses_one"), &children[4]).unwrap(),
            harness.service.get(&id("ses_one"), &children[5]).unwrap(),
            harness.service.get(&id("ses_one"), &children[1]).unwrap(),
            harness.service.get(&id("ses_one"), &starting).unwrap(),
        ])
    );
    assert_eq!(first.data[0].pinned_at.map(|time| time.get()), Some(100));
    let parent = id("ses_one");
    let tasks = harness.service.list(&parent).unwrap();
    for task in &first.data {
        let listed = tasks
            .iter()
            .find(|item| item.session_id == task.session_id)
            .unwrap();
        assert_eq!(listed.pinned_at, task.pinned_at);
        assert_eq!(
            harness
                .service
                .get(&parent, &task.session_id)
                .unwrap()
                .pinned_at,
            task.pinned_at
        );
    }
    assert!(first.previous.is_none());
    let next = first.next.clone().unwrap();
    assert_eq!(
        (next.rank.0, next.direction.clone()),
        (2, ycoding_schema::session_orchestration::Direction::Next)
    );

    let second = harness
        .service
        .page(&id("ses_one"), None, Some(&next))
        .unwrap();
    assert_eq!(second.data.len(), 3);
    assert_eq!(
        second
            .data
            .iter()
            .map(|task| task.state.clone())
            .collect::<Vec<_>>()[1..],
        [State::Cancelling, State::Completed]
    );
    assert!(second.next.is_none());
    let previous = second.previous.clone().unwrap();
    let back = harness
        .service
        .page(&id("ses_one"), None, Some(&previous))
        .unwrap();
    assert_eq!(names(&back.data), names(&first.data));
    assert!(back.previous.is_none());
    assert_eq!(back.next, first.next);

    let mut walked = names(&first.data);
    walked.extend(names(&second.data));
    let mut every = names(&harness.service.list(&id("ses_one")).unwrap());
    walked.sort();
    every.sort();
    assert_eq!(walked, every);

    let small = harness.service.page(&id("ses_one"), Some(2), None).unwrap();
    assert_eq!(names(&small.data), names(&first.data)[..2]);
    assert!(
        harness
            .service
            .page(&id("ses_unknown"), None, None)
            .is_err()
    );
}

fn guarded(store: &Store, subagents: u64) -> Guardrails {
    let authority = Authority {
        store: store.client(),
        agents: Arc::new(|agent| {
            Some((agent.cloned().unwrap_or_else(|| "build".into()), Vec::new()))
        }),
    };
    let publisher: Publisher = Arc::new(|_| Ok(()));
    Guardrails::new(
        authority,
        Settings {
            workdir: "/project".into(),
            custom: Arc::new(Vec::new),
            enabled: true,
            limits: Limits {
                subagents,
                ..Limits::default()
            },
        },
        publisher,
    )
}

async fn reserved(guardrails: &Guardrails, call: &str) -> Result<Reservation, Error> {
    reserve(
        guardrails,
        &id("ses_one"),
        &"explore".into(),
        "Explore",
        &ToolCall {
            agent: "build".into(),
            source: ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                    call_id: call.into(),
                },
            ),
            invocation_id: call.into(),
        },
    )
    .await
}

fn subagents(guardrails: &Guardrails) -> i64 {
    guardrails
        .status(&id("ses_one"))
        .unwrap()
        .counters
        .iter()
        .find(|counter| counter.id.as_str() == Some("subagents"))
        .unwrap()
        .current
        .get()
}

async fn launch_holding(harness: &Harness, guardrails: &Guardrails, call: &str) -> session::Id {
    harness
        .service
        .launch(LaunchInput {
            guardrails: guardrails.clone(),
            ..input(harness, "ses_one", call, "Look around", 1, "[]")
        })
        .await
        .unwrap()
        .session_id
}

#[compio::test]
async fn a_launched_child_holds_one_subagent_slot_and_the_limit_message_names_its_setting() {
    let harness = harness();
    let guardrails = guarded(&harness.store, 1);
    let child = launch_holding(&harness, &guardrails, "call_1").await;
    assert_eq!(subagents(&guardrails), 1);
    assert_eq!(
        harness
            .service
            .launch(LaunchInput {
                guardrails: guardrails.clone(),
                ..input(&harness, "ses_one", "call_2", "Look around", 1, "[]")
            })
            .await
            .err()
            .unwrap()
            .to_string(),
        "Subagent limit reached: 1/1 subagents running in this session family (call_1). Wait for or stop a running subagent, or raise guardrails.max_concurrent_subagents."
    );
    assert!(
        harness
            .sessions
            .get(&child_of("ses_one", "call_2"))
            .unwrap()
            .is_none()
    );
    assert_eq!(harness.recorder.woken().len(), 1);
    harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert_eq!(subagents(&guardrails), 0);
    reserved(&guardrails, "call_3").await.unwrap();
}

#[compio::test]
async fn every_terminal_child_transition_releases_its_subagent_slot() {
    for ending in ["failed", "lost", "cancelled", "restart"] {
        let harness = harness();
        let guardrails = guarded(&harness.store, 1);
        let child = launch_holding(&harness, &guardrails, "call_1").await;
        assert_eq!(subagents(&guardrails), 1, "{ending}");
        match ending {
            "failed" => harness
                .service
                .settle(
                    &child,
                    Settlement::Failed {
                        error: "boom".into(),
                        excerpt: None,
                    },
                )
                .await
                .map(|_| ()),
            "lost" => harness
                .service
                .settle(&child, Settlement::Lost { excerpt: None })
                .await
                .map(|_| ()),
            "cancelled" => harness
                .service
                .cancel(&id("ses_one"), &child)
                .await
                .map(|_| ()),
            _ => {
                set_owner(&harness, &child, None, None).await;
                harness.service.reconcile_stale().await.map(|_| ())
            }
        }
        .unwrap();
        assert_eq!(subagents(&guardrails), 0, "{ending}");
    }
}

#[compio::test]
async fn a_launch_that_does_not_create_a_child_releases_the_reserved_slot() {
    let harness = harness();
    let guardrails = guarded(&harness.store, 1);
    assert!(matches!(
        harness
            .service
            .launch(LaunchInput {
                guardrails: guardrails.clone(),
                ..input(&harness, "ses_one", "call_1", "Look around", 0, "[]")
            })
            .await,
        Err(Error::DepthLimit(0))
    ));
    assert_eq!(subagents(&guardrails), 0);
}

#[compio::test]
async fn a_launch_retry_keeps_exactly_one_slot_for_the_child() {
    let harness = harness();
    let guardrails = guarded(&harness.store, 1);
    let child = launch_holding(&harness, &guardrails, "call_1").await;
    assert_eq!(launch_holding(&harness, &guardrails, "call_1").await, child);
    assert_eq!(subagents(&guardrails), 1);
    harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert_eq!(launch_holding(&harness, &guardrails, "call_1").await, child);
    assert_eq!(subagents(&guardrails), 0);
}

#[compio::test]
async fn nested_launches_share_the_root_family_subagent_limit() {
    let harness = harness();
    let guardrails = guarded(&harness.store, 1);
    let child = launch_holding(&harness, &guardrails, "call_1").await;
    let child_name = child.as_lossless().as_str().unwrap();
    let error = harness
        .service
        .launch(LaunchInput {
            guardrails: guardrails.clone(),
            ..input(&harness, child_name, "call_nested", "Nested", 2, "[]")
        })
        .await
        .err()
        .unwrap();
    assert!(error.to_string().starts_with("Subagent limit reached: 1/1"));
    assert!(
        harness
            .sessions
            .get(&child_of(child_name, "call_nested"))
            .unwrap()
            .is_none()
    );
    assert_eq!(subagents(&guardrails), 1);
}

#[compio::test]
async fn a_guardrail_rejection_other_than_capacity_names_the_target() {
    let harness = harness();
    let guardrails = guarded(&harness.store, 1);
    let missing = reserve(
        &guardrails,
        &id("ses_missing"),
        &"explore".into(),
        "Explore",
        &ToolCall {
            agent: "build".into(),
            source: ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                    call_id: "call_1".into(),
                },
            ),
            invocation_id: "call_1".into(),
        },
    )
    .await;
    assert_eq!(
        missing.err().unwrap().to_string(),
        "Session guardrail rejected subagent: explore"
    );
}

#[compio::test]
async fn a_failed_child_wake_releases_the_launch_reservation() {
    struct Closed;
    impl Execution for Closed {
        fn resume(&self, _: &session::Id) -> RunFuture {
            panic!("unexpected explicit resumption")
        }

        fn wake(&self, _: &session::Id) -> Outcome {
            Err(ycoding_core::session::run_coordinator::Error::Closed)
        }
        fn interrupt(&self, _: &session::Id) -> RunFuture {
            Box::pin(async { Ok(()) })
        }
    }
    let harness = harness();
    let guardrails = guarded(&harness.store, 1);
    let service = Service::new(harness.sessions.clone(), Arc::new(Closed));
    assert!(
        service
            .launch(LaunchInput {
                guardrails: guardrails.clone(),
                ..input(&harness, "ses_one", "call_1", "Look around", 1, "[]")
            })
            .await
            .is_err()
    );
    assert_eq!(subagents(&guardrails), 0);
}

#[path = "session_orchestration/questions.rs"]
mod question_policy_tests;

#[compio::test]
async fn starting_shared_context_retry_reuses_pruned_durable_input_and_rejects_foreign_projection()
{
    use ycoding_store::session::{ContextStateTable, MessageTable};
    let harness = harness();
    let selected_id = message("msg_starting_selected");
    harness.sessions.admit(ycoding_core::session::pending::Request {
        id: selected_id.clone(), session_id: id("ses_one"),
        event_id: ycoding_schema::event::Id::new("evt_starting_selected").unwrap(), created: 10,
        input: ycoding_schema::session_pending::Message::decode(&parse_json(r#"{"type":"user","data":{"text":"Captured historical fact 😀"},"delivery":"steer"}"#).unwrap()).unwrap(),
    }).await.unwrap();
    harness
        .sessions
        .promote_input(&id("ses_one"), selected_id.as_lossless(), 11)
        .await
        .unwrap();
    let selected = ycoding_core::session::shared_context::Selection::decode(
        &parse_json(r#"{"message_ids":["msg_starting_selected"]}"#).unwrap(),
    )
    .unwrap();
    let launch = || {
        input(
            &harness,
            "ses_one",
            "starting-context",
            "Inspect once",
            1,
            "[]",
        )
    };
    let task = harness
        .service
        .launch_attributed_with_context(
            launch(),
            &ycoding_core::tools::code_mode::Cancellation::default(),
            &Attribution::Unset,
            Some(&selected),
        )
        .await
        .unwrap();
    let ids = assistant_launch(&id("ses_one"), &message("msg_parent"), "starting-context");
    let original = harness
        .sessions
        .pending(&ids.input_id)
        .unwrap()
        .unwrap()
        .data;
    harness
        .sessions
        .promote_input(&task.session_id, ids.input_id.as_lossless(), 12)
        .await
        .unwrap();
    let mut row = task_row(&harness.store, &task.session_id);
    row.state = "starting".into();
    row.revision = 0;
    let input_id = ids.input_id.clone();
    let started_event_id = ids.started_event_id.clone();
    harness
        .store
        .submit(move |tx| {
            TaskTable::put(tx, &row)?;
            // Simulate the crash window after initial input admission but before Started commits.
            tx.delete::<EventTable>(&tuple_key(&[KeyPart::String(
                started_event_id.as_lossless(),
            )]))?;
            tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(selected_id.as_lossless())]))?;
            let mut projected = tx
                .get::<MessageTable>(&tuple_key(&[KeyPart::String(input_id.as_lossless())]))?
                .unwrap();
            projected.session_id = "ses_two".into();
            MessageTable::put(tx, &projected)
        })
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(
        harness
            .service
            .launch_attributed_with_context(
                launch(),
                &ycoding_core::tools::code_mode::Cancellation::default(),
                &Attribution::Unset,
                Some(&selected)
            )
            .await,
        Err(Error::Conflict(_))
    ));
    let child = task.session_id.clone();
    let input_id = ids.input_id.clone();
    harness
        .store
        .submit(move |tx| {
            let input_key = tuple_key(&[KeyPart::String(input_id.as_lossless())]);
            let projected = tx.get::<MessageTable>(&input_key)?.unwrap();
            tx.delete::<MessageTable>(&input_key)?;
            let key = tuple_key(&[KeyPart::String(child.as_lossless())]);
            let mut context = tx.get::<ContextStateTable>(&key)?.unwrap();
            context.covered_through_message_id = Some(input_id.as_lossless().clone());
            context.covered_through_seq = Some(projected.seq);
            ContextStateTable::put(tx, &context)
        })
        .unwrap()
        .await
        .unwrap();
    assert!(harness.sessions.pending(&ids.input_id).unwrap().is_none());
    assert!(harness.sessions.message(&ids.input_id).unwrap().is_none());
    let retry = harness
        .service
        .launch_attributed_with_context(
            launch(),
            &ycoding_core::tools::code_mode::Cancellation::default(),
            &Attribution::Unset,
            Some(&selected),
        )
        .await
        .unwrap();
    assert_eq!(retry.state, State::Running);
    assert_eq!(retry.session_id, task.session_id);
    assert!(
        harness
            .sessions
            .pending_list(&task.session_id)
            .unwrap()
            .is_empty(),
        "an already promoted initial input must not be replayed"
    );
    let admitted = harness
        .store
        .snapshot()
        .unwrap()
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.aggregate_id == *task.session_id.as_lossless()
                && event.type_.as_str() == Some("session.input.admitted.1")
        })
        .collect::<Vec<_>>();
    assert_eq!(admitted.len(), 1);
    let JsonValue::Object(data) = &admitted[0].data else {
        panic!()
    };
    let message =
        ycoding_schema::session_pending::Message::decode(data.get(&"input".into()).unwrap())
            .unwrap();
    let ycoding_schema::session_pending::Message::User(user) = message else {
        panic!()
    };
    assert_eq!(user.data.encode(), original);
    assert!(
        user.data
            .text
            .to_utf8()
            .unwrap()
            .contains("Captured historical fact 😀")
    );
}

async fn set_rules(
    autonomy: &ycoding_core::session::autonomy::Service,
    session: &ycoding_schema::session::Id,
    rules: u8,
) -> ycoding_core::session::autonomy::State {
    autonomy
        .set_decisions(
            session,
            ycoding_core::session::autonomy::DecisionChange::new(
                Some(modes::auto(rules >= 1)),
                Some(modes::auto(rules >= 2)),
                None,
            )
            .unwrap(),
        )
        .await
        .unwrap()
}

fn reviewing_subagents(store: &Store) -> Guardrails {
    let authority = Authority {
        store: store.client(),
        agents: Arc::new(|agent| {
            Some((agent.cloned().unwrap_or_else(|| "build".into()), Vec::new()))
        }),
    };
    let publisher: Publisher = Arc::new(|_| Ok(()));
    Guardrails::new(
        authority,
        Settings {
            workdir: "/project".into(),
            custom: Arc::new(|| {
                vec![ycoding_core::process::guardrails::CustomLayer {
                    rules: vec![ycoding_schema::guardrail::Rule {
                        id: "policy".into(),
                        source: ycoding_schema::guardrail::RuleSource::Custom,
                        decision: ycoding_schema::guardrail::RuleDecision::Ask,
                        actions: vec!["subagent".into()],
                        resources: vec!["*".into()],
                        reason: "Review".into(),
                        priority: ycoding_schema::schema::Int::new(0).unwrap(),
                    }],
                    invalid_files: vec![],
                }]
            }),
            enabled: true,
            limits: Limits::default(),
        },
        publisher,
    )
}

async fn settle_raised_review(guardrails: &Guardrails, human: bool) {
    let request = loop {
        if let Some((_, request)) = guardrails.list_ordered().into_iter().next() {
            break request;
        }
        ycoding_core::exec::sleep(std::time::Duration::from_millis(10)).await;
    };
    let session = id("ses_one");
    if human {
        guardrails
            .reply(
                &session,
                &request.id,
                ycoding_schema::guardrail::Reply::Reject,
            )
            .unwrap();
        return;
    }
    let fingerprint = guardrails
        .request_snapshot(&session, &request.id)
        .unwrap()
        .unwrap()
        .fingerprint;
    let settled = guardrails
        .reconsider(
            &session,
            &request.id,
            ycoding_core::coordination::decisions::Reconsider {
                fingerprint,
                source: ycoding_core::coordination::decisions::Source {
                    coordinator_session_id: id("ses_two"),
                    group_id: Some("cgrp_synthetic".into()),
                    rationale: "Synthetic coordinator reason".into(),
                },
                decision: Some(ycoding_core::coordination::runtime::Decision::Decline),
                answer: None,
                confidence: None,
                gate: ycoding_core::coordination::decisions::Gate {
                    validate: Arc::new(|_| Box::pin(async { true })),
                    current: Arc::new(|| true),
                },
            },
        )
        .await
        .unwrap();
    assert!(settled.settled);
}

#[compio::test]
async fn subagent_preflight_reports_coordinator_feedback_and_keeps_a_human_decline_generic() {
    for scenario in ["coordinator", "human"] {
        let harness = harness();
        modes::guardrails(
            &Autonomy::new(harness.store.client()),
            &id("ses_one"),
            modes::auto(false),
        )
        .await;
        let guardrails = reviewing_subagents(&harness.store);
        let call = ToolCall {
            agent: "build".into(),
            source: ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                    call_id: "call_1".into(),
                },
            ),
            invocation_id: "call_1".into(),
        };
        let parent = id("ses_one");
        let target: ycoding_schema::agent::Id = "explore".into();
        let reserving = reserve(&guardrails, &parent, &target, "Explore", &call);
        let message = futures_util::join!(
            reserving,
            settle_raised_review(&guardrails, scenario == "human")
        )
        .0
        .err()
        .unwrap()
        .to_string();
        if scenario == "coordinator" {
            assert!(message.contains("Project coordination, not a human decision"));
            assert!(message.contains("Synthetic coordinator reason"));
        } else {
            assert_eq!(message, "Session guardrail rejected subagent: explore");
        }
        assert_eq!(
            subagents(&guardrails),
            0,
            "{scenario}: no subagent slot is held"
        );
    }
}

fn own_member(harness: &Harness, owner: &session::Id, member: &str, owned: bool) {
    let owner = owner.as_lossless().clone();
    let member_id = member.to_owned();
    harness
        .store
        .submit(move |tx| {
            let group_key = tuple_key(&[KeyPart::String(&"cgrp_supervising".into())]);
            if tx
                .get::<ycoding_store::coordination::GroupTable>(&group_key)?
                .is_none()
            {
                ycoding_store::coordination::GroupTable::insert(
                    tx,
                    &ycoding_store::coordination::Group {
                        id: "cgrp_supervising".into(),
                        name: "Supervising".into(),
                        revision: 1,
                        master_session_id: "ses_one".into(),
                        concurrency: None,
                        delegated_decisions: None,
                        time_created: 1,
                        time_updated: 1,
                        outcome: None,
                    },
                )?;
            }
            let row = ycoding_store::coordination::Member {
                group_id: "cgrp_supervising".into(),
                session_id: member_id.as_str().into(),
                owner_session_id: owned.then_some(owner),
            };
            if owned {
                ycoding_store::coordination::MemberTable::insert(tx, &row)
            } else {
                tx.delete::<ycoding_store::coordination::MemberTable>(
                    &<ycoding_store::coordination::MemberTable as ycoding_store::TableSpec>::primary_key(&row),
                )?;
                Ok(())
            }
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn notices_for<'a>(
    rows: &'a [ycoding_store::session::Notification],
    child: &session::Id,
    kind: &str,
) -> Vec<&'a ycoding_store::session::Notification> {
    rows.iter()
        .filter(|row| {
            row.task_session_id == *child.as_lossless() && row.type_.as_str() == Some(kind)
        })
        .collect()
}

fn task_state(harness: &Harness, child: &session::Id) -> State {
    harness.service.get(&id("ses_one"), child).unwrap().state
}

#[compio::test]
async fn supervising_settlement_holds_completion_and_hands_back_once_per_new_text() {
    let harness = harness();
    let child = launched(&harness, "call_sv_settle").await;
    own_member(&harness, &child, "ses_two", true);
    let task = harness
        .service
        .settle(
            &child,
            Settlement::Completed {
                excerpt: Some("done".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(task.state, State::Supervising);
    let rows = notifications(&harness.store);
    assert_eq!(notices_for(&rows, &child, "completed").len(), 0);
    let handbacks = notices_for(&rows, &child, "handback");
    assert_eq!(handbacks.len(), 1);
    assert_eq!(
        handbacks[0].excerpt.as_ref().unwrap().as_str(),
        Some("done")
    );

    raw_change(
        &harness,
        &child,
        "evt_sv_repeat",
        r#"{"type":"completed","excerpt":"done"}"#,
    )
    .await
    .unwrap();
    assert_eq!(task_state(&harness, &child), State::Supervising);
    assert_eq!(
        notices_for(&notifications(&harness.store), &child, "handback").len(),
        1
    );

    raw_change(
        &harness,
        &child,
        "evt_sv_new_text",
        r#"{"type":"completed","excerpt":"done more"}"#,
    )
    .await
    .unwrap();
    assert_eq!(
        notices_for(&notifications(&harness.store), &child, "handback").len(),
        2
    );

    own_member(&harness, &child, "ses_two", false);
    raw_change(
        &harness,
        &child,
        "evt_sv_final",
        r#"{"type":"completed","excerpt":"done more"}"#,
    )
    .await
    .unwrap();
    assert_eq!(task_state(&harness, &child), State::Completed);
    let rows = notifications(&harness.store);
    assert_eq!(notices_for(&rows, &child, "completed").len(), 1);
    assert_eq!(notices_for(&rows, &child, "handback").len(), 2);
}

#[compio::test]
async fn supervising_progress_notifies_once_per_new_text_and_memberless_progress_is_silent() {
    let harness = harness();
    let child = launched(&harness, "call_sv_progress").await;
    own_member(&harness, &child, "ses_two", true);
    harness.service.progress(&child, "milestone").await.unwrap();
    let rows = notifications(&harness.store);
    let progress = notices_for(&rows, &child, "progress");
    assert_eq!(progress.len(), 1);
    assert_eq!(
        progress[0].excerpt.as_ref().unwrap().as_str(),
        Some("milestone")
    );

    raw_change(
        &harness,
        &child,
        "evt_sv_progress_repeat",
        r#"{"type":"progressed","progress":{"text":"milestone","time":2}}"#,
    )
    .await
    .unwrap();
    assert_eq!(
        notices_for(&notifications(&harness.store), &child, "progress").len(),
        1
    );
    raw_change(
        &harness,
        &child,
        "evt_sv_progress_next",
        r#"{"type":"progressed","progress":{"text":"next","time":3}}"#,
    )
    .await
    .unwrap();
    assert_eq!(
        notices_for(&notifications(&harness.store), &child, "progress").len(),
        2
    );

    let other = launched(&harness, "call_sv_progress_memberless").await;
    harness.service.progress(&other, "alone").await.unwrap();
    assert_eq!(
        notices_for(&notifications(&harness.store), &other, "progress").len(),
        0
    );
}

#[compio::test]
async fn supervising_change_requires_completed_with_members_and_started_resumes_it() {
    let harness = harness();
    let child = launched(&harness, "call_sv_change").await;
    assert!(
        raw_change(
            &harness,
            &child,
            "evt_sv_from_running",
            r#"{"type":"supervising"}"#
        )
        .await
        .is_err()
    );
    harness
        .service
        .settle(
            &child,
            Settlement::Completed {
                excerpt: Some("done".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(task_state(&harness, &child), State::Completed);
    assert!(
        raw_change(
            &harness,
            &child,
            "evt_sv_no_members",
            r#"{"type":"supervising"}"#
        )
        .await
        .is_err()
    );
    own_member(&harness, &child, "ses_two", true);
    raw_change(
        &harness,
        &child,
        "evt_sv_attach",
        r#"{"type":"supervising"}"#,
    )
    .await
    .unwrap();
    assert_eq!(task_state(&harness, &child), State::Supervising);
    raw_change(&harness, &child, "evt_sv_resume", r#"{"type":"started"}"#)
        .await
        .unwrap();
    assert_eq!(task_state(&harness, &child), State::Running);
}

#[compio::test]
async fn supervising_task_accepts_send_and_cancel() {
    let harness = harness();
    let child = launched(&harness, "call_sv_send_cancel").await;
    own_member(&harness, &child, "ses_two", true);
    harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert_eq!(task_state(&harness, &child), State::Supervising);
    let sent = harness
        .service
        .send(
            &id("ses_one"),
            &child,
            &message("msg_sv_send"),
            "continue",
            "steer",
        )
        .await
        .unwrap();
    assert_eq!(sent.state, State::Running);
    harness
        .service
        .settle(&child, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert_eq!(task_state(&harness, &child), State::Supervising);
    let cancelled = harness
        .service
        .cancel(&id("ses_one"), &child)
        .await
        .unwrap();
    assert_eq!(cancelled.state, State::Cancelled);
}

#[compio::test]
async fn mcp_completion_revives_a_settled_subagent_and_leaves_a_failed_one_idle() {
    let harness = harness();
    let woken = || harness.recorder.woken();
    let notifier = mcp_notifier(harness.service.clone());
    let notice = |session: &session::Id| Notification {
        session_id: session.clone(),
        job_id: "call_mcp".into(),
        description: "run_job".into(),
        state: "completed",
        text: "<mcp id=\"call_mcp\" state=\"completed\" tool=\"jobs_run_job\">\ndone\n</mcp>"
            .into(),
    };

    let settled = launched(&harness, "call_mcp_settled").await;
    harness
        .service
        .settle(&settled, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert_eq!(task_state(&harness, &settled), State::Completed);
    notifier(notice(&settled)).await;
    assert_eq!(task_state(&harness, &settled), State::Running);
    assert!(woken().contains(&settled.as_lossless().as_str().unwrap().to_owned()));

    let failed = launched(&harness, "call_mcp_failed").await;
    harness
        .service
        .settle(
            &failed,
            Settlement::Failed {
                error: "boom".into(),
                excerpt: None,
            },
        )
        .await
        .unwrap();
    let before = woken().len();
    notifier(notice(&failed)).await;
    assert_eq!(task_state(&harness, &failed), State::Failed);
    assert_eq!(woken().len(), before);
}

#[compio::test]
async fn deferred_parent_receives_completed_child_notification_once() {
    let h = harness();
    let owner = launched(&h, "call_parent").await;
    let child = h
        .service
        .launch(input(
            &h,
            owner.as_lossless().as_str().unwrap(),
            "call_leaf",
            "Independent",
            2,
            "[]",
        ))
        .await
        .unwrap()
        .session_id;
    h.service
        .settle(&owner, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    h.service.dispatch_notifications().await.unwrap();
    deferred::open(&h.store, &owner).await;
    let wakes = || {
        h.recorder
            .woken()
            .into_iter()
            .filter(|s| Some(s.as_str()) == owner.as_lossless().as_str())
            .count()
    };
    let before = wakes();
    h.service
        .settle(
            &child,
            Settlement::Completed {
                excerpt: Some("Finished".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(h.service.dispatch_notifications().await.unwrap(), 1);
    assert_eq!(h.service.dispatch_notifications().await.unwrap(), 0);
    assert_eq!(task_state(&h, &owner), State::Running);
    assert_eq!(wakes(), before + 1);
    deferred::assert_pending(&h.store, &owner);
}

#[compio::test]
async fn a_repeated_mcp_completion_reuses_one_deterministic_notice_id() {
    let harness = harness();
    let notifier = mcp_notifier(harness.service.clone());
    let notification = Notification {
        session_id: id("ses_one"),
        job_id: "call_mcp_id".into(),
        description: "run_job".into(),
        state: "completed",
        text: "<mcp id=\"call_mcp_id\" state=\"completed\" tool=\"jobs_run_job\">\ndone\n</mcp>"
            .into(),
    };
    notifier(notification.clone()).await;
    notifier(notification).await;
    let pending = harness.sessions.pending_list(&id("ses_one")).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].id.as_str(),
        Some("msg_mcp_notice_59a7ce5a2066dfba69c2123e")
    );
}

#[compio::test]
async fn external_source_subagent_settles_and_dispatches_notification_outbox() {
    let harness = harness();
    let source = ycoding_schema::tool_invocation::Source::External(
        ycoding_schema::tool_invocation::ExternalSource {
            invocation_id: "req_external_1".into(),
        },
    );
    let mut launch_input = input(
        &harness,
        "ses_one",
        "inv_external_1",
        "Inspect repo",
        1,
        "[]",
    );
    launch_input.source = source.clone();
    let task = harness.service.launch(launch_input).await.unwrap();
    harness
        .service
        .settle(
            &task.session_id,
            Settlement::Completed {
                excerpt: Some("Finished".into()),
            },
        )
        .await
        .unwrap();

    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 1);
    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 0);

    let expected_id = Launch::new(
        &id("ses_one"),
        &source,
        &LosslessString::from("inv_external_1"),
    )
    .notification(
        2,
        &ycoding_schema::session_orchestration::NotificationType::Completed,
    );
    let pending = harness.sessions.pending_list(&id("ses_one")).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(&pending[0].id, expected_id.as_lossless());
}

fn notice_revision(row: &ycoding_store::session::Pending) -> i64 {
    let JsonValue::Object(data) = &row.data else {
        panic!("expected object pending payload");
    };
    let Some(JsonValue::Object(metadata)) = data.get(&"metadata".into()) else {
        panic!("expected metadata object");
    };
    let Some(JsonValue::Number(revision)) = metadata.get(&"revision".into()) else {
        panic!("expected numeric revision");
    };
    *revision as i64
}

#[compio::test]
async fn isolation_restart_notification_reads_skip_other_parents_and_preserve_the_outbox() {
    let harness = harness();
    let child = launched(&harness, "call_outbox").await;
    harness
        .store
        .submit(move |tx| {
            for revision in 1..=101 {
                NotificationTable::insert(
                    tx,
                    &ycoding_store::session::Notification {
                        id: format!("ntf_progress_{revision}").into(),
                        task_session_id: child.as_lossless().clone(),
                        parent_id: "ses_one".into(),
                        type_: "progress".into(),
                        revision,
                        excerpt: Some(format!("progress {revision}").into()),
                        delivered: 0,
                        time_created: 1_000,
                        time_delivered: None,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let reads = harness.store.read_statement(usize::MAX);
    let reader = Service::new(
        store::Service::new(reads.client().clone()),
        harness.recorder.clone(),
    );
    let before = harness.recorder.woken();
    assert!(reader.lost_sessions().unwrap().is_empty());
    assert_eq!(
        reader
            .dispatch_restart_losses(&id("ses_two"))
            .await
            .unwrap(),
        0
    );
    assert_eq!(harness.recorder.woken(), before);
    let pending = harness
        .store
        .snapshot()
        .unwrap()
        .scan::<NotificationTable>(Bound::Unbounded, Bound::Unbounded, 102)
        .unwrap();
    assert_eq!(pending.len(), 101);
    assert!(
        pending
            .iter()
            .all(|row| row.delivered == 0 && row.time_delivered.is_none())
    );
    assert_eq!(
        reads.usage(),
        Default::default(),
        "empty restart lookup walked the global outbox"
    );
}

#[compio::test]
async fn notification_outbox_delivers_revisions_in_numeric_order_within_same_millisecond() {
    let harness = harness();
    let child = launched(&harness, "call_same_ms_order").await;
    let child_id = child.as_lossless().clone();
    let child_text = child_id.as_str().unwrap().to_owned();
    harness
        .store
        .submit(move |tx| {
            for revision in 1..=12i64 {
                NotificationTable::insert(
                    tx,
                    &ycoding_store::session::Notification {
                        id: format!("ntf_{child_text}_{revision}_progress").into(),
                        task_session_id: child_id.clone(),
                        parent_id: "ses_one".into(),
                        type_: "progress".into(),
                        revision,
                        excerpt: Some(format!("progress {revision}").into()),
                        delivered: 0,
                        time_created: 1_000,
                        time_delivered: None,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();

    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 12);
    let revisions: Vec<i64> = harness
        .sessions
        .pending_list(&id("ses_one"))
        .unwrap()
        .iter()
        .map(notice_revision)
        .collect();
    assert_eq!(revisions, (1..=12).collect::<Vec<_>>());
}

#[compio::test]
async fn notification_outbox_blocks_later_notices_for_same_task_when_earlier_returns_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ClosedOnce(AtomicUsize);
    impl Execution for ClosedOnce {
        fn resume(&self, _: &session::Id) -> RunFuture {
            panic!("unexpected explicit resumption")
        }

        fn wake(&self, _: &session::Id) -> Outcome {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(ycoding_core::session::run_coordinator::Error::Closed)
            } else {
                Ok(())
            }
        }

        fn interrupt(&self, _: &session::Id) -> RunFuture {
            Box::pin(async { Ok(()) })
        }
    }

    let harness = harness();
    let child = launched(&harness, "call_retry_blocks_same_task").await;
    let child_id = child.as_lossless().clone();
    let child_text = child_id.as_str().unwrap().to_owned();
    harness
        .store
        .submit(move |tx| {
            for (revision, kind, created) in [(1, "progress", 1_000), (2, "completed", 1_001)] {
                NotificationTable::insert(
                    tx,
                    &ycoding_store::session::Notification {
                        id: format!("ntf_{child_text}_{revision}_{kind}").into(),
                        task_session_id: child_id.clone(),
                        parent_id: "ses_one".into(),
                        type_: kind.into(),
                        revision,
                        excerpt: Some(format!("notice {revision}").into()),
                        delivered: 0,
                        time_created: created,
                        time_delivered: None,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();

    let service = Service::new(
        harness.sessions.clone(),
        Arc::new(ClosedOnce(AtomicUsize::new(0))),
    );
    let first_pass = service.dispatch_notifications().await.unwrap();
    assert_eq!(first_pass, 0);

    let launch = assistant_launch(
        &id("ses_one"),
        &message("msg_parent"),
        "call_retry_blocks_same_task",
    );
    let rev2_id = launch.notification(2, &NotificationType::Completed);
    assert!(harness.sessions.pending(&rev2_id).unwrap().is_none());
    let rows = notifications(&harness.store);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.delivered == 0));

    assert_eq!(service.dispatch_notifications().await.unwrap(), 2);
    let revisions: Vec<i64> = harness
        .sessions
        .pending_list(&id("ses_one"))
        .unwrap()
        .iter()
        .map(notice_revision)
        .collect();
    assert_eq!(revisions, vec![1, 2]);
}

#[compio::test]
async fn notification_outbox_isolates_one_failing_parent_and_includes_agent_metadata() {
    struct FailParentOne;
    impl Execution for FailParentOne {
        fn resume(&self, _: &session::Id) -> RunFuture {
            panic!("unexpected explicit resumption")
        }

        fn wake(&self, parent: &session::Id) -> Outcome {
            if parent.as_lossless().as_str() == Some("ses_one") {
                Err(ycoding_core::session::run_coordinator::Error::Store(
                    Arc::new(ycoding_store::Error::Rejected("parent one wake failed")),
                ))
            } else {
                Ok(())
            }
        }

        fn interrupt(&self, _: &session::Id) -> RunFuture {
            Box::pin(async { Ok(()) })
        }
    }

    let harness = harness();
    let child_one = launched(&harness, "call_fail_parent_one").await;
    let child_two = harness
        .service
        .launch(input(
            &harness,
            "ses_two",
            "call_ok_parent_two",
            "Check second parent",
            1,
            "[]",
        ))
        .await
        .unwrap()
        .session_id;
    harness
        .service
        .settle(
            &child_one,
            Settlement::Completed {
                excerpt: Some("First finished".into()),
            },
        )
        .await
        .unwrap();
    harness
        .service
        .settle(
            &child_two,
            Settlement::Completed {
                excerpt: Some("Second finished".into()),
            },
        )
        .await
        .unwrap();
    let child_one_id = child_one.as_lossless().clone();
    let child_two_id = child_two.as_lossless().clone();
    harness
        .store
        .submit(move |tx| {
            for mut row in tx.scan::<NotificationTable>(Bound::Unbounded, Bound::Unbounded, 10)? {
                if row.task_session_id == child_one_id {
                    row.time_created = 1_000;
                    NotificationTable::put(tx, &row)?;
                } else if row.task_session_id == child_two_id {
                    row.time_created = 2_000;
                    NotificationTable::put(tx, &row)?;
                }
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();

    let failing = Service::new(harness.sessions.clone(), Arc::new(FailParentOne));
    let error = failing.dispatch_notifications().await.unwrap_err();
    assert!(matches!(
        error,
        Error::Execution(ycoding_core::session::run_coordinator::Error::Store(_))
    ));

    let parent_two_pending = harness.sessions.pending_list(&id("ses_two")).unwrap();
    assert_eq!(
        parent_two_pending.len(),
        1,
        "an unrelated parent's notification must still be delivered in the same pass"
    );
    let notice_json = ycoding_schema::stringify_json(&parent_two_pending[0].data);
    assert!(
        notice_json.contains(r#""agent":"explore""#),
        "subagent notification metadata should include the child agent: {notice_json}"
    );
    let rows = notifications(&harness.store);
    let delivered_two = rows
        .iter()
        .find(|row| row.task_session_id == *child_two.as_lossless())
        .unwrap();
    let undelivered_one = rows
        .iter()
        .find(|row| row.task_session_id == *child_one.as_lossless())
        .unwrap();
    assert_eq!(delivered_two.delivered, 1);
    assert_eq!(undelivered_one.delivered, 0);

    assert_eq!(harness.service.dispatch_notifications().await.unwrap(), 1);
}

#[compio::test]
async fn coordination_notice_resume_tolerates_concurrent_revival_of_supervising_owner() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use ycoding_core::{
        coordination::{
            self, Service as CoordinationService,
            runtime::{
                DecisionEscalateInput, DecisionEscalateResult, DecisionResult, Decisions,
                EvaluateInput, Future as DecisionFuture, Options as CoordinationOptions, Pending,
                PendingInput, Runtime as CoordinationRuntime,
            },
        },
        event_feed::Feed,
        job,
        session::{
            execution::{Execution as SessionExecution, Locations, Runner},
            run_coordinator::DrainRequest,
        },
    };
    use ycoding_schema::{ObjectEncoder, coordination as c};
    use ycoding_store::session::Notification as StoreNotification;

    struct NoDecisions;
    impl Decisions for NoDecisions {
        fn settings(&self) -> DecisionFuture<'_, c::Settings> {
            Box::pin(async { Err(coordination::Error::refused("outside this fixture")) })
        }
        fn pending(&self, _: PendingInput) -> DecisionFuture<'_, Vec<Pending>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn evaluate(&self, _: EvaluateInput) -> DecisionFuture<'_, DecisionResult> {
            Box::pin(async { Err(coordination::Error::refused("outside this fixture")) })
        }
        fn escalate(&self, _: DecisionEscalateInput) -> DecisionFuture<'_, DecisionEscalateResult> {
            Box::pin(async { Err(coordination::Error::refused("outside this fixture")) })
        }
    }

    struct Park;
    impl Runner for Park {
        fn drain(&self, _: DrainRequest) -> RunFuture {
            Box::pin(async {
                std::future::pending::<()>().await;
                Ok(())
            })
        }
    }

    struct Counted(Arc<AtomicUsize>);
    impl Locations for Counted {
        fn get(
            &self,
            _: &ycoding_schema::session::Info,
        ) -> Result<Arc<dyn Runner>, ycoding_core::session::run_coordinator::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(Park))
        }
    }

    let harness = harness();
    let master = id("ses_one");
    let alpha = id("ses_two");
    let owner = launched(&harness, "call_race_owner").await;
    let grand = harness
        .service
        .launch(input(
            &harness,
            owner.as_lossless().as_str().unwrap(),
            "call_race_grand",
            "Grandchild",
            2,
            "[]",
        ))
        .await
        .unwrap()
        .session_id;
    harness
        .service
        .settle(
            &grand,
            Settlement::Completed {
                excerpt: Some("Grandchild finished".into()),
            },
        )
        .await
        .unwrap();

    let client = harness.store.client();
    let coordination = CoordinationService::new(client.clone(), Feed::attach(&client));
    let group = coordination
        .create(c::CreateInput {
            name: "Concurrent revival".into(),
            master_session_id: master.clone(),
            member_session_ids: vec![alpha.clone()],
            outcome: None,
        })
        .await
        .unwrap();
    coordination.activate(&group.id).unwrap();
    let jobs = job::Jobs::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let execution = SessionExecution::install(
        harness.sessions.clone(),
        Arc::new(Counted(wakes.clone())),
        jobs.clone(),
        None,
    )
    .unwrap();
    let runtime = CoordinationRuntime::new(CoordinationOptions {
        coordination,
        sessions: harness.sessions.clone(),
        execution,
        decisions: Arc::new(NoDecisions),
        jobs,
        validate_model: Arc::new(|_, _| Box::pin(async { Ok(()) })),
        model_services: Arc::new(|_| {
            Box::pin(async {
                Err(coordination::Error::refused(
                    "model switching is outside this fixture",
                ))
            })
        }),
        creator: None,
    });
    runtime
        .assign(
            &master,
            coordination::runtime::AssignInput {
                session_id: alpha.clone(),
                owner_session_id: owner.clone(),
            },
        )
        .await
        .unwrap();

    harness
        .service
        .settle(&owner, Settlement::Completed { excerpt: None })
        .await
        .unwrap();
    assert_eq!(task_state(&harness, &owner), State::Supervising);

    let grand_id = grand.as_lossless().clone();
    let owner_id = owner.as_lossless().clone();
    client
        .submit(move |tx| {
            NotificationTable::insert(
                tx,
                &StoreNotification {
                    id: "ntf_grand_race".into(),
                    task_session_id: grand_id,
                    parent_id: owner_id,
                    type_: "completed".into(),
                    revision: 99,
                    excerpt: Some("Grandchild finished".into()),
                    delivered: 0,
                    time_created: 1,
                    time_delivered: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();

    let settled = harness
        .sessions
        .publish(NewEvent {
            id: "evt_alpha_done".into(),
            aggregate_id: alpha.as_lossless().clone(),
            created: 10,
            type_: "session.execution.succeeded.1".into(),
            data: ObjectEncoder::new().field("sessionID", &alpha).finish(),
        })
        .await
        .unwrap();

    let payload = ycoding_core::event_feed::Payload::Durable(settled);
    let (orchestration_result, runtime_result) = futures_util::join!(
        harness.service.dispatch_notifications(),
        runtime.handle(&payload),
    );
    assert!(
        orchestration_result.is_ok(),
        "orchestration dispatch failed under concurrent revival: {orchestration_result:?}"
    );
    assert!(
        runtime_result.is_ok(),
        "coordination notice_resume failed under concurrent revival: {runtime_result:?}"
    );
    assert_eq!(task_state(&harness, &owner), State::Running);
    assert!(
        harness.sessions.pending_list(&owner).unwrap().len() >= 2,
        "both orchestration and coordination notifications should be admitted"
    );
    ycoding_core::exec::timeout(std::time::Duration::from_secs(5), async {
        while wakes.load(Ordering::SeqCst) == 0 {
            ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("coordination runtime woke owner");
    assert!(
        harness
            .recorder
            .woken()
            .contains(&owner.as_lossless().to_utf8().unwrap())
    );
}

fn synthetic_task(index: usize, state: &str, updated: i64, description: &str) -> Task {
    let json = format!(
        r#"{{"sessionID":"ses_child_{index:03}","parentID":"ses_parent","description":{desc},"agent":"zeus","model":{{"providerID":"test","id":"m"}},"background":true,"state":"{state}","progress":{{"text":"progress text {index}","time":{updated}}},"question":{{"id":"qst_{index:03}","text":"question text {index}","time":{updated}}},"revision":1,"time":{{"created":1,"updated":{updated}}}}}"#,
        desc = ycoding_schema::stringify_json(&JsonValue::String(description.into())),
    );
    Task::decode(&parse_json(&json).unwrap()).unwrap()
}

#[test]
fn automatic_team_view_observation_keeps_active_full_and_bounds_terminal_to_eight_within_8kib() {
    let long_desc = "d".repeat(200);
    let mut tasks = Vec::new();
    for index in 0..3 {
        tasks.push(synthetic_task(
            index,
            "running",
            1000 + index as i64,
            "active worker",
        ));
    }
    let states = ["completed", "failed", "cancelled", "lost"];
    for index in 0..80 {
        tasks.push(synthetic_task(
            100 + index,
            states[index % states.len()],
            200 + index as i64,
            &long_desc,
        ));
    }
    let observed = render_team_observation(&tasks, TEAM_OBSERVATION_BYTES);
    assert!(observed.text.len() <= TEAM_OBSERVATION_BYTES);
    assert!(observed.text.contains("subagent_control list returns them"));
    let JsonValue::Object(fields) = &observed.view else {
        panic!("expected object");
    };
    let JsonValue::Array(children) = fields.get(&"children".into()).unwrap() else {
        panic!("expected children array");
    };
    assert_eq!(children.len(), 11);
    for child in &children[..3] {
        let JsonValue::Object(child_fields) = child else {
            panic!();
        };
        assert_eq!(
            child_fields.get(&"state".into()),
            Some(&JsonValue::String("running".into()))
        );
        assert!(child_fields.get(&"progress".into()).is_some());
        assert!(child_fields.get(&"question".into()).is_some());
    }
    for (offset, child) in children[3..].iter().enumerate() {
        let JsonValue::Object(child_fields) = child else {
            panic!();
        };
        let expected_id = format!("ses_child_{:03}", 179 - offset);
        assert_eq!(
            child_fields.get(&"sessionID".into()),
            Some(&JsonValue::String(expected_id.into()))
        );
        let Some(JsonValue::String(description)) = child_fields.get(&"description".into()) else {
            panic!("expected description");
        };
        assert!(description.as_str().unwrap().chars().count() <= 120);
        assert!(child_fields.get(&"agent".into()).is_some());
        assert!(child_fields.get(&"model".into()).is_some());
        assert!(child_fields.get(&"state".into()).is_some());
        assert!(child_fields.get(&"progress".into()).is_none());
        assert!(child_fields.get(&"question".into()).is_none());
    }
    assert_eq!(
        fields.get(&"omitted".into()),
        Some(&JsonValue::Number(72.0))
    );
    let JsonValue::Object(by_state) = fields.get(&"omittedByState".into()).unwrap() else {
        panic!("expected omittedByState");
    };
    for state in states {
        assert_eq!(by_state.get(&state.into()), Some(&JsonValue::Number(18.0)));
    }
    let repeated = render_team_observation(&tasks, TEAM_OBSERVATION_BYTES);
    assert_eq!(observed.text, repeated.text);
    assert_eq!(observed.view, repeated.view);

    let explicit = render_team_view(&tasks, TEAM_VIEW_BYTES).unwrap();
    assert!(explicit.text.len() <= TEAM_VIEW_BYTES);
    let JsonValue::Object(explicit_fields) = &explicit.view else {
        panic!();
    };
    let JsonValue::Array(explicit_children) = explicit_fields.get(&"children".into()).unwrap()
    else {
        panic!();
    };
    let terminal_explicit = explicit_children
        .iter()
        .find(|child| {
            matches!(child, JsonValue::Object(f) if f.get(&"sessionID".into()) == Some(&JsonValue::String("ses_child_179".into())))
        })
        .expect("explicit team_view keeps terminal child");
    let JsonValue::Object(terminal_fields) = terminal_explicit else {
        panic!();
    };
    assert!(terminal_fields.get(&"progress".into()).is_some());
    assert!(terminal_fields.get(&"question".into()).is_some());
}
