#[path = "support/production_owner.rs"]
mod production_owner;

mod support;

use std::{collections::BTreeMap, time::Duration};
use support::wire::ask;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use ycoding_core::{
    resources::{catalog::models_dev, config},
    ycoding_schema::{session, session_message},
    ycoding_store::{Metadata, Options, Store, session::SessionTable},
};
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{Core, Identity, LocalAuth, Production, Services};

const REPLY: &str = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pong\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";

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
    let (requests, mut received) = mpsc::unbounded_channel();
    let router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let requests = requests.clone();
            async move {
                requests
                    .send(String::from_utf8(body.to_vec()).unwrap())
                    .unwrap();
                axum::http::Response::builder()
                    .status(200)
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(REPLY))
                    .unwrap()
            }
        }),
    );
    let (stop_provider, stopped_provider) = tokio::sync::watch::channel(false);
    let provider = tokio::spawn(async move {
        let mut stopped = stopped_provider;
        axum::serve(listener, router)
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
                "commands":{{"pingcmd":{{"template":"Command says $1"}}}},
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
        None,
    );
    let path = directory.to_str().unwrap().to_owned();
    store
        .submit(move |tx| {
            ycoding_core::ycoding_store::project::ProjectTable::insert(
                tx,
                &ycoding_core::ycoding_store::project::Project {
                    id: "prj_wake".into(),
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
            let mut row = support::record("ses_wake");
            row.project_id = "prj_wake".into();
            row.directory = path.into();
            row.time_created = 10;
            row.time_updated = 10;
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
            cursor: None,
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

    // 1. Fresh session: admit (resume: false) then wake (resume: true) with same ID
    let admitted: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_first", "ping", false),
    )
    .await;
    assert_eq!(support::units(&admitted.data.id), "msg_first");
    assert!(received.try_recv().is_err());

    let woken: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_first", "ping", true),
    )
    .await;
    assert_eq!(woken.data.admitted_seq, admitted.data.admitted_seq);
    let body = timeout(Duration::from_secs(10), received.recv())
        .await
        .expect("phase-2 session.prompt wake must start provider turn")
        .unwrap();
    assert!(body.contains("ping"));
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
                model: v5::ModelRef {
                    provider_id: support::text("openai"),
                    id: support::text("switched-model"),
                    variant: Some(support::text("high")),
                    profile: None,
                },
            },
        },
    )
    .await;

    let admitted_second: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_after_switch", "ping after switch", false),
    )
    .await;
    assert!(received.try_recv().is_err());
    let woken_second: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        scope.clone(),
        prompt_req("msg_after_switch", "ping after switch", true),
    )
    .await;
    assert_eq!(
        woken_second.data.admitted_seq,
        admitted_second.data.admitted_seq
    );
    let body = timeout(Duration::from_secs(10), received.recv())
        .await
        .expect("prompt after switchModel must start provider turn")
        .unwrap();
    assert!(body.contains("switched-model"));
    assert!(body.contains("ping after switch"));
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
    assert!(received.try_recv().is_err());
    let woken_cmd: v5::SessionCommandResult =
        ask(&mut client, "session.command", scope.clone(), cmd_req(true)).await;
    assert_eq!(woken_cmd.data.admitted_seq, admitted_cmd.data.admitted_seq);
    let body = timeout(Duration::from_secs(10), received.recv())
        .await
        .expect("retried session.command with resume=true must start provider turn")
        .unwrap();
    assert!(body.contains("Command says hello"));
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
    stop_provider.send(true).unwrap();
    provider.await.unwrap();
}
