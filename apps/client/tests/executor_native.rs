use compio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};
use prost::Message;
use serde_json::json;
use std::{collections::BTreeSet, path::PathBuf, time::Duration};
use ycoding_client::{
    Domain,
    executor::{Backend, Error, NativeExecutor, Operation, PromptDelivery, SessionRead},
};
use ycoding_moq::{Carrier, Incoming, Listener};
use ycoding_protocol::{
    OPERATIONS,
    connection::{Budgets, Config, Connection, Decision},
    decode_lossless, decode_strict, limits, v5,
};

const PASSWORD: &str = "native-test-only";
const AUTHORIZATION: &str = "Basic eWNvZGluZzpuYXRpdmUtdGVzdC1vbmx5";
const SOURCE: &str = "fixture-source";
const SESSION: &str = "ses_fixture";
const LIMIT: Duration = Duration::from_secs(10);

struct Fixture {
    scratch: tempfile::TempDir,
    health: TcpListener,
    moq: Listener,
}

impl Fixture {
    async fn bind() -> Self {
        Self {
            scratch: tempfile::tempdir().unwrap(),
            health: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            moq: Listener::bind("127.0.0.1".parse().unwrap()).unwrap(),
        }
    }

    fn registration(&self) -> PathBuf {
        let file = self.scratch.path().join("service.json");
        std::fs::write(
            &file,
            json!({
                "url":format!("http://{}", self.health.local_addr().unwrap()), "id":SOURCE,
                "version":"contract-fixture", "pid":107, "password":PASSWORD,
            })
            .to_string(),
        )
        .unwrap();
        file
    }

    async fn health(&self) {
        let (mut stream, _) = self.health.accept().await.unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            assert!(header.len() < 8192);
            header.push(stream.read_u8().await.unwrap());
        }
        let header = std::str::from_utf8(&header).unwrap();
        assert!(header.starts_with("GET /api/health HTTP/1.1\r\n"));
        assert_eq!(
            header.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("authorization")
                    .then(|| value.trim())
            }),
            Some(AUTHORIZATION)
        );
        let body =
            json!({"healthy":true, "sourceEpoch":SOURCE, "pid":107, "version":"contract-fixture",
            "moq":{"port":self.moq.port(),"certificateSha256":self.moq.certificate_sha256()}})
            .to_string();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(reply.into_bytes()).await.0.unwrap();
    }
}

#[compio::test]
async fn registered_auth_must_be_accepted_on_the_native_carrier() {
    let mut fixture = Fixture::bind().await;
    let registration = fixture.registration();
    let (client, ()) = timeout(LIMIT, async {
        futures_util::join!(NativeExecutor::connect(&registration), async {
            fixture.health().await;
            let request = fixture.moq.accept().await.unwrap();
            assert_eq!(request.token(), Some(AUTHORIZATION.as_bytes()));
            request.reject(4403, "fixture refusal");
        })
    })
    .await
    .unwrap();
    assert!(matches!(client, Err(Error::Authentication)));
}

#[compio::test]
async fn queued_edits_require_a_matching_native_peer_and_old_reads_remain_usable() {
    for matching in [false, true] {
        let mut fixture = Fixture::bind().await;
        let registration = fixture.registration();
        timeout(LIMIT, async {
            let (executor, mut peer) = futures_util::join!(
                NativeExecutor::connect(&registration),
                Peer::with_contract(&mut fixture, matching)
            );
            let mut executor = executor.unwrap();
            let fence = executor.fence().unwrap();
            let edit = Operation::EditPending {
                session_id: SESSION.into(),
                input_id: "msg_edit".into(),
                expected_revision: 0,
                text: "new".into(),
            };
            if matching {
                let (settled, request) = futures_util::join!(
                    executor.execute(&fence, edit),
                    peer.reply("session.pending.edit", json!({"data":{"editRevision":1}}))
                );
                let request: v5::SessionPendingEditRequest =
                    decode_strict(&request.payload).unwrap();
                assert_eq!(
                    decode_lossless(&request.params.message_id, 100).unwrap(),
                    "msg_edit".encode_utf16().collect::<Vec<_>>()
                );
                assert_eq!(request.payload.expected_revision, 0);
                assert_eq!(
                    decode_lossless(&request.payload.text, 100).unwrap(),
                    "new".encode_utf16().collect::<Vec<_>>()
                );
                let settled = settled.unwrap();
                assert_eq!(
                    settled.settlement,
                    ycoding_client::executor::Settlement::Acknowledged
                );
                assert_eq!(settled.data(), &domain(json!({"editRevision":1})));
            } else {
                assert!(matches!(
                    executor.execute(&fence, edit).await,
                    Err(Error::Unsupported(_))
                ));
            }
            let (rows, request) = futures_util::join!(
                executor.execute(
                    &fence,
                    Operation::ReadSession {
                        session_id: SESSION.into(),
                        read: SessionRead::PendingInputs
                    }
                ),
                peer.reply("session.pending.list", json!({"data":[]}))
            );
            let request: v5::SessionPendingListRequest = decode_strict(&request.payload).unwrap();
            assert_eq!(request.include_edit_revision, matching.then_some(true));
            assert_eq!(rows.unwrap().data(), &domain(json!([])));
            executor.shutdown().await.unwrap();
        })
        .await
        .unwrap();
    }
}

#[compio::test]
async fn a_sent_prompt_without_a_reply_is_unknown_and_never_replayed() {
    let mut fixture = Fixture::bind().await;
    let registration = fixture.registration();
    timeout(LIMIT, async {
        let (executor, mut peer) = futures_util::join!(
            NativeExecutor::connect(&registration),
            Peer::connect(&mut fixture)
        );
        let mut executor = executor.unwrap();
        let fence = executor.fence().unwrap();
        let prompt = || Operation::Prompt {
            session_id: SESSION.into(),
            input_id: "msg_fixture".into(),
            text: "synthetic input".into(),
            delivery: PromptDelivery::AdmitOnly,
        };
        let (reply, ()) = futures_util::join!(executor.execute(&fence, prompt()), async {
            let request = peer.request().await;
            let descriptor = OPERATIONS
                .iter()
                .find(|operation| operation.diagnostic_name == "session.prompt")
                .unwrap();
            assert_eq!(request.operation_id, descriptor.operation_id);
            assert_eq!(
                request.scope.target,
                Some(v5::scope::Target::Session(SESSION.into()))
            );
            let request: v5::SessionPromptRequest = decode_strict(&request.payload).unwrap();
            assert_eq!(
                decode_lossless(&request.params.session_id, 100).unwrap(),
                SESSION.encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(
                decode_lossless(&request.payload.id.unwrap(), 100).unwrap(),
                "msg_fixture".encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(
                decode_lossless(&request.payload.text, 100).unwrap(),
                "synthetic input".encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(request.payload.resume, Some(false));
            peer.carrier.close(1000, "after receipt").await;
        });
        assert!(matches!(reply, Err(ref error @ Error::Unknown) if error.outcome_unknown()));
        assert!(matches!(
            executor.execute(&fence, prompt()).await,
            Err(Error::Unsent(_))
        ));

        let (new_fence, mut peer) = futures_util::join!(
            executor.reconnect(&registration),
            Peer::connect(&mut fixture)
        );
        let new_fence = new_fence.unwrap();
        assert!(matches!(
            executor.execute(&fence, prompt()).await,
            Err(Error::StaleConnection)
        ));
        let (reply, ()) = futures_util::join!(
            executor.execute(
                &new_fence,
                Operation::ReadSession {
                    session_id: SESSION.into(),
                    read: ycoding_client::executor::SessionRead::PendingInputs,
                }
            ),
            async {
                let request = peer.request().await;
                let descriptor = OPERATIONS
                    .iter()
                    .find(|operation| operation.diagnostic_name == "session.pending.list")
                    .unwrap();
                assert_eq!(request.operation_id, descriptor.operation_id);
                peer.carrier.close(1000, "after reconciliation read").await;
            }
        );
        assert!(matches!(reply, Err(Error::Unknown)));
        executor.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn a_native_list_cursor_keeps_directory_filter_and_sort() {
    let mut fixture = Fixture::bind().await;
    let registration = fixture.registration();
    timeout(LIMIT, async {
        let (executor, mut peer) = futures_util::join!(
            NativeExecutor::connect(&registration),
            Peer::connect(&mut fixture)
        );
        let mut executor = executor.unwrap();
        let fence = executor.fence().unwrap();
        let (reply, ()) = futures_util::join!(
            executor.execute(
                &fence,
                Operation::ListSessions {
                    directory: Some("/fixture".into()),
                    project: None,
                    parent: None,
                    cursor: Some("next-page".into()),
                    limit: Some(2),
                    search: None,
                    oldest_first: true,
                }
            ),
            async {
                let request = peer.request().await;
                let descriptor = OPERATIONS
                    .iter()
                    .find(|operation| operation.diagnostic_name == "session.list")
                    .unwrap();
                assert_eq!(request.operation_id, descriptor.operation_id);
                assert_eq!(
                    request.scope.target,
                    Some(v5::scope::Target::Machine(v5::Empty {}))
                );
                let query = decode_strict::<v5::SessionListRequest>(&request.payload)
                    .unwrap()
                    .query;
                let text =
                    |value| String::from_utf16(&decode_lossless(&value, 100).unwrap()).unwrap();
                assert_eq!(text(query.cursor.unwrap()), "next-page");
                assert_eq!(text(query.directory.unwrap()), "/fixture");
                assert_eq!(
                    query.order,
                    Some(v5::SessionsQueryOrder::SessionsqueryOrderAsc as i32)
                );
                assert_eq!(query.limit, Some(2));
                peer.carrier.close(1000, "after receipt").await;
            }
        );
        assert!(matches!(reply, Err(Error::Unknown)));
        executor.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn file_change_reads_prefer_canonical_rows_and_recover_only_completed_receipts() {
    let mut fixture = Fixture::bind().await;
    let registration = fixture.registration();
    timeout(LIMIT, async {
        let (executor, mut peer) = futures_util::join!(
            NativeExecutor::connect(&registration),
            Peer::connect(&mut fixture)
        );
        let mut executor = executor.unwrap();
        let fence = executor.fence().unwrap();
        let patch = "--- a/fixture.txt\n+++ b/fixture.txt\n@@ -1,2 +1,3 @@\n context\n-old\n+++added text\n+more\n";
        let canonical = json!({"path":"canonical.txt","patch":patch,"additions":2,"deletions":1});
        let fallback = json!({"path":"fixture.txt","patch":patch,"additions":2,"deletions":1});
        let file = json!({"file":"fixture.txt","patch":patch,"status":"modified"});
        let receipt = |id: &str, name: &str, status: &str, file: serde_json::Value| json!({
            "type":"tool","id":id,"name":name,"state":{"status":status,"structured":{"files":[file]}}
        });
        let canonical_reply = canonical.clone();
        futures_util::join!(async {
            for expected in [canonical, fallback] {
                let reply = executor.execute(&fence, Operation::ReadSession {
                    session_id: SESSION.into(), read: SessionRead::FileChanges,
                }).await.unwrap();
                let result = ycoding_client::to_json(reply.data().clone()).unwrap();
                let result: serde_json::Value = serde_json::from_str(&ycoding_schema::stringify_json(&result)).unwrap();
                assert_eq!(result, json!([expected]));
            }
        }, async {
            peer.reply("session.fileChange.list", json!({"data":[canonical_reply]})).await;
            peer.reply("session.fileChange.list", json!({"data":[]})).await;
            let first = json!({"data":{"data":[{"id":"msg_fixture","type":"assistant","content":[
                receipt("call_completed", "patch", "completed", file.clone()),
                receipt("call_failed", "patch", "error", json!({"file":"failed.txt","patch":patch})),
                receipt("call_unrelated", "other", "completed", json!({"file":"private.txt","patch":patch})),
                receipt("call_no_change", "edit", "completed", json!({"file":"empty.txt","patch":"--- a/empty.txt\n+++ b/empty.txt\n"}))
            ]}],"next":10}});
            let first_request = peer.reply("session.capturedInputs", first).await;
            assert_eq!(decode_strict::<v5::SessionCapturedInputsRequest>(&first_request.payload).unwrap().query.after, None);
            let second = json!({"data":{"data":[{"id":"msg_next","type":"assistant","content":[
                receipt("call_duplicate", "write", "completed", file)
            ]}]}});
            let second_request = peer.reply("session.capturedInputs", second).await;
            assert_eq!(decode_strict::<v5::SessionCapturedInputsRequest>(&second_request.payload).unwrap().query.after, Some(10));
        });
        executor.shutdown().await.unwrap();
    }).await.unwrap();
}

fn domain(value: serde_json::Value) -> Domain {
    ycoding_client::from_json(ycoding_schema::parse_json(&value.to_string()).unwrap())
}

struct Peer {
    carrier: Carrier,
    wire: Connection,
}

impl Peer {
    async fn connect(fixture: &mut Fixture) -> Self {
        Self::with_contract(fixture, true).await
    }

    async fn with_contract(fixture: &mut Fixture, matching: bool) -> Self {
        fixture.health().await;
        let request = fixture.moq.accept().await.unwrap();
        assert_eq!(request.token(), Some(AUTHORIZATION.as_bytes()));
        let carrier = request.accept(limits::CLIENT_FRAME_BYTES).await.unwrap();
        let wire = Connection::new(
            Config {
                local_role: v5::PeerRole::Server,
                peer_role: v5::PeerRole::LocalClient,
                source_epoch: SOURCE.into(),
                connection_epoch: "fixture-connection".into(),
                budgets: Budgets::default(),
                authorized_sessions: BTreeSet::new(),
                authorized_workspaces: BTreeSet::new(),
                reservation: None,
                event_types: BTreeSet::new(),
                tracks: carrier.mapping() == ycoding_moq::Mapping::Tracks,
            },
            OPERATIONS.clone(),
            0,
        )
        .unwrap();
        let mut peer = Self { carrier, wire };
        assert!(peer.receive().await.is_empty());
        peer.flush_with_contract(matching);
        peer
    }

    async fn receive(&mut self) -> Vec<Decision> {
        let Incoming::Frame(bytes) = self.carrier.recv().await else {
            panic!("expected a native frame");
        };
        let incoming = self.wire.admit_incoming(bytes.len() as u64).unwrap();
        let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
        self.wire.accept_incoming(&incoming, frame, 0).unwrap()
    }

    async fn request(&mut self) -> v5::Request {
        loop {
            for decision in self.receive().await {
                if let Decision::Request(request) = decision {
                    return request;
                }
                assert_eq!(decision, Decision::Established);
            }
            self.flush();
        }
    }

    async fn reply(&mut self, method: &str, value: serde_json::Value) -> v5::Request {
        let request = self.request().await;
        let descriptor = OPERATIONS
            .iter()
            .find(|operation| operation.diagnostic_name == method)
            .unwrap();
        assert_eq!(request.operation_id, descriptor.operation_id);
        assert_eq!(
            request.scope.target,
            Some(v5::scope::Target::Session(SESSION.into()))
        );
        let body = v5::frame::Body::Result(v5::Result {
            request_id: request.request_id.clone(),
            operation_id: request.operation_id,
            settlement: descriptor.settlement,
            outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                type_name: descriptor.result_type.clone(),
                payload: ycoding_protocol::domain_json::encode(
                    &descriptor.result_type,
                    &domain(value),
                    8192,
                )
                .unwrap(),
            })),
        });
        let bytes = v5::Frame {
            revision: limits::REVISION as u32,
            ledger: Some(v5::LedgerClass::Normal as i32),
            body: Some(body.clone()),
            connection_epoch: Some("fixture-connection".into()),
            delivery_ordinal: Some(u64::MAX),
            tiny_consumed_through: Some(u64::MAX),
        }
        .encoded_len() as u64;
        self.wire.enqueue(body, bytes, 0).unwrap();
        self.flush();
        request
    }

    fn flush(&mut self) {
        self.flush_with_contract(true);
    }

    fn flush_with_contract(&mut self, matching: bool) {
        while let Some(prepared) = self.wire.prepare_handoff(0) {
            let mut frame = prepared.frame().clone();
            if !matching && let Some(v5::frame::Body::Ready(ready)) = &mut frame.body {
                ready.contract_digest[0] ^= 1;
            }
            let bytes = frame.encode_to_vec();
            assert!(matches!(
                self.wire
                    .handoff(prepared, bytes.len() as u64, 0)
                    .unwrap()
                    .as_slice(),
                [Decision::Send(_)]
            ));
            assert!(self.carrier.send(bytes));
        }
    }
}
