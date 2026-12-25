#![cfg(unix)]

#[path = "fixtures/provider_acp/agy_live.rs"]
mod agy_live;
#[path = "fixtures/provider_acp/agent.rs"]
mod fixture;
#[path = "support/launcher.rs"]
mod launcher;
#[path = "support/process.rs"]
mod process;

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
            if let Ok(relay) = std::fs::read_to_string(directory.0.join("tmp/relay.stderr")) {
                eprintln!("provider MCP relay stderr: {relay}");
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
async fn sandboxed_antigravity_children_and_coordinators_run_and_switch_without_escalation() {
    const HIGH: &str = r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"high"}"#;
    timeout(Duration::from_secs(90), async {
        let directory = launcher::Directory::new();
        let (mut runtime, _, client, scope) = spawn_server(&directory, None, false).await;
        let location = quoted(directory.0.join("project").to_str().unwrap());
        let created = call(
            &client,
            "session.create",
            scope,
            &format!(
                r#"{{"payload":{{"title":"Managed","location":{{"directory":{location}}}}}}}"#
            ),
        )
        .await;
        let parent = launcher::string(field(&created, "data"), "id");
        let assert_sandboxed = async |id: &str| {
            let autonomy = call(
                &client,
                "session.autonomy.get",
                Scope::Session(id.into()),
                &format!(r#"{{"params":{{"sessionID":"{id}"}}}}"#),
            )
            .await;
            assert_eq!(
                launcher::string(field(field(&autonomy, "data"), "effective"), "execution"),
                "sandboxed"
            );
        };
        assert_sandboxed(&parent).await;
        switch_fixture_model(&client, &parent, MODEL, "Antigravity").await;

        let launch_and_switch = async |call_id: &str, message_id: &str| {
            let launched = call(
                &client,
                "session.subagent.launch",
                Scope::Session(parent.clone()),
                &format!(
                    r#"{{"params":{{"parentID":"{parent}"}},"payload":{{"parentAssistantMessageID":"{message_id}","toolCallID":"{call_id}","agent":"wittgenstein","description":"Synthetic managed child","prompt":"fresh fixture steer","model":{MODEL},"background":true}}}}"#
                ),
            )
            .await;
            let task = field(&launched, "data");
            let child = launcher::string(task, "sessionID");
            assert_eq!(launcher::string(task, "parentID"), parent);
            let expected = parse_json(MODEL).unwrap();
            for key in ["id", "providerID", "variant"] {
                assert_eq!(field(field(task, "model"), key), field(&expected, key));
            }
            assert!(optional(field(task, "model"), "profile").is_none());
            let mut events = subscribe(&client, &child).await;
            let history = log(&client, &child, None).await;
            if !history
                .iter()
                .any(|event| kind(event) == Some("session.execution.succeeded"))
            {
                assert!(
                    !history
                        .iter()
                        .any(|event| kind(event) == Some("session.execution.failed"))
                );
                next(&mut events, "session.execution.succeeded", None, true).await;
            }
            let history = log(&client, &child, None).await;
            assert_eq!(
                history
                    .iter()
                    .filter(|event| kind(event) == Some("session.execution.succeeded"))
                    .count(),
                1
            );
            assert!(history.iter().any(|event| {
                kind(event) == Some("session.text.ended")
                    && optional(field(event, "data"), "text").and_then(string)
                        == Some("fresh answer")
            }));
            let switched = call(
                &client,
                "session.subagent.switchModel",
                Scope::Session(parent.clone()),
                &format!(
                    r#"{{"params":{{"parentID":"{parent}","childID":"{child}"}},"payload":{{"expectedModel":{MODEL},"model":{HIGH}}}}}"#
                ),
            )
            .await;
            let switched_model = field(field(&switched, "data"), "model");
            let expected_high = parse_json(HIGH).unwrap();
            for key in ["id", "providerID", "variant"] {
                assert_eq!(field(switched_model, key), field(&expected_high, key));
            }
            assert_sandboxed(&child).await;
            assert_sandboxed(&parent).await;
            drop(events);
        };

        launch_and_switch("agy-synthetic-child", "msg_ag_parent").await;

        let group = call(
            &client,
            "coordination.create",
            Scope::Machine,
            &format!(
                r#"{{"payload":{{"name":"Antigravity coordinator","masterSessionID":"{parent}","memberSessionIDs":[]}}}}"#
            ),
        )
        .await;
        assert_eq!(
            launcher::string(field(field(&group, "data"), "master"), "sessionID"),
            parent
        );

        launch_and_switch("agy-coordinator-child", "msg_ag_coord").await;

        client.shutdown().await.unwrap();
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());
    })
    .await
    .expect("sandboxed Antigravity child and coordinator flow timed out");
}

#[compio::test]
async fn navigating_an_antigravity_family_with_running_children_keeps_one_connection_and_health() {
    let rounds = env_usize("YCODING_NAVIGATION_ROUNDS", 6);
    timeout(
        Duration::from_secs(240 + 30 * rounds as u64),
        navigation_stress(rounds, env_usize("YCODING_NAVIGATION_CLIENTS", 1)),
    )
    .await
    .expect("navigation stress timed out");
}

async fn navigation_stress(rounds: usize, clients: usize) {
    let directory = launcher::Directory::new();
    let (release, endpoint, mut server) = synthetic_endpoint(false, "Child complete").await;
    let (mut runtime, url, client, location) =
        spawn_server(&directory, Some(&endpoint), false).await;
    capture_stderr(&mut runtime, &directory);
    let (parent, children) = running_family(&client, &location, &directory).await;
    let (observer, sibling, mut sibling_events) =
        running_acp_sibling(&client, &url, &location, &directory).await;

    let pid = runtime.child.id();
    let before = process::sample(pid);
    let prober = HealthProbe::start(&url, pid);
    let mut navigators = vec![client.clone()];
    for _ in 1..clients {
        navigators.push(connect(&url).await);
    }
    let started = std::time::Instant::now();
    let results = futures_util::future::join_all(
        navigators
            .iter()
            .map(|navigator| navigate(navigator, &parent, &children, rounds)),
    )
    .await;
    let elapsed = started.elapsed();
    let (health, failures, resources) = prober.stop();
    let after = process::sample(pid);
    let (switches, requests): (Vec<_>, Vec<_>) = results.into_iter().unzip();
    let switches = switches.concat();
    eprintln!(
        "navigation load: clients={clients} rounds={rounds} switches={} in {elapsed:?}",
        switches.len()
    );
    report("navigation switch", switches);
    report("navigation request", requests.concat());
    report("health request", health);
    report_resources("navigation", before, after, &resources, &directory);
    assert!(
        failures.is_empty(),
        "health requests failed during navigation: {failures:?}"
    );

    assert_running(&observer, &sibling, &children).await;
    call(
        &observer,
        "session.interrupt",
        Scope::Session(sibling.clone()),
        &format!(r#"{{"params":{{"sessionID":"{sibling}"}}}}"#),
    )
    .await;
    next(
        &mut sibling_events,
        "session.execution.interrupted",
        None,
        true,
    )
    .await;
    drop(sibling_events);
    for navigator in navigators.drain(1..) {
        navigator.shutdown().await.unwrap();
    }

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
    observer.shutdown().await.unwrap();
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[compio::test]
#[ignore = "stability soak: YCODING_RECONNECT_CYCLES reconnects, then kill -9 mid-execution and restart; YCODING_TEST_RUNTIME_BINARY selects an installed runtime"]
async fn reconnect_soak_and_kill_restart_keep_unrelated_work_and_settle_history() {
    let cycles = env_usize("YCODING_RECONNECT_CYCLES", 100);
    timeout(
        Duration::from_secs(300 + cycles as u64),
        reconnect_soak(cycles),
    )
    .await
    .expect("reconnect soak timed out");
}

async fn reconnect_soak(cycles: usize) {
    let directory = launcher::Directory::new();
    let (_release, endpoint, mut server) = synthetic_endpoint(false, "Child complete").await;
    let (mut runtime, url, client, location) =
        spawn_server(&directory, Some(&endpoint), false).await;
    capture_stderr(&mut runtime, &directory);
    let (parent, children) = running_family(&client, &location, &directory).await;
    let (observer, sibling, mut sibling_events) =
        running_acp_sibling(&client, &url, &location, &directory).await;
    let pid = runtime.child.id();
    let before = process::sample(pid);
    let prober = HealthProbe::start(&url, pid);
    let (mut connects, mut resubscribes, mut snapshots, mut totals) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let targets = std::iter::once(&parent)
        .chain(&children)
        .chain(std::iter::once(&sibling))
        .collect::<Vec<_>>();
    for cycle in 0..cycles {
        let target = targets[cycle % targets.len()];
        let started = std::time::Instant::now();
        let reconnected = connect(&url).await;
        let connected = started.elapsed();
        let index = reconnected.subscribe_index().await.unwrap();
        let live = reconnected.subscribe_session(target.clone()).await.unwrap();
        let resubscribed = started.elapsed();
        let snapshot = call(
            &reconnected,
            "session.snapshot",
            Scope::Session(target.clone()),
            &format!(r#"{{"params":{{"sessionID":"{target}"}},"query":{{"limit":100}}}}"#),
        )
        .await;
        let total = started.elapsed();
        assert_eq!(
            launcher::string(field(field(&snapshot, "data"), "session"), "id"),
            *target
        );
        connects.push(connected);
        resubscribes.push(resubscribed - connected);
        snapshots.push(total - resubscribed);
        totals.push(total);
        if cycle % 2 == 0 {
            drop((index, live));
            reconnected.shutdown().await.unwrap();
        } else {
            drop((reconnected, index, live));
        }
    }
    let drained = settle_descriptors(pid, before.descriptors).await;
    let (health, failures, resources) = prober.stop();
    let after = process::sample(pid);
    eprintln!("reconnect soak: cycles={cycles}, descriptors drained in {drained:?}");
    report("reconnect connect", connects);
    report("reconnect resubscribe", resubscribes);
    report("reconnect snapshot", snapshots);
    report("reconnect total", totals);
    report("reconnect health request", health);
    report_resources("reconnect", before, after, &resources, &directory);
    assert!(
        failures.is_empty(),
        "health requests failed during reconnects: {failures:?}"
    );
    assert_running(&observer, &sibling, &children).await;
    assert_running(&client, &sibling, &children).await;

    let killed = std::time::Instant::now();
    runtime.child.kill().unwrap();
    runtime.child.wait().unwrap();
    let detected = timeout(Duration::from_secs(90), async {
        loop {
            match sibling_events.next().await {
                Ok(Some(_)) => continue,
                result => return result.map(|_| ()),
            }
        }
    })
    .await
    .expect("the observer did not notice the killed runtime within 90s");
    eprintln!(
        "kill -9: observer subscription ended after {:?} ({detected:?})",
        killed.elapsed()
    );
    drop((sibling_events, observer, client));

    let restarted = std::time::Instant::now();
    let (mut runtime, url, client, _) = spawn_server(&directory, Some(&endpoint), false).await;
    let ready = restarted.elapsed();
    capture_stderr(&mut runtime, &directory);
    let second = connect(&url).await;
    let pid = runtime.child.id();
    let restarted_sample = process::sample(pid);
    eprintln!(
        "kill -9 restart: ready+connect in {ready:?}, {restarted_sample}, store {} bytes",
        directory_bytes(&directory.0.join("data"))
    );
    let running = outstanding(&client).await;
    for session in targets {
        assert!(
            !running.contains(session),
            "{session} still reports running after a kill -9 restart"
        );
        let history = log(&second, session, None).await;
        let last_start = history
            .iter()
            .rposition(|event| kind(event) == Some("session.execution.started"));
        if let Some(start) = last_start {
            assert!(
                history[start..].iter().any(|event| matches!(
                    kind(event),
                    Some(
                        "session.execution.succeeded"
                            | "session.execution.failed"
                            | "session.execution.interrupted"
                    )
                )),
                "{session} kept an unsettled execution after restart"
            );
        }
        let live = client.subscribe_session(session.clone()).await.unwrap();
        let snapshot = call(
            &second,
            "session.snapshot",
            Scope::Session(session.clone()),
            &format!(r#"{{"params":{{"sessionID":"{session}"}},"query":{{"limit":100}}}}"#),
        )
        .await;
        assert_eq!(
            launcher::string(field(field(&snapshot, "data"), "session"), "id"),
            *session
        );
        drop(live);
    }
    second.shutdown().await.unwrap();
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[compio::test]
#[ignore = "stability scale: YCODING_SCALE_SESSIONS wire-created Sessions and a YCODING_TRANSCRIPT_TURNS transcript across a restart; YCODING_TEST_RUNTIME_BINARY selects an installed runtime"]
async fn seeded_inventory_and_long_transcript_stay_responsive_across_restart() {
    timeout(Duration::from_secs(3600), seeded_scale())
        .await
        .expect("seeded scale run timed out");
}

async fn seeded_scale() {
    let sessions = env_usize("YCODING_SCALE_SESSIONS", 10_000);
    let turns = env_usize("YCODING_TRANSCRIPT_TURNS", 1_000);
    let answer = "x".repeat(env_usize("YCODING_TRANSCRIPT_BYTES", 2_048));
    let directory = launcher::Directory::new();
    let (_release, endpoint, mut server) = synthetic_endpoint(true, &answer).await;
    let (mut runtime, url, client, location) =
        spawn_server(&directory, Some(&endpoint), false).await;
    capture_stderr(&mut runtime, &directory);
    let project = quoted(directory.0.join("project").to_str().unwrap());
    let create = |client: Client, title: String| {
        let location = location.clone();
        let project = project.clone();
        async move {
            let created = call(
                &client,
                "session.create",
                location,
                &format!(
                    r#"{{"payload":{{"title":{},"location":{{"directory":{project}}}}}}}"#,
                    quoted(&title)
                ),
            )
            .await;
            launcher::string(field(&created, "data"), "id")
        }
    };

    let seeded = std::time::Instant::now();
    let mut seeders = Vec::new();
    for _ in 0..25 {
        seeders.push(connect(&url).await);
    }
    futures_util::future::join_all(seeders.iter().enumerate().map(|(lane, seeder)| {
        let create = &create;
        async move {
            for index in (lane..sessions).step_by(25) {
                create(seeder.clone(), format!("Seeded {index}")).await;
            }
        }
    }))
    .await;
    for seeder in seeders {
        seeder.shutdown().await.unwrap();
    }
    eprintln!("seeded {sessions} sessions in {:?}", seeded.elapsed());

    let transcript = create(client.clone(), "Long transcript".into()).await;
    switch_fixture_model(
        &client,
        &transcript,
        r#"{"providerID":"openai","id":"gpt-6.2-sol-fast"}"#,
        "Synthetic",
    )
    .await;
    let written = std::time::Instant::now();
    let mut events = subscribe(&client, &transcript).await;
    for turn in 0..turns {
        prompt(
            &client,
            &transcript,
            &format!("msg_long_{turn:05}"),
            &format!("turn {turn}"),
        )
        .await;
        next(&mut events, "session.execution.succeeded", None, true).await;
    }
    drop(events);
    eprintln!(
        "wrote a {turns}-turn transcript in {:?}, store {} bytes",
        written.elapsed(),
        directory_bytes(&directory.0.join("data"))
    );

    let pid = runtime.child.id();
    measure_scale("seeded", &client, &transcript, pid, &directory).await;
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());

    let restarted = std::time::Instant::now();
    let (mut runtime, _, client, _) = spawn_server(&directory, Some(&endpoint), false).await;
    eprintln!(
        "warm restart with {sessions} sessions: ready+connect in {:?}",
        restarted.elapsed()
    );
    capture_stderr(&mut runtime, &directory);
    measure_scale(
        "restarted",
        &client,
        &transcript,
        runtime.child.id(),
        &directory,
    )
    .await;
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

async fn measure_scale(
    label: &str,
    client: &Client,
    transcript: &str,
    pid: u32,
    directory: &launcher::Directory,
) {
    let before = process::sample(pid);
    let mut pacer = Pacer::new();
    let timed = |operation: &'static str, scope: Scope, request: String| async move {
        let started = std::time::Instant::now();
        let value = call(client, operation, scope, &request).await;
        (value, started.elapsed())
    };
    for (name, request) in [
        ("list 25", r#"{"query":{"limit":25}}"#),
        (
            "list roots 50",
            r#"{"query":{"parentID":null,"background":"exclude","limit":50}}"#,
        ),
    ] {
        let mut samples = Vec::new();
        for _ in 0..30 {
            pacer.admit(1).await;
            let (page, elapsed) = timed("session.list", Scope::Machine, request.into()).await;
            assert!(!array(field(field(&page, "data"), "data")).is_empty());
            samples.push(elapsed);
        }
        report(&format!("{label} session.{name}"), samples);
    }
    let started = std::time::Instant::now();
    let (mut pages, mut messages, mut cursor, mut page_samples) = (0, 0, None, Vec::new());
    loop {
        pacer.admit(1).await;
        let before = cursor
            .as_ref()
            .map(|cursor: &String| format!(r#","before":{}"#, quoted(cursor)))
            .unwrap_or_default();
        let (snapshot, elapsed) = timed(
            "session.snapshot",
            Scope::Session(transcript.into()),
            format!(
                r#"{{"params":{{"sessionID":"{transcript}"}},"query":{{"limit":200{before}}}}}"#
            ),
        )
        .await;
        page_samples.push(elapsed);
        pages += 1;
        messages += snapshot_messages(&snapshot);
        cursor = optional(field(&snapshot, "data"), "before")
            .and_then(string)
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    eprintln!(
        "{label} long transcript full page-back: {messages} messages in {pages} pages, {:?}",
        started.elapsed()
    );
    report(&format!("{label} long transcript page"), page_samples);
    let window = format!(r#"{{"params":{{"sessionID":"{transcript}"}},"query":{{"limit":100}}}}"#);
    let mut samples = Vec::new();
    for _ in 0..30 {
        pacer.admit(1).await;
        let (snapshot, elapsed) = timed(
            "session.snapshot",
            Scope::Session(transcript.into()),
            window.clone(),
        )
        .await;
        assert_eq!(snapshot_messages(&snapshot), messages.min(100));
        samples.push(elapsed);
    }
    report(&format!("{label} long transcript newest window"), samples);

    let after = process::sample(pid);
    report_resources(label, before, after, &[], directory);
}

fn snapshot_messages(snapshot: &JsonValue) -> usize {
    match field(field(snapshot, "data"), "messages") {
        JsonValue::Array(items) => items.len(),
        messages => array(field(messages, "items")).len(),
    }
}

async fn synthetic_endpoint(
    released: bool,
    text: &str,
) -> (
    see::sync::Sender<bool>,
    String,
    ycoding_core::exec::TaskHandle<()>,
) {
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (release, wait) = see::sync::channel(released);
    let body = format!(
        "data: {{\"id\":\"child\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":{}}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n",
        quoted(text)
    );
    let router = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(move |_: axum::body::Bytes| {
            let mut wait = wait.clone();
            let body = body.clone();
            async move {
                wait.wait_for(|released| *released).await.unwrap();
                ([("content-type", "text/event-stream")], body)
            }
        }),
    );
    let server = ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(listener, router).await.unwrap()
    });
    (release, endpoint, server)
}

fn capture_stderr(runtime: &mut launcher::Runtime, directory: &launcher::Directory) {
    let stderr = runtime.child.stderr.take().unwrap();
    let log_file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(directory.0.join("runtime-stderr.log"))
        .unwrap();
    std::thread::spawn(move || {
        let _ = std::io::copy(
            &mut std::io::BufReader::new(stderr),
            &mut std::io::BufWriter::new(log_file),
        );
    });
}

async fn connect(url: &str) -> Client {
    Client::connect(Endpoint::explicit(url, Some(PASSWORD.into())).unwrap())
        .await
        .unwrap()
}

/// Creates the navigation family: an Antigravity parent whose ACP turn launched five worker
/// children that stay running until the synthetic endpoint is released.
async fn running_family(
    client: &Client,
    location: &Scope,
    directory: &launcher::Directory,
) -> (String, Vec<String>) {
    let created = call(
        client,
        "session.create",
        location.clone(),
        &format!(
            r#"{{"payload":{{"title":"Navigation","location":{{"directory":{}}}}}}}"#,
            quoted(directory.0.join("project").to_str().unwrap())
        ),
    )
    .await;
    let parent = launcher::string(field(&created, "data"), "id");
    switch_fixture_model(client, &parent, MODEL, "Antigravity").await;
    let mut events = subscribe(client, &parent).await;
    prompt(client, &parent, "msg_workers", "route five workers").await;
    next(&mut events, "session.execution.succeeded", None, true).await;
    drop(events);
    let page = call(
        client,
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
    (parent, children)
}

/// Starts an unrelated Antigravity ACP turn that keeps running until it is interrupted, watched by
/// a second native client on its own connection.
async fn running_acp_sibling(
    client: &Client,
    url: &str,
    location: &Scope,
    directory: &launcher::Directory,
) -> (Client, String, Subscription) {
    let created = call(
        client,
        "session.create",
        location.clone(),
        &format!(
            r#"{{"payload":{{"title":"Running sibling","location":{{"directory":{}}}}}}}"#,
            quoted(directory.0.join("project").to_str().unwrap())
        ),
    )
    .await;
    let sibling = launcher::string(field(&created, "data"), "id");
    switch_fixture_model(client, &sibling, MODEL, "Antigravity").await;
    let observer = connect(url).await;
    let mut events = subscribe(&observer, &sibling).await;
    prompt(client, &sibling, "msg_sibling", "interrupt fixture turn").await;
    next(&mut events, "session.text.delta", Some("waiting"), true).await;
    (observer, sibling, events)
}

async fn outstanding(client: &Client) -> Vec<String> {
    let value = call(
        client,
        "session.outstanding",
        Scope::Machine,
        r#"{"query":{}}"#,
    )
    .await;
    array(field(&value, "running"))
        .iter()
        .filter_map(string)
        .map(str::to_owned)
        .collect()
}

async fn assert_running(client: &Client, sibling: &String, children: &[String]) {
    let running = outstanding(client).await;
    for session in std::iter::once(sibling).chain(children) {
        assert!(
            running.contains(session),
            "{session} stopped running: {running:?}"
        );
        assert!(
            !log(client, session, None)
                .await
                .iter()
                .any(|event| matches!(
                    kind(event),
                    Some(
                        "session.execution.succeeded"
                            | "session.execution.failed"
                            | "session.execution.interrupted"
                    )
                )),
            "{session} execution ended while unrelated clients navigated"
        );
    }
}

async fn navigate(
    client: &Client,
    parent: &str,
    children: &[String],
    rounds: usize,
) -> (Vec<Duration>, Vec<Duration>) {
    let mut targets = vec![parent.to_owned()];
    for child in children {
        targets.push(child.clone());
        targets.push(parent.to_owned());
    }
    let mut pacer = Pacer::new();
    pacer.admit(SETUP_REQUESTS).await;
    let mut switches = Vec::new();
    let mut requests = Vec::new();
    let mut subscription: Option<Subscription> = None;
    for round in 0..rounds {
        for target in &targets {
            pacer.admit(NAVIGATION_READS).await;
            let started = std::time::Instant::now();
            let next_subscription = client.subscribe_session(target.clone()).await;
            let next_subscription = next_subscription
                .unwrap_or_else(|error| panic!("round {round}: subscribe {target}: {error}"));
            drop(subscription.replace(next_subscription));
            requests.extend(
                navigation_reads(client, target, parent)
                    .await
                    .unwrap_or_else(|error| panic!("round {round}: switch to {target}: {error}")),
            );
            switches.push(started.elapsed());
        }
    }
    (switches, requests)
}

/// Waits for a runtime's open descriptors to return to `baseline` after clients disconnect and
/// returns how long that took; the deadline is the carrier's idle timeout plus slack.
async fn settle_descriptors(pid: u32, baseline: usize) -> Duration {
    let started = std::time::Instant::now();
    loop {
        let current = process::sample(pid).descriptors;
        if current <= baseline + 4 {
            return started.elapsed();
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "runtime descriptors stayed at {current} (baseline {baseline}) after clients left"
        );
        ycoding_core::exec::sleep(Duration::from_millis(250)).await;
    }
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn directory_bytes(path: &Path) -> u64 {
    std::fs::read_dir(path).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| match entry.file_type() {
                Ok(kind) if kind.is_dir() => directory_bytes(&entry.path()),
                Ok(_) => entry.metadata().map_or(0, |metadata| metadata.len()),
                Err(_) => 0,
            })
            .sum()
    })
}

fn report_resources(
    label: &str,
    before: process::Sample,
    after: process::Sample,
    during: &[process::Sample],
    directory: &launcher::Directory,
) {
    let peak =
        during
            .iter()
            .chain([&before, &after])
            .fold(process::Sample::default(), |peak, sample| process::Sample {
                resident_bytes: peak.resident_bytes.max(sample.resident_bytes),
                threads: peak.threads.max(sample.threads),
                descriptors: peak.descriptors.max(sample.descriptors),
            });
    eprintln!(
        "{label} resources: before {before}; after {after}; peak {peak}; drift rss={:+.1}MiB threads={:+} fds={:+}; store {} bytes",
        (after.resident_bytes as f64 - before.resident_bytes as f64) / 1_048_576.0,
        after.threads as i64 - before.threads as i64,
        after.descriptors as i64 - before.descriptors as i64,
        directory_bytes(&directory.0.join("data"))
    );
}

const SETUP_REQUESTS: usize = 8;
const NAVIGATION_READS: usize = 11;

/// Paces navigation to the published v5 client rate.
struct Pacer {
    window: Duration,
    cap: usize,
    sent: std::collections::VecDeque<std::time::Instant>,
}

impl Pacer {
    fn new() -> Self {
        let budgets = ycoding_protocol::connection::Budgets::default();
        Self {
            window: Duration::from_millis(budgets.rate_window_ms * 2),
            cap: budgets.client_rate,
            sent: Default::default(),
        }
    }

    async fn admit(&mut self, count: usize) {
        loop {
            let now = std::time::Instant::now();
            while self
                .sent
                .front()
                .is_some_and(|sent| now.duration_since(*sent) >= self.window)
            {
                self.sent.pop_front();
            }
            let Some(oldest) = self.sent.front().copied() else {
                break;
            };
            if self.sent.len() + count <= self.cap {
                break;
            }
            ycoding_core::exec::sleep(self.window - now.duration_since(oldest)).await;
        }
        let now = std::time::Instant::now();
        self.sent.extend(std::iter::repeat_n(now, count));
    }
}

async fn navigation_reads(
    client: &Client,
    id: &str,
    parent: &str,
) -> Result<[Duration; NAVIGATION_READS], ycoding_client::Error> {
    let session = Scope::Session(id.into());
    let params = format!(r#"{{"params":{{"sessionID":"{id}"}}}}"#);
    let read = |operation: &'static str, scope: Scope, request: String| async move {
        let started = std::time::Instant::now();
        client.call(operation, scope, payload(&request)).await?;
        Ok::<_, ycoding_client::Error>(started.elapsed())
    };
    let (
        get,
        snapshot,
        pending,
        active,
        autonomy,
        todo,
        permission,
        question,
        guardrail,
        review,
        subagents,
    ) = futures_util::try_join!(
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
    Ok([
        get, snapshot, pending, active, autonomy, todo, permission, question, guardrail, review,
        subagents,
    ])
}

/// Polls authenticated `GET /api/health` every 20 ms on its own thread and samples the runtime's
/// resources about once a second until stopped.
struct HealthProbe {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: std::thread::JoinHandle<(Vec<Duration>, Vec<String>, Vec<process::Sample>)>,
}

impl HealthProbe {
    fn start(url: &str, pid: u32) -> Self {
        let address = url.trim_start_matches("http://").to_owned();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = std::thread::spawn({
            let stop = stop.clone();
            move || health_probe(&address, pid, &stop)
        });
        Self { stop, thread }
    }

    fn stop(self) -> (Vec<Duration>, Vec<String>, Vec<process::Sample>) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        self.thread.join().unwrap()
    }
}

fn health_probe(
    address: &str,
    pid: u32,
    stop: &std::sync::atomic::AtomicBool,
) -> (Vec<Duration>, Vec<String>, Vec<process::Sample>) {
    use std::io::{Read, Write};
    let authorization = base64_basic(&format!("ycoding:{PASSWORD}"));
    let mut samples = Vec::new();
    let mut failures = Vec::new();
    let mut resources = Vec::new();
    let mut sampled = std::time::Instant::now();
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
        if sampled.elapsed() >= Duration::from_secs(1) {
            resources.push(process::sample(pid));
            sampled = std::time::Instant::now();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    (samples, failures, resources)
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

include!(concat!(env!("OUT_DIR"), "/antigravity_identity.rs"));

#[compio::test]
async fn antigravity_switches_between_acp_and_oauth_profiles_in_every_location_for_the_built_identity()
 {
    let identity = ANTIGRAVITY_IDENTITY
        .iter()
        .all(|(_, value)| value.is_some());
    assert!(
        identity
            || ANTIGRAVITY_IDENTITY
                .iter()
                .all(|(_, value)| value.is_none())
    );
    let directory = launcher::Directory::new();
    let configured = directory.0.join("configured");
    std::fs::create_dir(&configured).unwrap();
    std::fs::write(
        configured.join("ycoding.json"),
        r#"{"providers":{"antigravity":{"route":"oauth"}}}"#,
    )
    .unwrap();
    let configured_scope = Scope::Location(Location {
        directory: configured.to_str().unwrap().into(),
        workspace_id: None,
    });
    let (mut runtime, _, client, default_scope) = spawn_server(&directory, None, true).await;
    let scopes = [default_scope, configured_scope];
    expect_antigravity_route(&client, &scopes, identity, ACP_PACKAGE).await;
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());

    let store = ycoding_core::ycoding_store::Store::open(
        directory.0.join("data/ycoding/ycoding-dev.redb"),
        ycoding_core::ycoding_store::Options::core(),
        ycoding_core::ycoding_store::native::catalog(
            ycoding_core::ycoding_store::native::DatabaseKind::Core,
        ),
    )
    .unwrap();
    let credentials = ycoding_core::resources::credential::Service::new(store.client());
    for label in ["first", "second"] {
        credentials
            .create(
                format!("crd_antigravity_{label}").into(),
                "antigravity".into(),
                Some(label.into()),
                ycoding_core::ycoding_store::resources::Secret::new(parse_json(&format!(r#"{{"type":"oauth","methodID":"google","access":"synthetic-access-{label}","refresh":"synthetic-refresh-{label}","expires":9007199254740000}}"#)).unwrap()).unwrap(),
                1,
            )
            .await
            .unwrap();
    }
    drop(credentials);
    store.shutdown().unwrap();

    let (mut runtime, _, client, _) = spawn_server(&directory, None, true).await;
    expect_antigravity_route(&client, &scopes, identity, OAUTH_PACKAGE).await;
    for (label, package) in [("first", OAUTH_PACKAGE), ("second", ACP_PACKAGE)] {
        call(
            &client,
            "credential.remove",
            scopes[0].clone(),
            &format!(r#"{{"params":{{"credentialID":"crd_antigravity_{label}"}},"query":{{}}}}"#),
        )
        .await;
        expect_antigravity_route(&client, &scopes, identity, package).await;
    }
    for (index, location) in [directory.0.join("project"), configured].iter().enumerate() {
        let created = call(
            &client,
            "session.create",
            scopes[index].clone(),
            &format!(
                r#"{{"payload":{{"title":"Route check","location":{{"directory":{}}}}}}}"#,
                quoted(location.to_str().unwrap())
            ),
        )
        .await;
        let session = launcher::string(field(&created, "data"), "id");
        switch_fixture_model(&client, &session, MODEL, "Antigravity").await;
        let mut events = subscribe(&client, &session).await;
        prompt(
            &client,
            &session,
            &format!("msg_route_{index}"),
            "recover fixture output limit",
        )
        .await;
        next(&mut events, "session.execution.succeeded", None, true).await;
        assert!(
            log(&client, &session, None)
                .await
                .iter()
                .any(|event| kind(event) == Some("session.text.ended")
                    && optional(field(event, "data"), "text").and_then(string)
                        == Some("recovered fixture answer"))
        );
    }
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

const ACP_PACKAGE: &str = ycoding_core::tools::builtin::antigravity::PACKAGE;
const OAUTH_PACKAGE: &str = "@ycoding-ai/ai/providers/antigravity";

async fn expect_antigravity_route(
    client: &Client,
    scopes: &[Scope],
    identity: bool,
    package: &str,
) {
    let query = r#"{"query":{}}"#;
    for scope in scopes {
        let integrations = call(client, "integration.list", scope.clone(), query).await;
        assert_eq!(
            array(field(&integrations, "data"))
                .iter()
                .any(|item| optional(item, "id").and_then(string) == Some("antigravity")),
            identity
        );
        let providers = call(client, "provider.list", scope.clone(), query).await;
        assert_eq!(
            array(field(&providers, "data"))
                .iter()
                .filter(|provider| optional(provider, "id").and_then(string) == Some("antigravity"))
                .map(|provider| optional(provider, "package").and_then(string))
                .collect::<Vec<_>>(),
            [Some(package)]
        );
        let models = call(client, "model.list", scope.clone(), query).await;
        assert_eq!(
            array(field(&models, "data"))
                .iter()
                .find(|model| {
                    optional(model, "providerID").and_then(string) == Some("antigravity")
                        && optional(model, "id").and_then(string) == Some("gemini-4-neon")
                })
                .and_then(|model| optional(model, "package").and_then(string)),
            Some(package)
        );
        let provider = call(
            client,
            "provider.get",
            scope.clone(),
            r#"{"query":{},"params":{"providerID":"antigravity"}}"#,
        )
        .await;
        assert_eq!(
            optional(field(&provider, "data"), "package").and_then(string),
            Some(package)
        );
        let expected = (package == ACP_PACKAGE).then_some("local_client_rpc");
        let mut observed = None;
        for _ in 0..200 {
            observed = client
                .call(
                    "providerUsage.list",
                    scope.clone(),
                    payload(r#"{"query":{"refresh":true}}"#),
                )
                .await
                .ok()
                .map(|result| to_json(result).unwrap())
                .map(|usage| {
                    array(
                        optional(field(&usage, "data"), "items")
                            .unwrap_or_else(|| field(&usage, "data")),
                    )
                    .iter()
                    .filter(|item| {
                        optional(item, "providerID").and_then(string) == Some("antigravity")
                    })
                    .filter_map(|item| optional(item, "source").and_then(string).map(str::to_owned))
                    .collect::<Vec<_>>()
                });
            if observed.as_ref().is_some_and(|sources| {
                sources
                    .iter()
                    .map(String::as_str)
                    .find(|source| *source == "local_client_rpc")
                    == expected
            }) {
                break;
            }
            ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            observed.as_ref().is_some_and(|sources| sources
                .iter()
                .map(String::as_str)
                .find(|source| *source == "local_client_rpc")
                == expected),
            "{package} quota sources {observed:?}"
        );
    }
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
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(directory.0.join("tmp")).unwrap();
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
  [ "$4" = --disable-telemetry ] && [ "$5" = --include-default-customizations=false ] && [ "$#" -eq 5 ] || exit 2
  case "$2" in
  *'"modelProvider":""'*'"useG1Credits":false'*'"agentMode":""'*'"toolPermission":"strict"'*'"allowNonWorkspaceAccess":false'*'"deny":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"unsandboxed(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"subagent(*)"'*'"ask":["mcp(*)"]'*) ;;
  '{{"modelProvider":"","useG1Credits":false}}') ;;
  *) exit 2 ;;
  esac
  case "$PWD" in */ycoding-antigravity-*) ;; *) exit 2 ;; esac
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
        {"action":"sandbox_escalation","resource":"*","effect":"deny"},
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
    assert_eq!(prompts.len(), 1, "reattaching does not replay the prompt");
    let request = &prompts[0];
    assert_eq!(string(field(request, "sessionId")), Some("fixture-session"));
    let blocks = array(field(request, "prompt"));
    assert_eq!(blocks.len(), 1);
    assert_eq!(string(field(&blocks[0], "type")), Some("text"));
    let submitted = string(field(&blocks[0], "text")).unwrap();
    let (history, current) = submitted.split_once("\n\nCurrent user request:\n").unwrap();
    assert_eq!(current, "run fixture tools");
    let history = parse_json(history.split_once('\n').unwrap().1).unwrap();
    let history = array(&history);
    assert_eq!(history.len(), 1);
    assert_eq!(string(field(&history[0], "role")), Some("user"));
    let content = array(field(&history[0], "content"));
    assert_eq!(content.len(), 1);
    assert_eq!(string(field(&content[0], "type")), Some("text"));
    let context = string(field(&content[0], "text")).unwrap();
    let view = parse_json(context.lines().last().unwrap()).unwrap();
    assert!(array(field(&view, "children")).is_empty());
    assert!(array(field(field(&view, "activeShellJobs"), "jobs")).is_empty());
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
