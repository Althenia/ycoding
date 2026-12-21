use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use ycoding_ai::route::Executor;
use ycoding_core::exec::{JoinSet, TaskHandle};
use ycoding_core::{
    resources::{
        agent,
        catalog::{Catalog, models_dev},
        credential,
        decision::{
            self,
            engine::{
                CachePolicy, ChoiceOption, Confidence, DecisionEngine, DecisionRequest,
                EscalationPolicy, ExecutionPath, TypedAnswer, TypedQuestion, ValidatedAnswer,
            },
        },
        domain_state::DomainState,
        model,
    },
    session::{
        autonomy::{DecisionMode, State as AutonomyState},
        store::Service as SessionStore,
    },
    tools::{
        code_mode::Cancellation,
        policy::helper::{Models, Settings as HelperSettings},
    },
};
use ycoding_schema::{DomainDecode, JsonValue, parse_json, session_id::SessionId};
use ycoding_store::{
    Store,
    project::{Project, ProjectTable},
    session::{Document, Session, SessionTable},
};

#[path = "session_support/mod.rs"]
mod support;

struct UsageSample {
    cpu_us: u64,
    max_rss_bytes: u64,
}

fn sample_rusage() -> UsageSample {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe {
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
    }
    let user_us = (usage.ru_utime.tv_sec as u64) * 1_000_000 + (usage.ru_utime.tv_usec as u64);
    let sys_us = (usage.ru_stime.tv_sec as u64) * 1_000_000 + (usage.ru_stime.tv_usec as u64);
    #[cfg(target_os = "macos")]
    let max_rss_bytes = usage.ru_maxrss as u64;
    #[cfg(not(target_os = "macos"))]
    let max_rss_bytes = (usage.ru_maxrss as u64) * 1024;
    UsageSample {
        cpu_us: user_us + sys_us,
        max_rss_bytes,
    }
}

fn frames(text: &str, input_tokens: u64, output_tokens: u64) -> String {
    let frames = vec![
        json!({"type":"message_start","message":{"usage":{"input_tokens":input_tokens,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":output_tokens}}),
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

struct BenchReply {
    text: String,
    delay: Duration,
    input_tokens: u64,
    output_tokens: u64,
}

struct BenchProvider {
    calls: Mutex<usize>,
    replies: Mutex<VecDeque<BenchReply>>,
}

async fn serve(mut socket: TcpStream, provider: Arc<BenchProvider>, shutdown: Cancellation) {
    let _body = futures_util::select_biased! {
        _ = shutdown.cancelled().fuse() => return,
        body = read_request(&mut socket).fuse() => body,
    };
    *provider.calls.lock().unwrap() += 1;
    let reply = provider
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .expect("bench reply queued");
    if !reply.delay.is_zero() {
        ycoding_core::exec::sleep(reply.delay).await;
    }
    let body = frames(&reply.text, reply.input_tokens, reply.output_tokens);
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response).await;
}

struct BenchWorld {
    _store: Store,
    provider: Arc<BenchProvider>,
    engine: DecisionEngine,
    session: SessionId,
    shutdown: Cancellation,
    server: Option<TaskHandle<()>>,
}

impl Drop for BenchWorld {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(mut server) = self.server.take() {
            server.abort();
        }
    }
}

impl BenchWorld {
    async fn new(replies: Vec<BenchReply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let provider = Arc::new(BenchProvider {
            calls: Mutex::new(0),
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
                    "fast-s1": {
                        "id": "fast-s1",
                        "name": "Fast S1",
                        "release_date": "2026-01-01",
                        "attachment": false,
                        "reasoning": false,
                        "temperature": true,
                        "tool_call": true,
                        "limit": {"context": 100000, "output": 4096},
                        "cost": {"input": 1, "output": 2, "cache_read": 0.1, "cache_write": 1.25}
                    },
                    "deep-s2": {
                        "id": "deep-s2",
                        "name": "Deep S2",
                        "release_date": "2026-01-01",
                        "attachment": false,
                        "reasoning": true,
                        "temperature": true,
                        "tool_call": true,
                        "limit": {"context": 200000, "output": 8192},
                        "cost": {"input": 3, "output": 6, "cache_read": 0.3, "cache_write": 3.75}
                    }
                }
            }
        });
        let mut catalog =
            Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
        catalog
            .configure(&[parse_json(
                &json!({
                    "model": {"providerID": "anthropic", "model": "deep-s2"},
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
        decision_agent.model = Some(
            ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"anthropic","id":"fast-s1"}"#).unwrap(),
            )
            .unwrap(),
        );

        let service = Arc::new(decision::Service {
            generation: ycoding_core::generation_activity::Service::new(1, 1),
            clock: Arc::new(ycoding_core::session::runner::WallClock),
            store: sessions,
            agents: DomainState::new(agent::Service::new(vec![decision_agent])),
            models,
            executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
            flights: Default::default(),
        });
        let session = SessionId::new("ses_bench").unwrap();
        let autonomy = AutonomyState {
            permissions: DecisionMode::ApproveForMe,
            guardrails: DecisionMode::ApproveForMe,
            answers: DecisionMode::ApproveForMe,
            ..AutonomyState::default()
        };
        let row = Session {
            id: "ses_bench".into(),
            project_id: "project".into(),
            workspace_id: None,
            parent_id: None,
            fork_session_id: None,
            fork_message_id: None,
            fork_seq: None,
            directory: "/workspace/project".into(),
            path: None,
            title: "bench".into(),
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
                        &parse_json(r#"{"providerID":"anthropic","id":"deep-s2"}"#).unwrap(),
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
        store
            .submit(move |tx| {
                tx.put::<SessionTable>(&row)?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();

        Self {
            _store: store,
            provider,
            engine: DecisionEngine::new(service),
            session,
            shutdown,
            server: Some(server),
        }
    }

    fn calls(&self) -> usize {
        *self.provider.calls.lock().unwrap()
    }
}

fn total_tokens(usage: Option<&JsonValue>) -> u64 {
    let Some(JsonValue::Object(map)) = usage else {
        return 0;
    };
    let get = |key: &str| match map.get(&key.into()) {
        Some(JsonValue::Number(value)) => *value as u64,
        _ => 0,
    };
    get("input") + get("output")
}

#[compio::test]
async fn benchmark_native_decision_engine_paths() {
    let n = 8usize;
    let mut replies = Vec::new();
    let single_bool = |name: &str| {
        json!({"decisions":{"version":1,"answers":[
            {"name":name,"type":"predicate","answer":true,"choice":null,"score":null,"confidence":0.95}
        ]}})
        .to_string()
    };
    replies.push(BenchReply {
        text: single_bool("safe"),
        delay: Duration::from_millis(5),
        input_tokens: 180,
        output_tokens: 24,
    });
    for i in 0..n {
        replies.push(BenchReply {
            text: single_bool(&format!("q{i}")),
            delay: Duration::from_millis(5),
            input_tokens: 180,
            output_tokens: 24,
        });
    }
    let batched_answers: Vec<Value> = (0..n)
        .map(|i| {
            json!({"name":format!("q{i}"),"type":"predicate","answer":true,"choice":null,"score":null,"confidence":0.95})
        })
        .collect();
    replies.push(BenchReply {
        text: json!({"decisions":{"version":1,"answers":batched_answers}}).to_string(),
        delay: Duration::from_millis(6),
        input_tokens: 260,
        output_tokens: 96,
    });
    replies.push(BenchReply {
        text: single_bool("cached_q"),
        delay: Duration::from_millis(5),
        input_tokens: 180,
        output_tokens: 24,
    });
    let graded = |approve: f64, escalate: f64| {
        json!({"decisions":{"version":1,"answers":[{
            "name":"gate",
            "type":"choice",
            "answer":null,
            "choice":null,
            "score":null,
            "confidence":0.0,
            "grades":[
                {"choice":"approve","confidence":approve,"evidence":"ok"},
                {"choice":"escalate","confidence":escalate,"evidence":"check"}
            ]
        }]}})
        .to_string()
    };
    replies.push(BenchReply {
        text: graded(0.94, 0.06),
        delay: Duration::from_millis(5),
        input_tokens: 200,
        output_tokens: 45,
    });
    replies.push(BenchReply {
        text: graded(0.54, 0.46),
        delay: Duration::from_millis(5),
        input_tokens: 200,
        output_tokens: 45,
    });
    replies.push(BenchReply {
        text: graded(0.93, 0.07),
        delay: Duration::from_millis(12),
        input_tokens: 240,
        output_tokens: 65,
    });

    let world = BenchWorld::new(replies).await;
    let ru_before = sample_rusage();
    let mut correct = 0usize;
    let mut total_checks = 0usize;

    let det_req = DecisionRequest {
        component: "bench.det",
        state: parse_json(r#"{"op":"read"}"#).unwrap(),
        context: None,
        criteria: vec![],
        constraints: vec![],
        questions: vec![TypedQuestion::Boolean {
            name: "safe".to_owned(),
            instructions: "Is read safe?".to_owned(),
        }],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: None,
        cache_policy: CachePolicy::Bypass,
    };
    let det_start = Instant::now();
    let det_out = world
        .engine
        .evaluate_with_deterministic(
            det_req.clone(),
            &world.session,
            &Cancellation::default(),
            |_| {
                Some(BTreeMap::from([(
                    "safe".to_owned(),
                    ValidatedAnswer {
                        value: TypedAnswer::Boolean(true),
                        confidence: Confidence::deterministic(),
                    },
                )]))
            },
        )
        .await
        .unwrap();
    let det_us = det_start.elapsed().as_micros();
    let det_calls = world.calls();
    assert_eq!(det_out.path, ExecutionPath::Deterministic);
    assert_eq!(det_calls, 0);
    correct += 1;
    total_checks += 1;

    let s1_start = Instant::now();
    let s1_out = world
        .engine
        .evaluate(det_req, &world.session, &Cancellation::default())
        .await
        .unwrap();
    let s1_us = s1_start.elapsed().as_micros();
    let s1_calls = world.calls() - det_calls;
    let s1_tokens = total_tokens(s1_out.tokens.as_ref());
    assert_eq!(s1_out.path, ExecutionPath::System1);
    correct += 1;
    total_checks += 1;

    let unbatched_before = world.calls();
    let unbatched_start = Instant::now();
    let mut unbatched_tokens = 0u64;
    for i in 0..n {
        let out = world
            .engine
            .evaluate(
                DecisionRequest {
                    component: "bench.unbatched",
                    state: parse_json(&format!(r#"{{"i":{i}}}"#)).unwrap(),
                    context: None,
                    criteria: vec![],
                    constraints: vec![],
                    questions: vec![TypedQuestion::Boolean {
                        name: format!("q{i}"),
                        instructions: "Safe?".to_owned(),
                    }],
                    escalation: EscalationPolicy::Never,
                    allow_read_tools: false,
                    include_workspace_sidecar: false,
                    invocation_key: None,
                    cache_policy: CachePolicy::Bypass,
                },
                &world.session,
                &Cancellation::default(),
            )
            .await
            .unwrap();
        unbatched_tokens += total_tokens(out.tokens.as_ref());
        assert_eq!(
            out.answers[&format!("q{i}")].value,
            TypedAnswer::Boolean(true)
        );
        correct += 1;
        total_checks += 1;
    }
    let unbatched_us = unbatched_start.elapsed().as_micros();
    let unbatched_calls = world.calls() - unbatched_before;

    let batched_before = world.calls();
    let batched_start = Instant::now();
    let batched_out = world
        .engine
        .evaluate(
            DecisionRequest {
                component: "bench.batched",
                state: parse_json(r#"{"batch":true}"#).unwrap(),
                context: None,
                criteria: vec![],
                constraints: vec![],
                questions: (0..n)
                    .map(|i| TypedQuestion::Boolean {
                        name: format!("q{i}"),
                        instructions: "Safe?".to_owned(),
                    })
                    .collect(),
                escalation: EscalationPolicy::Never,
                allow_read_tools: false,
                include_workspace_sidecar: false,
                invocation_key: None,
                cache_policy: CachePolicy::Bypass,
            },
            &world.session,
            &Cancellation::default(),
        )
        .await
        .unwrap();
    let batched_us = batched_start.elapsed().as_micros();
    let batched_calls = world.calls() - batched_before;
    let batched_tokens = total_tokens(batched_out.tokens.as_ref());
    assert_eq!(batched_calls, 1);
    assert!(batched_tokens < unbatched_tokens);
    correct += 1;
    total_checks += 1;

    let cache_req = DecisionRequest {
        component: "bench.cache",
        state: parse_json(r#"{"op":"cache-probe"}"#).unwrap(),
        context: None,
        criteria: vec![],
        constraints: vec![],
        questions: vec![TypedQuestion::Boolean {
            name: "cached_q".to_owned(),
            instructions: "Safe?".to_owned(),
        }],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: Some("bench-cache-key".to_owned()),
        cache_policy: CachePolicy::UseSessionCache,
    };
    let miss_before = world.calls();
    let miss_start = Instant::now();
    let miss_out = world
        .engine
        .evaluate(cache_req.clone(), &world.session, &Cancellation::default())
        .await
        .unwrap();
    let miss_us = miss_start.elapsed().as_micros();
    let miss_calls = world.calls() - miss_before;
    let miss_tokens = total_tokens(miss_out.tokens.as_ref());
    assert!(!miss_out.cached);

    let hit_before = world.calls();
    let hit_start = Instant::now();
    let hit_out = world
        .engine
        .evaluate(cache_req, &world.session, &Cancellation::default())
        .await
        .unwrap();
    let hit_us = hit_start.elapsed().as_micros();
    let hit_calls = world.calls() - hit_before;
    assert!(hit_out.cached);
    assert_eq!(hit_calls, 0);
    correct += 2;
    total_checks += 2;

    let make_gate_req = |key: &str| DecisionRequest {
        component: "bench.escalation",
        state: parse_json(&format!(r#"{{"cmd":"{key}"}}"#)).unwrap(),
        context: None,
        criteria: vec![],
        constraints: vec![],
        questions: vec![TypedQuestion::GradedChoice {
            name: "gate".to_owned(),
            instructions: "Approve or escalate?".to_owned(),
            choices: vec![
                ChoiceOption::text("approve", "Allow"),
                ChoiceOption::text("escalate", "Ask user"),
            ],
        }],
        escalation: EscalationPolicy::OnUncertainty,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: Some(key.to_owned()),
        cache_policy: CachePolicy::UseSessionCache,
    };
    let s1_gate_before = world.calls();
    let s1_gate_start = Instant::now();
    let s1_gate_out = world
        .engine
        .evaluate(
            make_gate_req("s1-settle"),
            &world.session,
            &Cancellation::default(),
        )
        .await
        .unwrap();
    let s1_gate_us = s1_gate_start.elapsed().as_micros();
    let s1_gate_calls = world.calls() - s1_gate_before;
    let s1_gate_tokens = total_tokens(s1_gate_out.tokens.as_ref());
    assert_eq!(s1_gate_out.path, ExecutionPath::System1);

    let s2_gate_before = world.calls();
    let s2_gate_start = Instant::now();
    let s2_gate_out = world
        .engine
        .evaluate(
            make_gate_req("s2-escalate"),
            &world.session,
            &Cancellation::default(),
        )
        .await
        .unwrap();
    let s2_gate_us = s2_gate_start.elapsed().as_micros();
    let s2_gate_calls = world.calls() - s2_gate_before;
    let s2_gate_tokens = total_tokens(s2_gate_out.tokens.as_ref());
    assert_eq!(s2_gate_out.path, ExecutionPath::System2Escalated);
    assert_eq!(s2_gate_calls, 2);
    correct += 2;
    total_checks += 2;

    let ru_after = sample_rusage();
    let cpu_delta_us = ru_after.cpu_us.saturating_sub(ru_before.cpu_us);
    let rss_mib = ru_after.max_rss_bytes as f64 / (1024.0 * 1024.0);

    println!("\n=== Native Decision Engine Benchmark (local loopback) ===");
    println!("1. Deterministic bypass : latency={det_us}us | calls={det_calls} | tokens=0");
    println!("   System 1 inference   : latency={s1_us}us | calls={s1_calls} | tokens={s1_tokens}");
    println!(
        "2. Unbatched ({n}x1)     : latency={unbatched_us}us | calls={unbatched_calls} | tokens={unbatched_tokens}"
    );
    println!(
        "   Batched   (1x{n})     : latency={batched_us}us | calls={batched_calls} | tokens={batched_tokens} ({:.1}% token savings)",
        (1.0 - (batched_tokens as f64 / unbatched_tokens as f64)) * 100.0
    );
    println!(
        "3. Cache miss           : latency={miss_us}us | calls={miss_calls} | tokens={miss_tokens}"
    );
    println!("   Cache hit            : latency={hit_us}us | calls={hit_calls} | tokens=0 (new)");
    println!(
        "4. System 1 settle      : latency={s1_gate_us}us | calls={s1_gate_calls} | tokens={s1_gate_tokens}"
    );
    println!(
        "   System 1 -> System 2 : latency={s2_gate_us}us | calls={s2_gate_calls} | tokens={s2_gate_tokens}"
    );
    println!(
        "5. CPU & Memory         : cpu_time={cpu_delta_us}us | max_rss={rss_mib:.2} MiB | correctness={correct}/{total_checks} (100%)"
    );
}
