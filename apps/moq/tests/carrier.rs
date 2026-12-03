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
    Carrier, Error, Incoming, LOCAL_PATH, Listener, SUBPROTOCOL, accept_websocket, dial_websocket,
    dial_webtransport, offers_subprotocol,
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
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    let digest = pin(&listener);
    let (initiator, responder) = tokio::join!(
        timeout(WAIT, dial_webtransport(url, vec![digest], Some(TOKEN), cap)),
        async {
            let request = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            assert_eq!(request.token(), Some(TOKEN));
            request.accept(cap).await.unwrap()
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
    let (sender, accepted) = mpsc::channel(4);
    let router = Router::new()
        .route(LOCAL_PATH, get(upgrade))
        .with_state((sender, cap, select));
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

type RelayState = (mpsc::Sender<Result<Carrier, Error>>, u64, bool);

async fn upgrade(
    State((sender, cap, select)): State<RelayState>,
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
        let _ = sender.send(accept_websocket(socket, cap).await).await;
    })
}

async fn websocket_pair(cap: u64) -> (Carrier, Carrier) {
    let mut relay = relay(cap, true).await;
    let request = format!("ws://{}{LOCAL_PATH}", relay.address)
        .into_client_request()
        .unwrap();
    let (initiator, responder) = tokio::join!(
        timeout(WAIT, dial_websocket(request, cap)),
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
