use prost::{Message, Name};
use std::collections::BTreeSet;
use ycoding_protocol::connection::{
    Budgets, Config, Connection, Decision, Direction, EventMetadata, Outcome, PONG_TIMEOUT_MS,
    ProtocolError, RELAY_PONG_TIMEOUT_MS, event_reservation_bytes,
};
use ycoding_protocol::{OPERATIONS, decode_strict, encode_lossless, limits, v5, validate_binary};

fn text(value: &str) -> v5::LosslessString {
    encode_lossless(&value.encode_utf16().collect::<Vec<_>>())
}

fn manifest_vector(name: &str) -> Vec<u8> {
    let manifest = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../protocol/ycoding/v5/testdata/manifest.tsv"),
    )
    .unwrap();
    let hex = manifest
        .lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .find(|row| row[0] == name)
        .unwrap()[4];
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
        .collect()
}

fn event_types() -> BTreeSet<String> {
    BTreeSet::from([
        v5::PublicEvent::full_name(),
        v5::SessionLogItem::full_name(),
        v5::IndexNotice::full_name(),
    ])
}

fn machine_scope() -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Machine(v5::Empty {})),
    }
}

fn session_scope(id: &str) -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Session(id.into())),
    }
}

fn global_scope() -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    }
}

fn handoff_one(conn: &mut Connection, now: u64) -> Option<(v5::Frame, Option<String>, u8)> {
    let prepared = conn.prepare_handoff(now)?;
    let track = prepared.track_id().map(str::to_owned);
    let priority = prepared.priority();
    let bytes = prepared.frame().encoded_len() as u64;
    let decisions = conn.handoff(prepared, bytes, now).unwrap();
    let frame = decisions
        .into_iter()
        .find_map(|decision| match decision {
            Decision::Send(frame) => Some(frame),
            _ => None,
        })
        .expect("handoff emits Send");
    Some((frame, track, priority))
}

fn deliver(conn: &mut Connection, frame: v5::Frame, now: u64) -> Vec<Decision> {
    let bytes = frame.encoded_len() as u64;
    let token = conn.admit_incoming(bytes).expect("incoming admitted");
    conn.accept_incoming(&token, frame, now).unwrap()
}

fn drain_controls(client: &mut Connection, server: &mut Connection, now: u64) {
    loop {
        let mut moved = false;
        while let Some((frame, _, _)) = handoff_one(client, now) {
            deliver(server, frame, now);
            moved = true;
        }
        while let Some((frame, _, _)) = handoff_one(server, now) {
            deliver(client, frame, now);
            moved = true;
        }
        if !moved {
            break;
        }
    }
}

fn establish_pair(budgets: Budgets, tracks: bool) -> (Connection, Connection) {
    establish_with(budgets, tracks, |_| {})
}

fn establish_with(
    budgets: Budgets,
    tracks: bool,
    bind: impl FnOnce(&mut Connection),
) -> (Connection, Connection) {
    let mut client = Connection::new(
        Config {
            local_role: v5::PeerRole::LocalClient,
            peer_role: v5::PeerRole::Server,
            source_epoch: "source".into(),
            connection_epoch: "epoch".into(),
            budgets: budgets.clone(),
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: event_types(),
            tracks,
        },
        OPERATIONS.clone(),
        0,
    )
    .unwrap();
    let mut server = Connection::new(
        Config {
            local_role: v5::PeerRole::Server,
            peer_role: v5::PeerRole::LocalClient,
            source_epoch: "source".into(),
            connection_epoch: "epoch".into(),
            budgets,
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: event_types(),
            tracks,
        },
        OPERATIONS.clone(),
        0,
    )
    .unwrap();

    bind(&mut server);
    client.start(1).unwrap();
    let (hello, track, prio) = handoff_one(&mut client, 1).unwrap();
    assert_eq!(track, None);
    assert_eq!(prio, 0);
    deliver(&mut server, hello, 1);

    let (ready, track, prio) = handoff_one(&mut server, 2).unwrap();
    assert_eq!(track, None);
    assert_eq!(prio, 0);
    let decisions = deliver(&mut client, ready, 2);
    assert!(decisions.iter().any(|d| matches!(d, Decision::Established)));

    let (ping, track, prio) = handoff_one(&mut client, 3).unwrap();
    assert_eq!(track, None);
    assert_eq!(prio, 0);
    let decisions = deliver(&mut server, ping, 3);
    assert!(decisions.iter().any(|d| matches!(d, Decision::Established)));

    let (pong, track, prio) = handoff_one(&mut server, 3).unwrap();
    assert_eq!(track, None);
    assert_eq!(prio, 0);
    deliver(&mut client, pong, 3);

    (client, server)
}

fn subscribe_index(client: &mut Connection, server: &mut Connection, sub_id: &str, now: u64) {
    let payload = v5::IndexSubscribeRequest {}.encode_to_vec();
    let req_id = client
        .request(4118, machine_scope(), payload, 1024, now)
        .unwrap();
    let (req_frame, _, _) = handoff_one(client, now).unwrap();
    let req_ord = req_frame.delivery_ordinal.unwrap();
    deliver(server, req_frame, now);
    server
        .consume(v5::LedgerClass::Normal, req_ord, now)
        .unwrap();
    let result = v5::Result {
        request_id: req_id.clone(),
        operation_id: 4118,
        settlement: v5::Settlement::Completed as i32,
        outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
            type_name: v5::IndexSubscribeResult::full_name(),
            payload: v5::IndexSubscribeResult {
                subscription_id: text(sub_id),
            }
            .encode_to_vec(),
        })),
    };
    server.respond(result, 1024, now).unwrap();
    let (res_frame, _, _) = handoff_one(server, now).unwrap();
    let res_ord = res_frame.delivery_ordinal.unwrap();
    deliver(client, res_frame, now);
    client
        .consume(v5::LedgerClass::Normal, res_ord, now)
        .unwrap();
    server
        .accept_subscription(
            &req_id,
            sub_id.into(),
            machine_scope(),
            now,
            Direction::Send,
            None,
        )
        .unwrap();
    client
        .accept_subscription(
            &req_id,
            sub_id.into(),
            machine_scope(),
            now,
            Direction::Receive,
            None,
        )
        .unwrap();
}

fn subscribe_session(
    client: &mut Connection,
    server: &mut Connection,
    session_id: &str,
    sub_id: &str,
    now: u64,
) {
    let scope = session_scope(session_id);
    let payload = v5::EventSubscribeRequest {
        scope: scope.clone(),
    }
    .encode_to_vec();
    let req_id = client
        .request(4000, global_scope(), payload, 1024, now)
        .unwrap();
    let (req_frame, _, _) = handoff_one(client, now).unwrap();
    let req_ord = req_frame.delivery_ordinal.unwrap();
    deliver(server, req_frame, now);
    server
        .consume(v5::LedgerClass::Normal, req_ord, now)
        .unwrap();
    let result = v5::Result {
        request_id: req_id.clone(),
        operation_id: 4000,
        settlement: v5::Settlement::Completed as i32,
        outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
            type_name: "ycoding.v5.event_subscribe_Result".into(),
            payload: v5::EventSubscribeResult {
                subscription_id: text(sub_id),
            }
            .encode_to_vec(),
        })),
    };
    server.respond(result, 1024, now).unwrap();
    let (res_frame, _, _) = handoff_one(server, now).unwrap();
    let res_ord = res_frame.delivery_ordinal.unwrap();
    deliver(client, res_frame, now);
    client
        .consume(v5::LedgerClass::Normal, res_ord, now)
        .unwrap();
    server
        .accept_subscription(
            &req_id,
            sub_id.into(),
            scope.clone(),
            now,
            Direction::Send,
            None,
        )
        .unwrap();
    client
        .accept_subscription(&req_id, sub_id.into(), scope, now, Direction::Receive, None)
        .unwrap();
}

#[test]
fn track_frames_omit_tiny_receipts_and_accept_older_peer_receipts_out_of_order() {
    let (mut client, mut server) = establish_pair(Budgets::default(), true);
    subscribe_index(&mut client, &mut server, "index-sub", 4);
    drain_controls(&mut client, &mut server, 30);
    server
        .enqueue_event(
            index_event("index-event", "session"),
            EventMetadata {
                subscription_id: "index-sub".into(),
                scope: machine_scope(),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            30,
        )
        .unwrap();
    let (mut event, track, _) = handoff_one(&mut server, 70).unwrap();
    assert_eq!(track.as_deref(), Some("index"));
    assert_eq!(event.tiny_consumed_through, None);

    let (ping, _, _) = handoff_one(&mut client, 20_003).unwrap();
    let sent = ping.delivery_ordinal;
    assert!(deliver(&mut server, ping, 20_003).is_empty());
    let (pong, _, _) = handoff_one(&mut server, 20_003).unwrap();
    assert_eq!(pong.tiny_consumed_through, sent);
    assert!(deliver(&mut client, pong, 20_003).is_empty());
    assert_eq!(client.stats().handed_bytes[3], 0);

    event.tiny_consumed_through = Some(1);
    assert!(matches!(
        deliver(&mut client, event, 20_003).as_slice(),
        [Decision::Events(_)]
    ));
    assert_eq!(client.stats().handed_bytes[3], 0);
}

#[test]
fn simultaneous_tiny_credit_bursts_leave_room_for_both_probe_replies() {
    let (mut client, mut server) = establish_pair(
        Budgets {
            tiny_queue_count: 4,
            ..Budgets::default()
        },
        true,
    );
    let mut from_client = Vec::new();
    let mut from_server = Vec::new();
    for (id, now) in [("first", 4), ("second", 30)] {
        subscribe_index(&mut client, &mut server, id, now);
        from_client.push(handoff_one(&mut client, now + 25).unwrap().0);
        from_server.push(handoff_one(&mut server, now + 25).unwrap().0);
    }
    assert_eq!(client.next_deadline(), Some(55));
    assert_eq!(server.next_deadline(), Some(55));
    for (conn, frames) in [
        (&mut client, &mut from_client),
        (&mut server, &mut from_server),
    ] {
        let (probe, _, _) = handoff_one(conn, 55).unwrap();
        assert!(matches!(
            probe.body,
            Some(v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::Ping(_)),
            }))
        ));
        frames.push(probe);
    }
    for (conn, frames) in [(&mut server, from_client), (&mut client, from_server)] {
        for frame in frames {
            assert!(deliver(conn, frame, 56).is_empty());
        }
    }
    let (client_pong, _, _) = handoff_one(&mut client, 56).unwrap();
    let (server_pong, _, _) = handoff_one(&mut server, 56).unwrap();
    for (conn, pong) in [(&mut client, server_pong), (&mut server, client_pong)] {
        assert!(matches!(
            pong.body,
            Some(v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::Pong(_)),
            }))
        ));
        assert!(deliver(conn, pong, 57).is_empty());
        assert!(handoff_one(conn, 57).is_none());
        assert_eq!(conn.next_deadline(), Some(20_055));
    }
}

fn subscribe_log(
    client: &mut Connection,
    server: &mut Connection,
    session_id: &str,
    sub_id: &str,
    now: u64,
) {
    let scope = session_scope(session_id);
    let payload = v5::SessionLogRequest {
        params: v5::SessionLogRequestParams {
            session_id: text(session_id),
        },
        query: v5::SessionLogRequestQuery {
            after: None,
            follow: Some(false),
        },
    }
    .encode_to_vec();
    let req_id = client
        .request(4039, scope.clone(), payload, 1024, now)
        .unwrap();
    let (req_frame, _, _) = handoff_one(client, now).unwrap();
    let req_ord = req_frame.delivery_ordinal.unwrap();
    deliver(server, req_frame, now);
    server
        .consume(v5::LedgerClass::Normal, req_ord, now)
        .unwrap();
    let result = v5::Result {
        request_id: req_id.clone(),
        operation_id: 4039,
        settlement: v5::Settlement::Completed as i32,
        outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
            type_name: "ycoding.v5.session_log_Result".into(),
            payload: v5::SessionLogResult {
                subscription_id: text(sub_id),
            }
            .encode_to_vec(),
        })),
    };
    server.respond(result, 1024, now).unwrap();
    let (res_frame, _, _) = handoff_one(server, now).unwrap();
    let res_ord = res_frame.delivery_ordinal.unwrap();
    deliver(client, res_frame, now);
    client
        .consume(v5::LedgerClass::Normal, res_ord, now)
        .unwrap();
    server
        .accept_subscription(
            &req_id,
            sub_id.into(),
            scope.clone(),
            now,
            Direction::Send,
            None,
        )
        .unwrap();
    client
        .accept_subscription(&req_id, sub_id.into(), scope, now, Direction::Receive, None)
        .unwrap();
}

fn index_event(id: &str, session_id: &str) -> v5::EventRecord {
    v5::EventRecord {
        event_id: id.into(),
        created_ms: 10,
        durable: None,
        event: v5::TypedPayload {
            type_name: v5::IndexNotice::full_name(),
            payload: v5::IndexNotice {
                kind: v5::IndexNoticeKind::IndexNoticeSessionState as i32,
                session_id: Some(session_id.into()),
                state: Some(v5::IndexSessionState::Running as i32),
                event_type: Some("session.status".into()),
                ..Default::default()
            }
            .encode_to_vec(),
        },
    }
}

fn delta_event(id: &str) -> v5::EventRecord {
    v5::EventRecord {
        event_id: id.into(),
        created_ms: 10,
        durable: None,
        event: v5::TypedPayload {
            type_name: v5::PublicEvent::full_name(),
            payload: manifest_vector("public-text-delta"),
        },
    }
}

fn durable_event(id: &str, seq: u64) -> v5::EventRecord {
    v5::EventRecord {
        event_id: id.into(),
        created_ms: 10,
        durable: Some(v5::DurablePosition {
            aggregate_id: "ses_a".into(),
            sequence: seq,
            version: 1,
        }),
        event: v5::TypedPayload {
            type_name: v5::PublicEvent::full_name(),
            payload: manifest_vector("public-durable"),
        },
    }
}

fn log_event(id: &str, seq: u64) -> v5::EventRecord {
    let durable = decode_strict::<v5::PublicEvent>(&manifest_vector("public-durable")).unwrap();
    let Some(v5::public_event::Kind::SessionRevertCleared(inner)) = durable.kind else {
        panic!("expected durable event");
    };
    let item = v5::SessionLogItem {
        kind: Some(v5::session_log_item::Kind::Value50(inner)),
    };
    v5::EventRecord {
        event_id: id.into(),
        created_ms: 10,
        durable: Some(v5::DurablePosition {
            aggregate_id: "ses_a".into(),
            sequence: seq,
            version: 1,
        }),
        event: v5::TypedPayload {
            type_name: v5::SessionLogItem::full_name(),
            payload: item.encode_to_vec(),
        },
    }
}

#[test]
fn credit_with_track_id_and_index_notice_validation() {
    for ledger in [
        v5::LedgerClass::Normal,
        v5::LedgerClass::Event,
        v5::LedgerClass::Bulk,
    ] {
        let valid = v5::Credit {
            ledger: ledger as i32,
            consumed_through: 1,
            transfer_id: None,
            track_id: Some("session/ses_1/live".into()),
        };
        let encoded = valid.encode_to_vec();
        assert_eq!(decode_strict::<v5::Credit>(&encoded).unwrap(), valid);
    }

    for invalid in [
        v5::Credit {
            ledger: v5::LedgerClass::Event as i32,
            consumed_through: 1,
            transfer_id: None,
            track_id: Some(String::new()),
        },
        v5::Credit {
            ledger: v5::LedgerClass::Tiny as i32,
            consumed_through: 1,
            transfer_id: None,
            track_id: Some("index".into()),
        },
        v5::Credit {
            ledger: v5::LedgerClass::Event as i32,
            consumed_through: 0,
            transfer_id: None,
            track_id: Some("index".into()),
        },
        v5::Credit {
            ledger: v5::LedgerClass::Bulk as i32,
            consumed_through: 1,
            transfer_id: Some("t".into()),
            track_id: Some("bulk/t".into()),
        },
    ] {
        assert!(validate_binary("ycoding.v5.Credit", &invalid.encode_to_vec()).is_err());
    }

    let ok_notice = v5::IndexNotice {
        kind: v5::IndexNoticeKind::IndexNoticeSessionLifecycle as i32,
        session_id: Some("ses_1".into()),
        title: Some(text(&"a".repeat(120))),
        event_type: Some("session.renamed".into()),
        ..Default::default()
    };
    assert!(decode_strict::<v5::IndexNotice>(&ok_notice.encode_to_vec()).is_ok());

    let long_title = v5::IndexNotice {
        kind: v5::IndexNoticeKind::IndexNoticeSessionLifecycle as i32,
        title: Some(text(&"a".repeat(121))),
        ..Default::default()
    };
    assert!(validate_binary("ycoding.v5.IndexNotice", &long_title.encode_to_vec()).is_err());

    let untrimmed_title = v5::IndexNotice {
        kind: v5::IndexNoticeKind::IndexNoticeSessionLifecycle as i32,
        title: Some(text(" padded")),
        ..Default::default()
    };
    assert!(validate_binary("ycoding.v5.IndexNotice", &untrimmed_title.encode_to_vec()).is_err());

    let subscribe = OPERATIONS
        .iter()
        .find(|op| op.operation_id == 4118)
        .expect("index.subscribe");
    assert_eq!(subscribe.diagnostic_name, "index.subscribe");
    assert_eq!(subscribe.scope, v5::ScopeKind::Machine as i32);
    assert_eq!(subscribe.streaming, v5::Streaming::Events as i32);
    assert_eq!(subscribe.event_types, ["ycoding.v5.IndexNotice"]);
    assert_eq!(
        subscribe.roles,
        [
            v5::PeerRole::LocalClient as i32,
            v5::PeerRole::RemoteClient as i32,
            v5::PeerRole::Relay as i32,
        ]
    );
    let unsubscribe = OPERATIONS
        .iter()
        .find(|op| op.operation_id == 4119)
        .expect("index.unsubscribe");
    assert_eq!(unsubscribe.diagnostic_name, "index.unsubscribe");
    assert_eq!(unsubscribe.scope, v5::ScopeKind::Machine as i32);
}

#[test]
fn keyed_receive_window_survives_prepare_abort_and_retires_only_its_credit() {
    let (mut client, _) = establish_pair(Budgets::default(), true);
    let object = 150 * 1024;
    client
        .consume_dynamic_events("delivery:4", 1, object, 4)
        .unwrap();
    let first = client.prepare_handoff(4).unwrap();
    assert_eq!(
        client.consume_dynamic_events("delivery:4", 2, object, 4),
        Err(ProtocolError::Limit)
    );
    client.abort_prepared(first).unwrap();
    assert_eq!(
        client.consume_dynamic_events("delivery:4", 2, object, 4),
        Err(ProtocolError::Limit)
    );
    let (frame, _, _) = handoff_one(&mut client, 4).unwrap();
    assert!(
        matches!(frame.body, Some(v5::frame::Body::Control(v5::Control {
        kind: Some(v5::control::Kind::Credit(credit)),
    })) if credit.track_id.as_deref() == Some("delivery:4") && credit.consumed_through == 1)
    );
    client
        .consume_dynamic_events("delivery:4", 2, object, 5)
        .unwrap();
    client
        .consume_dynamic_events("delivery:6", 1, object, 5)
        .unwrap();
    let stale = client.prepare_handoff(5).unwrap();
    client.retire_dynamic_events("delivery:4").unwrap();
    let bytes = stale.frame().encoded_len() as u64;
    assert_eq!(client.handoff(stale, bytes, 5), Err(ProtocolError::Unknown));
    let (frame, _, _) = handoff_one(&mut client, 5).unwrap();
    assert!(
        matches!(frame.body, Some(v5::frame::Body::Control(v5::Control {
        kind: Some(v5::control::Kind::Credit(credit)),
    })) if credit.track_id.as_deref() == Some("delivery:6"))
    );
    assert!(client.is_established());
}

#[test]
fn pressured_event_credit_unblocks_the_consuming_track_without_a_coalescing_delay() {
    for window in [4096, 16384, 65536, limits::EVENT_WINDOW_BYTES] {
        let budgets = Budgets {
            event_window_bytes: window,
            ..Budgets::default()
        };
        let (mut client, _) = establish_pair(budgets, true);
        let quarter = window / 4;
        for name in ["delivery:4", "delivery:6", "delivery:8"] {
            client.admit_dynamic_event(name, 1, quarter).unwrap();
        }
        if quarter > 1024 {
            client
                .admit_dynamic_event("delivery:10", 1, quarter - 1024)
                .unwrap();
        }
        client
            .consume_dynamic_events("delivery:12", 1, 1024, 4)
            .unwrap();
        assert_eq!(
            client.admit_dynamic_event("delivery:14", 1, 1),
            Err(ProtocolError::Limit)
        );
        assert_eq!(client.next_deadline(), Some(4), "window={window}");
        let prepared = client
            .prepare_handoff(4)
            .expect("progress credit must be ready");
        client.abort_prepared(prepared).unwrap();
        assert_eq!(
            client.admit_dynamic_event("delivery:14", 1, 1),
            Err(ProtocolError::Limit)
        );
        let (frame, _, _) = handoff_one(&mut client, 4).unwrap();
        assert!(
            matches!(frame.body, Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Credit(credit)),
        })) if credit.track_id.as_deref() == Some("delivery:12") && credit.consumed_through == 1)
        );
        assert_eq!(
            client.admit_dynamic_event("delivery:14", 1, 1025),
            Err(ProtocolError::Limit)
        );
        client.admit_dynamic_event("delivery:14", 1, 1024).unwrap();
        assert!(client.prepare_handoff(4).is_none());
    }
}

#[test]
fn keyed_receive_window_releases_only_the_handed_prefix() {
    let (mut client, _) = establish_pair(
        Budgets {
            event_window_bytes: 4096,
            credit_bytes: 1024,
            ..Budgets::default()
        },
        true,
    );
    for ordinal in 1..=3 {
        client
            .admit_dynamic_event("delivery:4", ordinal, 1024)
            .unwrap();
    }
    client.admit_dynamic_event("delivery:6", 1, 1024).unwrap();
    client
        .consume_dynamic_events("delivery:4", 2, 2048, 4)
        .unwrap();
    assert_eq!(
        client.admit_dynamic_event("delivery:6", 2, 1),
        Err(ProtocolError::Limit)
    );
    handoff_one(&mut client, 4).unwrap();
    assert_eq!(
        client.admit_dynamic_event("delivery:6", 2, 2049),
        Err(ProtocolError::Limit)
    );
    client.admit_dynamic_event("delivery:6", 2, 2048).unwrap();
    client
        .consume_dynamic_events("delivery:4", 2, 2048, 4)
        .unwrap();
    assert!(client.prepare_handoff(4).is_none());
    client
        .consume_dynamic_events("delivery:6", 2, 3072, 5)
        .unwrap();
    client.advance(5);
    assert!(client.reset_track("delivery:6", 5).is_empty());
    assert!(client.prepare_handoff(5).is_none());
    client.admit_dynamic_event("delivery:8", 1, 3072).unwrap();
    assert_eq!(
        client.admit_dynamic_event("delivery:8", 2, 1),
        Err(ProtocolError::Limit)
    );
}

#[test]
fn keyed_receive_window_includes_ordinary_debt_until_credit_handoff() {
    let budgets = Budgets {
        event_window_bytes: 4096,
        interactive_coalesce_ms: 0,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, true);
    subscribe_session(&mut client, &mut server, "ses_a", "sub-a", 11);
    drain_controls(&mut client, &mut server, 45);
    server
        .enqueue_event(
            durable_event("e-a1", 1),
            EventMetadata {
                subscription_id: "sub-a".into(),
                scope: session_scope("ses_a"),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            50,
        )
        .unwrap();
    let (frame, track, _) = handoff_one(&mut server, 50).unwrap();
    let remaining = 4096 - frame.encoded_len() as u64;
    assert!(
        deliver(&mut client, frame, 50)
            .iter()
            .any(|d| matches!(d, Decision::Events(_)))
    );
    client
        .consume_track(&track.unwrap(), v5::LedgerClass::Event, 1, 50)
        .unwrap();
    assert_eq!(
        client.consume_dynamic_events("delivery:4", 1, remaining + 1, 50),
        Err(ProtocolError::Limit)
    );
    client
        .consume_dynamic_events("delivery:4", 1, remaining, 50)
        .unwrap();
    assert_eq!(
        client.consume_dynamic_events("delivery:6", 1, 1, 50),
        Err(ProtocolError::Limit)
    );
    client.retire_dynamic_events("delivery:4").unwrap();
    client
        .consume_dynamic_events("delivery:6", 1, remaining, 50)
        .unwrap();
    assert!(client.is_established());
}

#[test]
fn ordinary_event_handoff_rechecks_shared_capacity_and_refunds_on_drop() {
    use std::sync::{Arc, Mutex};
    use ycoding_protocol::connection::EventCapacity;
    #[derive(Default)]
    struct Pool(Mutex<u64>);
    impl EventCapacity for Pool {
        fn available(&self, limit: u64) -> u64 {
            limit - *self.0.lock().unwrap()
        }
        fn reserve(&self, limit: u64, bytes: u64) -> bool {
            let mut used = self.0.lock().unwrap();
            if *used + bytes > limit {
                return false;
            }
            *used += bytes;
            true
        }
        fn release(&self, bytes: u64) {
            *self.0.lock().unwrap() -= bytes;
        }
    }
    let pool = Arc::new(Pool::default());
    let budgets = Budgets {
        event_window_bytes: 4096,
        interactive_coalesce_ms: 0,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_with(budgets, true, |server| {
        server.bind_event_capacity(pool.clone())
    });
    subscribe_session(&mut client, &mut server, "ses_a", "sub-a", 11);
    drain_controls(&mut client, &mut server, 45);
    server
        .enqueue_event(
            durable_event("e-a1", 1),
            EventMetadata {
                subscription_id: "sub-a".into(),
                scope: session_scope("ses_a"),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            50,
        )
        .unwrap();
    let prepared = server.prepare_handoff(50).unwrap();
    let bytes = prepared.frame().encoded_len() as u64;
    assert!(pool.reserve(4096, 4096));
    assert!(server.handoff(prepared, bytes, 50).unwrap().is_empty());
    assert!(server.prepare_handoff(50).is_none());
    pool.release(4096);
    let (frame, _, _) = handoff_one(&mut server, 51).unwrap();
    assert_eq!(frame.delivery_ordinal, Some(1));
    assert_eq!(pool.available(4096), 4096 - bytes);
    drop(server);
    assert_eq!(pool.available(4096), 4096);
}

#[test]
fn per_track_independent_windows_and_ordinals() {
    let sample = v5::EventBatch {
        subscription_id: "sub-a".into(),
        scope: session_scope("ses_a"),
        source_epoch: "source".into(),
        events: vec![durable_event("e-a1", 1)],
    };
    let single = event_reservation_bytes(&sample, "epoch").unwrap();
    let budgets = Budgets {
        interactive_coalesce_ms: 0,
        event_window_bytes: single * 8,
        track_event_window_bytes: single + 16,
        credit_delay_ms: 25,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, true);

    subscribe_index(&mut client, &mut server, "sub-index", 10);
    subscribe_session(&mut client, &mut server, "ses_a", "sub-a", 11);
    subscribe_session(&mut client, &mut server, "ses_b", "sub-b", 12);
    subscribe_log(&mut client, &mut server, "ses_a", "sub-log", 13);
    drain_controls(&mut client, &mut server, 45);

    let meta_a = EventMetadata {
        subscription_id: "sub-a".into(),
        scope: session_scope("ses_a"),
        source_epoch: "source".into(),
        message_id: None,
        priority: v5::PriorityMode::Interactive,
    };
    server
        .enqueue_event(durable_event("e-a1", 1), meta_a.clone(), 50)
        .unwrap();
    server
        .enqueue_event(durable_event("e-a2", 2), meta_a, 50)
        .unwrap();

    let (frame_a1, track_a1, prio_a1) = handoff_one(&mut server, 50).unwrap();
    assert_eq!(track_a1.as_deref(), Some("session/ses_a/live"));
    assert_eq!(prio_a1, 1);
    assert_eq!(frame_a1.delivery_ordinal, Some(1));
    assert!(validate_binary("ycoding.v5.Frame", &frame_a1.encode_to_vec()).is_ok());
    deliver(&mut client, frame_a1, 50);

    assert!(handoff_one(&mut server, 50).is_none());

    server
        .enqueue_event(
            index_event("e-idx1", "ses_b"),
            EventMetadata {
                subscription_id: "sub-index".into(),
                scope: machine_scope(),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            51,
        )
        .unwrap();
    server
        .enqueue_event(
            durable_event("e-b1", 1),
            EventMetadata {
                subscription_id: "sub-b".into(),
                scope: session_scope("ses_b"),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            51,
        )
        .unwrap();
    server
        .enqueue_event(
            log_event("e-log1", 1),
            EventMetadata {
                subscription_id: "sub-log".into(),
                scope: session_scope("ses_a"),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            51,
        )
        .unwrap();

    let mut delivered = Vec::new();
    while let Some((frame, track, prio)) = handoff_one(&mut server, 51) {
        assert_eq!(prio, 1);
        assert_eq!(frame.delivery_ordinal, Some(1));
        assert!(validate_binary("ycoding.v5.Frame", &frame.encode_to_vec()).is_ok());
        let decisions = deliver(&mut client, frame, 51);
        assert!(decisions.iter().any(|d| matches!(d, Decision::Events(_))));
        delivered.push(track.unwrap());
    }
    assert_eq!(
        delivered,
        vec![
            "session/ses_a/log/sub-log".to_owned(),
            "session/ses_b/live".to_owned(),
            "index".to_owned(),
        ]
    );

    client
        .consume_track("session/ses_b/live", v5::LedgerClass::Event, 1, 52)
        .unwrap();
    let (credit_frame, credit_track, credit_prio) = handoff_one(&mut client, 80).unwrap();
    assert_eq!(credit_track, None);
    assert_eq!(credit_prio, 0);
    assert!(matches!(
        &credit_frame.body,
        Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Credit(v5::Credit {
                ledger,
                consumed_through: 1,
                transfer_id: None,
                track_id: Some(track_id),
            })),
        })) if *ledger == v5::LedgerClass::Event as i32 && track_id == "session/ses_b/live"
    ));
    deliver(&mut server, credit_frame, 80);

    assert!(handoff_one(&mut server, 80).is_none());

    server
        .enqueue_event(
            durable_event("e-b2", 2),
            EventMetadata {
                subscription_id: "sub-b".into(),
                scope: session_scope("ses_b"),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            81,
        )
        .unwrap();
    let (frame_b2, track_b2, _) = handoff_one(&mut server, 81).unwrap();
    assert_eq!(track_b2.as_deref(), Some("session/ses_b/live"));
    assert_eq!(frame_b2.delivery_ordinal, Some(2));
}

fn queue_stop(client: &mut Connection, reserved: u64, now: u64) -> String {
    client
        .request(
            3009,
            session_scope("ses_a"),
            v5::BrowserStopRequest {
                params: v5::BrowserStopRequestParams {
                    session_id: text("ses_a"),
                },
            }
            .encode_to_vec(),
            reserved,
            now,
        )
        .unwrap()
}

#[test]
fn transport_audit_read_preference_cannot_starve_an_eligible_mutation() {
    for tracks in [false, true] {
        let (mut client, mut server) = establish_pair(Budgets::default(), tracks);
        let write = queue_stop(&mut client, 128, 4);
        let mut observed = false;
        for now in 5..21 {
            client
                .request(3039, machine_scope(), Vec::new(), 128, now)
                .unwrap();
            let (frame, _, _) = handoff_one(&mut client, now).unwrap();
            let decisions = deliver(&mut server, frame, now);
            let [Decision::Request(request)] = decisions.as_slice() else {
                panic!("expected one dispatched request")
            };
            if now == 5 {
                assert_eq!(
                    request.operation_id, 3039,
                    "keep the initial read preference"
                );
            }
            if request.request_id == write {
                observed = true;
                break;
            }
        }
        assert!(observed, "16 consecutive reads bypassed a ready mutation");
    }
}

#[test]
fn transport_audit_only_independent_work_may_pass_a_window_blocked_mutation() {
    for tracks in [false, true] {
        let budgets = Budgets {
            normal_window_bytes: 1024,
            ..Budgets::default()
        };
        let (mut client, mut server) = establish_pair(budgets, tracks);
        client
            .request(3039, machine_scope(), vec![], 128, 4)
            .unwrap();
        let (first, _, _) = handoff_one(&mut client, 4).unwrap();
        let ordinal = first.delivery_ordinal.unwrap();
        deliver(&mut server, first, 4);
        server.consume(v5::LedgerClass::Normal, ordinal, 4).unwrap();
        let earlier = queue_stop(&mut client, 1024, 5);
        let later = queue_stop(&mut client, 128, 5);
        let read = client
            .request(3039, machine_scope(), vec![], 128, 5)
            .unwrap();
        let (sibling, _, _) = handoff_one(&mut client, 5).unwrap();
        let ordinal = sibling.delivery_ordinal.unwrap();
        assert!(matches!(
            deliver(&mut server, sibling, 5).as_slice(),
            [Decision::Request(request)] if request.request_id == read
        ));
        server.consume(v5::LedgerClass::Normal, ordinal, 5).unwrap();
        assert!(
            handoff_one(&mut client, 5).is_none(),
            "later mutation passed an older mutation for the same Session"
        );
        let (credit, _, _) = handoff_one(&mut server, 40).unwrap();
        deliver(&mut client, credit, 40);
        for expected in [earlier, later] {
            let (frame, _, _) = handoff_one(&mut client, 40).unwrap();
            assert!(matches!(
                deliver(&mut server, frame, 40).as_slice(),
                [Decision::Request(request)] if request.request_id == expected
            ));
        }
    }
}

#[test]
fn transport_audit_rate_blocked_cancel_cannot_lend_an_occupied_peer_slot() {
    for tracks in [false, true] {
        let budgets = Budgets {
            tiny_rate: 1,
            rate_window_ms: 100,
            ..Budgets::default()
        };
        let (mut client, mut server) = establish_pair(budgets, tracks);
        let mut ids = Vec::new();
        for _ in 0..ycoding_protocol::limits::PENDING_REQUESTS {
            ids.push(
                client
                    .request(3039, machine_scope(), vec![], 128, 4)
                    .unwrap(),
            );
            let (frame, _, _) = handoff_one(&mut client, 4).unwrap();
            assert!(matches!(
                deliver(&mut server, frame, 4).as_slice(),
                [Decision::Request(_)]
            ));
        }
        assert_eq!(server.stats().pending_requests, ids.len());
        let cancelled = &ids[0];
        assert!(matches!(
            client.cancel_request(cancelled, 5).unwrap().as_slice(),
            [Decision::Settled { request_id, outcome: Outcome::Unknown }] if request_id == cancelled
        ));
        let replacement = client.request(3039, machine_scope(), vec![], 128, 5);
        assert!(
            handoff_one(&mut client, 5).is_none(),
            "replacement would reach the full peer before the paced Cancel"
        );
        let (cancel, _, _) = handoff_one(&mut client, 130).unwrap();
        assert!(matches!(
            deliver(&mut server, cancel, 130).as_slice(),
            [Decision::CancelWork { target: v5::cancel::Target::RequestId(id), .. }] if id == cancelled
        ));
        let replacement = match replacement {
            Ok(id) => id,
            Err(ProtocolError::Limit) => client
                .request(3039, machine_scope(), vec![], 128, 130)
                .unwrap(),
            Err(error) => panic!("unexpected replacement error: {error:?}"),
        };
        let (frame, _, _) = handoff_one(&mut client, 130).unwrap();
        assert!(matches!(
            deliver(&mut server, frame, 130).as_slice(),
            [Decision::Request(request)] if request.request_id == replacement
        ));
        assert_eq!(server.stats().pending_requests, ids.len());
        assert!(!server.is_closed());
    }
}

#[test]
fn transport_audit_three_ready_legacy_sessions_each_get_a_turn() {
    let budgets = Budgets {
        interactive_coalesce_ms: 0,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, false);
    for session in ["ses_a", "ses_b", "ses_c"] {
        subscribe_session(&mut client, &mut server, session, session, 10);
    }
    drain_controls(&mut client, &mut server, 45);
    for session in ["ses_a", "ses_b", "ses_c"] {
        for seq in 1..=3 {
            let mut record = durable_event(&format!("{session}-{seq}"), seq);
            record.durable.as_mut().unwrap().aggregate_id = session.into();
            server
                .enqueue_event(
                    record,
                    EventMetadata {
                        subscription_id: session.into(),
                        scope: session_scope(session),
                        source_epoch: "source".into(),
                        message_id: None,
                        priority: v5::PriorityMode::Interactive,
                    },
                    50,
                )
                .unwrap();
        }
    }
    for _ in 0..3 {
        let mut seen = BTreeSet::new();
        for _ in 0..3 {
            let (frame, _, _) = handoff_one(&mut server, 50).unwrap();
            let Some(v5::frame::Body::EventBatch(batch)) = frame.body else {
                panic!("expected ready event batch")
            };
            seen.insert(batch.subscription_id);
        }
        assert_eq!(seen.len(), 3, "a hot pair monopolized the legacy rotation");
    }
}

fn declared_bulk(
    client: &mut Connection,
    server: &mut Connection,
    transfer: &str,
    length: u64,
) -> v5::BulkStart {
    let request_id = client
        .request(3039, machine_scope(), vec![], 128, 4)
        .unwrap();
    let (frame, _, _) = handoff_one(client, 4).unwrap();
    let ordinal = frame.delivery_ordinal.unwrap();
    assert!(matches!(
        deliver(server, frame, 4).as_slice(),
        [Decision::Request(request)] if request.request_id == request_id
    ));
    server.consume(v5::LedgerClass::Normal, ordinal, 4).unwrap();
    v5::BulkStart {
        request_id,
        transfer_id: transfer.into(),
        operation_id: 3039,
        type_name: v5::ServerGetResult::full_name(),
        content_kind: v5::ContentKind::TypedMessage as i32,
        byte_count: length,
        chunk_count: length.div_ceil(ycoding_protocol::limits::BULK_PIECE_BYTES) as u32,
    }
}

#[test]
fn transport_audit_bulk_sender_respects_the_receivers_aggregate_assembly_limit() {
    let cap = ycoding_protocol::limits::BULK_MESSAGE_BYTES;
    for tracks in [false, true] {
        let (mut client, mut server) = establish_pair(Budgets::default(), tracks);
        let first = declared_bulk(&mut client, &mut server, "first", cap / 2);
        let second = declared_bulk(&mut client, &mut server, "second", cap / 2 + 1);
        let first_id = first.request_id.clone();
        server
            .enqueue(v5::frame::Body::BulkStart(first), 256, 5)
            .unwrap();
        let (sent, _, _) = handoff_one(&mut server, 5).unwrap();
        assert!(matches!(sent.body, Some(v5::frame::Body::BulkStart(_))));
        let body = v5::frame::Body::BulkStart(second);
        let queued = server.enqueue(body.clone(), 256, 5);
        assert!(matches!(queued, Ok(()) | Err(ProtocolError::Limit)));
        assert!(
            handoff_one(&mut server, 5).is_none(),
            "two legal declarations would exceed the peer's assembly cap by one byte"
        );
        client.cancel_request(&first_id, 6).unwrap();
        let (cancel, _, _) = handoff_one(&mut client, 6).unwrap();
        deliver(&mut server, cancel, 6);
        if queued.is_err() {
            server.enqueue(body, 256, 6).unwrap();
        }
        let (sent, _, _) = handoff_one(&mut server, 6).unwrap();
        assert!(matches!(
            sent.body,
            Some(v5::frame::Body::BulkStart(start)) if start.transfer_id == "second"
        ));
    }
}

#[test]
fn transport_audit_stalled_bulk_releases_sender_slot_and_preserves_sibling() {
    let budgets = Budgets {
        delivery_timeout_ms: 50,
        credit_delay_ms: 100,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, true);
    let first = declared_bulk(&mut client, &mut server, "slow", 1024);
    let second = declared_bulk(&mut client, &mut server, "other", 1024);
    server
        .enqueue(v5::frame::Body::BulkStart(first), 256, 5)
        .unwrap();
    let (_, track, _) = handoff_one(&mut server, 5).unwrap();
    assert_eq!(track.as_deref(), Some("bulk/slow"));
    server
        .enqueue(v5::frame::Body::BulkStart(second), 256, 6)
        .unwrap();
    assert!(matches!(
        server.advance(55).as_slice(),
        [Decision::TrackStalled { track_id }] if track_id == "bulk/slow"
    ));
    server.reset_track("bulk/slow", 55);
    assert!(!server.is_closed());
    assert_eq!(server.stats().pending_requests, 1);
    assert_eq!(server.outgoing_transfer_bytes("slow"), None);
    assert_eq!(server.outgoing_transfer_bytes("other"), Some(0));
    let (_, track, _) = handoff_one(&mut server, 55).unwrap();
    assert_eq!(track.as_deref(), Some("bulk/other"));
}

#[test]
fn transport_audit_reset_of_partial_bulk_settles_once_and_refunds_assembly() {
    let (mut client, mut server) = establish_pair(Budgets::default(), true);
    let start = declared_bulk(&mut client, &mut server, "partial", 1024);
    let id = start.request_id.clone();
    server
        .enqueue(v5::frame::Body::BulkStart(start), 256, 5)
        .unwrap();
    let (frame, _, _) = handoff_one(&mut server, 5).unwrap();
    deliver(&mut client, frame, 5);
    assert_eq!(client.stats().reassembly_reserved_bytes, 1024);
    let decisions = client.reset_track("bulk/partial", 6);
    assert_eq!(client.stats().reassembly_reserved_bytes, 0);
    assert_eq!(client.stats().pending_requests, 0);
    assert!(matches!(
        decisions.as_slice(),
        [Decision::Settled { request_id, outcome: Outcome::Unknown }] if request_id == &id
    ));
    assert!(client.reset_track("bulk/partial", 7).is_empty());
    assert!(!client.is_closed());
}

#[test]
fn recovery_sustained_durable_traffic_leaves_delta_and_bulk_turns() {
    let budgets = Budgets {
        interactive_coalesce_ms: 0,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, true);
    let payload = v5::ServerGetResult {
        urls: v5::ServerGetResultUrls {
            items: vec![text("fixture")],
        },
    }
    .encode_to_vec();
    let length = payload.len() as u64;
    let start = declared_bulk(&mut client, &mut server, "recovery", length);
    let request = start.request_id.clone();
    subscribe_session(&mut client, &mut server, "ses_a", "sub-a", 10);
    subscribe_session(&mut client, &mut server, "ses_b", "sub-b", 11);
    drain_controls(&mut client, &mut server, 45);
    for body in [
        v5::frame::Body::BulkStart(start),
        v5::frame::Body::BulkPiece(v5::BulkPiece {
            transfer_id: "recovery".into(),
            index: 0,
            offset: 0,
            data: payload.clone(),
        }),
        v5::frame::Body::BulkEnd(v5::BulkEnd {
            transfer_id: "recovery".into(),
            byte_count: length,
            outcome: Some(v5::bulk_end::Outcome::Success(v5::Empty {})),
        }),
    ] {
        server.enqueue(body, 256, 50).unwrap();
    }
    for seq in 1..=64 {
        for (event, session, sub) in [
            (durable_event(&format!("d-{seq}"), seq), "ses_a", "sub-a"),
            (delta_event(&format!("x-{seq}")), "ses_b", "sub-b"),
        ] {
            server
                .enqueue_event(
                    event,
                    EventMetadata {
                        subscription_id: sub.into(),
                        scope: session_scope(session),
                        source_epoch: "source".into(),
                        message_id: None,
                        priority: v5::PriorityMode::Interactive,
                    },
                    50,
                )
                .unwrap();
        }
    }
    let mut turns = [0; 4];
    let mut settled = 0;
    for slot in 0..32 {
        if slot == 8 {
            server.probe().unwrap();
        }
        let (frame, _, priority) = handoff_one(&mut server, 50).unwrap();
        if slot == 8 {
            assert_eq!(priority, 0, "probe queued behind sustained data");
        }
        turns[priority as usize] += 1;
        for decision in deliver(&mut client, frame, 50) {
            match decision {
                Decision::Closed(close) => panic!("closed during pressure: {close:?}"),
                Decision::Settled {
                    request_id,
                    outcome: Outcome::BulkSuccess { bytes, .. },
                } => {
                    assert_eq!(request_id, request);
                    assert_eq!(bytes.as_slice(), payload.as_slice());
                    settled += 1;
                }
                _ => {}
            }
        }
    }
    assert!(
        turns[1] > turns[2] && turns[2] > 0,
        "starved delta: {turns:?}"
    );
    assert_eq!(settled, 1, "bulk did not settle in one pump: {turns:?}");
    assert!(!server.is_closed() && !client.is_closed());
}

#[test]
fn priority_and_round_robin_scheduling() {
    let budgets = Budgets {
        interactive_coalesce_ms: 0,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, true);

    subscribe_index(&mut client, &mut server, "sub-index", 10);
    subscribe_session(&mut client, &mut server, "ses_a", "sub-a", 11);
    subscribe_session(&mut client, &mut server, "ses_b", "sub-b", 12);
    drain_controls(&mut client, &mut server, 45);

    let bulk_req = client
        .request(
            3009,
            session_scope("ses_a"),
            v5::BrowserStopRequest {
                params: v5::BrowserStopRequestParams {
                    session_id: text("ses_a"),
                },
            }
            .encode_to_vec(),
            1024,
            50,
        )
        .unwrap();
    let (bulk_req_frame, _, _) = handoff_one(&mut client, 50).unwrap();
    deliver(&mut server, bulk_req_frame, 50);

    let bulk_payload = v5::BrowserStopResult { data: v5::Empty {} }.encode_to_vec();
    server
        .enqueue(
            v5::frame::Body::BulkStart(v5::BulkStart {
                request_id: bulk_req.clone(),
                transfer_id: "t1".into(),
                operation_id: 3009,
                type_name: "ycoding.v5.browser_stop_Result".into(),
                content_kind: v5::ContentKind::TypedMessage as i32,
                byte_count: bulk_payload.len() as u64,
                chunk_count: 1,
            }),
            256,
            55,
        )
        .unwrap();
    server
        .enqueue(
            v5::frame::Body::BulkPiece(v5::BulkPiece {
                transfer_id: "t1".into(),
                index: 0,
                offset: 0,
                data: bulk_payload.clone(),
            }),
            256,
            55,
        )
        .unwrap();
    server
        .enqueue(
            v5::frame::Body::BulkEnd(v5::BulkEnd {
                transfer_id: "t1".into(),
                byte_count: bulk_payload.len() as u64,
                outcome: Some(v5::bulk_end::Outcome::Success(v5::Empty {})),
            }),
            256,
            55,
        )
        .unwrap();

    for seq in 1..=2 {
        server
            .enqueue_event(
                delta_event(&format!("da-{seq}")),
                EventMetadata {
                    subscription_id: "sub-a".into(),
                    scope: session_scope("ses_a"),
                    source_epoch: "source".into(),
                    message_id: None,
                    priority: v5::PriorityMode::Interactive,
                },
                55,
            )
            .unwrap();
        server
            .enqueue_event(
                delta_event(&format!("db-{seq}")),
                EventMetadata {
                    subscription_id: "sub-b".into(),
                    scope: session_scope("ses_b"),
                    source_epoch: "source".into(),
                    message_id: None,
                    priority: v5::PriorityMode::Interactive,
                },
                55,
            )
            .unwrap();
        server
            .enqueue_event(
                durable_event(&format!("pa-{seq}"), seq),
                EventMetadata {
                    subscription_id: "sub-a".into(),
                    scope: session_scope("ses_a"),
                    source_epoch: "source".into(),
                    message_id: None,
                    priority: v5::PriorityMode::Interactive,
                },
                55,
            )
            .unwrap();
        server
            .enqueue_event(
                durable_event(&format!("pb-{seq}"), seq),
                EventMetadata {
                    subscription_id: "sub-b".into(),
                    scope: session_scope("ses_b"),
                    source_epoch: "source".into(),
                    message_id: None,
                    priority: v5::PriorityMode::Interactive,
                },
                55,
            )
            .unwrap();
        server
            .enqueue_event(
                index_event(&format!("idx-{seq}"), "ses_a"),
                EventMetadata {
                    subscription_id: "sub-index".into(),
                    scope: machine_scope(),
                    source_epoch: "source".into(),
                    message_id: None,
                    priority: v5::PriorityMode::Interactive,
                },
                55,
            )
            .unwrap();
    }

    server
        .enqueue(
            v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::InventoryInvalidated(
                    v5::InventoryInvalidated {},
                )),
            }),
            128,
            55,
        )
        .unwrap();

    let mut order = Vec::new();
    let mut bulk_settled = false;
    while let Some((frame, track, prio)) = handoff_one(&mut server, 55) {
        let decisions = deliver(&mut client, frame, 55);
        if decisions.iter().any(|d| {
            matches!(
                d,
                Decision::Settled {
                    request_id,
                    outcome: Outcome::BulkSuccess { .. },
                } if *request_id == bulk_req
            )
        }) {
            bulk_settled = true;
        }
        order.push((prio, track));
    }

    assert!(bulk_settled);
    assert_eq!(
        order,
        vec![
            (0, None),
            (1, Some("index".into())),
            (1, Some("session/ses_a/live".into())),
            (1, Some("session/ses_b/live".into())),
            (1, Some("index".into())),
            (1, Some("session/ses_a/live".into())),
            (1, Some("session/ses_b/live".into())),
            (2, Some("session/ses_a/live".into())),
            (2, Some("session/ses_b/live".into())),
            (2, Some("session/ses_a/live".into())),
            (2, Some("session/ses_b/live".into())),
            (3, Some("bulk/t1".into())),
            (3, Some("bulk/t1".into())),
            (3, Some("bulk/t1".into())),
        ]
    );
}

#[test]
fn reset_track_and_track_stalled_leave_sibling_tracks_and_connection_alive() {
    let budgets = Budgets {
        interactive_coalesce_ms: 0,
        delivery_timeout_ms: 1000,
        credit_delay_ms: 25,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, true);
    let reservation = server.reservation();

    subscribe_session(&mut client, &mut server, "ses_a", "sub-a", 10);
    subscribe_session(&mut client, &mut server, "ses_b", "sub-b", 11);
    drain_controls(&mut client, &mut server, 45);
    let baseline = reservation.borrow().used();

    let meta_a = EventMetadata {
        subscription_id: "sub-a".into(),
        scope: session_scope("ses_a"),
        source_epoch: "source".into(),
        message_id: None,
        priority: v5::PriorityMode::Interactive,
    };
    let meta_b = EventMetadata {
        subscription_id: "sub-b".into(),
        scope: session_scope("ses_b"),
        source_epoch: "source".into(),
        message_id: None,
        priority: v5::PriorityMode::Interactive,
    };

    server
        .enqueue_event(durable_event("a1", 1), meta_a.clone(), 50)
        .unwrap();
    server
        .enqueue_event(durable_event("b1", 1), meta_b.clone(), 50)
        .unwrap();

    let (frame_a1, _, _) = handoff_one(&mut server, 50).unwrap();
    let (frame_b1, _, _) = handoff_one(&mut server, 50).unwrap();
    deliver(&mut client, frame_a1, 50);
    deliver(&mut client, frame_b1, 50);

    client
        .consume_track("session/ses_b/live", v5::LedgerClass::Event, 1, 55)
        .unwrap();
    let (credit_b, _, _) = handoff_one(&mut client, 90).unwrap();
    deliver(&mut server, credit_b, 90);

    server
        .enqueue_event(durable_event("a2", 2), meta_a.clone(), 90)
        .unwrap();

    let stalled = server.advance(1050);
    assert_eq!(
        stalled,
        vec![Decision::TrackStalled {
            track_id: "session/ses_a/live".into(),
        }]
    );
    assert!(server.advance(1051).is_empty());

    server
        .enqueue_event(durable_event("b2", 2), meta_b, 1055)
        .unwrap();
    let (frame_b2, track_b2, _) = handoff_one(&mut server, 1055).unwrap();
    assert_eq!(track_b2.as_deref(), Some("session/ses_b/live"));
    assert_eq!(frame_b2.delivery_ordinal, Some(2));
    deliver(&mut client, frame_b2, 1055);
    client
        .consume_track("session/ses_b/live", v5::LedgerClass::Event, 2, 1056)
        .unwrap();
    let (credit_b2, _, _) = handoff_one(&mut client, 1090).unwrap();
    deliver(&mut server, credit_b2, 1090);

    assert!(reservation.borrow().used() > baseline);
    let reset_decisions = server.reset_track("session/ses_a/live", 1095);
    assert!(reset_decisions.is_empty());
    assert_eq!(reservation.borrow().used(), 0);

    client
        .consume_track("session/ses_a/live", v5::LedgerClass::Event, 1, 1100)
        .unwrap();
    let (late_credit, _, _) = handoff_one(&mut client, 1130).unwrap();
    let decisions = deliver(&mut server, late_credit, 1130);
    assert!(!decisions.iter().any(|d| matches!(d, Decision::Closed(_))));

    server
        .enqueue_event(durable_event("a3", 3), meta_a, 1135)
        .unwrap();
    let (frame_a3, track_a3, _) = handoff_one(&mut server, 1135).unwrap();
    assert_eq!(track_a3.as_deref(), Some("session/ses_a/live"));
    assert_eq!(frame_a3.delivery_ordinal, Some(1));
}

#[test]
fn relay_reset_track_releases_forwarded_tickets_only_for_target_track() {
    let budgets = Budgets {
        interactive_coalesce_ms: 0,
        ..Budgets::default()
    };
    let sessions = BTreeSet::from(["ses_a".into(), "ses_b".into()]);
    let mut remote = Connection::new(
        Config {
            local_role: v5::PeerRole::RemoteClient,
            peer_role: v5::PeerRole::Relay,
            source_epoch: "source".into(),
            connection_epoch: "epoch".into(),
            budgets: budgets.clone(),
            authorized_sessions: sessions.clone(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: event_types(),
            tracks: true,
        },
        OPERATIONS.clone(),
        0,
    )
    .unwrap();
    let mut relay = Connection::new(
        Config {
            local_role: v5::PeerRole::Relay,
            peer_role: v5::PeerRole::RemoteClient,
            source_epoch: "source".into(),
            connection_epoch: "epoch".into(),
            budgets,
            authorized_sessions: sessions,
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: event_types(),
            tracks: true,
        },
        OPERATIONS.clone(),
        0,
    )
    .unwrap();

    remote.start(1).unwrap();
    let (hello, _, _) = handoff_one(&mut remote, 1).unwrap();
    deliver(&mut relay, hello, 1);
    let (ready, _, _) = handoff_one(&mut relay, 2).unwrap();
    deliver(&mut remote, ready, 2);
    let (ping, _, _) = handoff_one(&mut remote, 3).unwrap();
    deliver(&mut relay, ping, 3);
    let (pong, _, _) = handoff_one(&mut relay, 3).unwrap();
    deliver(&mut remote, pong, 3);

    for (session, sub) in [("ses_a", "sub-a"), ("ses_b", "sub-b")] {
        let scope = session_scope(session);
        let req_id = remote
            .request(
                4000,
                scope.clone(),
                v5::EventSubscribeRequest {
                    scope: scope.clone(),
                }
                .encode_to_vec(),
                1024,
                10,
            )
            .unwrap();
        let (req_frame, _, _) = handoff_one(&mut remote, 10).unwrap();
        let req_ord = req_frame.delivery_ordinal.unwrap();
        deliver(&mut relay, req_frame, 10);
        relay.consume(v5::LedgerClass::Normal, req_ord, 10).unwrap();
        relay
            .respond(
                v5::Result {
                    request_id: req_id.clone(),
                    operation_id: 4000,
                    settlement: v5::Settlement::Completed as i32,
                    outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                        type_name: "ycoding.v5.event_subscribe_Result".into(),
                        payload: v5::EventSubscribeResult {
                            subscription_id: text(sub),
                        }
                        .encode_to_vec(),
                    })),
                },
                1024,
                10,
            )
            .unwrap();
        let (res_frame, _, _) = handoff_one(&mut relay, 10).unwrap();
        let res_ord = res_frame.delivery_ordinal.unwrap();
        deliver(&mut remote, res_frame, 10);
        remote
            .consume(v5::LedgerClass::Normal, res_ord, 10)
            .unwrap();
        relay
            .accept_subscription(
                &req_id,
                sub.into(),
                scope.clone(),
                10,
                Direction::Send,
                Some("source".into()),
            )
            .unwrap();
        remote
            .accept_subscription(&req_id, sub.into(), scope, 10, Direction::Receive, None)
            .unwrap();
    }
    drain_controls(&mut remote, &mut relay, 45);

    let ticket_a_handed = relay
        .forward_event_batch(
            v5::EventBatch {
                subscription_id: "sub-a".into(),
                scope: session_scope("ses_a"),
                source_epoch: "source".into(),
                events: vec![durable_event("a1", 1)],
            },
            50,
        )
        .unwrap();
    let (frame_a1, _, _) = handoff_one(&mut relay, 50).unwrap();
    deliver(&mut remote, frame_a1, 50);

    let ticket_a_queued = relay
        .forward_event_batch(
            v5::EventBatch {
                subscription_id: "sub-a".into(),
                scope: session_scope("ses_a"),
                source_epoch: "source".into(),
                events: vec![durable_event("a2", 2)],
            },
            51,
        )
        .unwrap();
    let ticket_b = relay
        .forward_event_batch(
            v5::EventBatch {
                subscription_id: "sub-b".into(),
                scope: session_scope("ses_b"),
                source_epoch: "source".into(),
                events: vec![durable_event("b1", 1)],
            },
            51,
        )
        .unwrap();

    let released = relay.reset_track("session/ses_a/live", 55);
    assert!(released.contains(&Decision::EventBatchReleased {
        ticket: ticket_a_queued,
        consumed: false,
    }));
    assert!(released.contains(&Decision::EventBatchReleased {
        ticket: ticket_a_handed,
        consumed: false,
    }));
    assert!(!released.iter().any(|d| matches!(
        d,
        Decision::EventBatchReleased { ticket, .. } if *ticket == ticket_b
    )));

    let (frame_b, track_b, _) = handoff_one(&mut relay, 56).unwrap();
    assert_eq!(track_b.as_deref(), Some("session/ses_b/live"));
    deliver(&mut remote, frame_b, 56);
    remote
        .consume_track("session/ses_b/live", v5::LedgerClass::Event, 1, 57)
        .unwrap();
    let (credit_b, _, _) = handoff_one(&mut remote, 90).unwrap();
    deliver(&mut relay, credit_b, 90);
    assert!(
        relay
            .take_decisions()
            .contains(&Decision::EventBatchReleased {
                ticket: ticket_b,
                consumed: true,
            })
    );
}

#[test]
fn legacy_tracks_false_preserves_shared_ledger_and_stall_close() {
    let budgets = Budgets {
        interactive_coalesce_ms: 0,
        delivery_timeout_ms: 1000,
        ..Budgets::default()
    };
    let (mut client, mut server) = establish_pair(budgets, false);

    subscribe_session(&mut client, &mut server, "ses_a", "sub-a", 10);
    subscribe_session(&mut client, &mut server, "ses_b", "sub-b", 11);
    drain_controls(&mut client, &mut server, 45);

    server
        .enqueue_event(
            durable_event("a1", 1),
            EventMetadata {
                subscription_id: "sub-a".into(),
                scope: session_scope("ses_a"),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            50,
        )
        .unwrap();
    server
        .enqueue_event(
            durable_event("b1", 1),
            EventMetadata {
                subscription_id: "sub-b".into(),
                scope: session_scope("ses_b"),
                source_epoch: "source".into(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            50,
        )
        .unwrap();

    let (first, track_1, prio_1) = handoff_one(&mut server, 50).unwrap();
    let (second, track_2, prio_2) = handoff_one(&mut server, 50).unwrap();
    assert_eq!(track_1, None);
    assert_eq!(track_2, None);
    assert_eq!(prio_1, 0);
    assert_eq!(prio_2, 0);
    assert_eq!(first.delivery_ordinal, Some(1));
    assert_eq!(second.delivery_ordinal, Some(2));

    let closed = server.advance(1050);
    assert!(
        closed.iter().any(
            |d| matches!(d, Decision::Closed(close) if close.category == ProtocolError::Limit)
        )
    );
}

#[test]
fn max_bulk_transfer_coalesces_credits_without_rate_stall() {
    let fs_read = OPERATIONS
        .iter()
        .find(|op| op.diagnostic_name == "fs.read")
        .expect("fs.read descriptor");
    let piece_bytes = ycoding_protocol::limits::BULK_PIECE_BYTES as usize;
    let total_pieces = ycoding_protocol::limits::BULK_PIECES as usize;
    let total_bytes = (total_pieces * piece_bytes) as u64;
    let payload_chunk = vec![b'x'; piece_bytes];

    for tracks in [true, false] {
        let (mut client, mut server) = establish_pair(Budgets::default(), tracks);
        drain_controls(&mut client, &mut server, 45);

        let now = 50;
        let req_id = client
            .request(
                fs_read.operation_id,
                v5::Scope {
                    target: Some(v5::scope::Target::Location(text("/project"))),
                },
                v5::FsReadRequest {
                    params: v5::PlatformAssetPath {
                        path: text("large.bin"),
                    },
                    query: Default::default(),
                }
                .encode_to_vec(),
                1024,
                now,
            )
            .unwrap();
        let (req_frame, _, _) = handoff_one(&mut client, now).unwrap();
        let req_ord = req_frame.delivery_ordinal.unwrap();
        deliver(&mut server, req_frame, now);
        server
            .consume(v5::LedgerClass::Normal, req_ord, now)
            .unwrap();

        let metadata = v5::Result {
            request_id: req_id.clone(),
            operation_id: fs_read.operation_id,
            settlement: fs_read.settlement,
            outcome: Some(v5::result::Outcome::AssetMetadata(
                v5::AssetMetadataResult {
                    mime: text("application/octet-stream"),
                    byte_count: total_bytes,
                    metadata: v5::TypedPayload {
                        type_name: fs_read.result_type.clone(),
                        payload: v5::FsReadResult {
                            data: v5::PlatformAssetMetadata {
                                mime: text("application/octet-stream"),
                                byte_count: total_bytes,
                            },
                        }
                        .encode_to_vec(),
                    },
                },
            )),
        };
        let meta_bytes = metadata.encoded_len() as u64 + 64;
        server.respond(metadata, meta_bytes, now).unwrap();
        let (meta_frame, _, _) = handoff_one(&mut server, now).unwrap();
        deliver(&mut client, meta_frame, now);

        let start = v5::frame::Body::BulkStart(v5::BulkStart {
            request_id: req_id.clone(),
            transfer_id: "t1".into(),
            operation_id: fs_read.operation_id,
            type_name: fs_read.result_type.clone(),
            content_kind: v5::ContentKind::Asset as i32,
            byte_count: total_bytes,
            chunk_count: total_pieces as u32,
        });
        server.enqueue(start, 256, now).unwrap();

        let mut next_piece = 0usize;
        let mut end_enqueued = false;
        let mut settled = false;
        let mut bulk_credits = 0usize;

        while !settled {
            while next_piece < total_pieces {
                let body = v5::frame::Body::BulkPiece(v5::BulkPiece {
                    transfer_id: "t1".into(),
                    index: next_piece as u32,
                    offset: (next_piece * piece_bytes) as u64,
                    data: payload_chunk.clone(),
                });
                let reserved = v5::Frame {
                    revision: 5,
                    connection_epoch: Some("epoch".into()),
                    ledger: Some(v5::LedgerClass::Bulk as i32),
                    delivery_ordinal: Some(u64::MAX),
                    tiny_consumed_through: Some(u64::MAX),
                    body: Some(body.clone()),
                }
                .encoded_len() as u64;
                match server.enqueue(body, reserved, now) {
                    Ok(()) => next_piece += 1,
                    Err(ProtocolError::Limit) => break,
                    Err(other) => panic!("tracks={tracks} enqueue piece {next_piece}: {other:?}"),
                }
            }
            if next_piece == total_pieces && !end_enqueued {
                let end = v5::frame::Body::BulkEnd(v5::BulkEnd {
                    transfer_id: "t1".into(),
                    byte_count: total_bytes,
                    outcome: Some(v5::bulk_end::Outcome::Success(v5::Empty {})),
                });
                if server.enqueue(end, 256, now).is_ok() {
                    end_enqueued = true;
                }
            }

            let mut progressed = false;
            if let Some((frame, _, _)) = handoff_one(&mut server, now) {
                progressed = true;
                for decision in deliver(&mut client, frame, now) {
                    if matches!(
                        decision,
                        Decision::Settled {
                            outcome: Outcome::AssetSuccess { .. },
                            ..
                        }
                    ) {
                        settled = true;
                    }
                }
            }
            while let Some((frame, _, _)) = handoff_one(&mut client, now) {
                progressed = true;
                if matches!(
                    frame.body,
                    Some(v5::frame::Body::Control(v5::Control {
                        kind: Some(v5::control::Kind::Credit(v5::Credit { ledger, .. })),
                    })) if ledger == v5::LedgerClass::Bulk as i32
                ) {
                    bulk_credits += 1;
                }
                deliver(&mut server, frame, now);
            }
            assert!(
                progressed,
                "tracks={tracks} bulk transfer stalled at piece {next_piece}/{total_pieces} after {bulk_credits} bulk credits (next_deadline={:?})",
                client.next_deadline()
            );
        }

        assert!(
            bulk_credits < Budgets::default().tiny_rate * 3 / 4,
            "tracks={tracks} emitted {bulk_credits} bulk credits for 64 MiB"
        );
    }

    for tracks in [true, false] {
        let small = Budgets {
            bulk_window_bytes: 128 * 1024,
            track_bulk_window_bytes: 128 * 1024,
            ..Budgets::default()
        };
        let (mut client, mut server) = establish_pair(small, tracks);
        drain_controls(&mut client, &mut server, 45);
        let now = 50;
        let small_pieces = 8usize;
        let small_bytes = (small_pieces * piece_bytes) as u64;
        let req_id = client
            .request(
                fs_read.operation_id,
                v5::Scope {
                    target: Some(v5::scope::Target::Location(text("/project"))),
                },
                v5::FsReadRequest {
                    params: v5::PlatformAssetPath {
                        path: text("small-window.bin"),
                    },
                    query: Default::default(),
                }
                .encode_to_vec(),
                1024,
                now,
            )
            .unwrap();
        let (req_frame, _, _) = handoff_one(&mut client, now).unwrap();
        let req_ord = req_frame.delivery_ordinal.unwrap();
        deliver(&mut server, req_frame, now);
        server
            .consume(v5::LedgerClass::Normal, req_ord, now)
            .unwrap();

        let metadata = v5::Result {
            request_id: req_id.clone(),
            operation_id: fs_read.operation_id,
            settlement: fs_read.settlement,
            outcome: Some(v5::result::Outcome::AssetMetadata(
                v5::AssetMetadataResult {
                    mime: text("application/octet-stream"),
                    byte_count: small_bytes,
                    metadata: v5::TypedPayload {
                        type_name: fs_read.result_type.clone(),
                        payload: v5::FsReadResult {
                            data: v5::PlatformAssetMetadata {
                                mime: text("application/octet-stream"),
                                byte_count: small_bytes,
                            },
                        }
                        .encode_to_vec(),
                    },
                },
            )),
        };
        let meta_bytes = metadata.encoded_len() as u64 + 64;
        server.respond(metadata, meta_bytes, now).unwrap();
        let (meta_frame, _, _) = handoff_one(&mut server, now).unwrap();
        deliver(&mut client, meta_frame, now);

        let start = v5::frame::Body::BulkStart(v5::BulkStart {
            request_id: req_id.clone(),
            transfer_id: "t-small".into(),
            operation_id: fs_read.operation_id,
            type_name: fs_read.result_type.clone(),
            content_kind: v5::ContentKind::Asset as i32,
            byte_count: small_bytes,
            chunk_count: small_pieces as u32,
        });
        server.enqueue(start, 256, now).unwrap();

        let mut next_piece = 0usize;
        let mut end_enqueued = false;
        let mut settled = false;
        while !settled {
            while next_piece < small_pieces {
                let body = v5::frame::Body::BulkPiece(v5::BulkPiece {
                    transfer_id: "t-small".into(),
                    index: next_piece as u32,
                    offset: (next_piece * piece_bytes) as u64,
                    data: payload_chunk.clone(),
                });
                let reserved = v5::Frame {
                    revision: 5,
                    connection_epoch: Some("epoch".into()),
                    ledger: Some(v5::LedgerClass::Bulk as i32),
                    delivery_ordinal: Some(u64::MAX),
                    tiny_consumed_through: Some(u64::MAX),
                    body: Some(body.clone()),
                }
                .encoded_len() as u64;
                match server.enqueue(body, reserved, now) {
                    Ok(()) => next_piece += 1,
                    Err(ProtocolError::Limit) => break,
                    Err(other) => panic!("tracks={tracks} small window enqueue: {other:?}"),
                }
            }
            if next_piece == small_pieces && !end_enqueued {
                let end = v5::frame::Body::BulkEnd(v5::BulkEnd {
                    transfer_id: "t-small".into(),
                    byte_count: small_bytes,
                    outcome: Some(v5::bulk_end::Outcome::Success(v5::Empty {})),
                });
                if server.enqueue(end, 256, now).is_ok() {
                    end_enqueued = true;
                }
            }
            let mut progressed = false;
            if let Some((frame, _, _)) = handoff_one(&mut server, now) {
                progressed = true;
                for decision in deliver(&mut client, frame, now) {
                    if matches!(
                        decision,
                        Decision::Settled {
                            outcome: Outcome::AssetSuccess { .. },
                            ..
                        }
                    ) {
                        settled = true;
                    }
                }
            }
            while let Some((frame, _, _)) = handoff_one(&mut client, now) {
                progressed = true;
                deliver(&mut server, frame, now);
            }
            assert!(
                progressed,
                "tracks={tracks} small 128 KiB window stalled at piece {next_piece}/{small_pieces}"
            );
        }
    }
}

#[test]
fn a_slow_pong_keeps_the_connection_and_a_missing_pong_ends_it() {
    for (timeout, late) in [(PONG_TIMEOUT_MS, 2_500), (RELAY_PONG_TIMEOUT_MS, 1_200)] {
        let (mut client, mut server) = establish_pair(Budgets::default(), false);
        client.set_pong_timeout_ms(timeout);
        client.probe().unwrap();
        let (ping, _, _) = handoff_one(&mut client, 1_000).unwrap();
        deliver(&mut server, ping, 1_000);
        let (pong, _, _) = handoff_one(&mut server, 1_000).unwrap();
        assert!(
            !client
                .advance(1_000 + late)
                .iter()
                .any(|d| matches!(d, Decision::Closed(_))),
            "a pong {late} ms late ended the connection"
        );
        deliver(&mut client, pong, 1_000 + late);
        client.probe().unwrap();
        handoff_one(&mut client, 4_000).unwrap();
        assert!(
            !client
                .advance(3_999 + timeout)
                .iter()
                .any(|d| matches!(d, Decision::Closed(_)))
        );
        let closed = client
            .advance(4_000 + timeout)
            .into_iter()
            .find_map(|decision| match decision {
                Decision::Closed(close) => Some(close),
                _ => None,
            })
            .unwrap();
        assert_eq!((closed.code, closed.reason().as_ref()), (1002, "timeout"));
        assert_eq!(client.close_cause(), Some("ping_timeout"));
        assert!(client.ping_timeout_backlog().unwrap().unacknowledged_bytes > 0);
    }
}

#[test]
fn other_traffic_after_a_ping_keeps_the_connection_while_the_pong_is_late() {
    let (mut client, mut server) = establish_pair(Budgets::default(), false);
    client.set_pong_timeout_ms(RELAY_PONG_TIMEOUT_MS);
    client.probe().unwrap();
    let (ping, _, _) = handoff_one(&mut client, 1_000).unwrap();
    server.probe().unwrap();
    let (traffic, _, _) = handoff_one(&mut server, 1_000).unwrap();
    deliver(&mut server, ping, 1_000);
    let arrived = 900 + RELAY_PONG_TIMEOUT_MS;
    deliver(&mut client, traffic, arrived);
    assert!(
        !client
            .advance(1_000 + RELAY_PONG_TIMEOUT_MS)
            .iter()
            .any(|d| matches!(d, Decision::Closed(_))),
        "a late pong ended a connection that was still receiving"
    );
    assert!(
        !client
            .advance(arrived + RELAY_PONG_TIMEOUT_MS - 1)
            .iter()
            .any(|d| matches!(d, Decision::Closed(_)))
    );
    assert!(
        client
            .advance(arrived + RELAY_PONG_TIMEOUT_MS)
            .iter()
            .any(|d| matches!(d, Decision::Closed(_))),
        "silence after the last frame did not end the connection"
    );
    assert_eq!(client.close_cause(), Some("ping_timeout"));
}

#[test]
fn a_pong_already_received_at_the_deadline_is_taken_before_judging() {
    let (mut client, mut server) = establish_pair(Budgets::default(), false);
    client.set_pong_timeout_ms(RELAY_PONG_TIMEOUT_MS);
    client.probe().unwrap();
    let (ping, _, _) = handoff_one(&mut client, 1_000).unwrap();
    deliver(&mut server, ping, 1_000);
    let (pong, _, _) = handoff_one(&mut server, 1_000).unwrap();
    let deadline = 1_000 + RELAY_PONG_TIMEOUT_MS;
    assert!(!client.pong_overdue(deadline - 1));
    assert!(client.pong_overdue(deadline));
    deliver(&mut client, pong, deadline);
    assert!(!client.pong_overdue(deadline));
    assert!(
        !client
            .advance(deadline)
            .iter()
            .any(|d| matches!(d, Decision::Closed(_)))
    );
}
