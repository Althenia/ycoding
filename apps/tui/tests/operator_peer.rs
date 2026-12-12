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
use std::{collections::BTreeSet, time::Duration};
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

async fn run(
    args: &[&str],
    expected_name: &str,
    expected: Value,
    response: Result<Value, Value>,
    server_first: bool,
) -> std::process::Output {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let health = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = health.local_addr().unwrap();
    let document = json!({"healthy":true,"version":"fixture","pid":1,"sourceEpoch":SOURCE,"moq":{"port":listener.port(),"certificateSha256":listener.certificate_sha256()}}).to_string();
    let health_task = compio::runtime::spawn(async move {
        let (mut stream, _) = health.accept().await.unwrap();
        let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
        let count = res.unwrap();
        assert!(String::from_utf8_lossy(&buffer[..count]).starts_with("GET /api/health "));
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            document.len(),
            document
        );
        stream.write_all(reply).await.0.unwrap();
    });
    let descriptor = OPERATIONS
        .iter()
        .find(|op| op.diagnostic_name == expected_name)
        .unwrap()
        .clone();
    let (done, finished) = oneshot::channel();
    let peer = async move {
        let incoming = listener.accept().await.unwrap();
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
                        value(expected.clone())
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
                return;
            }
        }
    };
    let command = async {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ycoding-tui"));
        command.env_remove("YCODING_PASSWORD");
        if server_first {
            command
                .arg("--server")
                .arg(format!("http://{address}"))
                .arg("api");
        } else {
            command
                .arg("api")
                .arg("--server")
                .arg(format!("http://{address}"));
        }
        command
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
    let ((), output) = futures_util::join!(peer, command);
    health_task.await.unwrap();
    output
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
