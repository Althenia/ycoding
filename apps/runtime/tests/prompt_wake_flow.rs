#[path = "support/production_owner.rs"]
mod production_owner;

mod support;

use compio::net::TcpListener;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use support::wire::ask;
use ycoding_core::exec::timeout;
use ycoding_core::{
    resources::{catalog::models_dev, config},
    session::prediction,
    ycoding_schema::{
        JsonValue, ObjectEncoder, parse_json, session, session_message, stringify_json,
    },
    ycoding_store::{Metadata, Options, Store},
};
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{Core, Identity, LocalAuth, Production, Services};

const REPLY: &str = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pong\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";

const FIRST: &str = "marker-first-turn";
const SECOND: &str = "marker-second-turn";
const COMMAND: &str = "marker-command-turn";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Turn {
    First,
    Second,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Turn(Turn),
    Suggestion(Turn),
    Unknown,
}

#[derive(Clone, Copy)]
struct Seen {
    kind: Kind,
    switched: bool,
}

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&key.into()),
        _ => None,
    }
}

fn items(value: Option<&JsonValue>) -> &[JsonValue] {
    match value {
        Some(JsonValue::Array(items)) => items,
        _ => &[],
    }
}

fn string(value: Option<&JsonValue>) -> String {
    match value {
        Some(JsonValue::String(value)) => value.to_utf8().unwrap_or_default(),
        _ => String::new(),
    }
}

fn classify(body: &[u8]) -> Seen {
    let body = std::str::from_utf8(body)
        .ok()
        .and_then(|body| parse_json(body).ok())
        .unwrap_or(JsonValue::Null);
    let messages = items(field(&body, "messages"));
    let text = |message: &JsonValue| match field(message, "content") {
        Some(JsonValue::Array(parts)) => parts
            .iter()
            .map(|part| string(field(part, "text")))
            .collect::<String>(),
        content => string(content),
    };
    let instruction = prediction::SYSTEM.lines().next().unwrap();
    let suggestion = messages.iter().any(|message| {
        matches!(
            string(field(message, "role")).as_str(),
            "system" | "developer"
        ) && text(message).contains(instruction)
    });
    let said = messages
        .iter()
        .filter(|message| string(field(message, "role")) == "user")
        .map(text)
        .collect::<String>();
    let turn = [
        (COMMAND, Turn::Command),
        (SECOND, Turn::Second),
        (FIRST, Turn::First),
    ]
    .into_iter()
    .find(|(marker, _)| said.contains(marker))
    .map(|(_, turn)| turn);
    Seen {
        kind: match turn {
            Some(turn) if suggestion => Kind::Suggestion(turn),
            Some(turn) => Kind::Turn(turn),
            None => Kind::Unknown,
        },
        switched: string(field(&body, "model")) == "switched-model",
    }
}

#[derive(Default)]
struct Requests {
    turns: BTreeSet<Turn>,
    suggestions: BTreeSet<Turn>,
}

impl Requests {
    fn record(&mut self, kind: Kind) -> Result<(), &'static str> {
        match kind {
            Kind::Turn(turn) if self.turns.insert(turn) => Ok(()),
            Kind::Turn(_) => Err("a turn was requested twice"),
            Kind::Suggestion(turn) if !self.turns.contains(&turn) => {
                Err("a suggestion was requested before its turn")
            }
            Kind::Suggestion(turn) if self.suggestions.insert(turn) => Ok(()),
            Kind::Suggestion(_) => Err("a turn got a second suggestion request"),
            Kind::Unknown => Err("an unknown kind of provider request"),
        }
    }

    fn drain(&mut self, received: &async_channel::Receiver<Seen>) {
        while let Ok(seen) = received.try_recv() {
            self.record(seen.kind).unwrap();
        }
    }

    async fn next_turn(&mut self, received: &async_channel::Receiver<Seen>) -> (Turn, bool) {
        timeout(Duration::from_secs(10), async {
            loop {
                let seen = received.recv().await.unwrap();
                self.record(seen.kind).unwrap();
                if let Kind::Turn(turn) = seen.kind {
                    break (turn, seen.switched);
                }
            }
        })
        .await
        .expect("the wake must start its provider turn")
    }
}

#[test]
fn a_second_turn_request_and_a_second_suggestion_are_rejected() {
    let message = |role: &str, content: &str| {
        ObjectEncoder::new()
            .field("role", role)
            .field("content", content)
            .finish()
    };
    let body = |system: &str, user: &str| {
        stringify_json(
            &ObjectEncoder::new()
                .field("model", "base-model")
                .field(
                    "messages",
                    &JsonValue::Array(vec![message("system", system), message("user", user)]),
                )
                .finish(),
        )
        .into_bytes()
    };
    let turn = classify(&body("agent", FIRST)).kind;
    let suggestion = classify(&body(prediction::SYSTEM, FIRST)).kind;
    assert_eq!(turn, Kind::Turn(Turn::First));
    assert_eq!(suggestion, Kind::Suggestion(Turn::First));
    assert_eq!(classify(&body("agent", "unmarked")).kind, Kind::Unknown);

    let mut requests = Requests::default();
    assert!(requests.record(suggestion).is_err());
    assert_eq!(requests.record(turn), Ok(()));
    assert_eq!(requests.record(suggestion), Ok(()));
    assert!(requests.record(suggestion).is_err());
    assert!(requests.record(turn).is_err());
    assert!(requests.record(Kind::Unknown).is_err());
}

#[test]
fn two_phase_prompt_and_command_wake_after_model_switch_with_failed_mcp() {
    production_owner::run(|host| {
        Box::pin(async move {
            timeout(Duration::from_secs(90), flow(host)).await.unwrap();
        })
    });
}

async fn flow(host: &production_owner::Host) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (requests, received) = async_channel::unbounded();
    let router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let requests = requests.clone();
            async move {
                requests.try_send(classify(&body)).unwrap();
                axum::http::Response::builder()
                    .status(200)
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(REPLY))
                    .unwrap()
            }
        }),
    );
    let (stop_provider, stopped_provider) = see::sync::channel(false);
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
        "prompt-wake-flow-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        roots.config.join("ycoding.json"),
        format!(
            r#"{{
                "model":{{"providerID":"openai","model":"base-model"}},
                "providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}},"models":{{"switched-model":{{"variants":[{{"id":"high"}}]}}}}}}}},
                "commands":{{"pingcmd":{{"template":"{COMMAND} $1"}}}},
                "mcp":{{"servers":{{"broken":{{"type":"local","command":["/nonexistent-ycoding-mcp-binary"]}}}}}}
            }}"#
        ),
    )
    .unwrap();
    let catalog = roots.cache.join("models.json");
    std::fs::write(
        &catalog,
        r#"{
            "openai":{
                "id":"openai",
                "name":"Fixture",
                "env":["OPENAI_API_KEY"],
                "npm":"@ai-sdk/openai-compatible",
                "models":{
                    "base-model":{
                        "id":"base-model",
                        "name":"Base Model",
                        "release_date":"2026-01-01",
                        "attachment":false,
                        "reasoning":false,
                        "tool_call":true,
                        "modalities":{"input":["text"],"output":["text"]},
                        "limit":{"context":128000,"output":8192},
                        "cost":{"input":1,"output":2}
                    },
                    "switched-model":{
                        "id":"switched-model",
                        "name":"Switched Model",
                        "release_date":"2026-01-01",
                        "attachment":false,
                        "reasoning":true,
                        "tool_call":true,
                        "modalities":{"input":["text"],"output":["text"]},
                        "limit":{"context":128000,"output":8192},
                        "cost":{"input":1,"output":2}
                    }
                }
            }
        }"#,
    )
    .unwrap();

    let store = host.retain(
        Store::initialize(
            root.join("store.redb"),
            Options::core(),
            ycoding_core::ycoding_store::native::catalog(
                ycoding_core::ycoding_store::native::DatabaseKind::Core,
            ),
            Metadata::new([9; 16], 1),
        )
        .unwrap(),
        Some(&root),
    );
    let core = Core::production(
        &host.owner,
        store,
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory: directory.clone(),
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

    let services = Services {
        identity: Identity {
            version: "wake-flow".into(),
            pid: std::process::id() as u64,
            source_epoch: "wake-source".into(),
        },
        auth: LocalAuth::disabled(),
        cors: vec![],
        budgets: Budgets::default(),
        core: Some(core.clone()),
    };
    let server = support::start(services, ycoding_runtime::standard().unwrap()).await;
    let mut client = support::Client::open(server.address(), &[]).await.unwrap();
    let session_id = session::Id::new("ses_wake").unwrap();
    let scope = support::session_scope("ses_wake");

    let created: v5::SessionCreateResult = ask(
        &mut client,
        "session.create",
        support::wire::location_scope(&directory.to_string_lossy()),
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                id: Some(support::text("ses_wake")),
                title: Some(support::text("Title of ses_wake")),
                ..Default::default()
            },
        },
    )
    .await;
    assert_eq!(support::units(&created.data.id), "ses_wake");
    let mcp_list: v5::McpListResult = ask(
        &mut client,
        "mcp.list",
        support::wire::location_scope(&directory.to_string_lossy()),
        v5::McpListRequest {
            query: v5::LocationQuery { location: None },
        },
    )
    .await;
    assert_eq!(mcp_list.data.items.len(), 1);

    let prompt_req = |id: &str, text: &str, resume: bool| v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: support::text("ses_wake"),
        },
        payload: v5::SessionPromptRequestPayload {
            id: Some(support::text(id)),
            text: support::text(text),
            text_upload: None,
            files: None,
            agents: None,
            delivery: Some(v5::SessionPromptRequestPayloadDelivery::Steer as i32),
            metadata: None,
            resume: Some(resume),
        },
    };

    let mut seen = Requests::default();

    // 1. Fresh session: admit (resume: false) then wake (resume: true) with same ID
    let admitted: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_first", FIRST, false),
    )
    .await;
    assert_eq!(support::units(&admitted.data.id), "msg_first");
    timeout(
        Duration::from_secs(10),
        core.execution.await_idle(&session_id),
    )
    .await
    .unwrap();
    seen.drain(&received);
    assert!(
        !seen.turns.contains(&Turn::First),
        "resume: false must not start a turn"
    );

    let woken: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_first", FIRST, true),
    )
    .await;
    assert_eq!(woken.data.admitted_seq, admitted.data.admitted_seq);
    assert_eq!(seen.next_turn(&received).await, (Turn::First, false));
    timeout(
        Duration::from_secs(10),
        core.execution.await_idle(&session_id),
    )
    .await
    .unwrap();
    let Some((_, session_message::Info::User(first_user))) = core
        .sessions
        .message(&session_message::Id::new("msg_first").unwrap())
        .unwrap()
    else {
        panic!("expected first user message");
    };
    assert!(
        first_user.time.consumed.is_some(),
        "first prompt must be consumed"
    );

    // 2. Switch model immediately, then two-phase prompt with same ID
    let _: v5::SessionSwitchModelResult = ask(
        &mut client,
        "session.switchModel",
        scope.clone(),
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: support::text("ses_wake"),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: Some(v5::ModelRef {
                    provider_id: support::text("openai"),
                    id: support::text("switched-model"),
                    variant: Some(support::text("high")),
                    profile: None,
                }),
            },
        },
    )
    .await;

    let admitted_second: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_after_switch", SECOND, false),
    )
    .await;
    timeout(
        Duration::from_secs(10),
        core.execution.await_idle(&session_id),
    )
    .await
    .unwrap();
    seen.drain(&received);
    assert!(
        !seen.turns.contains(&Turn::Second),
        "resume: false must not start a turn"
    );
    let woken_second: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_after_switch", SECOND, true),
    )
    .await;
    assert_eq!(
        woken_second.data.admitted_seq,
        admitted_second.data.admitted_seq
    );
    assert_eq!(seen.next_turn(&received).await, (Turn::Second, true));
    timeout(
        Duration::from_secs(10),
        core.execution.await_idle(&session_id),
    )
    .await
    .unwrap();
    let Some((_, session_message::Info::User(second_user))) = core
        .sessions
        .message(&session_message::Id::new("msg_after_switch").unwrap())
        .unwrap()
    else {
        panic!("expected second user message");
    };
    assert!(second_user.time.consumed.is_some());

    // 3. Two-phase session.command admit (resume: false) then retry/wake (resume: true)
    let cmd_req = |resume: bool| v5::SessionCommandRequest {
        params: v5::SessionCommandRequestParams {
            session_id: support::text("ses_wake"),
        },
        payload: v5::SessionCommandRequestPayload {
            id: Some(support::text("msg_cmd_wake")),
            command: support::text("pingcmd"),
            arguments: Some(support::text("hello")),
            model: None,
            agent: None,
            agents: None,
            files: None,
            delivery: Some(v5::SessionCommandRequestPayloadDelivery::Steer as i32),
            resume: Some(resume),
        },
    };
    let admitted_cmd: v5::SessionCommandResult = ask(
        &mut client,
        "session.command",
        scope.clone(),
        cmd_req(false),
    )
    .await;
    timeout(
        Duration::from_secs(10),
        core.execution.await_idle(&session_id),
    )
    .await
    .unwrap();
    seen.drain(&received);
    assert!(
        !seen.turns.contains(&Turn::Command),
        "resume: false must not start a turn"
    );
    let woken_cmd: v5::SessionCommandResult =
        ask(&mut client, "session.command", scope.clone(), cmd_req(true)).await;
    assert_eq!(woken_cmd.data.admitted_seq, admitted_cmd.data.admitted_seq);
    assert_eq!(seen.next_turn(&received).await, (Turn::Command, true));
    timeout(
        Duration::from_secs(10),
        core.execution.await_idle(&session_id),
    )
    .await
    .unwrap();
    let Some((_, session_message::Info::User(cmd_user))) = core
        .sessions
        .message(&session_message::Id::new("msg_cmd_wake").unwrap())
        .unwrap()
    else {
        panic!("expected command user message");
    };
    assert!(cmd_user.time.consumed.is_some());

    let transcript = core.sessions.transcript(&session_id).unwrap();
    let assistant_count = transcript
        .iter()
        .filter(|message| matches!(message, session_message::Info::Assistant(_)))
        .count();
    assert_eq!(assistant_count, 3);

    drop(client);
    server.shutdown().await.unwrap();
    core.shutdown().await.unwrap();
    seen.drain(&received);
    assert_eq!(
        seen.turns,
        BTreeSet::from([Turn::First, Turn::Second, Turn::Command])
    );
    stop_provider.send(true).unwrap();
    provider.await.unwrap();
}
