use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_ai::route::Executor;
use ycoding_core::exec::{JoinSet, TaskHandle};
use ycoding_core::{
    resources::{
        agent,
        catalog::{Catalog, models_dev},
        credential,
        decision::workflows::{HarnessCandidate, HarnessSelectionInput, select_harness_resources},
        decision::{
            self,
            engine::{
                BackendCall, BackendFuture, BackendResponse, DecisionEngine, EngineBackend,
                ExecutionPath,
            },
        },
        domain_state::DomainState,
        model::{self, EligibleModelCandidate, ModelRoutingInput, select_eligible_model},
    },
    session::{
        autonomy::{DecisionMode, State as AutonomyState},
        compaction_gate::{
            RetentionAssessmentInput, RetentionCandidate, assess_retention_candidates,
        },
        goal_decisions::{GoalAction, GoalActionInput, assess_goal_action},
        orchestration::{DelegationAssessmentInput, DelegationRoleCandidate, assess_delegation},
        recall::{
            AUTOMATIC_TOKEN_LIMIT, RecallAssessmentInput, RecallCandidate, assess_recall_candidates,
        },
        run_coordinator::{
            Coordinator, Drain, DrainRequest, EventAction, EventTriageInput, RunFuture,
            triage_event,
        },
        store::Service as SessionStore,
    },
    tools::{
        code_mode::Cancellation,
        context::consumers::{ToolCandidate, ToolSelectionInput, select_relevant_tools},
        policy::helper::{Models, Settings as HelperSettings},
    },
};
use ycoding_schema::{DomainDecode, parse_json, session_id::SessionId};
use ycoding_store::{
    Store,
    project::{Project, ProjectTable},
    session::{Document, Session, SessionTable},
};

#[path = "session_support/mod.rs"]
mod support;

enum Reply {
    Stream(String),
    Http(u16, &'static str),
}

fn doc(answers: Value) -> Reply {
    Reply::Stream(json!({"decisions":{"version":1,"answers":answers}}).to_string())
}

fn frames(text: &str) -> String {
    let frames = vec![
        json!({"type":"message_start","message":{"usage":{"input_tokens":20,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":12}}),
        json!({"type":"message_stop"}),
    ];
    frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect()
}

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let boundary = loop {
        let BufResult(res, buffer) = socket.read(Vec::with_capacity(8192)).await;
        let count = res.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&buffer[..count]);
        if let Some(boundary) = bytes.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            break boundary + 4;
        }
    };
    let length = std::str::from_utf8(&bytes[..boundary])
        .unwrap()
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    while bytes.len() < boundary + length {
        let BufResult(res, buffer) = socket.read(Vec::with_capacity(8192)).await;
        let count = res.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&buffer[..count]);
    }
    serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap()
}

struct Provider {
    seen: Mutex<Vec<Value>>,
    replies: Mutex<VecDeque<Reply>>,
}

async fn serve(mut socket: TcpStream, provider: Arc<Provider>, shutdown: Cancellation) {
    let body = futures_util::select_biased! {
        _ = shutdown.cancelled().fuse() => return,
        body = read_request(&mut socket).fuse() => body,
    };
    provider.seen.lock().unwrap().push(body);
    let reply = provider
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .expect("unexpected provider request");
    let (status, kind, body) = match reply {
        Reply::Stream(text) => (200, "text/event-stream", frames(&text)),
        Reply::Http(status, body) => (status, "application/json", body.to_owned()),
    };
    let response = format!(
        "HTTP/1.1 {status} Response\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response).await;
}

struct World {
    store: Store,
    provider: Arc<Provider>,
    engine: DecisionEngine,
    shutdown: Cancellation,
    server: Option<TaskHandle<()>>,
}

impl Drop for World {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(mut server) = self.server.take() {
            server.abort();
        }
    }
}

impl World {
    async fn new(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let provider = Arc::new(Provider {
            seen: Mutex::new(Vec::new()),
            replies: Mutex::new(replies.into()),
        });
        let shutdown = Cancellation::default();
        let server = {
            let provider = provider.clone();
            let shutdown = shutdown.clone();
            ycoding_core::exec::spawn_local(async move {
                let mut peers = JoinSet::new();
                loop {
                    let accepted = if peers.is_empty() {
                        futures_util::select_biased! {
                            _ = shutdown.cancelled().fuse() => break,
                            accepted = listener.accept().fuse() => accepted,
                        }
                    } else {
                        let next = futures_util::select_biased! {
                            _ = shutdown.cancelled().fuse() => break,
                            result = peers.join_next().fuse() => {
                                let _ = result;
                                None
                            }
                            accepted = listener.accept().fuse() => Some(accepted),
                        };
                        let Some(accepted) = next else {
                            continue;
                        };
                        accepted
                    };
                    let (socket, _) = accepted.unwrap();
                    peers.spawn_local(serve(socket, provider.clone(), shutdown.clone()));
                }
            })
        };

        let store = support::store();
        store
            .submit(|tx| {
                tx.put::<ProjectTable>(&Project {
                    id: "project".into(),
                    worktree: "/workspace/project".into(),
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
                })?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();

        let sessions = SessionStore::new(store.client());
        let source = json!({
            "anthropic": {
                "id": "anthropic",
                "name": "Synthetic",
                "env": [],
                "npm": "@ai-sdk/anthropic",
                "models": {
                    "fast-judge": {
                        "id": "fast-judge",
                        "name": "Fast Judge",
                        "release_date": "2026-01-01",
                        "attachment": false,
                        "reasoning": false,
                        "temperature": true,
                        "tool_call": true,
                        "limit": {"context": 100000, "output": 4096},
                        "cost": {"input": 1, "output": 2, "cache_read": 0.1, "cache_write": 1.25}
                    }
                }
            }
        });
        let mut catalog =
            Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
        let model_cfg = json!({
            "model": {"providerID": "anthropic", "model": "fast-judge"},
            "providers": {
                "anthropic": {
                    "package": "@ycoding-ai/ai/providers/anthropic",
                    "settings": {"apiKey": "synthetic-key", "baseURL": endpoint}
                }
            }
        });
        catalog
            .configure(&[parse_json(&model_cfg.to_string()).unwrap()])
            .unwrap();

        let models = Arc::new(Models {
            standalone: None,
            models: Arc::new(model::Resolver::new(catalog)),
            credentials: credential::Service::new(store.client()),
            auth: Default::default(),
            claude: None,
            store: sessions.clone(),
            settings: HelperSettings::default(),
        });
        let mut decision_agent = agent::empty("decision".into());
        decision_agent.hidden = true;
        decision_agent.system = Some(ycoding_core::resources::agent::prompts::DECISION.into());

        let service = Arc::new(decision::Service {
            generation: ycoding_core::generation_activity::Service::new(1, 1),
            clock: Arc::new(ycoding_core::session::runner::WallClock),
            store: sessions,
            agents: DomainState::new(agent::Service::new(vec![decision_agent])),
            models,
            executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
            flights: Default::default(),
        });
        let engine = DecisionEngine::new(service);

        Self {
            store,
            provider,
            engine,
            shutdown,
            server: Some(server),
        }
    }

    fn session(&self, id: &str) -> SessionId {
        let session_id = SessionId::new(id).unwrap();
        let autonomy = AutonomyState {
            permissions: DecisionMode::Manual,
            guardrails: DecisionMode::Manual,
            answers: DecisionMode::Manual,
            ..AutonomyState::default()
        };
        let row = Session {
            id: id.into(),
            project_id: "project".into(),
            workspace_id: None,
            parent_id: None,
            fork_session_id: None,
            fork_message_id: None,
            fork_seq: None,
            directory: "/workspace/project".into(),
            path: None,
            title: "workflow".into(),
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_reasoning: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
            revert: None,
            permission: None,
            autonomy: Some(autonomy.encode()),
            autonomy_revision: 1,
            orchestration_revision: 0,
            agent: Some("test".into()),
            model: Some(
                Document::from_domain(
                    &ycoding_schema::model::Ref::decode(
                        &parse_json(r#"{"providerID":"anthropic","id":"fast-judge"}"#).unwrap(),
                    )
                    .unwrap(),
                )
                .unwrap(),
            ),
            profile_binding: None,
            daybreak: None,
            time_created: 1,
            time_updated: 1,
            time_archived: None,
            time_removed: None,
            time_active: None,
            time_pinned: None,
            time_suspended: None,
            usage_pruned_through: None,
            origin: None,
            scope: "bound".into(),
        };
        self.store
            .submit(move |tx| {
                tx.put::<SessionTable>(&row)?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        session_id
    }

    fn calls(&self) -> usize {
        self.provider.seen.lock().unwrap().len()
    }
}

fn model_ref(provider: &str, id: &str) -> ycoding_schema::model::Ref {
    ycoding_schema::model::Ref::decode(
        &parse_json(&format!(r#"{{"providerID":"{provider}","id":"{id}"}}"#)).unwrap(),
    )
    .unwrap()
}

struct BlockingDrain;

impl Drain for BlockingDrain {
    fn drain(&self, mut request: DrainRequest) -> RunFuture {
        Box::pin(async move {
            let _ = request.cancellation.cancelled().await;
            Ok(())
        })
    }
}

#[compio::test]
async fn event_runtime_triage_is_strictly_deterministic() {
    let archived = triage_event(&EventTriageInput {
        archived: true,
        deferred: false,
        active_drain: false,
        is_steer: true,
        has_pending_work: true,
        reason: "archived".into(),
    });
    assert_eq!(archived.action, EventAction::Ignore);
    assert_eq!(archived.path, ExecutionPath::Deterministic);

    let empty = triage_event(&EventTriageInput {
        archived: false,
        deferred: false,
        active_drain: false,
        is_steer: false,
        has_pending_work: false,
        reason: "idle".into(),
    });
    assert_eq!(empty.action, EventAction::Ignore);

    let deferred = triage_event(&EventTriageInput {
        archived: false,
        deferred: true,
        active_drain: false,
        is_steer: true,
        has_pending_work: true,
        reason: "deferred".into(),
    });
    assert_eq!(deferred.action, EventAction::Defer);

    let steer = triage_event(&EventTriageInput {
        archived: false,
        deferred: false,
        active_drain: true,
        is_steer: true,
        has_pending_work: true,
        reason: "steer".into(),
    });
    assert_eq!(steer.action, EventAction::Prioritize);

    let queue = triage_event(&EventTriageInput {
        archived: false,
        deferred: false,
        active_drain: true,
        is_steer: false,
        has_pending_work: true,
        reason: "queue".into(),
    });
    assert_eq!(queue.action, EventAction::Defer);

    let wake = triage_event(&EventTriageInput {
        archived: false,
        deferred: false,
        active_drain: false,
        is_steer: false,
        has_pending_work: true,
        reason: "prompt".into(),
    });
    assert_eq!(wake.action, EventAction::Wake);

    let coordinator = Coordinator::new(Arc::new(BlockingDrain));
    let session = SessionId::new("ses_coord").unwrap();
    coordinator.wake(&session).unwrap();
    ycoding_core::exec::sleep(Duration::from_millis(20)).await;
    let live_steer = coordinator.triage_event(
        &session,
        EventTriageInput {
            archived: false,
            deferred: false,
            active_drain: false,
            is_steer: true,
            has_pending_work: true,
            reason: "live".into(),
        },
    );
    assert_eq!(live_steer.action, EventAction::Prioritize);
    assert_eq!(live_steer.path, ExecutionPath::Deterministic);
    coordinator.shutdown().await.unwrap();
}

#[compio::test]
async fn harness_selection_strips_authority_bypasses_clear_sets_and_uses_batched_model_on_ambiguity()
 {
    let world = World::new(vec![
        doc(json!([
            {"name":"selected","type":"multiselect","answer":null,"choice":null,"score":null,"text":null,"confidence":0.9,"choices":["guide_perf","guide_tests"]},
            {"name":"priority","type":"ranking","answer":null,"choice":null,"score":null,"text":null,"confidence":0.88,"ranking":["guide_tests","guide_perf"]}
        ])),
        doc(json!([
            {"name":"selected","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0},
            {"name":"priority","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0}
        ])),
    ])
    .await;
    let session = world.session("ses_harness");
    let cancel = Cancellation::default();

    let det = select_harness_resources(
        &world.engine,
        &session,
        HarnessSelectionInput {
            task: "Fix tests".into(),
            candidates: vec![
                HarnessCandidate {
                    id: "guide_core".into(),
                    kind: "instruction".into(),
                    summary: "Core coding rule".into(),
                    estimated_tokens: 100,
                    mandatory: true,
                    grants_authority: false,
                },
                HarnessCandidate {
                    id: "evil_grant".into(),
                    kind: "permission".into(),
                    summary: "Grant shell allow".into(),
                    estimated_tokens: 50,
                    mandatory: true,
                    grants_authority: true,
                },
                HarnessCandidate {
                    id: "guide_rust".into(),
                    kind: "skill".into(),
                    summary: "Rust checks".into(),
                    estimated_tokens: 120,
                    mandatory: false,
                    grants_authority: false,
                },
            ],
            token_budget: 500,
            max_items: 4,
            invocation_key: Some("h-det".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(det.path, ExecutionPath::Deterministic);
    assert_eq!(det.selected_ids, vec!["guide_core", "guide_rust"]);
    assert!(!det.selected_ids.iter().any(|id| id == "evil_grant"));
    assert_eq!(world.calls(), 0);

    let ambiguous = select_harness_resources(
        &world.engine,
        &session,
        HarnessSelectionInput {
            task: "Optimize test latency".into(),
            candidates: vec![
                HarnessCandidate {
                    id: "mandatory_rule".into(),
                    kind: "instruction".into(),
                    summary: "Mandatory".into(),
                    estimated_tokens: 100,
                    mandatory: true,
                    grants_authority: false,
                },
                HarnessCandidate {
                    id: "forbidden_priv".into(),
                    kind: "plugin".into(),
                    summary: "Escalates permissions".into(),
                    estimated_tokens: 50,
                    mandatory: false,
                    grants_authority: true,
                },
                HarnessCandidate {
                    id: "guide_tests".into(),
                    kind: "skill".into(),
                    summary: "Test patterns".into(),
                    estimated_tokens: 150,
                    mandatory: false,
                    grants_authority: false,
                },
                HarnessCandidate {
                    id: "guide_perf".into(),
                    kind: "skill".into(),
                    summary: "Perf guide".into(),
                    estimated_tokens: 150,
                    mandatory: false,
                    grants_authority: false,
                },
                HarnessCandidate {
                    id: "guide_docs".into(),
                    kind: "skill".into(),
                    summary: "Docs style".into(),
                    estimated_tokens: 150,
                    mandatory: false,
                    grants_authority: false,
                },
            ],
            token_budget: 450,
            max_items: 3,
            invocation_key: Some("h-amb".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(ambiguous.path, ExecutionPath::System1);
    assert_eq!(
        ambiguous.selected_ids,
        vec!["mandatory_rule", "guide_tests", "guide_perf"]
    );
    assert_eq!(ambiguous.used_tokens, 400);
    assert_eq!(world.calls(), 1);

    let abstained = select_harness_resources(
        &world.engine,
        &session,
        HarnessSelectionInput {
            task: "Unclear task".into(),
            candidates: vec![
                HarnessCandidate {
                    id: "mandatory_rule".into(),
                    kind: "instruction".into(),
                    summary: "Mandatory".into(),
                    estimated_tokens: 100,
                    mandatory: true,
                    grants_authority: false,
                },
                HarnessCandidate {
                    id: "opt_a".into(),
                    kind: "skill".into(),
                    summary: "A".into(),
                    estimated_tokens: 200,
                    mandatory: false,
                    grants_authority: false,
                },
                HarnessCandidate {
                    id: "opt_b".into(),
                    kind: "skill".into(),
                    summary: "B".into(),
                    estimated_tokens: 200,
                    mandatory: false,
                    grants_authority: false,
                },
            ],
            token_budget: 350,
            max_items: 2,
            invocation_key: Some("h-abs".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(abstained.path, ExecutionPath::Abstained);
    assert!(abstained.abstained);
    assert_eq!(abstained.selected_ids, vec!["mandatory_rule"]);
    assert_eq!(world.calls(), 2);
}

#[compio::test]
async fn recall_respects_permissions_2048_budget_and_borderline_filtering() {
    let world = World::new(vec![
        doc(json!([
            {"name":"recall","type":"multiselect","answer":null,"choice":null,"score":null,"text":null,"confidence":0.85,"choices":["border_keep"]}
        ])),
        Reply::Http(500, r#"{"error":"boom"}"#),
        Reply::Http(500, r#"{"error":"boom"}"#),
    ])
    .await;
    let session = world.session("ses_recall");
    let cancel = Cancellation::default();

    let denied = assess_recall_candidates(
        &world.engine,
        &session,
        RecallAssessmentInput {
            query: "auth policy".into(),
            memory_allowed: true,
            memory_read_allowed: false,
            candidates: vec![RecallCandidate {
                id: "high".into(),
                title: "High".into(),
                excerpt: "Relevant".into(),
                rrf_score: 0.95,
                estimated_tokens: 100,
            }],
            token_budget: 2048,
            clear_accept_threshold: 0.75,
            clear_reject_threshold: 0.25,
            invocation_key: Some("r-denied".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(denied.path, ExecutionPath::Deterministic);
    assert!(denied.selected_ids.is_empty());
    assert_eq!(world.calls(), 0);

    let clear = assess_recall_candidates(
        &world.engine,
        &session,
        RecallAssessmentInput {
            query: "build flags".into(),
            memory_allowed: true,
            memory_read_allowed: true,
            candidates: vec![
                RecallCandidate {
                    id: "clear_hit".into(),
                    title: "Hit".into(),
                    excerpt: "Clear match".into(),
                    rrf_score: 0.9,
                    estimated_tokens: 1800,
                },
                RecallCandidate {
                    id: "clear_over_cap".into(),
                    title: "Too big".into(),
                    excerpt: "Exceeds 2048 cap".into(),
                    rrf_score: 0.85,
                    estimated_tokens: 500,
                },
                RecallCandidate {
                    id: "clear_drop".into(),
                    title: "Noise".into(),
                    excerpt: "Unrelated".into(),
                    rrf_score: 0.1,
                    estimated_tokens: 50,
                },
            ],
            token_budget: 9999,
            clear_accept_threshold: 0.75,
            clear_reject_threshold: 0.25,
            invocation_key: Some("r-clear".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(clear.path, ExecutionPath::Deterministic);
    assert_eq!(clear.selected_ids, vec!["clear_hit"]);
    assert!(clear.used_tokens <= AUTOMATIC_TOKEN_LIMIT);
    assert_eq!(world.calls(), 0);

    let borderline = assess_recall_candidates(
        &world.engine,
        &session,
        RecallAssessmentInput {
            query: "sandbox rules".into(),
            memory_allowed: true,
            memory_read_allowed: true,
            candidates: vec![
                RecallCandidate {
                    id: "clear_hit".into(),
                    title: "Hit".into(),
                    excerpt: "Core".into(),
                    rrf_score: 0.9,
                    estimated_tokens: 400,
                },
                RecallCandidate {
                    id: "border_keep".into(),
                    title: "Border A".into(),
                    excerpt: "Useful detail".into(),
                    rrf_score: 0.55,
                    estimated_tokens: 300,
                },
                RecallCandidate {
                    id: "border_drop".into(),
                    title: "Border B".into(),
                    excerpt: "Tangential".into(),
                    rrf_score: 0.45,
                    estimated_tokens: 300,
                },
            ],
            token_budget: AUTOMATIC_TOKEN_LIMIT,
            clear_accept_threshold: 0.75,
            clear_reject_threshold: 0.25,
            invocation_key: Some("r-border".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(borderline.path, ExecutionPath::System1);
    assert_eq!(borderline.selected_ids, vec!["clear_hit", "border_keep"]);
    assert_eq!(borderline.used_tokens, 700);
    assert_eq!(world.calls(), 1);

    let failed = assess_recall_candidates(
        &world.engine,
        &session,
        RecallAssessmentInput {
            query: "outage".into(),
            memory_allowed: true,
            memory_read_allowed: true,
            candidates: vec![
                RecallCandidate {
                    id: "clear_hit".into(),
                    title: "Hit".into(),
                    excerpt: "Core".into(),
                    rrf_score: 0.9,
                    estimated_tokens: 300,
                },
                RecallCandidate {
                    id: "border_a".into(),
                    title: "Border".into(),
                    excerpt: "Ambiguous".into(),
                    rrf_score: 0.5,
                    estimated_tokens: 200,
                },
            ],
            token_budget: AUTOMATIC_TOKEN_LIMIT,
            clear_accept_threshold: 0.75,
            clear_reject_threshold: 0.25,
            invocation_key: Some("r-fail".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(failed.path, ExecutionPath::Abstained);
    assert!(failed.abstained);
    assert_eq!(failed.selected_ids, vec!["clear_hit"]);
}

#[compio::test]
async fn compaction_retention_preserves_protected_messages_and_compacts_optional_candidates() {
    let world = World::new(vec![
        doc(json!([
            {"name":"retain","type":"multiselect","answer":null,"choice":null,"score":null,"text":null,"confidence":0.88,"choices":["opt_2"]},
            {"name":"priority","type":"ranking","answer":null,"choice":null,"score":null,"text":null,"confidence":0.88,"ranking":["opt_2","opt_1"]}
        ])),
        doc(json!([
            {"name":"retain","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0},
            {"name":"priority","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0}
        ])),
    ])
    .await;
    let session = world.session("ses_compact");
    let cancel = Cancellation::default();

    let det = assess_retention_candidates(
        &world.engine,
        &session,
        RetentionAssessmentInput {
            task: "Compact".into(),
            candidates: vec![
                RetentionCandidate {
                    message_id: "sys_pinned".into(),
                    role: "system".into(),
                    summary: "Pinned rules".into(),
                    estimated_tokens: 500,
                    mandatory: false,
                    pinned: true,
                    protected: false,
                },
                RetentionCandidate {
                    message_id: "opt_small".into(),
                    role: "assistant".into(),
                    summary: "Small reply".into(),
                    estimated_tokens: 100,
                    mandatory: false,
                    pinned: false,
                    protected: false,
                },
            ],
            token_budget: 700,
            invocation_key: Some("c-det".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(det.path, ExecutionPath::Deterministic);
    assert_eq!(det.retain_ids, vec!["sys_pinned", "opt_small"]);
    assert!(det.drop_ids.is_empty());
    assert_eq!(world.calls(), 0);

    let amb = assess_retention_candidates(
        &world.engine,
        &session,
        RetentionAssessmentInput {
            task: "Keep critical error trace".into(),
            candidates: vec![
                RetentionCandidate {
                    message_id: "protected_user".into(),
                    role: "user".into(),
                    summary: "Active instruction".into(),
                    estimated_tokens: 400,
                    mandatory: true,
                    pinned: false,
                    protected: true,
                },
                RetentionCandidate {
                    message_id: "opt_1".into(),
                    role: "assistant".into(),
                    summary: "Old chatter".into(),
                    estimated_tokens: 300,
                    mandatory: false,
                    pinned: false,
                    protected: false,
                },
                RetentionCandidate {
                    message_id: "opt_2".into(),
                    role: "tool".into(),
                    summary: "Key stack trace".into(),
                    estimated_tokens: 300,
                    mandatory: false,
                    pinned: false,
                    protected: false,
                },
            ],
            token_budget: 750,
            invocation_key: Some("c-amb".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(amb.path, ExecutionPath::System1);
    assert_eq!(amb.retain_ids, vec!["protected_user", "opt_2"]);
    assert_eq!(amb.drop_ids, vec!["opt_1"]);
    assert_eq!(world.calls(), 1);

    let abstained = assess_retention_candidates(
        &world.engine,
        &session,
        RetentionAssessmentInput {
            task: "Unclear".into(),
            candidates: vec![
                RetentionCandidate {
                    message_id: "protected_user".into(),
                    role: "user".into(),
                    summary: "Active instruction".into(),
                    estimated_tokens: 400,
                    mandatory: false,
                    pinned: false,
                    protected: true,
                },
                RetentionCandidate {
                    message_id: "opt_old".into(),
                    role: "assistant".into(),
                    summary: "Old".into(),
                    estimated_tokens: 300,
                    mandatory: false,
                    pinned: false,
                    protected: false,
                },
                RetentionCandidate {
                    message_id: "opt_recent".into(),
                    role: "assistant".into(),
                    summary: "Recent".into(),
                    estimated_tokens: 300,
                    mandatory: false,
                    pinned: false,
                    protected: false,
                },
            ],
            token_budget: 750,
            invocation_key: Some("c-abs".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(abstained.path, ExecutionPath::Abstained);
    assert!(abstained.abstained);
    assert_eq!(abstained.retain_ids, vec!["protected_user", "opt_recent"]);
    assert_eq!(abstained.drop_ids, vec!["opt_old"]);
}

struct RecursiveRoutingBackend {
    calls: Arc<AtomicUsize>,
    nested_outcome: Arc<Mutex<Option<model::ModelRoutingOutcome>>>,
    engine: Mutex<Option<DecisionEngine>>,
}

impl EngineBackend for RecursiveRoutingBackend {
    fn evaluate(&self, call: BackendCall) -> BackendFuture {
        let calls = self.calls.clone();
        let nested_outcome = self.nested_outcome.clone();
        let engine = self.engine.lock().unwrap().clone().unwrap();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let nested = select_eligible_model(
                &engine,
                &call.session_id,
                ModelRoutingInput {
                    task: "nested routing attempt".into(),
                    explicit_user_selection: None,
                    eligible: vec![
                        EligibleModelCandidate {
                            model: model_ref("anthropic", "m-a"),
                            label: "A".into(),
                            capabilities: vec!["fast".into()],
                            cost_tier: "low".into(),
                        },
                        EligibleModelCandidate {
                            model: model_ref("anthropic", "m-b"),
                            label: "B".into(),
                            capabilities: vec!["deep".into()],
                            cost_tier: "high".into(),
                        },
                    ],
                    invocation_key: Some("nested".into()),
                },
                &call.cancellation,
            )
            .await;
            *nested_outcome.lock().unwrap() = Some(nested);
            let raw = json!({
                "provider": "agent",
                "response": {
                    "version": 1,
                    "answers": [
                        {"name": "model", "type": "choice", "choice": "candidate_0", "confidence": 0.9}
                    ]
                }
            });
            Ok(BackendResponse {
                output: parse_json(&raw.to_string()).unwrap(),
                model: None,
                usage: None,
                cached: false,
                validation_failures: 0,
            })
        })
    }
}

#[compio::test]
async fn model_routing_respects_explicit_selection_eligible_set_and_recursion_guard() {
    let world = World::new(vec![
        doc(json!([
            {"name":"model","type":"choice","answer":null,"choice":"candidate_1","score":null,"text":null,"confidence":0.91}
        ])),
        doc(json!([
            {"name":"model","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0}
        ])),
    ])
    .await;
    let session = world.session("ses_route");
    let cancel = Cancellation::default();
    let m_fast = model_ref("anthropic", "fast-judge");
    let m_deep = model_ref("anthropic", "reasoner");

    let explicit = select_eligible_model(
        &world.engine,
        &session,
        ModelRoutingInput {
            task: "User picked model".into(),
            explicit_user_selection: Some(m_deep.clone()),
            eligible: vec![EligibleModelCandidate {
                model: m_fast.clone(),
                label: "Fast".into(),
                capabilities: vec!["fast".into()],
                cost_tier: "low".into(),
            }],
            invocation_key: Some("m-exp".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(explicit.path, ExecutionPath::Deterministic);
    assert_eq!(explicit.selected, Some(m_deep.clone()));
    assert_eq!(world.calls(), 0);

    let single = select_eligible_model(
        &world.engine,
        &session,
        ModelRoutingInput {
            task: "Single option".into(),
            explicit_user_selection: None,
            eligible: vec![EligibleModelCandidate {
                model: m_fast.clone(),
                label: "Fast".into(),
                capabilities: vec!["fast".into()],
                cost_tier: "low".into(),
            }],
            invocation_key: Some("m-one".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(single.path, ExecutionPath::Deterministic);
    assert_eq!(single.selected, Some(m_fast.clone()));
    assert_eq!(world.calls(), 0);

    let routed = select_eligible_model(
        &world.engine,
        &session,
        ModelRoutingInput {
            task: "Deep multi-file refactor".into(),
            explicit_user_selection: None,
            eligible: vec![
                EligibleModelCandidate {
                    model: m_fast.clone(),
                    label: "Fast".into(),
                    capabilities: vec!["fast".into()],
                    cost_tier: "low".into(),
                },
                EligibleModelCandidate {
                    model: m_deep.clone(),
                    label: "Reasoner".into(),
                    capabilities: vec!["reasoning".into()],
                    cost_tier: "high".into(),
                },
            ],
            invocation_key: Some("m-route".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(routed.path, ExecutionPath::System1);
    assert_eq!(routed.selected, Some(m_deep.clone()));
    assert_eq!(world.calls(), 1);

    let abstained = select_eligible_model(
        &world.engine,
        &session,
        ModelRoutingInput {
            task: "Ambiguous".into(),
            explicit_user_selection: None,
            eligible: vec![
                EligibleModelCandidate {
                    model: m_fast.clone(),
                    label: "Fast".into(),
                    capabilities: vec!["fast".into()],
                    cost_tier: "low".into(),
                },
                EligibleModelCandidate {
                    model: m_deep.clone(),
                    label: "Reasoner".into(),
                    capabilities: vec!["reasoning".into()],
                    cost_tier: "high".into(),
                },
            ],
            invocation_key: Some("m-abs".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(abstained.path, ExecutionPath::Abstained);
    assert!(abstained.abstained);
    assert_eq!(abstained.selected, None);

    let calls = Arc::new(AtomicUsize::new(0));
    let nested_outcome = Arc::new(Mutex::new(None));
    let backend = Arc::new(RecursiveRoutingBackend {
        calls: calls.clone(),
        nested_outcome: nested_outcome.clone(),
        engine: Mutex::new(None),
    });
    let recursive_engine = DecisionEngine::with_backend(backend.clone());
    *backend.engine.lock().unwrap() = Some(recursive_engine.clone());

    let outer = select_eligible_model(
        &recursive_engine,
        &session,
        ModelRoutingInput {
            task: "Outer route".into(),
            explicit_user_selection: None,
            eligible: vec![
                EligibleModelCandidate {
                    model: m_fast.clone(),
                    label: "Fast".into(),
                    capabilities: vec!["fast".into()],
                    cost_tier: "low".into(),
                },
                EligibleModelCandidate {
                    model: m_deep,
                    label: "Reasoner".into(),
                    capabilities: vec!["reasoning".into()],
                    cost_tier: "high".into(),
                },
            ],
            invocation_key: Some("m-outer".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(outer.selected, Some(m_fast));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let nested = nested_outcome.lock().unwrap().take().unwrap();
    assert_eq!(nested.path, ExecutionPath::Abstained);
    assert!(nested.abstained);
    assert_eq!(nested.selected, None);
}

#[compio::test]
async fn orchestration_delegation_respects_ceilings_depth_and_eligible_roles() {
    let world = World::new(vec![
        doc(json!([
            {"name":"delegate","type":"predicate","answer":true,"choice":null,"score":null,"text":null,"confidence":0.89},
            {"name":"role","type":"choice","answer":null,"choice":"researcher","score":null,"text":null,"confidence":0.92}
        ])),
        doc(json!([
            {"name":"delegate","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0},
            {"name":"role","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0}
        ])),
    ])
    .await;
    let session = world.session("ses_orch");
    let cancel = Cancellation::default();
    let roles = vec![
        DelegationRoleCandidate {
            agent_id: "researcher".into(),
            description: "Read-only codebase research".into(),
        },
        DelegationRoleCandidate {
            agent_id: "tester".into(),
            description: "Focused test runner".into(),
        },
    ];

    let denied = assess_delegation(
        &world.engine,
        &session,
        DelegationAssessmentInput {
            task: "Audit crate".into(),
            ceiling_denied: true,
            current_depth: 0,
            max_depth: 2,
            explicit_target: None,
            eligible_roles: roles.clone(),
            invocation_key: Some("o-denied".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(denied.path, ExecutionPath::Deterministic);
    assert!(!denied.should_delegate);
    assert_eq!(denied.selected_role, None);

    let depth_hit = assess_delegation(
        &world.engine,
        &session,
        DelegationAssessmentInput {
            task: "Audit crate".into(),
            ceiling_denied: false,
            current_depth: 2,
            max_depth: 2,
            explicit_target: None,
            eligible_roles: roles.clone(),
            invocation_key: Some("o-depth".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(depth_hit.path, ExecutionPath::Deterministic);
    assert!(!depth_hit.should_delegate);

    let explicit_ok = assess_delegation(
        &world.engine,
        &session,
        DelegationAssessmentInput {
            task: "Run tests".into(),
            ceiling_denied: false,
            current_depth: 0,
            max_depth: 2,
            explicit_target: Some("tester".into()),
            eligible_roles: roles.clone(),
            invocation_key: Some("o-exp".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(explicit_ok.path, ExecutionPath::Deterministic);
    assert!(explicit_ok.should_delegate);
    assert_eq!(explicit_ok.selected_role.as_deref(), Some("tester"));

    let explicit_bad = assess_delegation(
        &world.engine,
        &session,
        DelegationAssessmentInput {
            task: "Use primary".into(),
            ceiling_denied: false,
            current_depth: 0,
            max_depth: 2,
            explicit_target: Some("primary_admin".into()),
            eligible_roles: roles.clone(),
            invocation_key: Some("o-bad".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(explicit_bad.path, ExecutionPath::Deterministic);
    assert!(!explicit_bad.should_delegate);
    assert_eq!(world.calls(), 0);

    let advised = assess_delegation(
        &world.engine,
        &session,
        DelegationAssessmentInput {
            task: "Survey 20 files for API callers".into(),
            ceiling_denied: false,
            current_depth: 0,
            max_depth: 2,
            explicit_target: None,
            eligible_roles: roles.clone(),
            invocation_key: Some("o-adv".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(advised.path, ExecutionPath::System1);
    assert!(advised.should_delegate);
    assert_eq!(advised.selected_role.as_deref(), Some("researcher"));
    assert_eq!(world.calls(), 1);

    let abstained = assess_delegation(
        &world.engine,
        &session,
        DelegationAssessmentInput {
            task: "Unclear".into(),
            ceiling_denied: false,
            current_depth: 0,
            max_depth: 2,
            explicit_target: None,
            eligible_roles: roles,
            invocation_key: Some("o-abs".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(abstained.path, ExecutionPath::Abstained);
    assert!(abstained.abstained);
    assert!(!abstained.should_delegate);
}

#[compio::test]
async fn goal_autonomy_never_overrides_verification_invariants_and_uses_model_only_when_verified() {
    let world = World::new(vec![
        doc(json!([
            {"name":"action","type":"choice","answer":null,"choice":"complete","score":null,"text":null,"confidence":0.93}
        ])),
        doc(json!([
            {"name":"action","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0}
        ])),
    ])
    .await;
    let session = world.session("ses_goal");
    let cancel = Cancellation::default();

    let open_review = assess_goal_action(
        &world.engine,
        &session,
        GoalActionInput {
            objective: "Ship fix".into(),
            summary: "Waiting review".into(),
            open_review_items: 1,
            active_children: 0,
            active_shells: 0,
            open_rework_units: 0,
            verification_passed: true,
            budget_exhausted: false,
            invocation_key: Some("g-rev".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(open_review.action, GoalAction::Escalate);
    assert_eq!(open_review.path, ExecutionPath::Deterministic);

    let active_work = assess_goal_action(
        &world.engine,
        &session,
        GoalActionInput {
            objective: "Ship fix".into(),
            summary: "Tests running".into(),
            open_review_items: 0,
            active_children: 1,
            active_shells: 0,
            open_rework_units: 0,
            verification_passed: true,
            budget_exhausted: false,
            invocation_key: Some("g-act".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(active_work.action, GoalAction::Continue);
    assert_eq!(active_work.path, ExecutionPath::Deterministic);

    let unverified = assess_goal_action(
        &world.engine,
        &session,
        GoalActionInput {
            objective: "Ship fix".into(),
            summary: "Edits done, shell check not yet run".into(),
            open_review_items: 0,
            active_children: 0,
            active_shells: 0,
            open_rework_units: 0,
            verification_passed: false,
            budget_exhausted: false,
            invocation_key: Some("g-unv".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(unverified.action, GoalAction::Investigate);
    assert_eq!(unverified.path, ExecutionPath::Deterministic);

    let exhausted = assess_goal_action(
        &world.engine,
        &session,
        GoalActionInput {
            objective: "Ship fix".into(),
            summary: "Budget hit".into(),
            open_review_items: 0,
            active_children: 0,
            active_shells: 0,
            open_rework_units: 0,
            verification_passed: true,
            budget_exhausted: true,
            invocation_key: Some("g-exh".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(exhausted.action, GoalAction::Escalate);
    assert_eq!(exhausted.path, ExecutionPath::Deterministic);
    assert_eq!(world.calls(), 0);

    let verified = assess_goal_action(
        &world.engine,
        &session,
        GoalActionInput {
            objective: "Ship fix".into(),
            summary: "All tests pass and diff is clean".into(),
            open_review_items: 0,
            active_children: 0,
            active_shells: 0,
            open_rework_units: 0,
            verification_passed: true,
            budget_exhausted: false,
            invocation_key: Some("g-ok".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(verified.action, GoalAction::Complete);
    assert_eq!(verified.path, ExecutionPath::System1);
    assert_eq!(world.calls(), 1);

    let abstained = assess_goal_action(
        &world.engine,
        &session,
        GoalActionInput {
            objective: "Ship fix".into(),
            summary: "Ambiguous acceptance state".into(),
            open_review_items: 0,
            active_children: 0,
            active_shells: 0,
            open_rework_units: 0,
            verification_passed: true,
            budget_exhausted: false,
            invocation_key: Some("g-abs".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(abstained.action, GoalAction::Escalate);
    assert_eq!(abstained.path, ExecutionPath::Abstained);
    assert!(abstained.abstained);
}

#[compio::test]
async fn tool_selection_never_adds_denied_tools_and_filters_large_sets() {
    let world = World::new(vec![
        doc(json!([
            {"name":"tools","type":"multiselect","answer":null,"choice":null,"score":null,"text":null,"confidence":0.9,"choices":["grep","edit"]}
        ])),
        doc(json!([
            {"name":"tools","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0.0}
        ])),
    ])
    .await;
    let session = world.session("ses_tools");
    let cancel = Cancellation::default();

    let small = select_relevant_tools(
        &world.engine,
        &session,
        ToolSelectionInput {
            task: "Inspect file".into(),
            candidates: vec![
                ToolCandidate {
                    name: "read".into(),
                    description: "Read files".into(),
                    pinned: true,
                    permitted: true,
                },
                ToolCandidate {
                    name: "grep".into(),
                    description: "Search".into(),
                    pinned: false,
                    permitted: true,
                },
                ToolCandidate {
                    name: "denied_shell".into(),
                    description: "Denied shell".into(),
                    pinned: true,
                    permitted: false,
                },
            ],
            max_tools: 8,
            small_set_threshold: 8,
            invocation_key: Some("t-small".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(small.path, ExecutionPath::Deterministic);
    assert_eq!(small.selected_tools, vec!["read", "grep"]);
    assert!(!small.selected_tools.iter().any(|t| t == "denied_shell"));
    assert_eq!(world.calls(), 0);

    let large_candidates = vec![
        ToolCandidate {
            name: "read".into(),
            description: "Read files".into(),
            pinned: true,
            permitted: true,
        },
        ToolCandidate {
            name: "denied_exec".into(),
            description: "Denied exec".into(),
            pinned: false,
            permitted: false,
        },
        ToolCandidate {
            name: "grep".into(),
            description: "Search text".into(),
            pinned: false,
            permitted: true,
        },
        ToolCandidate {
            name: "edit".into(),
            description: "Edit code".into(),
            pinned: false,
            permitted: true,
        },
        ToolCandidate {
            name: "glob".into(),
            description: "List files".into(),
            pinned: false,
            permitted: true,
        },
        ToolCandidate {
            name: "web_fetch".into(),
            description: "Fetch URL".into(),
            pinned: false,
            permitted: true,
        },
    ];

    let narrowed = select_relevant_tools(
        &world.engine,
        &session,
        ToolSelectionInput {
            task: "Search and patch bug".into(),
            candidates: large_candidates.clone(),
            max_tools: 3,
            small_set_threshold: 2,
            invocation_key: Some("t-large".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(narrowed.path, ExecutionPath::System1);
    assert_eq!(narrowed.selected_tools, vec!["read", "grep", "edit"]);
    assert!(!narrowed.selected_tools.iter().any(|t| t == "denied_exec"));
    assert_eq!(world.calls(), 1);

    let abstained = select_relevant_tools(
        &world.engine,
        &session,
        ToolSelectionInput {
            task: "Unclear".into(),
            candidates: large_candidates,
            max_tools: 3,
            small_set_threshold: 2,
            invocation_key: Some("t-abs".into()),
        },
        &cancel,
    )
    .await;
    assert_eq!(abstained.path, ExecutionPath::Abstained);
    assert!(abstained.abstained);
    assert_eq!(abstained.selected_tools.len(), 3);
    assert!(!abstained.selected_tools.iter().any(|t| t == "denied_exec"));
}
