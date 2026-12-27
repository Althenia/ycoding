use crate::{Client, Domain, Error, Location, Scope, from_json, peer_additions, to_json, wire};
use compio::time::timeout;
use compio_ws::tungstenite::handshake::server::{Callback, ErrorResponse, Request, Response};
use futures_util::{FutureExt, pin_mut};
use prost::{Message as _, Name as _};
use std::{
    collections::BTreeSet,
    future::Future,
    task::{Context, Waker},
    time::Duration,
};
use ycoding_moq::{
    Carrier, Incoming, LOCAL_PATH, Listener, Mapping, Options, PublishDoneCode, dial_webtransport,
};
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

pub(super) const SOURCE: &str = "source-current";
pub(super) const EPOCH: &str = "connection-current";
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
    boot_with_options(
        health_source,
        server_source,
        mismatch_digest,
        Options::new(limits::CLIENT_FRAME_BYTES),
    )
    .await
}

pub(super) async fn carrier_pair(server_options: Options) -> (Carrier, Carrier) {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    let digest = listener.certificate_sha256()[0].clone();
    let pin = std::array::from_fn(|index| {
        u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).unwrap()
    });
    let (local, socket) = futures_util::join!(
        dial_webtransport(url, vec![pin], None, limits::SERVER_FRAME_BYTES),
        async {
            let request = listener.accept().await.unwrap();
            request.accept_with_options(server_options).await.unwrap()
        }
    );
    (local.unwrap(), socket)
}

async fn boot_with_options(
    health_source: &str,
    server_source: &str,
    mismatch_digest: bool,
    server_options: Options,
) -> (Result<Client, Error>, Peer) {
    let (local, socket) = carrier_pair(server_options).await;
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
                v5::IndexNotice::full_name(),
            ]),
            tracks: socket.mapping() == Mapping::Tracks,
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
    let (client, ()) = futures_util::join!(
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

#[compio::test]
async fn meeting_offers_never_downgrade_to_an_ordinary_start_on_an_older_peer() {
    let location = Scope::Location(Location {
        directory: "/fixture".into(),
        workspace_id: None,
    });
    for mismatch in [true, false] {
        let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, mismatch).await;
        let client = client.unwrap();
        let start = value(
            r#"{"query":{},"request_id":"start","capture_source":"meet-tab","include_mic":false}"#,
        );
        let switch = value(
            r#"{"query":{},"meeting_id":"room","request_id":"switch","action":"capture","capture_source":"system-audio","include_mic":true}"#,
        );
        let plain = value(r#"{"query":{},"request_id":"plain"}"#);
        for (name, body) in [
            ("meeting.start", start),
            ("meeting.control", switch),
            ("meeting.start", plain),
        ] {
            let offer = wire::field(&body, "capture_source").is_some();
            let call = client.call(name, location.clone(), body.clone());
            if mismatch && offer {
                let refused = timeout(Duration::from_secs(2), call)
                    .await
                    .unwrap()
                    .unwrap_err();
                assert!(refused.to_string().contains("matching runtime"));
                continue;
            }
            let (reply, ()) = futures_util::join!(call, async {
                let sent = peer.request(name).await;
                let decoded =
                    domain_json::decode(&operation(name).request_type, &sent.payload).unwrap();
                for key in [
                    "capture_source",
                    "include_mic",
                    "meeting_id",
                    "request_id",
                    "action",
                ] {
                    assert_eq!(wire::field(&decoded, key), wire::field(&body, key));
                }
                let response = if offer {
                    value(
                        r#"{"meeting_id":"room","session_id":"private","phase":"ready","mode":"listen","muted":false,"speaking_enabled":false,"revision":1,"dropped_audio_ms":0,"speaking":false,"capture_state":"pending"}"#,
                    )
                } else {
                    value(
                        r#"{"meeting_id":"room","session_id":"private","phase":"ready","mode":"listen","muted":false,"speaking_enabled":false,"revision":1,"dropped_audio_ms":0,"speaking":false}"#,
                    )
                };
                peer.reply(
                    sent,
                    name,
                    v5::result::Outcome::Success(payload(&operation(name).result_type, &response)),
                )
                .await;
            });
            let room = reply.unwrap();
            assert_eq!(
                wire::field(&room, "capture_state"),
                offer.then(|| wire::text("pending")).as_ref()
            );
        }
    }
}

#[compio::test]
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

#[compio::test]
async fn event_subscription_delivers_connected_with_its_epoch_before_buffered_public_events() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let global = wire::scope(v5::scope::Target::Global(v5::Empty {}));
    let (stream, ()) = futures_util::join!(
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

#[compio::test]
async fn authentication_refusal_before_ready_remains_terminal() {
    for code in [4401, 4403] {
        let (local, mut peer) = carrier_pair(Options::new(limits::CLIENT_FRAME_BYTES)).await;
        let (result, ()) = futures_util::join!(
            timeout(GUARD, crate::driver::open(local, SOURCE.into())),
            async {
                let Incoming::Frame(bytes) = timeout(GUARD, peer.recv()).await.unwrap() else {
                    panic!("expected Hello");
                };
                assert!(matches!(
                    decode_strict::<v5::Frame>(&bytes).unwrap().body,
                    Some(v5::frame::Body::Hello(_))
                ));
                peer.close(code, "refused").await;
            }
        );
        assert!(
            matches!(result.unwrap(), Err(Error::Authentication)),
            "close {code} must not trigger a transient reconnect"
        );
    }
}

#[compio::test]
async fn failed_ready_retires_the_driver_before_returning_the_identity_error() {
    use std::sync::Arc;

    let (local, mut peer) = carrier_pair(Options::new(limits::CLIENT_FRAME_BYTES)).await;
    let source = Arc::<str>::from(SOURCE);
    let retained = Arc::downgrade(&source);
    let (result, ()) =
        futures_util::join!(timeout(GUARD, crate::driver::open(local, source)), async {
            let Incoming::Frame(bytes) = timeout(GUARD, peer.recv()).await.unwrap() else {
                panic!("expected Hello");
            };
            assert!(matches!(
                decode_strict::<v5::Frame>(&bytes).unwrap().body,
                Some(v5::frame::Body::Hello(_))
            ));
            assert!(
                peer.send(
                    v5::Frame {
                        revision: limits::REVISION as u32,
                        body: Some(v5::frame::Body::Ready(v5::Ready {
                            source_epoch: "different-owner".into(),
                            ..Default::default()
                        })),
                        ..Default::default()
                    }
                    .encode_to_vec()
                )
            );
        });
    assert!(matches!(result.unwrap(), Err(Error::IdentityMismatch)));
    assert!(
        retained.upgrade().is_none(),
        "the previous driver outlived the failed handshake"
    );
    assert!(matches!(
        timeout(GUARD, peer.recv()).await.unwrap(),
        Incoming::Closed { .. }
    ));
}

#[compio::test]
async fn retirement_settles_unpolled_driver_mailboxes_before_returning_to_live_clones() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert_eq!(peer.receive().await, vec![Decision::Established]);
    peer.flush().await;
    let clone = client.clone();
    let mut read = Box::pin(clone.call("health.get", Scope::Machine, wire::object([])));
    let mut write = Box::pin(client.call(
        "health.stop",
        Scope::Machine,
        value(r#"{"payload":{"instanceID":"source-current"}}"#),
    ));
    let mut subscribe = Box::pin(clone.subscribe_index());
    assert!(read.as_mut().now_or_never().is_none());
    assert!(write.as_mut().now_or_never().is_none());
    assert!(subscribe.as_mut().now_or_never().is_none());
    client.shutdown().await.unwrap();
    assert!(matches!(read.now_or_never(), Some(Err(Error::Unsent))));
    assert!(matches!(write.now_or_never(), Some(Err(Error::Unsent))));
    assert!(matches!(subscribe.now_or_never(), Some(Err(Error::Unsent))));
    assert!(matches!(
        timeout(GUARD, peer.socket.recv()).await.unwrap(),
        Incoming::Closed {
            code: Some(1000),
            ..
        }
    ));
}

#[compio::test]
async fn retirement_fences_already_buffered_events_without_advancing_the_cursor() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let (stream, ()) = futures_util::join!(
        client.subscribe(
            "session.log",
            Scope::Session(SESSION.into()),
            value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"after":4,"follow":true}}"#)
        ),
        async {
            let call = peer.request("session.log").await;
            peer.accept(call, "session.log", session_scope(), "sub-retire")
                .await;
            peer.log_item("sub-retire", SOURCE, 8, false);
            peer.log_item("sub-retire", SOURCE, 9, false);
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
    assert!(stream.batch.is_some() || !stream.receive.is_empty());
    assert!(client.shutdown().now_or_never().is_none());
    assert!(matches!(
        timeout(GUARD, stream.next()).await.unwrap(),
        Err(Error::StreamInterrupted)
    ));
    assert_eq!(stream.cursor(), Some(8));
    assert!(stream.next().await.unwrap().is_none());
    assert!(stream.batch.is_none() && stream.receive.is_empty());
    client.shutdown().await.unwrap();
}

#[compio::test]
async fn shutdown_retires_socket_once_despite_waiter_cancellation_and_live_clones() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let clone = client.clone();
    let request = || value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"follow":true}}"#);
    let (stream, ()) = futures_util::join!(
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
    {
        let mut pending_fut = (&mut pending).fuse();
        let peer_req = peer.request("health.stop").fuse();
        pin_mut!(peer_req);
        futures_util::select! {
            result = pending_fut => panic!("the request settled before shutdown: {result:?}"),
            request = peer_req => assert_eq!(request.request_id, "2"),
        }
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
        let (first, second) = futures_util::join!(client.shutdown(), clone.shutdown());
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
    let (closed, incoming) = futures_util::join!(closing, async {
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

#[compio::test]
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

#[compio::test]
async fn request_outcomes_distinguish_unsent_rejected_admitted_and_unknown() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let stop = || value(r#"{"payload":{"instanceID":"source-current"}}"#);
    assert!(matches!(
        client.call("health.stop", Scope::Global, stop()).await,
        Err(Error::RequestRejected(_))
    ));
    let (reply, ()) =
        futures_util::join!(client.call("health.stop", Scope::Machine, stop()), async {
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
    assert_eq!(
        rejection.to_string(),
        "The runtime rejected the operation with ycoding.v5.InvalidRequestError: fixture rejection"
    );
    assert!(matches!(rejection, Error::Server { type_name, payload }
        if type_name == "ycoding.v5.InvalidRequestError" && wire::field(&payload, "message") == Some(&wire::text("fixture rejection"))));
    let answer = value(
        r#"{"data":{"admittedSeq":9,"id":"evt_fixture","sessionID":"ses_fixture","timeCreated":0,"type":"user","delivery":"queue"}}"#,
    );
    let (reply, ()) = futures_util::join!(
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
    let (reply, ()) =
        futures_util::join!(client.call("health.stop", Scope::Machine, stop()), async {
            assert_eq!(peer.request("health.stop").await.request_id, "3");
            drop(peer);
        });
    assert!(matches!(reply, Err(Error::Unknown)));
    assert!(matches!(
        client.call("health.stop", Scope::Machine, stop()).await,
        Err(Error::Unsent)
    ));
}

#[compio::test]
async fn critical_writes_rejected_selection_keeps_dependent_prompt_unsent() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let mut select = Box::pin(client.call("session.switchModel", Scope::Session(SESSION.into()),value(r#"{"params":{"sessionID":"ses_fixture"},"payload":{"model":{"providerID":"fixture","id":"other","variant":"high"}}}"#)));
    let mut send = Box::pin(client.call(
        "session.prompt",
        Scope::Session(SESSION.into()),
        value(r#"{"params":{"sessionID":"ses_fixture"},"payload":{"text":"hello"}}"#),
    ));
    assert!(futures_util::poll!(&mut select).is_pending());
    assert!(futures_util::poll!(&mut send).is_pending());
    let request = peer.request("session.switchModel").await;
    peer.reply(
        request,
        "session.switchModel",
        v5::result::Outcome::Error(payload(
            "ycoding.v5.InvalidRequestError",
            &value(r#"{"_tag":"InvalidRequestError","message":"fixture rejection"}"#),
        )),
    )
    .await;
    assert!(matches!(
        timeout(GUARD, select).await.unwrap(),
        Err(Error::Server { .. })
    ));
    assert!(matches!(
        futures_util::poll!(&mut send),
        std::task::Poll::Ready(Err(Error::Unsent))
    ));
}

#[compio::test]
async fn critical_writes_accepted_selection_allows_dependent_prompt_in_order() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let mut select = Box::pin(client.call(
        "session.switchModel",
        Scope::Session(SESSION.into()),
        value(
            r#"{"params":{"sessionID":"ses_fixture"},"payload":{"model":{"providerID":"fixture","id":"other","variant":"high"}}}"#,
        ),
    ));
    let mut send = Box::pin(client.call(
        "session.prompt",
        Scope::Session(SESSION.into()),
        value(r#"{"params":{"sessionID":"ses_fixture"},"payload":{"text":"hello"}}"#),
    ));
    assert!(futures_util::poll!(&mut select).is_pending());
    assert!(futures_util::poll!(&mut send).is_pending());
    let switch_req = peer.request("session.switchModel").await;
    let switch_ok = value(r#"{"data":{}}"#);
    peer.reply(
        switch_req,
        "session.switchModel",
        v5::result::Outcome::Success(payload(
            &operation("session.switchModel").result_type,
            &switch_ok,
        )),
    )
    .await;
    assert_eq!(timeout(GUARD, select).await.unwrap().unwrap(), switch_ok);
    assert!(futures_util::poll!(&mut send).is_pending());
    let prompt_req = peer.request("session.prompt").await;
    let prompt_ok = value(
        r#"{"data":{"admittedSeq":1,"id":"in_1","sessionID":"ses_fixture","timeCreated":1,"type":"user","delivery":"queue"}}"#,
    );
    peer.reply(
        prompt_req,
        "session.prompt",
        v5::result::Outcome::Success(payload(
            &operation("session.prompt").result_type,
            &prompt_ok,
        )),
    )
    .await;
    assert_eq!(timeout(GUARD, send).await.unwrap().unwrap(), prompt_ok);
}

#[compio::test]
async fn critical_writes_delivery_and_lost_ack_do_not_replay() {
    let input = || value(r#"{"params":{"sessionID":"ses_fixture"}}"#);
    let mut delivery = Vec::new();
    let mut ack = Vec::new();
    for _ in 0..2 {
        let (client, mut peer) = boot(SOURCE, SOURCE).await;
        let client = client.unwrap();
        for index in 1..=51 {
            let mut call =
                Box::pin(client.call("session.interrupt", Scope::Session(SESSION.into()), input()));
            let start = std::time::Instant::now();
            assert!(futures_util::poll!(&mut call).is_pending());
            let request = peer.request("session.interrupt").await;
            assert_eq!(request.request_id, index.to_string());
            if index == 51 {
                drop(peer);
                assert!(matches!(
                    timeout(GUARD, call).await.unwrap(),
                    Err(Error::Unknown)
                ));
                break;
            }
            delivery.push(start.elapsed());
            peer.reply(
                request,
                "session.interrupt",
                v5::result::Outcome::Success(payload(
                    &operation("session.interrupt").result_type,
                    &value(r#"{"data":{}}"#),
                )),
            )
            .await;
            timeout(GUARD, call).await.unwrap().unwrap();
            ack.push(start.elapsed());
        }
    }
    delivery.sort_unstable();
    ack.sort_unstable();
    assert_eq!(delivery.len(), 100);
    assert_eq!(ack.len(), 100);
    eprintln!("interrupt delivery n=100 p95={:?}", delivery[94]);
    eprintln!("interrupt ack n=100 p95={:?}", ack[94]);
    assert!(
        delivery[94] < std::time::Duration::from_millis(100),
        "interrupt delivery p95 exceeded 100ms: {:?}",
        delivery[94]
    );
    assert!(
        ack[94] < std::time::Duration::from_millis(100),
        "interrupt ack p95 exceeded 100ms: {:?}",
        ack[94]
    );
}

#[compio::test]
async fn dropped_sent_call_emits_one_cancel_and_discards_late_result() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let stop = || value(r#"{"payload":{"instanceID":"source-current"}}"#);
    let mut call = Box::pin(client.call("health.stop", Scope::Machine, stop()));
    let request = {
        let mut call_fut = (&mut call).fuse();
        let peer_req = peer.request("health.stop").fuse();
        pin_mut!(peer_req);
        futures_util::select! {
            result = call_fut => panic!("unsettled mutation returned: {result:?}"),
            request = peer_req => request,
        }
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
    let (result, ()) =
        futures_util::join!(client.call("health.stop", Scope::Machine, stop()), async {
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

#[compio::test]
async fn session_log_replays_sparse_positions_and_finishes_at_wire_terminal() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let request =
        value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"after":4,"follow":false}}"#);
    let (stream, ()) = futures_util::join!(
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

#[compio::test]
async fn gap_preserves_last_delivered_cursor_and_cancels_only_the_affected_stream() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let (stream, ()) = futures_util::join!(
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
    let (replay, ()) = futures_util::join!(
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

#[compio::test]
async fn stale_source_batch_and_stale_connection_result_are_not_delivered() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let (stream, ()) = futures_util::join!(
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
    let (result, ()) = futures_util::join!(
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

#[compio::test]
async fn stalled_consumer_overflows_only_its_subscription() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let request =
        value(r#"{"params":{"sessionID":"ses_fixture"},"query":{"after":4,"follow":true}}"#);
    let (slow, ()) = futures_util::join!(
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
    let (fast, ()) = futures_util::join!(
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

#[compio::test]
async fn voice_client_rejects_invalid_epoch_before_opening_tracks() {
    use crate::voice::{VoiceProvider, VoiceStart};
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let requests = peer.socket.take_track_requests().unwrap();
    let result = client
        .unwrap()
        .start_voice(VoiceStart {
            session_id: SESSION.into(),
            provider: VoiceProvider::GeminiLive,
            client_epoch: "a/b".into(),
            options: Default::default(),
        })
        .await;
    assert!(matches!(result, Err(Error::Domain(_))));
    assert!(requests.is_empty());
}

fn voice_start(epoch: &str) -> crate::voice::VoiceStart {
    crate::voice::VoiceStart {
        session_id: SESSION.into(),
        provider: crate::voice::VoiceProvider::OpenAIRealtime,
        client_epoch: epoch.into(),
        options: Default::default(),
    }
}

fn voice_packet(epoch: &str, sequence: u64, body: v5::voice_packet::Body) -> Vec<u8> {
    v5::VoicePacket {
        client_epoch: epoch.into(),
        sequence,
        conversation_id: "conversation".into(),
        body: Some(body),
    }
    .encode_to_vec()
}

async fn voice_input(
    input: &mut ycoding_moq::TrackReceiver,
    epoch: &str,
    sequence: u64,
) -> v5::voice_packet::Body {
    let Some(ycoding_moq::TrackEvent::Frame {
        subgroup: 0,
        payload,
    }) = timeout(GUARD, input.recv()).await.unwrap()
    else {
        panic!("expected input on subgroup zero");
    };
    let packet =
        ycoding_protocol::voice::decode(&payload, ycoding_protocol::voice::Direction::In).unwrap();
    assert_eq!(packet.client_epoch, epoch);
    assert_eq!(packet.sequence, sequence);
    assert_eq!(
        packet.conversation_id,
        if sequence == 1 { "" } else { "conversation" }
    );
    packet.body.unwrap()
}

async fn voice_tracks(
    peer: &mut Peer,
    epoch: &str,
) -> (ycoding_moq::TrackReceiver, ycoding_moq::TrackPublisher) {
    use v5::voice_packet::Body;
    let request = timeout(GUARD, peer.socket.accept_track())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.track(), format!("voice/v1/{epoch}/out"));
    let output = request.accept_bounded(1, 16);
    let mut wrong = peer.socket.subscribe_track("voice/v1/other/in").unwrap();
    assert!(matches!(
        timeout(GUARD, wrong.recv()).await.unwrap(),
        Some(ycoding_moq::TrackEvent::Rejected { .. })
    ));
    let mut input = peer
        .socket
        .subscribe_track(format!("voice/v1/{epoch}/in"))
        .unwrap();
    timeout(GUARD, input.take_accepted().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(voice_input(&mut input, epoch, 1).await, Body::Start(start) if start.session_id == SESSION && start.provider == v5::VoiceProvider::OpenAiRealtime as i32 && start.check == epoch.starts_with("check").then_some(true))
    );
    (input, output)
}

async fn voice_pair(
    client: &Client,
    peer: &mut Peer,
    epoch: &str,
) -> (
    crate::voice::VoiceStream,
    ycoding_moq::TrackReceiver,
    ycoding_moq::TrackPublisher,
) {
    use v5::voice_packet::Body;
    let (stream, (input, output)) = futures_util::join!(
        timeout(GUARD, client.start_voice(voice_start(epoch))),
        async {
            let (input, output) = voice_tracks(peer, epoch).await;
            assert!(output.send(voice_packet(epoch, 1, Body::Ready(v5::Empty {}))));
            (input, output)
        }
    );
    (stream.unwrap().unwrap(), input, output)
}

#[compio::test]
async fn voice_pairs_tracks_filters_stale_audio_and_orders_input() {
    use crate::voice::{VoiceEvent, VoiceStatus};
    use v5::voice_packet::Body;
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let client = client.unwrap();
    let (stream, mut input, output) = voice_pair(&client, &mut peer, "test").await;
    assert_eq!(stream.conversation_id(), "conversation");
    assert!(stream.send_audio(&[0]).is_err());
    assert!(stream.send_audio(&[0; 962]).is_err());
    stream.send_audio(&[1, 2]).unwrap();
    stream.mute(true).unwrap();
    stream.send_audio(&[3, 4]).unwrap();
    assert!(
        matches!(voice_input(&mut input, "test", 2).await, Body::Audio(audio) if audio.output_id.is_none() && audio.pcm == [1, 2])
    );
    assert!(matches!(
        voice_input(&mut input, "test", 3).await,
        Body::Muted(true)
    ));
    let audio = |id: &str| {
        Body::Audio(v5::VoiceAudio {
            output_id: Some(id.into()),
            pcm: vec![3, 4],
        })
    };
    assert!(output.send(voice_packet("stale", 2, audio("old"))));
    assert!(output.send(voice_packet(
        "test",
        2,
        Body::Status(v5::VoiceStatus::Speaking as i32)
    )));
    assert!(output.send(voice_packet("test", 2, audio("duplicate"))));
    assert!(output.send(voice_packet("test", 3, voice_frame("item"))));
    assert!(matches!(
        timeout(GUARD, stream.recv()).await.unwrap(),
        Some(VoiceEvent::Status(VoiceStatus::Speaking))
    ));
    assert!(
        matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, pcm }) if output_id == "item" && pcm == [7; 960])
    );
    stream.interrupt("item", 37).unwrap();
    assert!(
        matches!(voice_input(&mut input, "test", 4).await, Body::Interrupt(i) if i.output_id == "item" && i.played_samples == 37)
    );
    assert!(output.send(voice_packet("test", 4, audio("item"))));
    assert!(output.send(voice_packet("test", 5, audio("next"))));
    assert!(
        matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, pcm }) if output_id == "next" && pcm == [3, 4])
    );
    stream.stop().unwrap();
    assert!(stream.send_audio(&[0, 0]).is_err());
    assert!(matches!(
        voice_input(&mut input, "test", 5).await,
        Body::Stop(_)
    ));
    timeout(GUARD, output.closed()).await.unwrap();
}

async fn voice_check(
    epoch: &str,
    answer: impl FnOnce(ycoding_moq::TrackPublisher) -> Option<ycoding_moq::TrackPublisher>,
) -> (
    Result<(), Error>,
    (Client, Peer),
    ycoding_moq::TrackReceiver,
    Option<ycoding_moq::TrackPublisher>,
) {
    use v5::voice_packet::Body;
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let client = client.unwrap();
    let (result, (input, output)) = futures_util::join!(
        timeout(GUARD, client.check_voice(voice_start(epoch))),
        async {
            let (input, output) = voice_tracks(&mut peer, epoch).await;
            assert!(output.send(voice_packet(epoch, 1, Body::Ready(v5::Empty {}))));
            (input, answer(output))
        }
    );
    (result.unwrap(), (client, peer), input, output)
}

#[compio::test]
async fn voice_check_succeeds_only_on_ready_then_end() {
    use v5::voice_packet::Body;
    let (result, _client, _input, _output) = voice_check("check_ok", |output| {
        assert!(output.send(voice_packet("check_ok", 2, Body::End(v5::Empty {}))));
        Some(output)
    })
    .await;
    assert!(result.is_ok());
}

#[compio::test]
async fn voice_check_refuses_an_error_a_different_event_and_a_stream_that_closes() {
    use v5::voice_packet::Body;
    let (refused, _client, _input, _output) = voice_check("check_error", |output| {
        assert!(output.send(voice_packet(
            "check_error",
            2,
            Body::Error(v5::VoiceError::Unavailable as i32)
        )));
        Some(output)
    })
    .await;
    assert!(matches!(
        refused,
        Err(Error::Transport("voice unavailable"))
    ));
    let (other, _client, mut input, _output) = voice_check("check_status", |output| {
        assert!(output.send(voice_packet(
            "check_status",
            2,
            Body::Status(v5::VoiceStatus::Listening as i32)
        )));
        Some(output)
    })
    .await;
    assert!(matches!(
        other,
        Err(Error::Domain("voice route not confirmed"))
    ));
    assert!(matches!(
        voice_input(&mut input, "check_status", 2).await,
        Body::Stop(_)
    ));
    let (closed, _client, _input, _output) = voice_check("check_eof", |_| None).await;
    assert!(closed.is_err());
}

const VOICE_REFUSALS: [(v5::VoiceError, &str); 6] = [
    (v5::VoiceError::Unavailable, "voice unavailable"),
    (v5::VoiceError::Denied, "voice denied"),
    (v5::VoiceError::Invalid, "invalid voice request"),
    (v5::VoiceError::Overloaded, "voice overloaded"),
    (v5::VoiceError::Provider, "voice provider failed"),
    (
        v5::VoiceError::Unsupported,
        "the selected voice settings are not supported by this provider route",
    ),
];

#[compio::test]
async fn voice_check_keeps_each_typed_refusal_the_runtime_sends_after_ready() {
    use v5::voice_packet::Body;
    for (code, expected) in VOICE_REFUSALS {
        let epoch = format!("check_after_{}", code as i32);
        let (result, _client, _input, _output) = voice_check(&epoch, |output| {
            assert!(output.send(voice_packet(&epoch, 2, Body::Error(code as i32))));
            Some(output)
        })
        .await;
        assert!(
            matches!(result, Err(Error::Transport(shown)) if shown == expected),
            "{code:?}: {result:?}"
        );
    }
}

#[compio::test]
async fn voice_check_keeps_each_typed_refusal_the_runtime_sends_before_ready() {
    use v5::voice_packet::Body;
    for (code, expected) in VOICE_REFUSALS {
        let epoch = format!("check_before_{}", code as i32);
        let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
        let client = client.unwrap();
        let (result, _tracks) = futures_util::join!(
            timeout(GUARD, client.check_voice(voice_start(&epoch))),
            async {
                let (input, output) = voice_tracks(&mut peer, &epoch).await;
                assert!(
                    output.send(
                        v5::VoicePacket {
                            client_epoch: epoch.clone(),
                            sequence: 1,
                            conversation_id: String::new(),
                            body: Some(Body::Error(code as i32)),
                        }
                        .encode_to_vec()
                    )
                );
                (input, output)
            }
        );
        assert!(
            matches!(result.unwrap(), Err(Error::Transport(shown)) if shown == expected),
            "{code:?}"
        );
    }
}

#[compio::test]
async fn voice_server_interrupt_preserves_fifo_and_allows_one_playout_cursor() {
    use crate::voice::{VoiceEvent, VoiceStatus};
    use v5::voice_packet::Body;
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let client = client.unwrap();
    let (stream, mut input, output) = voice_pair(&client, &mut peer, "active").await;
    let interrupted = || Body::Status(v5::VoiceStatus::Interrupted as i32);
    assert!(output.send(voice_packet("active", 2, interrupted())));
    assert!(output.send(voice_packet("active", 3, voice_frame("item"))));
    assert!(output.send(voice_packet("old", 80, interrupted())));
    assert!(output.send(voice_packet("active", 4, voice_frame("item"))));
    assert!(output.send(voice_packet("active", 5, interrupted())));
    assert!(output.send(voice_packet("active", 6, interrupted())));
    assert!(output.send(voice_packet("active", 7, voice_frame("item"))));
    for _ in 0..2 {
        assert!(
            matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, pcm }) if output_id == "item" && pcm == [7; 960])
        );
    }
    assert!(matches!(
        timeout(GUARD, stream.recv()).await.unwrap(),
        Some(VoiceEvent::Status(VoiceStatus::Interrupted))
    ));
    stream.interrupt("item", 961).unwrap();
    stream.interrupt("item", 713).unwrap();
    stream.interrupt("item", 713).unwrap();
    stream.interrupt("item", 960).unwrap();
    stream.mute(false).unwrap();
    assert!(
        matches!(voice_input(&mut input, "active", 2).await, Body::Interrupt(i) if i.output_id == "item" && i.played_samples == 713)
    );
    assert!(matches!(
        voice_input(&mut input, "active", 3).await,
        Body::Muted(false)
    ));
    assert!(output.send(voice_packet("active", 8, voice_frame("next"))));
    assert!(output.send(voice_packet("active", 9, voice_frame("item"))));
    assert!(output.send(voice_packet("active", 10, voice_frame("next"))));
    for _ in 0..2 {
        assert!(
            matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, .. }) if output_id == "next")
        );
    }
}

fn voice_frame(id: &str) -> v5::voice_packet::Body {
    v5::voice_packet::Body::Audio(v5::VoiceAudio {
        output_id: Some(id.into()),
        pcm: vec![7; 960],
    })
}

#[compio::test]
async fn voice_local_interrupt_ignores_absent_future_stale_and_impossible_cursors() {
    use crate::voice::VoiceEvent;
    use v5::voice_packet::Body;
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let client = client.unwrap();
    let (stream, mut input, output) = voice_pair(&client, &mut peer, "local").await;
    stream.interrupt("item", 0).unwrap();
    assert!(output.send(voice_packet("local", 2, voice_frame("item"))));
    assert!(
        matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, .. }) if output_id == "item")
    );
    stream.interrupt("item", 481).unwrap();
    stream.interrupt("next", 0).unwrap();
    assert!(output.send(voice_packet("local", 3, voice_frame("item"))));
    assert!(
        matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, .. }) if output_id == "item")
    );
    stream.interrupt("item", 713).unwrap();
    stream.interrupt("item", 713).unwrap();
    assert!(
        matches!(voice_input(&mut input, "local", 2).await, Body::Interrupt(i) if i.output_id == "item" && i.played_samples == 713)
    );
    assert!(output.send(voice_packet("local", 4, voice_frame("next"))));
    assert!(
        matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, .. }) if output_id == "next")
    );
    stream.interrupt("item", 37).unwrap();
    stream.interrupt("next", 480).unwrap();
    assert!(
        matches!(voice_input(&mut input, "local", 3).await, Body::Interrupt(i) if i.output_id == "next" && i.played_samples == 480)
    );
    assert!(output.send(voice_packet("local", 5, voice_frame("item"))));
    assert!(output.send(voice_packet("local", 6, voice_frame("new"))));
    assert!(
        matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, .. }) if output_id == "new")
    );
}

#[compio::test]
async fn voice_cancel_pending_start_releases_pair_and_stop_is_idempotent() {
    use crate::voice::VoiceEvent;
    use v5::voice_packet::Body;
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let client = client.unwrap();
    let (mut old_input, old_output) = futures_util::select_biased! {
        _ = client.start_voice(voice_start("pending")).fuse() => panic!("voice start settled before Ready"),
        tracks = voice_tracks(&mut peer, "pending").fuse() => tracks,
    };
    let (stream, mut input, output) = voice_pair(&client, &mut peer, "fresh").await;
    timeout(GUARD, old_output.closed()).await.unwrap();
    assert!(matches!(
        timeout(GUARD, old_input.recv()).await.unwrap(),
        Some(ycoding_moq::TrackEvent::Done { .. })
    ));
    assert!(output.send(voice_packet("pending", 2, voice_frame("old"))));
    assert!(output.send(voice_packet("fresh", 2, voice_frame("new"))));
    assert!(
        matches!(timeout(GUARD, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio { output_id, .. }) if output_id == "new")
    );
    stream.stop().unwrap();
    stream.stop().unwrap();
    assert!(matches!(
        voice_input(&mut input, "fresh", 2).await,
        Body::Stop(_)
    ));
    assert!(matches!(
        timeout(GUARD, stream.recv()).await.unwrap(),
        Some(VoiceEvent::End)
    ));
    assert!(timeout(GUARD, stream.recv()).await.unwrap().is_none());
    timeout(GUARD, output.closed()).await.unwrap();
}

#[compio::test]
async fn voice_faults_and_restarts_leave_sibling_live() {
    use crate::voice::{VoiceError, VoiceEvent};
    use v5::voice_packet::Body;
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let client = client.unwrap();
    assert_eq!(peer.receive().await, vec![Decision::Established]);
    peer.flush().await;
    let (live, sibling) = futures_util::join!(client.subscribe_session(SESSION), async {
        timeout(GUARD, peer.socket.accept_track())
            .await
            .unwrap()
            .unwrap()
            .accept(1)
    });
    let mut live = live.unwrap();
    for index in 1..=3 {
        let epoch = format!("retry-{index}");
        let (stream, _input, output) = voice_pair(&client, &mut peer, &epoch).await;
        assert!(output.send(vec![0; 1537]));
        assert!(matches!(
            timeout(GUARD, stream.recv()).await.unwrap(),
            Some(VoiceEvent::Error(VoiceError::Invalid))
        ));
        assert!(stream.recv().await.is_none());
        timeout(GUARD, output.closed()).await.unwrap();
        assert!(sibling.send(track_event_frame(
            &format!("track:session/{SESSION}/live"),
            session_scope(),
            Some(index),
            vec![durable_text_ended_record(SESSION, index, 16)]
        )));
        assert!(
            timeout(GUARD, live.next())
                .await
                .unwrap()
                .unwrap()
                .is_some()
        );
    }
    let (stream, _input, output) = voice_pair(&client, &mut peer, "final").await;
    assert!(output.send(voice_packet("final", 2, Body::End(v5::Empty {}))));
    assert!(matches!(
        timeout(GUARD, stream.recv()).await.unwrap(),
        Some(VoiceEvent::End)
    ));
    assert!(stream.recv().await.is_none());
}

async fn accepted<T>(
    subscribe: impl Future<Output = Result<T, Error>>,
    requests: &async_channel::Receiver<ycoding_moq::TrackRequest>,
) -> (T, String, ycoding_moq::TrackPublisher) {
    let (subscription, (track, publisher)) = futures_util::join!(subscribe, async {
        let request = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
        let track = request.track().to_owned();
        (track, request.accept(1))
    });
    (subscription.unwrap(), track, publisher)
}

pub(super) fn track_event_frame(
    subscription_id: &str,
    scope: v5::Scope,
    delivery_ordinal: Option<u64>,
    events: Vec<v5::EventRecord>,
) -> Vec<u8> {
    v5::Frame {
        revision: limits::REVISION as u32,
        connection_epoch: Some(EPOCH.into()),
        ledger: Some(v5::LedgerClass::Event as i32),
        delivery_ordinal,
        tiny_consumed_through: None,
        body: Some(v5::frame::Body::EventBatch(v5::EventBatch {
            subscription_id: subscription_id.into(),
            scope,
            source_epoch: SOURCE.into(),
            events,
        })),
    }
    .encode_to_vec()
}

pub(super) fn durable_text_ended_record(
    session_id: &str,
    seq: u64,
    text_len: usize,
) -> v5::EventRecord {
    let event_id = format!("evt-{session_id}-{seq}");
    let body = "x".repeat(text_len);
    let value = wire::object([
        ("id", wire::text(&event_id)),
        ("created", Domain::Number(0.0)),
        ("sourceEpoch", wire::text(SOURCE)),
        ("type", wire::text("session.text.ended")),
        (
            "durable",
            wire::object([
                ("aggregateID", wire::text(session_id)),
                ("seq", Domain::Number(seq as f64)),
                ("version", Domain::Number(1.0)),
            ]),
        ),
        (
            "data",
            wire::object([
                ("sessionID", wire::text(session_id)),
                ("assistantMessageID", wire::text("msg_fixture")),
                ("ordinal", Domain::Number(0.0)),
                ("text", wire::text(&body)),
            ]),
        ),
    ]);
    v5::EventRecord {
        event_id,
        created_ms: 0,
        durable: Some(v5::DurablePosition {
            aggregate_id: session_id.into(),
            sequence: seq,
            version: 1,
        }),
        event: v5::TypedPayload {
            type_name: v5::PublicEvent::full_name(),
            payload: domain_json::encode(
                &v5::PublicEvent::full_name(),
                &value,
                limits::BULK_MESSAGE_BYTES as usize,
            )
            .unwrap(),
        },
    }
}

fn text_delta_record(session_id: &str, seq: u64, delta: &str) -> v5::EventRecord {
    let event_id = format!("delta-{session_id}-{seq}");
    let value = wire::object([
        ("id", wire::text(&event_id)),
        ("created", Domain::Number(0.0)),
        ("sourceEpoch", wire::text(SOURCE)),
        ("type", wire::text("session.text.delta")),
        (
            "data",
            wire::object([
                ("sessionID", wire::text(session_id)),
                ("assistantMessageID", wire::text("msg_fixture")),
                ("ordinal", Domain::Number(0.0)),
                ("delta", wire::text(delta)),
            ]),
        ),
    ]);
    v5::EventRecord {
        event_id,
        created_ms: 0,
        durable: None,
        event: payload("ycoding.v5.PublicEvent", &value),
    }
}

#[compio::test]
async fn stalled_subscription_exhausts_only_its_own_byte_slice() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert!(client.supports_tracks());
    let requests = peer.socket.take_track_requests().unwrap();

    let (mut slow, track, slow_pub) =
        accepted(client.subscribe_session("ses_slow"), &requests).await;
    assert_eq!(track, "session/ses_slow/live");

    let (mut fast, track, fast_pub) =
        accepted(client.subscribe_session("ses_fast"), &requests).await;
    assert_eq!(track, "session/ses_fast/live");

    let slow_scope = wire::scope(v5::scope::Target::Session("ses_slow".into()));
    let fast_scope = wire::scope(v5::scope::Target::Session("ses_fast".into()));
    for batch_index in 0..7u64 {
        let records = (0..10u64)
            .map(|offset| {
                durable_text_ended_record("ses_slow", batch_index * 10 + offset + 1, 20_000)
            })
            .collect();
        let frame = track_event_frame(
            "track-slow",
            slow_scope.clone(),
            Some(batch_index + 1),
            records,
        );
        assert!(frame.len() > 190_000 && frame.len() < limits::EVENT_BATCH_BYTES as usize);
        assert!(slow_pub.send(frame));
    }

    timeout(GUARD, slow_pub.closed()).await.unwrap();
    assert!(matches!(
        timeout(GUARD, slow.next()).await.unwrap(),
        Err(Error::ResyncRequired("event buffer is full"))
    ));

    let fast_frame = track_event_frame(
        "track-fast",
        fast_scope,
        Some(1),
        vec![durable_text_ended_record("ses_fast", 1, 16)],
    );
    assert!(fast_pub.send(fast_frame));
    let event = timeout(GUARD, fast.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&event, "id"),
        Some(&wire::text("evt-ses_fast-1"))
    );
}

#[compio::test]
async fn transport_audit_dynamic_durable_consumption_returns_track_credit_on_control() {
    let (client, mut peer) = boot_with_digest(SOURCE, SOURCE, false).await;
    let client = client.unwrap();
    assert!(client.supports_tracks());
    assert_eq!(peer.receive().await, vec![Decision::Established]);
    peer.flush().await;
    let requests = peer.socket.take_track_requests().unwrap();
    let (mut live, track, publisher) = accepted(client.subscribe_session(SESSION), &requests).await;
    assert_eq!(track, format!("session/{SESSION}/live"));
    for ordinal in 1..=2 {
        assert!(publisher.send(track_event_frame(
            &format!("track:{track}"),
            session_scope(),
            Some(ordinal),
            vec![durable_text_ended_record(SESSION, ordinal, 16)],
        )));
        let event = timeout(GUARD, live.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(
            wire::field(&event, "id"),
            Some(&wire::text(&format!("evt-{SESSION}-{ordinal}")))
        );
        let incoming = timeout(GUARD, peer.socket.recv())
            .await
            .expect("delivered durable frame never returned v5 track credit");
        let Incoming::Frame(bytes) = incoming else {
            panic!("control carrier ended instead of returning credit")
        };
        let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
        assert_eq!(frame.ledger, Some(v5::LedgerClass::Tiny as i32));
        let Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Credit(credit)),
        })) = frame.body
        else {
            panic!("expected event credit on the ordered control track")
        };
        assert_eq!(credit.track_id.as_deref(), Some(track.as_str()));
        assert_eq!(credit.ledger, v5::LedgerClass::Event as i32);
        assert_eq!(credit.consumed_through, ordinal);
    }
}

#[compio::test]
async fn tracks_publish_done_ends_only_affected_track_while_rpc_and_sibling_deliver() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert!(client.supports_tracks());
    let requests = peer.socket.take_track_requests().unwrap();

    let (mut index, track, index_pub) = accepted(client.subscribe_index(), &requests).await;
    assert_eq!(track, "index");

    let (mut ses_a, track, ses_a_pub) =
        accepted(client.subscribe_session("ses_a"), &requests).await;
    assert_eq!(track, "session/ses_a/live");

    let (mut ses_b, track, ses_b_pub) =
        accepted(client.subscribe_session("ses_b"), &requests).await;
    assert_eq!(track, "session/ses_b/live");

    let notice = v5::EventRecord {
        event_id: "idx-1".into(),
        created_ms: 0,
        durable: None,
        event: v5::TypedPayload {
            type_name: v5::IndexNotice::full_name(),
            payload: v5::IndexNotice {
                kind: v5::IndexNoticeKind::IndexNoticeSessionState as i32,
                session_id: Some("ses_a".into()),
                state: Some(v5::IndexSessionState::Running as i32),
                event_type: Some("session.status".into()),
                ..Default::default()
            }
            .encode_to_vec(),
        },
    };
    let index_frame = track_event_frame(
        "track-index",
        wire::scope(v5::scope::Target::Machine(v5::Empty {})),
        Some(1),
        vec![notice],
    );
    assert!(index_pub.send(index_frame));
    let decoded_notice = timeout(GUARD, index.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&decoded_notice, "kind"),
        Some(&wire::text("INDEX_NOTICE_SESSION_STATE"))
    );
    assert_eq!(
        wire::field(&decoded_notice, "session_id"),
        Some(&wire::text("ses_a"))
    );

    ses_a_pub.end(PublishDoneCode::InternalError, "encode failed");
    assert!(matches!(
        timeout(GUARD, ses_a.next()).await.unwrap(),
        Err(Error::ResyncRequired("track internal error"))
    ));

    let (mut ses_a_retry, track, retry_pub) =
        accepted(client.subscribe_session("ses_a"), &requests).await;
    assert_eq!(track, "session/ses_a/live");
    retry_pub.end(PublishDoneCode::TooFarBehind, "slow");
    assert!(matches!(
        timeout(GUARD, ses_a_retry.next()).await.unwrap(),
        Err(Error::ResyncRequired("track fell behind"))
    ));

    let stop = value(r#"{"payload":{"instanceID":"source-current"}}"#);
    let (rpc_result, ()) =
        futures_util::join!(client.call("health.stop", Scope::Machine, stop), async {
            let call = peer.request("health.stop").await;
            peer.reply(
                call,
                "health.stop",
                v5::result::Outcome::Success(payload(
                    &operation("health.stop").result_type,
                    &value(r#"{"data":{"accepted":true}}"#),
                )),
            )
            .await;
        });
    assert_eq!(rpc_result.unwrap(), value(r#"{"data":{"accepted":true}}"#));

    let ses_b_frame = track_event_frame(
        "track-b",
        wire::scope(v5::scope::Target::Session("ses_b".into())),
        Some(1),
        vec![durable_text_ended_record("ses_b", 1, 12)],
    );
    assert!(ses_b_pub.send(ses_b_frame));
    let delivered = timeout(GUARD, ses_b.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&delivered, "id"),
        Some(&wire::text("evt-ses_b-1"))
    );

    drop(ses_b);
    timeout(GUARD, ses_b_pub.closed()).await.unwrap();
}

#[compio::test]
async fn tracks_delta_subgroup_reset_and_backpressure_preserve_durable_subgroup() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let requests = peer.socket.take_track_requests().unwrap();

    let (mut ses, track, publisher) =
        accepted(client.subscribe_session("ses_delta"), &requests).await;
    assert_eq!(track, "session/ses_delta/live");
    let scope = wire::scope(v5::scope::Target::Session("ses_delta".into()));

    let delta_sub_1 = publisher.open_subgroup(2).unwrap();
    assert!(delta_sub_1.send(track_event_frame(
        "track-delta",
        scope.clone(),
        None,
        vec![text_delta_record("ses_delta", 1, "before-reset")],
    )));
    let initial_delta = timeout(GUARD, ses.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&initial_delta, "id"),
        Some(&wire::text("delta-ses_delta-1"))
    );
    delta_sub_1.reset_timeout();

    assert!(publisher.send(track_event_frame(
        "track-delta",
        scope.clone(),
        Some(1),
        vec![durable_text_ended_record("ses_delta", 1, 24)],
    )));
    let durable_after_reset = timeout(GUARD, ses.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&durable_after_reset, "id"),
        Some(&wire::text("evt-ses_delta-1"))
    );

    let delta_sub_2 = publisher.open_subgroup(2).unwrap();
    assert!(delta_sub_2.send(track_event_frame(
        "track-delta",
        scope.clone(),
        None,
        vec![text_delta_record("ses_delta", 2, "after-reset")],
    )));
    delta_sub_2.finish();
    let recovered_delta = timeout(GUARD, ses.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&recovered_delta, "id"),
        Some(&wire::text("delta-ses_delta-2"))
    );

    let delta_flood = publisher.open_subgroup(2).unwrap();
    for seq in 10..(10 + limits::EVENT_BATCH_COUNT + 32) {
        let frame = track_event_frame(
            "track-delta",
            scope.clone(),
            None,
            vec![text_delta_record("ses_delta", seq, "flood")],
        );
        if !delta_flood.send(frame) {
            break;
        }
    }
    delta_flood.finish();

    assert!(publisher.send(track_event_frame(
        "track-delta",
        scope,
        Some(2),
        vec![durable_text_ended_record("ses_delta", 2, 24)],
    )));

    let mut saw_durable_2 = false;
    for _ in 0..(limits::EVENT_BATCH_COUNT + 36) {
        let event = timeout(GUARD, ses.next()).await.unwrap().unwrap().unwrap();
        if wire::field(&event, "id") == Some(&wire::text("evt-ses_delta-2")) {
            saw_durable_2 = true;
            break;
        }
    }
    assert!(
        saw_durable_2,
        "expected durable event despite delta flood backpressure"
    );
}

#[compio::test]
async fn legacy_peer_falls_back_from_subscribe_index_and_session() {
    let (client, mut peer) = boot_with_options(
        SOURCE,
        SOURCE,
        true,
        Options::legacy(limits::CLIENT_FRAME_BYTES),
    )
    .await;
    let client = client.unwrap();
    assert!(!client.supports_tracks());
    assert!(matches!(
        client.start_voice(voice_start("legacy")).await,
        Err(Error::Transport(crate::TRACK_NOT_SUPPORTED))
    ));

    let global = wire::scope(v5::scope::Target::Global(v5::Empty {}));
    let (index, ()) = futures_util::join!(client.subscribe_index(), async {
        let call = peer.request("event.subscribe").await;
        assert_eq!(call.scope, global);
        let request: v5::EventSubscribeRequest = decode_strict(&call.payload).unwrap();
        assert_eq!(request.scope, global);
        peer.accept(call, "event.subscribe", global.clone(), "sub-legacy-index")
            .await;
    });
    let mut index = index.unwrap();
    let connected = timeout(GUARD, index.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&connected, "type"),
        Some(&wire::text("server.connected"))
    );

    let (session, ()) = futures_util::join!(client.subscribe_session(SESSION), async {
        let call = peer.request("event.subscribe").await;
        assert_eq!(call.scope, global);
        let request: v5::EventSubscribeRequest = decode_strict(&call.payload).unwrap();
        assert_eq!(request.scope, session_scope());
        peer.accept(
            call,
            "event.subscribe",
            session_scope(),
            "sub-legacy-session",
        )
        .await;
        let event = wire::object([
            ("id", wire::text("evt-legacy-session")),
            ("created", Domain::Number(0.0)),
            ("sourceEpoch", wire::text(SOURCE)),
            ("type", wire::text("models-dev.refreshed")),
            ("data", wire::object([])),
        ]);
        peer.connection
            .enqueue_event(
                v5::EventRecord {
                    event_id: "evt-legacy-session".into(),
                    created_ms: 0,
                    durable: None,
                    event: payload("ycoding.v5.PublicEvent", &event),
                },
                EventMetadata {
                    subscription_id: "sub-legacy-session".into(),
                    scope: session_scope(),
                    source_epoch: SOURCE.into(),
                    message_id: None,
                    priority: v5::PriorityMode::Interactive,
                },
                peer.now,
            )
            .unwrap();
        peer.now += Budgets::default().interactive_coalesce_ms;
        peer.flush().await;
    });
    let mut session = session.unwrap();
    let connected = timeout(GUARD, session.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&connected, "type"),
        Some(&wire::text("server.connected"))
    );
    let event = timeout(GUARD, session.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&event, "id"),
        Some(&wire::text("evt-legacy-session"))
    );
}

#[compio::test]
async fn tracks_terminal_endings_distinguish_clean_end_and_rejections_from_transient_resync() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert!(client.supports_tracks());
    let requests = peer.socket.take_track_requests().unwrap();

    let (mut ended, _, ended_pub) =
        accepted(client.subscribe_session("ses_ended"), &requests).await;
    let ended_scope = wire::scope(v5::scope::Target::Session("ses_ended".into()));
    assert!(ended_pub.send(track_event_frame(
        "track-ended",
        ended_scope,
        Some(1),
        vec![durable_text_ended_record("ses_ended", 1, 16)],
    )));
    ended_pub.end(PublishDoneCode::TrackEnded, "session deleted");

    let last_event = timeout(GUARD, ended.next())
        .await
        .unwrap()
        .unwrap()
        .expect("buffered durable event before TrackEnded must be delivered");
    assert_eq!(
        wire::field(&last_event, "id"),
        Some(&wire::text("evt-ses_ended-1"))
    );
    assert!(
        timeout(GUARD, ended.next())
            .await
            .unwrap()
            .unwrap()
            .is_none(),
        "PublishDoneCode::TrackEnded must end cleanly with Ok(None)"
    );

    let (mut unauth, _, unauth_pub) =
        accepted(client.subscribe_session("ses_unauth"), &requests).await;
    unauth_pub.end(PublishDoneCode::Unauthorized, "revoked");
    let unauth_err = timeout(GUARD, unauth.next()).await.unwrap().unwrap_err();
    assert!(unauth_err.track_terminal());
    assert!(matches!(
        unauth_err,
        Error::ResyncRequired("track unauthorized")
    ));

    let (missing, ()) = futures_util::join!(client.subscribe_session("ses_missing"), async {
        let request = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
        request.reject(ycoding_moq::REQUEST_ERROR_DOES_NOT_EXIST, "missing");
    });
    let Err(missing_err) = missing else {
        panic!("a rejected track subscription must fail");
    };
    assert!(missing_err.track_terminal());
    assert!(matches!(
        missing_err,
        Error::ResyncRequired("track does not exist")
    ));

    let (unavailable, ()) = futures_util::join!(client.subscribe_session("ses_transient"), async {
        let request = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
        request.reject(0x0, "session store unavailable");
    });
    let Err(unavailable) = unavailable else {
        panic!("a failed lookup must not admit the subscription");
    };
    assert!(!unavailable.track_terminal());
    assert!(matches!(
        unavailable,
        Error::ResyncRequired("track internal error")
    ));

    let (mut transient, _, transient_pub) =
        accepted(client.subscribe_session("ses_transient"), &requests).await;
    transient_pub.end(PublishDoneCode::TooFarBehind, "slow");
    let transient_err = timeout(GUARD, transient.next()).await.unwrap().unwrap_err();
    assert!(!transient_err.track_terminal());
    assert!(matches!(
        transient_err,
        Error::ResyncRequired("track fell behind")
    ));
}

#[compio::test]
async fn stalled_session_calls_leave_sibling_queries_and_commands_runnable() {
    for blocked in ["session.wait", "session.background"] {
        let (client, mut peer) = boot(SOURCE, SOURCE).await;
        let client = client.unwrap();
        let params =
            |id: &str| wire::object([("params", wire::object([("sessionID", wire::text(id))]))]);
        let mut held = Vec::new();
        for _ in 0..limits::PENDING_REQUESTS * 4 {
            let mut call =
                Box::pin(client.call(blocked, Scope::Session(SESSION.into()), params(SESSION)));
            assert!(futures_util::poll!(&mut call).is_pending());
            held.push(call);
        }
        let mut stalled = 0;
        for (sibling, operation_name) in [
            ("ses_sibling", "session.background"),
            ("ses_sibling", "session.wait"),
            (SESSION, "session.todo.list"),
        ]
        .into_iter()
        .cycle()
        .take(9)
        {
            let request = client.call(
                operation_name,
                Scope::Session(sibling.into()),
                params(sibling),
            );
            let serve = async {
                loop {
                    for decision in peer.receive().await {
                        let Decision::Request(request) = decision else {
                            continue;
                        };
                        if request.scope == session_scope()
                            && request.operation_id == operation(blocked).operation_id
                        {
                            stalled += 1;
                            assert!(
                                stalled < limits::PENDING_REQUESTS / 2,
                                "one Session monopolized the connection: {blocked}"
                            );
                            continue;
                        }
                        assert_eq!(
                            request.scope.target,
                            Some(v5::scope::Target::Session(sibling.into()))
                        );
                        assert_eq!(request.operation_id, operation(operation_name).operation_id);
                        peer.reply(
                            request,
                            operation_name,
                            v5::result::Outcome::Success(payload(
                                &operation(operation_name).result_type,
                                &value(if operation_name == "session.todo.list" {
                                    r#"{"data":[]}"#
                                } else {
                                    r#"{"data":{}}"#
                                }),
                            )),
                        )
                        .await;
                        return;
                    }
                }
            };
            let (answer, ()) = timeout(GUARD, async { futures_util::join!(request, serve) })
                .await
                .unwrap();
            answer.unwrap();
        }
        assert!(stalled > 0);
        client.shutdown().await.unwrap();
        let mut unsent = 0;
        for call in held {
            match timeout(GUARD, call).await.unwrap() {
                Err(Error::Unsent) => unsent += 1,
                Err(Error::Unknown) => (),
                other => panic!("unexpected settlement {other:?}"),
            }
        }
        assert_eq!(unsent + stalled, limits::PENDING_REQUESTS * 4);
    }
}

#[compio::test]
async fn queued_backlog_requests_settle_unsent_on_shutdown() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let pending_budget = limits::PENDING_REQUESTS as usize / 2;
    let total = limits::PENDING_REQUESTS as usize * 4;
    let mut handles = Vec::with_capacity(total);
    for _ in 0..total {
        let client = client.clone();
        handles.push(compio::runtime::spawn(async move {
            client
                .call("health.get", Scope::Machine, wire::object([]))
                .await
        }));
    }
    let mut received = Vec::new();
    while received.len() < pending_budget {
        for decision in peer.receive().await {
            if let Decision::Request(request) = decision {
                received.push(request);
            }
        }
    }
    assert_eq!(received.len(), pending_budget);
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await;
    client.shutdown().await.unwrap();
    let mut unsent = 0usize;
    for handle in handles {
        match timeout(GUARD, handle).await.unwrap().unwrap() {
            Err(Error::Unsent) => unsent += 1,
            Err(Error::Unknown) => {}
            other => panic!("unexpected backlog shutdown outcome: {other:?}"),
        }
    }
    assert!(
        unsent == total - pending_budget,
        "all queued backlog requests must settle as Error::Unsent on shutdown, got {unsent}"
    );
}

#[compio::test]
async fn burst_beyond_pending_request_limit_queues_and_completes_without_limit_rejection() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let max = limits::PENDING_REQUESTS as usize;
    let write_cap = max - (max / 4).clamp(1, 8);
    let total = limits::PENDING_REQUESTS as usize + 10;
    let stop = || value(r#"{"payload":{"instanceID":"source-current"}}"#);
    let reply_body = value(r#"{"data":{"accepted":true}}"#);

    let client_task = async {
        let mut futures = Vec::with_capacity(total);
        for _ in 0..total {
            futures.push(client.call("health.stop", Scope::Machine, stop()));
        }
        futures_util::future::join_all(futures).await
    };
    let peer_task = async {
        let mut inflight = Vec::new();
        let mut answered = 0usize;
        let mut max_inflight = 0usize;
        while answered < total {
            while inflight.len() < write_cap && answered + inflight.len() < total {
                let req = peer.request("health.stop").await;
                inflight.push(req);
                max_inflight = max_inflight.max(inflight.len());
            }
            assert!(max_inflight <= write_cap);
            let req = inflight.remove(0);
            peer.reply(
                req,
                "health.stop",
                v5::result::Outcome::Success(payload(
                    &operation("health.stop").result_type,
                    &reply_body,
                )),
            )
            .await;
            answered += 1;
        }
        assert_eq!(max_inflight, write_cap);
    };
    let (results, ()) = timeout(GUARD, async { futures_util::join!(client_task, peer_task) })
        .await
        .unwrap();
    assert_eq!(results.len(), total);
    for (index, result) in results.into_iter().enumerate() {
        assert_eq!(
            result.unwrap_or_else(|err| panic!("call {index} failed: {err}")),
            reply_body
        );
    }

    // A single request exceeding the peer's negotiated normal receive window is permanently
    // oversized and must be rejected immediately rather than queued.
    let (tight_client, tight_peer) = {
        let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
        let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
            .parse()
            .unwrap();
        let digest = listener.certificate_sha256()[0].clone();
        let pin = std::array::from_fn(|index| {
            u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).unwrap()
        });
        let (local, socket) = futures_util::join!(
            dial_webtransport(url, vec![pin], None, limits::SERVER_FRAME_BYTES),
            async {
                let request = listener.accept().await.unwrap();
                request
                    .accept_with_options(Options::new(limits::CLIENT_FRAME_BYTES))
                    .await
                    .unwrap()
            }
        );
        let connection = Connection::new(
            Config {
                local_role: v5::PeerRole::Server,
                peer_role: v5::PeerRole::LocalClient,
                source_epoch: SOURCE.into(),
                connection_epoch: EPOCH.into(),
                budgets: Budgets {
                    normal_window_bytes: 512,
                    ..Budgets::default()
                },
                authorized_sessions: BTreeSet::new(),
                authorized_workspaces: BTreeSet::new(),
                reservation: None,
                event_types: BTreeSet::new(),
                tracks: socket.mapping() == Mapping::Tracks,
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
            mismatch_digest: true,
        };
        let (client, ()) = futures_util::join!(
            timeout(
                GUARD,
                Client::from_carrier(
                    local.unwrap(),
                    url::Url::parse("http://127.0.0.1/").unwrap(),
                    SOURCE.into(),
                    "test-v5".into(),
                    PID,
                )
            ),
            async {
                assert!(peer.receive().await.is_empty());
                peer.flush().await;
            }
        );
        (client.unwrap().unwrap(), peer)
    };
    let oversized = wire::object([
        ("params", wire::object([("sessionID", wire::text(SESSION))])),
        (
            "payload",
            wire::object([("text", wire::text(&"a".repeat(1024)))]),
        ),
    ]);
    assert!(matches!(
        timeout(
            GUARD,
            tight_client.call("session.prompt", Scope::Session(SESSION.into()), oversized)
        )
        .await
        .unwrap(),
        Err(Error::RequestRejected(
            ycoding_protocol::connection::ProtocolError::Limit
        ))
    ));
    drop(tight_peer);
}

#[compio::test]
async fn abandoned_waiting_request_is_dropped_and_shutdown_rejects_waiting_as_unsent() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let max = limits::PENDING_REQUESTS as usize;
    let cap = max - (max / 4).clamp(1, 8);
    let stop =
        |id: &str| wire::object([("payload", wire::object([("instanceID", wire::text(id))]))]);

    let mut active = Vec::with_capacity(cap);
    for index in 0..cap {
        let mut fut = Box::pin(client.call(
            "health.stop",
            Scope::Machine,
            stop(&format!("in-flight-{index}")),
        ));
        let _ = fut.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        active.push(fut);
    }
    let mut received = Vec::with_capacity(cap);
    for _ in 0..cap {
        received.push(peer.request("health.stop").await);
    }

    let mut abandoned = Box::pin(client.call("health.stop", Scope::Machine, stop("abandoned")));
    let _ = abandoned
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()));
    let mut kept = Box::pin(client.call("health.stop", Scope::Machine, stop("kept")));
    let _ = kept.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    let mut unsent_on_shutdown =
        Box::pin(client.call("health.stop", Scope::Machine, stop("unsent-on-shutdown")));
    let _ = unsent_on_shutdown
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()));

    // Let the driver admit all 3 into its waiting queue, then drop `abandoned`.
    yield_now().await;
    drop(abandoned);

    // Complete 1 in-flight request: `kept` must be sent next (never `abandoned`).
    let first = received.remove(0);
    let ok = value(r#"{"data":{"accepted":true}}"#);
    peer.reply(
        first,
        "health.stop",
        v5::result::Outcome::Success(payload(&operation("health.stop").result_type, &ok)),
    )
    .await;
    assert_eq!(timeout(GUARD, active.remove(0)).await.unwrap().unwrap(), ok);

    let next_req = peer.request("health.stop").await;
    let decoded =
        domain_json::decode(&operation("health.stop").request_type, &next_req.payload).unwrap();
    assert_eq!(decoded, stop("kept"));
    peer.reply(
        next_req,
        "health.stop",
        v5::result::Outcome::Success(payload(&operation("health.stop").result_type, &ok)),
    )
    .await;
    assert_eq!(timeout(GUARD, kept).await.unwrap().unwrap(), ok);

    // Fill that single freed slot again with a new in-flight request so `unsent_on_shutdown`
    // stays queued? Actually `unsent_on_shutdown` was promoted when `kept` finished! Let's
    // verify shutdown rejects any queued request as `Error::Unsent` while sent ones are `Unknown`.
    let promoted = peer.request("health.stop").await;
    let decoded_promoted =
        domain_json::decode(&operation("health.stop").request_type, &promoted.payload).unwrap();
    assert_eq!(decoded_promoted, stop("unsent-on-shutdown"));

    // All `cap` slots are full again (`active.len() == cap - 1` + `unsent_on_shutdown`).
    let mut queued_for_shutdown =
        Box::pin(client.call("health.stop", Scope::Machine, stop("queued-at-shutdown")));
    let _ = queued_for_shutdown
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()));
    yield_now().await;

    let (shutdown, ()) = futures_util::join!(client.shutdown(), async {
        loop {
            match timeout(GUARD, peer.socket.recv()).await.unwrap() {
                Incoming::Closed { .. } => break,
                Incoming::Frame(_) => {}
                other => panic!("unexpected shutdown incoming: {other:?}"),
            }
        }
    });
    shutdown.unwrap();
    assert!(matches!(
        timeout(GUARD, queued_for_shutdown).await.unwrap(),
        Err(Error::Unsent)
    ));
    assert!(matches!(
        timeout(GUARD, unsent_on_shutdown).await.unwrap(),
        Err(Error::Unknown)
    ));
    for pending in active {
        assert!(matches!(
            timeout(GUARD, pending).await.unwrap(),
            Err(Error::Unknown)
        ));
    }
}

fn log_track_record(seq: u64, synced: bool) -> v5::EventRecord {
    let event_id = format!("evt-{seq}");
    let value = if synced {
        wire::object([
            ("type", wire::text("log.synced")),
            ("aggregateID", wire::text(SESSION)),
            ("seq", Domain::Number(seq as f64)),
            ("sourceEpoch", wire::text(SOURCE)),
        ])
    } else {
        wire::object([
            ("id", wire::text(&event_id)),
            ("type", wire::text("session.agent.selected")),
            ("created", Domain::Number(0.0)),
            ("sourceEpoch", wire::text(SOURCE)),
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
    v5::EventRecord {
        event_id,
        created_ms: 0,
        durable: Some(v5::DurablePosition {
            aggregate_id: SESSION.into(),
            sequence: seq,
            version: 1,
        }),
        event: payload("ycoding.v5.SessionLogItem", &value),
    }
}

fn event_fragments(record: &v5::EventRecord) -> Vec<v5::EventRecord> {
    let bytes = record.encode_to_vec();
    let piece_bytes = limits::BULK_PIECE_BYTES as usize;
    bytes
        .chunks(piece_bytes)
        .enumerate()
        .map(|(index, data)| v5::EventRecord {
            event_id: record.event_id.clone(),
            created_ms: record.created_ms,
            durable: None,
            event: v5::TypedPayload {
                type_name: v5::TrackEventFragment::full_name(),
                payload: v5::TrackEventFragment {
                    total_bytes: bytes.len() as u32,
                    offset: (piece_bytes * index) as u32,
                    data: data.to_vec(),
                }
                .encode_to_vec(),
            },
        })
        .collect()
}

#[compio::test]
async fn native_fragment_scope_must_match_the_live_track() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let requests = peer.socket.take_track_requests().unwrap();
    let (mut live, _, publisher) = accepted(client.subscribe_session(SESSION), &requests).await;
    let record = durable_text_ended_record("ses_other", 10, limits::SERVER_FRAME_BYTES as usize);
    let other_scope = wire::scope(v5::scope::Target::Session("ses_other".into()));
    for (index, fragment) in event_fragments(&record).into_iter().enumerate() {
        assert!(publisher.send(track_event_frame(
            "live",
            other_scope.clone(),
            Some(index as u64 + 1),
            vec![fragment],
        )));
    }
    assert!(matches!(
        timeout(GUARD, live.next()).await.unwrap(),
        Err(Error::ResyncRequired("event track scope changed"))
    ));

    let (mut live, _, publisher) = accepted(client.subscribe_session(SESSION), &requests).await;
    assert!(publisher.send(track_event_frame(
        "live",
        session_scope(),
        Some(1),
        vec![durable_text_ended_record(SESSION, 11, 8)],
    )));
    let event = timeout(GUARD, live.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&event, "id"),
        Some(&wire::text(&format!("evt-{SESSION}-11")))
    );
}

#[compio::test]
async fn interrupted_native_fragment_never_advances_log_cursor_and_clean_retry_reassembles() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    let requests = peer.socket.take_track_requests().unwrap();
    let (mut log, track, publisher) =
        accepted(client.subscribe_session_log(SESSION), &requests).await;
    let scope = session_scope();
    let sub_id = track.rsplit('/').next().unwrap();
    assert!(publisher.send(track_event_frame(
        sub_id,
        scope.clone(),
        Some(1),
        vec![log_track_record(5, false)],
    )));
    assert!(timeout(GUARD, log.next()).await.unwrap().unwrap().is_some());
    assert_eq!(log.cursor(), Some(5));

    let record = durable_text_ended_record(SESSION, 6, limits::SERVER_FRAME_BYTES as usize);
    let record = v5::EventRecord {
        event: v5::TypedPayload {
            type_name: v5::SessionLogItem::full_name(),
            payload: domain_json::encode(
                &v5::SessionLogItem::full_name(),
                &wire::decode(&record.event).unwrap(),
                limits::BULK_MESSAGE_BYTES as usize,
            )
            .unwrap(),
        },
        ..record
    };
    let fragments = event_fragments(&record);
    assert!(fragments.len() > 1);
    assert!(publisher.send(track_event_frame(
        sub_id,
        scope.clone(),
        Some(2),
        vec![fragments[0].clone()],
    )));
    publisher.end(PublishDoneCode::TrackEnded, "ended mid-record");
    assert!(matches!(
        timeout(GUARD, log.next()).await.unwrap(),
        Err(Error::ResyncRequired("incomplete event transfer"))
    ));
    assert_eq!(log.cursor(), Some(5));

    let (mut retry, track, publisher) =
        accepted(client.subscribe_session_log(SESSION), &requests).await;
    let sub_id = track.rsplit('/').next().unwrap();
    let synced_ordinal = fragments.len() as u64 + 1;
    for (index, fragment) in fragments.into_iter().enumerate() {
        assert!(publisher.send(track_event_frame(
            sub_id,
            scope.clone(),
            Some(index as u64 + 1),
            vec![fragment],
        )));
    }
    assert!(publisher.send(track_event_frame(
        sub_id,
        scope,
        Some(synced_ordinal),
        vec![log_track_record(8, true)],
    )));
    publisher.end(PublishDoneCode::TrackEnded, "log complete");
    let event = timeout(GUARD, retry.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(event, wire::decode(&record.event).unwrap());
    assert_eq!(retry.cursor(), Some(6));
    let synced = timeout(GUARD, retry.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&synced, "type"),
        Some(&wire::text("log.synced"))
    );
    assert_eq!(retry.cursor(), Some(8));
    assert!(
        timeout(GUARD, retry.next())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
}

async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await;
}

#[compio::test]
async fn recovery_live_replacement_rejects_foreign_durable_owners_without_losing_siblings() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert_eq!(peer.receive().await, vec![Decision::Established]);
    peer.flush().await;
    let requests = peer.socket.take_track_requests().unwrap();
    let sibling_id = "ses_sibling";
    let (mut sibling, _, other) = accepted(client.subscribe_session(sibling_id), &requests).await;
    for ordinal in 1..=3 {
        let (mut live, _, publisher) = accepted(client.subscribe_session(SESSION), &requests).await;
        let mut foreign = durable_text_ended_record(sibling_id, ordinal, 16);
        match ordinal {
            1 => {}
            2 => foreign.durable.as_mut().unwrap().aggregate_id = SESSION.into(),
            _ => foreign.event = durable_text_ended_record(SESSION, ordinal, 16).event,
        }
        assert!(publisher.send(track_event_frame(
            "live",
            session_scope(),
            Some(1),
            vec![foreign],
        )));
        let result = timeout(GUARD, live.next()).await.unwrap();
        assert!(
            matches!(result, Err(Error::ResyncRequired(_))),
            "wrong durable owner reached the active subscription at replacement {ordinal}"
        );
        assert_eq!(live.cursor(), None);
        assert!(live.next().await.unwrap().is_none());
        assert!(other.send(track_event_frame(
            "other",
            wire::scope(v5::scope::Target::Session(sibling_id.into())),
            Some(ordinal),
            vec![durable_text_ended_record(sibling_id, ordinal, 16)],
        )));
        let event = timeout(GUARD, sibling.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            wire::field(&event, "id"),
            Some(&wire::text(&format!("evt-{sibling_id}-{ordinal}")))
        );
    }
    let (mut live, _, publisher) = accepted(client.subscribe_session(SESSION), &requests).await;
    assert!(publisher.send(track_event_frame(
        "live",
        session_scope(),
        Some(1),
        vec![durable_text_ended_record(SESSION, 17, 16)],
    )));
    let event = timeout(GUARD, live.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&event, "id"),
        Some(&wire::text("evt-ses_fixture-17"))
    );
    client.shutdown().await.unwrap();
}

#[compio::test]
async fn recovery_finite_log_cannot_advance_past_its_sync_watermark() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert_eq!(peer.receive().await, vec![Decision::Established]);
    peer.flush().await;
    let requests = peer.socket.take_track_requests().unwrap();
    let (mut log, track, publisher) =
        accepted(client.subscribe_session_log(SESSION), &requests).await;
    let id = track.rsplit_once('/').unwrap().1;
    assert!(publisher.send(track_event_frame(
        id,
        session_scope(),
        Some(1),
        vec![log_track_record(3, false), log_track_record(9, true)],
    )));
    for seq in [3, 9] {
        assert!(timeout(GUARD, log.next()).await.unwrap().unwrap().is_some());
        assert_eq!(log.cursor(), Some(seq));
    }
    assert!(publisher.send(track_event_frame(
        id,
        session_scope(),
        Some(2),
        vec![log_track_record(10, false)],
    )));
    publisher.end(PublishDoneCode::TrackEnded, "complete");
    assert!(
        matches!(
            timeout(GUARD, log.next()).await.unwrap(),
            Err(Error::ResyncRequired(_))
        ),
        "finite log delivered a record beyond log.synced"
    );
    assert_eq!(log.cursor(), Some(9));
    assert!(log.next().await.unwrap().is_none());
    let (mut fresh, track, publisher) =
        accepted(client.subscribe_session_log(SESSION), &requests).await;
    assert!(publisher.send(track_event_frame(
        track.rsplit_once('/').unwrap().1,
        session_scope(),
        Some(1),
        vec![log_track_record(10, false), log_track_record(10, true)],
    )));
    publisher.end(PublishDoneCode::TrackEnded, "complete");
    for kind in ["session.agent.selected", "log.synced"] {
        let event = timeout(GUARD, fresh.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(wire::field(&event, "type"), Some(&wire::text(kind)));
        assert_eq!(fresh.cursor(), Some(10));
    }
    assert!(
        timeout(GUARD, fresh.next())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    client.shutdown().await.unwrap();
}

#[compio::test]
async fn slow_log_track_consumer_backpressures_without_resync_while_siblings_and_rpc_deliver() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert!(client.supports_tracks());
    let requests = peer.socket.take_track_requests().unwrap();

    let (mut log, track, log_pub) =
        accepted(client.subscribe_session_log(SESSION), &requests).await;
    let sub_id = track
        .strip_prefix(&format!("session/{SESSION}/log/"))
        .unwrap()
        .to_owned();

    let (mut sibling, track, sibling_pub) =
        accepted(client.subscribe_session("ses_sibling"), &requests).await;
    assert_eq!(track, "session/ses_sibling/live");

    let total = 3 * limits::EVENT_BATCH_COUNT;
    for seq in 1..=total {
        assert!(log_pub.send(track_event_frame(
            &sub_id,
            session_scope(),
            Some(seq),
            vec![log_track_record(seq, false)],
        )));
    }
    assert!(log_pub.send(track_event_frame(
        &sub_id,
        session_scope(),
        Some(total + 1),
        vec![log_track_record(total, true)],
    )));
    log_pub.end(PublishDoneCode::TrackEnded, "log complete");

    assert!(sibling_pub.send(track_event_frame(
        "track-sibling",
        wire::scope(v5::scope::Target::Session("ses_sibling".into())),
        Some(1),
        vec![durable_text_ended_record("ses_sibling", 1, 16)],
    )));
    let delivered = timeout(GUARD, sibling.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&delivered, "id"),
        Some(&wire::text("evt-ses_sibling-1"))
    );

    let stop = value(r#"{"payload":{"instanceID":"source-current"}}"#);
    let (rpc_result, ()) =
        futures_util::join!(client.call("health.stop", Scope::Machine, stop), async {
            let call = peer.request("health.stop").await;
            peer.reply(
                call,
                "health.stop",
                v5::result::Outcome::Success(payload(
                    &operation("health.stop").result_type,
                    &value(r#"{"data":{"accepted":true}}"#),
                )),
            )
            .await;
        });
    assert_eq!(rpc_result.unwrap(), value(r#"{"data":{"accepted":true}}"#));
    compio::time::sleep(Duration::from_millis(200)).await;

    for seq in 1..=total {
        let event = timeout(GUARD, log.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(
            wire::field(&event, "id"),
            Some(&wire::text(&format!("evt-{seq}")))
        );
        assert_eq!(log.cursor(), Some(seq));
    }
    let synced = timeout(GUARD, log.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&synced, "type"),
        Some(&wire::text("log.synced"))
    );
    assert!(timeout(GUARD, log.next()).await.unwrap().unwrap().is_none());
}

#[compio::test]
async fn subscribe_session_log_uses_dedicated_track_and_falls_back_on_legacy_peer() {
    let (client, mut peer) = boot(SOURCE, SOURCE).await;
    let client = client.unwrap();
    assert!(client.supports_tracks());
    let requests = peer.socket.take_track_requests().unwrap();

    let (mut log, track, publisher) =
        accepted(client.subscribe_session_log(SESSION), &requests).await;
    assert!(
        track.starts_with(&format!("session/{SESSION}/log/")),
        "unexpected track: {track}"
    );
    let sub_id = track
        .strip_prefix(&format!("session/{SESSION}/log/"))
        .unwrap()
        .to_owned();

    assert!(publisher.send(track_event_frame(
        &sub_id,
        session_scope(),
        Some(1),
        vec![log_track_record(5, false)],
    )));
    assert!(publisher.send(track_event_frame(
        &sub_id,
        session_scope(),
        Some(2),
        vec![log_track_record(7, true)],
    )));
    publisher.end(PublishDoneCode::TrackEnded, "log complete");

    let first = timeout(GUARD, log.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(wire::field(&first, "id"), Some(&wire::text("evt-5")));
    assert_eq!(log.cursor(), Some(5));
    let synced = timeout(GUARD, log.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(
        wire::field(&synced, "type"),
        Some(&wire::text("log.synced"))
    );
    assert_eq!(log.cursor(), Some(7));
    assert!(timeout(GUARD, log.next()).await.unwrap().unwrap().is_none());

    // Ending a finite log track before log.synced must surface ResyncRequired.
    let (mut incomplete, _, inc_pub) =
        accepted(client.subscribe_session_log(SESSION), &requests).await;
    inc_pub.end(PublishDoneCode::TrackEnded, "session disappeared");
    assert!(matches!(
        timeout(GUARD, incomplete.next()).await.unwrap(),
        Err(Error::ResyncRequired(
            "stream ended without a complete replay"
        ))
    ));

    // Legacy peer falls back to the session.log RPC stream.
    let (legacy_client, mut legacy_peer) = boot_with_options(
        SOURCE,
        SOURCE,
        true,
        Options::legacy(limits::CLIENT_FRAME_BYTES),
    )
    .await;
    let legacy_client = legacy_client.unwrap();
    assert!(!legacy_client.supports_tracks());
    let (legacy_log, ()) =
        futures_util::join!(legacy_client.subscribe_session_log(SESSION), async {
            let call = legacy_peer.request("session.log").await;
            let parsed = decode_strict::<v5::SessionLogRequest>(&call.payload).unwrap();
            assert_eq!(parsed.query.after, None);
            assert_eq!(parsed.query.follow, Some(false));
            legacy_peer
                .accept(call, "session.log", session_scope(), "sub-legacy-log")
                .await;
            legacy_peer.log_item("sub-legacy-log", SOURCE, 3, false);
            legacy_peer.log_item("sub-legacy-log", SOURCE, 3, true);
            legacy_peer.end("sub-legacy-log").await;
        });
    let mut legacy_log = legacy_log.unwrap();
    let item = timeout(GUARD, legacy_log.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(wire::field(&item, "id"), Some(&wire::text("evt-3")));
    assert_eq!(legacy_log.cursor(), Some(3));
    let synced = timeout(GUARD, legacy_log.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::field(&synced, "type"),
        Some(&wire::text("log.synced"))
    );
    assert!(
        timeout(GUARD, legacy_log.next())
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
}

const RELEASED_REQUESTS: &[(&str, &[&str])] = &[
    ("model.list", &["query"]),
    ("session.team.shell.list", &[]),
    ("incident.recent", &["query"]),
    ("usage.report", &["query"]),
    ("session.usageReport", &["params", "query"]),
];

fn request_fields(names: &[&str]) -> Domain {
    Domain::Object(
        names
            .iter()
            .map(|name| (name.encode_utf16().collect(), wire::object([])))
            .collect(),
    )
}

fn field_names(request: &Domain) -> Vec<String> {
    let Domain::Object(fields) = request else {
        panic!("request object")
    };
    fields
        .iter()
        .map(|(name, _)| String::from_utf16(name).unwrap())
        .collect()
}

#[test]
fn a_peer_on_another_contract_is_sent_only_the_fields_0_4_6_accepts() {
    for (operation, released) in RELEASED_REQUESTS {
        for asked in [false, true] {
            let mut names = released.to_vec();
            names.extend(asked.then_some("additions"));
            let mut request = request_fields(&names);
            peer_additions(operation, &mut request, false);
            assert_eq!(field_names(&request), *released, "{operation}");
        }
    }
}

#[test]
fn a_peer_on_this_contract_is_asked_for_the_additions_once() {
    for (operation, released) in RELEASED_REQUESTS {
        for asked in [false, true] {
            let mut names = released.to_vec();
            names.extend(asked.then_some("additions"));
            let mut request = request_fields(&names);
            peer_additions(operation, &mut request, true);
            let mut expected = released.to_vec();
            expected.push("additions");
            assert_eq!(field_names(&request), expected, "{operation}");
        }
    }
    let mut request = request_fields(&["query"]);
    peer_additions("session.list", &mut request, true);
    assert_eq!(field_names(&request), ["query"]);
}
