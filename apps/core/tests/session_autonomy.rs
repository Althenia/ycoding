use ycoding_core::session::autonomy::{
    DecisionMode, Error, ExecutionMode, Goal, GoalChange, GoalStatus, Service, State,
};
use ycoding_schema::{parse_json, session};

#[path = "decision_support/mod.rs"]
mod modes;
#[path = "autonomy_support/mod.rs"]
mod support;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn goal(text: &str) -> Goal {
    Goal::new(text, None, None)
}

#[test]
fn extended_goal_state_survives_a_persistence_round_trip() {
    let value = parse_json(r#"{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","goal":{"text":"Ship it","rawText":"Ship it","status":"active","iteration":2,"noProgress":1,"maxNoProgress":3,"phase":"stalled","rework":4,"reworkOpen":[{"unit":"parser","reason":"check failed"}],"stalls":2,"failure":{"fingerprint":"tool.stalled:tool/shell","class":"tool.stalled","unit":"tool/shell","count":2,"recovering":false},"recovery":{"condition":"input-1","seen":[{"fingerprint":"tool.stalled:tool/shell","count":2}]},"accepted":1764892800000}}"#).unwrap();
    assert_eq!(State::read(Some(&value)).encode(), value);
}

#[compio::test]
async fn acceptance_time_is_recorded_on_set_and_resume_and_kept_through_iterations() {
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    };
    let store = support::store();
    let service = Service::new(store.client());
    let id = id("ses_one");
    assert_eq!(goal("Ship it").accepted, None);
    let before = now();
    let set = service.set_goal(&id, goal("Ship it")).await.unwrap();
    let accepted = set.goal.as_ref().unwrap().accepted.unwrap();
    assert!((before..=now()).contains(&accepted));
    let encoded = ycoding_schema::stringify_json(&set.encode());
    assert!(
        encoded.contains(&format!("\"accepted\":{accepted}")),
        "{encoded}"
    );

    ycoding_core::exec::sleep(std::time::Duration::from_millis(3)).await;
    service.advance(&id).await.unwrap();
    service.report(&id).await.unwrap();
    service
        .rework(&id, "parser".into(), "check failed".into(), true)
        .await
        .unwrap();
    let sequence = service.snapshot(&id).unwrap().sequence;
    service
        .record_wait(
            &id,
            sequence,
            ycoding_core::session::autonomy::GoalWait::Shell,
        )
        .await
        .unwrap();
    let kept = service.get(&id).unwrap().goal.unwrap();
    assert_eq!(
        (kept.accepted, kept.iteration, kept.no_progress),
        (Some(accepted), 1, 1)
    );

    let stopped = service.stop(&id).await.unwrap().goal.unwrap();
    assert_eq!(stopped.accepted, Some(accepted));
    let resumed = service
        .change(&id, GoalChange::Resume)
        .await
        .unwrap()
        .goal
        .unwrap();
    let resumed_at = resumed.accepted.unwrap();
    assert!(resumed_at > accepted);
    assert_eq!((resumed.iteration, resumed.no_progress), (1, 1));

    ycoding_core::exec::sleep(std::time::Duration::from_millis(3)).await;
    let replaced = service
        .change(
            &id,
            GoalChange::Replace {
                text: "Ship the follow-up".into(),
                raw_text: None,
                max_no_progress: None,
            },
        )
        .await
        .unwrap()
        .goal
        .unwrap();
    assert!(replaced.accepted.unwrap() > resumed_at);
    let unchanged = service
        .change(&id, GoalChange::Resume)
        .await
        .unwrap()
        .goal
        .unwrap();
    assert_eq!(unchanged.accepted, replaced.accepted);
    let reread = State::read(Some(&service.get(&id).unwrap().encode()));
    assert_eq!(reread.goal.unwrap().accepted, replaced.accepted);
}

#[compio::test]
async fn goal_recovery_interrupts_accepted_work_and_preserves_the_generation_fence() {
    use ycoding_core::session::autonomy::{RequestFailure, RequestStatus};
    let store = support::store();
    let service = Service::new(store.client());
    let session = id("ses_one");
    service
        .accept_goal(
            &session,
            service.snapshot(&session).unwrap().sequence,
            Some(1),
            "Check parser".into(),
            3,
        )
        .await
        .unwrap();
    let change =
        ycoding_core::session::autonomy::DecisionChange::new(Some(DecisionMode::Auto), None, None)
            .unwrap();
    service.set_decisions(&session, change).await.unwrap();
    assert_eq!(
        service.get(&session).unwrap().goal_request.unwrap().status,
        RequestStatus::Accepted
    );
    let recovered = Service::new(store.client());
    recovered.rehydrate().await.unwrap();
    assert_eq!(
        recovered
            .get(&session)
            .unwrap()
            .goal_request
            .unwrap()
            .status,
        RequestStatus::Failed(RequestFailure::Interrupted)
    );
    assert!(
        !recovered
            .accept_goal(
                &session,
                service.snapshot(&session).unwrap().sequence,
                Some(1),
                "Check parser".into(),
                3
            )
            .await
            .unwrap()
            .applied
    );
    assert!(
        recovered
            .accept_goal(
                &session,
                recovered.snapshot(&session).unwrap().sequence,
                Some(2),
                "Check parser".into(),
                3
            )
            .await
            .unwrap()
            .applied
    );
}

#[compio::test]
async fn failures_recover_once_per_fingerprint_and_condition_without_spending_retries() {
    use ycoding_core::session::autonomy::{FailureCause, GoalPhase, GoalWait};
    let store = support::store();
    let service = Service::new(store.client());
    let id = id("ses_one");
    service.set_goal(&id, goal("Ship it")).await.unwrap();
    let cause = || FailureCause {
        fingerprint: "provider.invalid-request:model/fake/model".into(),
        class: "provider.invalid-request".into(),
        unit: "model/fake/model".into(),
    };
    for (condition, expected_count, recovering, rework) in [
        ("input-1", 1, true, 1),
        ("input-1", 2, false, 1),
        ("input-2", 1, true, 2),
    ] {
        let sequence = service.snapshot(&id).unwrap().sequence;
        let applied = service
            .record_failure(&id, sequence, cause(), condition.into())
            .await
            .unwrap();
        let goal = applied.state.goal.unwrap();
        let failure = goal.failure.as_ref().unwrap();
        assert_eq!(
            (failure.count, failure.recovering),
            (expected_count, recovering)
        );
        assert_eq!(
            (goal.rework, goal.no_progress, goal.iteration),
            (Some(rework), 0, 0)
        );
        assert_eq!(
            goal.phase(),
            if recovering {
                GoalPhase::Rework
            } else {
                GoalPhase::Stalled
            }
        );
    }
    let sequence = service.snapshot(&id).unwrap().sequence;
    assert!(
        !service
            .record_failure(&id, sequence - 1, cause(), "stale".into())
            .await
            .unwrap()
            .applied
    );
    service
        .record_wait(&id, sequence, GoalWait::Shell)
        .await
        .unwrap();
    let waiting = service.get(&id).unwrap().goal.unwrap();
    assert_eq!(waiting.phase(), GoalPhase::Waiting);
    assert!(waiting.failure.is_none());
    service.advance(&id).await.unwrap();
    assert!(service.get(&id).unwrap().goal.unwrap().wait.is_none());
    service.record_stall(&id, Some(cause())).await.unwrap();
    service.stop(&id).await.unwrap();
    service.change(&id, GoalChange::Resume).await.unwrap();
    let resumed = service.get(&id).unwrap().goal.unwrap();
    assert!(resumed.failure.is_none() && resumed.recovery.is_none() && resumed.phase.is_none());
    assert_eq!(resumed.stalls, Some(1));
}

#[compio::test]
async fn rework_keeps_the_latest_sixteen_open_units_without_limiting_rework_count() {
    let store = support::store();
    let service = Service::new(store.client());
    let id = id("ses_one");
    service.set_goal(&id, goal("Ship it")).await.unwrap();
    for index in 0..20 {
        service
            .rework(&id, format!("unit-{index}"), "check failed".into(), true)
            .await
            .unwrap();
    }
    let goal = service.get(&id).unwrap().goal.unwrap();
    assert_eq!(
        (
            goal.rework,
            goal.no_progress,
            goal.rework_open.as_ref().unwrap().len()
        ),
        (Some(20), 0, 16)
    );
    assert_eq!(goal.rework_open.unwrap()[0].unit.as_str(), Some("unit-4"));
}

#[compio::test]
async fn an_active_goal_grants_no_permission_answer_or_review_authority() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .set_goal(&id("ses_one"), goal("Finish safely"))
        .await
        .unwrap();
    let effective = service.effective(&id("ses_one")).unwrap();
    assert!(effective.goal_active);
    assert!(!effective.can_auto_answer());
    assert!(!effective.can_auto_permission());
    assert!(!effective.can_auto_guardrail());
}

#[compio::test]
async fn snapshot_fences_with_a_revision_and_canonical_digest() {
    let store = support::store();
    let service = Service::new(store.client());
    let initial = service.snapshot(&id("ses_one")).unwrap();
    assert_eq!(initial.state, State::default());
    assert_eq!(initial.sequence, 0);
    assert_eq!(
        initial.digest,
        "da796d527c5b5af9ddb781550beb8caaa302aaeb838f74bb374253f6544dfae3"
    );

    assert_eq!(service.report(&id("ses_one")).await.unwrap(), initial.state);
    assert_eq!(service.snapshot(&id("ses_one")).unwrap(), initial);

    modes::permissions(&service, &id("ses_one"), DecisionMode::Auto).await;
    let changed = service.snapshot(&id("ses_one")).unwrap();
    assert_eq!(changed.sequence, 1);
    assert_ne!(changed.digest, initial.digest);

    modes::permissions(&service, &id("ses_one"), DecisionMode::Manual).await;
    let back = service.snapshot(&id("ses_one")).unwrap();
    assert_eq!((back.sequence, back.digest), (2, initial.digest));
}

#[compio::test]
async fn every_report_spends_one_no_progress_attempt_and_advance_neither_spends_nor_resets() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .set_goal(&id("ses_one"), Goal::new("Ship the fix", None, Some(3)))
        .await
        .unwrap();
    let first = service.report(&id("ses_one")).await.unwrap().goal.unwrap();
    assert_eq!(
        (first.status, first.no_progress, first.iteration),
        (GoalStatus::Active, 1, 0)
    );
    let advanced = service.advance(&id("ses_one")).await.unwrap().goal.unwrap();
    assert_eq!((advanced.no_progress, advanced.iteration), (1, 1));
    let second = service.report(&id("ses_one")).await.unwrap().goal.unwrap();
    assert_eq!((second.status, second.no_progress), (GoalStatus::Active, 2));
    let exhausted = service.report(&id("ses_one")).await.unwrap().goal.unwrap();
    assert_eq!(
        (exhausted.status, exhausted.no_progress, exhausted.iteration),
        (GoalStatus::Exhausted, 3, 1)
    );
    let after = service.snapshot(&id("ses_one")).unwrap();
    assert_eq!(service.report(&id("ses_one")).await.unwrap(), after.state);
    assert_eq!(service.complete(&id("ses_one")).await.unwrap(), after.state);
    assert_eq!(
        service.snapshot(&id("ses_one")).unwrap().sequence,
        after.sequence
    );
}

#[compio::test]
async fn concurrent_reports_serialize_without_losing_an_attempt() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .set_goal(&id("ses_one"), goal("Ship the fix"))
        .await
        .unwrap();
    let session = id("ses_one");
    let (left, right) = futures_util::join!(service.report(&session), service.report(&session));
    left.unwrap();
    right.unwrap();
    let snapshot = service.snapshot(&id("ses_one")).unwrap();
    let goal = snapshot.state.goal.unwrap();
    assert_eq!(
        (goal.no_progress, goal.status, snapshot.sequence),
        (2, GoalStatus::Active, 3)
    );
}

#[compio::test]
async fn terminal_goals_are_retained_through_mode_changes_and_reactivated_only_by_replacement_or_resume()
 {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .set_goal(&id("ses_one"), goal("Ship it"))
        .await
        .unwrap();
    service.complete(&id("ses_one")).await.unwrap();
    let state = modes::permissions(&service, &id("ses_one"), DecisionMode::Auto).await;
    assert_eq!(state.goal.as_ref().unwrap().status, GoalStatus::Completed);

    let stopped = service.stop(&id("ses_one")).await.unwrap();
    assert_eq!(stopped.goal.as_ref().unwrap().status, GoalStatus::Stopped);
    assert_eq!(
        stopped.goal.as_ref().unwrap().text.as_str(),
        Some("Ship it")
    );

    let resumed = service
        .change(&id("ses_one"), GoalChange::Resume)
        .await
        .unwrap();
    assert_eq!(resumed.goal.as_ref().unwrap().status, GoalStatus::Active);
    assert_eq!(resumed.permissions, DecisionMode::Auto);

    let replaced = service
        .change(
            &id("ses_one"),
            GoalChange::Replace {
                text: " Ship the follow-up ".into(),
                raw_text: Some("raw".into()),
                max_no_progress: Some(0),
            },
        )
        .await
        .unwrap()
        .goal
        .unwrap();
    assert_eq!(replaced.text.as_str(), Some("Ship the follow-up"));
    assert_eq!(replaced.raw_text.unwrap().as_str(), Some("raw"));
    assert_eq!(
        (
            replaced.iteration,
            replaced.no_progress,
            replaced.max_no_progress
        ),
        (0, 0, 1)
    );
}

#[compio::test]
async fn resume_without_a_retained_goal_and_unchanged_active_replacement_write_nothing() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .change(&id("ses_one"), GoalChange::Resume)
        .await
        .unwrap();
    assert_eq!(service.snapshot(&id("ses_one")).unwrap().sequence, 0);

    service
        .set_goal(&id("ses_one"), goal("Ship the fix"))
        .await
        .unwrap();
    let before = service.snapshot(&id("ses_one")).unwrap();
    service
        .change(
            &id("ses_one"),
            GoalChange::Replace {
                text: "Ship the fix".into(),
                raw_text: None,
                max_no_progress: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(service.snapshot(&id("ses_one")).unwrap(), before);
}

#[compio::test]
async fn guarded_calculations_apply_only_at_the_expected_revision_and_stop_fences_a_missing_goal() {
    let store = support::store();
    let service = Service::new(store.client());
    let first = service.snapshot(&id("ses_one")).unwrap();
    let applied = service
        .set_goal_if_current(&id("ses_one"), first.sequence, goal("Calculated"))
        .await
        .unwrap();
    assert!(applied.applied);

    let current = service.snapshot(&id("ses_one")).unwrap();
    service.stop(&id("ses_one")).await.unwrap();
    let stale = service
        .set_goal_if_current(&id("ses_one"), current.sequence, goal("Late"))
        .await
        .unwrap();
    assert!(!stale.applied);
    assert_eq!(stale.state.goal.unwrap().status, GoalStatus::Stopped);

    let other = support::store();
    let fresh = Service::new(other.client());
    let before = fresh.snapshot(&id("ses_one")).unwrap();
    fresh
        .change(&id("ses_one"), GoalChange::Stop)
        .await
        .unwrap();
    let late = fresh
        .set_goal_if_current(&id("ses_one"), before.sequence, goal("Late first goal"))
        .await
        .unwrap();
    assert!(!late.applied);
    assert_eq!(fresh.get(&id("ses_one")).unwrap(), State::default());

    let resumed = service
        .resume_goal_if_current(
            &id("ses_one"),
            service.snapshot(&id("ses_one")).unwrap().sequence,
        )
        .await
        .unwrap();
    assert!(resumed.applied);
    assert_eq!(resumed.state.goal.unwrap().status, GoalStatus::Active);
    assert!(
        !service
            .advance_if_current(&id("ses_one"), 0)
            .await
            .unwrap()
            .applied
    );
}

#[compio::test]
async fn goal_progress_survives_fifty_one_iterations() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .set_goal(&id("ses_one"), goal("Ship the fix"))
        .await
        .unwrap();
    for _ in 0..51 {
        service.advance(&id("ses_one")).await.unwrap();
    }
    let goal = service.get(&id("ses_one")).unwrap().goal.unwrap();
    assert_eq!(
        (goal.status, goal.iteration, goal.no_progress),
        (GoalStatus::Active, 51, 0)
    );
}

#[compio::test]
async fn unknown_sessions_are_not_found_and_corrupt_columns_read_as_the_default_state() {
    let store = support::store();
    let service = Service::new(store.client());
    assert!(matches!(
        service.get(&id("ses_missing")),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        service.report(&id("ses_missing")).await,
        Err(Error::NotFound(_))
    ));

    for corrupt in [
        r#"{"mode":"normal","yolo":7}"#,
        r#"{"mode":"normal","yolo":true,"autoAnswer":true}"#,
        r#"{"mode":"yolo","permissions":"auto","guardrails":"auto","answers":"auto"}"#,
        r#"{"mode":"normal","permissions":"auto","guardrails":"auto","answers":"auto","goal":{"text":"x","status":"paused","iteration":0,"noProgress":0,"maxNoProgress":3}}"#,
        r#"{"mode":"normal","permissions":"auto","guardrails":"auto","answers":"auto","goal":{"text":"x","status":"active","iteration":0,"noProgress":0,"maxNoProgress":0}}"#,
    ] {
        assert_eq!(
            State::read(Some(&parse_json(corrupt).unwrap())),
            State::default(),
            "{corrupt}"
        );
    }
    assert_eq!(State::read(None), State::default());
}

#[test]
fn terminal_and_active_goals_render_visible_reminders() {
    let state = |status: GoalStatus| State {
        goal: Some(Goal {
            status,
            iteration: 2,
            no_progress: 1,
            ..goal("Finish the bounded task")
        }),
        ..State::default()
    };
    assert_eq!(
        [
            GoalStatus::Completed,
            GoalStatus::Stopped,
            GoalStatus::Exhausted
        ]
        .map(|status| state(status).goal_reminder().unwrap()),
        [
            "Autonomous goal is completed: Finish the bounded task",
            "Autonomous goal is stopped: Finish the bounded task",
            "Autonomous goal is exhausted: Finish the bounded task",
        ]
    );
    let active = state(GoalStatus::Active).goal_reminder().unwrap();
    let lines = active.lines().collect::<Vec<_>>();
    assert_eq!(
        lines[0],
        "Active autonomous goal (iteration 2, noProgress 1/3): Finish the bounded task"
    );
    assert_eq!(lines[1], "Execution mode: Sandboxed.");
    assert!(active.contains("Open family reviews block completion and pause no-progress charges"));
    assert!(active.contains("With Defer on, continue independent work"));
    assert!(lines.contains(&"Automatic answering is disabled for this Session. Resolve choices yourself from evidence; the active goal loop may answer pending questions with the Goal agent."));
    assert!(State::default().goal_reminder().is_none());
}

#[compio::test]
async fn execution_mode_defaults_to_sandboxed_propagates_to_children_and_records_session_state() {
    let store = support::store();
    let service = Service::new(store.client());
    let root = id("ses_one");
    let child = id("ses_child");
    store
        .submit(|tx| {
            let mut row = support::record("ses_child");
            row.parent_id = Some("ses_one".into());
            ycoding_store::session::SessionTable::insert(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();

    assert_eq!(service.execution(&root).unwrap(), ExecutionMode::Sandboxed);
    assert_eq!(service.execution(&child).unwrap(), ExecutionMode::Sandboxed);
    assert_eq!(service.get(&root).unwrap().execution, None);
    assert_eq!(service.get(&child).unwrap().execution, None);

    let live_default = ycoding_core::session::live_state::load(&store.client(), &child, || {
        Ok::<_, ()>(ycoding_core::session::live_state::Source {
            sequence: 0,
            digest: String::new(),
        })
    })
    .unwrap();
    assert_eq!(live_default.execution, ExecutionMode::Sandboxed);
    assert!(
        live_default
            .model_text()
            .contains("Execution mode: Sandboxed.")
    );

    let changed = service
        .set_execution(&child, ExecutionMode::FullAccess)
        .await
        .unwrap();
    assert_eq!(changed.execution, Some(ExecutionMode::FullAccess));
    assert_eq!(service.execution(&root).unwrap(), ExecutionMode::FullAccess);
    assert_eq!(
        service.execution(&child).unwrap(),
        ExecutionMode::FullAccess
    );
    let (root_state, _, root_resolved) = service.view(&root).unwrap();
    let (child_state, _, child_resolved) = service.view(&child).unwrap();
    assert_eq!(root_state.execution, Some(ExecutionMode::FullAccess));
    assert_eq!(child_state.execution, Some(ExecutionMode::FullAccess));
    assert_eq!(root_resolved.effective.execution, ExecutionMode::FullAccess);
    assert_eq!(
        child_resolved.effective.execution,
        ExecutionMode::FullAccess
    );

    let live_full = ycoding_core::session::live_state::load(&store.client(), &child, || {
        Ok::<_, ()>(ycoding_core::session::live_state::Source {
            sequence: 0,
            digest: String::new(),
        })
    })
    .unwrap();
    assert_eq!(live_full.execution, ExecutionMode::FullAccess);
    assert!(
        live_full
            .model_text()
            .contains("Execution mode: Full Access.")
    );

    let restored = service
        .set_execution(&root, ExecutionMode::Sandboxed)
        .await
        .unwrap();
    assert_eq!(restored.execution, Some(ExecutionMode::Sandboxed));
    assert_eq!(service.execution(&root).unwrap(), ExecutionMode::Sandboxed);
    assert_eq!(service.execution(&child).unwrap(), ExecutionMode::Sandboxed);
}

mod continuation {
    use super::{DecisionMode, goal, id, modes, support};
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use ycoding_core::session::{
        autonomy::{
            Goal, GoalPhase, GoalStatus, GoalSupervision, InterventionKind, Service, State, Steer,
            SteerDecision, SteerFuture, SteerRequest, continue_goal,
        },
        prompt_cache::sha256,
        store,
    };
    use ycoding_schema::{parse_json, session_message, stringify_json};

    struct Fixed {
        text: Option<&'static str>,
        stop_during: Option<Service>,
        requests: Mutex<Vec<(u64, Option<String>)>>,
    }

    impl Steer for Fixed {
        fn steer(&self, request: SteerRequest) -> SteerFuture<'_> {
            Box::pin(async move {
                self.requests.lock().unwrap().push((
                    request.goal.iteration,
                    request.latest_assistant_text.clone(),
                ));
                if let Some(service) = &self.stop_during {
                    service.stop(&request.session_id).await.unwrap();
                }
                self.text.and_then(SteerDecision::parse)
            })
        }
    }

    fn fixed(text: Option<&'static str>) -> Fixed {
        Fixed {
            text,
            stop_during: None,
            requests: Mutex::default(),
        }
    }

    #[compio::test]
    async fn an_active_goal_admits_one_deterministic_steer_per_iteration_and_advances() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        modes::permissions(&autonomy, &id("ses_one"), DecisionMode::Auto).await;
        autonomy
            .set_goal(&id("ses_one"), goal("Ship it"))
            .await
            .unwrap();
        let steer = fixed(Some("Run the tests next."));

        let first = continue_goal(
            &autonomy,
            &sessions,
            &steer,
            &id("ses_one"),
            Some("Done so far".into()),
            false,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(first.wake);
        let first = first.pending;
        let expected = format!("msg_goal_{}", &sha256("ses_one\u{0}1")[..24]);
        assert_eq!(first.id.as_str(), Some(expected.as_str()));
        assert_eq!(first.type_.as_str(), Some("synthetic"));
        assert_eq!(
            first.delivery.as_ref().and_then(|value| value.as_str()),
            Some("steer")
        );
        let data = stringify_json(&first.data);
        assert!(data.contains("Run the tests next.") && data.contains("Goal · steer"));
        assert!(
            data.contains(r#""autonomy":{"goal":true,"iteration":1,"intervention":"continue"}"#),
            "{data}"
        );
        assert_eq!(
            autonomy
                .get(&id("ses_one"))
                .unwrap()
                .goal
                .unwrap()
                .iteration,
            1
        );
        assert!(
            sessions
                .pending(&session_message::Id::new(expected).unwrap())
                .unwrap()
                .is_some()
        );

        let second = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(second.pending.id, first.id);
        assert_eq!(
            *steer.requests.lock().unwrap(),
            [(0, Some("Done so far".to_owned())), (1, None)]
        );
    }

    #[compio::test]
    async fn an_open_review_item_pauses_goal_continuation_without_spending_the_budget() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        autonomy
            .set_goal(&id("ses_one"), goal("Ship it"))
            .await
            .unwrap();
        let before = autonomy.get(&id("ses_one")).unwrap();
        store
            .submit(|tx| {
                ycoding_store::session::append(
                    tx,
                    &ycoding_store::session::NewEvent {
                        id: "evt_goal_review_gate".into(),
                        aggregate_id: "ses_one".into(),
                        created: 40,
                        type_: "session.review.deferred.1".into(),
                        data: ycoding_schema::parse_json(
                            r#"{"sessionID":"ses_one","itemID":"rvw_goal_gate","kind":"question","reason":"free_text","origin":{"requestID":"frm_goal_gate"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#,
                        )
                        .unwrap(),
                    },
                    None,
                )
                .map(|_| ())
            })
            .unwrap()
            .wait()
            .unwrap();
        let steer = fixed(Some("Run the tests next."));

        let held = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap();

        assert!(held.is_none());
        assert!(steer.requests.lock().unwrap().is_empty());
        assert!(sessions.pending_list(&id("ses_one")).unwrap().is_empty());
        let mut expected = before;
        let goal = expected.goal.as_mut().unwrap();
        goal.phase = Some(ycoding_core::session::autonomy::GoalPhase::Waiting);
        goal.wait = Some(ycoding_core::session::autonomy::GoalWait::Review);
        assert_eq!(autonomy.get(&id("ses_one")).unwrap(), expected);
        let owner = id("ses_one");
        autonomy.set_defer(&owner, true).await.unwrap();
        let first = continue_goal(&autonomy, &sessions, &steer, &owner, None, false)
            .await
            .unwrap();
        assert!(first.is_some(), "Defer must allow independent Goal work");
        for _ in 0..4 {
            continue_goal(&autonomy, &sessions, &steer, &owner, None, false)
                .await
                .unwrap();
        }
        let goal = autonomy.get(&owner).unwrap().goal.unwrap();
        assert_eq!((goal.iteration, goal.no_progress), (2, 0));
        assert!(goal.is_active());
        assert_eq!(steer.requests.lock().unwrap().len(), 3);
        assert_eq!(sessions.pending_list(&owner).unwrap().len(), 2);
        autonomy.set_defer(&owner, false).await.unwrap();
        assert!(
            continue_goal(&autonomy, &sessions, &steer, &owner, None, false)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            ycoding_core::session::review_fold::fold(
                &store.snapshot().unwrap(),
                &[owner.as_lossless().clone()]
            )
            .unwrap()[0]
                .is_open()
        );
    }

    #[compio::test]
    async fn a_goal_steer_is_held_behind_a_staged_revert_without_waking() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        autonomy
            .set_goal(&id("ses_one"), goal("Ship it"))
            .await
            .unwrap();
        support::stage_revert(&sessions, "ses_one").await;
        let steer = fixed(Some("Run the tests next."));

        let held = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap()
            .unwrap();

        assert!(!held.wake);
        assert!(
            sessions
                .get(&id("ses_one"))
                .unwrap()
                .unwrap()
                .revert
                .is_some()
        );
        assert_eq!(sessions.pending_list(&id("ses_one")).unwrap().len(), 1);
        assert_eq!(
            autonomy
                .get(&id("ses_one"))
                .unwrap()
                .goal
                .unwrap()
                .iteration,
            1
        );
    }

    #[compio::test]
    async fn continuation_is_skipped_without_an_active_goal_idle_shells_and_a_steer() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        let steer = fixed(Some("next"));
        assert!(
            continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
                .await
                .unwrap()
                .is_none()
        );

        autonomy
            .set_goal(&id("ses_one"), goal("Ship it"))
            .await
            .unwrap();
        assert!(
            continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, true)
                .await
                .unwrap()
                .is_none()
        );
        assert!(steer.requests.lock().unwrap().is_empty());

        let silent = fixed(None);
        assert!(
            continue_goal(&autonomy, &sessions, &silent, &id("ses_one"), None, false)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            autonomy
                .get(&id("ses_one"))
                .unwrap()
                .goal
                .unwrap()
                .iteration,
            0
        );

        autonomy.complete(&id("ses_one")).await.unwrap();
        assert!(
            continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
                .await
                .unwrap()
                .is_none()
        );
        assert!(steer.requests.lock().unwrap().is_empty());
        assert!(sessions.pending_list(&id("ses_one")).unwrap().is_empty());
    }

    #[compio::test]
    async fn a_goal_stopped_while_the_steer_was_calculated_is_never_continued() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        autonomy
            .set_goal(&id("ses_one"), Goal::new("Ship it", None, None))
            .await
            .unwrap();
        let steer = Fixed {
            text: Some("next"),
            stop_during: Some(autonomy.clone()),
            requests: Mutex::default(),
        };
        assert!(
            continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
                .await
                .unwrap()
                .is_none()
        );
        let state = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
        assert_eq!((state.status, state.iteration), (GoalStatus::Stopped, 0));
        assert!(sessions.pending_list(&id("ses_one")).unwrap().is_empty());
    }

    struct ScriptedSteer {
        replies: Mutex<VecDeque<Option<String>>>,
        calls: Mutex<usize>,
    }

    impl ScriptedSteer {
        fn new(replies: Vec<Option<&str>>) -> Self {
            Self {
                replies: Mutex::new(
                    replies
                        .into_iter()
                        .map(|reply| reply.map(str::to_owned))
                        .collect(),
                ),
                calls: Mutex::new(0),
            }
        }

        fn calls(&self) -> usize {
            *self.calls.lock().unwrap()
        }
    }

    impl Steer for ScriptedSteer {
        fn steer(&self, _request: SteerRequest) -> SteerFuture<'_> {
            *self.calls.lock().unwrap() += 1;
            let reply = self.replies.lock().unwrap().pop_front().flatten();
            Box::pin(async move { reply.and_then(|text| SteerDecision::parse(&text)) })
        }
    }

    #[test]
    fn steer_decision_parses_structured_json_wait_plain_text_and_rejects_empty() {
        let structured = SteerDecision::parse(
            "KIND: challenge_assumption\nFOCUS: missing fixture\nDIRECTIVE: Verify the database seed directly.\nDo not assume it is absent.",
        )
        .unwrap();
        assert_eq!(structured.kind, InterventionKind::ChallengeAssumption);
        assert_eq!(structured.focus.as_deref(), Some("missing fixture"));
        assert_eq!(
            structured.text,
            "Verify the database seed directly. Do not assume it is absent."
        );

        let json = SteerDecision::parse(
            "```json\n{\"kind\":\"change_strategy\",\"focus\":\"flaky check\",\"directive\":\"Isolate the failing unit test.\"}\n```",
        )
        .unwrap();
        assert_eq!(json.kind, InterventionKind::ChangeStrategy);
        assert_eq!(json.focus.as_deref(), Some("flaky check"));
        assert_eq!(json.text, "Isolate the failing unit test.");

        let wait_minimal = SteerDecision::parse("KIND: wait\nFOCUS: external token").unwrap();
        assert_eq!(wait_minimal.kind, InterventionKind::Wait);
        assert_eq!(wait_minimal.focus.as_deref(), Some("external token"));
        assert_eq!(wait_minimal.text, "external token");

        let plain = SteerDecision::parse("  Inspect\n the migration\t next. ").unwrap();
        assert_eq!(plain.kind, InterventionKind::Continue);
        assert_eq!(plain.focus, None);
        assert_eq!(plain.text, "Inspect the migration next.");

        assert!(SteerDecision::parse("   \n\t ").is_none());
        assert!(SteerDecision::parse("KIND: continue\nDIRECTIVE:   ").is_none());
    }

    #[test]
    fn goal_supervision_round_trips_and_decodes_legacy_goals_without_supervision() {
        let legacy = parse_json(
            r#"{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","goal":{"text":"Ship it","status":"active","iteration":1,"noProgress":0,"maxNoProgress":3}}"#,
        )
        .unwrap();
        let decoded = State::read(Some(&legacy));
        let legacy_goal = decoded.goal.as_ref().unwrap();
        assert!(legacy_goal.supervision.is_none());
        assert_eq!(legacy_goal.phase(), GoalPhase::Active);
        assert_eq!(
            legacy_goal.describe(),
            "Goal phase: active; rework 0; stalled units stopped 0; no progress 0/3"
        );

        let mut state = decoded;
        state.goal.as_mut().unwrap().supervision = Some(GoalSupervision {
            last_kind: Some(InterventionKind::Realign),
            last_focus: Some("worktree".into()),
            last_directive: Some("Switch to worktree.".into()),
            last_condition: Some("cond_1".into()),
            repeat_count: 2,
            suppressed_condition: Some("cond_1".into()),
            suppressed_reason: Some("Waiting for new input.".into()),
        });
        let round_trip = State::read(Some(&state.encode()));
        assert_eq!(round_trip, state);
        let supervised = round_trip.goal.as_ref().unwrap();
        assert_eq!(supervised.phase(), GoalPhase::Stalled);
        let described = supervised.describe();
        assert!(described.contains("Previous Goal intervention: Goal · Realign [focus: worktree] (repeat #2 on unchanged evidence) — Switch to worktree."), "{described}");
        assert!(
            described.contains("Supervision hold (stalled): Waiting for new input."),
            "{described}"
        );
    }

    struct TurningSteer {
        usual: ScriptedSteer,
        turns: Mutex<usize>,
    }

    impl Steer for TurningSteer {
        fn steer(&self, request: SteerRequest) -> SteerFuture<'_> {
            self.usual.steer(request)
        }

        fn unstick(&self, _: SteerRequest) -> SteerFuture<'_> {
            *self.turns.lock().unwrap() += 1;
            Box::pin(async {
                SteerDecision::parse(
                    "KIND: change_strategy\nDIRECTIVE: Try the other approach now.",
                )
            })
        }
    }

    #[compio::test]
    async fn a_goal_repeating_itself_gets_one_new_direction_and_then_stops_repeating() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        autonomy
            .set_goal(&id("ses_one"), goal("Ship adaptive steering"))
            .await
            .unwrap();
        let repeated = Some("KIND: continue\nFOCUS: run checks\nDIRECTIVE: Run cargo test.");
        let steer = TurningSteer {
            usual: ScriptedSteer::new(vec![repeated; 5]),
            turns: Mutex::new(0),
        };
        for (attempt, sent, turns, iteration) in [
            (1, Some("Run cargo test."), 0, 1),
            (2, Some("Run cargo test."), 0, 2),
            (3, Some("Try the other approach now."), 1, 3),
            (4, None, 1, 3),
            (5, None, 1, 3),
        ] {
            let continuation =
                continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
                    .await
                    .unwrap();
            assert_eq!(continuation.is_some(), sent.is_some(), "attempt {attempt}");
            if let (Some(continuation), Some(sent)) = (continuation, sent) {
                assert!(
                    stringify_json(&continuation.pending.data).contains(sent),
                    "attempt {attempt}"
                );
            }
            assert_eq!(*steer.turns.lock().unwrap(), turns, "attempt {attempt}");
            let current = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
            assert!(current.is_active(), "attempt {attempt}");
            assert_eq!(current.iteration, iteration, "attempt {attempt}");
        }
        assert_eq!(
            autonomy.get(&id("ses_one")).unwrap().goal.unwrap().phase(),
            GoalPhase::Stalled
        );
    }

    #[compio::test]
    async fn paired_replay_unchanged_evidence_suppresses_loops_and_user_clarification_realigns() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        autonomy
            .set_goal(&id("ses_one"), goal("Ship adaptive steering"))
            .await
            .unwrap();
        let steer = ScriptedSteer::new(vec![
            Some("KIND: continue\nFOCUS: run checks\nDIRECTIVE: Run cargo test."),
            Some("KIND: continue\nFOCUS: run checks\nDIRECTIVE: Run cargo test."),
            Some("KIND: continue\nFOCUS: run checks\nDIRECTIVE: Run cargo test."),
            Some(
                "KIND: realign\nFOCUS: worktree\nDIRECTIVE: Move edits to the requested worktree.",
            ),
        ]);

        let first = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap()
            .unwrap();
        assert!(stringify_json(&first.pending.data).contains("Goal · steer"));
        let g1 = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
        assert_eq!(
            (g1.iteration, g1.no_progress, g1.phase()),
            (1, 0, GoalPhase::Active)
        );
        assert_eq!(g1.supervision.as_ref().unwrap().repeat_count, 0);

        let second = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(second.pending.id, first.pending.id);
        let g2 = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
        assert_eq!(
            (g2.iteration, g2.no_progress, g2.phase()),
            (2, 0, GoalPhase::Active)
        );
        assert_eq!(g2.supervision.as_ref().unwrap().repeat_count, 1);

        let third = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap();
        assert!(third.is_none());
        assert_eq!(steer.calls(), 3);
        let g3 = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
        assert_eq!(
            (g3.iteration, g3.no_progress, g3.phase()),
            (2, 0, GoalPhase::Stalled)
        );
        assert!(
            g3.supervision
                .as_ref()
                .unwrap()
                .suppressed_condition
                .is_some()
        );

        let fourth = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap();
        assert!(fourth.is_none());
        assert_eq!(steer.calls(), 3);

        store
            .submit(|tx| {
                ycoding_store::session::AdmissionReceiptTable::put(
                    tx,
                    &ycoding_store::session::AdmissionReceipt {
                        id: "msg_user_clarify".into(),
                        session_id: "ses_one".into(),
                        type_: "user".into(),
                        delivery: Some("steer".into()),
                        admitted_seq: 42,
                        time_created: 20,
                        text_digest: None,
                        input_origin: None,
                        coordination_group_id: None,
                        notice_source: None,
                        notice_group_id: None,
                        notice_member_session_id: None,
                        notice_member_sequence: None,
                        caused_by: None,
                        goal_decision: None,
                    },
                )?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        let realigned = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(steer.calls(), 4);
        let payload = stringify_json(&realigned.pending.data);
        assert!(payload.contains("Goal · Realign"), "{payload}");
        assert!(payload.contains(r#""intervention":"realign""#), "{payload}");
        assert!(payload.contains(r#""focus":"worktree""#), "{payload}");
        let g4 = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
        assert_eq!(
            (g4.iteration, g4.no_progress, g4.phase()),
            (3, 0, GoalPhase::Active)
        );
        let sup = g4.supervision.as_ref().unwrap();
        assert_eq!(sup.last_kind, Some(InterventionKind::Realign));
        assert_eq!(sup.repeat_count, 0);
        assert!(sup.suppressed_condition.is_none());
    }

    #[compio::test]
    async fn incremental_read_only_tool_progress_is_never_falsely_suppressed() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        autonomy
            .set_goal(&id("ses_one"), goal("Audit modules"))
            .await
            .unwrap();
        let steer = fixed(Some("Inspect the next module."));

        for step in 1..=4 {
            let msg_id = format!("msg_read_{step}");
            let path = format!("src/mod_{step}.rs");
            let body = format!("module {step} content");
            store
                .submit(move |tx| {
                    ycoding_store::session::MessageTable::put(
                        tx,
                        &ycoding_store::session::Message {
                            id: msg_id.as_str().into(),
                            session_id: "ses_one".into(),
                            type_: "assistant".into(),
                            seq: step as i64 * 10,
                            time_created: step as i64 * 10,
                            time_updated: step as i64 * 10,
                            data: parse_json(&format!(
                                r#"{{"type":"assistant","id":"{msg_id}","agent":"build","model":{{"providerID":"openai","id":"test"}},"time":{{"created":{t},"completed":{t}}},"content":[{{"type":"tool","id":"call_{step}","name":"read","time":{{"created":{t},"completed":{t}}},"state":{{"status":"completed","input":{{"path":"{path}"}},"structured":{{}},"content":[{{"type":"text","text":"{body}"}}]}}}}]}}"#,
                                t = step * 10
                            ))
                            .unwrap(),
                        },
                    )?;
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();

            let admitted = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
                .await
                .unwrap();
            assert!(admitted.is_some(), "step {step} should not be suppressed");
            let current = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
            assert_eq!(current.iteration, step as u64);
            assert_eq!(current.phase(), GoalPhase::Active);
            assert_eq!(current.supervision.as_ref().unwrap().repeat_count, 0);
        }
    }

    #[compio::test]
    async fn explicit_wait_intervention_suppresses_without_advancing_iteration_or_no_progress() {
        let store = support::store();
        let autonomy = Service::new(store.client());
        let sessions = store::Service::new(store.client());
        autonomy
            .set_goal(&id("ses_one"), goal("Deploy release"))
            .await
            .unwrap();
        let steer = ScriptedSteer::new(vec![
            Some(
                "KIND: wait\nFOCUS: target environment\nDIRECTIVE: Wait for the user to confirm the target environment.",
            ),
            Some("KIND: continue\nDIRECTIVE: Should not be called on unchanged evidence."),
        ]);

        let first = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap();
        assert!(first.is_none());
        assert_eq!(steer.calls(), 1);
        let g1 = autonomy.get(&id("ses_one")).unwrap().goal.unwrap();
        assert_eq!(
            (g1.iteration, g1.no_progress, g1.phase()),
            (0, 0, GoalPhase::Stalled)
        );
        let sup = g1.supervision.as_ref().unwrap();
        assert!(sup.suppressed_condition.is_some());
        assert_eq!(
            sup.suppressed_reason.as_ref().and_then(|s| s.as_str()),
            Some("Wait for the user to confirm the target environment.")
        );
        assert!(sessions.pending_list(&id("ses_one")).unwrap().is_empty());

        let second = continue_goal(&autonomy, &sessions, &steer, &id("ses_one"), None, false)
            .await
            .unwrap();
        assert!(second.is_none());
        assert_eq!(steer.calls(), 1);
    }
}
