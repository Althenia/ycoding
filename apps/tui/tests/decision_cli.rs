#![cfg(unix)]

use std::process::Command;

#[test]
fn decision_list_rejects_unknown_options() {
    let output = Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
        .args(["decision", "list", "--invalid"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "status: {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("--invalid"), "{error}");
    assert!(!error.contains("[directory]"), "{error}");
}

use compio::{
    BufResult,
    io::{AsyncBufRead, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use futures_util::{FutureExt as _, select, select_biased};
use prost::Message;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, VecDeque},
    process::Stdio,
    time::Duration,
};
use ycoding_moq::{Incoming, Listener};
use ycoding_protocol::{
    OPERATIONS,
    connection::{Budgets, Config, Connection, Decision, Direction, EventMetadata, ProtocolError},
    domain_json, limits, v5,
};

const ROOT: &str = "ses_root";
const CHILD: &str = "ses_child";
const SOURCE: &str = "synthetic-source";
const EPOCH: &str = "synthetic-connection";
const FORM_WORKSPACE: &str = "wrk_terminal";
const CHECKPOINT: &str = "eyJ2ZXJzaW9uIjoxLCJyb290U2Vzc2lvbklEIjoic2VzX3Jvb3QiLCJzb3VyY2VFcG9jaCI6InN5bnRoZXRpYy1zb3VyY2UiLCJjdXJzb3JzIjpbeyJzZXNzaW9uSUQiOiJzZXNfcm9vdCIsImFmdGVyIjowfSx7InNlc3Npb25JRCI6InNlc19jaGlsZCIsImFmdGVyIjowfV19";

static ISOLATED_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn isolated_binary(base: &std::path::Path) -> std::path::PathBuf {
    static BINARY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    BINARY
        .get_or_init(|| {
            let directory = base.join("decision-cli-bin");
            std::fs::create_dir_all(&directory).unwrap();
            let binary = directory.join("ycoding-tui");
            let staged = directory.join(format!("staged-{}", std::process::id()));
            let source = std::path::Path::new(env!("CARGO_BIN_EXE_ycoding-tui"));
            let _ = std::fs::remove_file(&staged);
            if std::fs::hard_link(source, &staged).is_err() {
                std::fs::copy(source, &staged).unwrap();
            }
            std::fs::rename(&staged, &binary).unwrap();
            let _ = std::fs::remove_file(&staged);
            binary
        })
        .clone()
}

struct IsolatedEnv {
    root: std::path::PathBuf,
    bin: std::path::PathBuf,
    home: std::path::PathBuf,
    config: std::path::PathBuf,
    data: std::path::PathBuf,
    state: std::path::PathBuf,
    cache: std::path::PathBuf,
}

impl IsolatedEnv {
    fn new(label: &str) -> Self {
        use std::os::unix::fs::PermissionsExt as _;

        let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(base).unwrap();
        let base = base.canonicalize().unwrap();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = (0..1024)
            .find_map(|_| {
                let seq = ISOLATED_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let candidate = base.join(format!("decision-cli-{label}-{pid}-{nanos}-{seq}"));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => Some(candidate),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                    Err(error) => panic!(
                        "failed to create isolated root {}: {error}",
                        candidate.display()
                    ),
                }
            })
            .expect("exhausted isolated root candidates");
        let bin = isolated_binary(&base);
        let home = root.join("home");
        let config = root.join("config");
        let data = root.join("data");
        let state = root.join("state");
        let cache = root.join("cache");
        let env = Self {
            root,
            bin,
            home,
            config,
            data,
            state,
            cache,
        };
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&env.root, private.clone()).unwrap();
        for dir in [&env.home, &env.config, &env.data, &env.state, &env.cache] {
            std::fs::create_dir(dir).unwrap();
            std::fs::set_permissions(dir, private.clone()).unwrap();
        }
        env
    }

    fn command(&self) -> compio::process::Command {
        let mut command = compio::process::Command::new(&self.bin);
        command
            .env_remove("YCODING_PASSWORD")
            .env_remove("YCODING_SERVER_PASSWORD")
            .env("HOME", &self.home)
            .env("YCODING_CONFIG_DIR", &self.config)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_DATA_HOME", &self.data)
            .env("XDG_STATE_HOME", &self.state)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("YCODING_DISABLE_AUTOUPDATE", "1");
        command
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn payload(name: &str, data: &Value) -> v5::TypedPayload {
    v5::TypedPayload {
        type_name: name.into(),
        payload: encoded(name, data, limits::INLINE_BODY_BYTES as usize),
    }
}

fn encoded(name: &str, data: &Value, limit: usize) -> Vec<u8> {
    let value = ycoding_client::from_json(ycoding_schema::parse_json(&data.to_string()).unwrap());
    domain_json::encode(name, &value, limit).unwrap_or_else(|error| {
        let start = data.to_string().chars().take(200).collect::<String>();
        panic!("{name}: {error:?} for {start}")
    })
}

struct LogScript {
    streams: RefCell<VecDeque<Vec<Value>>>,
    pages: RefCell<VecDeque<Result<Value, Value>>>,
    stop_at: Option<u64>,
}

struct Transfer {
    start: v5::BulkStart,
    body: Vec<u8>,
    started: bool,
    index: u32,
}

fn item(session: &str) -> Value {
    json!({"kind":"permission","id":"per_fixture","sessionID":session,"sessionTitle":"Fixture","directory":"/synthetic/with space","summary":"Read a fixture","decide":[{"label":"Reply","argv":["ycoding","api","session.permission.reply","--param",format!("sessionID={session}"),"--param","requestID=per_fixture","--data","{\"reply\":\"a'b\"}"],"template":true,"hint":"Replace the reply"}]})
}

fn session(id: &str) -> Value {
    let mut value = json!({"id":id,"title":"Fixture","projectID":"global","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":0,"updated":0},"location":{"directory":"/synthetic"},"scope":"bound"});
    if id == CHILD {
        value["parentID"] = json!(ROOT);
    }
    value
}

fn synced(id: &str, seq: Option<u64>) -> Value {
    let mut result = json!({"type":"log.synced","sourceEpoch":SOURCE,"aggregateID":id});
    if let Some(seq) = seq {
        result["seq"] = json!(seq);
    }
    result
}

fn event(id: &str, seq: u64, kind: &str, mut data: Value) -> Value {
    data["sessionID"] = json!(id);
    json!({"id":format!("evt_{id}_{seq}"),"type":kind,"created":seq * 1000,"sourceEpoch":SOURCE,"data":data,"durable":{"aggregateID":id,"seq":seq,"version":1}})
}

#[derive(Default)]
struct Fixture {
    logs: HashMap<&'static str, Vec<Value>>,
    decisions: Vec<Value>,
    family: bool,
    stall: Option<&'static str>,
    delivery: bool,
    reject: bool,
    prune_proof: bool,
    active_child: bool,
    follow_live: bool,
    review_form: bool,
    live_session_form: bool,
    saved_session: bool,
    fail_saved_session: bool,
    saved_session_directory: Option<&'static str>,
    in_place_switch: bool,
    api: bool,
    script: Option<LogScript>,
}

impl Fixture {
    fn handle(
        &self,
        name: &str,
        request: &Value,
        sends: &mut Vec<Value>,
    ) -> Option<Result<Value, Value>> {
        let id = request["params"]["sessionID"].as_str().unwrap_or(ROOT);
        let log = self.logs.get(id);
        if self.stall == Some(name) {
            return None;
        }
        if self.in_place_switch || self.saved_session {
            match name {
                "session.log.read" => {
                    assert_eq!(
                        *request,
                        json!({"params":{"sessionID":id},"query":{"recall":true,"lifecycle":false}})
                    );
                    return Some(Ok(json!({"data":{"items":[]}})));
                }
                "meeting.capabilities" => {
                    assert_eq!(*request, json!({"query":{}}));
                    return Some(Err(
                        json!({"_tag":"InvalidRequestError","message":"Capabilities unavailable"}),
                    ));
                }
                "session.usage" | "session.diagnostics" => {
                    let mut expected = json!({"params":{"sessionID":id}});
                    if name == "session.usage" {
                        let scope = &request["query"]["scope"];
                        assert!(scope == "session" || scope == "subtree");
                        expected["query"] = json!({"scope":scope});
                    }
                    assert_eq!(*request, expected);
                    return Some(Err(
                        json!({"_tag":"InvalidRequestError","message":"Accounting unavailable"}),
                    ));
                }
                _ => {}
            }
        }
        if self.in_place_switch {
            let directory = "/synthetic";
            let location = json!({"directory": directory, "project": {"id": "global", "directory": directory}});
            let mut root = session(ROOT);
            root["title"] = json!("Root Parent");
            let mut child = session(CHILD);
            child["title"] = json!("Child Worker");
            child["agent"] = json!("worker");
            let mut other = session("ses_other");
            other["title"] = json!("Other Session");
            return match name {
                "location.get" => Some(Ok(json!({"data": location}))),
                "session.get" => {
                    let target = match id {
                        CHILD => child,
                        "ses_other" => other,
                        _ => root,
                    };
                    Some(Ok(json!({"data": target})))
                }
                "session.snapshot" => {
                    assert_eq!(*request, snapshot_request(id));
                    let (target, text) = match id {
                        CHILD => (child, "Child subagent message"),
                        "ses_other" => (other, "Other session message"),
                        _ => (root, "Root parent message"),
                    };
                    Some(Ok(json!({
                        "data": {
                            "session": target,
                            "sourceEpoch": SOURCE,
                            "messages": [{"id": format!("msg_{id}"), "type": "user", "text": text, "time": {"created": 100}}],
                            "watermark": {"type": "log.synced", "aggregateID": id, "seq": 1}
                        }
                    })))
                }
                "session.autonomy.get" => Some(Ok(json!({
                    "data": {
                        "mode": "normal",
                        "permissions": "manual",
                        "guardrails": "manual",
                        "answers": "manual",
                        "revision": 1,
                        "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "execution": "sandboxed", "deferred": false, "guardrailsEnabled": true, "inherited": {}}
                    }
                }))),
                "session.list" => {
                    let items = if request["query"]["parentID"] == ROOT {
                        vec![child]
                    } else {
                        vec![root, other]
                    };
                    Some(Ok(json!({"data": {"data": items, "cursor": {}}})))
                }
                "session.active" => Some(Ok(json!({"data": {}}))),
                "session.pending.list"
                | "session.todo.list"
                | "session.guardrail.request.list"
                | "session.permission.list"
                | "session.form.list"
                | "session.question.list"
                | "session.review.list"
                | "session.capturedChanges.list"
                | "coordination.list" => Some(Ok(json!({"data": []}))),
                "form.request.list" | "shell.list" | "agent.list" | "command.list"
                | "skill.list" | "model.list" => {
                    Some(Ok(json!({"location": location, "data": []})))
                }
                "vcs.branch" => Some(Ok(
                    json!({"location": location, "data": {"current": "main"}}),
                )),
                "model.default" => Some(Err(
                    json!({"_tag": "InvalidRequestError", "message": "none"}),
                )),
                "session.subagent.list" => Some(Ok(json!({
                    "data": {
                        "data": [],
                        "cursor": {},
                        "summary": {"total": 0, "active": 0, "running": 0, "waiting": 0}
                    }
                }))),
                _ => None,
            };
        }
        if self.saved_session {
            let mut session = session(ROOT);
            session["title"] = json!("Saved Neon Session");
            session["model"] =
                json!({"providerID":"antigravity","id":"gemini-4-neon","variant":"low"});
            if let Some(directory) = self.saved_session_directory {
                session["location"]["directory"] = json!(directory);
            }
            return match name {
                "location.get" => {
                    let requested = request["query"]["location"]["directory"].as_str().unwrap();
                    let directory = self
                        .saved_session_directory
                        .filter(|path| *path == requested)
                        .unwrap_or("/synthetic");
                    Some(Ok(
                        json!({"data":{"directory":directory,"project":{"id":"global","directory":directory}}}),
                    ))
                }
                "session.get" => {
                    assert_eq!(*request, json!({"params":{"sessionID":ROOT}}));
                    Some(Ok(json!({"data":session})))
                }
                "session.snapshot" => {
                    assert_eq!(*request, snapshot_request(ROOT));
                    Some(Ok(json!({"data":{"session":session,"sourceEpoch":SOURCE,
                        "messages":[{"id":"msg_saved","type":"user","text":"Recover this saved transcript","time":{"created":0}}],
                        "watermark":{"type":"log.synced","aggregateID":ROOT,"seq":2}}})))
                }
                "session.autonomy.get" => {
                    assert_eq!(*request, json!({"params":{"sessionID":ROOT}}));
                    Some(Ok(
                        json!({"data":{"mode":"normal","permissions":"auto","guardrails":"auto","answers":"auto","revision":1,
                        "effective":{"permissions":"auto","guardrails":"auto","answers":"auto","execution":"sandboxed","deferred":false,"guardrailsEnabled":true,"inherited":{}}}}),
                    ))
                }
                "session.pending.list" => Some(Ok(json!({"data": sends.clone()}))),
                "session.prompt" => {
                    let input_id = request["payload"]["id"]
                        .as_str()
                        .unwrap_or("msg_saved_prompt")
                        .to_owned();
                    let delivery = request["payload"]["delivery"]
                        .as_str()
                        .unwrap_or("steer")
                        .to_owned();
                    let text = request["payload"]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let pending = json!({
                        "id": input_id,
                        "sessionID": ROOT,
                        "type": "user",
                        "delivery": delivery,
                        "admittedSeq": 3,
                        "timeCreated": 100,
                        "data": {"text": text}
                    });
                    if !sends.iter().any(|item| item["id"] == pending["id"]) {
                        sends.push(pending);
                    }
                    Some(Ok(json!({
                        "data": {
                            "id": input_id,
                            "sessionID": ROOT,
                            "type": "user",
                            "delivery": delivery,
                            "admittedSeq": 3,
                            "timeCreated": 100
                        }
                    })))
                }
                "session.todo.list"
                | "session.guardrail.request.list"
                | "session.permission.list"
                | "session.form.list"
                | "session.question.list"
                | "session.review.list" => Some(Ok(json!({"data":[]}))),
                "session.subagent.list" => Some(Ok(
                    json!({"data":{"data":[],"cursor":{},"summary":{"total":0,"active":0,"running":0,"waiting":0}}}),
                )),
                _ => None,
            };
        }
        if self.review_form {
            let directory = &request["query"]["location"]["directory"];
            return Some(Ok(match name {
                "location.get" => {
                    json!({"data":{"directory":directory,"workspaceID":FORM_WORKSPACE,
                    "project":{"id":"global","directory":directory}}})
                }
                "session.form.list" if sends.is_empty() => json!({"data":[{
                    "id":"frm_terminal","sessionID":"global","title":"Choose a label",
                    "fields":[{"key":"label","title":"Label","type":"string","required":true}]
                }]}),
                "session.form.list" => json!({"data":[]}),
                "config.diagnostics" => {
                    json!({"location":{"directory":directory,"workspaceID":FORM_WORKSPACE,
                    "project":{"id":"global","directory":directory}},"data":[]})
                }
                "session.form.reply" => {
                    assert!(sends.is_empty());
                    sends.push(request.clone());
                    json!({"data":{}})
                }
                _ => return None,
            }));
        }
        Some(Ok(match name {
            "decision.list" => {
                assert_eq!(*request, json!({}));
                json!({"data":self.decisions})
            }
            "session.get" if id == "ses_missing" => {
                return Some(Err(
                    json!({"_tag":"SessionNotFoundError","sessionID":id,"message":"Synthetic Session missing"}),
                ));
            }
            "session.get" => json!({"data":session(id)}),
            "session.snapshot" => {
                let messages = if request["query"]["limit"] == 200 {
                    json!([
                        {"id":"msg_input","type":"user","text":"Synthetic","time":{"created":0}},
                        {"id":"msg_answer","type":"assistant","agent":"build","model":{"providerID":"fixture","id":"model"},"content":[{"type":"text","text":" Final answer. "}],"time":{"created":0}},
                        {"id":"msg_later","type":"user","text":"Later","time":{"created":0}},
                        {"id":"msg_other","type":"assistant","agent":"build","model":{"providerID":"fixture","id":"model"},"content":[{"type":"text","text":" Do not borrow. "}],"time":{"created":0}}
                    ])
                } else {
                    json!([])
                };
                let mut watermark = synced(
                    id,
                    log.and_then(|log| log.last())
                        .and_then(|entry| entry["durable"]["seq"].as_u64()),
                );
                watermark.as_object_mut().unwrap().remove("sourceEpoch");
                json!({"data":{"session":session(id),"sourceEpoch":SOURCE,"messages":messages,"watermark":watermark}})
            }
            "session.list" => {
                json!({"data":{"data":if self.family && request["query"]["parentID"] == ROOT { vec![session(CHILD)] } else { vec![] },"cursor":{}}})
            }
            "session.active" => json!({"data":{}}),
            "session.outstanding" => {
                let active = if self.active_child {
                    vec![CHILD]
                } else {
                    vec![]
                };
                json!({"data":active,"running":active,"failed":[],"lost":[]})
            }
            "session.todo.list" | "session.pending.list" | "coordination.list" => {
                json!({"data":[]})
            }
            "session.subagent.list" => {
                json!({"data":{"data":[],"cursor":{},"summary":{"total":0,"active":0,"running":0,"waiting":0}}})
            }
            "dots.threads" if self.delivery => {
                json!({"data":{"dotID":"dot_fixture","rootThreadID":"thr_fixture","threads":[{"threadID":"thr_fixture","kind":"root","status":"idle"}],"tasks":[]}})
            }
            "dots.thread.send" if self.delivery => {
                assert_eq!(request["params"]["threadID"], "thr_fixture");
                assert_eq!(request["payload"]["mode"], "send");
                let uuid = request["payload"]["clientMessageID"].as_str().unwrap();
                assert_eq!((uuid.len(), &uuid[14..15]), (36, "8"));
                sends.push(request.clone());
                if self.reject {
                    return Some(Err(
                        json!({"_tag":"InvalidRequestError","message":"ChatGPT refused the request.","rejection":{"code":-32602,"message":"queue\u{1b}[2Jnot accepted"}}),
                    ));
                }
                if sends.len() == 1 {
                    return Some(Ok(json!({"data":{"admission":"unknown"}})));
                }
                assert_eq!(request, &sends[0]);
                json!({"data":{"admission":"duplicate"}})
            }
            _ => panic!("unexpected operation {name}: {request}"),
        }))
    }
}

fn snapshot_request(id: &str) -> Value {
    json!({"params":{"sessionID":id},"query":{"knownHead":"","limit":100,"maxBytes":4194304,
        "transcript":{"sourceEpoch":SOURCE,"rows":[],"segments":[]}}})
}

struct Peer {
    connection: Connection,
    socket: ycoding_moq::Carrier,
    public: Option<(String, v5::Scope)>,
    open: BTreeSet<String>,
    tracks: HashMap<String, ycoding_moq::TrackPublisher>,
    track_ordinals: HashMap<String, u64>,
    pending_track_events: HashMap<String, Vec<Value>>,
    cut: Option<String>,
    transfer: Option<Transfer>,
}

impl Peer {
    fn queue(&mut self, class: v5::LedgerClass, body: v5::frame::Body) {
        self.enqueue(class, body).unwrap();
    }

    fn enqueue(
        &mut self,
        class: v5::LedgerClass,
        body: v5::frame::Body,
    ) -> Result<(), ProtocolError> {
        let size = v5::Frame {
            revision: limits::REVISION as u32,
            connection_epoch: Some(EPOCH.into()),
            ledger: Some(class as i32),
            delivery_ordinal: Some(u64::MAX),
            tiny_consumed_through: Some(u64::MAX),
            body: Some(body.clone()),
        }
        .encoded_len() as u64;
        self.connection.enqueue(body, size, 0)
    }

    fn page(&mut self, request: &v5::Request, operation: &v5::OperationDescriptor, page: Value) {
        let body = encoded(
            &operation.result_type,
            &page,
            limits::BULK_MESSAGE_BYTES as usize,
        );
        if body.len() <= limits::INLINE_BODY_BYTES as usize {
            return self.reply(request, operation, Ok(page));
        }
        self.transfer = Some(Transfer {
            start: v5::BulkStart {
                request_id: request.request_id.clone(),
                transfer_id: format!("page-{}", request.request_id),
                operation_id: request.operation_id,
                type_name: operation.result_type.clone(),
                content_kind: v5::ContentKind::TypedMessage as i32,
                byte_count: body.len() as u64,
                chunk_count: body.len().div_ceil(limits::BULK_PIECE_BYTES as usize) as u32,
            },
            body,
            started: false,
            index: 0,
        });
    }

    fn feed(&mut self) {
        while let Some(transfer) = &self.transfer {
            let piece = limits::BULK_PIECE_BYTES as usize;
            let offset = transfer.index as usize * piece;
            let (class, body) = if !transfer.started {
                (
                    v5::LedgerClass::Normal,
                    v5::frame::Body::BulkStart(transfer.start.clone()),
                )
            } else if offset < transfer.body.len() {
                (
                    v5::LedgerClass::Bulk,
                    v5::frame::Body::BulkPiece(v5::BulkPiece {
                        transfer_id: transfer.start.transfer_id.clone(),
                        index: transfer.index,
                        offset: offset as u64,
                        data: transfer.body[offset..(offset + piece).min(transfer.body.len())]
                            .to_vec(),
                    }),
                )
            } else {
                (
                    v5::LedgerClass::Normal,
                    v5::frame::Body::BulkEnd(v5::BulkEnd {
                        transfer_id: transfer.start.transfer_id.clone(),
                        byte_count: transfer.body.len() as u64,
                        outcome: Some(v5::bulk_end::Outcome::Success(v5::Empty {})),
                    }),
                )
            };
            let ending = matches!(body, v5::frame::Body::BulkEnd(_));
            match self.enqueue(class, body) {
                Ok(()) => {}
                Err(ProtocolError::Limit) => break,
                Err(error) => panic!("bulk page refused: {error:?}"),
            }
            if ending {
                self.transfer = None;
            } else if let Some(transfer) = &mut self.transfer {
                if transfer.started {
                    transfer.index += 1;
                }
                transfer.started = true;
            }
            self.flush();
        }
    }

    fn flush(&mut self) {
        while let Some(prepared) = self.connection.prepare_handoff(0) {
            let bytes = prepared.frame().encode_to_vec();
            assert!(matches!(
                self.connection
                    .handoff(prepared, bytes.len() as u64, 0)
                    .unwrap()
                    .as_slice(),
                [Decision::Send(_)]
            ));
            assert!(self.socket.send(bytes));
        }
    }

    fn reply(
        &mut self,
        request: &v5::Request,
        operation: &v5::OperationDescriptor,
        answer: Result<Value, Value>,
    ) {
        let outcome = match answer {
            Ok(value) => v5::result::Outcome::Success(payload(&operation.result_type, &value)),
            Err(value) => v5::result::Outcome::Error(payload(
                &format!("ycoding.v5.{}", value["_tag"].as_str().unwrap()),
                &value,
            )),
        };
        self.queue(
            v5::LedgerClass::Normal,
            v5::frame::Body::Result(v5::Result {
                request_id: request.request_id.clone(),
                operation_id: request.operation_id,
                settlement: operation.settlement,
                outcome: Some(outcome),
            }),
        );
        self.flush();
    }

    fn stream(
        &mut self,
        request: &v5::Request,
        operation: &v5::OperationDescriptor,
        value: &Value,
        fixture: &Fixture,
    ) {
        let public = operation.diagnostic_name == "event.subscribe";
        let id = format!("sub-{}", request.request_id);
        self.reply(request, operation, Ok(json!({"subscription_id":id})));
        let scope = if public {
            v5::EventSubscribeRequest::decode(request.payload.as_slice())
                .unwrap()
                .scope
        } else {
            request.scope.clone()
        };
        self.connection
            .accept_subscription(
                &request.request_id,
                id.clone(),
                scope.clone(),
                0,
                Direction::Send,
                None,
            )
            .unwrap();
        if public {
            self.open.insert(id.clone());
            self.public = Some((id, scope));
            return;
        }
        let session = value["params"]["sessionID"].as_str().unwrap();
        let follow = value["query"]["follow"].as_bool().unwrap_or(false);
        let after = value["query"]["after"].as_u64();
        let log = fixture
            .logs
            .get(session)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let seq = log
            .last()
            .and_then(|event| event["durable"]["seq"].as_u64());
        let sync = synced(session, seq);
        let scripted = fixture.script.as_ref().map(|script| {
            script
                .streams
                .borrow_mut()
                .pop_front()
                .expect("unexpected log subscription")
        });
        let retained = log
            .iter()
            .filter(|entry| {
                let seq = entry["durable"]["seq"].as_u64().unwrap();
                after.is_none_or(|after| seq > after)
                    && !(fixture.prune_proof && after == Some(1) && seq == 2)
            })
            .chain([&sync]);
        let entries: Vec<&Value> = match &scripted {
            Some(entries) => entries.iter().collect(),
            None => retained.collect(),
        };
        for entry in entries {
            let seq = entry["durable"]["seq"]
                .as_u64()
                .or_else(|| entry["seq"].as_u64())
                .unwrap_or(0);
            self.connection
                .enqueue_event(
                    v5::EventRecord {
                        event_id: entry["id"].as_str().unwrap_or("evt_sync").into(),
                        created_ms: entry["created"].as_i64().unwrap_or(0),
                        durable: Some(v5::DurablePosition {
                            aggregate_id: session.into(),
                            sequence: seq,
                            version: 1,
                        }),
                        event: payload("ycoding.v5.SessionLogItem", entry),
                    },
                    EventMetadata {
                        subscription_id: id.clone(),
                        scope: scope.clone(),
                        source_epoch: SOURCE.into(),
                        message_id: None,
                        priority: v5::PriorityMode::Interactive,
                    },
                    0,
                )
                .unwrap();
        }
        self.flush();
        if fixture.follow_live && follow && session == ROOT {
            let started = event(ROOT, 1, "session.execution.started", json!({}));
            let replied = json!({"id":"evt_permission_reply","created":2000,"sourceEpoch":SOURCE,"type":"permission.replied","data":{"sessionID":ROOT,"requestID":"per_fixture","reply":"once"}});
            let (public, public_scope) = self.public.as_ref().unwrap();
            for (entry, subscription, scope, event_type, durable) in [
                (
                    &started,
                    &id,
                    &scope,
                    "ycoding.v5.SessionLogItem",
                    Some(v5::DurablePosition {
                        aggregate_id: ROOT.into(),
                        sequence: 1,
                        version: 1,
                    }),
                ),
                (
                    &replied,
                    public,
                    public_scope,
                    "ycoding.v5.PublicEvent",
                    None,
                ),
            ] {
                self.connection
                    .enqueue_event(
                        v5::EventRecord {
                            event_id: entry["id"].as_str().unwrap().into(),
                            created_ms: entry["created"].as_i64().unwrap(),
                            durable,
                            event: payload(event_type, entry),
                        },
                        EventMetadata {
                            subscription_id: subscription.clone(),
                            scope: scope.clone(),
                            source_epoch: SOURCE.into(),
                            message_id: None,
                            priority: v5::PriorityMode::Interactive,
                        },
                        0,
                    )
                    .unwrap();
            }
            self.flush();
        }
        if let Some(entries) = &scripted {
            let stays_open = fixture
                .script
                .as_ref()
                .is_some_and(|script| script.stop_at.is_some());
            if !stays_open && entries.iter().all(|entry| entry["sourceEpoch"] == SOURCE) {
                self.cut = Some(id);
            }
        } else if !follow {
            self.end(id);
        } else {
            self.open.insert(id);
        }
    }

    fn end(&mut self, id: String) {
        self.queue(
            v5::LedgerClass::Event,
            v5::frame::Body::StreamEnd(v5::StreamEnd {
                subscription_id: id,
            }),
        );
        self.flush();
    }

    fn report_neon_context(&mut self) {
        let entry = json!({"id":"evt_neon_context","type":"session.diagnostics.updated","created":3000,"sourceEpoch":SOURCE,
        "data":{"sessionID":ROOT,"diagnostics":{
            "model":{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"},
            "context":{"total":42000,"limit":1048576},
            "tokens":{"uncachedInput":0,"output":0,"reasoning":0,"cacheRead":0,"cacheWrite":0},
            "cache":{"eligible":0,"mechanism":"provider-reported","readReported":false,"writeReported":false}
        }}});
        self.public_event(&entry);
    }

    fn register_track(&mut self, name: String, publisher: ycoding_moq::TrackPublisher) {
        self.tracks.insert(name.clone(), publisher);
        if let Some(pending) = self.pending_track_events.remove(&name) {
            for entry in pending {
                self.send_track_event(&name, &entry);
            }
        }
    }

    fn send_track_event(&mut self, track: &str, entry: &Value) {
        let Some(publisher) = self.tracks.get(track) else {
            self.pending_track_events
                .entry(track.to_owned())
                .or_default()
                .push(entry.clone());
            return;
        };
        let ordinal = self.track_ordinals.entry(track.to_owned()).or_insert(0);
        *ordinal += 1;
        let scope = track
            .strip_prefix("session/")
            .and_then(|rest| rest.strip_suffix("/live"))
            .map(|session| v5::Scope {
                target: Some(v5::scope::Target::Session(session.to_owned())),
            })
            .unwrap_or(v5::Scope {
                target: Some(v5::scope::Target::Machine(v5::Empty {})),
            });
        let frame = v5::Frame {
            revision: limits::REVISION as u32,
            connection_epoch: Some(EPOCH.into()),
            ledger: Some(v5::LedgerClass::Event as i32),
            delivery_ordinal: Some(*ordinal),
            tiny_consumed_through: None,
            body: Some(v5::frame::Body::EventBatch(v5::EventBatch {
                subscription_id: format!("track:{track}"),
                scope,
                source_epoch: SOURCE.into(),
                events: vec![v5::EventRecord {
                    event_id: entry["id"].as_str().unwrap().into(),
                    created_ms: entry["created"].as_i64().unwrap(),
                    durable: None,
                    event: payload("ycoding.v5.PublicEvent", entry),
                }],
            })),
        }
        .encode_to_vec();
        let _ = publisher.send(frame);
    }

    fn public_event(&mut self, entry: &Value) {
        if let Some((subscription, scope)) = self.public.as_ref() {
            self.connection
                .enqueue_event(
                    v5::EventRecord {
                        event_id: entry["id"].as_str().unwrap().into(),
                        created_ms: entry["created"].as_i64().unwrap(),
                        durable: None,
                        event: payload("ycoding.v5.PublicEvent", entry),
                    },
                    EventMetadata {
                        subscription_id: subscription.clone(),
                        scope: scope.clone(),
                        source_epoch: SOURCE.into(),
                        message_id: None,
                        priority: v5::PriorityMode::Interactive,
                    },
                    0,
                )
                .unwrap();
            self.flush();
            return;
        }
        let session = entry["data"]["sessionID"]
            .as_str()
            .or_else(|| entry["data"]["form"]["sessionID"].as_str())
            .unwrap_or(ROOT);
        let track = format!("session/{session}/live");
        self.send_track_event(&track, entry);
    }
}

async fn run(
    args: &[&str],
    fixture: Fixture,
    cancel_on_delivery: bool,
) -> (std::process::Output, Vec<(String, Value)>) {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let health = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = health.local_addr().unwrap();
    let document = json!({"healthy":true,"version":option_env!("YCODING_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),"pid":1,"sourceEpoch":SOURCE,"moq":{"port":listener.port(),"certificateSha256":listener.certificate_sha256()}}).to_string();
    let health_server = async {
        let (mut stream, _) = health.accept().await.unwrap();
        let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
        let count = res.unwrap();
        assert!(String::from_utf8_lossy(&buffer[..count]).starts_with("GET /api/health "));
        stream
            .write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{document}",
                document.len()
            ))
            .await
            .0
            .unwrap();
    };
    #[cfg(unix)]
    let pending_seen = maitake_sync::WaitQueue::new();
    #[cfg(unix)]
    let snapshot_ready = maitake_sync::WaitQueue::new();
    #[cfg(unix)]
    let live_form_transition = maitake_sync::WaitQueue::new();
    let requests = RefCell::new(Vec::new());
    let peer = async {
        let incoming = listener.accept().await.unwrap();
        let options = if fixture.script.is_some() {
            ycoding_moq::Options::legacy(limits::CLIENT_FRAME_BYTES)
        } else {
            ycoding_moq::Options::new(limits::CLIENT_FRAME_BYTES)
        };
        let mut socket = incoming.accept_with_options(options).await.unwrap();
        let track_requests = socket.take_track_requests();
        let tracks = socket.mapping() == ycoding_moq::Mapping::Tracks;
        let connection = Connection::new(
            Config {
                local_role: v5::PeerRole::Server,
                peer_role: v5::PeerRole::LocalClient,
                source_epoch: SOURCE.into(),
                connection_epoch: EPOCH.into(),
                budgets: Budgets {
                    interactive_coalesce_ms: 0,
                    ..Budgets::default()
                },
                authorized_sessions: BTreeSet::new(),
                authorized_workspaces: BTreeSet::new(),
                reservation: None,
                event_types: BTreeSet::from([
                    "ycoding.v5.SessionLogItem".into(),
                    "ycoding.v5.PublicEvent".into(),
                    "ycoding.v5.IndexNotice".into(),
                ]),
                tracks,
            },
            OPERATIONS.clone(),
            0,
        )
        .unwrap();
        let mut peer = Peer {
            socket,
            connection,
            public: None,
            open: BTreeSet::new(),
            tracks: HashMap::new(),
            track_ordinals: HashMap::new(),
            pending_track_events: HashMap::new(),
            cut: None,
            transfer: None,
        };
        let mut sends = Vec::new();
        let (mut snapshots, mut activity) = (0, 0);
        let form = json!({"id":"frm_live_terminal","sessionID":ROOT,"title":"Input arrived while editing",
            "fields":[{"key":"label","title":"Live label","type":"string","required":true}]});
        let mut form_open = false;
        loop {
            #[cfg(unix)]
            let incoming = select! {
                track_req = async {
                    match track_requests.as_ref() {
                        Some(rx) => match rx.recv().await {
                            Ok(req) => req,
                            Err(_) => std::future::pending().await,
                        },
                        None => std::future::pending().await,
                    }
                }.fuse() => {
                    let name = track_req.track().to_owned();
                    let publisher = track_req.accept(1);
                    requests
                        .borrow_mut()
                        .push(("track.subscribe".to_owned(), json!({"track": name})));
                    peer.register_track(name, publisher);
                    continue;
                }
                _ = async {
                    if fixture.live_session_form {
                        let _ = live_form_transition.wait().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }.fuse() => {
                    form_open = !form_open;
                    let entry = if form_open {
                        json!({"id":"evt_live_form","created":4000,"sourceEpoch":SOURCE,
                            "type":"form.created","data":{"form":form}})
                    } else {
                        json!({"id":"evt_settled_form","created":5000,"sourceEpoch":SOURCE,
                            "type":"form.replied","data":{"sessionID":ROOT,"id":form["id"],"answer":{"label":"external"}}})
                    };
                    peer.public_event(&entry);
                    continue;
                }
                _ = async {
                    if fixture.saved_session {
                        let _ = pending_seen.wait().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }.fuse() => return,
                incoming = peer.socket.recv().fuse() => incoming,
            };
            #[cfg(not(unix))]
            let incoming = select! {
                track_req = async {
                    match track_requests.as_ref() {
                        Some(rx) => match rx.recv().await {
                            Ok(req) => req,
                            Err(_) => std::future::pending().await,
                        },
                        None => std::future::pending().await,
                    }
                }.fuse() => {
                    let name = track_req.track().to_owned();
                    let publisher = track_req.accept(1);
                    requests
                        .borrow_mut()
                        .push(("track.subscribe".to_owned(), json!({"track": name})));
                    peer.register_track(name, publisher);
                    continue;
                }
                incoming = peer.socket.recv().fuse() => incoming,
            };
            let Incoming::Frame(bytes) = incoming else {
                break;
            };
            let token = peer.connection.admit_incoming(bytes.len() as u64).unwrap();
            let frame = ycoding_protocol::decode_strict::<v5::Frame>(&bytes).unwrap();
            let ordinal = frame.delivery_ordinal;
            let is_request = matches!(frame.body, Some(v5::frame::Body::Request(_)));
            let actions = peer.connection.accept_incoming(&token, frame, 0).unwrap();
            if is_request {
                peer.connection
                    .consume(v5::LedgerClass::Normal, ordinal.unwrap(), 0)
                    .unwrap();
            }
            for action in actions {
                if let Decision::Request(request) = action {
                    let operation = OPERATIONS
                        .iter()
                        .find(|op| op.operation_id == request.operation_id)
                        .unwrap();
                    let name = operation.diagnostic_name.as_str();
                    let value =
                        domain_json::decode(&operation.request_type, &request.payload).unwrap();
                    let value: Value = serde_json::from_str(&ycoding_schema::stringify_json(
                        &ycoding_client::to_json(value).unwrap(),
                    ))
                    .unwrap();
                    requests.borrow_mut().push((name.to_owned(), value.clone()));
                    if fixture.review_form
                        && matches!(name, "session.form.list" | "session.form.reply")
                    {
                        let Some(v5::scope::Target::GlobalForm(scope)) = &request.scope.target
                        else {
                            panic!("Location Form operation requires GlobalForm scope");
                        };
                        assert_eq!(value["params"]["sessionID"], "global");
                        assert_eq!(
                            scope.directory.encoding,
                            Some(v5::lossless_string::Encoding::Utf8(
                                std::env::current_dir()
                                    .unwrap()
                                    .canonicalize()
                                    .unwrap()
                                    .to_str()
                                    .unwrap()
                                    .into()
                            ))
                        );
                        assert_eq!(
                            scope
                                .workspace_id
                                .as_ref()
                                .and_then(|id| id.encoding.as_ref()),
                            Some(&v5::lossless_string::Encoding::Utf8(FORM_WORKSPACE.into()))
                        );
                    }
                    if matches!(name, "event.subscribe" | "session.log") {
                        peer.stream(&request, operation, &value, &fixture);
                    } else if name == "event.unsubscribe" {
                        let id = value["subscription_id"].as_str().unwrap();
                        peer.reply(&request, operation, Ok(json!({"data":{}})));
                        if peer.open.remove(id) {
                            peer.end(id.into());
                        }
                    } else if let Some(script) = &fixture.script
                        && name == "session.log.read"
                    {
                        let page = script.pages.borrow_mut().pop_front();
                        match page.expect("unexpected log page read") {
                            Ok(page) => peer.page(&request, operation, page),
                            Err(refusal) => peer.reply(&request, operation, Err(refusal)),
                        }
                    } else if fixture.api {
                        assert_eq!(
                            request.scope.target,
                            Some(v5::scope::Target::Session(ROOT.into()))
                        );
                        peer.reply(&request, operation, Ok(api_result(name)));
                    } else if fixture.live_session_form
                        && name == "session.form.list"
                        && value["params"]["sessionID"] == ROOT
                    {
                        assert_eq!(value, json!({"params":{"sessionID":ROOT}}));
                        let data = if form_open {
                            vec![form.clone()]
                        } else {
                            vec![]
                        };
                        peer.reply(&request, operation, Ok(json!({"data":data})));
                    } else if fixture.live_session_form && name == "session.permission.list" {
                        assert_eq!(
                            value,
                            json!({"params":{"sessionID":ROOT},"query":{"family":true}})
                        );
                    } else if fixture.saved_session && name == "session.active" {
                        assert_eq!(value, json!({}));
                        activity += 1;
                        if !fixture.fail_saved_session {
                            peer.report_neon_context();
                        } else if activity <= 2 {
                            peer.reply(&request, operation, Err(json!({"_tag":"InvalidRequestError","message":"synthetic private detail"})));
                        } else {
                            peer.reply(&request, operation, Ok(json!({"data":{}})));
                        }
                    } else if let Some(answer) = fixture.handle(name, &value, &mut sends) {
                        #[cfg(unix)]
                        if fixture.review_form && name == "session.form.reply" {
                            pending_seen.wait().await.unwrap();
                        }
                        if fixture.saved_session && name == "session.snapshot" {
                            snapshots += 1;
                            if fixture.fail_saved_session && snapshots == 1 {
                                peer.reply(&request, operation, Err(json!({"_tag":"InvalidRequestError","message":"synthetic private detail"})));
                                continue;
                            }
                            #[cfg(unix)]
                            if !fixture.fail_saved_session {
                                snapshot_ready.wait().await.unwrap();
                            }
                        }
                        peer.reply(&request, operation, answer);
                    }
                } else if matches!(action, Decision::Closed(_)) {
                    return;
                }
            }
            peer.feed();
            peer.flush();
            if let Some(id) = peer.cut.take() {
                compio::time::sleep(Duration::from_millis(250)).await;
                peer.end(id);
            }
        }
    };
    let command = async {
        #[cfg(unix)]
        if fixture.live_session_form {
            return review_terminal::live_session_form(
                address,
                &snapshot_ready,
                &live_form_transition,
            )
            .await;
        }
        #[cfg(unix)]
        if fixture.saved_session {
            return review_terminal::saved_session(
                address,
                &snapshot_ready,
                &pending_seen,
                fixture.fail_saved_session,
            )
            .await;
        }
        #[cfg(unix)]
        if fixture.in_place_switch {
            return review_terminal::in_place_switch(address).await;
        }
        #[cfg(unix)]
        if fixture.review_form {
            return review_terminal::interact(address, &pending_seen).await;
        }
        let env = IsolatedEnv::new("cli");
        let mut command = env.command();
        command
            .arg(if fixture.api { "api" } else { "decision" })
            .arg(format!("--server=http://{address}"))
            .args(args)
            .stdout(Stdio::piped())
            .unwrap()
            .stderr(Stdio::piped())
            .unwrap();
        let mut child = command.spawn().unwrap();
        struct KillOnDrop(Option<u32>);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                if let Some(pid) = self.0.take() {
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(pid as libc::pid_t, libc::SIGKILL);
                    }
                    #[cfg(not(unix))]
                    let _ = pid;
                }
            }
        }
        let mut guard = KillOnDrop(Some(child.id()));
        let stop_at = fixture.script.as_ref().and_then(|script| script.stop_at);
        if !cancel_on_delivery && !fixture.follow_live && stop_at.is_none() {
            let result = child.wait_with_output().await.unwrap();
            guard.0 = None;
            return result;
        }
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut bytes = Vec::new();
        loop {
            let mut line = Vec::new();
            loop {
                let available = stdout.fill_buf().await.unwrap();
                if available.is_empty() {
                    break;
                }
                let (done, used) = match available.iter().position(|&b| b == b'\n') {
                    Some(pos) => (true, pos + 1),
                    None => (false, available.len()),
                };
                line.extend_from_slice(&available[..used]);
                stdout.consume(used);
                if done {
                    break;
                }
            }
            if line.is_empty() {
                break;
            }
            bytes.extend(&line);
            let followed = line
                .strip_prefix(b"data: ".as_slice())
                .and_then(|line| serde_json::from_slice::<Value>(line).ok())
                .is_some_and(|value| stop_at.is_some_and(|seq| value["durable"]["seq"] == seq));
            if followed {
                #[cfg(unix)]
                assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGKILL) }, 0);
                #[cfg(not(unix))]
                let _ = child.kill();
                break;
            }
            if serde_json::from_slice::<Value>(&line).is_ok_and(|value| {
                value["kind"] == "delivery" && value["outcome"] == "delivered"
                    || fixture.follow_live && value["kind"] == "heartbeat"
            }) {
                #[cfg(unix)]
                assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
                #[cfg(not(unix))]
                let _ = child.kill();
                break;
            }
        }
        let BufResult(res, tail) = stdout.read_to_end(Vec::new()).await;
        res.unwrap();
        bytes.extend(tail);
        let mut result = child.wait_with_output().await.unwrap();
        guard.0 = None;
        result.stdout = bytes;
        result
    };
    let workflow = async {
        let mut health_server = Box::pin(health_server).fuse();
        let mut peer = Box::pin(peer).fuse();
        let mut command = Box::pin(command).fuse();
        select! {
            output = command => output,
            () = health_server => select_biased! {
                () = peer => command.await,
                output = command => output,
            },
        }
    };
    let output = timeout(Duration::from_secs(12), Box::pin(workflow))
        .await
        .unwrap_or_else(|_| {
            panic!(
                "Decision command did not exit: {args:?}; requests: {:?}",
                requests.borrow()
            )
        });
    (output, requests.into_inner())
}

fn output(result: &std::process::Output, exit: i32) -> Value {
    assert_eq!(
        result.status.code(),
        Some(exit),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn api_result(operation: &str) -> Value {
    match operation {
        "session.capturedChanges.list" => json!({"data":[]}),
        "session.team.shell.list" => json!({"data":[],"truncated":false}),
        _ => panic!("unexpected operation {operation}"),
    }
}

#[compio::test]
async fn api_selects_the_session_for_operations_whose_parameters_do_not_name_one() {
    for (operation, request) in [
        ("session.capturedChanges.list", json!({"payload":{}})),
        ("session.team.shell.list", json!({"additions":true})),
    ] {
        let (result, calls) = run(
            &[operation, "--param", "sessionID=ses_root"],
            Fixture {
                api: true,
                ..Default::default()
            },
            false,
        )
        .await;
        assert_eq!(output(&result, 0), api_result(operation));
        assert_eq!(calls, [(operation.to_owned(), request)]);
    }
}

#[test]
fn api_requires_the_session_selector_and_refuses_other_parameters() {
    const CHANGES: &str = "session.capturedChanges.list";
    for (args, expected) in [
        (&[CHANGES][..], "Missing Session selector"),
        (
            &[CHANGES, "--param", "sessionID="],
            "Missing Session selector",
        ),
        (
            &[CHANGES, "--param", "sessionID=ses_root", "--param", "x=1"],
            "Unknown query parameter: x",
        ),
        (
            &[CHANGES, "--param", "parentID=ses_root"],
            "Unknown query parameter: parentID",
        ),
        (
            &["coordination.list", "--param", "sessionID=ses_root"],
            "Unknown query parameter: sessionID",
        ),
    ] {
        let env = IsolatedEnv::new("api-refusal");
        let output = Command::new(&env.bin)
            .args(["api", "--server=http://127.0.0.1:9"])
            .args(args)
            .env("HOME", &env.home)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(expected), "{args:?}: {error}");
    }
}

#[compio::test]
async fn decision_list_uses_typed_peer_for_json_and_exact_shell_text() {
    let (result, calls) = run(
        &["list", "--json"],
        Fixture {
            decisions: vec![item(ROOT)],
            ..Default::default()
        },
        false,
    )
    .await;
    assert_eq!(output(&result, 0), json!([item(ROOT)]));
    assert_eq!(calls, [("decision.list".into(), json!({}))]);
    let (text, _) = run(
        &["list"],
        Fixture {
            decisions: vec![item(ROOT)],
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(text.status.success() && text.stderr.is_empty());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("Fixture (ses_root)  /synthetic/with space"));
    assert!(text.contains("Reply [template]: ycoding api session.permission.reply --param sessionID=ses_root --param requestID=per_fixture --data '{\"reply\":\"a'\\''b\"}'\n    Replace the reply"));
}

#[compio::test]
async fn decision_watch_correlates_retained_start_and_never_borrows_later_response() {
    for prune in [false, true] {
        let log = vec![
            event(ROOT, 2, "session.execution.started", json!({})),
            event(
                ROOT,
                3,
                "session.input.promoted",
                json!({"inputID":"msg_input"}),
            ),
            event(ROOT, 4, "session.execution.succeeded", json!({})),
            event(ROOT, 5, "session.execution.started", json!({})),
            event(ROOT, 6, "session.execution.succeeded", json!({})),
        ];
        let (result, calls) = run(
            &[
                "watch",
                ROOT,
                "--input",
                "msg_input",
                "--after",
                "2",
                "--json",
                "--timeout",
                "3",
            ],
            Fixture {
                logs: HashMap::from([(ROOT, log)]),
                prune_proof: prune,
                ..Default::default()
            },
            false,
        )
        .await;
        let value = output(&result, 0);
        assert_eq!(value["outcome"], "settled");
        assert_eq!(value["after"], 4);
        assert_eq!(value["work"]["state"], "incomplete");
        assert!(
            !value["resume"]
                .as_array()
                .unwrap()
                .contains(&json!("--input"))
        );
        assert!(calls.iter().any(|(name, req)| name == "session.log"
            && req["query"]["after"] == 1
            && req["query"]["follow"] == false));
        if prune {
            assert_eq!(
                value["execution"],
                json!({"status":"unknown","inputIDs":["msg_input"]})
            );
        } else {
            assert_eq!(
                value["execution"],
                json!({"status":"succeeded","inputIDs":["msg_input"],"startedAt":"1970-01-01T00:00:02.000Z","settledAt":"1970-01-01T00:00:04.000Z","startEvent":{"id":"evt_ses_root_2","seq":2},"endEvent":{"id":"evt_ses_root_4","seq":4},"response":"Final answer."})
            );
        }
    }
}

#[compio::test]
async fn decision_watch_family_replays_checkpoint_and_scopes_decisions() {
    let logs = || {
        HashMap::from([
            (
                ROOT,
                vec![event(
                    ROOT,
                    0,
                    "session.agent.selected",
                    json!({"agent":"build"}),
                )],
            ),
            (
                CHILD,
                vec![event(CHILD, 1, "session.execution.succeeded", json!({}))],
            ),
        ])
    };
    let args = [
        "watch",
        ROOT,
        "--family",
        "--after",
        "0",
        "--checkpoint",
        CHECKPOINT,
        "--timeout",
        "5",
        "--json",
    ];
    let (child, calls) = run(
        &args,
        Fixture {
            logs: logs(),
            family: true,
            ..Default::default()
        },
        false,
    )
    .await;
    let child = output(&child, 0);
    assert_eq!(child["outcome"], "family");
    assert_eq!(child["after"], 0);
    assert_eq!(
        child["changes"],
        json!([{"sessionID":CHILD,"type":"session.execution.succeeded","id":"evt_ses_child_1","seq":1}])
    );
    let checkpoint = child["checkpoint"].as_str().unwrap();
    assert_ne!(checkpoint, CHECKPOINT);
    assert!(calls.iter().any(|(n, req)| n == "session.log"
        && req["params"]["sessionID"] == CHILD
        && req["query"]["after"] == 0));
    let (timeout, calls) = run(
        &[
            "watch",
            ROOT,
            "--family",
            "--checkpoint",
            checkpoint,
            "--timeout",
            "1",
            "--json",
        ],
        Fixture {
            logs: logs(),
            family: true,
            ..Default::default()
        },
        false,
    )
    .await;
    let timeout = output(&timeout, 3);
    assert_eq!(timeout["progress"]["state"], "idle");
    assert!(calls.iter().any(|(n, req)| n == "session.log"
        && req["params"]["sessionID"] == CHILD
        && req["query"]["after"] == 1));
    let (pending, _) = run(
        &args,
        Fixture {
            logs: logs(),
            family: true,
            decisions: vec![item(CHILD), item("ses_other"), item(CHILD)],
            ..Default::default()
        },
        false,
    )
    .await;
    assert_eq!(output(&pending, 2)["decisions"], json!([item(CHILD)]));
    let (single, _) = run(
        &["watch", ROOT, "--timeout", "1", "--json"],
        Fixture {
            decisions: vec![item(ROOT), item(CHILD)],
            ..Default::default()
        },
        false,
    )
    .await;
    assert_eq!(output(&single, 2)["decisions"], json!([item(ROOT)]));
}

#[compio::test]
async fn decision_watch_expiry_and_canonical_errors_leave_stdout_unambiguous() {
    let (timeout, _) = run(
        &["watch", ROOT, "--timeout", "1", "--json"],
        Fixture {
            stall: Some("session.active"),
            ..Default::default()
        },
        false,
    )
    .await;
    let timeout = output(&timeout, 3);
    assert_eq!(timeout["assessment"], "unavailable");
    assert_eq!(timeout["progress"]["state"], "unconfirmed");
    let (missing, calls) = run(
        &["watch", "ses_missing", "--json"],
        Fixture::default(),
        false,
    )
    .await;
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Synthetic Session missing"));
    assert_eq!(
        calls
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["session.get"]
    );
    for (args, error) in [
        (vec!["--follow"], "--follow requires --family"),
        (
            vec!["--family", "--after", "1", "--checkpoint", CHECKPOINT],
            "--after conflicts with checkpoint",
        ),
        (
            vec!["--timeout", "0"],
            "--timeout must be between 1 and 3600",
        ),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ycoding-tui"));
        let result = cmd
            .args(["decision", "watch", ROOT, "--server", "http://127.0.0.1:1"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains(error));
    }
}

#[compio::test]
async fn decision_follow_persists_typed_dot_delivery_and_retains_rejected_batch() {
    let path = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("ycoding-decision-peer-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let path = Directory(path);
    for reject in [false, true] {
        let filename = path.0.join(if reject {
            "reject.json"
        } else {
            "deliver.json"
        });
        let log = vec![event(
            ROOT,
            0,
            "session.agent.selected",
            json!({"agent":"build"}),
        )];
        let (result, calls) = run(
            &[
                "watch",
                ROOT,
                "--family",
                "--follow",
                "--state",
                filename.to_str().unwrap(),
                "--deliver",
                "dot",
                "--timeout",
                "1",
            ],
            Fixture {
                logs: HashMap::from([(ROOT, log)]),
                decisions: vec![item(ROOT)],
                delivery: true,
                reject,
                active_child: true,
                family: true,
                ..Default::default()
            },
            !reject,
        )
        .await;
        assert_eq!(
            result.status.code(),
            Some(i32::from(reject)),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let receipts: Vec<Value> = String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let ready = receipts
            .iter()
            .position(|record| record["kind"] == "ready")
            .unwrap();
        let delivery = receipts
            .iter()
            .position(|record| record["kind"] == "delivery")
            .unwrap();
        assert!(ready < delivery);
        assert!(receipts.iter().any(|record| record["kind"] == "pending"
            && record["id"] == "per_fixture"
            && record.get("decide").is_none()));
        assert!(
            calls
                .iter()
                .filter(|(name, _)| name == "dots.thread.send")
                .all(|(_, body)| body["payload"]["text"]
                    .as_str()
                    .unwrap()
                    .contains("permission per_fixture pending in ses_root."))
        );
        let state: Value = serde_json::from_slice(&std::fs::read(&filename).unwrap()).unwrap();
        assert!(!filename.with_extension("json.lock").exists());
        assert_eq!(state["sourceEpoch"], SOURCE);
        assert_eq!(
            state["cursors"],
            json!([{"sessionID":CHILD},{"sessionID":ROOT,"after":0}])
        );
        let target = &state["delivery"]["targets"][0];
        assert_eq!(target["target"], "dot");
        assert_eq!(target["outbox"], json!([]));
        if reject {
            assert_eq!(
                receipts[delivery]["rejection"],
                json!({"code":-32602,"message":"queue [2Jnot accepted"})
            );
            assert!(String::from_utf8_lossy(&result.stderr).contains("[delivery-failed]"));
            assert_eq!(target["inflight"]["events"][0]["id"], "per_fixture");
        } else {
            assert_eq!(receipts[delivery]["outcome"], "unknown");
            assert_eq!(receipts[delivery + 1]["admission"], "duplicate");
            assert_eq!(
                receipts[delivery]["clientMessageID"],
                receipts[delivery + 1]["clientMessageID"]
            );
            assert!(target.get("inflight").is_none());
            assert_eq!(receipts.last().unwrap()["kind"], "closed");
        }
    }
}

#[compio::test]
async fn decision_watch_timeout_anchor_replays_open_execution_to_settlement() {
    let mut retained = vec![
        event(ROOT, 1, "session.execution.started", json!({})),
        event(
            ROOT,
            2,
            "session.input.promoted",
            json!({"inputID":"msg_input"}),
        ),
    ];
    let (timed_out, _) = run(
        &[
            "watch",
            ROOT,
            "--input",
            "msg_input",
            "--timeout",
            "1",
            "--json",
        ],
        Fixture {
            logs: HashMap::from([(ROOT, retained.clone())]),
            ..Default::default()
        },
        false,
    )
    .await;
    let timed_out = output(&timed_out, 3);
    assert_eq!(timed_out["after"], 0);
    assert_eq!(
        timed_out["progress"],
        json!({"state":"unconfirmed","startedAt":"1970-01-01T00:00:01.000Z","toolCalls":0,"input":"promoted"})
    );
    assert_eq!(timed_out["work"]["state"], "unconfirmed");
    retained.push(event(
        ROOT,
        3,
        "session.execution.interrupted",
        json!({"reason":"user"}),
    ));
    let cursor = timed_out["after"].to_string();
    let (settled, _) = run(
        &[
            "watch",
            ROOT,
            "--input",
            "msg_input",
            "--after",
            &cursor,
            "--timeout",
            "1",
            "--json",
        ],
        Fixture {
            logs: HashMap::from([(ROOT, retained)]),
            ..Default::default()
        },
        false,
    )
    .await;
    let settled = output(&settled, 0);
    assert_eq!(settled["execution"]["status"], "interrupted");
    assert_eq!(settled["execution"]["startEvent"]["seq"], 1);
    assert_eq!(settled["execution"]["endEvent"]["seq"], 3);
    assert_eq!(settled["execution"]["reason"], "user");
}

#[compio::test]
async fn decision_watch_keeps_an_explicit_future_cursor() {
    let (result, calls) = run(
        &[
            "watch",
            ROOT,
            "--family",
            "--after",
            "9",
            "--timeout",
            "1",
            "--json",
        ],
        Fixture {
            logs: HashMap::from([(
                ROOT,
                vec![event(ROOT, 4, "session.execution.succeeded", json!({}))],
            )]),
            ..Default::default()
        },
        false,
    )
    .await;
    let value = output(&result, 3);
    assert_eq!(value["after"], 9);
    assert!(
        calls
            .iter()
            .any(|(name, request)| name == "session.log" && request["query"]["after"] == 4)
    );
    assert!(
        value["resume"]
            .as_array()
            .unwrap()
            .windows(2)
            .any(|args| args == ["--after", "9"])
    );
}

#[compio::test]
async fn decision_watch_rejects_a_checkpoint_ahead_of_retained_history() {
    let (result, calls) = run(
        &[
            "watch",
            ROOT,
            "--family",
            "--checkpoint",
            CHECKPOINT,
            "--input",
            "msg_input",
            "--timeout",
            "1",
            "--json",
        ],
        Fixture::default(),
        false,
    )
    .await;
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("Checkpoint cursor is ahead of current Session history")
    );
    assert!(!calls.iter().any(|(name, _)| name == "session.log"));
}

#[compio::test]
async fn decision_follow_observes_typed_live_log_and_reply_before_cancellation() {
    let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
        "ycoding-decision-observation-{}",
        std::process::id()
    ));
    std::fs::create_dir(&path).unwrap();
    let filename = path.join("state.json");
    let (result, requests) = run(
        &[
            "watch",
            ROOT,
            "--family",
            "--follow",
            "--state",
            filename.to_str().unwrap(),
            "--timeout",
            "1",
        ],
        Fixture {
            logs: HashMap::from([(
                ROOT,
                vec![event(
                    ROOT,
                    0,
                    "session.agent.selected",
                    json!({"agent":"build"}),
                )],
            )]),
            decisions: vec![item(ROOT)],
            follow_live: true,
            ..Default::default()
        },
        false,
    )
    .await;
    let saved = std::fs::read(&filename);
    let locked = filename.with_extension("json.lock").exists();
    std::fs::remove_dir_all(&path).unwrap();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!locked);
    assert!(
        !requests
            .iter()
            .any(|(name, _)| name.starts_with("dots.") || name.ends_with(".reply"))
    );
    let lines: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for (kind, id) in [
        ("pending", "per_fixture"),
        ("durable", "evt_ses_root_1"),
        ("reply-observed", "per_fixture"),
    ] {
        assert!(
            lines
                .iter()
                .any(|line| line["kind"] == kind && line["id"] == id),
            "Missing {kind}/{id}: {lines:?}"
        );
    }
    assert_eq!(lines.last().unwrap()["kind"], "closed");
    let saved: Value = serde_json::from_slice(&saved.unwrap()).unwrap();
    assert_eq!(saved["cursors"], json!([{"sessionID":ROOT,"after":1}]));
    assert_eq!(saved["pending"], json!([]));
    assert_eq!(saved["terminalSeen"].as_array().unwrap().len(), 1);
}

#[cfg(unix)]
#[path = "decision_cli/review_terminal.rs"]
mod review_terminal;

fn message(seq: u64, text: &str) -> Value {
    event(
        ROOT,
        seq,
        "session.text.ended",
        json!({"assistantMessageID":"msg_fixture","ordinal":seq,"text":text}),
    )
}

fn large_message(seq: u64) -> Value {
    let text = (0..3 * 1024)
        .map(|block| format!("{block:08}{}", "x".repeat(1016)))
        .collect::<String>();
    assert_eq!(text.len(), 3 * 1024 * 1024);
    message(seq, &text)
}

fn log_page(items: &[&Value], next: Option<u64>, watermark: u64) -> Result<Value, Value> {
    let mut data = json!({"items":items,"watermark":watermark});
    if let Some(next) = next {
        data["next"] = json!(next);
    }
    Ok(json!({ "data": data }))
}

async fn export(
    query: &[&str],
    streams: Vec<Vec<Value>>,
    pages: Vec<Result<Value, Value>>,
) -> (std::process::Output, Vec<(String, Value)>) {
    let mut args = vec!["session.log", "--param", "sessionID=ses_root"];
    for parameter in query {
        args.extend(["--param", *parameter]);
    }
    run(
        &args,
        Fixture {
            api: true,
            script: Some(LogScript {
                streams: RefCell::new(streams.into()),
                pages: RefCell::new(pages.into()),
                stop_at: None,
            }),
            ..Default::default()
        },
        false,
    )
    .await
}

fn printed(result: &std::process::Output) -> Vec<Value> {
    String::from_utf8(result.stdout.clone())
        .unwrap()
        .split_terminator("\n\n")
        .map(|line| serde_json::from_str(line.strip_prefix("data: ").unwrap()).unwrap())
        .collect()
}

fn queries(calls: &[(String, Value)], operation: &str) -> Vec<Value> {
    calls
        .iter()
        .filter(|(name, _)| name == operation)
        .map(|(_, request)| request["query"].clone())
        .collect()
}

fn succeeded(result: &std::process::Output) {
    let error = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(0), "{error}");
    assert!(error.is_empty(), "{error}");
}

fn failed(result: &std::process::Output, message: &str) {
    let error = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(1), "{error}");
    assert!(error.contains(message), "{error}");
}

#[compio::test]
async fn api_log_export_reads_the_rest_after_a_cut_before_or_after_a_large_event() {
    let (first, large, third, fourth) = (
        message(1, "first"),
        large_message(2),
        message(3, "third"),
        message(4, "fourth"),
    );
    let (result, calls) = export(
        &[],
        vec![vec![first.clone()]],
        vec![
            log_page(&[&large], Some(2), 4),
            log_page(&[&third, &fourth], None, 4),
        ],
    )
    .await;
    succeeded(&result);
    let lines = printed(&result);
    assert_eq!(
        lines,
        [
            first,
            large,
            third.clone(),
            fourth.clone(),
            synced(ROOT, Some(4))
        ]
    );
    assert_eq!(
        queries(&calls, "session.log.read"),
        [json!({"after":1,"limit":16}), json!({"after":2,"limit":16})]
    );

    let (result, calls) = export(
        &["after=2"],
        vec![vec![]],
        vec![log_page(&[&third, &fourth], None, 4)],
    )
    .await;
    succeeded(&result);
    assert_eq!(printed(&result), [third, fourth, synced(ROOT, Some(4))]);
    assert_eq!(
        queries(&calls, "session.log.read"),
        [json!({"after":2,"limit":16})]
    );
}

#[compio::test]
async fn api_log_follow_repeats_nothing_across_cuts_and_ends_when_a_round_brings_nothing() {
    let (first, large, third, live) = (
        message(1, "first"),
        large_message(2),
        message(3, "third"),
        message(4, "live"),
    );
    let (result, calls) = export(
        &["follow=true"],
        vec![
            vec![first.clone()],
            vec![],
            vec![synced(ROOT, Some(3)), live.clone()],
            vec![synced(ROOT, Some(4))],
        ],
        vec![
            log_page(&[&large], None, 2),
            log_page(&[&third], None, 3),
            log_page(&[], None, 4),
            log_page(&[], None, 4),
        ],
    )
    .await;
    failed(&result, "stream ended without a complete replay");
    assert_eq!(
        printed(&result),
        [first, large, third, synced(ROOT, Some(3)), live]
    );
    assert_eq!(
        queries(&calls, "session.log"),
        [
            json!({"follow":true}),
            json!({"follow":true,"after":2}),
            json!({"follow":true,"after":3}),
            json!({"follow":true,"after":4}),
        ]
    );
}

#[compio::test]
async fn api_log_export_stops_when_the_source_epoch_changes() {
    for follow in ["follow=false", "follow=true"] {
        let first = message(1, "first");
        let mut replaced = message(2, "another runtime");
        replaced["sourceEpoch"] = json!("replaced-source");
        let (result, calls) = export(
            &[follow],
            vec![vec![first.clone(), replaced]],
            vec![log_page(&[], None, 2)],
        )
        .await;
        failed(&result, "event source changed");
        let lines = printed(&result);
        assert!(lines.is_empty() || lines == [first], "{follow}: {lines:?}");
        assert!(queries(&calls, "session.log.read").is_empty(), "{follow}");
    }

    let (first, mut replaced) = (message(1, "first"), message(2, "another runtime"));
    replaced["sourceEpoch"] = json!("replaced-source");
    let (result, _) = export(
        &[],
        vec![vec![first.clone()]],
        vec![log_page(&[&replaced], None, 2)],
    )
    .await;
    failed(
        &result,
        "The runtime restarted while the log was being read",
    );
    assert_eq!(printed(&result), [first]);
}

#[compio::test]
async fn api_log_export_passes_excluded_events_and_refuses_a_page_that_does_not_advance() {
    let sixth = message(6, "sixth");
    let (result, calls) = export(
        &["after=1"],
        vec![vec![]],
        vec![log_page(&[], Some(5), 9), log_page(&[&sixth], None, 9)],
    )
    .await;
    succeeded(&result);
    assert_eq!(printed(&result), [sixth.clone(), synced(ROOT, Some(9))]);
    assert_eq!(
        queries(&calls, "session.log.read"),
        [json!({"after":1,"limit":16}), json!({"after":5,"limit":16})]
    );

    for (items, next) in [(vec![], 4), (vec![], 2), (vec![&sixth], 5)] {
        let (result, calls) = export(
            &["after=4"],
            vec![vec![]],
            vec![log_page(&items, Some(next), 9)],
        )
        .await;
        failed(&result, "did not advance");
        assert!(printed(&result).is_empty(), "next {next}");
        assert_eq!(queries(&calls, "session.log.read").len(), 1, "next {next}");
    }
}

#[compio::test]
async fn api_log_export_fails_when_the_rest_cannot_be_read() {
    for follow in ["follow=false", "follow=true"] {
        let first = message(1, "first");
        let (result, _) = export(
            &[follow],
            vec![vec![first.clone()]],
            vec![Err(
                json!({"_tag":"SessionNotFoundError","sessionID":ROOT,"message":"Session not found"}),
            )],
        )
        .await;
        failed(&result, "SessionNotFoundError");
        let stdout = String::from_utf8(result.stdout).unwrap();
        let printed: Value = stdout
            .split("\n\n")
            .next()
            .and_then(|line| line.strip_prefix("data: "))
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or_else(|| panic!("{follow}: {stdout}"));
        assert_eq!(printed, first, "{follow}");
        assert!(!stdout.contains("log.synced"), "{follow}: {stdout}");
    }
}

#[compio::test]
async fn api_log_export_prints_nothing_from_a_page_with_a_foreign_or_unordered_event() {
    let (first, second, third) = (
        message(1, "first"),
        message(2, "second"),
        message(3, "third"),
    );
    let foreign = event(
        CHILD,
        3,
        "session.text.ended",
        json!({"assistantMessageID":"msg_fixture","ordinal":3,"text":"foreign"}),
    );
    for (items, refusal) in [
        ([&second, &foreign], "another Session"),
        ([&second, &second], "out of order"),
        ([&third, &second], "out of order"),
        ([&first, &second], "out of order"),
    ] {
        let (result, _) = export(
            &[],
            vec![vec![first.clone()]],
            vec![log_page(&items, None, 3)],
        )
        .await;
        failed(&result, refusal);
        assert_eq!(printed(&result), std::slice::from_ref(&first), "{refusal}");
    }
}

#[compio::test]
async fn api_log_follow_prints_live_events_after_one_marker_until_it_is_stopped() {
    let (first, second, third) = (
        message(1, "first"),
        message(2, "second"),
        message(3, "third"),
    );
    let stream = vec![
        first.clone(),
        synced(ROOT, Some(1)),
        second.clone(),
        third.clone(),
    ];
    let (result, calls) = run(
        &[
            "session.log",
            "--param",
            "sessionID=ses_root",
            "--param",
            "follow=true",
        ],
        Fixture {
            api: true,
            script: Some(LogScript {
                streams: RefCell::new(vec![stream].into()),
                pages: RefCell::new(VecDeque::new()),
                stop_at: Some(3),
            }),
            ..Default::default()
        },
        false,
    )
    .await;
    assert_eq!(result.status.code(), None, "the follower ended by itself");
    assert_eq!(
        printed(&result),
        [first, synced(ROOT, Some(1)), second, third]
    );
    assert!(queries(&calls, "session.log.read").is_empty());
}
