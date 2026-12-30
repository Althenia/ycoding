use compio::{net::TcpListener, time::timeout};
use compio_ws::{
    accept_hdr_async,
    tungstenite::{Message, handshake::server},
};
use futures_util::future::join;
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_core::meeting::{
    config::TranscriptionConfig,
    pcm::{AudioChunk, AudioSource},
    transcription::{
        ErrorKind, TranscribeContext, Transcript, TranscriptionError, Translation,
        create_live_provider_loopback,
    },
};

struct Handshake(u16);

impl server::Callback for Handshake {
    fn on_request(
        self,
        request: &server::Request,
        response: server::Response,
    ) -> Result<server::Response, server::ErrorResponse> {
        assert_eq!(request.method(), "GET");
        assert_eq!(
            request.uri(),
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
        );
        let headers = request.headers();
        assert_eq!(headers["host"], format!("127.0.0.1:{}", self.0));
        assert!(headers["x-goog-api-key"] == "synthetic-live");
        assert!(!headers.contains_key("authorization") && !headers.contains_key("cookie"));
        Ok(response)
    }
}

async fn transcribe(model: &str, frames: &[Value]) -> Result<Vec<Transcript>, TranscriptionError> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = TranscriptionConfig::parse(&json!({
        "provider":"google", "model":model, "language":"en", "voice":"Charon"
    }))
    .unwrap();
    let provider = create_live_provider_loopback(&config, "synthetic-live".into(), port).unwrap();
    provider.initialize(&config).await.unwrap();
    let chunk = AudioChunk {
        id: "remote-1".into(),
        source: AudioSource::Remote,
        start_ms: 1250.0,
        sample_rate: 16_000,
        samples: vec![0.5, -0.5, 1.0, -1.0],
    };
    let peer = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_hdr_async(stream, Handshake(port)).await.unwrap();
        let setup: Value =
            serde_json::from_str(socket.read().await.unwrap().to_text().unwrap()).unwrap();
        let mut expected = json!({
            "model": format!("models/{model}"),
            "inputAudioTranscription": {},
            "generationConfig": {
                "responseModalities":["AUDIO"],
                "speechConfig":{"voiceConfig":{"prebuiltVoiceConfig":{"voiceName":"Charon"}}}
            }
        });
        let instructions = if model == "gemini-4-live-translate" {
            expected["outputAudioTranscription"] = json!({});
            expected["generationConfig"]["translationConfig"] =
                json!({"targetLanguageCode":"en","echoTargetLanguage":false});
            "Translate meeting audio accurately into en. Keep technical names and product identifiers intact."
        } else {
            expected["realtimeInputConfig"] = json!({"automaticActivityDetection":{"disabled":false},"activityHandling":"START_OF_ACTIVITY_INTERRUPTS"});
            "Listen quietly to the meeting audio and transcribe spoken words accurately without extra commentary."
        };
        expected["systemInstruction"] = json!({"parts":[{"text":instructions}]});
        assert_eq!(setup, json!({"setup":expected}));
        socket
            .send(Message::text(r#"{"setupComplete":{}}"#))
            .await
            .unwrap();
        let input: Value =
            serde_json::from_str(socket.read().await.unwrap().to_text().unwrap()).unwrap();
        assert_eq!(
            input,
            json!({"realtimeInput":{"audio":{"mimeType":"audio/pcm;rate=16000","data":"AEAAwP9/AYA="}}})
        );
        for content in frames {
            socket
                .send(Message::text(json!({"serverContent":content}).to_string()))
                .await
                .unwrap();
        }
        if frames.last().unwrap()["turnComplete"] != true {
            socket.send(Message::Close(None)).await.unwrap();
        }
        assert!(matches!(socket.read().await, Ok(Message::Close(_))));
    };
    let ((), result) = timeout(
        Duration::from_secs(5),
        join(
            peer,
            provider.transcribe(&chunk, TranscribeContext::default()),
        ),
    )
    .await
    .unwrap();
    provider.dispose().await;
    result
}

fn assert_unconfirmed(result: Result<Vec<Transcript>, TranscriptionError>) {
    let error = result.expect_err("unconfirmed text must not become a successful chunk");
    assert_eq!(error.kind, ErrorKind::Failure);
    assert_eq!(
        error.message,
        "Live transcription ended before the transcript was confirmed"
    );
}

#[compio::test]
async fn private_translation_close_never_promotes_partial_source_or_translation() {
    assert_unconfirmed(
        transcribe(
            "gemini-4-live-translate",
            &[json!({
                "inputTranscription":{"text":"ยังไม่","finished":false},
                "outputTranscription":{"text":"not yet","finished":false}
            })],
        )
        .await,
    );
}

#[compio::test]
async fn provider_close_does_not_confirm_a_partial_transcript() {
    assert_unconfirmed(
        transcribe(
            "gemini-4-live",
            &[json!({
                "inputTranscription":{"text":"do not","finished":false}
            })],
        )
        .await,
    );
}

#[compio::test]
async fn turn_end_does_not_confirm_a_partial_transcript() {
    assert_unconfirmed(
        transcribe(
            "gemini-4-live",
            &[json!({
                "inputTranscription":{"text":"do not","finished":false}, "turnComplete":true
            })],
        )
        .await,
    );
}

#[compio::test]
async fn final_after_partial_is_emitted_once_even_if_the_socket_closes() {
    let result = transcribe(
        "gemini-4-live",
        &[
            json!({"inputTranscription":{"text":"do not ","finished":false}}),
            json!({"inputTranscription":{"text":"ship 42","finished":true}}),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        result,
        [Transcript {
            start_ms: 1250.0,
            end_ms: 1251.0,
            text: "do not ship 42".into(),
            translation: None,
        }]
    );
}

#[compio::test]
async fn interrupted_partial_does_not_survive_turn_end() {
    let result = transcribe(
        "gemini-4-live",
        &[
            json!({"inputTranscription":{"text":"do not","finished":false}}),
            json!({"interrupted":true,"turnComplete":true}),
        ],
    )
    .await
    .unwrap();
    assert!(result.is_empty());
}

#[compio::test]
async fn explicit_partial_translation_does_not_become_a_final_quote_on_turn_end() {
    assert_unconfirmed(transcribe("gemini-4-live-translate", &[json!({"inputTranscription":{"text":"ห้าม", "finished":false}, "outputTranscription":{"text":"Do not", "finished":false}, "turnComplete":true})]).await);
}

fn finished_translation() -> Value {
    json!({
        "inputTranscription":{"text":"ปล่อยวันศุกร์","finished":true},
        "outputTranscription":{"text":"Ship on Friday","finished":true}
    })
}

#[compio::test]
async fn translation_close_before_turn_complete_leaves_finished_channels_unconfirmed() {
    assert_unconfirmed(transcribe("gemini-4-live-translate", &[finished_translation()]).await);
}

#[compio::test]
async fn translation_in_progress_at_turn_complete_leaves_finished_channels_unconfirmed() {
    assert_unconfirmed(
        transcribe(
            "gemini-4-live-translate",
            &[
                finished_translation(),
                json!({"turnComplete":true,"interactionStatus":"IN_PROGRESS"}),
            ],
        )
        .await,
    );
}

#[compio::test]
async fn translation_turn_complete_confirms_the_finished_pair_exactly_once() {
    let result = transcribe(
        "gemini-4-live-translate",
        &[finished_translation(), json!({"turnComplete":true})],
    )
    .await
    .unwrap();
    assert_eq!(
        result,
        [Transcript {
            start_ms: 1250.0,
            end_ms: 1251.0,
            text: "Ship on Friday".into(),
            translation: Some(Translation {
                original: Some("ปล่อยวันศุกร์".into()),
                target_language: "en".into(),
            }),
        }]
    );
}

#[compio::test]
async fn translation_matching_channels_without_finished_flags_are_not_a_final_quote() {
    assert_unconfirmed(
        transcribe(
            "gemini-4-live-translate",
            &[json!({
                "inputTranscription":{"text":"API"},
                "outputTranscription":{"text":"API"},
                "turnComplete":true
            })],
        )
        .await,
    );
}

#[compio::test]
async fn translation_interrupted_at_turn_complete_discards_the_finished_pair() {
    let result = transcribe(
        "gemini-4-live-translate",
        &[
            finished_translation(),
            json!({"interrupted":true,"turnComplete":true}),
        ],
    )
    .await
    .unwrap();
    assert!(result.is_empty());
}

#[compio::test]
async fn translation_late_output_after_interruption_cannot_revive_the_turn() {
    let result = transcribe(
        "gemini-4-live-translate",
        &[
            json!({"inputTranscription":{"text":"ปล่อยวันศุกร์","finished":true}}),
            json!({"interrupted":true}),
            json!({"outputTranscription":{"text":"Ship on Friday","finished":true},"turnComplete":true}),
        ],
    )
    .await
    .unwrap();
    assert!(result.is_empty());
}

mod live_profile {
    use super::{ErrorKind, TranscriptionConfig, TranscriptionError, json};
    use ycoding_core::meeting::transcription::create_live_provider;
    use ycoding_core::resources::credential::{Info, Service};
    use ycoding_schema::{DomainEncode, credential};
    use ycoding_store::{Catalog, Metadata, Options, Store, resources};

    async fn save(service: &Service, vendor: &str, label: &str, value: &str, now: i64) -> Info {
        let key = credential::Value::Key(credential::Key {
            key: value.into(),
            metadata: None,
        });
        service
            .create(
                format!("fixture-id-{now}").into(),
                vendor.into(),
                Some(label.into()),
                resources::Secret::new(key.encode()).unwrap(),
                now,
            )
            .await
            .unwrap()
    }

    fn both_routes(check: impl AsyncFn(&Service, TranscriptionConfig, Info)) {
        let runtime = compio::runtime::Runtime::new().unwrap();
        for (vendor, model, voice) in [
            ("google", "gemini-4-live-translate", "Charon"),
            ("openai", "gpt-live-1.1", "vesper"),
        ] {
            let store = Store::disposable(
                Options::core(),
                Catalog::new(1, resources::TABLES),
                Metadata::new([7; 16], 1),
            )
            .unwrap();
            let service = Service::new(store.client());
            let config = TranscriptionConfig::parse(&json!({
                "provider":vendor, "model":model, "voice":voice, "profile":"meeting"
            }))
            .unwrap();
            runtime.block_on(async {
                let selected = save(&service, vendor, "meeting", "fixture-key-a", 1).await;
                let other = save(&service, vendor, "default", "fixture-key-b", 2).await;
                assert!(other.active());
                check(&service, config, selected).await;
                service.shutdown().await.unwrap();
            });
            store.shutdown().unwrap();
        }
    }

    fn assert_profile_error(error: TranscriptionError) {
        assert_eq!(error.kind, ErrorKind::Failure);
        assert!(error.message.to_lowercase().contains("profile"));
        assert!(!error.message.contains("fixture-"));
    }

    #[test]
    fn missing_selection_and_missing_label_never_use_the_active_key() {
        both_routes(async |service, mut config, _| {
            for profile in [None, Some("missing".to_owned())] {
                config.profile = profile;
                let provider = create_live_provider(&config, service.clone()).unwrap();
                assert_profile_error(provider.initialize(&config).await.unwrap_err());
                let health = provider.health_check().await.unwrap();
                assert!(!health.healthy && !health.initialized);
                provider.dispose().await;
            }
        });
    }

    #[test]
    fn replacing_an_unselected_active_profile_keeps_the_named_profile_ready() {
        both_routes(async |service, config, _| {
            let provider = create_live_provider(&config, service.clone()).unwrap();
            provider.initialize(&config).await.unwrap();
            save(service, &config.provider, "default", "fixture-key-c", 3).await;
            provider.initialize(&config).await.unwrap();
            let health = provider.health_check().await.unwrap();
            assert!(health.healthy && health.initialized);
            provider.dispose().await;
        });
    }

    fn reject_stale_binding(change: impl AsyncFn(&Service, &str, &Info)) {
        both_routes(async |service, config, selected| {
            let provider = create_live_provider(&config, service.clone()).unwrap();
            provider.initialize(&config).await.unwrap();
            assert!(provider.health_check().await.unwrap().healthy);
            change(service, &config.provider, &selected).await;
            for _ in 0..2 {
                let error = provider
                    .initialize(&config)
                    .await
                    .expect_err("a reused provider must reject a stale account binding");
                assert_profile_error(error);
            }
            provider.dispose().await;
            save(service, &config.provider, "meeting", "fixture-key-d", 5).await;
            let fresh = create_live_provider(&config, service.clone()).unwrap();
            fresh.initialize(&config).await.unwrap();
            assert!(fresh.health_check().await.unwrap().healthy);
            fresh.dispose().await;
        });
    }

    #[test]
    fn removing_the_named_profile_does_not_fall_back_to_the_active_key() {
        reject_stale_binding(async |service, _, selected| {
            service.remove(selected.id().clone(), 3).await.unwrap();
        });
    }

    #[test]
    fn replacing_the_key_under_the_same_label_requires_reselection() {
        reject_stale_binding(async |service, vendor, selected| {
            let replaced = save(service, vendor, "meeting", "fixture-key-c", 3).await;
            assert!(replaced.id() == selected.id());
            assert_ne!(replaced.account_generation(), selected.account_generation());
        });
    }

    #[test]
    fn a_new_account_generation_invalidates_even_identical_key_material() {
        reject_stale_binding(async |service, vendor, selected| {
            let replaced = save(service, vendor, "meeting", "fixture-key-a", 3).await;
            assert!(replaced.id() == selected.id());
            assert_eq!(replaced.generation(), selected.generation());
            assert_ne!(replaced.account_generation(), selected.account_generation());
        });
    }

    #[test]
    fn recreating_the_same_label_and_generation_cannot_replace_the_credential() {
        reject_stale_binding(async |service, vendor, selected| {
            service.remove(selected.id().clone(), 3).await.unwrap();
            let recreated = save(service, vendor, "meeting", "fixture-key-a", 4).await;
            assert!(recreated.id() != selected.id());
            assert_eq!(
                recreated.account_generation(),
                selected.account_generation()
            );
        });
    }
}

mod confirmed_only {
    use super::{
        AudioChunk, AudioSource, Duration, Message, TcpListener, TranscribeContext, Transcript,
        TranscriptionConfig, TranscriptionError, Value, accept_hdr_async, assert_unconfirmed,
        create_live_provider_loopback, join, json, server, timeout,
    };
    use compio_ws::WebSocketStream;

    struct LiveHandshake(u16);

    impl server::Callback for LiveHandshake {
        fn on_request(
            self,
            request: &server::Request,
            response: server::Response,
        ) -> Result<server::Response, server::ErrorResponse> {
            assert_eq!(request.method(), "GET");
            assert_eq!(request.uri(), "/v1/live/sessions");
            let headers = request.headers();
            assert_eq!(headers["host"], format!("127.0.0.1:{}", self.0));
            assert!(headers["authorization"] == "Bearer synthetic-live");
            assert!(!headers.contains_key("x-goog-api-key") && !headers.contains_key("cookie"));
            Ok(response)
        }
    }

    async fn read_json(peer: &mut WebSocketStream<compio::net::TcpStream>) -> Value {
        let frame = peer.read().await.unwrap();
        assert!(frame.is_text());
        serde_json::from_str(frame.to_text().unwrap()).unwrap()
    }

    async fn confirmed_chunk(
        frames: impl IntoIterator<Item = Message>,
    ) -> Result<Vec<Transcript>, TranscriptionError> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = TranscriptionConfig::parse(&json!({
            "provider":"openai", "model":"gpt-live-1.1", "language":"en", "voice":"vesper"
        }))
        .unwrap();
        let provider =
            create_live_provider_loopback(&config, "synthetic-live".into(), port).unwrap();
        provider.initialize(&config).await.unwrap();
        let chunk = AudioChunk {
            id: "chunk_2".into(),
            source: AudioSource::Microphone,
            start_ms: 2500.0,
            sample_rate: 16_000,
            samples: vec![0.5, -0.5, 1.0, -1.0],
        };
        let peer = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut peer = accept_hdr_async(stream, LiveHandshake(port)).await.unwrap();
            assert_eq!(
                read_json(&mut peer).await,
                json!({
                    "type":"session.start",
                    "session":{
                        "model":"gpt-live-1.1",
                        "instructions":"Listen quietly to the meeting audio and transcribe spoken words accurately without extra commentary.",
                        "audio":{"format":{"type":"audio/pcm","rate":24000},"output":{"voice":"vesper"}}
                    }
                })
            );
            peer.send(Message::text(
                r#"{"type":"session.started","session":{"id":"live_tx_1","model":"gpt-live-1.1","status":"active"}}"#,
            ))
            .await
            .unwrap();
            assert_eq!(
                read_json(&mut peer).await,
                json!({"type":"session.input_audio.append","audio":"AEBVFQDA/z+qKgGA"})
            );
            for frame in frames {
                peer.send(frame).await.unwrap();
            }
            assert!(matches!(peer.read().await, Ok(Message::Close(_))));
        };
        let ((), result) = timeout(
            Duration::from_secs(5),
            join(
                peer,
                provider.transcribe_confirmed(&chunk, TranscribeContext::default()),
            ),
        )
        .await
        .unwrap();
        provider.dispose().await;
        result
    }

    fn input_delta() -> Message {
        Message::text(
            r#"{"type":"session.input_transcript.delta","delta":"Approve the database migration","start_ms":0,"end_ms":400}"#,
        )
    }

    #[compio::test]
    async fn output_audio_done_cannot_confirm_an_input_delta() {
        let done = Message::text(r#"{"type":"session.output_audio.done"}"#);
        assert_unconfirmed(confirmed_chunk([input_delta(), done]).await);
    }

    #[compio::test]
    async fn output_transcript_done_cannot_confirm_an_input_delta() {
        let done = Message::text(r#"{"type":"session.output_transcript.done"}"#);
        assert_unconfirmed(confirmed_chunk([input_delta(), done]).await);
    }

    #[compio::test]
    async fn socket_close_cannot_confirm_an_input_delta() {
        assert_unconfirmed(confirmed_chunk([input_delta(), Message::Close(None)]).await);
    }

    #[compio::test]
    async fn output_completion_without_input_text_produces_no_evidence() {
        let done = Message::text(r#"{"type":"session.output_audio.done"}"#);
        assert!(confirmed_chunk([done]).await.unwrap().is_empty());
    }
}

mod live_compatibility {
    use super::{TranscriptionConfig, json};
    use ycoding_core::meeting::transcription::model_compatibility;

    fn check(provider: &str, model: &str, voice: Option<&str>, supported: bool) {
        let config = TranscriptionConfig::parse(&json!({
            "provider":provider, "model":model, "voice":voice
        }))
        .unwrap();
        let result = model_compatibility(&config);
        assert_eq!(result.provider, provider);
        assert_eq!(result.supported, supported, "{provider} {model} {voice:?}");
        if supported {
            assert_eq!(result.reason, None);
        } else {
            assert!(
                result
                    .reason
                    .is_some_and(|reason| !reason.trim().is_empty())
            );
        }
    }

    #[test]
    fn google_rejects_openai_models_with_or_without_an_explicit_google_voice() {
        check("google", "gpt-live-1.1", Some("Charon"), false);
        check("google", "gpt-realtime-2.1", None, false);
    }

    #[test]
    fn openai_rejects_gemini_models_with_or_without_an_explicit_openai_voice() {
        check("openai", "gemini-4-live", Some("vesper"), false);
        check("openai", "gemini-4-live-translate", None, false);
    }

    #[test]
    fn a_text_model_is_not_a_live_model_from_the_same_provider() {
        check("openai", "gpt-5.4", Some("vesper"), false);
    }

    #[test]
    fn google_rejects_an_explicit_openai_voice() {
        check("google", "gemini-4-live-translate", Some("vesper"), false);
    }

    #[test]
    fn openai_rejects_an_explicit_gemini_voice() {
        check("openai", "gpt-live-1.1", Some("Charon"), false);
    }

    #[test]
    fn realtime_rejects_a_live_only_voice_from_the_same_provider() {
        check("openai", "gpt-realtime-2.1", Some("vesper"), false);
    }

    #[test]
    fn supported_live_models_accept_their_own_voices() {
        check("google", "gemini-4-live-translate", Some("Charon"), true);
        check("google", "gemini-4-live", Some("Kore"), true);
        check("openai", "gpt-live-1.1", Some("vesper"), true);
        check("openai", "gpt-live-1", Some("marin"), true);
        check("openai", "gpt-realtime-2.1", Some("marin"), true);
    }
}
