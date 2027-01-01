#![cfg(unix)]

use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    time::timeout,
};
use futures_channel::oneshot;
use prost::Message;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use ycoding_moq::{Incoming, Listener};
use ycoding_protocol::{
    OPERATIONS,
    connection::{Budgets, Config, Connection, Decision},
    domain_json, limits, v5,
};

const EPOCH: &str = "synthetic-connection";
const SOURCE: &str = "synthetic-source";

fn value(json: Value) -> domain_json::Domain {
    ycoding_client::from_json(ycoding_schema::parse_json(&json.to_string()).unwrap())
}

fn payload(name: &str, value: Value) -> v5::TypedPayload {
    v5::TypedPayload {
        type_name: name.into(),
        payload: domain_json::encode(
            name,
            &self::value(value),
            limits::INLINE_BODY_BYTES as usize,
        )
        .unwrap(),
    }
}

struct FakeRuntime {
    listener: Listener,
    health: TcpListener,
}

impl FakeRuntime {
    async fn bind() -> Self {
        Self {
            listener: Listener::bind("127.0.0.1".parse().unwrap()).unwrap(),
            health: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        }
    }

    fn address(&self) -> std::net::SocketAddr {
        self.health.local_addr().unwrap()
    }

    /// Answers one health request and the expected v5 request, then waits for `finished`.
    async fn answer(
        self,
        expected_name: &str,
        expected: Value,
        response: Result<Value, Value>,
        finished: oneshot::Receiver<()>,
        authorization: Option<&'static str>,
    ) {
        let Self {
            mut listener,
            health,
        } = self;
        let document = json!({"healthy":true,"version":"fixture","pid":1,"sourceEpoch":SOURCE,"moq":{"port":listener.port(),"certificateSha256":listener.certificate_sha256()}}).to_string();
        let health_task = compio::runtime::spawn(async move {
            let (mut stream, _) = health.accept().await.unwrap();
            let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
            let count = res.unwrap();
            assert!(String::from_utf8_lossy(&buffer[..count]).starts_with("GET /api/health "));
            let headers = String::from_utf8_lossy(&buffer[..count]);
            let actual = headers
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find_map(|(name, value)| {
                    name.eq_ignore_ascii_case("authorization")
                        .then(|| value.trim())
                });
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                document.len(),
                document
            );
            stream.write_all(reply).await.0.unwrap();
            assert!(actual == authorization, "unexpected health authentication");
        });
        let descriptor = OPERATIONS
            .iter()
            .find(|op| op.diagnostic_name == expected_name)
            .unwrap()
            .clone();
        let incoming = listener.accept().await.unwrap();
        assert!(
            incoming.token() == authorization.map(str::as_bytes),
            "unexpected MoQ authentication"
        );
        let mut socket = incoming.accept(limits::CLIENT_FRAME_BYTES).await.unwrap();
        let mut machine = Connection::new(
            Config {
                local_role: v5::PeerRole::Server,
                peer_role: v5::PeerRole::LocalClient,
                source_epoch: SOURCE.into(),
                connection_epoch: EPOCH.into(),
                budgets: Budgets::default(),
                authorized_sessions: BTreeSet::new(),
                authorized_workspaces: BTreeSet::new(),
                reservation: None,
                event_types: BTreeSet::from([
                    "ycoding.v5.SessionLogItem".into(),
                    "ycoding.v5.PublicEvent".into(),
                    "ycoding.v5.IndexNotice".into(),
                ]),
                tracks: socket.mapping() == ycoding_moq::Mapping::Tracks,
            },
            OPERATIONS.clone(),
            0,
        )
        .unwrap();
        loop {
            let Incoming::Frame(bytes) = socket.recv().await else {
                panic!("peer closed before request");
            };
            let token = machine.admit_incoming(bytes.len() as u64).unwrap();
            let frame = ycoding_protocol::decode_strict::<v5::Frame>(&bytes).unwrap();
            let ordinal = frame.delivery_ordinal;
            let is_request = matches!(frame.body, Some(v5::frame::Body::Request(_)));
            let decisions = machine.accept_incoming(&token, frame, 0).unwrap();
            if is_request {
                machine
                    .consume(v5::LedgerClass::Normal, ordinal.unwrap(), 0)
                    .unwrap();
            }
            let mut complete = false;
            for decision in decisions {
                if let Decision::Request(request) = decision {
                    assert_eq!(request.operation_id, descriptor.operation_id);
                    assert_eq!(
                        domain_json::decode(&descriptor.request_type, &request.payload).unwrap(),
                        domain_json::decode(
                            &descriptor.request_type,
                            &payload(&descriptor.request_type, expected.clone()).payload
                        )
                        .unwrap()
                    );
                    let outcome = match &response {
                        Ok(result) => v5::result::Outcome::Success(payload(
                            &descriptor.result_type,
                            result.clone(),
                        )),
                        Err(result) => v5::result::Outcome::Error(payload(
                            "ycoding.v5.InvalidRequestError",
                            result.clone(),
                        )),
                    };
                    let body = v5::frame::Body::Result(v5::Result {
                        request_id: request.request_id,
                        operation_id: request.operation_id,
                        settlement: descriptor.settlement,
                        outcome: Some(outcome),
                    });
                    let reserved = v5::Frame {
                        revision: limits::REVISION as u32,
                        connection_epoch: Some(EPOCH.into()),
                        ledger: Some(v5::LedgerClass::Normal as i32),
                        delivery_ordinal: Some(u64::MAX),
                        tiny_consumed_through: Some(u64::MAX),
                        body: Some(body.clone()),
                    }
                    .encoded_len() as u64;
                    machine.enqueue(body, reserved, 0).unwrap();
                    complete = true;
                } else {
                    assert!(!matches!(decision, Decision::Closed(_)), "{decision:?}");
                }
            }
            while let Some(prepared) = machine.prepare_handoff(0) {
                let frame = prepared.frame().clone();
                let bytes = frame.encode_to_vec();
                assert!(matches!(
                    machine
                        .handoff(prepared, bytes.len() as u64, 0)
                        .unwrap()
                        .as_slice(),
                    [Decision::Send(_)]
                ));
                assert!(socket.send(bytes));
            }
            if complete {
                let _ = finished.await;
                break;
            }
        }
        health_task.await.unwrap();
    }
}

async fn run(
    args: &[&str],
    expected_name: &str,
    expected: Value,
    response: Result<Value, Value>,
    server_first: bool,
) -> std::process::Output {
    run_command(
        "api",
        args,
        expected_name,
        expected,
        response,
        server_first,
        None,
    )
    .await
}

async fn run_command(
    subcommand: &str,
    args: &[&str],
    expected_name: &str,
    expected: Value,
    response: Result<Value, Value>,
    server_first: bool,
    stdin: Option<std::fs::File>,
) -> std::process::Output {
    let runtime = FakeRuntime::bind().await;
    let address = runtime.address();
    let (done, finished) = oneshot::channel();
    let command = async {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ycoding-tui"));
        command
            .env_remove("YCODING_PASSWORD")
            .env_remove("YCODING_SERVER_PASSWORD");
        if server_first {
            command
                .arg("--server")
                .arg(format!("http://{address}"))
                .arg(subcommand);
        } else {
            command
                .arg(subcommand)
                .arg("--server")
                .arg(format!("http://{address}"));
        }
        command
            .stdin(stdin.map_or_else(std::process::Stdio::null, std::process::Stdio::from))
            .unwrap()
            .stdout(std::process::Stdio::piped())
            .unwrap()
            .stderr(std::process::Stdio::piped())
            .unwrap();
        let output = timeout(Duration::from_secs(20), command.args(args).output())
            .await
            .unwrap()
            .unwrap();
        let _ = done.send(());
        output
    };
    let ((), output) = futures_util::join!(
        runtime.answer(expected_name, expected, response, finished, None),
        command
    );
    output
}

#[compio::test]
async fn explicit_loopback_only_uses_a_matching_private_registration() {
    use std::os::unix::fs::PermissionsExt;
    let install = Install::new("0.3.0");
    write_executable(
        &install.dir().join("ycoding-runtime"),
        r#"#!/bin/sh
test "$*" = --paths || exit 1
printf '{"state":"%s","serviceFilename":"service.json"}' "$UPDATE_FIXTURE_STATE"
"#,
    );
    let path = install.root.join("state/service.json");
    for (case, expected) in [
        ("wrong-port", None),
        ("symlink", None),
        ("wildcard", None),
        ("public", None),
        ("override", Some("Basic eWNvZGluZzpvdmVycmlkZQ==")),
        ("match", Some("Basic eWNvZGluZzpzeW50aGV0aWM=")),
    ] {
        let runtime = FakeRuntime::bind().await;
        let address = runtime.address();
        let mut registered = address;
        if case == "wrong-port" {
            registered.set_port(1);
        }
        if case == "wildcard" {
            registered.set_ip(std::net::Ipv4Addr::UNSPECIFIED.into());
        }
        install.register(registered);
        let mode = if case == "public" { 0o644 } else { 0o600 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        if case == "symlink" {
            let other = path.with_extension("other");
            std::fs::rename(&path, &other).unwrap();
            std::os::unix::fs::symlink(other, &path).unwrap();
        }
        let mut command = install.command(
            &install.dir().join("ycoding"),
            &[
                "--server",
                &format!("http://{address}"),
                "api",
                "session.list",
            ],
        );
        if case == "override" {
            command.env("YCODING_PASSWORD", "override");
        }
        let (done, finished) = oneshot::channel();
        let run = async move {
            let output = compio::runtime::spawn_blocking(move || command.output().unwrap())
                .await
                .unwrap();
            let _ = done.send(());
            output
        };
        let reply = runtime.answer(
            "session.list",
            json!({"query":{}}),
            Ok(json!({"data":{"data":[],"cursor":{}}})),
            finished,
            expected,
        );
        let ((), output) = timeout(
            Duration::from_secs(20),
            futures_util::future::join(reply, run),
        )
        .await
        .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(
            output.status.success(),
            "{case}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            json!({"data":[],"cursor":{}})
        );
    }
}

#[compio::test]
async fn explicit_loopback_discovers_channels_rejects_stale_and_mismatched_and_blocks_remote_leaks()
{
    use std::os::unix::fs::PermissionsExt;
    let install = Install::new("0.3.0");
    write_executable(
        &install.dir().join("ycoding-runtime"),
        r#"#!/bin/sh
test "$*" = --paths || exit 1
printf '{"state":"%s","serviceFilename":"service.json"}' "$UPDATE_FIXTURE_STATE"
"#,
    );
    let state_dir = install.root.join("state");
    let write_reg = |dir: &std::path::Path,
                     name: &str,
                     address: std::net::SocketAddr,
                     pid: u32,
                     password: &str| {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(
            &path,
            json!({
                "id": SOURCE,
                "pid": pid,
                "version": "fixture",
                "url": format!("http://{address}"),
                "password": password,
            })
            .to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    };

    for (name, password, expected_auth) in [
        (
            "service-local.json",
            "local-pass",
            Some("Basic eWNvZGluZzpsb2NhbC1wYXNz"),
        ),
        (
            "service-0123456789abcdef0123456789abcdef01234567.json",
            "channel-pass",
            Some("Basic eWNvZGluZzpjaGFubmVsLXBhc3M="),
        ),
    ] {
        let runtime = FakeRuntime::bind().await;
        let address = runtime.address();
        let reg = write_reg(&state_dir, name, address, 1, password);
        let lock = std::fs::File::create(state_dir.join(format!("{name}.lock"))).unwrap();
        lock.lock().unwrap();
        let mut command = install.command(
            &install.dir().join("ycoding"),
            &[
                "--server",
                &format!("http://{address}"),
                "api",
                "session.list",
            ],
        );
        let (done, finished) = oneshot::channel();
        let run = async move {
            let output = compio::runtime::spawn_blocking(move || command.output().unwrap())
                .await
                .unwrap();
            let _ = done.send(());
            output
        };
        let reply = runtime.answer(
            "session.list",
            json!({"query":{}}),
            Ok(json!({"data":{"data":[],"cursor":{}}})),
            finished,
            expected_auth,
        );
        let ((), output) = timeout(
            Duration::from_secs(20),
            futures_util::future::join(reply, run),
        )
        .await
        .unwrap();
        lock.unlock().unwrap();
        drop(lock);
        std::fs::remove_file(state_dir.join(format!("{name}.lock"))).unwrap();
        std::fs::remove_file(&reg).unwrap();
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    {
        let runtime = FakeRuntime::bind().await;
        let address = runtime.address();
        let reg = write_reg(&state_dir, "service.json", address, 1, "must-not-leak");
        let lock_path = state_dir.join("service.json.lock");
        let _lock = std::fs::File::create(&lock_path).unwrap();
        let mut command = install.command(
            &install.dir().join("ycoding"),
            &[
                "--server",
                &format!("http://{address}"),
                "api",
                "session.list",
            ],
        );
        let (done, finished) = oneshot::channel();
        let run = async move {
            let output = compio::runtime::spawn_blocking(move || command.output().unwrap())
                .await
                .unwrap();
            let _ = done.send(());
            output
        };
        let reply = runtime.answer(
            "session.list",
            json!({"query":{}}),
            Ok(json!({"data":{"data":[],"cursor":{}}})),
            finished,
            None,
        );
        let ((), output) = timeout(
            Duration::from_secs(20),
            futures_util::future::join(reply, run),
        )
        .await
        .unwrap();
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::remove_file(&reg).unwrap();
        assert!(
            output.status.success(),
            "stale-lock: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let reg = write_reg(&state_dir, "service.json", address, 1, "must-not-leak");
        let lock_path = state_dir.join("service.json.lock");
        let lock = std::fs::File::create(&lock_path).unwrap();
        lock.lock().unwrap();
        let probe = compio::runtime::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
            let count = res.unwrap();
            let request = String::from_utf8_lossy(&buffer[..count]);
            assert!(request.starts_with("GET /api/health "), "{request}");
            assert!(
                !request.to_ascii_lowercase().contains("\r\nauthorization:"),
                "localhost leaked registration credential: {request}"
            );
            stream
                .write_all(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .0
                .unwrap();
        });
        let mut command = install.command(
            &install.dir().join("ycoding"),
            &[
                "--server",
                &format!("http://localhost:{}", address.port()),
                "api",
                "session.list",
            ],
        );
        let output = timeout(
            Duration::from_secs(20),
            compio::runtime::spawn_blocking(move || command.output().unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        probe.await.unwrap();
        lock.unlock().unwrap();
        drop(lock);
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::remove_file(&reg).unwrap();
        assert!(
            !output.status.success(),
            "localhost without password should fail with 401"
        );
    }

    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let reg = write_reg(&state_dir, "service.json", address, 999_999, "synthetic");
        let lock_path = state_dir.join("service.json.lock");
        let lock = std::fs::File::create(&lock_path).unwrap();
        lock.lock().unwrap();
        let health = compio::runtime::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
            let count = res.unwrap();
            assert!(String::from_utf8_lossy(&buffer[..count]).starts_with("GET /api/health "));
            let body = json!({
                "healthy": true,
                "version": "fixture",
                "pid": 1,
                "sourceEpoch": SOURCE,
                "moq": {
                    "port": 4433,
                    "certificateSha256": ["00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"]
                }
            })
            .to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(reply).await.0.unwrap();
        });
        let mut command = install.command(
            &install.dir().join("ycoding"),
            &[
                "--server",
                &format!("http://{address}"),
                "api",
                "session.list",
            ],
        );
        let output = timeout(
            Duration::from_secs(20),
            compio::runtime::spawn_blocking(move || command.output().unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        health.await.unwrap();
        lock.unlock().unwrap();
        drop(lock);
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::remove_file(&reg).unwrap();
        assert!(
            !output.status.success(),
            "mismatched PID should fail: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("identity") || stderr.contains("match"),
            "unexpected error for mismatched target: {stderr}"
        );
    }

    {
        let runtime = FakeRuntime::bind().await;
        let address = runtime.address();
        let xdg_state = install.root.join("xdg/state/ycoding");
        let reg = write_reg(
            &xdg_state,
            "service-local.json",
            address,
            1,
            "fallback-pass",
        );
        let lock_path = xdg_state.join("service-local.json.lock");
        let lock = std::fs::File::create(&lock_path).unwrap();
        lock.lock().unwrap();
        let solo_dir = install.root.join("solo-bin");
        std::fs::create_dir_all(&solo_dir).unwrap();
        let solo_tui = solo_dir.join("ycoding");
        std::fs::copy(env!("CARGO_BIN_EXE_ycoding-tui"), &solo_tui).unwrap();
        let mut command = install.command(
            &solo_tui,
            &[
                "--server",
                &format!("http://{address}"),
                "api",
                "session.list",
            ],
        );
        let (done, finished) = oneshot::channel();
        let run = async move {
            let output = compio::runtime::spawn_blocking(move || command.output().unwrap())
                .await
                .unwrap();
            let _ = done.send(());
            output
        };
        let reply = runtime.answer(
            "session.list",
            json!({"query":{}}),
            Ok(json!({"data":{"data":[],"cursor":{}}})),
            finished,
            Some("Basic eWNvZGluZzpmYWxsYmFjay1wYXNz"),
        );
        let ((), output) = timeout(
            Duration::from_secs(20),
            futures_util::future::join(reply, run),
        )
        .await
        .unwrap();
        lock.unlock().unwrap();
        drop(lock);
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::remove_file(&reg).unwrap();
        assert!(
            output.status.success(),
            "solo fallback: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[compio::test]
async fn project_home_reads_a_paused_project_and_an_unchanged_revision_over_moq() {
    for changed in [true, false] {
        let mut args = vec!["coordination.continuity", "--param", "groupID=cgrp_demo"];
        let mut expected = json!({"params":{"groupID":"cgrp_demo"}});
        if !changed {
            args.extend(["--param", "sinceRevision=rev_123"]);
            expected["params"]["sinceRevision"] = json!("rev_123");
        }
        let response = json!({"data":{
            "groupID":"cgrp_demo", "masterSessionID":"ses_master", "groupRevision":4,
            "active":false, "revision":"rev_123", "truncated":false, "changed":changed,
            "outcomes":[], "workers":[], "decisions":[]
        }});
        let output = run(
            &args,
            "coordination.continuity",
            expected,
            Ok(response.clone()),
            false,
        )
        .await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            response
        );
    }
}

#[compio::test]
async fn executable_named_calls_use_moq_and_preserve_goal_refusal() {
    let list = run(
        &[
            "session.list",
            "--param",
            "limit=1",
            "--param",
            "parentID=null",
            "--param",
            "pinned=false",
        ],
        "session.list",
        json!({"query":{"limit":1,"parentID":null,"pinned":false}}),
        Ok(json!({"data":{"data":[],"cursor":{}}})),
        false,
    )
    .await;
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&list.stdout).unwrap(),
        json!({"data":[],"cursor":{}})
    );
    let rejected = run(
        &[
            "session.autonomy.set",
            "--param",
            "sessionID=ses_fixture",
            "-d",
            "{\"goal\":true}",
        ],
        "session.autonomy.set",
        json!({"params":{"sessionID":"ses_fixture"},"payload":{"goal":true}}),
        Err(json!({"_tag":"InvalidRequestError","message":"No retained goal to resume."})),
        true,
    )
    .await;
    assert_eq!(rejected.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&rejected.stdout).unwrap(),
        json!({"_tag":"InvalidRequestError","message":"No retained goal to resume."})
    );
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("ycoding: API request failed: InvalidRequestError")
    );
}

#[compio::test]
async fn remote_enroll_reads_the_code_from_stdin_and_status_reports_the_device() {
    let directory = std::env::temp_dir().join(format!("ycoding-remote-cli-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let code = directory.join("code");
    std::fs::write(&code, "abcd-efgh-jklm-npqr-stuv\n").unwrap();
    let device = json!({"deviceID":"dev_fixture","name":"Laptop","relayOrigin":"https://ycoding.althenia.app","enrolledAt":1,"credentialState":"not_authenticated"});
    let enrolled = run_command(
        "remote",
        &["enroll", "enr_Nkbs3X0dZqZT6Zvj", "--relay", "https://ycoding.althenia.app", "--name", "Laptop"],
        "remote.enroll",
        json!({"payload":{"relayOrigin":"https://ycoding.althenia.app","enrollmentID":"enr_Nkbs3X0dZqZT6Zvj","code":"ABCD-EFGH-JKLM-NPQR-STUV","name":"Laptop"}}),
        Ok(json!({"data":device})),
        false,
        Some(std::fs::File::open(&code).unwrap()),
    )
    .await;
    std::fs::remove_dir_all(&directory).unwrap();
    assert!(
        enrolled.status.success(),
        "{}",
        String::from_utf8_lossy(&enrolled.stderr)
    );
    let stdout = String::from_utf8_lossy(&enrolled.stdout);
    assert!(
        stdout.contains("Enrolled Laptop (dev_fixture) with https://ycoding.althenia.app."),
        "{stdout}"
    );
    assert!(
        !stdout.contains("ABCD") && !String::from_utf8_lossy(&enrolled.stderr).contains("ABCD")
    );

    let status = run_command(
        "remote",
        &["status"],
        "remote.get",
        json!({}),
        Ok(json!({"data":{"state":"connecting","message":"Authenticating","device":device}})),
        true,
        None,
    )
    .await;
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let stdout = String::from_utf8_lossy(&status.stdout);
    for expected in [
        "Device: Laptop (dev_fixture)",
        "Relay: https://ycoding.althenia.app",
        "Credential: not authenticated",
        "Remote connection: connecting (Authenticating)",
    ] {
        assert!(stdout.contains(expected), "{stdout}");
    }

    let refused = run_command(
        "remote",
        &["sessions"],
        "session.list",
        json!({"query":{"parentID":null,"limit":100,"order":"desc"}}),
        Err(json!({"_tag":"InvalidRequestError","message":"Session list is unavailable"})),
        false,
        None,
    )
    .await;
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("ycoding: Session list is unavailable")
    );
}

const PINNED_SIGNER: &str = "f1e7c84dcbf980e9bfd3aa046f56111796a7d363";
const RELEASE_LIST: &str = "https://api.github.com/repos/Althenia/ycoding/releases?per_page=20";
const EXTENSION_FILES: [&str; 14] = [
    "icons/active-16.png",
    "icons/active-32.png",
    "icons/idle-128.png",
    "icons/idle-16.png",
    "icons/idle-32.png",
    "icons/idle-48.png",
    "manifest.json",
    "panel.css",
    "panel.html",
    "panel.js",
    "popup.css",
    "popup.html",
    "popup.js",
    "service-worker.js",
];
const FIXTURE_PROGRAM: &str = r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int argc, char **argv) {
  const char *log = getenv("UPDATE_FIXTURE_LOG");
  FILE *file = log ? fopen(log, "a") : NULL;
  if (file) {
    fputs(ROLE, file);
    for (int i = 1; i < argc; i++) fprintf(file, " %s", argv[i]);
    fputc('\n', file);
    fclose(file);
  }
  if (argc == 2 && strcmp(argv[1], "--version") == 0) { printf("%s %s\n", ROLE, VERSION); return 0; }
  if (argc == 2 && strcmp(argv[1], "--paths") == 0) {
    const char *state = getenv("UPDATE_FIXTURE_STATE");
    if (!state) return 4;
    printf("{\"state\":\"%s\",\"serviceFilename\":\"service.json\"}\n", state);
    return 0;
  }
  if (argc == 3 && strcmp(argv[1], "service") == 0 && strcmp(argv[2], "restart") == 0) {
    puts("Managed runtime restarted (PID 4242)");
    return 0;
  }
  return 3;
}
"#;
const FAKE_CURL: &str = r#"#!/bin/sh
set -eu
output=
url=
proto=false
proto_redir=false
status=false
bounded=false
if [ "$1" = --disable ]; then
  bounded=true
  shift
fi
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) output=$2; shift 2 ;;
    -w) [ "$2" = '%{http_code}' ] || exit 46; status=true; shift 2 ;;
    --proto) [ "$2" = '=https' ] || exit 43; proto=true; shift 2 ;;
    --proto-redir) [ "$2" = '=https' ] || exit 44; proto_redir=true; shift 2 ;;
    --max-redirs) [ "$2" = 0 ] || exit 50; redirects=false; shift 2 ;;
    --max-time) [ "$2" = 6 ] || exit 51; timeout=true; shift 2 ;;
    --max-filesize) size=$2; shift 2 ;;
    -fsS | -fsSL) shift ;;
    -*) exit 47 ;;
    *) [ -z "$url" ] || exit 48; url=$1; shift ;;
  esac
done
[ "$proto" = true ] && [ "$proto_redir" = true ] && [ -n "$output" ] || exit 45
printf '%s\n' "$url" >> "$FIXTURE/requests"
case "$url" in
  'https://api.github.com/repos/Althenia/ycoding/releases?per_page=20')
    [ "$status" = true ] || exit 49
    [ "$bounded" = true ] && [ "$redirects" = false ] && [ "$timeout" = true ] && [ "$size" = 2097152 ] || exit 52
    cp "$FIXTURE/releases" "$output"
    printf 200 ;;
  https://github.com/Althenia/ycoding/releases/download/v*/*)
    name=${url#https://github.com/Althenia/ycoding/releases/download/}
    [ "$status" = false ] && [ -f "$FIXTURE/assets/$name" ] || exit 22
    cp "$FIXTURE/assets/$name" "$output" ;;
  *)
    printf 'unexpected URL: %s\n' "$url" >&2
    exit 42 ;;
esac
"#;

fn sha256(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn write_executable(path: &std::path::Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn succeed(command: &mut std::process::Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The pinned release identity signs fixtures through `script/macos-signing.sh`, exactly as a
/// release does; without it the archive cannot pass the installer's designated requirement.
fn pinned_signing() -> bool {
    if !cfg!(target_os = "macos")
        || std::env::var_os("YCODING_TEST_WITHOUT_SIGNING_IDENTITIES")
            .is_some_and(|value| value == "1")
    {
        eprintln!("skipped: the pinned macOS signing identity is not available");
        return false;
    }
    let identities = std::process::Command::new("/usr/bin/security")
        .args(["find-identity", "-p", "codesigning"])
        .output()
        .unwrap();
    let available = String::from_utf8_lossy(&identities.stdout)
        .to_lowercase()
        .contains(PINNED_SIGNER);
    if !available {
        eprintln!("skipped: the pinned macOS signing identity is not available");
    }
    available
}

fn sign(component: &str, path: &std::path::Path) {
    succeed(
        std::process::Command::new("/bin/sh")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../script/macos-signing.sh"
            ))
            .args(["sign", component])
            .arg(path),
    );
}

enum Payload {
    Unsigned,
    Signed,
}

/// An installer-managed `$HOME/.ycoding/bin` holding this build as `ycoding`, plus the fake
/// GitHub release boundary (`curl`) and platform (`uname`) on `PATH`.
struct Install {
    root: std::path::PathBuf,
}

impl Drop for Install {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Install {
    fn new(installed: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "ycoding-update-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root)
            .unwrap_or_else(|error| panic!("{} is not a fresh root: {error}", root.display()));
        let install = Self { root };
        for directory in [
            "home/.ycoding/bin",
            "bin",
            "fixture/assets",
            "state",
            "tmp",
            "xdg",
        ] {
            std::fs::create_dir_all(install.root.join(directory)).unwrap();
        }
        let binary = install.dir().join("ycoding");
        std::fs::copy(env!("CARGO_BIN_EXE_ycoding-tui"), &binary).unwrap();
        let runtime = "#!/bin/sh\nexit 0\n";
        write_executable(&install.dir().join("ycoding-runtime"), runtime);
        std::fs::write(
            install.dir().join(".ycoding-native-release"),
            format!(
                "{installed} {} {}\n",
                sha256(&std::fs::read(&binary).unwrap()),
                sha256(runtime.as_bytes())
            ),
        )
        .unwrap();
        write_executable(&install.root.join("bin/curl"), FAKE_CURL);
        write_executable(
            &install.root.join("bin/uname"),
            "#!/bin/sh\ncase \"$1\" in\n  -s) echo Darwin ;;\n  -m) echo arm64 ;;\n  *) exit 1 ;;\nesac\n",
        );
        install.releases(&[]);
        install
    }

    fn dir(&self) -> std::path::PathBuf {
        self.root.join("home/.ycoding/bin")
    }

    fn fixture(&self) -> std::path::PathBuf {
        self.root.join("fixture")
    }

    fn releases(&self, releases: &[(&str, bool, bool)]) {
        let list: Vec<_> = releases
            .iter()
            .map(|(tag, draft, prerelease)| json!({"tag_name": tag, "draft": draft, "prerelease": prerelease, "body": "notes"}))
            .collect();
        std::fs::write(
            self.fixture().join("releases"),
            Value::from(list).to_string(),
        )
        .unwrap();
    }

    fn requests(&self) -> Vec<String> {
        std::fs::read_to_string(self.fixture().join("requests"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.fixture().join("log")).unwrap_or_default()
    }

    /// Every path below the install directory with the digest of each file.
    fn assert_no_recorded_install(&self) {
        assert_ne!(
            ycoding_schema::update_record::Record::read(&self.dir())
                .and_then(|record| record.result),
            Some(ycoding_schema::update_record::Outcome::Installed)
        );
    }
    fn snapshot(&self) -> std::collections::BTreeMap<String, String> {
        Self::snapshot_of(&self.dir())
    }

    fn snapshot_of(directory: &std::path::Path) -> std::collections::BTreeMap<String, String> {
        fn walk(
            base: &std::path::Path,
            directory: &std::path::Path,
            out: &mut std::collections::BTreeMap<String, String>,
        ) {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(base).unwrap().display().to_string();
                if name == ycoding_schema::update_record::FILE
                    || name == ycoding_schema::update_record::LOCK_FILE
                {
                    continue;
                }
                if path.is_dir() {
                    out.insert(name, "directory".into());
                    walk(base, &path, out);
                } else {
                    out.insert(name, sha256(&std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(directory, directory, &mut out);
        out
    }

    fn move_to_legacy_directory(&self) -> std::path::PathBuf {
        let legacy = self.root.join("home/.local/bin");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::rename(self.dir(), &legacy).unwrap();
        legacy
    }

    fn receipt(&self) -> String {
        std::fs::read_to_string(self.dir().join(".ycoding-native-release")).unwrap()
    }

    /// Publishes a darwin-arm64 release archive and its checksum manifest; `edit` changes the
    /// staged archive tree before it is packed.
    fn publish(&self, version: &str, payload: Payload, edit: impl FnOnce(&std::path::Path)) {
        let stage = self.fixture().join(format!("stage-{version}"));
        let app = stage.join("YCoding Interaction.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).unwrap();
        std::fs::create_dir_all(app.join("Resources")).unwrap();
        std::fs::write(app.join("Info.plist"), "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>ycoding-interaction</string><key>CFBundleIdentifier</key><string>app.ycoding.interaction</string><key>CFBundleDisplayName</key><string>YCoding Interaction</string><key>CFBundleIconFile</key><string>YCoding.icns</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>1</string></dict></plist>").unwrap();
        std::fs::write(app.join("Resources/YCoding.icns"), "fixture icon\n").unwrap();
        for file in EXTENSION_FILES {
            let path = stage.join("ycoding-chrome-extension").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("fixture {file}\n")).unwrap();
        }
        let programs = [
            ("ycoding-native", "ycoding", "cli"),
            ("ycoding-runtime", "ycoding-runtime", "runtime"),
            ("ycoding-chrome-host", "ycoding-chrome-host", "chrome-host"),
        ];
        match payload {
            Payload::Unsigned => {
                for (file, role, _) in programs {
                    write_executable(&stage.join(file), &format!("#!/bin/sh\necho {role}\n"));
                }
                write_executable(&app.join("MacOS/ycoding-interaction"), "#!/bin/sh\n");
                std::fs::create_dir_all(app.join("_CodeSignature")).unwrap();
                std::fs::write(app.join("_CodeSignature/CodeResources"), "unsigned\n").unwrap();
            }
            Payload::Signed => {
                let source = stage.join("fixture.c");
                std::fs::write(&source, FIXTURE_PROGRAM).unwrap();
                for (file, role, component) in programs {
                    succeed(
                        std::process::Command::new("cc")
                            .arg(format!("-DROLE=\"{role}\""))
                            .arg(format!("-DVERSION=\"{version}\""))
                            .arg("-o")
                            .arg(stage.join(file))
                            .arg(&source),
                    );
                    sign(component, &stage.join(file));
                }
                std::fs::remove_file(source).unwrap();
                std::fs::copy("/usr/bin/true", app.join("MacOS/ycoding-interaction")).unwrap();
                sign("interaction", &stage.join("YCoding Interaction.app"));
            }
        }
        edit(&stage);
        let release = self.fixture().join(format!("assets/v{version}"));
        std::fs::create_dir_all(&release).unwrap();
        let asset = format!("ycoding-{version}-darwin-arm64.tar.gz");
        let mut entries: Vec<_> = std::fs::read_dir(&stage)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        entries.sort();
        succeed(
            std::process::Command::new("tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-czf")
                .arg(release.join(&asset))
                .arg("-C")
                .arg(&stage)
                .args(entries),
        );
        let digest = sha256(&std::fs::read(release.join(&asset)).unwrap());
        std::fs::write(
            release.join(format!("ycoding-{version}-checksums.txt")),
            format!("{digest}  {asset}\n"),
        )
        .unwrap();
    }

    fn desktop(&self) -> std::path::PathBuf {
        self.root.join("Applications/YCoding Desktop.app")
    }

    fn desktop_version(&self) -> String {
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "YCodingReleaseVersion", "raw", "-o", "-"])
            .arg(self.desktop().join("Contents/Info.plist"))
            .output()
            .unwrap();
        assert!(output.status.success());
        text(&output.stdout).trim().to_owned()
    }

    fn install_desktop(&self, version: &str) {
        let runtime = self.root.join("tmp/desktop-runtime");
        std::fs::copy("/usr/bin/true", &runtime).unwrap();
        sign("runtime", &runtime);
        std::fs::create_dir_all(self.desktop().parent().unwrap()).unwrap();
        build_desktop(&self.desktop(), version, &runtime);
    }

    /// Adds the signed Desktop archive of a release published by `publish`, carrying the same
    /// runtime as the terminal archive, to the release's checksum manifest.
    fn publish_desktop(&self, version: &str) {
        let parent = self.fixture().join(format!("desktop-{version}"));
        std::fs::create_dir_all(&parent).unwrap();
        build_desktop(
            &parent.join("YCoding Desktop.app"),
            version,
            &self
                .fixture()
                .join(format!("stage-{version}/ycoding-runtime")),
        );
        let release = self.fixture().join(format!("assets/v{version}"));
        let zip = format!("YCoding-Desktop-v{version}-darwin-arm64.zip");
        succeed(
            std::process::Command::new("/usr/bin/zip")
                .current_dir(&parent)
                .args(["-qry"])
                .arg(release.join(&zip))
                .arg("YCoding Desktop.app"),
        );
        let checksums = release.join(format!("ycoding-{version}-checksums.txt"));
        let mut manifest = std::fs::read_to_string(&checksums).unwrap();
        manifest.push_str(&format!(
            "{}  {zip}\n",
            sha256(&std::fs::read(release.join(&zip)).unwrap())
        ));
        std::fs::write(checksums, manifest).unwrap();
    }

    fn register(&self, address: std::net::SocketAddr) {
        std::fs::write(
            self.root.join("state/service.json"),
            json!({"id": SOURCE, "pid": 1, "version": "fixture", "url": format!("http://{address}"), "password": "synthetic"}).to_string(),
        )
        .unwrap();
    }

    fn command(&self, executable: &std::path::Path, args: &[&str]) -> std::process::Command {
        let mut command = std::process::Command::new(executable);
        command
            .args(args)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("TMPDIR", self.root.join("tmp"))
            .env("SHELL", "/bin/zsh")
            .env("XDG_CONFIG_HOME", self.root.join("xdg/config"))
            .env("XDG_DATA_HOME", self.root.join("xdg/data"))
            .env("XDG_STATE_HOME", self.root.join("xdg/state"))
            .env("XDG_CACHE_HOME", self.root.join("xdg/cache"))
            .env("FIXTURE", self.fixture())
            .env("UPDATE_FIXTURE_LOG", self.fixture().join("log"))
            .env("UPDATE_FIXTURE_STATE", self.root.join("state"))
            .env("YCODING_DESKTOP_APP", self.desktop())
            .stdin(std::process::Stdio::null());
        command
    }

    fn update(&self, args: &[&str]) -> std::process::Output {
        let mut arguments = vec!["update"];
        arguments.extend_from_slice(args);
        self.command(&self.dir().join("ycoding"), &arguments)
            .output()
            .unwrap()
    }

    async fn update_against(&self, args: &[&str], running: &[&str]) -> std::process::Output {
        let runtime = FakeRuntime::bind().await;
        self.register(runtime.address());
        let (done, finished) = oneshot::channel();
        let mut arguments = vec!["update"];
        arguments.extend_from_slice(args);
        let executable = self.dir().join("ycoding");
        let executable = if executable.exists() {
            executable
        } else {
            self.root.join("home/.local/bin/ycoding")
        };
        let mut command = self.command(&executable, &arguments);
        let update = async move {
            let output = compio::runtime::spawn_blocking(move || command.output().unwrap())
                .await
                .unwrap();
            let _ = done.send(());
            output
        };
        let ((), output) = timeout(
            Duration::from_secs(120),
            futures_util::future::join(
                runtime.answer(
                    "session.outstanding",
                    json!({"query":{}}),
                    Ok(json!({"data":[],"running":running,"failed":[],"lost":[]})),
                    finished,
                    Some("Basic eWNvZGluZzpzeW50aGV0aWM="),
                ),
                update,
            ),
        )
        .await
        .expect("update finished");
        output
    }
}

/// A signed Desktop bundle with the release layout `script/build-desktop-release.sh` produces.
fn build_desktop(app: &std::path::Path, version: &str, runtime: &std::path::Path) {
    let core = version.split(['-', '+']).next().unwrap();
    let contents = app.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::create_dir_all(contents.join("Resources/backend")).unwrap();
    std::fs::write(
        contents.join("Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>app.ycoding.desktop</string><key>CFBundleExecutable</key><string>ycoding-desktop</string><key>CFBundleIconFile</key><string>AppIcon.icns</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>{core}</string><key>CFBundleShortVersionString</key><string>{core}</string><key>YCodingReleaseVersion</key><string>{version}</string></dict></plist>"
        ),
    )
    .unwrap();
    std::fs::copy("/usr/bin/true", contents.join("MacOS/ycoding-desktop")).unwrap();
    std::fs::write(contents.join("Resources/AppIcon.icns"), "fixture icon\n").unwrap();
    let backend = contents.join("Resources/backend/ycoding-runtime");
    std::fs::copy(runtime, &backend).unwrap();
    std::fs::write(
        contents.join("Resources/backend-manifest.json"),
        json!({"version": version, "files": {"backend/ycoding-runtime": sha256(&std::fs::read(&backend).unwrap())}}).to_string(),
    )
    .unwrap();
    sign("desktop", app);
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn asset_requests(version: &str) -> [String; 2] {
    let base = format!("https://github.com/Althenia/ycoding/releases/download/v{version}");
    [
        format!("{base}/ycoding-{version}-checksums.txt"),
        format!("{base}/ycoding-{version}-darwin-arm64.tar.gz"),
    ]
}

#[compio::test]
async fn update_migrates_verified_legacy_install_and_restarts_from_new_directory() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.15.2");
    let legacy = install.root.join("home/.local/bin");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::rename(install.dir(), &legacy).unwrap();
    std::fs::write(legacy.join("unrelated"), "keep").unwrap();
    install.releases(&[("v0.15.2", false, false)]);
    install.publish("0.15.2", Payload::Signed, |_| {});
    let output = install.update_against(&[], &[]).await;
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("Migrating ycoding 0.15.2"));
    assert!(install.dir().join("ycoding").is_file());
    assert!(install.dir().join(".ycoding-native-release").is_file());
    assert!(!legacy.join("ycoding").exists());
    assert!(!legacy.join(".ycoding-native-release").exists());
    assert_eq!(
        std::fs::read_to_string(legacy.join("unrelated")).unwrap(),
        "keep"
    );
    assert!(install.log().contains("ycoding service restart\n"));
}

#[cfg(target_os = "macos")]
#[test]
fn update_same_version_warns_instead_of_registering_an_unverified_host() {
    let install = Install::new("0.2.2");
    let chrome = install
        .root
        .join("home/Library/Application Support/Google/Chrome");
    std::fs::create_dir_all(&chrome).unwrap();
    write_executable(
        &install.dir().join("ycoding-chrome-host"),
        "#!/bin/sh\nexit 17\n",
    );
    let before = install.snapshot();
    let output = install.update(&["--version", "0.2.2"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("Cannot verify ycoding-chrome-host"));
    assert!(!chrome.join("NativeMessagingHosts").exists());
    assert!(install.requests().is_empty());
    assert_eq!(install.snapshot(), before);
    install.assert_no_recorded_install();
    assert_eq!(install.log(), "");
}

#[test]
fn update_same_version_repairs_missing_chrome_registration_without_reinstalling() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.2.2");
    install.releases(&[("v0.2.2", false, false)]);
    let host = install.dir().join("ycoding-chrome-host");
    std::fs::copy("/usr/bin/true", &host).unwrap();
    sign("chrome-host", &host);
    let chrome = install
        .root
        .join("home/Library/Application Support/Google/Chrome");
    std::fs::create_dir_all(&chrome).unwrap();
    let before = install.snapshot();
    let output = install.update(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let manifest = chrome.join("NativeMessagingHosts/com.ycoding.extension.json");
    assert!(manifest.is_file(), "{}", text(&output.stderr));
    let registration: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    assert_eq!(registration["path"], json!(host));
    assert_eq!(install.requests(), [RELEASE_LIST]);
    assert_eq!(install.snapshot(), before);
    install.assert_no_recorded_install();
    assert_eq!(install.log(), "");
}

#[test]
fn update_without_version_never_reinstalls_or_downgrades() {
    let install = Install::new("0.15.2");
    let before = install.snapshot();
    install.releases(&[
        ("v0.15.2", false, false),
        ("v0.16.0", true, false),
        ("v0.17.0", false, true),
        ("desktop-v0.18.0", false, false),
    ]);
    let current = install.update(&[]);
    assert!(current.status.success(), "{}", text(&current.stderr));
    assert_eq!(
        text(&current.stdout),
        "ycoding 0.15.2 is already up to date\n"
    );

    install.releases(&[("v0.15.1", false, false), ("v0.14.0", false, false)]);
    let older = install.update(&[]);
    assert!(older.status.success(), "{}", text(&older.stderr));
    assert_eq!(
        text(&older.stdout),
        "ycoding 0.15.2 is newer than the latest release 0.15.1; nothing to update\n"
    );
    assert_eq!(install.requests(), [RELEASE_LIST, RELEASE_LIST]);
    assert_eq!(install.snapshot(), before);
    install.assert_no_recorded_install();
}

#[test]
fn update_without_version_never_installs_an_older_release_from_either_install_directory() {
    for legacy in [false, true] {
        let install = Install::new("0.15.2");
        let directory = if legacy {
            install.move_to_legacy_directory()
        } else {
            install.dir()
        };
        let before = Install::snapshot_of(&directory);
        install.releases(&[("v0.15.1", false, false), ("v0.14.0", false, false)]);
        let output = install
            .command(&directory.join("ycoding"), &["update"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "legacy {legacy}: {}",
            text(&output.stderr)
        );
        assert_eq!(
            text(&output.stdout),
            "ycoding 0.15.2 is newer than the latest release 0.15.1; nothing to update\n",
            "legacy {legacy}"
        );
        assert_eq!(install.requests(), [RELEASE_LIST], "legacy {legacy}");
        assert_eq!(Install::snapshot_of(&directory), before, "legacy {legacy}");
        assert_eq!(install.dir().exists(), !legacy);
        assert_eq!(install.log(), "", "legacy {legacy}");
    }
}

#[compio::test]
async fn update_from_a_legacy_install_moves_forward_and_goes_back_only_when_asked() {
    if !pinned_signing() {
        return;
    }
    for (installed, selected, args) in [
        ("0.15.1", "0.15.2", &[][..]),
        ("0.15.2", "0.15.1", &["--version", "0.15.1"][..]),
    ] {
        let install = Install::new(installed);
        let legacy = install.move_to_legacy_directory();
        install.releases(&[("v0.15.2", false, false)]);
        install.publish(selected, Payload::Signed, |_| {});
        let output = install.update_against(args, &[]).await;
        assert!(output.status.success(), "{}", text(&output.stderr));
        let stdout = text(&output.stdout);
        assert!(
            stdout.starts_with(&format!(
                "Updating ycoding from {installed} to {selected}\n"
            )),
            "{stdout}"
        );
        assert!(install.receipt().starts_with(&format!("{selected} ")));
        assert!(!legacy.join("ycoding").exists());
    }
}

#[test]
fn update_rejects_a_bad_checksum_or_archive_inventory_before_touching_the_install() {
    for (case, error) in [
        (
            "checksum",
            "Checksum verification failed for ycoding-0.15.2-darwin-arm64.tar.gz",
        ),
        (
            "missing",
            "Release archive is missing required entries: ycoding-chrome-host",
        ),
        ("extra", "Release archive has unexpected entries"),
    ] {
        let install = Install::new("0.15.1");
        let before = install.snapshot();
        install.releases(&[("v0.15.2", false, false)]);
        install.publish("0.15.2", Payload::Unsigned, |stage| match case {
            "missing" => std::fs::remove_file(stage.join("ycoding-chrome-host")).unwrap(),
            "extra" => std::fs::write(stage.join("unexpected.txt"), "extra\n").unwrap(),
            _ => {}
        });
        if case == "checksum" {
            std::fs::write(
                install
                    .fixture()
                    .join("assets/v0.15.2/ycoding-0.15.2-checksums.txt"),
                format!("{}  ycoding-0.15.2-darwin-arm64.tar.gz\n", sha256(b"other")),
            )
            .unwrap();
        }
        let output = install.update(&[]);
        assert_eq!(output.status.code(), Some(1), "{case}");
        let stderr = text(&output.stderr);
        assert!(stderr.contains(error), "{case}: {stderr}");
        assert!(
            stderr.contains("ycoding update: installing 0.15.2 failed"),
            "{case}: {stderr}"
        );
        assert!(!text(&output.stdout).contains("Updated"), "{case}");
        let mut expected = vec![RELEASE_LIST.to_owned()];
        expected.extend(asset_requests("0.15.2"));
        assert_eq!(install.requests(), expected, "{case}");
        assert_eq!(install.snapshot(), before, "{case}");
        install.assert_no_recorded_install();
        assert_eq!(install.log(), "", "{case}");
    }
}

#[test]
fn update_refuses_unmanaged_executables_and_unverified_installations() {
    let install = Install::new("0.15.1");
    let elsewhere = install
        .command(
            std::path::Path::new(env!("CARGO_BIN_EXE_ycoding-tui")),
            &["update"],
        )
        .output()
        .unwrap();
    assert_eq!(elsewhere.status.code(), Some(1));
    let stderr = text(&elsewhere.stderr);
    assert!(stderr.contains("self-update is unavailable"), "{stderr}");
    assert!(stderr.contains(".ycoding/bin/ycoding"), "{stderr}");
    assert_eq!(install.requests(), Vec::<String>::new());

    write_executable(
        &install.dir().join("ycoding-runtime"),
        "#!/bin/sh\nexit 9\n",
    );
    let before = install.snapshot();
    install.releases(&[("v0.15.2", false, false)]);
    let unverified = install.update(&[]);
    assert_eq!(unverified.status.code(), Some(1));
    let stderr = text(&unverified.stderr);
    assert!(
        stderr.contains("no verified YCoding installation"),
        "{stderr}"
    );
    assert_eq!(install.requests(), [RELEASE_LIST]);
    assert_eq!(install.snapshot(), before);
    install.assert_no_recorded_install();
}

#[test]
fn update_installs_only_the_newest_stable_release_after_verifying_signatures() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.15.1");
    install.releases(&[
        ("v0.17.0-rc.1", false, true),
        ("v0.16.0", true, false),
        ("v0.15.2", false, false),
        ("v0.14.9", false, false),
    ]);
    install.publish("0.15.2", Payload::Signed, |_| {});
    let output = install.update(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("Updating ycoding from 0.15.1 to 0.15.2\n"),
        "{stdout}"
    );
    assert!(stdout.contains("Updated ycoding to 0.15.2\n"), "{stdout}");
    assert!(
        stdout.ends_with("No background server is running; nothing to restart\n"),
        "{stdout}"
    );
    let mut expected = vec![RELEASE_LIST.to_owned()];
    expected.extend(asset_requests("0.15.2"));
    assert_eq!(install.requests(), expected);
    assert!(install.receipt().starts_with("0.15.2 "));
    assert_eq!(
        std::fs::read(install.dir().join("ycoding")).unwrap(),
        std::fs::read(install.fixture().join("stage-0.15.2/ycoding-native")).unwrap()
    );
    assert_eq!(
        install.log(),
        "ycoding-runtime --version\nycoding-runtime --paths\nycoding-runtime config update --check\n"
    );
}

#[compio::test]
async fn update_to_an_explicit_older_release_restarts_an_idle_server() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.15.2");
    install.releases(&[("v0.15.2", false, false)]);
    install.publish("0.15.1", Payload::Signed, |_| {});
    let output = install.update_against(&["--version", "0.15.1"], &[]).await;
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("Updating ycoding from 0.15.2 to 0.15.1\n"),
        "{stdout}"
    );
    assert!(
        stdout.ends_with("Restarting the background server...\nManaged runtime restarted (PID 4242)\nRestarted the background server\n"),
        "{stdout}"
    );
    assert_eq!(install.requests(), asset_requests("0.15.1"));
    assert!(install.receipt().starts_with("0.15.1 "));
    assert_eq!(
        install.log(),
        "ycoding-runtime --version\nycoding-runtime --paths\nycoding service restart\nycoding-runtime config update --check\n"
    );
}

#[compio::test]
async fn update_leaves_a_busy_server_running_unless_forced() {
    if !pinned_signing() {
        return;
    }
    for force in [false, true] {
        let install = Install::new("0.15.1");
        install.releases(&[("v0.15.2", false, false)]);
        install.publish("0.15.2", Payload::Signed, |_| {});
        let args: &[&str] = if force { &["--force"] } else { &[] };
        let output = install.update_against(args, &["ses_a", "ses_b"]).await;
        assert!(output.status.success(), "{}", text(&output.stderr));
        let stdout = text(&output.stdout);
        assert!(stdout.contains("Updated ycoding to 0.15.2\n"), "{stdout}");
        assert!(install.receipt().starts_with("0.15.2 "));
        if force {
            assert!(
                stdout.ends_with("Interrupting 2 running Sessions to restart the background server...\nManaged runtime restarted (PID 4242)\nRestarted the background server; interrupted 2 running Sessions\n"),
                "{stdout}"
            );
            assert!(
                install
                    .log()
                    .ends_with("ycoding service restart\nycoding-runtime config update --check\n")
            );
        } else {
            assert!(
                stdout.ends_with("2 Sessions have running work, so the background server was not restarted. Run `ycoding service restart` to apply the update once they finish.\n"),
                "{stdout}"
            );
            assert!(!install.log().contains("service restart"));
        }
    }
}

#[test]
fn update_rejects_a_release_outside_the_pinned_designated_requirement() {
    if !pinned_signing() {
        return;
    }
    for case in ["ad-hoc", "runtime identity"] {
        let install = Install::new("0.15.1");
        let before = install.snapshot();
        install.releases(&[("v0.15.2", false, false)]);
        install.publish("0.15.2", Payload::Signed, |stage| {
            let native = stage.join("ycoding-native");
            if case == "ad-hoc" {
                succeed(
                    std::process::Command::new("/usr/bin/codesign")
                        .args(["--force", "--sign", "-", "--identifier", "app.ycoding.cli"])
                        .arg(&native),
                );
            } else {
                sign("runtime", &native);
            }
        });
        let output = install.update(&[]);
        assert_eq!(output.status.code(), Some(1), "{case}");
        let stderr = text(&output.stderr);
        assert!(
            stderr.contains("YCoding executable signature verification failed"),
            "{case}: {stderr}"
        );
        assert_eq!(install.snapshot(), before, "{case}");
        install.assert_no_recorded_install();
        assert_eq!(install.log(), "", "{case}");
    }
}

#[test]
fn update_restores_the_previous_install_when_replacement_fails() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.15.1");
    let before = install.snapshot();
    install.releases(&[("v0.15.2", false, false)]);
    install.publish("0.15.2", Payload::Signed, |_| {});
    write_executable(
        &install.root.join("bin/mv"),
        "#!/bin/sh\ndestination=\nfor argument do destination=$argument; done\nif [ \"$destination\" = \"$HOME/.ycoding/bin/.ycoding-native-release\" ] && [ ! -e \"$FIXTURE/mv-failed\" ]; then touch \"$FIXTURE/mv-failed\"; exit 70; fi\nexec /bin/mv \"$@\"\n",
    );
    let output = install.update(&[]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("Failed to install the native release receipt"),
        "{stderr}"
    );
    assert!(!text(&output.stdout).contains("Updated"));
    assert_eq!(install.snapshot(), before);
    install.assert_no_recorded_install();
    assert_eq!(install.receipt().split(' ').next(), Some("0.15.1"));
}

#[test]
fn update_force_reinstalls_same_or_older_version_and_restarts_server_regardless() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.15.2");
    install.releases(&[("v0.15.2", false, false)]);
    install.publish("0.15.2", Payload::Signed, |_| {});
    let output = install.update(&["-f"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("Reinstalling ycoding 0.15.2\n"),
        "{stdout}"
    );
    assert!(stdout.contains("Updated ycoding to 0.15.2\n"), "{stdout}");
    assert!(
        !stdout.contains("YCODING_PROGRESS"),
        "progress protocol lines must not leak to stdout: {stdout}"
    );
    assert!(
        stdout.ends_with(
            "Restarting the background server...\nManaged runtime restarted (PID 4242)\nRestarted the background server\n"
        ),
        "{stdout}"
    );
    assert!(
        install
            .log()
            .ends_with("ycoding service restart\nycoding-runtime config update --check\n")
    );

    let newer = Install::new("0.15.3");
    newer.releases(&[("v0.15.2", false, false)]);
    newer.publish("0.15.2", Payload::Signed, |_| {});
    let forced = newer.update(&["--force"]);
    assert!(forced.status.success(), "{}", text(&forced.stderr));
    let forced_stdout = text(&forced.stdout);
    assert!(
        forced_stdout.starts_with("Updating ycoding from 0.15.3 to 0.15.2\n"),
        "{forced_stdout}"
    );
    assert!(newer.receipt().starts_with("0.15.2 "));
    assert!(
        newer
            .log()
            .ends_with("ycoding service restart\nycoding-runtime config update --check\n")
    );
}

fn desktop_requests(version: &str) -> Vec<String> {
    let mut expected = vec![RELEASE_LIST.to_owned()];
    expected.extend(asset_requests(version));
    expected.push(format!(
        "https://github.com/Althenia/ycoding/releases/download/v{version}/YCoding-Desktop-v{version}-darwin-arm64.zip"
    ));
    expected
}

#[test]
fn update_replaces_the_installed_desktop_together_with_the_cli_and_runtime() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.3.2");
    install.install_desktop("0.3.2");
    install.releases(&[("v0.3.3", false, false)]);
    install.publish("0.3.3", Payload::Signed, |_| {});
    install.publish_desktop("0.3.3");
    let output = install.update(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("Updated ycoding to 0.3.3\n"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "Installed YCoding Desktop 0.3.3 to {}",
            install.desktop().display()
        )),
        "{stdout}"
    );
    assert_eq!(install.requests(), desktop_requests("0.3.3"));
    assert!(install.receipt().starts_with("0.3.3 "));
    assert_eq!(install.desktop_version(), "0.3.3");
    assert_eq!(
        std::fs::read(
            install
                .desktop()
                .join("Contents/Resources/backend/ycoding-runtime")
        )
        .unwrap(),
        std::fs::read(install.dir().join("ycoding-runtime")).unwrap()
    );
    assert!(!install.root.join("home/Applications").exists());
}

#[test]
fn update_brings_a_stale_desktop_to_the_installed_release() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.3.3");
    install.install_desktop("0.3.2");
    install.releases(&[("v0.3.3", false, false)]);
    install.publish("0.3.3", Payload::Signed, |_| {});
    install.publish_desktop("0.3.3");
    let output = install.update(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.starts_with("Updating YCoding Desktop from 0.3.2 to 0.3.3\n"),
        "{stdout}"
    );
    assert_eq!(install.requests(), desktop_requests("0.3.3"));
    assert_eq!(install.desktop_version(), "0.3.3");
    assert!(install.receipt().starts_with("0.3.3 "));

    let current = Install::new("0.3.3");
    current.install_desktop("0.3.3");
    current.releases(&[("v0.3.3", false, false)]);
    let before = current.snapshot();
    let output = current.update(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "ycoding 0.3.3 is already up to date\n"
    );
    assert_eq!(current.requests(), [RELEASE_LIST]);
    assert_eq!(current.snapshot(), before);
    current.assert_no_recorded_install();
}

#[test]
fn update_mac_alpha_store_refuses_older_programs_even_with_force() {
    for target in ["0.4.2", "0.4.6", "0.4.7", "0.5.0-alpha.0"] {
        let install = Install::new("0.5.0-alpha.1");
        let before = install.snapshot();
        let output = install.update(&["--version", target, "--force"]);
        assert_eq!(output.status.code(), Some(1));
        let stderr = text(&output.stderr);
        assert!(stderr.contains(&format!("ycoding 0.5.0-alpha.1 cannot go back to {target}; keep version 0.5.0-alpha.1 or newer")), "{stderr}");
        assert!(install.requests().is_empty());
        assert!(install.log().is_empty());
        assert_eq!(install.snapshot(), before);
        install.assert_no_recorded_install();
    }
}

#[test]
fn update_mac_alpha_pair_is_explicit_and_can_advance_to_stable() {
    if !pinned_signing() {
        return;
    }
    for (from, to) in [
        ("0.4.3-alpha.3", "0.5.0-alpha.1"),
        ("0.5.0-alpha.1", "0.5.0"),
    ] {
        let install = Install::new(from);
        install.install_desktop(from);
        install.publish(to, Payload::Signed, |_| {});
        install.publish_desktop(to);
        install.releases(&[("v0.5.0-alpha.1", false, true), ("v0.5.0", false, false)]);
        let named = ["--version", to];
        let explicit = to == "0.5.0-alpha.1";
        let output = install.update(if explicit { &named } else { &[] });
        assert!(output.status.success(), "{}", text(&output.stderr));
        let requests = desktop_requests(to);
        assert_eq!(install.requests(), &requests[usize::from(explicit)..]);
        assert!(install.receipt().starts_with(&format!("{to} ")));
        assert_eq!(install.desktop_version(), to);
        assert_eq!(
            std::fs::read(
                install
                    .desktop()
                    .join("Contents/Resources/backend/ycoding-runtime")
            )
            .unwrap(),
            std::fs::read(install.dir().join("ycoding-runtime")).unwrap()
        );
    }
}

#[test]
fn update_selects_the_stable_pair_for_every_superseded_installation() {
    for previous in [
        "0.4.2",
        "0.4.3",
        "0.4.4",
        "0.4.5",
        "0.4.6",
        "0.4.3-alpha.1",
        "0.4.3-alpha.2",
        "0.4.3-alpha.3",
        "0.4.3-alpha.4",
    ] {
        let install = Install::new(previous);
        install.releases(&[
            ("v0.5.1", true, false),
            ("v0.5.0", false, false),
            ("v0.5.2", false, true),
            ("0.5.3", false, false),
            ("v0.4.2", false, false),
        ]);
        let before = install.snapshot();
        let output = install.update(&[]);
        assert_eq!(output.status.code(), Some(1), "{previous}");
        assert_eq!(
            text(&output.stdout),
            format!("Updating ycoding from {previous} to 0.5.0\n")
        );
        assert!(text(&output.stderr).contains("Failed to download ycoding-0.5.0-checksums.txt"));
        assert_eq!(
            install.requests(),
            [
                RELEASE_LIST,
                "https://github.com/Althenia/ycoding/releases/download/v0.5.0/ycoding-0.5.0-checksums.txt"
            ]
        );
        assert_eq!(install.snapshot(), before);
        assert!(install.log().is_empty());
        install.assert_no_recorded_install();
    }
}

#[test]
fn update_force_never_replaces_a_stable_store_with_a_retired_release() {
    let install = Install::new("0.5.0");
    let before = install.snapshot();
    for target in [
        "0.4.2",
        "0.4.3",
        "0.4.4",
        "0.4.5",
        "0.4.6",
        "0.4.3-alpha.2",
        "0.4.3-alpha.3",
        "0.4.3-alpha.4",
        "0.5.0-alpha.1",
    ] {
        let output = install.update(&["--version", target, "--force"]);
        assert_eq!(output.status.code(), Some(1), "{target}");
        assert_eq!(
            text(&output.stderr),
            format!(
                "ycoding installer: ycoding 0.5.0 cannot go back to {target}; keep version 0.5.0 or newer to protect the installed data.\nycoding update: installing {target} failed; the installer reported the cause above\n"
            )
        );
        assert!(install.requests().is_empty());
        assert!(install.log().is_empty());
        assert_eq!(install.snapshot(), before);
        install.assert_no_recorded_install();
    }
}

#[test]
fn update_retries_an_interrupted_reinstall_but_not_a_complete_same_version() {
    let install = Install::new("0.5.0");
    let current = install.update(&["--version", "0.5.0"]);
    assert!(current.status.success(), "{}", text(&current.stderr));
    assert_eq!(
        text(&current.stdout),
        "ycoding 0.5.0 is already installed\n"
    );
    assert!(install.requests().is_empty());
    let directory = install.dir();
    std::fs::rename(
        directory.join(".ycoding-native-release"),
        directory.join(".ycoding-native-receipt-backup.Old123"),
    )
    .unwrap();
    std::fs::copy(
        directory.join(".ycoding-native-receipt-backup.Old123"),
        directory.join(".ycoding-native-receipt.New123"),
    )
    .unwrap();
    std::fs::rename(
        directory.join("ycoding-runtime"),
        directory.join(".ycoding-runtime-backup.Old123"),
    )
    .unwrap();
    let before = install.snapshot();
    let retry = install.update(&["--version", "0.5.0"]);
    assert_eq!(retry.status.code(), Some(1));
    assert_eq!(text(&retry.stdout), "Reinstalling ycoding 0.5.0\n");
    assert!(text(&retry.stderr).contains("Failed to download ycoding-0.5.0-checksums.txt"));
    assert_eq!(
        install.requests(),
        [
            "https://github.com/Althenia/ycoding/releases/download/v0.5.0/ycoding-0.5.0-checksums.txt"
        ]
    );
    assert_eq!(install.snapshot(), before);
    install.assert_no_recorded_install();
}

#[test]
fn update_repairs_a_missing_runtime_from_the_same_verified_release() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.5.0");
    install.publish("0.5.0", Payload::Signed, |_| {});
    let directory = install.dir();
    let receipt = install.receipt();
    let original = directory.join(".ycoding-runtime-backup.Old123");
    std::fs::rename(directory.join("ycoding-runtime"), &original).unwrap();
    std::fs::rename(
        directory.join(".ycoding-native-release"),
        directory.join(".ycoding-native-receipt-backup.Old123"),
    )
    .unwrap();
    let staged = install.fixture().join("stage-0.5.0");
    let expected = format!(
        "0.5.0 {} {}\n",
        sha256(&std::fs::read(staged.join("ycoding-native")).unwrap()),
        sha256(&std::fs::read(staged.join("ycoding-runtime")).unwrap())
    );
    std::fs::write(directory.join(".ycoding-native-receipt.New123"), &expected).unwrap();
    let retry = install.update(&["--version", "0.5.0"]);
    assert!(retry.status.success(), "{}", text(&retry.stderr));
    assert_eq!(install.requests(), asset_requests("0.5.0"));
    assert_eq!(install.receipt(), expected);
    assert_eq!(
        std::fs::read_to_string(directory.join(".ycoding-native-receipt-backup.Old123")).unwrap(),
        receipt
    );
    assert_eq!(
        std::fs::read_to_string(original).unwrap(),
        "#!/bin/sh\nexit 0\n"
    );
    assert_eq!(
        std::fs::read(directory.join("ycoding-runtime")).unwrap(),
        std::fs::read(staged.join("ycoding-runtime")).unwrap()
    );
}

#[test]
fn update_keeps_the_same_launcher_until_the_rollback_can_start_on_its_own() {
    if !pinned_signing() {
        return;
    }
    let target = "0.4.6";
    let install = Install::new("0.4.7");
    install.publish(target, Payload::Signed, |_| {});
    install.publish_desktop(target);
    install.install_desktop("0.4.7");
    let before = install.receipt();
    let cli = install.dir().join("ycoding");
    let marker = install.fixture().join("cut");
    write_executable(
        &install.root.join("bin/mv"),
        r#"#!/bin/sh
set -eu
/bin/mv "$@"
if [ "$3" = "$HOME/.ycoding/bin/.ycoding-native-release" ] && [ ! -e "$FIXTURE/cut" ]; then
    touch "$FIXTURE/cut"
    kill -9 "$PPID"
fi
"#,
    );
    let args = ["--version", target];
    let first = install.update(&args);
    assert!(!first.status.success(), "{}", text(&first.stderr));
    assert!(marker.is_file(), "{}", text(&first.stderr));
    assert_eq!(install.desktop_version(), target);
    assert_eq!(
        sha256(&std::fs::read(&cli).unwrap()),
        before.split_whitespace().nth(1).unwrap()
    );
    let again = install.update(&args);
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert!(text(&again.stdout).contains("Updated ycoding to 0.4.6"));
    let expected = desktop_requests(target);
    assert_eq!(
        install.requests(),
        [&expected[1..], &expected[1..]].concat()
    );
    assert_eq!(install.desktop_version(), target);
    assert_eq!(
        install.receipt(),
        format!(
            "{target} {} {}\n",
            sha256(&std::fs::read(cli).unwrap()),
            sha256(&std::fs::read(install.dir().join("ycoding-runtime")).unwrap())
        )
    );
}

#[test]
fn update_refuses_an_incompatible_retry_before_downloading_after_an_alpha_interruption() {
    for alpha in ["0.4.3-alpha.3", "0.4.3-alpha.4", "0.5.0-alpha.1"] {
        let install = Install::new("0.4.7");
        let directory = install.dir();
        std::fs::rename(
            directory.join(".ycoding-native-release"),
            directory.join(".ycoding-native-receipt.New123"),
        )
        .unwrap();
        std::fs::write(
            directory.join(".ycoding-native-receipt-backup.Old123"),
            format!(
                "{alpha} {} {}\n",
                sha256(b"previous CLI"),
                sha256(b"previous runtime")
            ),
        )
        .unwrap();
        let before = install.snapshot();
        let output = install.update(&["--version", "0.4.6", "--force"]);
        let stderr = text(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(
            stderr.contains(&format!("ycoding {alpha} cannot go back to 0.4.6")),
            "{stderr}"
        );
        assert!(install.requests().is_empty());
        assert!(install.log().is_empty());
        assert_eq!(install.snapshot(), before);
        install.assert_no_recorded_install();
    }
}

#[test]
fn update_finishes_the_interrupted_desktop_swap_in_either_direction() {
    if !pinned_signing() {
        return;
    }
    for (previous, target) in [("0.4.6", "0.4.7"), ("0.4.7", "0.4.6"), ("0.4.7", "0.4.7")] {
        let install = Install::new(previous);
        install.publish(target, Payload::Signed, |_| {});
        install.publish_desktop(target);
        install.install_desktop(previous);
        let stage = install
            .desktop()
            .parent()
            .unwrap()
            .join(".ycoding-desktop.X1y2Z3");
        std::fs::rename(install.fixture().join(format!("desktop-{target}")), &stage).unwrap();
        std::fs::rename(install.desktop(), stage.join("previous")).unwrap();
        let before = Install::snapshot_of(&stage);
        let receipt = install.receipt();
        std::fs::rename(
            install.dir().join(".ycoding-native-release"),
            install.dir().join(".ycoding-native-receipt-backup.Old123"),
        )
        .unwrap();
        let runtime = install.dir().join("ycoding-runtime");
        std::fs::copy(
            install
                .fixture()
                .join(format!("stage-{target}/ycoding-runtime")),
            &runtime,
        )
        .unwrap();
        std::fs::write(
            install.dir().join(".ycoding-native-receipt.New123"),
            format!(
                "{target} {} {}\n",
                receipt.split(' ').nth(1).unwrap(),
                sha256(&std::fs::read(runtime).unwrap())
            ),
        )
        .unwrap();

        let output = install.update(&["--version", target]);
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_eq!(install.requests(), &desktop_requests(target)[1..]);
        assert_eq!(install.desktop_version(), target);
        assert!(install.receipt().starts_with(&format!("{target} ")));
        assert_eq!(Install::snapshot_of(&stage), before);
        assert!(!install.root.join("home/Applications").exists());
    }
}

#[test]
fn update_never_reports_a_completed_swap_if_desktop_is_missing() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.4.6");
    install.install_desktop("0.4.6");
    install.publish("0.4.7", Payload::Signed, |_| {});
    install.publish_desktop("0.4.7");
    write_executable(
        &install.root.join("bin/mv"),
        r#"#!/bin/sh
set -eu
for destination do :; done
/bin/mv "$@"
if [ "$destination" = "$HOME/.ycoding/bin/.ycoding-native-release" ]; then
    /bin/mv "$YCODING_DESKTOP_APP" "$FIXTURE/displaced"
fi
"#,
    );
    let output = install.update(&["--version", "0.4.7"]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(
        install
            .fixture()
            .join("displaced/Contents/Info.plist")
            .is_file()
    );
    assert!(text(&output.stderr).contains("Desktop"));
    assert!(!text(&output.stdout).contains("Updated ycoding"));
    assert!(!text(&output.stdout).contains("Installed YCoding Desktop"));
    assert!(!install.log().contains("service restart"));
    install.assert_no_recorded_install();
}

#[test]
fn update_does_not_treat_unrelated_or_linked_folders_as_a_desktop_install() {
    let install = Install::new("0.4.7");
    let applications = install.root.join("Applications");
    let unrelated = applications.join(".ycoding-desktop.Abc123");
    std::fs::create_dir_all(unrelated.join("previous/Contents")).unwrap();
    std::fs::write(unrelated.join("previous/Contents/Info.plist"), "keep").unwrap();
    let other = applications.join(".ycoding-desktop.personal");
    let contents = other.join("YCoding Desktop.app/Contents");
    std::fs::create_dir_all(contents.join("Resources")).unwrap();
    std::fs::write(contents.join("Info.plist"), "keep").unwrap();
    let receipt = install.receipt();
    let runtime = receipt.split_whitespace().next_back().unwrap();
    std::fs::write(
        contents.join("Resources/backend-manifest.json"),
        json!({"version":"0.4.7","files":{"backend/ycoding-runtime":runtime}}).to_string(),
    )
    .unwrap();
    std::os::unix::fs::symlink(&other, applications.join(".ycoding-desktop.Zyx987")).unwrap();
    std::fs::rename(
        install.dir().join(".ycoding-native-release"),
        install.dir().join(".ycoding-native-receipt.New123"),
    )
    .unwrap();
    let before = Install::snapshot_of(&applications);
    let output = install.update(&["--version", "0.4.7"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(install.requests().is_empty());
    assert!(!install.desktop().exists());
    assert_eq!(Install::snapshot_of(&applications), before);
    install.assert_no_recorded_install();
}

#[test]
fn update_without_an_installed_desktop_updates_only_the_cli_and_runtime() {
    if !pinned_signing() {
        return;
    }
    let install = Install::new("0.3.2");
    install.releases(&[("v0.3.3", false, false)]);
    install.publish("0.3.3", Payload::Signed, |_| {});
    install.publish_desktop("0.3.3");
    let output = install.update(&[]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("Updated ycoding to 0.3.3\n"));
    let mut expected = vec![RELEASE_LIST.to_owned()];
    expected.extend(asset_requests("0.3.3"));
    assert_eq!(install.requests(), expected);
    assert!(install.receipt().starts_with("0.3.3 "));
    assert!(!install.desktop().exists());
    assert!(!install.root.join("home/Applications").exists());
}
