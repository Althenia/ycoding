use bytes::{Buf, BufMut, Bytes, BytesMut};
use compio::{
    BufResult,
    io::AsyncRead,
    net::TcpListener,
    process::{Child, ChildStdout, Command},
    time::timeout,
};
use compio_ws::tungstenite::{client::IntoClientRequest, http::HeaderValue};
use std::{path::Path, process::Stdio, time::Duration};
use ycoding_moq::{
    AGENT_PATH, CONTROL_TRACK, Incoming, MAX_PRIORITY, PublishDoneCode, PublishDoneStatus,
    RESET_DELIVERY_TIMEOUT, TrackEvent,
    compio_qmux::{QmuxRecvStream, QmuxSendStream, QmuxSession, accept_qmux, dial_qmux},
    dial_websocket,
    transport::{TransportError, TransportRecvStream, TransportSendStream, TransportSession},
};

const WAIT: Duration = Duration::from_secs(60);

const CLIENT_SETUP: u64 = 0x20;
const SERVER_SETUP: u64 = 0x21;
const SUBSCRIBE: u64 = 0x03;
const SUBSCRIBE_OK: u64 = 0x04;
const REQUEST_OK: u64 = 0x07;
const NAMESPACE: u64 = 0x08;
const SUBSCRIBE_NAMESPACE: u64 = 0x11;
const SUBGROUP_HEADER_ZERO: u64 = 0x10;
const SUBGROUP_HEADER_EXPLICIT: u64 = 0x14;
const PARAM_MAX_REQUEST_ID: u64 = 0x02;
const PARAM_FORWARD: u64 = 0x10;
const REQUEST_LIMIT: u64 = 64;
const TRACKS_NAMESPACE: [&str; 3] = ["ycoding", "v5", "tracks"];

struct Peer {
    child: Option<Child>,
    stdout: ChildStdout,
    buf: Vec<u8>,
}

impl Peer {
    fn spawn_fixture(arguments: &[&str]) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut command = Command::new("bun");
        command
            .arg("apps/moq/tests/fixture/typescript-peer.ts")
            .args(arguments)
            .current_dir(root)
            .stdout(Stdio::piped())
            .unwrap();
        let mut child = command
            .spawn()
            .expect("bun is required for the TypeScript carrier interop checks");
        let stdout = child.stdout.take().unwrap();
        Self {
            child: Some(child),
            stdout,
            buf: Vec::new(),
        }
    }

    fn spawn_eval(script: &str, arguments: &[&str]) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut command = Command::new("bun");
        command
            .arg("-e")
            .arg(script)
            .args(arguments)
            .current_dir(root)
            .stdout(Stdio::piped())
            .unwrap();
        let mut child = command
            .spawn()
            .expect("bun is required for the TypeScript carrier interop checks");
        let stdout = child.stdout.take().unwrap();
        Self {
            child: Some(child),
            stdout,
            buf: Vec::new(),
        }
    }

    async fn line(&mut self) -> String {
        timeout(WAIT, async {
            loop {
                if let Some(pos) = self.buf.iter().position(|&byte| byte == b'\n') {
                    let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
                    if line.last() == Some(&b'\n') {
                        line.pop();
                    }
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return String::from_utf8(line).unwrap();
                }
                let BufResult(result, chunk) = self.stdout.read(Vec::with_capacity(1024)).await;
                let count = result.unwrap();
                assert!(count > 0, "the TypeScript peer exited early");
                self.buf.extend_from_slice(&chunk[..count]);
            }
        })
        .await
        .expect("timed out waiting for TypeScript peer output")
    }

    async fn wait(mut self) {
        if let Some(child) = self.child.take() {
            let status = timeout(WAIT, child.wait())
                .await
                .expect("timed out waiting for TypeScript peer exit")
                .unwrap();
            assert!(status.success(), "TypeScript peer failed with {status}");
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
        }
    }
}

fn put_varint(buf: &mut BytesMut, value: u64) {
    match value {
        0..=0x3f => buf.put_u8(value as u8),
        0x40..=0x3fff => buf.put_u16(0x4000 | value as u16),
        0x4000..=0x3fff_ffff => buf.put_u32(0x8000_0000 | value as u32),
        _ => buf.put_u64(0xc000_0000_0000_0000 | value),
    }
}

fn put_sized(buf: &mut BytesMut, bytes: &[u8]) {
    put_varint(buf, bytes.len() as u64);
    buf.put_slice(bytes);
}

fn put_namespace(buf: &mut BytesMut, parts: &[&str]) {
    put_varint(buf, parts.len() as u64);
    for part in parts {
        put_sized(buf, part.as_bytes());
    }
}

fn encode_message(kind: u64, body: BytesMut) -> Bytes {
    let mut buf = BytesMut::with_capacity(body.len() + 10);
    put_varint(&mut buf, kind);
    buf.put_u16(body.len() as u16);
    buf.put_slice(&body);
    buf.freeze()
}

fn encode_client_setup() -> Bytes {
    let mut body = BytesMut::new();
    put_varint(&mut body, 1);
    put_varint(&mut body, PARAM_MAX_REQUEST_ID);
    put_varint(&mut body, REQUEST_LIMIT);
    encode_message(CLIENT_SETUP, body)
}

fn encode_server_setup(limit: u64) -> Bytes {
    let mut body = BytesMut::new();
    put_varint(&mut body, 1);
    put_varint(&mut body, PARAM_MAX_REQUEST_ID);
    put_varint(&mut body, limit);
    encode_message(SERVER_SETUP, body)
}

fn encode_subscribe_namespace(request_id: u64, prefix: &[&str]) -> Bytes {
    let mut body = BytesMut::new();
    put_varint(&mut body, request_id);
    put_namespace(&mut body, prefix);
    put_varint(&mut body, 1);
    put_varint(&mut body, 0);
    encode_message(SUBSCRIBE_NAMESPACE, body)
}

fn encode_request_ok(request_id: u64) -> Bytes {
    let mut body = BytesMut::new();
    put_varint(&mut body, request_id);
    put_varint(&mut body, 0);
    encode_message(REQUEST_OK, body)
}

fn encode_namespace_advertisement(suffix: &[&str]) -> Bytes {
    let mut body = BytesMut::new();
    put_namespace(&mut body, suffix);
    encode_message(NAMESPACE, body)
}

fn encode_subscribe(request_id: u64, namespace: &[&str], track: &str) -> Bytes {
    let mut body = BytesMut::new();
    put_varint(&mut body, request_id);
    put_namespace(&mut body, namespace);
    put_sized(&mut body, track.as_bytes());
    put_varint(&mut body, 1);
    put_varint(&mut body, PARAM_FORWARD);
    put_varint(&mut body, 1);
    encode_message(SUBSCRIBE, body)
}

fn encode_subscribe_ok(request_id: u64, alias: u64) -> Bytes {
    let mut body = BytesMut::new();
    put_varint(&mut body, request_id);
    put_varint(&mut body, alias);
    put_varint(&mut body, 0);
    encode_message(SUBSCRIBE_OK, body)
}

fn encode_subgroup_header(alias: u64, subgroup: u64, priority: u8) -> Bytes {
    let mut buf = BytesMut::new();
    if subgroup == 0 {
        put_varint(&mut buf, SUBGROUP_HEADER_ZERO);
        put_varint(&mut buf, alias);
        put_varint(&mut buf, 0);
    } else {
        put_varint(&mut buf, SUBGROUP_HEADER_EXPLICIT);
        put_varint(&mut buf, alias);
        put_varint(&mut buf, 0);
        put_varint(&mut buf, subgroup);
    }
    buf.put_u8(priority.min(MAX_PRIORITY));
    buf.freeze()
}

fn encode_object(payload: &[u8]) -> Bytes {
    let mut buf = BytesMut::with_capacity(16 + payload.len());
    put_varint(&mut buf, 0);
    put_varint(&mut buf, payload.len() as u64);
    buf.put_slice(payload);
    buf.freeze()
}

async fn write_all<S: TransportSendStream>(
    stream: &mut S,
    mut data: Bytes,
) -> Result<(), S::Error> {
    while data.has_remaining() {
        let written = stream.write_buf(&mut data).await?;
        assert!(written > 0);
    }
    Ok(())
}

struct Body(Bytes);

impl Body {
    fn varint(&mut self) -> u64 {
        let first = self.0[0];
        let width = 1usize << (first >> 6);
        let mut value = u64::from(first & 0x3f);
        for &byte in &self.0[1..width] {
            value = (value << 8) | u64::from(byte);
        }
        self.0.advance(width);
        value
    }

    fn sized(&mut self) -> Bytes {
        let len = self.varint() as usize;
        self.0.split_to(len)
    }

    fn namespace(&mut self) -> Vec<Bytes> {
        let count = self.varint() as usize;
        (0..count).map(|_| self.sized()).collect()
    }

    fn skip_params(&mut self) {
        let count = self.varint();
        let mut key = 0u64;
        for _ in 0..count {
            key += self.varint();
            if key % 2 == 1 {
                let _ = self.sized();
            } else {
                let _ = self.varint();
            }
        }
    }
}

struct MoqReader<R> {
    stream: R,
    buf: BytesMut,
}

impl<R: TransportRecvStream> MoqReader<R> {
    fn new(stream: R) -> Self {
        Self {
            stream,
            buf: BytesMut::new(),
        }
    }

    async fn fill(&mut self, len: usize) -> Result<(), R::Error> {
        while self.buf.len() < len {
            let chunk = self
                .stream
                .read_chunk((len - self.buf.len()).max(4096))
                .await?
                .expect("unexpected EOF on MoQ stream");
            self.buf.extend_from_slice(&chunk);
        }
        Ok(())
    }

    async fn varint(&mut self) -> Result<u64, R::Error> {
        self.fill(1).await?;
        let width = 1usize << (self.buf[0] >> 6);
        self.fill(width).await?;
        let bytes = self.buf.split_to(width).freeze();
        Ok(Body(bytes).varint())
    }

    async fn exact(&mut self, len: usize) -> Result<Bytes, R::Error> {
        self.fill(len).await?;
        Ok(self.buf.split_to(len).freeze())
    }

    async fn message(&mut self) -> Result<(u64, Bytes), R::Error> {
        let kind = self.varint().await?;
        let len_bytes = self.exact(2).await?;
        let len = usize::from(u16::from_be_bytes([len_bytes[0], len_bytes[1]]));
        let body = self.exact(len).await?;
        Ok((kind, body))
    }

    async fn subgroup_header(&mut self) -> Result<(u64, u64, bool), R::Error> {
        let kind = self.varint().await?;
        let has_priority = (0x10..=0x1d).contains(&kind);
        let base = if has_priority { kind } else { kind - 0x20 };
        let alias = self.varint().await?;
        let group = self.varint().await?;
        assert_eq!(group, 0);
        let subgroup = if (base & 4) == 0 {
            0
        } else {
            self.varint().await?
        };
        if has_priority {
            let _ = self.exact(1).await?;
        }
        Ok((alias, subgroup, (base & 1) != 0))
    }

    async fn object(&mut self, has_extensions: bool) -> Result<Bytes, R::Error> {
        let delta = self.varint().await?;
        assert_eq!(delta, 0);
        if has_extensions {
            let ext_len = self.varint().await? as usize;
            if ext_len > 0 {
                let _ = self.exact(ext_len).await?;
            }
        }
        let payload_len = self.varint().await? as usize;
        assert!(payload_len > 0);
        self.exact(payload_len).await
    }
}

struct TracksPeer {
    ctrl_send: QmuxSendStream,
    ctrl_recv: MoqReader<QmuxRecvStream>,
    _probe_send: QmuxSendStream,
    _probe_recv: MoqReader<QmuxRecvStream>,
    base_send: QmuxSendStream,
    base_recv: MoqReader<QmuxRecvStream>,
    base_extensions: bool,
}

async fn initiator_tracks_handshake(session: &QmuxSession) -> TracksPeer {
    let (mut ctrl_send, ctrl_recv_raw) = session.open_bi().await.unwrap();
    ctrl_send.set_priority(u8::MAX);
    let mut ctrl_recv = MoqReader::new(ctrl_recv_raw);
    write_all(&mut ctrl_send, encode_client_setup())
        .await
        .unwrap();
    let (kind, _) = ctrl_recv.message().await.unwrap();
    assert_eq!(kind, SERVER_SETUP);

    let (mut probe_send, probe_recv_raw) = session.open_bi().await.unwrap();
    let mut probe_recv = MoqReader::new(probe_recv_raw);
    write_all(
        &mut probe_send,
        encode_subscribe_namespace(0, &TRACKS_NAMESPACE),
    )
    .await
    .unwrap();
    let (ok_kind, ok_body) = probe_recv.message().await.unwrap();
    assert_eq!(ok_kind, REQUEST_OK);
    let mut ok = Body(ok_body);
    assert_eq!(ok.varint(), 0);
    let (ns_kind, ns_body) = probe_recv.message().await.unwrap();
    assert_eq!(ns_kind, NAMESPACE);
    assert!(Body(ns_body).namespace().is_empty());

    write_all(
        &mut ctrl_send,
        encode_subscribe(2, &TRACKS_NAMESPACE, CONTROL_TRACK),
    )
    .await
    .unwrap();

    let mut peer_control_alias = None;
    let mut peer_control_req = None;
    while peer_control_alias.is_none() || peer_control_req.is_none() {
        let (kind, body) = ctrl_recv.message().await.unwrap();
        let mut body = Body(body);
        match kind {
            SUBSCRIBE_OK => {
                assert_eq!(body.varint(), 2);
                peer_control_alias = Some(body.varint());
            }
            SUBSCRIBE => {
                let req_id = body.varint();
                let ns = body.namespace();
                assert_eq!(ns.len(), 3);
                assert_eq!(ns[2].as_ref(), b"tracks");
                assert_eq!(body.sized().as_ref(), CONTROL_TRACK.as_bytes());
                peer_control_req = Some(req_id);
            }
            other => panic!("unexpected control message 0x{other:x}"),
        }
    }
    let peer_req = peer_control_req.unwrap();
    let peer_alias = peer_control_alias.unwrap();
    write_all(&mut ctrl_send, encode_subscribe_ok(peer_req, 1))
        .await
        .unwrap();

    let mut base_send = session.open_uni().await.unwrap();
    base_send.set_priority(u8::MAX);
    write_all(&mut base_send, encode_subgroup_header(1, 0, 0))
        .await
        .unwrap();

    let mut base_recv = MoqReader::new(session.accept_uni().await.unwrap());
    let (alias, subgroup, base_extensions) = base_recv.subgroup_header().await.unwrap();
    assert_eq!(alias, peer_alias);
    assert_eq!(subgroup, 0);

    TracksPeer {
        ctrl_send,
        ctrl_recv,
        _probe_send: probe_send,
        _probe_recv: probe_recv,
        base_send,
        base_recv,
        base_extensions,
    }
}

async fn responder_tracks_handshake(session: &QmuxSession) -> TracksPeer {
    responder_with_limit(session, REQUEST_LIMIT).await
}

async fn responder_with_limit(session: &QmuxSession, limit: u64) -> TracksPeer {
    let (mut ctrl_send, ctrl_recv_raw) = session.accept_bi().await.unwrap();
    ctrl_send.set_priority(u8::MAX);
    let mut ctrl_recv = MoqReader::new(ctrl_recv_raw);
    let (kind, _) = ctrl_recv.message().await.unwrap();
    assert_eq!(kind, CLIENT_SETUP);
    write_all(&mut ctrl_send, encode_server_setup(limit))
        .await
        .unwrap();
    if limit == 0 {
        let (kind, body) = ctrl_recv.message().await.unwrap();
        assert_eq!((kind, Body(body).varint()), (0x1a, 0));
        write_all(
            &mut ctrl_send,
            encode_message(0x15, BytesMut::from(&[1u8][..])),
        )
        .await
        .unwrap();
    }

    let (mut probe_send, probe_recv_raw) = session.accept_bi().await.unwrap();
    let mut probe_recv = MoqReader::new(probe_recv_raw);
    let (probe_kind, probe_body) = probe_recv.message().await.unwrap();
    assert_eq!(probe_kind, SUBSCRIBE_NAMESPACE);
    let mut probe = Body(probe_body);
    let probe_req = probe.varint();
    let prefix = probe.namespace();
    assert_eq!(prefix.len(), 3);
    assert_eq!(prefix[2].as_ref(), b"tracks");
    write_all(&mut probe_send, encode_request_ok(probe_req))
        .await
        .unwrap();
    write_all(&mut probe_send, encode_namespace_advertisement(&[]))
        .await
        .unwrap();

    if limit <= 2 {
        let (kind, body) = ctrl_recv.message().await.unwrap();
        assert_eq!((kind, Body(body).varint()), (0x1a, limit.max(1)));
        for _ in 0..2 {
            write_all(
                &mut ctrl_send,
                encode_message(0x15, BytesMut::from(&[3u8][..])),
            )
            .await
            .unwrap();
        }
    }
    let (sub_kind, sub_body) = ctrl_recv.message().await.unwrap();
    assert_eq!(sub_kind, SUBSCRIBE);
    let mut sub = Body(sub_body);
    let sub_req = sub.varint();
    let ns = sub.namespace();
    assert_eq!(ns.len(), 3);
    assert_eq!(sub.sized().as_ref(), CONTROL_TRACK.as_bytes());
    sub.skip_params();

    write_all(&mut ctrl_send, encode_subscribe_ok(sub_req, 0))
        .await
        .unwrap();
    write_all(
        &mut ctrl_send,
        encode_subscribe(1, &TRACKS_NAMESPACE, CONTROL_TRACK),
    )
    .await
    .unwrap();

    let (ok_kind, ok_body) = ctrl_recv.message().await.unwrap();
    assert_eq!(ok_kind, SUBSCRIBE_OK);
    let mut ok = Body(ok_body);
    assert_eq!(ok.varint(), 1);
    let peer_alias = ok.varint();

    let mut base_send = session.open_uni().await.unwrap();
    base_send.set_priority(u8::MAX);
    write_all(&mut base_send, encode_subgroup_header(0, 0, 0))
        .await
        .unwrap();

    let mut base_recv = MoqReader::new(session.accept_uni().await.unwrap());
    let (alias, subgroup, base_extensions) = base_recv.subgroup_header().await.unwrap();
    assert_eq!(alias, peer_alias);
    assert_eq!(subgroup, 0);

    TracksPeer {
        ctrl_send,
        ctrl_recv,
        _probe_send: probe_send,
        _probe_recv: probe_recv,
        base_send,
        base_recv,
        base_extensions,
    }
}

#[compio::test]
async fn namespace_and_base_wait_for_small_request_grants() {
    for limit in 0..=2 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let request = format!("ws://{}{AGENT_PATH}", listener.local_addr().unwrap())
            .into_client_request()
            .unwrap();
        let server = compio::runtime::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let session = accept_qmux(tcp).await.unwrap();
            let peer = responder_with_limit(&session, limit).await;
            (session, peer)
        });
        let carrier = timeout(Duration::from_secs(5), dial_websocket(request, 1024))
            .await
            .unwrap();
        assert!(
            carrier.is_ok(),
            "base rejected initial request window {limit}"
        );
        let _peer = timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}

#[compio::test]
async fn track_ended_waits_for_a_delayed_durable_subgroup_without_blocking_control() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let request = format!("ws://{}{AGENT_PATH}", listener.local_addr().unwrap())
        .into_client_request()
        .unwrap();
    timeout(Duration::from_secs(10), async {
        let (carrier, server) = futures_util::future::join(dial_websocket(request, 1024), async {
            let (socket, _) = listener.accept().await.unwrap();
            let session = accept_qmux(socket).await.unwrap();
            let peer = responder_tracks_handshake(&session).await;
            (session, peer)
        })
        .await;
        let mut carrier = carrier.unwrap();
        let (session, mut peer) = server;
        let mut track = carrier.subscribe_track("session/synthetic/live").unwrap();
        let (kind, body) = peer.ctrl_recv.message().await.unwrap();
        assert_eq!(kind, SUBSCRIBE);
        let id = Body(body).varint();
        write_all(&mut peer.ctrl_send, encode_subscribe_ok(id, 1))
            .await
            .unwrap();
        track.take_accepted().unwrap().await.unwrap();

        let mut done = BytesMut::new();
        put_varint(&mut done, id);
        put_varint(&mut done, PublishDoneCode::TrackEnded.as_u64());
        put_varint(&mut done, 1);
        put_sized(&mut done, b"complete");
        write_all(&mut peer.ctrl_send, encode_message(0x0b, done))
            .await
            .unwrap();
        write_all(&mut peer.base_send, encode_object(b"control"))
            .await
            .unwrap();
        assert!(matches!(carrier.recv().await, Incoming::Frame(bytes) if bytes == b"control"[..]));
        assert!(
            timeout(Duration::from_millis(500), track.recv())
                .await
                .is_err(),
            "completion cannot overtake its advertised durable stream"
        );

        let mut durable = session.open_uni().await.unwrap();
        write_all(&mut durable, encode_subgroup_header(1, 0, 1))
            .await
            .unwrap();
        write_all(&mut durable, encode_object(b"last"))
            .await
            .unwrap();
        durable.finish().unwrap();
        assert_eq!(
            track.recv().await,
            Some(TrackEvent::Frame {
                subgroup: 0,
                payload: Bytes::from_static(b"last"),
            })
        );
        assert_eq!(
            track.recv().await,
            Some(TrackEvent::Done {
                code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                reason: "complete".into(),
            })
        );
    })
    .await
    .unwrap();
}

#[compio::test]
async fn compio_qmux_initiator_and_typescript_responder_tracks_large_frame_and_close() {
    let mut peer = Peer::spawn_fixture(&["listen", "-", "4", "1002"]);
    let listening = peer.line().await;
    let port = listening.strip_prefix("LISTENING ").unwrap();
    let url = format!("ws://127.0.0.1:{port}{AGENT_PATH}");
    let session = timeout(WAIT, dial_qmux(&url, &[])).await.unwrap().unwrap();
    let mut tracks = timeout(WAIT, initiator_tracks_handshake(&session))
        .await
        .unwrap();

    let payloads: Vec<Vec<u8>> = vec![
        vec![0x11u8; 64],
        (0..32_768usize)
            .map(|i| ((i * 13 + 5) & 0xff) as u8)
            .collect(),
        vec![0x22u8; 256],
        (0..49_152usize)
            .map(|i| ((i * 29 + 1) & 0xff) as u8)
            .collect(),
    ];
    for payload in &payloads {
        write_all(&mut tracks.base_send, encode_object(payload))
            .await
            .unwrap();
    }
    for expected in &payloads {
        let received = timeout(WAIT, tracks.base_recv.object(tracks.base_extensions))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received.as_ref(), expected.as_slice());
    }

    write_all(&mut tracks.base_send, encode_object(b"trigger"))
        .await
        .unwrap();
    let closed = timeout(WAIT, session.closed()).await.unwrap();
    assert_eq!(closed.session_error(), Some((1066, "fixture close".into())));
    assert_eq!(peer.line().await, "ECHOED 4");
    assert_eq!(peer.line().await, "DONE");
    peer.wait().await;

    let dynamic_responder_script = r#"
const { MOQ_SUBPROTOCOL, MoqCarrier } = await import(`${process.cwd()}/apps/shared/src/protocol/v5/moq.ts`)
const say = (line) => process.stdout.write(`${line}\n`)
let carrier
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch(request, server) {
    if (request.headers.get("sec-websocket-protocol") !== MOQ_SUBPROTOCOL) return new Response(null, { status: 400 })
    if (server.upgrade(request, { headers: { "sec-websocket-protocol": MOQ_SUBPROTOCOL } })) return undefined
    return new Response(null, { status: 500 })
  },
  websocket: {
    open(socket) {
      carrier = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: 1 << 20 })
      for (const record of carrier.start()) socket.send(record)
    },
    message(socket, message) {
      if (!carrier || typeof message === "string") return say("FAILURE text")
      const received = carrier.receive(new Uint8Array(message))
      for (const record of received.send) socket.send(record)
      if (received.failure) say(`FAILURE ${received.failure}`)
      for (const event of received.events) {
        if (event.type === "subscribe") {
          say(`SUB ${event.track} ${event.receiptID ?? "legacy"}`)
          for (const record of carrier.acceptSubscribe(event.requestID, 1)) socket.send(record)
          const big = new Uint8Array(40960)
          for (let i = 0; i < big.length; i++) big[i] = (i * 7 + 3) & 255
          for (const record of carrier.sendOnTrack(event.requestID, big, { subgroup: 0 })) socket.send(record)
        }
      }
      for (const frame of received.frames) {
        if (frame.length === 3 && frame[0] === 0x61 && frame[1] === 0x63 && frame[2] === 0x6b) {
          for (const record of carrier.close(1002, "dynamic close")) socket.send(record)
          setTimeout(() => socket.close(1002, "dynamic close"), 250)
          return
        }
      }
    },
    close() {
      say("DONE")
      server.stop()
    },
  },
})
say(`LISTENING ${server.port}`)
"#;
    let mut dyn_peer = Peer::spawn_eval(dynamic_responder_script, &[]);
    let listening = dyn_peer.line().await;
    let port = listening.strip_prefix("LISTENING ").unwrap();
    let url = format!("ws://127.0.0.1:{port}{AGENT_PATH}");
    let session = timeout(WAIT, dial_qmux(&url, &[])).await.unwrap().unwrap();
    let mut tracks = timeout(WAIT, initiator_tracks_handshake(&session))
        .await
        .unwrap();

    write_all(
        &mut tracks.ctrl_send,
        encode_subscribe(4, &TRACKS_NAMESPACE, "session/s1/live"),
    )
    .await
    .unwrap();
    assert_eq!(dyn_peer.line().await, "SUB session/s1/live legacy");

    let (ok_kind, ok_body) = timeout(WAIT, tracks.ctrl_recv.message())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ok_kind, SUBSCRIBE_OK);
    let mut ok = Body(ok_body);
    assert_eq!(ok.varint(), 4);
    let dyn_alias = ok.varint();

    let mut dyn_recv = MoqReader::new(timeout(WAIT, session.accept_uni()).await.unwrap().unwrap());
    let (alias, subgroup, dyn_ext) = timeout(WAIT, dyn_recv.subgroup_header())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alias, dyn_alias);
    assert_eq!(subgroup, 0);

    let received = timeout(WAIT, dyn_recv.object(dyn_ext))
        .await
        .unwrap()
        .unwrap();
    let expected: Vec<u8> = (0..40_960usize)
        .map(|i| ((i * 7 + 3) & 0xff) as u8)
        .collect();
    assert_eq!(received.as_ref(), expected.as_slice());

    write_all(&mut tracks.base_send, encode_object(b"ack"))
        .await
        .unwrap();
    let closed = timeout(WAIT, session.closed()).await.unwrap();
    assert_eq!(closed.session_error(), Some((1066, "dynamic close".into())));
    assert_eq!(dyn_peer.line().await, "DONE");
    dyn_peer.wait().await;

    let mut keyed_peer = Peer::spawn_eval(dynamic_responder_script, &[]);
    let listening = keyed_peer.line().await;
    let port = listening.strip_prefix("LISTENING ").unwrap();
    let request = format!("ws://127.0.0.1:{port}{AGENT_PATH}")
        .into_client_request()
        .unwrap();
    let carrier = timeout(WAIT, dial_websocket(request, 1 << 20))
        .await
        .unwrap()
        .unwrap();
    let mut receiver = carrier
        .subscribe_receipted_track("session/s1/live")
        .unwrap();
    assert_eq!(keyed_peer.line().await, "SUB session/s1/live delivery:4");
    assert_eq!(receiver.receipt_id(), Some(4));
    assert_eq!(
        timeout(WAIT, receiver.recv()).await.unwrap(),
        Some(TrackEvent::Frame {
            subgroup: 0,
            payload: Bytes::from(expected)
        })
    );
    assert!(carrier.send(Bytes::from_static(b"ack")));
    assert_eq!(keyed_peer.line().await, "DONE");
    keyed_peer.wait().await;
}

#[compio::test]
async fn typescript_initiator_and_compio_qmux_responder_tracks_subgroup_reset_and_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut peer =
        Peer::spawn_fixture(&["dial", &format!("ws://{address}{AGENT_PATH}"), "8", "1000"]);

    let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let session = timeout(WAIT, accept_qmux(tcp)).await.unwrap().unwrap();
    let mut tracks = timeout(WAIT, responder_tracks_handshake(&session))
        .await
        .unwrap();
    assert_eq!(peer.line().await, "READY");

    for index in 0..4usize {
        let frame = timeout(WAIT, tracks.base_recv.object(tracks.base_extensions))
            .await
            .unwrap()
            .unwrap();
        let expected = vec![(index % 251) as u8; 1 + index % 300];
        assert_eq!(frame.as_ref(), expected.as_slice());
        write_all(&mut tracks.base_send, encode_object(&frame))
            .await
            .unwrap();
    }

    session.close_and_wait(1012 + 64, "restarting").await;
    assert_eq!(peer.line().await, "CLOSE 1012 restarting");
    assert_eq!(peer.line().await, "DONE");
    peer.wait().await;

    let dynamic_initiator_script = r#"
const { MOQ_SUBPROTOCOL, MoqCarrier } = await import(`${process.cwd()}/apps/shared/src/protocol/v5/moq.ts`)
const target = process.argv[1]
const say = (line) => process.stdout.write(`${line}\n`)
const socket = new WebSocket(target, [MOQ_SUBPROTOCOL])
socket.binaryType = "arraybuffer"
const carrier = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: 1 << 20 })
let subscribed = false
socket.addEventListener("open", () => {
  if (socket.protocol !== MOQ_SUBPROTOCOL) return say("FAILURE subprotocol")
  for (const record of carrier.start()) socket.send(record)
})
socket.addEventListener("message", (event) => {
  const result = carrier.receive(new Uint8Array(event.data))
  for (const record of result.send) socket.send(record)
  if (result.failure) say(`FAILURE ${result.failure}`)
  if (result.close) say(`CLOSE ${result.close.code ?? "none"} ${result.close.reason}`)
  if (result.ready && !subscribed) {
    subscribed = true
    say(`READY ${carrier.mode}`)
    const sub = carrier.subscribe("session/s2/live")
    for (const record of sub.send) socket.send(record)
  }
  for (const ev of result.events) {
    if (ev.type === "subgroupReset") say(`SUBGROUP_RESET ${ev.subgroup} ${ev.code}`)
  }
  for (const tf of result.trackFrames) {
    if (tf.track === "session/s2/live" && tf.subgroup === 1) say(`DELTA ${tf.bytes.length}`)
    if (tf.track === "session/s2/live" && tf.subgroup === 0) say(`DURABLE ${tf.bytes.length}`)
  }
})
socket.addEventListener("close", () => {
  say("DONE")
  process.exit(0)
})
"#;
    let mut dyn_peer = Peer::spawn_eval(
        dynamic_initiator_script,
        &[&format!("ws://{address}{AGENT_PATH}")],
    );
    let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let session = timeout(WAIT, accept_qmux(tcp)).await.unwrap().unwrap();
    let mut tracks = timeout(WAIT, responder_tracks_handshake(&session))
        .await
        .unwrap();
    assert_eq!(dyn_peer.line().await, "READY tracks");

    let (sub_kind, sub_body) = timeout(WAIT, tracks.ctrl_recv.message())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sub_kind, SUBSCRIBE);
    let mut sub = Body(sub_body);
    let dyn_req = sub.varint();
    let ns = sub.namespace();
    assert_eq!(ns.len(), 3);
    assert_eq!(sub.sized().as_ref(), b"session/s2/live");
    sub.skip_params();

    let dyn_alias = 7u64;
    write_all(
        &mut tracks.ctrl_send,
        encode_subscribe_ok(dyn_req, dyn_alias),
    )
    .await
    .unwrap();

    let mut delta_stream = session.open_uni().await.unwrap();
    delta_stream.set_priority(u8::MAX - 2);
    write_all(&mut delta_stream, encode_subgroup_header(dyn_alias, 1, 2))
        .await
        .unwrap();
    write_all(&mut delta_stream, encode_object(&[0xab; 128]))
        .await
        .unwrap();
    assert_eq!(dyn_peer.line().await, "DELTA 128");

    delta_stream.reset(RESET_DELIVERY_TIMEOUT);
    assert_eq!(
        dyn_peer.line().await,
        format!("SUBGROUP_RESET 1 {RESET_DELIVERY_TIMEOUT}")
    );

    let mut durable_stream = session.open_uni().await.unwrap();
    durable_stream.set_priority(u8::MAX - 1);
    write_all(&mut durable_stream, encode_subgroup_header(dyn_alias, 0, 1))
        .await
        .unwrap();
    write_all(&mut durable_stream, encode_object(&[0xcd; 4096]))
        .await
        .unwrap();
    assert_eq!(dyn_peer.line().await, "DURABLE 4096");

    session.close_and_wait(1012 + 64, "restarting").await;
    assert_eq!(dyn_peer.line().await, "CLOSE 1012 restarting");
    assert_eq!(dyn_peer.line().await, "DONE");
    dyn_peer.wait().await;
}

#[compio::test]
async fn compio_qmux_loopback_tracks_flow_control_resets_and_close_codes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();

    let reject_listener = listener.clone();
    let reject_task = compio::runtime::spawn(async move {
        let (tcp, _) = reject_listener.accept().await.unwrap();
        assert!(accept_qmux(tcp).await.is_err());
    });
    let mut bad_req = format!("ws://{address}{AGENT_PATH}")
        .into_client_request()
        .unwrap();
    bad_req
        .headers_mut()
        .insert("sec-websocket-protocol", HeaderValue::from_static("wrong"));
    let dial_err = compio_ws::connect_async(bad_req).await.err().unwrap();
    assert!(matches!(
        dial_err,
        compio_ws::tungstenite::Error::Http(resp) if resp.status().as_u16() == 400
    ));
    reject_task.await.unwrap();

    let total_bytes: usize = 6 * 1024 * 1024;
    let chunk_size: usize = 64 * 1024;
    let repeated_streams: usize = 80;

    let server_task = compio::runtime::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let session = accept_qmux(tcp).await.unwrap();
        let mut tracks = responder_tracks_handshake(&session).await;

        let mut bulk_recv = session.accept_uni().await.unwrap();
        let mut received_total = 0usize;
        while let Some(chunk) = bulk_recv.read_chunk(16 * 1024).await.unwrap() {
            for &byte in chunk.as_ref() {
                assert_eq!(byte, ((received_total * 31 + 7) & 0xff) as u8);
                received_total += 1;
            }
        }
        assert_eq!(received_total, total_bytes);

        for index in 0..repeated_streams {
            let mut stream = session.accept_uni().await.unwrap();
            let mut data = Vec::new();
            while let Some(chunk) = stream.read_chunk(1024).await.unwrap() {
                data.extend_from_slice(&chunk);
            }
            assert_eq!(data, (index as u32).to_be_bytes());
        }

        let mut reset_recv = session.accept_uni().await.unwrap();
        let first = reset_recv.read_chunk(4).await.unwrap().unwrap();
        assert_eq!(first.as_ref(), b"head");
        write_all(&mut tracks.base_send, encode_object(b"ready-reset"))
            .await
            .unwrap();
        let err = reset_recv.read_chunk(64).await.unwrap_err();
        assert_eq!(err.stream_error(), Some(RESET_DELIVERY_TIMEOUT));

        let mut stop_recv = session.accept_uni().await.unwrap();
        let first = stop_recv.read_chunk(4).await.unwrap().unwrap();
        assert_eq!(first.as_ref(), b"stop");
        stop_recv.stop(7);

        let alive = tracks
            .base_recv
            .object(tracks.base_extensions)
            .await
            .unwrap();
        assert_eq!(alive.as_ref(), b"still-alive");
        write_all(&mut tracks.base_send, encode_object(b"still-alive-ok"))
            .await
            .unwrap();

        let closed = session.closed().await;
        assert_eq!(
            closed.session_error(),
            Some((1066, "loopback close".into()))
        );
    });

    let url = format!("ws://{address}{AGENT_PATH}");
    let session = timeout(WAIT, dial_qmux(&url, &[])).await.unwrap().unwrap();
    let mut tracks = timeout(WAIT, initiator_tracks_handshake(&session))
        .await
        .unwrap();

    let mut bulk_send = session.open_uni().await.unwrap();
    bulk_send.set_priority(u8::MAX - 3);
    let mut sent_total = 0usize;
    while sent_total < total_bytes {
        let len = (total_bytes - sent_total).min(chunk_size);
        let mut chunk = Vec::with_capacity(len);
        for offset in 0..len {
            chunk.push((((sent_total + offset) * 31 + 7) & 0xff) as u8);
        }
        write_all(&mut bulk_send, Bytes::from(chunk)).await.unwrap();
        sent_total += len;
    }
    bulk_send.finish().unwrap();
    timeout(WAIT, bulk_send.closed()).await.unwrap().unwrap();

    for index in 0..repeated_streams {
        let mut stream = timeout(WAIT, session.open_uni()).await.unwrap().unwrap();
        write_all(
            &mut stream,
            Bytes::copy_from_slice(&(index as u32).to_be_bytes()),
        )
        .await
        .unwrap();
        stream.finish().unwrap();
    }

    let mut reset_send = session.open_uni().await.unwrap();
    reset_send.set_priority(u8::MAX - 2);
    write_all(&mut reset_send, Bytes::from_static(b"head"))
        .await
        .unwrap();
    let signal = timeout(WAIT, tracks.base_recv.object(tracks.base_extensions))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(signal.as_ref(), b"ready-reset");
    reset_send.reset(RESET_DELIVERY_TIMEOUT);

    let mut stop_send = session.open_uni().await.unwrap();
    write_all(&mut stop_send, Bytes::from_static(b"stop"))
        .await
        .unwrap();
    let stop_err = timeout(WAIT, stop_send.closed())
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(stop_err.stream_error(), Some(7));

    write_all(&mut tracks.base_send, encode_object(b"still-alive"))
        .await
        .unwrap();
    let reply = timeout(WAIT, tracks.base_recv.object(tracks.base_extensions))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.as_ref(), b"still-alive-ok");

    session.close_and_wait(1002 + 64, "loopback close").await;
    timeout(WAIT, server_task).await.unwrap().unwrap();
}
