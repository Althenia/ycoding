use compio::{net::TcpListener, time::timeout};
use compio_ws::{accept_async, tungstenite::Message};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_ai::{
    live::{self, Command, Config, Event, Provider},
    provider_error::Reason,
    voice::TranslationConfig,
};

#[compio::test]
async fn rejects_endpoint_overrides_and_header_injection_before_connecting() {
    for provider in [Provider::OpenAi, Provider::Gemini] {
        for (model, key) in [
            ("wss://127.0.0.1/", "fixture-key"),
            ("voice&other=1", "fixture-key"),
            ("voice#fragment", "fixture-key"),
            ("voice", "fixture-key\r\nx-extra: invalid"),
            ("voice", ""),
        ] {
            let config = Config {
                provider,
                model: model.into(),
                voice: "test".into(),
                api_key: key.into(),
                instructions: "public fixture instructions".into(),
                translation: None,
            };
            let (_commands, rx) = async_channel::bounded(1);
            let (tx, events) = async_channel::bounded(1);
            let debug = format!("{config:?}");
            let error = live::run(config, rx, tx).await.unwrap_err();
            assert_eq!(error.reason, Reason::InvalidRequest);
            let diagnostic = format!("{debug} {error:?} {error}");
            assert!(!diagnostic.contains("fixture-key"));
            assert!(!diagnostic.contains("public fixture instructions"));
            assert!(events.is_empty());
        }
    }
}

#[compio::test]
async fn live_routes_gpt_live_models_over_live_sessions_and_emits_transcripts() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = compio::runtime::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let start: Value =
            serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(start["type"], "session.start");
        assert_eq!(start["session"]["model"], "gpt-live-1.1");
        assert_eq!(start["session"]["audio"]["output"]["voice"], "vesper");
        assert!(start["session"].get("delegation").is_none());
        socket
            .send(Message::Text(
                json!({
                    "type": "session.started",
                    "session": {"id": "live_meet_1", "model": "gpt-live-1.1", "status": "active"}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let audio: Value =
            serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(audio["type"], "session.input_audio.append");
        socket
            .send(Message::Text(
                json!({
                    "type": "session.input_transcript.delta",
                    "delta": "Deploy Friday at noon",
                    "start_ms": 0,
                    "end_ms": 800
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        socket
            .send(Message::Text(
                json!({
                    "type": "session.output_audio.delta",
                    "delta": "A".repeat(1280)
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        socket
            .send(Message::Text(
                json!({"type": "session.output_audio.done"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let _ = timeout(Duration::from_secs(2), socket.next()).await;
    });

    let (cmd_tx, cmd_rx) = async_channel::bounded(8);
    let (evt_tx, evt_rx) = async_channel::bounded(16);
    let task = compio::runtime::spawn(live::run_loopback(
        Config {
            provider: Provider::OpenAi,
            model: "gpt-live-1.1".into(),
            voice: "vesper".into(),
            api_key: "synthetic-live".into(),
            instructions: "Listen cleanly.".into(),
            translation: None,
        },
        cmd_rx,
        evt_tx,
        port,
    ));

    assert!(matches!(
        timeout(Duration::from_secs(5), evt_rx.recv())
            .await
            .unwrap(),
        Ok(Event::Ready)
    ));
    cmd_tx.send(Command::Audio(vec![100; 320])).await.unwrap();
    let mut saw_transcript = false;
    let mut saw_audio = false;
    let mut saw_end = false;
    for _ in 0..8 {
        match timeout(Duration::from_secs(5), evt_rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Event::SpeechStarted => {}
            Event::Transcript { text, .. } => {
                assert_eq!(text, "Deploy Friday at noon");
                saw_transcript = true;
            }
            Event::Audio { pcm, .. } => {
                assert!(!pcm.is_empty());
                saw_audio = true;
            }
            Event::TurnEnd { .. } => {
                saw_end = true;
                break;
            }
            other => panic!(
                "unexpected live event: {:?}",
                std::mem::discriminant(&other)
            ),
        }
    }
    assert!(saw_transcript && saw_audio && saw_end);
    cmd_tx.send(Command::Cancel).await.unwrap();
    let _ = timeout(Duration::from_secs(5), task).await;
    let _ = timeout(Duration::from_secs(5), server).await;
}

#[compio::test]
async fn live_routes_gemini_translate_and_emits_translated_transcript() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = compio::runtime::spawn(async move {
        let (stream, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let setup: Value =
            serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(setup["setup"]["model"], "models/gemini-4-live-translate");
        assert_eq!(
            setup["setup"]["generationConfig"]["translationConfig"],
            json!({"targetLanguageCode": "en", "echoTargetLanguage": false})
        );
        socket
            .send(Message::Text(
                json!({"setupComplete": {}}).to_string().into(),
            ))
            .await
            .unwrap();
        for frames in [
            vec![
                json!({"outputTranscription":{"text":"Hello everyone","finished":true}}),
                json!({"inputTranscription":{"text":"สวัสดีครับ","finished":true}}),
                json!({"turnComplete":true}),
            ],
            vec![
                json!({"inputTranscription":{"text":"Monday","finished":true},"turnComplete":true}),
            ],
            vec![
                json!({"inputTranscription":{"text":"API"},"outputTranscription":{"text":"API"}}),
                json!({"inputTranscription":{"finished":true},"outputTranscription":{"finished":true},"turnComplete":true}),
            ],
        ] {
            let audio: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                audio["realtimeInput"]["audio"]["mimeType"],
                "audio/pcm;rate=16000"
            );
            for content in frames {
                socket
                    .send(Message::Text(
                        json!({"serverContent":content}).to_string().into(),
                    ))
                    .await
                    .unwrap();
            }
        }
        let _ = timeout(Duration::from_secs(2), socket.next()).await;
    });

    let (cmd_tx, cmd_rx) = async_channel::bounded(8);
    let (evt_tx, evt_rx) = async_channel::bounded(16);
    let task = compio::runtime::spawn(live::run_loopback(
        Config {
            provider: Provider::Gemini,
            model: "gemini-4-live-translate".into(),
            voice: "Charon".into(),
            api_key: "synthetic-live".into(),
            instructions: "Translate Thai meeting speech to English.".into(),
            translation: Some(TranslationConfig {
                target_language_code: "en".into(),
                echo_target_language: false,
            }),
        },
        cmd_rx,
        evt_tx,
        port,
    ));

    assert!(matches!(
        timeout(Duration::from_secs(5), evt_rx.recv())
            .await
            .unwrap(),
        Ok(Event::Ready)
    ));
    for (source, translated) in [
        ("สวัสดีครับ", Some("Hello everyone")),
        ("Monday", None),
        ("API", Some("API")),
    ] {
        cmd_tx.send(Command::Audio(vec![42; 320])).await.unwrap();
        let mut finals = 0;
        loop {
            match timeout(Duration::from_secs(5), evt_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Transcript {
                    text,
                    finalized: true,
                } => {
                    assert!(translated.is_none());
                    assert_eq!(text, source);
                    finals += 1;
                }
                Event::Translation {
                    original,
                    text,
                    target_language,
                } => {
                    assert_eq!(original.as_deref(), Some(source));
                    assert_eq!(Some(text.as_str()), translated);
                    assert_eq!(target_language, "en");
                    finals += 1;
                }
                Event::TurnEnd { .. } => break,
                Event::SpeechStarted
                | Event::Transcript {
                    finalized: false, ..
                } => (),
                _ => panic!("unexpected live event"),
            }
        }
        assert_eq!(finals, 1);
    }
    cmd_tx.send(Command::Cancel).await.unwrap();
    let _ = timeout(Duration::from_secs(5), task).await;
    let _ = timeout(Duration::from_secs(5), server).await;
}
