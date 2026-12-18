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
        FRAME_SAMPLES, Provider, VoiceClose, VoiceCommand, VoiceConfig, VoiceConnection,
        VoiceError, VoiceEvent, VoiceToolCall, VoiceToolOutcome, VoiceToolProposal,
        VoiceToolResult, VoiceUsage, connect,
    },
};

const KEY: &str = "synthetic-gemini-credential";
const PATH: &str = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const LEGACY: &str = "gemini-3.1-flash-live-preview";
const MODERN: &str = "gemini-4-live";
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
        assert_eq!(request.headers()["x-goog-api-key"], KEY);
        assert!(!request.headers().contains_key("authorization"));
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
    VoiceConfig::new(Provider::GeminiLive, format!("ws://{addr}{PATH}"), model)
}

async fn open(config: VoiceConfig) -> VoiceConnection {
    timeout(WAIT, connect(config, Credential::value(KEY)))
        .await
        .expect("voice setup did not settle")
        .expect("Gemini voice setup failed")
}

async fn next_message(peer: &mut Peer) -> Message {
    timeout(WAIT, peer.next())
        .await
        .expect("no client WebSocket message")
        .expect("client socket closed before message")
        .expect("client WebSocket receive failed")
}

async fn wire(peer: &mut Peer) -> Value {
    let msg = next_message(peer).await;
    assert!(msg.is_text());
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}

async fn send_json(peer: &mut Peer, value: Value) {
    peer.send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

async fn ready(peer: &mut Peer) {
    peer.send(Message::Binary(
        br#"{"setupComplete":{}}"#.as_slice().into(),
    ))
    .await
    .unwrap();
}

async fn event(connection: &VoiceConnection) -> VoiceEvent {
    timeout(WAIT, connection.recv())
        .await
        .expect("no Gemini voice event")
        .expect("Gemini voice stream ended before event")
}

async fn ended(connection: &VoiceConnection) {
    assert_eq!(timeout(WAIT, connection.recv()).await.unwrap(), None);
    assert_eq!(
        connection.send(VoiceCommand::EndInput).await,
        Err(VoiceError::Closed)
    );
}

async fn send(connection: &VoiceConnection, command: VoiceCommand) {
    timeout(WAIT, connection.send(command))
        .await
        .unwrap()
        .unwrap();
}

fn pcm(sample: i16, count: usize) -> Vec<u8> {
    sample.to_le_bytes().repeat(count)
}

fn base64(bytes: &[u8]) -> String {
    let symbols = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bits: Vec<_> = bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |n| (byte >> n) & 1))
        .collect();
    let mut text: String = bits
        .chunks(6)
        .map(|chunk| {
            let value = chunk
                .iter()
                .fold(0, |acc, bit| (acc << 1) | usize::from(*bit));
            symbols[value << (6 - chunk.len())] as char
        })
        .collect();
    while !text.len().is_multiple_of(4) {
        text.push('=');
    }
    text
}

fn audio_in(sample: i16) -> Value {
    audio_input_wire(&pcm(sample, 320))
}

fn audio_input_wire(pcm: &[u8]) -> Value {
    json!({"realtimeInput":{"audio":{
        "mimeType":"audio/pcm;rate=16000", "data":base64(pcm),
    }}})
}

fn audio_out(pcm: &[u8]) -> Value {
    json!({"serverContent":{"modelTurn":{"role":"model","parts":[
        {"inlineData":{"mimeType":"audio/pcm;rate=24000","data":base64(pcm)}}
    ]}}})
}

fn tool_call(calls: Value) -> Value {
    json!({"toolCall":{"functionCalls":calls}})
}

fn tool_result(call_id: &str) -> VoiceCommand {
    VoiceCommand::ToolResult(VoiceToolResult {
        call_id: call_id.into(),
        outcome: VoiceToolOutcome::Accepted {
            work_id: "fixture-work".into(),
        },
    })
}

fn assert_tools(setup: &mut Value, behavior: Option<&str>) {
    let tools = setup["setup"]
        .as_object_mut()
        .unwrap()
        .remove("tools")
        .unwrap();
    let tools = tools.as_array().unwrap();
    assert_eq!(tools.len(), 1);
    let functions = tools[0].as_object().unwrap();
    assert_eq!(functions.len(), 1);
    let functions = functions["functionDeclarations"].as_array().unwrap();
    assert_eq!(functions.len(), 4);
    let mut actual: Vec<_> = functions
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    actual.sort_unstable();
    assert_eq!(actual, ["cancel_specific", "status", "steer", "submit"]);
    for function in functions {
        let name = function["name"].as_str().unwrap();
        assert!(!function["description"].as_str().unwrap().is_empty());
        assert!(function.get("parameters").is_none());
        let parameters = &function["parametersJsonSchema"];
        assert_eq!(parameters["type"], "object");
        assert_eq!(parameters["additionalProperties"], false);
        let keys: &[&str] = match name {
            "submit" => &["prompt"],
            "steer" => &["prompt", "work_id"],
            _ => &["work_id"],
        };
        let mut required: Vec<_> = parameters["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|key| key.as_str().unwrap())
            .collect();
        required.sort_unstable();
        assert_eq!(required, keys);
        let properties = parameters["properties"].as_object().unwrap();
        assert_eq!(properties.len(), keys.len());
        for &key in keys {
            assert_eq!(properties[key]["type"], "string");
        }
        match behavior {
            Some(behavior) => assert_eq!(function["behavior"], behavior),
            None => assert!(function.get("behavior").is_none()),
        }
    }
}

#[compio::test]
async fn setup_audio_full_duplex_mute_end_input_and_usage() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        let mut setup = wire(&mut peer).await;
        assert_eq!(
            setup["setup"]["model"], "models/gemini-3.1-flash-live-preview",
            "Gemini Live sends the setup model resource first"
        );
        assert_tools(&mut setup, None);
        assert_eq!(
            setup,
            json!({"setup":{
                "model":"models/gemini-3.1-flash-live-preview",
                "generationConfig":{
                    "responseModalities":["AUDIO"],
                    "speechConfig":{"voiceConfig":{"prebuiltVoiceConfig":{"voiceName":"Kore"}}}
                },
                "systemInstruction":{"parts":[{"text":"Use short answers."}]},
                "realtimeInputConfig":{
                    "automaticActivityDetection":{"disabled":false}, "activityHandling":"START_OF_ACTIVITY_INTERRUPTS"
                }
            }})
        );
        ready(&mut peer).await;
        assert_eq!(wire(&mut peer).await, audio_in(-0x1357));
        send_json(
            &mut peer,
            json!({"voiceActivity":{"type":"ACTIVITY_START"}}),
        )
        .await;
        let audio = pcm(-0x2580, FRAME_SAMPLES);
        send_json(&mut peer, audio_out(&audio[..162])).await;
        send_json(&mut peer, audio_out(&audio[162..])).await;
        let weighted = [500i16.to_le_bytes(), 1300i16.to_le_bytes()]
            .concat()
            .repeat(160);
        assert_eq!(wire(&mut peer).await, audio_input_wire(&weighted));
        send_json(&mut peer, json!({"voiceActivity":{"type":"ACTIVITY_END"}})).await;
        send_json(&mut peer, json!({"serverContent":{"turnComplete":true},"usageMetadata":{
            "promptTokenCount":23,"responseTokenCount":13,"totalTokenCount":36,
            "promptTokensDetails":[{"modality":"TEXT","tokenCount":13},{"modality":"AUDIO","tokenCount":10}]
        }})).await;
        let end = json!({"realtimeInput":{"audioStreamEnd":true}});
        assert_eq!(wire(&mut peer).await, end);
        assert_eq!(wire(&mut peer).await, audio_in(0x1357));
        assert_eq!(wire(&mut peer).await, end);
        assert!(next_message(&mut peer).await.is_close());
    });
    let mut config = config(addr, LEGACY);
    config.instructions = Some("Use short answers.".into());
    config.voice = Some("Kore".into());
    let connection = open(config).await;
    assert_eq!(
        connection
            .send(VoiceCommand::Audio(pcm(7, FRAME_SAMPLES - 1)))
            .await,
        Err(VoiceError::InvalidAudio)
    );
    send(
        &connection,
        VoiceCommand::Audio(pcm(-0x1357, FRAME_SAMPLES)),
    )
    .await;
    assert_eq!(event(&connection).await, VoiceEvent::SpeechStarted);
    let VoiceEvent::Audio {
        output_id,
        pcm: actual,
    } = event(&connection).await
    else {
        panic!("expected provider audio")
    };
    assert!(!output_id.is_empty());
    assert!(actual == pcm(-0x2580, FRAME_SAMPLES));
    let patterned = [
        300i16.to_le_bytes(),
        900i16.to_le_bytes(),
        1500i16.to_le_bytes(),
    ]
    .concat()
    .repeat(160);
    send(&connection, VoiceCommand::Audio(patterned)).await;
    assert_eq!(event(&connection).await, VoiceEvent::SpeechEnded);
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Usage(VoiceUsage {
            input_tokens: Some(23),
            output_tokens: Some(13),
            total_tokens: Some(36),
            input_audio_tokens: Some(10),
            ..VoiceUsage::default()
        })
    );
    send(&connection, VoiceCommand::Mute(true)).await;
    send(&connection, VoiceCommand::Mute(true)).await;
    send(&connection, VoiceCommand::Audio(pcm(0x1248, FRAME_SAMPLES))).await;
    send(&connection, VoiceCommand::Mute(false)).await;
    send(&connection, VoiceCommand::Audio(pcm(0x1357, FRAME_SAMPLES))).await;
    send(&connection, VoiceCommand::EndInput).await;
    send(&connection, VoiceCommand::Close).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Closed(VoiceClose::Client)
    );
    ended(&connection).await;
    server.await.unwrap();
}

#[compio::test]
async fn manual_interrupt_revokes_current_output_and_pending_calls_without_fake_vad() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        assert_eq!(
            wire(&mut peer).await["setup"]["model"],
            "models/gemini-3.1-flash-live-preview"
        );
        ready(&mut peer).await;
        send_json(&mut peer, audio_out(&pcm(0x140, FRAME_SAMPLES + 7))).await;
        send_json(
            &mut peer,
            tool_call(json!([
                {"id":"call-1","name":"submit","args":{"prompt":"Start a task"}}
            ])),
        )
        .await;
        assert_eq!(wire(&mut peer).await, audio_in(0x142));
        send_json(&mut peer, audio_out(&pcm(0x144, FRAME_SAMPLES))).await;
        send_json(&mut peer, json!({"serverContent":{"interrupted":true}})).await;
        send_json(
            &mut peer,
            json!({"toolCallCancellation":{"ids":["call-1"]}}),
        )
        .await;
        send_json(&mut peer, json!({"serverContent":{"turnComplete":true}})).await;
        send_json(&mut peer, audio_out(&pcm(0x146, FRAME_SAMPLES))).await;
        assert!(next_message(&mut peer).await.is_close());
    });
    let connection = open(config(addr, LEGACY)).await;
    let VoiceEvent::Audio {
        output_id,
        pcm: first,
    } = event(&connection).await
    else {
        panic!("expected active output")
    };
    assert!(first == pcm(0x140, FRAME_SAMPLES));
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "call-1".into(),
            proposal: VoiceToolProposal::Submit {
                prompt: "Start a task".into()
            },
        })
    );
    assert_eq!(
        connection
            .send(VoiceCommand::Interrupt {
                output_id: output_id.clone(),
                played_samples: FRAME_SAMPLES as u64 + 1,
            })
            .await,
        Err(VoiceError::InvalidAudio)
    );
    send(
        &connection,
        VoiceCommand::Interrupt {
            output_id: output_id.clone(),
            played_samples: 119,
        },
    )
    .await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::OutputInterrupted {
            output_id: output_id.clone()
        }
    );
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCancelled {
            call_id: "call-1".into()
        }
    );
    assert_eq!(
        connection.send(tool_result("call-1")).await,
        Err(VoiceError::InvalidToolResult)
    );
    send(&connection, VoiceCommand::Audio(pcm(0x142, FRAME_SAMPLES))).await;
    let VoiceEvent::Audio {
        output_id: next_id,
        pcm: next,
    } = event(&connection).await
    else {
        panic!("expected clean next output")
    };
    assert_ne!(output_id, next_id);
    assert!(next == pcm(0x146, FRAME_SAMPLES));
    send(&connection, VoiceCommand::Close).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Closed(VoiceClose::Client)
    );
    server.await.unwrap();
}

#[compio::test]
async fn provider_barge_in_discards_unplayed_audio_and_stale_tool_results() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        assert_eq!(
            wire(&mut peer).await["setup"]["model"],
            format!("models/{LEGACY}")
        );
        ready(&mut peer).await;
        send_json(&mut peer, audio_out(&pcm(16, FRAME_SAMPLES + 11))).await;
        send_json(
            &mut peer,
            tool_call(json!([
                {"id":"overlapped","name":"status","args":{"work_id":"fixture-work"}}
            ])),
        )
        .await;
        assert_eq!(wire(&mut peer).await, audio_in(18));
        send_json(
            &mut peer,
            json!({"voiceActivity":{"type":"ACTIVITY_START"}}),
        )
        .await;
        send_json(
            &mut peer,
            json!({"serverContent":{"interrupted":true,
                "modelTurn":{"role":"model","parts":[{"inlineData":{
                    "mimeType":"audio/pcm;rate=24000", "data":base64(&pcm(20, FRAME_SAMPLES))
                }}]}
            }}),
        )
        .await;
        send_json(
            &mut peer,
            json!({"toolCallCancellation":{"ids":["overlapped"]}}),
        )
        .await;
        send_json(&mut peer, json!({"serverContent":{"turnComplete":true}})).await;
        send_json(&mut peer, audio_out(&pcm(-22, FRAME_SAMPLES))).await;
        assert!(next_message(&mut peer).await.is_close());
    });
    let connection = open(config(addr, LEGACY)).await;
    let VoiceEvent::Audio {
        output_id,
        pcm: first,
    } = event(&connection).await
    else {
        panic!("expected active output")
    };
    assert!(first == pcm(16, FRAME_SAMPLES));
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "overlapped".into(),
            proposal: VoiceToolProposal::Status {
                work_id: "fixture-work".into()
            },
        })
    );
    send(&connection, VoiceCommand::Audio(pcm(18, FRAME_SAMPLES))).await;
    assert_eq!(event(&connection).await, VoiceEvent::SpeechStarted);
    assert_eq!(
        event(&connection).await,
        VoiceEvent::OutputInterrupted {
            output_id: output_id.clone()
        }
    );
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCancelled {
            call_id: "overlapped".into()
        }
    );
    assert_eq!(
        connection.send(tool_result("overlapped")).await,
        Err(VoiceError::InvalidToolResult)
    );
    let VoiceEvent::Audio {
        output_id: next_id,
        pcm: next,
    } = event(&connection).await
    else {
        panic!("expected clean next output")
    };
    assert_ne!(output_id, next_id);
    assert!(next == pcm(-22, FRAME_SAMPLES));
    send(&connection, VoiceCommand::Close).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Closed(VoiceClose::Client)
    );
    server.await.unwrap();
}

#[compio::test]
async fn async_tool_responses_correlate_and_provider_cancels_only_named_pending_calls() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        let mut setup = wire(&mut peer).await;
        assert_eq!(setup["setup"]["model"], "models/gemini-4-live");
        assert_tools(&mut setup, Some("NON_BLOCKING"));
        ready(&mut peer).await;
        send_json(&mut peer, tool_call(json!([
            {"id":"drop-me","name":"submit","args":{"prompt":"Create task"}},
            {"id":"keep-me","name":"steer","args":{"work_id":"fixture-work","prompt":"Continue"}}
        ]))).await;
        send_json(&mut peer, audio_out(&pcm(-31, FRAME_SAMPLES))).await;
        assert_eq!(wire(&mut peer).await, audio_in(-198));
        send_json(
            &mut peer,
            json!({"toolCallCancellation":{"ids":["drop-me","unknown-call"]}}),
        )
        .await;
        let response = wire(&mut peer).await;
        assert_eq!(
            response,
            json!({"toolResponse":{"functionResponses":[{
                "id":"keep-me", "name":"steer", "response":{"outcome":"accepted","work_id":"fixture-work"}
            }]}})
        );
        assert!(next_message(&mut peer).await.is_close());
    });
    let mut config = config(addr, &format!("models/{MODERN}"));
    config.gemini_async_tools = true;
    let connection = open(config).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "drop-me".into(),
            proposal: VoiceToolProposal::Submit {
                prompt: "Create task".into()
            },
        })
    );
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "keep-me".into(),
            proposal: VoiceToolProposal::Steer {
                work_id: "fixture-work".into(),
                prompt: "Continue".into()
            },
        })
    );
    assert!(matches!(event(&connection).await, VoiceEvent::Audio { .. }));
    send(&connection, VoiceCommand::Audio(pcm(-198, FRAME_SAMPLES))).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCancelled {
            call_id: "drop-me".into()
        }
    );
    assert_eq!(
        connection.send(tool_result("drop-me")).await,
        Err(VoiceError::InvalidToolResult)
    );
    send(&connection, tool_result("keep-me")).await;
    assert_eq!(
        connection.send(tool_result("keep-me")).await,
        Err(VoiceError::InvalidToolResult)
    );
    send(&connection, VoiceCommand::Close).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Closed(VoiceClose::Client)
    );
    server.await.unwrap();
}

#[compio::test]
async fn malformed_mixed_tool_batch_fails_before_releasing_any_proposal() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        assert_eq!(
            wire(&mut peer).await["setup"]["model"],
            format!("models/{LEGACY}")
        );
        ready(&mut peer).await;
        send_json(
            &mut peer,
            tool_call(json!([
                {"id":"valid","name":"submit","args":{"prompt":"Start one task"}},
                {"id":"invalid","name":"status","args":{"work_id":"wk-1","prompt":KEY}}
            ])),
        )
        .await;
        let end = timeout(WAIT, peer.next()).await.unwrap();
        assert!(match end {
            None | Some(Err(_)) => true,
            Some(Ok(frame)) => frame.is_close(),
        });
    });
    let connection = open(config(addr, LEGACY)).await;
    let fault = event(&connection).await;
    assert_eq!(fault, VoiceEvent::Error(VoiceError::Protocol));
    assert!(!format!("{fault:?} {}", VoiceError::Protocol).contains(KEY));
    ended(&connection).await;
    server.await.unwrap();
}

#[compio::test]
async fn modern_sync_opt_out_and_goaway_cancel_without_resuming() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        let mut setup = wire(&mut peer).await;
        assert_tools(&mut setup, Some("BLOCKING"));
        assert!(setup["setup"].get("sessionResumption").is_none());
        ready(&mut peer).await;
        send_json(
            &mut peer,
            tool_call(json!([
                {"id":"pending","name":"status","args":{"work_id":"fixture-work"}}
            ])),
        )
        .await;
        assert_eq!(wire(&mut peer).await, audio_in(-131));
        send_json(&mut peer, json!({"goAway":{"timeLeft":"8.25s"}})).await;
        assert!(next_message(&mut peer).await.is_close());
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let connection = open(config(addr, MODERN)).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "pending".into(),
            proposal: VoiceToolProposal::Status {
                work_id: "fixture-work".into()
            },
        })
    );
    send(&connection, VoiceCommand::Audio(pcm(-131, FRAME_SAMPLES))).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Closed(VoiceClose::ProviderGoingAway)
    );
    ended(&connection).await;
    server.await.unwrap();
}

#[compio::test]
async fn dropped_socket_does_not_replay_tool_or_microphone_input() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        assert_eq!(
            wire(&mut peer).await["setup"]["model"],
            "models/gemini-3.1-flash-live-preview"
        );
        ready(&mut peer).await;
        send_json(
            &mut peer,
            tool_call(json!([
                {"id":"pending","name":"cancel_specific","args":{"work_id":"fixture-work"}}
            ])),
        )
        .await;
        assert_eq!(wire(&mut peer).await, audio_in(-211));
        drop(peer);
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let connection = open(config(addr, LEGACY)).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::ToolCall(VoiceToolCall {
            call_id: "pending".into(),
            proposal: VoiceToolProposal::CancelSpecific {
                work_id: "fixture-work".into()
            },
        })
    );
    send(&connection, VoiceCommand::Audio(pcm(-211, FRAME_SAMPLES))).await;
    assert_eq!(
        event(&connection).await,
        VoiceEvent::Error(VoiceError::Transport)
    );
    ended(&connection).await;
    server.await.unwrap();
}

#[compio::test]
async fn sync_only_model_cannot_opt_in_to_async_tools() {
    let (listener, addr) = listener().await;
    let mut config = config(addr, LEGACY);
    config.gemini_async_tools = true;
    assert_eq!(
        timeout(WAIT, connect(config, Credential::value(KEY)))
            .await
            .unwrap()
            .err(),
        Some(VoiceError::InvalidConfig),
    );
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}

#[compio::test]
async fn sample_preview_sends_fixed_text_without_tools_and_ends_on_turn_complete() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        assert_eq!(
            wire(&mut peer).await,
            json!({"setup":{
                "model":"models/gemini-4-live",
                "generationConfig":{
                    "responseModalities":["AUDIO"],
                    "speechConfig":{
                        "voiceConfig":{"prebuiltVoiceConfig":{"voiceName":"Puck"}},
                        "languageCode":"th-TH"
                    }
                },
                "systemInstruction":{"parts":[{"text":"Read aloud."}]}
            }})
        );
        ready(&mut peer).await;
        assert_eq!(
            wire(&mut peer).await,
            json!({"clientContent":{"turns":[{"role":"user","parts":[{"text":"ลองบิลด์"}]}],"turnComplete":true}})
        );
        let audio = pcm(0x1234, FRAME_SAMPLES);
        send_json(&mut peer, audio_out(&audio)).await;
        send_json(&mut peer, json!({"serverContent":{"turnComplete":true}})).await;
        let _ = timeout(WAIT, peer.next()).await;
    });
    let mut config = config(addr, MODERN);
    config.voice = Some("Puck".into());
    config.language = Some("th-TH".into());
    config.instructions = Some("Read aloud.".into());
    config.sample = Some("ลองบิลด์".into());
    let connection = open(config).await;
    assert!(matches!(event(&connection).await, VoiceEvent::Audio { .. }));
    assert_eq!(event(&connection).await, VoiceEvent::SampleDone);
    send(&connection, VoiceCommand::Close).await;
    let _ = timeout(WAIT, server).await;
}

#[compio::test]
async fn speed_other_than_normal_is_an_invalid_gemini_config() {
    let (_listener, addr) = listener().await;
    let mut config = config(addr, MODERN);
    config.speed_percent = Some(110);
    assert!(matches!(
        timeout(WAIT, connect(config, Credential::value(KEY)))
            .await
            .unwrap(),
        Err(VoiceError::InvalidConfig)
    ));
}

#[compio::test]
async fn gemini_live_translate_sends_translation_config_without_tools() {
    let (listener, addr) = listener().await;
    let server = compio::runtime::spawn(async move {
        let mut peer = peer(&listener).await;
        assert_eq!(
            wire(&mut peer).await,
            json!({"setup":{
                "model":"models/gemini-4-live-translate",
                "generationConfig":{
                    "responseModalities":["AUDIO"],
                    "translationConfig":{
                        "targetLanguageCode":"en",
                        "echoTargetLanguage":false
                    },
                    "speechConfig":{
                        "voiceConfig":{"prebuiltVoiceConfig":{"voiceName":"Charon"}}
                    }
                },
                "inputAudioTranscription":{},
                "outputAudioTranscription":{},
                "systemInstruction":{"parts":[{"text":"Keep product names untranslated."}]}
            }})
        );
        ready(&mut peer).await;
        let audio = pcm(0x0222, FRAME_SAMPLES);
        send_json(&mut peer, audio_out(&audio)).await;
        send_json(&mut peer, json!({"serverContent":{"turnComplete":true}})).await;
        let _ = timeout(WAIT, peer.next()).await;
    });

    let mut cfg = config(addr, "gemini-4-live-translate");
    cfg.voice = Some("Charon".into());
    cfg.instructions = Some("Keep product names untranslated.".into());
    cfg.translation = Some(ycoding_ai::voice::TranslationConfig {
        target_language_code: "en".into(),
        echo_target_language: false,
    });
    let connection = open(cfg).await;
    assert!(matches!(event(&connection).await, VoiceEvent::Audio { .. }));
    send(&connection, VoiceCommand::Close).await;
    let _ = timeout(WAIT, server).await;

    let mut with_sample = config(addr, "gemini-4-live-translate");
    with_sample.sample = Some("text".into());
    assert_eq!(
        timeout(WAIT, connect(with_sample, Credential::value(KEY)))
            .await
            .unwrap()
            .err(),
        Some(VoiceError::InvalidConfig)
    );
}
