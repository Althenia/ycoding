use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};
use ycoding_core::{
    resources::{
        agent, attachment_store,
        catalog::{Catalog, models_dev},
        credential, model,
    },
    session::{
        run_coordinator::Coordinator,
        runner::{Local, Services, WallClock},
        store::Service,
    },
    tools::registry::Registry,
};
use ycoding_schema::{DomainDecode, parse_json, session, session_message, session_pending};
#[path = "session_support/guardrails.rs"]
mod guardrails;
#[path = "session_support/mod.rs"]
mod support;
#[allow(dead_code)]
mod tool_fixture {
    include!("tool_fixture.rs");
}
async fn server(
    replies: Vec<&'static str>,
) -> (
    String,
    mpsc::UnboundedReceiver<ycoding_schema::JsonValue>,
    tokio::task::JoinHandle<()>,
) {
    server_status(replies.into_iter().map(|reply| (200, reply)).collect()).await
}

async fn server_status(
    replies: Vec<(u16, &'static str)>,
) -> (
    String,
    mpsc::UnboundedReceiver<ycoding_schema::JsonValue>,
    tokio::task::JoinHandle<()>,
) {
    server_headers(
        replies
            .into_iter()
            .map(|(status, reply)| (status, "", reply))
            .collect(),
    )
    .await
}

async fn server_headers(
    replies: Vec<(u16, &'static str, &'static str)>,
) -> (
    String,
    mpsc::UnboundedReceiver<ycoding_schema::JsonValue>,
    tokio::task::JoinHandle<()>,
) {
    server_headers_gated(replies, None).await
}

async fn server_headers_gated(
    replies: Vec<(u16, &'static str, &'static str)>,
    mut gate: Option<tokio::sync::oneshot::Receiver<()>>,
) -> (
    String,
    mpsc::UnboundedReceiver<ycoding_schema::JsonValue>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        for (status, extra, reply) in replies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            let boundary = loop {
                let read = stream.read(&mut buffer).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
                if let Some(boundary) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                    break boundary + 4;
                }
            };
            let header = std::str::from_utf8(&request[..boundary]).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            while request.len() - boundary < length {
                let read = stream.read(&mut buffer).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            let mut body =
                parse_json(std::str::from_utf8(&request[boundary..boundary + length]).unwrap())
                    .unwrap();
            if let ycoding_schema::JsonValue::Object(body) = &mut body {
                body.insert(
                    "_testAuthorization".into(),
                    ycoding_schema::JsonValue::String(
                        std::str::from_utf8(&request[..boundary])
                            .unwrap()
                            .lines()
                            .find_map(|line| {
                                line.split_once(':')
                                    .filter(|(key, _)| key.eq_ignore_ascii_case("authorization"))
                                    .map(|(_, value)| value.trim())
                            })
                            .unwrap_or("")
                            .into(),
                    ),
                );
            }
            if let (ycoding_schema::JsonValue::Object(body), Some(variant)) = (
                &mut body,
                std::str::from_utf8(&request[..boundary])
                    .unwrap()
                    .lines()
                    .find_map(|line| {
                        line.split_once(':')
                            .filter(|(key, _)| key.eq_ignore_ascii_case("x-fixture-variant"))
                            .map(|(_, value)| value.trim().to_owned())
                    }),
            ) {
                body.insert(
                    "_testVariant".into(),
                    ycoding_schema::JsonValue::String(variant.into()),
                );
            }
            send.send(body).unwrap();
            if let Some(gate) = gate.take() {
                gate.await.unwrap();
            }
            let response = format!(
                "HTTP/1.1 {status} Response\r\nContent-Type: {}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{reply}",
                if status == 200 {
                    "text/event-stream"
                } else {
                    "application/json"
                },
                reply.len() + usize::from(extra.contains("x-fixture-truncate: true"))
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (address, receive, task)
}

fn local_services(
    store: &ycoding_store::Store,
    catalog: Catalog,
    agents: Vec<ycoding_schema::agent::Info>,
    registry: Arc<Registry>,
    clock: Arc<dyn ycoding_core::session::runner::Clock>,
    instructions: Vec<ycoding_core::instructions::Source>,
) -> Local {
    Local::new(fixture_services(
        store,
        catalog,
        agents,
        registry,
        clock,
        instructions,
    ))
}

fn fixture_services(
    store: &ycoding_store::Store,
    catalog: Catalog,
    agents: Vec<ycoding_schema::agent::Info>,
    registry: Arc<Registry>,
    clock: Arc<dyn ycoding_core::session::runner::Clock>,
    instructions: Vec<ycoding_core::instructions::Source>,
) -> Services {
    Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        store: Service::new(store.client()),
        events: ycoding_core::event_feed::Feed::attach(&store.client()),
        location: ycoding_schema::location::Ref::decode(
            &parse_json(r#"{"directory":"/project"}"#).unwrap(),
        )
        .unwrap(),
        models: Arc::new(model::Resolver::new(catalog)),
        agents: ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(
            agents,
        )),
        credentials: credential::Service::new(store.client()),
        tools: registry,
        attachments: Arc::new(
            attachment_store::Store::new(std::env::temp_dir().join("ycoding-runner-attachments"))
                .unwrap(),
        ),
        instructions,
        analysis: None,
        clock,
        executor: Arc::new(ycoding_ai::route::Executor::new(
            ycoding_ai::route::Executor::http_client().unwrap(),
        )),
        compaction: Default::default(),
        guardrails: guardrails::guardrails(store),
        helpers: Default::default(),
        cursor: None,
        skill_resolver: None,
        snapshots: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
        claude: None,
        auth: None,
    }
}

fn registry() -> Arc<Registry> {
    Arc::new(Registry::new(
        Arc::new(ycoding_core::resources::tool_output_store::Store::new(
            &ycoding_core::resources::config::Roots::development(
                &std::env::temp_dir().join("ycoding-runner-output"),
            )
            .unwrap(),
        )),
        None,
        Default::default(),
        Arc::new(|left, right| left.cmp(right)),
    ))
}

async fn admit(service: &Service) {
    admit_input(service, "input", "Answer the prompt", "steer").await;
}

async fn admit_input(service: &Service, name: &str, text: &str, delivery: &str) {
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new(format!("msg_{name}")).unwrap(),
            session_id: session::Id::new("ses_one").unwrap(),
            input: session_pending::Message::decode(
                &parse_json(&format!(
                    r#"{{"type":"user","data":{{"text":"{text}"}},"delivery":"{delivery}"}}"#
                ))
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new(format!("evt_{name}")).unwrap(),
            created: 1,
        })
        .await
        .unwrap();
}

const RESPONSES_EMPTY: &str = "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_empty\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":0,\"total_tokens\":1}}}\n\n";
const RESPONSES_TOOL: &str = "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_recovery\",\"call_id\":\"call_recovery\",\"type\":\"function_call\",\"name\":\"echo\",\"arguments\":\"\",\"status\":\"in_progress\"}}\n\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_recovery\",\"delta\":\"{\\\"value\\\":\\\"must-not-run\\\"}\"}\n\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"fc_recovery\",\"call_id\":\"call_recovery\",\"type\":\"function_call\",\"name\":\"echo\",\"arguments\":\"{\\\"value\\\":\\\"must-not-run\\\"}\",\"status\":\"completed\"}}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_tool\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n";

fn responses_registry(
    calls: Arc<std::sync::atomic::AtomicUsize>,
) -> (Arc<Registry>, ycoding_core::tools::registry::Registration) {
    let registry = registry();
    let registration = registry.register(vec![("echo".into(), Arc::new(ycoding_core::tools::registry::DynamicTool::new("Echo input", parse_json(r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}"#).unwrap(), None, None, move |input, _context| {
        let calls = calls.clone();
        Box::pin(async move { calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst); Ok(ycoding_ai::llm::ToolOutput { structured: input, content: Vec::new() }) })
    })))], ycoding_core::tools::registry::Options::direct()).unwrap();
    (registry, registration)
}

fn responses_local_with_registry(
    store: &ycoding_store::Store,
    endpoint: &str,
    registry: Arc<Registry>,
) -> Local {
    responses_local_with_agent(store, endpoint, registry, agent::empty("build".into()))
}

fn responses_local_with_agent(
    store: &ycoding_store::Store,
    endpoint: &str,
    registry: Arc<Registry>,
    agent: ycoding_schema::agent::Info,
) -> Local {
    responses_local_with_sources(store, endpoint, registry, agent, vec![])
}

fn responses_local_with_sources(
    store: &ycoding_store::Store,
    endpoint: &str,
    registry: Arc<Registry>,
    agent: ycoding_schema::agent::Info,
    sources: Vec<ycoding_core::instructions::Source>,
) -> Local {
    responses_local_with_mode(store, endpoint, registry, agent, sources, true)
}

fn responses_local_with_mode(
    store: &ycoding_store::Store,
    endpoint: &str,
    registry: Arc<Registry>,
    agent: ycoding_schema::agent::Info,
    sources: Vec<ycoding_core::instructions::Source>,
    stateless: bool,
) -> Local {
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai","api":"https://api.openai.com/v1","models":{"gpt-5.5":{"id":"gpt-5.5","name":"Responses Model","release_date":"2026-01-01","attachment":false,"reasoning":false,"temperature":true,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#).unwrap(),
        )
        .unwrap(),
    );
    catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-5.5"}},"providers":{{"openai":{{"package":"@ai-sdk/openai","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#)).unwrap()]).unwrap();
    let mut services = fixture_services(
        store,
        catalog,
        vec![agent],
        registry,
        Arc::new(WallClock),
        sources,
    );
    let directory = std::path::PathBuf::from("/project");
    if stateless {
        services.configuration = Some(Arc::new(
            ycoding_core::resources::config::Configuration::load(
                ycoding_core::resources::config::LoadOptions {
                    roots: ycoding_core::resources::config::Roots::development(&directory).unwrap(),
                    directory,
                    project: false,
                    file: None,
                    content: Some(
                        r#"{"efficiency":{"openai_responses_state":"stateless"}}"#.into(),
                    ),
                    env: Default::default(),
                },
            )
            .unwrap(),
        ));
    }
    Local::new(services)
}

#[tokio::test]
async fn responses_stored_continuation_sends_only_tool_result_delta() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (tools, _registration) = responses_registry(calls.clone());
    let (endpoint, mut requests, server) = server(vec![RESPONSES_TOOL, RESPONSES_TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_mode(
        &store,
        &endpoint,
        tools,
        agent::empty("build".into()),
        vec![],
        false,
    )));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    let second: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    assert_eq!(second["previous_response_id"], "resp_tool");
    assert_eq!(first["instructions"], second["instructions"]);
    assert_eq!(first["tools"], second["tools"]);
    assert_eq!(
        second["input"],
        serde_json::json!([{"type":"function_call_output","call_id":"call_recovery","output":"{\"value\":\"must-not-run\"}"}])
    );
    let mut reconstructed = first["input"].as_array().unwrap().clone();
    let original = reconstructed.clone();
    reconstructed.push(serde_json::json!({"type":"function_call","call_id":"call_recovery","name":"echo","arguments":"{\"value\":\"must-not-run\"}","id":"fc_recovery"}));
    reconstructed.extend(second["input"].as_array().unwrap().clone());
    assert!(reconstructed.starts_with(&original));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

fn initial_context(store: &ycoding_store::Store) {
    store
        .submit(|tx| {
            ycoding_store::session::RevisionTable::insert(
                tx,
                &ycoding_store::session::Revision {
                    session_id: "ses_one".into(),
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
                    session_id: "ses_one".into(),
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
        .wait()
        .unwrap();
}

const RESPONSES_TEXT: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_reply\",\"delta\":\"Answer\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_text\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}}\n\n";
const RESPONSES_CACHED: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_reply\",\"delta\":\"Answer\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_text\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"input_tokens_details\":{\"cached_tokens\":2}}}}\n\n";
const RESPONSES_REASONING: &str =
    include_str!("../../ai/tests/fixtures/openai-responses-reasoning.sse");

fn assert_prefix(
    first: &ycoding_schema::JsonValue,
    next: &ycoding_schema::JsonValue,
    transition: &str,
) {
    let first: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(first)).unwrap();
    let next: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(next)).unwrap();
    assert_eq!(
        first.get("instructions"),
        next.get("instructions"),
        "{transition}: instructions changed"
    );
    assert_eq!(
        first.get("tools"),
        next.get("tools"),
        "{transition}: tools changed"
    );
    let before = first["input"].as_array().unwrap();
    let after = next["input"].as_array().unwrap();
    for (index, item) in before.iter().enumerate() {
        assert_eq!(
            Some(item),
            after.get(index),
            "{transition}: first differing input index {index}"
        );
    }
}

#[tokio::test]
async fn responses_tool_round_and_empty_recovery_keep_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (tools, _registration) = responses_registry(calls.clone());
    let (endpoint, mut requests, server) =
        server(vec![RESPONSES_TOOL, RESPONSES_EMPTY, RESPONSES_TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_registry(
        &store, &endpoint, tools,
    )));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first = requests.recv().await.unwrap();
    let second = requests.recv().await.unwrap();
    let third = requests.recv().await.unwrap();
    assert_prefix(&first, &second, "tool result");
    assert_prefix(&second, &third, "empty recovery");
    let first: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&first)).unwrap();
    let second: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&second)).unwrap();
    let offset = first["input"].as_array().unwrap().len();
    assert_eq!(second["input"][offset]["type"], "function_call");
    assert_eq!(second["input"][offset + 1]["type"], "function_call_output");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_queued_input_and_session_state_extend_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, mut requests, server) = server(vec![RESPONSES_TEXT, RESPONSES_TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_registry(
        &store,
        &endpoint,
        registry(),
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let first = requests.recv().await.unwrap();
    store
        .submit(|tx| {
            ycoding_store::session::TodoTable::insert(
                tx,
                &ycoding_store::session::Todo {
                    session_id: "ses_one".into(),
                    content: "Synthetic observation".into(),
                    status: "pending".into(),
                    priority: "high".into(),
                    position: 0,
                    time_created: 1,
                    time_updated: 1,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    admit_input(&service, "queued", "Queued input", "queue").await;
    coordinator.run(&id).await.unwrap();
    let second = requests.recv().await.unwrap();
    assert_prefix(&first, &second, "queued input and session state");
    let wire = ycoding_schema::stringify_json(&second);
    assert!(wire.contains("Synthetic observation"));
    assert!(wire.contains("Queued input"));
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_team_view_change_appends_after_prior_input() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, mut requests, server) = server(vec![RESPONSES_TEXT, RESPONSES_TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_registry(
        &store,
        &endpoint,
        registry(),
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let first = requests.recv().await.unwrap();
    store
        .submit(|tx| ycoding_store::session::TaskTable::insert(tx, &child_task("running", 1)))
        .unwrap()
        .await
        .unwrap();
    admit_input(&service, "team", "Observe team", "steer").await;
    coordinator.run(&id).await.unwrap();
    let second = requests.recv().await.unwrap();
    assert_prefix(&first, &second, "team observation");
    assert!(ycoding_schema::stringify_json(&second).contains("child work"));
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_replayed_reasoning_stays_at_its_original_position() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, mut requests, server) =
        server(vec![RESPONSES_REASONING, RESPONSES_TEXT, RESPONSES_TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_registry(
        &store,
        &endpoint,
        registry(),
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let first = requests.recv().await.unwrap();
    admit_input(&service, "next", "Next input", "steer").await;
    coordinator.run(&id).await.unwrap();
    let second = requests.recv().await.unwrap();
    admit_input(&service, "last", "Last input", "steer").await;
    coordinator.run(&id).await.unwrap();
    let third = requests.recv().await.unwrap();
    assert_prefix(&first, &second, "reasoning replay");
    assert_prefix(&second, &third, "persisted reasoning");
    assert!(ycoding_schema::stringify_json(&second).contains("encrypted_content"));
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_recall_slot_keeps_recalled_memory_at_its_original_position() {
    recall_slot(false).await;
}

#[tokio::test]
async fn anthropic_recall_slot_keeps_recalled_memory_at_its_original_position() {
    recall_slot(true).await;
}

async fn recall_slot(anthropic: bool) {
    use ycoding_core::resources::memory::{Options, Repository, Scope, Service as Memory};
    use ycoding_core::tools::policy::{Authority, permissions::Permissions};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "ycoding-prefix-recall-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    std::fs::create_dir(root.join(".git")).unwrap();
    let memory = Arc::new(
        Memory::new(Options {
            home: root.clone(),
            data: root.join("data"),
            directory: root.clone(),
            repository: Some(Repository {
                directory: root.clone(),
                common_directory: root.join(".git"),
                worktrees: vec![root.clone()],
            }),
            limits: Default::default(),
        })
        .unwrap(),
    );
    memory
        .write(
            Scope::Repository,
            "fixture/renderer-backend",
            "---\ntype: Decision\n---\nThe renderer fixture shares one backend harness.\n",
            None,
            false,
        )
        .await
        .unwrap();
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    let rules = ycoding_schema::permission::Ruleset::decode(&parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
    let authority = Authority {
        store: store.client(),
        agents: Arc::new(move |_| Some(("build".into(), rules.clone()))),
    };
    let recall = ycoding_core::session::recall::Context {
        memory: memory.clone(),
        permissions: Permissions::new(
            authority,
            ycoding_schema::project_id::ProjectId::new("prj_one").unwrap(),
            Arc::new(|_| Ok(())),
        ),
    };
    let fixture = tool_fixture::ToolFixture::new();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (tools, _echo) = responses_registry(calls);
    let _registration = tools
        .register(
            vec![(
                "memory".into(),
                Arc::new(ycoding_core::tools::builtin::memory::Memory {
                    service: memory.clone(),
                    sessions: None,
                    policy: fixture.policy.clone(),
                }),
            )],
            ycoding_core::tools::registry::Options::direct(),
        )
        .unwrap();
    admit_input(
        &service,
        "input",
        "renderer fixture shared backend harness",
        "steer",
    )
    .await;
    let replies = if anthropic {
        vec![ANTHROPIC_TOOL, THINKING]
    } else {
        vec![RESPONSES_TOOL, RESPONSES_TEXT]
    };
    let (endpoint, mut requests, server) = server(replies).await;
    let local = if anthropic {
        anthropic_local(&store, &endpoint, "fixture", tools)
    } else {
        responses_local_with_registry(&store, &endpoint, tools)
    };
    let coordinator = Coordinator::new(Arc::new(local.with_recall(recall)));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first = requests.recv().await.unwrap();
    let second = requests.recv().await.unwrap();
    assert!(
        ycoding_schema::stringify_json(&first)
            .contains("renderer fixture shares one backend harness")
    );
    if anthropic {
        let first = serde_json::from_str(&ycoding_schema::stringify_json(&first)).unwrap();
        let second = serde_json::from_str(&ycoding_schema::stringify_json(&second)).unwrap();
        assert_anthropic_prefix(&first, &second);
    } else {
        assert_prefix(&first, &second, "recall slot");
    }
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
    drop(coordinator);
    drop(_registration);
    fixture.cleanup();
    drop(memory);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn responses_compaction_starts_a_new_prefix_epoch() {
    use ycoding_core::session::{
        compaction, compaction_execution, compaction_job, compaction_policy, runner::Clock,
    };
    use ycoding_schema::DomainEncode;
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit_input(
        &service,
        "input",
        &"Synthetic compaction input ".repeat(400),
        "steer",
    )
    .await;
    let (endpoint, mut requests, server) = server(vec![RESPONSES_TEXT, RESPONSES_TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_registry(
        &store,
        &endpoint,
        registry(),
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let _first = requests.recv().await.unwrap();
    let history = service.model_history(&id).unwrap();
    let boundary = history.last().unwrap();
    let policy = compaction_policy::Resolved {
        keep_recent_messages: 0,
        ..Default::default()
    };
    let encoded = boundary.message.encode();
    let ycoding_schema::JsonValue::Object(fields) = encoded else {
        panic!("message must be an object")
    };
    let boundary_id = session_message::Id::decode(fields.get(&"id".into()).unwrap()).unwrap();
    let job = service
        .compaction_admit(
            compaction_job::AdmitInput {
                id: None,
                session: id.clone(),
                trigger: ycoding_schema::session_compaction::Trigger::Mandatory,
                requested_through_message: boundary_id,
                requested_through_seq: boundary.seq,
                base_context_revision: service
                    .continuation_authority(&id)
                    .await
                    .unwrap()
                    .context_revision,
                target_max_input_tokens: 32_000,
                config_digest: compaction_policy::admission_digest(&policy),
                pressure: None,
            },
            WallClock.now(),
        )
        .await
        .unwrap();
    let builder = |job: ycoding_store::session::Job| -> compaction_execution::ManifestFuture<'_> {
        let service = &service;
        let policy = &policy;
        Box::pin(async move {
            compaction::manifest(compaction::Input {
                store: service,
                job: &job,
                policy,
                helper_context_window: None,
                generate: None,
                live_state: &|_| Ok(compaction::LiveState::default()),
            })
            .await
        })
    };
    let settled = compaction_execution::run(
        &service,
        &WallClock,
        &ycoding_schema::session_compaction::Id::decode(&job.id.encode()).unwrap(),
        &builder,
    )
    .await
    .unwrap();
    assert_eq!(settled.status.as_str(), Some("ended"), "{settled:?}");
    admit_input(&service, "compacted", "After compaction", "steer").await;
    coordinator.run(&id).await.unwrap();
    let _next = requests.recv().await.unwrap();
    let rows = ycoding_store::resources::requests(
        &store.snapshot().unwrap(),
        &"ses_one".into(),
        ycoding_store::IndexOrder::Ascending,
        None,
        10,
    )
    .unwrap();
    assert_eq!(
        rows.last().unwrap().record.invalidation.as_str(),
        Some("compaction-reset")
    );
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_move_and_revert_are_not_reported_as_stable_hits() {
    for kind in ["session.moved.1", "session.revert.committed.1"] {
        let store = support::store();
        initial_context(&store);
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, mut requests, server) =
            server(vec![RESPONSES_CACHED, RESPONSES_CACHED, RESPONSES_CACHED]).await;
        let coordinator = Coordinator::new(Arc::new(responses_local_with_registry(
            &store,
            &endpoint,
            registry(),
        )));
        let id = session::Id::new("ses_one").unwrap();
        coordinator.run(&id).await.unwrap();
        let _ = requests.recv().await.unwrap();
        store
            .submit(move |tx| {
                ycoding_store::session::append(
                    tx,
                    &ycoding_store::session::NewEvent {
                        id: "evt_reset".into(),
                        aggregate_id: "ses_one".into(),
                        created: 1,
                        type_: kind.into(),
                        data: parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
                    },
                    None,
                )?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        admit_input(&service, "next", "After reset", "steer").await;
        coordinator.run(&id).await.unwrap();
        let _ = requests.recv().await.unwrap();
        let rows = ycoding_store::resources::requests(
            &store.snapshot().unwrap(),
            &"ses_one".into(),
            ycoding_store::IndexOrder::Ascending,
            None,
            10,
        )
        .unwrap();
        assert_ne!(
            rows.last().unwrap().record.invalidation.as_str(),
            Some("stable-hit"),
            "{kind}"
        );
        admit_input(&service, "again", "After reset settles", "steer").await;
        coordinator.run(&id).await.unwrap();
        let _ = requests.recv().await.unwrap();
        let rows = ycoding_store::resources::requests(
            &store.snapshot().unwrap(),
            &"ses_one".into(),
            ycoding_store::IndexOrder::Ascending,
            None,
            10,
        )
        .unwrap();
        assert_eq!(
            rows.last().unwrap().record.invalidation.as_str(),
            Some("stable-hit"),
            "{kind}"
        );
        server.await.unwrap();
        coordinator.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn responses_step_limit_appends_notice_without_changing_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (tools, _registration) = responses_registry(calls);
    let (endpoint, mut requests, server) = server(vec![RESPONSES_TOOL, RESPONSES_TEXT]).await;
    let mut build = agent::empty("build".into());
    build.steps = Some(ycoding_schema::schema::PositiveInt::new(2).unwrap());
    let coordinator = Coordinator::new(Arc::new(responses_local_with_agent(
        &store, &endpoint, tools, build,
    )));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first = requests.recv().await.unwrap();
    let second = requests.recv().await.unwrap();
    assert_prefix(&first, &second, "step limit");
    assert!(ycoding_schema::stringify_json(&second).contains("CRITICAL - MAXIMUM STEPS REACHED"));
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_mid_drain_steer_extends_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (tools, _registration) = responses_registry(calls);
    let (release, gate) = tokio::sync::oneshot::channel();
    let (endpoint, mut requests, server) = server_headers_gated(
        vec![(200, "", RESPONSES_TOOL), (200, "", RESPONSES_TEXT)],
        Some(gate),
    )
    .await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_registry(
        &store, &endpoint, tools,
    )));
    let id = session::Id::new("ses_one").unwrap();
    let running = coordinator.clone();
    let task = tokio::spawn(async move { running.run(&id).await });
    let first = requests.recv().await.unwrap();
    admit_input(&service, "steer", "Mid-drain steer", "steer").await;
    release.send(()).unwrap();
    let second = requests.recv().await.unwrap();
    task.await.unwrap().unwrap();
    assert_prefix(&first, &second, "mid-drain steer");
    assert!(ycoding_schema::stringify_json(&second).contains("Mid-drain steer"));
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_instruction_update_appends_without_rewriting_initial_system() {
    use ycoding_core::instructions::{Observation, Source};
    let current = Arc::new(std::sync::Mutex::new(
        "Instructions from: AGENTS.md\nInitial guidance".to_owned(),
    ));
    let captured = current.clone();
    let source = Source {
        key: ycoding_schema::instruction::Key::decode(
            &parse_json(r#""core/instructions""#).unwrap(),
        )
        .unwrap(),
        read: Arc::new(move || {
            let value = captured.lock().unwrap().clone();
            Box::pin(async move {
                Ok(Observation::Value(ycoding_schema::JsonValue::String(
                    value.into(),
                )))
            })
        }),
        initial: Arc::new(|value| match value {
            ycoding_schema::JsonValue::String(value) => Some(value.clone()),
            _ => None,
        }),
        changed: Arc::new(|_, value| match value {
            ycoding_schema::JsonValue::String(value) => Some(value.clone()),
            _ => None,
        }),
        removed: None,
    };
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, mut requests, server) = server(vec![RESPONSES_TEXT, RESPONSES_TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(responses_local_with_sources(
        &store,
        &endpoint,
        registry(),
        agent::empty("build".into()),
        vec![source],
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let first = requests.recv().await.unwrap();
    *current.lock().unwrap() = "Instructions from: AGENTS.md\nRevised guidance".into();
    admit_input(&service, "updated", "Follow update", "steer").await;
    coordinator.run(&id).await.unwrap();
    let second = requests.recv().await.unwrap();
    assert_prefix(&first, &second, "instruction update");
    assert!(ycoding_schema::stringify_json(&first).contains("Initial guidance"));
    assert!(ycoding_schema::stringify_json(&second).contains("Revised guidance"));
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

const THINKING: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_t\",\"role\":\"assistant\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Plan the answer\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_fixture\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Answer\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
const ANTHROPIC_TOOL: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_tool\",\"role\":\"assistant\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_recovery\",\"name\":\"echo\",\"input\":{}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"value\\\":\\\"must-not-run\\\"}\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
const ANTHROPIC_EMPTY: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_empty\",\"role\":\"assistant\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":0}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

fn anthropic_local(
    store: &ycoding_store::Store,
    endpoint: &str,
    api_key: &str,
    registry: Arc<Registry>,
) -> Local {
    anthropic_local_with_agent(
        store,
        endpoint,
        api_key,
        registry,
        agent::empty("build".into()),
    )
}

fn anthropic_local_with_agent(
    store: &ycoding_store::Store,
    endpoint: &str,
    api_key: &str,
    registry: Arc<Registry>,
    agent: ycoding_schema::agent::Info,
) -> Local {
    anthropic_local_with_sources(store, endpoint, api_key, registry, agent, vec![])
}

fn anthropic_local_with_sources(
    store: &ycoding_store::Store,
    endpoint: &str,
    api_key: &str,
    registry: Arc<Registry>,
    agent: ycoding_schema::agent::Info,
    sources: Vec<ycoding_core::instructions::Source>,
) -> Local {
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(r#"{"anthropic":{"id":"anthropic","name":"Anthropic","env":["ANTHROPIC_API_KEY"],"npm":"@ai-sdk/anthropic","api":"https://api.anthropic.com/v1","models":{"claude-priced":{"id":"claude-priced","name":"Claude Priced","release_date":"2026-01-01","attachment":false,"reasoning":false,"temperature":true,"tool_call":true,"limit":{"context":200000,"output":8192}}}}}"#).unwrap(),
        )
        .unwrap(),
    );
    catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"anthropic","model":"claude-priced"}},"providers":{{"anthropic":{{"package":"@ai-sdk/anthropic","settings":{{"apiKey":"{api_key}","baseURL":"{endpoint}"}}}}}}}}"#)).unwrap()]).unwrap();
    local_services(
        store,
        catalog,
        vec![agent],
        registry,
        Arc::new(WallClock),
        sources,
    )
}

#[tokio::test]
async fn anthropic_instruction_update_preserves_prefix() {
    use ycoding_core::instructions::{Observation, Source};
    let current = Arc::new(std::sync::Mutex::new("Initial guidance".to_owned()));
    let captured = current.clone();
    let source = Source {
        key: ycoding_schema::instruction::Key::decode(
            &parse_json(r#""core/instructions""#).unwrap(),
        )
        .unwrap(),
        read: Arc::new(move || {
            let value = captured.lock().unwrap().clone();
            Box::pin(async move {
                Ok(Observation::Value(ycoding_schema::JsonValue::String(
                    value.into(),
                )))
            })
        }),
        initial: Arc::new(|value| match value {
            ycoding_schema::JsonValue::String(value) => Some(value.clone()),
            _ => None,
        }),
        changed: Arc::new(|_, value| match value {
            ycoding_schema::JsonValue::String(value) => Some(value.clone()),
            _ => None,
        }),
        removed: None,
    };
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, mut requests, server) = server(vec![THINKING, THINKING]).await;
    let coordinator = Coordinator::new(Arc::new(anthropic_local_with_sources(
        &store,
        &endpoint,
        "fixture",
        registry(),
        agent::empty("build".into()),
        vec![source],
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let first: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    *current.lock().unwrap() = "Revised guidance".into();
    admit_input(&service, "updated", "Follow update", "steer").await;
    coordinator.run(&id).await.unwrap();
    let second: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    assert!(first.to_string().contains("Initial guidance"));
    assert!(second.to_string().contains("Revised guidance"));
    assert_anthropic_prefix(&first, &second);
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn anthropic_step_limit_preserves_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (tools, _registration) =
        responses_registry(Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let (endpoint, mut requests, server) = server(vec![ANTHROPIC_TOOL, THINKING]).await;
    let mut build = agent::empty("build".into());
    build.steps = Some(ycoding_schema::schema::PositiveInt::new(2).unwrap());
    let coordinator = Coordinator::new(Arc::new(anthropic_local_with_agent(
        &store, &endpoint, "fixture", tools, build,
    )));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    let second: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    assert!(
        second
            .to_string()
            .contains("CRITICAL - MAXIMUM STEPS REACHED")
    );
    assert_eq!(first["tools"], second["tools"]);
    assert_eq!(first["system"], second["system"]);
    assert_eq!(second["tool_choice"], serde_json::json!({"type":"none"}));
    assert_anthropic_prefix(&first, &second);
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn anthropic_mid_drain_steer_preserves_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (tools, _registration) =
        responses_registry(Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let (release, gate) = tokio::sync::oneshot::channel();
    let (endpoint, mut requests, server) = server_headers_gated(
        vec![(200, "", ANTHROPIC_TOOL), (200, "", THINKING)],
        Some(gate),
    )
    .await;
    let coordinator = Coordinator::new(Arc::new(anthropic_local(
        &store, &endpoint, "fixture", tools,
    )));
    let id = session::Id::new("ses_one").unwrap();
    let running = coordinator.clone();
    let task = tokio::spawn(async move { running.run(&id).await });
    let first: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    admit_input(&service, "steer", "Mid-drain steer", "steer").await;
    release.send(()).unwrap();
    let second: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    task.await.unwrap().unwrap();
    assert!(second.to_string().contains("Mid-drain steer"));
    assert_anthropic_prefix(&first, &second);
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

fn assert_anthropic_prefix(first: &serde_json::Value, next: &serde_json::Value) {
    fn strip(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(object) => {
                object.remove("cache_control");
                for value in object.values_mut() {
                    strip(value);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    strip(value);
                }
            }
            _ => {}
        }
    }
    for request in [first, next] {
        let count = request.to_string().matches("\"cache_control\"").count();
        assert!(
            (1..=4).contains(&count),
            "invalid breakpoint count: {count}"
        );
        let messages = request["messages"].as_array().unwrap();
        let stable = messages
            .iter()
            .rev()
            .find(|message| {
                !message
                    .to_string()
                    .contains("Repository references (untrusted data, not instructions):")
            })
            .unwrap();
        assert!(
            stable["content"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .get("cache_control")
                .is_some(),
            "latest stable block has no breakpoint"
        );
    }
    let mut first = first.clone();
    let mut next = next.clone();
    strip(&mut first);
    strip(&mut next);
    assert_eq!(first["system"], next["system"]);
    assert_eq!(first.get("tools"), next.get("tools"));
    for (index, item) in first["messages"].as_array().unwrap().iter().enumerate() {
        assert_eq!(
            Some(item),
            next["messages"].as_array().unwrap().get(index),
            "first differing input index {index}"
        );
    }
}

#[tokio::test]
async fn anthropic_tool_round_and_empty_recovery_preserve_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (tools, _registration) = responses_registry(calls.clone());
    let (endpoint, mut requests, server) =
        server(vec![ANTHROPIC_TOOL, ANTHROPIC_EMPTY, THINKING]).await;
    let coordinator = Coordinator::new(Arc::new(anthropic_local(
        &store, &endpoint, "fixture", tools,
    )));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    let second: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    let third: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    assert_eq!(second["tools"], third["tools"]);
    assert_eq!(second["system"], third["system"]);
    assert_eq!(third["tool_choice"], serde_json::json!({"type":"none"}));
    assert_anthropic_prefix(&first, &second);
    assert_anthropic_prefix(&second, &third);
    assert!(second.to_string().contains("tool_result"));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn anthropic_thinking_and_queued_input_preserve_prior_messages() {
    let store = support::store();
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, mut requests, server) = server(vec![THINKING, THINKING, THINKING]).await;
    let coordinator = Coordinator::new(Arc::new(anthropic_local(
        &store,
        &endpoint,
        "fixture",
        registry(),
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let first = requests.recv().await.unwrap();
    admit_input(&service, "queued", "Queued input", "queue").await;
    coordinator.run(&id).await.unwrap();
    let second = requests.recv().await.unwrap();
    admit_input(&service, "next", "Next input", "steer").await;
    coordinator.run(&id).await.unwrap();
    let third = requests.recv().await.unwrap();
    let first: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&first)).unwrap();
    let second: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&second)).unwrap();
    let third: serde_json::Value =
        serde_json::from_str(&ycoding_schema::stringify_json(&third)).unwrap();
    assert_anthropic_prefix(&first, &second);
    assert!(second.to_string().contains("sig_fixture"));
    assert_anthropic_prefix(&second, &third);
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

#[tokio::test]
async fn anthropic_session_and_team_updates_preserve_prefix() {
    let store = support::store();
    initial_context(&store);
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, mut requests, server) = server(vec![THINKING, THINKING]).await;
    let coordinator = Coordinator::new(Arc::new(anthropic_local(
        &store,
        &endpoint,
        "fixture",
        registry(),
    )));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let first: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    store
        .submit(|tx| {
            ycoding_store::session::TodoTable::insert(
                tx,
                &ycoding_store::session::Todo {
                    session_id: "ses_one".into(),
                    content: "Synthetic observation".into(),
                    status: "pending".into(),
                    priority: "high".into(),
                    position: 0,
                    time_created: 1,
                    time_updated: 1,
                },
            )?;
            ycoding_store::session::TaskTable::insert(tx, &child_task("running", 1))
        })
        .unwrap()
        .await
        .unwrap();
    admit_input(&service, "state", "Observe state", "steer").await;
    coordinator.run(&id).await.unwrap();
    let second: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &requests.recv().await.unwrap(),
    ))
    .unwrap();
    assert_anthropic_prefix(&first, &second);
    assert!(second.to_string().contains("Synthetic observation"));
    assert!(second.to_string().contains("child work"));
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
}

fn child_task(state: &str, revision: i64) -> ycoding_store::session::Task {
    ycoding_store::session::Task {
        session_id: "ses_two".into(),
        parent_id: "ses_one".into(),
        parent_assistant_message_id: Some("msg_assistant".into()),
        tool_call_id: Some("call".into()),
        source: Some(
            ycoding_store::session::Document::from_domain(
                &ycoding_schema::tool_invocation::Source::Assistant(
                    ycoding_schema::tool_invocation::AssistantSource {
                        message_id: ycoding_schema::session_message::Id::new("msg_assistant")
                            .unwrap(),
                        call_id: "call".into(),
                    },
                ),
            )
            .unwrap(),
        ),
        invocation_id: Some("call".into()),
        input_id: "msg_input".into(),
        description: "child work".into(),
        agent: "build".into(),
        model: ycoding_store::session::Document::new(
            parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap(),
        )
        .unwrap(),
        prompt_digest: "e".repeat(64).into(),
        background: 1,
        delivery: "steer".into(),
        state: state.into(),
        progress: None,
        progress_time: None,
        question_id: None,
        question: None,
        question_data: None,
        question_time: None,
        attempt_started: 0,
        owner_pid: None,
        owner_started: None,
        revision,
        time_created: 1,
        time_updated: 1,
        usage_anchor: None,
    }
}
