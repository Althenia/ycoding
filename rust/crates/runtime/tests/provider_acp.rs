#![cfg(unix)]

#[path = "fixtures/provider_acp/agy_live.rs"]
mod agy_live;
#[path = "fixtures/provider_acp/agent.rs"]
mod fixture;
#[path = "support/launcher.rs"]
mod launcher;

use std::{os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::{io::AsyncWriteExt, net::UnixListener, time::timeout};
use ycoding_client::{Client, Endpoint, Location, Scope, Subscription, from_json, to_json};
use ycoding_core::ycoding_schema::{JsonValue, parse_json, stringify_json};

const PASSWORD: &str = "synthetic-acp-fixture";
const MODEL: &str = r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#;
const CLAUDE: &str =
    r#"{"providerID":"anthropic","id":"claude-haiku-5-5","profile":"ACP fixture","variant":"low"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_acp_turn_gates_tools_and_replays_after_client_reattach() {
    timeout(Duration::from_secs(90), exercise()).await.unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an explicitly selected Claude subscription, an isolated Location, and a managed runtime from this build"]
async fn native_acp_claude_subscription_read_smoke() {
    timeout(Duration::from_secs(120), subscription_smoke())
        .await
        .unwrap();
}

#[cfg(target_os = "macos")]
async fn subscription_smoke() {
    let registration = std::env::var_os("YCODING_TEST_ACP_REGISTRATION")
        .expect("set YCODING_TEST_ACP_REGISTRATION to the managed runtime registration");
    let profile = std::env::var("YCODING_TEST_ACP_PROFILE")
        .expect("set YCODING_TEST_ACP_PROFILE to the active Claude subscription profile");
    assert!(!profile.is_empty());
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
    let created = call(
        &client,
        "session.create",
        location,
        &format!(r#"{{"payload":{{"title":"Native ACP subscription smoke","model":{model}}}}}"#),
    )
    .await;
    let session = launcher::string(field(&created, "data"), "id");
    call(
        &client,
        "session.switchModel",
        Scope::Session(session.clone()),
        &format!(r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"model":{model}}}}}"#),
    )
    .await;
    let mut events = subscribe(&client, &session).await;
    prompt(&client, &session, "msg_native_acp_smoke", "Call the YCoding read tool once for synthetic.txt in this Location, then reply exactly ACP_SMOKE_OK. Do not access any other files or use any other tools.").await;
    next(&mut events, "session.execution.succeeded", None, false).await;
    let replay = log(&client, &session, None).await;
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
    drop(events);
    client.shutdown().await.unwrap();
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

async fn exercise() {
    let directory = launcher::Directory::new();
    let project = directory.0.join("project");
    let bin = directory.0.join("bin");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(directory.0.join("tmp")).unwrap();
    let gate = UnixListener::bind(directory.0.join("tmp/turn-gate")).unwrap();
    let finish = UnixListener::bind(directory.0.join("tmp/finish-gate")).unwrap();
    let claude_gate = UnixListener::bind(directory.0.join("tmp/claude-gate")).unwrap();
    let claude_finish = UnixListener::bind(directory.0.join("tmp/claude-finish")).unwrap();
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
models) printf '%s\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)' ;;
acp) exec '{exe}' --ignored --exact fixture::provider_acp_fixture --nocapture 3>&1 >/dev/null ;;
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
    let scope_file = directory.0.join("scope.md");
    std::fs::write(&scope_file, "ACP_SCOPE_FIXTURE\n").unwrap();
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
      "efficiency":{"title":"local","goal_synthesis":"local"},
      "instructions":[SCOPE_FILE],
      "permissions":[
        {"action":"shell","resource":"*","effect":"allow"},
        {"action":"skill","resource":"acp-sample","effect":"allow"},
        {"action":"skill","resource":"acp-second","effect":"allow"},
        {"action":"skill","resource":"acp-denied","effect":"deny"},
        {"action":"edit","resource":"*","effect":"deny"}
      ]
    }"#
    .replace("SCOPE_FILE", &quoted(scope_file.to_str().unwrap()));
    let mut command = directory.command("0.1.0", "dev");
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
        .env("YCODING_CONFIG_CONTENT", configuration);
    let mut runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let url = launcher::string(&ready, "url");
    let connect = || Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap());
    let client = connect().await.unwrap();
    let location = quoted(project.to_str().unwrap());
    let location_scope = Scope::Location(Location {
        directory: project.display().to_string(),
        workspace_id: None,
    });
    let attempt = call(&client, "integration.oauth.connect", location_scope.clone(), r#"{"params":{"integrationID":"anthropic"},"query":{},"payload":{"methodID":"claude-code","inputs":{},"label":"ACP fixture"}}"#).await;
    let attempt = launcher::string(field(&attempt, "data"), "attemptID");
    call(&client, "integration.oauth.complete", location_scope.clone(), &format!(r#"{{"params":{{"integrationID":"anthropic","attemptID":{}}},"query":{{}},"payload":{{"code":"synthetic-acp-code"}}}}"#, quoted(&attempt))).await;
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
    call(
        &client,
        "session.switchModel",
        scope(),
        &format!(r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"model":{MODEL}}}}}"#),
    )
    .await;
    let mut events = subscribe(&client, &session).await;
    prompt(&client, &session, "msg_acp_fixture", "run fixture tools").await;
    next(
        &mut events,
        "session.text.delta",
        Some("dispatching "),
        true,
    )
    .await;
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
    held.write_all(b"1").await.unwrap();
    next(&mut events, "session.tool.input.ended", None, true).await;
    let (mut held, _) = finish.accept().await.unwrap();
    held.write_all(b"1").await.unwrap();
    next(&mut events, "session.execution.succeeded", None, true).await;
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
    let cursor = interrupted.iter().filter_map(sequence).max().unwrap();
    let enrollment = call(
        &client,
        "integration.oauth.status",
        location_scope,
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
    call(
        &client,
        "session.switchModel",
        scope(),
        &format!(r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"model":{CLAUDE}}}}}"#),
    )
    .await;
    prompt(
        &client,
        &session,
        "msg_acp_switch",
        "run Claude fixture tools",
    )
    .await;
    next(&mut events, "session.text.delta", Some("routing "), true).await;
    let (mut held, _) = claude_gate.accept().await.unwrap();
    drop(events);
    client.shutdown().await.unwrap();
    let client = connect().await.unwrap();
    let mut events = subscribe(&client, &session).await;
    held.write_all(b"1").await.unwrap();
    next(&mut events, "session.tool.input.ended", None, true).await;
    let (mut held, _) = claude_finish.accept().await.unwrap();
    held.write_all(b"1").await.unwrap();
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

async fn next(events: &mut Subscription, expected: &str, delta: Option<&str>, synthetic: bool) {
    loop {
        let event = events
            .next()
            .await
            .unwrap_or_else(|_| panic!("native session feed failed"))
            .expect("session feed closed");
        let event = to_json(event).unwrap();
        if kind(&event) == Some("session.execution.failed") {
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
            return;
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

#[cfg(target_os = "macos")]
fn array(value: &JsonValue) -> &[JsonValue] {
    let JsonValue::Array(items) = value else {
        panic!("expected array");
    };
    items
}

fn quoted(value: &str) -> String {
    stringify_json(&JsonValue::String(value.into()))
}
