use super::*;
use crate::{
    ProductionOwner,
    dots::{ExecutorUpstream, Services},
    message::J,
    production::{owner::Handle, tests::fixture},
    services::LocalExecution,
};
use std::collections::BTreeMap;
use ycoding_core::{
    dots::computer::{self, Base, Method},
    event_feed::Feed,
    resources::{config, credential},
    session::{execution, orchestration},
    ycoding_schema::{JsonValue, ObjectEncoder, parse_json, stringify_json},
    ycoding_store::resources::Secret,
};

#[test]
fn scoped_allow_enrolls_attaches_serves_a_file_and_retires_on_revoke() {
    const PROCESS: &str = "YCODING_DOTS_ALLOW_TEST_PROCESS";
    if std::env::var_os(PROCESS).is_none() {
        let name = concat!(
            module_path!(),
            "::scoped_allow_enrolls_attaches_serves_a_file_and_retires_on_revoke"
        )
        .trim_start_matches("ycoding_runtime::");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(PROCESS, "1")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "isolated consent test exited with {status}"
        );
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let joined = ProductionOwner::scope(&runtime, |owner| {
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), journey(owner))
                .await
                .unwrap();
        });
    });
    joined.body.unwrap();
    joined.cleanup.result().unwrap();
}

async fn journey(owner: Handle) {
    let directory = Directory::new();
    let production = fixture(
        r#"{"permissions":[{"action":"read","resource":"*","effect":"allow"},{"action":"external_directory","resource":"*","effect":"deny"}]}"#,
        "{}",
    );
    let locations = production.locations();
    let home = PathBuf::from(
        production
            .services(&locations)
            .info
            .directory
            .as_lossless()
            .to_utf8()
            .unwrap(),
    )
    .join("home");
    let roots = config::Roots::development(&home).unwrap();
    roots.initialize().unwrap();
    std::fs::write(
        roots.config.join("ycoding.json"),
        r#"{"dots":{"enabled":true,"profile":"selected"}}"#,
    )
    .unwrap();
    let global = Arc::new(
        config::Configuration::load(config::LoadOptions {
            directory: roots.home.clone(),
            roots: roots.clone(),
            project: false,
            file: None,
            content: None,
            env: BTreeMap::new(),
        })
        .unwrap(),
    );
    let client = locations.client().clone();
    let sessions = production.sessions();
    let credentials = credential::Service::new(client.clone());
    credentials.create("credential-1".into(), "openai".into(), Some("selected".into()),
        Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"token-credential-1","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"account-1"}}"#).unwrap()).unwrap(), 1).await.unwrap();
    let execution = execution::Execution::install(
        sessions.clone(),
        Arc::new(locations.clone()),
        ycoding_core::job::Jobs::new(),
        None,
    )
    .unwrap();
    let (dial, mut peers) = test_support::dial();
    let registry = Arc::new(FakeRegistry::default());
    let posts = Arc::new(Posts::default());
    let attaches = Arc::new(AtomicUsize::new(0));
    let attached = attaches.clone();
    let computer: computer::Dispatch = Arc::new(move |request| {
        let attached = attached.clone();
        Box::pin(async move {
            assert_eq!(request.credential.account_id, "account-1");
            assert_eq!(request.credential.access_token, "token-credential-1");
            let thread = vec![("expected_thread_id".to_owned(), "thread-a".to_owned())];
            let body = match (request.base, request.method, request.path.as_str()) {
                (Base::Backend, Method::Get, "/tbo") => {
                    assert_eq!(
                        request.query,
                        [
                            ("limit".into(), "25".into()),
                            ("include_room_preview".into(), "false".into())
                        ]
                    );
                    r#"{"items":[{"id":"dot-a","status":"active"}],"cursor":null}"#.into()
                }
                (Base::Backend, Method::Get, "/tbo/dot-a/root-thread") => {
                    assert!(request.query.is_empty());
                    r#"{"root_thread_id":"thread-a"}"#.into()
                }
                (Base::Backend, Method::Get, "/tbo/dot-a/computers") => {
                    assert_eq!(request.query, thread);
                    format!(
                        r#"{{"thread_id":"thread-a","computers":[{{"environment_id":"other-executor","is_attached":true}},{{"environment_id":"exec-1","is_attached":{},"can_connect":true,"can_disconnect":true,"can_use_for_tasks":true}}]}}"#,
                        attached.load(Ordering::SeqCst) == 1
                    )
                }
                (Base::Registry, Method::Get, "/cloud/environment/exec-1/status") => {
                    assert!(request.query.is_empty());
                    r#"{"environment_id":"exec-1","status":"connected"}"#.into()
                }
                (Base::Backend, Method::Get, "/tbo/dot-a/environment/status") => {
                    assert_eq!(request.query, [("thread_id".into(), "thread-a".into())]);
                    r#"{"environmentId":"exec-1","status":"online","capabilities":[]}"#.into()
                }
                (Base::Backend, Method::Post, "/tbo/dot-a/computers/exec-1/connect") => {
                    assert_eq!(request.query, thread);
                    assert_eq!(attached.fetch_add(1, Ordering::SeqCst), 0);
                    return Ok(computer::Response {
                        status: 204,
                        body: String::new(),
                    });
                }
                other => panic!("unexpected computer request: {other:?}"),
            };
            Ok(computer::Response { status: 200, body })
        })
    });
    let services = Services::start_with(
        crate::dots::Settings {
            owner,
            global,
            credentials,
            sessions: sessions.clone(),
            execution,
            locations: locations.clone(),
            git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
            orchestration: orchestration::Service::new(
                sessions.clone(),
                Arc::new(LocalExecution(execution)),
            ),
            reviews: crate::session_review::service(sessions).0,
            events: Feed::attach(&client),
            client,
            catalogs: Arc::new(|_, _| panic!("a file task must not read provider catalogs")),
            auth: Default::default(),
            preparation: Default::default(),
            env: BTreeMap::new(),
            state: roots.state.clone(),
            home: roots.home.clone(),
            data: roots.data.clone(),
            codex_home: roots.home.join("codex").to_str().unwrap().to_owned(),
        },
        Arc::new(|_| Box::pin(std::future::pending())),
        Arc::new(|_, _| panic!("unexpected Dots conversation REST request")),
        ExecutorUpstream {
            transport: Transport {
                connect: connector(dial, Arc::default(), Arc::default()),
                registry: registry.clone(),
                acceptors: Arc::new(|_, _, _| Arc::new(Accepting { gate: None })),
            },
            enroll: posts.post(),
            computer,
        },
    )
    .await
    .unwrap();
    let before = services.access.status().await.unwrap();
    assert!(!before.access.enabled);
    assert!(!roots.state.join("cca-executor.json").exists());
    let binding = before.configuration.consent_binding.unwrap();
    let receipt = services
        .allow(
            before.access.revision,
            "selected",
            binding.as_str().unwrap(),
        )
        .await
        .unwrap();
    assert!(receipt.access.enabled);
    assert_eq!(receipt.access.revision, before.access.revision + 1);
    assert_eq!(receipt.connection.state, "connected");
    let computer = receipt.computer.unwrap();
    assert_eq!(computer.state, access::ComputerState::Attached);
    assert_eq!(
        computer.target.unwrap().environment_id.as_str(),
        Some("exec-1")
    );
    assert_eq!(posts.sent.lock().unwrap().len(), 1);
    assert_eq!(
        registry.registered.lock().unwrap()[0].environment_id,
        "exec-1"
    );
    let mut peer = peers.recv().await.unwrap();
    let stream = "scope-test-stream";
    open(&mut peer, stream).await;
    let mut sequence = 0;
    let initialized = rpc(
        &mut peer,
        stream,
        &mut sequence,
        "initialize",
        ObjectEncoder::new()
            .field("clientName", "synthetic")
            .finish(),
    )
    .await;
    let result = J(&initialized).field("result").unwrap();
    assert!(
        matches!(result.field("sessionId").unwrap().0, JsonValue::String(_)),
        "{}",
        stringify_json(&initialized)
    );
    assert_eq!(
        result
            .field("environmentInfo")
            .unwrap()
            .field("capabilities")
            .unwrap()
            .field("environmentConfigRead")
            .unwrap()
            .0,
        &JsonValue::Bool(true),
        "{}",
        stringify_json(&initialized)
    );
    send(
        &mut peer,
        stream,
        &mut sequence,
        parse_json(r#"{"method":"initialized","params":{}}"#).unwrap(),
    )
    .await;
    let path = roots.home.join("intent.txt");
    std::fs::write(&path, "hello").unwrap();
    let path = url::Url::from_file_path(path).unwrap().to_string();
    let read = rpc(
        &mut peer,
        stream,
        &mut sequence,
        "fs/readFile",
        ObjectEncoder::new().field("path", path.as_str()).finish(),
    )
    .await;
    assert!(
        ycoding_core::ycoding_store::resources::get_kv(
            &locations.client().snapshot().unwrap(),
            &"dots.cca.unattributed.exec-1".into(),
        )
        .unwrap()
        .is_some(),
        "first read did not establish a durable executor Session: {}",
        stringify_json(&read)
    );
    assert_eq!(
        J(&read)
            .field("result")
            .unwrap()
            .field("dataBase64")
            .unwrap()
            .0,
        &JsonValue::String("aGVsbG8=".into()),
        "{}",
        stringify_json(&read)
    );
    let outside = directory.0.join("outside.txt");
    std::fs::write(&outside, "outside").unwrap();
    let outside = url::Url::from_file_path(outside).unwrap().to_string();
    let denied = rpc(
        &mut peer,
        stream,
        &mut sequence,
        "fs/readFile",
        ObjectEncoder::new()
            .field("path", outside.as_str())
            .finish(),
    )
    .await;
    assert_eq!(
        J(&denied).field("error").unwrap().field("code").unwrap().0,
        &JsonValue::Number(-32001.0),
        "{}",
        stringify_json(&denied)
    );

    let selected = services.host.configuration().unwrap();
    let revoked = services
        .access
        .set(false, receipt.access.revision)
        .await
        .unwrap();
    assert!(!revoked.enabled);
    assert_eq!(
        services.host.is_scoped(&selected),
        Err(access::Error::Conflict)
    );
    assert!(matches!(
        services
            .allow(
                receipt.access.revision,
                "selected",
                binding.as_str().unwrap()
            )
            .await,
        Err(crate::dispatch::Failure::Conflict(_))
    ));
    closed(&mut peer).await;
    assert_eq!(attaches.load(Ordering::SeqCst), 1);
    assert_eq!(registry.validated.lock().unwrap().len(), 1);
    services.shutdown().await.unwrap();
    locations.close().unwrap();
}

async fn send(peer: &mut TestSocket, stream: &str, sequence: &mut u32, value: JsonValue) {
    let payload = wire::frame_message(stringify_json(&value).as_bytes()).unwrap();
    let frame = Frame::new(
        stream,
        Body::Data {
            seq: *sequence,
            segment_index: 0,
            segment_count: 1,
            payload,
        },
    );
    *sequence += 1;
    peer.send(Message::Binary(wire::encode(&frame).into()))
        .await
        .unwrap();
}

async fn rpc(
    peer: &mut TestSocket,
    stream: &str,
    sequence: &mut u32,
    method: &str,
    params: JsonValue,
) -> JsonValue {
    let id = f64::from(*sequence + 1);
    send(
        peer,
        stream,
        sequence,
        ObjectEncoder::new()
            .field("id", &id)
            .field("method", method)
            .field("params", &params)
            .finish(),
    )
    .await;
    let mut decoder = wire::MessageDecoder::default();
    loop {
        if let Message::Binary(bytes) = peer.next().await.unwrap().unwrap() {
            let frame = wire::decode(&bytes).unwrap();
            if let Body::Data { payload, .. } = frame.body
                && let Some(message) = decoder.push(&payload).unwrap().first()
            {
                assert_eq!(frame.stream_id, stream);
                let response = parse_json(std::str::from_utf8(message).unwrap()).unwrap();
                assert_eq!(J(&response).field("id").unwrap().0, &JsonValue::Number(id));
                return response;
            }
        }
    }
}
