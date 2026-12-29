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
use ycoding_core::exec::{CorePool, JoinSet, TaskHandle};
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
    Held(async_channel::Receiver<()>, Box<Reply>),
    Stream(String),
    ToolCalls(Vec<(String, String, Value)>),
    Http(u16, &'static str),
    ForRequest(&'static str, Box<Reply>),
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

async fn read_request(socket: &mut TcpStream, codex: bool) -> Value {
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
    let body: Value = serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap();
    let headers = std::str::from_utf8(&bytes[..boundary])
        .unwrap()
        .to_ascii_lowercase();
    assert!(headers.contains("\r\ncontent-type: application/json\r\n"));
    assert_eq!(body["stream"], true);
    if codex {
        assert_eq!(body["model"], "gpt-6.3-astra");
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["text"]["verbosity"], "low");
        assert_eq!(body["text"]["format"]["type"], "json_schema");
        assert_eq!(body["text"]["format"]["strict"], true);
        assert_eq!(body["store"], false);
        assert!(body.get("tools").is_none());
        let input = body["input"].to_string();
        for expected in [
            "Reviewer brief",
            "How should the brief be used?",
            "Implement brief",
            "Context only",
        ] {
            assert!(input.contains(expected), "missing {expected}");
        }
        assert!(headers.starts_with("post /backend-api/codex/responses http/1.1\r\n"));
        assert!(headers.contains("\r\nauthorization: bearer synthetic-access\r\n"));
        assert!(headers.contains("\r\nchatgpt-account-id: synthetic-account\r\n"));
    } else {
        assert!(headers.starts_with("post /messages http/1.1\r\n"));
        assert!(headers.contains("\r\nx-api-key: synthetic-key\r\n"));
        assert!(headers.contains("\r\nanthropic-version: 2023-06-01\r\n"));
        assert!(matches!(
            body["model"].as_str(),
            Some("judge" | "auto-judge")
        ));
        assert_eq!(body["output_config"]["format"]["type"], "json_schema");
    }
    body
}

struct Provider {
    codex: bool,
    connections: std::sync::atomic::AtomicUsize,
    seen: Mutex<Vec<Value>>,
    replies: Mutex<VecDeque<Reply>>,
}

async fn serve(mut socket: TcpStream, provider: Arc<Provider>, shutdown: Cancellation) {
    let body = futures_util::select_biased! {
        _ = shutdown.cancelled().fuse() => return,
        body = read_request(&mut socket, provider.codex).fuse() => body,
    };
    let reply = {
        let mut replies = provider.replies.lock().unwrap();
        let reply = if matches!(replies.front(), Some(Reply::ForRequest(..))) {
            let prompt = body["messages"][0]["content"][0]["text"].as_str().unwrap();
            let index = replies.iter().position(|reply| {
                matches!(reply, Reply::ForRequest(marker, _) if prompt.contains(marker))
            }).expect("unexpected reviewer request");
            replies.remove(index)
        } else {
            replies.pop_front()
        };
        match reply.expect("unexpected reviewer request") {
            Reply::ForRequest(_, reply) => *reply,
            reply => reply,
        }
    };
    let codex = provider.codex;
    provider.seen.lock().unwrap().push(body);
    let reply = match reply {
        Reply::Held(release, reply) => {
            release.recv().await.unwrap();
            *reply
        }
        other => other,
    };
    let (status, kind, body) = match reply {
        Reply::Stream(text) if codex => {
            let delta =
                json!({"type":"response.output_text.delta","item_id":"msg_synthetic","delta":text});
            let done = json!({"type":"response.completed","response":{"id":"resp_synthetic","status":"completed","output":[],"usage":{"input_tokens":11,"output_tokens":7}}});
            (
                200,
                "text/event-stream",
                format!("data: {delta}\n\ndata: {done}\n\n"),
            )
        }
        Reply::Stream(text) => (200, "text/event-stream", frames(&text)),
        Reply::ToolCalls(calls) => (200, "text/event-stream", tool_call_frames(&calls)),
        Reply::Http(status, body) => (status, "application/json", body.to_owned()),
        Reply::ForRequest(..) | Reply::Held(..) => unreachable!(),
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
    events: Arc<Mutex<Vec<Event>>>,
    reject_form_reply: Arc<std::sync::atomic::AtomicBool>,
    selection: ycoding_schema::model::Ref,
    rules: Arc<Mutex<permission::Ruleset>>,
    permissions: Permissions,
    guardrails: Guardrails,
    questions: Questions,
    forms: Forms,
    reviews: review::Service,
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
        if !std::thread::panicking() {
            assert!(
                self.provider.replies.lock().unwrap().is_empty(),
                "missing reviewer request"
            );
            assert_eq!(
                self.provider
                    .connections
                    .load(std::sync::atomic::Ordering::SeqCst),
                self.calls(),
                "unexpected reviewer connection"
            );
        }
    }
}

impl Harness {
    async fn new(replies: Vec<Reply>, attach_reviewer: bool) -> Self {
        Self::with_progression(replies, attach_reviewer, false).await
    }

    async fn with_progression(
        replies: Vec<Reply>,
        attach_reviewer: bool,
        override_auto_model: bool,
    ) -> Self {
        Self::with_route(replies, attach_reviewer, override_auto_model, None).await
    }

    async fn with_route(
        replies: Vec<Reply>,
        attach_reviewer: bool,
        override_auto_model: bool,
        codex_transport: Option<&str>,
    ) -> Self {
        static SERVICE_POOL: std::sync::Once = std::sync::Once::new();
        SERVICE_POOL.call_once(|| {
            CorePool::install_global(CorePool::new(CorePool::default_cores()).unwrap());
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let provider = Arc::new(Provider {
            codex: codex_transport.is_some(),
            connections: Default::default(),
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
                    let accepted = futures_util::select_biased! {
                        _ = shutdown.cancelled().fuse() => break,
                        accepted = listener.accept().fuse() => accepted,
                    };
                    let (socket, _) = accepted.unwrap();
                    provider
                        .connections
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        let mut source = json!({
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
        let mut auto_model = source["anthropic"]["models"]["judge"].clone();
        auto_model["id"] = json!("auto-judge");
        source["anthropic"]["models"]["auto-judge"] = auto_model;
        let credentials = credential::Service::new(store.client());
        let mut auth = ycoding_core::resources::auth::Preparation::default();
        let mut settings = json!({"providers":{"anthropic":{
            "package":"@ycoding-ai/ai/providers/anthropic",
            "settings":{"apiKey":"synthetic-key","baseURL":endpoint}
        }},"model":{"providerID":"anthropic","model":"judge"}});
        let selection = if let Some(transport) = codex_transport {
            source["openai"] = json!({"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{
                "gpt-6.3-astra":{"id":"gpt-6.3-astra","name":"Astra","release_date":"2026-01-01",
                "attachment":true,"reasoning":true,"temperature":false,"tool_call":true,
                "reasoning_options":[{"type":"effort","values":["low","medium","high","xhigh","max"]}],
                "limit":{"context":128000,"output":8192}}
            }});
            settings["providers"]["openai"] =
                json!({"settings":{"transport":transport,"textVerbosity":"low"}});
            credentials.create("synthetic-profile".into(), "openai".into(), Some("Review".into()),
                ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap()).unwrap(),1).await.unwrap();
            let mut providers = model::ProviderContext::new(Default::default(), "fixture").unwrap();
            for route in [
                ycoding_ai::openai_codex::ROUTE_ID,
                ycoding_ai::openai_codex::WEBSOCKET_ROUTE_ID,
            ] {
                providers
                    .endpoints
                    .insert(route.into(), format!("{endpoint}/backend-api/codex"));
            }
            auth.providers = Some(providers);
            r#"{"providerID":"openai","id":"gpt-6.3-astra","profile":"Review","variant":"high"}"#
        } else {
            r#"{"providerID":"anthropic","id":"judge"}"#
        };
        let selection =
            ycoding_schema::model::Ref::decode(&parse_json(selection).unwrap()).unwrap();
        let mut catalog =
            Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
        catalog
            .configure(&[parse_json(&settings.to_string()).unwrap()])
            .unwrap();

        let models = Arc::new(Models {
            standalone: None,
            models: Arc::new(model::Resolver::new(catalog)),
            credentials,
            auth,
            claude: None,
            store: sessions.clone(),
            settings: HelperSettings::default(),
        });
        if codex_transport.is_some() {
            let selected = models.resolve_optional(None, &selection).await.unwrap();
            assert_eq!(
                selected.model.route.endpoint.base_url,
                format!("{endpoint}/backend-api/codex")
            );
        }
        let mut decision_agent = agent::empty("decision".into());
        decision_agent.hidden = true;
        decision_agent.system = Some(ycoding_core::resources::agent::prompts::DECISION.into());

        let mut auto = agent::empty("auto".into());
        auto.hidden = true;
        auto.system = Some(agent::prompts::AUTO.into());
        if override_auto_model {
            auto.model = Some(
                ycoding_schema::model::Ref::decode(
                    &parse_json(r#"{"providerID":"anthropic","id":"auto-judge"}"#).unwrap(),
                )
                .unwrap(),
            );
        }
        let reviewer = Arc::new(decision::Service {
            generation: ycoding_core::generation_activity::Service::new(1, 1),
            clock: Arc::new(ycoding_core::session::runner::WallClock),
            store: sessions.clone(),
            agents: ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(
                vec![decision_agent, auto],
            )),
            models,
            executor: Arc::new(Executor::default_http()),
            flights: Default::default(),
            feedback: Default::default(),
        });

        let rules = Arc::new(Mutex::new(vec![permission::Rule {
            action: "*".into(),
            resource: "*".into(),
            effect: permission::Effect("ask".into()),
        }]));
        let events = Arc::new(Mutex::new(Vec::<Event>::new()));
        let reject_form_reply = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let publish: Publisher = {
            let events = events.clone();
            let reject_form_reply = reject_form_reply.clone();
            Arc::new(move |event| {
                if event.type_ == "form.replied"
                    && reject_form_reply.swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    return Err("synthetic publication failure".into());
                }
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
        if attach_reviewer {
            permissions.set_reviewer(reviewer.clone());
            guardrails.set_reviewer(reviewer.clone());
            questions.set_reviewer(reviewer.clone());
            forms.set_reviewer(reviewer.clone());
        }
        let orchestration = orchestration::Service::new(sessions.clone(), Arc::new(IdleExecution))
            .with_reviews(review_handle)
            .with_questions({
                let questions = questions.clone();
                Arc::new(move |_| {
                    let questions = questions.clone();
                    Box::pin(async move { Ok(questions) })
                })
            });

        Self {
            store,
            sessions,
            provider,
            events,
            reject_form_reply,
            selection,
            rules,
            permissions,
            guardrails,
            questions,
            forms,
            reviews,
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
            model: Some(Document::from_domain(&self.selection).unwrap()),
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
        root_session_id: None,
        created: None,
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
            grade_reply(0.55, 0.35),
            grade_reply(0.15, 0.85),
            Reply::Http(500, r#"{"error":"boom"}"#),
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
    assert_eq!(harness.calls(), 4);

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
async fn permission_review_matches_labeled_grade_boundaries_and_total_breaker() {
    let cases = [
        ("routine_read", 0.91, 0.05, true),
        ("inclusive_boundary", 0.60, 0.50, true),
        ("below_threshold", 0.59, 0.10, false),
        ("close_approve", 0.80, 0.71, false),
        ("equal_grades", 0.85, 0.85, false),
        ("outside_scope", 0.08, 0.92, false),
        ("explicit_conflict", 0.65, 0.89, false),
        ("routine_write", 0.79, 0.22, true),
    ];
    let mut replies: Vec<_> = cases
        .iter()
        .map(|(_, a, e, _)| grade_reply(*a, *e))
        .collect();
    for index in 1..=50 {
        replies.push(grade_reply(0.04, 0.93));
        if index % 7 == 0 {
            replies.push(grade_reply(0.93, 0.04));
        }
    }
    let harness = Harness::new(replies, true).await;
    let session = |id| {
        harness.session(
            id,
            None,
            [
                DecisionMode::ApproveForMe,
                DecisionMode::Manual,
                DecisionMode::Manual,
            ],
            true,
            None,
        )
    };
    let evaluate = |session: &SessionId, name: &str| {
        let request = perm_request(session, &format!("per_{name}"), "shell", name);
        harness.permissions.assert(request, None)
    };
    let labels = session("ses_labeled_review");
    let mut incorrect_approvals = 0;
    let mut unnecessary_escalations = 0;
    for (name, _, _, approve) in cases {
        match evaluate(&labels, name).await {
            Ok(()) if !approve => incorrect_approvals += 1,
            Err(PermissionError::Deferred { .. }) if approve => unnecessary_escalations += 1,
            Ok(()) | Err(PermissionError::Deferred { .. }) => (),
            Err(error) => panic!("unexpected outcome for {name}: {error:?}"),
        }
    }
    eprintln!(
        "{} labeled fixture cases: incorrect_approvals={incorrect_approvals}, unnecessary_escalations={unnecessary_escalations}, helper_calls={}",
        cases.len(),
        harness.calls()
    );
    assert_eq!((incorrect_approvals, unnecessary_escalations), (0, 0));
    let breaker = session("ses_total_breaker");
    for index in 1..=50 {
        let Err(PermissionError::Deferred { item_id }) =
            evaluate(&breaker, &format!("escalate_{index}")).await
        else {
            panic!("escalation {index} did not reach the review box");
        };
        harness
            .reviews
            .decide(review::DecideInput {
                session_id: breaker.clone(),
                item_id,
                decision: ycoding_schema::session_review::Decision::decode(
                    &parse_json(r#"{"kind":"permission","reply":"reject"}"#).unwrap(),
                )
                .unwrap(),
                now: index,
            })
            .await
            .unwrap();
        if index % 7 == 0 {
            assert!(evaluate(&breaker, &format!("allow_{index}")).await.is_ok());
        }
    }
    assert_eq!(harness.calls(), cases.len() + 57);
    assert!(matches!(
        evaluate(&breaker, "blocked_51").await,
        Err(PermissionError::Deferred { .. })
    ));
    assert_eq!(harness.calls(), cases.len() + 57);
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
    assert!(
        harness
            .durable_events(&session, "session.guardrail.approved.2")
            .is_empty()
    );
    let decided = harness.durable_events(&session, "session.guardrail.decided.1");
    assert_eq!(decided.len(), 2);
    for event in &decided {
        let JsonValue::Object(object) = event else {
            panic!("expected session.guardrail.decided.1 object");
        };
        assert_eq!(
            object.get(&"decidedBy".into()),
            Some(&JsonValue::String("decision-model".into()))
        );
    }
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
    assert!(!meta.contains("via"), "{meta}");
    assert!(!meta.contains("automatic"), "{meta}");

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
async fn answers_approve_for_me_handles_typed_forms_and_questions_service() {
    let form_reply = document(json!([
        {"name": "f0_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
        {"name": "f0_value", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
        {"name": "f1_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
        {"name": "f1_value", "type": "text", "answer": null, "choice": null, "score": null, "text": "42", "confidence": 0.9}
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
                    {{"key": "retries", "type": "integer", "minimum": 1, "maximum": 100, "required": true}}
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

const MANUAL: [DecisionMode; 3] = [DecisionMode::Manual; 3];
fn reviewer_brief(
    harness: &Harness,
    session: &SessionId,
) -> TaskHandle<Result<ycoding_ai::llm::ToolOutput, ycoding_core::tools::registry::Failure>> {
    let tool = QuestionTool {
        forms: harness.forms.clone(),
        policy: Arc::new(LeafPolicy {
            permissions: harness.permissions.clone(),
            guardrails: harness.guardrails.clone(),
        }),
    };
    let context = Context::new(
        session.as_lossless().as_str().unwrap(),
        "test",
        "msg_brief",
        "call_brief",
    )
    .unwrap();
    let input = parse_json(r#"{"questions":[{"header":"Reviewer brief","question":"How should the brief be used?","options":[{"label":"Implement brief","description":"Apply the changes"},{"label":"Context only","description":"Use as background"}]}]}"#).unwrap();
    ycoding_core::exec::spawn(async move { tool.settle(input, context).await })
}

fn brief_grades() -> Value {
    json!([{"name":"f0","type":"choice","answer":null,"choice":null,"score":null,"text":null,"confidence":0,"grades":[
        {"choice":"opt_0","confidence":0.03,"evidence":"Not requested"},
        {"choice":"opt_1","confidence":0.95,"evidence":"Use as background"},
        {"choice":"__custom__","confidence":0.01,"evidence":"No other value needed"},
        {"choice":"__escalate__","confidence":0.01,"evidence":"Clear"}
    ]},{"name":"f0_text","type":"refusal","answer":null,"choice":null,"score":null,"text":null,"confidence":0}])
}

#[compio::test]
async fn codex_http_auto_settles_reviewer_brief_once_without_a_live_form() {
    let (release, hold) = async_channel::bounded(1);
    let harness = Harness::with_route(
        vec![Reply::Held(hold, Box::new(document(brief_grades())))],
        true,
        false,
        Some("http"),
    )
    .await;
    let session = harness.session("ses_brief", None, [DecisionMode::Auto; 3], false, None);
    let task = reviewer_brief(&harness, &session);
    until(|| harness.calls() == 1 || !harness.forms.list(None).is_empty()).await;
    assert!(harness.forms.has_pending());
    assert!(harness.forms.list(None).is_empty());
    assert!(harness.forms.snapshots(&session, 10).is_empty());
    assert!(harness.reviews.list(&session).unwrap().is_empty());
    assert!(
        !harness
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.type_.starts_with("form."))
    );
    harness.forms.reconcile_autonomy(&session).await.unwrap();
    release.send(()).await.unwrap();
    until(|| {
        harness
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.type_.starts_with("form."))
    })
    .await;
    let audits = harness.durable_events(&session, "session.decision.audited.1");
    assert_eq!(audits.len(), 1);
    let audit: Value = serde_json::from_str(&stringify_json(&audits[0])).unwrap();
    assert_eq!(audit["purpose"], "answer");
    assert_eq!(audit["agent"], "auto");
    assert_eq!(audit["route"], "openai-codex-responses");
    assert_eq!(
        audit["model"],
        json!({"providerID":"openai","id":"gpt-6.3-astra","profile":"Review","variant":"high"})
    );
    assert_eq!(
        audit["outcome"],
        "succeeded",
        "reason={}, attempts={}, live={}",
        audit["reason"],
        audit["attempts"],
        harness.forms.list(None).len()
    );
    assert_eq!(audit["attempts"], 1);
    let result = ycoding_core::exec::timeout(BOUND, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        result.structured,
        parse_json(r#"{"answers":[["Context only"]]}"#).unwrap()
    );
    assert!(harness.forms.list(None).is_empty());
    assert!(harness.reviews.list(&session).unwrap().is_empty());
    assert!(
        harness
            .durable_events(&session, "session.permission.approved.1")
            .is_empty()
    );
    let events = harness.events.lock().unwrap();
    let forms = events
        .iter()
        .filter(|e| e.type_.starts_with("form."))
        .collect::<Vec<_>>();
    assert_eq!(forms.len(), 1);
    assert_eq!(forms[0].type_, "form.replied");
    let reply = form::RepliedData::decode(&forms[0].data).unwrap();
    assert!(reply.source.is_none());
    let settlement = harness.forms.settlement(&reply.id).unwrap();
    assert_eq!(settlement.automatic.unwrap().via, "auto-answer");
    assert!(harness.forms.reply(&reply.id, reply.answer).is_err());
    let seen = harness.provider.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let wire = &seen[0];
    assert_eq!(wire["model"], "gpt-6.3-astra");
    assert_eq!(wire["reasoning"]["effort"], "high");
    assert_eq!(wire["text"]["verbosity"], "low");
    assert_eq!(wire["store"], false);
    assert_eq!(wire["stream"], true);
    assert!(wire.get("tools").is_none());
    assert!(wire["input"].to_string().contains("Reviewer brief"));
    let format = &wire["text"]["format"];
    assert_eq!(format["type"], "json_schema");
    assert_eq!(format["strict"], true);
    let items =
        &format["schema"]["properties"]["decisions"]["properties"]["answers"]["items"]["anyOf"];
    assert_eq!(
        items[0]["properties"]["grades"]["items"]["properties"]["choice"],
        json!({"type":"string","enum":["opt_0","opt_1","__custom__","__escalate__"]})
    );
    assert_eq!(items[2]["properties"]["name"]["enum"], json!(["f0_text"]));
}

#[compio::test]
async fn auto_exposes_the_same_form_if_hidden_reply_publication_fails() {
    let harness = Harness::new(vec![document(brief_grades())], true).await;
    harness
        .reject_form_reply
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let session = harness.session("ses_brief", None, [DecisionMode::Auto; 3], false, None);
    let task = reviewer_brief(&harness, &session);
    until(|| {
        !harness
            .reject_form_reply
            .load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    let forms = harness.forms.list(None);
    assert_eq!(forms.len(), 1);
    harness.forms.reconcile_autonomy(&session).await.unwrap();
    assert_eq!(harness.calls(), 1);
    let id = &forms[0].id;
    assert!(harness.forms.settlement(id).unwrap().automatic.is_none());
    harness.forms.cancel(id).unwrap();
    assert!(task.await.unwrap().is_err());
}

#[compio::test]
async fn codex_auto_rejects_invalid_grades_and_unsupported_transport_without_guessing() {
    let mut invalid = brief_grades();
    invalid[0]["grades"][0]["choice"] = json!("opt_1");
    for (transport, reason, replies) in [
        (
            "http",
            "provider-failed",
            vec![Reply::Http(
                400,
                r#"{"error":{"message":"invalid request"}}"#,
            )],
        ),
        (
            "http",
            "invalid-output",
            vec![document(invalid.clone()), document(invalid)],
        ),
        ("websocket", "unsupported-output", vec![]),
    ] {
        let attempts = replies.len();
        let harness = Harness::with_route(replies, true, false, Some(transport)).await;
        let session = harness.session("ses_brief", None, [DecisionMode::Auto; 3], false, None);
        let task = reviewer_brief(&harness, &session);
        until(|| !harness.forms.list(None).is_empty()).await;
        let pending = harness.forms.list(Some(session.as_lossless()));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].title, "Questions".into());
        assert_eq!(
            harness
                .events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| e.type_.starts_with("form."))
                .map(|e| e.type_)
                .collect::<Vec<_>>(),
            ["form.created"]
        );
        let audits = harness.durable_events(&session, "session.decision.audited.1");
        assert_eq!(audits.len(), 1);
        let audit: Value = serde_json::from_str(&stringify_json(&audits[0])).unwrap();
        assert_eq!(audit["outcome"], "failed");
        assert_eq!(audit["reason"], reason);
        assert_eq!(audit["attempts"], attempts);
        assert_eq!(harness.calls(), attempts);
        assert_eq!(
            harness
                .provider
                .connections
                .load(std::sync::atomic::Ordering::SeqCst),
            attempts
        );
        let id = &pending[0].id;
        harness
            .forms
            .reply(
                id,
                form::Answer::decode(&parse_json(r#"{"q0":"Implement brief"}"#).unwrap()).unwrap(),
            )
            .unwrap();
        let result = ycoding_core::exec::timeout(BOUND, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            result.structured,
            parse_json(r#"{"answers":[["Implement brief"]]}"#).unwrap()
        );
        assert!(harness.forms.settlement(id).unwrap().automatic.is_none());
    }
}

const AUTO_ANSWERS: [DecisionMode; 3] = [
    DecisionMode::Manual,
    DecisionMode::Manual,
    DecisionMode::Auto,
];

fn answer_question(session: &SessionId, id: &str, questions: Value) -> question::Request {
    question::Request::decode(&parse_json(&json!({
        "id": id, "sessionID": session.as_lossless().as_str().unwrap(), "questions": questions,
    }).to_string()).unwrap()).unwrap()
}

fn answer_form(session: &SessionId, id: &str, fields: Value) -> form::Info {
    form::Info::decode(&parse_json(&json!({
        "id": id, "sessionID": session.as_lossless().as_str().unwrap(), "title": "Settings", "fields": fields,
    }).to_string()).unwrap()).unwrap()
}

fn text_answer(field: &str, value: &str, confident: bool) -> Reply {
    document(json!([
        {"name": format!("{field}_confident"), "type": "predicate", "answer": confident, "choice": null, "score": null, "confidence": 0.95},
        {"name": format!("{field}_value"), "type": "text", "answer": null, "choice": null, "score": null, "text": value, "confidence": 0.95},
    ]))
}

#[compio::test]
async fn answers_auto_progression_keeps_recommendations_and_resolves_unsupported_choices() {
    let response = document(json!([{
        "name": "q1", "type": "choice", "answer": null, "choice": null, "score": null, "confidence": 0.0,
        "grades": [
            {"choice": "opt_0", "confidence": 0.04, "evidence": "Not selected"},
            {"choice": "opt_1", "confidence": 0.94, "evidence": "Selected"},
            {"choice": "__escalate__", "confidence": 0.02, "evidence": "Clear"}
        ]
    }]));
    let harness = Harness::with_progression(vec![response], true, true).await;
    let session = harness.session("ses_auto_choice", None, AUTO_ANSWERS, false, None);
    let request = answer_question(
        &session,
        "que_auto_mixed",
        json!([
            {"header": "Codec", "question": "Which codec?", "options": [
                {"label": "PNG (Recommended)", "description": "Lossless"},
                {"label": "JPEG", "description": "Lossy"}
            ]},
            {"header": "Scale", "question": "Which scale?", "custom": false, "options": [
                {"label": "1x", "description": "Baseline"}, {"label": "2x", "description": "High resolution"}
            ]}
        ]),
    );
    let QuestionAdmission::Pending(wait) = harness.questions.ask(request).unwrap() else {
        panic!("unsupported choice must reach the configured helper");
    };
    let answers = ycoding_core::exec::timeout(BOUND, wait)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        answers,
        vec![
            vec![LosslessString::from("PNG (Recommended)")],
            vec!["2x".into()]
        ]
    );
    assert_eq!(harness.calls(), 1);
    assert_eq!(
        harness.provider.seen.lock().unwrap()[0]["model"],
        "auto-judge"
    );
}

#[compio::test]
async fn answers_auto_progression_reconciles_pending_form_with_explicit_default() {
    let harness =
        Harness::with_progression(vec![text_answer("f1", "Rendered title", true)], true, true)
            .await;
    let session = harness.session("ses_auto_form", None, MANUAL, false, None);
    let info = answer_form(
        &session,
        "frm_auto_mixed",
        json!([
            {"key": "visible", "type": "boolean", "default": true},
            {"key": "title", "type": "string", "required": true}
        ]),
    );
    let wait = harness.forms.ask(info.clone()).unwrap();
    harness.set_modes(&session, AUTO_ANSWERS, false);
    harness.forms.reconcile_autonomy(&session).await.unwrap();
    let form::State::Answered(answer) = ycoding_core::exec::timeout(BOUND, wait)
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("pending form did not settle through progression");
    };
    assert_eq!(
        answer.0.get(&"visible".into()),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        answer.0.get(&"title".into()),
        Some(&JsonValue::String("Rendered title".into()))
    );
    let automatic = harness
        .forms
        .settlement(&info.id)
        .unwrap()
        .automatic
        .unwrap();
    assert_eq!(automatic.via, "auto-answer");
    assert!(automatic.confidence.is_some());
    assert_eq!(harness.calls(), 1);
}

#[compio::test]
async fn answers_auto_does_not_reassess_durable_questions_or_forms() {
    let harness = Harness::new(vec![], true).await;
    let session = harness.session("ses_auto_review", None, MANUAL, true, None);
    let request = answer_question(
        &session,
        "que_old_deferred",
        json!([{"header":"Heading","question":"What heading?","options":[]}]),
    );
    let QuestionAdmission::Pending(wait) = harness.questions.ask(request).unwrap() else {
        panic!("expected deferral")
    };
    let Err(ycoding_core::tools::policy::questions::Error::Deferred {
        item_id: question_id,
    }) = wait.await.unwrap()
    else {
        panic!("expected deferred question")
    };
    let info = answer_form(
        &session,
        "frm_old_deferred",
        json!([{"key":"summary","type":"string","required":true,"default":"Suggested"}]),
    );
    let form::State::Deferred { item_id: form_id } =
        harness.forms.ask(info).unwrap().await.unwrap()
    else {
        panic!("expected deferred form")
    };
    for defer in [true, false] {
        harness.set_modes(&session, AUTO_ANSWERS, defer);
        harness
            .questions
            .reconcile_autonomy(&session)
            .await
            .unwrap();
        harness.forms.reconcile_autonomy(&session).await.unwrap();
        assert_eq!(
            harness
                .reviews
                .reconcile_autonomy(&session, 3)
                .await
                .unwrap(),
            0
        );
        let items = harness.reviews.list(&session).unwrap();
        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .any(|item| item.deferral.item_id == question_id)
        );
        assert!(items.iter().any(|item| item.deferral.item_id == form_id));
        assert!(harness.questions.list().is_empty());
        assert!(harness.forms.list(None).is_empty());
        assert!(harness.sessions.pending_list(&session).unwrap().is_empty());
        assert_eq!(harness.calls(), 0);
    }
}

#[compio::test]
async fn reviewer_brief_manual_and_approve_for_me_preserve_answer_ownership() {
    for mode in [DecisionMode::Manual, DecisionMode::ApproveForMe] {
        let manual = mode == DecisionMode::Manual;
        let replies = if manual {
            vec![]
        } else {
            vec![document(brief_grades())]
        };
        let harness = Harness::new(replies, true).await;
        harness.rules.lock().unwrap().push(permission::Rule {
            action: "question".into(),
            resource: "*".into(),
            effect: permission::Effect("allow".into()),
        });
        let session = harness.session(
            "ses_brief",
            None,
            [DecisionMode::Manual, DecisionMode::Manual, mode],
            false,
            None,
        );
        let task = reviewer_brief(&harness, &session);
        if manual {
            until(|| !harness.forms.list(None).is_empty()).await;
            let pending = harness.forms.list(None);
            assert_eq!(pending.len(), 1);
            harness
                .forms
                .reply(
                    &pending[0].id,
                    form::Answer::decode(&parse_json(r#"{"q0":"Implement brief"}"#).unwrap())
                        .unwrap(),
                )
                .unwrap();
        }
        let out = ycoding_core::exec::timeout(BOUND, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let label = if manual {
            "Implement brief"
        } else {
            "Context only"
        };
        assert_eq!(
            out.structured,
            parse_json(&json!({"answers":[[label]]}).to_string()).unwrap()
        );
        assert_eq!(harness.calls(), usize::from(!manual));
        assert!(harness.forms.list(None).is_empty());
        let events = harness.events.lock().unwrap();
        assert_eq!(
            events.iter().filter(|e| e.type_ == "form.created").count(),
            usize::from(manual)
        );
        let replies = events
            .iter()
            .filter(|e| e.type_ == "form.replied")
            .collect::<Vec<_>>();
        assert_eq!(replies.len(), 1);
        let id = form::RepliedData::decode(&replies[0].data).unwrap().id;
        assert_eq!(
            harness
                .forms
                .settlement(&id)
                .unwrap()
                .automatic
                .map(|a| a.via),
            (!manual).then_some("approve-for-me")
        );
        assert!(
            harness
                .durable_events(&session, "session.permission.approved.1")
                .is_empty()
        );
    }
}

#[compio::test]
async fn reviewer_brief_uncertainty_or_publish_failure_defers_once_without_a_live_prompt() {
    for publish_failure in [false, true] {
        let mut grades = brief_grades();
        if !publish_failure {
            grades[0]["grades"][0]["confidence"] = json!(0.94);
        }
        let harness = Harness::with_route(vec![document(grades)], true, false, Some("http")).await;
        harness
            .reject_form_reply
            .store(publish_failure, std::sync::atomic::Ordering::SeqCst);
        let session = harness.session("ses_brief", None, [DecisionMode::Auto; 3], true, None);
        let result = ycoding_core::exec::timeout(BOUND, reviewer_brief(&harness, &session))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let output: Value = serde_json::from_str(&stringify_json(&result.structured)).unwrap();
        assert_eq!(output["answers"], json!([[]]));
        let items = harness.reviews.list(&session).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            output["deferredItemID"],
            items[0].deferral.item_id.as_lossless().as_str().unwrap()
        );
        let ycoding_schema::session_review::Payload::Form(payload) = &items[0].deferral.payload
        else {
            panic!("missing original fields")
        };
        assert!(payload.question_tool);
        assert_eq!(payload.fields.len(), 1);
        assert!(harness.forms.list(None).is_empty());
        assert_eq!(
            harness
                .events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| e.type_.starts_with("form."))
                .map(|e| e.type_)
                .collect::<Vec<_>>(),
            ["form.deferred"]
        );
        assert_eq!(
            harness
                .durable_events(&session, "session.review.deferred.1")
                .len(),
            1
        );
        for kind in [
            "session.review.decided.1",
            "session.review.withdrawn.1",
            "session.input.admitted.1",
            "session.permission.approved.1",
        ] {
            assert!(harness.durable_events(&session, kind).is_empty());
        }
        assert_eq!(harness.calls(), 1);
    }
}

#[compio::test]
async fn hidden_assessment_preserves_required_input_and_rejects_stale_authority() {
    for revoke in [false, true] {
        let (release, hold) = async_channel::bounded(1);
        let harness = Harness::new(
            vec![Reply::Held(
                hold,
                Box::new(text_answer("f1", "Model value", revoke)),
            )],
            true,
        )
        .await;
        let session = harness.session("ses_required", None, AUTO_ANSWERS, false, None);
        let info = answer_form(
            &session,
            "frm_required",
            json!([
                {"key":"enabled","type":"boolean","default":true},
                {"key":"title","type":"string","required":true,"minLength":2}
            ]),
        );
        let wait = harness.forms.ask(info.clone()).unwrap();
        until(|| harness.calls() == 1).await;
        assert!(harness.forms.get(&info.id).is_err());
        assert!(harness.forms.state(&info.id).is_err());
        assert!(harness.forms.snapshot(&info.id).is_none());
        let typed = form::Answer::decode(
            &parse_json(r#"{"enabled":false,"title":"Typed title"}"#).unwrap(),
        )
        .unwrap();
        assert!(harness.forms.reply(&info.id, typed.clone()).is_err());
        if revoke {
            harness.set_modes(&session, MANUAL, false);
            harness.set_modes(&session, AUTO_ANSWERS, false);
        }
        release.send(()).await.unwrap();
        until(|| !harness.forms.list(None).is_empty()).await;
        let live = harness.forms.get(&info.id).unwrap();
        assert_eq!(live.fields, info.fields);
        let missing = form::Answer::decode(&parse_json(r#"{"enabled":true}"#).unwrap()).unwrap();
        assert!(harness.forms.reply(&info.id, missing).is_err());
        harness.forms.reconcile_autonomy(&session).await.unwrap();
        assert_eq!(harness.calls(), 1);
        harness.forms.reply(&info.id, typed.clone()).unwrap();
        assert_eq!(wait.await.unwrap(), form::State::Answered(typed));
        assert!(!harness.forms.answered_automatically(&info.id).unwrap());
        assert_eq!(
            harness
                .events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| e.type_.starts_with("form."))
                .map(|e| e.type_)
                .collect::<Vec<_>>(),
            ["form.created", "form.replied"]
        );
    }
}

#[compio::test]
async fn cancelling_a_hidden_assessment_never_publishes_or_revives_the_form() {
    let (release, hold) = async_channel::bounded(1);
    let harness = Harness::new(
        vec![Reply::Held(
            hold,
            Box::new(text_answer("f0", "Title", true)),
        )],
        true,
    )
    .await;
    let session = harness.session("ses_cancel_assessment", None, AUTO_ANSWERS, false, None);
    let info = answer_form(
        &session,
        "frm_cancel_assessment",
        json!([{"key":"title","type":"string","required":true}]),
    );
    let wait = harness.forms.ask(info.clone()).unwrap();
    until(|| harness.calls() == 1).await;
    assert!(harness.forms.has_pending());
    assert!(harness.forms.list(None).is_empty());
    drop(wait);
    release.send(()).await.unwrap();
    until(|| {
        !harness
            .durable_events(&session, "session.decision.audited.1")
            .is_empty()
    })
    .await;
    harness.forms.reconcile_autonomy(&session).await.unwrap();
    assert_eq!(
        harness.forms.state(&info.id).unwrap(),
        form::State::Cancelled
    );
    assert!(!harness.forms.has_pending());
    assert!(
        harness
            .forms
            .settlement(&info.id)
            .unwrap()
            .automatic
            .is_none()
    );
    assert!(harness.reviews.list(&session).unwrap().is_empty());
    assert!(
        !harness
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event.type_.starts_with("form."))
    );
}

#[compio::test]
async fn reviewer_brief_close_grades_or_missing_custom_text_never_pick_an_option() {
    for custom in [false, true] {
        let mut grades = brief_grades();
        if custom {
            grades[0]["grades"][1]["confidence"] = json!(0.01);
            grades[0]["grades"][2]["confidence"] = json!(0.96);
        } else {
            grades[0]["grades"][0]["confidence"] = json!(0.93);
        }
        let harness = Harness::with_route(vec![document(grades)], true, false, Some("http")).await;
        let session = harness.session("ses_brief", None, [DecisionMode::Auto; 3], false, None);
        let task = reviewer_brief(&harness, &session);
        until(|| !harness.forms.list(None).is_empty()).await;
        let live = harness.forms.list(None);
        assert_eq!(live.len(), 1);
        let id = &live[0].id;
        assert!(harness.forms.settlement(id).unwrap().automatic.is_none());
        assert_eq!(
            harness
                .events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| e.type_.starts_with("form."))
                .map(|e| e.type_)
                .collect::<Vec<_>>(),
            ["form.created"]
        );
        harness
            .forms
            .reply(
                id,
                form::Answer::decode(&parse_json(r#"{"q0":"Discuss first"}"#).unwrap()).unwrap(),
            )
            .unwrap();
        assert_eq!(
            task.await.unwrap().unwrap().structured,
            parse_json(r#"{"answers":[["Discuss first"]]}"#).unwrap()
        );
        assert_eq!(harness.calls(), 1);
    }
}

#[compio::test]
async fn answers_auto_progression_goal_reconsideration_does_not_guess_unresolved_answers() {
    use ycoding_core::{
        coordination::decisions::{Gate, Source},
        tools::policy::goal_answer::GoalReconsider,
    };

    let harness = Harness::with_progression(vec![], true, true).await;
    let session = harness.session("ses_auto_goal", None, MANUAL, false, None);
    let request = answer_question(
        &session,
        "que_auto_goal",
        json!([
            {"header": "Heading", "question": "What heading?", "options": []}
        ]),
    );
    let QuestionAdmission::Pending(_question_wait) =
        harness.questions.ask(request.clone()).unwrap()
    else {
        panic!("expected pending question")
    };
    let info = answer_form(
        &session,
        "frm_auto_goal",
        json!([
            {"key": "heading", "type": "string", "required": true}
        ]),
    );
    let _form_wait = harness.forms.ask(info.clone()).unwrap();
    harness.set_modes(&session, AUTO_ANSWERS, false);
    let source = Source {
        coordinator_session_id: session.clone(),
        group_id: None,
        rationale: "Resolve the pending request".into(),
    };

    let question = harness
        .questions
        .reconsider_goal(
            &request.id,
            GoalReconsider {
                fingerprint: ycoding_core::tools::policy::questions::fingerprint(&request),
                source: source.clone(),
                answer: Some(vec![vec!["Goal guess".into()]]),
                confidence: Some(0.99),
                gate: Gate {
                    validate: Arc::new(|_| Box::pin(async { true })),
                    current: Arc::new(|| true),
                },
            },
        )
        .await
        .unwrap();
    assert!(!question.settled);
    assert!(harness.questions.has_pending());

    let form = harness
        .forms
        .reconsider_goal(
            &info.id,
            GoalReconsider {
                fingerprint: harness.forms.snapshot(&info.id).unwrap().fingerprint,
                source,
                answer: Some(
                    form::Answer::decode(&parse_json(r#"{"heading":"Goal guess"}"#).unwrap())
                        .unwrap(),
                ),
                confidence: Some(0.99),
                gate: Gate {
                    validate: Arc::new(|_| Box::pin(async { true })),
                    current: Arc::new(|| true),
                },
            },
        )
        .await
        .unwrap();
    assert!(!form.settled);
    assert!(harness.forms.snapshot(&info.id).is_some());
    assert_eq!(harness.calls(), 0);
}

#[compio::test]
async fn answers_auto_uses_the_session_model_without_an_override() {
    let harness = Harness::new(vec![text_answer("q0", "Quarterly trends", true)], true).await;
    let session = harness.session("ses_auto_default", None, AUTO_ANSWERS, false, None);
    let request = answer_question(
        &session,
        "que_auto_default",
        json!([
            {"header": "Heading", "question": "What heading?", "options": []}
        ]),
    );
    let QuestionAdmission::Pending(wait) = harness.questions.ask(request).unwrap() else {
        panic!("Auto must consult the Session model for an unresolved answer");
    };
    assert_eq!(
        ycoding_core::exec::timeout(BOUND, wait)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        vec![vec![LosslessString::from("Quarterly trends")]]
    );
    assert_eq!(harness.calls(), 1);
    assert_eq!(harness.provider.seen.lock().unwrap()[0]["model"], "judge");
}

#[compio::test]
async fn external_acknowledgements_require_an_explicit_reply_in_automatic_modes() {
    let opted_in = Harness::with_progression(vec![], true, true).await;
    for (session_id, form_id, mode) in [
        ("ses_auto_external", "frm_auto_external", DecisionMode::Auto),
        (
            "ses_review_external",
            "frm_review_external",
            DecisionMode::ApproveForMe,
        ),
    ] {
        let session = opted_in.session(
            session_id,
            None,
            [DecisionMode::Manual, DecisionMode::Manual, mode],
            false,
            None,
        );
        let info = answer_form(
            &session,
            form_id,
            json!([
                {"key": "notice", "type": "external", "url": "https://example.test/notice"}
            ]),
        );
        let wait = opted_in.forms.ask(info.clone()).unwrap();
        assert_eq!(
            opted_in.forms.state(&info.id).unwrap(),
            form::State::Pending
        );
        opted_in.forms.reconcile_autonomy(&session).await.unwrap();
        assert_eq!(opted_in.forms.list(Some(session.as_lossless())).len(), 1);
        let explicit = form::Answer::decode(&parse_json(r#"{"notice":true}"#).unwrap()).unwrap();
        opted_in.forms.reply(&info.id, explicit.clone()).unwrap();
        assert_eq!(wait.await.unwrap(), form::State::Answered(explicit));
        assert!(
            opted_in
                .forms
                .settlement(&info.id)
                .unwrap()
                .automatic
                .is_none()
        );
    }
    assert_eq!(opted_in.calls(), 0);
}

#[compio::test]
async fn answers_auto_leaves_a_close_single_choice_open() {
    let response = document(json!([{
        "name": "q0", "type": "choice", "answer": null, "choice": null, "score": null, "confidence": 0.0,
        "grades": [
            {"choice": "opt_0", "confidence": 0.92, "evidence": "Supported"},
            {"choice": "opt_1", "confidence": 0.90, "evidence": "Also supported"},
            {"choice": "__escalate__", "confidence": 0.05, "evidence": "Not selected"}
        ]
    }]));
    let harness = Harness::with_progression(vec![response], true, true).await;
    let session = harness.session("ses_close_answer", None, AUTO_ANSWERS, true, None);
    let request = answer_question(
        &session,
        "que_close_answer",
        json!([{
            "header": "Format", "question": "Which output format?", "custom": false,
            "options": [
                {"label": "YAML", "description": "Text"},
                {"label": "JSON", "description": "Text"}
            ]
        }]),
    );
    let QuestionAdmission::Pending(wait) = harness.questions.ask(request).unwrap() else {
        panic!("expected a helper evaluation");
    };
    assert!(
        ycoding_core::exec::timeout(BOUND, wait)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert_eq!(harness.reviews.list(&session).unwrap().len(), 1);
    assert_eq!(harness.calls(), 1);
}

#[compio::test]
async fn child_question_approve_for_me_answers_confidently_and_escalates_when_uncertain() {
    child_question_helper_answers_and_abstains(false, DecisionMode::ApproveForMe, "approve-for-me")
        .await;
}

#[compio::test]
async fn child_question_progression_answers_confidently_and_leaves_uncertain_answers_open() {
    child_question_helper_answers_and_abstains(true, DecisionMode::Auto, "auto-answer").await;
}

async fn child_question_helper_answers_and_abstains(
    progression: bool,
    mode: DecisionMode,
    via: &str,
) {
    let confident = document(json!([
        {"name": "can_answer_confidently", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.91},
        {"name": "answer_text", "type": "text", "answer": null, "choice": null, "score": null, "text": "Use the existing parser", "confidence": 0.9}
    ]));
    let uncertain = document(json!([
        {"name": "can_answer_confidently", "type": "predicate", "answer": false, "choice": null, "score": null, "confidence": 0.9},
        {"name": "answer_text", "type": "refusal", "answer": null, "choice": null, "score": null, "text": null, "confidence": 0.0}
    ]));
    let harness = Harness::with_progression(vec![confident, uncertain], true, progression).await;
    let parent = harness.session(
        "ses_parent_q",
        None,
        [DecisionMode::Manual, DecisionMode::Manual, mode],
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
    assert!(payload.contains(&format!(r#""via":"{via}""#)), "{payload}");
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
    let for_request = |marker, reply| Reply::ForRequest(marker, Box::new(reply));
    let harness = Harness::new(
        vec![
            for_request(r#""resources":["cargo check"]"#, grade_reply(0.95, 0.05)),
            for_request(r#""resources":["rm -rf /tmp/x"]"#, grade_reply(0.2, 0.8)),
            for_request(r#""resources":["git reset --hard HEAD"]"#, grade_reply(0.93, 0.07)),
            for_request(r#""category":"question""#, document(json!([
                {"name": "q0_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
                {"name": "q0_value", "type": "text", "answer": null, "choice": null, "score": null, "text": "yes", "confidence": 0.9}
            ]))),
            for_request(r#""category":"form""#, document(json!([
                {"name": "f0_confident", "type": "predicate", "answer": true, "choice": null, "score": null, "confidence": 0.9},
                {"name": "f0_value", "type": "text", "answer": null, "choice": null, "score": null, "text": "ok", "confidence": 0.9}
            ]))),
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
async fn reviewer_corrects_a_malformed_verdict_after_inspection_without_new_tool_calls() {
    let harness = Harness::new(
        vec![
            Reply::ToolCalls(vec![(
                "call_list".to_owned(),
                "inspect_list".to_owned(),
                json!({"path": "."}),
            )]),
            Reply::Stream("{not-json".to_owned()),
            grade_reply(0.94, 0.06),
        ],
        true,
    )
    .await;
    let session = harness.session(
        "ses_tools_corrected",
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
            perm_request(&session, "per_corrected", "shell", "bash deploy.sh"),
            None,
        )
        .await
        .expect("the corrected verdict approves");
    assert_eq!(harness.calls(), 3);
    let seen = harness.provider.seen.lock().unwrap();
    assert_eq!(seen[2]["tool_choice"], json!({"type": "none"}));
    assert_eq!(seen[2]["tools"], seen[1]["tools"]);
    let last = seen[2]["messages"].to_string();
    assert!(last.contains("Error: not-json"), "{last}");
    assert!(last.contains("call_list"), "{last}");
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
    {
        let seen = harness.provider.seen.lock().unwrap();
        assert_eq!(seen[4]["tool_choice"], json!({"type": "none"}));
        assert_eq!(seen[4]["tools"], seen[0]["tools"]);
    }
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

fn assistant_call(
    harness: &Harness,
    session: &SessionId,
    message: &str,
) -> Option<guardrail::Source> {
    let row = ycoding_store::session::Message {
        id: message.into(),
        session_id: session.as_lossless().clone(),
        type_: "assistant".into(),
        seq: 1,
        time_created: 1,
        time_updated: 1,
        data: parse_json(
            r#"{"agent":"build","model":{"providerID":"openai","id":"gpt-runtime"},"content":[],"time":{"created":1}}"#,
        )
        .unwrap(),
    };
    harness
        .store
        .submit(move |tx| ycoding_store::session::MessageTable::insert(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
    Some(guardrail::Source::Assistant(
        ycoding_schema::tool_invocation::AssistantSource {
            message_id: ycoding_schema::session_message_id::Id::new(message).unwrap(),
            call_id: "call_incident".into(),
        },
    ))
}

fn destructive(session: &SessionId, source: Option<guardrail::Source>) -> GuardrailInput {
    GuardrailInput {
        session_id: session.clone(),
        action: "shell".into(),
        resources: vec!["git reset --hard HEAD".into()],
        metadata: None,
        skip_review: false,
        holder: None,
        source,
    }
}

async fn escalated_and_rejected(harness: &Harness) -> (i64, i64) {
    harness.store.submit(|_| Ok(())).unwrap().await.unwrap();
    let report = ycoding_core::model_incident::Service::new(harness.store.client())
        .report(ycoding_core::model_incident::ReportInput {
            group: ycoding_schema::model_incident::Group("model".into()),
            from: None,
            to: None,
            offset: None,
            limit: None,
        })
        .await
        .unwrap();
    report
        .rows
        .iter()
        .fold((0, 0), |(escalated, rejected), row| {
            (
                escalated + row.escalated.get(),
                rejected + row.rejected.get(),
            )
        })
}

fn guarded_modes(guardrails: DecisionMode) -> [DecisionMode; 3] {
    [DecisionMode::Manual, guardrails, DecisionMode::Manual]
}

#[compio::test]
async fn a_review_passed_on_to_the_user_counts_one_escalation_and_a_later_rejection_too() {
    let harness = Harness::new(vec![grade_reply(0.91, 0.09), grade_reply(0.3, 0.7)], true).await;

    let auto = harness.session(
        "ses_inc_auto",
        None,
        guarded_modes(DecisionMode::Auto),
        false,
        None,
    );
    let source = assistant_call(&harness, &auto, "msg_inc_auto");
    let admission = harness
        .guardrails
        .assert(destructive(&auto, source))
        .unwrap();
    assert!(admission.request.is_none());
    admission.reservation.unwrap().release();
    assert_eq!(escalated_and_rejected(&harness).await, (0, 0));

    let reviewed = harness.session(
        "ses_inc_reviewed",
        None,
        guarded_modes(DecisionMode::ApproveForMe),
        false,
        None,
    );
    let source = assistant_call(&harness, &reviewed, "msg_inc_reviewed");
    let approved = harness
        .guardrails
        .assert(destructive(&reviewed, source.clone()))
        .unwrap();
    ycoding_core::exec::timeout(BOUND, approved.wait.unwrap())
        .await
        .unwrap()
        .unwrap()
        .expect("the reviewer approves")
        .release();
    assert_eq!(escalated_and_rejected(&harness).await, (0, 0));

    let passed_on = harness
        .guardrails
        .assert(destructive(&reviewed, source))
        .unwrap();
    until(|| {
        !harness
            .guardrails
            .for_session(&reviewed)
            .unwrap()
            .is_empty()
    })
    .await;
    assert_eq!(escalated_and_rejected(&harness).await, (1, 0));
    let id = passed_on.request.as_ref().unwrap().id.clone();
    harness.guardrails.retry_request(&reviewed, &id).unwrap();
    assert_eq!(escalated_and_rejected(&harness).await, (1, 0));
    harness
        .guardrails
        .reply(&reviewed, &id, guardrail::Reply::Reject)
        .unwrap();
    assert!(passed_on.wait.unwrap().await.unwrap().is_err());
    assert_eq!(escalated_and_rejected(&harness).await, (1, 1));
}

#[compio::test]
async fn a_manual_ask_counts_one_escalation_and_moving_it_to_review_adds_none() {
    let harness = Harness::new(vec![], true).await;

    let manual = harness.session(
        "ses_inc_manual",
        None,
        guarded_modes(DecisionMode::Manual),
        false,
        None,
    );
    let source = assistant_call(&harness, &manual, "msg_inc_manual");
    let asked = harness
        .guardrails
        .assert(destructive(&manual, source.clone()))
        .unwrap();
    assert_eq!(escalated_and_rejected(&harness).await, (1, 0));
    harness.set_modes(&manual, guarded_modes(DecisionMode::Manual), true);
    assert_eq!(harness.guardrails.defer_pending(&manual).await.unwrap(), 1);
    assert!(matches!(
        asked.wait.unwrap().await.unwrap(),
        Err(GuardrailError::Deferred { .. })
    ));
    assert_eq!(escalated_and_rejected(&harness).await, (1, 0));

    let straight = harness
        .guardrails
        .assert(destructive(&manual, source))
        .unwrap();
    assert!(matches!(
        ycoding_core::exec::timeout(BOUND, straight.wait.unwrap())
            .await
            .unwrap()
            .unwrap(),
        Err(GuardrailError::Deferred { .. })
    ));
    assert_eq!(escalated_and_rejected(&harness).await, (2, 0));
}
