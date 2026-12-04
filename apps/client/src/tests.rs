use crate::{Client, Domain, Error, Location, Scope, from_json, to_json, wire};
use prost::Message as _;
use std::{
    collections::BTreeSet,
    future::Future,
    task::{Context, Waker},
    time::Duration,
};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};
use ycoding_moq::{Carrier, Incoming, LOCAL_PATH, Listener, dial_webtransport};
use ycoding_protocol::{
    OPERATIONS,
    connection::{Budgets, Config, Connection, Decision, Direction, EventMetadata},
    decode_strict, domain_json, limits, v5,
};
use ycoding_schema::parse_json;

pub(super) struct InspectHandshake<F>(pub(super) F);

impl<F: FnOnce(&Request)> Callback for InspectHandshake<F> {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        (self.0)(request);
        Ok(response)
    }
}

const SOURCE: &str = "source-current";
const EPOCH: &str = "connection-current";
const SESSION: &str = "ses_fixture";
const PID: u32 = 713;
const GUARD: Duration = Duration::from_secs(5);

struct Peer {
    socket: Carrier,
    connection: Connection,
    now: u64,
    last_tiny: u64,
    normal_sent: u64,
    normal_credit: u64,
    mismatch_digest: bool,
}

impl Peer {
    async fn frame(&mut self) -> v5::Frame {
        let Incoming::Frame(bytes) = timeout(GUARD, self.socket.recv()).await.unwrap() else {
            panic!("expected a v5 frame");
        };
        decode_strict::<v5::Frame>(&bytes).unwrap()
    }

    async fn receive(&mut self) -> Vec<Decision> {
        let Incoming::Frame(bytes) = timeout(GUARD, self.socket.recv()).await.unwrap() else {
            panic!("expected a v5 frame");
        };
        let token = self.connection.admit_incoming(bytes.len() as u64).unwrap();
        let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
        let request = matches!(frame.body, Some(v5::frame::Body::Request(_)));
        let ordinal = frame.delivery_ordinal;
        let tiny = frame.ledger == Some(v5::LedgerClass::Tiny as i32);
        let normal_credit = match &frame.body {
            Some(v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::Credit(credit)),
            })) if credit.ledger == v5::LedgerClass::Normal as i32 => Some(credit.consumed_through),
            _ => None,
        };
        let decisions = self
            .connection
            .accept_incoming(&token, frame, self.now)
            .unwrap();
        assert!(
            !decisions
                .iter()
                .any(|decision| matches!(decision, Decision::Closed(_))),
            "peer rejected the frame: {decisions:?}"
        );
        if tiny {
            self.last_tiny = ordinal.unwrap();
        }
        if let Some(through) = normal_credit {
            self.normal_credit = through;
        }
        if request {
            self.connection
                .consume(v5::LedgerClass::Normal, ordinal.unwrap(), self.now)
                .unwrap();
        }
        decisions
    }

    async fn flush(&mut self) {
        while let Some(prepared) = self.connection.prepare_handoff(self.now) {
            let mut frame = prepared.frame().clone();
            if let Some(v5::frame::Body::Ready(ready)) = &mut frame.body
                && self.mismatch_digest
            {
                ready.contract_digest.fill(0xa9);
            }
            let bytes = frame.encode_to_vec();
            assert!(matches!(
                self.connection
                    .handoff(prepared, bytes.len() as u64, self.now)
                    .unwrap()
                    .as_slice(),
                [Decision::Send(_)]
            ));
            if frame.ledger == Some(v5::LedgerClass::Normal as i32) {
                self.normal_sent = frame.delivery_ordinal.unwrap();
            }
            assert!(self.socket.send(bytes));
        }
    }

    async fn request(&mut self, expected: &str) -> v5::Request {
        loop {
            for decision in self.receive().await {
                if let Decision::Request(request) = decision {
                    assert_eq!(operation(expected).operation_id, request.operation_id);
                    return request;
                }
                assert_eq!(decision, Decision::Established);
            }
            self.flush().await;
        }
    }

    fn queue(&mut self, class: v5::LedgerClass, body: v5::frame::Body) {
        let reserved = wire::frame_bytes(EPOCH, class, body.clone());
        self.connection.enqueue(body, reserved, self.now).unwrap();
    }

    async fn reply(&mut self, request: v5::Request, name: &str, outcome: v5::result::Outcome) {
        self.queue(
            v5::LedgerClass::Normal,
            v5::frame::Body::Result(v5::Result {
                request_id: request.request_id,
                operation_id: request.operation_id,
                settlement: operation(name).settlement,
                outcome: Some(outcome),
            }),
        );
        self.flush().await;
    }

    async fn accept(&mut self, request: v5::Request, name: &str, scope: v5::Scope, id: &str) {
        let request_id = request.request_id.clone();
        self.reply(
            request,
            name,
            v5::result::Outcome::Success(payload(
                &operation(name).result_type,
                &wire::object([("subscription_id", wire::text(id))]),
            )),
        )
        .await;
        self.connection
            .accept_subscription(
                &request_id,
                id.into(),
                scope,
                self.now,
                Direction::Send,
                None,
            )
            .unwrap();
    }

    fn log_item(&mut self, id: &str, epoch: &str, seq: u64, synced: bool) {
        let event_id = format!("evt-{seq}");
        let value = if synced {
            wire::object([
                ("type", wire::text("log.synced")),
                ("aggregateID", wire::text(SESSION)),
                ("seq", Domain::Number(seq as f64)),
                ("sourceEpoch", wire::text(epoch)),
            ])
        } else {
            wire::object([
                ("id", wire::text(&event_id)),
                ("type", wire::text("session.agent.selected")),
                ("created", Domain::Number(0.0)),
                ("sourceEpoch", wire::text(epoch)),
                (
                    "durable",
                    wire::object([
                        ("aggregateID", wire::text(SESSION)),
                        ("seq", Domain::Number(seq as f64)),
                        ("version", Domain::Number(1.0)),
                    ]),
                ),
                (
                    "data",
                    wire::object([
                        ("sessionID", wire::text(SESSION)),
                        ("agent", wire::text("fixture-agent")),
                    ]),
                ),
            ])
        };
        let record = v5::EventRecord {
            event_id,
            created_ms: 0,
            durable: Some(v5::DurablePosition {
                aggregate_id: SESSION.into(),
                sequence: seq,
                version: 1,
            }),
            event: payload("ycoding.v5.SessionLogItem", &value),
        };
        let metadata = EventMetadata {
            subscription_id: id.into(),
            scope: session_scope(),
            source_epoch: epoch.into(),
            message_id: None,
            priority: v5::PriorityMode::Interactive,
        };
        self.connection
            .enqueue_event(record, metadata, self.now)
            .unwrap();
    }

    async fn end(&mut self, id: &str) {
        self.queue(
            v5::LedgerClass::Event,
            v5::frame::Body::StreamEnd(v5::StreamEnd {
                subscription_id: id.into(),
            }),
        );
        self.flush().await;
    }
}

async fn boot(health_source: &str, server_source: &str) -> (Result<Client, Error>, Peer) {
    boot_with_digest(health_source, server_source, true).await
}

async fn boot_with_digest(
    health_source: &str,
    server_source: &str,
    mismatch_digest: bool,
) -> (Result<Client, Error>, Peer) {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    let digest = listener.certificate_sha256()[0].clone();
    let pin = std::array::from_fn(|index| {
        u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).unwrap()
    });
    let (local, socket) = tokio::join!(
        dial_webtransport(url, vec![pin], None, limits::SERVER_FRAME_BYTES),
        async {
            let request = listener.accept().await.unwrap();
            request.accept(limits::CLIENT_FRAME_BYTES).await.unwrap()
        }
    );
    let local = local.unwrap();
    let connection = Connection::new(
        Config {
            local_role: v5::PeerRole::Server,
            peer_role: v5::PeerRole::LocalClient,
            source_epoch: server_source.into(),
            connection_epoch: EPOCH.into(),
            budgets: Budgets::default(),
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: BTreeSet::from([
                "ycoding.v5.SessionLogItem".into(),
                "ycoding.v5.PublicEvent".into(),
            ]),
        },
        OPERATIONS.clone(),
        0,
    )
    .unwrap();
    let mut peer = Peer {
        socket,
        connection,
        now: 0,
        last_tiny: 0,
        normal_sent: 0,
        normal_credit: 0,
        mismatch_digest,
    };
    let (client, ()) = tokio::join!(
        timeout(
            GUARD,
            Client::from_carrier(
                local,
                url::Url::parse("http://127.0.0.1/").unwrap(),
                health_source.into(),
                "test-v5".into(),
                PID
            )
        ),
        async {
            assert!(peer.receive().await.is_empty());
            peer.flush().await;
        },
    );
    (client.unwrap(), peer)
}

fn operation(name: &str) -> &'static v5::OperationDescriptor {
    OPERATIONS
        .iter()
        .find(|operation| operation.diagnostic_name == name)
        .unwrap()
}

fn payload(name: &str, value: &Domain) -> v5::TypedPayload {
    v5::TypedPayload {
        type_name: name.into(),
        payload: domain_json::encode(name, value, limits::INLINE_BODY_BYTES as usize).unwrap(),
    }
}

fn value(text: &str) -> Domain {
    from_json(parse_json(text).unwrap())
}

fn session_scope() -> v5::Scope {
    wire::scope(v5::scope::Target::Session(SESSION.into()))
}

#[test]
fn schema_json_round_trips_lone_utf16_and_rejects_non_json_domains() {
    let json = parse_json(r#"{"\ud800":"data\udfff","a":[true,null,7.5]}"#).unwrap();
    let domain = from_json(json.clone());
    assert_eq!(to_json(domain).unwrap(), json);
    assert!(matches!(
        to_json(Domain::Bytes(vec![0xff])),
        Err(Error::Domain(_))
    ));
    assert!(matches!(
        to_json(Domain::Number(f64::INFINITY)),
        Err(Error::Domain(_))
    ));
    assert!(matches!(
        to_json(wire::object([
            ("duplicate", Domain::Null),
            ("duplicate", Domain::Bool(false))
        ])),
        Err(Error::Domain(_))
    ));
}

#[test]
fn scoped_requests_preserve_named_query_and_selector_fields() {
    let request = wire::Request::new(
        "project.current",
        Scope::Location(Location {
            directory: "/fixture".into(),
            workspace_id: Some("wrk_fixture".into()),
        }),
        value(r#"{"query":{}}"#),
        false,
    )
    .unwrap();
    assert_eq!(
        request.scope.target,
        Some(v5::scope::Target::Location(
            ycoding_protocol::encode_lossless(&"/fixture".encode_utf16().collect::<Vec<_>>())
        ))
    );
    let body = domain_json::decode(&request.operation.request_type, &request.payload).unwrap();
    assert_eq!(
        body,
        value(r#"{"query":{"location":{"directory":"/fixture","workspace":"wrk_fixture"}}}"#)
    );
    for scope_workspace in [None, Some("wrk_other".to_owned())] {
        assert!(matches!(
            wire::Request::new(
                "project.current",
                Scope::Location(Location {
                    directory: "/fixture".into(),
                    workspace_id: scope_workspace
                }),
                value(
                    r#"{"query":{"location":{"directory":"/fixture","workspace":"wrk_fixture"}}}"#
                ),
                false,
            ),
            Err(Error::Domain(
                "Location scope and request workspace disagree"
            ))
        ));
    }
    assert!(matches!(
        wire::Request::new(
            "session.create",
            Scope::Location(Location {
                directory: "/fixture".into(),
                workspace_id: None
            }),
            value(
                r#"{"payload":{"location":{"directory":"/fixture","workspaceID":"wrk_fixture"}}}"#
            ),
            false,
        ),
        Err(Error::Domain(
            "Location scope and request workspace disagree"
        ))
    ));
    let request = wire::Request::new(
        "event.subscribe",
        Scope::Global,
        value(r#"{"scope":{"global":{}}}"#),
        true,
    )
    .unwrap();
    let decoded: v5::EventSubscribeRequest = decode_strict(&request.payload).unwrap();
    assert!(matches!(
        request.scope.target,
        Some(v5::scope::Target::Global(_))
    ));
    assert!(matches!(
        decoded.scope.target,
        Some(v5::scope::Target::Global(_))
    ));
    assert!(matches!(
        wire::Request::new(
            "session.log",
            Scope::Session(SESSION.into()),
            value(r#"{"params":{"sessionID":"ses_foreign"},"query":{}}"#),
            true
        ),
        Err(Error::Domain(_))
    ));
}

#[tokio::test]
async fn ready_pins_authenticated_health_getters_but_digest_is_diagnostic() {
    let (accepted, _peer) = boot(SOURCE, SOURCE).await;
    let accepted = accepted.unwrap();
    assert_eq!(accepted.source_epoch(), SOURCE);
    assert_eq!(accepted.version(), "test-v5");
    assert!(!accepted.has_matching_contract());
    assert_eq!(accepted.pid(), PID);
    let (matching, _peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    assert!(matching.unwrap().has_matching_contract());
    let (rejected, _peer) = boot(SOURCE, "source-foreign").await;
    assert!(matches!(rejected, Err(Error::IdentityMismatch)));
}

#[tokio::test]
async fn event_subscription_delivers_connected_with_its_epoch_before_buffered_public_events() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let global = wire::scope(v5::scope::Target::Global(v5::Empty {}));
    let (stream, ()) = tokio::join!(
        client.subscribe(
            "event.subscribe",
            Scope::Global,
            value(r#"{"scope":{"global":{}}}"#)
        ),
        async {
            let call = peer.request("event.subscribe").await;
            assert_eq!(call.scope, global);
            let request: v5::EventSubscribeRequest = decode_strict(&call.payload).unwrap();
            assert_eq!(request.scope, global);
            peer.accept(call, "event.subscribe", global.clone(), "sub-public")
                .await;
            let value = wire::object([
                ("id", wire::text("evt-public")),
                ("created", Domain::Number(0.0)),
                ("sourceEpoch", wire::text(SOURCE)),
                ("type", wire::text("models-dev.refreshed")),
                ("data", wire::object([])),
            ]);
            peer.connection
                .enqueue_event(
                    v5::EventRecord {
                        event_id: "evt-public".into(),
                        created_ms: 0,
                        durable: None,
                        event: payload("ycoding.v5.PublicEvent", &value),
                    },
                    EventMetadata {
                        subscription_id: "sub-public".into(),
                        scope: global,
                        source_epoch: SOURCE.into(),
                        message_id: None,
                        priority: v5::PriorityMode::Interactive,
                    },
                    peer.now,
                )
                .unwrap();
            peer.now += Budgets::default().interactive_coalesce_ms;
            peer.flush().await;
        }
    );
    let mut stream = stream.unwrap();
    let connected = timeout(GUARD, stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        connected,
        wire::object([
            ("id", wire::text(EPOCH)),
            ("sourceEpoch", wire::text(SOURCE)),
            ("type", wire::text("server.connected")),
            ("data", wire::object([])),
        ])
    );
    let public = timeout(GUARD, stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(wire::field(&public, "id"), Some(&wire::text("evt-public")));
    assert_eq!(stream.cursor(), None);
}

#[tokio::test]
async fn shutdown_retires_socket_once_despite_waiter_cancellation_and_live_clones() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let clone = client.clone();
    let request = || value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"follow":true}}"#);
    let (stream, ()) = tokio::join!(
        client.subscribe("session.log", Scope::Session(SESSION.into()), request()),
        async {
            let call = peer.request("session.log").await;
            peer.accept(call, "session.log", session_scope(), "sub-active")
                .await;
        }
    );
    let mut stream = stream.unwrap();
    let stop = || value(r#"{"payload":{"instanceID":"source-current"}}"#);
    let mut pending = Box::pin(clone.call("health.stop", Scope::Machine, stop()));
    tokio::select! {
        result = &mut pending => panic!("the request settled before shutdown: {result:?}"),
        request = peer.request("health.stop") => assert_eq!(request.request_id, "2"),
    }
    let mut waiter = Box::pin(client.shutdown());
    let _ = waiter
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()));
    drop(waiter);
    assert!(matches!(
        timeout(GUARD, pending).await.unwrap(),
        Err(Error::Unknown)
    ));
    assert!(matches!(
        timeout(GUARD, stream.next()).await.unwrap(),
        Err(Error::StreamInterrupted)
    ));
    assert!(matches!(
        clone.call("health.stop", Scope::Machine, stop()).await,
        Err(Error::Unsent)
    ));
    timeout(GUARD, async {
        loop {
            match peer.socket.recv().await {
                Incoming::Closed { .. } => break,
                Incoming::Frame(bytes) => assert!(matches!(
                    decode_strict::<v5::Frame>(&bytes).unwrap().body,
                    Some(v5::frame::Body::Control(v5::Control {
                        kind: Some(v5::control::Kind::Credit(_))
                    }))
                )),
                frame => panic!("shutdown sent an unexpected frame: {frame:?}"),
            }
        }
        let (first, second) = tokio::join!(client.shutdown(), clone.shutdown());
        first.unwrap();
        second.unwrap();
    })
    .await
    .unwrap();
    assert!(matches!(
        clone
            .subscribe("session.log", Scope::Session(SESSION.into()), request())
            .await,
        Err(Error::Unsent)
    ));
}

async fn closed_by(
    peer: &mut Peer,
    closing: impl std::future::Future<Output = Result<(), Error>>,
) -> Incoming {
    let (closed, incoming) = tokio::join!(closing, async {
        loop {
            match timeout(GUARD, peer.socket.recv()).await.unwrap() {
                Incoming::Frame(_) => {}
                closed => return closed,
            }
        }
    });
    closed.unwrap();
    incoming
}

#[tokio::test]
async fn close_reports_its_bounded_reason_to_the_runtime() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert_eq!(
        closed_by(&mut peer, client.close("event stream interrupted")).await,
        Incoming::Closed {
            code: Some(1000),
            reason: "event stream interrupted".into(),
        }
    );
    assert!(matches!(
        client
            .call(
                "health.stop",
                Scope::Machine,
                value(r#"{"payload":{"instanceID":"source-current"}}"#)
            )
            .await,
        Err(Error::Unsent)
    ));
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert_eq!(
        closed_by(&mut peer, client.close(&"é".repeat(200))).await,
        Incoming::Closed {
            code: Some(1000),
            reason: "é".repeat(120),
        }
    );
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert_eq!(
        closed_by(&mut peer, client.shutdown()).await,
        Incoming::Closed {
            code: Some(1000),
            reason: String::new(),
        }
    );
}

#[tokio::test]
async fn request_outcomes_distinguish_unsent_rejected_admitted_and_unknown() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let stop = || value(r#"{"payload":{"instanceID":"source-current"}}"#);
    assert!(matches!(
        client.call("health.stop", Scope::Global, stop()).await,
        Err(Error::RequestRejected(_))
    ));
    let (reply, ()) = tokio::join!(client.call("health.stop", Scope::Machine, stop()), async {
        let call = peer.request("health.stop").await;
        assert_eq!(call.request_id, "1");
        assert_eq!(
            domain_json::decode(&operation("health.stop").request_type, &call.payload).unwrap(),
            stop()
        );
        peer.reply(
            call,
            "health.stop",
            v5::result::Outcome::Error(payload(
                "ycoding.v5.InvalidRequestError",
                &value(r#"{"_tag":"InvalidRequestError","message":"fixture rejection"}"#),
            )),
        )
        .await;
    },);
    let rejection = reply.unwrap_err();
    assert!(!format!("{rejection:?}").contains("fixture rejection"));
    assert!(matches!(rejection, Error::Server { type_name, payload }
        if type_name == "ycoding.v5.InvalidRequestError" && wire::field(&payload, "message") == Some(&wire::text("fixture rejection"))));
    let answer = value(
        r#"{"data":{"admittedSeq":9,"id":"evt_fixture","sessionID":"ses_fixture","timeCreated":0,"type":"user","delivery":"queue"}}"#,
    );
    let (reply, ()) = tokio::join!(
        client.call(
            "session.prompt",
            Scope::Session(SESSION.into()),
            value(r#"{"params":{"sessionID":"ses_fixture"},"payload":{"text":"fixture"}}"#)
        ),
        async {
            let call = peer.request("session.prompt").await;
            assert_eq!(call.scope, session_scope());
            assert_eq!(
                operation("session.prompt").settlement,
                v5::Settlement::DurablyAdmitted as i32
            );
            peer.reply(
                call,
                "session.prompt",
                v5::result::Outcome::Success(payload(
                    &operation("session.prompt").result_type,
                    &answer,
                )),
            )
            .await;
        },
    );
    assert_eq!(
        wire::field(wire::field(&reply.unwrap(), "data").unwrap(), "admittedSeq"),
        Some(&Domain::Number(9.0))
    );
    let (reply, ()) = tokio::join!(client.call("health.stop", Scope::Machine, stop()), async {
        assert_eq!(peer.request("health.stop").await.request_id, "3");
        drop(peer);
    });
    assert!(matches!(reply, Err(Error::Unknown)));
    assert!(matches!(
        client.call("health.stop", Scope::Machine, stop()).await,
        Err(Error::Unsent)
    ));
}

#[tokio::test]
async fn dropped_sent_call_emits_one_cancel_and_discards_late_result() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let stop = || value(r#"{"payload":{"instanceID":"source-current"}}"#);
    let mut call = Box::pin(client.call("health.stop", Scope::Machine, stop()));
    let request = tokio::select! {
        result = &mut call => panic!("unsettled mutation returned: {result:?}"),
        request = peer.request("health.stop") => request,
    };
    drop(call);
    let mut late = v5::Frame {
        revision: limits::REVISION as u32,
        connection_epoch: Some(EPOCH.into()),
        ledger: Some(v5::LedgerClass::Normal as i32),
        delivery_ordinal: Some(1),
        tiny_consumed_through: Some(0),
        body: Some(v5::frame::Body::Result(v5::Result {
            request_id: request.request_id.clone(),
            operation_id: request.operation_id,
            settlement: v5::Settlement::Completed as i32,
            outcome: Some(v5::result::Outcome::Success(payload(
                &operation("health.stop").result_type,
                &value(r#"{"data":{"accepted":true}}"#),
            ))),
        })),
    };
    let mut cancelled = 0;
    while cancelled == 0 {
        for decision in peer.receive().await {
            match decision {
                Decision::CancelWork {
                    target: v5::cancel::Target::RequestId(id),
                    mutation: true,
                } => {
                    assert_eq!(id, request.request_id);
                    cancelled += 1;
                }
                other => panic!("unexpected decision: {other:?}"),
            }
        }
    }
    assert_eq!(cancelled, 1);
    late.tiny_consumed_through = Some(peer.last_tiny);
    assert!(peer.socket.send(late.encode_to_vec()));
    let (result, ()) = tokio::join!(client.call("health.stop", Scope::Machine, stop()), async {
        let second = loop {
            match peer.frame().await.body.unwrap() {
                v5::frame::Body::Request(request) => break request,
                v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::Credit(_)),
                }) => {}
                frame => panic!("unexpected frame after cancellation: {frame:?}"),
            }
        };
        assert_eq!(second.request_id, "2");
        late.delivery_ordinal = Some(2);
        if let Some(v5::frame::Body::Result(result)) = &mut late.body {
            result.request_id = second.request_id;
        }
        assert!(peer.socket.send(late.encode_to_vec()));
    });
    assert_eq!(result.unwrap(), value(r#"{"data":{"accepted":true}}"#));
}

#[tokio::test]
async fn session_log_replays_sparse_positions_and_finishes_at_wire_terminal() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let request =
        value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"after":4,"follow":false}}"#);
    let (stream, ()) = tokio::join!(
        client.subscribe("session.log", Scope::Session(SESSION.into()), request),
        async {
            let call = peer.request("session.log").await;
            assert_eq!(
                decode_strict::<v5::SessionLogRequest>(&call.payload)
                    .unwrap()
                    .query
                    .after,
                Some(4)
            );
            peer.accept(call, "session.log", session_scope(), "sub-log")
                .await;
            peer.log_item("sub-log", SOURCE, 4, false);
            peer.log_item("sub-log", SOURCE, 8, false);
            peer.log_item("sub-log", SOURCE, 10, true);
            peer.end("sub-log").await;
        }
    );
    let mut stream = stream.unwrap();
    assert_eq!(stream.cursor(), Some(4));
    let event = stream.next().await.unwrap().unwrap();
    assert_eq!(wire::field(&event, "id"), Some(&wire::text("evt-8")));
    assert_eq!(stream.cursor(), Some(8));
    let synced = stream.next().await.unwrap().unwrap();
    assert_eq!(
        wire::field(&synced, "type"),
        Some(&wire::text("log.synced"))
    );
    assert_eq!(stream.cursor(), Some(10));
    assert!(stream.next().await.unwrap().is_none());
}

#[tokio::test]
async fn gap_preserves_last_delivered_cursor_and_cancels_only_the_affected_stream() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let (stream, ()) = tokio::join!(
        client.subscribe(
            "session.log",
            Scope::Session(SESSION.into()),
            value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"after":4,"follow":true}}"#)
        ),
        async {
            let call = peer.request("session.log").await;
            peer.accept(call, "session.log", session_scope(), "sub-gap")
                .await;
            peer.log_item("sub-gap", SOURCE, 8, false);
            peer.now += Budgets::default().interactive_coalesce_ms;
            peer.flush().await;
        }
    );
    let mut stream = stream.unwrap();
    assert!(
        timeout(GUARD, stream.next())
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    assert_eq!(stream.cursor(), Some(8));
    peer.queue(
        v5::LedgerClass::Normal,
        v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::ResyncRequired(v5::ResyncRequired {
                scope: session_scope(),
                source_epoch: SOURCE.into(),
                message_id: None,
            })),
        }),
    );
    peer.flush().await;
    let gap_ordinal = peer.normal_sent;
    assert!(matches!(
        timeout(GUARD, stream.next()).await.unwrap(),
        Err(Error::ResyncRequired(_))
    ));
    assert_eq!(stream.cursor(), Some(8));
    let unsubscribe = peer.request("event.unsubscribe").await;
    assert_eq!(
        decode_strict::<v5::EventUnsubscribeRequest>(&unsubscribe.payload)
            .unwrap()
            .subscription_id,
        "sub-gap"
    );
    peer.reply(
        unsubscribe,
        "event.unsubscribe",
        v5::result::Outcome::Success(payload(
            &operation("event.unsubscribe").result_type,
            &value(r#"{"data":{}}"#),
        )),
    )
    .await;
    while peer.normal_credit < gap_ordinal {
        assert!(peer.receive().await.is_empty());
        peer.flush().await;
    }
    peer.end("sub-gap").await;
    let (replay, ()) = tokio::join!(
        client.subscribe(
            "session.log",
            Scope::Session(SESSION.into()),
            wire::object([
                ("params", wire::object([("sessionID", wire::text(SESSION))])),
                (
                    "query",
                    wire::object([("after", Domain::Number(stream.cursor().unwrap() as f64))])
                ),
            ])
        ),
        async {
            let call = peer.request("session.log").await;
            assert_eq!(
                decode_strict::<v5::SessionLogRequest>(&call.payload)
                    .unwrap()
                    .query
                    .after,
                Some(8)
            );
            peer.accept(call, "session.log", session_scope(), "sub-replay")
                .await;
            peer.log_item("sub-replay", SOURCE, 9, true);
            peer.end("sub-replay").await;
        }
    );
    let mut replay = replay.unwrap();
    let recovered = timeout(GUARD, replay.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&recovered, "type"),
        Some(&wire::text("log.synced"))
    );
    assert_eq!(replay.cursor(), Some(9));
    assert!(
        timeout(GUARD, replay.next())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn stale_source_batch_and_stale_connection_result_are_not_delivered() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let (stream, ()) = tokio::join!(
        client.subscribe(
            "session.log",
            Scope::Session(SESSION.into()),
            value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"after":4}}"#)
        ),
        async {
            let call = peer.request("session.log").await;
            peer.accept(call, "session.log", session_scope(), "sub-stale")
                .await;
            peer.log_item("sub-stale", "source-retired", 9, false);
            peer.now += Budgets::default().interactive_coalesce_ms;
            peer.flush().await;
        }
    );
    let mut stream = stream.unwrap();
    assert!(matches!(
        timeout(GUARD, stream.next()).await.unwrap(),
        Err(Error::ResyncRequired("event source changed"))
    ));
    assert_eq!(stream.cursor(), Some(4));
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let (result, ()) = tokio::join!(
        client.call(
            "health.stop",
            Scope::Machine,
            value(r#"{"payload":{"instanceID":"source-current"}}"#)
        ),
        async {
            let request = peer.request("health.stop").await;
            let stale = v5::Frame {
                revision: limits::REVISION as u32,
                connection_epoch: Some("connection-retired".into()),
                ledger: Some(v5::LedgerClass::Normal as i32),
                delivery_ordinal: Some(1),
                tiny_consumed_through: Some(0),
                body: Some(v5::frame::Body::Result(v5::Result {
                    request_id: request.request_id,
                    operation_id: request.operation_id,
                    settlement: v5::Settlement::Completed as i32,
                    outcome: Some(v5::result::Outcome::Success(payload(
                        &operation("health.stop").result_type,
                        &value(r#"{"data":{"accepted":true}}"#),
                    ))),
                })),
            };
            assert!(peer.socket.send(stale.encode_to_vec()));
        }
    );
    assert!(matches!(result, Err(Error::Unknown)));
}

#[tokio::test]
async fn stalled_consumer_overflows_only_its_subscription() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let request =
        value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"after":4,"follow":true}}"#);
    let (slow, ()) = tokio::join!(
        client.subscribe(
            "session.log",
            Scope::Session(SESSION.into()),
            request.clone()
        ),
        async {
            let call = peer.request("session.log").await;
            peer.accept(call, "session.log", session_scope(), "sub-slow")
                .await;
        }
    );
    let mut slow = slow.unwrap();
    let (fast, ()) = tokio::join!(
        client.subscribe("session.log", Scope::Session(SESSION.into()), request),
        async {
            let call = peer.request("session.log").await;
            peer.accept(call, "session.log", session_scope(), "sub-fast")
                .await;
        }
    );
    let mut fast = fast.unwrap();
    for seq in 5..=5 + limits::EVENT_BATCH_COUNT {
        peer.log_item("sub-slow", SOURCE, seq, false);
        peer.now += Budgets::default().interactive_coalesce_ms;
        peer.flush().await;
    }
    let unsubscribe = peer.request("event.unsubscribe").await;
    assert_eq!(
        decode_strict::<v5::EventUnsubscribeRequest>(&unsubscribe.payload)
            .unwrap()
            .subscription_id,
        "sub-slow"
    );
    assert!(matches!(slow.next().await, Err(Error::ResyncRequired(_))));
    assert_eq!(slow.cursor(), Some(4));
    peer.log_item("sub-fast", SOURCE, 42, false);
    peer.now += Budgets::default().interactive_coalesce_ms;
    peer.flush().await;
    assert!(
        timeout(GUARD, fast.next())
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    assert_eq!(fast.cursor(), Some(42));
}
