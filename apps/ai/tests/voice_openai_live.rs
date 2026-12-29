use compio::{net::TcpListener, time::timeout};
use compio_ws::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{Message, handshake::server},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{net::SocketAddr, time::Duration};
use ycoding_ai::{
    auth::Credential,
    voice::{
        FRAME_SAMPLES, OPENAI_LIVE_ENDPOINT, Provider, VoiceClose, VoiceCommand, VoiceConfig,
        VoiceConnection, VoiceError, VoiceEvent, VoiceToolCall, VoiceToolOutcome,
        VoiceToolProposal, VoiceToolResult, connect,
    },
};

const KEY: &str = "synthetic-openai-live-credential";
const PATH: &str = "/v1/live/sessions";
const MODEL: &str = "gpt-live-1.1";
const WAIT: Duration = Duration::from_secs(5);
type Peer = WebSocketStream<compio::net::TcpStream>;

struct AssertHeaders;

impl server::Callback for AssertHeaders {
    fn on_request(
        self,
        request: &server::Request,
        response: server::Response,
    ) -> Result<server::Response, server::ErrorResponse> {
        assert_eq!(request.uri().path(), PATH);
        assert!(request.uri().query().is_none());
        assert_eq!(request.headers()["authorization"], format!("Bearer {KEY}"));
        assert!(!request.headers().contains_key("x-goog-api-key"));
        Ok(response)
    }
}

async fn listener() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (listener, addr)
}

async fn peer(listener: &TcpListener) -> Peer {
    let (stream, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    timeout(WAIT, accept_hdr_async(stream, AssertHeaders))
        .await
        .unwrap()
        .unwrap()
}

fn config(addr: SocketAddr, model: &str) -> VoiceConfig {
    VoiceConfig::new(Provider::OpenAILive, format!("ws://{addr}{PATH}"), model)
}

async fn open(config: VoiceConfig) -> VoiceConnection {
    timeout(WAIT, connect(config, Credential::value(KEY)))
        .await
        .expect("voice setup did not settle")
        .expect("OpenAI Live setup failed")
}

async fn wire(peer: &mut Peer) -> Value {
    let msg = timeout(WAIT, peer.next())
        .await
        .expect("no client WebSocket message")
        .expect("client socket closed before message")
        .expect("client WebSocket receive failed");
    assert!(msg.is_text());
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}

async fn send_json(peer: &mut Peer, value: Value) {
    timeout(WAIT, peer.send(Message::Text(value.to_string().into())))
        .await
        .expect("server send timed out")
        .expect("server send failed");
}

async fn event(connection: &VoiceConnection) -> VoiceEvent {
    timeout(WAIT, connection.recv())
        .await
        .expect("no voice event")
        .expect("voice connection ended early")
}

fn pcm(sample: i16, count: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(count * 2);
    for _ in 0..count {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

fn encode_b64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0] as u32;
        let b = chunk.get(1).copied().unwrap_or(0) as u32;
        let c = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (a << 16) | (b << 8) | c;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[compio::test]
async fn openai_live_connects_streams_audio_delegates_and_closes_cleanly() {
    assert_eq!(
        OPENAI_LIVE_ENDPOINT,
        "wss://api.openai.com/v1/live/sessions"
    );
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        let start = wire(&mut peer).await;
        assert_eq!(
            start,
            json!({
                "type": "session.start",
                "session": {
                    "model": MODEL,
                    "instructions": "Be direct.",
                    "audio": {
                        "format": {"type": "audio/pcm", "rate": 24000},
                        "output": {"voice": "vesper"}
                    },
                    "delegation": {"type": "client"}
                }
            })
        );
        send_json(
            &mut peer,
            json!({
                "type": "session.started",
                "event_id": "evt_started_1",
                "session": {"id": "live_123", "model": MODEL, "status": "active"}
            }),
        )
        .await;

        let appended = wire(&mut peer).await;
        assert_eq!(appended["type"], "session.input_audio.append");
        assert!(appended["audio"].as_str().is_some_and(|s| !s.is_empty()));

        assert_eq!(wire(&mut peer).await["type"], "session.input_audio.mute");
        assert_eq!(wire(&mut peer).await["type"], "session.input_audio.unmute");

        send_json(
            &mut peer,
            json!({
                "type": "session.input_transcript.delta",
                "event_id": "evt_in_1",
                "delta": "Run the test suite",
                "start_ms": 0,
                "end_ms": 900
            }),
        )
        .await;
        send_json(
            &mut peer,
            json!({
                "type": "session.delegation.created",
                "event_id": "evt_del_1",
                "offset_ms": 950,
                "delegation": {
                    "id": "del_1",
                    "type": "delegation",
                    "target": "client"
                }
            }),
        )
        .await;

        let commentary = wire(&mut peer).await;
        assert_eq!(commentary["type"], "session.commentary.append");
        assert_eq!(commentary["delegation_id"], "del_1");
        assert!(
            commentary["content"]
                .as_str()
                .is_some_and(|s| s.contains("work_42"))
        );

        for (start, end, words) in [
            (1200, 1800, "Earlier conversation"),
            (5400, 5700, "Steer"),
            (5700, 6200, "current turn, use the Mac"),
        ] {
            send_json(
                &mut peer,
                json!({
                    "type": "session.input_transcript.delta",
                    "delta": words, "start_ms": start, "end_ms": end,
                }),
            )
            .await;
        }
        send_json(
            &mut peer,
            json!({
                "type": "session.delegation.created", "offset_ms": 6300,
                "delegation": {"id": "del_2", "target": "client"}
            }),
        )
        .await;
        let correction = wire(&mut peer).await;
        assert_eq!(correction["delegation_id"], "del_2");

        send_json(
            &mut peer,
            json!({
                "type": "session.input_transcript.delta",
                "delta": "x".repeat(4097), "start_ms": 7000, "end_ms": 8100,
            }),
        )
        .await;
        for (id, offset) in [("late", 6500), ("oversized", 8200)] {
            send_json(
                &mut peer,
                json!({
                    "type": "session.delegation.created", "offset_ms": offset,
                    "delegation": {"id": id, "target": "client"}
                }),
            )
            .await;
            let refused = wire(&mut peer).await;
            assert_eq!(refused["delegation_id"], id);
            assert!(refused["content"].as_str().unwrap().contains("No work"));
        }
        let audio = pcm(0x0321, FRAME_SAMPLES);
        send_json(
            &mut peer,
            json!({
                "type": "session.output_audio.delta",
                "delta": encode_b64(&audio)
            }),
        )
        .await;

        let close_cmd = wire(&mut peer).await;
        assert_eq!(close_cmd["type"], "session.close");
        send_json(
            &mut peer,
            json!({
                "type": "session.closed",
                "event_id": "evt_closed_1",
                "reason": "client_closed",
                "session": {"id": "live_123", "model": MODEL, "status": "active"}
            }),
        )
        .await;
    });

    let mut cfg = config(addr, MODEL);
    cfg.voice = Some("vesper".into());
    cfg.instructions = Some("Be direct.".into());
    let connection = open(cfg).await;

    connection
        .send(VoiceCommand::Audio(pcm(0x0102, FRAME_SAMPLES)))
        .await
        .unwrap();
    connection.send(VoiceCommand::Mute(true)).await.unwrap();
    connection
        .send(VoiceCommand::Audio(pcm(0x0102, FRAME_SAMPLES)))
        .await
        .unwrap();
    connection.send(VoiceCommand::Mute(false)).await.unwrap();

    assert_eq!(event(&connection).await, VoiceEvent::SpeechStarted);
    assert_eq!(event(&connection).await, VoiceEvent::SpeechEnded);
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "del_1".into(),
            proposal: VoiceToolProposal::Submit {
                prompt: "Run the test suite".into(),
            },
        })
    );
    connection
        .send(VoiceCommand::ToolResult(VoiceToolResult {
            call_id: "del_1".into(),
            outcome: VoiceToolOutcome::Accepted {
                work_id: "work_42".into(),
            },
        }))
        .await
        .unwrap();

    assert_eq!(event(&connection).await, VoiceEvent::SpeechStarted);
    assert_eq!(event(&connection).await, VoiceEvent::SpeechStarted);
    assert_eq!(event(&connection).await, VoiceEvent::SpeechEnded);
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "del_2".into(),
            proposal: VoiceToolProposal::Steer {
                work_id: "current".into(),
                prompt: "use the Mac".into(),
            },
        })
    );
    connection
        .send(VoiceCommand::ToolResult(VoiceToolResult {
            call_id: "del_2".into(),
            outcome: VoiceToolOutcome::Accepted {
                work_id: "work_43".into(),
            },
        }))
        .await
        .unwrap();
    assert_eq!(event(&connection).await, VoiceEvent::SpeechStarted);
    assert_eq!(event(&connection).await, VoiceEvent::SpeechEnded);
    let expected_audio = pcm(0x0321, FRAME_SAMPLES);
    match event(&connection).await {
        VoiceEvent::Audio { pcm, .. } => assert_eq!(pcm, expected_audio),
        other => panic!("expected audio, got {other:?}"),
    }

    connection.send(VoiceCommand::Close).await.unwrap();
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Closed(VoiceClose::Client)
    );
    assert_eq!(timeout(WAIT, connection.recv()).await.unwrap(), None);
    timeout(WAIT, server).await.unwrap().unwrap();
}

#[compio::test]
async fn openai_live_preview_sample_omits_delegation_and_completes() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        let start = wire(&mut peer).await;
        assert_eq!(start["type"], "session.start");
        assert_eq!(start["session"]["model"], "gpt-live-1");
        assert!(start["session"].get("delegation").is_none());
        send_json(
            &mut peer,
            json!({
                "type": "session.started",
                "event_id": "evt_started_2",
                "session": {"id": "live_preview", "model": "gpt-live-1", "status": "active"}
            }),
        )
        .await;
        let commentary = wire(&mut peer).await;
        assert_eq!(commentary["type"], "session.commentary.append");
        assert!(commentary["delegation_id"].is_null());
        assert_eq!(commentary["content"], "Open Build Settings.");
        let audio = pcm(0x0405, FRAME_SAMPLES);
        send_json(
            &mut peer,
            json!({
                "type": "session.output_audio.delta",
                "delta": encode_b64(&audio)
            }),
        )
        .await;
        send_json(&mut peer, json!({"type": "session.output_audio.done"})).await;
        let _ = timeout(WAIT, peer.next()).await;
    });

    let mut cfg = config(addr, "gpt-live-1");
    cfg.voice = Some("marin".into());
    cfg.sample = Some("Open Build Settings.".into());
    let connection = open(cfg).await;
    assert!(matches!(event(&connection).await, VoiceEvent::Audio { .. }));
    assert_eq!(event(&connection).await, VoiceEvent::SampleDone);
    connection.send(VoiceCommand::Close).await.unwrap();
    let _ = timeout(WAIT, server).await;
}

#[compio::test]
async fn openai_live_rejects_wrong_path_and_non_normal_speed() {
    let (_listener, addr) = listener().await;
    let wrong_path = VoiceConfig::new(
        Provider::OpenAILive,
        format!("ws://{addr}/v1/realtime"),
        MODEL,
    );
    assert_eq!(
        connect(wrong_path, Credential::value(KEY)).await.err(),
        Some(VoiceError::InvalidConfig)
    );
    let mut bad_speed = config(addr, MODEL);
    bad_speed.speed_percent = Some(115);
    assert_eq!(
        connect(bad_speed, Credential::value(KEY)).await.err(),
        Some(VoiceError::InvalidConfig)
    );
}
