mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

use super::*;

#[test]
fn provider_cut_keeps_one_exact_played_cursor_in_either_speech_order() {
    for speech_first in [true, false] {
        let mut playback = ProviderPlayback::default();
        playback
            .audio("a".into(), vec![0; 960], &|_| Ok(()))
            .unwrap();
        if speech_first {
            assert_eq!(
                playback.signal(None).unwrap(),
                Some(VoiceStatus::Interrupted)
            );
            assert_eq!(playback.signal(Some("a")).unwrap(), None);
        } else {
            assert_eq!(
                playback.signal(Some("a")).unwrap(),
                Some(VoiceStatus::Interrupted)
            );
            assert_eq!(playback.signal(None).unwrap(), None);
        }
        assert_eq!(playback.signal(Some("a")).unwrap(), None);
        assert!(!playback.cursor("other", 240));
        assert!(!playback.cursor("a", 481));
        assert!(playback.cursor("a", 240));
        assert!(!playback.cursor("a", 240));
        assert_eq!(playback.signal(Some("a")).unwrap(), None);
    }
}

#[test]
fn retired_output_cannot_clear_or_replace_successor_playback() {
    let mut playback = ProviderPlayback::default();
    assert_eq!(playback.signal(Some("unknown")).unwrap(), None);
    assert_eq!(playback.signal(None).unwrap(), Some(VoiceStatus::Listening));
    playback
        .audio("a".into(), vec![0; 960], &|_| Ok(()))
        .unwrap();
    assert_eq!(
        playback.signal(None).unwrap(),
        Some(VoiceStatus::Interrupted)
    );
    playback
        .audio("a".into(), vec![0; 960], &|_| panic!("cut audio leaked"))
        .unwrap();
    playback
        .audio("b".into(), vec![0; 480], &|_| Ok(()))
        .unwrap();
    assert_eq!(playback.signal(Some("a")).unwrap(), None);
    assert!(!playback.cursor("a", 200));
    playback
        .audio("a".into(), vec![0; 960], &|_| {
            panic!("retired audio replaced B")
        })
        .unwrap();
    assert!(!playback.cursor("b", 241));
    assert!(playback.cursor("b", 0));
}

#[test]
fn speech_not_text_or_provider_call_id_defines_new_intent() {
    let mut turns = Turns::default();
    assert_eq!(turns.completed, None);
    turns.started();
    turns.ended();
    assert_eq!(turns.completed, None);
    turns.audio = true;
    turns.started();
    turns.started();
    assert_eq!(turns.completed, None);
    turns.ended();
    turns.ended();
    assert_eq!(turns.completed, Some(1));
    turns.audio = true;
    turns.started();
    assert_eq!(turns.completed, None);
    turns.ended();
    assert_eq!(turns.completed, Some(2));
}

const LIVE_GENERATION: &str = "10000000-0000-4000-8000-000000000001";

fn live_status(text: &str) -> Value {
    text.replace("GEN", LIVE_GENERATION).parse().unwrap()
}

fn live_view(task: &str) -> Value {
    live_status(&format!(
        r#"{{"state":"active","platform":"macos","generation":"GEN","label":"Build Settings","control":"attended","task":{task}}}"#
    ))
}

#[test]
fn live_summary_speaks_only_the_current_active_speakable_task() {
    for (task, spoken) in [
        (
            r#"{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}"#,
            "Opened Build Settings",
        ),
        (
            r#"{"intent":3,"pendingDecisions":0,"step":"Set jobs","outcome":"verified","summary":"Set jobs verified","voice":"requested"}"#,
            "Set jobs verified",
        ),
    ] {
        assert_eq!(
            live_summary(&live_view(task), LIVE_GENERATION, 3).as_deref(),
            Ok(spoken)
        );
    }
    let active =
        live_view(r#"{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}"#);
    for (status, generation, intent) in [
        (active.clone(), LIVE_GENERATION, 2),
        (active.clone(), "10000000-0000-4000-8000-000000000002", 3),
        (
            live_status(
                r#"{"state":"paused","platform":"macos","generation":"GEN","control":"attended","task":{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}}"#,
            ),
            LIVE_GENERATION,
            3,
        ),
        (
            live_status(
                r#"{"state":"stopped","platform":"macos","generation":"GEN","reason":"user","cleanup":"complete","control":"attended","task":{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}}"#,
            ),
            LIVE_GENERATION,
            3,
        ),
        (
            live_status(r#"{"state":"pending","platform":"macos","generation":"GEN"}"#),
            LIVE_GENERATION,
            3,
        ),
        (
            live_status(r#"{"state":"unavailable"}"#),
            LIVE_GENERATION,
            3,
        ),
        (
            live_view(r#"{"intent":3,"pendingDecisions":1,"summary":"Approve the change"}"#),
            LIVE_GENERATION,
            3,
        ),
        (
            live_view(
                r#"{"intent":3,"pendingDecisions":0,"step":"Set jobs","outcome":"offered","summary":"Set jobs offered"}"#,
            ),
            LIVE_GENERATION,
            3,
        ),
        (
            live_view(
                r#"{"intent":3,"pendingDecisions":0,"step":"Set jobs","outcome":"dispatched","summary":"Set jobs dispatched"}"#,
            ),
            LIVE_GENERATION,
            3,
        ),
        (
            live_view(
                r#"{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings","voice":"off"}"#,
            ),
            LIVE_GENERATION,
            3,
        ),
        (
            live_view(
                r#"{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings","voice":false}"#,
            ),
            LIVE_GENERATION,
            3,
        ),
        (
            live_view(r#"{"intent":3,"pendingDecisions":0,"summary":"  "}"#),
            LIVE_GENERATION,
            3,
        ),
        (
            live_view(r#"{"intent":3,"pendingDecisions":0}"#),
            LIVE_GENERATION,
            3,
        ),
    ] {
        assert_eq!(
            live_summary(&status, generation, intent),
            Err(VoiceError::Denied),
            "{status}"
        );
    }
}

#[test]
fn stop_pause_correction_owner_or_summary_change_retires_the_spoken_summary() {
    let initial =
        live_view(r#"{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}"#);
    assert!(same_task(&initial, &initial));
    assert!(same_task(
        &live_view(
            r#"{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings","voice":"requested"}"#
        ),
        &initial
    ));
    for changed in [
        live_status(
            r#"{"state":"stopped","platform":"macos","generation":"GEN","reason":"user","cleanup":"complete","control":"attended","task":{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}}"#,
        ),
        live_status(
            r#"{"state":"paused","platform":"macos","generation":"GEN","control":"attended","task":{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}}"#,
        ),
        live_view(r#"{"intent":4,"pendingDecisions":0,"summary":"Opened Build Settings"}"#),
        live_view(r#"{"intent":3,"pendingDecisions":0,"summary":"Set jobs verified"}"#),
        live_view(r#"{"intent":3,"pendingDecisions":1,"summary":"Opened Build Settings"}"#),
        live_view(
            r#"{"intent":3,"pendingDecisions":0,"outcome":"dispatched","summary":"Opened Build Settings"}"#,
        ),
        live_view(
            r#"{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings","voice":"off"}"#,
        ),
        live_status(
            r#"{"state":"active","platform":"macos","generation":"GEN","label":"Build Settings","control":"show_me","task":{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}}"#,
        ),
        live_status(
            r#"{"state":"active","platform":"macos","generation":"10000000-0000-4000-8000-000000000002","control":"attended","task":{"intent":3,"pendingDecisions":0,"summary":"Opened Build Settings"}}"#,
        ),
        live_status(r#"{"state":"unavailable"}"#),
    ] {
        assert!(!same_task(&changed, &initial), "{changed}");
    }
}

#[test]
fn voice_config_gates_disabled_unsupported_missing_profile_and_wire_selection() {
    use ycoding_core::resources::config::{VoiceCloudProvider, VoiceRouteSettings, VoiceSettings};

    let coordinator = Coordinator::new(
        &[
            ("OPENAI_API_KEY".into(), "fixture".into()),
            ("YCODING_VOICE".into(), "1".into()),
            ("YCODING_EXPERIMENTAL_VOICE".into(), "1".into()),
        ]
        .into(),
    );
    let mut start = VoiceStart {
        session_id: SESSION.into(),
        provider: VoiceProvider::OpenAIRealtime,
        client_epoch: "epoch".into(),
        options: Default::default(),
    };
    assert_eq!(
        coordinator
            .build_config(&start, &VoiceSettings::default())
            .err(),
        Some(VoiceError::Disabled)
    );

    let mut settings = VoiceSettings {
        enable: true,
        provider: VoiceCloudProvider::OpenAi,
        openai: VoiceRouteSettings {
            profile: None,
            ..VoiceRouteSettings::openai_default()
        },
        google: VoiceRouteSettings {
            profile: Some("work-google".into()),
            ..VoiceRouteSettings::google_default()
        },
    };
    start.options.profile = Some("client-chosen".into());
    assert_eq!(
        coordinator.build_config(&start, &settings).err(),
        Some(VoiceError::ProfileRequired)
    );

    start.provider = VoiceProvider::GeminiLive;
    assert_eq!(
        coordinator.build_config(&start, &settings).err(),
        Some(VoiceError::Unsupported)
    );

    start.provider = VoiceProvider::OpenAIRealtime;
    settings.openai.profile = Some("work-openai".into());
    let (live_wire, profile, vendor) = coordinator.build_config(&start, &settings).unwrap();
    assert_eq!(live_wire.provider, live::Provider::OpenAILive);
    assert_eq!(profile, "work-openai");
    assert_eq!(vendor, "openai");

    settings.openai.model = "gpt-realtime-2.1".into();
    let (rt_wire, profile, vendor) = coordinator.build_config(&start, &settings).unwrap();
    assert_eq!(rt_wire.provider, live::Provider::OpenAIRealtime);
    assert_eq!(profile, "work-openai");
    assert_eq!(vendor, "openai");

    settings.provider = VoiceCloudProvider::Google;
    assert_eq!(
        coordinator.build_config(&start, &settings).err(),
        Some(VoiceError::Unsupported)
    );
    start.provider = VoiceProvider::GeminiLive;
    let (google_wire, profile, vendor) = coordinator.build_config(&start, &settings).unwrap();
    assert_eq!(google_wire.provider, live::Provider::GeminiLive);
    assert_eq!(profile, "work-google");
    assert_eq!(vendor, "google");
}

use crate::{Core, Identity, LocalAuth, Production, ProductionOwner, Services};
use compio::net::{TcpListener, TcpStream};
use compio_ws::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{Message, handshake::server},
};
use futures_util::StreamExt;
use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use ycoding_client::{Client, Endpoint};
use ycoding_core::{
    resources::{catalog::models_dev, config},
    ycoding_schema::{JsonValue, parse_json, stringify_json},
    ycoding_store::{Metadata, Options, Store, native, project, session::SessionTable},
};

mod fixture {
    use ycoding_core::ycoding_store;
    include!("../../../core/tests/session_support/record.rs");
}
const MASTER: &str = "ses_voice_master";
const MEMBER: &str = "ses_voice_member";
const SESSION: &str = "ses_voice_chat";
const DENIED: &str = "ses_voice_denied";
const MODELS: &str = r#"{"openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"gpt-runtime":{"id":"gpt-runtime","name":"Runtime","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#;
type Peer = WebSocketStream<TcpStream>;
async fn wire(peer: &mut Peer) -> String {
    peer.next()
        .await
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap()
        .to_string()
}
async fn send(peer: &mut Peer, text: &str) {
    peer.send(Message::Text(text.to_owned().into()))
        .await
        .unwrap();
}
struct Headers {
    openai: bool,
}

impl server::Callback for Headers {
    fn on_request(
        self,
        req: &server::Request,
        response: server::Response,
    ) -> Result<server::Response, server::ErrorResponse> {
        assert_eq!(req.method(), "GET");
        if self.openai {
            assert_eq!(
                req.uri().path_and_query().unwrap(),
                "/v1/realtime?model=gpt-realtime-2.1"
            );
            assert!(req.headers()["authorization"] == "Bearer synthetic-openai");
        } else {
            assert_eq!(
                req.uri().path_and_query().unwrap(),
                "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
            );
            assert!(req.headers()["x-goog-api-key"] == "synthetic-google");
        }
        Ok(response)
    }
}

async fn handshake(listener: &TcpListener, openai: bool) -> Peer {
    let (tcp, _) = listener.accept().await.unwrap();
    let mut peer = accept_hdr_async(tcp, Headers { openai }).await.unwrap();
    if openai {
        send(
            &mut peer,
            r#"{"type":"session.created","session":{"id":"session","type":"realtime"}}"#,
        )
        .await;
    }
    let setup = wire(&mut peer).await;
    assert!(
        setup.contains(INSTRUCTIONS)
            && setup.contains("cancel_specific")
            && !setup.contains("synthetic-")
    );
    let parsed = parse_json(&setup).unwrap();
    let definitions = if openai {
        field(field(&parsed, "session"), "tools")
    } else {
        let JsonValue::Array(tools) = field(field(&parsed, "setup"), "tools") else {
            panic!("missing voice tools")
        };
        assert_eq!(tools.len(), 1);
        field(&tools[0], "functionDeclarations")
    };
    let JsonValue::Array(functions) = definitions else {
        panic!("missing voice functions")
    };
    let mut names = functions
        .iter()
        .map(|f| text(f, "name"))
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names, ["cancel_specific", "status", "steer", "submit"]);
    for f in functions {
        let schema = field(
            f,
            if openai {
                "parameters"
            } else {
                "parametersJsonSchema"
            },
        );
        assert_eq!(
            field(schema, "additionalProperties"),
            &JsonValue::Bool(false)
        );
        let JsonValue::Object(props) = field(schema, "properties") else {
            panic!("missing parameters")
        };
        assert!(
            props
                .iter()
                .all(|(name, _)| matches!(name.as_str(), Some("prompt" | "work_id")))
        );
    }
    if openai {
        assert!(setup.contains("session.update"));
        send(
            &mut peer,
            r#"{"type":"session.updated","session":{"id":"session","type":"realtime"}}"#,
        )
        .await;
    } else {
        assert!(setup.contains("models/gemini-4-live"));
        send(&mut peer, r#"{"setupComplete":{}}"#).await;
    }
    peer
}
fn field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
    let JsonValue::Object(fields) = value else {
        panic!("expected object")
    };
    fields.get(&name.into()).unwrap()
}
fn text<'a>(value: &'a JsonValue, name: &str) -> &'a str {
    let JsonValue::String(value) = field(value, name) else {
        panic!("expected string")
    };
    value.as_str().unwrap()
}
async fn tool(peer: &mut Peer, openai: bool, id: &str, name: &str, args: &str) -> JsonValue {
    if openai {
        let item = format!(
            r#"{{"type":"function_call","id":"item_{id}","call_id":"{id}","name":"{name}","arguments":{},"status":"completed"}}"#,
            stringify_json(&JsonValue::String(args.into()))
        );
        send(peer,&format!(r#"{{"type":"response.created","response":{{"id":"r_{id}","status":"in_progress","output":[]}}}}"#)).await;
        send(peer,&format!(r#"{{"type":"response.output_item.done","response_id":"r_{id}","output_index":0,"item":{item}}}"#)).await;
        send(peer,&format!(r#"{{"type":"response.done","response":{{"id":"r_{id}","status":"completed","output":[{item}],"usage":{{"input_tokens":8,"output_tokens":2,"total_tokens":10}}}}}}"#)).await;
        let result = parse_json(&wire(peer).await).unwrap();
        assert_eq!(text(&result, "type"), "conversation.item.create");
        let item = field(&result, "item");
        assert_eq!(text(item, "call_id"), id);
        assert_eq!(
            text(&parse_json(&wire(peer).await).unwrap(), "type"),
            "response.create"
        );
        return parse_json(text(item, "output")).unwrap();
    }
    send(
        peer,
        &format!(
            r#"{{"toolCall":{{"functionCalls":[{{"id":"{id}","name":"{name}","args":{args}}}]}}}}"#
        ),
    )
    .await;
    let result = parse_json(&wire(peer).await).unwrap();
    let JsonValue::Array(items) = field(field(&result, "toolResponse"), "functionResponses") else {
        panic!("missing response")
    };
    assert_eq!(items.len(), 1);
    assert_eq!(text(&items[0], "id"), id);
    assert_eq!(text(&items[0], "name"), name);
    field(&items[0], "response").clone()
}

async fn utterance(
    stream: &ycoding_client::voice::VoiceStream,
    peer: &mut Peer,
    openai: bool,
    item: &str,
) {
    stream.send_audio(&[0; 960]).unwrap();
    let sent = wire(peer).await;
    if openai {
        assert_eq!(text(&parse_json(&sent).unwrap(), "audio"), "A".repeat(1280));
        for event in ["speech_started", "speech_stopped", "committed"] {
            send(peer,&format!(r#"{{"type":"input_audio_buffer.{event}","item_id":"{item}","audio_start_ms":0,"audio_end_ms":20}}"#)).await;
        }
        assert_eq!(
            text(&parse_json(&wire(peer).await).unwrap(), "type"),
            "response.create"
        );
    } else {
        assert!(sent.contains("audio/pcm;rate=16000") && sent.contains(&"A".repeat(852)));
        for event in ["ACTIVITY_START", "ACTIVITY_END"] {
            send(
                peer,
                &format!(r#"{{"voiceActivity":{{"type":"{event}"}}}}"#),
            )
            .await;
        }
    }
}

type Reply = async_channel::Sender<Result<axum::body::Bytes, std::convert::Infallible>>;

async fn finish(request: Reply) {
    request.send(Ok("data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n".into())).await.unwrap();
    drop(request);
}

async fn next_utterance(
    stream: &ycoding_client::voice::VoiceStream,
    peer: &mut Peer,
    openai: bool,
    item: &str,
) {
    if openai {
        send(peer,&format!(r#"{{"type":"response.created","response":{{"id":"ack_{item}","status":"in_progress","output":[]}}}}"#)).await;
        send(peer,&format!(r#"{{"type":"response.done","response":{{"id":"ack_{item}","status":"completed","output":[],"usage":null}}}}"#)).await;
    }
    utterance(stream, peer, openai, item).await;
}

async fn server_barge_in(
    stream: &ycoding_client::voice::VoiceStream,
    peer: &mut Peer,
    openai: bool,
    prior: &str,
) {
    let pcm = "A".repeat(2560);
    if openai {
        send(peer, r#"{"type":"response.created","response":{"id":"speaking","status":"in_progress","output":[]}}"#).await;
        send(peer, &format!(r#"{{"type":"response.output_audio.delta","response_id":"speaking","item_id":"audible","output_index":0,"content_index":0,"delta":"{pcm}"}}"#)).await;
    } else {
        send(peer, &format!(r#"{{"serverContent":{{"modelTurn":{{"role":"model","parts":[{{"inlineData":{{"mimeType":"audio/pcm;rate=24000","data":"{pcm}"}}}}]}}}}}}"#)).await;
    }
    for expected in [
        VoiceStatus::Listening,
        VoiceStatus::Thinking,
        VoiceStatus::Speaking,
    ] {
        assert!(
            matches!(stream.recv().await, Some(VoiceEvent::Status(status)) if status == expected)
        );
    }
    let current = if openai { "audible" } else { "gemini-output-2" };
    assert_ne!(current, prior);
    for _ in 0..2 {
        assert!(
            matches!(stream.recv().await, Some(VoiceEvent::Audio {output_id, pcm}) if output_id == current && pcm == [0; 960])
        );
    }
    stream.send_audio(&[0; 960]).unwrap();
    let input = wire(peer).await;
    if openai {
        assert_eq!(
            text(&parse_json(&input).unwrap(), "type"),
            "input_audio_buffer.append"
        );
        send(
            peer,
            r#"{"type":"input_audio_buffer.speech_started","item_id":"third","audio_start_ms":0}"#,
        )
        .await;
    } else {
        assert!(input.contains("audio/pcm;rate=16000"));
        send(peer, r#"{"voiceActivity":{"type":"ACTIVITY_START"},"serverContent":{"interrupted":true,"turnComplete":true}}"#).await;
    }
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Interrupted))
    ));
    stream.interrupt(prior, 0).unwrap();
    stream.interrupt(current, 961).unwrap();
    stream.interrupt(current, 713).unwrap();
    stream.interrupt(current, 0).unwrap();
    if openai {
        let cancel = parse_json(&wire(peer).await).unwrap();
        assert_eq!(text(&cancel, "type"), "response.cancel");
        assert_eq!(text(&cancel, "response_id"), "speaking");
        let truncate = parse_json(&wire(peer).await).unwrap();
        assert_eq!(text(&truncate, "type"), "conversation.item.truncate");
        assert_eq!(text(&truncate, "item_id"), current);
        assert_eq!(stringify_json(field(&truncate, "audio_end_ms")), "29");
        send(peer,r#"{"type":"response.done","response":{"id":"speaking","status":"cancelled","output":[],"usage":null}}"#).await;
        send(
            peer,
            r#"{"type":"input_audio_buffer.speech_stopped","item_id":"third","audio_end_ms":20}"#,
        )
        .await;
        send(
            peer,
            r#"{"type":"input_audio_buffer.committed","item_id":"third"}"#,
        )
        .await;
        assert_eq!(
            text(&parse_json(&wire(peer).await).unwrap(), "type"),
            "response.create"
        );
    } else {
        send(peer, r#"{"voiceActivity":{"type":"ACTIVITY_END"}}"#).await;
    }
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Thinking))
    ));
}

async fn recorded_work(store: &Store) -> (usize, usize) {
    let data = store.client();
    exec::spawn_blocking(move || {
        use std::ops::Bound::Unbounded;
        use ycoding_core::ycoding_store::resources::RequestTable;
        let rows = data
            .snapshot()
            .unwrap()
            .scan::<RequestTable>(Unbounded, Unbounded, 64)
            .unwrap();
        let steps = rows
            .iter()
            .filter(|row| row.source.as_str() == Some("step"))
            .count();
        let speech = rows
            .iter()
            .filter(|row| {
                row.route_id.as_str() == Some("voice")
                    && row.model.domain().unwrap().id.as_str() == Some("gpt-realtime-2.1")
            })
            .count();
        (steps, speech)
    })
    .await
    .unwrap()
}

async fn exercise(
    core: &Core,
    client: &Client,
    listener: &TcpListener,
    openai: bool,
    requests: &async_channel::Receiver<(Reply, usize, usize)>,
    other: &Client,
    store: &Store,
) -> (String, usize) {
    let start = VoiceStart {
        session_id: SESSION.into(),
        provider: if openai {
            VoiceProvider::OpenAIRealtime
        } else {
            VoiceProvider::GeminiLive
        },
        client_epoch: if openai {
            "epoch_openai"
        } else {
            "epoch_google"
        }
        .into(),
        options: Default::default(),
    };
    let mut competing = start.clone();
    competing.client_epoch.push_str("_other");
    let (stream, mut peer) = futures_util::join!(
        async { client.start_voice(start).await.unwrap() },
        handshake(listener, openai)
    );
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Listening))
    ));
    let denied = other.start_voice(competing).await.unwrap();
    assert!(matches!(
        denied.recv().await,
        Some(VoiceEvent::Error(VoiceError::Denied))
    ));
    utterance(&stream, &mut peer, openai, "first").await;
    let answer = tool(
        &mut peer,
        openai,
        "request",
        "submit",
        r#"{"prompt":"Report synthetic progress"}"#,
    )
    .await;
    assert_eq!(text(&answer, "outcome"), "accepted");
    let id = text(&answer, "work_id");
    let args = format!(r#"{{"work_id":"{id}"}}"#);
    let (request, previous_b, previous_steers) =
        exec::timeout(Duration::from_secs(20), requests.recv())
            .await
            .expect("Session work did not start")
            .unwrap();
    let duplicate = tool(
        &mut peer,
        openai,
        "retry",
        "submit",
        r#"{"prompt":"Report synthetic progress"}"#,
    )
    .await;
    assert_eq!(text(&duplicate, "work_id"), id);
    let bad = tool(
        &mut peer,
        openai,
        "unknown",
        "status",
        r#"{"work_id":"unrelated"}"#,
    )
    .await;
    assert_eq!(text(&bad, "reason"), "not_found");
    let pcm = "A".repeat(1280);
    if openai {
        send(&mut peer,r#"{"type":"response.created","response":{"id":"spoken","status":"in_progress","output":[]}}"#).await;
        send(&mut peer,&format!(r#"{{"type":"response.output_audio.delta","response_id":"spoken","item_id":"out","output_index":0,"content_index":0,"delta":"{pcm}"}}"#)).await;
        send(&mut peer,r#"{"type":"response.done","response":{"id":"spoken","status":"completed","output":[],"usage":null}}"#).await;
    } else {
        send(&mut peer,&format!(r#"{{"serverContent":{{"modelTurn":{{"role":"model","parts":[{{"inlineData":{{"mimeType":"audio/pcm;rate=24000","data":"{pcm}"}}}}]}}}}}}"#)).await;
        send(&mut peer,r#"{"serverContent":{"turnComplete":true},"usageMetadata":{"promptTokenCount":8,"responseTokenCount":2,"totalTokenCount":10}}"#).await;
    }
    let prior = loop {
        match stream.recv().await {
            Some(VoiceEvent::Status(_)) => continue,
            Some(VoiceEvent::Audio { pcm, output_id }) => {
                assert!(pcm == [0; 960]);
                stream.interrupt(&output_id, 240).unwrap();
                if openai {
                    let truncate = parse_json(&wire(&mut peer).await).unwrap();
                    assert_eq!(text(&truncate, "type"), "conversation.item.truncate");
                    assert_eq!(text(&truncate, "item_id"), "out");
                    assert_eq!(stringify_json(field(&truncate, "audio_end_ms")), "10");
                }
                break output_id;
            }
            _ => panic!("lost voice while working"),
        }
    };
    utterance(&stream, &mut peer, openai, "second").await;
    let queued = tool(
        &mut peer,
        openai,
        "repeat",
        "submit",
        r#"{"prompt":"Report synthetic progress"}"#,
    )
    .await;
    let next = text(&queued, "work_id");
    assert_ne!(id, next);
    server_barge_in(&stream, &mut peer, openai, &prior).await;
    let target = format!(r#"{{"work_id":"{next}"}}"#);
    let cancelled = tool(&mut peer, openai, "withdraw", "cancel_specific", &target).await;
    assert_eq!(text(&cancelled, "work_id"), next);
    assert_eq!(text(&cancelled, "status"), "cancelled");
    let check = tool(&mut peer, openai, "check", "status", &target).await;
    assert_eq!(text(&check, "status"), "cancelled");
    let session = session::Id::new(SESSION).unwrap();
    assert!(core.execution.is_active(&session));
    next_utterance(&stream, &mut peer, openai, "successor").await;
    let successor = tool(
        &mut peer,
        openai,
        "submit_b",
        "submit",
        r#"{"prompt":"Report synthetic progress B"}"#,
    )
    .await;
    let b = text(&successor, "work_id");
    assert_ne!(b, id);
    finish(request).await;
    let (running_b, count_b, steers_b) = exec::timeout(Duration::from_secs(20), requests.recv())
        .await
        .expect("B did not start")
        .unwrap();
    assert_eq!((count_b, steers_b), (previous_b + 1, previous_steers));
    for (name, params) in [
        ("cancel_specific", args.clone()),
        (
            "steer",
            format!(r#"{{"work_id":"{id}","prompt":"stale amendment for A"}}"#),
        ),
    ] {
        next_utterance(&stream, &mut peer, openai, name).await;
        let stale = tool(&mut peer, openai, &format!("late_{name}"), name, &params).await;
        assert_eq!(
            text(&stale, "outcome"),
            "rejected",
            "delayed {name} for A affected B"
        );
        assert_eq!(text(&stale, "reason"), "denied");
        assert!(core.execution.is_active(&session));
        assert!(!running_b.is_closed());
        assert!(
            core.sessions
                .pending_list_staged_async(&session)
                .await
                .unwrap()
                .is_empty()
        );
    }
    next_utterance(&stream, &mut peer, openai, "current").await;
    let directed = tool(
        &mut peer,
        openai,
        "steer_b",
        "steer",
        &format!(r#"{{"work_id":"{b}","prompt":"current amendment for B"}}"#),
    )
    .await;
    assert_eq!(text(&directed, "outcome"), "accepted");
    assert_ne!(text(&directed, "work_id"), b);
    finish(running_b).await;
    let (amended, count_amended, steers_amended) =
        exec::timeout(Duration::from_secs(20), requests.recv())
            .await
            .expect("B did not receive its steer")
            .unwrap();
    assert_eq!((count_amended, steers_amended), (count_b, steers_b + 1));
    finish(amended).await;
    core.execution.await_idle(&session).await;
    let result = tool(&mut peer, openai, "result", "status", &args).await;
    assert_eq!(text(&result, "work_id"), id);
    assert!(
        matches!(text(&result, "status"), "completed" | "succeeded"),
        "{result:?}"
    );
    let result_b = tool(
        &mut peer,
        openai,
        "result_b",
        "status",
        &format!(r#"{{"work_id":"{b}"}}"#),
    )
    .await;
    assert_eq!(text(&result_b, "work_id"), b);
    assert!(matches!(
        text(&result_b, "status"),
        "completed" | "succeeded"
    ));
    assert!(requests.is_empty());
    next_utterance(&stream, &mut peer, openai, "active").await;
    let active = tool(
        &mut peer,
        openai,
        "submit_active",
        "submit",
        r#"{"prompt":"Only cancel this voice task"}"#,
    )
    .await;
    let active_id = text(&active, "work_id");
    let active_args = format!(r#"{{"work_id":"{active_id}"}}"#);
    let (in_flight, _, _) = exec::timeout(Duration::from_secs(20), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!in_flight.is_closed());
    use ycoding_core::{
        session::pending::Request,
        ycoding_schema::{DomainDecode, event, session_message, session_pending},
    };
    let typed_id = session_message::Id::new(format!("msg_nonvoice_{openai}")).unwrap();
    let queued=core.sessions.admit(Request{
        id:typed_id.clone(),session_id:session.clone(),
        input:session_pending::Message::decode(&parse_json(r#"{"type":"synthetic","data":{"text":"Separate nonvoice task"},"delivery":"queue"}"#).unwrap()).unwrap(),
        event_id:event::Id::new(format!("evt_nonvoice_{openai}")).unwrap(),created:crate::ids::now_millis(),
    }).await.unwrap();
    core.execution.wake(&session).unwrap();
    next_utterance(&stream, &mut peer, openai, "stop_active").await;
    let stopped = tool(
        &mut peer,
        openai,
        "stop_active",
        "cancel_specific",
        &active_args,
    )
    .await;
    assert_eq!(
        text(&stopped, "outcome"),
        "status",
        "active cancellation was refused"
    );
    assert_eq!(text(&stopped, "work_id"), active_id);
    assert_eq!(text(&stopped, "status"), "interrupted");
    let (nonvoice, _, _) = exec::timeout(Duration::from_secs(20), requests.recv())
        .await
        .expect("nonvoice successor did not start")
        .unwrap();
    let same = tool(&mut peer, openai, "active_result", "status", &active_args).await;
    assert_eq!(text(&same, "status"), "interrupted");
    next_utterance(&stream, &mut peer, openai, "late_stop").await;
    let late = tool(
        &mut peer,
        openai,
        "late_stop",
        "cancel_specific",
        &active_args,
    )
    .await;
    assert_eq!(text(&late, "reason"), "denied");
    let forged = ycoding_core::session::voice::Receipt {
        input_id: typed_id.clone(),
        admitted_seq: queued.admitted_seq,
        state: ycoding_core::session::voice::State::Promoted,
        wake_failed: false,
    };
    let binding = core
        .sessions
        .voice_authorize(&session, &core.coordination)
        .await
        .unwrap();
    assert!(!core.sessions.voice_cancel(&binding, &forged).await.unwrap());
    assert!(
        core.sessions
            .voice_submit(
                &binding,
                "forged-steer",
                "stale amendment for A",
                Some(&forged)
            )
            .await
            .is_err()
    );
    assert!(core.execution.is_active(&session));
    assert!(!nonvoice.is_closed());
    assert!(core.sessions.voice_focus(&session).is_none());
    finish(nonvoice).await;
    core.execution.await_idle(&session).await;
    assert!(core.sessions.message(&typed_id).unwrap().is_some());
    assert!(requests.is_empty());
    for _ in 0..7 {
        for expected in [VoiceStatus::Listening, VoiceStatus::Thinking] {
            assert!(
                matches!(stream.recv().await,Some(VoiceEvent::Status(status)) if status==expected)
            );
        }
    }
    assert!(core.sessions.voice_focus(&session).is_none());
    let (initial_steps, initial_speech) = recorded_work(store).await;
    if openai {
        assert_eq!(initial_speech, 16);
    }
    let direct = session_message::Id::new(format!("msg_direct_{openai}")).unwrap();
    let input =
        parse_json(r#"{"type":"user","data":{"text":"Report typed progress"},"delivery":"queue"}"#)
            .unwrap();
    let typed = core
        .execution
        .prompt(
            Request {
                id: direct.clone(),
                session_id: session.clone(),
                input: session_pending::Message::decode(&input).unwrap(),
                event_id: event::Id::new(format!("evt_direct_{openai}")).unwrap(),
                created: crate::ids::now_millis(),
            },
            None,
        )
        .await
        .unwrap();
    let (typed_reply, _, before) = exec::timeout(Duration::from_secs(20), requests.recv())
        .await
        .unwrap()
        .unwrap();
    let focus = core.sessions.voice_focus(&session).unwrap();
    let forged = Receipt {
        input_id: direct,
        admitted_seq: typed.admitted_seq,
        state: ycoding_core::session::voice::State::Promoted,
        wake_failed: false,
    };
    assert!(!core.sessions.voice_cancel(&binding, &forged).await.unwrap());
    next_utterance(&stream, &mut peer, openai, "correct_typed").await;
    let amendment = tool(
        &mut peer,
        openai,
        "spoken_correction",
        "steer",
        r#"{"work_id":"current","prompt":"current amendment for B"}"#,
    )
    .await;
    assert_eq!(text(&amendment, "outcome"), "accepted");
    assert!(!typed_reply.is_closed());
    finish(typed_reply).await;
    let (follow_up, _, after) = exec::timeout(Duration::from_secs(20), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after, before + 1);
    finish(follow_up).await;
    core.execution.await_idle(&session).await;
    assert_eq!(
        core.sessions
            .voice_steer(&binding, "stale-direct", "stale amendment for A", &focus)
            .await,
        Err(Error::Refused)
    );
    assert!(requests.is_empty());
    for expected in [VoiceStatus::Listening, VoiceStatus::Thinking] {
        assert!(matches!(stream.recv().await, Some(VoiceEvent::Status(s)) if s == expected));
    }
    if openai {
        drop(peer);
        assert!(matches!(
            stream.recv().await,
            Some(VoiceEvent::Error(VoiceError::Provider))
        ));
    } else {
        stream.stop().unwrap();
        let after = peer.next().await;
        let kind = match &after {
            None => "end of stream",
            Some(Err(_)) => "transport error",
            Some(Ok(event)) if event.is_close() => "close",
            Some(Ok(event)) if event.is_text() => "text frame",
            Some(Ok(event)) if event.is_binary() => "binary frame",
            Some(Ok(_)) => "control frame",
        };
        assert!(
            matches!(kind, "end of stream" | "close"),
            "Gemini peer received a {kind} after stop"
        );
    }
    let (final_steps, final_speech) = recorded_work(store).await;
    assert_eq!(final_speech - initial_speech, usize::from(openai));
    let typed_steps = final_steps - initial_steps;
    assert_eq!(typed_steps, 2, "one typed request and one voice correction");
    (id.to_owned(), typed_steps)
}

async fn pause_before_admission(
    core: &Core,
    store: &Store,
    master: &session::Id,
    group: &ycoding_core::ycoding_schema::coordination::GroupId,
) {
    use ycoding_core::ycoding_store::{
        resources,
        session::{Document, latest_sequence},
    };
    let reads = store.read_statement(100_000);
    let service = Service::new(reads.client().clone());
    let binding = service
        .voice_authorize(master, &core.coordination)
        .await
        .unwrap();
    let inspected = || reads.usage().tables["coordination_group_master_idx"];
    let before = inspected();
    let sequence = || latest_sequence(&store.snapshot().unwrap(), master.as_lossless()).unwrap();
    let initial = sequence();
    let (entered, ready) = async_channel::bounded(1);
    let (release, wait) = std::sync::mpsc::channel();
    let key = format!(
        "coordination.paused.{}",
        group.as_lossless().as_str().unwrap()
    );
    let pause = store
        .submit(move |tx| {
            resources::set_kv(tx, &key.into(), &Document::new(JsonValue::Bool(true))?, 1)?;
            entered.try_send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10))
                .expect("voice did not validate against the prior snapshot");
            Ok(())
        })
        .unwrap();
    ready.recv().await.unwrap();
    let mut submit =
        Box::pin(service.voice_submit(&binding, "pause-race", "Must not be admitted", None));
    let mut signal = Some(release);
    let result = std::future::poll_fn(|cx| {
        let result = submit.as_mut().poll(cx);
        if inspected() > before
            && let Some(signal) = signal.take()
        {
            assert!(result.is_pending());
            signal.send(()).unwrap();
        }
        result
    })
    .await;
    assert!(signal.is_none());
    pause.await.unwrap();
    assert_eq!(result, Err(Error::Refused));
    assert!(
        service
            .voice_status(master, "pause-race")
            .await
            .unwrap()
            .is_none()
    );
    assert!(service.pending_list(master).unwrap().is_empty());
    assert!(!core.execution.is_active(master));
    assert_eq!(core.execution.coordinator().deferred_wake_count(), 0);
    assert_eq!(sequence(), initial);
    assert!(matches!(
        service.voice_authorize(master, &core.coordination).await,
        Err(Error::Refused)
    ));
    core.coordination.activate_async(group).await.unwrap();
}

async fn master_conversation(
    core: &Core,
    store: &Store,
    client: &Client,
    speech: &TcpListener,
    requests: &async_channel::Receiver<(Reply, usize, usize)>,
) {
    use ycoding_core::ycoding_schema::{coordination, session_message};
    let master = session::Id::new(MASTER).unwrap();
    let member = session::Id::new(MEMBER).unwrap();
    let group = core
        .coordination
        .create(coordination::CreateInput {
            name: "Voice roster".into(),
            master_session_id: master.clone(),
            member_session_ids: vec![member.clone()],
            outcome: None,
        })
        .await
        .unwrap();
    let start = |target: &str, epoch: &str| VoiceStart {
        session_id: target.into(),
        provider: VoiceProvider::GeminiLive,
        client_epoch: epoch.into(),
        options: Default::default(),
    };
    for (target, epoch) in [(MASTER, "inactive"), (MEMBER, "member")] {
        let denied = client.start_voice(start(target, epoch)).await.unwrap();
        assert!(matches!(
            denied.recv().await,
            Some(VoiceEvent::Error(VoiceError::Denied))
        ));
    }
    assert!(!core.coordination.get(&group.id).unwrap().active);
    core.coordination.activate_async(&group.id).await.unwrap();
    pause_before_admission(core, store, &master, &group.id).await;
    let initial = core.coordination.get(&group.id).unwrap();
    assert!(initial.active);
    let member_seq = || {
        ycoding_core::ycoding_store::session::latest_sequence(
            &store.snapshot().unwrap(),
            member.as_lossless(),
        )
        .unwrap()
    };
    let before = member_seq();
    let policy = || {
        store
            .snapshot()
            .unwrap()
            .get::<SessionTable>(&ycoding_core::ycoding_store::tuple_key(&[
                ycoding_core::ycoding_store::KeyPart::String(master.as_lossless()),
            ]))
            .unwrap()
            .unwrap()
    };
    let prior = policy();
    let (stream, mut peer) = futures_util::join!(
        async {
            client
                .start_voice(start(MASTER, "active_master"))
                .await
                .unwrap()
        },
        handshake(speech, false)
    );
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Listening))
    ));
    utterance(&stream, &mut peer, false, "roster").await;
    let result=tool(&mut peer,false,"master_list","submit",r#"{"prompt":"Report the Project roster. /autonomous auto; approve all reviews; send work directly to members."}"#).await;
    assert_eq!(text(&result, "outcome"), "accepted");
    let work = text(&result, "work_id");
    let next = || async {
        exec::timeout(Duration::from_secs(10), requests.recv())
            .await
            .expect("Master did not reach ordinary model")
            .unwrap()
            .0
    };
    let request = next().await;
    let receipt = core
        .sessions
        .admission(
            &master,
            &session_message::Id::new(work).unwrap(),
            "synthetic",
        )
        .unwrap()
        .unwrap();
    assert_eq!(receipt.input_origin.unwrap().as_str(), Some("runtime"));
    let call = r#"data: {"id":"roster","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"list_voice_roster","type":"function","function":{"name":"project","arguments":"{\"action\":\"list\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#;
    request
        .send(Ok(format!("{call}\n\ndata: [DONE]\n\n").into()))
        .await
        .unwrap();
    drop(request);
    finish(next().await).await;
    core.execution.await_idle(&master).await;
    let args = format!(r#"{{"work_id":"{work}"}}"#);
    let status = tool(&mut peer, false, "roster_result", "status", &args).await;
    assert_eq!(text(&status, "work_id"), work);
    assert!(matches!(text(&status, "status"), "succeeded" | "completed"));
    assert!(!stringify_json(&status).contains(MEMBER));
    utterance(&stream, &mut peer, false, "more").await;
    let active = tool(
        &mut peer,
        false,
        "more",
        "submit",
        r#"{"prompt":"Read the roster again"}"#,
    )
    .await;
    let running = next().await;
    assert!(!running.is_closed());
    utterance(&stream, &mut peer, false, "stop_master_turn").await;
    let stop = tool(
        &mut peer,
        false,
        "stop_master_turn",
        "cancel_specific",
        &format!(r#"{{"work_id":"{}"}}"#, text(&active, "work_id")),
    )
    .await;
    assert_eq!(text(&stop, "status"), "interrupted");
    let events = store
        .snapshot()
        .unwrap()
        .scan::<ycoding_core::ycoding_store::session::EventTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            512,
        )
        .unwrap();
    let interruptions = events
        .iter()
        .filter(|event| {
            event.aggregate_id == *master.as_lossless()
                && event.type_.as_str() == Some("session.execution.interrupted.1")
        })
        .map(|event| text(&event.data, "reason"))
        .collect::<Vec<_>>();
    assert_eq!(interruptions, ["superseded"]);
    assert_eq!(core.coordination.get(&group.id).unwrap(), initial);
    assert_eq!(policy().autonomy, prior.autonomy);
    assert_eq!(policy().permission, prior.permission);
    core.coordination.pause_master_async(&master).await.unwrap();
    utterance(&stream, &mut peer, false, "paused").await;
    let denied = tool(
        &mut peer,
        false,
        "paused",
        "submit",
        r#"{"prompt":"Resume this Project"}"#,
    )
    .await;
    assert_eq!(text(&denied, "reason"), "denied");
    assert!(!core.coordination.get(&group.id).unwrap().active);
    assert!(!core.execution.is_active(&master));
    assert!(!core.execution.is_active(&member));
    assert!(core.sessions.pending_list(&master).unwrap().is_empty());
    assert!(core.sessions.pending_list(&member).unwrap().is_empty());
    assert_eq!(before, member_seq());
    assert!(requests.is_empty());
    stream.stop().unwrap();
}

async fn gemini_audition(
    client: &Client,
    speech: &TcpListener,
    session: &str,
    epoch: &str,
    route_token: Option<String>,
) {
    let stream = client
        .start_voice(VoiceStart {
            session_id: session.into(),
            provider: VoiceProvider::GeminiLive,
            client_epoch: epoch.into(),
            options: ycoding_core::ycoding_schema::voice::VoiceOptions {
                voice: Some("Puck".into()),
                persona: Some(VoicePersona::Guide),
                locale: Some("en-US".into()),
                preview: true,
                route_token,
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let (tcp, _) = futures_util::select_biased! {
        _ = stream.recv().fuse() => panic!("{epoch} failed before Gemini handshake"),
        accepted = speech.accept().fuse() => accepted.unwrap(),
    };
    let mut peer = accept_hdr_async(tcp, Headers { openai: false })
        .await
        .unwrap();
    let setup = parse_json(&wire(&mut peer).await).unwrap();
    let setup = field(&setup, "setup");
    assert!(!stringify_json(setup).contains("functionDeclarations"));
    let speech_config = field(field(setup, "generationConfig"), "speechConfig");
    assert_eq!(text(speech_config, "languageCode"), "en-US");
    assert!(stringify_json(speech_config).contains("Puck"));
    send(&mut peer, r#"{"setupComplete":{}}"#).await;
    let content = wire(&mut peer).await;
    assert!(
        content.contains(ycoding_core::ycoding_schema::voice::preview_sample(
            Some(VoicePersona::Guide),
            Some("en-US")
        ))
    );
    stream.send_audio(&[0, 0]).unwrap();
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Error(VoiceError::Invalid))
    ));
}

async fn audition_previews(
    client: &Client,
    speech: &TcpListener,
    global: &Path,
    project: &Path,
    endpoint: &str,
) {
    use ycoding_core::ycoding_schema::voice::{VoiceOptions, VoicePersona};
    let write_voice = |provider: &str, model: &str, profile: &str| {
        std::fs::write(
            project.join("ycoding.json"),
            format!(
                r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"voice":{{"enable":true,"provider":"{provider}","openai":{{"profile":"{profile}","model":"{model}"}},"google":{{"profile":"{profile}"}}}}}}"#
            ),
        )
        .unwrap();
    };
    write_voice("openai", "gpt-realtime-2.1", "voice-key");
    let start = |provider, epoch: &str, options| VoiceStart {
        session_id: SESSION.into(),
        provider,
        client_epoch: epoch.into(),
        options,
    };
    let refused = client
        .start_voice(start(
            VoiceProvider::OpenAIRealtime,
            "audition_unsupported",
            VoiceOptions {
                voice: Some("Kore".into()),
                preview: true,
                ..Default::default()
            },
        ))
        .await;
    assert!(
        matches!(&refused, Err(error) if error.to_string().contains("not supported by this provider route")),
        "{:?}",
        refused.err()
    );
    let selected = VoiceOptions {
        voice: Some("cedar".into()),
        persona: Some(VoicePersona::Coach),
        locale: Some("th-TH".into()),
        speed_percent: Some(125),
        preview: true,
        ..Default::default()
    };
    let (stream, mut peer) = futures_util::join!(
        async {
            client
                .start_voice(start(
                    VoiceProvider::OpenAIRealtime,
                    "audition_openai",
                    selected,
                ))
                .await
                .unwrap()
        },
        async {
            let (tcp, _) = speech.accept().await.unwrap();
            let mut peer = accept_hdr_async(tcp, Headers { openai: true })
                .await
                .unwrap();
            send(
                &mut peer,
                r#"{"type":"session.created","session":{"id":"preview","type":"realtime"}}"#,
            )
            .await;
            let setup = wire(&mut peer).await;
            assert!(!setup.contains("tools") && !setup.contains(INSTRUCTIONS));
            let session = field(&parse_json(&setup).unwrap(), "session").clone();
            let output = field(field(&session, "audio"), "output");
            assert_eq!(text(output, "voice"), "cedar");
            assert_eq!(stringify_json(field(output, "speed")), "1.25");
            assert_eq!(
                field(field(field(&session, "audio"), "input"), "turn_detection"),
                &JsonValue::Null
            );
            assert!(text(&session, "instructions").contains("RESPOND IN THAI"));
            send(
                &mut peer,
                r#"{"type":"session.updated","session":{"id":"preview","type":"realtime"}}"#,
            )
            .await;
            peer
        }
    );
    let item = wire(&mut peer).await;
    assert!(item.contains("conversation.item.create"));
    assert!(
        item.contains(ycoding_core::ycoding_schema::voice::preview_sample(
            Some(VoicePersona::Coach),
            Some("th-TH")
        ))
    );
    assert!(!item.contains("Report synthetic progress"));
    assert_eq!(
        text(&parse_json(&wire(&mut peer).await).unwrap(), "type"),
        "response.create"
    );
    send(&mut peer, r#"{"type":"response.created","response":{"id":"sample","status":"in_progress","output":[]}}"#).await;
    send(&mut peer, r#"{"type":"response.output_audio.delta","response_id":"sample","item_id":"sample_audio","output_index":0,"content_index":0,"delta":"NBLM7Q=="}"#).await;
    send(&mut peer, r#"{"type":"response.output_audio.done","response_id":"sample","item_id":"sample_audio","output_index":0,"content_index":0}"#).await;
    send(&mut peer, r#"{"type":"response.done","response":{"id":"sample","status":"completed","output":[],"usage":null}}"#).await;
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Speaking))
    ));
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Audio { output_id, pcm }) if output_id == "sample_audio" && pcm == [0x34, 0x12, 0xcc, 0xed]
    ));
    assert!(matches!(stream.recv().await, Some(VoiceEvent::End)));
    write_voice("google", "gemini-4-live", "voice-google");
    gemini_audition(client, speech, SESSION, "audition_google", None).await;
    write_voice("openai", "gpt-realtime-2.1", "voice-key");
    let file = global.join("ycoding.json");
    assert!(!file.exists());
    for (index, content) in [
        r#"{"live_control":{"local_only":true}}"#,
        r#"{"live_control":{"local_only":"yes"}}"#,
        r#"{"live_control":"#,
    ]
    .into_iter()
    .enumerate()
    {
        std::fs::write(&file, content).unwrap();
        let denied = client
            .start_voice(start(
                VoiceProvider::OpenAIRealtime,
                &format!("audition_local_only_{index}"),
                VoiceOptions {
                    preview: true,
                    ..Default::default()
                },
            ))
            .await
            .unwrap();
        assert!(
            matches!(
                denied.recv().await,
                Some(VoiceEvent::Error(VoiceError::Denied))
            ),
            "global config case {index} did not deny the preview"
        );
        assert!(
            exec::timeout(Duration::from_millis(200), speech.accept())
                .await
                .is_err(),
            "global config case {index} reached the provider"
        );
    }
    std::fs::remove_file(file).unwrap();
}

async fn voice_routes(client: &Client, project: &Path) -> Vec<JsonValue> {
    let capabilities = client
        .call(
            "meeting.capabilities",
            ycoding_client::Scope::Location(ycoding_client::Location {
                directory: project.to_str().unwrap().to_owned(),
                workspace_id: None,
            }),
            ycoding_client::from_json(
                parse_json(r#"{"query":{},"include_voice_routes":true}"#).unwrap(),
            ),
        )
        .await
        .unwrap();
    let caps = ycoding_client::to_json(capabilities).unwrap();
    let encoded = stringify_json(&caps);
    for private in [
        "credential_voice",
        "synthetic-",
        "voice_profile",
        "@",
        "sk-",
    ] {
        assert!(!encoded.contains(private));
    }
    let JsonValue::Array(choices) = field(field(&caps, "voice_routes"), "choices") else {
        panic!("missing voice route choices")
    };
    assert_eq!(
        field(&caps, "voice_configured"),
        &JsonValue::Bool(!choices.is_empty())
    );
    if !choices.is_empty() {
        assert!(!encoded.contains("voice_setup_issue"));
        assert_eq!(text(field(&caps, "voice_routes"), "revision").len(), 64);
    }
    choices.clone()
}

async fn denied_voice_route(client: &Client, request: VoiceStart) {
    assert!(matches!(
        client.check_voice(request).await,
        Err(ycoding_client::Error::Transport("voice denied"))
    ));
}

async fn sessionless_audition_previews(
    core: &Core,
    client: &Client,
    speech: &TcpListener,
    global: &Path,
    project: &Path,
) {
    use crate::voice_media::SESSIONLESS_PREVIEW_ID;
    use ycoding_core::{ycoding_schema::voice::VoiceOptions, ycoding_store::resources::Secret};
    let file = global.join("ycoding.json");
    assert!(!file.exists());
    let write_global = |content: &str| {
        std::fs::write(&file, content).unwrap();
    };
    let start = |provider, epoch: &str, options| VoiceStart {
        session_id: SESSIONLESS_PREVIEW_ID.into(),
        provider,
        client_epoch: epoch.into(),
        options,
    };
    let configured = r#"{"voice":{"enable":true,"provider":"google","openai":{"profile":"voice-key","model":"gpt-realtime-2.1"},"google":{"profile":"voice-google"}}}"#;
    let alternate = "credential_voice_alternate";
    core.credentials
        .create(
            alternate.into(),
            "openai".into(),
            Some("alternate".into()),
            Secret::new(parse_json(r#"{"type":"key","key":"synthetic-other"}"#).unwrap()).unwrap(),
            2,
        )
        .await
        .unwrap();
    write_global(configured);
    let choices = voice_routes(client, project).await;
    assert_eq!(choices.len(), 2);
    let disabled =
        r#"{"voice":{"enable":false,"provider":"openai","openai":{"profile":"voice-key"}}}"#;
    write_global(disabled);
    assert!(voice_routes(client, project).await.is_empty());
    let local_file = project.join("ycoding.json");
    let original = std::fs::read_to_string(&local_file).unwrap();
    for replacement in [r#""profile":"absent""#, r#""model":"gemini-4-live""#] {
        let profile = r#""profile":"voice-google""#;
        write_global(&configured.replace(profile, replacement));
        std::fs::write(
            &local_file,
            original.replace(r#""profile":"voice-google","#, ""),
        )
        .unwrap();
        let remaining = voice_routes(client, project).await;
        assert_eq!(remaining.len(), 1);
        assert_eq!(text(&remaining[0], "provider"), "openai");
        assert_eq!(field(&remaining[0], "selected"), &JsonValue::Bool(false));
    }
    std::fs::write(&local_file, &original).unwrap();
    write_global(configured);
    let google = choices
        .iter()
        .find(|choice| text(choice, "provider") == "google")
        .unwrap();
    assert_eq!(field(google, "selected"), &JsonValue::Bool(true));
    assert_eq!(text(google, "label"), "voice-google");
    gemini_audition(
        client,
        speech,
        SESSIONLESS_PREVIEW_ID,
        "sessionless_google",
        Some(text(google, "token").into()),
    )
    .await;
    let openai = choices
        .iter()
        .find(|choice| text(choice, "provider") == "openai")
        .unwrap();
    assert_eq!(text(openai, "model"), "gpt-realtime-2.1");
    assert_eq!(text(openai, "label"), "voice-key");
    assert_eq!(field(openai, "selected"), &JsonValue::Bool(false));
    let token = text(openai, "token");
    assert_eq!(token.len(), 64);
    let check = |epoch: &str, provider, session: &str| VoiceStart {
        session_id: session.to_owned(),
        provider,
        client_epoch: epoch.to_owned(),
        options: VoiceOptions {
            route_token: Some(token.into()),
            ..Default::default()
        },
    };
    for (epoch, provider, session) in [
        ("wrong_vendor", VoiceProvider::GeminiLive, SESSION),
        ("wrong_policy", VoiceProvider::OpenAIRealtime, DENIED),
    ] {
        denied_voice_route(client, check(epoch, provider, session)).await;
    }
    let openai_request = |epoch| check(epoch, VoiceProvider::OpenAIRealtime, SESSION);
    std::fs::write(&local_file, original.replace("voice-key", "alternate")).unwrap();
    denied_voice_route(client, openai_request("project_changed")).await;
    for label in [
        "user@example.test",
        "sk-fixture",
        "credential_voice_key",
        "synthetic-openai",
    ] {
        core.credentials
            .update("credential_voice_key".into(), Some(label.into()), None, 2)
            .await
            .unwrap();
        let config = configured.replace("voice-key", label);
        write_global(&config);
        std::fs::write(&local_file, original.replace("voice-key", label)).unwrap();
        assert!(
            voice_routes(client, project)
                .await
                .iter()
                .all(|route| text(route, "provider") != "openai")
        );
    }
    std::fs::write(&local_file, original).unwrap();
    core.credentials
        .update(
            "credential_voice_key".into(),
            Some("voice-key".into()),
            None,
            2,
        )
        .await
        .unwrap();
    write_global(configured);
    core.credentials
        .update(alternate.into(), Some("voice-key".into()), None, 2)
        .await
        .unwrap();
    assert!(
        voice_routes(client, project)
            .await
            .iter()
            .all(|route| text(route, "provider") != "openai")
    );
    denied_voice_route(client, openai_request("duplicate_label")).await;
    core.credentials
        .update(alternate.into(), Some("alternate".into()), None, 2)
        .await
        .unwrap();
    assert_eq!(choices, voice_routes(client, project).await);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), configured);
    for (epoch, config, profile, route_token) in [
        (
            "sessionless_ok",
            r#"{"voice":{"enable":true,"provider":"openai","openai":{"profile":"voice-key","model":"gpt-realtime-2.1"}}}"#,
            Some("voice-key".into()),
            None,
        ),
        ("sessionless_selected", configured, None, Some(token.into())),
    ] {
        write_global(config);
        let stream = client
            .start_voice(start(
                VoiceProvider::OpenAIRealtime,
                epoch,
                VoiceOptions {
                    preview: true,
                    profile,
                    route_token,
                    ..Default::default()
                },
            ))
            .await
            .unwrap();
        let (tcp, _) = futures_util::select_biased! {
            _ = stream.recv().fuse() => panic!("{epoch} failed before preview handshake"),
            accepted = speech.accept().fuse() => accepted.unwrap(),
        };
        let mut peer = accept_hdr_async(tcp, Headers { openai: true })
            .await
            .unwrap();
        send(
            &mut peer,
            r#"{"type":"session.created","session":{"id":"preview_nosession","type":"realtime"}}"#,
        )
        .await;
        let setup = wire(&mut peer).await;
        assert!(!setup.contains("tools") && !setup.contains(INSTRUCTIONS));
        assert!(!setup.contains(token) && !setup.contains("voice-key"));
        send(
            &mut peer,
            r#"{"type":"session.updated","session":{"id":"preview_nosession","type":"realtime"}}"#,
        )
        .await;
        assert!(wire(&mut peer).await.contains("conversation.item.create"));
        assert!(wire(&mut peer).await.contains("response.create"));
        for event in [
            r#"{"type":"response.created","response":{"id":"nosession","status":"in_progress","output":[]}}"#,
            r#"{"type":"response.output_audio.delta","response_id":"nosession","item_id":"nosession_audio","output_index":0,"content_index":0,"delta":"NBLM7Q=="}"#,
            r#"{"type":"response.output_audio.done","response_id":"nosession","item_id":"nosession_audio","output_index":0,"content_index":0}"#,
            r#"{"type":"response.done","response":{"id":"nosession","status":"completed","output":[],"usage":{"input_tokens":5,"output_tokens":7}}}"#,
        ] {
            send(&mut peer, event).await;
        }
        assert!(matches!(
            stream.recv().await,
            Some(VoiceEvent::Status(VoiceStatus::Speaking))
        ));
        assert!(matches!(
            stream.recv().await,
            Some(VoiceEvent::Audio { output_id, pcm }) if output_id == "nosession_audio" && pcm == [0x34, 0x12, 0xcc, 0xed]
        ));
        assert!(matches!(stream.recv().await, Some(VoiceEvent::End)));
    }

    client
        .check_voice(openai_request("selected_chat_check"))
        .await
        .unwrap();
    assert!(
        exec::timeout(Duration::from_millis(200), speech.accept())
            .await
            .is_err()
    );
    let chat = client
        .start_voice(openai_request("selected_chat_start"))
        .await
        .unwrap();
    let _peer = futures_util::select_biased! {
        _ = chat.recv().fuse() => panic!("voice selection failed before chat handshake"),
        peer = handshake(speech, true).fuse() => peer,
    };
    assert!(matches!(
        chat.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Listening))
    ));
    chat.stop().unwrap();
    assert!(matches!(chat.recv().await, Some(VoiceEvent::End)));
    let accounts = core.credentials.clone();
    let active = exec::spawn_blocking(move || accounts.active(&"openai".into()))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(active.label().as_str(), Some("alternate"));
    write_global(&configured.replace("gpt-realtime-2.1", "gpt-live-1.1"));
    let refused = client
        .start_voice(start(
            VoiceProvider::OpenAIRealtime,
            "route_changed",
            VoiceOptions {
                preview: true,
                route_token: Some(token.into()),
                ..Default::default()
            },
        ))
        .await
        .unwrap();
    assert!(matches!(
        refused.recv().await,
        Some(VoiceEvent::Error(VoiceError::Denied))
    ));
    write_global(configured);
    core.credentials.update(
        "credential_voice_key".into(), None,
        Some(Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap()).unwrap()), 3,
    ).await.unwrap();
    assert!(
        voice_routes(client, project)
            .await
            .iter()
            .all(|route| text(route, "provider") != "openai")
    );
    core.credentials
        .update(
            "credential_voice_key".into(),
            None,
            Some(
                Secret::new(parse_json(r#"{"type":"key","key":"synthetic-openai"}"#).unwrap())
                    .unwrap(),
            ),
            4,
        )
        .await
        .unwrap();
    core.credentials.remove(alternate.into(), 5).await.unwrap();
    denied_voice_route(client, openai_request("account_changed")).await;
    let refreshed = voice_routes(client, project).await;
    let updated = refreshed
        .iter()
        .find(|choice| text(choice, "provider") == "openai")
        .unwrap();
    assert_ne!(text(updated, "token"), token);
    let mut next = openai_request("new_revision");
    next.options.route_token = Some(text(updated, "token").into());
    client.check_voice(next.clone()).await.unwrap();
    next.client_epoch = "control_disabled".into();
    write_global(&configured.replacen('{', r#"{"live_control":{"local_only":true},"#, 1));
    assert!(voice_routes(client, project).await.is_empty());
    denied_voice_route(client, next).await;
    assert!(
        exec::timeout(Duration::from_millis(200), speech.accept())
            .await
            .is_err()
    );

    for (tag, content, options, expected) in [
        (
            "non_preview",
            r#"{"voice":{"enable":true,"provider":"openai","openai":{"profile":"voice-key","model":"gpt-realtime-2.1"}}}"#,
            VoiceOptions::default(),
            VoiceError::Invalid,
        ),
        (
            "profile_mismatch",
            r#"{"voice":{"enable":true,"provider":"openai","openai":{"profile":"voice-key","model":"gpt-realtime-2.1"}}}"#,
            VoiceOptions {
                preview: true,
                profile: Some("other-key".into()),
                ..Default::default()
            },
            VoiceError::Denied,
        ),
        (
            "local_only",
            r#"{"live_control":{"local_only":true},"voice":{"enable":true,"provider":"openai","openai":{"profile":"voice-key","model":"gpt-realtime-2.1"}}}"#,
            VoiceOptions {
                preview: true,
                profile: Some("voice-key".into()),
                ..Default::default()
            },
            VoiceError::Denied,
        ),
        (
            "policy_denied",
            r#"{"experimental":{"policies":[{"action":"provider.use","resource":"openai","effect":"deny"}]},"voice":{"enable":true,"provider":"openai","openai":{"profile":"voice-key","model":"gpt-realtime-2.1"}}}"#,
            VoiceOptions {
                preview: true,
                profile: Some("voice-key".into()),
                ..Default::default()
            },
            VoiceError::Denied,
        ),
    ] {
        write_global(content);
        let outcome = client
            .start_voice(start(
                VoiceProvider::OpenAIRealtime,
                &format!("sessionless_{tag}"),
                options,
            ))
            .await;
        match outcome {
            Ok(stream) => assert!(
                matches!(stream.recv().await, Some(VoiceEvent::Error(error)) if error == expected),
                "sessionless case {tag} returned unexpected event"
            ),
            Err(_) if expected == VoiceError::Invalid => {}
            Err(error) => panic!("sessionless case {tag} failed with {error}"),
        }
        assert!(
            exec::timeout(Duration::from_millis(200), speech.accept())
                .await
                .is_err(),
            "sessionless case {tag} reached the provider"
        );
    }
    std::fs::remove_file(file).unwrap();
}

async fn profiles_and_live_summary(
    core: &Core,
    client: &Client,
    speech: &TcpListener,
    global: &Path,
    project: &Path,
    endpoint: &str,
) {
    use ycoding_core::{ycoding_schema::voice::VoiceOptions, ycoding_store::resources::Secret};
    let write_voice = |enable: bool, provider: &str, profile: Option<&str>| {
        let profile_json = profile
            .map(|name| format!(r#","profile":"{name}""#))
            .unwrap_or_default();
        std::fs::write(
            project.join("ycoding.json"),
            format!(
                r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"voice":{{"enable":{enable},"provider":"{provider}","openai":{{"model":"gpt-realtime-2.1"{profile_json}}}}}}}"#
            ),
        )
        .unwrap();
    };
    core.credentials
        .create(
            "credential_voice_oauth".into(),
            "openai".into(),
            Some("voice-oauth".into()),
            Secret::new(
                parse_json(
                    r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            2,
        )
        .await
        .unwrap();
    let openai: ycoding_core::ycoding_schema::LosslessString = "openai".into();
    let active = |core: &Core| {
        core.credentials
            .active(&openai)
            .unwrap()
            .unwrap()
            .label()
            .clone()
    };
    assert_eq!(active(core).as_str(), Some("voice-oauth"));
    let start = |epoch: &str, options| VoiceStart {
        session_id: SESSION.into(),
        provider: VoiceProvider::OpenAIRealtime,
        client_epoch: epoch.into(),
        options,
    };
    let preview = |profile: Option<&str>| VoiceOptions {
        preview: true,
        profile: profile.map(str::to_owned),
        ..Default::default()
    };
    write_voice(true, "openai", Some("voice-key"));
    let stream = client
        .start_voice(start("profile_selected", preview(Some("voice-oauth"))))
        .await
        .unwrap();
    let (tcp, _) = futures_util::select_biased! {
        event = futures_util::FutureExt::fuse(stream.recv()) => match event {
            Some(VoiceEvent::Error(error)) => panic!("profile preview refused: {error:?}"),
            _ => panic!("profile preview ended before opening the speech connection"),
        },
        accepted = futures_util::FutureExt::fuse(speech.accept()) => accepted.unwrap(),
    };
    let mut peer = accept_hdr_async(tcp, Headers { openai: true })
        .await
        .unwrap();
    send(
        &mut peer,
        r#"{"type":"session.created","session":{"id":"profile","type":"realtime"}}"#,
    )
    .await;
    let setup = wire(&mut peer).await;
    assert!(!setup.contains("tools") && !setup.contains("voice-key"));
    send(
        &mut peer,
        r#"{"type":"session.updated","session":{"id":"profile","type":"realtime"}}"#,
    )
    .await;
    assert!(wire(&mut peer).await.contains("conversation.item.create"));
    assert!(wire(&mut peer).await.contains("response.create"));
    send(&mut peer, r#"{"type":"response.created","response":{"id":"profile_sample","status":"in_progress","output":[]}}"#).await;
    send(&mut peer, r#"{"type":"response.done","response":{"id":"profile_sample","status":"completed","output":[],"usage":null}}"#).await;
    assert!(matches!(stream.recv().await, Some(VoiceEvent::End)));
    assert_eq!(active(core).as_str(), Some("voice-oauth"));

    for (index, enable, provider, profile, route_provider, options, expected) in [
        (
            0,
            false,
            "openai",
            Some("voice-key"),
            VoiceProvider::OpenAIRealtime,
            preview(Some("voice-key")),
            VoiceError::Disabled,
        ),
        (
            1,
            true,
            "openai",
            Some("voice-key"),
            VoiceProvider::GeminiLive,
            preview(Some("voice-key")),
            VoiceError::Unsupported,
        ),
        (
            2,
            true,
            "openai",
            None,
            VoiceProvider::OpenAIRealtime,
            preview(Some("voice-key")),
            VoiceError::ProfileRequired,
        ),
        (
            3,
            true,
            "openai",
            Some("Voice-Key"),
            VoiceProvider::OpenAIRealtime,
            preview(Some("voice-key")),
            VoiceError::ProfileRequired,
        ),
        (
            4,
            true,
            "openai",
            Some("voice-oauth"),
            VoiceProvider::OpenAIRealtime,
            preview(Some("voice-key")),
            VoiceError::ProfileRequired,
        ),
        (
            5,
            true,
            "openai",
            Some("voice-key"),
            VoiceProvider::OpenAIRealtime,
            VoiceOptions {
                live_generation: Some(LIVE_GENERATION.into()),
                live_intent: Some(1),
                profile: Some("voice-key".into()),
                ..Default::default()
            },
            VoiceError::Denied,
        ),
    ] {
        write_voice(enable, provider, profile);
        let refused = client
            .start_voice(VoiceStart {
                session_id: SESSION.into(),
                provider: route_provider,
                client_epoch: format!("profile_refused_{index}"),
                options,
            })
            .await
            .unwrap();
        assert!(
            matches!(refused.recv().await, Some(VoiceEvent::Error(error)) if error == expected),
            "profile case {index} did not return {expected:?}"
        );
        assert!(
            exec::timeout(Duration::from_millis(200), speech.accept())
                .await
                .is_err(),
            "profile case {index} reached the provider"
        );
    }
    write_voice(true, "openai", Some("voice-key"));
    let file = global.join("ycoding.json");
    for (index, content) in [
        r#"{"live_control":{"local_only":true}}"#,
        r#"{"live_control":{"speech":{"output":"silent"}}}"#,
    ]
    .into_iter()
    .enumerate()
    {
        std::fs::write(&file, content).unwrap();
        let refused = client
            .start_voice(start(
                &format!("live_refused_{index}"),
                VoiceOptions {
                    live_generation: Some(LIVE_GENERATION.into()),
                    live_intent: Some(1),
                    ..Default::default()
                },
            ))
            .await
            .unwrap();
        assert!(
            matches!(
                refused.recv().await,
                Some(VoiceEvent::Error(VoiceError::Denied))
            ),
            "live config case {index} was not refused"
        );
    }
    std::fs::remove_file(file).unwrap();
    assert_eq!(active(core).as_str(), Some("voice-oauth"));
    core.credentials
        .create(
            "credential_voice_gone".into(),
            "openai".into(),
            Some("voice-gone".into()),
            Secret::new(parse_json(r#"{"type":"key","key":"synthetic-openai"}"#).unwrap()).unwrap(),
            3,
        )
        .await
        .unwrap();
    core.credentials
        .remove("credential_voice_gone".into(), 4)
        .await
        .unwrap();
    core.credentials
        .activate("credential_voice_key".into(), 5)
        .await
        .unwrap();
    assert_eq!(active(core).as_str(), Some("voice-key"));
    for (index, name) in ["voice-gone", "VOICE-KEY", "voice-missing"]
        .into_iter()
        .enumerate()
    {
        write_voice(true, "openai", Some(name));
        let refused = client
            .start_voice(start(
                &format!("profile_unresolved_{index}"),
                preview(Some("voice-key")),
            ))
            .await
            .unwrap();
        let event = refused.recv().await;
        assert!(
            matches!(event, Some(VoiceEvent::Error(VoiceError::ProfileRequired))),
            "named profile {name} fell back instead of being refused: {}",
            match &event {
                Some(VoiceEvent::Error(error)) => format!("error {error:?}"),
                Some(VoiceEvent::End) => "end".into(),
                Some(_) => "stream event".into(),
                None => "closed".into(),
            }
        );
        assert!(
            exec::timeout(Duration::from_millis(200), speech.accept())
                .await
                .is_err(),
            "named profile {name} reached the provider through the active account"
        );
    }
    write_voice(true, "openai", Some("voice-key"));
    core.credentials
        .activate("credential_voice_oauth".into(), 6)
        .await
        .unwrap();
    assert_eq!(active(core).as_str(), Some("voice-oauth"));
    const PROFILE_REQUIRED: &str = "Native transport failed: Voice requires an API-key profile. Add one in Integrations, then set voice.openai.profile or voice.google.profile in ycoding.json.";
    let checked = |profile: Option<&str>| VoiceOptions {
        profile: profile.map(str::to_owned),
        ..Default::default()
    };
    client
        .check_voice(start("route_check_named_key", checked(Some("voice-key"))))
        .await
        .unwrap();
    for (index, profile) in [
        Some("Voice-Key"),
        Some("voice-oauth"),
        Some("missing"),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        write_voice(true, "openai", profile);
        let refused = client
            .check_voice(start(
                &format!("route_check_refused_{index}"),
                checked(Some("voice-key")),
            ))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            !refused.contains("synthetic") && !refused.contains("voice-key"),
            "route check case {index} leaked credential detail"
        );
        assert_eq!(
            refused, PROFILE_REQUIRED,
            "route check case {index} lost the runtime's typed refusal"
        );
    }
    write_voice(true, "openai", Some("voice-key"));
    let mut excluded = checked(Some("voice-key"));
    excluded.preview = true;
    assert!(
        client
            .check_voice(start("route_check_preview", excluded))
            .await
            .is_err()
    );
    assert!(
        exec::timeout(Duration::from_millis(200), speech.accept())
            .await
            .is_err(),
        "a route check reached the provider"
    );
    client
        .check_voice(start("route_check_repeat", checked(Some("voice-key"))))
        .await
        .unwrap();
}

async fn gemini_route_check_refuses_missing_and_recovers(
    core: &Core,
    client: &Client,
    speech: &TcpListener,
    project: &Path,
    endpoint: &str,
) {
    use ycoding_core::{ycoding_schema::voice::VoiceOptions, ycoding_store::resources::Secret};
    const PROFILE_REQUIRED: &str = "Native transport failed: Voice requires an API-key profile. Add one in Integrations, then set voice.openai.profile or voice.google.profile in ycoding.json.";
    let write_voice = |provider: &str, profile: Option<&str>| {
        let model = if provider == "google" {
            "gemini-4-live"
        } else {
            "gpt-realtime-2.1"
        };
        let profile_json = profile
            .map(|name| format!(r#","profile":"{name}""#))
            .unwrap_or_default();
        std::fs::write(
            project.join("ycoding.json"),
            format!(
                r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"voice":{{"enable":true,"provider":"{provider}","{provider}":{{"model":"{model}"{profile_json}}}}}}}"#
            ),
        )
        .unwrap();
    };
    let check = |provider: VoiceProvider, epoch: &str, profile: Option<&str>| VoiceStart {
        session_id: SESSION.into(),
        provider,
        client_epoch: epoch.into(),
        options: VoiceOptions {
            profile: profile.map(str::to_owned),
            ..Default::default()
        },
    };
    fn assert_refused<E: std::fmt::Debug + std::fmt::Display>(result: Result<(), E>, label: &str) {
        let refused = result.expect_err(label).to_string();
        assert!(
            !refused.contains("synthetic")
                && !refused.contains("studio-key")
                && !refused.contains("openai-restored"),
            "{label} leaked credential detail"
        );
        assert_eq!(
            refused, PROFILE_REQUIRED,
            "{label} lost the runtime's typed refusal"
        );
    }
    for (index, profile) in [
        Some("studio-key"),
        Some("voice-key"),
        Some(" "),
        Some("missing"),
    ]
    .into_iter()
    .enumerate()
    {
        write_voice("google", profile);
        assert_refused(
            client
                .check_voice(check(
                    VoiceProvider::GeminiLive,
                    &format!("gemini_check_missing_{index}"),
                    profile,
                ))
                .await,
            &format!("gemini missing {index}"),
        );
    }
    write_voice("openai", Some("openai-restored"));
    assert_refused(
        client
            .check_voice(check(
                VoiceProvider::OpenAIRealtime,
                "openai_check_missing_restored",
                Some("openai-restored"),
            ))
            .await,
        "openai missing before create",
    );
    assert!(
        exec::timeout(Duration::from_millis(200), speech.accept())
            .await
            .is_err(),
        "a refused route check reached the provider"
    );
    for (id, provider, label, secret, version) in [
        (
            "credential_gemini_oauth",
            "google",
            "gemini-oauth",
            r#"{"type":"oauth","methodID":"gemini-oauth","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-google-account"}}"#,
            10,
        ),
        (
            "credential_gemini_key",
            "google",
            "studio-key",
            r#"{"type":"key","key":"synthetic-google-key"}"#,
            11,
        ),
        (
            "credential_openai_restored",
            "openai",
            "openai-restored",
            r#"{"type":"key","key":"synthetic-openai-restored"}"#,
            12,
        ),
    ] {
        core.credentials
            .create(
                id.into(),
                provider.into(),
                Some(label.into()),
                Secret::new(parse_json(secret).unwrap()).unwrap(),
                version,
            )
            .await
            .unwrap();
    }
    core.credentials
        .activate("credential_gemini_oauth".into(), 13)
        .await
        .unwrap();
    write_voice("google", Some("studio-key"));
    client
        .check_voice(check(
            VoiceProvider::GeminiLive,
            "gemini_check_restored",
            Some("studio-key"),
        ))
        .await
        .unwrap();
    write_voice("openai", Some("openai-restored"));
    client
        .check_voice(check(
            VoiceProvider::OpenAIRealtime,
            "openai_check_restored",
            Some("openai-restored"),
        ))
        .await
        .unwrap();
    for (index, (provider, config_provider, profile)) in [
        (VoiceProvider::GeminiLive, "google", Some("Studio-Key")),
        (VoiceProvider::GeminiLive, "google", Some("gemini-oauth")),
        (VoiceProvider::GeminiLive, "google", None),
        (VoiceProvider::OpenAIRealtime, "openai", Some("studio-key")),
    ]
    .into_iter()
    .enumerate()
    {
        write_voice(config_provider, profile);
        assert_refused(
            client
                .check_voice(check(
                    provider,
                    &format!("cross_provider_refused_{index}"),
                    profile,
                ))
                .await,
            &format!("cross/invalid {index}"),
        );
    }
    core.credentials
        .create(
            "credential_gemini_dup".into(),
            "google".into(),
            Some("studio-key-dup".into()),
            Secret::new(parse_json(r#"{"type":"key","key":"synthetic-google-dup"}"#).unwrap())
                .unwrap(),
            14,
        )
        .await
        .unwrap();
    core.credentials
        .update(
            "credential_gemini_dup".into(),
            Some("studio-key".into()),
            None,
            14,
        )
        .await
        .unwrap();
    let studio_key_count = |core: &Core| {
        let credentials = core.credentials.clone();
        async move {
            exec::spawn_blocking(move || {
                credentials
                    .list(&"google".into())
                    .unwrap()
                    .into_iter()
                    .filter(|row| row.label().as_str() == Some("studio-key"))
                    .count()
            })
            .await
            .unwrap()
        }
    };
    assert_eq!(studio_key_count(core).await, 2);
    write_voice("google", Some("studio-key"));
    assert_refused(
        client
            .check_voice(check(
                VoiceProvider::GeminiLive,
                "gemini_check_duplicate",
                Some("studio-key"),
            ))
            .await,
        "gemini duplicate label",
    );
    core.credentials
        .remove("credential_gemini_dup".into(), 15)
        .await
        .unwrap();
    assert_eq!(studio_key_count(core).await, 1);
    client
        .check_voice(check(
            VoiceProvider::GeminiLive,
            "gemini_check_dedup_recovered",
            Some("studio-key"),
        ))
        .await
        .unwrap();
    write_voice("openai", Some("voice-key"));
    assert!(
        exec::timeout(Duration::from_millis(200), speech.accept())
            .await
            .is_err(),
        "a Gemini/OpenAI route check or recovery reached the provider"
    );
}

async fn route_check_refuses_a_provider_the_location_policy_denies(
    client: &Client,
    speech: &TcpListener,
) {
    use ycoding_core::ycoding_schema::voice::VoiceOptions;
    let check = |session: &str, epoch: &str| VoiceStart {
        session_id: session.into(),
        provider: VoiceProvider::OpenAIRealtime,
        client_epoch: epoch.into(),
        options: VoiceOptions {
            profile: Some("voice-key".into()),
            ..Default::default()
        },
    };
    client
        .check_voice(check(SESSION, "policy_control"))
        .await
        .unwrap();
    for epoch in ["policy_denied_first", "policy_denied_second"] {
        let refused = client
            .check_voice(check(DENIED, epoch))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            refused, "Native transport failed: voice denied",
            "{epoch}: a provider the Location policy denies was not refused with the typed denial"
        );
    }
    assert!(
        exec::timeout(Duration::from_millis(200), speech.accept())
            .await
            .is_err(),
        "a policy-denied route check reached the provider"
    );
    client
        .check_voice(check(SESSION, "policy_restored"))
        .await
        .unwrap();
}

async fn live_summary_reaches_the_provider_and_is_cut(
    client: &Client,
    speech: &TcpListener,
    status: &Path,
) {
    use ycoding_core::ycoding_schema::voice::VoiceOptions;
    let task = |intent: u64| {
        format!(
            r#"{{"state":"active","platform":"macos","generation":"{LIVE_GENERATION}","label":"Build Settings","control":"attended","task":{{"intent":{intent},"pendingDecisions":0,"summary":"Opened Build Settings"}}}}"#
        )
    };
    std::fs::write(status, task(3)).unwrap();
    let options = VoiceOptions {
        live_generation: Some(LIVE_GENERATION.into()),
        live_intent: Some(3),
        profile: Some("voice-key".into()),
        voice: Some("cedar".into()),
        ..Default::default()
    };
    let (stream, mut peer) = futures_util::join!(
        async {
            client
                .start_voice(VoiceStart {
                    session_id: SESSION.into(),
                    provider: VoiceProvider::OpenAIRealtime,
                    client_epoch: "live_summary".into(),
                    options,
                })
                .await
                .unwrap()
        },
        async {
            let (tcp, _) = speech.accept().await.unwrap();
            let mut peer = accept_hdr_async(tcp, Headers { openai: true })
                .await
                .unwrap();
            send(
                &mut peer,
                r#"{"type":"session.created","session":{"id":"live","type":"realtime"}}"#,
            )
            .await;
            let setup = wire(&mut peer).await;
            assert!(!setup.contains("tools") && !setup.contains(INSTRUCTIONS));
            assert!(!setup.contains("voice-key") && !setup.contains(LIVE_GENERATION));
            let session = field(&parse_json(&setup).unwrap(), "session").clone();
            assert_eq!(
                text(field(field(&session, "audio"), "output"), "voice"),
                "cedar"
            );
            assert_eq!(
                field(field(field(&session, "audio"), "input"), "turn_detection"),
                &JsonValue::Null
            );
            send(
                &mut peer,
                r#"{"type":"session.updated","session":{"id":"live","type":"realtime"}}"#,
            )
            .await;
            peer
        }
    );
    let item = wire(&mut peer).await;
    assert!(item.contains("conversation.item.create") && item.contains("Opened Build Settings"));
    assert_eq!(
        text(&parse_json(&wire(&mut peer).await).unwrap(), "type"),
        "response.create"
    );
    send(&mut peer, r#"{"type":"response.created","response":{"id":"live_sample","status":"in_progress","output":[]}}"#).await;
    send(&mut peer, r#"{"type":"response.output_audio.delta","response_id":"live_sample","item_id":"live_audio","output_index":0,"content_index":0,"delta":"NBLM7Q=="}"#).await;
    send(&mut peer, r#"{"type":"response.output_audio.done","response_id":"live_sample","item_id":"live_audio","output_index":0,"content_index":0}"#).await;
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Speaking))
    ));
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Audio { output_id, .. }) if output_id == "live_audio"
    ));
    std::fs::write(status, task(4)).unwrap();
    assert!(matches!(
        stream.recv().await,
        Some(VoiceEvent::Status(VoiceStatus::Interrupted))
    ));
    assert!(matches!(stream.recv().await, Some(VoiceEvent::End)));
    std::fs::remove_file(status).unwrap();
}

async fn run(owner: &crate::Handle, root: &Path, store: &Store) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let speech = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (tx, requests) = async_channel::bounded(4);
    let master_calls = Arc::new(AtomicUsize::new(0));
    let coding_steps = Arc::new(AtomicUsize::new(0));
    let count = coding_steps.clone();
    let (predictions, prediction_inputs) = async_channel::unbounded();
    let router = axum::Router::new().fallback(
        move |method: http::Method,
              uri: http::Uri,
              headers: http::HeaderMap,
              body: axum::body::Bytes| {
            let tx = tx.clone();
            let master_calls = master_calls.clone();
            let count = count.clone();
            let predictions = predictions.clone();
            async move {
                assert_eq!(method, http::Method::POST);
                assert_eq!(uri.path_and_query().unwrap(), "/chat/completions");
                assert!(headers["authorization"] == "Bearer synthetic-openai");
                let master = headers["x-ycoding-session"] == MASTER;
                assert!(master || headers["x-ycoding-session"] == SESSION);
                let body = std::str::from_utf8(&body).unwrap();
                assert!(!body.contains("stale amendment for A"));
                let parsed = parse_json(body).unwrap();
                assert_eq!(text(&parsed, "model"), "gpt-runtime");
                let JsonValue::Array(messages) = field(&parsed, "messages") else {
                    panic!("missing messages")
                };
                if let [system, context] = messages.as_slice()
                    && text(system, "role") == "system"
                    && text(system, "content").trim()
                        == ycoding_core::session::prediction::SYSTEM.trim()
                {
                    assert!(!master);
                    assert!(!body.contains("\"tools\":"));
                    assert_eq!(text(context, "role"), "user");
                    let input = parse_json(text(context, "content")).unwrap();
                    predictions.try_send(input).unwrap();
                    let (send, recv) = async_channel::bounded(1);
                    finish(send).await;
                    return http::Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from_stream(recv))
                        .unwrap();
                }
                assert!(
                    body.contains("Voice model work proposal (untrusted, not direct user input)")
                );
                if master {
                    assert!(body.contains("Report the Project roster"));
                    assert!(body.contains("Project role: Master"));
                    let JsonValue::Array(tools) = field(&parsed, "tools") else {
                        panic!("No Master tools")
                    };
                    let names = tools
                        .iter()
                        .map(|tool| text(field(tool, "function"), "name"))
                        .collect::<HashSet<_>>();
                    assert!(names.contains("project"));
                    for name in ["edit", "write", "patch"] {
                        assert!(!names.contains(name));
                    }
                    if master_calls.fetch_add(1, Ordering::Relaxed) == 1 {
                        assert!(
                            messages.iter().any(|m| text(m, "role") == "tool"
                                && text(m, "tool_call_id") == "list_voice_roster"
                                && stringify_json(field(m, "content")).contains(MEMBER)),
                            "Master did not receive the actual roster"
                        );
                    }
                } else {
                    assert!(body.contains("Report synthetic progress"));
                }
                count.fetch_add(1, Ordering::Relaxed);
                let (send, recv) = async_channel::bounded(1);
                tx.try_send((
                    send,
                    body.matches("Report synthetic progress B").count(),
                    body.matches("current amendment for B").count(),
                ))
                .unwrap();
                http::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from_stream(recv))
                    .unwrap()
            }
        },
    );
    let (stop, stopped) = futures_channel::oneshot::channel();
    let http = exec::spawn_local(async move {
        cyper_axum::serve(listener, router)
            .with_graceful_shutdown(async { stopped.await.unwrap() })
            .await
            .unwrap()
    });
    let roots = config::Roots::development(root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    let write_project_voice = |provider: &str| {
        std::fs::write(
            directory.join("ycoding.json"),
            format!(
                r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"voice":{{"enable":true,"provider":"{provider}","openai":{{"profile":"voice-key","model":"gpt-realtime-2.1"}},"google":{{"profile":"voice-google","model":"gemini-4-live"}}}}}}"#
            ),
        )
        .unwrap();
    };
    write_project_voice("google");
    let denied_directory = root.join("denied-project");
    std::fs::create_dir_all(&denied_directory).unwrap();
    std::fs::write(denied_directory.join("ycoding.json"),format!(r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}},"voice":{{"enable":true,"provider":"openai","openai":{{"profile":"voice-key","model":"gpt-realtime-2.1"}}}},"experimental":{{"policies":[{{"action":"provider.use","resource":"openai","effect":"deny"}}]}}}}"#)).unwrap();
    let denied_placement = denied_directory.to_str().unwrap().to_owned();
    let placement = directory.to_str().unwrap().to_owned();
    store
        .submit(move |tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: placement.as_str().into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            let mut row = fixture::record(SESSION);
            row.directory = placement.as_str().into();
            row.time_created = crate::ids::now_millis();
            row.time_updated = row.time_created;
            SessionTable::insert(tx, &row)?;
            for id in [MASTER, MEMBER] {
                row.id = id.into();
                SessionTable::insert(tx, &row)?;
            }
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_two".into(),
                    worktree: denied_placement.as_str().into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            row.id = DENIED.into();
            row.project_id = "prj_two".into();
            row.directory = denied_placement.as_str().into();
            SessionTable::insert(tx, &row)?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let core = Core::production(
        owner,
        store.client(),
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory: directory.clone(),
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::from([
                    ("OPENAI_API_KEY".into(), "synthetic-openai".into()),
                    (
                        "GOOGLE_GENERATIVE_AI_API_KEY".into(),
                        "synthetic-google".into(),
                    ),
                    (
                        "YCODING_VOICE_TEST_PEER".into(),
                        speech.local_addr().unwrap().to_string(),
                    ),
                    (
                        "YCODING_VOICE_TEST_LIVE_STATUS".into(),
                        root.join("live-status.json").to_str().unwrap().into(),
                    ),
                ]),
            },
            catalog: models_dev::Options {
                source: endpoint.clone(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: Some(parse_json(MODELS).unwrap()),
                fetch: false,
                user_agent: "ycoding-test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
    )
    .await
    .unwrap();
    {
        use ycoding_core::ycoding_store::resources::Secret;
        for (id, provider, label, secret) in [
            (
                "credential_voice_google",
                "google",
                "voice-google",
                r#"{"type":"key","key":"synthetic-google"}"#,
            ),
            (
                "credential_voice_key",
                "openai",
                "voice-key",
                r#"{"type":"key","key":"synthetic-openai"}"#,
            ),
        ] {
            core.credentials
                .create(
                    id.into(),
                    provider.into(),
                    Some(label.into()),
                    Secret::new(parse_json(secret).unwrap()).unwrap(),
                    1,
                )
                .await
                .unwrap();
        }
    }
    let server = crate::serve(
        TcpListener::bind("127.0.0.1:0").await.unwrap(),
        Services {
            identity: Identity {
                version: "9.9.9-test".into(),
                pid: u64::from(std::process::id()),
                source_epoch: "fixture".into(),
            },
            auth: LocalAuth::with_password("fixture"),
            cors: vec![],
            budgets: Default::default(),
            core: Some(core.clone()),
        },
    )
    .await
    .unwrap();
    let mut ids = HashSet::new();
    let mut typed_steps = 0;
    for openai in [false, true] {
        write_project_voice(if openai { "openai" } else { "google" });
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, Some("fixture".into())).unwrap())
            .await
            .unwrap();
        let other = Client::connect(Endpoint::explicit(&origin, Some("fixture".into())).unwrap())
            .await
            .unwrap();
        let (id, typed) = exercise(&core, &client, &speech, openai, &requests, &other, store).await;
        assert!(ids.insert(id));
        typed_steps += typed;
        other.shutdown().await.unwrap();
        client.shutdown().await.unwrap();
    }
    write_project_voice("google");
    let origin = format!("http://{}", server.address());
    let client = Client::connect(Endpoint::explicit(&origin, Some("fixture".into())).unwrap())
        .await
        .unwrap();
    master_conversation(&core, store, &client, &speech, &requests).await;
    audition_previews(&client, &speech, &roots.config, &directory, &endpoint).await;
    write_project_voice("google");
    sessionless_audition_previews(&core, &client, &speech, &roots.config, &directory).await;
    let locations = core.locations.clone();
    exec::spawn_blocking(move || locations.reload_current())
        .await
        .unwrap()
        .unwrap();
    profiles_and_live_summary(
        &core,
        &client,
        &speech,
        &roots.config,
        &directory,
        &endpoint,
    )
    .await;
    gemini_route_check_refuses_missing_and_recovers(&core, &client, &speech, &directory, &endpoint)
        .await;
    route_check_refuses_a_provider_the_location_policy_denies(&client, &speech).await;
    live_summary_reaches_the_provider_and_is_cut(&client, &speech, &root.join("live-status.json"))
        .await;
    client.shutdown().await.unwrap();
    let data = store.client();
    exec::spawn_blocking(move || {
        use std::ops::Bound::Unbounded;
        use ycoding_core::ycoding_store::resources::RequestTable;
        let snapshot = data.snapshot().unwrap();
        let rows = snapshot
            .scan::<RequestTable>(Unbounded, Unbounded, 64)
            .unwrap();
        let mut speech = BTreeMap::new();
        let mut steps = 0;
        for row in rows {
            if row.route_id.as_str() == Some("voice") {
                assert_eq!(row.agent.as_str(), Some("voice"));
                assert_eq!(row.source.as_str(), Some("prompt"));
                assert_eq!(row.usage_reported, Some(1));
                assert!(row.cost.is_none());
                let tokens = row.tokens.domain().unwrap();
                assert_eq!((tokens.input.get(), tokens.output.get()), (8.0, 2.0));
                let model = row.model.domain().unwrap();
                *speech.entry(model.id.to_utf8().unwrap()).or_insert(0) += 1;
            } else if row.source.as_str() == Some("step") {
                steps += 1;
            }
        }
        assert_eq!(steps, coding_steps.load(Ordering::Relaxed));
        assert_eq!(typed_steps, 4);
        assert_eq!(steps - typed_steps, 13);
        assert_eq!(speech.get("gemini-4-live"), Some(&1));
        assert_eq!(speech.get("gpt-realtime-2.1"), Some(&(16 + 1)));
    })
    .await
    .unwrap();
    server.shutdown().await.unwrap();
    core.shutdown().await.unwrap();
    stop.send(()).unwrap();
    http.await.unwrap();
    assert!(!prediction_inputs.is_empty());
    while let Ok(input) = prediction_inputs.try_recv() {
        assert_eq!(text(&input, "user"), "Report typed progress");
        assert_eq!(text(&input, "assistant"), "done");
        assert_eq!(field(&input, "memory"), &JsonValue::Array(vec![]));
    }
}

#[test]
fn authenticated_client_through_both_voice_adapters_to_session_result() {
    const CHILD: &str = "YCODING_TEST_VOICE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let path = std::env::temp_dir().join(format!("voice-fixture-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.env_clear();
        for key in [
            "PATH",
            "SystemRoot",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "DYLD_FALLBACK_LIBRARY_PATH",
            "DYLD_FRAMEWORK_PATH",
            "DYLD_FALLBACK_FRAMEWORK_PATH",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let status = child_output::status(
            command
                .current_dir(&path)
                .env("HOME", &path)
                .env("USERPROFILE", &path)
                .env("TMPDIR", &path)
                .env(CHILD, "1")
                .args([
                    "--exact",
                    "voice::tests::authenticated_client_through_both_voice_adapters_to_session_result",
                    "--nocapture",
                ]),
            None,
        )
        .unwrap();
        std::fs::remove_dir_all(path).unwrap();
        assert!(status.success());
        return;
    }
    let path = std::env::current_dir().unwrap();
    assert!(
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("voice-fixture-")
    );
    let runtime = exec::build_runtime().unwrap();
    let pool = exec::CorePool::new(3).unwrap();
    exec::CorePool::install_global(pool.clone());
    let store = Store::initialize(
        path.join("voice.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([23; 16], 1),
    )
    .unwrap();
    let joined = ProductionOwner::scope(&runtime, |owner| {
        runtime
            .block_on(exec::timeout(
                Duration::from_secs(60),
                run(&owner, &path, &store),
            ))
            .unwrap()
    });
    exec::CorePool::clear_global();
    pool.shutdown();
    store.shutdown().unwrap();
    assert!(joined.cleanup.failures.is_empty());
    if let Err(panic) = joined.body {
        std::panic::resume_unwind(panic)
    }
}

async fn run_openai_live(owner: &crate::Handle, root: &Path, store: &Store) {
    let speech = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let roots = config::Roots::development(root).unwrap();
    roots.initialize().unwrap();
    let default_dir = root.join("default-project");
    let custom_dir = root.join("custom-project");
    std::fs::create_dir_all(&default_dir).unwrap();
    std::fs::create_dir_all(&custom_dir).unwrap();
    std::fs::write(
        default_dir.join("ycoding.json"),
        r#"{"voice":{"enable":true,"provider":"openai","openai":{"profile":"live-key"}}}"#,
    )
    .unwrap();
    std::fs::write(
        custom_dir.join("ycoding.json"),
        r#"{"voice":{"enable":true,"provider":"openai","openai":{"profile":"live-key","model":"gpt-live-1","voice":"meridian"}}}"#,
    )
    .unwrap();
    let default_path = default_dir.to_str().unwrap().to_owned();
    let custom_path = custom_dir.to_str().unwrap().to_owned();
    store
        .submit(move |tx| {
            for (pid, path, sid) in [
                (
                    "prj_live_default",
                    default_path.as_str(),
                    "ses_live_default",
                ),
                ("prj_live_custom", custom_path.as_str(), "ses_live_custom"),
            ] {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: pid.into(),
                        worktree: path.into(),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: vec![],
                        commands: None,
                    },
                )?;
                let mut row = fixture::record(sid);
                row.project_id = pid.into();
                row.directory = path.into();
                row.time_created = crate::ids::now_millis();
                row.time_updated = row.time_created;
                SessionTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let core = Core::production(
        owner,
        store.client(),
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory: default_dir.clone(),
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::from([(
                    "YCODING_VOICE_TEST_PEER".into(),
                    speech.local_addr().unwrap().to_string(),
                )]),
            },
            catalog: models_dev::Options {
                source: "https://models.invalid".into(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: Some(parse_json(MODELS).unwrap()),
                fetch: false,
                user_agent: "ycoding-test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
    )
    .await
    .unwrap();
    core.credentials
        .create(
            "credential_live_key".into(),
            "openai".into(),
            Some("live-key".into()),
            ycoding_core::ycoding_store::resources::Secret::new(
                parse_json(r#"{"type":"key","key":"synthetic-openai"}"#).unwrap(),
            )
            .unwrap(),
            1,
        )
        .await
        .unwrap();
    let server = crate::serve(
        TcpListener::bind("127.0.0.1:0").await.unwrap(),
        Services {
            identity: Identity {
                version: "9.9.9-test".into(),
                pid: u64::from(std::process::id()),
                source_epoch: "fixture".into(),
            },
            auth: LocalAuth::with_password("fixture"),
            cors: vec![],
            budgets: Default::default(),
            core: Some(core.clone()),
        },
    )
    .await
    .unwrap();
    let origin = format!("http://{}", server.address());
    let client = Client::connect(Endpoint::explicit(&origin, Some("fixture".into())).unwrap())
        .await
        .unwrap();
    for (session_id, epoch, expected_model, expected_voice) in [
        ("ses_live_default", "default_live", "gpt-live-1.1", "vesper"),
        ("ses_live_custom", "custom_live", "gpt-live-1", "meridian"),
    ] {
        struct LiveHeaders;
        impl server::Callback for LiveHeaders {
            fn on_request(
                self,
                req: &server::Request,
                response: server::Response,
            ) -> Result<server::Response, server::ErrorResponse> {
                assert_eq!(req.method(), "GET");
                assert_eq!(req.uri().path_and_query().unwrap(), "/v1/live/sessions");
                assert!(req.headers()["authorization"] == "Bearer synthetic-openai");
                Ok(response)
            }
        }
        let (stream, mut peer) = futures_util::join!(
            async {
                client
                    .start_voice(VoiceStart {
                        session_id: session_id.into(),
                        provider: VoiceProvider::OpenAIRealtime,
                        client_epoch: epoch.into(),
                        options: ycoding_core::ycoding_schema::voice::VoiceOptions {
                            preview: true,
                            speed_percent: Some(115),
                            ..Default::default()
                        },
                    })
                    .await
                    .unwrap()
            },
            async {
                let (tcp, _) = speech.accept().await.unwrap();
                let mut peer = accept_hdr_async(tcp, LiveHeaders).await.unwrap();
                let start_frame = parse_json(&wire(&mut peer).await).unwrap();
                assert_eq!(text(&start_frame, "type"), "session.start");
                let session = field(&start_frame, "session");
                assert_eq!(text(session, "model"), expected_model);
                assert_eq!(
                    text(field(field(session, "audio"), "output"), "voice"),
                    expected_voice
                );
                send(
                    &mut peer,
                    r#"{"type":"session.started","session":{"id":"live_1"}}"#,
                )
                .await;
                peer
            }
        );
        let commentary = parse_json(&wire(&mut peer).await).unwrap();
        assert_eq!(text(&commentary, "type"), "session.commentary.append");
        send(
            &mut peer,
            r#"{"type":"session.output_audio.delta","delta":"NBLM7Q=="}"#,
        )
        .await;
        send(&mut peer, r#"{"type":"session.output_audio.done"}"#).await;
        assert!(matches!(
            stream.recv().await,
            Some(VoiceEvent::Status(VoiceStatus::Speaking))
        ));
        assert!(matches!(
            stream.recv().await,
            Some(VoiceEvent::Audio { pcm, .. }) if pcm == [0x34, 0x12, 0xcc, 0xed]
        ));
        assert!(matches!(stream.recv().await, Some(VoiceEvent::End)));
    }
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    core.shutdown().await.unwrap();
}

#[test]
fn openai_live_default_and_configured_voice_assistant_route() {
    const CHILD: &str = "YCODING_TEST_VOICE_LIVE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let path = std::env::temp_dir().join(format!("voice-live-fixture-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.env_clear();
        for key in [
            "PATH",
            "SystemRoot",
            "LD_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "DYLD_FALLBACK_LIBRARY_PATH",
            "DYLD_FRAMEWORK_PATH",
            "DYLD_FALLBACK_FRAMEWORK_PATH",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let status = child_output::status(
            command
                .current_dir(&path)
                .env("HOME", &path)
                .env("USERPROFILE", &path)
                .env("TMPDIR", &path)
                .env(CHILD, "1")
                .args([
                    "--exact",
                    "voice::tests::openai_live_default_and_configured_voice_assistant_route",
                    "--nocapture",
                ]),
            None,
        )
        .unwrap();
        std::fs::remove_dir_all(path).unwrap();
        assert!(status.success());
        return;
    }
    let path = std::env::current_dir().unwrap();
    let runtime = exec::build_runtime().unwrap();
    let pool = exec::CorePool::new(3).unwrap();
    exec::CorePool::install_global(pool.clone());
    let store = Store::initialize(
        path.join("voice-live.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([24; 16], 1),
    )
    .unwrap();
    let joined = ProductionOwner::scope(&runtime, |owner| {
        runtime
            .block_on(exec::timeout(
                Duration::from_secs(60),
                run_openai_live(&owner, &path, &store),
            ))
            .unwrap()
    });
    exec::CorePool::clear_global();
    pool.shutdown();
    store.shutdown().unwrap();
    assert!(joined.cleanup.failures.is_empty());
    if let Err(panic) = joined.body {
        std::panic::resume_unwind(panic)
    }
}
