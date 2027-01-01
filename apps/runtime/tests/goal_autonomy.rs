#[path = "support/production_owner.rs"]
mod production_owner;

mod support;

use compio::net::TcpListener;
use futures_channel::oneshot;
use prost::{Message, Name};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_core::exec::timeout;
use ycoding_core::session::autonomy::{RequestFailure, RequestStatus};
use ycoding_core::{
    resources::{catalog::models_dev, config},
    session::autonomy::GoalStatus,
    ycoding_schema::{JsonValue, session, stringify_json},
    ycoding_store::{Metadata, Options, Store, session::SessionTable},
};
use ycoding_protocol::v5;
use ycoding_runtime::{Core, LocalAuth, Production};

const SYNTHESIS: &str = "data: {\"id\":\"goal\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"  Repair\\n the migration and verify the suite.  \"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"goal\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
const STEER: &str = "data: {\"id\":\"steer\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Inspect the migration and run the focused checks.\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"steer\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
const UNSETTLED: &str = "data: {\"id\":\"interrupted\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Partial objective\"},\"finish_reason\":null}]}\n\n";

fn change(text: &str) -> Vec<u8> {
    versioned(text, None)
}

fn versioned(text: &str, generation: Option<u64>) -> Vec<u8> {
    v5::SessionAutonomySetRequest {
        params: v5::SessionAutonomySetRequestParams {
            session_id: support::text("ses_goal"),
        },
        payload: v5::SessionAutonomySet {
            kind: Some(v5::session_autonomy_set::Kind::Value1(
                v5::SessionAutonomySetValue1 {
                    expected_revision: None,
                    generation,
                    goal: v5::SessionAutonomySetValue1Goal {
                        kind: Some(v5::session_autonomy_set_value1_goal::Kind::Value1(
                            support::text(text),
                        )),
                    },
                    max_no_progress: Some(5),
                },
            )),
        },
    }
    .encode_to_vec()
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = value else {
        panic!("object")
    };
    object.get(&key.into()).unwrap()
}

#[test]
fn restored_standalone_goal_extends_the_previous_request_without_a_stored_response() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "goals_from_the_socket_use_the_provider_and_preserve_state_on_failure_or_interruption",
            "--nocapture",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", std::env::temp_dir())
        .env("TMPDIR", std::env::temp_dir())
        .env("YCODING_TEST_GOAL_SCOPE", "standalone")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
fn goals_from_the_socket_use_the_provider_and_preserve_state_on_failure_or_interruption() {
    production_owner::run(|host| {
        Box::pin(async move {
            timeout(Duration::from_secs(90), flow(host, false, None))
                .await
                .unwrap();
        })
    });
}

async fn assert_goal_observations(core: &Core, client: &mut support::Client, id: &session::Id) {
    use ycoding_core::session::autonomy::{FailureCause, Goal, GoalWait};
    let autonomy = &core.autonomy;
    autonomy
        .set_goal(id, Goal::new("Verify the parser", None, None))
        .await
        .unwrap();
    autonomy
        .rework(id, "parser".into(), "regression".into(), true)
        .await
        .unwrap();
    let cause = || FailureCause {
        fingerprint: "tool.stalled:tool/shell".into(),
        class: "tool.stalled".into(),
        unit: "tool/shell".into(),
    };
    autonomy.record_stall(id, Some(cause())).await.unwrap();
    let sequence = autonomy.snapshot(id).unwrap().sequence;
    autonomy
        .record_failure(id, sequence, cause(), "current-input".into())
        .await
        .unwrap();
    let request = || {
        v5::SessionAutonomyGetRequest {
            params: v5::SessionAutonomyGetRequestParams {
                session_id: support::text("ses_goal"),
            },
        }
        .encode_to_vec()
    };
    let result: v5::SessionAutonomyGetResult = support::success(
        client
            .call(
                "session.autonomy.get",
                support::session_scope("ses_goal"),
                request(),
            )
            .await,
    );
    let goal = result.data.goal.unwrap();
    assert!(goal.accepted.is_some_and(|accepted| accepted > 0));
    assert_eq!(
        goal.accepted,
        autonomy.get(id).unwrap().goal.unwrap().accepted
    );
    assert_eq!(
        (
            goal.phase,
            goal.wait,
            goal.rework,
            goal.stalls,
            goal.no_progress
        ),
        (Some(3), None, Some(2), Some(1), 0)
    );
    let open = goal.rework_open.unwrap();
    assert_eq!(support::units(&open.items[0].unit), "parser");
    assert_eq!(support::units(&open.items[0].reason), "regression");
    let failure = goal.failure.unwrap();
    assert_eq!((failure.count, failure.recovering), (1, true));
    assert_eq!(
        support::units(&failure.fingerprint),
        "tool.stalled:tool/shell"
    );
    assert_eq!(support::units(&failure.class), "tool.stalled");
    assert_eq!(support::units(&failure.unit), "tool/shell");
    let recovery = goal.recovery.unwrap();
    assert_eq!(support::units(&recovery.condition), "current-input");
    assert_eq!(recovery.seen.items[0].count, 1);
    assert_eq!(
        support::units(&recovery.seen.items[0].fingerprint),
        "tool.stalled:tool/shell"
    );
    let sequence = autonomy.snapshot(id).unwrap().sequence;
    autonomy
        .record_wait(id, sequence, GoalWait::Shell)
        .await
        .unwrap();
    let result: v5::SessionAutonomyGetResult = support::success(
        client
            .call(
                "session.autonomy.get",
                support::session_scope("ses_goal"),
                request(),
            )
            .await,
    );
    let goal = result.data.goal.unwrap();
    assert_eq!((goal.phase, goal.wait), (Some(2), Some(2)));
    assert!(goal.failure.is_none());
}

async fn wait_status(core: &Core, id: &session::Id, generation: u64, status: RequestStatus) {
    let mut changes = core.autonomy.changes();
    timeout(Duration::from_secs(8), async {
        loop {
            if core
                .autonomy
                .snapshot(id)
                .unwrap()
                .state
                .goal_request
                .is_some_and(|r| r.generation == generation && r.status == status)
            {
                break;
            }
            changes.next().await.expect("autonomy observer");
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "waiting for generation {generation} {status:?}: {:?}",
            core.autonomy.snapshot(id)
        )
    });
}

async fn receipt(
    client: &mut support::Client,
    text: &str,
    generation: Option<u64>,
) -> v5::SessionAutonomySetResult {
    support::success(
        client
            .call(
                "session.autonomy.set",
                support::session_scope("ses_goal"),
                versioned(text, generation),
            )
            .await,
    )
}

async fn subscribe(client: &mut support::Client, follow: bool) {
    let scope = support::session_scope("ses_goal");
    let request = client
        .send(
            "session.log",
            scope.clone(),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: support::text("ses_goal"),
                },
                query: v5::SessionLogRequestQuery {
                    after: None,
                    follow: Some(follow),
                },
            }
            .encode_to_vec(),
        )
        .await;
    client.subscribe_log(&request, scope).await;
}

async fn replay(client: &mut support::Client, generation: u64) -> Vec<i32> {
    subscribe(client, false).await;
    observed(client, generation).await
}

async fn observed(client: &mut support::Client, generation: u64) -> Vec<i32> {
    client.run_for(Duration::from_millis(300)).await;
    client
        .batches
        .iter()
        .flat_map(|b| &b.events)
        .filter_map(|record| {
            let bytes = record.event.payload.as_slice();
            let item = if record.event.type_name == v5::PublicEvent::full_name() {
                let Some(v5::public_event::Kind::SessionAutonomyUpdated(item)) =
                    v5::PublicEvent::decode(bytes).unwrap().kind
                else {
                    return None;
                };
                item
            } else if record.event.type_name == v5::SessionLogItem::full_name() {
                let Some(v5::session_log_item::Kind::Value86(item)) =
                    v5::SessionLogItem::decode(bytes).unwrap().kind
                else {
                    return None;
                };
                item
            } else {
                return None;
            };
            if support::units(&item.data.session_id) != "ses_goal" {
                return None;
            }
            item.data
                .state
                .goal_request
                .filter(|r| r.generation == generation)
                .map(|r| r.status)
        })
        .collect()
}

#[test]
fn native_spending_decision_is_bound_to_one_effect_and_one_goal_turn() {
    // Each production execution owner requires its own process.
    const CHILD: &str = "YCODING_TEST_QUESTION_TURN_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_spending_decision_is_bound_to_one_effect_and_one_goal_turn",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove("YCODING_TEST_GOAL_SCOPE")
            .env_remove("YCODING_TEST_GOAL_CONTINUE")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    production_owner::run(|host| {
        Box::pin(async move {
            timeout(Duration::from_secs(90), flow(host, true, None))
                .await
                .unwrap();
        })
    });
}

async fn native_spending_turn(
    core: &Core,
    client: &mut support::Client,
    id: &session::Id,
    turns: &mut see::sync::Receiver<usize>,
) {
    use ycoding_core::{
        event_feed::{Data, Payload, Scope},
        session::autonomy::Goal,
        tools::policy::questions::spending::SpendingAction,
        ycoding_schema::{permission, question},
    };
    core.autonomy
        .set_goal(id, Goal::new("Verify the parser", None, None))
        .await
        .unwrap();
    let (_, location) = core.locations.session(id).unwrap();
    let ready = Arc::new(maitake_sync::WaitQueue::new());
    let wake = ready.clone();
    let events = core
        .events
        .subscribe(Scope::Session(id.clone()), None, move || wake.wake())
        .unwrap();
    let effects = std::sync::atomic::AtomicUsize::new(0);
    let (request_id, wait) = location
        .questions
        .request_spending(
            SpendingAction {
                session: id.clone(),
                operation: permission::Id::new("per_native_invoice").unwrap(),
                payee: "synthetic-merchant".into(),
                currency: "EUR".into(),
                minor_units: 12345,
            },
            Default::default(),
            |bound| {
                assert_eq!(bound.session, *id);
                assert_eq!(bound.minor_units, 12345);
                effects.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
        )
        .unwrap();
    let key = ycoding_core::coordination::decisions::id_text(&request_id)
        .to_utf8()
        .unwrap();
    timeout(Duration::from_secs(12), async {
        loop {
            while let Some(item) = events.next().unwrap() {
                if let Payload::Durable(entry) = &item.payload
                    && entry.type_.as_str() == Some("session.input.admitted.1")
                {
                    let input = field(&entry.data, "input");
                    let receipt = field(field(field(input, "data"), "metadata"), "goalDecision");
                    assert_eq!(
                        field(receipt, "outcome"),
                        &JsonValue::String("waiting".into())
                    );
                    assert_eq!(
                        field(field(receipt, "candidate"), "requestID"),
                        &JsonValue::String(key.as_str().into())
                    );
                    return;
                }
            }
            let _ = ready.wait().await;
        }
    })
    .await
    .expect("normal goal decision consumer recorded the pending question");
    assert_eq!(*turns.borrow(), 0);
    let reply = v5::SessionQuestionReplyRequest {
        params: v5::SessionQuestionReplyRequestParams {
            session_id: support::text("ses_goal"),
            request_id: support::text(&key),
        },
        payload: v5::QuestionReply {
            answers: v5::QuestionReplyAnswers {
                items: vec![v5::QuestionAnswer {
                    items: vec![support::text("Approve this payment")],
                }],
            },
        },
    }
    .encode_to_vec();
    let _: v5::SessionQuestionReplyResult = support::success(
        client
            .call(
                "session.question.reply",
                support::session_scope("ses_goal"),
                reply.clone(),
            )
            .await,
    );
    wait.await.unwrap();
    assert_eq!(effects.load(std::sync::atomic::Ordering::SeqCst), 1);
    let duplicate = support::rejected(
        client
            .call(
                "session.question.reply",
                support::session_scope("ses_goal"),
                reply,
            )
            .await,
    );
    assert_eq!(duplicate.type_name, v5::QuestionNotFoundError::full_name());
    for _ in 0..2 {
        core.events
            .emit(
                Data::QuestionReplied(Box::new(question::RepliedData {
                    session_id: id.clone(),
                    request_id: request_id.clone(),
                    answers: vec![vec!["One".into()]],
                })),
                None,
            )
            .unwrap();
    }
    timeout(Duration::from_secs(15), turns.wait_for(|n| *n > 0))
        .await
        .expect("production runner reached the local provider")
        .unwrap();
    let page = core.sessions.log(id, None, 512).unwrap();
    let outcomes: Vec<_> = page
        .events
        .iter()
        .filter(|entry| entry.event.0.event_type.as_str() == Some("session.input.admitted"))
        .filter_map(|entry| {
            let data = &entry.event.0.data.0;
            let input = data.get(&"input".into())?;
            let JsonValue::Object(body) = field(input, "data") else {
                return None;
            };
            let metadata = body.get(&"metadata".into())?;
            let receipt = field(metadata, "goalDecision");
            Some(field(receipt, "outcome").clone())
        })
        .collect();
    assert_eq!(
        outcomes,
        [
            JsonValue::String("waiting".into()),
            JsonValue::String("resumed".into())
        ]
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "foreground AppKit sheets: requires YCODING_TEST_FOREGROUND=goal-journey and YCODING_TEST_GOAL_DESKTOP pointing to visual_scene"]
fn desktop_generated_goal_replaces_the_retained_goal_without_chat() {
    assert_eq!(
        std::env::var("YCODING_TEST_FOREGROUND").as_deref(),
        Ok("goal-journey"),
        "manual only: set YCODING_TEST_FOREGROUND=goal-journey to allow foreground AppKit sheets"
    );
    assert_eq!(
        std::env::var("YCODING_TEST_ISOLATED_MACOS").as_deref(),
        Ok("1"),
        "Native sheets require an isolated Mac test session"
    );
    let binary = std::env::var_os("YCODING_TEST_GOAL_DESKTOP").expect("visual_scene binary");
    production_owner::run(move |host| {
        Box::pin(async move {
            timeout(Duration::from_secs(90), flow(host, false, Some(binary)))
                .await
                .unwrap();
        })
    });
}

async fn flow(host: &production_owner::Host, settlement: bool, binary: Option<std::ffi::OsString>) {
    let desktop = binary.is_some();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let replies = Arc::new(Mutex::new(VecDeque::from([(200, SYNTHESIS), (200, STEER)])));
    let standalone = std::env::var("YCODING_TEST_GOAL_SCOPE").as_deref() == Ok("standalone");
    let continuation = std::env::var_os("YCODING_TEST_GOAL_CONTINUE").is_some();
    let first_turn = Arc::new(std::sync::atomic::AtomicBool::new(
        continuation || standalone,
    ));
    if continuation {
        replies.lock().unwrap().push_back((200, STEER));
    }
    let scripted = replies.clone();
    let (requests, received) = async_channel::unbounded();
    let (steps, stepped) = async_channel::unbounded::<JsonValue>();
    let hold = Arc::new(maitake_sync::Mutex::new(None::<oneshot::Receiver<()>>));
    let held = hold.clone();
    let (stop_provider, stopped_provider) = see::sync::channel(false);
    let stopped_requests = stopped_provider.clone();
    let (turn_count, mut turns) = see::sync::channel(0_usize);
    let handler = axum::routing::post(move |body: axum::body::Bytes| {
        let scripted = scripted.clone();
        let first_turn = first_turn.clone();
        let requests = requests.clone();
        let steps = steps.clone();
        let held = held.clone();
        let mut stopped = stopped_requests.clone();
        let turn_count = turn_count.clone();
        async move {
            let body =
                ycoding_core::ycoding_schema::parse_json(std::str::from_utf8(&body).unwrap())
                    .unwrap();
            let encoded = stringify_json(&body);
            let draft = desktop && encoded.contains("Draft a migration check");
            let helper = encoded.contains("Recent conversation context:");
            if draft {
                let JsonValue::Array(messages) = field(&body, "messages") else {
                    panic!("messages")
                };
                let JsonValue::String(prompt) = field(messages.last().unwrap(), "content") else {
                    panic!("prompt")
                };
                let input =
                    ycoding_core::ycoding_schema::parse_json(prompt.as_str().unwrap()).unwrap();
                assert_eq!(field(&input, "mode"), &JsonValue::String("goal".into()));
                assert_eq!(
                    field(&input, "intent"),
                    &JsonValue::String("Draft a migration check".into())
                );
            }
            if standalone
                && !helper
                && matches!(&body, JsonValue::Object(fields) if matches!(fields.get(&"tools".into()), Some(JsonValue::Array(tools)) if !tools.is_empty()))
            {
                steps.try_send(body.clone()).unwrap();
            }
            if helper {
                requests.try_send(body).unwrap();
                if let Some(gate) = held.lock().await.take() {
                    let _ = gate.await;
                }
            }
            let (status, reply) = if draft {
                (200, STEER)
            } else if !helper {
                if settlement {
                    turn_count.send_modify(|count| *count += 1);
                }
                if !first_turn.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    let _ = stopped.wait_for(|stopped| *stopped).await;
                }
                (200, STEER)
            } else {
                let scripted_reply = scripted.lock().unwrap().pop_front();
                match scripted_reply {
                    Some(reply) => reply,
                    None if continuation => {
                        // Park any subsequent steer while the test reconnects and reads the first iteration.
                        let _ = stopped.wait_for(|stopped| *stopped).await;
                        (200, STEER)
                    }
                    None => (500, "unexpected helper request"),
                }
            };
            axum::http::Response::builder()
                    .status(status)
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(if standalone {
                        "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"item\",\"delta\":\"Check the parser fixtures.\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"response\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}}\n\n"
                    } else { reply }))
                    .unwrap()
        }
    });
    let router = axum::Router::new()
        .route("/chat/completions", handler.clone())
        .route("/responses", handler);
    let provider = ycoding_core::exec::spawn_local(async move {
        let mut stopped = stopped_provider;
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = stopped.wait_for(|stopped| *stopped).await;
            })
            .await
            .unwrap();
    });
    let root = std::env::temp_dir().join(format!(
        "goal-autonomy-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(roots.config.join("ycoding.json"), format!(r#"{{"model":{{"providerID":"openai","model":"session-model"}},"efficiency":{{"helper_models":{{"goal":{{"providerID":"openai","model":"goal-role"}}}}}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}}}}"#)).unwrap();
    if standalone {
        std::fs::write(roots.config.join("ycoding.json"), format!(r#"{{"model":{{"providerID":"openai","model":"session-model","profile":"fixture"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai","settings":{{"baseURL":"{endpoint}"}}}}}},"efficiency":{{"openai_responses_state":"stateless"}}}}"#)).unwrap();
    }
    if settlement {
        std::fs::write(
            roots.config.join("ycoding.jsonc"),
            r#"{"coordination":{"delegated_decisions":{"enabled":false}}}"#,
        )
        .unwrap();
    }
    let catalog = roots.cache.join("models.json");
    std::fs::write(&catalog, r#"{"openai":{"id":"openai","name":"Fixture","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"session-model":{"id":"session-model","name":"Session","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"modalities":{"input":["text"],"output":["text"]},"limit":{"context":128000,"output":8192},"cost":{"input":1,"output":2}},"goal-role":{"id":"goal-role","name":"Goal","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":false,"modalities":{"input":["text"],"output":["text"]},"limit":{"context":128000,"output":8192},"cost":{"input":1,"output":2}}}}}"#).unwrap();
    let store = host.retain(
        Store::initialize(
            root.join("store.redb"),
            Options::core(),
            ycoding_core::ycoding_store::native::catalog(
                ycoding_core::ycoding_store::native::DatabaseKind::Core,
            ),
            Metadata::new([4; 16], 1),
        )
        .unwrap(),
        (!standalone).then_some(root.as_path()),
    );
    let path = directory.to_str().unwrap().to_owned();
    store
        .submit(move |tx| {
            ycoding_core::ycoding_store::project::ProjectTable::insert(
                tx,
                &ycoding_core::ycoding_store::project::Project {
                    id: "prj_one".into(),
                    worktree: path.clone().into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            let mut row = support::record("ses_goal");
            row.directory = path.into();
            row.time_created = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            row.time_updated = row.time_created;
            match std::env::var("YCODING_TEST_GOAL_SCOPE").as_deref() {
                scope if desktop || scope == Ok("standalone") => {
                    use ycoding_core::session::autonomy::{Goal, GoalRequest, State};
                    if !desktop {
                        row.scope = "standalone".into();
                    }
                    row.model = Some(ycoding_core::ycoding_store::session::Document::new(
                        ycoding_core::ycoding_schema::parse_json(if desktop {
                            r#"{"providerID":"openai","id":"session-model"}"#
                        } else {
                            r#"{"providerID":"openai","id":"session-model","profile":"fixture"}"#
                        })
                        .unwrap(),
                    )?);
                    row.autonomy_revision = 3;
                    row.autonomy = Some(
                        State {
                            goal: Some(Goal::new("Check the parser fixtures", None, Some(5))),
                            goal_request: Some(GoalRequest {
                                generation: 1,
                                text: "Check the parser fixtures".into(),
                                max_no_progress: 5,
                                status: RequestStatus::Active,
                            }),
                            ..State::default()
                        }
                        .encode(),
                    );
                }
                Ok("project") => {
                    let mut master = row.clone();
                    master.id = "ses_goal_master".into();
                    SessionTable::insert(tx, &master)?;
                }
                Ok("child" | "managed") => {
                    let mut parent = row.clone();
                    parent.id = "ses_goal_parent".into();
                    SessionTable::insert(tx, &parent)?;
                    row.parent_id = Some(parent.id);
                    row.agent = Some(
                        if std::env::var("YCODING_TEST_GOAL_SCOPE").as_deref() == Ok("managed") {
                            "occam"
                        } else {
                            "btw"
                        }
                        .into(),
                    );
                }
                _ => {}
            }
            SessionTable::insert(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let core = Core::production(
        &host.owner,
        store.clone(),
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory,
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::from([("OPENAI_API_KEY".into(), "synthetic-key".into())]),
            },
            catalog: models_dev::Options {
                source: "https://models.dev/api.json".into(),
                cache: roots.cache.join("catalog.json"),
                file: Some(catalog),
                bundled: None,
                fetch: false,
                user_agent: "ycoding/test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
    )
    .await
    .unwrap();
    let owner = [("authorization", support::basic("goal-fixture-owner"))];
    let auth = if standalone {
        LocalAuth::with_password("goal-fixture-owner")
    } else {
        LocalAuth::disabled()
    };
    let mut services = support::services(auth, false);
    services.core = Some(core.clone());
    let server = support::start(services, ycoding_runtime::standard().unwrap()).await;
    let mut client = support::Client::open(server.address(), if standalone { &owner } else { &[] })
        .await
        .unwrap();
    let id = session::Id::new("ses_goal").unwrap();

    if let Some(binary) = binary {
        let (release, gate) = oneshot::channel();
        *hold.lock().await = Some(gate);
        let window = compio::process::Command::new(binary)
            .env_clear()
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .env("PATH", "/usr/bin:/bin")
            .arg("--allow-foreground")
            .arg("--goal-journey")
            .arg(server.address().port().to_string())
            .current_dir(&root)
            .spawn()
            .unwrap();
        let status = window.wait().await.unwrap();
        if !status.success() {
            drop(release);
            stop_provider.send(true).unwrap();
            server.shutdown().await.unwrap();
            core.shutdown().await.unwrap();
            provider.await.unwrap();
            panic!("Desktop journey exited {status}");
        }
        let request = core.autonomy.get(&id).unwrap().goal_request.unwrap();
        assert_eq!(request.generation, 2);
        assert_eq!(
            request.text.as_str(),
            Some("Inspect the migration and run the focused checks.")
        );
        assert!(request.status.in_flight());
        assert!(core.sessions.transcript(&id).unwrap().is_empty());
        assert!(core.sessions.pending_list(&id).unwrap().is_empty());
        let synthesis = timeout(Duration::from_secs(5), received.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(stringify_json(&synthesis).contains(request.text.as_str().unwrap()));
        release.send(()).unwrap();
        wait_status(&core, &id, 2, RequestStatus::Active).await;
        assert_eq!(
            core.autonomy.get(&id).unwrap().goal.unwrap().raw_text,
            Some(request.text)
        );
        println!(
            "Runtime: generation 2 active, exact generated objective retained; pre-activation transcript=0 pending=0"
        );
        core.autonomy.stop(&id).await.unwrap();
        core.execution.interrupt(&id).await.unwrap();
        stop_provider.send(true).unwrap();
        server.shutdown().await.unwrap();
        core.shutdown().await.unwrap();
        provider.await.unwrap();
        return;
    }

    if settlement {
        native_spending_turn(&core, &mut client, &id, &mut turns).await;
        core.autonomy.stop(&id).await.unwrap();
        core.execution.interrupt(&id).await.unwrap();
        stop_provider.send(true).unwrap();
        server.shutdown().await.unwrap();
        core.shutdown().await.unwrap();
        provider.await.unwrap();
        assert_eq!(*turns.borrow(), 1);
        return;
    }

    match std::env::var("YCODING_TEST_GOAL_SCOPE").as_deref() {
        Ok("project") => {
            core.coordination
                .create(ycoding_core::ycoding_schema::coordination::CreateInput {
                    name: "Synthetic goal project".into(),
                    master_session_id: session::Id::new("ses_goal_master").unwrap(),
                    member_session_ids: vec![id.clone()],
                    outcome: None,
                })
                .await
                .unwrap();
            assert!(core.coordination.member_of(&id).unwrap().is_some());
        }
        Ok("managed") => {
            use ycoding_core::ycoding_store::session::{Document, Task, TaskTable};
            store
                .submit(|tx| {
                    TaskTable::insert(
                        tx,
                        &Task {
                            session_id: "ses_goal".into(),
                            parent_id: "ses_goal_parent".into(),
                            parent_assistant_message_id: Some("msg_parent".into()),
                            tool_call_id: Some("call_goal".into()),
                            source: Some(
                                ycoding_core::ycoding_store::session::Document::from_domain(&ycoding_core::ycoding_schema::tool_invocation::Source::Assistant(
                                    ycoding_core::ycoding_schema::tool_invocation::AssistantSource {
                                        message_id: ycoding_core::ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                                        call_id: "call_goal".into(),
                                    },
                                ))
                                .unwrap(),
                            ),
                            invocation_id: Some("call_goal".into()),
                            input_id: "msg_input_goal".into(),
                            description: "Check the parser".into(),
                            agent: "occam".into(),
                            model: Document::new(
                                ycoding_core::ycoding_schema::parse_json(
                                    r#"{"providerID":"openai","id":"session-model"}"#,
                                )
                                .unwrap(),
                            )?,
                            prompt_digest: "0".repeat(64).into(),
                            background: 1,
                            delivery: "steer".into(),
                            state: "running".into(),
                            progress: None,
                            progress_time: None,
                            question_id: None,
                            question: None,
                            question_data: None,
                            question_time: None,
                            attempt_started: 0,
                            owner_pid: None,
                            owner_started: None,
                            revision: 1,
                            time_created: 1,
                            time_updated: 1,
                            usage_anchor: None,
                        },
                    )
                })
                .unwrap()
                .await
                .unwrap();
        }
        _ => {}
    }

    if standalone {
        use ycoding_core::{
            session::pending,
            ycoding_schema::{self as schema, DomainDecode},
        };
        // Standalone records can carry a previously accepted goal. Keep their
        // public write restriction and exercise recovery at the real execution owner.
        let other = [("authorization", support::basic("unrelated-fixture-peer"))];
        assert!(matches!(
            support::Client::open(server.address(), &other).await,
            Err(401)
        ));
        let snapshot = core.autonomy.snapshot(&id).unwrap();
        let claim = v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                id: Some(support::text("ses_goal")),
                ..Default::default()
            },
        };
        let placement = support::rejected(
            client
                .call(
                    "session.create",
                    support::wire::location_scope(root.join("project").to_str().unwrap()),
                    claim.encode_to_vec(),
                )
                .await,
        );
        assert_eq!(placement.type_name, v5::ConflictError::full_name());
        let read = v5::SessionAutonomyGetRequest {
            params: v5::SessionAutonomyGetRequestParams {
                session_id: support::text("ses_goal"),
            },
        };
        let log = v5::SessionLogRequest {
            params: v5::SessionLogRequestParams {
                session_id: support::text("ses_goal"),
            },
            query: v5::SessionLogRequestQuery {
                after: None,
                follow: Some(false),
            },
        };
        for (operation, payload) in [
            ("session.autonomy.set", change("replace")),
            ("session.autonomy.get", read.encode_to_vec()),
            ("session.log", log.encode_to_vec()),
        ] {
            let denied = support::rejected(
                client
                    .call(operation, support::session_scope("ses_goal"), payload)
                    .await,
            );
            assert_eq!(
                denied.type_name,
                v5::InvalidRequestError::full_name(),
                "{operation}"
            );
            let error = v5::InvalidRequestError::decode(denied.payload.as_slice()).unwrap();
            assert_eq!(
                support::units(&error.message),
                "Standalone Session operation is unavailable",
                "{operation}"
            );
        }
        assert_eq!(core.autonomy.snapshot(&id).unwrap(), snapshot);
        core.credentials
            .create(
                "crd_fixture".into(),
                "openai".into(),
                Some("fixture".into()),
                ycoding_core::ycoding_store::resources::Secret::new(
                    schema::parse_json(r#"{"type":"key","key":"synthetic-key"}"#).unwrap(),
                )
                .unwrap(),
                1,
            )
            .await
            .unwrap();
        core.sessions
            .ensure_compaction_revision(&id, 1)
            .await
            .unwrap();
        let mut changes = core.autonomy.changes();
        core.sessions.admit_input(pending::Request {
            session_id: id.clone(), id: schema::session_message::Id::new("msg_fixture_recovered").unwrap(),
            event_id: schema::event::Id::new("evt_fixture_recovered").unwrap(), created: 1,
            input: schema::session_pending::Message::decode(&schema::parse_json(r#"{"type":"synthetic","data":{"text":"Check the parser fixtures","description":"Goal · steer"},"delivery":"steer"}"#).unwrap()).unwrap()
        }).await.unwrap();
        core.execution.wake(&id).unwrap();
        timeout(Duration::from_secs(12), async {
            while !core
                .autonomy
                .get(&id)
                .unwrap()
                .goal
                .is_some_and(|g| g.iteration == 1)
            {
                changes.next().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "standalone continuation: {:?}; journal: {:?}",
                core.autonomy.get(&id),
                core.sessions.log(&id, None, 100)
            )
        });
        let first = timeout(Duration::from_secs(12), stepped.recv())
            .await
            .unwrap()
            .unwrap();
        let second = timeout(Duration::from_secs(12), stepped.recv())
            .await
            .unwrap()
            .unwrap();
        let (JsonValue::Object(before), JsonValue::Object(after)) = (&first, &second) else {
            panic!("standalone requests")
        };
        assert!(matches!(
            before.get(&"prompt_cache_key".into()),
            Some(JsonValue::String(_))
        ));
        assert!(after.get(&"previous_response_id".into()).is_none());
        for key in ["instructions", "tools", "prompt_cache_key"] {
            assert_eq!(
                before.get(&key.into()),
                after.get(&key.into()),
                "standalone {key}"
            );
        }
        let (JsonValue::Array(before), JsonValue::Array(after)) =
            (field(&first, "input"), field(&second, "input"))
        else {
            panic!("standalone input")
        };
        assert!(after.len() > before.len());
        assert_eq!(&after[..before.len()], before.as_slice());
        drop(client);
        let mut observer = support::Client::open(server.address(), &owner)
            .await
            .unwrap();
        let session_get = observer
            .call(
                "session.get",
                support::session_scope("ses_goal"),
                v5::SessionGetRequest {
                    params: v5::SessionGetRequestParams {
                        session_id: support::text("ses_goal"),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let session_state: v5::SessionGetResult = support::success(session_get);
        assert_eq!(support::units(&session_state.data.id), "ses_goal");
        let journal = core.sessions.log(&id, None, 100).unwrap();
        assert!(
            journal
                .events
                .iter()
                .any(|entry| entry.event.0.event_type.as_str() == Some("session.autonomy.updated"))
        );
        core.autonomy.stop(&id).await.unwrap();
        core.execution.interrupt(&id).await.unwrap();
        stop_provider.send(true).unwrap();
        server.shutdown().await.unwrap();
        core.shutdown().await.unwrap();
        provider.await.unwrap();
        return;
    }

    if let Some(tui) = std::env::var_os("YCODING_TEST_GOAL_TUI") {
        let (release, gate) = oneshot::channel();
        *hold.lock().await = Some(gate);
        let expected =
            std::env::var("YCODING_TEST_GOAL_EXPECT").unwrap_or_else(|_| "Goal accepted".into());
        let terminal = compio::process::Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/goal/tui.py"
            ))
            .arg(tui)
            .arg(format!("http://{}", server.address()))
            .arg(root.join("project"))
            .arg(&expected)
            .spawn()
            .unwrap();
        let status = terminal.wait().await.unwrap();
        assert!(status.success());
        timeout(Duration::from_secs(4), received.recv())
            .await
            .unwrap()
            .unwrap();
        if let Ok(ms) = std::env::var("YCODING_TEST_GOAL_HOLD_MS") {
            ycoding_core::exec::sleep(Duration::from_millis(ms.parse().expect("hold duration")))
                .await;
        }
        release.send(()).unwrap();
        wait_status(&core, &id, 1, RequestStatus::Active).await;
        core.autonomy.stop(&id).await.unwrap();
        core.execution.interrupt(&id).await.unwrap();
        stop_provider.send(true).unwrap();
        server.shutdown().await.unwrap();
        core.shutdown().await.unwrap();
        provider.await.unwrap();
        return;
    }

    let mut live = support::Client::open(server.address(), &[]).await.unwrap();
    let global = v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    };
    let subscription = live
        .send(
            "event.subscribe",
            global.clone(),
            v5::EventSubscribeRequest {
                scope: global.clone(),
            }
            .encode_to_vec(),
        )
        .await;
    live.subscribe_events(&subscription, global).await;
    {
        let activate = async {
            let result: v5::SessionAutonomySetResult = support::success(
                client
                    .call(
                        "session.autonomy.set",
                        support::session_scope("ses_goal"),
                        change(" \u{feff}Fix the migration\u{a0} "),
                    )
                    .await,
            );
            let accepted = result.data.goal_request.unwrap();
            assert_eq!((accepted.status, accepted.generation), (1, 1));
            wait_status(&core, &id, 1, RequestStatus::Active).await;
        };
        let receive = async {
            while live.close.is_none() {
                live.step().await;
            }
        };
        assert!(matches!(
            futures_util::future::select(std::pin::pin!(activate), std::pin::pin!(receive)).await,
            futures_util::future::Either::Left(_)
        ));
    }
    let statuses = observed(&mut live, 1).await;
    assert!(
        statuses.starts_with(&[1, 2, 3]),
        "live goal transitions: {statuses:?}; batches: {}; closed: {}",
        live.batches.len(),
        live.close.is_some()
    );
    drop(live);
    let state = core.autonomy.get(&id).unwrap();
    let goal = state.goal.unwrap();
    assert_eq!(
        goal.text.as_str(),
        Some("Repair the migration and verify the suite.")
    );
    assert_eq!(goal.raw_text.unwrap().as_str(), Some("Fix the migration"));
    assert_eq!((goal.no_progress, goal.max_no_progress), (0, 5));
    assert!(goal.iteration <= if continuation { 1 } else { 0 });
    let synthesis = received.recv().await.unwrap();
    assert_eq!(
        field(&synthesis, "model"),
        &JsonValue::String("goal-role".into())
    );
    let JsonValue::Array(messages) = field(&synthesis, "messages") else {
        panic!("messages")
    };
    assert_eq!(
        field(&messages[0], "content"),
        &JsonValue::String(ycoding_core::resources::agent::prompts::GOAL.into())
    );
    assert_eq!(
        field(&messages[1], "content"),
        &JsonValue::String(
            "Recent conversation context:\n(none)\n\nGoal synthesis request:\nFix the migration"
                .into()
        )
    );
    let steer = stringify_json(&received.recv().await.unwrap());
    assert!(steer.contains("Phase: start") && steer.contains("Current iteration: 0"));
    assert!(steer.contains("Active goal: Repair the migration and verify the suite."));
    if continuation {
        let mut changes = core.autonomy.changes();
        timeout(Duration::from_secs(15), async {
            while !core
                .autonomy
                .get(&id)
                .unwrap()
                .goal
                .is_some_and(|g| g.iteration == 1)
            {
                changes.next().await.unwrap();
            }
        })
        .await
        .expect("the real runner admitted its first continuation");
        drop(client);
        let mut observer = support::Client::open(server.address(), &[]).await.unwrap();
        assert!(replay(&mut observer, 1).await.starts_with(&[1, 2, 3]));
        core.autonomy.stop(&id).await.unwrap();
        core.execution.interrupt(&id).await.unwrap();
        stop_provider.send(true).unwrap();
        server.shutdown().await.unwrap();
        core.shutdown().await.unwrap();
        provider.await.unwrap();
        return;
    }
    let records = ycoding_core::ycoding_store::resources::requests(
        &store.clone().snapshot().unwrap(),
        id.as_lossless(),
        ycoding_core::ycoding_store::IndexOrder::Ascending,
        None,
        10,
    )
    .unwrap();
    let helpers = records
        .iter()
        .filter(|entry| entry.record.source.as_str() == Some("goal"))
        .collect::<Vec<_>>();
    assert_eq!(helpers.len(), 2);
    assert!(
        helpers
            .iter()
            .all(|entry| entry.record.attempts == 1 && entry.record.agent.as_str() == Some("goal"))
    );
    assert_eq!(
        core.sessions.get(&id).unwrap().unwrap().tokens.input.get(),
        6.0
    );
    core.autonomy.stop(&id).await.unwrap();
    core.execution.interrupt(&id).await.unwrap();
    let inputs = core.sessions.context(&id).unwrap();
    let pending = core.sessions.pending_list(&id).unwrap();
    assert!(
        stringify_json(&ycoding_core::ycoding_schema::DomainEncode::encode(&inputs))
            .contains("Inspect the migration and run the focused checks.")
            || pending.iter().any(|input| stringify_json(&input.data)
                .contains("Inspect the migration and run the focused checks."))
    );

    let before = core.autonomy.snapshot(&id).unwrap();
    let history_before = core.sessions.context(&id).unwrap();
    let pending_before = core.sessions.pending_list(&id).unwrap();
    let empty_error = client
        .call_result(
            "session.autonomy.set",
            support::session_scope("ses_goal"),
            change(""),
        )
        .await
        .unwrap_err();
    assert_eq!(
        empty_error,
        ycoding_protocol::connection::ProtocolError::Malformed
    );
    assert_eq!(core.autonomy.snapshot(&id).unwrap(), before);
    assert_eq!(core.sessions.context(&id).unwrap(), history_before);
    assert_eq!(core.sessions.pending_list(&id).unwrap(), pending_before);

    let error = support::rejected(
        client
            .call(
                "session.autonomy.set",
                support::session_scope("ses_goal"),
                change(" \n\t\u{feff}\u{a0}"),
            )
            .await,
    );
    assert_eq!(error.type_name, v5::InvalidRequestError::full_name());
    assert_eq!(core.autonomy.snapshot(&id).unwrap(), before);
    assert_eq!(core.sessions.context(&id).unwrap(), history_before);
    assert_eq!(core.sessions.pending_list(&id).unwrap(), pending_before);
    for responses in [
        vec![(500, "provider failure")],
        vec![(200, UNSETTLED)],
        vec![(200, "data: [DONE]\n\n")],
        vec![(200, SYNTHESIS), (500, "steer provider failure")],
    ] {
        let count = responses.len();
        replies.lock().unwrap().extend(responses);
        let result = receipt(&mut client, "Another goal", None).await;
        let request = result.data.goal_request.unwrap();
        assert_eq!(request.status, 1);
        wait_status(
            &core,
            &id,
            request.generation,
            RequestStatus::Failed(RequestFailure::CalculationFailed),
        )
        .await;
        for _ in 0..count {
            received.recv().await.unwrap();
        }
        assert_eq!(
            core.autonomy.snapshot(&id).unwrap().state.goal,
            before.state.goal
        );
        assert_eq!(core.sessions.context(&id).unwrap(), history_before);
        assert_eq!(core.sessions.pending_list(&id).unwrap(), pending_before);
    }

    let (release, gate) = oneshot::channel();
    *hold.lock().await = Some(gate);
    replies
        .lock()
        .unwrap()
        .extend([(200, SYNTHESIS), (200, STEER)]);
    let request = client
        .send(
            "session.autonomy.set",
            support::session_scope("ses_goal"),
            change("Interrupted by a stop"),
        )
        .await;
    let accepted: v5::SessionAutonomySetResult = support::success(client.settle(&request).await);
    let generation = accepted.data.goal_request.unwrap().generation;
    received.recv().await.unwrap();
    drop(client);
    let mut client = support::Client::open(server.address(), &[]).await.unwrap();
    let duplicate = receipt(&mut client, "Interrupted by a stop", Some(generation)).await;
    assert_eq!(duplicate.data.goal_request.unwrap().status, 2);
    for stale in [generation, generation - 1, generation + 2] {
        let conflict = support::rejected(
            client
                .call(
                    "session.autonomy.set",
                    support::session_scope("ses_goal"),
                    versioned("different input", Some(stale)),
                )
                .await,
        );
        assert_eq!(conflict.type_name, v5::ConflictError::full_name());
    }
    let revision = duplicate.data.revision.unwrap();
    let stop = |expected_revision| {
        v5::SessionAutonomySetRequest {
            params: v5::SessionAutonomySetRequestParams {
                session_id: support::text("ses_goal"),
            },
            payload: v5::SessionAutonomySet {
                kind: Some(v5::session_autonomy_set::Kind::Value1(
                    v5::SessionAutonomySetValue1 {
                        generation: None,
                        expected_revision: Some(expected_revision),
                        max_no_progress: None,
                        goal: v5::SessionAutonomySetValue1Goal {
                            kind: Some(v5::session_autonomy_set_value1_goal::Kind::Clear(
                                v5::Empty {},
                            )),
                        },
                    },
                )),
            },
        }
        .encode_to_vec()
    };
    let stale_stop = client
        .call(
            "session.autonomy.set",
            support::session_scope("ses_goal"),
            stop(revision - 1),
        )
        .await;
    assert_eq!(
        support::rejected(stale_stop).type_name,
        v5::ConflictError::full_name()
    );
    let stopped: v5::SessionAutonomySetResult = support::success(
        client
            .call(
                "session.autonomy.set",
                support::session_scope("ses_goal"),
                stop(revision),
            )
            .await,
    );
    assert_eq!(stopped.data.goal_request.unwrap().status, 4);
    let _ = release.send(());
    wait_status(
        &core,
        &id,
        generation,
        RequestStatus::Failed(RequestFailure::Superseded),
    )
    .await;
    assert_eq!(
        core.autonomy
            .snapshot(&id)
            .unwrap()
            .state
            .goal
            .unwrap()
            .status,
        GoalStatus::Stopped
    );
    assert_eq!(replay(&mut client, generation).await, [1, 2, 4]);
    assert_goal_observations(&core, &mut client, &id).await;
    let (release, gate) = oneshot::channel();
    *hold.lock().await = Some(gate);
    replies.lock().unwrap().push_back((200, SYNTHESIS));
    let mut peer = support::Client::open(server.address(), &[]).await.unwrap();
    let generation = generation + 1;
    let (first, second) = futures_util::join!(
        client.call(
            "session.autonomy.set",
            support::session_scope("ses_goal"),
            versioned("First", Some(generation))
        ),
        peer.call(
            "session.autonomy.set",
            support::session_scope("ses_goal"),
            versioned("Second", Some(generation))
        )
    );
    let (accepted, refused) = if matches!(
        &first,
        ycoding_protocol::connection::Outcome::Success { .. }
    ) {
        (first, second)
    } else {
        (second, first)
    };
    let accepted: v5::SessionAutonomySetResult = support::success(accepted);
    assert_eq!(accepted.data.goal_request.unwrap().generation, generation);
    assert_eq!(
        support::rejected(refused).type_name,
        v5::ConflictError::full_name()
    );
    received.recv().await.unwrap();
    server.shutdown().await.unwrap();
    core.shutdown().await.unwrap();
    assert_eq!(
        core.autonomy.get(&id).unwrap().goal_request.unwrap().status,
        RequestStatus::Failed(RequestFailure::Interrupted)
    );
    let _ = release.send(());
    stop_provider.send(true).unwrap();
    provider.await.unwrap();
}
