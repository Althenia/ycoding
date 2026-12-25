#![cfg(unix)]

#[path = "support/production_owner.rs"]
mod production_owner;

mod support;

use compio::net::TcpListener;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use support::wire::ask;
use ycoding_core::exec::timeout;
use ycoding_core::{
    resources::{catalog::models_dev, config},
    ycoding_store::{Metadata, Options, Store},
};
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{Core, Identity, LocalAuth, Production, Services};

const REPLY: &str = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pong\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";

const PROMPT: &str = "marker-step";

#[test]
fn a_step_waiting_on_a_silent_mcp_server_leaves_the_skills_list_answering_and_sends_the_same_skills()
 {
    production_owner::run(|host| {
        Box::pin(async move {
            timeout(Duration::from_secs(120), flow(host)).await.unwrap();
        })
    });
}

async fn flow(host: &production_owner::Host) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (requests, received) = async_channel::unbounded::<String>();
    let router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let requests = requests.clone();
            async move {
                requests
                    .try_send(String::from_utf8_lossy(&body).into_owned())
                    .unwrap();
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
        "skills-wait-{}-{}",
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
                "providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},
                "permissions":[{{"action":"skill","resource":"hidden","effect":"deny"}}],
                "mcp":{{"servers":{{"silent":{{"type":"local","command":["/bin/sh","-c","cat >/dev/null"],"timeout":{{"startup":20000}}}}}}}}
            }}"#
        ),
    )
    .unwrap();
    for name in ["zeta", "hidden", "alpha"] {
        let skill = roots.config.join("skills").join(name);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: marker-skill-{name}\n---\n\nBody of {name}.\n"
            ),
        )
        .unwrap();
    }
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
            version: "skills-wait".into(),
            pid: std::process::id() as u64,
            source_epoch: "skills-source".into(),
        },
        auth: LocalAuth::disabled(),
        cors: vec![],
        budgets: Budgets::default(),
        core: Some(core.clone()),
    };
    let server = support::start(services, ycoding_runtime::standard().unwrap()).await;
    let mut client = support::Client::open(server.address(), &[]).await.unwrap();
    let project = directory.to_string_lossy().into_owned();

    let _: v5::SessionCreateResult = ask(
        &mut client,
        "session.create",
        support::wire::location_scope(&project),
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                id: Some(support::text("ses_skills_wait")),
                title: Some(support::text("Skills wait")),
                ..Default::default()
            },
        },
    )
    .await;
    let _: v5::SessionPromptResult = ask(
        &mut client,
        "session.prompt",
        support::session_scope("ses_skills_wait"),
        v5::SessionPromptRequest {
            params: v5::SessionPromptRequestParams {
                session_id: support::text("ses_skills_wait"),
            },
            payload: v5::SessionPromptRequestPayload {
                id: Some(support::text("msg_step")),
                text: support::text(PROMPT),
                text_upload: None,
                files: None,
                agents: None,
                delivery: Some(v5::SessionPromptRequestPayloadDelivery::Steer as i32),
                metadata: None,
                resume: Some(true),
            },
        },
    )
    .await;

    let polled = Instant::now();
    while polled.elapsed() < Duration::from_secs(8) {
        let listed: v5::SkillListResult = timeout(
            Duration::from_secs(3),
            ask(
                &mut client,
                "skill.list",
                support::wire::location_scope(&project),
                v5::SkillListRequest {
                    query: support::wire::query(&project, None),
                },
            ),
        )
        .await
        .expect("the skills list waited for the MCP server");
        let ids = listed
            .data
            .items
            .iter()
            .map(|skill| support::units(&skill.id))
            .collect::<Vec<_>>();
        assert!(ids.iter().any(|id| id == "alpha") && ids.iter().any(|id| id == "zeta"));
        ycoding_core::exec::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        received.is_empty(),
        "the step must still be waiting for the MCP server while the list answers"
    );

    let sent = timeout(Duration::from_secs(60), async {
        loop {
            let body = received.recv().await.unwrap();
            if body.contains(PROMPT) && body.contains("marker-skill-alpha") {
                return body;
            }
        }
    })
    .await
    .expect("the step never sent its skills to the model");
    assert!(
        sent.find("marker-skill-alpha").unwrap() < sent.find("marker-skill-zeta").unwrap(),
        "skills keep their order"
    );
    assert!(
        !sent.contains("marker-skill-hidden"),
        "a denied skill must not reach the model"
    );
    timeout(
        Duration::from_secs(30),
        core.execution.await_idle(
            &ycoding_core::ycoding_schema::session::Id::new("ses_skills_wait").unwrap(),
        ),
    )
    .await
    .unwrap();

    drop(client);
    server.shutdown().await.unwrap();
    core.shutdown().await.unwrap();
    stop_provider.send(true).unwrap();
    provider.await.unwrap();
}
