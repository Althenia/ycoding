#[path = "team/lifecycle.rs"]
mod lifecycle;
mod support;

use prost::{Message, Name};
use std::time::Duration;
use support::*;
use ycoding_core::exec::timeout;
use ycoding_core::session::{
    autonomy::{DecisionMode, Goal},
    orchestration::{LaunchInput, Prepared},
};
use ycoding_core::ycoding_schema::{DomainDecode, model, parse_json, session, session_message};
use ycoding_protocol::v5;
use ycoding_runtime::{LocalAuth, standard};

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    timeout(Duration::from_secs(60), future)
        .await
        .expect("test exceeded its time bound")
}

fn autonomy_get(session: &str) -> Vec<u8> {
    v5::SessionAutonomyGetRequest {
        params: v5::SessionAutonomyGetRequestParams {
            session_id: text(session),
        },
    }
    .encode_to_vec()
}

fn autonomy_set(session: &str, kind: v5::session_autonomy_set::Kind) -> Vec<u8> {
    v5::SessionAutonomySetRequest {
        params: v5::SessionAutonomySetRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionAutonomySet { kind: Some(kind) },
    }
    .encode_to_vec()
}

fn retired_autonomy_branch(session: &str, number: u32) -> Vec<u8> {
    let params = v5::SessionAutonomySetRequestParams {
        session_id: text(session),
    }
    .encode_to_vec();
    let branch = [((number << 3) | 2) as u8, 2, 0x10, 2];
    let mut request = vec![0x0a, params.len() as u8];
    request.extend(params);
    request.extend([0x12, branch.len() as u8]);
    request.extend(branch);
    request
}

fn goal_set(goal: v5::session_autonomy_set_value1_goal::Kind) -> v5::session_autonomy_set::Kind {
    v5::session_autonomy_set::Kind::Value1(v5::SessionAutonomySetValue1 {
        expected_revision: None,
        generation: None,
        goal: v5::SessionAutonomySetValue1Goal { kind: Some(goal) },
        max_no_progress: None,
    })
}

#[compio::test]
async fn autonomy_get_and_set_round_trip_the_durable_state() {
    bounded(async {
        let mut settings = services(LocalAuth::disabled(), true);
        let core = settings.core.as_mut().unwrap();
        let configuration = core.global_configuration.clone().unwrap();
        core.configuration = Some(std::sync::Arc::new(move |info| {
            assert_eq!(info.directory.as_lossless().as_str(), Some("/project"));
            Ok(configuration.clone())
        }));
        let server = start(settings, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let scope = || session_scope("ses_auto");
        let id = session::Id::new("ses_auto").unwrap();
        let core = &world().core;

        let initial: v5::SessionAutonomyGetResult = success(
            client
                .call("session.autonomy.get", scope(), autonomy_get("ses_auto"))
                .await,
        );
        assert_eq!(
            initial.data.mode,
            v5::SessionAutonomyMode::SessionautonomymodeNormal as i32
        );
        assert_eq!(
            (
                initial.data.permissions,
                initial.data.guardrails,
                initial.data.answers
            ),
            (1, 1, 1)
        );
        assert_eq!(
            (
                initial.data.effective.permissions,
                initial.data.effective.guardrails,
                initial.data.effective.answers
            ),
            (1, 1, 1)
        );
        assert!(initial.data.effective.inherited.permissions.is_none());
        assert!(initial.data.effective.inherited.guardrails.is_none());
        assert!(initial.data.effective.inherited.answers.is_none());
        assert!(!initial.data.effective.deferred);
        assert!(initial.data.goal.is_none());

        let mode = |mode: DecisionMode| match mode {
            DecisionMode::Manual => 1,
            DecisionMode::ApproveForMe => 4,
            DecisionMode::Auto => 3,
        };
        for (kind, check) in [
            (
                v5::session_autonomy_set::Kind::Value2(v5::SessionAutonomySetValue2 {
                    permissions: 3,
                    guardrails: None,
                    answers: None,
                }),
                (3, 1, 1),
            ),
            (
                v5::session_autonomy_set::Kind::Value7(v5::SessionAutonomySetValue7 {
                    permissions: None,
                    guardrails: 3,
                    answers: None,
                }),
                (3, 3, 1),
            ),
            (
                v5::session_autonomy_set::Kind::Value8(v5::SessionAutonomySetValue8 {
                    permissions: None,
                    guardrails: None,
                    answers: 3,
                }),
                (3, 3, 3),
            ),
            (
                v5::session_autonomy_set::Kind::Value2(v5::SessionAutonomySetValue2 {
                    permissions: 1,
                    guardrails: Some(1),
                    answers: Some(3),
                }),
                (1, 1, 3),
            ),
        ] {
            let set: v5::SessionAutonomySetResult = success(
                client
                    .call(
                        "session.autonomy.set",
                        scope(),
                        autonomy_set("ses_auto", kind),
                    )
                    .await,
            );
            assert_eq!(
                (set.data.permissions, set.data.guardrails, set.data.answers),
                check
            );
            assert_eq!(
                (
                    set.data.effective.permissions,
                    set.data.effective.guardrails,
                    set.data.effective.answers
                ),
                check
            );
            let stored = core.autonomy.get(&id).unwrap();
            assert_eq!(
                (
                    mode(stored.permissions),
                    mode(stored.guardrails),
                    mode(stored.answers)
                ),
                check
            );
        }

        for kind in [
            v5::session_autonomy_set::Kind::Value2(v5::SessionAutonomySetValue2 {
                permissions: 2,
                guardrails: None,
                answers: None,
            }),
            v5::session_autonomy_set::Kind::Value2(v5::SessionAutonomySetValue2 {
                permissions: 0,
                guardrails: Some(2),
                answers: Some(2),
            }),
            v5::session_autonomy_set::Kind::Value2(v5::SessionAutonomySetValue2 {
                permissions: 2,
                guardrails: Some(4),
                answers: None,
            }),
            v5::session_autonomy_set::Kind::Value7(v5::SessionAutonomySetValue7 {
                permissions: Some(2),
                guardrails: 9,
                answers: None,
            }),
            v5::session_autonomy_set::Kind::Value8(v5::SessionAutonomySetValue8 {
                permissions: None,
                guardrails: Some(2),
                answers: -1,
            }),
        ] {
            assert_eq!(
                client
                    .call_result(
                        "session.autonomy.set",
                        scope(),
                        autonomy_set("ses_auto", kind),
                    )
                    .await,
                Err(ycoding_protocol::connection::ProtocolError::Malformed),
                "an out-of-contract decision mode must fail wire validation"
            );
            let stored = core.autonomy.get(&id).unwrap();
            assert_eq!(
                (
                    mode(stored.permissions),
                    mode(stored.guardrails),
                    mode(stored.answers)
                ),
                (1, 1, 3),
                "a rejected change must leave every category untouched"
            );
        }

        let no_goal = rejected(
            client
                .call(
                    "session.autonomy.set",
                    scope(),
                    autonomy_set(
                        "ses_auto",
                        goal_set(v5::session_autonomy_set_value1_goal::Kind::Value2(true)),
                    ),
                )
                .await,
        );
        assert_eq!(no_goal.type_name, v5::InvalidRequestError::full_name());
        let error = v5::InvalidRequestError::decode(no_goal.payload.as_slice()).unwrap();
        assert_eq!(units(&error.field.unwrap()), "goal");
        assert!(units(&error.message).contains("No retained goal to resume"));

        let mut changes = core.autonomy.changes();
        let calculated: v5::SessionAutonomySetResult = success(
            client
                .call(
                    "session.autonomy.set",
                    scope(),
                    autonomy_set(
                        "ses_auto",
                        goal_set(v5::session_autonomy_set_value1_goal::Kind::Value1(text(
                            "ship it",
                        ))),
                    ),
                )
                .await,
        );
        assert_eq!(calculated.data.goal_request.unwrap().status, 1);
        timeout(Duration::from_secs(5), async {
            loop {
                let request = core.autonomy.get(&id).unwrap().goal_request.unwrap();
                if let ycoding_core::session::autonomy::RequestStatus::Failed(reason) =
                    request.status
                {
                    assert_eq!(
                        reason,
                        ycoding_core::session::autonomy::RequestFailure::ModelUnavailable
                    );
                    break;
                }
                changes.next().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(core.autonomy.get(&id).unwrap().goal.is_none());

        core.autonomy
            .set_goal(&id, Goal::new("ship it", None, Some(5)))
            .await
            .unwrap();
        let active: v5::SessionAutonomyGetResult = success(
            client
                .call("session.autonomy.get", scope(), autonomy_get("ses_auto"))
                .await,
        );
        let goal = active.data.goal.unwrap();
        assert_eq!(units(&goal.text), "ship it");
        assert_eq!(
            goal.status,
            v5::SessionAutonomyGoalStatus::SessionautonomygoalstatusActive as i32
        );
        assert_eq!(
            (goal.iteration, goal.no_progress, goal.max_no_progress),
            (0, 0, 5)
        );

        let stopped: v5::SessionAutonomySetResult = success(
            client
                .call(
                    "session.autonomy.set",
                    scope(),
                    autonomy_set(
                        "ses_auto",
                        goal_set(v5::session_autonomy_set_value1_goal::Kind::Clear(
                            v5::Empty {},
                        )),
                    ),
                )
                .await,
        );
        assert_eq!(
            (
                stopped.data.permissions,
                stopped.data.guardrails,
                stopped.data.answers
            ),
            (1, 1, 3)
        );
        assert_eq!(
            stopped.data.goal.unwrap().status,
            v5::SessionAutonomyGoalStatus::SessionautonomygoalstatusStopped as i32
        );

        let resumed: v5::SessionAutonomySetResult = success(
            client
                .call(
                    "session.autonomy.set",
                    scope(),
                    autonomy_set(
                        "ses_auto",
                        goal_set(v5::session_autonomy_set_value1_goal::Kind::Value2(true)),
                    ),
                )
                .await,
        );
        assert_eq!(
            resumed.data.goal.unwrap().status,
            v5::SessionAutonomyGoalStatus::SessionautonomygoalstatusActive as i32
        );
        assert!(core.autonomy.get(&id).unwrap().goal.unwrap().is_active());

        let missing = rejected(
            client
                .call(
                    "session.autonomy.get",
                    session_scope("ses_missing"),
                    autonomy_get("ses_missing"),
                )
                .await,
        );
        assert_eq!(missing.type_name, v5::SessionNotFoundError::full_name());

        let before = core.autonomy.get(&id).unwrap();
        for number in [4u32, 5, 6] {
            let mut retired = Client::open(server.address(), &[]).await.unwrap();
            let outcome = retired
                .call_result(
                    "session.autonomy.set",
                    scope(),
                    retired_autonomy_branch("ses_auto", number),
                )
                .await;
            assert_eq!(
                outcome,
                Err(ycoding_protocol::connection::ProtocolError::Malformed),
                "retired outer branch {number} must fail wire validation"
            );
            let after = core.autonomy.get(&id).unwrap();
            assert_eq!(
                (
                    mode(after.permissions),
                    mode(after.guardrails),
                    mode(after.answers)
                ),
                (
                    mode(before.permissions),
                    mode(before.guardrails),
                    mode(before.answers)
                ),
                "retired outer branch {number} must not mutate any category"
            );
        }
        server.shutdown().await.unwrap();
    })
    .await;
}

fn launch_input(parent: &str, call: &str) -> LaunchInput {
    LaunchInput {
        parent_id: session::Id::new(parent).unwrap(),
        source: ycoding_core::ycoding_schema::tool_invocation::Source::Assistant(
            ycoding_core::ycoding_schema::tool_invocation::AssistantSource {
                message_id: session_message::Id::new("msg_parent").unwrap(),
                call_id: call.into(),
            },
        ),
        invocation_id: call.into(),
        description: "Explore".into(),
        prompt: "Look around".into(),
        depth_limit: 1,
        prepared: Prepared {
            agent: "explore".into(),
            caller_permissions: Default::default(),
            model: model::Ref::decode(
                &parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            profile_binding: None,
        },
        guardrails: world()
            .core
            .locations
            .session(&session::Id::new(parent).unwrap())
            .unwrap()
            .1
            .guardrails
            .clone(),
    }
}

async fn launched(parent: &str, call: &str) -> String {
    let child = world()
        .core
        .orchestration
        .launch(launch_input(parent, call))
        .await
        .unwrap()
        .session_id;
    world().active_children.started(&child).await;
    child.as_lossless().to_utf8().unwrap()
}

fn list_request(parent: &str, limit: Option<u64>, cursor: Option<&str>) -> Vec<u8> {
    v5::SessionSubagentListRequest {
        params: v5::SessionSubagentListRequestParams {
            parent_id: text(parent),
        },
        query: v5::SessionSubagentListQuery {
            limit,
            cursor: cursor.map(text),
        },
    }
    .encode_to_vec()
}

fn control(parent: &str, child: &str) -> (v5::LosslessString, v5::LosslessString) {
    (text(parent), text(child))
}

fn cancel_request(parent: &str, child: &str) -> Vec<u8> {
    let (parent_id, child_id) = control(parent, child);
    v5::SessionSubagentCancelRequest {
        params: v5::SessionSubagentCancelRequestParams {
            expected_run: None,
            parent_id,
            child_id,
        },
    }
    .encode_to_vec()
}

fn resume_request(parent: &str, child: &str) -> Vec<u8> {
    let (parent_id, child_id) = control(parent, child);
    v5::SessionSubagentResumeRequest {
        params: v5::SessionSubagentResumeRequestParams {
            parent_id,
            child_id,
        },
    }
    .encode_to_vec()
}

fn message_request(parent: &str, child: &str, id: &str, queue: bool) -> Vec<u8> {
    let (parent_id, child_id) = control(parent, child);
    v5::SessionSubagentMessageRequest {
        params: v5::SessionSubagentMessageRequestParams {
            parent_id,
            child_id,
        },
        payload: v5::SessionSubagentMessage {
            expected_run: None,
            message_id: text(id),
            text: text("Check the tests too"),
            delivery: if queue {
                v5::SessionSubagentMessageDelivery::SessionsubagentmessageDeliveryQueue
            } else {
                v5::SessionSubagentMessageDelivery::SessionsubagentmessageDeliverySteer
            } as i32,
        },
    }
    .encode_to_vec()
}

fn answer_request(parent: &str, child: &str, question: &str, answer: Option<&str>) -> Vec<u8> {
    v5::SessionSubagentAnswerRequest {
        params: v5::SessionSubagentAnswerRequestParams {
            parent_id: text(parent),
            child_id: text(child),
            question_id: text(question),
        },
        payload: v5::SessionSubagentAnswer {
            text: answer.map(text),
            data: None,
        },
    }
    .encode_to_vec()
}

fn state(task: &v5::SessionOrchestrationTask) -> v5::SessionOrchestrationTaskState {
    v5::SessionOrchestrationTaskState::try_from(task.state).unwrap()
}

#[compio::test]
async fn subagent_list_pages_owned_children_with_a_summary_and_parent_bound_cursors() {
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let first = launched("ses_team", "call_list_a").await;
        let second = launched("ses_team", "call_list_b").await;

        let all: v5::SessionSubagentListResult = success(
            client
                .call(
                    "session.subagent.list",
                    session_scope("ses_team"),
                    list_request("ses_team", None, None),
                )
                .await,
        );
        let page = all.data;
        let mut ids = page
            .data
            .items
            .iter()
            .map(|task| units(&task.session_id))
            .collect::<Vec<_>>();
        ids.sort();
        let mut expected = vec![first.clone(), second.clone()];
        expected.sort();
        assert_eq!(ids, expected);
        assert_eq!(
            (
                page.summary.total,
                page.summary.active,
                page.summary.running,
                page.summary.waiting
            ),
            (2, 2, 2, 0)
        );
        assert!(page.cursor.previous.is_none() && page.cursor.next.is_none());
        let task = &page.data.items[0];
        assert_eq!(units(&task.parent_id), "ses_team");
        assert_eq!(units(&task.description), "Explore");
        assert_eq!(units(&task.agent), "explore");
        assert_eq!(
            (units(&task.model.provider_id), units(&task.model.id)),
            ("local".to_string(), "test".to_string())
        );
        assert!(task.background);
        assert_eq!(
            state(task),
            v5::SessionOrchestrationTaskState::SessionorchestrationTaskStateRunning
        );

        let head: v5::SessionSubagentListResult = success(
            client
                .call(
                    "session.subagent.list",
                    session_scope("ses_team"),
                    list_request("ses_team", Some(1), None),
                )
                .await,
        );
        assert_eq!(head.data.data.items.len(), 1);
        assert_eq!(head.data.summary.total, 2);
        let cursor = units(
            head.data
                .cursor
                .next
                .as_ref()
                .expect("a second page exists"),
        );
        let tail: v5::SessionSubagentListResult = success(
            client
                .call(
                    "session.subagent.list",
                    session_scope("ses_team"),
                    list_request("ses_team", Some(1), Some(&cursor)),
                )
                .await,
        );
        assert_eq!(tail.data.data.items.len(), 1);
        assert_ne!(
            units(&tail.data.data.items[0].session_id),
            units(&head.data.data.items[0].session_id)
        );
        assert!(tail.data.cursor.previous.is_some() && tail.data.cursor.next.is_none());

        let descriptor = operation("session.subagent.list");
        for (parent, cursor) in [
            ("ses_team", "not a cursor"),
            ("ses_team_two", cursor.as_str()),
        ] {
            let payload = rejected(
                client
                    .call(
                        "session.subagent.list",
                        session_scope(parent),
                        list_request(parent, Some(1), Some(cursor)),
                    )
                    .await,
            );
            assert_eq!(payload.type_name, v5::InvalidCursorError::full_name());
            assert!(descriptor.error_types.contains(&payload.type_name));
        }
        let missing = rejected(
            client
                .call(
                    "session.subagent.list",
                    session_scope("ses_missing"),
                    list_request("ses_missing", None, None),
                )
                .await,
        );
        assert_eq!(missing.type_name, v5::SessionNotFoundError::full_name());
        for child in [first, second] {
            world()
                .core
                .orchestration
                .cancel(
                    &session::Id::new("ses_team").unwrap(),
                    &session::Id::new(child).unwrap(),
                )
                .await
                .unwrap();
        }
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn subagent_controls_act_on_owned_children_and_reject_foreign_or_unknown_ones() {
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let child = launched("ses_team_two", "call_control").await;
        let child_id = session::Id::new(child.as_str()).unwrap();
        let scope = || session_scope("ses_team_two");
        let pending_before = world().core.sessions.pending_list(&child_id).unwrap().len();

        let sent: v5::SessionSubagentMessageResult = success(
            client
                .call(
                    "session.subagent.message",
                    scope(),
                    message_request("ses_team_two", &child, "msg_sub_one", true),
                )
                .await,
        );
        assert_eq!(units(&sent.data.session_id), child);
        assert!(world().core.execution.active().contains(&child_id));
        assert_eq!(
            world().core.sessions.pending_list(&child_id).unwrap().len(),
            pending_before + 1
        );

        let none_open = rejected(
            client
                .call(
                    "session.subagent.answer",
                    scope(),
                    answer_request("ses_team_two", &child, "qst_none", Some("yes")),
                )
                .await,
        );
        assert_eq!(none_open.type_name, v5::QuestionNotFoundError::full_name());
        let error = v5::QuestionNotFoundError::decode(none_open.payload.as_slice()).unwrap();
        assert_eq!(units(&error.request_id), "qst_none");

        let foreign = rejected(
            client
                .call(
                    "session.subagent.cancel",
                    scope(),
                    cancel_request("ses_team_two", "ses_get"),
                )
                .await,
        );
        assert_eq!(foreign.type_name, v5::ForbiddenError::full_name());
        let unknown = rejected(
            client
                .call(
                    "session.subagent.cancel",
                    scope(),
                    cancel_request("ses_team_two", "ses_nope"),
                )
                .await,
        );
        assert_eq!(unknown.type_name, v5::SessionNotFoundError::full_name());
        assert_eq!(
            units(
                &v5::SessionNotFoundError::decode(unknown.payload.as_slice())
                    .unwrap()
                    .session_id
            ),
            "ses_nope"
        );

        let resumed: v5::SessionSubagentResumeResult = success(
            client
                .call(
                    "session.subagent.resume",
                    scope(),
                    resume_request("ses_team_two", &child),
                )
                .await,
        );
        assert_eq!(
            state(&resumed.data),
            v5::SessionOrchestrationTaskState::SessionorchestrationTaskStateRunning
        );
        assert!(world().core.execution.active().contains(&child_id));

        let cancelled: v5::SessionSubagentCancelResult = success(
            client
                .call(
                    "session.subagent.cancel",
                    scope(),
                    cancel_request("ses_team_two", &child),
                )
                .await,
        );
        assert_eq!(
            state(&cancelled.data),
            v5::SessionOrchestrationTaskState::SessionorchestrationTaskStateCancelled
        );

        let conflict = rejected(
            client
                .call(
                    "session.subagent.resume",
                    scope(),
                    resume_request("ses_team_two", &child),
                )
                .await,
        );
        assert_eq!(conflict.type_name, v5::ConflictError::full_name());
        assert!(
            units(
                &v5::ConflictError::decode(conflict.payload.as_slice())
                    .unwrap()
                    .message
            )
            .contains("cancelled")
        );
        assert!(
            operation("session.subagent.resume")
                .error_types
                .contains(&conflict.type_name)
        );

        let restarted: v5::SessionSubagentMessageResult = success(
            client
                .call(
                    "session.subagent.message",
                    scope(),
                    message_request("ses_team_two", &child, "msg_sub_restart", false),
                )
                .await,
        );
        assert_eq!(restarted.data.run, Some(2));
        let stale = rejected(
            client
                .call(
                    "session.subagent.cancel",
                    scope(),
                    v5::SessionSubagentCancelRequest {
                        params: v5::SessionSubagentCancelRequestParams {
                            expected_run: Some(1),
                            parent_id: text("ses_team_two"),
                            child_id: text(&child),
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert!(
            units(
                &v5::ConflictError::decode(stale.payload.as_slice())
                    .unwrap()
                    .message
            )
            .contains("Run 1 is no longer current")
        );
        server.shutdown().await.unwrap();
    })
    .await;
}
