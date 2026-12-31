use super::{Private, Running, cli};
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const OP: &str = "cue.profile";
const PROFILE: &str = "BAAI/bge-small-en-v1.5";

fn command(home: &Private, origin: &str, id: &str, payload: &Value) -> Command {
    let mut cmd = home.command(cli());
    cmd.args([
        "api",
        OP,
        "--server",
        origin,
        "--param",
        &format!("sessionID={id}"),
        "--data",
        &payload.to_string(),
    ]);
    cmd
}

fn status(home: &Private, origin: &str, id: &str) -> Value {
    let response = home.api(
        origin,
        OP,
        &[
            "--param",
            &format!("sessionID={id}"),
            "--data",
            r#"{"action":"status","scope":"knowledge"}"#,
        ],
    );
    assert_eq!(response["data"]["scope"], "knowledge");
    assert_eq!(response["data"]["enabled"], true);
    let health = &response["data"]["retrieval"];
    assert_eq!(health["model"], PROFILE);
    assert_eq!(health["dimensions"], 384);
    assert!(!health["revision"].as_str().unwrap().is_empty());
    assert_eq!(health["lexicalOnly"], true);
    assert!(health["paused"].is_boolean());
    assert!(health["restartRequired"].is_boolean());
    let digest = health["profileDigest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    );
    health.clone()
}

fn control(action: &str, health: &Value) -> Value {
    json!({"action":action, "scope":"knowledge", "profile":PROFILE, "authorized":true, "expectedDigest":health["profileDigest"]})
}

fn refused(home: &Private, origin: &str, id: &str, payload: &Value) -> Value {
    let reply = command(home, origin, id, payload).output().unwrap();
    assert!(
        !reply.status.success(),
        "unexpected approval of a profile request"
    );
    for bytes in [&reply.stdout, &reply.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(home.home.to_str().unwrap()));
        assert!(!text.contains(&home.password));
    }
    let error: Value = serde_json::from_slice(&reply.stdout).expect("a typed runtime refusal");
    assert!(error.get("data").is_none());
    assert!(!error["message"].as_str().unwrap().is_empty());
    error["_tag"].clone()
}

fn permission(home: &Private, action: &str, effect: &str) {
    let directory = home.home.join("config/ycoding");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("ycoding.json"),
        json!({"permissions":[{"action":action,"resource":"*","effect":effect}]}).to_string(),
    )
    .unwrap();
}

#[test]
fn authenticated_cli_reads_controls_and_reopens_the_same_profile() {
    let home = Private::new();
    let (server, origin) = home.runtime();
    let owner = home.create(&origin, "Profile owner");
    let read = json!({"action":"status", "scope":"knowledge"});
    let unauthorized = command(&home, &origin, &owner, &read)
        .env_remove("YCODING_PASSWORD")
        .output()
        .unwrap();
    assert!(!unauthorized.status.success());
    assert!(unauthorized.stdout.is_empty());
    let initial = status(&home, &origin, &owner);
    assert_eq!(initial["paused"], false);
    let pause = control("model-pause", &initial);
    let child = home.api(
        &origin,
        "session.create",
        &["--data", &json!({"parentID":owner}).to_string()],
    );
    assert_eq!(child["data"]["parentID"], owner);
    let child = child["data"]["id"].as_str().unwrap();
    assert_eq!(refused(&home, &origin, child, &read), "ForbiddenError");
    assert_eq!(refused(&home, &origin, child, &pause), "ForbiddenError");
    assert!(pending(&home, &origin, child).is_empty());
    for (field, invalid) in [
        ("authorized", json!(false)),
        ("profile", json!("../../untrusted")),
    ] {
        let mut request = pause.clone();
        request[field] = invalid;
        assert_eq!(
            refused(&home, &origin, &owner, &request),
            "InvalidRequestError"
        );
    }
    let mut switch = control("model-switch", &initial);
    switch["profile"] = json!("intfloat/multilingual-e5-small");
    assert_eq!(
        refused(&home, &origin, &owner, &switch),
        "InvalidRequestError"
    );
    let after = status(&home, &origin, &owner);
    assert_eq!(after["profileDigest"], initial["profileDigest"]);
    assert_eq!(after["paused"], false);
    let receipt = home.api(
        &origin,
        OP,
        &[
            "--param",
            &format!("sessionID={owner}"),
            "--data",
            &pause.to_string(),
        ],
    );
    let paused = status(&home, &origin, &owner);
    assert_eq!(paused["paused"], true);
    assert_ne!(paused["profileDigest"], initial["profileDigest"]);
    assert_eq!(
        receipt["data"]["retrieval"]["profileDigest"],
        paused["profileDigest"]
    );
    assert_eq!(
        refused(&home, &origin, &owner, &control("model-resume", &initial)),
        "ConflictError"
    );
    server.stop();
    let (server, origin) = home.runtime();
    let restored = status(&home, &origin, &owner);
    assert_eq!(restored["profileDigest"], paused["profileDigest"]);
    assert_eq!(restored["paused"], true);
    home.api(
        &origin,
        OP,
        &[
            "--param",
            &format!("sessionID={owner}"),
            "--data",
            &control("model-resume", &restored).to_string(),
        ],
    );
    let resumed = status(&home, &origin, &owner);
    assert_eq!(resumed["paused"], false);
    assert_ne!(resumed["profileDigest"], paused["profileDigest"]);
    home.api(
        &origin,
        "session.archive",
        &["--param", &format!("sessionID={owner}")],
    );
    assert_eq!(refused(&home, &origin, &owner, &read), "ForbiddenError");
    server.stop();
}

#[test]
fn session_permissions_and_file_guardrails_each_veto_private_profile_actions() {
    for deny in ["memory", "memory_read", "memory_write", "file_mutation"] {
        let home = Private::new();
        if deny == "file_mutation" {
            let directory = home.home.join("config/ycoding/guardrails");
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("protect-memory.md"), "---\nid: protect-memory\nenabled: true\ndecision: deny\nactions:\n  - file_mutation\nresources:\n  - \"*\"\nreason: Preserve the selected profile\npriority: 100\n---\n").unwrap();
        } else {
            permission(&home, deny, "deny");
        }
        let (server, origin) = home.runtime();
        let id = home.create(&origin, "Policy owner");
        if matches!(deny, "memory" | "memory_read") {
            assert_eq!(
                refused(
                    &home,
                    &origin,
                    &id,
                    &json!({"action":"status", "scope":"knowledge"})
                ),
                "ForbiddenError"
            );
        } else {
            let previous = status(&home, &origin, &id);
            assert_eq!(
                refused(&home, &origin, &id, &control("model-pause", &previous)),
                "ForbiddenError"
            );
            let after = status(&home, &origin, &id);
            assert_eq!(after["profileDigest"], previous["profileDigest"]);
            assert_eq!(after["paused"], false);
        }
        server.stop();
    }
}

fn pending(home: &Private, origin: &str, id: &str) -> Vec<Value> {
    let reply = home.api(
        origin,
        "session.permission.list",
        &["--param", &format!("sessionID={id}")],
    );
    reply["data"].as_array().unwrap().clone()
}

#[test]
fn disconnect_drops_only_its_own_unapproved_profile_change() {
    let home = Private::new();
    permission(&home, "memory_write", "ask");
    let (server, origin) = home.runtime();
    let first = home.create(&origin, "First owner");
    let second = home.create(&origin, "Other owner");
    let original = status(&home, &origin, &first);
    let pause = control("model-pause", &original);
    let ask = |id: &str| {
        let mut child = Running(
            command(&home, &origin, id, &pause)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let requests = pending(&home, &origin, id);
            if !requests.is_empty() {
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0]["action"], "memory_write");
                assert_eq!(requests[0]["sessionID"], id);
                assert!(requests[0].get("source").is_none());
                break (child, requests[0]["id"].as_str().unwrap().to_owned());
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "profile request settled without a permission decision"
            );
            assert!(
                Instant::now() < deadline,
                "permission request was not published"
            );
        }
    };
    let (cancelled, first_request) = ask(&first);
    let (mut sibling, second_request) = ask(&second);
    assert_ne!(first_request, second_request);
    drop(cancelled);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !pending(&home, &origin, &first).is_empty() {
        assert!(
            Instant::now() < deadline,
            "disconnected request still awaits approval"
        );
    }
    let remaining = pending(&home, &origin, &second);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["id"], second_request);
    let unchanged = status(&home, &origin, &second);
    assert_eq!(unchanged["profileDigest"], original["profileDigest"]);
    assert_eq!(unchanged["paused"], false);
    let approval = home
        .command(cli())
        .args([
            "api",
            "session.permission.reply",
            "--server",
            &origin,
            "--param",
            &format!("sessionID={second}"),
            "--param",
            &format!("requestID={second_request}"),
            "--data",
            r#"{"reply":"once"}"#,
        ])
        .output()
        .unwrap();
    assert!(approval.status.success());
    assert!(sibling.0.wait().unwrap().success());
    assert!(pending(&home, &origin, &second).is_empty());
    assert_eq!(status(&home, &origin, &second)["paused"], true);
    server.stop();
}

#[compio::test]
async fn cancelling_one_wire_request_leaves_another_ask_on_the_same_connection() {
    use futures_util::FutureExt;
    use ycoding_client::{Client, Endpoint, Scope, from_json, to_json};
    use ycoding_schema::{parse_json, stringify_json};

    let home = Private::new();
    permission(&home, "memory_write", "ask");
    let (server, origin) = home.runtime();
    let first = home.create(&origin, "Caller one");
    let second = home.create(&origin, "Caller two");
    let before = status(&home, &origin, &first);
    let client = Client::connect(Endpoint::explicit(&origin, Some(home.password.clone())).unwrap())
        .await
        .unwrap();
    let call = |id: &str| {
        let input = json!({"params":{"sessionID":id},"payload":control("model-pause", &before)});
        client.call(
            OP,
            Scope::Session(id.into()),
            from_json(parse_json(&input.to_string()).unwrap()),
        )
    };
    let read = |id: &str| {
        let params = json!({"params":{"sessionID":id}});
        let scope = Scope::Session(id.into());
        let client = &client;
        async move {
            let result = client
                .call(
                    "session.permission.list",
                    scope,
                    from_json(parse_json(&params.to_string()).unwrap()),
                )
                .await
                .unwrap();
            let parsed: Value =
                serde_json::from_str(&stringify_json(&to_json(result).unwrap())).unwrap();
            parsed["data"].as_array().unwrap().clone()
        }
    };
    let mut stopped = Box::pin(call(&first)).fuse();
    let mut other = Box::pin(call(&second)).fuse();
    let deadline = Instant::now() + Duration::from_secs(15);
    let sibling = loop {
        let (left, right) = futures_util::select_biased! {
            _ = stopped => panic!("first write skipped its permission wait"),
            _ = other => panic!("second write skipped its permission wait"),
            pending = Box::pin(async { (read(&first).await, read(&second).await) }).fuse() => pending,
        };
        if left.len() == 1 && right.len() == 1 {
            assert_eq!(left[0]["action"], "memory_write");
            assert_eq!(right[0]["action"], "memory_write");
            assert_ne!(left[0]["id"], right[0]["id"]);
            break right[0]["id"].clone();
        }
        assert!(
            Instant::now() < deadline,
            "both asks must be reachable on one connection"
        );
    };
    drop(stopped);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !read(&first).await.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the wire cancel left a stale permission request"
        );
    }
    let retained = read(&second).await;
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0]["id"], sibling);
    drop(other);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !read(&second).await.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the second cancellation left a stale request"
        );
    }
    assert!(read(&first).await.is_empty());
    client.shutdown().await.unwrap();
    let after = status(&home, &origin, &first);
    assert_eq!(after["profileDigest"], before["profileDigest"]);
    assert_eq!(after["paused"], false);
    server.stop();
}
