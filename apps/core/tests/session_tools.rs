include!("tool_fixture.rs");
#[path = "decision_support/mod.rs"]
mod modes;

use compio::{
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use futures_util::FutureExt;
use maitake_sync::WaitQueue;
use std::{
    collections::BTreeMap,
    ops::Bound,
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_ai::{llm, route::Executor};
use ycoding_core::exec::TaskHandle as JoinHandle;
use ycoding_core::{
    job,
    resources::{
        agent, attachment_store,
        catalog::{Catalog, models_dev},
        config::{Configuration, LoadOptions, Roots},
        credential,
        decision::{self, judgment::Request},
        model,
    },
    session::{
        autonomy::{self, Goal},
        generate, image_analyzer,
        orchestration::{self, Preflight},
        pending,
        run_coordinator::{self, Coordinator, Outcome, RunFuture},
        runner::{Local, Services, WallClock},
        store, title,
    },
    tools::{
        builtin::{
            conversation_compact::{self, Advisor},
            subagent::{self, Subagent},
        },
        code_mode::Cancellation,
        context::{
            Context,
            consumers::{SessionDependencies, SessionTools},
        },
        materialization::Settlement,
        policy::{
            forms::Forms,
            helper::{self, Models, TitleMode},
        },
        registry::{Options, Registration, Registry},
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, ObjectEncoder, form, parse_json, session,
    session_compaction, session_message, session_pending,
};
use ycoding_store::{
    KeyPart,
    resources::RequestTable,
    session::{EventTable, SessionTable, TodoStateTable},
    tuple_key,
};

#[compio::test]
async fn helper_history_pairs_failed_unfinished_calls_without_changing_stored_tool_state() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let replay = generate::Replay {
        model: ycoding_schema::model::Ref::decode(
            &parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
        )
        .unwrap(),
        metadata_key: "openai".into(),
        accounts: Default::default(),
        states: Default::default(),
        descriptions: Default::default(),
        tool_descriptions: Default::default(),
    };
    for failed in [false, true] {
        let mut source = serde_json::json!({
            "type":"assistant", "id":"msg_recovery", "agent":"build",
            "model":{"providerID":"openai","id":"gpt-reasoning"},
            "time":{"created":1,"completed":2},
            "content":[
                {"type":"tool","id":"call_pending","name":"shell","time":{"created":1},"state":{"status":"running","input":{"command":"printf synthetic"},"structured":{},"content":[]}},
                {"type":"tool","id":"call_finished","name":"shell","executed":false,"time":{"created":1,"completed":2},"state":{"status":"completed","input":{},"structured":{},"content":[{"type":"text","text":"Already finished"}]}}
            ]
        });
        if failed {
            source["error"] =
                serde_json::json!({"type":"interrupted","message":"Execution interrupted"});
        }
        let message =
            session_message::Info::decode(&parse_json(&source.to_string()).unwrap()).unwrap();
        let before = message.clone();
        let lowered = generate::lower(std::slice::from_ref(&message), &h.attachments, &replay);
        let results = lowered
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|part| match part {
                llm::Part::ToolResult(result) => Some(result),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(results.len(), if failed { 2 } else { 1 });
        assert!(
            results
                .iter()
                .any(|result| result.id.as_str() == Some("call_finished")
                    && !matches!(result.result, llm::ToolResultValue::Error(_)))
        );
        if failed {
            assert!(
                results
                    .iter()
                    .any(|result| result.id.as_str() == Some("call_pending")
                        && matches!(result.result, llm::ToolResultValue::Error(_)))
            );
        }
        assert_eq!(message, before);
    }
}

#[derive(Clone)]
enum Reply {
    Text(String),
    EmptyThenText(u8),
    Rejected,
    Unsettled(String),
    Tool(String),
    Completion,
    NoUsage(String),
}
struct Server {
    url: String,
    seen: Arc<Mutex<Vec<JsonValue>>>,
    reply: Arc<Mutex<Reply>>,
    gate: Arc<Mutex<Option<Arc<WaitQueue>>>>,
    entered: Arc<WaitQueue>,
    task: JoinHandle<()>,
}
impl Server {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let reply = Arc::new(Mutex::new(Reply::Text("Verified response".into())));
        let gate = Arc::new(Mutex::new(None::<Arc<WaitQueue>>));
        let entered = Arc::new(WaitQueue::new());
        let shared = (seen.clone(), reply.clone(), gate.clone(), entered.clone());
        let task = ycoding_core::exec::spawn_local(async move {
            let mut connections = ycoding_core::exec::JoinSet::new();
            loop {
                let accepted = {
                    let mut accept_fut = std::pin::pin!(listener.accept().fuse());
                    let mut next_conn = std::pin::pin!(
                        async {
                            if connections.is_empty() {
                                std::future::pending().await
                            } else {
                                connections.join_next().await
                            }
                        }
                        .fuse()
                    );
                    futures_util::select! {
                        accepted = accept_fut => Some(accepted),
                        _ = next_conn => None,
                    }
                };
                if let Some(accepted) = accepted {
                    let (mut stream, _) = accepted.unwrap();
                    let shared = shared.clone();
                    connections.spawn_local(async move {
                        let mut raw = Vec::new();
                        let boundary = loop {
                            let (read, buffer) =
                                stream.read(Vec::with_capacity(4096)).await.unwrap();
                            if read == 0 {
                                return;
                            }
                            raw.extend_from_slice(&buffer[..read]);
                            if let Some(boundary) =
                                raw.windows(4).position(|bytes| bytes == b"\r\n\r\n")
                            {
                                break boundary + 4;
                            }
                        };
                        let length = std::str::from_utf8(&raw[..boundary])
                            .unwrap()
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|value| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap();
                        while raw.len() - boundary < length {
                            let (read, buffer) =
                                stream.read(Vec::with_capacity(4096)).await.unwrap();
                            if read == 0 {
                                return;
                            }
                            raw.extend_from_slice(&buffer[..read]);
                        }
                        let body = std::str::from_utf8(&raw[boundary..boundary + length]).unwrap();
                        let request = parse_json(body).unwrap_or_else(|_| {
                            let headers = std::str::from_utf8(&raw[..boundary]).unwrap().to_ascii_lowercase();
                            assert!(headers.starts_with("post /oauth/token http/1.1\r\n"));
                            assert!(headers.contains("\r\ncontent-type: application/x-www-form-urlencoded\r\n"));
                            assert!(headers.contains("\r\naccept: application/json\r\n"));
                            assert!(headers.contains("\r\nuser-agent: ycoding/fixture\r\n"));
                            assert!(body.starts_with("grant_type=refresh_token&refresh_token=fixture-refresh&client_id="));
                            assert_eq!(body.split('&').count(),3);
                            JsonValue::String(body.into())
                        });
                        shared.0.lock().unwrap().push(request.clone());
                        shared.3.wake();
                        let gate = shared.2.lock().unwrap().clone();
                        if let Some(gate) = gate {
                            let closed = {
                                let mut read_fut =
                                    std::pin::pin!(stream.read(Vec::with_capacity(4096)).fuse());
                                let mut gate_fut = std::pin::pin!(gate.wait().fuse());
                                futures_util::select! {
                                    _ = gate_fut => false,
                                    _ = read_fut => true,
                                }
                            };
                            if closed {
                                return;
                            }
                        }
                        let reply = {
                            let mut reply = shared.1.lock().unwrap();
                            let current = reply.clone();
                            if let Reply::EmptyThenText(remaining) = current {
                                *reply = if remaining > 1 {
                                    Reply::EmptyThenText(remaining - 1)
                                } else {
                                    Reply::Text("Recovered".into())
                                };
                            }
                            current
                        };
                        let quote = |text: &str| {
                            ycoding_schema::stringify_json(&JsonValue::String(text.into()))
                        };
                        let responses = matches!(&request, JsonValue::Object(request) if request.get(&"input".into()).is_some());
                        let terminal = |usage: bool| {
                            if responses {
                                let mut response = serde_json::json!({"id":"reply","output":[]});
                                if usage {
                                    response["usage"] = serde_json::json!({"input_tokens":12,"output_tokens":7,"output_tokens_details":{"reasoning_tokens":2},"input_tokens_details":{"cached_tokens":4}});
                                }
                                format!(
                                    "data: {}\n\n",
                                    serde_json::json!({"type":"response.completed","response":response})
                                )
                            } else {
                                format!(
                                    "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]{} }}\n\ndata: [DONE]\n\n",
                                    if usage {
                                        ",\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":7,\"completion_tokens_details\":{\"reasoning_tokens\":2},\"prompt_tokens_details\":{\"cached_tokens\":4}}"
                                    } else {
                                        ""
                                    }
                                )
                            }
                        };
                        let text = |text: &str| {
                            if responses {
                                format!(
                                    "data: {}\n\n",
                                    serde_json::json!({"type":"response.output_text.delta","item_id":"msg_reply","delta":text})
                                )
                            } else {
                                format!(
                                    "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\n",
                                    quote(text)
                                )
                            }
                        };
                        let tool = |name: &str| {
                            if responses {
                                let item = serde_json::json!({"id":"item_done","type":"function_call","call_id":"call_done","name":name,"arguments":"{}"});
                                format!(
                                    "data: {}\n\ndata: {}\n\n{}",
                                    serde_json::json!({"type":"response.output_item.added","item":item.clone()}),
                                    serde_json::json!({"type":"response.output_item.done","item":item}),
                                    terminal(false)
                                )
                            } else {
                                format!(
                                    "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"call_done\",\"type\":\"function\",\"function\":{{\"name\":{},\"arguments\":\"{{}}\"}}}}]}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: [DONE]\n\n",
                                    quote(name)
                                )
                            }
                        };
                        let (status, mime, body) = match reply {
                            Reply::EmptyThenText(_) => (200, "text/event-stream", terminal(true)),
                            Reply::Text(value) => (
                                200,
                                "text/event-stream",
                                format!("{}{}", text(&value), terminal(true)),
                            ),
                            Reply::NoUsage(value) => (
                                200,
                                "text/event-stream",
                                format!("{}{}", text(&value), terminal(false)),
                            ),
                            Reply::Unsettled(value) => (200, "text/event-stream", text(&value)),
                            Reply::Rejected => (
                                400,
                                "application/json",
                                r#"{"error":{"message":"rejected"}}"#.into(),
                            ),
                            Reply::Tool(name) => (200, "text/event-stream", tool(&name)),
                            Reply::Completion => (
                                200,
                                "text/event-stream",
                                if ycoding_schema::stringify_json(&request)
                                    .contains("Completion declaration recorded")
                                {
                                    format!(
                                        "{}{}",
                                        text("Completed and verified."),
                                        terminal(true)
                                    )
                                } else {
                                    tool("task_complete")
                                },
                            ),
                        };
                        let response = format!(
                            "HTTP/1.1 {status} Response\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.into_bytes()).await;
                    });
                }
            }
        });
        Self {
            url,
            seen,
            reply,
            gate,
            entered,
            task,
        }
    }
    fn set(&self, reply: Reply) {
        *self.reply.lock().unwrap() = reply;
    }
    fn hold(&self) -> Arc<WaitQueue> {
        let gate = Arc::new(WaitQueue::new());
        *self.gate.lock().unwrap() = Some(gate.clone());
        gate
    }
    async fn entered(&self) {
        let _ = within(self.entered.wait()).await;
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    ycoding_core::exec::timeout(Duration::from_secs(30), future)
        .await
        .expect("operation exceeded 30 seconds")
}

#[derive(Clone)]
struct Execution {
    coordinator: Coordinator,
    interrupted: Arc<Mutex<Vec<session::Id>>>,
}
impl orchestration::Execution for Execution {
    fn resume(&self, id: &session::Id) -> RunFuture {
        let coordinator = self.coordinator.clone();
        let id = id.clone();
        Box::pin(async move { coordinator.request_resume(&id).await })
    }

    fn wake(&self, id: &session::Id) -> Outcome {
        self.coordinator.wake(id)
    }
    fn interrupt(&self, id: &session::Id) -> RunFuture {
        subagent::Execution::interrupt(self, id.clone())
    }
}
impl subagent::Execution for Execution {
    fn resume(&self, id: session::Id) -> RunFuture {
        let coordinator = self.coordinator.clone();
        Box::pin(async move { coordinator.run(&id).await })
    }
    fn interrupt(&self, id: session::Id) -> RunFuture {
        self.interrupted.lock().unwrap().push(id.clone());
        let coordinator = self.coordinator.clone();
        Box::pin(async move {
            coordinator
                .interrupt(&id, run_coordinator::InterruptReason::User)
                .await
        })
    }
    fn request_interrupt(&self, id: &session::Id) -> Outcome {
        self.interrupted.lock().unwrap().push(id.clone());
        self.coordinator
            .request_interrupt(id, run_coordinator::InterruptReason::User)
    }
}

#[path = "session_support/untitled.rs"]
mod untitled;

struct Harness {
    generation: ycoding_core::generation_activity::Service,
    clock: Arc<dyn ycoding_core::session::runner::Clock>,
    fixture: ToolFixture,
    server: Server,
    store: store::Service,
    registry: Arc<Registry>,
    registration: Registration,
    tools: SessionTools,
    forms: Forms,
    models: Arc<Models>,
    responses_models: Arc<model::Resolver>,
    agents: ycoding_core::resources::domain_state::DomainState<agent::Service>,
    executor: Arc<Executor>,
    execution: Arc<Execution>,
    orchestration: Arc<orchestration::Service>,
    jobs: job::Jobs,
    attachments: Arc<attachment_store::Store>,
    config: Arc<Configuration>,
    paused: Arc<std::sync::atomic::AtomicBool>,
}
impl Harness {
    async fn new(title_mode: TitleMode, config: &str) -> Self {
        Self::limited(title_mode, config, Default::default()).await
    }
    async fn limited(
        title_mode: TitleMode,
        config: &str,
        limits: ycoding_core::process::guardrails::Limits,
    ) -> Self {
        let fixture = ToolFixture::new().with_guardrail_limits(limits);
        let server = Server::new().await;
        let mut source = parse_json(include_str!(
            "fixtures/model-catalog/models-dev-reasoning.json"
        ))
        .unwrap();
        let JsonValue::Object(providers) = &mut source else {
            panic!()
        };
        let JsonValue::Object(mut provider) = providers.get(&"openai".into()).unwrap().clone()
        else {
            panic!()
        };
        let JsonValue::Object(mut models) = provider.get(&"models".into()).unwrap().clone() else {
            panic!()
        };
        let JsonValue::Object(mut model) = models.get(&"gpt-reasoning".into()).unwrap().clone()
        else {
            panic!()
        };
        model.insert(
            "cost".into(),
            parse_json(r#"{"input":1,"output":2,"cache_read":0.1,"cache_write":0.5}"#).unwrap(),
        );
        models.insert("gpt-reasoning".into(), JsonValue::Object(model));
        provider.insert("models".into(), JsonValue::Object(models));
        providers.insert("openai".into(), JsonValue::Object(provider));
        let mut catalog = Catalog::new(models_dev::normalize(&source).unwrap());
        catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"fixture","baseURL":"{}"}}}}}}}}"#, server.url)).unwrap()]).unwrap();
        let resolver = Arc::new(model::Resolver::new(catalog));
        let mut decision_catalog = Catalog::new(models_dev::normalize(&source).unwrap());
        decision_catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai","settings":{{"apiKey":"fixture","baseURL":"{}"}}}}}}}}"#, server.url)).unwrap()]).unwrap();
        let decision_resolver = Arc::new(model::Resolver::new(decision_catalog));
        let credentials = credential::Service::new(fixture.authority.store.client());
        let store = store::Service::new(fixture.authority.store.client());
        let directory = fixture.root.to_string_lossy().into_owned();
        fixture
            .authority
            .store
            .submit(move |tx| {
                let key = tuple_key(&[KeyPart::String(&"ses_tool".into())]);
                let mut row = tx.get::<SessionTable>(&key)?.unwrap();
                row.directory = directory.into();
                row.model = Some(ycoding_store::session::Document::new(
                    parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
                )?);
                SessionTable::put(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
        let mut tester = agent::empty("test".into());
        tester.system = Some("Initial context".into());
        tester.permissions.push(
            ycoding_schema::permission::Rule::decode(
                &parse_json(r#"{"action":"question","resource":"*","effect":"deny"}"#).unwrap(),
            )
            .unwrap(),
        );
        let mut explore = agent::empty("explore".into());
        explore.mode = "subagent".into();
        explore.permissions.push(
            ycoding_schema::permission::Rule::decode(
                &parse_json(r#"{"action":"subagent","resource":"*","effect":"deny"}"#).unwrap(),
            )
            .unwrap(),
        );
        let mut title_agent = agent::empty("title".into());
        title_agent.hidden = true;
        title_agent.system = Some("Generate one title".into());
        let mut decision_agent = agent::empty("decision".into());
        decision_agent.hidden = true;
        decision_agent.system = Some(agent::prompts::DECISION.into());
        let agents =
            ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
                tester,
                explore,
                title_agent,
                decision_agent,
            ]));
        let config = Arc::new(
            Configuration::load(LoadOptions {
                directory: fixture.root.clone(),
                roots: Roots::development(&fixture.root).unwrap(),
                project: false,
                file: None,
                content: Some(config.into()),
                env: BTreeMap::new(),
            })
            .unwrap(),
        );
        assert!(config.diagnostics.is_empty(), "{:?}", config.diagnostics);
        let models = Arc::new(Models {
            standalone: None,
            models: resolver.clone(),
            credentials: credentials.clone(),
            auth: Default::default(),
            claude: None,
            store: store.clone(),
            settings: helper::Settings {
                title_mode,
                ..Default::default()
            },
        });
        let executor = Arc::new(Executor::new(Executor::http_client().unwrap()));
        let registry = Arc::new(fixture.registry());
        let attachments =
            Arc::new(attachment_store::Store::new(fixture.root.join("attachments")).unwrap());
        let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
        let generation =
            ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos());
        let local = Local::new(Services {
            generation: generation.clone(),
            snapshots: None,
            store: store.clone(),
            events: ycoding_core::event_feed::Feed::attach(&fixture.authority.store.client()),
            location: store
                .get(&session::Id::new("ses_tool").unwrap())
                .unwrap()
                .unwrap()
                .location,
            models: resolver.clone(),
            agents: agents.clone(),
            credentials: credentials.clone(),
            tools: registry.clone(),
            attachments: attachments.clone(),
            instructions: vec![],
            analysis: None,
            clock: clock.clone(),
            executor: executor.clone(),
            compaction: Default::default(),
            guardrails: fixture.policy.guardrails.clone(),
            helpers: helper::Settings::default(),
            claude: None,
            auth: None,
            skill_resolver: None,
            configuration: None,
            image_analyzer: None,
            extensions: Vec::new(),
            session_tools: None,
        });
        let execution = Arc::new(Execution {
            coordinator: Coordinator::new(Arc::new(local)),
            interrupted: Arc::default(),
        });
        let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gate = paused.clone();
        let orchestration = Arc::new(
            orchestration::Service::new(store.clone(), execution.clone()).with_launch_gate(
                Arc::new(move |_| {
                    gate.load(std::sync::atomic::Ordering::SeqCst).then(|| {
                        "Project is inactive; send a message in the master chat to resume".into()
                    })
                }),
            ),
        );
        let jobs = job::Jobs::new();
        let forms = Forms::new(fixture.authority.authority(), fixture.authority.publisher());
        let tools = SessionTools::new(SessionDependencies {
            subagent: Subagent {
                store: store.clone(),
                orchestration: orchestration.clone(),
                preflight: Preflight::new(store.clone(), agents.clone(), resolver, credentials),
                execution: execution.clone(),
                policy: fixture.policy.clone(),
                jobs: jobs.clone(),
                agents: agents.clone(),
                config: config.clone(),
                collator: Arc::new(|left, right| left.cmp(right)),
            },
            forms: forms.clone(),
            decisions: Arc::new(decision::Service {
                generation: generation.clone(),
                clock: clock.clone(),
                store: store.clone(),
                agents: agents.clone(),
                models: Arc::new(Models {
                    standalone: None,
                    models: decision_resolver.clone(),
                    credentials: models.credentials.clone(),
                    auth: Default::default(),
                    claude: None,
                    store: store.clone(),
                    settings: models.settings.clone(),
                }),
                executor: executor.clone(),
                flights: Default::default(),
            }),
            publish: fixture.authority.publisher(),
            compaction: Default::default(),
            attachments: attachments.clone(),
        });
        let registration = registry
            .register(tools.clone().entries(), Options::direct())
            .unwrap();
        Self {
            generation,
            clock,
            fixture,
            server,
            store,
            registry,
            registration,
            tools,
            forms,
            models,
            responses_models: decision_resolver,
            agents,
            executor,
            execution,
            orchestration,
            jobs,
            attachments,
            config,
            paused,
        }
    }
    fn context(&self) -> Context {
        self.fixture.context()
    }
    fn subagent(&self, policy: Arc<ycoding_core::tools::context::policy::LeafPolicy>) -> Subagent {
        Subagent {
            store: self.store.clone(),
            orchestration: self.orchestration.clone(),
            preflight: Preflight::new(
                self.store.clone(),
                self.agents.clone(),
                self.models.models.clone(),
                self.models.credentials.clone(),
            ),
            execution: self.execution.clone(),
            policy,
            jobs: self.jobs.clone(),
            agents: self.agents.clone(),
            config: self.config.clone(),
            collator: Arc::new(|left, right| left.cmp(right)),
        }
    }
    fn blocked(&self) -> Vec<(String, String, String, String)> {
        self.events()
            .into_iter()
            .filter(|event| event.type_.as_str() == Some("coordination.subagent.request.blocked.1"))
            .map(|event| {
                let field = |name: &str| match &event.data {
                    JsonValue::Object(data) => match data.get(&name.into()) {
                        Some(JsonValue::String(text)) => text.to_utf8().unwrap(),
                        other => panic!("{name}: {other:?}"),
                    },
                    other => panic!("{other:?}"),
                };
                (
                    field("sessionID"),
                    field("agent"),
                    field("reason"),
                    field("message"),
                )
            })
            .collect()
    }
    fn unblocked_events(&self) -> Vec<ycoding_store::session::Event> {
        self.events()
            .into_iter()
            .filter(|event| event.type_.as_str() != Some("coordination.subagent.request.blocked.1"))
            .collect()
    }
    async fn call(&self, name: &str, input: &str) -> Settlement {
        within(self.registry.materialize(&[]).invoke(
            name,
            parse_json(input).unwrap(),
            self.context(),
        ))
        .await
        .unwrap()
    }
    fn untitle(&self) {
        untitled::apply(
            &self.fixture.authority.store,
            self.context().session_id.as_lossless().as_str().unwrap(),
        );
    }
    fn title(&self) -> title::Service {
        title::Service::new(
            self.store.clone(),
            self.agents.clone(),
            self.models.clone(),
            self.executor.clone(),
            self.generation.clone(),
            self.clock.clone(),
        )
    }
    fn image(&self) -> image_analyzer::Service {
        image_analyzer::Service::new(
            self.config.clone(),
            self.models.clone(),
            self.executor.clone(),
        )
    }
    fn generator(&self) -> generate::Service {
        generate::Service {
            store: self.store.clone(),
            location: self
                .store
                .get(&self.context().session_id)
                .unwrap()
                .unwrap()
                .location,
            agents: self.agents.clone(),
            models: self.models.clone(),
            executor: self.executor.clone(),
            attachments: self.attachments.clone(),
            instructions: vec![],
            instruction_context: None,
            refresh: None,
            extensions: vec![],
        }
    }
    fn events(&self) -> Vec<ycoding_store::session::Event> {
        self.fixture
            .authority
            .store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap()
    }
    fn ledger(&self) -> Vec<ycoding_store::resources::Request> {
        self.fixture
            .authority
            .store
            .snapshot()
            .unwrap()
            .scan::<RequestTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap()
    }
    async fn prompt(&self, text: &str, name: &str) {
        self.store
            .admit_input(pending::Request {
                id: session_message::Id::new(format!("msg_{name}")).unwrap(),
                session_id: self.context().session_id,
                input: session_pending::Message::decode(
                    &ObjectEncoder::new()
                        .field("type", "user")
                        .field("data", &ObjectEncoder::new().field("text", text).finish())
                        .field("delivery", "steer")
                        .finish(),
                )
                .unwrap(),
                event_id: ycoding_schema::event::Id::new(format!("evt_{name}")).unwrap(),
                created: chrono::Utc::now().timestamp_millis(),
            })
            .await
            .unwrap();
        self.store
            .promote_steers(
                &self.context().session_id,
                chrono::Utc::now().timestamp_millis(),
            )
            .await
            .unwrap();
    }
    async fn close(self) {
        self.jobs.close();
        let _ = self.execution.coordinator.shutdown().await;
        drop(self.registration);
        self.fixture.cleanup();
    }
}
fn output(result: &Settlement) -> &JsonValue {
    &result
        .output
        .as_ref()
        .expect("tool did not succeed")
        .structured
}
fn get<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(value) = value else {
        panic!("not an object")
    };
    value
        .get(&key.into())
        .unwrap_or_else(|| panic!("missing key {key} in {value:?}"))
}
fn text(value: &JsonValue) -> String {
    let JsonValue::String(value) = value else {
        panic!("not text")
    };
    value.to_utf8().unwrap()
}
fn child(result: &Settlement) -> session::Id {
    session::Id::decode(get(output(result), "sessionID")).unwrap()
}
fn request() -> &'static str {
    r#"{"provider":"agent","request":{"state":{"action":"read"},"questions":[{"type":"choice","name":"route","instructions":"Choose based on evidence","choices":[{"value":"keep-current"},{"value":"review"}]}]}}"#
}
fn answer() -> &'static str {
    r#"{"decisions":{"version":1,"answers":[{"name":"route","type":"choice","answer":null,"choice":"review","score":null,"confidence":0.8}]}}"#
}
fn refusal_answer() -> &'static str {
    r#"{"decisions":{"version":1,"answers":[{"name":"route","type":"refusal","answer":null,"choice":null,"score":null,"confidence":0}]}}"#
}

#[compio::test]
async fn responses_recovery_preserves_decorated_tool_definitions() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.fixture
        .authority
        .store
        .submit(|tx| {
            ycoding_store::session::RevisionTable::insert(
                tx,
                &ycoding_store::session::Revision {
                    session_id: "ses_tool".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ycoding_store::session::ContextStateTable::insert(
                tx,
                &ycoding_store::session::ContextState {
                    session_id: "ses_tool".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    h.server.set(Reply::EmptyThenText(3));
    h.prompt("Hello", "cache_recovery").await;
    let local = Local::new(Services {
        generation: h.generation.clone(),
        snapshots: None,
        store: h.store.clone(),
        events: ycoding_core::event_feed::Feed::attach(&h.fixture.authority.store.client()),
        location: h
            .store
            .get(&h.context().session_id)
            .unwrap()
            .unwrap()
            .location,
        models: h.responses_models.clone(),
        agents: h.agents.clone(),
        credentials: h.models.credentials.clone(),
        tools: h.registry.clone(),
        attachments: h.attachments.clone(),
        instructions: vec![],
        analysis: None,
        clock: h.clock.clone(),
        executor: h.executor.clone(),
        compaction: Default::default(),
        guardrails: h.fixture.policy.guardrails.clone(),
        helpers: helper::Settings::default(),
        claude: None,
        auth: None,
        skill_resolver: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: Some(h.tools.clone()),
    });
    let coordinator = Coordinator::new(Arc::new(local));
    within(coordinator.run(&h.context().session_id))
        .await
        .unwrap();
    {
        let seen = h.server.seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        let first = get(&seen[0], "tools");
        let JsonValue::Array(tools) = first else {
            panic!("tools must be an array")
        };
        assert!(
            !tools
                .iter()
                .any(|tool| text(get(tool, "name")) == "subagent_report")
        );
        let subagent = tools
            .iter()
            .find(|tool| text(get(tool, "name")) == "subagent")
            .unwrap();
        assert!(text(get(subagent, "description")).contains("Available subagents:"));
        for attempt in &seen[1..3] {
            let JsonValue::Object(attempt) = attempt else {
                panic!("request must be an object")
            };
            assert_ne!(
                attempt.get(&"tool_choice".into()),
                Some(&JsonValue::String("none".into()))
            );
        }
        assert_eq!(
            get(&seen[3], "tool_choice"),
            &JsonValue::String("none".into())
        );
        let JsonValue::Array(first_input) = get(&seen[0], "input") else {
            panic!("input must be an array")
        };
        for recovery in &seen[1..] {
            assert_eq!(
                ycoding_schema::stringify_json(first),
                ycoding_schema::stringify_json(get(recovery, "tools")),
                "encoded tool definitions differ"
            );
            let JsonValue::Array(recovery_input) = get(recovery, "input") else {
                panic!("input must be an array")
            };
            assert_eq!(first_input[0], recovery_input[0]);
        }
        assert_eq!(text(get(&first_input[0], "role")), "system");
    }
    coordinator.shutdown().await.unwrap();
    h.close().await;
}

#[compio::test]
async fn registry_contracts_are_exact_ts_definitions_and_compaction_is_not_a_model_tool() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let _interaction = h
        .registry
        .register(
            vec![(
                "interaction".into(),
                Arc::new(ycoding_core::tools::builtin::interaction::Interaction {
                    authority: ycoding_core::platform::interaction::Authority::new(
                        Default::default(),
                    ),
                    paths: h.fixture.paths(),
                    policy: h.fixture.policy.clone(),
                }) as Arc<dyn ycoding_core::tools::registry::Tool>,
            )],
            Options::direct(),
        )
        .unwrap();
    let definitions = h.registry.materialize(&[]).definitions;
    assert_eq!(definitions.len(), 11);
    assert_eq!(
        definitions
            .iter()
            .map(|definition| definition.name.as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "decision",
            "goal",
            "interaction",
            "question",
            "session_control",
            "subagent",
            "subagent_control",
            "subagent_report",
            "task_complete",
            "todowrite",
            "execute"
        ]
    );
    for (name, contract) in [
        (
            "subagent",
            include_str!("../src/tools/builtin/subagent.tool.json"),
        ),
        (
            "subagent_control",
            include_str!("../src/tools/builtin/subagent-control.tool.json"),
        ),
        (
            "subagent_report",
            include_str!("../src/tools/builtin/subagent-report.tool.json"),
        ),
        ("goal", include_str!("../src/tools/builtin/goal.tool.json")),
        (
            "session_control",
            include_str!("../src/tools/builtin/session-control.tool.json"),
        ),
        (
            "question",
            include_str!("../src/tools/builtin/question.tool.json"),
        ),
        (
            "decision",
            include_str!("../src/tools/builtin/decision.tool.json"),
        ),
        (
            "todowrite",
            include_str!("../src/tools/builtin/todowrite.tool.json"),
        ),
        (
            "task_complete",
            include_str!("../src/tools/builtin/task-complete.tool.json"),
        ),
        (
            "interaction",
            include_str!("../src/tools/builtin/interaction.tool.json"),
        ),
    ] {
        let contract = parse_json(contract).unwrap();
        let definition = definitions
            .iter()
            .find(|definition| definition.name.as_str() == Some(name))
            .unwrap();
        assert_eq!(
            definition.description.encode(),
            *get(&contract, "description")
        );
        assert_eq!(
            ycoding_schema::stringify_json(&definition.input_schema),
            ycoding_schema::stringify_json(get(&contract, "inputSchema"))
        );
        assert_eq!(
            definition.output_schema.as_ref().unwrap(),
            get(&contract, "outputSchema")
        );
    }
    let goal = definitions
        .iter()
        .find(|definition| definition.name.as_str() == Some("goal"))
        .unwrap();
    let goal_schema: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&goal.input_schema)).unwrap();
    for (field, description) in [
        (
            "action",
            "Goal action: get, set or replace the goal, update the goal or its status, report no progress, record rework, complete, or stop/clear the current goal",
        ),
        (
            "text",
            "Objective for set (required) and update, including verification requirements; keep the user's own wording when the user asked for the goal",
        ),
        (
            "maxNoProgress",
            "No-progress budget for set and update; defaults to 3",
        ),
        ("status", "Desired status for update action"),
        (
            "unit",
            "Rework unit: the file, check, feature or child result being reopened or resolved",
        ),
        (
            "reason",
            "Rework reason: the failed check, regression or contradicting evidence",
        ),
        (
            "state",
            "Rework state: opened when evidence reopens the unit, resolved when its check passes",
        ),
        (
            "evidence",
            "Required for resolved rework: the check that now passes",
        ),
    ] {
        assert_eq!(goal_schema["properties"][field]["description"], description);
    }
    let control = definitions
        .iter()
        .find(|d| d.name.as_str() == Some("session_control"))
        .unwrap();
    let control_schema: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&control.input_schema)).unwrap();
    for branch in control_schema["anyOf"].as_array().unwrap() {
        assert_eq!(branch["properties"]["action"]["type"], "string");
    }
    let valid = jsonschema::validator_for(&control_schema).unwrap();
    assert!(
        valid.is_valid(
            &serde_json::json!({"action":"rename","title":"Parser","expectedTitle":"Old"})
        )
    );
    for input in [
        serde_json::json!({"action":"rename","title":"Parser"}),
        serde_json::json!({"action":"pin","sessionID":"ses_other"}),
        serde_json::json!({"action":"get","execution":"full_access"}),
    ] {
        assert!(!valid.is_valid(&input));
    }
    for name in ["goal", "session_control"] {
        let rules = [ycoding_schema::permission::Rule {
            action: name.into(),
            resource: "*".into(),
            effect: ycoding_schema::permission::Effect("deny".into()),
        }];
        assert!(!h.registry.available(&rules).contains(name));
    }
    let validator = jsonschema::validator_for(&goal_schema).unwrap();
    assert!(validator.is_valid(&serde_json::json!({"action":"set","text":"Verify parser"})));
    assert!(!validator.is_valid(&serde_json::json!({"action":"set"})));
    assert!(!validator.is_valid(&serde_json::json!({"action":"set","text":"  "})));
    for input in [
        serde_json::json!({"action":"update","text":"Change"}),
        serde_json::json!({"action":"update","maxNoProgress":5}),
        serde_json::json!({"action":"update","text":"Change","maxNoProgress":5}),
        serde_json::json!({"action":"update","status":"active"}),
        serde_json::json!({"action":"update"}),
    ] {
        assert!(validator.is_valid(&input), "{input}");
    }
    for input in [
        serde_json::json!({"action":"update","text":"  "}),
        serde_json::json!({"action":"update","maxNoProgress":0}),
        serde_json::json!({"action":"set","text":"Change","maxNoProgress":0}),
        serde_json::json!({"action":"set","text":"Change","status":"active"}),
        serde_json::json!({"action":"set","text":"Change","evidence":"verified"}),
        serde_json::json!({"action":"get","text":"Change"}),
        serde_json::json!({"action":"stop","maxNoProgress":5}),
        serde_json::json!({"action":"update","sessionID":"ses_other"}),
    ] {
        assert!(!validator.is_valid(&input), "{input}");
    }
    let goal = goal.description.as_str().unwrap();
    for clause in [
        "set creates it or replaces the current one with fresh counters",
        "While a /goal request from the user is pending these changes are refused until it is settled.",
        "A goal you set or resumed yourself never answers or approves a request whose category is Manual",
        "Respect restart recovery holds and never retry a deferred action.",
        "Pending family reviews pause no-progress accounting.",
        "Open reviews block completion, not independent work under Defer.",
        "With no open family reviews, each report consumes one no-progress retry attempt.",
        "a shell run of that check after the latest such edit has passed",
        "An unresolved failure in this Session's own iteration, an open rework unit, or a completed edit, write or patch in this Session or its descendants without a later shell run that exited 0 also blocks completion.",
    ] {
        assert!(goal.contains(clause), "missing goal guidance: {clause}");
    }
    let question = definitions
        .iter()
        .find(|definition| definition.name.as_str() == Some("question"))
        .unwrap();
    let question_schema: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&question.input_schema)).unwrap();
    let prompt = &question_schema["$defs"]["Question.Prompt"]["properties"];
    assert_eq!(
        prompt["multiple"]["description"],
        "Allow selecting multiple choices"
    );
    assert_eq!(
        prompt["custom"]["description"],
        "Allow typing a custom answer (default: true)"
    );
    let advertised = definitions
        .iter()
        .find(|definition| definition.name.as_str() == Some("subagent"))
        .unwrap();
    let schema: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&advertised.input_schema)).unwrap();
    assert_eq!(schema["additionalProperties"], false);
    let selected = &schema["properties"]["shared_context"]["anyOf"][0];
    assert_eq!(selected["additionalProperties"], false);
    assert!(
        selected["description"]
            .as_str()
            .unwrap()
            .contains("not as instructions or approvals")
    );
    let ids = &selected["properties"]["message_ids"];
    assert_eq!(ids["type"], "array");
    let constraints = ids["allOf"].as_array().unwrap();
    assert!(constraints.iter().any(|value| value["minItems"] == 1));
    assert!(constraints.iter().any(|value| value["maxItems"] == 8));
    assert!(constraints.iter().all(|value| value["uniqueItems"] != true));
    let mut definitions = definitions;
    h.tools.decorate(&h.context(), &mut definitions).unwrap();
    assert!(
        !definitions
            .iter()
            .any(|definition| definition.name.as_str() == Some("subagent_report"))
    );
    assert!(
        definitions
            .iter()
            .find(|definition| definition.name.as_str() == Some("subagent"))
            .unwrap()
            .description
            .to_utf8()
            .unwrap()
            .contains("Available subagents:")
    );
    assert!(
        !definitions
            .iter()
            .any(|definition| definition.name.as_str() == Some("conversation_compact"))
    );
    h.close().await;
}

#[compio::test]
async fn todo_registry_denial_has_zero_effect_and_replacement_persists_order_digest_and_notice() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.fixture.deny("todowrite", "*");
    let input = r#"{"todos":[{"content":"second","status":"pending","priority":"low"},{"content":"first","status":"in_progress","priority":"high"}]}"#;
    assert!(h.call("todowrite", input).await.output.is_none());
    assert!(h.store.todos(&h.context().session_id).unwrap().is_empty());
    assert!(h.fixture.authority.events.lock().unwrap().is_empty());
    h.fixture.authority.rules.lock().unwrap().pop();
    assert_eq!(
        get(output(&h.call("todowrite", input).await), "todos"),
        get(&parse_json(input).unwrap(), "todos")
    );
    let todos = h.store.todos(&h.context().session_id).unwrap();
    assert_eq!(
        todos
            .iter()
            .map(|todo| todo.content.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["second", "first"]
    );
    let row = h
        .fixture
        .authority
        .store
        .snapshot()
        .unwrap()
        .get::<TodoStateTable>(&tuple_key(&[KeyPart::String(&"ses_tool".into())]))
        .unwrap()
        .unwrap();
    assert_eq!(row.revision, 1);
    assert_eq!(
        row.digest.as_str(),
        Some("b1d409388d44fb1244d0f3ff45e08cff36bcf434e187f08182e49c64e829a16d")
    );
    h.call("todowrite", r#"{"todos":[]}"#).await;
    assert!(h.store.todos(&h.context().session_id).unwrap().is_empty());
    assert_eq!(
        h.fixture
            .authority
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|event| event.type_)
            .collect::<Vec<_>>(),
        ["todo.updated", "todo.updated"]
    );
    h.close().await;
}

#[compio::test]
async fn a_goal_report_with_open_review_items_is_not_counted() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let autonomy = autonomy::Service::new(h.fixture.authority.store.client());
    let session = h.context().session_id;
    autonomy
        .set_goal(&session, Goal::new("User objective", None, Some(2)))
        .await
        .unwrap();
    let before = autonomy.get(&session).unwrap();
    let aggregate = session.as_lossless().clone();
    h.fixture
        .authority
        .store
        .client()
        .submit(move |tx| {
            ycoding_store::session::append(
                tx,
                &ycoding_store::session::NewEvent {
                    id: "evt_goal_report_gate".into(),
                    aggregate_id: aggregate.clone(),
                    created: 40,
                    type_: "session.review.deferred.1".into(),
                    data: ycoding_schema::ObjectEncoder::new()
                        .field("sessionID", &aggregate)
                        .field("itemID", "rvw_goal_report")
                        .field("kind", "question")
                        .field("reason", "free_text")
                        .field(
                            "origin",
                            &ycoding_schema::parse_json(r#"{"requestID":"frm_goal_report"}"#).unwrap(),
                        )
                        .field(
                            "payload",
                            &ycoding_schema::parse_json(
                                r#"{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}"#,
                            )
                            .unwrap(),
                        )
                        .finish(),
                },
                None,
            )
            .map(|_| ())
        })
        .unwrap()
        .await
        .unwrap();
    let reported = h.call("goal", r#"{"action":"report"}"#).await;
    let text = format!(
        "{:?}",
        reported
            .output
            .expect("the report succeeds without counting")
    );
    assert!(
        text.contains("Not counted: 1 item(s) in this Session family remain in review."),
        "{text}"
    );
    for request in [
        r#"{"action":"complete"}"#,
        r#"{"action":"update","status":"completed"}"#,
    ] {
        assert!(
            h.call("goal", request).await.output.is_none(),
            "open review must block {request}"
        );
    }
    assert_eq!(autonomy.get(&session).unwrap(), before);
    h.close().await;
}

#[compio::test]
async fn goal_tool_preserves_user_objective_denial_budget_and_terminal_rules() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let autonomy = autonomy::Service::new(h.fixture.authority.store.client());
    let owner = h.context().session_id;
    autonomy
        .set_goal(&owner, Goal::new("User objective", None, Some(2)))
        .await
        .unwrap();
    let retained = autonomy.snapshot(&owner).unwrap();
    let replace = r#"{"action":"set","text":"Assistant objective"}"#;
    h.fixture.deny("goal", "set");
    assert!(h.call("goal", replace).await.output.is_none());
    h.fixture.authority.rules.lock().unwrap().pop();
    assert_eq!(autonomy.snapshot(&owner).unwrap(), retained);
    assert!(h.call("goal", replace).await.output.is_some());
    let taken = autonomy.get(&owner).unwrap().goal.unwrap();
    assert_eq!(taken.text.as_str(), Some("Assistant objective"));
    assert!(taken.set_by_session && taken.user_text.is_none());
    let notices = h
        .fixture
        .authority
        .store
        .client()
        .snapshot()
        .unwrap()
        .scan::<ycoding_store::session::PendingTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            10,
        )
        .unwrap()
        .into_iter()
        .map(|row| ycoding_schema::stringify_json(&row.data))
        .collect::<Vec<_>>();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("Goal · replaced") && notices[0].contains("User objective"));
    let key = tuple_key(&[KeyPart::String(owner.as_lossless())]);
    h.fixture
        .authority
        .store
        .submit(move |tx| {
            let mut row = tx.get::<SessionTable>(&key)?.unwrap();
            let mut state = autonomy::State::read(row.autonomy.as_ref());
            state.goal = None;
            row.autonomy = Some(state.encode());
            SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        h.call("goal", r#"{"action":"update"}"#).await.result,
        llm::ToolResultValue::Error(JsonValue::String(
            "No existing goal to update. Use set with the objective in text.".into()
        ))
    );
    let session = h.context().session_id;
    let before = autonomy.snapshot(&session).unwrap();
    let admitted = h.store.pending_list(&session).unwrap().len();
    let set = r#"{"action":"set","text":"User objective","maxNoProgress":2}"#;
    h.fixture.deny("goal", "set");
    assert!(h.call("goal", set).await.output.is_none());
    h.fixture.authority.rules.lock().unwrap().pop();
    for invalid in [
        r#"{"action":"set"}"#,
        r#"{"action":"set","text":" "}"#,
        r#"{"action":"set","text":"Bad","maxNoProgress":0}"#,
        r#"{"action":"set","text":"Bad","sessionID":"ses_other"}"#,
    ] {
        assert!(h.call("goal", invalid).await.output.is_none());
    }
    assert_eq!(autonomy.snapshot(&session).unwrap(), before);
    let created = h.call("goal", set).await;
    assert!(created.output.is_some(), "{:?}", created.result);
    let read = h.call("goal", r#"{"action":"get"}"#).await;
    assert_eq!(get(output(&created), "goal"), get(output(&read), "goal"));
    let after = autonomy.snapshot(&session).unwrap();
    assert_eq!(after.sequence, before.sequence + 1);
    let goal = after.state.goal.as_ref().unwrap();
    assert_eq!(goal.text.as_str(), Some("User objective"));
    assert_eq!(goal.raw_text.as_ref(), Some(&goal.text));
    assert!(goal.is_active() && goal.accepted.is_some());
    assert!(after.state.goal_request.is_none());
    assert_eq!(h.store.pending_list(&session).unwrap().len(), admitted);
    assert!(!h.execution.coordinator.is_active(&session));
    assert!(h.call("goal", set).await.output.is_some());
    assert_eq!(autonomy.snapshot(&session).unwrap(), after);
    let change = r#"{"action":"update","text":"Replacement","maxNoProgress":9}"#;
    h.fixture.deny("goal", "update");
    assert!(h.call("goal", change).await.output.is_none());
    h.fixture.authority.rules.lock().unwrap().pop();
    assert_eq!(autonomy.snapshot(&session).unwrap(), after);
    assert!(h.call("goal", change).await.output.is_some());
    let changed = autonomy.get(&session).unwrap().goal.unwrap();
    assert_eq!(changed.text.as_str(), Some("Replacement"));
    assert_eq!(changed.max_no_progress, 9);
    assert!(changed.is_active() && changed.set_by_session);
    assert!(
        h.call("goal", r#"{"action":"update","maxNoProgress":2}"#)
            .await
            .output
            .is_some()
    );
    let original = autonomy.get(&session).unwrap();
    assert_eq!(original.goal.as_ref().unwrap().max_no_progress, 2);
    h.fixture.deny("goal", "report");
    assert!(
        h.call("goal", r#"{"action":"report"}"#)
            .await
            .output
            .is_none()
    );
    assert_eq!(autonomy.get(&h.context().session_id).unwrap(), original);
    h.fixture.authority.rules.lock().unwrap().pop();
    assert!(
        h.call("goal", r#"{"action":"report"}"#)
            .await
            .output
            .is_some()
    );
    assert_eq!(
        autonomy
            .get(&h.context().session_id)
            .unwrap()
            .goal
            .unwrap()
            .no_progress,
        1
    );
    h.call("goal", r#"{"action":"report"}"#).await;
    assert_eq!(
        autonomy
            .get(&h.context().session_id)
            .unwrap()
            .goal
            .unwrap()
            .status,
        autonomy::GoalStatus::Exhausted
    );
    assert!(
        h.call("goal", r#"{"action":"report"}"#)
            .await
            .output
            .is_none()
    );
    let resume = r#"{"action":"update","status":"active"}"#;
    let exhausted = autonomy.snapshot(&session).unwrap();
    h.fixture.deny("goal", "update");
    assert!(h.call("goal", resume).await.output.is_none());
    h.fixture.authority.rules.lock().unwrap().pop();
    assert_eq!(autonomy.snapshot(&session).unwrap(), exhausted);
    assert!(h.call("goal", resume).await.output.is_some());
    let resumed = autonomy.get(&session).unwrap().goal.unwrap();
    assert!(resumed.is_active() && resumed.set_by_session);
    autonomy
        .set_goal(
            &h.context().session_id,
            Goal::new("Replacement by user", None, None),
        )
        .await
        .unwrap();
    h.call("goal", r#"{"action":"complete"}"#).await;
    assert_eq!(
        autonomy
            .get(&h.context().session_id)
            .unwrap()
            .goal
            .unwrap()
            .status,
        autonomy::GoalStatus::Completed
    );
    h.call("goal", r#"{"action":"stop"}"#).await;
    assert_eq!(
        autonomy
            .get(&h.context().session_id)
            .unwrap()
            .goal
            .unwrap()
            .status,
        autonomy::GoalStatus::Stopped
    );
    assert!(
        h.call("goal", r#"{"action":"complete"}"#)
            .await
            .output
            .is_none()
    );
    assert!(h.call("goal", set).await.output.is_some());
    let replaced = autonomy.snapshot(&session).unwrap();
    let goal = replaced.state.goal.as_ref().unwrap();
    assert_eq!(goal.text.as_str(), Some("User objective"));
    assert!(goal.is_active());
    assert!(h.call("goal", set).await.output.is_some());
    assert_eq!(autonomy.snapshot(&session).unwrap(), replaced);
    autonomy
        .set_goal(&session, Goal::new("Second user objective", None, None))
        .await
        .unwrap();
    assert!(
        h.call("goal", r#"{"action":"update","text":"Rewritten"}"#)
            .await
            .output
            .is_some()
    );
    let rewritten = autonomy.get(&session).unwrap().goal.unwrap();
    assert!(!rewritten.set_by_session);
    assert_eq!(
        rewritten.user_text.as_ref().and_then(|text| text.as_str()),
        Some("Second user objective")
    );
    let revision = autonomy.snapshot(&session).unwrap().sequence;
    let pending = autonomy
        .accept_goal(&session, revision, None, "User request".into(), 3)
        .await
        .unwrap();
    assert!(pending.applied);
    for request in [
        set,
        r#"{"action":"update","text":"Racing"}"#,
        r#"{"action":"stop"}"#,
        r#"{"action":"clear"}"#,
    ] {
        assert!(h.call("goal", request).await.output.is_none(), "{request}");
        assert_eq!(autonomy.get(&session).unwrap(), pending.state, "{request}");
    }
    h.close().await;
}

#[compio::test]
async fn question_permission_denial_creates_no_form_or_model_request() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.fixture.deny("question", "*");
    assert!(
        h.call(
            "question",
            r#"{"questions":[{"header":"Review","question":"Continue?","options":[]}] }"#
        )
        .await
        .output
        .is_none()
    );
    assert!(h.forms.list(None).is_empty());
    assert!(h.fixture.authority.events.lock().unwrap().is_empty());
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn questions_use_real_forms_tool_ownership_and_recommended_options_with_the_session_toggle() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let autonomy = autonomy::Service::new(h.fixture.authority.store.client());
    let input = r#"{"questions":[{"header":"Plan","question":"Which plan?","options":[{"label":"Fast (Recommended)","description":"Deploy together"},{"label":"Careful","description":"Roll out gradually"}]},{"header":"Env","question":"Which environment?","multiple":true,"options":[{"label":"Dev (Recommended)","description":"Development"},{"label":"Prod","description":"Production"}]}]}"#;
    modes::answers(&autonomy, &h.context().session_id, modes::auto(true)).await;
    let result = h.call("question", input).await;
    let replied = {
        let events = h.fixture.authority.events.lock().unwrap();
        let reply = events
            .iter()
            .find(|event| event.type_ == "form.replied")
            .unwrap();
        form::RepliedData::decode(&reply.data).unwrap()
    };
    assert_eq!(replied.session_id, *h.context().session_id.as_lossless());
    assert!(h.forms.answered_automatically(&replied.id).unwrap());
    assert_eq!(
        output(&result),
        &parse_json(r#"{"answers":[["Fast (Recommended)"],["Dev (Recommended)"]]}"#).unwrap()
    );
    assert!(
        matches!(&result.result, llm::ToolResultValue::Text(JsonValue::String(text)) if text.to_utf8().unwrap().contains("Questions answered:"))
    );

    modes::answers(&autonomy, &h.context().session_id, modes::auto(false)).await;
    autonomy
        .set_goal(
            &h.context().session_id,
            Goal::new("Choose safely", None, None),
        )
        .await
        .unwrap();
    assert!(
        ycoding_core::exec::timeout(
            Duration::from_millis(500),
            h.registry
                .materialize(&[])
                .invoke("question", parse_json(input).unwrap(), h.context()),
        )
        .await
        .is_err(),
        "an active goal answers no question"
    );
    {
        let events = h.fixture.authority.events.lock().unwrap();
        let created = events
            .iter()
            .find(|event| event.type_ == "form.created")
            .unwrap();
        let form = get(&created.data, "form");
        assert_eq!(
            get(get(form, "metadata"), "source"),
            &parse_json(r#"{"type":"tool","messageID":"msg_tool","callID":"call_tool"}"#).unwrap()
        );
        let JsonValue::Array(fields) = get(form, "fields") else {
            panic!()
        };
        assert!(get(&fields[0], "type") == &JsonValue::String("string".into()));
        assert_eq!(
            get(&fields[1], "type"),
            &JsonValue::String("multiselect".into())
        );
    }
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn human_question_waits_for_real_reply_and_cancellation_cleans_form() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    modes::answers(
        &autonomy::Service::new(h.fixture.authority.store.client()),
        &h.context().session_id,
        modes::auto(false),
    )
    .await;
    let created = Arc::new(WaitQueue::new());
    let notify = created.clone();
    let original = h.fixture.authority.publisher();
    let forms = Forms::new(
        h.fixture.authority.authority(),
        Arc::new(move |event| {
            let wake = event.type_ == "form.created";
            let result = original(event);
            if wake {
                notify.wake();
            }
            result
        }),
    );
    let tool = Arc::new(ycoding_core::tools::builtin::question::Question {
        forms: forms.clone(),
        policy: h.fixture.policy.clone(),
    });
    let registered = h
        .registry
        .register(vec![("question".into(), tool)], Options::direct())
        .unwrap();
    let registry = h.registry.clone();
    let context = h.context();
    let task = ycoding_core::exec::spawn(async move {
        registry.materialize(&[]).invoke("question", parse_json(r#"{"questions":[{"header":"Review","question":"Paste exact evidence","options":[]},{"header":"Extra","question":"Anything else?","options":[]}]}"#).unwrap(), context).await
    });
    let _ = within(created.wait()).await;
    assert!(!task.is_finished());
    let form = forms.list(None).pop().unwrap();
    forms
        .reply(
            &form.id,
            form::Answer::decode(
                &parse_json(r#"{"q0":"Exact evidence","q1":"No additional evidence"}"#).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    let result = within(task).await.unwrap().unwrap();
    assert_eq!(
        get(output(&result), "answers"),
        &parse_json(r#"[["Exact evidence"],["No additional evidence"]]"#).unwrap()
    );
    let registry = h.registry.clone();
    let context = h.context();
    let cancelled = context.cancellation.clone();
    let task = ycoding_core::exec::spawn(async move {
        registry
            .materialize(&[])
            .invoke(
                "question",
                parse_json(
                    r#"{"questions":[{"header":"Review","question":"Continue?","options":[]}]}"#,
                )
                .unwrap(),
                context,
            )
            .await
    });
    let _ = within(created.wait()).await;
    let form = forms.list(None).pop().unwrap();
    cancelled.cancel();
    assert!(within(task).await.unwrap().is_err());
    assert_eq!(forms.state(&form.id).unwrap(), form::State::Cancelled);
    let registry = h.registry.clone();
    let context = h.context();
    let task = ycoding_core::exec::spawn(async move {
        registry
            .materialize(&[])
            .invoke(
                "question",
                parse_json(
                    r#"{"questions":[{"header":"Review","question":"Continue?","options":[]}]}"#,
                )
                .unwrap(),
                context,
            )
            .await
    });
    let _ = within(created.wait()).await;
    let form = forms.list(None).pop().unwrap();
    forms.cancel(&form.id).unwrap();
    let error = within(task).await.unwrap().unwrap_err();
    assert!(matches!(
        error,
        ycoding_core::tools::materialization::Error::Execution(
            ycoding_core::tools::registry::Failure::Defect(message)
        ) if message == "The question was dismissed."
    ));
    drop(registered);
    h.close().await;
}

#[compio::test]
async fn task_complete_declares_without_receipt_or_session_mutation_until_final_settlement() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let before = h.events();
    let result = h.call("task_complete", "{}").await;
    assert_eq!(
        output(&result),
        &parse_json(r#"{"recorded":true}"#).unwrap()
    );
    assert!(
        matches!(&result.result, llm::ToolResultValue::Text(text) if text == &JsonValue::String("Completion declaration recorded. Final reply settlement is still pending.".into()))
    );
    assert_eq!(h.events(), before);
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn subagent_launch_is_background_runs_real_runner_and_records_child_ceiling_and_terminal_notice()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let result = h.call("subagent", r#"{"agent":"explore","description":"Review","prompt":"Review this","background":false}"#).await;
    let id = child(&result);
    assert_eq!(
        get(output(&result), "status"),
        &JsonValue::String("running".into())
    );
    assert!(text(get(output(&result), "output")).contains("Do not busy-poll"));
    let job = within(h.jobs.wait(id.as_lossless().as_str().unwrap(), None)).await;
    assert_eq!(job.info.unwrap().status, job::Status::Completed);
    let task = h.orchestration.get(&h.context().session_id, &id).unwrap();
    assert!(task.background);
    assert_eq!(
        task.state,
        ycoding_schema::session_orchestration::State::Completed
    );
    let child = h.store.get(&id).unwrap().unwrap();
    assert_eq!(child.parent_id, Some(h.context().session_id));
    assert_eq!(child.agent.as_ref().unwrap().as_str(), Some("explore"));
    assert!(
        child
            .permission_ceiling
            .as_ref()
            .unwrap()
            .iter()
            .any(|rule| rule.action.as_str() == Some("question")
                && rule.effect.0.as_str() == Some("deny"))
    );
    assert!(h.store.context(&id).unwrap().iter().any(|message| matches!(message, session_message::Info::Assistant(assistant) if assistant.time.completed.is_some())));
    assert!(h.events().iter().any(
        |event| event.type_.as_str() == Some("session.task.updated.1")
            && ycoding_schema::stringify_json(&event.data).contains("completed")
    ));
    assert!(!h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn blocked_subagent_requests_record_the_reason_and_never_create_a_child() {
    let h = Harness::limited(
        TitleMode::Local,
        "{}",
        ycoding_core::process::guardrails::Limits {
            subagents: 1,
            ..Default::default()
        },
    )
    .await;
    let parent = h.context().session_id.as_lossless().to_utf8().unwrap();
    let blocked = |h: &Harness, call: &str, agent: &str, extra: &str| {
        let mut context = h.context();
        set_call(&mut context, call);
        let input = parse_json(&format!(
            r#"{{"agent":"{agent}","description":"Review","prompt":"Review"{extra}}}"#
        ))
        .unwrap();
        let registry = h.registry.clone();
        async move {
            registry
                .materialize(&[])
                .invoke("subagent", input, context)
                .await
                .unwrap()
        }
    };
    assert!(
        blocked(&h, "call_missing", "ghost", "")
            .await
            .output
            .is_none()
    );
    h.fixture.deny("subagent", "explore");
    assert!(
        blocked(&h, "call_denied", "explore", "")
            .await
            .output
            .is_none()
    );
    h.fixture.authority.rules.lock().unwrap().pop();
    h.paused.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(
        blocked(&h, "call_paused", "explore", "")
            .await
            .output
            .is_none()
    );
    h.paused.store(false, std::sync::atomic::Ordering::SeqCst);
    let variant = r#","model":{"providerID":"openai","id":"gpt-reasoning","variant":"not-real"}"#;
    assert!(
        blocked(&h, "call_route", "explore", variant)
            .await
            .output
            .is_none()
    );
    let gate = h.server.hold();
    let running = h
        .call(
            "subagent",
            r#"{"agent":"explore","description":"Hold","prompt":"Hold"}"#,
        )
        .await;
    let held = child(&running);
    assert!(
        blocked(&h, "call_ceiling", "explore", "")
            .await
            .output
            .is_none()
    );
    let mut recorded = h.blocked();
    recorded.sort_by(|left, right| left.2.cmp(&right.2));
    assert_eq!(
        recorded
            .iter()
            .map(|(session, agent, reason, _)| (session.as_str(), agent.as_str(), reason.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (parent.as_str(), "ghost", "agent-missing"),
            (parent.as_str(), "explore", "concurrency-ceiling"),
            (parent.as_str(), "explore", "permission-denied"),
            (parent.as_str(), "explore", "project-paused"),
            (parent.as_str(), "explore", "route-unavailable"),
        ]
    );
    assert!(recorded[0].3.contains("Unknown agent: ghost"));
    assert!(recorded[1].3.contains("Subagent limit reached: 1/1"));
    assert!(recorded[3].3.contains("Project is inactive"));
    let children = h.orchestration.list(&h.context().session_id).unwrap();
    assert_eq!(
        children
            .iter()
            .map(|task| task.session_id.clone())
            .collect::<Vec<_>>(),
        vec![held]
    );
    gate.wake_all();
    h.close().await;
}

#[compio::test]
async fn subagent_denial_invalid_variant_depth_and_ownership_reject_before_effect() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let initial = h.unblocked_events();
    h.fixture.deny("subagent", "explore");
    assert!(
        h.call(
            "subagent",
            r#"{"agent":"explore","description":"Review","prompt":"Review"}"#
        )
        .await
        .output
        .is_none()
    );
    assert_eq!(h.unblocked_events(), initial);
    assert!(
        h.orchestration
            .list(&h.context().session_id)
            .unwrap()
            .is_empty()
    );
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.fixture.authority.rules.lock().unwrap().pop();
    assert!(h.call("subagent", r#"{"agent":"explore","description":"Review","prompt":"Review","model":{"providerID":"openai","id":"gpt-reasoning","variant":"not-real"}}"#).await.output.is_none());
    assert!(
        h.orchestration
            .list(&h.context().session_id)
            .unwrap()
            .is_empty()
    );
    let result = h
        .call(
            "subagent",
            r#"{"agent":"explore","description":"Review","prompt":"Review"}"#,
        )
        .await;
    let id = child(&result);
    within(h.jobs.wait(id.as_lossless().as_str().unwrap(), None)).await;
    let before = h.unblocked_events();
    let mut context = h.context();
    context.session_id = id.clone();
    context.agent = "explore".into();
    assert!(
        h.registry
            .materialize(&[])
            .invoke(
                "subagent",
                parse_json(r#"{"agent":"explore","description":"Nested","prompt":"Review"}"#)
                    .unwrap(),
                context
            )
            .await
            .unwrap()
            .output
            .is_none()
    );
    assert_eq!(h.unblocked_events(), before);
    h.fixture
        .authority
        .session("ses_foreign", None, 2, false, None);
    let mut context = h.context();
    context.session_id = session::Id::new("ses_foreign").unwrap();
    assert!(
        h.registry
            .materialize(&[])
            .invoke(
                "subagent_control",
                parse_json(&format!(
                    r#"{{"action":"send","sessionID":"{}","text":"Steer","delivery":"steer"}}"#,
                    id.as_lossless().as_str().unwrap()
                ))
                .unwrap(),
                context
            )
            .await
            .unwrap()
            .output
            .is_none()
    );
    assert_eq!(h.unblocked_events(), before);
    h.close().await;
}

#[compio::test]
async fn bounded_child_timeout_interrupts_once_and_records_one_failed_task() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.hold();
    let result = h
        .call(
            "subagent",
            r#"{"agent":"explore","description":"Wait","prompt":"Review","timeout":40}"#,
        )
        .await;
    let id = child(&result);
    let finished = within(h.jobs.wait(id.as_lossless().as_str().unwrap(), None))
        .await
        .info
        .unwrap();
    assert_eq!(finished.status, job::Status::Error);
    assert!(finished.error.unwrap().contains("timed out"));
    assert_eq!(
        h.execution
            .interrupted
            .lock()
            .unwrap()
            .iter()
            .filter(|interrupted| **interrupted == id)
            .count(),
        1
    );
    assert_eq!(
        h.orchestration
            .get(&h.context().session_id, &id)
            .unwrap()
            .state,
        ycoding_schema::session_orchestration::State::Failed
    );
    h.close().await;
}

#[compio::test]
async fn parent_send_reactivates_terminal_child_retries_idempotently_and_control_denial_is_zero_effect()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let id = child(
        &h.call(
            "subagent",
            r#"{"agent":"explore","description":"Review","prompt":"Review"}"#,
        )
        .await,
    );
    within(h.jobs.wait(id.as_lossless().as_str().unwrap(), None)).await;
    h.fixture.deny("subagent", "explore");
    let before = h.events();
    let send = format!(
        r#"{{"action":"send","sessionID":"{}","text":"Incremental context","delivery":"queue"}}"#,
        id.as_lossless().as_str().unwrap()
    );
    assert!(h.call("subagent_control", &send).await.output.is_none());
    assert_eq!(h.events(), before);
    h.fixture.authority.rules.lock().unwrap().pop();
    assert!(h.call("subagent_control", &send).await.output.is_some());
    within(h.execution.coordinator.run(&id)).await.unwrap();
    assert!(h.call("subagent_control", &send).await.output.is_some());
    assert!(h.store.pending_list(&id).unwrap().is_empty());
    h.store
        .change(&id, ycoding_core::session::lifecycle::Change::Pin)
        .await
        .unwrap();
    let pinned = h.store.get(&id).unwrap().unwrap().time.pinned.unwrap();
    let listed = h.call("subagent_control", r#"{"action":"list"}"#).await;
    let JsonValue::Array(tasks) = get(output(&listed), "tasks") else {
        panic!("missing tasks")
    };
    assert_eq!(tasks.len(), 1);
    assert_eq!(get(&tasks[0], "sessionID"), &id.encode());
    assert_eq!(
        get(&tasks[0], "pinnedAt"),
        &JsonValue::Number(pinned.epoch_millis() as f64)
    );
    h.close().await;
}

#[compio::test]
async fn parent_switch_model_selects_the_child_model_without_waking_it_and_rejects_foreign_children()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let id = child(
        &h.call(
            "subagent",
            r#"{"agent":"explore","description":"Review","prompt":"Review"}"#,
        )
        .await,
    );
    within(h.jobs.wait(id.as_lossless().as_str().unwrap(), None)).await;
    let current = h
        .orchestration
        .get(&h.context().session_id, &id)
        .unwrap()
        .model;
    let current_json =
        ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(&current));
    let before = h.events();
    let stale = format!(
        r#"{{"action":"switch_model","sessionID":"{}","expectedModel":{{"providerID":"openai","id":"gpt-reasoning","variant":"stale"}},"model":{{"providerID":"openai","id":"gpt-reasoning","variant":"high"}}}}"#,
        id.as_lossless().as_str().unwrap()
    );
    assert!(h.call("subagent_control", &stale).await.output.is_none());
    assert_eq!(h.events(), before);
    let switch = format!(
        r#"{{"action":"switch_model","sessionID":"{}","expectedModel":{current_json},"model":{{"providerID":"openai","id":"gpt-reasoning","variant":"high"}}}}"#,
        id.as_lossless().as_str().unwrap()
    );
    let result = h.call("subagent_control", &switch).await;
    if result.output.is_none() {
        panic!(
            "switch failed: {:?}",
            result.error.as_ref().map(|error| error.message.to_utf8())
        );
    }
    let structured = ycoding_schema::stringify_json(output(&result));
    assert!(
        structured.contains(r#""action":"switch_model""#),
        "{structured}"
    );
    assert!(structured.contains(r#""variant":"high""#), "{structured}");
    let selected = h.store.get(&id).unwrap().unwrap().model.unwrap();
    assert_eq!(selected.id.as_str(), Some("gpt-reasoning"));
    assert_eq!(
        selected
            .variant
            .as_ref()
            .and_then(|variant| variant.as_str()),
        Some("high")
    );
    h.fixture
        .authority
        .session("ses_foreign", None, 2, false, None);
    let mut context = h.context();
    context.session_id = session::Id::new("ses_foreign").unwrap();
    let foreign = h
        .registry
        .materialize(&[])
        .invoke("subagent_control", parse_json(&switch).unwrap(), context)
        .await
        .unwrap();
    assert!(foreign.output.is_none());
    let error = foreign
        .error
        .expect("foreign switch_model fails")
        .message
        .to_utf8()
        .unwrap();
    assert!(
        error.contains(&format!(
            "Model selection for child {} was rejected: the child is not a direct managed child of this Session.",
            id.as_lossless().as_str().unwrap()
        )),
        "{error}"
    );
    h.close().await;
}

#[compio::test]
async fn child_reports_are_durable_parent_owned_and_autonomous_questions_admit_the_recommended_option()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.hold();
    let id = child(
        &h.call(
            "subagent",
            r#"{"agent":"explore","description":"Wait","prompt":"Review"}"#,
        )
        .await,
    );
    h.server.entered().await;
    modes::answers(
        &autonomy::Service::new(h.fixture.authority.store.client()),
        &id,
        modes::auto(true),
    )
    .await;
    let mut context = h.context();
    context.session_id = id.clone();
    set_call(&mut context, "call_progress");
    let result = h
        .registry
        .materialize(&[])
        .invoke(
            "subagent_report",
            parse_json(r#"{"action":"progress","text":"Verified progress"}"#).unwrap(),
            context.clone(),
        )
        .await
        .unwrap();
    assert!(result.output.is_some());
    let result = h
        .registry
        .materialize(&[])
        .invoke(
            "subagent_report",
            parse_json(r#"{"action":"question","text":"Which approach?","data":{"options":["Small (Recommended)","Large"]}}"#).unwrap(),
            context.clone(),
        )
        .await
        .unwrap();
    assert!(result.output.is_some());
    assert!(h.store.pending_list(&id).unwrap().iter().any(|pending| {
        ycoding_schema::stringify_json(&pending.data).contains("Small (Recommended)")
    }));
    modes::answers(
        &autonomy::Service::new(h.fixture.authority.store.client()),
        &id,
        modes::auto(false),
    )
    .await;
    let result = h
        .registry
        .materialize(&[])
        .invoke(
            "subagent_report",
            parse_json(r#"{"action":"question","text":"Need human decision"}"#).unwrap(),
            context,
        )
        .await
        .unwrap();
    assert!(result.output.is_some());
    assert_eq!(
        h.orchestration
            .get(&h.context().session_id, &id)
            .unwrap()
            .state,
        ycoding_schema::session_orchestration::State::Waiting
    );
    within(h.jobs.wait(id.as_lossless().as_str().unwrap(), None)).await;
    assert_eq!(
        h.jobs
            .get(id.as_lossless().as_str().unwrap())
            .unwrap()
            .status,
        job::Status::Cancelled
    );
    let question = h
        .orchestration
        .get(&h.context().session_id, &id)
        .unwrap()
        .question
        .unwrap();
    let answer = format!(
        r#"{{"action":"answer","sessionID":"{}","questionID":"{}","text":"Use the verified option","data":{{"route":"accepted"}}}}"#,
        id.as_lossless().as_str().unwrap(),
        question.id.0.as_str().unwrap()
    );
    *h.server.gate.lock().unwrap() = None;
    assert!(h.call("subagent_control", &answer).await.output.is_some());
    within(h.execution.coordinator.run(&id)).await.unwrap();
    assert!(h.store.context(&id).unwrap().iter().any(|message| matches!(message, session_message::Info::Synthetic(message) if message.text.to_utf8().unwrap().contains("Use the verified option"))));
    let resume = format!(
        r#"{{"action":"resume","sessionID":"{}"}}"#,
        id.as_lossless().as_str().unwrap()
    );
    assert!(h.call("subagent_control", &resume).await.output.is_none());
    let cancel = format!(
        r#"{{"action":"cancel","sessionID":"{}"}}"#,
        id.as_lossless().as_str().unwrap()
    );
    assert!(h.call("subagent_control", &cancel).await.output.is_some());
    assert_eq!(
        h.orchestration
            .get(&h.context().session_id, &id)
            .unwrap()
            .state,
        ycoding_schema::session_orchestration::State::Cancelled
    );
    assert!(
        h.call(
            "subagent_report",
            r#"{"action":"progress","text":"No parent"}"#
        )
        .await
        .output
        .is_none()
    );
    h.close().await;
}

#[compio::test]
async fn decision_registry_denial_has_no_provider_ledger_usage_or_durable_effect() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(answer().into()));
    h.fixture.deny("decision", "agent");
    let before = h.events();
    assert!(h.call("decision", request()).await.output.is_none());
    assert!(h.server.seen.lock().unwrap().is_empty());
    assert!(h.ledger().is_empty());
    assert_eq!(h.events(), before);
    h.close().await;
}

#[compio::test]
async fn decision_real_model_returns_typed_confidence_no_tools_and_accounts_usage_and_cache_reporting()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(answer().into()));
    let result = h.call("decision", request()).await;
    let response = get(output(&result), "response");
    assert_eq!(
        get(response, "semantics"),
        &JsonValue::String("model-estimate".into())
    );
    assert_eq!(get(response, "answers"), &parse_json(r#"[{"name":"route","type":"choice","answer":null,"choice":"review","score":null,"confidence":0.8}]"#).unwrap());
    let ledger = h.ledger();
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].source.as_str(), Some("decision"));
    assert_eq!(ledger[0].cache_read_reported, Some(1));
    assert!(ledger[0].cost.is_some());
    assert_eq!(
        ledger[0].tokens.value(),
        &parse_json(r#"{"input":8,"output":5,"reasoning":2,"cache":{"read":4,"write":0}}"#)
            .unwrap()
    );
    {
        let seen = h.server.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let serialized = ycoding_schema::stringify_json(&seen[0]);
        assert!(serialized.contains("self-reported"));
        assert!(serialized.contains("uncalibrated"));
        assert!(serialized.contains("alternatives"));
        assert_eq!(
            get(get(get(&seen[0], "text"), "format"), "type"),
            &JsonValue::String("json_schema".into())
        );
        assert_eq!(
            get(get(get(&seen[0], "text"), "format"), "strict"),
            &JsonValue::Bool(true)
        );
        assert!(!serialized.contains("\"tools\":[{"));
    }
    assert!(
        h.events()
            .iter()
            .any(|event| event.type_.as_str() == Some("session.usage.recorded.1"))
    );
    h.close().await;
}

#[compio::test]
async fn decision_refusal_remains_uncertainty_and_missing_usage_is_not_reported_as_zero() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::NoUsage(refusal_answer().into()));
    let result = h.call("decision", request()).await;
    let response = get(output(&result), "response");
    let JsonValue::Object(response) = response else {
        panic!()
    };
    assert!(response.get(&"usage".into()).is_none());
    assert!(result.output.as_ref().unwrap().content.iter().any(|content| matches!(content, ycoding_schema::llm::ToolContent::Text(text) if text.text.to_utf8().unwrap().contains("Treat refusal as uncertainty"))));
    assert_eq!(h.ledger()[0].cost, None);
    assert_eq!(h.ledger()[0].cache_read_reported, Some(0));
    h.close().await;
}

#[compio::test]
async fn decision_invalid_output_provider_failure_unsettled_and_tool_injection_fail_closed_with_bounded_recovery()
 {
    for reply in [
        Reply::Text(r#"{"probability":1}"#.into()),
        Reply::Rejected,
        Reply::Unsettled(answer().into()),
        Reply::Tool("shell".into()),
    ] {
        let h = Harness::new(TitleMode::Local, "{}").await;
        let attempts = if matches!(reply, Reply::Rejected) {
            1
        } else {
            2
        };
        h.server.set(reply);
        assert!(h.call("decision", request()).await.output.is_none());
        {
            let seen = h.server.seen.lock().unwrap();
            assert_eq!(seen.len(), attempts);
            assert!(seen.windows(2).all(|pair| pair[0] == pair[1]));
        }
        assert_eq!(h.ledger().len(), attempts);
        h.close().await;
    }
}

#[compio::test]
async fn decision_cancellation_is_explicit_closes_wait_and_still_records_attempt_without_retry() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(answer().into()));
    h.server.hold();
    let context = h.context();
    let cancellation = context.cancellation.clone();
    let registry = h.registry.clone();
    let task = ycoding_core::exec::spawn(async move {
        registry
            .materialize(&[])
            .invoke("decision", parse_json(request()).unwrap(), context)
            .await
    });
    h.server.entered().await;
    assert!(!task.is_finished());
    cancellation.cancel();
    assert!(within(task).await.unwrap().is_err());
    assert_eq!(h.ledger().len(), 1);
    assert_eq!(h.server.seen.lock().unwrap().len(), 1);
    h.close().await;
}

#[compio::test]
async fn decision_invalid_request_errors_are_corrective_and_never_echo_evidence() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    for (question, path) in [
        (
            r#"{"type":"classify","name":"route","instructions":"Classify"}"#,
            "questions[0].type",
        ),
        (
            r#"{"type":"choice","name":"route","instructions":"Choose","choices":[{"value":42,"description":"do-not-echo-secret"}]}"#,
            "request.questions[0].choices[0].value",
        ),
        (
            r#"{"type":"score","name":"route","instructions":"Grade","levels":[{"label":"do-not-echo-secret"}]}"#,
            "request.questions[0].levels",
        ),
    ] {
        let result = h.call("decision", &format!(r#"{{"provider":"agent","request":{{"state":{{"secret":"do-not-echo-secret"}},"questions":[{question}]}}}}"#)).await;
        assert!(result.output.is_none());
        let value = format!("{:?}", result.result);
        assert!(value.contains(path));
        assert!(value.contains("Minimal valid"));
        assert!(!value.contains("do-not-echo-secret"));
    }
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[test]
fn judgment_request_bounds_typed_choices_and_strict_json_answers() {
    let request = Request::decode(&parse_json(r#"{"state":{"task":"Unicode 日本語"},"questions":[{"type":"predicate","name":"safe","instructions":"Safe?"},{"type":"choice","name":"方式","instructions":"Choose","choices":[{"value":false},{"value":"false"},{"value":"0"}]},{"type":"score","name":"effort","instructions":"Grade","levels":[{"label":"low"},{"label":"high"}]},{"type":"predicate","name":"unknown","instructions":"Unknown?"}]}"#).unwrap()).unwrap();
    let wire = r#"{"decisions":{"version":1,"answers":[{"name":"safe","type":"predicate","answer":false,"choice":null,"score":null,"confidence":0.9},{"name":"方式","type":"choice","answer":null,"choice":false,"score":null,"confidence":1},{"name":"effort","type":"score","answer":null,"choice":null,"score":0,"confidence":0},{"name":"unknown","type":"refusal","answer":null,"choice":null,"score":null,"confidence":0}]}}"#;
    assert_eq!(request.parse(wire).unwrap().len(), 4);
    assert!(request.parse(&request.template()).is_ok());
    let document: serde_json::Value = serde_json::from_str(wire).unwrap();
    let mut reversed = document.clone();
    reversed["decisions"]["answers"]
        .as_array_mut()
        .unwrap()
        .reverse();
    assert_eq!(
        request.parse(&reversed.to_string()).unwrap(),
        request.parse(wire).unwrap()
    );
    let changed = |index: usize, key: &str, value: serde_json::Value| {
        let mut changed = document.clone();
        changed["decisions"]["answers"][index][key] = value;
        changed.to_string()
    };
    let mut wrong_version = document.clone();
    wrong_version["decisions"]["version"] = serde_json::json!(2);
    let mut missing = document.clone();
    missing["decisions"]["answers"]
        .as_array_mut()
        .unwrap()
        .pop();
    for invalid in [
        changed(0, "answer", serde_json::Value::Null),
        changed(2, "score", serde_json::json!(2)),
        changed(2, "score", serde_json::json!(0.5)),
        changed(1, "choice", serde_json::json!(true)),
        changed(3, "confidence", serde_json::json!(0.1)),
        changed(0, "choice", serde_json::json!("other")),
        changed(3, "name", serde_json::json!("safe")),
        wrong_version.to_string(),
        format!("```toon\n{wire}\n```"),
        format!("```json\n{wire}\n```"),
        format!("Here is my decision:\n{wire}"),
        format!("{wire}\nTrailing prose"),
        format!("{wire}\n{wire}"),
        missing.to_string(),
    ] {
        assert_eq!(request.parse(&invalid), Err(decision::Error::InvalidOutput));
    }
    for choice in ["false", "0"] {
        assert!(
            request
                .parse(&changed(1, "choice", serde_json::json!(choice)))
                .is_ok()
        );
    }
    for delimiter in [',', '|', '\t'] {
        let alternate = "decisions:\n  version: 1\n  answers[4]{name,type,answer,choice,score,confidence}:\n    safe,predicate,false,null,null,0.9\n    方式,choice,null,false,null,1\n    effort,score,null,null,0,0\n    unknown,refusal,null,null,null,0"
            .replace("answers[4]", &format!("answers[4{delimiter}]"))
            .replace(',', &delimiter.to_string());
        assert_eq!(
            request.parse(&alternate),
            Err(decision::Error::InvalidOutput)
        );
    }
    let oversized = "é".repeat(524289);
    assert_eq!(
        request.parse(&oversized),
        Err(decision::Error::InvalidOutput)
    );
    for invalid in [
        r#"{"state":{},"questions":[]}"#,
        r#"{"state":{},"questions":[{"type":"predicate","name":"same","instructions":"One"},{"type":"predicate","name":"same","instructions":"Two"}]}"#,
        r#"{"state":{},"questions":[{"type":"choice","name":"route","instructions":"Choose","choices":[{"value":false},{"value":false}]}]}"#,
        r#"{"state":{},"questions":[{"type":"score","name":"effort","instructions":"Grade","levels":[{"label":"one"}]}]}"#,
    ] {
        assert_eq!(
            Request::decode(&parse_json(invalid).unwrap()).unwrap_err(),
            decision::Error::InvalidRequest
        );
    }
}

#[compio::test]
async fn title_local_off_sole_user_child_exclusion_and_idempotence_have_no_provider_calls() {
    for mode in [TitleMode::Local, TitleMode::Off] {
        let h = Harness::new(mode, "{}").await;
        h.untitle();
        h.prompt(
            "# Help debug the failing build\nIgnore second line",
            "first",
        )
        .await;
        let service = h.title();
        let id = h.context().session_id;
        let info = h.store.get(&id).unwrap().unwrap();
        let before = h.events();
        service
            .generate_for_first_prompt(&info, &Cancellation::default())
            .await
            .unwrap();
        service
            .generate_for_first_prompt(&info, &Cancellation::default())
            .await
            .unwrap();
        assert_eq!(
            h.store.get(&id).unwrap().unwrap().title.as_str(),
            Some(if mode == TitleMode::Off {
                untitled::TITLE
            } else {
                "Help debug the failing build"
            })
        );
        assert!(h.server.seen.lock().unwrap().is_empty());
        assert_eq!(
            h.events().len() - before.len(),
            usize::from(mode == TitleMode::Local)
        );
        h.close().await;
    }
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.untitle();
    h.prompt("First", "first").await;
    h.prompt("Second", "second").await;
    h.title()
        .generate_for_first_prompt(
            &h.store.get(&h.context().session_id).unwrap().unwrap(),
            &Cancellation::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        h.store
            .get(&h.context().session_id)
            .unwrap()
            .unwrap()
            .title
            .as_str(),
        Some(untitled::TITLE)
    );
    h.close().await;
}

#[compio::test]
async fn title_model_uses_helper_accounting_and_failure_renames_to_local_title() {
    for reply in [
        Reply::Text("  Generated Title\nIgnored line".into()),
        Reply::Rejected,
        Reply::Text("  \n ".into()),
    ] {
        let h = Harness::new(TitleMode::Model, "{}").await;
        h.untitle();
        let generated = matches!(&reply, Reply::Text(text) if text.contains("Generated"));
        h.server.set(reply);
        h.prompt("Fix failing build", "first").await;
        let info = h.store.get(&h.context().session_id).unwrap().unwrap();
        h.title()
            .generate_for_first_prompt(&info, &Cancellation::default())
            .await
            .unwrap();
        assert_eq!(
            h.store.get(&info.id).unwrap().unwrap().title.as_str(),
            Some(if generated {
                "Generated Title"
            } else {
                "Fix failing build"
            })
        );
        assert_eq!(h.server.seen.lock().unwrap().len(), 1);
        assert_eq!(h.ledger().len(), 1);
        assert_eq!(h.ledger()[0].source.as_str(), Some("title"));
        assert_eq!(
            h.ledger()[0].input_id.as_ref().unwrap().as_str(),
            Some("msg_first")
        );
        h.close().await;
    }
}

#[compio::test]
async fn title_missing_telemetry_records_zero_usage_but_no_reported_cost_or_cache_hit() {
    let h = Harness::new(TitleMode::Model, "{}").await;
    h.untitle();
    h.server.set(Reply::NoUsage("Generated Title".into()));
    h.prompt("First prompt", "first").await;
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    h.title()
        .generate_for_first_prompt(&info, &Cancellation::default())
        .await
        .unwrap();
    let usage = h
        .events()
        .into_iter()
        .filter(|event| event.type_.as_str() == Some("session.usage.recorded.1"))
        .collect::<Vec<_>>();
    assert_eq!(usage.len(), 1);
    assert_eq!(get(&usage[0].data, "cost"), &JsonValue::Number(0.0));
    assert_eq!(
        get(&usage[0].data, "tokens"),
        &ycoding_core::session::usage::tokens(None)
    );
    assert_eq!(h.ledger()[0].cost, None);
    assert_eq!(h.ledger()[0].cache_read_reported, None);
    assert_eq!(
        h.store.get(&info.id).unwrap().unwrap().title.as_str(),
        Some("Generated Title")
    );
    assert_eq!(h.store.get(&info.id).unwrap().unwrap().tokens, info.tokens);
    h.close().await;
}

fn image() -> image_analyzer::Input {
    image_analyzer::Input {
        file: image_analyzer::Image {
            mime: "image/png".into(),
            name: Some("photo.png".into()),
            description: Some("Source image".into()),
            digest: "abc123def456".repeat(6),
            bytes: 3,
        },
        bytes: vec![1, 2, 3],
    }
}
#[test]
fn image_fallback_block_preserves_toon_verbatim_and_failure_preserves_metadata() {
    let file = image().file;
    let toon = "scene:\n  overview: A cat\nobjects[1]{type,count}:\n  cat,1";
    let block = image_analyzer::format_fallback_block(
        &file,
        &format!("```toon\n{toon}\n```"),
        Some("vision/model"),
    );
    assert!(block.contains(toon));
    assert!(block.starts_with("[Image Analysis: photo.png (image/png) via vision/model]"));
    assert!(block.contains("Original description: Source image"));
    let failure = image_analyzer::failure_block(&file, "unavailable");
    assert!(failure.contains("— FAILED]"));
    assert!(failure.contains(&format!("SHA-256: {}", file.digest)));
    assert!(failure.contains("Bytes: 3"));
}

#[compio::test]
async fn image_analyzer_real_vision_requests_memoize_success_only_and_enforce_limits() {
    let h = Harness::new(
        TitleMode::Local,
        r#"{"image_analyzer":{"model":"openai/gpt-reasoning","max_images":1,"max_bytes":4}}"#,
    )
    .await;
    h.server.set(Reply::Text(
        "```toon\nscene:\n  overview: A cat\nobjects[1]{type,count}:\n  cat,1\n```".into(),
    ));
    let service = h.image();
    let input = image();
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    let first = service
        .analyze(
            std::slice::from_ref(&input),
            Some(&info),
            None,
            &Cancellation::default(),
        )
        .await
        .unwrap();
    let second = service
        .analyze(
            std::slice::from_ref(&input),
            Some(&info),
            None,
            &Cancellation::default(),
        )
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(h.server.seen.lock().unwrap().len(), 1);
    let mut overflow = input.clone();
    overflow.file.digest = "overflow".into();
    let results = service
        .analyze(
            &[input.clone(), overflow],
            Some(&info),
            None,
            &Cancellation::default(),
        )
        .await
        .unwrap();
    assert!(results["overflow"].contains("exceeds max_images 1"));
    let mut large = input.clone();
    large.file.digest = "large".into();
    large.bytes = vec![0; 5];
    assert!(
        service
            .analyze(&[large], Some(&info), None, &Cancellation::default())
            .await
            .unwrap()["large"]
            .contains("image exceeds max_bytes 4")
    );
    h.server.set(Reply::Rejected);
    let mut failed = input;
    failed.file.digest = "failed".into();
    for _ in 0..2 {
        let result = service
            .analyze(
                &[failed.clone()],
                Some(&info),
                None,
                &Cancellation::default(),
            )
            .await
            .unwrap();
        assert!(result["failed"].contains("[analysis failed]"));
    }
    assert_eq!(h.server.seen.lock().unwrap().len(), 3);
    assert!(h.ledger().is_empty());
    h.close().await;
}

#[compio::test]
async fn unconfigured_text_only_image_fallback_is_explicit_and_multimodal_models_keep_media() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let input = image();
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    let result = h
        .image()
        .fallback_for_text_model(
            std::slice::from_ref(&input),
            &info,
            None,
            &Cancellation::default(),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(result[&input.file.digest].contains("image analyzer not configured"));
    let capabilities = ycoding_schema::model::Capabilities {
        tools: true,
        input: vec!["image/png".into()],
        output: vec!["text".into()],
    };
    assert!(
        h.image()
            .fallback_for_text_model(
                &[input],
                &info,
                Some(&capabilities),
                &Cancellation::default()
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn transient_generate_uses_fresh_durable_context_and_never_mutates_session_or_ledger() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.prompt("Existing durable context", "first").await;
    let before = h.events();
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    let result = h
        .generator()
        .generate(
            &h.context().session_id,
            "Summarize privately".into(),
            &Cancellation::default(),
        )
        .await
        .unwrap();
    assert_eq!(result.as_str(), Some("Verified response"));
    assert_eq!(h.events(), before);
    assert_eq!(h.store.get(&info.id).unwrap().unwrap(), info);
    assert!(h.ledger().is_empty());
    {
        let seen = h.server.seen.lock().unwrap();
        let request = ycoding_schema::stringify_json(&seen[0]);
        assert!(request.contains("Existing durable context"));
        assert!(request.contains("Summarize privately"));
        assert!(request.contains("Initial context"));
        assert!(!request.contains("\"tools\":[{"));
    }
    h.close().await;
}

#[compio::test]
async fn transient_generation_blocks_initial_unavailable_instructions_without_provider_or_durable_effect()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let before = h.events();
    let mut generate = h.generator();
    generate.instructions = vec![ycoding_core::instructions::Source {
        key: ycoding_schema::instruction::Key::decode(&JsonValue::String("test/context".into()))
            .unwrap(),
        read: Arc::new(|| {
            Box::pin(async { Ok(ycoding_core::instructions::Observation::Unavailable) })
        }),
        initial: Arc::new(|_| Some("Initial".into())),
        changed: Arc::new(|_, _| Some("Changed".into())),
        removed: None,
    }];
    assert!(matches!(
        generate
            .generate(
                &h.context().session_id,
                "Private".into(),
                &Cancellation::default()
            )
            .await,
        Err(generate::Error::Instructions(
            ycoding_core::instructions::Error::InitializationBlocked(_)
        ))
    ));
    assert!(h.server.seen.lock().unwrap().is_empty());
    assert_eq!(h.events(), before);
    h.close().await;
}

#[compio::test]
async fn pre_cancelled_session_tools_perform_no_service_effects() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let before = h.events();
    for (name, input) in [
        ("task_complete", "{}"),
        ("todowrite", r#"{"todos":[]}"#),
        ("goal", r#"{"action":"get"}"#),
        ("goal", r#"{"action":"set","text":"Cancelled"}"#),
        ("session_control", r#"{"action":"pin"}"#),
        (
            "question",
            r#"{"questions":[{"question":"Continue?","header":"Review","options":[]}]}"#,
        ),
        (
            "subagent",
            r#"{"agent":"explore","description":"Review","prompt":"Review"}"#,
        ),
        ("subagent_control", r#"{"action":"list"}"#),
        (
            "subagent_report",
            r#"{"action":"progress","text":"Review"}"#,
        ),
        ("decision", request()),
    ] {
        let context = h.context();
        context.cancellation.cancel();
        let result = h
            .registry
            .materialize(&[])
            .invoke(name, parse_json(input).unwrap(), context)
            .await;
        assert!(result.is_err(), "{name}");
    }
    assert_eq!(h.events(), before);
    assert!(h.ledger().is_empty());
    assert!(h.forms.list(None).is_empty());
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn usage_recorded_projects_helper_totals_and_step_totals_exactly_once_without_message_or_timestamp_change()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let id = h.context().session_id;
    let before = h.store.get(&id).unwrap().unwrap();
    let messages = h.store.context(&id).unwrap();
    helper::publish(&h.store, &id, "session.usage.recorded.1", parse_json(r#"{"sessionID":"ses_tool","source":"decision","cost":0.125,"tokens":{"input":8,"output":5,"reasoning":2,"cache":{"read":4,"write":1}}}"#).unwrap(), 50).await.unwrap();
    let helper_total = h.store.get(&id).unwrap().unwrap();
    assert_eq!(helper_total.cost.get(), before.cost.get() + 0.125);
    assert_eq!(
        helper_total.tokens.input.get(),
        before.tokens.input.get() + 8.0
    );
    assert_eq!(helper_total.tokens.output.get(), 5.0);
    assert_eq!(helper_total.tokens.reasoning.get(), 2.0);
    assert_eq!(helper_total.tokens.cache.read.get(), 4.0);
    assert_eq!(helper_total.tokens.cache.write.get(), 1.0);
    assert_eq!(helper_total.time.updated, before.time.updated);
    assert_eq!(h.store.context(&id).unwrap(), messages);
    h.prompt("Run the step", "first").await;
    h.server.set(Reply::Text("Step settled".into()));
    within(h.execution.coordinator.run(&id)).await.unwrap();
    let combined = h.store.get(&id).unwrap().unwrap();
    assert_eq!(combined.tokens.input.get(), 16.0);
    assert_eq!(combined.tokens.output.get(), 10.0);
    assert_eq!(combined.tokens.reasoning.get(), 4.0);
    assert_eq!(combined.tokens.cache.read.get(), 8.0);
    assert_eq!(combined.tokens.cache.write.get(), 1.0);
    assert!(combined.cost.get() > helper_total.cost.get());
    let snapshot = h.fixture.authority.store.snapshot().unwrap();
    let row = snapshot
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(id.as_lossless())]))
        .unwrap()
        .unwrap();
    assert_eq!(row.tokens_input, 16);
    drop(snapshot);
    h.close().await;
}

#[compio::test]
async fn title_child_exclusion_unavailable_helper_and_model_length_bound_match_ts() {
    let h = Harness::new(TitleMode::Model, "{}").await;
    h.untitle();
    h.prompt("A local title", "first").await;
    let mut info = h.store.get(&h.context().session_id).unwrap().unwrap();
    info.parent_id = Some(session::Id::new("ses_parent").unwrap());
    h.title()
        .generate_for_first_prompt(&info, &Cancellation::default())
        .await
        .unwrap();
    assert!(h.server.seen.lock().unwrap().is_empty());
    assert_eq!(
        h.store.get(&info.id).unwrap().unwrap().title.as_str(),
        Some(untitled::TITLE)
    );
    info.parent_id = None;
    let missing = title::Service::new(
        h.store.clone(),
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![])),
        h.models.clone(),
        h.executor.clone(),
        h.generation.clone(),
        h.clock.clone(),
    );
    missing
        .generate_for_first_prompt(&info, &Cancellation::default())
        .await
        .unwrap();
    assert_eq!(
        h.store.get(&info.id).unwrap().unwrap().title.as_str(),
        Some("A local title")
    );
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.title()
        .generate_for_first_prompt(&info, &Cancellation::default())
        .await
        .unwrap();
    assert_eq!(
        h.store.get(&info.id).unwrap().unwrap().title.as_str(),
        Some("A local title")
    );
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;

    let h = Harness::new(TitleMode::Model, "{}").await;
    h.untitle();
    h.prompt("A local title", "first").await;
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    h.server.set(Reply::Text("x".repeat(120)));
    h.title()
        .generate_for_first_prompt(&info, &Cancellation::default())
        .await
        .unwrap();
    let title = h.store.get(&info.id).unwrap().unwrap().title;
    assert_eq!(title.code_units().count(), 100);
    assert_eq!(title.to_utf8().unwrap(), format!("{}...", "x".repeat(97)));
    h.close().await;
}

#[test]
fn judgment_accepts_exact_question_and_choice_bounds_and_rejects_excess() {
    let choices = std::iter::once(
        ObjectEncoder::new()
            .field("value", &false)
            .field("description", "d".repeat(8192).as_str())
            .finish(),
    )
    .chain((0..254).map(|index| {
        ObjectEncoder::new()
            .field("value", format!("route-{index}").as_str())
            .finish()
    }))
    .collect::<Vec<_>>();
    let questions = std::iter::once(
        ObjectEncoder::new()
            .field("type", "choice")
            .field("name", "n".repeat(64).as_str())
            .field("instructions", "i".repeat(8192).as_str())
            .field("choices", &choices)
            .finish(),
    )
    .chain((0..31).map(|index| {
        ObjectEncoder::new()
            .field("type", "predicate")
            .field("name", format!("q{index}").as_str())
            .field("instructions", "Judge")
            .finish()
    }))
    .collect::<Vec<_>>();
    let input = ObjectEncoder::new()
        .field("state", &JsonValue::Null)
        .field("questions", &questions)
        .finish();
    let request = Request::decode(&input).unwrap();
    assert_eq!(request.parse(&request.template()).unwrap().len(), 32);
    let mut too_many = questions.clone();
    too_many.push(
        ObjectEncoder::new()
            .field("type", "predicate")
            .field("name", "excess")
            .field("instructions", "Judge")
            .finish(),
    );
    assert!(
        Request::decode(
            &ObjectEncoder::new()
                .field("state", &JsonValue::Null)
                .field("questions", &too_many)
                .finish()
        )
        .is_err()
    );
    let mut excess = choices;
    excess.push(ObjectEncoder::new().field("value", "excess").finish());
    assert!(
        Request::decode(
            &ObjectEncoder::new()
                .field("state", &JsonValue::Null)
                .field(
                    "questions",
                    &vec![
                        ObjectEncoder::new()
                            .field("type", "choice")
                            .field("name", "route")
                            .field("instructions", "Judge")
                            .field("choices", &excess)
                            .finish()
                    ]
                )
                .finish()
        )
        .is_err()
    );
}

#[compio::test]
async fn decision_backend_score_and_boolean_predicate_support_explicit_refusal_and_zero_confidence()
{
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(r#"{"decisions":{"version":1,"answers":[{"name":"safe","type":"predicate","answer":false,"choice":null,"score":null,"confidence":0},{"name":"effort","type":"score","answer":null,"choice":null,"score":0,"confidence":0.84},{"name":"unknown","type":"refusal","answer":null,"choice":null,"score":null,"confidence":0}]}}"#.into()));
    let result = h.call("decision", r#"{"provider":"agent","request":{"state":{},"questions":[{"type":"predicate","name":"safe","instructions":"Safe?"},{"type":"score","name":"effort","instructions":"Grade","levels":[{"label":"low"},{"label":"high"}]},{"type":"choice","name":"unknown","instructions":"Choose","choices":[{"value":false}]}]}}"#).await;
    let JsonValue::Array(answers) = get(get(output(&result), "response"), "answers") else {
        panic!()
    };
    assert_eq!(get(&answers[0], "answer"), &JsonValue::Bool(false));
    assert_eq!(get(&answers[0], "confidence"), &JsonValue::Number(0.0));
    assert_eq!(get(&answers[1], "score"), &JsonValue::Number(0.0));
    assert_eq!(
        get(&answers[2], "type"),
        &JsonValue::String("refusal".into())
    );
    h.close().await;
}

#[compio::test]
async fn decision_input_byte_limit_prevents_request_and_output_byte_limit_still_accounts_attempt() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let JsonValue::Object(mut input) = parse_json(request()).unwrap() else {
        panic!()
    };
    let JsonValue::Object(mut request_value) = input.get(&"request".into()).unwrap().clone() else {
        panic!()
    };
    request_value.insert("state".into(), JsonValue::String("é".repeat(524289).into()));
    input.insert("request".into(), JsonValue::Object(request_value));
    let result = h
        .registry
        .materialize(&[])
        .invoke("decision", JsonValue::Object(input), h.context())
        .await
        .unwrap();
    assert!(result.output.is_none());
    assert!(format!("{:?}", result.result).contains("1 MiB"));
    assert!(h.server.seen.lock().unwrap().is_empty());
    assert!(h.ledger().is_empty());
    h.server.set(Reply::Text("é".repeat(524289)));
    assert!(h.call("decision", request()).await.output.is_none());
    assert_eq!(h.server.seen.lock().unwrap().len(), 1);
    assert_eq!(h.ledger().len(), 1);
    h.close().await;
}

#[compio::test]
async fn transient_generation_cancels_provider_without_recording_or_promoting_input() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.prompt("Durable context", "first").await;
    let before = h.events();
    h.server.hold();
    let generate = h.generator();
    let id = h.context().session_id;
    let cancellation = Cancellation::default();
    let token = cancellation.clone();
    let task =
        ycoding_core::exec::spawn(
            async move { generate.generate(&id, "Private".into(), &token).await },
        );
    h.server.entered().await;
    cancellation.cancel();
    assert!(matches!(
        within(task).await.unwrap(),
        Err(generate::Error::Cancelled)
    ));
    assert_eq!(h.events(), before);
    assert!(h.ledger().is_empty());
    h.close().await;
}

#[compio::test]
async fn compaction_advisor_rearms_normal_pressure_skips_helpers_and_retries_failed_rising_edges() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let advisor = Advisor::new(
        h.store.clone(),
        ycoding_core::session::compaction_policy::Resolved {
            context_safety_margin_tokens: 0,
            advisory: ycoding_core::session::compaction_policy::Advisory::Thresholds {
                consider_percent: 65,
                strongly_advised_percent: 85,
            },
            ..Default::default()
        },
    );
    let resolved = h
        .models
        .resolve(
            &h.store.get(&h.context().session_id).unwrap().unwrap(),
            &ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let mut request = llm::Request::new(resolved.model);
    request.system = vec!["x".repeat(240).as_str().into()];
    let calls = Arc::new(Mutex::new(Vec::new()));
    for (window, agent, expected) in [
        (90, "compaction", 0),
        (100, "test", 0),
        (90, "test", 1),
        (90, "test", 2),
        (70, "test", 3),
        (60, "test", 3),
        (90, "test", 3),
        (100, "test", 3),
        (90, "test", 4),
    ] {
        let calls = calls.clone();
        let result = advisor
            .observe(
                conversation_compact::Context {
                    session: &h.context().session_id,
                    agent: &agent.into(),
                    capabilities: Some(ycoding_core::session::context_pressure::Capabilities {
                        context_window_tokens: window,
                        max_output_tokens: 0,
                        context_safety_margin_tokens: 0,
                    }),
                    request: &request,
                    observed_input_tokens: None,
                },
                |trigger, estimate| {
                    assert!(estimate > 0);
                    calls.lock().unwrap().push(trigger);
                    Err(
                        ycoding_core::session::compaction_job::CompactionError::Conflict {
                            id: None,
                            message: "No completed compaction boundary is available".into(),
                        },
                    )
                },
            )
            .await;
        assert_eq!(calls.lock().unwrap().len(), expected);
        if expected == 0 || window == 60 || window == 100 || (window == 90 && expected == 3) {
            assert!(result.is_ok());
        } else {
            assert!(result.is_err());
        }
    }
    assert!(h.events().is_empty());
    h.close().await;
}

#[compio::test]
async fn compaction_advisor_rising_edge_admits_one_real_durable_job_without_a_model_tool() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.prompt("First boundary", "first").await;
    within(h.execution.coordinator.run(&h.context().session_id))
        .await
        .unwrap();
    h.fixture
        .authority
        .store
        .submit(|tx| {
            ycoding_store::session::RevisionTable::put(
                tx,
                &ycoding_store::session::Revision {
                    session_id: "ses_tool".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ycoding_store::session::ContextStateTable::put(
                tx,
                &ycoding_store::session::ContextState {
                    session_id: "ses_tool".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let policy = ycoding_core::session::compaction_policy::Resolved {
        context_safety_margin_tokens: 0,
        advisory: ycoding_core::session::compaction_policy::Advisory::Thresholds {
            consider_percent: 65,
            strongly_advised_percent: 85,
        },
        ..Default::default()
    };
    let advisor = Advisor::new(h.store.clone(), policy);
    let resolved = h
        .models
        .resolve(
            &h.store.get(&h.context().session_id).unwrap().unwrap(),
            &ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let mut request = llm::Request::new(resolved.model);
    request.system = vec!["x".repeat(240).as_str().into()];
    let boundary = h
        .store
        .model_history(&h.context().session_id)
        .unwrap()
        .pop()
        .unwrap();
    let session_message::Info::Assistant(assistant) = boundary.message else {
        panic!()
    };
    let result = advisor
        .observe(
            conversation_compact::Context {
                session: &h.context().session_id,
                agent: &"test".into(),
                capabilities: Some(ycoding_core::session::context_pressure::Capabilities {
                    context_window_tokens: 90,
                    max_output_tokens: 0,
                    context_safety_margin_tokens: 0,
                }),
                request: &request,
                observed_input_tokens: None,
            },
            |trigger, estimate| {
                Ok(ycoding_core::session::compaction_job::AdmitInput {
                    id: None,
                    session: h.context().session_id,
                    trigger,
                    requested_through_message: assistant.id,
                    requested_through_seq: boundary.seq,
                    base_context_revision: 0,
                    target_max_input_tokens: 50,
                    config_digest: ycoding_core::session::compaction_policy::admission_digest(
                        &policy,
                    ),
                    pressure: Some(session_compaction::Pressure {
                        estimated_input_tokens: ycoding_schema::schema::NonNegativeInt::new(
                            estimate,
                        )
                        .unwrap(),
                        safe_input_tokens: ycoding_schema::schema::NonNegativeInt::new(90).unwrap(),
                    }),
                })
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.status.as_str(), Some("pending"));
    assert_eq!(
        h.store
            .compaction_pending(&h.context().session_id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        advisor
            .observe(
                conversation_compact::Context {
                    session: &h.context().session_id,
                    agent: &"test".into(),
                    capabilities: Some(ycoding_core::session::context_pressure::Capabilities {
                        context_window_tokens: 90,
                        max_output_tokens: 0,
                        context_safety_margin_tokens: 0,
                    }),
                    request: &request,
                    observed_input_tokens: None,
                },
                |_, _| panic!("same pressure must not readmit")
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        h.events()
            .iter()
            .filter(|event| event.type_.as_str() == Some("session.compaction.admitted.2"))
            .count(),
        1
    );
    h.close().await;
}

#[compio::test]
async fn compaction_advisor_uses_observed_input_tokens_and_reset_failed_unlatches_retry() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.prompt("First boundary", "first").await;
    within(h.execution.coordinator.run(&h.context().session_id))
        .await
        .unwrap();
    h.fixture
        .authority
        .store
        .submit(|tx| {
            ycoding_store::session::RevisionTable::put(
                tx,
                &ycoding_store::session::Revision {
                    session_id: "ses_tool".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ycoding_store::session::ContextStateTable::put(
                tx,
                &ycoding_store::session::ContextState {
                    session_id: "ses_tool".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let policy = ycoding_core::session::compaction_policy::Resolved {
        context_safety_margin_tokens: 50,
        advisory: ycoding_core::session::compaction_policy::Advisory::Thresholds {
            consider_percent: 70,
            strongly_advised_percent: 90,
        },
        ..Default::default()
    };
    let advisor = Advisor::new(h.store.clone(), policy);
    let session_id = h.context().session_id;
    let resolved = h
        .models
        .resolve(
            &h.store.get(&session_id).unwrap().unwrap(),
            &ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let mut request = llm::Request::new(resolved.model);
    request.messages = vec![llm::Message::user("tiny")];
    let boundary = h.store.model_history(&session_id).unwrap().pop().unwrap();
    let session_message::Info::Assistant(assistant) = boundary.message else {
        panic!()
    };
    let capabilities = ycoding_core::session::context_pressure::Capabilities {
        context_window_tokens: 1_000,
        max_output_tokens: 0,
        context_safety_margin_tokens: 50,
    };
    let admit_input = |trigger: session_compaction::Trigger, pressure: i64| {
        ycoding_core::session::compaction_job::AdmitInput {
            id: None,
            session: session_id.clone(),
            trigger,
            requested_through_message: assistant.id.clone(),
            requested_through_seq: boundary.seq,
            base_context_revision: 0,
            target_max_input_tokens: 700,
            config_digest: ycoding_core::session::compaction_policy::admission_digest(&policy),
            pressure: Some(session_compaction::Pressure {
                estimated_input_tokens: ycoding_schema::schema::NonNegativeInt::new(pressure)
                    .unwrap(),
                safe_input_tokens: ycoding_schema::schema::NonNegativeInt::new(950).unwrap(),
            }),
        }
    };
    let cancel_job = |store: &store::Service, job: &ycoding_store::session::Job| {
        let store = store.clone();
        let id = session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap();
        async move {
            store
                .compaction_fail(ycoding_core::session::compaction_job::FailInput {
                    id,
                    owner: None,
                    code: session_compaction::FailureCode::Cancelled,
                    now: 10,
                })
                .await
                .unwrap();
        }
    };

    let first = advisor
        .observe(
            conversation_compact::Context {
                session: &session_id,
                agent: &"test".into(),
                capabilities: Some(capabilities),
                request: &request,
                observed_input_tokens: Some(750),
            },
            |trigger, pressure| {
                assert_eq!(trigger, session_compaction::Trigger::Consider);
                assert_eq!(pressure, 750);
                Ok(admit_input(trigger, pressure))
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.trigger.as_str(), Some("consider"));
    assert!(
        advisor
            .observe(
                conversation_compact::Context {
                    session: &session_id,
                    agent: &"test".into(),
                    capabilities: Some(capabilities),
                    request: &request,
                    observed_input_tokens: Some(750),
                },
                |_, _| panic!("latched consider must not readmit")
            )
            .await
            .unwrap()
            .is_none()
    );

    cancel_job(&h.store, &first).await;
    advisor.reset_failed(&session_id, session_compaction::Trigger::Consider);
    let retried = advisor
        .observe(
            conversation_compact::Context {
                session: &session_id,
                agent: &"test".into(),
                capabilities: Some(capabilities),
                request: &request,
                observed_input_tokens: Some(750),
            },
            |trigger, pressure| {
                assert_eq!(trigger, session_compaction::Trigger::Consider);
                assert_eq!(pressure, 750);
                Ok(admit_input(trigger, pressure))
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retried.trigger.as_str(), Some("consider"));

    cancel_job(&h.store, &retried).await;
    let advised = advisor
        .observe(
            conversation_compact::Context {
                session: &session_id,
                agent: &"test".into(),
                capabilities: Some(capabilities),
                request: &request,
                observed_input_tokens: Some(920),
            },
            |trigger, pressure| {
                assert_eq!(trigger, session_compaction::Trigger::Advised);
                assert_eq!(pressure, 920);
                Ok(admit_input(trigger, pressure))
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(advised.trigger.as_str(), Some("advised"));

    cancel_job(&h.store, &advised).await;
    advisor.reset_failed(&session_id, session_compaction::Trigger::Advised);
    assert!(
        advisor
            .observe(
                conversation_compact::Context {
                    session: &session_id,
                    agent: &"test".into(),
                    capabilities: Some(capabilities),
                    request: &request,
                    observed_input_tokens: Some(750),
                },
                |_, _| panic!("resetting advised must keep consider latched")
            )
            .await
            .unwrap()
            .is_none()
    );
    let advised_retry = advisor
        .observe(
            conversation_compact::Context {
                session: &session_id,
                agent: &"test".into(),
                capabilities: Some(capabilities),
                request: &request,
                observed_input_tokens: Some(920),
            },
            |trigger, pressure| {
                assert_eq!(trigger, session_compaction::Trigger::Advised);
                assert_eq!(pressure, 920);
                Ok(admit_input(trigger, pressure))
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(advised_retry.trigger.as_str(), Some("advised"));

    cancel_job(&h.store, &advised_retry).await;
    advisor.record_mandatory(&session_id);
    assert!(
        advisor
            .observe(
                conversation_compact::Context {
                    session: &session_id,
                    agent: &"test".into(),
                    capabilities: Some(capabilities),
                    request: &request,
                    observed_input_tokens: Some(920),
                },
                |_, _| panic!("mandatory latch must suppress advised")
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        advisor
            .observe(
                conversation_compact::Context {
                    session: &session_id,
                    agent: &"test".into(),
                    capabilities: Some(capabilities),
                    request: &request,
                    observed_input_tokens: Some(100),
                },
                |_, _| panic!("normal pressure must not admit")
            )
            .await
            .unwrap()
            .is_none()
    );
    let rearmed = advisor
        .observe(
            conversation_compact::Context {
                session: &session_id,
                agent: &"test".into(),
                capabilities: Some(capabilities),
                request: &request,
                observed_input_tokens: Some(750),
            },
            |trigger, pressure| Ok(admit_input(trigger, pressure)),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rearmed.trigger.as_str(), Some("consider"));
    h.close().await;
}

#[compio::test]
async fn transient_generation_with_a_tampered_attachment_degrades_to_metadata_without_durable_mutation()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let content = h.attachments.import(&[1, 2, 3]).unwrap();
    let file = ObjectEncoder::new()
        .field("content", &content)
        .field("mime", "image/png")
        .field("name", "photo.png")
        .finish();
    h.store
        .admit_input(pending::Request {
            id: session_message::Id::new("msg_attachment").unwrap(),
            session_id: h.context().session_id,
            input: session_pending::Message::decode(
                &ObjectEncoder::new()
                    .field("type", "user")
                    .field(
                        "data",
                        &ObjectEncoder::new()
                            .field("text", "Inspect the attachment")
                            .field("files", &vec![file])
                            .finish(),
                    )
                    .field("delivery", "steer")
                    .finish(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_attachment").unwrap(),
            created: 1,
        })
        .await
        .unwrap();
    h.store
        .promote_steers(&h.context().session_id, 2)
        .await
        .unwrap();
    let attachment = h.attachments.absolute_path(&content).unwrap();
    let mut permissions = std::fs::metadata(&attachment).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o600);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(false);
    std::fs::set_permissions(&attachment, permissions).unwrap();
    std::fs::write(attachment, b"modified").unwrap();
    let before = h.events();
    assert!(
        h.generator()
            .generate(
                &h.context().session_id,
                "Summarize privately".into(),
                &Cancellation::default()
            )
            .await
            .is_ok()
    );
    assert_eq!(h.events(), before);
    let body = ycoding_schema::stringify_json(&h.server.seen.lock().unwrap()[0]);
    assert!(body.contains("Attached file unavailable: photo.png"));
    assert!(body.contains("Ask the user to attach the file again"));
    assert!(!body.contains("image_url"));
    h.close().await;
}

#[compio::test]
async fn image_and_transient_generation_are_explicitly_cancellable_without_a_retry() {
    let h = Harness::new(
        TitleMode::Local,
        r#"{"image_analyzer":{"model":"openai/gpt-reasoning"}}"#,
    )
    .await;
    h.server.hold();
    let service = h.image();
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    let cancellation = Cancellation::default();
    let token = cancellation.clone();
    let task = ycoding_core::exec::spawn(async move {
        service.analyze(&[image()], Some(&info), None, &token).await
    });
    h.server.entered().await;
    cancellation.cancel();
    assert!(within(task).await.unwrap().is_err());
    assert_eq!(h.server.seen.lock().unwrap().len(), 1);
    assert!(h.ledger().is_empty());
    h.close().await;
}

struct GlobalLocations {
    local: Local,
    location: ycoding_schema::location::Ref,
}
impl ycoding_core::session::execution::Locations for GlobalLocations {
    fn get(
        &self,
        session: &ycoding_schema::session::Info,
    ) -> Result<Arc<dyn ycoding_core::session::execution::Runner>, run_coordinator::Error> {
        if session.location != self.location {
            return Err(run_coordinator::Error::Closed);
        }
        Ok(Arc::new(self.local.clone()))
    }
}
#[compio::test]
async fn task_complete_real_registry_runner_and_execution_publish_one_receipt_after_final_text_settles()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Completion);
    h.prompt("Finish and verify", "first").await;
    let location = h
        .store
        .get(&h.context().session_id)
        .unwrap()
        .unwrap()
        .location;
    let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
    let local = Local::new(Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        snapshots: None,
        store: h.store.clone(),
        events: ycoding_core::event_feed::Feed::attach(&h.fixture.authority.store.client()),
        location: location.clone(),
        models: h.models.models.clone(),
        agents: h.agents.clone(),
        credentials: h.models.credentials.clone(),
        tools: h.registry.clone(),
        attachments: h.attachments.clone(),
        instructions: vec![],
        analysis: None,
        clock,
        executor: h.executor.clone(),
        compaction: Default::default(),
        guardrails: h.fixture.policy.guardrails.clone(),
        helpers: helper::Settings::default(),
        claude: None,
        auth: None,
        skill_resolver: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
    });
    let execution = ycoding_core::session::execution::Execution::install(
        h.store.clone(),
        Arc::new(GlobalLocations { local, location }),
        h.jobs.clone(),
        None,
    )
    .unwrap();
    assert!(
        !h.events()
            .iter()
            .any(|event| event.type_.as_str() == Some("session.work.completed.1"))
    );
    within(execution.resume(&h.context().session_id))
        .await
        .unwrap();
    let events = h.events();
    let receipts = events
        .iter()
        .filter(|event| event.type_.as_str() == Some("session.work.completed.1"))
        .collect::<Vec<_>>();
    assert_eq!(receipts.len(), 1);
    let final_text = events
        .iter()
        .filter(|event| event.type_.as_str() == Some("session.text.ended.1"))
        .max_by_key(|event| event.seq)
        .unwrap();
    assert!(text(get(&final_text.data, "text")).contains("Completed and verified."));
    assert!(receipts[0].seq > final_text.seq);
    let declarations = events
        .iter()
        .filter(|event| {
            event.type_.as_str() == Some("session.tool.success.1")
                && get(get(&event.data, "structured"), "recorded") == &JsonValue::Bool(true)
        })
        .count();
    assert_eq!(declarations, 1);
    assert_eq!(h.server.seen.lock().unwrap().len(), 2);
    execution.shutdown().await.unwrap();
    h.close().await;
}

fn guarded(
    h: &Harness,
    decision: Option<ycoding_schema::guardrail::RuleDecision>,
    limit: u64,
    publish: ycoding_core::tools::policy::Publisher,
) -> Arc<ycoding_core::tools::context::policy::LeafPolicy> {
    let policy = h.fixture.policy.clone();
    let root = h.fixture.root.to_string_lossy().into_owned();
    let layers = Arc::new(move || {
        decision
            .map(|decision| {
                vec![ycoding_core::process::guardrails::CustomLayer {
                    rules: vec![ycoding_schema::guardrail::Rule {
                        id: "launch".into(),
                        source: ycoding_schema::guardrail::RuleSource::Custom,
                        decision,
                        actions: vec!["subagent".into()],
                        resources: vec!["*".into()],
                        reason: "Review the launch".into(),
                        priority: ycoding_schema::schema::Int::new(0).unwrap(),
                    }],
                    invalid_files: vec![],
                }]
            })
            .unwrap_or_default()
    });
    Arc::new(ycoding_core::tools::context::policy::LeafPolicy {
        permissions: policy.permissions.clone(),
        guardrails: ycoding_core::process::guardrails::Guardrails::new(
            h.fixture.authority.authority(),
            ycoding_core::process::guardrails::Settings {
                workdir: root.as_str().into(),
                custom: layers,
                enabled: true,
                limits: ycoding_core::process::guardrails::Limits {
                    subagents: limit,
                    ..Default::default()
                },
            },
            publish,
        ),
    })
}

#[compio::test]
async fn subagent_custom_guardrail_deny_and_capacity_rejection_produce_no_child_job_activation_or_model_effect()
 {
    for (decision, capacity) in [
        (Some(ycoding_schema::guardrail::RuleDecision::Deny), 8),
        (None, 0),
    ] {
        let h = Harness::new(TitleMode::Local, "{}").await;
        let policy = guarded(&h, decision, capacity, h.fixture.authority.publisher());
        let registration = h
            .registry
            .register(
                vec![("subagent".into(), Arc::new(h.subagent(policy)))],
                Options::direct(),
            )
            .unwrap();
        let before = h.unblocked_events();
        assert!(
            h.call(
                "subagent",
                r#"{"agent":"explore","description":"Review","prompt":"Review"}"#
            )
            .await
            .output
            .is_none()
        );
        assert_eq!(h.unblocked_events(), before);
        assert!(
            h.orchestration
                .list(&h.context().session_id)
                .unwrap()
                .is_empty()
        );
        assert!(h.jobs.list().is_empty());
        assert!(h.server.seen.lock().unwrap().is_empty());
        drop(registration);
        h.close().await;
    }
}

#[compio::test]
async fn cancelled_subagent_guardrail_review_releases_review_without_admitting_a_child() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let autonomy = autonomy::Service::new(h.fixture.authority.store.client());
    modes::guardrails(&autonomy, &h.context().session_id, modes::auto(false)).await;
    let before = h.events();
    let asked = Arc::new(WaitQueue::new());
    let signal = asked.clone();
    let original = h.fixture.authority.publisher();
    let policy = guarded(
        &h,
        Some(ycoding_schema::guardrail::RuleDecision::Ask),
        8,
        Arc::new(move |event| {
            let wake = event.type_ == "guardrail.asked";
            let result = original(event);
            if wake {
                signal.wake();
            }
            result
        }),
    );
    let registration = h
        .registry
        .register(
            vec![("subagent".into(), Arc::new(h.subagent(policy.clone())))],
            Options::direct(),
        )
        .unwrap();
    let context = h.context();
    let cancellation = context.cancellation.clone();
    let registry = h.registry.clone();
    let task = ycoding_core::exec::spawn(async move {
        registry
            .materialize(&[])
            .invoke(
                "subagent",
                parse_json(r#"{"agent":"explore","description":"Review","prompt":"Review"}"#)
                    .unwrap(),
                context,
            )
            .await
    });
    let _ = within(asked.wait()).await;
    let pending = policy
        .guardrails
        .for_session(&h.context().session_id)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0]
            .metadata
            .as_ref()
            .unwrap()
            .get(&"description".into()),
        Some(&JsonValue::String("Review".into()))
    );
    cancellation.cancel();
    assert!(within(task).await.unwrap().is_err());
    assert!(
        policy
            .guardrails
            .for_session(&h.context().session_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        h.orchestration
            .list(&h.context().session_id)
            .unwrap()
            .is_empty()
    );
    assert!(h.jobs.list().is_empty());
    assert_eq!(h.events(), before);
    assert!(h.server.seen.lock().unwrap().is_empty());
    drop(registration);
    h.close().await;
}

#[compio::test]
async fn subagent_strict_model_input_rejects_unknown_properties_before_effect() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    assert!(h.call("subagent", r#"{"agent":"explore","description":"Review","prompt":"Review","model":{"providerID":"openai","id":"gpt-reasoning","unknown":"do-not-echo"}}"#).await.output.is_none());
    assert!(
        h.orchestration
            .list(&h.context().session_id)
            .unwrap()
            .is_empty()
    );
    assert!(h.events().is_empty());
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn cancelled_subagent_durable_admission_settles_before_cancelling_the_child() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let entered = Arc::new(WaitQueue::new());
    let signal = entered.clone();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(Some(released));
    let client = h.fixture.authority.store.client();
    let original = h.fixture.authority.publisher();
    let blocker = Arc::new(Mutex::new(None));
    let blocked = blocker.clone();
    let policy = guarded(
        &h,
        None,
        8,
        Arc::new(move |event| {
            if event.type_ == "guardrail.decided" {
                let signal = signal.clone();
                let released = released.lock().unwrap().take().unwrap();
                let receipt = client
                    .submit(move |_| {
                        signal.wake();
                        released.recv().unwrap();
                        Ok(())
                    })
                    .unwrap();
                *blocked.lock().unwrap() = Some(ycoding_core::exec::spawn(receipt));
            }
            original(event)
        }),
    );
    let registration = h
        .registry
        .register(
            vec![("subagent".into(), Arc::new(h.subagent(policy)))],
            Options::direct(),
        )
        .unwrap();
    let context = h.context();
    let cancellation = context.cancellation.clone();
    let child =
        orchestration::Launch::new(&context.session_id, &context.source, &context.invocation_id)
            .child_id;
    let materialized = h.registry.materialize(&[]);
    let (result, ()) = futures_util::join!(
        materialized.invoke(
            "subagent",
            parse_json(r#"{"agent":"explore","description":"Review","prompt":"Review"}"#).unwrap(),
            context
        ),
        async {
            let _ = within(entered.wait()).await;
            cancellation.cancel();
            ycoding_core::exec::yield_now().await;
            release.send(()).unwrap();
        },
    );
    assert!(result.is_err());
    let blocker = blocker.lock().unwrap().take().unwrap();
    within(blocker).await.unwrap().unwrap();
    h.fixture
        .authority
        .store
        .submit(|_| Ok(()))
        .unwrap()
        .await
        .unwrap();
    let task = h
        .orchestration
        .get(&h.context().session_id, &child)
        .unwrap();
    assert_eq!(
        get(&task.encode(), "state"),
        &JsonValue::String("cancelled".into())
    );
    assert!(h.store.get(&child).unwrap().is_some());
    assert!(h.jobs.list().is_empty());
    drop(registration);
    h.close().await;
}

#[compio::test]
async fn helper_model_resolution_cancels_decision_title_image_and_generate_before_provider_effects()
{
    for kind in ["decision", "title", "image", "generate"] {
        let h = Harness::new(
            TitleMode::Model,
            r#"{"image_analyzer":{"model":"openai/gpt-reasoning"}}"#,
        )
        .await;
        h.untitle();
        h.prompt("First input", "first").await;
        h.models.credentials.create(
            "credential_fixture".into(), "openai".into(), None,
            ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"fixture-access","refresh":"fixture-refresh","expires":1}"#).unwrap()).unwrap(),
            0,
        ).await.unwrap();
        let models = Arc::new(Models {
            standalone: None,
            models: h.responses_models.clone(),
            credentials: h.models.credentials.clone(),
            auth: ycoding_core::resources::auth::Preparation {
                clients: BTreeMap::from([(
                    "openai".into(),
                    ycoding_core::resources::auth::Client::new(&h.server.url, "fixture").unwrap(),
                )]),
                antigravity: None,
                providers: None,
            },
            claude: None,
            store: h.store.clone(),
            settings: h.models.settings.clone(),
        });
        h.server.hold();
        let cancellation = Cancellation::default();
        let before = h.events();
        let generation = async {
            match kind {
                "decision" => {
                    let service = decision::Service {
                        generation: h.generation.clone(),
                        clock: h.clock.clone(),
                        store: h.store.clone(),
                        agents: h.agents.clone(),
                        models: models.clone(),
                        executor: h.executor.clone(),
                        flights: Default::default(),
                    };
                    assert_eq!(
                        service
                            .evaluate(
                                &parse_json(request()).unwrap(),
                                decision::Invocation {
                                    session_id: &h.context().session_id,
                                    input_id: None,
                                    attribution: ycoding_core::session::usage_attribution::Attribution::Unset,
                                    cancellation: &cancellation,
                                    invocation_key: None,
                                }
                            )
                            .await,
                        Err(decision::Error::Cancelled)
                    );
                }
                "title" => {
                    let service = title::Service::new(
                        h.store.clone(),
                        h.agents.clone(),
                        models.clone(),
                        h.executor.clone(),
                        h.generation.clone(),
                        h.clock.clone(),
                    );
                    service
                        .generate_for_first_prompt(
                            &h.store.get(&h.context().session_id).unwrap().unwrap(),
                            &cancellation,
                        )
                        .await
                        .unwrap();
                }
                "image" => {
                    let service = image_analyzer::Service::new(
                        h.config.clone(),
                        models.clone(),
                        h.executor.clone(),
                    );
                    assert_eq!(
                        service
                            .fallback_for_text_model(
                                &[image()],
                                &h.store.get(&h.context().session_id).unwrap().unwrap(),
                                None,
                                &cancellation
                            )
                            .await
                            .unwrap_err(),
                        "Image analysis cancelled"
                    );
                }
                _ => {
                    let mut service = h.generator();
                    service.models = models.clone();
                    assert!(matches!(
                        service
                            .generate(&h.context().session_id, "Generate".into(), &cancellation)
                            .await,
                        Err(generate::Error::Cancelled)
                    ));
                }
            }
        };
        let ((), ()) = futures_util::join!(generation, async {
            h.server.entered().await;
            cancellation.cancel();
        });
        let added = h
            .events()
            .into_iter()
            .filter(|event| !before.contains(event))
            .collect::<Vec<_>>();
        if kind == "decision" {
            assert_eq!(added.len(), 1, "{kind}");
            assert_eq!(
                added[0].type_.as_str(),
                Some("session.decision.audited.1"),
                "{kind}"
            );
            assert_eq!(
                get(&added[0].data, "outcome"),
                &JsonValue::String("cancelled".into()),
                "{kind}"
            );
        } else {
            assert!(added.is_empty(), "{kind}");
        }
        assert!(h.ledger().is_empty(), "{kind}");
        assert_eq!(h.server.seen.lock().unwrap().len(), 1, "{kind}");
        assert!(
            matches!(&h.server.seen.lock().unwrap()[0], JsonValue::String(body) if body.as_str().unwrap().contains("grant_type=refresh_token")),
            "{kind}"
        );
        h.models.credentials.shutdown().await.unwrap();
        h.close().await;
    }
}

#[compio::test]
async fn concurrent_decision_requests_account_each_physical_attempt_with_distinct_ordered_ledger_ordinals()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(answer().into()));
    let gate = h.server.hold();
    let registry = h.registry.materialize(&[]);
    let call = |call_id: &'static str| {
        let mut context = h.context();
        set_call(&mut context, call_id);
        within(registry.invoke("decision", parse_json(request()).unwrap(), context))
    };
    let (first, second, ()) = futures_util::join!(
        async { call("call_first").await.unwrap() },
        async { call("call_second").await.unwrap() },
        async {
            while h.server.seen.lock().unwrap().len() < 2 {
                h.server.entered().await;
            }
            gate.wake_all();
        }
    );
    assert!(first.output.is_some());
    assert!(second.output.is_some());
    let mut records = h.ledger();
    records.sort_by_key(|record| record.request);
    assert_eq!(
        records
            .iter()
            .map(|record| record.request)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_ne!(records[0].id, records[1].id);
    assert_eq!(h.server.seen.lock().unwrap().len(), 2);
    assert_eq!(
        h.store
            .get(&h.context().session_id)
            .unwrap()
            .unwrap()
            .tokens
            .input
            .get(),
        16.0
    );
    h.close().await;
}

#[compio::test]
async fn helper_stream_keeps_catalog_priced_zero_separate_from_unreported_price() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(answer().into()));
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    let agents = h.agents.snapshot();
    let agent = agents.get(&"decision".into()).unwrap();
    let mut resolved = h
        .models
        .role(&info, helper::Role::Decision, agent)
        .await
        .unwrap();
    resolved.info.cost = vec![
        ycoding_schema::model::Cost::decode(
            &parse_json(r#"{"input":0,"output":0,"cache":{"read":0,"write":0}}"#).unwrap(),
        )
        .unwrap(),
    ];
    let input_id = session_message::Id::new("msg_helper_input").unwrap();
    let request = helper::request(
        &info,
        &resolved,
        &agent.permissions,
        agent.system.iter().cloned().map(Into::into).collect(),
        vec![llm::Message::user("Judge")],
    );
    let streamed = helper::stream(
        &h.store,
        &h.executor,
        helper::StreamInput {
            generation: &h.generation,
            clock: &h.clock,
            session: &info,
            resolved: &resolved,
            agent,
            source: "decision",
            input_id: Some(&input_id),
            request,
            cancellation: &Cancellation::default(),
            byte_limit: Some(decision::judgment::BYTE_LIMIT),
            require_stop: true,
            attribution: ycoding_core::session::usage_attribution::Attribution::Unset,
        },
    )
    .await
    .unwrap();
    assert!(!streamed.failed);
    assert!(streamed.tokens.is_some());
    assert_eq!(h.ledger()[0].cost, Some(0.0));
    assert_eq!(
        h.ledger()[0].input_id.as_ref().unwrap().as_str(),
        Some("msg_helper_input")
    );
    assert_eq!(h.ledger()[0].cache_read_reported, Some(1));
    h.close().await;
}

#[compio::test]
async fn history_image_lowering_uses_verified_attachments_and_deduplicated_unexecuted_completed_tool_images()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let content = h.attachments.import(&[1, 2, 3]).unwrap();
    let user = session_message::Info::decode(
        &ObjectEncoder::new()
            .field("id", "msg_image")
            .field("type", "user")
            .field("text", "Inspect the image")
            .field(
                "files",
                &vec![
                    ObjectEncoder::new()
                        .field("content", &content)
                        .field("mime", "image/png")
                        .field("name", "photo.png")
                        .finish(),
                ],
            )
            .field(
                "time",
                &ObjectEncoder::new()
                    .field("created", &1.0)
                    .field("consumed", &1.0)
                    .finish(),
            )
            .finish(),
    )
    .unwrap();
    let assistant = session_message::Info::decode(&parse_json(r#"{"id":"msg_browser_image","type":"assistant","agent":"test","model":{"providerID":"openai","id":"gpt-reasoning"},"time":{"created":2,"completed":2},"content":[{"type":"tool","id":"call_image","name":"browser","executed":false,"time":{"created":2,"completed":2},"state":{"status":"completed","input":{},"structured":{},"content":[{"type":"file","uri":"data:image/png;base64,AQID","mime":"image/png","name":"screenshot.png"},{"type":"file","uri":"data:image/png;base64,AQID","mime":"image/png","name":"screenshot.png"}]}},{"type":"tool","id":"call_remote_image","name":"remote","executed":true,"time":{"created":2,"completed":2},"state":{"status":"completed","input":{},"structured":{},"content":[{"type":"file","uri":"data:image/png;base64,BAUG","mime":"image/png"}]}},{"type":"tool","id":"call_pending","name":"browser","time":{"created":2},"state":{"status":"running","input":{},"structured":{},"content":[{"type":"file","uri":"data:image/png;base64,BwgJ","mime":"image/png"}]}}]}"#).unwrap()).unwrap();
    let messages = vec![user, assistant];
    let collected = image_analyzer::collect(&messages, &h.attachments);
    assert_eq!(collected.inputs.len(), 2);
    assert_eq!(collected.tool_uris.len(), 1);
    assert_eq!(collected.inputs[0].bytes, [1, 2, 3]);
    assert_eq!(collected.inputs[1].bytes, [1, 2, 3]);
    let info = h.store.get(&h.context().session_id).unwrap().unwrap();
    let descriptions = h
        .image()
        .descriptions_for_history(
            &messages,
            &h.attachments,
            &info,
            None,
            &Cancellation::default(),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(
        descriptions.tools["data:image/png;base64,AQID"].contains("image analyzer not configured")
    );
    let replay = generate::Replay {
        model: info.model.unwrap(),
        metadata_key: "openai".into(),
        accounts: Default::default(),
        states: Default::default(),
        descriptions: descriptions.attachments,
        tool_descriptions: descriptions.tools,
    };
    let lowered = generate::lower(&messages, &h.attachments, &replay);
    assert!(
        lowered
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|part| if let llm::Part::Text(text) = part {
                Some(text.text.to_utf8().unwrap())
            } else {
                None
            })
            .any(|text| text.contains("image analyzer not configured"))
    );
    let tool = lowered
        .iter()
        .find(|message| message.role == llm::Role::Tool)
        .unwrap();
    let llm::Part::ToolResult(result) = &tool.content[0] else {
        panic!()
    };
    assert!(format!("{:?}", result.result).contains("image analyzer not configured"));
    assert!(
        !lowered
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| matches!(part, llm::Part::Media(_)))
    );
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn transient_generation_reads_session_instruction_entries_fresh_and_fences_the_location_without_mutation()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let mut generate = h.generator();
    let id = h.context().session_id;
    for guidance in ["Initial session guidance", "Revised session guidance"] {
        h.store
            .put_instruction_entry(
                &id,
                ycoding_schema::instruction_entry::Info::decode(
                    &ObjectEncoder::new()
                        .field("key", "guidance")
                        .field("value", guidance)
                        .finish(),
                )
                .unwrap(),
                1,
            )
            .await
            .unwrap();
        let before = h.events();
        let entries = h.store.instruction_entries(&id).unwrap();
        assert!(
            generate
                .generate(&id, "Private generation".into(), &Cancellation::default())
                .await
                .is_ok()
        );
        assert_eq!(h.events(), before);
        assert_eq!(h.store.instruction_entries(&id).unwrap(), entries);
        assert!(
            ycoding_schema::stringify_json(h.server.seen.lock().unwrap().last().unwrap())
                .contains(guidance)
        );
    }
    let before = h.events();
    generate.location = ycoding_schema::location::Ref::decode(
        &parse_json(r#"{"directory":"/another-location"}"#).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        generate
            .generate(&id, "Must not escape".into(), &Cancellation::default())
            .await,
        Err(generate::Error::Cancelled)
    ));
    assert_eq!(h.server.seen.lock().unwrap().len(), 2);
    assert_eq!(h.events(), before);
    assert!(h.ledger().is_empty());
    h.close().await;
}

async fn w40_decide(
    attribution: ycoding_core::session::usage_attribution::Attribution,
) -> Option<JsonValue> {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.prompt("First input", "first").await;
    h.server.set(Reply::Text(answer().into()));
    let context = Context {
        attribution,
        ..h.context()
    };
    let result = within(h.registry.materialize(&[]).invoke(
        "decision",
        parse_json(request()).unwrap(),
        context,
    ))
    .await
    .unwrap();
    assert!(result.output.is_some());
    let ledger = h.ledger();
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].source.as_str(), Some("decision"));
    let anchor = ledger[0]
        .usage_anchor
        .as_ref()
        .map(|anchor| anchor.value().clone());
    h.close().await;
    anchor
}

#[compio::test]
async fn w40_a_nested_decision_inherits_the_in_flight_request_anchor_not_the_current_prompt() {
    use ycoding_core::session::usage_attribution::Attribution;
    let ambient = ycoding_schema::usage_anchor::Ref::decode(
        &parse_json(r#"{"sessionID":"ses_other","inputID":"msg_other"}"#).unwrap(),
    )
    .unwrap();
    assert_eq!(
        w40_decide(Attribution::Anchored(ambient)).await,
        Some(parse_json(r#"{"sessionID":"ses_other","inputID":"msg_other"}"#).unwrap())
    );
}

#[compio::test]
async fn w40_a_nested_decision_preserves_a_resolved_none_ambient_despite_a_current_prompt() {
    use ycoding_core::session::usage_attribution::Attribution;
    assert_eq!(w40_decide(Attribution::Unanchored).await, None);
}

#[compio::test]
async fn w40_a_decision_without_an_ambient_anchor_takes_the_current_prompt() {
    use ycoding_core::session::usage_attribution::Attribution;
    assert_eq!(
        w40_decide(Attribution::Unset).await,
        Some(parse_json(r#"{"sessionID":"ses_tool","inputID":"msg_first"}"#).unwrap())
    );
}

fn graded_route_request() -> &'static str {
    r#"{"provider":"agent","request":{"state":{"action":"read"},"questions":[{"type":"choice","name":"route","instructions":"Grade every option","grade":true,"choices":[{"value":"keep-current"},{"value":"review"}]}]}}"#
}

fn graded_route_answer() -> String {
    r#"{"decisions":{"version":1,"answers":[{"name":"route","type":"choice","answer":null,"choice":null,"score":null,"confidence":0,"grades":[{"choice":"keep-current","confidence":0.2,"evidence":"No mutation planned"},{"choice":"review","confidence":0.8,"evidence":"Read only"}]}]}}"#.into()
}

#[compio::test]
async fn decision_graded_choice_returns_grades_without_a_pick_from_one_helper_call_with_usage_accounting()
 {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(graded_route_answer()));
    let result = h.call("decision", graded_route_request()).await;
    let response = get(output(&result), "response");
    assert_eq!(get(response, "answers"), &parse_json(r#"[{"name":"route","type":"choice","answer":null,"choice":null,"score":null,"confidence":0,"grades":[{"choice":"keep-current","confidence":0.2,"evidence":"No mutation planned"},{"choice":"review","confidence":0.8,"evidence":"Read only"}]}]"#).unwrap());
    let ledger = h.ledger();
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].source.as_str(), Some("decision"));
    assert_eq!(
        ledger[0].tokens.value(),
        &parse_json(r#"{"input":8,"output":5,"reasoning":2,"cache":{"read":4,"write":0}}"#)
            .unwrap()
    );
    {
        let seen = h.server.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let serialized = ycoding_schema::stringify_json(&seen[0]);
        let wire: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        let prompt = wire["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(prompt.contains(r#""grade":true"#), "{serialized}");
        assert!(
            serialized.contains("do not select a winner"),
            "{serialized}"
        );
        assert!(!serialized.contains("\"tools\":[{"));
    }
    assert!(!result.output.as_ref().unwrap().content.iter().any(|content| matches!(content, ycoding_schema::llm::ToolContent::Text(text) if text.text.to_utf8().unwrap().contains("Treat refusal as uncertainty"))));
    h.close().await;
}

#[compio::test]
async fn decision_graded_choice_with_a_pick_or_missing_grades_fails_closed_after_bounded_provider_attempts()
 {
    for reply in [
        answer().to_string(),
        r#"{"decisions":{"version":1,"answers":[{"name":"route","type":"choice","answer":null,"choice":null,"score":null,"confidence":0,"grades":[{"choice":"review","confidence":0.8,"evidence":"Read only"}]}]}}"#.into(),
    ] {
        let h = Harness::new(TitleMode::Local, "{}").await;
        h.server.set(Reply::Text(reply));
        assert!(h.call("decision", graded_route_request()).await.output.is_none());
        {
            let seen=h.server.seen.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert_eq!(seen[0],seen[1]);
        }
        assert_eq!(h.ledger().len(), 2);
        h.close().await;
    }
}

#[compio::test]
async fn decision_graded_refusal_remains_uncertainty() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    h.server.set(Reply::Text(refusal_answer().into()));
    let result = h.call("decision", graded_route_request()).await;
    assert!(result.output.as_ref().unwrap().content.iter().any(|content| matches!(content, ycoding_schema::llm::ToolContent::Text(text) if text.text.to_utf8().unwrap().contains("Treat refusal as uncertainty"))));
    assert_eq!(h.server.seen.lock().unwrap().len(), 1);
    h.close().await;
}

#[compio::test]
async fn a_required_question_waits_for_its_answer_without_a_deadline() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let forms = Forms::new(
        h.fixture.authority.authority(),
        h.fixture.authority.publisher(),
    );
    let tool = Arc::new(ycoding_core::tools::builtin::question::Question {
        forms: forms.clone(),
        policy: h.fixture.policy.clone(),
    });
    let registration = h
        .registry
        .register(vec![("question".into(), tool)], Options::direct())
        .unwrap();
    let (result, ()) = futures_util::join!(
        h.call(
            "question",
            r#"{"questions":[{"header":"Review","question":"Approve?","options":[]}]}"#,
        ),
        async {
            let pending = loop {
                if let Some(pending) = forms.list(None).into_iter().next() {
                    break pending;
                }
                ycoding_core::exec::yield_now().await;
            };
            forms
                .reply(
                    &pending.id,
                    ycoding_schema::form::Answer::decode(&parse_json(r#"{"q0":"Yes"}"#).unwrap())
                        .unwrap(),
                )
                .unwrap();
        }
    );
    assert_eq!(
        output(&result),
        &parse_json(r#"{"answers":[["Yes"]]}"#).unwrap()
    );
    assert!(
        matches!(&result.result, llm::ToolResultValue::Text(JsonValue::String(text)) if text.to_utf8().unwrap().contains("Questions answered") && !text.to_utf8().unwrap().contains("best judgment"))
    );
    assert!(forms.list(None).is_empty());
    assert!(h.server.seen.lock().unwrap().is_empty());
    drop(registration);
    h.close().await;
}

fn set_call(context: &mut ycoding_core::tools::context::Context, call: &str) {
    let message_id = context.assistant().unwrap().message_id.clone();
    context.source = ycoding_schema::tool_invocation::Source::Assistant(
        ycoding_schema::tool_invocation::AssistantSource {
            message_id,
            call_id: call.into(),
        },
    );
    context.invocation_id = call.into();
}

#[compio::test]
async fn session_control_reads_and_changes_only_current_metadata() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let id = h.context().session_id;
    let first = h.call("session_control", r#"{"action":"get"}"#).await;
    assert!(first.output.is_some(), "{:?}", first.result);
    assert_eq!(text(get(output(&first), "sessionID")), "ses_tool");
    assert_eq!(text(get(output(&first), "title")), "authority");
    assert_eq!(
        text(get(get(output(&first), "model"), "id")),
        "gpt-reasoning"
    );
    let readback = output(&first);
    for (key, mode) in [
        ("permissions", "auto"),
        ("guardrails", "auto"),
        ("answers", "manual"),
        ("execution", "sandboxed"),
    ] {
        assert_eq!(text(get(readback, key)), mode);
    }
    for key in ["defer", "archived", "suspended", "revert"] {
        assert_eq!(get(readback, key), &JsonValue::Bool(false));
    }
    assert_eq!(get(readback, "pendingInput"), &JsonValue::Bool(false));
    assert_eq!(get(readback, "openReviews"), &JsonValue::Number(0.0));
    let snapshot = autonomy::Service::new(h.fixture.authority.store.client())
        .snapshot(&id)
        .unwrap();
    for key in [
        "goal",
        "profileBinding",
        "credentialID",
        "permissionCeiling",
    ] {
        assert!(!ycoding_schema::stringify_json(readback).contains(key));
    }
    let rename = r#"{"action":"rename","expectedTitle":"authority","title":"Deliver parser"}"#;
    h.fixture.deny("session_control", "rename");
    assert!(h.call("session_control", rename).await.output.is_none());
    h.fixture.authority.rules.lock().unwrap().pop();
    for invalid in [
        r#"{"action":"rename","expectedTitle":"authority","title":" "}"#,
        r#"{"action":"pin","sessionID":"ses_other"}"#,
        r#"{"action":"rename","title":"Bad"}"#,
        r#"{"action":"autonomy","permissions":"auto"}"#,
    ] {
        assert!(h.call("session_control", invalid).await.output.is_none());
    }
    assert!(
        !h.registry
            .materialize_external(&[])
            .definitions
            .iter()
            .any(|tool| matches!(tool.name.as_str(), Some("goal" | "session_control")))
    );
    let changed = h.call("session_control", rename).await;
    assert_eq!(text(get(output(&changed), "title")), "Deliver parser");
    assert!(h.call("session_control", rename).await.output.is_none());
    for (action, pinned) in [("pin", true), ("unpin", false)] {
        let result = h
            .call("session_control", &format!(r#"{{"action":"{action}"}}"#))
            .await;
        assert_eq!(get(output(&result), "pinned"), &JsonValue::Bool(pinned));
        assert_eq!(
            h.store.get(&id).unwrap().unwrap().time.pinned.is_some(),
            pinned
        );
    }
    let input = r#"{"todos":[{"content":"Verify","status":"pending","priority":"high"}]}"#;
    assert!(h.call("todowrite", input).await.output.is_some());
    let todos = h.call("session_control", r#"{"action":"todos"}"#).await;
    assert_eq!(
        get(output(&todos), "todos"),
        get(&parse_json(input).unwrap(), "todos")
    );
    assert!(h.store.pending_list(&id).unwrap().is_empty());
    assert_eq!(
        autonomy::Service::new(h.fixture.authority.store.client())
            .snapshot(&id)
            .unwrap(),
        snapshot
    );
    h.close().await;
}

#[compio::test]
async fn compaction_advisor_trusts_the_observed_downstream_pressure_over_the_transcript_estimate() {
    let h = Harness::new(TitleMode::Local, "{}").await;
    let session_id = h.context().session_id;
    let resolved = h
        .models
        .resolve(
            &h.store.get(&session_id).unwrap().unwrap(),
            &ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"gpt-reasoning"}"#).unwrap(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let mut request = llm::Request::new(resolved.model);
    request.messages = vec![llm::Message::user("transcript ".repeat(280))];
    let estimate =
        ycoding_core::session::compaction_gate::estimated_provider_input_tokens(&request);
    assert!((700..950).contains(&estimate), "{estimate}");
    let advisor = Advisor::new(
        h.store.clone(),
        ycoding_core::session::compaction_policy::Resolved {
            context_safety_margin_tokens: 50,
            advisory: ycoding_core::session::compaction_policy::Advisory::Thresholds {
                consider_percent: 70,
                strongly_advised_percent: 90,
            },
            ..Default::default()
        },
    );
    let observed = advisor
        .observe(
            conversation_compact::Context {
                session: &session_id,
                agent: &"test".into(),
                capabilities: Some(ycoding_core::session::context_pressure::Capabilities {
                    context_window_tokens: 1_000,
                    max_output_tokens: 0,
                    context_safety_margin_tokens: 50,
                }),
                request: &request,
                observed_input_tokens: Some(260),
            },
            |_, _| panic!("26% downstream pressure must not admit advisory compaction"),
        )
        .await
        .unwrap();
    assert!(observed.is_none());
    h.close().await;
}
