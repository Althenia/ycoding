use compio::{net::TcpListener, time::timeout};
use compio_ws::{accept_async, tungstenite::Message};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_core::meeting::config::TranscriptionConfig;
use ycoding_core::meeting::pcm::{AudioChunk, AudioSource};
use ycoding_core::meeting::transcription::{
    TranscribeContext, create_live_provider_loopback, list_models, model_compatibility,
};

#[compio::test]
async fn live_cloud_models_are_compatible_and_listed_as_installed_without_python() {
    let google = TranscriptionConfig::parse(&json!({
        "provider": "google",
        "model": "gemini-4-live-translate",
        "language": "en",
        "pythonExecutable": "/nonexistent-python-binary-must-not-run"
    }))
    .unwrap();
    assert!(model_compatibility(&google).supported);
    let models = list_models(&google).await.unwrap();
    let translate = models
        .iter()
        .find(|m| m["id"] == "gemini-4-live-translate")
        .unwrap();
    assert_eq!(translate["provider"], "google");
    assert_eq!(translate["installed"], true);

    let openai = TranscriptionConfig::parse(&json!({
        "provider": "openai",
        "model": "gpt-live-1.1",
        "language": "en",
        "pythonExecutable": "/nonexistent-python-binary-must-not-run"
    }))
    .unwrap();
    assert!(model_compatibility(&openai).supported);
    let openai_models = list_models(&openai).await.unwrap();
    let gpt_live = openai_models
        .iter()
        .find(|m| m["id"] == "gpt-live-1.1")
        .unwrap();
    assert_eq!(gpt_live["provider"], "openai");
    assert_eq!(gpt_live["installed"], true);
}

#[compio::test]
async fn live_provider_transcribes_chunks_via_gemini_4_live_translate() {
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
        let _audio = socket.next().await.unwrap().unwrap();
        socket
            .send(Message::Text(
                json!({
                    "serverContent": {
                        "inputTranscription": {"text": "ปล่อยวันศุกร์", "finished": true},
                        "outputTranscription": {"text": "Ship on Friday", "finished": true},
                        "turnComplete": true
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let _ = timeout(Duration::from_secs(2), socket.next()).await;
    });

    let config = TranscriptionConfig::parse(&json!({
        "provider": "google",
        "model": "gemini-4-live-translate",
        "language": "en",
        "voice": "Charon"
    }))
    .unwrap();
    let provider = create_live_provider_loopback(&config, "synthetic-live".into(), port).unwrap();
    provider.initialize(&config).await.unwrap();
    assert!(provider.health_check().await.unwrap().healthy);
    let chunk = AudioChunk {
        id: "chunk_1".into(),
        source: AudioSource::Remote,
        start_ms: 1000.0,
        sample_rate: 16_000,
        samples: vec![0.1; 1600],
    };
    let transcripts = provider
        .transcribe(&chunk, TranscribeContext::default())
        .await
        .unwrap();
    assert_eq!(transcripts.len(), 1);
    assert_eq!(transcripts[0].text, "Ship on Friday");
    let translation = transcripts[0].translation.as_ref().unwrap();
    assert_eq!(translation.original.as_deref(), Some("ปล่อยวันศุกร์"));
    assert_eq!(translation.target_language, "en");
    assert_eq!(transcripts[0].start_ms, 1000.0);
    assert!(transcripts[0].end_ms > 1000.0);
    provider.dispose().await;
    let _ = timeout(Duration::from_secs(5), server).await;
}

#[compio::test]
async fn live_provider_transcribes_chunks_via_openai_gpt_live() {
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
        socket
            .send(Message::Text(
                json!({
                    "type": "session.started",
                    "session": {"id": "live_tx_1", "model": "gpt-live-1.1", "status": "active"}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let _audio = socket.next().await.unwrap().unwrap();
        socket
            .send(Message::Text(
                json!({
                    "type": "session.input_transcript.delta",
                    "delta": "Approve the database migration",
                    "start_ms": 0,
                    "end_ms": 400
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

    let config = TranscriptionConfig::parse(&json!({
        "provider": "openai",
        "model": "gpt-live-1.1",
        "language": "en",
        "voice": "vesper"
    }))
    .unwrap();
    let provider = create_live_provider_loopback(&config, "synthetic-live".into(), port).unwrap();
    provider.initialize(&config).await.unwrap();
    let chunk = AudioChunk {
        id: "chunk_2".into(),
        source: AudioSource::Microphone,
        start_ms: 2500.0,
        sample_rate: 16_000,
        samples: vec![0.15; 1600],
    };
    let transcripts = provider
        .transcribe(&chunk, TranscribeContext::default())
        .await
        .unwrap();
    assert_eq!(transcripts.len(), 1);
    assert_eq!(transcripts[0].text, "Approve the database migration");
    assert!(transcripts[0].translation.is_none());
    provider.dispose().await;
    let _ = timeout(Duration::from_secs(5), server).await;
}
