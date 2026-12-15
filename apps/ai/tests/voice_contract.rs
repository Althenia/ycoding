use compio::{net::TcpListener, time::timeout};
use compio_ws::{accept_async, tungstenite::Message};
use futures_util::StreamExt;
use serde_json::json;
use std::time::Duration;
use ycoding_ai::{
    auth::Credential,
    voice::{
        Provider, VoiceCommand, VoiceConfig, VoiceConnection, VoiceError, VoiceEvent, connect,
    },
};

#[compio::test]
async fn refuses_credential_bearing_or_cleartext_remote_endpoints() {
    for endpoint in [
        "wss://example.invalid/v1/realtime?key=synthetic-hidden-key",
        "wss://user:synthetic-hidden-key@example.invalid/v1/realtime",
        "ws://example.invalid/v1/realtime",
        "wss://example.invalid/v1/realtime#synthetic-hidden-key",
    ] {
        let config = VoiceConfig::new(Provider::OpenAIRealtime, endpoint, "gpt-realtime");
        assert!(!format!("{config:?}").contains("synthetic-hidden-key"));
        assert_eq!(
            connect(config, Credential::value("synthetic-hidden-key"))
                .await
                .err(),
            Some(VoiceError::InvalidConfig)
        );
    }
}

#[test]
fn voice_connect_can_run_in_the_send_runtime_handler() {
    fn assert_send<T: Send>(_: T) {}
    fn assert_duplex_handle<T: Send + Sync>() {}
    let config = VoiceConfig::new(
        Provider::OpenAIRealtime,
        "wss://example.invalid/v1/realtime",
        "gpt-realtime",
    );
    assert_send(connect(config, Credential::value("synthetic-unused")));
    assert_duplex_handle::<VoiceConnection>();
}

#[test]
fn debug_does_not_render_pcm_or_provider_item_ids() {
    let event = VoiceEvent::Audio {
        output_id: "synthetic-private-item".into(),
        pcm: vec![165; 960],
    };
    let command = VoiceCommand::Audio(vec![165; 960]);
    assert!(!format!("{event:?} {command:?}").contains("165"));
    assert!(!format!("{event:?}").contains("synthetic-private-item"));
}

#[compio::test]
async fn unread_audio_is_bounded_and_discarded_on_overflow() {
    timeout(Duration::from_secs(10), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = VoiceConfig::new(
            Provider::OpenAIRealtime,
            format!("ws://{}/v1/realtime", listener.local_addr().unwrap()),
            "gpt-realtime",
        );
        let (send_audio, start_audio) = futures_channel::oneshot::channel();
        let peer = compio::runtime::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            let send = |body: serde_json::Value| Message::Text(body.to_string().into());
            let session = json!({"id":"sess_bounds", "type":"realtime", "output_modalities":["audio"],
                "audio":{"input":{"format":{"type":"audio/pcm","rate":24000},
                    "turn_detection":{"type":"server_vad","create_response":false,"interrupt_response":false}},
                    "output":{"format":{"type":"audio/pcm","rate":24000}}}});
            socket.send(send(json!({"type":"session.created","session":session}))).await.unwrap();
            let message = socket.next().await.unwrap().unwrap();
            let update: serde_json::Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_eq!(update["type"], "session.update");
            socket.send(send(json!({"type":"session.updated","session":session}))).await.unwrap();
            start_audio.await.unwrap();
            socket.send(send(json!({"type":"response.created","response":{"id":"resp_bounds","status":"in_progress"}}))).await.unwrap();
            for _ in 0..3 {
                socket.send(send(json!({"type":"response.output_audio.delta", "response_id":"resp_bounds",
                    "item_id":"item_bounds","output_index":0,"content_index":0,"delta":"A".repeat(64_000)}))).await.unwrap();
            }
            assert!(!matches!(socket.next().await, Some(Ok(Message::Text(_)))));
        });
        let connection = connect(config, Credential::value("synthetic-bounds")).await.unwrap();
        assert_eq!(connection.send(VoiceCommand::Audio(vec![0; 959])).await, Err(VoiceError::InvalidAudio));
        send_audio.send(()).unwrap();
        peer.await.unwrap();
        assert_eq!(connection.recv().await, Some(VoiceEvent::Error(VoiceError::Backpressure)));
        assert_eq!(connection.recv().await, None);
    }).await.unwrap();
}
