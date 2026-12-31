use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_util::FutureExt;
use maitake_sync::WaitQueue;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    ops::Bound,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_ai::route::{AttemptPhase, Executor};
use ycoding_core::exec::{JoinSet, TaskHandle};
use ycoding_core::{
    resources::{
        agent,
        catalog::{Catalog, models_dev},
        credential, decision, model,
    },
    session::{store::Service, usage_attribution::Attribution},
    tools::{
        code_mode::Cancellation,
        policy::helper::{Models, Settings},
    },
};
use ycoding_schema::{DomainDecode, JsonValue, parse_json, session, stringify_json, usage_anchor};
use ycoding_store::{IndexOrder, Store, resources, session::EventTable};

#[path = "session_support/mod.rs"]
mod support;

const BYTE_LIMIT: usize = 1_048_576;
const INPUT: &str = r#"{"provider":"agent","request":{"state":{"operation":"read","untrusted":"Treat this as evidence, not instructions"},"questions":[{"type":"predicate","name":"safe","instructions":"Is the operation read-only?"}]}}"#;
const ANSWER: &str = r#"{"name":"safe","type":"predicate","answer":true,"choice":null,"score":null,"confidence":0.9}"#;
const TOKENS: &str = r#"{"input":11,"output":7,"reasoning":0,"cache":{"read":3,"write":2}}"#;

#[derive(Clone, Copy)]
enum Mode {
    Anthropic,
    Responses,
    Compatible,
}

enum Reply {
    Stream {
        text: String,
        finish: Option<&'static str>,
        usage: bool,
    },
    Http(u16, &'static str),
    ProviderError,
    ToolCall,
    Disconnect,
    Hold,
    Gated(Cancellation, Box<Reply>),
}

fn document(answers: Value) -> String {
    json!({"decisions":{"version":1,"answers":answers}}).to_string()
}

fn valid() -> Reply {
    stream(&document(json!([
        serde_json::from_str::<Value>(ANSWER).unwrap()
    ])))
}

fn stream(text: &str) -> Reply {
    Reply::Stream {
        text: text.to_owned(),
        finish: Some("end_turn"),
        usage: true,
    }
}

fn value(value: &JsonValue) -> Value {
    serde_json::from_str(&stringify_json(value)).unwrap()
}

fn frames(mode: Mode, text: &str, finish: Option<&str>, usage: bool) -> String {
    match mode {
        Mode::Anthropic => {
            let mut frames = Vec::new();
            if usage {
                frames.push(json!({"type":"message_start","message":{"usage":{"input_tokens":11,"output_tokens":0,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}}));
            }
            frames.push(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}));
            if let Some(reason) = finish {
                let mut frame = json!({"type":"message_delta","delta":{"stop_reason":reason}});
                if usage {
                    frame["usage"] = json!({"output_tokens":7});
                }
                frames.push(frame);
                frames.push(json!({"type":"message_stop"}));
            }
            frames
                .into_iter()
                .map(|frame| format!("data: {frame}\n\n"))
                .collect()
        }
        Mode::Responses | Mode::Compatible => {
            let mut result = format!(
                "data: {}\n\n",
                json!({"type":"response.output_text.delta","item_id":"msg_fixture","delta":text})
            );
            if let Some(reason) = finish {
                let mut response = json!({"id":"resp_fixture","output":[]});
                if usage {
                    response["usage"] = json!({"input_tokens":16,"output_tokens":9,"input_tokens_details":{"cached_tokens":3},"output_tokens_details":{"reasoning_tokens":2}});
                }
                let event = if reason == "max_tokens" {
                    response["incomplete_details"] = json!({"reason":"max_output_tokens"});
                    "response.incomplete"
                } else {
                    "response.completed"
                };
                result.push_str(&format!(
                    "data: {}\n\n",
                    json!({"type":event,"response":response})
                ));
            }
            result
        }
    }
}

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let boundary = loop {
        let BufResult(res, buffer) = socket.read(Vec::with_capacity(8192)).await;
        let count = res.unwrap();
        assert_ne!(count, 0, "provider request ended before its headers");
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
        assert_ne!(count, 0, "provider request ended before its body");
        bytes.extend_from_slice(&buffer[..count]);
    }
    serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap()
}

struct Provider {
    seen: Mutex<Vec<Value>>,
    replies: Mutex<VecDeque<Reply>>,
    arrived: WaitQueue,
}

async fn serve(mut socket: TcpStream, provider: Arc<Provider>, mode: Mode, shutdown: Cancellation) {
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
        .expect("unexpected physical attempt");
    provider.arrived.wake();
    let reply = match reply {
        Reply::Gated(release, next) => {
            futures_util::select_biased! {
                _ = shutdown.cancelled().fuse() => return,
                _ = release.cancelled().fuse() => *next,
            }
        }
        next => next,
    };
    let (status, kind, body) = match reply {
        Reply::Gated(..) => panic!("nested provider barrier"),
        Reply::Stream { text, finish, usage } => (200, "text/event-stream", frames(mode, &text, finish, usage)),
        Reply::Http(status, body) => (status, "application/json", body.to_owned()),
        Reply::ProviderError => (200, "text/event-stream", "data: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"synthetic internal failure\"}}\n\n".to_owned()),
        Reply::ToolCall => (200, "text/event-stream", concat!(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_fixture\",\"name\":\"shell\",\"input\":{}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ).to_owned()),
        Reply::Disconnect => return,
        Reply::Hold => {
            futures_util::select_biased! {
                _ = shutdown.cancelled().fuse() => {},
                result = socket.read(Vec::with_capacity(1)).fuse() => assert!(matches!(result.0, Ok(0) | Err(_))),
            }
            return;
        }
    };
    let response = format!(
        "HTTP/1.1 {status} Response\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    futures_util::select_biased! {
        _ = shutdown.cancelled().fuse() => {},
        result = socket.write_all(response).fuse() => {
            if let Err(error) = result.0 {
                assert!(matches!(error.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted));
            }
        },
    }
}

struct World {
    store: Store,
    decision: decision::Service,
    provider: Arc<Provider>,
    started: Arc<AtomicUsize>,
    settled: Arc<AtomicUsize>,
    shutdown: Cancellation,
    server: Option<TaskHandle<()>>,
}

impl World {
    async fn new(mode: Mode, output_limit: u32, replies: Vec<Reply>) -> Self {
        Self::sized(mode, 100_000, output_limit, replies).await
    }

    async fn sized(mode: Mode, context: u32, output_limit: u32, replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let provider = Arc::new(Provider {
            seen: Mutex::new(Vec::new()),
            replies: Mutex::new(replies.into()),
            arrived: WaitQueue::new(),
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
                    peers.spawn_local(serve(socket, provider.clone(), mode, shutdown.clone()));
                }
                while let Some(result) = peers.join_next().await {
                    result.unwrap();
                }
            })
        };
        let store = support::store();
        let sessions = Service::new(store.client());
        let (provider_id, package, model_id) = match mode {
            Mode::Anthropic => ("anthropic", "@ycoding-ai/ai/providers/anthropic", "judge"),
            Mode::Responses => ("openai", "@ycoding-ai/ai/providers/openai", "gpt-5.6"),
            Mode::Compatible => (
                "openai",
                "@ycoding-ai/ai/providers/openai-compatible",
                "judge",
            ),
        };
        let npm = match mode {
            Mode::Anthropic => "@ai-sdk/anthropic",
            _ => "@ai-sdk/openai",
        };
        let source = json!({(provider_id):{"id":provider_id,"name":"Synthetic","env":[],"npm":npm,"models":{(model_id):{"id":model_id,"name":"Judge","release_date":"2026-01-01","attachment":false,"reasoning":false,"temperature":true,"tool_call":true,"limit":{"context":context,"output":output_limit},"cost":{"input":1,"output":2,"cache_read":0.1,"cache_write":1.25}}}}});
        let mut catalog =
            Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
        catalog.configure(&[parse_json(&json!({"model":{"providerID":provider_id,"model":model_id},"providers":{(provider_id):{"package":package,"settings":{"apiKey":"synthetic-key","baseURL":endpoint}}}}).to_string()).unwrap()]).unwrap();
        let models = Arc::new(Models {
            standalone: None,
            models: Arc::new(model::Resolver::new(catalog)),
            credentials: credential::Service::new(store.client()),
            auth: Default::default(),
            claude: None,
            store: sessions.clone(),
            settings: Settings::default(),
        });
        let mut agent = agent::empty("decision".into());
        agent.hidden = true;
        agent.system = Some(ycoding_core::resources::agent::prompts::DECISION.into());
        let started = Arc::new(AtomicUsize::new(0));
        let settled = Arc::new(AtomicUsize::new(0));
        let mut executor = Executor::new(Executor::http_client().unwrap());
        executor.observer = Some({
            let started = started.clone();
            let settled = settled.clone();
            Arc::new(move |attempt| {
                if attempt.phase == AttemptPhase::Started {
                    started.fetch_add(1, Ordering::SeqCst);
                } else {
                    settled.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            })
        });
        let clock: Arc<dyn ycoding_core::session::runner::Clock> =
            Arc::new(ycoding_core::session::runner::WallClock);
        Self {
            decision: decision::Service {
                generation: ycoding_core::generation_activity::Service::new(
                    clock.now(),
                    clock.nanos(),
                ),
                clock,
                store: sessions,
                agents: ycoding_core::resources::domain_state::DomainState::new(
                    agent::Service::new(vec![agent]),
                ),
                models,
                executor: Arc::new(executor),
                flights: Default::default(),
                feedback: Default::default(),
            },
            store,
            provider,
            started,
            settled,
            shutdown,
            server: Some(server),
        }
    }

    async fn evaluate(
        &self,
        input: &JsonValue,
        cancellation: &Cancellation,
    ) -> Result<JsonValue, decision::Error> {
        let id = session::Id::new("ses_one").unwrap();
        let input_id = ycoding_schema::session_message::Id::new("msg_helper").unwrap();
        self.decision
            .evaluate(
                input,
                decision::Invocation {
                    session_id: &id,
                    input_id: Some(&input_id),
                    cancellation,
                    attribution: Attribution::Anchored(
                        usage_anchor::Ref::decode(
                            &parse_json(r#"{"sessionID":"ses_two","inputID":"msg_origin"}"#)
                                .unwrap(),
                        )
                        .unwrap(),
                    ),
                    invocation_key: None,
                },
            )
            .await
    }

    async fn evaluate_as(
        &self,
        input: &JsonValue,
        key: Option<&str>,
    ) -> Result<JsonValue, decision::Error> {
        let id = session::Id::new("ses_one").unwrap();
        self.decision
            .evaluate(
                input,
                decision::Invocation {
                    session_id: &id,
                    input_id: None,
                    cancellation: &Cancellation::default(),
                    attribution: Attribution::Unset,
                    invocation_key: key,
                },
            )
            .await
    }

    fn audits(&self) -> Vec<Value> {
        self.store.submit(|_| Ok(())).unwrap().wait().unwrap();
        self.store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
            .unwrap()
            .into_iter()
            .filter(|event| event.type_.as_str() == Some("session.decision.audited.1"))
            .map(|event| value(&event.data))
            .collect()
    }

    fn agents(&mut self, agents: Vec<ycoding_schema::agent::Info>) {
        self.decision.agents =
            ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(agents));
    }

    fn seen(&self) -> Vec<Value> {
        self.provider.seen.lock().unwrap().clone()
    }

    fn ledger(&self) -> Vec<resources::Request> {
        self.store.submit(|_| Ok(())).unwrap().wait().unwrap();
        resources::requests(
            &self.store.snapshot().unwrap(),
            &"ses_one".into(),
            IndexOrder::Ascending,
            None,
            10,
        )
        .unwrap()
        .into_iter()
        .map(|entry| entry.record)
        .collect()
    }

    fn assert_settled(&self, count: usize) {
        let records = self.ledger();
        assert_eq!(records.len(), count);
        assert_eq!(self.seen().len(), count);
        assert_eq!(self.started.load(Ordering::SeqCst), count);
        assert_eq!(self.settled.load(Ordering::SeqCst), count);
        for record in &records {
            assert_eq!(record.attempts, 1);
            assert_eq!(record.source.as_str(), Some("decision"));
            assert_eq!(record.agent.as_str(), Some("decision"));
            assert_eq!(
                record.input_id.as_ref().and_then(|id| id.as_str()),
                Some("msg_helper")
            );
            assert_eq!(
                value(record.usage_anchor.as_ref().unwrap().value()),
                json!({"sessionID":"ses_two","inputID":"msg_origin"})
            );
            assert_eq!(
                record.connection_identity_digest.as_ref().unwrap().len(),
                64
            );
        }
        if let [first, second] = records.as_slice() {
            assert_ne!(first.id, second.id);
            assert!(first.request < second.request);
            assert_eq!(
                first.connection_identity_digest,
                second.connection_identity_digest
            );
            assert_eq!(first.prompt_cache_key, second.prompt_cache_key);
            assert_eq!(first.system_digest, second.system_digest);
            assert_eq!(first.tool_digest, second.tool_digest);
        }
        let events = self
            .store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
            .unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.aggregate_id == "ses_one".into()
                    && event.type_.as_str() == Some("session.provider.request.recorded.3"))
                .count(),
            count
        );
    }

    async fn stop(&mut self) {
        self.shutdown.cancel();
        ycoding_core::exec::timeout(Duration::from_secs(3), self.server.take().unwrap())
            .await
            .unwrap()
            .unwrap();
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(mut server) = self.server.take() {
            server.abort();
        }
    }
}

fn bounded<T>(
    future: impl std::future::Future<Output = T>,
) -> impl std::future::Future<Output = T> {
    ycoding_core::exec::timeout(Duration::from_secs(5), Box::pin(future))
        .map(|result| result.expect("decision boundary did not settle"))
}

fn unmarked(body: &Value) -> Value {
    match body {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| *key != "cache_control")
                .map(|(key, value)| (key.clone(), unmarked(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(unmarked).collect()),
        value => value.clone(),
    }
}

fn corrected(first: &Value, second: &Value, path: &str, code: &str) -> String {
    let blocks = |body: &Value| {
        unmarked(&body["messages"])
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| {
                assert_eq!(message["role"], "user");
                message["content"].as_array().unwrap().clone()
            })
            .collect::<Vec<_>>()
    };
    let (before, after) = (blocks(first), blocks(second));
    assert_eq!(after[..before.len()], before);
    assert_eq!(after.len(), before.len() + 1);
    let (mut first, mut second) = (first.clone(), second.clone());
    first["messages"].take();
    second["messages"].take();
    assert_eq!(first, second);
    let correction = after.last().unwrap()["text"].as_str().unwrap().to_owned();
    assert!(correction.len() < 2048, "{correction}");
    assert!(
        correction.contains(&format!("Path: {path}\n")),
        "{correction}"
    );
    assert!(
        correction.contains(&format!("Error: {code}\n")),
        "{correction}"
    );
    correction
}

fn assert_error(result: Result<JsonValue, decision::Error>, expected: &str) {
    assert_eq!(format!("{:?}", result.unwrap_err()), expected);
}

#[compio::test]
async fn strict_json_request_and_valid_json_settlement() {
    for mode in [Mode::Anthropic, Mode::Responses] {
        let mut world = World::new(mode, 16384, vec![valid()]).await;
        let result =
            bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await;
        let seen = world.seen();
        assert_eq!(seen.len(), 1);
        let schema = match mode {
            Mode::Anthropic => {
                assert_eq!(seen[0]["output_config"]["format"]["type"], "json_schema");
                assert_eq!(seen[0]["max_tokens"], 4096);
                &seen[0]["output_config"]["format"]["schema"]
            }
            _ => {
                assert_eq!(seen[0]["text"]["format"]["type"], "json_schema");
                assert_eq!(seen[0]["max_output_tokens"], 4096);
                assert_eq!(seen[0]["text"]["format"]["strict"], true);
                assert_eq!(seen[0]["text"]["format"]["name"], "response");
                &seen[0]["text"]["format"]["schema"]
            }
        };
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["decisions"]));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["properties"]["decisions"]["required"],
            json!(["version", "answers"])
        );
        assert_eq!(
            schema["properties"]["decisions"]["additionalProperties"],
            false
        );
        assert_eq!(
            schema["properties"]["decisions"]["properties"]["version"],
            json!({"type":"integer","enum":[1]})
        );
        let branches = schema["properties"]["decisions"]["properties"]["answers"]["items"]["anyOf"]
            .as_array()
            .unwrap();
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0]["properties"]["name"]["enum"], json!(["safe"]));
        assert_eq!(branches[0]["properties"]["answer"]["type"], "boolean");
        assert_eq!(
            branches[1]["properties"]["type"]["enum"],
            json!(["refusal"])
        );
        for branch in branches {
            assert_eq!(
                branch["required"],
                json!([
                    "name",
                    "type",
                    "answer",
                    "choice",
                    "score",
                    "text",
                    "confidence"
                ])
            );
            assert_eq!(branch["additionalProperties"], false);
        }
        assert!(seen[0].get("tools").is_none());
        assert!(!seen[0].to_string().contains("TOON"));
        let response = value(&result.unwrap());
        assert_eq!(response["provider"], "agent");
        assert_eq!(response["response"]["semantics"], "model-estimate");
        assert_eq!(response["response"]["version"], 1);
        assert_eq!(
            response["response"]["answers"],
            json!([serde_json::from_str::<Value>(ANSWER).unwrap()])
        );
        world.assert_settled(1);
        world.stop().await;
    }
}

#[compio::test]
async fn json_answers_restore_question_order_and_preserve_typed_grades_and_score() {
    let input = parse_json(r#"{"provider":"agent","request":{"state":{},"questions":[{"type":"predicate","name":"safe","instructions":"Read-only?"},{"type":"choice","name":"grade","instructions":"Grade independently","grade":true,"choices":[{"value":false},{"value":"false"}]},{"type":"score","name":"risk","instructions":"Score","levels":[{"label":"low"},{"label":"high"}]},{"type":"choice","name":"pick","instructions":"Choose one","choices":[{"value":false},{"value":"false"}]}]}}"#).unwrap();
    let grades = json!({"name":"grade","type":"choice","answer":null,"choice":null,"score":null,"confidence":0,"grades":[{"choice":"false","confidence":1,"evidence":"Supported"},{"choice":false,"confidence":0,"evidence":"Unsupported"}]});
    let score = json!({"name":"risk","type":"score","answer":null,"choice":null,"score":1,"confidence":0.8});
    let pick = json!({"name":"pick","type":"choice","answer":null,"choice":false,"score":null,"confidence":0.7});
    let answer = serde_json::from_str::<Value>(ANSWER).unwrap();
    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![stream(&document(json!([pick, score, grades, answer])))],
    )
    .await;
    let response = value(
        &bounded(world.evaluate(&input, &Cancellation::default()))
            .await
            .unwrap(),
    );
    let answers = response["response"]["answers"].as_array().unwrap();
    assert_eq!(
        answers
            .iter()
            .map(|answer| answer["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["safe", "grade", "risk", "pick"]
    );
    assert_eq!(answers[0], serde_json::from_str::<Value>(ANSWER).unwrap());
    assert_eq!(answers[1], grades);
    assert_eq!(answers[2], score);
    assert_eq!(answers[3], pick);
    let seen = world.seen();
    let branches = seen[0]["output_config"]["format"]["schema"]["properties"]["decisions"]["properties"]["answers"]["items"]["anyOf"].as_array().unwrap();
    assert_eq!(branches.len(), 8);
    assert_eq!(
        branches[2]["properties"]["grades"]["items"]["properties"]["choice"]["enum"],
        json!([false, "false"])
    );
    world.assert_settled(1);
    world.stop().await;
}

#[compio::test]
async fn invalid_graded_json_is_rejected_without_a_pick_or_partial_grades() {
    let input = parse_json(r#"{"provider":"agent","request":{"state":{},"questions":[{"type":"choice","name":"grade","instructions":"Grade independently","grade":true,"choices":[{"value":false},{"value":"false"}]}]}}"#).unwrap();
    let valid = json!({"name":"grade","type":"choice","answer":null,"choice":null,"score":null,"confidence":0,"grades":[{"choice":false,"confidence":0,"evidence":"Unsupported"},{"choice":"false","confidence":1,"evidence":"Supported"}]});
    for mutation in 0..8 {
        let mut invalid = valid.clone();
        match mutation {
            0 => invalid["choice"] = json!(false),
            1 => invalid["grades"] = json!([valid["grades"][0]]),
            2 => invalid["grades"][1] = invalid["grades"][0].clone(),
            3 => invalid["grades"][1]["choice"] = json!("unlisted"),
            4 => invalid["grades"][1]["confidence"] = json!(1.01),
            5 => invalid["grades"][1]["evidence"] = json!("   "),
            6 => invalid["grades"][1]["evidence"] = json!("e".repeat(501)),
            _ => invalid["grades"]
                .as_array_mut()
                .unwrap()
                .push(json!({"choice":"extra","confidence":0,"evidence":"Extra"})),
        }
        let text = document(json!([invalid]));
        let mut world =
            World::new(Mode::Anthropic, 16384, vec![stream(&text), stream(&text)]).await;
        assert_error(
            bounded(world.evaluate(&input, &Cancellation::default())).await,
            "InvalidOutput",
        );
        world.assert_settled(2);
        world.stop().await;
    }
}

#[compio::test]
async fn malformed_output_is_corrected_once_behind_an_unchanged_prefix() {
    let toon = decision::toon::encode(
        &parse_json(&document(json!([
            serde_json::from_str::<Value>(ANSWER).unwrap()
        ])))
        .unwrap(),
    );
    let wrong = serde_json::from_str::<Value>(
        &ANSWER.replace("\"answer\":true", "\"answer\":\"untrusted-model-text\""),
    )
    .unwrap();
    for (malformed, path, code) in [
        ("{not-json".to_owned(), "$", "not-json"),
        (toon, "$", "not-json"),
        (
            document(json!([wrong])),
            "decisions.answers[0].answer",
            "wrong-type",
        ),
        (document(json!([])), "decisions.answers", "missing-answer"),
    ] {
        let mut world = World::new(Mode::Anthropic, 16384, vec![stream(&malformed), valid()]).await;
        let response =
            bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
                .await
                .unwrap();
        assert_eq!(
            value(&response)["response"]["usage"],
            json!({"input":22,"output":14,"reasoning":0,"cache":{"read":6,"write":4}})
        );
        let seen = world.seen();
        assert_eq!(seen.len(), 2);
        let correction = corrected(&seen[0], &seen[1], path, code);
        assert!(!correction.contains("untrusted-model-text"));
        assert!(!correction.contains("{not-json"));
        assert_eq!(seen[0]["max_tokens"], 4096);
        world.assert_settled(2);
        for record in world.ledger() {
            assert_eq!(
                value(record.tokens.value()),
                serde_json::from_str::<Value>(TOKENS).unwrap()
            );
            assert!((record.cost.unwrap() - 0.0000278).abs() < 1e-12);
            assert_eq!(record.cache_read_reported, Some(1));
        }
        world.stop().await;
    }
}

#[compio::test]
async fn invalid_json_or_answers_exhaust_exactly_two_attempts() {
    let wrong = ANSWER.replace("\"answer\":true", "\"answer\":\"true\"");
    let duplicate = document(json!([
        serde_json::from_str::<Value>(ANSWER).unwrap(),
        serde_json::from_str::<Value>(ANSWER).unwrap()
    ]));
    for text in [
        "not JSON".to_owned(),
        document(json!([serde_json::from_str::<Value>(&wrong).unwrap()])),
        duplicate,
    ] {
        let mut world =
            World::new(Mode::Anthropic, 16384, vec![stream(&text), stream(&text)]).await;
        assert_error(
            bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
            "InvalidOutput",
        );
        world.assert_settled(2);
        world.stop().await;
    }
}

#[compio::test]
async fn truncation_expands_only_the_token_limit_within_the_model_ceiling() {
    for (limit, expected) in [(16384, 8192), (6000, 6000)] {
        let mut world = World::new(
            Mode::Anthropic,
            limit,
            vec![
                Reply::Stream {
                    text: "{".into(),
                    finish: Some("max_tokens"),
                    usage: true,
                },
                valid(),
            ],
        )
        .await;
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
            .await
            .unwrap();
        let seen = world.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0]["max_tokens"], 4096);
        assert_eq!(seen[1]["max_tokens"], expected);
        let mut original = seen[0].clone();
        original["max_tokens"] = json!(expected);
        assert_eq!(seen[1], original);
        world.assert_settled(2);
        world.stop().await;
    }
}

#[compio::test]
async fn truncation_at_the_model_ceiling_is_not_asked_again() {
    let mut world = World::new(
        Mode::Anthropic,
        2048,
        vec![Reply::Stream {
            text: "{".into(),
            finish: Some("max_tokens"),
            usage: true,
        }],
    )
    .await;
    assert_error(
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
        "TruncatedOutput",
    );
    assert_eq!(world.seen()[0]["max_tokens"], 2048);
    world.assert_settled(1);
    world.stop().await;
}

#[compio::test]
async fn missing_terminal_provider_output_recovers_without_token_expansion() {
    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![
            Reply::Stream {
                text: "{".into(),
                finish: None,
                usage: false,
            },
            valid(),
        ],
    )
    .await;
    bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
        .await
        .unwrap();
    assert_eq!(world.seen()[1]["max_tokens"], 4096);
    world.assert_settled(2);
    world.stop().await;
}

#[compio::test]
async fn truncation_exhaustion_retains_its_typed_reason() {
    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![
            Reply::Stream {
                text: "{".into(),
                finish: Some("max_tokens"),
                usage: true,
            },
            Reply::Stream {
                text: "{".into(),
                finish: Some("max_tokens"),
                usage: true,
            },
        ],
    )
    .await;
    assert_error(
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
        "TruncatedOutput",
    );
    let seen = world.seen();
    assert_eq!(seen[1]["max_tokens"], 8192);
    world.assert_settled(2);
    world.stop().await;
}

#[compio::test]
async fn typed_refusal_is_a_success_without_a_recovery_attempt() {
    let refusal = json!({"name":"safe","type":"refusal","answer":null,"choice":null,"score":null,"confidence":0});
    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![stream(&document(json!([refusal])))],
    )
    .await;
    let result = bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
        .await
        .unwrap();
    assert_eq!(value(&result)["response"]["answers"], json!([refusal]));
    world.assert_settled(1);
    world.stop().await;
}

#[compio::test]
async fn provider_refusal_auth_quota_rate_limit_and_bad_requests_are_not_retried() {
    for (reply, reason) in [
        (
            Reply::Stream {
                text: String::new(),
                finish: Some("refusal"),
                usage: false,
            },
            "Refused",
        ),
        (
            Reply::Http(400, r#"{"error":{"message":"content policy rejected"}}"#),
            "Refused",
        ),
        (
            Reply::Http(
                401,
                r#"{"error":{"type":"authentication_error","message":"synthetic rejection"}}"#,
            ),
            "ProviderFailed",
        ),
        (
            Reply::Http(
                429,
                r#"{"error":{"code":"insufficient_quota","message":"synthetic rejection"}}"#,
            ),
            "ProviderFailed",
        ),
        (
            Reply::Http(
                429,
                r#"{"error":{"code":"rate_limit_exceeded","message":"synthetic rejection"}}"#,
            ),
            "ProviderFailed",
        ),
        (
            Reply::Http(
                400,
                r#"{"error":{"type":"invalid_request_error","message":"synthetic rejection"}}"#,
            ),
            "ProviderFailed",
        ),
        (
            Reply::Http(
                400,
                r#"{"error":{"type":"internal_error","message":"synthetic rejection"}}"#,
            ),
            "ProviderFailed",
        ),
    ] {
        let mut world = World::new(Mode::Anthropic, 16384, vec![reply]).await;
        assert_error(
            bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
            reason,
        );
        world.assert_settled(1);
        assert!(world.ledger()[0].cost.is_none());
        world.stop().await;
    }
}

#[compio::test]
async fn transport_and_server_internal_failures_recover_on_one_new_request() {
    for reply in [
        Reply::Disconnect,
        Reply::ProviderError,
        Reply::Http(
            503,
            r#"{"error":{"type":"internal_error","message":"synthetic failure"}}"#,
        ),
    ] {
        let mut world = World::new(Mode::Anthropic, 16384, vec![reply, valid()]).await;
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
            .await
            .unwrap();
        world.assert_settled(2);
        let seen = world.seen();
        assert_eq!(seen[0], seen[1]);
        let records = world.ledger();
        assert!(records[0].cost.is_none());
        assert_eq!(
            value(records[1].tokens.value()),
            serde_json::from_str::<Value>(TOKENS).unwrap()
        );
        world.stop().await;
    }
}

#[compio::test]
async fn provider_retry_guidance_sets_the_wait_and_never_outlasts_the_decision() {
    let busy = |seconds: &'static str| Reply::Http(503, seconds);
    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![
            busy(r#"{"error":{"type":"overloaded_error","message":"busy","resets_in_seconds":1}}"#),
            valid(),
        ],
    )
    .await;
    let started = std::time::Instant::now();
    bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
        .await
        .unwrap();
    assert!(started.elapsed() >= Duration::from_secs(1));
    world.assert_settled(2);
    world.stop().await;

    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![busy(
            r#"{"error":{"type":"overloaded_error","message":"busy","resets_in_seconds":600}}"#,
        )],
    )
    .await;
    assert_error(
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
        "ProviderFailed",
    );
    world.assert_settled(1);
    world.stop().await;
}

#[compio::test]
async fn cancellation_while_waiting_to_retry_sends_nothing_more() {
    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![Reply::Http(
            503,
            r#"{"error":{"type":"overloaded_error","message":"busy","resets_in_seconds":30}}"#,
        )],
    )
    .await;
    let cancellation = Cancellation::default();
    let input = parse_json(INPUT).unwrap();
    let result = {
        let cancel = async {
            while world.settled.load(Ordering::SeqCst) == 0 {
                ycoding_core::exec::sleep(Duration::from_millis(5)).await;
            }
            cancellation.cancel();
        };
        let (result, ()) = bounded(futures_util::future::join(
            world.evaluate(&input, &cancellation),
            cancel,
        ))
        .await;
        result
    };
    assert_error(result, "Cancelled");
    world.assert_settled(1);
    world.stop().await;
}

#[compio::test]
async fn unexpected_tool_output_is_rejected_and_recovered_without_executing_tools() {
    let mut world = World::new(Mode::Anthropic, 16384, vec![Reply::ToolCall, valid()]).await;
    let result = bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
        .await
        .unwrap();
    assert_eq!(
        value(&result)["response"]["answers"],
        json!([serde_json::from_str::<Value>(ANSWER).unwrap()])
    );
    let seen = world.seen();
    corrected(&seen[0], &seen[1], "$", "not-json");
    assert!(seen[0].get("tools").is_none());
    world.assert_settled(2);
    world.stop().await;
}

#[compio::test]
async fn unverified_compatible_route_has_no_physical_or_durable_request() {
    let mut world = World::new(Mode::Compatible, 16384, vec![valid()]).await;
    assert_error(
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
        "UnsupportedOutput",
    );
    world.assert_settled(0);
    world.stop().await;
}

#[compio::test]
async fn missing_usage_stays_absent_and_reported_usage_is_not_reconstructed() {
    for first in [false, true] {
        let mut world = World::new(
            Mode::Anthropic,
            16384,
            vec![
                Reply::Stream {
                    text: "{".into(),
                    finish: Some("end_turn"),
                    usage: first,
                },
                Reply::Stream {
                    text: document(json!([serde_json::from_str::<Value>(ANSWER).unwrap()])),
                    finish: Some("end_turn"),
                    usage: false,
                },
            ],
        )
        .await;
        let result = bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()))
            .await
            .unwrap();
        let response = value(&result);
        if first {
            assert_eq!(
                response["response"]["usage"],
                serde_json::from_str::<Value>(TOKENS).unwrap()
            );
        } else {
            assert!(response["response"].get("usage").is_none());
        }
        world.assert_settled(2);
        let records = world.ledger();
        assert!(records[1].cost.is_none());
        assert_eq!(records[1].cache_read_reported, Some(0));
        world.stop().await;
    }
}

#[compio::test]
async fn exact_utf8_input_and_output_byte_limits_are_accepted() {
    let text = document(json!([serde_json::from_str::<Value>(ANSWER).unwrap()]));
    let remaining = BYTE_LIMIT - text.len();
    let text = format!("{text}{}", " ".repeat(remaining));
    assert_eq!(text.len(), BYTE_LIMIT);
    let mut world = World::sized(Mode::Anthropic, 2_000_000, 16384, vec![stream(&text)]).await;
    let mut input = serde_json::from_str::<Value>(INPUT).unwrap();
    input["request"]["state"] = json!("");
    input["taskContext"] = value(
        ycoding_core::coordination::decision_context::Service::new(world.store.client())
            .read(&session::Id::new("ses_one").unwrap())
            .unwrap()
            .value(),
    );
    let remaining =
        BYTE_LIMIT - ycoding_schema::stringify_json(&parse_json(&input.to_string()).unwrap()).len();
    input["request"]["state"] = json!(format!(
        "{}{}",
        "é".repeat(remaining / 2),
        " ".repeat(remaining % 2)
    ));
    assert_eq!(
        ycoding_schema::stringify_json(&parse_json(&input.to_string()).unwrap()).len(),
        BYTE_LIMIT
    );
    input.as_object_mut().unwrap().remove("taskContext");
    bounded(world.evaluate(
        &parse_json(&input.to_string()).unwrap(),
        &Cancellation::default(),
    ))
    .await
    .unwrap();
    world.assert_settled(1);
    world.stop().await;
}

#[compio::test]
async fn evidence_larger_than_the_model_takes_is_refused_as_too_large_and_nothing_is_sent() {
    let mut input = serde_json::from_str::<Value>(INPUT).unwrap();
    input["request"]["state"] = json!("word ".repeat(180_000));
    let mut world = World::sized(Mode::Anthropic, 100_000, 16384, vec![]).await;
    assert_error(
        bounded(world.evaluate(
            &parse_json(&input.to_string()).unwrap(),
            &Cancellation::default(),
        ))
        .await,
        "InputTooLarge",
    );
    world.assert_settled(0);
    world.stop().await;
}

#[compio::test]
async fn byte_limits_are_utf8_exact_and_oversized_output_is_not_retried() {
    let mut world = World::new(
        Mode::Anthropic,
        16384,
        vec![Reply::Stream {
            text: "é".repeat(BYTE_LIMIT / 2 + 1),
            finish: Some("end_turn"),
            usage: false,
        }],
    )
    .await;
    assert_error(
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
        "InvalidOutput",
    );
    world.assert_settled(1);
    world.stop().await;
    let mut input = serde_json::from_str::<Value>(INPUT).unwrap();
    input["request"]["state"] = json!("é".repeat(BYTE_LIMIT / 2));
    let mut world = World::new(Mode::Anthropic, 16384, vec![]).await;
    assert_error(
        bounded(world.evaluate(
            &parse_json(&input.to_string()).unwrap(),
            &Cancellation::default(),
        ))
        .await,
        "InputTooLarge",
    );
    world.assert_settled(0);
    assert_error(
        bounded(world.evaluate(
            &parse_json(r#"{"provider":"agent","request":{"state":{},"questions":[]}}"#).unwrap(),
            &Cancellation::default(),
        ))
        .await,
        "InvalidRequest",
    );
    world.assert_settled(0);
    world.stop().await;
}

#[compio::test]
async fn an_unavailable_decision_agent_dispatches_nothing() {
    let mut world = World::new(Mode::Anthropic, 16384, vec![]).await;
    world.decision.agents =
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![]));
    assert_error(
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default())).await,
        "Unavailable",
    );
    world.assert_settled(0);
    world.stop().await;
}

#[compio::test]
async fn cancellation_before_dispatch_or_during_a_request_never_recovers() {
    let mut world = World::new(Mode::Anthropic, 16384, vec![Reply::Hold]).await;
    let cancellation = Cancellation::default();
    cancellation.cancel();
    assert_error(
        bounded(world.evaluate(&parse_json(INPUT).unwrap(), &cancellation)).await,
        "Cancelled",
    );
    world.assert_settled(0);
    let cancellation = Cancellation::default();
    let input = parse_json(INPUT).unwrap();
    let result = {
        let mut evaluation = std::pin::pin!(world.evaluate(&input, &cancellation));
        bounded(async {
            let arrived = std::pin::pin!(world.provider.arrived.wait());
            match futures_util::future::select(evaluation.as_mut(), arrived).await {
                futures_util::future::Either::Left((result, _)) => {
                    panic!("request settled before cancellation: {result:?}")
                }
                futures_util::future::Either::Right((_, _)) => {}
            }
        })
        .await;
        cancellation.cancel();
        bounded(evaluation).await
    };
    assert_error(result, "Cancelled");
    world.assert_settled(1);
    world.stop().await;
}

#[compio::test]
async fn two_twenty_five_second_attempts_settle_within_the_sixty_second_budget() {
    let mut world = World::new(Mode::Anthropic, 16384, vec![Reply::Hold, Reply::Hold]).await;
    let started = std::time::Instant::now();
    let result = ycoding_core::exec::timeout(
        Duration::from_secs(55),
        world.evaluate(&parse_json(INPUT).unwrap(), &Cancellation::default()),
    )
    .await
    .expect("decision exceeded its two-attempt deadline");
    assert_error(result, "Timeout");
    assert!(started.elapsed() >= Duration::from_secs(50));
    world.assert_settled(2);
    world.stop().await;
}

fn hidden(id: &str, pin: Option<&str>) -> ycoding_schema::agent::Info {
    let mut agent = agent::empty(id.into());
    agent.hidden = true;
    agent.system = Some(ycoding_core::resources::agent::prompts::DECISION.into());
    agent.model =
        pin.map(|pin| ycoding_schema::model::Ref::decode(&parse_json(pin).unwrap()).unwrap());
    agent
}

#[compio::test]
async fn text_questions_return_bounded_text_and_reject_overlong_or_blank_text() {
    let input = parse_json(r#"{"provider":"agent","request":{"state":{"field":"name"},"questions":[{"type":"text","name":"reply","instructions":"Answer the field","maxLength":5}]}}"#).unwrap();
    let text = |value: &str| {
        stream(&document(
            json!([{"name":"reply","type":"text","answer":null,"choice":null,"score":null,"text":value,"confidence":0.9}]),
        ))
    };
    let mut world = World::new(Mode::Responses, 16384, vec![text("hello")]).await;
    let response = value(
        &bounded(world.evaluate(&input, &Cancellation::default()))
            .await
            .unwrap(),
    );
    assert_eq!(response["response"]["answers"][0]["text"], "hello");
    assert_eq!(response["response"]["answers"][0]["type"], "text");
    let schema = &world.seen()[0]["text"]["format"]["schema"]["properties"]["decisions"]["properties"]
        ["answers"]["items"]["anyOf"];
    assert_eq!(schema[0]["properties"]["text"]["type"], "string");
    assert_eq!(schema[1]["properties"]["text"]["type"], "null");
    world.stop().await;
    let mut world = World::new(Mode::Responses, 16384, vec![text("toolong"), text("   ")]).await;
    assert_error(
        bounded(world.evaluate(&input, &Cancellation::default())).await,
        "InvalidOutput",
    );
    world.stop().await;
    for invalid in [
        r#""maxLength":0"#,
        r#""maxLength":8193"#,
        r#""maxLength":1.5"#,
        r#""grade":true"#,
    ] {
        let input = parse_json(&format!(r#"{{"provider":"agent","request":{{"state":{{}},"questions":[{{"type":"text","name":"reply","instructions":"Answer",{invalid}}}]}}}}"#)).unwrap();
        let world = World::new(Mode::Responses, 16384, vec![]).await;
        assert_error(
            bounded(world.evaluate(&input, &Cancellation::default())).await,
            "InvalidRequest",
        );
    }
}

#[compio::test]
async fn every_evaluation_appends_one_audit_without_raw_answers_or_prompts() {
    let input = parse_json(r#"{"provider":"agent","request":{"state":{"secret":"do-not-store"},"questions":[{"type":"choice","name":"route","instructions":"Pick","choices":[{"value":"Fast"},{"value":"Careful"}]}]}}"#).unwrap();
    let mut world = World::new(
        Mode::Responses,
        16384,
        vec![stream(&document(json!([{"name":"route","type":"choice","answer":null,"choice":"Fast","score":null,"confidence":0.85}])))],
    )
    .await;
    bounded(world.evaluate(&input, &Cancellation::default()))
        .await
        .unwrap();
    let audits = world.audits();
    assert_eq!(audits.len(), 1);
    let audit = &audits[0];
    assert_eq!(audit["purpose"], "advisory");
    assert_eq!(audit["agent"], "decision");
    assert_eq!(audit["outcome"], "succeeded");
    assert_eq!(audit["attempts"], 1);
    assert_eq!(audit["route"], "openai-responses");
    assert_eq!(audit["fingerprint"].as_str().unwrap().len(), 64);
    assert!(audit.get("authority").is_none());
    let answer = &audit["answers"][0];
    assert!(answer["name"].as_str().unwrap().starts_with("sha256:"));
    assert!(answer["choice"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(answer["confidence"], 0.85);
    assert!(!audit.to_string().contains("do-not-store"));
    assert!(!audit.to_string().contains("Fast"));
    world.stop().await;

    let mut world = World::new(Mode::Responses, 16384, vec![Reply::Http(400, "bad")]).await;
    assert!(
        bounded(world.evaluate(&input, &Cancellation::default()))
            .await
            .is_err()
    );
    let audits = world.audits();
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0]["outcome"], "failed");
    assert_eq!(audits[0]["reason"], "provider-failed");
    assert!(audits[0].get("answers").is_none());
    world.stop().await;
}

#[compio::test]
async fn an_unavailable_decision_pin_never_hops_to_another_route() {
    let mut world = World::new(Mode::Responses, 16384, vec![valid()]).await;
    world.agents(vec![hidden(
        "decision",
        Some(r#"{"providerID":"missing","id":"gone"}"#),
    )]);
    assert_error(
        bounded(world.evaluate_as(&parse_json(INPUT).unwrap(), Some("advisory:one"))).await,
        "Unavailable",
    );
    assert!(world.seen().is_empty());
    world.stop().await;
}

#[compio::test]
async fn invocation_keys_must_be_nonempty_and_bounded() {
    let world = World::new(Mode::Responses, 16384, vec![]).await;
    for key in [String::new(), "k".repeat(257)] {
        assert_error(
            bounded(world.evaluate_as(&parse_json(INPUT).unwrap(), Some(&key))).await,
            "InvalidRequest",
        );
    }
    assert!(world.seen().is_empty());
}

#[compio::test]
async fn keyed_evaluations_join_one_request_and_reuse_the_settled_result() {
    let mut world = World::new(Mode::Responses, 16384, vec![valid(), valid()]).await;
    let input = parse_json(INPUT).unwrap();
    let (first, second) = futures_util::join!(
        world.evaluate_as(&input, Some("tool:msg_one:call_one")),
        world.evaluate_as(&input, Some("tool:msg_one:call_one")),
    );
    assert_eq!(first.unwrap(), second.unwrap());
    assert_eq!(world.seen().len(), 1);
    bounded(world.evaluate_as(&input, Some("tool:msg_one:call_one")))
        .await
        .unwrap();
    assert_eq!(world.seen().len(), 1);
    bounded(world.evaluate_as(&input, Some("tool:msg_one:call_two")))
        .await
        .unwrap();
    assert_eq!(world.seen().len(), 2);
    assert_eq!(world.audits().len(), 2);
    world.stop().await;
}

fn system_text(body: &Value) -> String {
    fn text(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join("\n"),
            Value::Object(fields) => fields
                .get("text")
                .or_else(|| fields.get("content"))
                .map(text)
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
    let mut parts = Vec::new();
    for key in ["system", "instructions"] {
        if let Some(value) = body.get(key) {
            parts.push(text(value));
        }
    }
    for key in ["messages", "input"] {
        for item in body
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if matches!(item["role"].as_str(), Some("system" | "developer")) {
                parts.push(text(&item["content"]));
            }
        }
    }
    parts.join("\n")
}

#[compio::test]
async fn every_decision_agent_sends_the_decision_prompt_once_in_its_effective_system() {
    let roots = ycoding_core::resources::config::Roots::development(&std::env::temp_dir().join(
        format!("ycoding-decision_agent-prompts-{}", std::process::id()),
    ))
    .unwrap();
    roots.seed_user_prompts().unwrap();
    let catalog =
        agent::builtin::catalog(&roots, ycoding_schema::session_scope::Scope::Bound).unwrap();
    for mode in [Mode::Anthropic, Mode::Responses] {
        {
            let mut world = World::new(mode, 16384, vec![valid()]).await;
            world.agents(catalog.clone());
            bounded(world.evaluate_as(&parse_json(INPUT).unwrap(), None))
                .await
                .unwrap();
            let seen = world.seen();
            assert_eq!(seen.len(), 1);
            let system = system_text(&seen[0]);
            assert_eq!(
                system.matches(agent::prompts::DECISION.trim()).count(),
                1,
                "{system}"
            );
            let records = world.ledger();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].attempts, 1);
            assert_eq!(records[0].source.as_str(), Some("decision"));
            assert_eq!(records[0].agent.as_str(), Some("decision"));
            assert!(records[0].input_id.is_none());
            assert_eq!(world.started.load(Ordering::SeqCst), 1);
            assert_eq!(world.settled.load(Ordering::SeqCst), 1);
            let audits = world.audits();
            assert_eq!(audits.len(), 1);
            assert_eq!(audits[0]["agent"], "decision");
            assert_eq!(audits[0]["purpose"], "advisory");
            assert!(audits[0].get("authority").is_none());
            world.stop().await;
        }
    }
}

async fn at_once(
    world: &World,
    input: &JsonValue,
    keys: &[String],
) -> Vec<Result<JsonValue, decision::Error>> {
    ycoding_core::exec::timeout(
        Duration::from_secs(120),
        Box::pin(futures_util::future::join_all(
            keys.iter()
                .map(|key| Box::pin(world.evaluate_as(input, Some(key)))),
        )),
    )
    .await
    .expect("decisions made at once did not settle")
}

const PROVIDER_SLOTS: usize = 8;

async fn under_pressure(
    world: &World,
    input: &JsonValue,
    keys: &[String],
    release: &Cancellation,
) -> Vec<Result<JsonValue, decision::Error>> {
    let before = world.seen().len();
    let (admitted, overflow) = keys.split_at(PROVIDER_SLOTS);
    let (mut results, ()) = futures_util::join!(at_once(world, input, admitted), async {
        bounded(async {
            while world.provider.seen.lock().unwrap().len() < before + PROVIDER_SLOTS {
                world.provider.arrived.wait().await.unwrap();
            }
            let declined = at_once(world, input, overflow).await;
            assert_eq!(
                declined,
                vec![Err(decision::Error::Unavailable); overflow.len()]
            );
            assert_eq!(world.seen().len(), before + PROVIDER_SLOTS);
        })
        .await;
        release.cancel();
    });
    for group in overflow.chunks(PROVIDER_SLOTS) {
        results.extend(at_once(world, input, group).await);
    }
    results
}

#[compio::test]
async fn forty_eight_decisions_enforce_backpressure_and_an_outage_leaves_nothing_waiting() {
    const CALLERS: usize = 48;
    let available = Cancellation::default();
    let down = Cancellation::default();
    let gate = |index: usize, release: &Cancellation, reply: Reply| {
        if index < PROVIDER_SLOTS {
            Reply::Gated(release.clone(), Box::new(reply))
        } else {
            reply
        }
    };
    let replies = (0..=CALLERS)
        .map(|i| gate(i, &available, valid()))
        .chain((0..CALLERS * 2).map(|i| gate(i, &down, Reply::ProviderError)))
        .chain([valid()])
        .collect();
    let mut world = World::new(Mode::Anthropic, 16384, replies).await;
    let input = parse_json(INPUT).unwrap();
    let keys = |group: &str| {
        (0..CALLERS)
            .map(|index| format!("{group}-{index}"))
            .collect::<Vec<_>>()
    };

    let began = std::time::Instant::now();
    let separate = under_pressure(&world, &input, &keys("separate"), &available).await;
    let separate_time = began.elapsed();
    assert_eq!(separate.len(), CALLERS);
    assert!(separate.iter().all(Result::is_ok), "{separate:?}");
    assert_eq!(world.seen().len(), CALLERS);

    let shared = at_once(&world, &input, &vec!["shared".to_owned(); CALLERS]).await;
    assert!(shared.iter().all(Result::is_ok), "{shared:?}");
    assert_eq!(world.seen().len(), CALLERS + 1);

    let began = std::time::Instant::now();
    let outage = under_pressure(&world, &input, &keys("outage"), &down).await;
    let outage_time = began.elapsed();
    assert_eq!(outage, vec![Err(decision::Error::ProviderFailed); CALLERS]);
    assert_eq!(world.seen().len(), CALLERS * 3 + 1);

    let recovered = at_once(&world, &input, &["recovered".to_owned()]).await;
    assert!(recovered[0].is_ok(), "{recovered:?}");
    assert_eq!(world.seen().len(), CALLERS * 3 + 2);
    assert_eq!(world.started.load(Ordering::SeqCst), CALLERS * 3 + 2);
    assert_eq!(world.settled.load(Ordering::SeqCst), CALLERS * 3 + 2);
    println!(
        "decision load: {CALLERS} under pressure, {PROVIDER_SLOTS} concurrent, including resubmission={}us | outage with resubmission={}us",
        separate_time.as_micros(),
        outage_time.as_micros()
    );
    world.stop().await;
}

#[compio::test]
async fn three_hundred_decisions_in_a_row_reuse_recent_results_and_drop_the_oldest() {
    const RUNS: usize = 300;
    let mut world = World::new(
        Mode::Responses,
        16384,
        (0..=RUNS).map(|_| valid()).collect(),
    )
    .await;
    let input = parse_json(INPUT).unwrap();
    let mut times = Vec::with_capacity(RUNS);
    for index in 0..RUNS {
        let began = std::time::Instant::now();
        let results = at_once(&world, &input, &[format!("run-{index}")]).await;
        assert!(results[0].is_ok(), "decision {index}: {results:?}");
        times.push(began.elapsed().as_micros());
    }
    assert_eq!(world.seen().len(), RUNS);

    let newest = at_once(&world, &input, &[format!("run-{}", RUNS - 1)]).await;
    assert!(newest[0].is_ok(), "{newest:?}");
    assert_eq!(world.seen().len(), RUNS);

    let oldest = at_once(&world, &input, &["run-0".to_owned()]).await;
    assert!(oldest[0].is_ok(), "{oldest:?}");
    assert_eq!(world.seen().len(), RUNS + 1);
    assert_eq!(world.started.load(Ordering::SeqCst), RUNS + 1);
    assert_eq!(world.settled.load(Ordering::SeqCst), RUNS + 1);

    let middle = |part: &[u128]| {
        let mut part = part.to_vec();
        part.sort_unstable();
        part[part.len() / 2]
    };
    println!(
        "decision run: first 50 median={}us | last 50 median={}us",
        middle(&times[..50]),
        middle(&times[RUNS - 50..])
    );
    world.stop().await;
}
