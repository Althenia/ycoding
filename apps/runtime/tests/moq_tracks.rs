mod support;

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use compio::net::TcpListener;
use cyper_axum::ws::WebSocketUpgrade;
use futures_util::FutureExt;
use maitake_sync::Mutex;
use prost::{Message, Name};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};
use support::{
    Client, insert_session, machine, services, session_scope, start, success, text, units, world,
};
use ycoding_core::exec::timeout;
use ycoding_core::{
    event_feed::{Data, Feed, ephemeral::Fragment},
    ycoding_schema::{
        DomainDecode, LosslessString, ObjectEncoder, parse_json, schema::NonNegativeInt, session,
        session_message, shell,
    },
    ycoding_store::session::{NewEvent, append},
};
use ycoding_moq::{
    Mapping, Options, PublishDoneCode, PublishDoneStatus, REQUEST_ERROR_DOES_NOT_EXIST, TrackEvent,
    TrackReceiver,
};
use ycoding_protocol::{
    OPERATIONS,
    connection::{Budgets, Config, Connection, Decision},
    decode_strict, limits, v5, validate_binary,
};
use ycoding_runtime::{
    Environment, LocalAuth, Subscriptions,
    connector::{
        Connector, Control, Credential, Credentials, Enrolled, Error, Settings,
        State as ConnectorState,
    },
    standard,
};

const WAIT: Duration = Duration::from_secs(5);
static SERIAL: Mutex<()> = Mutex::new(());

async fn next_track_event(receiver: &mut TrackReceiver) -> TrackEvent {
    timeout(WAIT, receiver.recv())
        .await
        .expect("timed out waiting for track event")
        .expect("track receiver closed unexpectedly")
}

async fn next_track_done(receiver: &mut TrackReceiver) -> TrackEvent {
    timeout(WAIT, async {
        loop {
            match receiver
                .recv()
                .await
                .expect("track receiver closed unexpectedly")
            {
                TrackEvent::SubgroupReset { subgroup: 0, .. } => continue,
                other => break other,
            }
        }
    })
    .await
    .expect("timed out waiting for track Done event")
}

fn decode_batch(payload: &[u8]) -> (v5::Frame, v5::EventBatch) {
    let frame = decode_strict::<v5::Frame>(payload).expect("track frame must decode strictly");
    let Some(v5::frame::Body::EventBatch(batch)) = frame.body.clone() else {
        panic!("expected EventBatch frame, got {:?}", frame.body);
    };
    (frame, batch)
}

async fn append_rename(session_id: &str, event_id: &str, title: &str) {
    let sid = session_id.to_owned();
    let eid = event_id.to_owned();
    let title = title.to_owned();
    world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: eid.into(),
                    aggregate_id: sid.clone().into(),
                    created: 1_000,
                    type_: "session.renamed.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &LosslessString::from(sid.as_str()))
                        .field("title", &LosslessString::from(title.as_str()))
                        .finish(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

async fn append_tool_success(session_id: &str, text: &str) {
    let session_id = session_id.to_owned();
    let text = text.to_owned();
    world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: format!("evt_large_tool_success_{session_id}").into(),
                    aggregate_id: session_id.clone().into(),
                    created: 1_000,
                    type_: "session.tool.success.1".into(),
                    data: parse_json(&format!(
                        r#"{{"sessionID":"{session_id}","assistantMessageID":"msg_assistant","callID":"call_1","structured":{{}},"content":[{{"type":"text","text":"{text}"}}],"executed":true}}"#
                    )).unwrap(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

async fn append_unrepresentable(session_id: &str, event_id: &str) {
    let sid = session_id.to_owned();
    let eid = event_id.to_owned();
    world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: eid.into(),
                    aggregate_id: sid.clone().into(),
                    created: 1_000,
                    type_: "session.future.99".into(),
                    data: parse_json(&format!(r#"{{"sessionID":"{sid}"}}"#)).unwrap(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

async fn append_batch_renames(session_id: &str, prefix: &str, count: usize) {
    let sid = session_id.to_owned();
    let prefix = prefix.to_owned();
    world()
        .store
        .submit(move |tx| {
            for index in 0..count {
                append(
                    tx,
                    &NewEvent {
                        id: format!("{prefix}_{index}").into(),
                        aggregate_id: sid.clone().into(),
                        created: 1_000 + index as i64,
                        type_: "session.renamed.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &LosslessString::from(sid.as_str()))
                            .field("title", &LosslessString::from(format!("burst-{index}")))
                            .finish(),
                    },
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

#[compio::test]
async fn dynamic_window_matrix_reassembles_first_record_before_sync() {
    let _serial = SERIAL.lock().await;
    for window in [4096, 16384, 65536, limits::EVENT_WINDOW_BYTES] {
        let session = format!("ses_window_{window}");
        insert_session(&session, "/project", None).await;
        append_tool_success(&session, &"x".repeat(300 * 1024)).await;
        let mut configured = services(LocalAuth::with_password("secret"), true);
        configured.budgets.event_window_bytes = window;
        let server = start(configured, standard().unwrap()).await;
        let client = ycoding_client::Client::connect(
            ycoding_client::Endpoint::explicit(
                &format!("http://{}", server.address()),
                Some("secret".into()),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        let mut log = client.subscribe_session_log(&session).await.unwrap();
        let mut kinds = Vec::new();
        while let Some(event) = timeout(WAIT, log.next())
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("{window} byte window: {error:?}"))
        {
            if let ycoding_core::ycoding_schema::JsonValue::Object(map) =
                ycoding_client::to_json(event).unwrap()
                && let Some(ycoding_core::ycoding_schema::JsonValue::String(kind)) =
                    map.get(&LosslessString::from("type"))
                && matches!(kind.as_str(), Some("session.tool.success" | "log.synced"))
            {
                kinds.push(kind.as_str().unwrap().to_owned());
            }
        }
        assert_eq!(kinds, ["session.tool.success", "log.synced"]);
        assert!(log.cursor().is_some());
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn overlapping_live_receivers_return_independent_credits_and_survive_cancel() {
    let _serial = SERIAL.lock().await;
    let session = "ses_overlap_window";
    insert_session(session, "/project", None).await;
    let mut configured = services(LocalAuth::with_password("secret"), true);
    configured.budgets.event_window_bytes = 4096;
    configured.core.as_mut().unwrap().events = Feed::attach(&world().store);
    let server = start(configured, standard().unwrap()).await;
    let client = ycoding_client::Client::connect(
        ycoding_client::Endpoint::explicit(
            &format!("http://{}", server.address()),
            Some("secret".into()),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let mut first = client.subscribe_session(session).await.unwrap();
    let mut second = client.subscribe_session(session).await.unwrap();
    append_tool_success(session, &"x".repeat(32 * 1024)).await;
    for stream in [&mut first, &mut second] {
        assert!(
            timeout(WAIT, stream.next())
                .await
                .unwrap()
                .unwrap()
                .is_some()
        );
    }
    drop(first);
    append_rename(session, "evt_after_overlap", &"y".repeat(8 * 1024)).await;
    assert!(
        timeout(WAIT, second.next())
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn bounded_event_admission_rejects_only_excess_tracks() {
    let _serial = SERIAL.lock().await;
    let session = "ses_admission";
    insert_session(session, "/project", None).await;
    let mut settings = services(LocalAuth::disabled(), true);
    let feed = Feed::attach(&world().store);
    settings.core.as_mut().unwrap().events = feed.clone();
    let server = start(settings, standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let baseline = feed.subscribers();
    let track = format!("session/{session}/live");
    let mut owners = Vec::new();
    for _ in 0..limits::SUBSCRIPTIONS {
        let mut rx = client
            .socket
            .carrier
            .subscribe_receipted_track(&track)
            .unwrap();
        timeout(WAIT, rx.take_accepted().unwrap())
            .await
            .unwrap()
            .unwrap();
        owners.push(rx);
    }
    assert_eq!(feed.subscribers(), baseline + owners.len());
    let mut extra = client
        .socket
        .carrier
        .subscribe_receipted_track(&track)
        .unwrap();
    assert!(
        timeout(WAIT, extra.take_accepted().unwrap())
            .await
            .unwrap()
            .is_err(),
        "accepted an unbounded live subscriber"
    );
    assert!(matches!(
        next_track_event(&mut extra).await,
        TrackEvent::Rejected {
            code: ycoding_moq::REQUEST_ERROR_INTERNAL_ERROR,
            ..
        }
    ));
    assert_eq!(feed.subscribers(), baseline + owners.len());
    drop(owners);
    timeout(WAIT, async {
        while feed.subscribers() != baseline {
            client.step().await;
            assert!(client.close.is_none());
        }
    })
    .await
    .expect("cancelled tracks retained feed subscriptions");
    let mut fresh = client
        .socket
        .carrier
        .subscribe_receipted_track(track)
        .unwrap();
    timeout(WAIT, fresh.take_accepted().unwrap())
        .await
        .unwrap()
        .unwrap();
    append_rename(session, "evt_readmitted", "readmitted").await;
    let TrackEvent::Frame {
        subgroup: 0,
        payload,
    } = next_track_event(&mut fresh).await
    else {
        panic!("replacement did not receive events")
    };
    assert_eq!(
        decode_batch(&payload).1.events[0].event_id,
        "evt_readmitted"
    );
    drop((fresh, client));
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn full_live_window_cancellation_admits_only_the_waiting_sibling() {
    let _serial = SERIAL.lock().await;
    let slow = "ses_live_full";
    let healthy = "ses_live_waiting";
    insert_session(slow, "/project", None).await;
    insert_session(healthy, "/project", None).await;
    let mut settings = services(LocalAuth::disabled(), true);
    settings.core.as_mut().unwrap().events = Feed::attach(&world().store);
    settings.budgets.delivery_timeout_ms = 3000;
    let server = start(settings, standard().unwrap()).await;
    let mut client = Client::open_with(
        server.address(),
        &[],
        Budgets {
            event_window_bytes: 4096,
            credit_bytes: 1,
            ..Budgets::default()
        },
    )
    .await
    .unwrap();
    let mut owners = Vec::new();
    for _ in 0..3 {
        let mut rx = client
            .socket
            .carrier
            .subscribe_receipted_track(format!("session/{slow}/live"))
            .unwrap();
        timeout(WAIT, rx.take_accepted().unwrap())
            .await
            .unwrap()
            .unwrap();
        owners.push(rx);
    }
    timeout(Duration::from_secs(2), async {
        append_tool_success(slow, &"x".repeat(8192)).await;
        let mut held = 0;
        for rx in &mut owners {
            let TrackEvent::Frame {
                subgroup: 0,
                payload,
            } = next_track_event(rx).await
            else {
                panic!("a concurrent consumer was starved");
            };
            let (frame, batch) = decode_batch(&payload);
            assert_eq!(
                batch.subscription_id,
                format!("delivery:{}", rx.receipt_id().unwrap())
            );
            assert_eq!(
                batch.events[0].event.type_name,
                v5::TrackEventFragment::full_name()
            );
            assert_eq!(frame.delivery_ordinal, Some(1));
            held += payload.len();
            client
                .connection
                .admit_dynamic_event(&batch.subscription_id, 1, payload.len() as u64)
                .unwrap();
        }
        assert_eq!(held, 4096);
        let mut waiting = client
            .socket
            .carrier
            .subscribe_receipted_track(format!("session/{healthy}/live"))
            .unwrap();
        waiting.take_accepted().unwrap().await.unwrap();
        append_rename(healthy, "evt_waiting", "waiting").await;
        let result: v5::HealthGetResult =
            success(client.call("health.get", machine(), vec![]).await);
        assert!(result.data.healthy);
        assert!(
            timeout(Duration::from_millis(50), waiting.recv())
                .await
                .is_err(),
            "overran a fully charged window"
        );
        let cancelled = owners.pop().unwrap();
        let retired = format!("delivery:{}", cancelled.receipt_id().unwrap());
        cancelled.unsubscribe();
        client.connection.retire_dynamic_events(&retired).unwrap();
        let TrackEvent::Frame {
            subgroup: 0,
            payload,
        } = next_track_event(&mut waiting).await
        else {
            panic!("waiting track did not resume after cancellation");
        };
        let (frame, batch) = decode_batch(&payload);
        assert_eq!(batch.events[0].event_id, "evt_waiting");
        assert_eq!(frame.delivery_ordinal, Some(1));
        client
            .connection
            .consume_dynamic_events(
                &batch.subscription_id,
                1,
                payload.len() as u64,
                client.now(),
            )
            .unwrap();
        client.pump().await;
    })
    .await
    .expect("live credit or cancellation waited for expiry");
    for rx in &mut owners {
        let done = next_track_done(rx).fuse();
        futures_util::pin_mut!(done);
        loop {
            futures_util::select! {
                event = done => {
                    assert!(matches!(event, TrackEvent::Done {
                        code: PublishDoneStatus::Known(PublishDoneCode::TooFarBehind), ..
                    }));
                    break;
                }
                _ = client.step().fuse() => assert!(client.close.is_none()),
            }
        }
    }
    let health: v5::HealthGetResult = success(client.call("health.get", machine(), vec![]).await);
    assert!(health.data.healthy);
    drop(client);
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn transport_audit_dynamic_live_respects_explicit_credit_and_scopes_timeout() {
    let _serial = SERIAL.lock().await;
    let slow = "ses_credit_slow";
    let other = "ses_credit_sibling";
    insert_session(slow, "/project", None).await;
    insert_session(other, "/project", None).await;
    let mut configured = services(LocalAuth::disabled(), true);
    configured.budgets.delivery_timeout_ms = 1000;
    configured.core.as_mut().unwrap().events = Feed::attach(&world().store);
    let server = start(configured, standard().unwrap()).await;
    let window = 4096;
    let mut client = Client::open_with(
        server.address(),
        &[],
        Budgets {
            event_window_bytes: window,
            ..Budgets::default()
        },
    )
    .await
    .unwrap();
    let mut stalled = client
        .socket
        .carrier
        .subscribe_track(format!("session/{slow}/live"))
        .unwrap();
    let mut sibling = client
        .socket
        .carrier
        .subscribe_track(format!("session/{other}/live"))
        .unwrap();
    for receiver in [&mut stalled, &mut sibling] {
        timeout(WAIT, receiver.take_accepted().unwrap())
            .await
            .unwrap()
            .unwrap();
    }
    append_rename(slow, "evt_credit_start", "first").await;
    let TrackEvent::Frame {
        subgroup: 0,
        payload,
    } = next_track_event(&mut stalled).await
    else {
        panic!("expected first durable event")
    };
    let (first, _) = decode_batch(&payload);
    assert_eq!(first.delivery_ordinal, Some(1));
    let credit = v5::Frame {
        revision: limits::REVISION as u32,
        connection_epoch: Some(client.epoch.clone()),
        ledger: Some(v5::LedgerClass::Tiny as i32),
        delivery_ordinal: Some(2),
        tiny_consumed_through: Some(0),
        body: Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Credit(v5::Credit {
                ledger: v5::LedgerClass::Event as i32,
                consumed_through: 1,
                track_id: Some(format!("session/{slow}/live")),
                transfer_id: None,
            })),
        })),
    };
    assert!(client.socket.carrier.send(credit.encode_to_vec()));
    let ping = v5::Frame {
        delivery_ordinal: Some(3),
        body: Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Ping(v5::Ping { id: 2 })),
        })),
        ..credit
    };
    assert!(client.socket.carrier.send(ping.encode_to_vec()));
    timeout(WAIT, async {
        loop {
            let ycoding_moq::Incoming::Frame(bytes) = client.socket.carrier.recv().await else {
                panic!("carrier ended during credit fence")
            };
            let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
            if matches!(
                frame.body,
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::Pong(v5::Pong { id: 2 }))
                }))
            ) {
                assert_eq!(frame.tiny_consumed_through, Some(3));
                break;
            }
        }
    })
    .await
    .unwrap();
    append_batch_renames(slow, "evt_credit_slow", 64).await;
    let mut bytes = 0;
    let mut ordinal = 1;
    timeout(WAIT, async {
        loop {
            match stalled.recv().await.unwrap() {
                TrackEvent::Frame {
                    subgroup: 0,
                    payload,
                } => {
                    ordinal += 1;
                    let (frame, batch) = decode_batch(&payload);
                    assert_eq!(batch.scope, session_scope(slow));
                    assert_eq!(frame.delivery_ordinal, Some(ordinal));
                    bytes += payload.len() as u64;
                    assert!(
                        bytes <= window,
                        "MoQ reads are not v5 delivery credit: {bytes} > {window}"
                    );
                }
                TrackEvent::SubgroupReset { subgroup: 0, .. } => {}
                TrackEvent::Done {
                    code: PublishDoneStatus::Known(PublishDoneCode::TooFarBehind),
                    ..
                } => break,
                event => panic!("unexpected stall result: {event:?}"),
            }
        }
    })
    .await
    .expect("an uncredited track must terminate independently");
    assert!(ordinal > 1);
    append_rename(other, "evt_credit_sibling", "healthy").await;
    let TrackEvent::Frame {
        subgroup: 0,
        payload,
    } = next_track_event(&mut sibling).await
    else {
        panic!("stalled track took down its sibling")
    };
    assert_eq!(
        decode_batch(&payload).1.events[0].event_id,
        "evt_credit_sibling"
    );
    let health_id = client.send("health.get", machine(), Vec::new()).await;
    timeout(WAIT, async {
        loop {
            let ycoding_moq::Incoming::Frame(bytes) = client.socket.carrier.recv().await else {
                panic!("stalled track took down control")
            };
            let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
            if let Some(v5::frame::Body::Result(result)) = frame.body
                && result.request_id == health_id
            {
                let Some(v5::result::Outcome::Success(health)) = result.outcome else {
                    panic!("health failed")
                };
                assert!(
                    v5::HealthGetResult::decode(health.payload.as_slice())
                        .unwrap()
                        .data
                        .healthy
                );
                break;
            }
        }
    })
    .await
    .unwrap();
    drop((stalled, sibling, client));
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn sibling_session_track_continues_across_repeated_internal_error_and_overflow_faults() {
    let _serial = SERIAL.lock().await;
    insert_session("ses_tracks_a", "/project", None).await;
    insert_session("ses_tracks_b", "/project", None).await;

    let feed = Feed::attach_with(&world().store, 16, 2);
    let mut configured = services(LocalAuth::disabled(), true);
    configured.core.as_mut().unwrap().events = feed;
    let server = start(configured, standard().unwrap()).await;

    let mut client = Client::open(server.address(), &[]).await.unwrap();
    assert_eq!(client.socket.carrier.mapping(), Mapping::Tracks);

    let mut track_a = client
        .socket
        .carrier
        .subscribe_track("session/ses_tracks_a/live")
        .unwrap();
    let mut track_b = client
        .socket
        .carrier
        .subscribe_track("session/ses_tracks_b/live")
        .unwrap();

    // Ensure both dynamic subscriptions are registered before emitting faults.
    append_rename("ses_tracks_a", "evt_tracks_init_a", "init-a").await;
    append_rename("ses_tracks_b", "evt_tracks_init_b", "init-b").await;
    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut track_a).await else {
        panic!("expected initial frame on track A");
    };
    assert_eq!(subgroup, 0);
    let (frame_a, batch_a) = decode_batch(&payload);
    assert_eq!(frame_a.delivery_ordinal, Some(1));
    assert_eq!(batch_a.events[0].event_id, "evt_tracks_init_a");

    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut track_b).await else {
        panic!("expected initial frame on track B");
    };
    assert_eq!(subgroup, 0);
    let (frame_b, batch_b) = decode_batch(&payload);
    assert_eq!(frame_b.delivery_ordinal, Some(1));
    assert_eq!(batch_b.events[0].event_id, "evt_tracks_init_b");

    // Repeated INTERNAL_ERROR faults on track A leave track B delivering on the same connection.
    for round in 1..=3u64 {
        append_unrepresentable("ses_tracks_a", &format!("evt_tracks_bad_{round}")).await;
        let done = next_track_done(&mut track_a).await;
        assert!(
            matches!(
                done,
                TrackEvent::Done {
                    code: PublishDoneStatus::Known(PublishDoneCode::InternalError),
                    ..
                }
            ),
            "round {round}: expected INTERNAL_ERROR, got {done:?}"
        );

        let b_id = format!("evt_tracks_b_alive_{round}");
        append_rename("ses_tracks_b", &b_id, "still-alive").await;
        let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut track_b).await else {
            panic!("round {round}: sibling track B must keep delivering");
        };
        assert_eq!(subgroup, 0);
        let (frame_b, batch_b) = decode_batch(&payload);
        assert_eq!(frame_b.delivery_ordinal, Some(round + 1));
        assert_eq!(batch_b.events[0].event_id, b_id);

        // Resubscribe track A on the same connection and verify recovery.
        track_a = client
            .socket
            .carrier
            .subscribe_track("session/ses_tracks_a/live")
            .unwrap();
        let a_ok = format!("evt_tracks_a_recovered_{round}");
        append_rename("ses_tracks_a", &a_ok, "recovered").await;
        let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut track_a).await else {
            panic!("round {round}: recovered track A must deliver");
        };
        assert_eq!(subgroup, 0);
        let (frame_a, batch_a) = decode_batch(&payload);
        assert_eq!(frame_a.delivery_ordinal, Some(1));
        assert_eq!(batch_a.events[0].event_id, a_ok);
    }

    // Overflow track A (feed capacity is 2; 3 events in one commit overflow synchronously before wake).
    append_batch_renames("ses_tracks_a", "evt_tracks_overflow", 3).await;
    let done = next_track_done(&mut track_a).await;
    assert!(
        matches!(
            done,
            TrackEvent::Done {
                code: PublishDoneStatus::Known(PublishDoneCode::TooFarBehind),
                ..
            }
        ),
        "expected TOO_FAR_BEHIND on overflowed track A, got {done:?}"
    );

    // Sibling track B and control RPCs keep working on the same connection.
    append_rename("ses_tracks_b", "evt_tracks_b_post_overflow", "after").await;
    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut track_b).await else {
        panic!("sibling track B must keep delivering after A overflow");
    };
    assert_eq!(subgroup, 0);
    let (_, batch_b) = decode_batch(&payload);
    assert_eq!(batch_b.events[0].event_id, "evt_tracks_b_post_overflow");

    let health: v5::HealthGetResult = success(
        client
            .call(
                "health.get",
                machine(),
                v5::HealthGetRequest {}.encode_to_vec(),
            )
            .await,
    );
    assert!(health.data.healthy);
    assert!(client.close.is_none());

    drop((track_a, track_b, client));
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn idle_delta_subgroup_stays_open_past_delivery_timeout_and_closes_at_durable_boundary() {
    let _serial = SERIAL.lock().await;
    insert_session("ses_tracks_delta", "/project", None).await;
    insert_session("ses_tracks_sibling", "/project", None).await;

    let budgets = Budgets {
        delivery_timeout_ms: 150,
        ping_interval_ms: 60,
        ..Budgets::default()
    };
    let feed = Feed::attach(&world().store);
    let mut configured = services(LocalAuth::disabled(), true);
    configured.budgets = budgets.clone();
    configured.core.as_mut().unwrap().events = feed.clone();
    let server = start(configured, standard().unwrap()).await;

    let mut client = Client::open_with(server.address(), &[], budgets)
        .await
        .unwrap();
    let mut track = client
        .socket
        .carrier
        .subscribe_track("session/ses_tracks_delta/live")
        .unwrap();
    let mut sibling = client
        .socket
        .carrier
        .subscribe_track("session/ses_tracks_sibling/live")
        .unwrap();

    // Prime subscriptions.
    append_rename("ses_tracks_delta", "evt_delta_prime", "prime").await;
    append_rename("ses_tracks_sibling", "evt_sibling_prime", "prime").await;
    assert!(matches!(
        next_track_event(&mut track).await,
        TrackEvent::Frame { subgroup: 0, .. }
    ));
    assert!(matches!(
        next_track_event(&mut sibling).await,
        TrackEvent::Frame { subgroup: 0, .. }
    ));

    // Emit a droppable text delta (opens subgroup >= 1 with delivery_ordinal = None).
    feed.emit(
        Data::SessionTextDelta(Box::new(Fragment {
            session_id: session::Id::new("ses_tracks_delta").unwrap(),
            assistant_message_id: session_message::Id::new("msg_delta_1").unwrap(),
            ordinal: NonNegativeInt::new(0).unwrap(),
            delta: "partial".into(),
        })),
        None,
    )
    .unwrap();

    let TrackEvent::Frame {
        subgroup: delta_subgroup,
        payload,
    } = next_track_event(&mut track).await
    else {
        panic!("expected delta frame on subgroup >= 1");
    };
    assert!(delta_subgroup >= 1);
    let (delta_frame, _) = decode_batch(&payload);
    assert_eq!(delta_frame.delivery_ordinal, None);

    // Stay quiet past delivery_timeout_ms (150ms): producer idle time must NOT reset the subgroup.
    let quiet_deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < quiet_deadline {
        let remaining = quiet_deadline.saturating_duration_since(Instant::now());
        futures_util::select! {
            event = track.recv().fuse() => panic!("quiet delta subgroup must not reset on idle: {event:?}"),
            _ = client.step().fuse() => {}
            _ = ycoding_core::exec::sleep(remaining).fuse() => break,
        }
    }

    // Subsequent delta on the same lane reuses the same open subgroup.
    feed.emit(
        Data::SessionTextDelta(Box::new(Fragment {
            session_id: session::Id::new("ses_tracks_delta").unwrap(),
            assistant_message_id: session_message::Id::new("msg_delta_1").unwrap(),
            ordinal: NonNegativeInt::new(0).unwrap(),
            delta: " continued".into(),
        })),
        None,
    )
    .unwrap();
    let TrackEvent::Frame {
        subgroup: second_subgroup,
        ..
    } = next_track_event(&mut track).await
    else {
        panic!("expected second delta frame on open subgroup");
    };
    assert_eq!(second_subgroup, delta_subgroup);

    // Subgroup 0 durable events and sibling Session track remain unaffected.
    append_rename("ses_tracks_delta", "evt_delta_after_idle", "still-ok").await;
    append_rename("ses_tracks_sibling", "evt_sibling_after_idle", "still-ok").await;

    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut track).await else {
        panic!("expected durable event after idle delta");
    };
    assert_eq!(subgroup, 0);
    let (frame, batch) = decode_batch(&payload);
    assert_eq!(frame.delivery_ordinal, Some(2));
    assert_eq!(batch.events[0].event_id, "evt_delta_after_idle");

    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut sibling).await else {
        panic!("expected sibling durable event");
    };
    assert_eq!(subgroup, 0);
    let (_, batch) = decode_batch(&payload);
    assert_eq!(batch.events[0].event_id, "evt_sibling_after_idle");
    assert!(client.close.is_none());

    drop((track, sibling, client));
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn permission_family_approval_stays_off_live_and_log_tracks_without_ending_them() {
    let _serial = SERIAL.lock().await;
    let session = "ses_tracks_permission_approved";
    insert_session(session, "/project", None).await;
    let feed = Feed::attach(&world().store);
    let mut configured = services(LocalAuth::disabled(), true);
    configured.core.as_mut().unwrap().events = feed;
    let server = start(configured, standard().unwrap()).await;
    let client = Client::open(server.address(), &[]).await.unwrap();

    let mut live = client
        .socket
        .carrier
        .subscribe_track(format!("session/{session}/live"))
        .unwrap();
    append_rename(session, "evt_perm_before", "before").await;
    let TrackEvent::Frame { payload, .. } = next_track_event(&mut live).await else {
        panic!("expected the first live event");
    };
    assert_eq!(
        decode_batch(&payload).1.events[0].event_id,
        "evt_perm_before"
    );

    // `Permissions::approve_family` records this durable fact on the root Session.
    let sid = session::Id::new(session).unwrap();
    world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: "evt_perm_approved".into(),
                    aggregate_id: sid.as_lossless().clone(),
                    created: 1_000,
                    type_: "session.permission.approved.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &sid)
                        .field("action", &LosslessString::from("bash"))
                        .field("resources", &vec![LosslessString::from("git status")])
                        .field("execution", "sandboxed")
                        .finish(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    append_rename(session, "evt_perm_after", "after").await;
    let event = next_track_event(&mut live).await;
    let TrackEvent::Frame { payload, .. } = event else {
        panic!("live track ended at the approval instead of skipping it: {event:?}");
    };
    assert_eq!(
        decode_batch(&payload).1.events[0].event_id,
        "evt_perm_after"
    );

    let mut log = client
        .socket
        .carrier
        .subscribe_track(format!("session/{session}/log/sub_perm"))
        .unwrap();
    let mut delivered = Vec::new();
    loop {
        let event = next_track_event(&mut log).await;
        let TrackEvent::Frame { payload, .. } = event else {
            panic!("log track ended before log.synced: {event:?}");
        };
        let (_, batch) = decode_batch(&payload);
        let item = v5::SessionLogItem::decode(batch.events[0].event.payload.as_slice()).unwrap();
        if matches!(item.kind, Some(v5::session_log_item::Kind::Value52(_))) {
            break;
        }
        delivered.push(batch.events[0].event_id.clone());
    }
    assert_eq!(delivered, ["evt_perm_before", "evt_perm_after"]);

    drop((live, log, client));
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn session_log_track_follow_emits_synced_once_across_wakes() {
    let _serial = SERIAL.lock().await;
    insert_session("ses_log_follow", "/project", None).await;
    append_rename("ses_log_follow", "evt_log_init", "Initial").await;

    let feed = Feed::attach(&world().store);
    let mut configured = services(LocalAuth::disabled(), true);
    configured.core.as_mut().unwrap().events = feed;
    let server = start(configured, standard().unwrap()).await;

    let mut client = Client::open(server.address(), &[]).await.unwrap();
    assert_eq!(client.socket.carrier.mapping(), Mapping::Tracks);

    let sub_result: v5::SessionLogResult = success(
        client
            .call(
                "session.log",
                session_scope("ses_log_follow"),
                v5::SessionLogRequest {
                    params: v5::SessionLogRequestParams {
                        session_id: text("ses_log_follow"),
                    },
                    query: v5::SessionLogRequestQuery {
                        after: None,
                        follow: Some(true),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    let mut log_track = client
        .socket
        .carrier
        .subscribe_track(format!(
            "session/ses_log_follow/log/{}",
            units(&sub_result.subscription_id)
        ))
        .unwrap();

    // Drain initial hydration until we observe log.synced (Value52), proving evt_log_init was not
    // lost to a premature legacy feed_subs pass before the track subscribed.
    let mut saw_init = false;
    let mut synced_count = 0usize;
    loop {
        let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut log_track).await else {
            panic!("expected log frame during initial hydration");
        };
        assert_eq!(subgroup, 0);
        let (_, batch) = decode_batch(&payload);
        if batch.events[0].event_id == "evt_log_init" {
            saw_init = true;
        }
        let item = v5::SessionLogItem::decode(batch.events[0].event.payload.as_slice()).unwrap();
        if matches!(item.kind, Some(v5::session_log_item::Kind::Value52(_))) {
            synced_count += 1;
            break;
        }
    }
    assert!(
        saw_init,
        "initial durable event must be delivered on the log track"
    );
    assert_eq!(synced_count, 1);

    // Emit two separate follow wakes; neither should emit another log.synced.
    append_rename("ses_log_follow", "evt_log_follow_1", "Follow 1").await;
    let TrackEvent::Frame { payload, .. } = next_track_event(&mut log_track).await else {
        panic!("expected first follow event");
    };
    let (_, batch_1) = decode_batch(&payload);
    let item_1 = v5::SessionLogItem::decode(batch_1.events[0].event.payload.as_slice()).unwrap();
    assert!(
        !matches!(item_1.kind, Some(v5::session_log_item::Kind::Value52(_))),
        "follow wake 1 must not emit duplicate log.synced"
    );
    assert_eq!(batch_1.events[0].event_id, "evt_log_follow_1");

    append_rename("ses_log_follow", "evt_log_follow_2", "Follow 2").await;
    let TrackEvent::Frame { payload, .. } = next_track_event(&mut log_track).await else {
        panic!("expected second follow event");
    };
    let (_, batch_2) = decode_batch(&payload);
    let item_2 = v5::SessionLogItem::decode(batch_2.events[0].event.payload.as_slice()).unwrap();
    assert!(
        !matches!(item_2.kind, Some(v5::session_log_item::Kind::Value52(_))),
        "follow wake 2 must not emit duplicate log.synced"
    );
    assert_eq!(batch_2.events[0].event_id, "evt_log_follow_2");

    drop((log_track, client));
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn index_track_delivers_compact_notices_without_message_text_during_delta_burst() {
    let _serial = SERIAL.lock().await;
    insert_session("ses_tracks_noisy", "/project", None).await;
    insert_session("ses_tracks_notice", "/project", None).await;

    let feed = Feed::attach(&world().store);
    let mut configured = services(LocalAuth::disabled(), true);
    configured.core.as_mut().unwrap().events = feed.clone();
    let server = start(configured, standard().unwrap()).await;

    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let mut index = client.socket.carrier.subscribe_track("index").unwrap();

    // Also verify index.subscribe and index.unsubscribe RPCs work over control.
    let subscribed: v5::IndexSubscribeResult = success(
        client
            .call(
                "index.subscribe",
                machine(),
                v5::IndexSubscribeRequest {}.encode_to_vec(),
            )
            .await,
    );
    let _: v5::IndexUnsubscribeResult = success(
        client
            .call(
                "index.unsubscribe",
                machine(),
                v5::IndexUnsubscribeRequest {
                    subscription_id: subscribed.subscription_id,
                }
                .encode_to_vec(),
            )
            .await,
    );

    // Emit continuous deltas on ses_tracks_noisy; none should appear on the index track.
    for step in 0..250 {
        feed.emit(
            Data::SessionTextDelta(Box::new(Fragment {
                session_id: session::Id::new("ses_tracks_noisy").unwrap(),
                assistant_message_id: session_message::Id::new("msg_noisy").unwrap(),
                ordinal: NonNegativeInt::new(step).unwrap(),
                delta: format!("SECRET_TRANSCRIPT_DELTA_{step}").into(),
            })),
            None,
        )
        .unwrap();
    }

    append_rename("ses_tracks_notice", "evt_index_rename", "Compact Title").await;

    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut index).await else {
        panic!("expected IndexNotice frame on index track");
    };
    assert_eq!(subgroup, 0);
    assert!(
        !String::from_utf8_lossy(&payload).contains("SECRET_TRANSCRIPT_DELTA"),
        "index track must never carry transcript delta text"
    );
    let (frame, batch) = decode_batch(&payload);
    assert_eq!(frame.delivery_ordinal, Some(1));
    assert_eq!(batch.events.len(), 1);
    assert_eq!(
        batch.events[0].event.type_name,
        v5::IndexNotice::full_name()
    );
    assert!(validate_binary("ycoding.v5.IndexNotice", &batch.events[0].event.payload).is_ok());
    let notice = v5::IndexNotice::decode(batch.events[0].event.payload.as_slice()).unwrap();
    assert_eq!(
        notice.kind,
        v5::IndexNoticeKind::IndexNoticeSessionLifecycle as i32
    );
    assert_eq!(notice.session_id.as_deref(), Some("ses_tracks_notice"));
    assert_eq!(notice.title, Some(text("Compact Title")));

    drop((index, client));
    server.shutdown().await.unwrap();
}

struct RelayAccess(String);

impl Credentials for RelayAccess {
    fn enrolled(&self) -> ycoding_runtime::Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.0, "device-tracks".into());
        Box::pin(async move { enrolled })
    }

    fn access(&self) -> ycoding_runtime::Boxed<Result<Credential, Error>> {
        let origin = self.0.clone();
        Box::pin(async move {
            Ok(Credential::new(
                "tracks-token".into(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
                    + 600_000,
                origin,
                "device-tracks".into(),
            ))
        })
    }
}

async fn relay_tracks_upgrade(
    State(tx): State<async_channel::Sender<ycoding_moq::Carrier>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if headers
        .get("Authorization")
        .and_then(|value| value.to_str().ok())
        != Some("Bearer tracks-token")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !ycoding_moq::offers_subprotocol(&headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    upgrade
        .protocols([ycoding_moq::SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            if let Ok(carrier) =
                ycoding_moq::accept_websocket(socket, limits::CLIENT_FRAME_BYTES).await
            {
                let _ = tx.send(carrier).await;
            }
        })
}

struct TracksRelay {
    connector: Connector,
    control: Control,
    carrier: ycoding_moq::Carrier,
    machine: Connection,
    started: Instant,
    task: ycoding_core::exec::TaskHandle<()>,
    feed: Feed,
}

async fn tracks_relay(dir: &std::path::Path) -> TracksRelay {
    let (carrier_tx, carrier_rx) = async_channel::bounded::<ycoding_moq::Carrier>(1);
    let app = Router::new()
        .route(ycoding_moq::AGENT_PATH, get(relay_tracks_upgrade))
        .with_state(carrier_tx);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay_task = ycoding_core::exec::spawn_local(async move {
        let _ = cyper_axum::serve(listener, app).await;
    });

    let feed = Feed::attach(&world().store);
    let mut configured = services(LocalAuth::disabled(), true);
    configured.core.as_mut().unwrap().events = feed.clone();
    let environment = Arc::new(Environment {
        services: configured,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let control = Control::open(dir).await.unwrap();
    let mut settings = Settings::new(Arc::new(RelayAccess(format!("http://{addr}"))));
    settings.reconnect_initial = Duration::from_secs(60);
    settings.reconnect_max = Duration::from_secs(60);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment,
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();

    let mut relay_carrier = timeout(WAIT, carrier_rx.recv())
        .await
        .expect("timed out waiting for connector")
        .expect("relay channel closed");
    assert_eq!(relay_carrier.mapping(), Mapping::Tracks);

    // Complete v5 Hello/Ready handshake on the relay side so the connector reaches established.
    let mut relay_machine = Connection::new(
        Config {
            local_role: v5::PeerRole::Relay,
            peer_role: v5::PeerRole::Agent,
            source_epoch: "relay-source".into(),
            connection_epoch: "relay-tracks-epoch".into(),
            budgets: Budgets {
                event_window_bytes: 4096,
                ..Budgets::default()
            },
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: BTreeSet::from([
                v5::SessionLogItem::full_name(),
                v5::PublicEvent::full_name(),
                v5::IndexNotice::full_name(),
            ]),
            tracks: true,
        },
        OPERATIONS.clone(),
        0,
    )
    .unwrap();
    let started = Instant::now();
    let mut established = false;
    while !established {
        let now = started.elapsed().as_millis() as u64;
        while let Some(prepared) = relay_machine.prepare_handoff(now) {
            let bytes = prepared.frame().encode_to_vec();
            relay_machine
                .handoff(prepared, bytes.len() as u64, now)
                .unwrap();
            assert!(relay_carrier.send(bytes));
        }
        let incoming = timeout(WAIT, relay_carrier.recv())
            .await
            .expect("handshake frame timeout");
        let ycoding_moq::Incoming::Frame(bytes) = incoming else {
            panic!("unexpected incoming during handshake: {incoming:?}");
        };
        let token = relay_machine.admit_incoming(bytes.len() as u64).unwrap();
        let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
        let decisions = relay_machine
            .accept_incoming(&token, frame, started.elapsed().as_millis() as u64)
            .unwrap();
        if decisions
            .iter()
            .any(|decision| matches!(decision, Decision::Established))
        {
            established = true;
        }
    }
    let now = started.elapsed().as_millis() as u64;
    while let Some(prepared) = relay_machine.prepare_handoff(now) {
        let bytes = prepared.frame().encode_to_vec();
        relay_machine
            .handoff(prepared, bytes.len() as u64, now)
            .unwrap();
        assert!(relay_carrier.send(bytes));
    }

    // Wait until the connector publishes State::On.
    let deadline = Instant::now() + WAIT;
    while control.status().state != ConnectorState::On {
        assert!(
            Instant::now() < deadline,
            "connector did not reach State::On"
        );
        ycoding_core::exec::sleep(Duration::from_millis(10)).await;
    }

    TracksRelay {
        connector,
        control,
        carrier: relay_carrier,
        machine: relay_machine,
        started,
        task: relay_task,
        feed,
    }
}

#[derive(Default)]
struct Traffic {
    pings: usize,
    invalidations: usize,
    statuses: usize,
}

async fn agent_traffic(relay: &mut TracksRelay, window: Duration) -> Traffic {
    let deadline = Instant::now() + window;
    let mut seen = Traffic::default();
    while let Ok(incoming) = ycoding_core::exec::timeout_at(deadline, relay.carrier.recv()).await {
        let ycoding_moq::Incoming::Frame(bytes) = incoming else {
            panic!("unexpected incoming from the connector: {incoming:?}");
        };
        let now = relay.started.elapsed().as_millis() as u64;
        let token = relay.machine.admit_incoming(bytes.len() as u64).unwrap();
        let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
        if let Some(v5::frame::Body::Control(control)) = &frame.body {
            match control.kind {
                Some(v5::control::Kind::Ping(_)) => seen.pings += 1,
                Some(v5::control::Kind::InventoryInvalidated(_)) => seen.invalidations += 1,
                Some(v5::control::Kind::Status(_)) => seen.statuses += 1,
                _ => {}
            }
        }
        relay.machine.accept_incoming(&token, frame, now).unwrap();
        while let Some(prepared) = relay.machine.prepare_handoff(now) {
            let bytes = prepared.frame().encode_to_vec();
            relay
                .machine
                .handoff(prepared, bytes.len() as u64, now)
                .unwrap();
            assert!(relay.carrier.send(bytes));
        }
    }
    seen
}

async fn append_activity(session_id: &str, event_id: &str) {
    let sid = session_id.to_owned();
    let eid = event_id.to_owned();
    world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: eid.into(),
                    aggregate_id: sid.clone().into(),
                    created: 1_000,
                    type_: "session.reasoning.started.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &LosslessString::from(sid.as_str()))
                        .field("assistantMessageID", &LosslessString::from("msg_quota"))
                        .field("ordinal", &NonNegativeInt::new(0).unwrap())
                        .finish(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

fn tell_visibility(relay: &mut TracksRelay, mode: v5::PriorityMode) {
    let now = relay.started.elapsed().as_millis() as u64;
    let priority = v5::Priority {
        client_id: None,
        mode: mode as i32,
    };
    relay
        .machine
        .enqueue(
            v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::Priority(priority)),
            }),
            512,
            now,
        )
        .unwrap();
    while let Some(prepared) = relay.machine.prepare_handoff(now) {
        let bytes = prepared.frame().encode_to_vec();
        relay
            .machine
            .handoff(prepared, bytes.len() as u64, now)
            .unwrap();
        assert!(relay.carrier.send(bytes));
    }
}

fn remove_shell(feed: &Feed) {
    let removed = shell::DeletedData::decode(&parse_json(r#"{"id":"sh_quota"}"#).unwrap()).unwrap();
    feed.emit(Data::ShellDeleted(Box::new(removed)), None)
        .unwrap();
}

#[compio::test]
async fn an_unwatched_remote_connector_stays_quiet_until_a_browser_subscribes() {
    let _serial = SERIAL.lock().await;
    let dir = std::env::temp_dir().join(format!("ycoding-remote-unwatched-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    insert_session("ses_remote_quiet", dir.to_str().unwrap(), None).await;
    let running = world()
        .core
        .sessions
        .live_source(ycoding_core::session::index::Live::Running);
    let mut relay = tracks_relay(&dir).await;
    agent_traffic(&mut relay, Duration::from_secs(1)).await;

    running.publish(["ses_remote_quiet".into()].into());
    append_activity("ses_remote_quiet", "evt_quiet_first").await;
    remove_shell(&relay.feed);
    let first = agent_traffic(&mut relay, Duration::from_secs(2)).await;
    append_activity("ses_remote_quiet", "evt_quiet_second").await;
    remove_shell(&relay.feed);
    let later = agent_traffic(&mut relay, Duration::from_secs(3)).await;
    assert!(
        first.pings + later.pings <= 1,
        "unwatched pings in five seconds: {}",
        first.pings + later.pings
    );
    assert_eq!(
        first.statuses + later.statuses,
        0,
        "a running-only change waits"
    );
    assert!(first.invalidations <= 1, "{}", first.invalidations);
    assert_eq!(
        later.invalidations, 0,
        "a second change waits for the window"
    );

    let index = relay.carrier.subscribe_track("index").unwrap();
    let watched = agent_traffic(&mut relay, Duration::from_millis(2_500)).await;
    assert!(watched.invalidations >= 1, "the held change arrives");
    assert!(watched.statuses >= 1, "the held status arrives");
    assert!(
        watched.pings <= 1,
        "the app heartbeat stays slow: {}",
        watched.pings
    );

    tell_visibility(&mut relay, v5::PriorityMode::Background);
    agent_traffic(&mut relay, Duration::from_secs(2)).await;
    let hidden = agent_traffic(&mut relay, Duration::from_secs(3)).await;
    assert!(
        hidden.pings <= 1,
        "pings beside a hidden page: {}",
        hidden.pings
    );
    tell_visibility(&mut relay, v5::PriorityMode::Interactive);
    agent_traffic(&mut relay, Duration::from_millis(500)).await;

    drop(index);
    agent_traffic(&mut relay, Duration::from_secs(2)).await;
    let left = agent_traffic(&mut relay, Duration::from_secs(3)).await;
    assert!(
        left.pings <= 1,
        "pings after the browser left: {}",
        left.pings
    );
    assert_eq!(relay.control.status().state, ConnectorState::On);

    running.publish(Default::default());
    relay.connector.shutdown().await.unwrap();
    relay.task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[compio::test]
async fn a_watched_remote_connector_sends_a_streaming_reply_in_a_few_messages_and_in_order() {
    let _serial = SERIAL.lock().await;
    let dir = std::env::temp_dir().join(format!("ycoding-remote-batched-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    insert_session("ses_remote_batched", dir.to_str().unwrap(), None).await;
    let mut relay = tracks_relay(&dir).await;
    let index = relay.carrier.subscribe_track("index").unwrap();
    let mut track = relay
        .carrier
        .subscribe_track("session/ses_remote_batched/live")
        .unwrap();
    timeout(WAIT, track.take_accepted().unwrap())
        .await
        .unwrap()
        .unwrap();

    let feed = relay.feed.clone();
    let typed = ycoding_core::exec::spawn_local(async move {
        for word in 0..40 {
            feed.emit(
                Data::SessionTextDelta(Box::new(Fragment {
                    session_id: session::Id::new("ses_remote_batched").unwrap(),
                    assistant_message_id: session_message::Id::new("msg_batched").unwrap(),
                    ordinal: NonNegativeInt::new(0).unwrap(),
                    delta: format!("word{word};").as_str().into(),
                })),
                None,
            )
            .unwrap();
            ycoding_core::exec::sleep(Duration::from_millis(25)).await;
        }
    });

    let mut arrivals = Vec::new();
    for word in 0..40 {
        let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut track).await else {
            panic!("expected delta {word}");
        };
        assert!(subgroup >= 1);
        let (frame, batch) = decode_batch(&payload);
        assert_eq!(frame.delivery_ordinal, None);
        assert_eq!(batch.events.len(), 1);
        let event = &batch.events[0].event;
        assert_eq!(event.type_name, v5::PublicEvent::full_name());
        let public = decode_strict::<v5::PublicEvent>(&event.payload).unwrap();
        let Some(v5::public_event::Kind::SessionTextDelta(delta)) = public.kind else {
            panic!("expected text delta {word}");
        };
        assert_eq!(units(&delta.data.session_id), "ses_remote_batched");
        assert_eq!(units(&delta.data.assistant_message_id), "msg_batched");
        assert_eq!(delta.data.ordinal, 0);
        let payload = ycoding_protocol::decode_lossless(&delta.data.delta, 64)
            .unwrap()
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let expected = format!("word{word};")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(payload.len(), expected.len(), "delta {word} length");
        assert!(
            payload
                .windows(expected.len())
                .any(|found| found == expected.as_slice()),
            "delta {word} arrived out of order"
        );
        arrivals.push(Instant::now());
    }
    let messages = 1 + arrivals
        .windows(2)
        .filter(|pair| pair[1] - pair[0] > Duration::from_millis(15))
        .count();
    assert!(messages <= 14, "40 deltas arrived in {messages} bursts");
    let longest = arrivals
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .max()
        .unwrap();
    assert!(
        longest < Duration::from_millis(300),
        "a delta waited {longest:?}"
    );
    drop(index);

    typed.await.unwrap();
    relay.connector.shutdown().await.unwrap();
    relay.task.abort();
}

#[compio::test]
async fn remote_connector_tracks_enforce_target_verify_and_isolate_rejections() {
    let _serial = SERIAL.lock().await;
    let dir = std::env::temp_dir().join(format!("ycoding-remote-tracks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let valid_dir = dir.join("valid-workspace");
    std::fs::create_dir_all(&valid_dir).unwrap();
    let missing_dir = dir.join("deleted-workspace");

    insert_session("ses_remote_valid", valid_dir.to_str().unwrap(), None).await;
    insert_session("ses_remote_unplaced", missing_dir.to_str().unwrap(), None).await;

    let TracksRelay {
        connector,
        control,
        carrier: relay_carrier,
        machine: mut relay_machine,
        started,
        task: mut relay_task,
        ..
    } = tracks_relay(&dir).await;

    // 1. Missing session is rejected without closing the connection.
    let mut missing = relay_carrier
        .subscribe_track("session/ses_does_not_exist/live")
        .unwrap();
    assert!(matches!(
        next_track_event(&mut missing).await,
        TrackEvent::Rejected {
            code: REQUEST_ERROR_DOES_NOT_EXIST,
            ..
        }
    ));

    // 2. Unplaced session (fails remote_derived::target::verify) is rejected without closing the connection.
    let mut unplaced = relay_carrier
        .subscribe_track("session/ses_remote_unplaced/live")
        .unwrap();
    assert!(matches!(
        next_track_event(&mut unplaced).await,
        TrackEvent::Rejected {
            code: REQUEST_ERROR_DOES_NOT_EXIST,
            ..
        }
    ));

    // 3. Valid session is accepted and delivers live durable events on the same connection.
    let mut valid = relay_carrier
        .subscribe_track("session/ses_remote_valid/live")
        .unwrap();
    let mut index = relay_carrier.subscribe_track("index").unwrap();
    ycoding_core::exec::sleep(Duration::from_millis(25)).await;

    append_rename("ses_remote_valid", "evt_remote_valid_1", "Remote OK").await;
    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut valid).await else {
        panic!("expected durable event on valid remote session track");
    };
    assert_eq!(subgroup, 0);
    let (_, batch) = decode_batch(&payload);
    assert_eq!(batch.events[0].event_id, "evt_remote_valid_1");

    let TrackEvent::Frame { subgroup, payload } = next_track_event(&mut index).await else {
        panic!("expected index notice on remote index track");
    };
    assert_eq!(subgroup, 0);
    let (_, batch) = decode_batch(&payload);
    let notice = v5::IndexNotice::decode(batch.events[0].event.payload.as_slice()).unwrap();
    assert_eq!(notice.session_id.as_deref(), Some("ses_remote_valid"));
    assert_eq!(notice.directory, None);
    assert_eq!(control.status().state, ConnectorState::On);

    append_tool_success(
        "ses_remote_valid",
        &"R".repeat(limits::SERVER_FRAME_BYTES as usize),
    )
    .await;
    let mut assembled = Vec::new();
    let mut ordinal = 2;
    loop {
        let TrackEvent::Frame {
            subgroup: 0,
            payload,
        } = next_track_event(&mut valid).await
        else {
            panic!("expected ordered fragments on the remote durable track");
        };
        assert!(payload.len() <= limits::SERVER_FRAME_BYTES as usize);
        let (frame, batch) = decode_batch(&payload);
        assert_eq!(frame.delivery_ordinal, Some(ordinal));
        ordinal += 1;
        assert_eq!(
            batch.events[0].event.type_name,
            v5::TrackEventFragment::full_name()
        );
        let piece =
            decode_strict::<v5::TrackEventFragment>(&batch.events[0].event.payload).unwrap();
        assert_eq!(piece.offset as usize, assembled.len());
        assembled.extend(piece.data);
        if assembled.len() == piece.total_bytes as usize {
            break;
        }
    }
    let record = decode_strict::<v5::EventRecord>(&assembled).unwrap();
    assert_eq!(record.event_id, "evt_large_tool_success_ses_remote_valid");
    assert!(record.durable.is_some());
    assert!(assembled.len() > limits::SERVER_FRAME_BYTES as usize);

    assert_eq!(relay_machine.event_delivery_limits().0, 4096);
    let name = "session/ses_remote_valid/live";
    let mut stalled = Vec::new();
    for _ in 0..2 {
        let mut rx = relay_carrier.subscribe_receipted_track(name).unwrap();
        timeout(WAIT, rx.take_accepted().unwrap())
            .await
            .unwrap()
            .unwrap();
        stalled.push(rx);
    }
    append_rename("ses_remote_valid", "evt_remote_held", &"S".repeat(8192)).await;
    let mut held = 0;
    for rx in &mut stalled {
        let TrackEvent::Frame {
            subgroup: 0,
            payload,
        } = next_track_event(rx).await
        else {
            panic!("expected remote fragment");
        };
        let (frame, batch) = decode_batch(&payload);
        assert_eq!(frame.delivery_ordinal, Some(1));
        assert_eq!(
            batch.subscription_id,
            format!("delivery:{}", rx.receipt_id().unwrap())
        );
        assert_eq!(
            batch.events[0].event.type_name,
            v5::TrackEventFragment::full_name()
        );
        assert_eq!(batch.events[0].event_id, "evt_remote_held");
        held += payload.len();
        relay_machine
            .admit_dynamic_event(&batch.subscription_id, 1, payload.len() as u64)
            .unwrap();
    }
    assert!(held >= 4096 * 2 / 3);
    let mut late = relay_carrier.subscribe_receipted_track(name).unwrap();
    timeout(WAIT, late.take_accepted().unwrap())
        .await
        .unwrap()
        .unwrap();
    append_rename("ses_remote_valid", "evt_remote_late", "healthy").await;
    let Some(TrackEvent::Frame {
        subgroup: 0,
        payload,
    }) = timeout(Duration::from_secs(1), late.recv())
        .await
        .expect("stalled connector tracks starved a late live subscriber")
    else {
        panic!("expected remote live event");
    };
    let (frame, batch) = decode_batch(&payload);
    assert_eq!(frame.delivery_ordinal, Some(1));
    assert_eq!(
        batch.subscription_id,
        format!("delivery:{}", late.receipt_id().unwrap())
    );
    assert_eq!(batch.events[0].event_id, "evt_remote_late");
    assert!(held + payload.len() <= 4096);
    relay_machine
        .consume_dynamic_events(
            &batch.subscription_id,
            1,
            payload.len() as u64,
            started.elapsed().as_millis() as u64,
        )
        .unwrap();
    assert_eq!(control.status().state, ConnectorState::On);
    drop((late, stalled));
    drop((missing, unplaced, valid, index, relay_carrier));
    connector.shutdown().await.unwrap();
    relay_task.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[compio::test]
async fn legacy_peer_downgrades_cleanly_and_preserves_event_subscribe_behavior() {
    let _serial = SERIAL.lock().await;
    insert_session("ses_tracks_legacy", "/project", None).await;
    let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;

    let mut client = Client::open_with_options(
        server.address(),
        &[],
        Budgets::default(),
        Options::legacy(limits::SERVER_FRAME_BYTES),
    )
    .await
    .unwrap();
    assert_eq!(client.socket.carrier.mapping(), Mapping::Legacy);

    let scope = session_scope("ses_tracks_legacy");
    let req_id = client
        .send(
            "event.subscribe",
            v5::Scope {
                target: Some(v5::scope::Target::Global(v5::Empty {})),
            },
            v5::EventSubscribeRequest {
                scope: scope.clone(),
            }
            .encode_to_vec(),
        )
        .await;
    let sub_id = client.subscribe_events(&req_id, scope).await;

    client.hold = true;
    append_rename("ses_tracks_legacy", "evt_legacy_1", "Legacy Title").await;
    let deadline = Instant::now() + WAIT;
    let mut seen = false;
    while !seen && Instant::now() < deadline {
        client.step().await;
        assert!(client.close.is_none());
        while let Some(batch) = client.batches.pop_front() {
            if batch.subscription_id == sub_id
                && batch
                    .events
                    .iter()
                    .any(|record| record.event_id == "evt_legacy_1")
            {
                seen = true;
            }
        }
    }
    assert!(seen, "legacy peer did not receive session event");
    assert_eq!(client.held_events.len(), 1);
    client.hold = false;

    let log_scope = session_scope("ses_tracks_legacy");
    append_tool_success(
        "ses_tracks_legacy",
        &"x".repeat(limits::SERVER_FRAME_BYTES as usize),
    )
    .await;
    let oversized_seq = ycoding_core::ycoding_store::session::latest_sequence(
        &world().store.snapshot().unwrap(),
        &"ses_tracks_legacy".into(),
    )
    .unwrap() as u64;
    append_rename("ses_tracks_legacy", "evt_legacy_later", "After Large").await;
    let snapshot: v5::SessionSnapshotResult = success(
        client
            .call(
                "session.snapshot",
                log_scope.clone(),
                v5::SessionSnapshotRequest {
                    params: v5::SessionSnapshotRequestParams {
                        session_id: text("ses_tracks_legacy"),
                    },
                    query: v5::SessionSnapshotQuery::default(),
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert_eq!(snapshot.data.watermark.seq, Some(oversized_seq + 1));
    let epoch = units(&snapshot.data.source_epoch);
    assert_eq!(epoch, client.source_epoch);
    for (after, expected_ids) in [
        (oversized_seq - 1, vec![]),
        (
            oversized_seq,
            vec![
                "evt_legacy_later".to_owned(),
                format!("log-synced-{}", oversized_seq + 1),
            ],
        ),
    ] {
        let request_id = client
            .send(
                "session.log",
                log_scope.clone(),
                v5::SessionLogRequest {
                    params: v5::SessionLogRequestParams {
                        session_id: text("ses_tracks_legacy"),
                    },
                    query: v5::SessionLogRequestQuery {
                        after: Some(after),
                        follow: Some(false),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let log = client.subscribe_log(&request_id, log_scope.clone()).await;
        timeout(WAIT, async {
            if after < oversized_seq {
                assert!(client.resyncs.is_empty());
                client.release_held_events();
                while client.resyncs.is_empty() {
                    client.step().await;
                    assert!(client.close.is_none(), "before resync: {:?}", client.close);
                    assert!(!client.ended.contains(&log));
                }
                assert_eq!(client.resyncs[0].scope, log_scope);
                assert_eq!(client.resyncs[0].source_epoch, epoch);
                for id in [&sub_id, &log] {
                    client.connection.begin_hydration(id).unwrap();
                    let now = client.now();
                    assert!(
                        client
                            .connection
                            .complete_hydration(id, epoch.clone(), now)
                            .unwrap()
                            .is_empty()
                    );
                }
            }
            while !client.ended.contains(&log) {
                client.step().await;
                assert!(
                    client.close.is_none(),
                    "log after {after}, resyncs {}: {:?}",
                    client.resyncs.len(),
                    client.close
                );
            }
        })
        .await
        .expect("legacy log did not settle");
        let ids: Vec<_> = client
            .batches
            .iter()
            .filter(|batch| batch.subscription_id == log)
            .flat_map(|batch| batch.events.iter().map(|record| record.event_id.clone()))
            .collect();
        assert_eq!(ids, expected_ids);
    }

    append_rename("ses_tracks_legacy", "evt_legacy_recovered", "Recovered").await;
    timeout(WAIT, async {
        while !client.batches.iter().any(|batch| {
            batch.subscription_id == sub_id
                && batch
                    .events
                    .iter()
                    .any(|record| record.event_id == "evt_legacy_recovered")
        }) {
            client.step().await;
            assert!(client.close.is_none(), "after replay: {:?}", client.close);
        }
    })
    .await
    .expect("live subscription stopped after legacy log recovery");
    assert!(!client.ended.contains(&sub_id));
    assert_eq!(client.resyncs.len(), 1);

    drop(client);
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn native_client_subscribe_session_log_streams_on_dedicated_track_alongside_control_rpcs() {
    let _serial = SERIAL.lock().await;
    insert_session("ses_tracks_direct_log", "/project", None).await;
    let oversized = "x".repeat(limits::SERVER_FRAME_BYTES as usize);
    append_tool_success("ses_tracks_direct_log", &oversized).await;
    let rename_count = 640;
    append_batch_renames("ses_tracks_direct_log", "evt_direct_log", rename_count).await;

    let server = start(
        services(LocalAuth::with_password("secret"), true),
        standard().unwrap(),
    )
    .await;
    let origin = format!("http://{}", server.address());
    let client = ycoding_client::Client::connect(
        ycoding_client::Endpoint::explicit(&origin, Some("secret".into())).unwrap(),
    )
    .await
    .unwrap();
    assert!(client.supports_tracks());

    let mut log = client
        .subscribe_session_log("ses_tracks_direct_log")
        .await
        .unwrap();
    let health = client
        .call(
            "health.get",
            ycoding_client::Scope::Machine,
            ycoding_client::from_json(parse_json("{}").unwrap()),
        )
        .await
        .unwrap();
    assert_ne!(health, ycoding_client::Domain::Null);

    let mut renames = 0usize;
    let mut synced = None;
    let mut saw_oversized = false;
    while let Some(event) = timeout(WAIT, log.next()).await.unwrap().unwrap() {
        let json = ycoding_client::to_json(event).unwrap();
        if let ycoding_core::ycoding_schema::JsonValue::Object(map) = json
            && let Some(ycoding_core::ycoding_schema::JsonValue::String(kind)) =
                map.get(&LosslessString::from("type"))
        {
            match kind.as_str() {
                Some("session.tool.success") => {
                    use ycoding_core::ycoding_schema::JsonValue;
                    let Some(JsonValue::Object(data)) = map.get(&LosslessString::from("data"))
                    else {
                        panic!("tool result missing data");
                    };
                    let Some(JsonValue::Array(content)) =
                        data.get(&LosslessString::from("content"))
                    else {
                        panic!("tool result missing content");
                    };
                    let Some(JsonValue::Object(text)) = content.first() else {
                        panic!("tool result missing text part");
                    };
                    assert_eq!(
                        text.get(&LosslessString::from("text")),
                        Some(&JsonValue::String(oversized.as_str().into()))
                    );
                    assert_eq!(renames, 0, "large record must retain its position");
                    assert!(!saw_oversized, "logical event must appear only once");
                    saw_oversized = true;
                }
                Some("session.renamed") => renames += 1,
                Some("log.synced") => {
                    assert!(synced.is_none(), "replay must have exactly one watermark");
                    synced = log.cursor();
                }
                _ => {}
            }
        }
    }
    assert_eq!(renames, rename_count);
    assert!(saw_oversized);
    assert_eq!(
        synced,
        Some(
            ycoding_core::ycoding_store::session::latest_sequence(
                &world().store.snapshot().unwrap(),
                &"ses_tracks_direct_log".into(),
            )
            .unwrap() as u64,
        )
    );

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn persisted_event_over_transfer_bound_recovers_from_snapshot_on_the_same_connection() {
    use ycoding_client::{
        Client as NativeClient, Domain, Endpoint, Error, Scope, from_json, to_json,
    };
    use ycoding_core::ycoding_schema::{JsonValue, stringify_json};

    let _serial = SERIAL.lock().await;
    timeout(Duration::from_secs(90), async {
        let session = "ses_tracks_persisted_large";
        insert_session(session, "/project", None).await;
        let publish = |id, text: LosslessString, created| {
            world().core.sessions.publish(NewEvent {
                id,
                aggregate_id: session.into(),
                created,
                type_: "session.synthetic.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", session)
                    .field("text", &text)
                    .finish(),
            })
        };
        let older = publish("evt_tracks_older".into(), "older message".into(), 1_000)
            .await
            .unwrap()
            .seq as u64;
        let units_per_text = limits::BULK_MESSAGE_BYTES as usize / 3 + 1;
        let large = publish(
            "evt_tracks_persisted_large".into(),
            "界".repeat(units_per_text).into(),
            1_001,
        )
        .await
        .unwrap()
        .seq as u64;
        assert_eq!(large, older + 1);

        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let client = NativeClient::connect(
            Endpoint::explicit(&format!("http://{}", server.address()), None).unwrap(),
        )
        .await
        .unwrap();
        assert!(client.supports_tracks());
        let mut log = client.subscribe_session_log(session).await.unwrap();
        loop {
            match log.next().await {
                Ok(Some(item)) => {
                    let json = stringify_json(&to_json(item).unwrap());
                    assert!(!json.contains("log.synced"));
                    assert!(!json.contains("evt_tracks_persisted_large"));
                }
                Err(Error::ResyncRequired("event exceeds transfer bound")) => break,
                other => panic!("expected isolated oversized replay error, got {other:?}"),
            }
        }
        assert!(log.cursor().is_none_or(|cursor| cursor < large));

        let mut live = client.subscribe_session(session).await.unwrap();
        let snapshot = |before: Option<&str>| {
            let query = match before {
                Some(cursor) => format!(r#"{{"limit":1,"before":"{cursor}"}}"#),
                None => r#"{"limit":1}"#.to_owned(),
            };
            client.call(
                "session.snapshot",
                Scope::Session(session.into()),
                from_json(
                    parse_json(&format!(
                        r#"{{"params":{{"sessionID":"{session}"}},"query":{query}}}"#
                    ))
                    .unwrap(),
                ),
            )
        };
        let projection = |value: Domain| {
            let JsonValue::Object(mut value) = to_json(value).unwrap() else {
                panic!("missing snapshot object");
            };
            let Some(JsonValue::Object(projection)) = value.remove(&LosslessString::from("data"))
            else {
                panic!("missing snapshot projection");
            };
            projection
        };
        let newest = projection(snapshot(None).await.unwrap());
        let Some(JsonValue::Object(watermark)) = newest.get(&LosslessString::from("watermark"))
        else {
            panic!("missing snapshot watermark");
        };
        assert_eq!(
            watermark.get(&LosslessString::from("seq")),
            Some(&JsonValue::Number(large as f64))
        );
        assert!(
            stringify_json(newest.get(&LosslessString::from("messages")).unwrap())
                .contains("[Shortened: this message is too large to load at once.")
        );
        let Some(JsonValue::String(before)) = newest.get(&LosslessString::from("before")) else {
            panic!("missing cursor before oversized message");
        };
        let prior = projection(snapshot(before.as_str()).await.unwrap());
        assert_eq!(
            prior.get(&LosslessString::from("watermark")),
            Some(&JsonValue::Object(watermark.clone()))
        );
        assert!(
            stringify_json(prior.get(&LosslessString::from("messages")).unwrap())
                .contains("older message")
        );

        let next = publish("evt_tracks_after_large".into(), "new message".into(), 1_002)
            .await
            .unwrap()
            .seq as u64;
        assert_eq!(next, large + 1);
        let event = live.next().await.unwrap().unwrap();
        let JsonValue::Object(event) = to_json(event).unwrap() else {
            panic!("missing live event");
        };
        assert_eq!(
            event.get(&LosslessString::from("id")),
            Some(&JsonValue::String("evt_tracks_after_large".into()))
        );
        let Some(JsonValue::Object(position)) = event.get(&LosslessString::from("durable")) else {
            panic!("missing live durable position");
        };
        assert_eq!(
            position.get(&LosslessString::from("seq")),
            Some(&JsonValue::Number(next as f64))
        );

        let mut resumed = client
            .subscribe(
                "session.log",
                Scope::Session(session.into()),
                from_json(
                    parse_json(&format!(
                        r#"{{"params":{{"sessionID":"{session}"}},"query":{{"after":{large},"follow":false}}}}"#
                    ))
                    .unwrap(),
                ),
            )
            .await
            .unwrap();
        assert_eq!(resumed.cursor(), Some(large));
        let resumed_item = resumed.next().await.unwrap().unwrap();
        assert_eq!(to_json(resumed_item).unwrap(), JsonValue::Object(event));
        assert_eq!(resumed.cursor(), Some(next));
        let synced = resumed.next().await.unwrap().unwrap();
        assert!(stringify_json(&to_json(synced).unwrap()).contains("log.synced"));
        assert_eq!(resumed.cursor(), Some(next));
        assert!(resumed.next().await.unwrap().is_none());
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("persisted large event recovery exceeded its time bound");
}

#[compio::test]
async fn session_pending_list_handlers_do_not_boot_cold_location() {
    let _serial = SERIAL.lock().await;
    insert_session("ses_cold_lists", "/cold-unloaded-location", None).await;
    let configured = services(LocalAuth::disabled(), true);
    let locations = configured.core.as_ref().unwrap().locations.clone();
    let before = locations.memory_counts();
    let server = start(configured, standard().unwrap()).await;

    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let scope = session_scope("ses_cold_lists");
    let form_scope = v5::Scope {
        target: Some(v5::scope::Target::Form("ses_cold_lists".into())),
    };

    let perms: v5::SessionPermissionListResult = success(
        client
            .call(
                "session.permission.list",
                scope.clone(),
                v5::SessionPermissionListRequest {
                    params: v5::SessionPermissionListRequestParams {
                        session_id: text("ses_cold_lists"),
                    },
                    query: None,
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert!(perms.data.items.is_empty());

    let questions: v5::SessionQuestionListResult = success(
        client
            .call(
                "session.question.list",
                scope.clone(),
                v5::SessionQuestionListRequest {
                    params: v5::SessionQuestionListRequestParams {
                        session_id: text("ses_cold_lists"),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert!(questions.data.items.is_empty());

    let guardrails: v5::SessionGuardrailRequestListResult = success(
        client
            .call(
                "session.guardrail.request.list",
                scope,
                v5::SessionGuardrailRequestListRequest {
                    params: v5::SessionGuardrailRequestListRequestParams {
                        session_id: text("ses_cold_lists"),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert!(guardrails.data.items.is_empty());

    let forms: v5::SessionFormListResult = success(
        client
            .call(
                "session.form.list",
                form_scope,
                v5::SessionFormListRequest {
                    params: v5::SessionFormListRequestParams {
                        session_id: text("ses_cold_lists"),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert!(forms.data.items.is_empty());

    assert_eq!(
        locations.memory_counts(),
        before,
        "session pending list handlers must not boot a cold Location"
    );

    drop(client);
    server.shutdown().await.unwrap();
}
