use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use compio::net::{TcpListener, TcpStream};
use compio::time::timeout;
use compio_ws::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{Message, handshake::server},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use ycoding_ai::{
    auth::Credential,
    voice::{
        self, Provider, VoiceClose, VoiceCommand, VoiceConfig, VoiceConnection, VoiceError,
        VoiceEvent, VoiceToolCall, VoiceToolOutcome, VoiceToolProposal, VoiceToolResult,
        VoiceUsage,
    },
};

const KEY: &str = "synthetic-realtime-key";
const MODEL: &str = "gpt-realtime-2.1";
const QUIET: Duration = Duration::from_millis(40);
const PCM: [u8; 4] = [0x34, 0x12, 0xcc, 0xed];
const PCM_BASE64: &str = "NBLM7Q==";
const FRAME_BLOCK_BASE64: &str = "NBLM7TQSzO00Eszt";

type Peer = WebSocketStream<TcpStream>;

struct AssertHeaders;

impl server::Callback for AssertHeaders {
    fn on_request(
        self,
        request: &server::Request,
        response: server::Response,
    ) -> Result<server::Response, server::ErrorResponse> {
        assert_eq!(request.uri().path(), "/v1/realtime");
        assert_eq!(request.uri().query(), Some("model=gpt-realtime-2.1"));
        assert_eq!(request.headers()["authorization"], format!("Bearer {KEY}"));
        assert!(!request.headers().contains_key("openai-beta"));
        Ok(response)
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    timeout(Duration::from_secs(8), future)
        .await
        .expect("loopback step did not complete")
}

async fn fixture() -> (TcpListener, VoiceConfig) {
    let listener = within(TcpListener::bind("127.0.0.1:0")).await.unwrap();
    let mut config = VoiceConfig::new(
        Provider::OpenAIRealtime,
        format!("ws://{}/v1/realtime", listener.local_addr().unwrap()),
        MODEL,
    );
    config.instructions = Some("Answer in short sentences.".into());
    config.voice = Some("marin".into());
    (listener, config)
}

async fn peer(listener: TcpListener) -> Peer {
    let (tcp, _) = within(listener.accept()).await.unwrap();
    within(accept_hdr_async(tcp, AssertHeaders)).await.unwrap()
}

async fn send(peer: &mut Peer, mut message: Value) {
    static EVENTS: AtomicU64 = AtomicU64::new(0);
    message["event_id"] = json!(format!("event_{}", EVENTS.fetch_add(1, Ordering::Relaxed)));
    within(peer.send(Message::Text(message.to_string().into())))
        .await
        .unwrap();
}

async fn receive(peer: &mut Peer) -> Value {
    let frame = within(peer.next()).await.unwrap().unwrap();
    serde_json::from_str(&frame.into_text().unwrap()).unwrap()
}

async fn expect_wire(peer: &mut Peer, expected: Value) {
    assert_eq!(receive(peer).await, expected);
}

fn session(event: &str) -> Value {
    json!({"type":event,"session":{
        "id":"sess_test","object":"realtime.session","type":"realtime","model":MODEL,
        "audio":{
            "input":{"format":{"type":"audio/pcm","rate":24000},"turn_detection":{
                "type":"server_vad","create_response":false,"interrupt_response":false
            }},
            "output":{"format":{"type":"audio/pcm","rate":24000},"voice":"marin"}
        },"output_modalities":["audio"]
    }})
}

async fn before_ack(peer: &mut Peer) {
    assert!(timeout(QUIET, peer.next()).await.is_err());
    send(peer, session("session.created")).await;
    let mut update = receive(peer).await;
    let tools = update["session"]
        .as_object_mut()
        .unwrap()
        .remove("tools")
        .unwrap();
    assert_eq!(
        update,
        json!({"type":"session.update","session":{
            "type":"realtime","instructions":"Answer in short sentences.","output_modalities":["audio"],
            "audio":{
                "input":{"format":{"type":"audio/pcm","rate":24000},"turn_detection":{
                    "type":"server_vad","create_response":false,"interrupt_response":false
                }},
                "output":{"format":{"type":"audio/pcm","rate":24000},"voice":"marin"}
            },"tool_choice":"auto"
        }})
    );
    let tools = tools.as_array().unwrap();
    assert_eq!(tools.len(), 4);
    for (name, properties) in [
        ("submit", &["prompt"] as &[&str]),
        ("steer", &["work_id", "prompt"]),
        ("status", &["work_id"]),
        ("cancel_specific", &["work_id"]),
    ] {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        assert_eq!(tool["type"], "function");
        assert_eq!(tool["parameters"]["type"], "object");
        assert_eq!(tool["parameters"]["additionalProperties"], false);
        let required = tool["parameters"]["required"].as_array().unwrap();
        let schemas = tool["parameters"]["properties"].as_object().unwrap();
        assert_eq!(required.len(), properties.len());
        assert_eq!(schemas.len(), properties.len());
        for property in properties {
            assert!(required.iter().any(|entry| entry == *property));
            assert_eq!(schemas[*property]["type"], "string");
        }
    }
}

async fn handshake(peer: &mut Peer) {
    before_ack(peer).await;
    send(peer, session("session.updated")).await;
}

async fn connect(config: VoiceConfig) -> VoiceConnection {
    within(voice::connect(config, Credential::value(KEY)))
        .await
        .unwrap()
}

async fn command(client: &VoiceConnection, value: VoiceCommand) {
    within(client.send(value)).await.unwrap();
}

async fn next(client: &VoiceConnection) -> VoiceEvent {
    within(client.recv()).await.expect("voice event")
}

async fn close_from_client(client: &VoiceConnection) {
    command(client, VoiceCommand::Close).await;
    assert!(matches!(
        next(client).await,
        VoiceEvent::Closed(VoiceClose::Client)
    ));
    assert!(within(client.recv()).await.is_none());
}

async fn close_frame(peer: &mut Peer) {
    let frame = within(peer.next()).await;
    assert!(
        matches!(frame, Some(Ok(Message::Close(_)))),
        "expected close frame, got {frame:?}"
    );
}

async fn started(peer: &mut Peer, response_id: &str) {
    send(
        peer,
        json!({"type":"response.created","response":{
            "id":response_id,"status":"in_progress","output":[]
        }}),
    )
    .await;
}

async fn speech(peer: &mut Peer, event: &str, item_id: &str) {
    let offset = if event.ends_with("started") {
        "audio_start_ms"
    } else {
        "audio_end_ms"
    };
    let mut message = json!({"type":event,"item_id":item_id});
    message[offset] = json!(300);
    send(peer, message).await;
}

async fn committed(peer: &mut Peer, item_id: &str) {
    send(
        peer,
        json!({
            "type":"input_audio_buffer.committed","item_id":item_id,"previous_item_id":null
        }),
    )
    .await;
}

async fn response_done(
    peer: &mut Peer,
    response: &str,
    status: &str,
    output: &[Value],
    usage: Value,
) {
    send(
        peer,
        json!({"type":"response.done","response":{
            "id":response,"status":status,"output":output,"usage":usage
        }}),
    )
    .await;
}

async fn audio(peer: &mut Peer, response: &str, item: &str, part: u64, bytes: &str) {
    send(
        peer,
        json!({
            "type":"response.output_audio.delta","response_id":response,"item_id":item,
            "output_index":0,"content_index":part,"delta":bytes
        }),
    )
    .await;
}

async fn expect_audio(client: &VoiceConnection, id: &str, expected: &[u8]) {
    assert!(
        matches!(next(client).await, VoiceEvent::Audio { output_id, pcm }
        if output_id == id && pcm == expected)
    );
}

async fn interrupt(client: &VoiceConnection, output_id: &str, played_samples: u64) {
    command(
        client,
        VoiceCommand::Interrupt {
            output_id: output_id.into(),
            played_samples,
        },
    )
    .await;
}

async fn expect_truncate(peer: &mut Peer, response: &str, item: &str, millis: u64) {
    expect_wire(
        peer,
        json!({"type":"response.cancel","response_id":response,"event_id":format!("cancel_{response}")}),
    )
    .await;
    expect_wire(
        peer,
        json!({"type":"conversation.item.truncate","item_id":item,
        "content_index":0,"audio_end_ms":millis}),
    )
    .await;
}

#[compio::test]
async fn realtime_handshake_gates_audio_and_keeps_pcm16le_and_lifecycle_on_wire() {
    let (listener, config) = fixture().await;
    let (updated, updating) = async_channel::bounded(1);
    let (allow_ack, allowed) = async_channel::bounded(1);
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        before_ack(&mut peer).await;
        started(&mut peer, "too_early").await;
        audio(&mut peer, "too_early", "early_item", 0, "not-base64").await;
        speech(
            &mut peer,
            "input_audio_buffer.speech_started",
            "early_speech",
        )
        .await;
        within(updated.send(())).await.unwrap();
        within(allowed.recv()).await.unwrap();
        send(&mut peer, session("session.updated")).await;
        expect_wire(
            &mut peer,
            json!({"type":"input_audio_buffer.append","audio":FRAME_BLOCK_BASE64.repeat(80)}),
        )
        .await;
        expect_wire(&mut peer, json!({"type":"input_audio_buffer.commit"})).await;
        committed(&mut peer, "user_one").await;
        expect_wire(&mut peer, json!({"type":"response.create"})).await;
        started(&mut peer, "response_one").await;
        audio(&mut peer, "response_one", "audio_one", 0, PCM_BASE64).await;
        send(
            &mut peer,
            json!({"type":"response.output_audio.done","response_id":"response_one",
            "item_id":"audio_one","output_index":0,"content_index":0}),
        )
        .await;
        response_done(&mut peer, "response_one", "completed", &[], Value::Null).await;
        close_frame(&mut peer).await;
    });
    let mut connecting = compio::runtime::spawn(connect(config));
    within(updating.recv()).await.unwrap();
    assert!(timeout(QUIET, &mut connecting).await.is_err());
    within(allow_ack.send(())).await.unwrap();
    let client = within(connecting).await.unwrap();

    command(&client, VoiceCommand::Mute(true)).await;
    command(&client, VoiceCommand::Audio(PCM.repeat(240))).await;
    command(&client, VoiceCommand::EndInput).await;
    command(&client, VoiceCommand::Mute(false)).await;
    command(&client, VoiceCommand::Audio(PCM.repeat(240))).await;
    command(&client, VoiceCommand::EndInput).await;
    command(&client, VoiceCommand::EndInput).await;
    expect_audio(&client, "audio_one", &PCM).await;
    close_from_client(&client).await;
    within(server).await.unwrap();
}

#[compio::test]
async fn realtime_interrupt_uses_active_response_current_item_and_played_samples() {
    let (listener, config) = fixture().await;
    let full = "AAAA".repeat(320);
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        handshake(&mut peer).await;
        started(&mut peer, "response_one").await;
        audio(&mut peer, "response_one", "first_audio", 0, &full).await;
        audio(
            &mut peer,
            "response_one",
            "first_audio",
            1,
            "ignore-wrong-index",
        )
        .await;
        audio(
            &mut peer,
            "response_one",
            "stale_item",
            0,
            "ignore-wrong-item",
        )
        .await;
        speech(&mut peer, "input_audio_buffer.speech_started", "barge_in").await;
        speech(&mut peer, "input_audio_buffer.speech_started", "barge_in").await;
        expect_truncate(&mut peer, "response_one", "first_audio", 10).await;
        audio(
            &mut peer,
            "response_one",
            "first_audio",
            0,
            "ignore-interrupted-response",
        )
        .await;
        speech(&mut peer, "input_audio_buffer.speech_stopped", "barge_in").await;
        committed(&mut peer, "barge_in").await;
        response_done(
            &mut peer,
            "response_one",
            "completed",
            &[tool(
                "stale_tool_item",
                "stale_tool_call",
                "submit",
                r#"{"prompt":"old response"}"#,
                "completed",
            )],
            Value::Null,
        )
        .await;
        expect_wire(&mut peer, json!({"type":"response.create"})).await;
        started(&mut peer, "response_two").await;
        audio(
            &mut peer,
            "response_one",
            "first_audio",
            0,
            "ignore-old-generation",
        )
        .await;
        audio(&mut peer, "response_two", "second_audio", 0, &full).await;
        audio(&mut peer, "response_two", "second_audio", 0, PCM_BASE64).await;
        expect_truncate(&mut peer, "response_two", "second_audio", 20).await;
        response_done(
            &mut peer,
            "response_two",
            "cancelled",
            &[],
            json!({"output_tokens":12}),
        )
        .await;
        close_frame(&mut peer).await;
    });
    let client = connect(config).await;
    expect_audio(&client, "first_audio", &[0; 960]).await;
    assert!(matches!(next(&client).await, VoiceEvent::SpeechStarted));
    interrupt(&client, "stale_item", u64::MAX).await;
    interrupt(&client, "first_audio", 241).await;
    assert!(
        matches!(next(&client).await, VoiceEvent::OutputInterrupted { output_id }
        if output_id == "first_audio")
    );
    assert!(matches!(next(&client).await, VoiceEvent::SpeechEnded));
    expect_audio(&client, "second_audio", &[0; 960]).await;
    interrupt(&client, "first_audio", 100).await;
    assert_eq!(
        within(client.send(VoiceCommand::Interrupt {
            output_id: "second_audio".into(),
            played_samples: 481,
        }))
        .await,
        Err(VoiceError::InvalidAudio)
    );
    interrupt(&client, "second_audio", 480).await;
    assert!(
        matches!(next(&client).await, VoiceEvent::OutputInterrupted { output_id }
        if output_id == "second_audio")
    );
    assert_eq!(
        next(&client).await,
        VoiceEvent::Usage(VoiceUsage {
            output_tokens: Some(12),
            ..VoiceUsage::default()
        })
    );
    close_from_client(&client).await;
    within(server).await.unwrap();
}

#[compio::test]
async fn realtime_prior_playback_stays_addressable_until_next_audio_is_emitted() {
    let (listener, config) = fixture().await;
    let (buffered, buffering) = async_channel::bounded(1);
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        handshake(&mut peer).await;
        started(&mut peer, "prior_response").await;
        audio(
            &mut peer,
            "prior_response",
            "prior_audio",
            0,
            &"AAAA".repeat(320),
        )
        .await;
        response_done(&mut peer, "prior_response", "completed", &[], Value::Null).await;
        committed(&mut peer, "new_user").await;
        expect_wire(&mut peer, json!({"type":"response.create"})).await;
        started(&mut peer, "current_response").await;
        audio(
            &mut peer,
            "current_response",
            "current_audio",
            0,
            PCM_BASE64,
        )
        .await;
        within(peer.send(Message::Ping(vec![7].into())))
            .await
            .unwrap();
        assert!(
            matches!(within(peer.next()).await, Some(Ok(Message::Pong(bytes))) if bytes.as_ref() == [7])
        );
        within(buffered.send(())).await.unwrap();
        expect_wire(
            &mut peer,
            json!({"type":"conversation.item.truncate","item_id":"prior_audio",
            "content_index":0,"audio_end_ms":1}),
        )
        .await;
        response_done(
            &mut peer,
            "current_response",
            "completed",
            &[],
            json!({"output_tokens":1}),
        )
        .await;
        close_frame(&mut peer).await;
    });
    let client = connect(config).await;
    expect_audio(&client, "prior_audio", &[0; 960]).await;
    within(buffering.recv()).await.unwrap();
    interrupt(&client, "prior_audio", 24).await;
    assert_eq!(
        next(&client).await,
        VoiceEvent::OutputInterrupted {
            output_id: "prior_audio".into()
        }
    );
    expect_audio(&client, "current_audio", &PCM).await;
    assert_eq!(
        next(&client).await,
        VoiceEvent::Usage(VoiceUsage {
            output_tokens: Some(1),
            ..VoiceUsage::default()
        })
    );
    interrupt(&client, "prior_audio", u64::MAX).await;
    close_from_client(&client).await;
    within(server).await.unwrap();
}

#[compio::test]
async fn realtime_new_speech_cancels_unheard_generation_and_continues_after_commit() {
    let (listener, config) = fixture().await;
    let (provider_close, may_close) = async_channel::bounded(1);
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        handshake(&mut peer).await;
        started(&mut peer, "unheard_response").await;
        speech(&mut peer, "input_audio_buffer.speech_started", "turn_two").await;
        expect_wire(
            &mut peer,
            json!({"type":"response.cancel","response_id":"unheard_response","event_id":"cancel_unheard_response"}),
        )
        .await;
        audio(&mut peer, "unheard_response", "unheard_item", 0, PCM_BASE64).await;
        speech(&mut peer, "input_audio_buffer.speech_stopped", "turn_two").await;
        committed(&mut peer, "turn_two").await;
        assert!(timeout(QUIET, peer.next()).await.is_err());
        response_done(
            &mut peer,
            "unheard_response",
            "cancelled",
            &[json!({
                "type":"message","role":"assistant","id":"unheard_item","status":"incomplete",
                "content":[{"type":"output_audio"}]
            })],
            Value::Null,
        )
        .await;
        expect_wire(
            &mut peer,
            json!({"type":"conversation.item.truncate","item_id":"unheard_item",
            "content_index":0,"audio_end_ms":0}),
        )
        .await;
        expect_wire(&mut peer, json!({"type":"response.create"})).await;
        started(&mut peer, "next_response").await;
        send(
            &mut peer,
            json!({"type":"error","error":{
                "type":"invalid_request_error","code":"response_cancel_not_active",
                "event_id":"cancel_unheard_response","message":"Generation already settled"
            }}),
        )
        .await;
        let bytes = "AAAA".repeat(320);
        audio(&mut peer, "next_response", "next_item", 0, &bytes).await;
        response_done(
            &mut peer,
            "next_response",
            "completed",
            &[tool(
                "late_item",
                "late_call",
                "status",
                r#"{"work_id":"work_123"}"#,
                "completed",
            )],
            json!({"output_tokens":1}),
        )
        .await;
        expect_wire(
            &mut peer,
            json!({"type":"conversation.item.truncate","item_id":"next_item",
            "content_index":0,"audio_end_ms":1}),
        )
        .await;
        expect_rejection(&mut peer, "late_call").await;
        within(may_close.recv()).await.unwrap();
        within(peer.close(None)).await.unwrap();
    });
    let client = connect(config).await;
    assert_eq!(next(&client).await, VoiceEvent::SpeechStarted);
    assert_eq!(next(&client).await, VoiceEvent::SpeechEnded);
    expect_audio(&client, "next_item", &[0; 960]).await;
    expect_status_call(&client, "late_call").await;
    assert_eq!(
        next(&client).await,
        VoiceEvent::Usage(VoiceUsage {
            output_tokens: Some(1),
            ..VoiceUsage::default()
        })
    );
    interrupt(&client, "next_item", 25).await;
    assert_eq!(
        next(&client).await,
        VoiceEvent::OutputInterrupted {
            output_id: "next_item".into()
        }
    );
    expect_cancelled(&client, "late_call").await;
    within(provider_close.send(())).await.unwrap();
    assert_eq!(
        next(&client).await,
        VoiceEvent::Closed(VoiceClose::Provider)
    );
    assert!(within(client.recv()).await.is_none());
    within(server).await.unwrap();
}

fn tool(item: &str, call: &str, name: &str, arguments: &str, status: &str) -> Value {
    json!({"type":"function_call","id":item,"call_id":call,"name":name,
        "arguments":arguments,"status":status})
}

async fn tool_done(peer: &mut Peer, response: &str, index: u64, item: &Value) {
    send(
        peer,
        json!({"type":"response.output_item.done","response_id":response,
        "output_index":index,"item":item}),
    )
    .await;
}

async fn expect_output(peer: &mut Peer, id: &str, value: Value) {
    let output = receive(peer).await;
    let body: Value = serde_json::from_str(output["item"]["output"].as_str().unwrap()).unwrap();
    assert_eq!(body, value);
    assert_eq!(
        output,
        json!({"type":"conversation.item.create","item":{
            "type":"function_call_output","call_id":id,"output":output["item"]["output"]
        }})
    );
}

async fn expect_status_call(client: &VoiceConnection, id: &str) {
    assert_eq!(
        next(client).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: id.into(),
            proposal: VoiceToolProposal::Status {
                work_id: "work_123".into()
            },
        })
    );
}

async fn expect_rejection(peer: &mut Peer, id: &str) {
    expect_output(
        peer,
        id,
        json!({"outcome":"rejected", "reason":"interrupted"}),
    )
    .await;
}

async fn expect_cancelled(client: &VoiceConnection, id: &str) {
    assert_eq!(
        next(client).await,
        VoiceEvent::ToolCancelled { call_id: id.into() }
    );
    assert_eq!(
        within(client.send(VoiceCommand::ToolResult(VoiceToolResult {
            call_id: id.into(),
            outcome: VoiceToolOutcome::Status {
                work_id: "work_123".into(),
                status: "running".into(),
            },
        })))
        .await,
        Err(VoiceError::InvalidToolResult)
    );
}

#[compio::test]
async fn realtime_tools_require_completed_items_and_response_and_settle_once() {
    let (listener, config) = fixture().await;
    let (seen, pending) = async_channel::bounded(1);
    let (finish, completing) = async_channel::bounded(1);
    let (allow_speech, speech_allowed) = async_channel::bounded(1);
    let (restarted, restarting) = async_channel::bounded(1);
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        handshake(&mut peer).await;
        let discarded = tool(
            "dropped_item",
            "dropped_call",
            "submit",
            r#"{"prompt":"uncertain"}"#,
            "completed",
        );
        started(&mut peer, "incomplete_response").await;
        tool_done(&mut peer, "incomplete_response", 0, &discarded).await;
        response_done(
            &mut peer,
            "incomplete_response",
            "incomplete",
            &[discarded],
            Value::Null,
        )
        .await;
        started(&mut peer, "tools_response").await;
        send(&mut peer, json!({"type":"response.function_call_arguments.delta","response_id":"tools_response",
            "item_id":"delta_item","output_index":2,"call_id":"delta_call","delta":"{\"prompt\":\"uncertain\"}"})).await;
        send(&mut peer, json!({"type":"response.function_call_arguments.done","response_id":"tools_response",
            "item_id":"delta_item","output_index":2,"call_id":"delta_call","name":"submit","arguments":"{\"prompt\":\"uncertain\"}"})).await;
        let submit = tool(
            "submit_item",
            "submit_call",
            "submit",
            r#"{"prompt":"check the numbers"}"#,
            "completed",
        );
        let status = tool(
            "status_item",
            "status_call",
            "status",
            r#"{"work_id":"work_123"}"#,
            "completed",
        );
        let partial = tool(
            "partial_item",
            "partial_call",
            "submit",
            r#"{"prompt":"not complete"}"#,
            "incomplete",
        );
        tool_done(&mut peer, "tools_response", 0, &submit).await;
        tool_done(&mut peer, "tools_response", 0, &submit).await;
        tool_done(&mut peer, "tools_response", 1, &status).await;
        tool_done(&mut peer, "tools_response", 2, &partial).await;
        within(seen.send(())).await.unwrap();
        within(completing.recv()).await.unwrap();
        let usage = json!({"input_tokens":18,"output_tokens":7,"total_tokens":25,
            "input_token_details":{"cached_tokens":3,"audio_tokens":5},
            "output_token_details":{"audio_tokens":2},"raw_extra":"do not expose"});
        let output = [submit, status, partial];
        response_done(
            &mut peer,
            "tools_response",
            "completed",
            &output,
            usage.clone(),
        )
        .await;
        response_done(&mut peer, "tools_response", "completed", &output, usage).await;
        expect_output(
            &mut peer,
            "submit_call",
            json!({"outcome":"accepted","work_id":"work_456"}),
        )
        .await;
        expect_output(
            &mut peer,
            "status_call",
            json!({"outcome":"status","status":"running","work_id":"work_123"}),
        )
        .await;
        expect_wire(&mut peer, json!({"type":"response.create"})).await;
        started(&mut peer, "followup_response").await;
        response_done(
            &mut peer,
            "followup_response",
            "completed",
            &[tool(
                "followup_item",
                "followup_call",
                "status",
                r#"{"work_id":"work_123"}"#,
                "completed",
            )],
            Value::Null,
        )
        .await;
        within(speech_allowed.recv()).await.unwrap();
        speech(&mut peer, "input_audio_buffer.speech_started", "next_user").await;
        expect_rejection(&mut peer, "followup_call").await;
        speech(&mut peer, "input_audio_buffer.speech_stopped", "next_user").await;
        committed(&mut peer, "next_user").await;
        expect_wire(&mut peer, json!({"type":"response.create"})).await;
        within(restarted.send(())).await.unwrap();
        close_frame(&mut peer).await;
    });
    let client = connect(config).await;
    within(pending.recv()).await.unwrap();
    assert!(timeout(QUIET, client.recv()).await.is_err());
    within(finish.send(())).await.unwrap();
    let (mut got_submit, mut got_status, mut got_usage) = (false, false, false);
    for _ in 0..3 {
        match next(&client).await {
            VoiceEvent::ToolCall(VoiceToolCall {
                call_id,
                proposal: VoiceToolProposal::Submit { prompt },
            }) => {
                assert!(!got_submit);
                assert_eq!(call_id, "submit_call");
                assert_eq!(prompt, "check the numbers");
                got_submit = true;
            }
            VoiceEvent::ToolCall(VoiceToolCall {
                call_id,
                proposal: VoiceToolProposal::Status { work_id },
            }) => {
                assert!(!got_status);
                assert_eq!(call_id, "status_call");
                assert_eq!(work_id, "work_123");
                got_status = true;
            }
            VoiceEvent::Usage(VoiceUsage {
                input_tokens: Some(18),
                output_tokens: Some(7),
                total_tokens: Some(25),
                cached_input_tokens: Some(3),
                input_audio_tokens: Some(5),
                output_audio_tokens: Some(2),
            }) => {
                assert!(!got_usage);
                got_usage = true;
            }
            other => panic!("unexpected voice event: {other:?}"),
        }
    }
    assert!(got_submit && got_status && got_usage);
    let accepted = || {
        VoiceCommand::ToolResult(VoiceToolResult {
            call_id: "submit_call".into(),
            outcome: VoiceToolOutcome::Accepted {
                work_id: "work_456".into(),
            },
        })
    };
    command(&client, accepted()).await;
    assert_eq!(
        within(client.send(accepted())).await,
        Err(VoiceError::InvalidToolResult)
    );
    command(
        &client,
        VoiceCommand::ToolResult(VoiceToolResult {
            call_id: "status_call".into(),
            outcome: VoiceToolOutcome::Status {
                work_id: "work_123".into(),
                status: "running".into(),
            },
        }),
    )
    .await;
    expect_status_call(&client, "followup_call").await;
    within(allow_speech.send(())).await.unwrap();
    assert_eq!(next(&client).await, VoiceEvent::SpeechStarted);
    expect_cancelled(&client, "followup_call").await;
    assert_eq!(next(&client).await, VoiceEvent::SpeechEnded);
    within(restarting.recv()).await.unwrap();
    close_from_client(&client).await;
    within(server).await.unwrap();
}

#[compio::test]
async fn realtime_invalid_completed_tool_blocks_valid_sibling() {
    let (listener, config) = fixture().await;
    let (release, may_finish) = async_channel::bounded(1);
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        handshake(&mut peer).await;
        started(&mut peer, "batch_response").await;
        let valid = tool(
            "valid_item",
            "valid_call",
            "submit",
            r#"{"prompt":"check this"}"#,
            "completed",
        );
        let invalid = tool(
            "invalid_item",
            "invalid_call",
            "cancel_specific",
            r#"{"work_id":"work_123","also_cancel_all":true}"#,
            "completed",
        );
        tool_done(&mut peer, "batch_response", 0, &valid).await;
        tool_done(&mut peer, "batch_response", 1, &invalid).await;
        response_done(
            &mut peer,
            "batch_response",
            "completed",
            &[valid, invalid],
            Value::Null,
        )
        .await;
        within(may_finish.recv()).await.unwrap();
    });
    let client = connect(config).await;
    assert_eq!(next(&client).await, VoiceEvent::Error(VoiceError::Protocol));
    assert!(within(client.recv()).await.is_none());
    within(release.send(())).await.unwrap();
    within(server).await.unwrap();
}

#[compio::test]
async fn realtime_provider_errors_are_typed_and_do_not_echo_payload() {
    let (listener, config) = fixture().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        before_ack(&mut peer).await;
        send(
            &mut peer,
            json!({"type":"error","error":{
                "type":"invalid_request_error","code":"invalid_api_key","message":KEY,
                "event_id":"private-request-test"
            }}),
        )
        .await;
    });
    let error = match within(voice::connect(config, Credential::value(KEY))).await {
        Ok(_) => panic!("provider rejected setup but connection reported ready"),
        Err(error) => error,
    };
    assert!(matches!(error, VoiceError::Authentication));
    let shown = format!("{error} {error:?}");
    assert!(!shown.contains(KEY));
    assert!(!shown.contains("private-request-test"));
    within(server).await.unwrap();
}

#[compio::test]
async fn realtime_sample_preview_is_output_only_with_selected_voice_and_speed() {
    let (listener, mut config) = fixture().await;
    config.voice = Some("cedar".into());
    config.speed_percent = Some(125);
    config.sample = Some("Open Build Settings.".into());
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(listener).await;
        send(&mut peer, session("session.created")).await;
        expect_wire(
            &mut peer,
            json!({"type":"session.update","session":{
                "type":"realtime","instructions":"Answer in short sentences.","output_modalities":["audio"],
                "audio":{
                    "input":{"format":{"type":"audio/pcm","rate":24000},"turn_detection":null},
                    "output":{"format":{"type":"audio/pcm","rate":24000},"voice":"cedar","speed":1.25}
                }
            }}),
        )
        .await;
        send(&mut peer, session("session.updated")).await;
        expect_wire(
            &mut peer,
            json!({"type":"conversation.item.create","item":{
                "type":"message","role":"user","content":[{"type":"input_text","text":"Open Build Settings."}]
            }}),
        )
        .await;
        expect_wire(&mut peer, json!({"type":"response.create"})).await;
        started(&mut peer, "sample").await;
        audio(&mut peer, "sample", "sample_audio", 0, PCM_BASE64).await;
        send(
            &mut peer,
            json!({"type":"response.output_audio.done","response_id":"sample",
            "item_id":"sample_audio","output_index":0,"content_index":0}),
        )
        .await;
        response_done(&mut peer, "sample", "completed", &[], Value::Null).await;
        close_frame(&mut peer).await;
    });
    let client = connect(config).await;
    expect_audio(&client, "sample_audio", &PCM).await;
    assert_eq!(next(&client).await, VoiceEvent::SampleDone);
    close_from_client(&client).await;
    within(server).await.unwrap();
}
