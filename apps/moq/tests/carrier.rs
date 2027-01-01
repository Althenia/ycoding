use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use bytes::{Buf, Bytes};
use compio::{
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use compio_ws::tungstenite::{client::IntoClientRequest, http::HeaderValue};
use cyper_axum::ws::WebSocketUpgrade;
use futures_util::{FutureExt, future::join, pin_mut, select_biased};
use prost::Message;
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};
use url::Url;
use ycoding_moq::{
    ALPN, Carrier, Error, Incoming, LOCAL_PATH, Listener, Mapping, Options, PublishDoneCode,
    PublishDoneStatus, REQUEST_ERROR_DOES_NOT_EXIST, REQUEST_ERROR_UNAUTHORIZED,
    RESET_DELIVERY_TIMEOUT, SUBPROTOCOL, TrackEvent, accept_websocket_with_options,
    compio_qmux::{accept_qmux, dial_qmux},
    compio_webtransport::{WtError, WtListener, dial_session},
    dial_websocket, dial_websocket_with_options, dial_webtransport, dial_webtransport_with_options,
    offers_subprotocol,
    transport::{TransportError, TransportRecvStream, TransportSendStream, TransportSession},
};
use ycoding_protocol::{decode_strict, limits, v5};

struct NoDelayListener(TcpListener);

impl cyper_axum::Listener for NoDelayListener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (stream, addr) = <TcpListener as cyper_axum::Listener>::accept(&mut self.0).await;
        let _ = stream.set_nodelay(true);
        (stream, addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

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
    let (initiator, responder) = join(
        timeout(
            WAIT,
            dial_webtransport_with_options(url, vec![digest], Some(TOKEN), initiator_options),
        ),
        async {
            let request = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            assert_eq!(request.token(), Some(TOKEN));
            request
                .accept_with_options(responder_options)
                .await
                .unwrap()
        },
    )
    .await;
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
    accepted: async_channel::Receiver<Result<Carrier, Error>>,
}

async fn relay(cap: u64, select: bool) -> Relay {
    relay_with_options(Options::new(cap), select).await
}

async fn relay_with_options(options: Options, select: bool) -> Relay {
    let (sender, accepted) = async_channel::bounded(4);
    let router = Router::new()
        .route(LOCAL_PATH, get(upgrade))
        .with_state((sender, options, select));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    compio::runtime::spawn(async move {
        cyper_axum::serve(NoDelayListener(listener), router)
            .await
            .unwrap()
    })
    .detach();
    Relay { address, accepted }
}

type RelayState = (async_channel::Sender<Result<Carrier, Error>>, Options, bool);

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
    let relay = relay_with_options(responder_options, true).await;
    let request = format!("ws://{}{LOCAL_PATH}", relay.address)
        .into_client_request()
        .unwrap();
    let (initiator, responder) = join(
        timeout(
            WAIT,
            dial_websocket_with_options(request, initiator_options),
        ),
        timeout(WAIT, relay.accepted.recv()),
    )
    .await;
    (
        initiator.unwrap().unwrap(),
        responder.unwrap().unwrap().unwrap(),
    )
}

#[compio::test]
async fn qmux_unread_streams_leave_control_and_late_stream_credit() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}{LOCAL_PATH}", listener.local_addr().unwrap());
    let (sender, receiver) = join(dial_qmux(&url, &[]), async {
        let (socket, _) = listener.accept().await.unwrap();
        accept_qmux(socket).await
    })
    .await;
    let sender = sender.unwrap();
    let receiver = receiver.unwrap();
    let mut control = sender.open_uni().await.unwrap();
    control.set_priority(255);
    control.write_all(b"ready").await.unwrap();
    let mut live = receiver.accept_uni().await.unwrap();
    assert_eq!(live.read_chunk(5).await.unwrap().unwrap(), &b"ready"[..]);
    let mut held = Vec::new();
    let payload = Bytes::from(vec![0x41; 4 * 1024 * 1024]);
    for _ in 0..2 {
        let mut stream = sender.open_uni().await.unwrap();
        stream.set_priority(254);
        assert!(
            timeout(
                Duration::from_millis(250),
                stream.write_chunk(payload.clone())
            )
            .await
            .is_err()
        );
        held.push((
            stream,
            timeout(WAIT, receiver.accept_uni()).await.unwrap().unwrap(),
        ));
    }
    timeout(Duration::from_secs(1), async {
        control.write_all(b"ping").await.unwrap();
        assert_eq!(live.read_chunk(4).await.unwrap().unwrap(), &b"ping"[..]);
        let mut sibling = sender.open_uni().await.unwrap();
        sibling.write_all(b"late").await.unwrap();
        let mut rx = receiver.accept_uni().await.unwrap();
        assert_eq!(rx.read_chunk(4).await.unwrap().unwrap(), &b"late"[..]);
    })
    .await
    .expect("two unread streams consumed the entire QMux connection grant");
    drop(held);
}

#[compio::test]
async fn qmux_dropping_the_control_stream_never_stops_the_peer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}{LOCAL_PATH}", listener.local_addr().unwrap());
    let (client, server) = join(dial_qmux(&url, &[]), async {
        let (socket, _) = listener.accept().await.unwrap();
        accept_qmux(socket).await
    })
    .await;
    let client = client.unwrap();
    let server = server.unwrap();
    let mut pairs = Vec::new();
    for _ in 0..2 {
        let (mut send, receive) = client.open_bi().await.unwrap();
        send.write_all(b"open").await.unwrap();
        let (peer_send, peer_receive) = timeout(WAIT, server.accept_bi()).await.unwrap().unwrap();
        pairs.push((send, receive, peer_send, peer_receive));
    }
    let (_sibling_send, sibling_receive, mut sibling_peer, _sibling_peer_receive) =
        pairs.pop().unwrap();
    let (_control_send, control_receive, mut control_peer, _control_peer_receive) =
        pairs.pop().unwrap();
    drop(control_receive);
    drop(sibling_receive);
    assert!(
        timeout(WAIT, sibling_peer.closed()).await.unwrap().is_err(),
        "a dropped data stream stops its sender"
    );
    assert!(
        timeout(Duration::from_millis(250), control_peer.closed())
            .await
            .is_err(),
        "the peer received STOP_SENDING for control stream 0"
    );
}

#[compio::test]
async fn qmux_returns_credit_when_finished_streams_are_dropped_unread() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}{LOCAL_PATH}", listener.local_addr().unwrap());
    timeout(WAIT, async {
        let (sender, receiver) = join(dial_qmux(&url, &[]), async {
            let (socket, _) = listener.accept().await.unwrap();
            accept_qmux(socket).await
        })
        .await;
        let sender = sender.unwrap();
        let receiver = receiver.unwrap();

        let mut sibling = sender.open_uni().await.unwrap();
        sibling.write_all(b"before").await.unwrap();
        let mut live = receiver.accept_uni().await.unwrap();
        assert_eq!(live.read_chunk(6).await.unwrap().unwrap(), &b"before"[..]);

        let payload = Bytes::from(vec![0x5a; 256 * 1024]);
        for _ in 0..16 {
            let mut send = sender.open_uni().await.unwrap();
            send.write_chunk(payload.clone()).await.unwrap();
            send.finish().unwrap();
            let mut receive = receiver.accept_uni().await.unwrap();
            receive.closed().await.unwrap();
        }

        sibling.write_all(b"after").await.unwrap();
        sibling.finish().unwrap();
        let mut tail = Vec::new();
        while let Some(chunk) = live.read_chunk(5).await.unwrap() {
            tail.extend_from_slice(&chunk);
        }
        assert_eq!(tail, b"after");
    })
    .await
    .expect("a sibling stream must progress after finished streams are discarded");
}

#[compio::test]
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

#[compio::test]
async fn responder_frames_queued_before_the_peer_subscribes_arrive_in_order() {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    let digest = pin(&listener);
    let dial = compio::runtime::spawn(dial_webtransport(url, vec![digest], Some(TOKEN), 1 << 20));
    let request = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let responder = request.accept(1 << 20).await.unwrap();
    for ordinal in 0..8 {
        assert!(responder.send(frame(ordinal, 64)));
    }
    let mut initiator = timeout(WAIT, dial).await.unwrap().unwrap().unwrap();
    expect_frames(&mut initiator, 0..8, 64).await;
}

async fn arrivals(
    carrier: &mut Carrier,
    ordinals: std::ops::Range<u64>,
    size: usize,
) -> Vec<Instant> {
    let mut seen = Vec::new();
    for ordinal in ordinals {
        expect_frames(carrier, ordinal..ordinal + 1, size).await;
        seen.push(Instant::now());
    }
    seen
}

#[compio::test]
async fn qmux_spaced_sender_sends_a_burst_in_few_messages_and_the_first_at_once() {
    let (initiator, mut responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    compio::time::sleep(Duration::from_millis(100)).await;
    initiator.set_record_interval(Duration::from_millis(200));
    let started = Instant::now();
    let (_, seen) = join(
        async {
            for ordinal in 0..20 {
                assert!(initiator.send(frame(ordinal, 64)));
                compio::time::sleep(Duration::from_millis(30)).await;
            }
        },
        arrivals(&mut responder, 0..20, 64),
    )
    .await;
    assert!(seen[0] - started < Duration::from_millis(150));
    let messages = 1 + seen
        .windows(2)
        .filter(|pair| pair[1] - pair[0] > Duration::from_millis(15))
        .count();
    assert!(messages <= 7, "20 frames arrived in {messages} bursts");
}

#[compio::test]
async fn qmux_spaced_sender_does_not_hold_back_full_messages() {
    let (initiator, mut responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    initiator.set_record_interval(Duration::from_secs(5));
    for ordinal in 0..12 {
        assert!(initiator.send(frame(ordinal, 40_000)));
    }
    timeout(
        Duration::from_secs(8),
        expect_frames(&mut responder, 0..12, 40_000),
    )
    .await
    .unwrap();
}

#[compio::test]
async fn qmux_keepalive_keeps_an_idle_answering_link_open() {
    let (initiator, mut responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    initiator.set_keepalive(Duration::from_millis(100), Duration::from_millis(300));
    compio::time::sleep(Duration::from_secs(1)).await;
    assert!(initiator.send(frame(0, 64)));
    expect_frames(&mut responder, 0..1, 64).await;
}

#[compio::test]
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

#[compio::test]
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

#[compio::test]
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

#[compio::test]
async fn missing_or_foreign_tokens_close_with_4401() {
    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    for token in [None, Some(&b"Basic d3Jvbmc6dG9rZW4="[..])] {
        let url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
            .parse()
            .unwrap();
        let dial = compio::runtime::spawn({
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

#[compio::test]
async fn webtransport_reconnects_after_a_different_listeners_pin_is_rejected() {
    let address = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut listener = Listener::bind(address).unwrap();
    let other = Listener::bind(address).unwrap();
    let url: Url = format!("https://127.0.0.1:{}{LOCAL_PATH}", listener.port())
        .parse()
        .unwrap();
    let cap = 1 << 20;
    assert_ne!(pin(&listener), pin(&other));
    assert!(matches!(
        timeout(
            WAIT,
            dial_webtransport(url.clone(), vec![pin(&other)], None, cap),
        )
        .await
        .unwrap(),
        Err(Error::Transport(_))
    ));
    for _ in 0..3 {
        let dial = dial_webtransport(url.clone(), vec![pin(&listener)], None, cap);
        let accept = async {
            let request = listener.accept().await.unwrap();
            assert!(request.token().is_none());
            request.accept(cap).await.unwrap()
        };
        let (client, server) = timeout(WAIT, join(dial, accept)).await.unwrap();
        let mut client = client.unwrap();
        server.close(1012, "restarting").await;
        assert_eq!(
            next(&mut client).await,
            Incoming::Closed {
                code: Some(1012),
                reason: "restarting".into(),
            }
        );
    }
}

#[compio::test]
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

#[compio::test]
async fn recovery_qmux_preserves_relay_refusal_before_settings() {
    for code in [4409u16, 4401, 4403] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new().route(
            ycoding_moq::AGENT_PATH,
            get(move |upgrade: WebSocketUpgrade| async move {
                upgrade
                    .protocols([SUBPROTOCOL])
                    .on_upgrade(move |mut socket| async move {
                        assert!(matches!(
                            socket.recv().await,
                            Some(Ok(cyper_axum::ws::Message::Binary(_)))
                        ));
                        socket
                            .send(cyper_axum::ws::Message::Close(Some(
                                cyper_axum::ws::CloseFrame {
                                    code: code.into(),
                                    reason: "DIRECTION".into(),
                                },
                            )))
                            .await
                            .unwrap();
                    })
            }),
        );
        let (stop, stopped) = futures_channel::oneshot::channel();
        let request = format!("ws://{address}{}", ycoding_moq::AGENT_PATH)
            .into_client_request()
            .unwrap();
        let (error, ()) = timeout(WAIT, async {
            join(
                async {
                    let error = dial_websocket(request, limits::CLIENT_FRAME_BYTES)
                        .await
                        .err();
                    stop.send(()).unwrap();
                    error
                },
                async {
                    cyper_axum::serve(NoDelayListener(listener), router)
                        .with_graceful_shutdown(async { stopped.await.unwrap() })
                        .await
                        .unwrap();
                },
            )
            .await
        })
        .await
        .expect("relay refusal did not finish the dial");
        assert_eq!(
            error,
            Some(Error::Closed(Some(code))),
            "lost relay close {code}"
        );
    }
}

#[compio::test]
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
            compio_ws::connect_async(request).await,
            Err(compio_ws::tungstenite::Error::Http(response))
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

#[compio::test]
async fn long_lived_sessions_carry_more_than_one_moq_net_group_of_objects() {
    let (initiator, mut responder) = webtransport_pair(1 << 20).await;
    let count = 12_000u64;
    let sender = compio::runtime::spawn(async move {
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

#[compio::test]
async fn a_dropped_carrier_sends_a_local_fault_close_to_its_peer() {
    let (initiator, mut responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    drop(initiator);
    let incoming = next(&mut responder).await;
    assert!(
        matches!(
            &incoming,
            Incoming::Closed { code: Some(1011), reason } if reason == "local_fault"
        ),
        "unexpected {incoming:?}"
    );
}

#[compio::test]
async fn stalled_bulk_consumer_can_send_control_after_a_cancelled_receive() {
    let (mut sender, mut slow) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    {
        let recv = sender.recv().fuse();
        let ready = std::future::ready(()).fuse();
        pin_mut!(recv, ready);
        select_biased! {
            incoming = recv => panic!("unexpected pre-transfer message: {incoming:?}"),
            () = ready => {}
        }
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

#[compio::test]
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
    let resp_requests = responder.take_track_requests().unwrap();
    let init_requests = initiator.take_track_requests().unwrap();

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

#[compio::test]
async fn multi_track_delivery_with_priorities_works_over_webtransport_and_qmux() {
    let (initiator, responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_multi_track_priorities(initiator, responder).await;

    let (initiator, responder) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_multi_track_priorities(initiator, responder).await;
}

async fn exercise_delta_reset_isolation(mut initiator: Carrier, mut responder: Carrier) {
    let requests = responder.take_track_requests().unwrap();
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

#[compio::test]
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
    let requests = responder.take_track_requests().unwrap();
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

async fn saturated_unsubscribe(mut initiator: Carrier, mut responder: Carrier) {
    let requests = responder.take_track_requests().unwrap();
    let mut stable = initiator.subscribe_track("session/stable/live").unwrap();
    let request = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    assert_eq!(request.track(), "session/stable/live");
    let sibling = request.accept(1);
    let mut idle = initiator.subscribe_track("session/idle/live").unwrap();
    let request = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    assert_eq!(request.track(), "session/idle/live");
    let publisher = request.accept(1);
    timeout(WAIT, idle.take_accepted().unwrap())
        .await
        .unwrap()
        .unwrap();
    let mut pending = Vec::new();
    for id in 0..512 {
        match initiator.subscribe_track(format!("session/burst-{id}/live")) {
            Ok(rx) => pending.push(rx),
            Err(Error::Transport(_)) => break,
            Err(error) => panic!("unexpected subscription failure: {error:?}"),
        }
    }
    assert!(!pending.is_empty() && pending.len() < 512);
    drop(idle);
    let closed = timeout(WAIT, publisher.closed()).await;
    assert!(sibling.send(frame(1, 64)));
    assert_eq!(
        next_track_event(&mut stable).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(1, 64).into(),
        }
    );
    assert!(responder.send(frame(2, 32)));
    expect_frames(&mut initiator, 2..3, 32).await;
    assert!(closed.is_ok(), "an idle publisher never saw UNSUBSCRIBE");
    drop(pending);
}

#[compio::test]
async fn transport_audit_qmux_drop_during_subscription_burst_reaches_publisher() {
    let (initiator, responder) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    saturated_unsubscribe(initiator, responder).await;
}

#[compio::test]
async fn transport_audit_webtransport_drop_during_subscription_burst_reaches_publisher() {
    let (initiator, responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    saturated_unsubscribe(initiator, responder).await;
}

#[compio::test]
async fn repeated_publish_done_exceeds_initial_request_window_while_sibling_delivers() {
    let (initiator, responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_repeated_publish_done_and_sliding_max_request_id(initiator, responder).await;

    let (initiator, responder) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_repeated_publish_done_and_sliding_max_request_id(initiator, responder).await;
}

#[compio::test]
async fn webtransport_stalled_delta_reader_does_not_block_durable_or_sibling_tracks() {
    let (mut initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let requests = responder.take_track_requests().unwrap();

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
    timeout(WAIT, async {
        for probe in 5u64.. {
            let (durable, delta) = noisy_rx.queued_events();
            if durable >= 5 && delta > 0 {
                break;
            }
            assert!(responder.send(frame(probe, 128)));
            expect_frames(&mut initiator, probe..probe + 1, 128).await;
        }
    })
    .await
    .expect("durable frames must reach the receiver while the delta queue is unread");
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

#[compio::test]
async fn dynamic_oversize_stays_isolated_while_control_oversize_ends_session() {
    let cap = 1_024;
    let (mut initiator, mut responder) = webtransport_pair(cap).await;
    let requests = responder.take_track_requests().unwrap();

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

#[compio::test]
async fn slow_track_ended_replay_is_not_truncated_by_drain_timer() {
    let (initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let requests = responder.take_track_requests().unwrap();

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
        sleep(Duration::from_millis(30)).await;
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

#[compio::test]
async fn track_ended_replay_waits_for_a_backpressured_receiver_past_inactivity() {
    let (initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let requests = responder.take_track_requests().unwrap();

    let mut log_rx = initiator
        .subscribe_track("session/ses-log/log/sub-held")
        .unwrap();
    let log_req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    let log_pub = log_req.accept(1);

    const TOTAL: u64 = 3 * limits::EVENT_BATCH_COUNT;
    for ordinal in 0..TOTAL {
        assert!(log_pub.send(frame(ordinal, 128)));
    }
    log_pub.end(PublishDoneCode::TrackEnded, "log complete");

    sleep(Duration::from_secs(11)).await;
    for ordinal in 0..TOTAL {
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

#[compio::test]
async fn track_ended_drains_finishing_delta_subgroup_without_reset() {
    let (initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let requests = responder.take_track_requests().unwrap();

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

#[compio::test]
async fn webtransport_control_backpressure_does_not_block_dynamic_tracks() {
    let (mut initiator, mut responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    let requests = responder.take_track_requests().unwrap();

    let mut live_rx = initiator.subscribe_track("session/ctrl-bp/live").unwrap();
    let live_req = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    let live_pub = live_req.accept(1);

    let mut queued = 0u64;
    while responder.send_capacity() > 0 {
        assert!(responder.send(frame(queued, 64)));
        queued += 1;
    }
    assert_eq!(responder.send_capacity(), 0);

    for ordinal in 0..8u64 {
        assert!(live_pub.send(frame(ordinal, 128)));
    }
    live_pub.end(PublishDoneCode::TrackEnded, "done");

    for ordinal in 0..8u64 {
        assert_eq!(
            next_track_event(&mut live_rx).await,
            TrackEvent::Frame {
                subgroup: 0,
                payload: frame(ordinal, 128).into(),
            }
        );
    }
    assert_eq!(
        next_track_event(&mut live_rx).await,
        TrackEvent::Done {
            code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
            reason: "done".into(),
        }
    );

    expect_frames(&mut initiator, 0..queued, 64).await;
}

async fn wt_write_all<S: TransportSendStream>(
    send: &mut S,
    mut data: &[u8],
) -> Result<(), S::Error> {
    while !data.is_empty() {
        let written = send.write(data).await?;
        assert!(written > 0);
        data = &data[written..];
    }
    Ok(())
}

async fn wt_write_all_buf<S: TransportSendStream>(
    send: &mut S,
    mut data: Bytes,
) -> Result<(), S::Error> {
    while data.has_remaining() {
        let written = send.write_buf(&mut data).await?;
        assert!(written > 0);
    }
    Ok(())
}

async fn wt_read_to_end<R: TransportRecvStream>(recv: &mut R) -> Result<Vec<u8>, R::Error> {
    let mut out = Vec::new();
    while let Some(chunk) = recv.read_chunk(16 * 1024).await? {
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn wt_read_exact<R: TransportRecvStream>(
    recv: &mut R,
    len: usize,
) -> Result<Vec<u8>, R::Error> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let chunk = recv
            .read_chunk(len - out.len())
            .await?
            .expect("unexpected EOF before exact bytes");
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn parse_sha256_hex(digest: &str) -> [u8; 32] {
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    std::array::from_fn(|index| u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).unwrap())
}

#[compio::test]
async fn webtransport_compio_session_round_trip() {
    const CLOSE_CASES: &[(u16, &str)] = &[
        (1002, "malformed"),
        (4401, "unauthorized"),
        (1012, "service restart"),
    ];

    let mut listener = WtListener::bind(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let port = listener.port();
    let pin = parse_sha256_hex(&listener.certificate_sha256()[0]);
    let url: Url = format!("https://127.0.0.1:{port}{LOCAL_PATH}")
        .parse()
        .unwrap();

    let bad_pin = timeout(WAIT, dial_session(url.clone(), vec![[0x55; 32]]))
        .await
        .unwrap();
    assert!(bad_pin.is_err());

    let wrong_path_url: Url = format!("https://127.0.0.1:{port}/wrong").parse().unwrap();
    let (client_404, server_404) = join(
        timeout(WAIT, dial_session(wrong_path_url, vec![pin])),
        async {
            let incoming = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            assert_eq!(incoming.url().path(), "/wrong");
            incoming.accept().await
        },
    )
    .await;
    assert!(matches!(client_404.unwrap(), Err(WtError::Status(404))));
    assert!(matches!(server_404, Err(WtError::Status(404))));

    let (client_403, server_403) =
        join(timeout(WAIT, dial_session(url.clone(), vec![pin])), async {
            let incoming = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            assert_eq!(incoming.url().path(), LOCAL_PATH);
            assert_eq!(incoming.protocols(), &[ALPN.to_owned()]);
            incoming.reject(403).await
        })
        .await;
    assert!(matches!(client_403.unwrap(), Err(WtError::Status(403))));
    server_403.unwrap();

    let (client_res, server_res) =
        join(timeout(WAIT, dial_session(url.clone(), vec![pin])), async {
            let incoming = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            incoming.accept().await
        })
        .await;
    let client = client_res.unwrap().unwrap();
    let server = server_res.unwrap();
    assert_eq!(client.protocol(), Some(ALPN));
    assert_eq!(server.protocol(), Some(ALPN));

    let large: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
    let large_expected = large.clone();
    let large_client = client.clone();
    let large_server = server.clone();
    let (client_large, server_large) = join(
        async move {
            let (mut send, mut recv) = timeout(WAIT, large_client.open_bi())
                .await
                .unwrap()
                .unwrap();
            send.set_priority(255);
            wt_write_all_buf(&mut send, Bytes::from(large))
                .await
                .unwrap();
            send.finish().unwrap();
            timeout(WAIT, wt_read_to_end(&mut recv))
                .await
                .unwrap()
                .unwrap()
        },
        async move {
            let (mut send, mut recv) = timeout(WAIT, large_server.accept_bi())
                .await
                .unwrap()
                .unwrap();
            let body = timeout(WAIT, wt_read_to_end(&mut recv))
                .await
                .unwrap()
                .unwrap();
            send.set_priority(254);
            wt_write_all_buf(&mut send, Bytes::from(body))
                .await
                .unwrap();
            send.finish().unwrap();
        },
    )
    .await;
    assert_eq!(client_large, large_expected);
    let () = server_large;

    const UNI_COUNT: usize = 8;
    const BI_COUNT: usize = 4;
    let uni_client = client.clone();
    let uni_server = server.clone();
    let bi_client = client.clone();
    let bi_server = server.clone();
    let (uni_received, bi_received) = join(
        async move {
            let mut senders = Vec::new();
            for idx in 0..UNI_COUNT {
                let s = uni_client.clone();
                senders.push(compio::runtime::spawn(async move {
                    let mut send = timeout(WAIT, s.open_uni()).await.unwrap().unwrap();
                    send.set_priority(255 - (idx as u8 % 4));
                    let payload = format!("uni-stream-{idx}");
                    wt_write_all(&mut send, payload.as_bytes()).await.unwrap();
                    send.finish().unwrap();
                }));
            }
            let mut got = HashSet::new();
            for _ in 0..UNI_COUNT {
                let mut recv = timeout(WAIT, uni_server.accept_uni())
                    .await
                    .unwrap()
                    .unwrap();
                let bytes = timeout(WAIT, wt_read_to_end(&mut recv))
                    .await
                    .unwrap()
                    .unwrap();
                got.insert(String::from_utf8(bytes).unwrap());
            }
            for task in senders {
                task.await.unwrap();
            }
            got
        },
        async move {
            let mut tasks = Vec::new();
            for idx in 0..BI_COUNT {
                let s = bi_client.clone();
                tasks.push(compio::runtime::spawn(async move {
                    let (mut send, mut recv) = timeout(WAIT, s.open_bi()).await.unwrap().unwrap();
                    send.set_priority(252 + (idx as u8 % 4));
                    let msg = format!("bi-stream-{idx}");
                    wt_write_all(&mut send, msg.as_bytes()).await.unwrap();
                    send.finish().unwrap();
                    let reply = timeout(WAIT, wt_read_to_end(&mut recv))
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(reply, format!("echo:{msg}").as_bytes());
                    msg
                }));
            }
            let mut server_tasks = Vec::new();
            for _ in 0..BI_COUNT {
                let (mut send, mut recv) =
                    timeout(WAIT, bi_server.accept_bi()).await.unwrap().unwrap();
                server_tasks.push(compio::runtime::spawn(async move {
                    let msg = timeout(WAIT, wt_read_to_end(&mut recv))
                        .await
                        .unwrap()
                        .unwrap();
                    let mut reply = b"echo:".to_vec();
                    reply.extend_from_slice(&msg);
                    wt_write_all(&mut send, &reply).await.unwrap();
                    send.finish().unwrap();
                }));
            }
            let mut got = HashSet::new();
            for task in tasks {
                got.insert(task.await.unwrap());
            }
            for task in server_tasks {
                task.await.unwrap();
            }
            got
        },
    )
    .await;
    let expected_uni: HashSet<String> = (0..UNI_COUNT)
        .map(|idx| format!("uni-stream-{idx}"))
        .collect();
    let expected_bi: HashSet<String> = (0..BI_COUNT)
        .map(|idx| format!("bi-stream-{idx}"))
        .collect();
    assert_eq!(uni_received, expected_uni);
    assert_eq!(bi_received, expected_bi);

    let (c2s_tx, c2s_rx) = async_channel::bounded::<()>(1);
    let (s2c_tx, s2c_rx) = async_channel::bounded::<()>(1);
    join(
        async {
            let mut send = timeout(WAIT, client.open_uni()).await.unwrap().unwrap();
            wt_write_all(&mut send, b"sync").await.unwrap();
            timeout(WAIT, c2s_rx.recv()).await.unwrap().unwrap();
            send.reset(RESET_DELIVERY_TIMEOUT);

            let mut recv = timeout(WAIT, client.accept_uni()).await.unwrap().unwrap();
            let marker = timeout(WAIT, wt_read_exact(&mut recv, 4))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(marker, b"sync");
            s2c_tx.send(()).await.unwrap();
            let err = timeout(WAIT, recv.read_chunk(1024))
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(err.stream_error(), Some(0x11));
        },
        async {
            let mut recv = timeout(WAIT, server.accept_uni()).await.unwrap().unwrap();
            let marker = timeout(WAIT, wt_read_exact(&mut recv, 4))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(marker, b"sync");
            c2s_tx.send(()).await.unwrap();
            let err = timeout(WAIT, recv.read_chunk(1024))
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(err.stream_error(), Some(RESET_DELIVERY_TIMEOUT));

            let mut send = timeout(WAIT, server.open_uni()).await.unwrap().unwrap();
            wt_write_all(&mut send, b"sync").await.unwrap();
            timeout(WAIT, s2c_rx.recv()).await.unwrap().unwrap();
            send.reset(0x11);
        },
    )
    .await;

    drop(client);
    drop(server);

    for &(v5_code, reason) in CLOSE_CASES {
        let wire = u32::from(v5_code) + 64;
        let (c_res, s_res) = join(timeout(WAIT, dial_session(url.clone(), vec![pin])), async {
            let incoming = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            incoming.accept().await
        })
        .await;
        let c = c_res.unwrap().unwrap();
        let s = s_res.unwrap();
        c.close(wire, reason);
        let (c_closed, s_closed) = join(timeout(WAIT, c.closed()), timeout(WAIT, s.closed())).await;
        let _ = c_closed.unwrap();
        let (got_wire, got_reason) = s_closed
            .unwrap()
            .session_error()
            .expect("expected WebTransport close capsule error");
        assert_eq!(got_wire, wire);
        assert_eq!((got_wire - 64) as u16, v5_code);
        assert_eq!(got_reason, reason);
    }

    for &(v5_code, reason) in CLOSE_CASES {
        let wire = u32::from(v5_code) + 64;
        let (c_res, s_res) = join(timeout(WAIT, dial_session(url.clone(), vec![pin])), async {
            let incoming = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
            incoming.accept().await
        })
        .await;
        let c = c_res.unwrap().unwrap();
        let s = s_res.unwrap();
        s.close(wire, reason);
        let (c_closed, s_closed) = join(timeout(WAIT, c.closed()), timeout(WAIT, s.closed())).await;
        let _ = s_closed.unwrap();
        let (got_wire, got_reason) = c_closed
            .unwrap()
            .session_error()
            .expect("expected WebTransport close capsule error");
        assert_eq!(got_wire, wire);
        assert_eq!((got_wire - 64) as u16, v5_code);
        assert_eq!(got_reason, reason);
    }
}

#[compio::test]
async fn a_short_publisher_queue_refuses_only_excess_objects() {
    let (client, mut server) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    let mut rx = client.subscribe_track("short").unwrap();
    let request = timeout(WAIT, server.accept_track()).await.unwrap().unwrap();
    let publisher = request.accept_bounded(1, 16);
    for _ in 0..16 {
        assert!(publisher.send(vec![1]));
    }
    assert!(!publisher.send(vec![2]));
    assert!(server.send(vec![3]));
    for _ in 0..16 {
        assert!(
            matches!(next_track_event(&mut rx).await, TrackEvent::Frame { subgroup: 0, payload } if payload.as_ref() == [1])
        );
    }
}

async fn until_media_reset(rx: &mut ycoding_moq::TrackReceiver, subgroup: u64, dropped: &[u8]) {
    loop {
        match next_track_event(rx).await {
            TrackEvent::SubgroupReset {
                subgroup: reset,
                code,
            } if reset == subgroup => {
                assert_eq!(code, RESET_DELIVERY_TIMEOUT);
                return;
            }
            TrackEvent::Frame {
                subgroup: seen,
                payload,
            } if seen == subgroup => {
                assert_ne!(
                    payload.as_ref(),
                    dropped,
                    "a refused media frame was delivered"
                );
            }
            other => panic!("unexpected media event before the reset: {other:?}"),
        }
    }
}

async fn until_track_ended(rx: &mut ycoding_moq::TrackReceiver) {
    loop {
        match next_track_event(rx).await {
            TrackEvent::Done { code, .. } => {
                assert_eq!(code, PublishDoneStatus::Known(PublishDoneCode::TrackEnded));
                return;
            }
            TrackEvent::Frame { .. } | TrackEvent::SubgroupEnded { .. } => {}
            other => panic!("unexpected media event before the end: {other:?}"),
        }
    }
}

async fn expect_sibling(
    rx: &mut ycoding_moq::TrackReceiver,
    publisher: &ycoding_moq::TrackPublisher,
    ordinal: u64,
) {
    assert!(publisher.send(frame(ordinal, 96)));
    assert_eq!(
        next_track_event(rx).await,
        TrackEvent::Frame {
            subgroup: 0,
            payload: frame(ordinal, 96).into(),
        }
    );
}

async fn exercise_droppable_media_track(mut initiator: Carrier, mut responder: Carrier) {
    let requests = responder.take_track_requests().unwrap();
    let media_track = "session/ses-1/interaction/gen-1";
    let mut sibling_rx = initiator.subscribe_track("session/ses-1/live").unwrap();
    let sibling = timeout(WAIT, requests.recv())
        .await
        .unwrap()
        .unwrap()
        .accept(1);

    for round in 0..4u64 {
        let mut media_rx = initiator.subscribe_track(media_track).unwrap();
        let request = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        assert_eq!(request.track(), media_track);
        let media = request.accept_bounded(0, 8);
        let base = 100 * (round + 1);

        assert!(media.send(frame(base, 48)));
        assert_eq!(
            next_track_event(&mut media_rx).await,
            TrackEvent::Frame {
                subgroup: 0,
                payload: frame(base, 48).into(),
            }
        );

        let stalled = media.open_subgroup_bounded(1, 2).unwrap();
        assert!(stalled.send(frame(base + 1, 4096)));
        assert_eq!(
            next_track_event(&mut media_rx).await,
            TrackEvent::Frame {
                subgroup: stalled.id(),
                payload: frame(base + 1, 4096).into(),
            }
        );
        assert!(stalled.send(frame(base + 2, 4096)));
        assert!(stalled.send(frame(base + 3, 4096)));
        assert!(
            !stalled.send(frame(base + 4, 4096)),
            "a full media subgroup must refuse the newest frame instead of queueing it"
        );
        let stalled_id = stalled.id();
        stalled.reset_timeout();
        until_media_reset(&mut media_rx, stalled_id, &frame(base + 4, 4096)).await;
        expect_sibling(&mut sibling_rx, &sibling, base + 5).await;

        let fresh = media.open_subgroup_bounded(1, 2).unwrap();
        assert!(fresh.send(frame(base + 6, 4096)));
        assert_eq!(
            next_track_event(&mut media_rx).await,
            TrackEvent::Frame {
                subgroup: fresh.id(),
                payload: frame(base + 6, 4096).into(),
            }
        );
        fresh.finish();
        assert!(media.send(frame(base + 7, 48)));
        media.end(PublishDoneCode::TrackEnded, "interaction ended");
        let mut status_after_reset = false;
        loop {
            match next_track_event(&mut media_rx).await {
                TrackEvent::Frame {
                    subgroup: 0,
                    payload,
                } => {
                    assert_eq!(payload.as_ref(), frame(base + 7, 48).as_slice());
                    status_after_reset = true;
                }
                TrackEvent::SubgroupEnded { .. } => {}
                TrackEvent::Done { code, .. } => {
                    assert_eq!(code, PublishDoneStatus::Known(PublishDoneCode::TrackEnded));
                    break;
                }
                other => panic!("unexpected media event while ending: {other:?}"),
            }
        }
        assert!(
            status_after_reset,
            "the final status precedes the track end"
        );
        expect_sibling(&mut sibling_rx, &sibling, base + 8).await;
    }

    let mut abandoned = initiator.subscribe_track(media_track).unwrap();
    let request = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    let media = request.accept_bounded(0, 8);
    let left = media.open_subgroup_bounded(1, 2).unwrap();
    assert!(left.send(frame(900, 64)));
    left.finish();
    media.end(PublishDoneCode::TrackEnded, "interaction ended");
    until_track_ended(&mut abandoned).await;
    expect_sibling(&mut sibling_rx, &sibling, 901).await;

    assert!(initiator.send(frame(902, 64)));
    expect_frames(&mut responder, 902..903, 64).await;
    assert!(responder.send(frame(903, 64)));
    expect_frames(&mut initiator, 903..904, 64).await;
}

#[compio::test]
async fn a_stalled_media_subgroup_resets_alone_and_a_stopped_media_track_ends_while_its_sibling_keeps_delivering()
 {
    let (initiator, responder) = webtransport_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_droppable_media_track(initiator, responder).await;

    let (initiator, responder) = websocket_pair(limits::SERVER_FRAME_BYTES).await;
    exercise_droppable_media_track(initiator, responder).await;
}

#[compio::test]
async fn qmux_unpaced_handshake_does_not_spend_the_first_paced_record() {
    let (initiator, mut responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    assert!(initiator.send(frame(0, 64)));
    expect_frames(&mut responder, 0..1, 64).await;
    let spacing = Duration::from_millis(750);
    initiator.set_record_interval(spacing);
    let started = Instant::now();
    assert!(initiator.send(frame(1, 64)));
    expect_frames(&mut responder, 1..2, 64).await;
    let first = started.elapsed();
    for ordinal in 2..6 {
        initiator.set_record_interval(spacing);
        assert!(initiator.send(frame(ordinal, 64)));
    }
    expect_frames(&mut responder, 2..6, 64).await;
    let burst = started.elapsed();
    assert!(first < spacing / 2, "first paced record took {first:?}");
    assert!(burst >= spacing, "burst escaped pacing after {burst:?}");
}
