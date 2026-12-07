#![cfg(unix)]

#[path = "fixtures/provider_acp/agy_live.rs"]
mod agy_live;
#[path = "fixtures/provider_acp/agent.rs"]
mod fixture;
#[path = "support/launcher.rs"]
mod launcher;

use compio::{io::AsyncWriteExt, net::UnixListener};
use futures_util::FutureExt;
use std::{
    cell::Cell, os::unix::fs::PermissionsExt, panic::AssertUnwindSafe, path::Path, time::Duration,
};
use ycoding_client::{Client, Endpoint, Location, Scope, Subscription, from_json, to_json};
use ycoding_core::exec::timeout;
use ycoding_core::ycoding_schema::{JsonValue, parse_json, stringify_json};

const PASSWORD: &str = "synthetic-acp-fixture";
const MODEL: &str = r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#;
const CLAUDE: &str =
    r#"{"providerID":"anthropic","id":"claude-haiku-5-5","profile":"ACP fixture","variant":"low"}"#;

#[compio::test]
async fn antigravity_acp_recovers_an_answerless_output_limit() {
    let directory = launcher::Directory::new();
    let (mut runtime, _, client, location_scope) = spawn_server(&directory, None, false).await;
    let location = quoted(directory.0.join("project").to_str().unwrap());
    let created = call(
        &client,
        "session.create",
        location_scope,
        &format!(
            r#"{{"payload":{{"title":"Output limit","location":{{"directory":{location}}}}}}}"#
        ),
    )
    .await;
    let session = launcher::string(field(&created, "data"), "id");
    switch_fixture_model(&client, &session, MODEL, "Antigravity").await;
    let mut events = subscribe(&client, &session).await;
    prompt(
        &client,
        &session,
        "msg_acp_limit",
        "recover fixture output limit",
    )
    .await;
    next(&mut events, "session.execution.succeeded", None, true).await;
    let history = log(&client, &session, None).await;
    assert_eq!(
        history
            .iter()
            .filter(|event| kind(event) == Some("session.step.started"))
            .count(),
        2
    );
    assert!(
        history
            .iter()
            .any(|event| kind(event) == Some("session.text.ended")
                && optional(field(event, "data"), "text").and_then(string)
                    == Some("recovered fixture answer"))
    );
    let requests = std::fs::read_to_string(directory.0.join("tmp/antigravity-prompts")).unwrap();
    assert_eq!(requests.lines().count(), 2);
    assert!(
        requests
            .lines()
            .all(|line| line.contains("recover fixture output limit"))
    );
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

#[compio::test]
async fn native_acp_turn_gates_tools_and_replays_after_client_reattach() {
    let phase = Cell::new("starting the fixture");
    let directory = launcher::Directory::new();
    match AssertUnwindSafe(timeout(
        Duration::from_secs(90),
        exercise(&directory, &phase),
    ))
    .catch_unwind()
    .await
    {
        Ok(Ok(())) => (),
        result => {
            if let Ok(line) = std::fs::read_to_string(directory.0.join("tmp/fixture.failure")) {
                eprintln!("synthetic ACP agent assertion failed at line {line}");
            }
            match result {
                Err(panic) => std::panic::resume_unwind(panic),
                _ => panic!("offline ACP timed out while {}", phase.get()),
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[compio::test]
#[ignore = "requires an explicitly selected Claude subscription, an isolated Location, and a managed runtime from this build"]
async fn native_acp_claude_subscription_read_smoke() {
    timeout(Duration::from_secs(120), subscription_smoke())
        .await
        .unwrap();
}

#[compio::test]
async fn claude_subscription_tools_route_configured_children_through_the_session_runner() {
    timeout(Duration::from_secs(90), routed_children(CLAUDE, "Claude"))
        .await
        .expect("Claude routing timed out");
}

#[compio::test]
async fn antigravity_subscription_tools_route_configured_children_through_the_session_runner() {
    timeout(
        Duration::from_secs(90),
        routed_children(MODEL, "Antigravity"),
    )
    .await
    .expect("Antigravity routing timed out");
}

#[compio::test]
async fn navigating_an_antigravity_family_with_running_children_keeps_one_connection_and_health() {
    timeout(Duration::from_secs(240), navigation_stress())
        .await
        .expect("navigation stress timed out");
}

async fn navigation_stress() {
    let directory = launcher::Directory::new();
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (release, wait) = see::sync::channel(false);
    let router = axum::Router::new().route("/chat/completions", axum::routing::post(move |_: axum::body::Bytes| {
        let mut wait = wait.clone();
        async move {
            wait.wait_for(|released| *released).await.unwrap();
            ([("content-type", "text/event-stream")], "data: {\"id\":\"child\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Child complete\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
        }
    }));
    let mut server = ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(listener, router).await.unwrap()
    });
    let (mut runtime, url, client, location) =
        spawn_server(&directory, Some(&endpoint), false).await;
    let stderr = runtime.child.stderr.take().unwrap();
    let log_path = directory.0.join("runtime-stderr.log");
    let log_file = std::fs::File::create(&log_path).unwrap();
    std::thread::spawn(move || {
        let _ = std::io::copy(
            &mut std::io::BufReader::new(stderr),
            &mut std::io::BufWriter::new(log_file),
        );
    });
    let created = call(
        &client,
        "session.create",
        location,
        &format!(
            r#"{{"payload":{{"title":"Navigation","location":{{"directory":{}}}}}}}"#,
            quoted(directory.0.join("project").to_str().unwrap())
        ),
    )
    .await;
    let parent = launcher::string(field(&created, "data"), "id");
    switch_fixture_model(&client, &parent, MODEL, "Antigravity").await;
    let mut events = subscribe(&client, &parent).await;
    prompt(&client, &parent, "msg_workers", "route five workers").await;
    next(&mut events, "session.execution.succeeded", None, true).await;
    drop(events);
    let page = call(
        &client,
        "session.subagent.list",
        Scope::Session(parent.clone()),
        &format!(r#"{{"params":{{"parentID":"{parent}"}},"query":{{}}}}"#),
    )
    .await;
    let children = array(field(field(&page, "data"), "data"))
        .iter()
        .map(|task| launcher::string(task, "sessionID"))
        .collect::<Vec<_>>();
    assert_eq!(children.len(), 5);

    let address = url.trim_start_matches("http://").to_owned();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let prober = {
        let stop = stop.clone();
        std::thread::spawn(move || health_probe(&address, &stop))
    };

    let rounds = std::env::var("YCODING_NAVIGATION_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(40usize);
    let mut targets = vec![parent.clone()];
    for child in &children {
        targets.push(child.clone());
        targets.push(parent.clone());
    }
    let mut switches = Vec::new();
    let mut subscription: Option<Subscription> = None;
    for round in 0..rounds {
        for target in &targets {
            let started = std::time::Instant::now();
            let next_subscription = client.subscribe_session(target.clone()).await;
            let next_subscription = next_subscription
                .unwrap_or_else(|error| panic!("round {round}: subscribe {target}: {error}"));
            drop(subscription.replace(next_subscription));
            navigation_reads(&client, target, &parent)
                .await
                .unwrap_or_else(|error| panic!("round {round}: switch to {target}: {error}"));
            switches.push(started.elapsed());
        }
    }
    drop(subscription);
    stop.store(true, std::sync::atomic::Ordering::Release);
    let (health, failures) = prober.join().unwrap();
    report("navigation switch", switches);
    report("health request", health);
    assert!(
        failures.is_empty(),
        "health requests failed during navigation: {failures:?}"
    );

    release.send(true).unwrap();
    for child in &children {
        let mut child_events = subscribe(&client, child).await;
        let status = call(
            &client,
            "session.get",
            Scope::Session(child.clone()),
            &format!(r#"{{"params":{{"sessionID":"{child}"}}}}"#),
        )
        .await;
        assert_eq!(launcher::string(field(&status, "data"), "id"), *child);
        let log = log(&client, child, None).await;
        if !log
            .iter()
            .any(|event| kind(event) == Some("session.execution.succeeded"))
        {
            next(&mut child_events, "session.execution.succeeded", None, true).await;
        }
    }
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

async fn navigation_reads(
    client: &Client,
    id: &str,
    parent: &str,
) -> Result<(), ycoding_client::Error> {
    let session = Scope::Session(id.into());
    let params = format!(r#"{{"params":{{"sessionID":"{id}"}}}}"#);
    let read = |operation: &'static str, scope: Scope, request: String| async move {
        client.call(operation, scope, payload(&request)).await
    };
    futures_util::try_join!(
        read("session.get", session.clone(), params.clone()),
        read(
            "session.snapshot",
            session.clone(),
            format!(r#"{{"params":{{"sessionID":"{id}"}},"query":{{"limit":100}}}}"#),
        ),
        read("session.pending.list", session.clone(), params.clone()),
        read("session.active", Scope::Machine, "{}".into()),
        read("session.autonomy.get", session.clone(), params.clone()),
        read("session.todo.list", session.clone(), params.clone()),
        read("session.permission.list", session.clone(), params.clone()),
        read("session.question.list", session.clone(), params.clone()),
        read(
            "session.guardrail.request.list",
            session.clone(),
            params.clone()
        ),
        read("session.review.list", session.clone(), params.clone()),
        read(
            "session.subagent.list",
            Scope::Session(parent.into()),
            format!(r#"{{"params":{{"parentID":"{parent}"}},"query":{{}}}}"#),
        ),
    )?;
    Ok(())
}

fn health_probe(
    address: &str,
    stop: &std::sync::atomic::AtomicBool,
) -> (Vec<Duration>, Vec<String>) {
    use std::io::{Read, Write};
    let authorization = base64_basic(&format!("ycoding:{PASSWORD}"));
    let mut samples = Vec::new();
    let mut failures = Vec::new();
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        let started = std::time::Instant::now();
        let result = (|| -> std::io::Result<()> {
            let mut stream = std::net::TcpStream::connect(address)?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            stream.set_write_timeout(Some(Duration::from_secs(5)))?;
            write!(
                stream,
                "GET /api/health HTTP/1.1\r\nHost: {address}\r\nAuthorization: Basic {authorization}\r\nConnection: close\r\n\r\n"
            )?;
            let mut response = String::new();
            stream.read_to_string(&mut response)?;
            if !response.starts_with("HTTP/1.1 200") {
                return Err(std::io::Error::other(
                    response.lines().next().unwrap_or("empty").to_owned(),
                ));
            }
            Ok(())
        })();
        let elapsed = started.elapsed();
        match result {
            Ok(()) => samples.push(elapsed),
            Err(error) => failures.push(format!("{elapsed:?}: {error}")),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    (samples, failures)
}

fn base64_basic(value: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = value.as_bytes();
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let block = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for index in 0..4 {
            if index <= chunk.len() {
                encoded.push(TABLE[(block >> (18 - index * 6)) as usize & 63] as char);
            } else {
                encoded.push('=');
            }
        }
    }
    encoded
}

fn report(label: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at = |quantile: f64| {
        samples
            .get(((samples.len() as f64 * quantile).ceil() as usize).saturating_sub(1))
            .copied()
            .unwrap_or_default()
    };
    eprintln!(
        "{label}: n={} p50={:?} p95={:?} p99={:?} max={:?}",
        samples.len(),
        at(0.50),
        at(0.95),
        at(0.99),
        samples.last().copied().unwrap_or_default()
    );
}

#[compio::test]
async fn antigravity_catalog_is_shared_across_backend_locations_and_sessions() {
    let directory = launcher::Directory::new();
    let blocked = directory.0.join("blocked");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("ycoding.json"), r#"{"experimental":{"policies":[{"action":"provider.use","resource":"antigravity","effect":"deny"}]}}"#).unwrap();
    let (mut runtime, url, client, first) = spawn_server(&directory, None, true).await;
    let other = directory.0.join("other");
    std::fs::create_dir(&other).unwrap();
    let second = Scope::Location(Location {
        directory: other.to_str().unwrap().to_owned(),
        workspace_id: None,
    });
    let sibling = Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap())
        .await
        .unwrap();
    let create = |client, scope, path| {
        let input = format!(
            r#"{{"payload":{{"title":"Catalog fixture","location":{{"directory":{}}}}}}}"#,
            quoted(path),
        );
        async move { call(client, "session.create", scope, &input).await }
    };
    let project = directory.0.join("project");
    let (one, two) = futures_util::join!(
        create(&client, first.clone(), project.to_str().unwrap()),
        create(&sibling, second.clone(), other.to_str().unwrap()),
    );
    assert_ne!(
        field(field(&one, "data"), "id"),
        field(field(&two, "data"), "id")
    );
    let query = r#"{"query":{}}"#;
    let (one, two) = futures_util::join!(
        call(&client, "model.list", first.clone(), query),
        call(&sibling, "model.list", second.clone(), query),
    );
    for response in [one, two] {
        let models = array(field(&response, "data"));
        let model = models.iter().find(|model| {
            optional(model, "providerID").and_then(string) == Some("antigravity")
                && optional(model, "id").and_then(string) == Some("gemini-4-neon")
        });
        let model = model.expect("the authenticated backend did not list Antigravity models");
        assert_eq!(
            field(field(model, "limit"), "context"),
            &JsonValue::Number(100_000.0),
            "the public ACP catalog must expose YCoding's effective context window"
        );
        let variants = array(field(model, "variants"));
        assert!(
            variants
                .iter()
                .any(|variant| optional(variant, "id").and_then(string) == Some("low"))
        );
    }
    let (_, providers) = futures_util::join!(
        call(&client, "provider.list", first, query),
        call(&sibling, "provider.list", second, query),
    );
    assert!(array(field(&providers, "data")).iter().any(|provider| {
        optional(provider, "id").and_then(string) == Some("antigravity")
            && optional(provider, "package").and_then(string) == Some("antigravity-acp")
    }));
    let blocked = Scope::Location(Location {
        directory: blocked.to_str().unwrap().into(),
        workspace_id: None,
    });
    let denied = call(&client, "model.list", blocked.clone(), query).await;
    assert!(
        array(field(&denied, "data"))
            .iter()
            .all(|model| { optional(model, "providerID").and_then(string) != Some("antigravity") })
    );
    let denied = call(&client, "provider.list", blocked.clone(), query).await;
    assert!(
        array(field(&denied, "data"))
            .iter()
            .all(|provider| optional(provider, "id").and_then(string) != Some("antigravity"))
    );
    let denied = client
        .call(
            "provider.get",
            blocked,
            payload(r#"{"query":{},"params":{"providerID":"antigravity"}}"#),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(denied, ycoding_client::Error::Server { type_name, .. } if type_name.ends_with(".ProviderNotFoundError"))
    );
    assert_eq!(
        std::fs::read_to_string(directory.0.join("bin/agy-model-listings")).unwrap(),
        "models\n"
    );
    sibling.shutdown().await.unwrap();
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

#[compio::test]
async fn antigravity_oauth_route_disables_acp_per_location() {
    let directory = launcher::Directory::new();
    let oauth = directory.0.join("oauth");
    let acp = directory.0.join("acp");
    let headless = directory.0.join("headless");
    std::fs::create_dir(&oauth).unwrap();
    std::fs::create_dir(&acp).unwrap();
    std::fs::create_dir(&headless).unwrap();
    std::fs::write(
        oauth.join("ycoding.json"),
        r#"{"providers":{"antigravity":{"route":"oauth"}}}"#,
    )
    .unwrap();
    std::fs::write(
        acp.join("ycoding.json"),
        r#"{"providers":{"antigravity":{"route":"acp"}}}"#,
    )
    .unwrap();
    std::fs::write(
        headless.join("ycoding.json"),
        r#"{"providers":{"antigravity":{"route":"headless"}}}"#,
    )
    .unwrap();
    let (mut runtime, _, client, default_scope) = spawn_server(&directory, None, true).await;
    let oauth_scope = Scope::Location(Location {
        directory: oauth.to_str().unwrap().into(),
        workspace_id: None,
    });
    let acp_scope = Scope::Location(Location {
        directory: acp.to_str().unwrap().into(),
        workspace_id: None,
    });
    let headless_scope = Scope::Location(Location {
        directory: headless.to_str().unwrap().into(),
        workspace_id: None,
    });
    let query = r#"{"query":{}}"#;
    call(&client, "provider.refresh", oauth_scope.clone(), query).await;
    let oauth_providers = call(&client, "provider.list", oauth_scope.clone(), query).await;
    assert!(
        array(field(&oauth_providers, "data"))
            .iter()
            .all(|provider| {
                !matches!(
                    optional(provider, "package").and_then(string),
                    Some("antigravity-acp")
                )
            })
    );
    let oauth_models = call(&client, "model.list", oauth_scope.clone(), query).await;
    assert!(array(field(&oauth_models, "data")).iter().all(|model| {
        !matches!(
            optional(model, "package").and_then(string),
            Some("antigravity-acp")
        )
    }));
    let oauth_provider = call(
        &client,
        "provider.get",
        oauth_scope.clone(),
        r#"{"query":{},"params":{"providerID":"antigravity"}}"#,
    )
    .await;
    assert_eq!(
        optional(field(&oauth_provider, "data"), "id").and_then(string),
        Some("antigravity")
    );
    assert!(!matches!(
        optional(field(&oauth_provider, "data"), "package").and_then(string),
        Some("antigravity-acp")
    ));
    let oauth_integrations = call(&client, "integration.list", oauth_scope.clone(), query).await;
    assert!(
        array(field(&oauth_integrations, "data"))
            .iter()
            .any(|item| optional(item, "id").and_then(string) == Some("antigravity"))
    );
    assert!(!directory.0.join("bin/agy-model-listings").exists());

    // The removed "headless" route value falls back to the default Acp route.
    for (scope, expected_package) in [
        (default_scope, "antigravity-acp"),
        (acp_scope.clone(), "antigravity-acp"),
        (headless_scope.clone(), "antigravity-acp"),
    ] {
        let integrations = call(&client, "integration.list", scope.clone(), query).await;
        assert!(
            array(field(&integrations, "data"))
                .iter()
                .all(|item| optional(item, "id").and_then(string) != Some("antigravity"))
        );
        let providers = call(&client, "provider.list", scope.clone(), query).await;
        assert!(array(field(&providers, "data")).iter().any(|provider| {
            optional(provider, "id").and_then(string) == Some("antigravity")
                && optional(provider, "package").and_then(string) == Some(expected_package)
        }));
        let models = call(&client, "model.list", scope, query).await;
        assert!(array(field(&models, "data")).iter().any(|model| {
            optional(model, "providerID").and_then(string) == Some("antigravity")
                && optional(model, "id").and_then(string) == Some("gemini-4-neon")
                && optional(model, "package").and_then(string) == Some(expected_package)
        }));
    }
    assert_eq!(
        std::fs::read_to_string(directory.0.join("bin/agy-model-listings")).unwrap(),
        "models\n"
    );

    let acp_provider = call(
        &client,
        "provider.get",
        acp_scope,
        r#"{"query":{},"params":{"providerID":"antigravity"}}"#,
    )
    .await;
    assert_eq!(
        optional(field(&acp_provider, "data"), "package").and_then(string),
        Some("antigravity-acp")
    );

    let headless_provider = call(
        &client,
        "provider.get",
        headless_scope,
        r#"{"query":{},"params":{"providerID":"antigravity"}}"#,
    )
    .await;
    assert_eq!(
        optional(field(&headless_provider, "data"), "package").and_then(string),
        Some("antigravity-acp")
    );

    let oauth_providers = call(&client, "provider.list", oauth_scope.clone(), query).await;
    assert!(
        array(field(&oauth_providers, "data"))
            .iter()
            .all(|provider| {
                !matches!(
                    optional(provider, "package").and_then(string),
                    Some("antigravity-acp")
                )
            })
    );
    let oauth_models = call(&client, "model.list", oauth_scope, query).await;
    assert!(array(field(&oauth_models, "data")).iter().all(|model| {
        !matches!(
            optional(model, "package").and_then(string),
            Some("antigravity-acp")
        )
    }));

    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

async fn routed_children(selection: &str, provider: &str) {
    let directory = launcher::Directory::new();
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (requests, incoming) = async_channel::unbounded();
    let (release, wait) = see::sync::channel(false);
    let router = axum::Router::new().route("/chat/completions", axum::routing::post(move |body: axum::body::Bytes| {
        let mut wait = wait.clone();
        let request = parse_json(std::str::from_utf8(&body).unwrap()).unwrap();
        requests.try_send(request).unwrap();
        async move {
            wait.wait_for(|released| *released).await.unwrap();
            ([("content-type", "text/event-stream")], "data: {\"id\":\"child\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Child complete\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
        }
    }));
    let mut server = ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(listener, router).await.unwrap()
    });
    let (mut runtime, _, client, location) = if provider == "Antigravity" {
        spawn_server(&directory, Some(&endpoint), false).await
    } else {
        let (runtime, url, client, location, _) = start(&directory, Some(&endpoint), false).await;
        (runtime, url, client, location)
    };
    let created = call(
        &client,
        "session.create",
        location,
        &format!(
            r#"{{"payload":{{"title":"Routing","location":{{"directory":{}}}}}}}"#,
            quoted(directory.0.join("project").to_str().unwrap())
        ),
    )
    .await;
    let session = launcher::string(field(&created, "data"), "id");
    switch_fixture_model(&client, &session, selection, provider).await;
    let mut events = subscribe(&client, &session).await;
    prompt(&client, &session, "msg_workers", "route five workers").await;
    let settled = AssertUnwindSafe(next(&mut events, "session.execution.succeeded", None, true))
        .catch_unwind()
        .await;
    if let Err(panic) = settled {
        if let Ok(line) = std::fs::read_to_string(directory.0.join("tmp/fixture.failure")) {
            eprintln!("synthetic ACP agent assertion failed at line {line}");
        }
        std::panic::resume_unwind(panic);
    }
    let history = log(&client, &session, None).await;
    assert_eq!(
        history
            .iter()
            .filter(|event| kind(event) == Some("session.tool.success"))
            .count(),
        6
    );
    assert!(history.iter().any(|event| {
        kind(event) == Some("session.tool.success")
            && stringify_json(event).contains("provider-inspected-violet")
    }));
    assert!(
        !history
            .iter()
            .any(|event| kind(event) == Some("session.step.rerouted"))
    );
    let mut child_prompts = std::collections::BTreeSet::new();
    for _ in 0..5 {
        let request = incoming.recv().await.unwrap();
        assert_eq!(launcher::string(&request, "model"), "gpt-6.2-sol-fast");
        let tools = array(field(&request, "tools"));
        assert!(tools.iter().any(|tool| {
            optional(field(tool, "function"), "name").and_then(string) == Some("execute")
        }));
        assert!(tools.iter().all(|tool| {
            optional(field(tool, "function"), "name").and_then(string) != Some("fixture_inspect")
        }));
        let messages = stringify_json(field(&request, "messages"));
        let child = (3..8)
            .find(|id| messages.contains(&format!("Offline child {id}")))
            .unwrap();
        assert!(child_prompts.insert(child));
    }
    let page = call(
        &client,
        "session.subagent.list",
        Scope::Session(session.clone()),
        &format!(r#"{{"params":{{"parentID":"{session}"}},"query":{{}}}}"#),
    )
    .await;
    let tasks = array(field(field(&page, "data"), "data"));
    assert_eq!(tasks.len(), 5);
    let mut children = std::collections::BTreeSet::new();
    let mut terminal = Vec::new();
    for task in tasks {
        let id = launcher::string(task, "sessionID");
        assert!(children.insert(id.clone()));
        assert_eq!(launcher::string(task, "parentID"), session);
        assert_eq!(launcher::string(task, "agent"), "worker");
        let model = field(task, "model");
        assert_eq!(launcher::string(model, "providerID"), "openai");
        assert_eq!(launcher::string(model, "id"), "gpt-6.2-sol-fast");
        assert!(optional(model, "profile").is_none());
        assert!(optional(model, "variant").is_none());
        terminal.push(subscribe(&client, &id).await);
    }
    release.send(true).unwrap();
    for child in &mut terminal {
        next(child, "session.execution.succeeded", None, true).await;
    }
    drop(terminal);
    drop(events);
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[cfg(target_os = "macos")]
async fn subscription_smoke() {
    let profile = std::env::var("YCODING_TEST_ACP_PROFILE")
        .expect("set YCODING_TEST_ACP_PROFILE to the active Claude subscription profile");
    assert!(!profile.is_empty());
    let (client, location) = live_attach().await;
    let models = call(&client, "model.list", location.clone(), r#"{"query":{}}"#).await;
    let selected = array(field(&models, "data")).iter().any(|model| {
        optional(model, "providerID").and_then(string) == Some("anthropic")
            && optional(model, "package").and_then(string)
                == Some("@ycoding-ai/ai/providers/claude-agent")
            && optional(model, "id").and_then(string) == Some("claude-haiku-5-5")
            && optional(model, "profiles").is_some_and(|profiles| {
                array(profiles).iter().any(|entry| {
                    optional(entry, "name").and_then(string) == Some(profile.as_str())
                        && optional(entry, "active") == Some(&JsonValue::Bool(true))
                })
            })
    });
    assert!(
        selected,
        "the selected active named Claude subscription model is not in the runtime catalog"
    );
    let model = format!(
        r#"{{"providerID":"anthropic","id":"claude-haiku-5-5","profile":{}}}"#,
        quoted(&profile)
    );
    live_read_smoke(&client, location, &model).await;
    client.shutdown().await.unwrap();
}

#[cfg(target_os = "macos")]
#[compio::test]
#[ignore = "requires a signed-in Antigravity subscription for agy, an isolated Location, and a managed runtime from this build"]
async fn native_acp_antigravity_subscription_read_smoke() {
    timeout(Duration::from_secs(180), async {
        let (client, location) = live_attach().await;
        let model = std::env::var("YCODING_TEST_AGY_MODEL").unwrap_or_else(|_| {
            r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#.into()
        });
        live_read_smoke(&client, location, &model).await;
        client.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

/// Attach to the registered runtime of this build and select the scratch Location.
#[cfg(target_os = "macos")]
async fn live_attach() -> (Client, Scope) {
    let registration = std::env::var_os("YCODING_TEST_ACP_REGISTRATION")
        .expect("set YCODING_TEST_ACP_REGISTRATION to the managed runtime registration");
    let directory = std::env::var_os("YCODING_TEST_ACP_LOCATION")
        .expect("set YCODING_TEST_ACP_LOCATION to a scratch Location with only synthetic content");
    let directory = Path::new(&directory).canonicalize().unwrap();
    assert!(
        !directory.ancestors().any(|path| path.join(".git").exists()),
        "the live smoke Location must be outside a Git checkout"
    );
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
    let synthetic = directory.join("synthetic.txt");
    assert!(std::fs::symlink_metadata(&synthetic).unwrap().is_file());
    assert_eq!(std::fs::read(&synthetic).unwrap(), b"ACP read fixture\n");
    let endpoint = Endpoint::registered(Path::new(&registration))
        .unwrap_or_else(|_| panic!("managed runtime registration is unavailable"));
    let client = Client::connect(endpoint)
        .await
        .unwrap_or_else(|_| panic!("cannot attach to the registered runtime"));
    assert_compiled_runtime(client.pid());
    let location = Scope::Location(Location {
        directory: directory.display().to_string(),
        workspace_id: None,
    });
    (client, location)
}

/// One real subscription turn: a model-driven YCoding `read` call, then an exact reply.
#[cfg(target_os = "macos")]
async fn live_read_smoke(client: &Client, location: Scope, model: &str) {
    let created = call(
        client,
        "session.create",
        location,
        &format!(r#"{{"payload":{{"title":"Native ACP subscription smoke","model":{model}}}}}"#),
    )
    .await;
    let session = launcher::string(field(&created, "data"), "id");
    call(
        client,
        "session.switchModel",
        Scope::Session(session.clone()),
        &format!(r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"model":{model}}}}}"#),
    )
    .await;
    let mut events = subscribe(client, &session).await;
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    prompt(client, &session, &format!("msg_native_acp_smoke_{run}"), "Call the YCoding read tool once for synthetic.txt in this Location, then reply exactly ACP_SMOKE_OK. Do not access any other files or use any other tools.").await;
    next(&mut events, "session.execution.succeeded", None, true).await;
    let replay = log(client, &session, None).await;
    let calls = replay
        .iter()
        .filter(|event| kind(event) == Some("session.tool.input.started"))
        .map(|event| field(event, "data"))
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 1, "expected one model-driven read call");
    assert_eq!(string(field(calls[0], "name")), Some("read"));
    let call_id = field(calls[0], "callID");
    assert!(
        replay
            .iter()
            .any(|event| kind(event) == Some("session.tool.success")
                && field(field(event, "data"), "callID") == call_id)
    );
    assert!(
        replay
            .iter()
            .any(|event| kind(event) == Some("session.text.ended")
                && string(field(field(event, "data"), "text")) == Some("ACP_SMOKE_OK"))
    );
    let settled = replay.len();
    prompt(client, &session, &format!("msg_native_acp_follow_up_{run}"), "Without using any tool, reply with only the exact text content of the file you read earlier, nothing else.").await;
    next(&mut events, "session.execution.succeeded", None, true).await;
    let replay = log(client, &session, None).await;
    assert!(
        replay[settled..]
            .iter()
            .any(|event| kind(event) == Some("session.text.ended")
                && string(field(field(event, "data"), "text"))
                    .is_some_and(|text| text.trim() == "ACP read fixture")),
        "the follow-up turn lost the earlier conversation"
    );
    assert!(
        !replay[settled..]
            .iter()
            .any(|event| kind(event) == Some("session.tool.input.started")),
        "the follow-up turn called a tool"
    );
    drop(events);
}

#[cfg(target_os = "macos")]
fn assert_compiled_runtime(pid: u32) {
    use std::os::unix::fs::MetadataExt;
    let binary = Path::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
        .canonicalize()
        .unwrap();
    let inode = std::fs::metadata(&binary).unwrap().ino().to_string();
    let output = std::process::Command::new("/usr/sbin/lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "txt", "-Fin"])
        .output()
        .expect("lsof is required to identify the attached runtime executable");
    assert!(output.status.success());
    let listing = std::str::from_utf8(&output.stdout).unwrap();
    assert!(
        listing.split("ftxt\n").any(|entry| {
            entry
                .lines()
                .any(|line| line.strip_prefix('i') == Some(inode.as_str()))
                && entry
                    .lines()
                    .any(|line| line.strip_prefix('n') == binary.to_str())
        }),
        "the registered process is not this test's compiled runtime; no prompt was sent"
    );
}

async fn spawn_server(
    directory: &launcher::Directory,
    child_endpoint: Option<&str>,
    project_configuration: bool,
) -> (launcher::Runtime, String, Client, Scope) {
    let project = directory.0.join("project");
    let bin = directory.0.join("bin");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(directory.0.join("tmp")).unwrap();
    let exe = std::env::current_exe().unwrap();
    let exe = exe.to_str().unwrap().replace('\'', "'\\''");
    let adapter = bin.join("agy");
    let claude = bin.join("claude");
    let claude_adapter = bin.join("claude-agent-acp");
    for (path, script) in [
        (
            &adapter,
            format!(
                r#"#!/bin/sh
[ "$1" = --settings ] || exit 2
case "$3" in
models)
  printf '%s\n' models >> "$(dirname "$0")/agy-model-listings"
  printf '%s\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)' ;;
acp)
  [ "$4" = --disable-telemetry ] && [ "$#" -eq 4 ] || exit 2
  case "$2" in
  *'"modelProvider":""'*'"useG1Credits":false'*'"allow":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"subagent(*)"'*'"mcp(*)"'*'"ask":["mcp(ycoding/*)","mcp(ycoding*/*)"]'*) ;;
  '{{"modelProvider":"","useG1Credits":false}}') ;;
  *) exit 2 ;;
  esac
  exec '{exe}' --ignored --exact fixture::provider_acp_fixture --nocapture 3>&1 >/dev/null ;;
*) exit 2 ;;
esac
"#
            ),
        ),
        (
            &claude,
            format!(
                r#"#!/bin/sh
if [ "$1" = --version ]; then printf '2.1.334 (Claude Code)\n'; exit 0; fi
[ "$1" = --setting-sources ] && [ -z "$2" ] && [ "$3" = auth ] || exit 2
case "$4" in status|login) export YCODING_FIXTURE_AUTH="$4" ;; *) exit 2 ;; esac
exec '{exe}' --ignored --exact fixture::provider_acp_fixture_login --nocapture 3>&1 >/dev/null
"#
            ),
        ),
        (
            &claude_adapter,
            format!(
                "#!/bin/sh\nexec '{exe}' --ignored --exact fixture::provider_acp_fixture --nocapture 3>&1 >/dev/null\n"
            ),
        ),
    ] {
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let config_dir = directory.0.join("config/ycoding");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("AGENTS.md"), "ACP_SCOPE_FIXTURE\n").unwrap();
    let catalog = directory.0.join("models.json");
    std::fs::write(&catalog, r#"{"anthropic":{"id":"anthropic","name":"Anthropic","env":["ANTHROPIC_API_KEY"],"npm":"@ai-sdk/anthropic","models":{"claude-haiku-5-5":{"id":"claude-haiku-5-5","name":"Claude Haiku 5.5","release_date":"2026-01-01","attachment":false,"reasoning":true,"tool_call":true,"modalities":{"input":["text"],"output":["text"]},"limit":{"context":200000,"output":8192}}}}}"#).unwrap();
    for (name, marker) in [
        ("acp-sample", "Loaded synthetic fixture."),
        ("acp-second", "Loaded synthetic fixture."),
        ("acp-denied", "Do not expose this fixture."),
    ] {
        let skill = directory.0.join("home/.agents/skills").join(name);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), format!("---\nname: {name}\ndescription: Fixture used by an explicit provider protocol check.\n---\n\n{marker}\n")).unwrap();
    }
    let configuration = r#"{
      "providers":{"anthropic":{"route":"acp"}},
      "efficiency":{"title":"local","goal_synthesis":"local"},
      "model_fallbacks":{"anthropic/claude-haiku-5-5":["antigravity/gemini-4-neon#low"]},
      "permissions":[
        {"action":"shell","resource":"*","effect":"allow"},
        {"action":"sandbox_escalation","resource":"*","effect":"allow"},
        {"action":"subagent","resource":"worker","effect":"allow"},
        {"action":"skill","resource":"acp-sample","effect":"allow"},
        {"action":"skill","resource":"acp-second","effect":"allow"},
        {"action":"skill","resource":"acp-denied","effect":"deny"},
        {"action":"edit","resource":"*","effect":"deny"}
      ]
    }"#;
    let mut configuration = parse_json(configuration).unwrap();
    if let Some(endpoint) = child_endpoint {
        let JsonValue::Object(fields) = &mut configuration else {
            unreachable!()
        };
        fields.insert(
            "model_fallbacks".into(),
            JsonValue::Object(Default::default()),
        );
        fields.insert(
            "guardrails".into(),
            parse_json(r#"{"max_concurrent_subagents":5}"#).unwrap(),
        );
        fields.insert("agents".into(), parse_json(r#"{"worker":{"mode":"subagent","description":"Offline routing check","model":"openai/gpt-6.2-sol-fast"}}"#).unwrap());
        fields.insert("providers".into(), parse_json(&format!(r#"{{"anthropic":{{"route":"acp"}},"openai":{{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"synthetic-only","baseURL":{}}},"models":{{"gpt-6.2-sol-fast":{{"name":"Synthetic Sol Fast","limit":{{"context":128000,"output":8192}},"capabilities":{{"tools":true,"input":["text"],"output":["text"]}}}}}}}}}}"#,quoted(endpoint))).unwrap());
        let tools = bin.join("synthetic-tools");
        std::fs::write(&tools, format!("#!/bin/sh\nexec '{exe}' --ignored --exact fixture::provider_mcp_fixture --nocapture 3>&1 >/dev/null\n")).unwrap();
        std::fs::set_permissions(&tools, std::fs::Permissions::from_mode(0o700)).unwrap();
        fields.insert(
            "mcp".into(),
            parse_json(&format!(
                r#"{{"servers":{{"fixture":{{"type":"local","command":[{}],"codemode":true}}}}}}"#,
                quoted(tools.to_str().unwrap())
            ))
            .unwrap(),
        );
        let Some(JsonValue::Array(permissions)) = fields.get_mut(&"permissions".into()) else {
            unreachable!();
        };
        permissions.push(
            parse_json(r#"{"action":"fixture_inspect","resource":"*","effect":"allow"}"#).unwrap(),
        );
    }
    let mut command = directory.command("0.1.0", "dev");
    if project_configuration {
        command.env_remove("YCODING_CONFIG_PROJECT_DISABLE");
    }
    command
        .current_dir(&project)
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                .unwrap(),
        )
        .env("YCODING_CLAUDE_EXECUTABLE", &claude)
        .env("YCODING_CLAUDE_AGENT_ACP", &claude_adapter)
        .env("YCODING_MODELS_PATH", &catalog)
        .env("YCODING_PASSWORD", PASSWORD)
        .env("YCODING_CONFIG_CONTENT", stringify_json(&configuration));
    let runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let url = launcher::string(&ready, "url");
    let connect = || Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap());
    let client = connect().await.unwrap();
    let location_scope = Scope::Location(Location {
        directory: project.display().to_string(),
        workspace_id: None,
    });
    (runtime, url, client, location_scope)
}

async fn start(
    directory: &launcher::Directory,
    child_endpoint: Option<&str>,
    project_configuration: bool,
) -> (launcher::Runtime, String, Client, Scope, String) {
    let (runtime, url, client, location_scope) =
        spawn_server(directory, child_endpoint, project_configuration).await;
    let mut updates = client
        .subscribe(
            "event.subscribe",
            Scope::Global,
            payload(r#"{"scope":{"global":{}}}"#),
        )
        .await
        .unwrap();
    let attempt = call(&client, "integration.oauth.connect", location_scope.clone(), r#"{"params":{"integrationID":"anthropic"},"query":{},"payload":{"methodID":"claude-code","inputs":{},"label":"ACP fixture"}}"#).await;
    let attempt = launcher::string(field(&attempt, "data"), "attemptID");
    call(&client, "integration.oauth.complete", location_scope.clone(), &format!(r#"{{"params":{{"integrationID":"anthropic","attemptID":{}}},"query":{{}},"payload":{{"code":"synthetic-acp-code"}}}}"#, quoted(&attempt))).await;
    next(&mut updates, "integration.connection.updated", None, true).await;
    call(
        &client,
        "provider.refresh",
        location_scope.clone(),
        r#"{"query":{}}"#,
    )
    .await;
    (runtime, url, client, location_scope, attempt)
}

async fn exercise(directory: &launcher::Directory, phase: &Cell<&'static str>) {
    let (mut runtime, url, client, location_scope, attempt) = start(directory, None, false).await;
    let connect = || Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap());
    let location = quoted(directory.0.join("project").to_str().unwrap());
    let gate = UnixListener::bind(directory.0.join("tmp/turn-gate"))
        .await
        .unwrap();
    let finish = UnixListener::bind(directory.0.join("tmp/finish-gate"))
        .await
        .unwrap();
    let claude_gate = UnixListener::bind(directory.0.join("tmp/claude-gate"))
        .await
        .unwrap();
    let claude_finish = UnixListener::bind(directory.0.join("tmp/claude-finish"))
        .await
        .unwrap();
    let created = call(
        &client,
        "session.create",
        location_scope.clone(),
        &format!(
            r#"{{"payload":{{"title":"ACP fixture","location":{{"directory":{location}}}}}}}"#
        ),
    )
    .await;
    let session = launcher::string(field(&created, "data"), "id");
    let scope = || Scope::Session(session.clone());
    switch_fixture_model(&client, &session, MODEL, "Antigravity").await;
    let mut events = subscribe(&client, &session).await;
    phase.set("waiting for the first Antigravity text fragment");
    prompt(&client, &session, "msg_acp_fixture", "run fixture tools").await;
    next(
        &mut events,
        "session.text.delta",
        Some("dispatching "),
        true,
    )
    .await;
    phase.set("opening the Antigravity reattachment gate");
    let (mut held, _) = gate.accept().await.unwrap();
    let before = log(&client, &session, None).await;
    assert!(
        !before
            .iter()
            .any(|event| kind(event) == Some("session.execution.succeeded"))
    );
    let cursor = before.iter().filter_map(sequence).max().unwrap();
    drop(events);
    client.shutdown().await.unwrap();
    let client = connect().await.unwrap();
    let mut events = subscribe(&client, &session).await;
    held.write_all(*b"1").await.0.unwrap();
    phase.set("waiting for the Antigravity tool input");
    next(&mut events, "session.tool.input.ended", None, true).await;
    phase.set("waiting for the Antigravity tool results gate");
    let mut held = wait_for_results_gate(&finish, &mut events).await;
    held.write_all(*b"1").await.0.unwrap();
    phase.set("waiting for Antigravity settlement and replay");
    next(&mut events, "session.execution.succeeded", None, true).await;
    let prompts = std::fs::read_to_string(directory.0.join("tmp/antigravity-prompts")).unwrap();
    let prompts = prompts
        .lines()
        .map(|line| parse_json(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(prompts, [parse_json(r#"{"sessionId":"fixture-session","prompt":[{"type":"text","text":"run fixture tools"}]}"#).unwrap()]);
    let replay = log(&client, &session, Some(cursor)).await;
    assert!(replay.iter().filter_map(sequence).all(|seq| seq > cursor));
    for kind_expected in [
        "session.tool.success",
        "session.tool.failed",
        "session.execution.succeeded",
    ] {
        assert_eq!(
            replay
                .iter()
                .filter(|event| kind(event) == Some(kind_expected))
                .count(),
            1,
            "{kind_expected}"
        );
    }
    assert_tools(&replay, "acp-sample", None);
    phase.set("waiting for Antigravity interruption");
    let cursor = replay.iter().filter_map(sequence).max().unwrap();
    prompt(
        &client,
        &session,
        "msg_acp_interrupt",
        "interrupt fixture turn",
    )
    .await;
    next(&mut events, "session.text.delta", Some("waiting"), true).await;
    call(
        &client,
        "session.interrupt",
        scope(),
        &format!(r#"{{"params":{{"sessionID":"{session}"}}}}"#),
    )
    .await;
    next(&mut events, "session.execution.interrupted", None, true).await;
    let interrupted = log(&client, &session, Some(cursor)).await;
    assert_eq!(
        interrupted
            .iter()
            .filter(|event| kind(event) == Some("session.execution.interrupted"))
            .count(),
        1
    );
    assert!(
        !interrupted
            .iter()
            .any(|event| kind(event) == Some("session.execution.succeeded"))
    );
    phase.set("checking the current Antigravity steers after interruption");
    call(
        &client,
        "session.prompt",
        scope(),
        &format!(r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"id":"msg_acp_fresh","text":"fresh fixture prompt","delivery":"steer","resume":false}}}}"#),
    )
    .await;
    prompt(&client, &session, "msg_acp_steer", "fresh fixture steer").await;
    let fresh = next(&mut events, "session.execution.succeeded", None, true).await;
    let prompts = std::fs::read_to_string(directory.0.join("tmp/antigravity-prompts")).unwrap();
    let prompts = prompts
        .lines()
        .map(|line| parse_json(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(prompts.len(), 3);
    let submitted = string(field(&array(field(&prompts[2], "prompt"))[0], "text")).unwrap();
    let (history, current) = submitted.split_once("\n\nCurrent user request:\n").unwrap();
    assert_eq!(current, "fresh fixture prompt\n\nfresh fixture steer");
    let history = parse_json(history.split_once('\n').unwrap().1).unwrap();
    let history = array(&history);
    assert!(history.iter().any(|entry| {
        string(field(entry, "role")) == Some("user")
            && array(field(entry, "content"))
                .iter()
                .any(|part| string(field(part, "text")) == Some("interrupt fixture turn"))
    }));
    assert!(
        !history
            .iter()
            .filter(|entry| string(field(entry, "role")) == Some("user"))
            .any(
                |entry| array(field(entry, "content")).iter().any(|part| matches!(
                    string(field(part, "text")),
                    Some("fresh fixture prompt" | "fresh fixture steer")
                ))
            )
    );
    let cursor = sequence(&fresh).unwrap();
    phase.set("switching from Antigravity to Claude");
    let enrollment = call(
        &client,
        "integration.oauth.status",
        location_scope.clone(),
        &format!(
            r#"{{"params":{{"integrationID":"anthropic","attemptID":{}}},"query":{{}}}}"#,
            quoted(&attempt)
        ),
    )
    .await;
    assert_eq!(
        string(field(field(&enrollment, "data"), "status")),
        Some("complete")
    );
    switch_fixture_model(&client, &session, CLAUDE, "Claude").await;
    prompt(
        &client,
        &session,
        "msg_acp_switch",
        "run Claude fixture tools",
    )
    .await;
    phase.set("waiting for the first Claude text fragment");
    next(&mut events, "session.text.delta", Some("routing "), true).await;
    phase.set("opening the Claude reattachment gate");
    let (mut held, _) = claude_gate.accept().await.unwrap();
    drop(events);
    client.shutdown().await.unwrap();
    let client = connect().await.unwrap();
    let mut events = subscribe(&client, &session).await;
    held.write_all(*b"1").await.0.unwrap();
    phase.set("waiting for the Claude tool input");
    next(&mut events, "session.tool.input.ended", None, true).await;
    phase.set("waiting for the Claude tool results gate");
    let mut held = wait_for_results_gate(&claude_finish, &mut events).await;
    held.write_all(*b"1").await.0.unwrap();
    phase.set("waiting for Claude settlement and replay");
    next(&mut events, "session.execution.succeeded", None, true).await;
    let replay = log(&client, &session, Some(cursor)).await;
    assert_tools(
        &replay,
        "acp-second",
        Some(["toolu_fixture_allowed", "toolu_fixture_denied"]),
    );
    assert!(
        replay
            .iter()
            .any(|event| kind(event) == Some("session.text.ended")
                && string(field(field(event, "data"), "text")) == Some("complete"))
    );
    let cursor = replay.iter().filter_map(sequence).max().unwrap();
    phase.set("checking the Antigravity subscription gate");
    for tier in ["free", "missing"] {
        std::fs::write(directory.0.join("tmp/tier"), tier).unwrap();
        let denied = client
            .call(
                "session.switchModel",
                scope(),
                payload(&format!(
                    r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"model":{MODEL}}}}}"#
                )),
            )
            .await
            .unwrap_err();
        let ycoding_client::Error::Server { payload, .. } = denied else {
            panic!("expected typed entitlement failure for {tier}")
        };
        let failure = to_json(payload).unwrap();
        assert_eq!(
            string(field(&failure, "message")),
            Some(
                "The signed-in Antigravity session did not confirm an eligible Google AI Pro or Ultra subscription."
            )
        );
        assert!(
            !log(&client, &session, Some(cursor))
                .await
                .iter()
                .any(|event| kind(event) == Some("session.model.selected"))
        );
    }
    phase.set("checking a rejected Haiku request on the selected subscription");
    let created = call(
        &client,
        "session.create",
        location_scope,
        &format!(r#"{{"payload":{{"title":"Haiku rejection fixture","location":{{"directory":{location}}}}}}}"#),
    )
    .await;
    let rejected = launcher::string(field(&created, "data"), "id");
    switch_fixture_model(&client, &rejected, CLAUDE, "Claude").await;
    let mut rejected_events = subscribe(&client, &rejected).await;
    prompt(&client, &rejected, "msg_haiku_rejected", ".").await;
    let failed = next(&mut rejected_events, "session.execution.failed", None, true).await;
    let error = field(field(&failed, "data"), "error");
    assert_eq!(
        string(field(error, "type")),
        Some("provider.invalid-request")
    );
    assert_eq!(
        string(field(error, "message")),
        Some(
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)"
        )
    );
    let rejected_log = log(&client, &rejected, None).await;
    assert_eq!(
        rejected_log
            .iter()
            .filter(|event| kind(event) == Some("session.step.started"))
            .count(),
        1
    );
    assert!(!rejected_log.iter().any(|event| matches!(
        kind(event),
        Some(
            "session.retry.scheduled"
                | "session.step.rerouted"
                | "session.tool.input.ended"
                | "session.execution.succeeded"
        )
    )));
    drop(rejected_events);
    phase.set("stopping the fixture");
    drop(events);
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

fn assert_tools(replay: &[JsonValue], allowed: &str, native_ids: Option<[&str; 2]>) {
    let calls = replay
        .iter()
        .filter(|event| kind(event) == Some("session.tool.input.ended"))
        .map(|event| {
            let data = field(event, "data");
            let args = parse_json(string(field(data, "text")).unwrap()).unwrap();
            (
                launcher::string(&args, "id"),
                string(field(data, "callID")).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    let id = |skill| calls.iter().find(|(name, _)| name == skill).unwrap().1;
    let allowed = id(allowed);
    let denied = id("acp-denied");
    assert_ne!(allowed, denied);
    if let Some(ids) = native_ids {
        assert_eq!([allowed, denied], ids);
    }
    for (result, id) in [
        ("session.tool.success", allowed),
        ("session.tool.failed", denied),
    ] {
        let matching = replay
            .iter()
            .filter(|event| kind(event) == Some(result))
            .collect::<Vec<_>>();
        assert_eq!(matching.len(), 1, "{result}");
        assert_eq!(
            string(field(field(matching[0], "data"), "callID")),
            Some(id)
        );
    }
}

async fn prompt(client: &Client, session: &str, id: &str, text: &str) {
    call(client, "session.prompt", Scope::Session(session.into()), &format!(r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"id":"{id}","text":{},"delivery":"steer","resume":true}}}}"#, quoted(text))).await;
}

async fn subscribe(client: &Client, session: &str) -> Subscription {
    client
        .subscribe(
            "event.subscribe",
            Scope::Global,
            payload(&format!(r#"{{"scope":{{"session":"{session}"}}}}"#)),
        )
        .await
        .unwrap()
}

async fn call(client: &Client, operation: &str, scope: Scope, request: &str) -> JsonValue {
    let result = client
        .call(operation, scope, payload(request))
        .await
        .unwrap_or_else(|error| panic!("{operation}: {error}"));
    to_json(result).unwrap()
}

async fn switch_fixture_model(client: &Client, session: &str, model: &str, provider: &str) {
    use ycoding_core::tools::builtin::antigravity::Error;
    let result = client
        .call(
            "session.switchModel",
            Scope::Session(session.into()),
            payload(&format!(
                r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"model":{model}}}}}"#
            )),
        )
        .await;
    let Err(error) = result else { return };
    if let ycoding_client::Error::Server { payload, .. } = error {
        let payload = to_json(payload).unwrap();
        let message = optional(&payload, "message").and_then(string);
        let category = [
            (Error::AcpStartup, "startup"),
            (Error::AcpPermission, "launch permission"),
            (Error::AcpProtocol, "ACP protocol"),
            (Error::AcpSelection, "model options"),
            (Error::AcpCapacity, "context capacity"),
            (Error::AcpCleanup, "ACP cleanup"),
            (Error::SubscriptionRequired, "subscription"),
            (Error::ModelUnavailable, "catalog model"),
        ]
        .into_iter()
        .find_map(|(reason, category)| {
            (message == Some(reason.to_string().as_str())).then_some(category)
        })
        .unwrap_or("unclassified server rejection");
        panic!("offline {provider} model selection failed: {category}: {message:?}");
    }
    panic!("offline {provider} model selection did not settle");
}

async fn next(
    events: &mut Subscription,
    expected: &str,
    delta: Option<&str>,
    synthetic: bool,
) -> JsonValue {
    loop {
        let event = events
            .next()
            .await
            .unwrap_or_else(|_| panic!("native session feed failed"))
            .expect("session feed closed");
        let event = to_json(event).unwrap();
        if kind(&event) == Some("session.execution.failed")
            && expected != "session.execution.failed"
        {
            let error = field(field(&event, "data"), "error");
            let kind = launcher::string(error, "type");
            if synthetic {
                panic!(
                    "ACP turn failed before {expected}: {kind}: {}",
                    launcher::string(error, "message")
                );
            }
            panic!("ACP turn failed before {expected}: {kind}");
        }
        if kind(&event) == Some(expected)
            && delta.is_none_or(|delta| {
                optional(field(&event, "data"), "delta").and_then(string) == Some(delta)
            })
        {
            return event;
        }
    }
}

async fn wait_for_results_gate(
    listener: &UnixListener,
    events: &mut Subscription,
) -> compio::net::UnixStream {
    futures_util::select_biased! {
        accepted = listener.accept().fuse() => accepted.unwrap().0,
        _ = next(events, "session.execution.succeeded", None, true).fuse() => {
            panic!("offline ACP settled before the provider received both tool results");
        }
    }
}

async fn log(client: &Client, session: &str, after: Option<u64>) -> Vec<JsonValue> {
    let cursor = after
        .map(|after| format!(r#", "after":{after}"#))
        .unwrap_or_default();
    let request =
        format!(r#"{{"params":{{"sessionID":"{session}"}},"query":{{"follow":false{cursor}}}}}"#);
    let mut events = client
        .subscribe(
            "session.log",
            Scope::Session(session.into()),
            payload(&request),
        )
        .await
        .unwrap();
    let mut result = Vec::new();
    while let Some(event) = events.next().await.unwrap() {
        result.push(to_json(event).unwrap());
    }
    result
}

fn payload(value: &str) -> ycoding_client::Domain {
    from_json(parse_json(value).unwrap())
}

fn sequence(value: &JsonValue) -> Option<u64> {
    stringify_json(optional(optional(value, "durable")?, "seq")?)
        .parse()
        .ok()
}

fn kind(value: &JsonValue) -> Option<&str> {
    optional(value, "type").and_then(string)
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    optional(value, key).unwrap_or_else(|| panic!("missing {key}"))
}

fn optional<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(value) = value else {
        return None;
    };
    value.get(&key.into())
}

fn string(value: &JsonValue) -> Option<&str> {
    let JsonValue::String(value) = value else {
        return None;
    };
    value.as_str()
}

fn array(value: &JsonValue) -> &[JsonValue] {
    let JsonValue::Array(items) = value else {
        panic!("expected array");
    };
    items
}

fn quoted(value: &str) -> String {
    stringify_json(&JsonValue::String(value.into()))
}
