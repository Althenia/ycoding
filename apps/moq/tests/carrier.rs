use axum::{
    Router,
    extract::{State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    serve::ListenerExt,
};
use prost::Message;
use std::{net::SocketAddr, time::Duration};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue};
use ycoding_moq::{
    Carrier, Error, Incoming, LOCAL_PATH, Listener, Mapping, Options, PublishDoneCode,
    PublishDoneStatus, REQUEST_ERROR_DOES_NOT_EXIST, REQUEST_ERROR_UNAUTHORIZED,
    RESET_DELIVERY_TIMEOUT, SUBPROTOCOL, TrackEvent, accept_websocket_with_options, dial_websocket,
    dial_websocket_with_options, dial_webtransport, dial_webtransport_with_options,
    offers_subprotocol,
};
use ycoding_protocol::{decode_strict, limits, v5};

const WAIT: Duration = Duration::from_secs(10);
const TOKEN: &[u8] = b"Basic eWNvZGluZzpmaXh0dXJl";

fn frame(ordinal: u64, size: usize) -> Vec<u8> {
    v5::Frame {
        revision: 5,
        connection_epoch: Some("carrier-fixture".into()),
        ledger: Some(v5::LedgerClass::Bulk as i32),
        delivery_ordinal: Some(ordinal),
        tiny_consumed_through: None,
        body: Some(v5::frame::Body::BulkPiece(v5::BulkPiece {
            transfer_id: "t1".into(),
            index: ordinal as u32,
            offset: 0,
            data: (0..size)
                .map(|index| (index as u64 + ordinal) as u8)
                .collect(),
        })),
    }
    .encode_to_vec()
}

async fn next(carrier: &mut Carrier) -> Incoming {
    timeout(WAIT, carrier.recv()).await.unwrap()
}

async fn expect_frames(carrier: &mut Carrier, ordinals: std::ops::Range<u64>, size: usize) {
    for ordinal in ordinals {
        let Incoming::Frame(bytes) = next(carrier).await else {
            panic!("expected frame {ordinal}");
        };
        assert_eq!(bytes.as_ref(), frame(ordinal, size).as_slice());
        let decoded = decode_strict::<v5::Frame>(&bytes).unwrap();
        assert_eq!(decoded.delivery_ordinal, Some(ordinal));
    }
}

async fn webtransport_pair(cap: u64) -> (Carrier, Carrier) {
    webtransport_pair_with_options(Options::new(cap), Options::new(cap)).await
}

async fn webtransport_pair_with_options(
    initiator_options: Options,
    responder_options: Options,
) -> (Carrier, Carrier) {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    let digest = pin(&listener);
    let (initiator, responder) = tokio::join!(
        timeout(
            WAIT,
            dial_webtransport_with_options(url, vec![digest], Some(TOKEN), initiator_options)
        ),
        async {
            let request = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            assert_eq!(request.token(), Some(TOKEN));
            request
                .accept_with_options(responder_options)
                .await
                .unwrap()
        }
    );
    (initiator.unwrap().unwrap(), responder)
}

fn pin(listener: &Listener) -> [u8; 32] {
    let [digest] = listener.certificate_sha256() else {
        panic!("one served certificate");
    };
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    std::array::from_fn(|index| u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).unwrap())
}

struct Relay {
    address: SocketAddr,
    accepted: mpsc::Receiver<Result<Carrier, Error>>,
}

async fn relay(cap: u64, select: bool) -> Relay {
    relay_with_options(Options::new(cap), select).await
}

async fn relay_with_options(options: Options, select: bool) -> Relay {
    let (sender, accepted) = mpsc::channel(4);
    let router = Router::new()
        .route(LOCAL_PATH, get(upgrade))
        .with_state((sender, options, select));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener.tap_io(|socket| socket.set_nodelay(true).unwrap()),
            router,
        )
        .await
        .unwrap()
    });
    Relay { address, accepted }
}

type RelayState = (mpsc::Sender<Result<Carrier, Error>>, Options, bool);

async fn upgrade(
    State((sender, options, select)): State<RelayState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !offers_subprotocol(&headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let upgrade = if select {
        upgrade.protocols([SUBPROTOCOL])
    } else {
        upgrade
    };
    upgrade.on_upgrade(move |socket| async move {
        let _ = sender
            .send(accept_websocket_with_options(socket, options).await)
            .await;
    })
}

async fn websocket_pair(cap: u64) -> (Carrier, Carrier) {
    websocket_pair_with_options(Options::new(cap), Options::new(cap)).await
}

async fn websocket_pair_with_options(
    initiator_options: Options,
    responder_options: Options,
) -> (Carrier, Carrier) {
    let mut relay = relay_with_options(responder_options, true).await;
    let request = format!("ws://{}{LOCAL_PATH}", relay.address)
        .into_client_request()
        .unwrap();
    let (initiator, responder) = tokio::join!(
        timeout(
            WAIT,
            dial_websocket_with_options(request, initiator_options)
        ),
        timeout(WAIT, relay.accepted.recv())
    );
    (
        initiator.unwrap().unwrap(),
        responder.unwrap().unwrap().unwrap(),
    )
}

#[tokio::test]
async fn webtransport_carries_v5_frames_in_order_both_ways() {
    let (mut initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    for ordinal in 0..32 {
        assert!(initiator.send(frame(ordinal, 1_000 + ordinal as usize * 997)));
        assert!(responder.send(frame(ordinal, 2_000 + ordinal as usize * 1_499)));
    }
    for ordinal in 0..32 {
        let Incoming::Frame(bytes) = next(&mut responder).await else {
            panic!("expected initiator frame {ordinal}");
        };
        assert_eq!(
            bytes.as_ref(),
            frame(ordinal, 1_000 + ordinal as usize * 997)
        );
        let Incoming::Frame(bytes) = next(&mut initiator).await else {
            panic!("expected responder frame {ordinal}");
        };
        assert_eq!(
            bytes.as_ref(),
            frame(ordinal, 2_000 + ordinal as usize * 1_499)
        );
    }
    initiator.close(1000, "done").await;
    assert_eq!(
        next(&mut responder).await,
        Incoming::Closed {
            code: Some(1000),
            reason: "done".into()
        }
    );
}

#[tokio::test]
async fn responder_frames_queued_before_the_peer_subscribes_arrive_in_order() {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    let digest = pin(&listener);
    let dial = tokio::spawn(dial_webtransport(url, vec![digest], Some(TOKEN), 1 << 20));
    let request = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let responder = request.accept(1 << 20).await.unwrap();
    for ordinal in 0..8 {
        assert!(responder.send(frame(ordinal, 64)));
    }
    let mut initiator = timeout(WAIT, dial).await.unwrap().unwrap().unwrap();
    expect_frames(&mut initiator, 0..8, 64).await;
}

#[tokio::test]
async fn qmux_frames_span_records_and_keep_order() {
    let (mut initiator, mut responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    let size = 40_000;
    for ordinal in 0..12 {
        assert!(initiator.send(frame(ordinal, size)));
        assert!(responder.send(frame(ordinal, size / 3)));
    }
    expect_frames(&mut responder, 0..12, size).await;
    expect_frames(&mut initiator, 0..12, size / 3).await;
    responder.close(4409, "conflict").await;
    assert_eq!(
        next(&mut initiator).await,
        Incoming::Closed {
            code: Some(4409),
            reason: "conflict".into()
        }
    );
}

#[tokio::test]
async fn oversize_objects_are_reported_from_the_length_prefix() {
    let (initiator, mut responder) = websocket_pair(1_024).await;
    assert!(initiator.send(frame(0, 100)));
    assert!(initiator.send(frame(1, 4 << 20)));
    expect_frames(&mut responder, 0..1, 100).await;
    assert_eq!(
        next(&mut responder).await,
        Incoming::Oversized(frame(1, 4 << 20).len() as u64)
    );
}

#[tokio::test]
async fn webtransport_close_codes_map_to_application_errors() {
    let (mut initiator, responder) = webtransport_pair(1 << 20).await;
    responder.close(1012, "restarting").await;
    assert_eq!(
        next(&mut initiator).await,
        Incoming::Closed {
            code: Some(1012),
            reason: "restarting".into()
        }
    );
}

#[tokio::test]
async fn missing_or_foreign_tokens_close_with_4401() {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    for token in [None, Some(&b"Basic d3Jvbmc6dG9rZW4="[..])] {
        let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
            .parse()
            .unwrap();
        let dial = tokio::spawn({
            let digest = pin(&listener);
            let token = token.map(<[u8]>::to_vec);
            async move { dial_webtransport(url, vec![digest], token.as_deref(), 1 << 20).await }
        });
        let request = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
        assert_eq!(request.token(), token);
        assert_ne!(request.token(), Some(TOKEN));
        request.reject(4401, "unauthorized");
        assert_eq!(
            timeout(WAIT, dial).await.unwrap().unwrap().err(),
            Some(Error::Closed(Some(4401)))
        );
    }
}

#[tokio::test]
async fn webtransport_refuses_a_foreign_certificate_or_path() {
    let listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let url: url::Url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    assert!(matches!(
        timeout(
            WAIT,
            dial_webtransport(url.clone(), vec![[7; 32]], Some(TOKEN), 1 << 20)
        )
        .await
        .unwrap(),
        Err(Error::Transport(_))
    ));
    let mut other = url;
    other.set_path("/moq/v5/agent");
    assert!(
        timeout(
            WAIT,
            dial_webtransport(other, vec![pin(&listener)], Some(TOKEN), 1 << 20)
        )
        .await
        .unwrap()
        .is_err()
    );
}

#[tokio::test]
async fn qmux_upgrades_require_the_exact_subprotocol() {
    let relay = relay(1 << 20, true).await;
    for offered in ["qmux-01.moqt-15", "qmux-01.moqt-16, qmux-01", "qmux-01"] {
        let mut request = format!("ws://{}{LOCAL_PATH}", relay.address)
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "sec-websocket-protocol",
            HeaderValue::from_str(offered).unwrap(),
        );
        assert!(matches!(
            tokio_tungstenite::connect_async(request).await,
            Err(tokio_tungstenite::tungstenite::Error::Http(response))
                if response.status() == StatusCode::BAD_REQUEST
        ));
    }

    let unselected = relay_without_selection().await;
    let request = format!("ws://{unselected}{LOCAL_PATH}")
        .into_client_request()
        .unwrap();
    assert_eq!(
        timeout(WAIT, dial_websocket(request, 1 << 20))
            .await
            .unwrap()
            .err(),
        Some(Error::Subprotocol)
    );
}

async fn relay_without_selection() -> SocketAddr {
    relay(1 << 20, false).await.address
}

#[tokio::test]
async fn long_lived_sessions_carry_more_than_one_moq_net_group_of_objects() {
    let (initiator, mut responder) = webtransport_pair(1 << 20).await;
    let count = 12_000u64;
    let sender = tokio::spawn(async move {
        for ordinal in 0..count {
            assert!(initiator.send(frame(ordinal, 900)));
        }
        initiator
    });
    for ordinal in 0..count {
        let Incoming::Frame(bytes) = next(&mut responder).await else {
            panic!("expected frame {ordinal}");
        };
        assert_eq!(
            decode_strict::<v5::Frame>(&bytes).unwrap().delivery_ordinal,
            Some(ordinal)
        );
    }
    let initiator = sender.await.unwrap();
    assert!(responder.send(frame(0, 10)));
    drop(initiator);
}

#[path = "carrier/latency.rs"]
mod latency;

#[tokio::test]
async fn stalled_bulk_consumer_can_send_control_after_a_cancelled_receive() {
    let (mut sender, mut slow) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    tokio::select! {
        biased;
        incoming = sender.recv() => panic!("unexpected pre-transfer message: {incoming:?}"),
        _ = std::future::ready(()) => {}
    }
    for ordinal in 0..128 {
        assert!(sender.send(frame(ordinal, 40_000)));
    }
    // The far end withholds reads until its control message crosses in the other direction.
    let ping = v5::Frame {
        revision: 5,
        connection_epoch: Some("carrier-fixture".into()),
        ledger: Some(v5::LedgerClass::Tiny as i32),
        delivery_ordinal: Some(1),
        body: Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Ping(v5::Ping { id: 1 })),
        })),
        ..Default::default()
    };
    assert!(slow.send(ping.encode_to_vec()));
    let Incoming::Frame(bytes) = next(&mut sender).await else {
        panic!("missing control")
    };
    assert_eq!(decode_strict::<v5::Frame>(&bytes).unwrap(), ping);
    expect_frames(&mut slow, 0..128, 40_000).await;
}

async fn next_track_event(rx: &mut ycoding_moq::TrackReceiver) -> TrackEvent {
    timeout(WAIT, rx.recv()).await.unwrap().unwrap()
}

async fn assert_negotiated_pair(mut initiator: Carrier, mut responder: Carrier, expected: Mapping) {
    assert_eq!(initiator.mapping(), expected);
    assert_eq!(responder.mapping(), expected);
    if expected == Mapping::Legacy {
        assert_eq!(
            initiator.subscribe_track("index").err(),
            Some(Error::Protocol)
        );
        assert_eq!(
            responder.subscribe_track("bulk/t1").err(),
            Some(Error::Protocol)
        );
    }
    assert!(initiator.send(frame(1, 128)));
    assert!(responder.send(frame(2, 128)));
    expect_frames(&mut responder, 1..2, 128).await;
    expect_frames(&mut initiator, 2..3, 128).await;
    initiator.close(1000, "done").await;
    assert_eq!(
        next(&mut responder).await,
        Incoming::Closed {
            code: Some(1000),
            reason: "done".into(),
        }
    );
}

#[tokio::test]
async fn namespace_negotiation_matrix_works_over_webtransport_and_qmux() {
    let cap = limits::SERVER_FRAME_BYTES;
    for (init_tracks, resp_tracks, expected) in [
        (true, true, Mapping::Tracks),
        (true, false, Mapping::Legacy),
        (false, true, Mapping::Legacy),
        (false, false, Mapping::Legacy),
    ] {
        let init_opt = Options {
            cap,
            allow_tracks: init_tracks,
        };
        let resp_opt = Options {
            cap,
            allow_tracks: resp_tracks,
        };
        let (initiator, responder) = webtransport_pair_with_options(init_opt, resp_opt).await;
        assert_negotiated_pair(initiator, responder, expected).await;

        let (initiator, responder) = websocket_pair_with_options(init_opt, resp_opt).await;
        assert_negotiated_pair(initiator, responder, expected).await;
    }
}

async fn exercise_multi_track_priorities(mut initiator: Carrier, mut responder: Carrier) {
    assert_eq!(initiator.mapping(), Mapping::Tracks);
    assert_eq!(responder.mapping(), Mapping::Tracks);
    let mut resp_requests = responder.take_track_requests().unwrap();
    let mut init_requests = initiator.take_track_requests().unwrap();

    let mut index_rx = initiator.subscribe_track("index").unwrap();
    let mut live_rx = initiator.subscribe_track("session/ses-1/live").unwrap();
    let mut log_rx = initiator
        .subscribe_track("session/ses-1/log/sub-1")
        .unwrap();
    let mut bulk_down_rx = initiator.subscribe_track("bulk/tx-down").unwrap();
    let mut denied_rx = initiator.subscribe_track("session/secret/live").unwrap();
    let mut bulk_up_rx = responder.subscribe_track("bulk/tx-up").unwrap();

    let mut index_pub = None;
    let mut live_pub = None;
    let mut log_pub = None;
    let mut bulk_down_pub = None;
    for _ in 0..5 {
        let req = timeout(WAIT, resp_requests.recv()).await.unwrap().unwrap();
        match req.track() {
            "index" => index_pub = Some(req.accept(1)),
            "session/ses-1/live" => live_pub = Some(req.accept(1)),
            "session/ses-1/log/sub-1" => log_pub = Some(req.accept(1)),
            "bulk/tx-down" => bulk_down_pub = Some(req.accept(3)),
            "session/secret/live" => req.reject(REQUEST_ERROR_UNAUTHORIZED, "forbidden"),
            other => panic!("unexpected track request {other}"),
        }
    }
    let up_req = timeout(WAIT, init_requests.recv()).await.unwrap().unwrap();
    assert_eq!(up_req.track(), "bulk/tx-up");
    let bulk_up_pub = up_req.accept(3);

    assert_eq!(
        next_track_event(&mut denied_rx).await,
        TrackEvent::Rejected {
            code: REQUEST_ERROR_UNAUTHORIZED,
            reason: "forbidden".into(),
        }
    );

    let index_pub = index_pub.unwrap();
    let live_pub = live_pub.unwrap();
    let log_pub = log_pub.unwrap();
    let bulk_down_pub = bulk_down_pub.unwrap();

    let delta = live_pub.open_subgroup(2).unwrap();
    assert_eq!(delta.id(), 1);
    assert!(initiator.send(frame(0, 64)));
    assert!(responder.send(frame(1, 64)));
    assert!(index_pub.send(frame(10, 48)));
    assert!(live_pub.send(frame(20, 96)));
    assert!(delta.send(frame(21, 32)));
    assert!(delta.send(frame(22, 32)));
    delta.finish();
    assert!(log_pub.send(frame(30, 128)));
    assert!(bulk_down_pub.send(frame(40, 2048)));
    assert!(bulk_up_pub.send(frame(50, 2048)));

    expect_frames(&mut responder, 0..1, 64).await;
    expect_frames(&mut initiator, 1..2, 64).await;

    assert_eq!(
        next_track_event(&mut index_rx).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(10, 48).into(),
        }
    );
    assert_eq!(
        next_track_event(&mut log_rx).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(30, 128).into(),
        }
    );
    assert_eq!(
        next_track_event(&mut bulk_down_rx).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(40, 2048).into(),
        }
    );
    assert_eq!(
        next_track_event(&mut bulk_up_rx).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(50, 2048).into(),
        }
    );

    let mut saw_durable = false;
    let mut saw_deltas = Vec::new();
    let mut saw_delta_end = false;
    while !saw_durable || !saw_delta_end {
        match next_track_event(&mut live_rx).await {
            TrackEvent::Frame {
                subgroup: 0,
                payload,
            } => {
                assert_eq!(payload.as_ref(), frame(20, 96).as_slice());
                saw_durable = true;
            }
            TrackEvent::Frame {
                subgroup: 1,
                payload,
            } => saw_deltas.push(payload),
            TrackEvent::SubgroupEnded { subgroup: 1 } => saw_delta_end = true,
            other => panic!("unexpected live event: {other:?}"),
        }
    }
    assert_eq!(saw_deltas, vec![frame(21, 32), frame(22, 32)]);

    bulk_down_pub.end(PublishDoneCode::TrackEnded, "complete");
    let mut saw_done = false;
    while !saw_done {
        match next_track_event(&mut bulk_down_rx).await {
            TrackEvent::SubgroupEnded { subgroup: 0 } => {}
            TrackEvent::Done { code, reason } => {
                assert_eq!(code, PublishDoneStatus::Known(PublishDoneCode::TrackEnded));
                assert_eq!(reason, "complete");
                saw_done = true;
            }
            other => panic!("unexpected bulk_down event: {other:?}"),
        }
    }

    index_rx.unsubscribe();
    timeout(WAIT, index_pub.closed()).await.unwrap();
    assert!(index_pub.is_closed());
    assert!(!index_pub.send(frame(99, 16)));
}

#[tokio::test]
async fn multi_track_delivery_with_priorities_works_over_webtransport_and_qmux() {
    let (initiator, responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_multi_track_priorities(initiator, responder).await;

    let (initiator, responder) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_multi_track_priorities(initiator, responder).await;
}

async fn exercise_delta_reset_isolation(mut initiator: Carrier, mut responder: Carrier) {
    let mut requests = responder.take_track_requests().unwrap();
    let mut live_rx = initiator.subscribe_track("session/ses-1/live").unwrap();
    let mut sibling_rx = initiator.subscribe_track("session/ses-2/live").unwrap();

    let mut live_pub = None;
    let mut sibling_pub = None;
    for _ in 0..2 {
        let req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        match req.track() {
            "session/ses-1/live" => live_pub = Some(req.accept(1)),
            "session/ses-2/live" => sibling_pub = Some(req.accept(1)),
            other => panic!("unexpected track {other}"),
        }
    }
    let live_pub = live_pub.unwrap();
    let sibling_pub = sibling_pub.unwrap();

    let delta1 = live_pub.open_subgroup(2).unwrap();
    assert_eq!(delta1.id(), 1);
    assert!(delta1.send(frame(1, 64)));
    assert_eq!(
        next_track_event(&mut live_rx).await,
        TrackEvent::Frame {
            subgroup: 1,
            payload: frame(1, 64).into(),
        }
    );

    delta1.reset_timeout();
    assert_eq!(
        next_track_event(&mut live_rx).await,
        TrackEvent::SubgroupReset {
            subgroup: 1,
            code: RESET_DELIVERY_TIMEOUT,
        }
    );

    assert!(live_pub.send(frame(2, 128)));
    let delta2 = live_pub.open_subgroup(2).unwrap();
    assert_eq!(delta2.id(), 2);
    assert!(delta2.send(frame(3, 64)));
    delta2.finish();
    assert!(sibling_pub.send(frame(4, 128)));
    assert!(responder.send(frame(5, 64)));

    let mut saw_durable = false;
    let mut saw_delta2 = false;
    let mut saw_delta2_end = false;
    while !saw_durable || !saw_delta2 || !saw_delta2_end {
        match next_track_event(&mut live_rx).await {
            TrackEvent::Frame {
                subgroup: 0,
                payload,
            } => {
                assert_eq!(payload.as_ref(), frame(2, 128).as_slice());
                saw_durable = true;
            }
            TrackEvent::Frame {
                subgroup: 2,
                payload,
            } => {
                assert_eq!(payload.as_ref(), frame(3, 64).as_slice());
                saw_delta2 = true;
            }
            TrackEvent::SubgroupEnded { subgroup: 2 } => saw_delta2_end = true,
            other => panic!("unexpected event after delta reset: {other:?}"),
        }
    }
    assert_eq!(
        next_track_event(&mut sibling_rx).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(4, 128).into(),
        }
    );
    expect_frames(&mut initiator, 5..6, 64).await;
}

#[tokio::test]
async fn delta_subgroup_reset_delivery_timeout_preserves_durable_and_sibling_tracks() {
    let (initiator, responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_delta_reset_isolation(initiator, responder).await;

    let (initiator, responder) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_delta_reset_isolation(initiator, responder).await;
}

async fn exercise_repeated_publish_done_and_sliding_max_request_id(
    mut initiator: Carrier,
    mut responder: Carrier,
) {
    let mut requests = responder.take_track_requests().unwrap();
    let mut stable_rx = initiator.subscribe_track("session/stable/live").unwrap();
    let stable_req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    assert_eq!(stable_req.track(), "session/stable/live");
    let stable_pub = stable_req.accept(1);

    let codes = [
        (PublishDoneCode::InternalError, "encode failed"),
        (PublishDoneCode::Unauthorized, "revoked"),
        (PublishDoneCode::TrackEnded, "archived"),
        (PublishDoneCode::TooFarBehind, "slow"),
        (PublishDoneCode::GoingAway, "draining"),
    ];

    let cycles = 80usize;
    for cycle in 0..cycles {
        if cycle % 10 == 0 {
            let ordinal = cycle as u64;
            assert!(stable_pub.send(frame(ordinal, 64)));
            assert_eq!(
                next_track_event(&mut stable_rx).await,
                TrackEvent::Frame {
                    subgroup: 0,
                    payload: frame(ordinal, 64).into(),
                }
            );
        }

        let track_name = format!("session/flaky-{cycle}/live");
        let mut rx = initiator.subscribe_track(&track_name).unwrap();
        let req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        assert_eq!(req.track(), track_name);
        if cycle % 16 == 15 {
            req.reject(REQUEST_ERROR_DOES_NOT_EXIST, "missing");
            assert_eq!(
                next_track_event(&mut rx).await,
                TrackEvent::Rejected {
                    code: REQUEST_ERROR_DOES_NOT_EXIST,
                    reason: "missing".into(),
                }
            );
            continue;
        }
        let publisher = req.accept(1);
        let (code, reason) = codes[cycle % codes.len()];
        if code == PublishDoneCode::TrackEnded {
            assert!(publisher.send(frame(cycle as u64, 32)));
        }
        publisher.end(code, reason);

        let mut saw_frame = code != PublishDoneCode::TrackEnded;
        loop {
            match next_track_event(&mut rx).await {
                TrackEvent::Frame {
                    subgroup: 0,
                    payload,
                } => {
                    assert_eq!(payload.as_ref(), frame(cycle as u64, 32).as_slice());
                    saw_frame = true;
                }
                TrackEvent::SubgroupEnded { subgroup: 0 } => {}
                TrackEvent::Done {
                    code: got,
                    reason: got_reason,
                } => {
                    assert!(saw_frame, "cycle {cycle} missed frame before TrackEnded");
                    assert_eq!(got, PublishDoneStatus::Known(code));
                    assert_eq!(got_reason, reason);
                    break;
                }
                other => panic!("cycle {cycle} unexpected event: {other:?}"),
            }
        }
    }

    assert!(stable_pub.send(frame(999, 64)));
    assert_eq!(
        next_track_event(&mut stable_rx).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(999, 64).into(),
        }
    );
    assert!(responder.send(frame(1000, 64)));
    expect_frames(&mut initiator, 1000..1001, 64).await;
}

#[tokio::test]
async fn repeated_publish_done_exceeds_initial_request_window_while_sibling_delivers() {
    let (initiator, responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_repeated_publish_done_and_sliding_max_request_id(initiator, responder).await;

    let (initiator, responder) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_repeated_publish_done_and_sliding_max_request_id(initiator, responder).await;
}

#[tokio::test]
async fn webtransport_stalled_delta_reader_does_not_block_durable_or_sibling_tracks() {
    let (mut initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let mut requests = responder.take_track_requests().unwrap();

    let mut noisy_rx = initiator.subscribe_track("session/noisy/live").unwrap();
    let mut quiet_rx = initiator.subscribe_track("session/quiet/live").unwrap();

    let mut noisy_pub = None;
    let mut quiet_pub = None;
    for _ in 0..2 {
        let req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        match req.track() {
            "session/noisy/live" => noisy_pub = Some(req.accept(1)),
            "session/quiet/live" => quiet_pub = Some(req.accept(1)),
            other => panic!("unexpected track {other}"),
        }
    }
    let noisy_pub = noisy_pub.unwrap();
    let quiet_pub = quiet_pub.unwrap();

    let noisy_delta = noisy_pub.open_subgroup(2).unwrap();
    let mut backpressured = false;
    for ordinal in 0..256u64 {
        if !noisy_delta.send(frame(ordinal, 8_192)) {
            backpressured = true;
            break;
        }
    }
    assert!(
        backpressured,
        "expected bounded delta subgroup publisher queue to signal backpressure"
    );

    for ordinal in 0..20u64 {
        assert!(quiet_pub.send(frame(ordinal, 256)));
    }
    for ordinal in 0..5u64 {
        assert!(responder.send(frame(ordinal, 128)));
    }

    for ordinal in 0..20u64 {
        assert_eq!(
            next_track_event(&mut quiet_rx).await,
            TrackEvent::Frame {
                subgroup: 0,
                payload: frame(ordinal, 256).into(),
            }
        );
    }
    expect_frames(&mut initiator, 0..5, 128).await;

    for ordinal in 0..5u64 {
        assert!(noisy_pub.send(frame(ordinal, 256)));
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    for ordinal in 0..5u64 {
        assert_eq!(
            next_track_event(&mut noisy_rx).await,
            TrackEvent::Frame {
                subgroup: 0,
                payload: frame(ordinal, 256).into(),
            }
        );
    }

    noisy_delta.reset_timeout();
}

#[tokio::test]
async fn dynamic_oversize_stays_isolated_while_control_oversize_ends_session() {
    let cap = 1_024;
    let (mut initiator, mut responder) = webtransport_pair(cap).await;
    let mut requests = responder.take_track_requests().unwrap();

    let mut track_a = initiator.subscribe_track("session/a/live").unwrap();
    let mut track_b = initiator.subscribe_track("session/b/live").unwrap();
    let mut pub_a = None;
    let mut pub_b = None;
    for _ in 0..2 {
        let req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        match req.track() {
            "session/a/live" => pub_a = Some(req.accept(1)),
            "session/b/live" => pub_b = Some(req.accept(1)),
            other => panic!("unexpected track {other}"),
        }
    }
    let pub_a = pub_a.unwrap();
    let pub_b = pub_b.unwrap();

    let big = frame(1, 4_096);
    assert!(pub_a.send(big.clone()));
    assert_eq!(
        next_track_event(&mut track_a).await,
        TrackEvent::Oversized {
            subgroup: 0,
            length: big.len() as u64,
        }
    );

    assert!(pub_b.send(frame(2, 128)));
    assert_eq!(
        next_track_event(&mut track_b).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(2, 128).into(),
        }
    );

    let big_control = frame(3, 4_096);
    assert!(responder.send(big_control.clone()));
    assert_eq!(
        next(&mut initiator).await,
        Incoming::Oversized(big_control.len() as u64)
    );
}

#[tokio::test]
async fn slow_track_ended_replay_is_not_truncated_by_drain_timer() {
    let (initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let mut requests = responder.take_track_requests().unwrap();

    let mut log_rx = initiator
        .subscribe_track("session/ses-log/log/sub-1")
        .unwrap();
    let log_req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    assert_eq!(log_req.track(), "session/ses-log/log/sub-1");
    let log_pub = log_req.accept(1);

    const TOTAL: u64 = 16;
    for ordinal in 0..TOTAL {
        assert!(log_pub.send(frame(ordinal, 128)));
    }
    log_pub.end(PublishDoneCode::TrackEnded, "log complete");

    for ordinal in 0..TOTAL {
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            next_track_event(&mut log_rx).await,
            TrackEvent::Frame {
                subgroup: 0,
                payload: frame(ordinal, 128).into(),
            }
        );
    }
    assert_eq!(
        next_track_event(&mut log_rx).await,
        TrackEvent::Done {
            code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
            reason: "log complete".into(),
        }
    );
}

#[tokio::test]
async fn track_ended_drains_finishing_delta_subgroup_without_reset() {
    let (initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let mut requests = responder.take_track_requests().unwrap();

    let mut live_rx = initiator.subscribe_track("session/ses-drain/live").unwrap();
    let live_req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    let live_pub = live_req.accept(1);

    let delta = live_pub.open_subgroup(2).unwrap();
    assert!(live_pub.send(frame(1, 128)));
    assert!(delta.send(frame(2, 64)));
    assert!(delta.send(frame(3, 64)));
    delta.finish();
    live_pub.end(PublishDoneCode::TrackEnded, "archived");

    let mut saw_durable = false;
    let mut saw_deltas = Vec::new();
    let mut saw_delta_ended = false;
    loop {
        match next_track_event(&mut live_rx).await {
            TrackEvent::Frame {
                subgroup: 0,
                payload,
            } => {
                assert_eq!(payload.as_ref(), frame(1, 128).as_slice());
                saw_durable = true;
            }
            TrackEvent::Frame {
                subgroup: 1,
                payload,
            } => saw_deltas.push(payload),
            TrackEvent::SubgroupEnded { subgroup: 1 } => saw_delta_ended = true,
            TrackEvent::SubgroupReset { subgroup, code } => {
                panic!("delta subgroup {subgroup} was reset with {code} instead of draining")
            }
            TrackEvent::Done { code, reason } => {
                assert_eq!(code, PublishDoneStatus::Known(PublishDoneCode::TrackEnded));
                assert_eq!(reason, "archived");
                break;
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(saw_durable);
    assert!(saw_delta_ended);
    assert_eq!(saw_deltas, vec![frame(2, 64), frame(3, 64)]);
}
