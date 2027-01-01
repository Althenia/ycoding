#[path = "support/fresh_process.rs"]
mod fresh_process;
#[path = "support/production_owner.rs"]
mod production_owner;

mod support;

use futures_channel::oneshot;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    resources::{catalog::models_dev, config},
    session::pending,
    ycoding_schema::{
        DomainDecode, event, parse_json, session, session_message, session_pending, stringify_json,
    },
    ycoding_store::{
        KeyPart, Metadata, Options, Store, project,
        session::{InstructionStateTable, SessionTable},
        tuple_key,
    },
};
use ycoding_runtime::{Core, Production};

const TEXT: &str = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Verified\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

#[test]
fn bound_media_discovery_tracks_the_compiled_runtime_without_generation() {
    if fresh_process::run_in_fresh_process(
        "bound_media_discovery_tracks_the_compiled_runtime_without_generation",
    ) {
        return;
    }
    production_owner::run(|host| Box::pin(media_catalog(host)));
}

async fn media_catalog(host: &production_owner::Host) {
    use support::{Client, basic, text, units, wire};
    use ycoding_core::{meeting::store::uuid, ycoding_store::native};
    use ycoding_protocol::v5;
    use ycoding_runtime::{Identity, LocalAuth, Services};

    let epoch = uuid().unwrap();
    let root = std::env::temp_dir().join(&epoch);
    std::fs::create_dir(&root).unwrap();
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir(&directory).unwrap();
    let store = host.retain(
        Store::initialize(
            root.join("store.redb"),
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(epoch.as_bytes()[..16].try_into().unwrap(), 1),
        )
        .unwrap(),
        Some(&root),
    );
    let core = Core::production(
        &host.owner,
        store,
        Production {
            analytics: roots.data.join("analytics"),
            catalog: models_dev::Options {
                source: "https://models.dev".into(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: None,
                fetch: false,
                user_agent: "ycoding".into(),
            },
            configuration: config::LoadOptions {
                directory: directory.clone(),
                roots,
                project: true,
                file: None,
                content: None,
                env: BTreeMap::new(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
    )
    .await
    .unwrap();
    let password = uuid().unwrap();
    let server = support::start(
        Services {
            identity: Identity {
                version: env!("CARGO_PKG_VERSION").into(),
                pid: u64::from(std::process::id()),
                source_epoch: epoch,
            },
            auth: LocalAuth::with_password(&password),
            cors: Vec::new(),
            budgets: Default::default(),
            core: Some(core.clone()),
        },
        ycoding_runtime::standard().unwrap(),
    )
    .await;
    let mut client = Client::open(server.address(), &[("authorization", basic(&password))])
        .await
        .unwrap();
    let path = directory.to_str().unwrap();
    let created: v5::SessionCreateResult = wire::ask(
        &mut client,
        "session.create",
        wire::location_scope(path),
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                location: Some(v5::LocationRef {
                    directory: text(path),
                    workspace_id: None,
                }),
                ..Default::default()
            },
        },
    )
    .await;
    let id = session::Id::new(units(&created.data.id)).unwrap();
    for _ in 0..2 {
        let (info, location) = core.locations.session_async(&id).await.unwrap();
        assert_eq!(info.id, id);
        let registry = &location.production.as_ref().unwrap().tools;
        let names = registry.available(&[]);
        assert!(names.contains("read") && names.contains("interaction"));
        for tool in ["image_gen", "video_gen"] {
            assert_eq!(names.contains(tool), cfg!(feature = "subscription-media"));
        }
        assert!(!names.contains("generate_image") && !names.contains("generate_video"));
        assert!(core.execution.active().is_empty());
    }
    drop(client);
    server.shutdown().await.unwrap();
    core.shutdown().await.unwrap();
}

#[test]
fn subagents_share_location_capabilities_without_escalation() {
    production_owner::run(|host| {
        Box::pin(async move {
            ycoding_core::exec::timeout(Duration::from_secs(60), flow(host))
                .await
                .unwrap();
        })
    });
}

async fn flow(host: &production_owner::Host) {
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (send, requests) = async_channel::unbounded();
    let (stop, stopped) = oneshot::channel();
    let primary = Arc::new(AtomicUsize::new(0));
    let router = axum::Router::new().route("/chat/completions", axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
        let send = send.clone();
        let role = headers.get("x-role").unwrap().to_str().unwrap().to_owned();
        let launch = role == "parent" && primary.fetch_add(1, Ordering::SeqCst) == 0;
        async move {
            send.try_send((role, parse_json(std::str::from_utf8(&body).unwrap()).unwrap())).unwrap();
            let reply = if launch {
                "data: {\"id\":\"launch\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"child\",\"type\":\"function\",\"function\":{\"name\":\"subagent\",\"arguments\":\"{\\\"agent\\\":\\\"occam\\\",\\\"description\\\":\\\"Capability verification\\\",\\\"prompt\\\":\\\"Child verification\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n"
            } else { TEXT };
            axum::http::Response::builder().header("content-type", "text/event-stream").body(axum::body::Body::from(reply)).unwrap()
        }
    }));
    let server = ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    let root = std::env::temp_dir().join(format!(
        "w11-subagents-{}-{}",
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
    std::fs::write(directory.join("ycoding.json"), format!(r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"experimental":{{"subagent_depth":2}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"capabilities":{{"tools":{{"deny":["write"]}},"builtin_instructions":{{"deny":["date"]}}}},"agents":{{"god":{{"permissions":[{{"action":"read","resource":"*","effect":"deny"}}],"request":{{"headers":{{"X-Role":"parent"}}}}}},"occam":{{"request":{{"headers":{{"X-Role":"child"}}}}}}}}}}"#)).unwrap();
    let store = host.retain(
        Store::initialize(
            root.join("store.redb"),
            Options::core(),
            ycoding_core::ycoding_store::native::catalog(
                ycoding_core::ycoding_store::native::DatabaseKind::Core,
            ),
            Metadata::new([27; 16], 1),
        )
        .unwrap(),
        Some(&root),
    );
    let placement = directory.to_string_lossy().into_owned();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    store
        .submit(move |tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: placement.as_str().into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: now,
                    time_updated: now,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            let mut parent = support::record("ses_parent");
            parent.directory = placement.into();
            parent.time_created = now;
            parent.time_updated = now;
            parent.agent = Some("god".into());
            SessionTable::insert(tx, &parent)
        })
        .unwrap()
        .await
        .unwrap();
    let core = Core::production(&host.owner, store.clone(), Production {
        analytics: roots.data.join("analytics"),
        configuration: config::LoadOptions { directory, roots: roots.clone(), project: true, file: None, content: None, env: BTreeMap::from([("OPENAI_API_KEY".into(), "synthetic-key".into())]) },
        catalog: models_dev::Options { source: "https://models.dev".into(), cache: roots.cache.join("models.json"), file: None, bundled: Some(parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"gpt-runtime":{"id":"gpt-runtime","name":"Runtime","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#).unwrap()), fetch: false, user_agent: "ycoding-test".into() },
        steer: None, ripgrep: "rg".into(), meeting: false,
    }).await.unwrap();
    core.execution.prompt(pending::Request { id: session_message::Id::new("msg_parent_input").unwrap(), session_id: session::Id::new("ses_parent").unwrap(), input: session_pending::Message::decode(&parse_json(r#"{"type":"user","data":{"text":"Parent verification"},"delivery":"steer"}"#).unwrap()).unwrap(), event_id: event::Id::new("evt_parent_input").unwrap(), created: now }, Some(false)).await.unwrap();
    core.execution
        .resume(&session::Id::new("ses_parent").unwrap())
        .await
        .unwrap();
    let mut child_request = None;
    while child_request.is_none() {
        let (role, request) = ycoding_core::exec::timeout(Duration::from_secs(10), requests.recv())
            .await
            .unwrap()
            .unwrap();
        if role == "child" {
            child_request = Some(request);
        }
    }
    let ycoding_core::ycoding_schema::JsonValue::Object(request) = child_request.unwrap() else {
        panic!()
    };
    let tools = stringify_json(request.get(&"tools".into()).unwrap());
    for name in ["write", "read", "subagent", "subagent_control"] {
        assert!(
            !tools.contains(&format!("\"name\":\"{name}\"")),
            "child escalated {name}"
        );
    }
    let tasks = core
        .orchestration
        .list(&session::Id::new("ses_parent").unwrap())
        .unwrap();
    assert_eq!(tasks.len(), 1);
    let child = tasks[0].session_id.clone();
    core.execution.resume(&child).await.unwrap();
    let info = core.sessions.get(&child).unwrap().unwrap();
    assert_eq!(
        info.location,
        core.sessions
            .get(&session::Id::new("ses_parent").unwrap())
            .unwrap()
            .unwrap()
            .location
    );
    assert!(
        info.permission_ceiling
            .unwrap()
            .iter()
            .any(|rule| rule.action.as_str() == Some("read")
                && rule.effect.0.as_str() == Some("deny"))
    );
    let state = store
        .snapshot()
        .unwrap()
        .get::<InstructionStateTable>(&tuple_key(&[KeyPart::String(child.as_lossless())]))
        .unwrap()
        .unwrap()
        .current_values
        .domain()
        .unwrap();
    assert!(state.0.get(&"core/date".into()).is_none());
    assert!(state.0.get(&"core/subagent-reuse".into()).is_none());
    assert!(state.0.get(&"ycoding/workspace-memory".into()).is_some());
    core.shutdown().await.unwrap();
    stop.send(()).unwrap();
    server.await.unwrap();
}
