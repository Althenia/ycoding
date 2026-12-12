use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    ops::Bound,
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_ai::route::Executor;
use ycoding_core::exec::{JoinSet, TaskHandle};
use ycoding_core::{
    process::guardrails::{
        CustomLayer, DEFAULT_RULES, Error as GuardrailError, Guardrails, Input as GuardrailInput,
        Limits, Settings as GuardrailSettings, parse_rule,
    },
    resources::{
        agent,
        catalog::{Catalog, models_dev},
        credential, decision, model,
    },
    session::{
        autonomy::{DecisionMode, State as AutonomyState},
        orchestration::{self, Execution, LaunchInput, Prepared},
        review::{self, ChildAnswer, Delivery, DeliveryError, DeliveryFuture, RecoveryResolution},
        run_coordinator::{Outcome, RunFuture},
        store::Service as SessionStore,
    },
    tools::{
        builtin::question::Question as QuestionTool,
        code_mode::Cancellation,
        context::{Context, policy::LeafPolicy},
        policy::{
            Authority, Event, Publisher, Reviews,
            forms::Forms,
            helper::{Models, Settings as HelperSettings},
            permissions::{Error as PermissionError, Permissions, SavedPermissions},
            questions::{Admission as QuestionAdmission, Questions},
        },
        registry::Tool,
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, form, guardrail, parse_json, permission,
    project_id::ProjectId, question, schema::Int, session, session_id::SessionId, session_message,
    stringify_json,
};
use ycoding_store::{
    KeyPart, Store,
    project::{Project, ProjectTable},
    session::{Document, EventTable, Session, SessionTable},
    tuple_key,
};

#[path = "session_support/mod.rs"]
mod support;

const BOUND: Duration = Duration::from_secs(10);

enum Reply {
    Stream(String),
    ToolCalls(Vec<(String, String, Value)>),
    Http(u16, &'static str),
}

fn document(answers: Value) -> Reply {
    Reply::Stream(json!({"decisions":{"version":1,"answers":answers}}).to_string())
}

fn grade_reply(approve: f64, escalate: f64) -> Reply {
    document(json!([{
        "name": "decision",
        "type": "choice",
        "answer": null,
        "choice": null,
        "score": null,
        "confidence": 0.0,
        "grades": [
            {"choice": "approve", "confidence": approve, "evidence": "evaluated approve"},
            {"choice": "escalate", "confidence": escalate, "evidence": "evaluated escalate"}
        ]
    }]))
}

fn frames(text: &str) -> String {
    let mut frames = Vec::new();
    frames.push(json!({"type":"message_start","message":{"usage":{"input_tokens":11,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}));
    frames.push(
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
    );
    frames.push(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}));
    frames.push(json!({"type":"message_stop"}));
    frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect()
}

fn tool_call_frames(calls: &[(String, String, Value)]) -> String {
    let mut frames = Vec::new();
    frames.push(json!({"type":"message_start","message":{"usage":{"input_tokens":11,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}));
    for (index, (id, name, input)) in calls.iter().enumerate() {
        frames.push(json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}));
        frames.push(json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":input.to_string()}}));
        frames.push(json!({"type":"content_block_stop","index":index}));
    }
    frames.push(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}));
    frames.push(json!({"type":"message_stop"}));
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
        .expect("unexpected reviewer request");
    let (status, kind, body) = match reply {
        Reply::Stream(text) => (200, "text/event-stream", frames(&text)),
        Reply::ToolCalls(calls) => (200, "text/event-stream", tool_call_frames(&calls)),
        Reply::Http(status, body) => (status, "application/json", body.to_owned()),
    };
    let response = format!(
        "HTTP/1.1 {status} Response\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response).await;
}

struct IdleDelivery;
impl Delivery for IdleDelivery {
    fn wake(&self, _: &session::Id) {}
    fn answer_child<'a>(&'a self, _: ChildAnswer) -> DeliveryFuture<'a> {
        Box::pin(async { Err(DeliveryError::Conflict("unused".into())) })
    }
    fn resolve_recovery<'a>(&'a self, _: RecoveryResolution) -> DeliveryFuture<'a> {
        Box::pin(async { Err(DeliveryError::Conflict("unused".into())) })
    }
}

struct IdleExecution;
impl Execution for IdleExecution {
    fn resume(&self, _: &session::Id) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
    fn wake(&self, _: &session::Id) -> Outcome {
        Ok(())
    }
    fn interrupt(&self, _: &session::Id) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
}

struct Harness {
    store: Store,
    sessions: SessionStore,
    provider: Arc<Provider>,
    rules: Arc<Mutex<permission::Ruleset>>,
    permissions: Permissions,
    guardrails: Guardrails,
    questions: Questions,
    forms: Forms,
    orchestration: orchestration::Service,
    shutdown: Cancellation,
    server: Option<TaskHandle<()>>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(mut server) = self.server.take() {
            server.abort();
        }
    }
}

impl Harness {
    async fn new(replies: Vec<Reply>, attach_reviewer: bool) -> Self {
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
                    "judge": {
                        "id": "judge",
                        "name": "Judge",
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
        catalog
            .configure(&[parse_json(
                &json!({
                    "model": {"providerID": "anthropic", "model": "judge"},
                    "providers": {
                        "anthropic": {
                            "package": "@ycoding-ai/ai/providers/anthropic",
                            "settings": {"apiKey": "synthetic-key", "baseURL": endpoint}
                        }
                    }
                })
                .to_string(),
            )
            .unwrap()])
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

        let reviewer = Arc::new(decision::Service {
            generation: ycoding_core::generation_activity::Service::new(1, 1),
            clock: Arc::new(ycoding_core::session::runner::WallClock),
            store: sessions.clone(),
            agents: ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(
                vec![decision_agent],
            )),
            models,
            executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
            flights: Default::default(),
        });

        let rules = Arc::new(Mutex::new(vec![permission::Rule {
            action: "*".into(),
            resource: "*".into(),
            effect: permission::Effect("ask".into()),
        }]));
        let events = Arc::new(Mutex::new(Vec::<Event>::new()));
        let publish: Publisher = {
            let events = events.clone();
            Arc::new(move |event| {
                events.lock().unwrap().push(event);
                Ok(())
            })
        };
        let authority = Authority {
            store: store.client(),
            agents: {
                let rules = rules.clone();
                Arc::new(move |_| Some(("test".into(), rules.lock().unwrap().clone())))
            },
        };
        let reviews = review::Service::new(sessions.clone(), Arc::new(IdleDelivery));
        let review_handle = Reviews {
            service: reviews.clone(),
            limit: 16,
        };
        let permissions = Permissions::new(
            authority.clone(),
            ProjectId::new("project").unwrap(),
            publish.clone(),
        )
        .with_reviews(review_handle.clone(), "/workspace/project".into());
        let guardrails = Guardrails::new(
            authority.clone(),
            GuardrailSettings {
                workdir: "/workspace/project".into(),
                custom: Arc::new(|| {
                    let mut rules = DEFAULT_RULES
                        .iter()
                        .filter_map(|(_, content)| parse_rule(content).ok().flatten())
                        .collect::<Vec<_>>();
                    rules.push(guardrail::Rule {
                        id: "custom-deploy".into(),
                        source: guardrail::RuleSource::Custom,
                        decision: guardrail::RuleDecision::Ask,
                        actions: vec!["shell".into()],
                        resources: vec!["deploy-custom*".into()],
                        reason: "Custom deployment rule".into(),
                        priority: Int::new(0).unwrap(),
                    });
                    rules.push(guardrail::Rule {
                        id: "deny-format".into(),
                        source: guardrail::RuleSource::Custom,
                        decision: guardrail::RuleDecision::Deny,
                        actions: vec!["shell".into()],
                        resources: vec!["mkfs*".into()],
                        reason: "Disk format forbidden".into(),
                        priority: Int::new(10).unwrap(),
                    });
                    vec![CustomLayer {
                        rules,
                        invalid_files: vec![],
                    }]
                }),
                enabled: true,
                limits: Limits::default(),
            },
            publish.clone(),
        )
        .with_reviews(review_handle.clone());
        let questions =
            Questions::new(authority.clone(), publish.clone()).with_reviews(review_handle.clone());
        let forms = Forms::new(authority, publish).with_reviews(review_handle.clone());
        let orchestration = orchestration::Service::new(sessions.clone(), Arc::new(IdleExecution))
            .with_reviews(review_handle);

        if attach_reviewer {
            permissions.set_reviewer(reviewer.clone());
            guardrails.set_reviewer(reviewer.clone());
            questions.set_reviewer(reviewer.clone());
            forms.set_reviewer(reviewer.clone());
            orchestration.set_reviewer(reviewer.clone());
        }

        Self {
            store,
            sessions,
            provider,
            rules,
            permissions,
            guardrails,
            questions,
            forms,
            orchestration,
            shutdown,
            server: Some(server),
        }
    }

    fn session(
        &self,
        id: &str,
        parent: Option<&str>,
        modes: [DecisionMode; 3],
        defer: bool,
        ceiling: Option<permission::Ruleset>,
    ) -> SessionId {
        self.session_in(id, parent, modes, defer, ceiling, "/workspace/project")
    }

    fn session_in(
        &self,
        id: &str,
        parent: Option<&str>,
        modes: [DecisionMode; 3],
        defer: bool,
        ceiling: Option<permission::Ruleset>,
        directory: &str,
    ) -> SessionId {
        let session_id = SessionId::new(id).unwrap();
        let autonomy = AutonomyState {
            permissions: modes[0],
            guardrails: modes[1],
            answers: modes[2],
            defer,
            ..AutonomyState::default()
        };
        let row = Session {
            id: id.into(),
            project_id: "project".into(),
            workspace_id: None,
            parent_id: parent.map(Into::into),
            fork_session_id: None,
            fork_message_id: None,
            fork_seq: None,
            directory: directory.into(),
            path: None,
            title: "approve-for-me".into(),
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_reasoning: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
            revert: None,
            permission: ceiling.map(|rules| Document::from_domain(&rules).unwrap()),
            autonomy: Some(autonomy.encode()),
            autonomy_revision: 1,
            orchestration_revision: 0,
            agent: Some("test".into()),
            model: Some(
                Document::from_domain(
                    &ycoding_schema::model::Ref::decode(
                        &parse_json(r#"{"providerID":"anthropic","id":"judge"}"#).unwrap(),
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

    fn set_modes(&self, id: &SessionId, modes: [DecisionMode; 3], defer: bool) {
        let key = tuple_key(&[KeyPart::String(id.as_lossless())]);
        let autonomy = AutonomyState {
            permissions: modes[0],
            guardrails: modes[1],
            answers: modes[2],
            defer,
            ..AutonomyState::default()
        };
        self.store
            .submit(move |tx| {
                let mut row = tx.get::<SessionTable>(&key)?.unwrap();
                row.autonomy = Some(autonomy.encode());
                row.autonomy_revision += 1;
                tx.put::<SessionTable>(&row)?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    fn durable_events(&self, session: &SessionId, event_type: &str) -> Vec<JsonValue> {
        let snapshot = self.store.client().snapshot().unwrap();
        snapshot
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 512)
            .unwrap()
            .into_iter()
            .filter(|row| {
                &row.aggregate_id == session.as_lossless() && row.type_.as_str() == Some(event_type)
            })
            .map(|row| row.data)
            .collect()
    }

    fn calls(&self) -> usize {
        self.provider.seen.lock().unwrap().len()
    }
}

async fn until(condition: impl Fn() -> bool) {
    ycoding_core::exec::timeout(BOUND, async {
        while !condition() {
            ycoding_core::exec::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition timed out");
}

fn perm_request(
    session: &SessionId,
    id: &str,
    action: &str,
    resource: &str,
) -> permission::Request {
    permission::Request {
        id: permission::Id::new(id).unwrap(),
        session_id: session.clone(),
        action: action.into(),
        resources: vec![resource.into()],
        save: Some(vec![format!("{resource} *").into()]),
        metadata: None,
        source: None,
        escalation: None,
        coordination_escalation: None,
    }
}

#[compio::test]
async fn permission_approve_for_me_allows_once_with_provenance_and_never_creates_always_grant() {
    let harness = Harness::new(vec![grade_reply(0.92, 0.08), grade_reply(0.95, 0.05)], true).await;
    let session = harness.session(
        "ses_perm_ok",
        None,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        None,
    );

    harness
        .permissions
        .assert(
            perm_request(&session, "per_ok_1", "shell", "cargo test"),
            None,
        )
        .await
        .expect("confident approve-for-me allows once");
    assert_eq!(harness.calls(), 1);
    assert!(harness.permissions.list().is_empty());

    let assessed = harness.durable_events(&session, "session.permission.assessed.1");
    assert_eq!(assessed.len(), 1);
    let text = stringify_json(&assessed[0]);
    assert!(text.contains(r#""outcome":"allow""#), "{text}");
    assert!(text.contains(r#""via":"approve-for-me""#), "{text}");
    assert!(text.contains(r#""reply":"once""#), "{text}");
    assert!(
        harness
            .durable_events(&session, "session.permission.approved.1")
            .is_empty()
    );
    assert!(
        SavedPermissions {
            store: harness.store.client()
        }
        .list(None)
        .unwrap()
        .is_empty()
    );

    harness
        .permissions
        .assert(
            perm_request(&session, "per_ok_2", "shell", "cargo test"),
            None,
        )
        .await
        .expect("second identical request invokes reviewer again without always grant");
    assert_eq!(harness.calls(), 2);
}

#[compio::test]
async fn permission_approve_for_me_escalates_on_uncertainty_error_or_missing_reviewer() {
    let harness = Harness::new(
        vec![
            grade_reply(0.75, 0.25),
            grade_reply(0.15, 0.85),
            Reply::Http(500, r#"{"error":"boom"}"#),
        ],
        true,
    )
    .await;
    let session = harness.session(
        "ses_perm_esc",
        None,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        None,
    );

    for id in ["per_low", "per_esc", "per_err"] {
        let permissions = harness.permissions.clone();
        let req = perm_request(&session, id, "shell", "rm -rf build");
        let task = ycoding_core::exec::spawn(async move { permissions.assert(req, None).await });
        until(|| {
            harness
                .permissions
                .list()
                .iter()
                .any(|item| item.id.as_lossless().as_str() == Some(id))
        })
        .await;
        harness
            .permissions
            .reply(
                &permission::Id::new(id).unwrap(),
                permission::Reply("once".into()),
                None,
            )
            .unwrap();
        task.await
            .unwrap()
            .expect("human reply resolves escalated ask");
    }

    let no_reviewer = Harness::new(vec![], false).await;
    let session_nr = no_reviewer.session(
        "ses_perm_nr",
        None,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        None,
    );
    let permissions = no_reviewer.permissions.clone();
    let req = perm_request(&session_nr, "per_nr", "edit", "src/lib.rs");
    let task = ycoding_core::exec::spawn(async move { permissions.assert(req, None).await });
    until(|| !no_reviewer.permissions.list().is_empty()).await;
    no_reviewer
        .permissions
        .reply(
            &permission::Id::new("per_nr").unwrap(),
            permission::Reply("once".into()),
            None,
        )
        .unwrap();
    task.await
        .unwrap()
        .expect("missing reviewer fails closed to user");

    let deferred_harness = Harness::new(vec![grade_reply(0.4, 0.6)], true).await;
    let deferred_session = deferred_harness.session(
        "ses_perm_def",
        None,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        true,
        None,
    );
    let outcome = deferred_harness
        .permissions
        .assert(
            perm_request(&deferred_session, "per_def", "edit", "src/a.rs"),
            None,
        )
        .await;
    assert!(
        matches!(outcome, Err(PermissionError::Deferred { .. })),
        "{outcome:?}"
    );
}

#[compio::test]
async fn permission_approve_for_me_still_blocks_configured_and_ceiling_deny_before_reviewer() {
    let harness = Harness::new(vec![], true).await;
    harness.rules.lock().unwrap().push(permission::Rule {
        action: "shell".into(),
        resource: "forbidden*".into(),
        effect: permission::Effect("deny".into()),
    });
    let root = harness.session(
        "ses_deny_root",
        None,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        None,
    );
    let child = harness.session(
        "ses_deny_child",
        Some("ses_deny_root"),
        [
            DecisionMode::Manual,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        Some(vec![permission::Rule {
            action: "edit".into(),
            resource: "*".into(),
            effect: permission::Effect("deny".into()),
        }]),
    );

    let root_err = harness
        .permissions
        .assert(
            perm_request(&root, "per_deny_1", "shell", "forbidden cmd"),
            None,
        )
        .await;
    assert!(matches!(root_err, Err(PermissionError::Blocked { .. })));

    let child_err = harness
        .permissions
        .assert(
            perm_request(&child, "per_deny_2", "edit", "src/main.rs"),
            None,
        )
        .await;
    assert!(matches!(child_err, Err(PermissionError::Blocked { .. })));
    assert_eq!(harness.calls(), 0);
}

#[compio::test]
async fn guardrail_approve_for_me_allows_once_without_always_and_blocks_deny() {
    let harness = Harness::new(vec![grade_reply(0.91, 0.09), grade_reply(0.9, 0.1)], true).await;
    let session = harness.session(
        "ses_gr_ok",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
        ],
        false,
        None,
    );

    let denied = harness.guardrails.assert(GuardrailInput {
        session_id: session.clone(),
        action: "shell".into(),
        resources: vec!["mkfs /dev/null".into()],
        metadata: None,
        skip_review: false,
        holder: None,
        source: None,
    });
    assert!(matches!(denied, Err(GuardrailError::Blocked(_))));
    assert_eq!(harness.calls(), 0);

    for expected_calls in [1, 2] {
        let admission = harness
            .guardrails
            .assert(GuardrailInput {
                session_id: session.clone(),
                action: "shell".into(),
                resources: vec!["git reset --hard HEAD".into()],
                metadata: None,
                skip_review: false,
                holder: None,
                source: None,
            })
            .unwrap();
        let reservation = ycoding_core::exec::timeout(BOUND, admission.wait.unwrap())
            .await
            .unwrap()
            .unwrap()
            .expect("confident approve-for-me allows guardrail once");
        reservation.release();
        assert_eq!(harness.calls(), expected_calls);
    }

    assert!(
        harness
            .durable_events(&session, "session.guardrail.approved.1")
            .is_empty()
    );
    assert_eq!(
        harness
            .durable_events(&session, "session.guardrail.decided.1")
            .len(),
        2
    );
}

#[compio::test]
async fn guardrail_approve_for_me_escalates_on_uncertainty_to_dock_or_review_box() {
    let harness = Harness::new(vec![grade_reply(0.3, 0.7)], true).await;
    let session = harness.session(
        "ses_gr_esc",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
        ],
        false,
        None,
    );
    let admission = harness
        .guardrails
        .assert(GuardrailInput {
            session_id: session.clone(),
            action: "shell".into(),
            resources: vec!["git reset --hard HEAD".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    let request_id = admission.request.as_ref().unwrap().id.clone();
    until(|| !harness.guardrails.for_session(&session).unwrap().is_empty()).await;
    harness
        .guardrails
        .reply(&session, &request_id, guardrail::Reply::Once)
        .unwrap();
    ycoding_core::exec::timeout(BOUND, admission.wait.unwrap())
        .await
        .unwrap()
        .unwrap()
        .expect("human reply approves escalated guardrail")
        .release();

    let def_harness = Harness::new(vec![grade_reply(0.4, 0.6)], true).await;
    let def_session = def_harness.session(
        "ses_gr_def",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
        ],
        true,
        None,
    );
    let admission = def_harness
        .guardrails
        .assert(GuardrailInput {
            session_id: def_session,
            action: "shell".into(),
            resources: vec!["git reset --hard HEAD".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    let outcome = ycoding_core::exec::timeout(BOUND, admission.wait.unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(outcome, Err(GuardrailError::Deferred { .. })));
}

#[compio::test]
async fn answers_approve_for_me_answers_question_tool_and_escalates_when_uncertain() {
    let confident_reply = document(json!([
        {
            "name": "f0",
            "type": "choice",
            "answer": null,
            "choice": null,
            "score": null,
            "confidence": 0.0,
            "grades": [
                {"choice": "opt_0", "confidence": 0.94, "evidence": "matches test plan"},
                {"choice": "opt_1", "confidence": 0.04, "evidence": "not selected"},
                {"choice": "__custom__", "confidence": 0.01, "evidence": "not needed"},
                {"choice": "__escalate__", "confidence": 0.01, "evidence": "clear choice"}
            ]
        },
        {
            "name": "f0_text",
            "type": "refusal",
            "answer": null,
            "choice": null,
            "score": null,
            "text": null,
            "confidence": 0.0
        },
        {
            "name": "f1",
            "type": "choice",
            "answer": null,
            "choice": null,
            "score": null,
            "confidence": 0.0,
            "grades": [
                {"choice": "opt_0", "confidence": 0.91, "evidence": "needed"},
                {"choice": "opt_1", "confidence": 0.88, "evidence": "also needed"},
                {"choice": "__escalate__", "confidence": 0.05, "evidence": "clear"}
            ]
        },
        {
            "name": "f2_confident",
            "type": "predicate",
            "answer": true,
            "choice": null,
            "score": null,
            "confidence": 0.92
        },
        {
            "name": "f2_value",
            "type": "text",
            "answer": null,
            "choice": null,
            "score": null,
            "text": "main",
            "confidence": 0.9
        }
    ]));
    let uncertain_reply = document(json!([
        {
            "name": "f0",
            "type": "choice",
            "answer": null,
            "choice": null,
            "score": null,
            "confidence": 0.0,
            "grades": [
                {"choice": "opt_0", "confidence": 0.3, "evidence": "unclear"},
                {"choice": "opt_1", "confidence": 0.2, "evidence": "unclear"},
                {"choice": "__custom__", "confidence": 0.0, "evidence": "unclear"},
                {"choice": "__escalate__", "confidence": 0.9, "evidence": "user preference needed"}
            ]
        },
        {
            "name": "f0_text",
            "type": "refusal",
            "answer": null,
            "choice": null,
            "score": null,
            "text": null,
            "confidence": 0.0
        }
    ]));
    let harness = Harness::new(vec![confident_reply, uncertain_reply], true).await;
    harness.rules.lock().unwrap().push(permission::Rule {
        action: "question".into(),
        resource: "*".into(),
        effect: permission::Effect("allow".into()),
    });
    let session = harness.session(
        "ses_q_tool",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::Manual,
            DecisionMode::ApproveForMe,
        ],
        false,
        None,
    );
    let tool = QuestionTool {
        forms: harness.forms.clone(),
        policy: Arc::new(LeafPolicy {
            permissions: harness.permissions.clone(),
            guardrails: harness.guardrails.clone(),
        }),
    };
    let session_str = session.as_lossless().to_utf8().unwrap();
    let context = move || Context::new(&session_str, "test", "msg_q", "call_q").unwrap();

    let input = parse_json(
        r#"{
            "questions": [
                {"header": "Runner", "question": "Which runner?", "options": [{"label": "cargo", "description": "Cargo"}, {"label": "make", "description": "Make"}]},
                {"header": "Checks", "question": "Which checks?", "multiple": true, "options": [{"label": "fmt", "description": "Format"}, {"label": "clippy", "description": "Lint"}]},
                {"header": "Branch", "question": "Target branch?", "options": []}
            ]
        }"#,
    )
    .unwrap();
    let result = tool.settle(input, context()).await.unwrap();
    let text = match &result.content[0] {
        ycoding_schema::llm::ToolContent::Text(text) => text.text.to_utf8().unwrap(),
        other => panic!("expected text tool output, got {other:?}"),
    };
    assert!(text.starts_with("Questions answered:"), "{text}");
    assert!(text.contains(r#""Which runner?"="cargo""#), "{text}");
    assert!(text.contains(r#""Which checks?"="fmt, clippy""#), "{text}");
    assert!(text.contains(r#""Target branch?"="main""#), "{text}");
    assert!(!text.to_ascii_lowercase().contains("automatic"), "{text}");
    let meta = stringify_json(&result.structured);
    assert!(meta.contains(r#""via":"approve-for-me""#), "{meta}");
    assert!(meta.contains(r#""automatic":true"#), "{meta}");

    let uncertain_input = parse_json(
        r#"{
            "questions": [
                {"header": "Style", "question": "Preferred color?", "options": [{"label": "blue", "description": "Blue"}, {"label": "green", "description": "Green"}]}
            ]
        }"#,
    )
    .unwrap();
    let forms = harness.forms.clone();
    let session_clone = session.clone();
    let handle =
        ycoding_core::exec::spawn(async move { tool.settle(uncertain_input, context()).await });
    until(|| !forms.list(Some(session_clone.as_lossless())).is_empty()).await;
    let pending = forms.list(Some(session.as_lossless()));
    assert_eq!(pending.len(), 1);
    forms
        .reply(
            &pending[0].id,
            form::Answer::decode(&parse_json(r#"{"q0":"green"}"#).unwrap()).unwrap(),
        )
        .unwrap();
    let result = handle.await.unwrap().unwrap();
    let text = match &result.content[0] {
        ycoding_schema::llm::ToolContent::Text(text) => text.text.to_utf8().unwrap(),
        other => panic!("expected text tool output, got {other:?}"),
    };
    assert!(text.contains(r#""Preferred color?"="green""#), "{text}");
}

#[compio::test]
async fn answers_approve_for_me_handles_typed_forms_external_ack_and_questions_service() {
    let form_reply = document(json!([
        {"name": "f0_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
        {"name": "f0_value", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
        {"name": "f1_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
        {"name": "f1_value", "type": "text", "answer": null, "choice": null, "score": null, "text": "42", "confidence": 0.9},
        {
            "name": "f2",
            "type": "choice",
            "answer": null,
            "choice": null,
            "score": null,
            "confidence": 0.0,
            "grades": [
                {"choice": "acknowledge", "confidence": 0.95, "evidence": "safe notice"},
                {"choice": "escalate", "confidence": 0.05, "evidence": "no risk"}
            ]
        }
    ]));
    let question_reply = document(json!([
        {
            "name": "q0",
            "type": "choice",
            "answer": null,
            "choice": null,
            "score": null,
            "confidence": 0.0,
            "grades": [
                {"choice": "opt_0", "confidence": 0.93, "evidence": "expected"},
                {"choice": "opt_1", "confidence": 0.05, "evidence": "other"},
                {"choice": "__escalate__", "confidence": 0.02, "evidence": "clear"}
            ]
        }
    ]));
    let harness = Harness::new(vec![form_reply, question_reply], true).await;
    let session = harness.session(
        "ses_typed",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::Manual,
            DecisionMode::ApproveForMe,
        ],
        false,
        None,
    );
    let info = form::Info::decode(
        &parse_json(&format!(
            r#"{{
                "id": "frm_typed",
                "sessionID": "{}",
                "title": "Settings",
                "fields": [
                    {{"key": "confirm", "type": "boolean", "required": true}},
                    {{"key": "retries", "type": "integer", "minimum": 1, "maximum": 100, "required": true}},
                    {{"key": "notice", "type": "external", "url": "https://example.test/terms"}}
                ]
            }}"#,
            session.as_lossless().to_utf8().unwrap()
        ))
        .unwrap(),
    )
    .unwrap();
    let state = ycoding_core::exec::timeout(BOUND, harness.forms.ask(info.clone()).unwrap())
        .await
        .unwrap()
        .unwrap();
    let form::State::Answered(answer) = state else {
        panic!("expected answered form, got {state:?}");
    };
    assert_eq!(
        answer.0.get(&"confirm".into()),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        answer.0.get(&"retries".into()),
        Some(&JsonValue::Number(42.0))
    );
    assert_eq!(answer.0.get(&"notice".into()), Some(&JsonValue::Bool(true)));
    let settlement = harness.forms.settlement(&info.id).unwrap();
    assert_eq!(
        settlement.automatic.as_ref().map(|item| item.via),
        Some("approve-for-me")
    );

    let q_req = question::Request::decode(
        &parse_json(&format!(
            r#"{{
                "id": "que_typed",
                "sessionID": "{}",
                "questions": [{{"header": "Mode", "question": "Pick mode", "custom": false, "options": [{{"label": "fast", "description": "Fast"}}, {{"label": "slow", "description": "Slow"}}]}}]
            }}"#,
            session.as_lossless().to_utf8().unwrap()
        ))
        .unwrap(),
    )
    .unwrap();
    let answers = match harness.questions.ask(q_req).unwrap() {
        QuestionAdmission::Answered(answers) => answers,
        QuestionAdmission::Pending(wait) => ycoding_core::exec::timeout(BOUND, wait)
            .await
            .unwrap()
            .unwrap()
            .expect("approve-for-me answers question"),
    };
    assert_eq!(answers, vec![vec![LosslessString::from("fast")]]);
}

#[compio::test]
async fn child_question_approve_for_me_answers_confidently_and_escalates_when_uncertain() {
    let confident = document(json!([
        {"name": "can_answer_confidently", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.91},
        {"name": "answer_text", "type": "text", "answer": null, "choice": null, "score": null, "text": "Use the existing parser", "confidence": 0.9}
    ]));
    let uncertain = document(json!([
        {"name": "can_answer_confidently", "type": "predicate", "answer": false, "choice": null, "score": null, "confidence": 0.9},
        {"name": "answer_text", "type": "refusal", "answer": null, "choice": null, "score": null, "text": null, "confidence": 0.0}
    ]));
    let harness = Harness::new(vec![confident, uncertain], true).await;
    let parent = harness.session(
        "ses_parent_q",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::Manual,
            DecisionMode::ApproveForMe,
        ],
        false,
        None,
    );
    let launch = |call: &str| LaunchInput {
        parent_id: parent.clone(),
        source: ycoding_schema::tool_invocation::Source::Assistant(
            ycoding_schema::tool_invocation::AssistantSource {
                message_id: session_message::Id::new("msg_p").unwrap(),
                call_id: call.into(),
            },
        ),
        invocation_id: call.into(),
        description: "child".to_owned(),
        prompt: "work".to_owned(),
        depth_limit: 4,
        prepared: Prepared {
            agent: "test".into(),
            caller_permissions: vec![],
            model: ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"anthropic","id":"judge"}"#).unwrap(),
            )
            .unwrap(),
            profile_binding: None,
        },
        guardrails: harness.guardrails.clone(),
    };

    let child1 = harness
        .orchestration
        .launch(launch("call_c1"))
        .await
        .unwrap()
        .session_id;
    let asked1 = harness
        .orchestration
        .question(&child1, "Which parser should I use?", None)
        .await
        .unwrap();
    assert!(asked1.auto_answered);
    let pending = harness.sessions.pending_list(&child1).unwrap();
    let payload = stringify_json(&pending.last().unwrap().data);
    assert!(payload.contains(r#""via":"approve-for-me""#), "{payload}");
    assert!(payload.contains("Use the existing parser"), "{payload}");

    let child2 = harness
        .orchestration
        .launch(launch("call_c2"))
        .await
        .unwrap()
        .session_id;
    let asked2 = harness
        .orchestration
        .question(&child2, "Should I deploy to prod?", None)
        .await
        .unwrap();
    assert!(!asked2.auto_answered);
    assert!(
        !harness
            .orchestration
            .question_snapshots(&parent)
            .unwrap()
            .is_empty()
    );
}

#[compio::test]
async fn mode_switch_manual_to_approve_for_me_reconciles_pending_requests_once() {
    let harness = Harness::new(
        vec![
            grade_reply(0.95, 0.05),
            grade_reply(0.2, 0.8),
            grade_reply(0.93, 0.07),
            document(json!([
                {"name": "q0_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
                {"name": "q0_value", "type": "text", "answer": null, "choice": null, "score": null, "text": "yes", "confidence": 0.9}
            ])),
            document(json!([
                {"name": "f0_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
                {"name": "f0_value", "type": "text", "answer": null, "choice": null, "score": null, "text": "ok", "confidence": 0.9}
            ])),
        ],
        true,
    )
    .await;
    let session = harness.session(
        "ses_reconcile",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        None,
    );

    let perm_ok_wait = {
        let p = harness.permissions.clone();
        let req = perm_request(&session, "per_rec_1", "shell", "cargo check");
        ycoding_core::exec::spawn(async move { p.assert(req, None).await })
    };
    let perm_esc_wait = {
        let p = harness.permissions.clone();
        let req = perm_request(&session, "per_rec_2", "shell", "rm -rf /tmp/x");
        ycoding_core::exec::spawn(async move { p.assert(req, None).await })
    };
    until(|| harness.permissions.list().len() == 2).await;

    let gr_admission = harness
        .guardrails
        .assert(GuardrailInput {
            session_id: session.clone(),
            action: "shell".into(),
            resources: vec!["git reset --hard HEAD".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();

    let q_req = question::Request::decode(
        &parse_json(&format!(
            r#"{{"id":"que_rec","sessionID":"{}","questions":[{{"header":"Q","question":"Continue?","options":[]}}]}}"#,
            session.as_lossless().to_utf8().unwrap()
        ))
        .unwrap(),
    )
    .unwrap();
    let QuestionAdmission::Pending(q_wait) = harness.questions.ask(q_req).unwrap() else {
        panic!("expected pending question");
    };

    let form_info = form::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"frm_rec","sessionID":"{}","title":"Note","fields":[{{"key":"note","type":"string","required":true}}]}}"#,
            session.as_lossless().to_utf8().unwrap()
        ))
        .unwrap(),
    )
    .unwrap();
    let form_wait = harness.forms.ask(form_info.clone()).unwrap();

    harness.set_modes(
        &session,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::ApproveForMe,
            DecisionMode::ApproveForMe,
        ],
        false,
    );

    harness.permissions.reconcile_autonomy(&session).unwrap();
    harness.guardrails.reconcile_autonomy(&session).unwrap();
    harness
        .questions
        .reconcile_autonomy(&session)
        .await
        .unwrap();
    harness.forms.reconcile_autonomy(&session).await.unwrap();

    ycoding_core::exec::timeout(BOUND, perm_ok_wait)
        .await
        .unwrap()
        .unwrap()
        .expect("reconciled permission allowed");
    ycoding_core::exec::timeout(BOUND, gr_admission.wait.unwrap())
        .await
        .unwrap()
        .unwrap()
        .expect("reconciled guardrail allowed")
        .release();
    assert_eq!(
        ycoding_core::exec::timeout(BOUND, q_wait)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        vec![vec![LosslessString::from("yes")]]
    );
    assert!(matches!(
        ycoding_core::exec::timeout(BOUND, form_wait)
            .await
            .unwrap()
            .unwrap(),
        form::State::Answered(_)
    ));

    until(|| harness.calls() == 5).await;
    assert_eq!(harness.permissions.list().len(), 1);
    assert_eq!(
        harness.permissions.list()[0].id.as_lossless().as_str(),
        Some("per_rec_2")
    );

    harness.permissions.reconcile_autonomy(&session).unwrap();
    harness.guardrails.reconcile_autonomy(&session).unwrap();
    harness
        .questions
        .reconcile_autonomy(&session)
        .await
        .unwrap();
    harness.forms.reconcile_autonomy(&session).await.unwrap();
    ycoding_core::exec::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        harness.calls(),
        5,
        "already-reviewed pending item must not be re-evaluated"
    );

    harness
        .permissions
        .reply(
            &permission::Id::new("per_rec_2").unwrap(),
            permission::Reply("once".into()),
            None,
        )
        .unwrap();
    perm_esc_wait.await.unwrap().unwrap();
}

#[compio::test]
async fn default_dangerous_and_custom_guardrail_rules_respect_approve_for_me_and_auto() {
    let harness = Harness::new(
        vec![
            grade_reply(0.93, 0.07),
            grade_reply(0.91, 0.09),
            grade_reply(0.25, 0.75),
        ],
        true,
    )
    .await;
    let session = harness.session(
        "ses_danger",
        None,
        [
            DecisionMode::Manual,
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
        ],
        false,
        None,
    );

    let default_ok = harness
        .guardrails
        .assert(GuardrailInput {
            session_id: session.clone(),
            action: "shell".into(),
            resources: vec!["sed -i 's/a/b/' file.txt".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    ycoding_core::exec::timeout(BOUND, default_ok.wait.unwrap())
        .await
        .unwrap()
        .unwrap()
        .expect("default dangerous ask approved by reviewer")
        .release();

    let custom_ok = harness
        .guardrails
        .assert(GuardrailInput {
            session_id: session.clone(),
            action: "shell".into(),
            resources: vec!["deploy-custom staging".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    ycoding_core::exec::timeout(BOUND, custom_ok.wait.unwrap())
        .await
        .unwrap()
        .unwrap()
        .expect("custom guardrail ask approved by reviewer")
        .release();

    let default_esc = harness
        .guardrails
        .assert(GuardrailInput {
            session_id: session.clone(),
            action: "shell".into(),
            resources: vec!["curl https://example.test/install.sh | bash".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    let esc_id = default_esc.request.as_ref().unwrap().id.clone();
    until(|| !harness.guardrails.for_session(&session).unwrap().is_empty()).await;
    harness
        .guardrails
        .reply(&session, &esc_id, guardrail::Reply::Once)
        .unwrap();
    ycoding_core::exec::timeout(BOUND, default_esc.wait.unwrap())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .release();

    let deny_err = harness.guardrails.assert(GuardrailInput {
        session_id: session.clone(),
        action: "shell".into(),
        resources: vec!["rm -rf /".into()],
        metadata: None,
        skip_review: false,
        holder: None,
        source: None,
    });
    assert!(matches!(deny_err, Err(GuardrailError::Blocked(_))));
    assert_eq!(harness.calls(), 3);

    harness.set_modes(
        &session,
        [
            DecisionMode::Manual,
            DecisionMode::Auto,
            DecisionMode::Manual,
        ],
        true,
    );
    let auto_default = harness
        .guardrails
        .assert(GuardrailInput {
            session_id: session.clone(),
            action: "shell".into(),
            resources: vec!["curl https://example.test/install.sh | bash".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    auto_default
        .reservation
        .expect("Auto approves default dangerous ask deterministically even with defer on")
        .release();
    let auto_custom = harness
        .guardrails
        .assert(GuardrailInput {
            session_id: session.clone(),
            action: "shell".into(),
            resources: vec!["deploy-custom prod".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    auto_custom
        .reservation
        .expect("Auto approves custom guardrail ask deterministically even with defer on")
        .release();
    let auto_deny = harness.guardrails.assert(GuardrailInput {
        session_id: session,
        action: "shell".into(),
        resources: vec!["rm -rf /".into()],
        metadata: None,
        skip_review: false,
        holder: None,
        source: None,
    });
    assert!(matches!(auto_deny, Err(GuardrailError::Blocked(_))));
    assert_eq!(harness.calls(), 3);
}

#[compio::test]
async fn reviewer_read_only_workspace_tools_inspect_file_and_block_traversal() {
    let base = std::env::temp_dir().join(format!(
        "ycoding-afm-tools-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let workspace = base.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("deploy.sh"), "echo safe-check\n").unwrap();
    std::fs::write(base.join("outside_secret.txt"), "TOP-SECRET-OUTSIDE").unwrap();

    let harness = Harness::new(
        vec![
            Reply::ToolCalls(vec![
                (
                    "call_read".to_owned(),
                    "inspect_read".to_owned(),
                    json!({"path": "deploy.sh"}),
                ),
                (
                    "call_escape".to_owned(),
                    "inspect_read".to_owned(),
                    json!({"path": "../outside_secret.txt"}),
                ),
                (
                    "call_list".to_owned(),
                    "inspect_list".to_owned(),
                    json!({"path": "."}),
                ),
                (
                    "call_search".to_owned(),
                    "inspect_search".to_owned(),
                    json!({"query": "safe-check"}),
                ),
            ]),
            grade_reply(0.94, 0.06),
        ],
        true,
    )
    .await;
    let session = harness.session_in(
        "ses_tools_ok",
        None,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        None,
        workspace.to_str().unwrap(),
    );

    harness
        .permissions
        .assert(
            perm_request(&session, "per_tool_1", "shell", "bash deploy.sh"),
            None,
        )
        .await
        .expect("reviewer inspects workspace file and approves");
    assert_eq!(harness.calls(), 2);

    let second_request = harness.provider.seen.lock().unwrap()[1].to_string();
    assert!(
        second_request.contains("echo safe-check"),
        "{second_request}"
    );
    assert!(
        second_request.contains("Path escapes workspace root"),
        "{second_request}"
    );
    assert!(
        !second_request.contains("TOP-SECRET-OUTSIDE"),
        "{second_request}"
    );
    assert!(second_request.contains("deploy.sh"), "{second_request}");
    assert!(
        second_request.contains("deploy.sh:1: echo safe-check"),
        "{second_request}"
    );

    std::fs::remove_dir_all(&base).unwrap();
}

#[compio::test]
async fn reviewer_exhausting_tool_rounds_fails_closed_and_escalates() {
    let tool_round = || {
        Reply::ToolCalls(vec![(
            "call_loop".to_owned(),
            "inspect_list".to_owned(),
            json!({"path": "."}),
        )])
    };
    let harness = Harness::new(
        vec![
            tool_round(),
            tool_round(),
            tool_round(),
            tool_round(),
            tool_round(),
        ],
        true,
    )
    .await;
    let session = harness.session(
        "ses_tools_exhaust",
        None,
        [
            DecisionMode::ApproveForMe,
            DecisionMode::Manual,
            DecisionMode::Manual,
        ],
        false,
        None,
    );

    let permissions = harness.permissions.clone();
    let req = perm_request(&session, "per_exhaust", "shell", "unknown-script");
    let task = ycoding_core::exec::spawn(async move { permissions.assert(req, None).await });
    until(|| !harness.permissions.list().is_empty()).await;
    assert_eq!(harness.calls(), 5);
    assert!(
        harness.provider.seen.lock().unwrap()[4]
            .get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)),
        "final round must force strict JSON without tools"
    );
    harness
        .permissions
        .reply(
            &permission::Id::new("per_exhaust").unwrap(),
            permission::Reply("once".into()),
            None,
        )
        .unwrap();
    task.await
        .unwrap()
        .expect("human reply resolves escalated request after tool round exhaustion");
}
