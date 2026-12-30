use serde_json::{Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use ycoding_core::meeting::BoxFuture;
use ycoding_core::meeting::config::{MeetingConfig, TranscriptionConfig};
use ycoding_core::meeting::discovery::Control;
use ycoding_core::meeting::pcm::{AudioChunk, samples_base64};
use ycoding_core::meeting::runtime::ProviderFactory;
use ycoding_core::meeting::service::{MeetingService, ServiceOptions};
use ycoding_core::meeting::store::MeetingDatabase;
use ycoding_core::meeting::transcription::{
    Health, TranscribeContext, Transcript, TranscriptionError, TranscriptionProvider,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

async fn bounded<T>(work: impl Future<Output = T>) -> T {
    ycoding_core::exec::timeout(Duration::from_secs(25), work)
        .await
        .expect("service test exceeded 25 seconds")
}

struct Echo;

impl TranscriptionProvider for Echo {
    fn id(&self) -> &str {
        "huggingface"
    }

    fn initialize<'a>(
        &'a self,
        _: &'a TranscriptionConfig,
    ) -> BoxFuture<'a, Result<(), TranscriptionError>> {
        Box::pin(async { Ok(()) })
    }

    fn transcribe<'a>(
        &'a self,
        chunk: &'a AudioChunk,
        _: TranscribeContext,
    ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
        let start_ms = chunk.start_ms;
        Box::pin(async move {
            Ok(vec![Transcript {
                start_ms,
                end_ms: start_ms + 900.0,
                text: "Service speech".into(),
                translation: None,
            }])
        })
    }

    fn health_check(&self) -> BoxFuture<'_, Result<Health, TranscriptionError>> {
        Box::pin(async {
            Ok(Health {
                healthy: true,
                initialized: true,
                metrics: None,
            })
        })
    }

    fn dispose(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "ycoding-meeting-service-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }

    fn options(&self) -> ServiceOptions {
        let factory: ProviderFactory =
            Arc::new(|_| Ok(Arc::new(Echo) as Arc<dyn TranscriptionProvider>));
        let mut options = ServiceOptions::new(
            self.0.clone(),
            MeetingConfig::parse(
                &json!({ "transcription": { "chunkSeconds": 1, "overlapSeconds": 0 } }),
            )
            .unwrap(),
            Arc::new(|_, _| Box::pin(async { Ok("analysis-session".to_owned()) })),
        );
        options.provider_factory = Some(factory);
        options
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn post(base: &str, key: &str, path: &str, body: Value) -> Value {
    let (code, result) = post_result(base, key, path, body).await;
    assert_eq!(code, 200, "{path}");
    result
}

async fn post_result(base: &str, key: &str, path: &str, body: Value) -> (u16, Value) {
    let response = ycoding_core::exec::http_client()
        .unwrap()
        .post(format!("{base}{path}"))
        .unwrap()
        .header("origin", base)
        .unwrap()
        .header("authorization", format!("Bearer {key}"))
        .unwrap()
        .header("content-type", "application/json")
        .unwrap()
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    (
        response.status().as_u16(),
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap(),
    )
}

async fn view_key(directory: &Path) -> String {
    let control = Control::connect(directory).unwrap();
    let page = control.send(&json!({ "action": "view" })).await.unwrap();
    page["url"]
        .as_str()
        .unwrap()
        .split("#key=")
        .nth(1)
        .unwrap()
        .to_owned()
}

#[compio::test]
async fn startup_publishes_a_private_descriptor_holds_the_runtime_lock_and_shutdown_releases_both()
{
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let descriptor = directory.0.join("bridge.json");
        let lock = directory.0.join("runtime.lock");
        let control = Control::connect(&directory.0).unwrap();
        assert_eq!(control.descriptor().url, service.url());
        assert_eq!(control.descriptor().pid, u64::from(std::process::id()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |path: &PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&descriptor), 0o600);
            assert_eq!(mode(&lock), 0o600);
            assert_eq!(mode(&directory.0), 0o700);
            assert_eq!(mode(&directory.0.join("meetings.redb")), 0o600);
        }
        let error = MeetingService::start(directory.options())
            .await
            .err()
            .unwrap();
        assert_eq!(
            error.0,
            "Meeting runtime is already running for this Location"
        );
        assert!(descriptor.exists() && lock.exists());

        let status = control.send(&json!({ "action": "status" })).await.unwrap();
        assert_eq!(status["health"]["status"], "unloaded");
        let invalid = control.send(&json!({ "action": "bogus" })).await.unwrap();
        assert_eq!(
            invalid,
            json!({ "error": "Invalid meeting command or configuration" })
        );
        let refused = control.send(&json!({ "action": "summary" })).await.unwrap();
        assert_eq!(refused["error"], "Select or start a meeting first");

        service.shutdown().await.unwrap();
        assert!(!descriptor.exists());
        assert!(!lock.exists());
        let reopened = MeetingDatabase::open(&directory.0.join("meetings.redb")).unwrap();
        reopened.close().await.unwrap();
        let restarted = MeetingService::start(directory.options()).await.unwrap();
        restarted.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn invalid_saved_settings_fail_startup_without_leaving_a_lock_or_descriptor() {
    bounded(async {
        let directory = Directory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        std::fs::write(directory.0.join("settings.json"), "{ not json").unwrap();
        let error = MeetingService::start(directory.options())
            .await
            .err()
            .unwrap();
        assert_eq!(error.0, "Meeting settings are not valid JSON");
        assert!(!directory.0.join("runtime.lock").exists());
        assert!(!directory.0.join("bridge.json").exists());
        std::fs::write(
            directory.0.join("settings.json"),
            r#"{"streaming":{"enabled":"yes"}}"#,
        )
        .unwrap();
        assert!(MeetingService::start(directory.options()).await.is_err());
        assert!(!directory.0.join("runtime.lock").exists());
        std::fs::remove_file(directory.0.join("settings.json")).unwrap();
        MeetingService::start(directory.options())
            .await
            .unwrap()
            .shutdown()
            .await
            .unwrap();
    })
    .await;
}

#[compio::test]
async fn saved_settings_take_precedence_over_options_on_the_next_start() {
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let control = Control::connect(&directory.0).unwrap();
        let configured = control
            .send(&json!({ "action": "configure", "config": { "transcription": { "chunkSeconds": 3, "overlapSeconds": 1 } } }))
            .await
            .unwrap();
        assert_eq!(configured["config"]["transcription"]["chunkSeconds"], 3);
        service.shutdown().await.unwrap();
        let restarted = MeetingService::start(directory.options()).await.unwrap();
        assert_eq!(restarted.runtime().config().transcription.chunk_seconds, 3);
        restarted.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn live_page_capture_round_trips_through_the_bridge_into_durable_final_segments() {
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let control = Control::connect(&directory.0).unwrap();
        let armed = control
            .send(&json!({ "action": "start", "title": "Live" }))
            .await
            .unwrap();
        let id = armed["meeting"]["id"].as_str().unwrap().to_owned();
        let base = service.url().to_owned();
        let key = view_key(&directory.0).await;
        let started = post(
            &base,
            &key,
            "/view/capture",
            json!({
                "type": "start", "captureID": "capture", "microphone": false,
            }),
        )
        .await;
        assert_eq!(started, json!({ "accepted": true }));
        let audio = post(
            &base,
            &key,
            "/view/capture",
            json!({
                "type": "audio", "captureID": "capture", "source": "remote", "sequence": 0,
                "startMs": 0, "sampleRate": 16000, "pcm": samples_base64(&vec![0.2f32; 16000]),
            }),
        )
        .await;
        assert_eq!(audio, json!({ "accepted": true, "duplicate": false }));
        assert_eq!(
            post(
                &base,
                &key,
                "/view/capture",
                json!({ "type": "heartbeat", "captureID": "capture" })
            )
            .await,
            json!({ "accepted": true })
        );
        let stopped = post(
            &base,
            &key,
            "/view/capture",
            json!({
                "type": "stop", "captureID": "capture", "reason": "user",
            }),
        )
        .await;
        assert_eq!(stopped, json!({ "stop": true }));
        let state = ycoding_core::exec::http_client()
            .unwrap()
            .get(format!("{base}/view/state"))
            .unwrap()
            .header("authorization", format!("Bearer {key}"))
            .unwrap()
            .send()
            .await
            .unwrap();
        assert_eq!(state.status(), 200);
        let state: Value = serde_json::from_slice(&state.bytes().await.unwrap()).unwrap();
        assert_eq!(state["meeting"]["status"], "stopped");
        assert_eq!(state["segments"][0]["text"], "Service speech");
        assert_eq!(state["segments"][0]["state"], "final");
        assert!(state.get("ask").is_none());
        service.shutdown().await.unwrap();

        let reopened = MeetingDatabase::open(&directory.0.join("meetings.redb")).unwrap();
        let segments = reopened.segments(&id, -1, 10).unwrap();
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0]["state"], "final");
        reopened.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn unconfirmed_live_transcription_never_resends_audio_to_a_cloud_fallback() {
    use std::sync::Mutex;
    use ycoding_core::meeting::{
        bridge::CaptureMessage,
        pcm::AudioSource,
        runtime::{HEARTBEAT_TIMEOUT, MeetingRuntime, RuntimeOptions},
        transcription::ErrorKind,
    };

    const FAILURE: &str = "Live transcription ended before the transcript was confirmed";
    struct Cloud {
        provider: String,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl TranscriptionProvider for Cloud {
        fn id(&self) -> &str {
            &self.provider
        }

        fn initialize<'a>(
            &'a self,
            config: &'a TranscriptionConfig,
        ) -> BoxFuture<'a, Result<(), TranscriptionError>> {
            assert_eq!(config.language, "th");
            Echo.initialize(config)
        }

        fn transcribe<'a>(
            &'a self,
            chunk: &'a AudioChunk,
            context: TranscribeContext,
        ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("transcribe {}", self.provider));
            assert_eq!(chunk.source, AudioSource::Remote);
            assert_eq!(chunk.start_ms, 0.0);
            assert_eq!(chunk.sample_rate, 16_000);
            assert_eq!(chunk.samples.len(), 16_000);
            assert!(chunk.samples.iter().all(|&sample| sample == 0.2));
            assert_eq!(context.hints, ["วันที่ data_date"]);
            if self.provider != "google" {
                return Echo.transcribe(chunk, context);
            }
            Box::pin(async {
                Err(TranscriptionError {
                    kind: ErrorKind::Failure,
                    message: FAILURE.into(),
                })
            })
        }

        fn health_check(&self) -> BoxFuture<'_, Result<Health, TranscriptionError>> {
            Echo.health_check()
        }

        fn dispose(&self) -> BoxFuture<'_, ()> {
            Echo.dispose()
        }
    }

    bounded(async {
        let directory = Directory::new();
        std::fs::create_dir(&directory.0).unwrap();
        let path = directory.0.join("meetings.redb");
        let database = MeetingDatabase::open(&path).unwrap();
        let id = "live";
        database
            .create_meeting(id, "วันที่ data_date", "ses_live")
            .await
            .unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let trace = calls.clone();
        let factory: ProviderFactory = Arc::new(move |config| {
            trace
                .lock()
                .unwrap()
                .push(format!("load {}/{}", config.provider, config.model));
            Ok(Arc::new(Cloud {
                provider: config.provider.clone(),
                calls: trace.clone(),
            }))
        });
        let runtime = MeetingRuntime::new(RuntimeOptions {
            directory: directory.0.clone(),
            database,
            config: MeetingConfig::parse(&json!({
                "transcription": {
                    "provider": "google", "model": "gemini-4-live-translate", "profile": "live",
                    "language": "th", "chunkSeconds": 1, "overlapSeconds": 0
                },
                "vocabulary": { "hints": ["วันที่ data_date"] },
                "fallback": { "enabled": true, "provider": "openai", "model": "gpt-live-1.1" }
            }))
            .unwrap(),
            create_session: Arc::new(|_, _| panic!("use the existing meeting")),
            provider_factory: Some(factory),
            heartbeat_timeout: HEARTBEAT_TIMEOUT,
            generate: None,
            mcp: None,
        })
        .await
        .unwrap();
        runtime.retry_capture(id).await.unwrap();
        let started = runtime
            .capture(CaptureMessage::Start {
                capture_id: id.into(),
                microphone: false,
            })
            .await
            .unwrap();
        assert_eq!(started, json!({ "accepted": true }));
        let accepted = runtime
            .capture(CaptureMessage::Audio {
                capture_id: id.into(),
                source: AudioSource::Remote,
                sequence: 0,
                start_ms: 0.0,
                sample_rate: 16_000,
                samples: vec![0.2; 16_000],
            })
            .await
            .unwrap();
        assert_eq!(accepted, json!({ "accepted": true, "duplicate": false }));
        runtime.settled().await;
        let heartbeat = runtime
            .capture(CaptureMessage::Heartbeat {
                capture_id: id.into(),
            })
            .await
            .unwrap();
        let stopped = runtime
            .control(json!({ "action": "stop", "meetingID": id }))
            .await
            .unwrap();
        runtime.close().await.unwrap();

        assert_eq!(
            calls.lock().unwrap().as_slice(),
            ["load google/gemini-4-live-translate", "transcribe google"]
        );
        assert_eq!(
            heartbeat,
            json!({ "stop": true, "reason": "inference_failed" })
        );
        assert_eq!(stopped["meeting"]["status"], "stopped");
        assert_eq!(stopped["health"]["status"], "error");
        assert_eq!(stopped["health"]["error"], FAILURE);
        assert_eq!(stopped["segments"], json!([]));
        let reopened = MeetingDatabase::open(&path).unwrap();
        let jobs = reopened.jobs(id).unwrap();
        let segments = reopened.segments(id, -1, 1).unwrap();
        reopened.close().await.unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["status"], "failed");
        assert_eq!(jobs[0]["attempts"], 1);
        assert_eq!(jobs[0]["error"], FAILURE);
        assert!(segments.is_empty());
    })
    .await;
}

mod failed_audio {
    use super::*;
    use ycoding_core::meeting::{
        bridge::CaptureMessage, pcm::AudioSource, runtime::MeetingRuntime, transcription::ErrorKind,
    };

    const FAILURE: &str = "Selected transcription request failed";
    const INIT_FAILURE: &str = "Local model failed to initialize";

    struct Provider {
        name: String,
        original: bool,
        disposed: std::sync::atomic::AtomicBool,
        calls: async_channel::Sender<AudioChunk>,
        release: async_channel::Receiver<()>,
    }

    impl TranscriptionProvider for Provider {
        fn id(&self) -> &str {
            &self.name
        }

        fn pins_profile(&self) -> bool {
            self.name == "openai"
        }

        fn initialize<'a>(
            &'a self,
            config: &'a TranscriptionConfig,
        ) -> BoxFuture<'a, Result<(), TranscriptionError>> {
            assert_eq!(config.provider, self.name);
            if config.model == "biodatlab/whisper-th-large-v3-combined" {
                return Box::pin(async {
                    Err(TranscriptionError {
                        kind: ErrorKind::Failure,
                        message: INIT_FAILURE.into(),
                    })
                });
            }
            Echo.initialize(config)
        }

        fn transcribe<'a>(
            &'a self,
            chunk: &'a AudioChunk,
            context: TranscribeContext,
        ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
            self.calls.try_send(chunk.clone()).unwrap();
            assert!(!self.disposed.load(Ordering::SeqCst));
            if !self.original || chunk.samples.first() == Some(&0.4) {
                return Echo.transcribe(chunk, context);
            }
            Box::pin(async move {
                let _ = self.release.recv().await;
                Err(TranscriptionError {
                    kind: ErrorKind::Failure,
                    message: FAILURE.into(),
                })
            })
        }

        fn health_check(&self) -> BoxFuture<'_, Result<Health, TranscriptionError>> {
            Echo.health_check()
        }

        fn dispose(&self) -> BoxFuture<'_, ()> {
            self.disposed.store(true, Ordering::SeqCst);
            Echo.dispose()
        }
    }

    async fn capture(runtime: &Arc<MeetingRuntime>, capture: &str, sample: f32) -> String {
        let armed = runtime.control(json!({"action":"start"})).await.unwrap();
        assert_eq!(armed["meeting"]["status"], "ready");
        assert_eq!(
            runtime
                .capture(CaptureMessage::Start {
                    capture_id: capture.into(),
                    microphone: false
                })
                .await
                .unwrap(),
            json!({"accepted":true})
        );
        let accepted = runtime
            .capture(CaptureMessage::Audio {
                capture_id: capture.into(),
                source: AudioSource::Remote,
                sequence: 0,
                start_ms: 0.0,
                sample_rate: 16_000,
                samples: vec![sample; 16_000],
            })
            .await
            .unwrap();
        assert_eq!(accepted, json!({"accepted":true,"duplicate":false}));
        armed["meeting"]["id"].as_str().unwrap().to_owned()
    }

    async fn in_flight(
        directory: &Directory,
    ) -> (
        MeetingService,
        String,
        async_channel::Receiver<AudioChunk>,
        async_channel::Sender<()>,
    ) {
        let (send, calls) = async_channel::unbounded();
        let (release, wait) = async_channel::bounded(1);
        let mut options = directory.options();
        let instances = AtomicU64::new(0);
        options.provider_factory = Some(Arc::new(move |config| {
            Ok(Arc::new(Provider {
                name: config.provider.clone(),
                original: instances.fetch_add(1, Ordering::SeqCst) == 0,
                disposed: false.into(),
                calls: send.clone(),
                release: wait.clone(),
            }))
        }));
        let service = MeetingService::start(options).await.unwrap();
        let id = capture(service.runtime(), "old", 0.2).await;
        let chunk = calls.recv().await.unwrap();
        assert_eq!(chunk.source, AudioSource::Remote);
        assert_eq!(chunk.sample_rate, 16_000);
        assert_eq!(chunk.samples, vec![0.2; 16_000]);
        let jobs = service.runtime().database().jobs(&id).unwrap();
        assert_eq!(jobs[0]["id"], chunk.id);
        assert_eq!(jobs[0]["status"], "running");
        (service, id, calls, release)
    }

    fn assert_failed(runtime: &MeetingRuntime, id: &str) {
        let state = runtime.status(Some(id)).unwrap();
        assert_eq!(state["meeting"]["status"], "stopped");
        assert_eq!(state["audio"]["backlog"], 1);
        assert_eq!(state["audio"]["error"], FAILURE);
        assert_eq!(state["health"]["error"], FAILURE);
        assert_eq!(state["segments"], json!([]));
        let jobs = runtime.database().jobs(id).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["status"], "failed");
        assert_eq!(jobs[0]["attempts"], 1);
        assert_eq!(jobs[0]["error"], FAILURE);
    }

    async fn retained(
        directory: &Directory,
    ) -> (MeetingService, String, async_channel::Receiver<AudioChunk>) {
        let (service, id, calls, release) = in_flight(directory).await;
        release.close();
        service.runtime().settled().await;
        assert_failed(service.runtime(), &id);
        assert!(calls.is_empty());
        (service, id, calls)
    }

    async fn no_replay(edit: impl FnOnce(&mut Value)) {
        let directory = Directory::new();
        let (service, id, calls) = retained(&directory).await;
        let runtime = service.runtime();
        let previous = runtime.config().to_value();
        let mut next = previous.clone();
        edit(&mut next["transcription"]);
        assert_ne!(next, previous);
        assert_eq!(MeetingConfig::parse(&next).unwrap().to_value(), next);
        let result = runtime
            .control(json!({"action":"configure", "config":next}))
            .await;
        runtime.settled().await;
        assert!(calls.is_empty(), "settings replayed a failed audio window");
        assert_eq!(
            runtime.config().to_value(),
            if result.is_ok() { next } else { previous }
        );
        assert_failed(runtime, &id);
        service.shutdown().await.unwrap();
        assert!(calls.is_empty());
    }

    #[compio::test]
    async fn settings_timeout_does_not_retry_retained_audio() {
        bounded(no_replay(|speech| {
            speech["requestTimeoutMs"] = json!(90_000)
        }))
        .await;
    }

    #[compio::test]
    async fn settings_pinned_replacement_never_receives_retained_audio() {
        bounded(no_replay(|speech| {
            speech["provider"] = json!("openai");
            speech["model"] = json!("gpt-live-1.1");
            speech["profile"] = json!("alternate");
        }))
        .await;
    }

    fn local(model: &str) -> Value {
        json!({"action":"configure", "config":{"transcription":{
            "provider":"huggingface", "model":model, "chunkSeconds":1, "overlapSeconds":0
        }}})
    }

    async fn recover_locally(
        runtime: &MeetingRuntime,
        id: &str,
        calls: &async_channel::Receiver<AudioChunk>,
    ) {
        let before = runtime.database().jobs(id).unwrap();
        let model = "openai/whisper-large-v3";
        let view = runtime.control(local(model)).await.unwrap();
        runtime.settled().await;
        let received = calls.try_recv().unwrap();
        assert_eq!(before[0]["id"], received.id);
        assert_eq!(received.samples, vec![0.2; 16_000]);
        assert!(calls.is_empty());
        let after = runtime.database().jobs(id).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0]["id"], before[0]["id"]);
        assert_eq!(
            after[0]["attempts"],
            before[0]["attempts"].as_u64().unwrap() + 1
        );
        assert_eq!(after[0]["status"], "done");
        assert_eq!(view["audio"]["backlog"], 0);
        assert_eq!(view["segments"][0]["provider"], "huggingface");
        assert_eq!(view["segments"][0]["model"], model);
        assert_eq!(view["segments"][0]["state"], "final");
    }

    #[compio::test]
    async fn settings_local_replacement_recovers_retained_audio_once() {
        bounded(async {
            let directory = Directory::new();
            let (service, id, calls) = retained(&directory).await;
            recover_locally(service.runtime(), &id, &calls).await;
            service.shutdown().await.unwrap();
            assert!(calls.is_empty());
        })
        .await;
    }

    async fn rollback(save_failure: bool) {
        let directory = Directory::new();
        let (service, id, calls) = retained(&directory).await;
        let runtime = service.runtime();
        let previous = runtime.config().to_value();
        let before = runtime
            .control(json!({"action":"configure", "config":previous}))
            .await
            .unwrap();
        let settings = directory.0.join("settings.json");
        let saved = std::fs::read(&settings).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&saved).unwrap(), previous);
        if save_failure {
            let temporary = directory.0.join("settings.json.tmp");
            std::fs::create_dir(&temporary).unwrap();
            runtime
                .control(local("openai/whisper-large-v3"))
                .await
                .unwrap_err();
            std::fs::remove_dir(temporary).unwrap();
        } else {
            let error = runtime
                .control(local("biodatlab/whisper-th-large-v3-combined"))
                .await
                .unwrap_err();
            assert_eq!(error.0, INIT_FAILURE);
        }
        assert_eq!(std::fs::read(&settings).unwrap(), saved);
        assert_eq!(runtime.config().to_value(), previous);
        assert_eq!(
            runtime.status(Some(&id)).unwrap()["health"],
            before["health"]
        );
        assert_failed(runtime, &id);
        assert!(calls.is_empty());
        assert_eq!(runtime.retry_capture(&id).await.unwrap_err().0, FAILURE);
        assert_eq!(calls.try_recv().unwrap().samples, vec![0.2; 16_000]);
        assert!(calls.is_empty());
        recover_locally(runtime, &id, &calls).await;
        service.shutdown().await.unwrap();
        assert!(calls.is_empty());
    }

    #[compio::test]
    async fn settings_save_failure_preserves_active_provider_and_saved_bytes() {
        bounded(rollback(true)).await;
    }

    #[compio::test]
    async fn settings_init_failure_preserves_active_provider_and_saved_bytes() {
        bounded(rollback(false)).await;
    }

    #[compio::test]
    async fn confirmed_delete_discards_failed_audio_before_arming_another_meeting() {
        bounded(async {
            let directory = Directory::new();
            let (service, id, calls, release) = in_flight(&directory).await;
            let runtime = service.runtime();
            release.close();
            runtime.settled().await;
            assert_failed(runtime, &id);
            let deleted = runtime
                .control(json!({"action":"delete", "meetingID":id, "confirmed":true}))
                .await
                .unwrap();
            assert_eq!(deleted["audio"]["backlog"], 0);
            assert_eq!(deleted["audio"]["bufferedSeconds"].as_f64(), Some(0.0));
            assert!(deleted["audio"].get("error").is_none());
            assert!(deleted["health"].get("error").is_none());
            assert_ne!(deleted["health"]["status"], "error");
            assert!(runtime.database().jobs(&id).unwrap().is_empty());
            assert!(runtime.retry_capture(&id).await.is_err());
            assert_eq!(
                runtime
                    .capture(CaptureMessage::Heartbeat {
                        capture_id: "old".into()
                    })
                    .await
                    .unwrap(),
                json!({"stop":true})
            );
            let fresh = capture(runtime, "fresh", 0.4).await;
            assert_ne!(fresh, id);
            runtime.settled().await;
            runtime.stop_capture(&fresh).await.unwrap();
            let db = runtime.database();
            assert!(db.get_meeting(&id).unwrap().is_none());
            assert!(db.jobs(&id).unwrap().is_empty());
            assert_eq!(db.jobs(&fresh).unwrap()[0]["status"], "done");
            assert_eq!(
                db.segments(&fresh, -1, 1).unwrap()[0]["text"],
                "Service speech"
            );
            service.shutdown().await.unwrap();
            assert_eq!(calls.try_recv().unwrap().samples, vec![0.4; 16_000]);
            assert!(calls.is_empty());
        })
        .await;
    }

    #[compio::test]
    async fn analysis_only_configure_settles_when_in_flight_transcription_fails() {
        bounded(async {
            let directory = Directory::new();
            let (service, id, calls, release) = in_flight(&directory).await;
            let runtime = service.runtime();
            let mut config = runtime.config().to_value();
            config["analysis"]["incremental"] = json!(false);
            let configured = {
                let mut change =
                    std::pin::pin!(runtime.control(json!({"action":"configure", "config":config})));
                let first = futures_util::poll!(change.as_mut());
                release.close();
                match first {
                    std::task::Poll::Ready(result) => result,
                    std::task::Poll::Pending => {
                        ycoding_core::exec::timeout(Duration::from_secs(5), change)
                            .await
                            .expect("configure blocked waiting for the failed audio drain")
                    }
                }
            }
            .unwrap();
            runtime.settled().await;
            assert_eq!(configured["config"], config);
            assert_failed(runtime, &id);
            service.shutdown().await.unwrap();
            assert!(
                calls.is_empty(),
                "changing analysis settings must not retry audio"
            );
        })
        .await;
    }
}

#[compio::test]
async fn the_expiry_timer_interrupts_a_capture_whose_source_stopped_sending_heartbeats() {
    bounded(async {
        let directory = Directory::new();
        let mut options = directory.options();
        options.heartbeat_timeout = Duration::from_millis(100);
        options.expiry_interval = Duration::from_millis(20);
        let service = MeetingService::start(options).await.unwrap();
        let control = Control::connect(&directory.0).unwrap();
        let armed = control.send(&json!({ "action": "start" })).await.unwrap();
        let id = armed["meeting"]["id"].as_str().unwrap().to_owned();
        let base = service.url().to_owned();
        let key = view_key(&directory.0).await;
        post(
            &base,
            &key,
            "/view/capture",
            json!({
                "type": "start", "captureID": "capture", "microphone": false,
            }),
        )
        .await;
        let mut sequence = 0;
        loop {
            let meeting = service
                .runtime()
                .database()
                .get_meeting(&id)
                .unwrap()
                .unwrap();
            if meeting["status"] == "interrupted" {
                assert!(
                    meeting["error"]
                        .as_str()
                        .unwrap()
                        .starts_with("Capture source disconnected.")
                );
                break;
            }
            if meeting["status"] == "stopping" {
                ycoding_core::exec::yield_now().await;
                continue;
            }
            assert!(
                sequence < 100,
                "PCM delivery must not replace the page heartbeat"
            );
            let (code, reply) = post_result(
                &base,
                &key,
                "/view/capture",
                json!({
                    "type":"audio", "captureID":"capture", "source":"remote", "sequence":sequence,
                    "startMs":sequence * 20, "sampleRate":16000, "pcm":samples_base64(&[0.2;320]),
                }),
            )
            .await;
            match code {
                200 => assert!(reply["accepted"] == true || reply["stop"] == true),
                429 => assert_eq!(reply["error"], "busy"),
                _ => panic!("unexpected audio acknowledgement: {code}"),
            }
            sequence += 1;
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
        service.shutdown().await.unwrap();
    })
    .await;
}

async fn view_state(base: &str, key: &str) -> Value {
    let response = ycoding_core::exec::http_client()
        .unwrap()
        .get(format!("{base}/view/state"))
        .unwrap()
        .header("authorization", format!("Bearer {key}"))
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

async fn select_saved_speech(service: &MeetingService, id: &str, text: &str, updated: &str) {
    use ycoding_core::meeting::store::to_store;
    use ycoding_store::meeting as records;

    let meeting =
        to_store(&json!({"id":id,"title":"Review","sessionID":format!("ses_{id}")})).unwrap();
    let segment = to_store(&json!({
        "id":format!("{id}-speech"), "meetingID":id, "sequence":1, "source":"remote",
        "speakerID":"speaker", "startMs":0, "endMs":900, "rawText":text, "text":text,
        "state":"final", "model":"test-model", "createdAt":updated
    }))
    .unwrap();
    let stopped = to_store(&json!({"status":"stopped"})).unwrap();
    let key = ycoding_schema::LosslessString::from(id);
    let updated = updated.to_owned();
    service
        .runtime()
        .database()
        .write(move |tx| {
            records::create_meeting(tx, &meeting, &updated)?;
            records::update_meeting(tx, &key, &stopped, &updated)?;
            records::put_segment(tx, &segment)
        })
        .await
        .unwrap();
    let selected = service
        .runtime()
        .control(json!({"action":"select","meetingID":id}))
        .await
        .unwrap();
    assert_eq!(selected["segments"][0]["text"], text);
}

#[compio::test]
async fn meeting_erasure_live_retention_forgets_only_expired_ask_history_even_on_id_reuse() {
    bounded(async {
        let directory = Directory::new();
        let mut options = directory.options();
        let calls = Arc::new(AtomicU64::new(0));
        let count = calls.clone();
        options.generate = Some(Arc::new(move |_, prompt| {
            let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
            let expected = match count.fetch_add(1, Ordering::SeqCst) {
                0 => "Recent",
                1 => "Expired",
                2 => "Fresh",
                _ => panic!("unexpected generation"),
            };
            assert_eq!(input["question"], format!("{expected} question?"));
            assert_eq!(
                input["transcript"][0]["text"],
                format!("{expected} evidence")
            );
            Box::pin(async move { Ok(format!("{expected} answer")) })
        }));
        let service = MeetingService::start(options).await.unwrap();
        let control = Control::connect(&directory.0).unwrap();
        let base = service.url();
        let key = view_key(&directory.0).await;
        let now = ycoding_core::meeting::store::now();
        select_saved_speech(&service, "recent", "Recent evidence", &now).await;
        let recent = post(
            base,
            &key,
            "/view/ask",
            json!({"question":"Recent question?"}),
        )
        .await;
        assert_eq!(recent["answer"], "Recent answer");
        select_saved_speech(
            &service,
            "reused",
            "Expired evidence",
            "2020-01-01T00:00:00.000Z",
        )
        .await;
        let old = post(
            base,
            &key,
            "/view/ask",
            json!({"question":"Expired question?"}),
        )
        .await;
        assert_eq!(old["answer"], "Expired answer");
        assert_eq!(
            view_state(base, &key).await["ask"],
            json!({"busy":false,"history":[old]})
        );
        let configured = control
            .send(&json!({"action":"configure","config":{"storage":{"retentionDays":1}}}))
            .await
            .unwrap();
        assert_eq!(configured["config"]["storage"]["retentionDays"], 1);
        let after = view_state(base, &key).await;
        assert_eq!(after["meetings"].as_array().unwrap().len(), 1);
        assert_eq!(after["meetings"][0]["id"], "recent");
        assert!(!after.to_string().contains("Expired"));
        select_saved_speech(&service, "reused", "Fresh evidence", &now).await;
        let fresh = view_state(base, &key).await;
        assert_eq!(fresh["meeting"]["id"], "reused");
        assert_eq!(fresh["ask"], json!({"busy":false,"history":[]}));
        assert!(!fresh.to_string().contains("Expired"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let entry = post(
            base,
            &key,
            "/view/ask",
            json!({"question":"Fresh question?"}),
        )
        .await;
        assert_eq!(entry["answer"], "Fresh answer");
        assert_eq!(
            view_state(base, &key).await["ask"]["history"],
            json!([entry])
        );
        control
            .send(&json!({"action":"select","meetingID":"recent"}))
            .await
            .unwrap();
        assert_eq!(
            view_state(base, &key).await["ask"],
            json!({"busy":false,"history":[recent]})
        );
        service.shutdown().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    })
    .await;
}

async fn add_chat_text(base: &str, key: &str, note: &str, text: &str) -> (u16, Value) {
    let response = ycoding_core::exec::http_client()
        .unwrap()
        .post(format!("{base}/view/chat-note"))
        .unwrap()
        .header("origin", base)
        .unwrap()
        .header("authorization", format!("Bearer {key}"))
        .unwrap()
        .header("content-type", "application/json")
        .unwrap()
        .body(
            json!({ "noteID": note, "sender": " Alice  Doe ", "text": text, "consent": true })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (
        status,
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap(),
    )
}

#[compio::test]
async fn chat_text_added_on_the_live_page_is_kept_once_in_order_and_survives_a_reload() {
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let control = Control::connect(&directory.0).unwrap();
        let armed = control.send(&json!({ "action": "start" })).await.unwrap();
        let id = armed["meeting"]["id"].as_str().unwrap().to_owned();
        let base = service.url().to_owned();
        let key = view_key(&directory.0).await;
        let added = (200, json!({ "status": "added" }));
        let duplicate = (200, json!({ "status": "duplicate" }));

        assert_eq!(
            add_chat_text(&base, &key, "one", "  Before audio ").await,
            added
        );
        assert_eq!(
            add_chat_text(&base, &key, "one", "  Before audio ").await,
            duplicate
        );
        assert_eq!(
            add_chat_text(&base, &key, "one", "Something else").await,
            (409, json!({ "error": "chat_note_conflict" }))
        );
        post(
            &base,
            &key,
            "/view/capture",
            json!({ "type": "start", "captureID": "capture", "microphone": false }),
        )
        .await;
        post(
            &base,
            &key,
            "/view/capture",
            json!({
                "type": "audio", "captureID": "capture", "source": "remote", "sequence": 0,
                "startMs": 0, "sampleRate": 16000, "pcm": samples_base64(&vec![0.2f32; 16000]),
            }),
        )
        .await;
        while view_state(&base, &key).await["segments"]
            .as_array()
            .unwrap()
            .len()
            < 2
        {
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            add_chat_text(&base, &key, "two", "During audio").await,
            added
        );
        post(
            &base,
            &key,
            "/view/capture",
            json!({ "type": "stop", "captureID": "capture", "reason": "user" }),
        )
        .await;
        assert_eq!(
            add_chat_text(&base, &key, "two", "During audio").await,
            duplicate
        );
        assert_eq!(
            add_chat_text(&base, &key, "three", "Too late").await,
            (409, json!({ "error": "meeting_not_active" }))
        );

        let shown = view_state(&base, &key).await;
        assert_eq!(shown, view_state(&base, &key).await);
        service.shutdown().await.unwrap();
        let reopened = MeetingDatabase::open(&directory.0.join("meetings.redb")).unwrap();
        let segments = reopened.segments(&id, -1, 10).unwrap();
        let kept: Vec<_> = segments
            .iter()
            .map(|segment| {
                (
                    segment["source"].as_str().unwrap(),
                    segment["text"].as_str().unwrap(),
                    segment["state"].as_str().unwrap(),
                    segment["sequence"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            kept,
            [
                ("chat", "Before audio", "final", 1),
                ("remote", "Service speech", "final", 2),
                ("chat", "During audio", "final", 3),
            ]
        );
        assert_eq!(segments[0]["speakerID"], "chat:Alice Doe");
        reopened.close().await.unwrap();
    })
    .await;
}

const PAGE_SCRIPTS: [&str; 5] = [
    include_str!("../../../extensions/meeting/view/app.js"),
    include_str!("../../../extensions/meeting/view/capture.js"),
    include_str!("../../../extensions/meeting/view/delivery.js"),
    include_str!("../../../extensions/meeting/view/model.js"),
    include_str!("../../../extensions/meeting/view/worklet.js"),
];

const PAGE_MARKUP: &str = include_str!("../../../extensions/meeting/view/index.html");

fn page_requests() -> Vec<(String, &'static str)> {
    let mut requests = Vec::new();
    for source in PAGE_SCRIPTS.into_iter().chain([PAGE_MARKUP]) {
        for (at, _) in source.match_indices("\"/view/") {
            let (path, rest) = source[at + 1..].split_once('"').unwrap();
            let before = &source[..at];
            let methods: &[&str] = if before.ends_with("request(") {
                if rest.starts_with(')') {
                    &["GET"]
                } else {
                    &["POST"]
                }
            } else if before.ends_with("fetch(") {
                let options = rest.split("signal").next().unwrap();
                if options.contains("method: body ? \"POST\" : \"GET\"") {
                    &["GET", "POST"]
                } else if options.contains("method: \"POST\"") {
                    &["POST"]
                } else {
                    &["GET"]
                }
            } else {
                assert!(path.contains('.'), "unrecognised page call to {path}");
                &["ASSET"]
            };
            requests.extend(methods.iter().map(|method| (path.to_owned(), *method)));
        }
    }
    requests
}

#[compio::test]
async fn every_path_and_method_the_meeting_page_calls_is_served() {
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let base = service.url().to_owned();
        let requests = page_requests();
        assert!(requests.iter().any(|(path, _)| path == "/view/capture"));
        let mut missing = Vec::new();
        for (path, method) in requests {
            let client = ycoding_core::exec::http_client().unwrap();
            let url = format!("{base}{path}");
            let request = if method == "POST" {
                client.post(url).unwrap().header("origin", &base).unwrap()
            } else {
                client.get(url).unwrap()
            };
            let status = request.send().await.unwrap().status().as_u16();
            let served = if method == "ASSET" { 200 } else { 401 };
            if status != served {
                missing.push(format!("{method} {path}: {status}"));
            }
        }
        assert_eq!(missing, Vec::<String>::new());
        service.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn the_meet_link_saved_on_the_live_page_is_kept_shown_and_cleared() {
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let base = service.url().to_owned();
        let control = Control::connect(&directory.0).unwrap();
        let armed = control.send(&json!({ "action": "start" })).await.unwrap();
        let id = armed["meeting"]["id"].as_str().unwrap().to_owned();
        let key = view_key(&directory.0).await;
        assert_eq!(
            post(
                &base,
                &key,
                "/view/meet",
                json!({ "meet": "meet.google.com/abc-defg-hij" })
            )
            .await,
            json!({ "status": "associated" })
        );
        assert_eq!(
            view_state(&base, &key).await["meeting"]["meet"],
            json!({ "code": "abc-defg-hij", "url": "https://meet.google.com/abc-defg-hij" })
        );
        service.shutdown().await.unwrap();
        let reopened = MeetingDatabase::open(&directory.0.join("meetings.redb")).unwrap();
        assert_eq!(
            reopened.get_meeting(&id).unwrap().unwrap()["meet"]["code"],
            "abc-defg-hij"
        );
        reopened.close().await.unwrap();

        let service = MeetingService::start(directory.options()).await.unwrap();
        let base = service.url().to_owned();
        let control = Control::connect(&directory.0).unwrap();
        let armed = control.send(&json!({ "action": "start" })).await.unwrap();
        assert_eq!(armed["meeting"]["meet"]["code"], "abc-defg-hij");
        let key = view_key(&directory.0).await;
        for (meet, status) in [("abc-defg-hij", "associated"), ("", "cleared")] {
            assert_eq!(
                post(&base, &key, "/view/meet", json!({ "meet": meet })).await,
                json!({ "status": status })
            );
        }
        assert!(
            view_state(&base, &key).await["meeting"]
                .get("meet")
                .is_none()
        );
        service.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_meeting_started_with_a_meet_link_shows_and_keeps_it_until_that_call_ends() {
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let base = service.url().to_owned();
        let control = Control::connect(&directory.0).unwrap();
        let link = json!({ "code": "abc-defg-hij", "url": "https://meet.google.com/abc-defg-hij" });
        let armed = control
            .send(&json!({ "action": "start", "meet": "meet.google.com/abc-defg-hij" }))
            .await
            .unwrap();
        assert_eq!(armed["meeting"]["meet"], link);
        let key = view_key(&directory.0).await;
        assert_eq!(view_state(&base, &key).await["meeting"]["meet"], link);
        service.shutdown().await.unwrap();

        let service = MeetingService::start(directory.options()).await.unwrap();
        let base = service.url().to_owned();
        let control = Control::connect(&directory.0).unwrap();
        let key = view_key(&directory.0).await;
        assert_eq!(view_state(&base, &key).await["meeting"]["meet"], link);
        let refused = control
            .send(&json!({ "action": "start", "meet": "https://example.com/abc-defg-hij" }))
            .await
            .unwrap();
        assert!(refused["error"].is_string());
        let state = view_state(&base, &key).await;
        assert_eq!(state["meetings"].as_array().unwrap().len(), 1);
        assert_eq!(state["meeting"]["meet"], link);

        let again = control.send(&json!({ "action": "start" })).await.unwrap();
        assert_ne!(again["meeting"]["id"], armed["meeting"]["id"]);
        assert_eq!(again["meeting"]["meet"], link);
        let other = control
            .send(&json!({ "action": "start", "meet": "xyz-abcd-efg" }))
            .await
            .unwrap();
        assert_eq!(other["meeting"]["meet"]["code"], "xyz-abcd-efg");
        control.send(&json!({ "action": "stop" })).await.unwrap();
        let next = control.send(&json!({ "action": "start" })).await.unwrap();
        assert!(next["meeting"].get("meet").is_none());
        service.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn private_offer_only_reaches_the_local_page_and_confirmation_cannot_be_reused() {
    use ycoding_core::meeting::participant::{
        CaptureChoice, CaptureSource, Coordinator, Overrides, Start,
    };
    use ycoding_core::resources::credential;
    use ycoding_core::ycoding_schema::session;
    use ycoding_core::ycoding_store::{Catalog, Metadata, Options, Store, resources};
    bounded(async {
        let directory = Directory::new();
        let service = MeetingService::start(directory.options()).await.unwrap();
        let keys = Store::disposable(Options::core(), Catalog::new(1, resources::TABLES), Metadata::new([7; 16], 1)).unwrap();
        let owner = Coordinator::new(service.runtime().clone(), directory.0.clone(), credential::Service::new(keys.client())).await;
        let private = session::Id::new("ses_offer_private").unwrap();
        let started = owner.start(Start {
            request_id: "private-page".into(), session_id: private.clone(), title: "Local consent".into(), engineering_model: None, live: Overrides::default(),
            capture: Some(CaptureChoice { source: CaptureSource::MeetTab, include_mic: false }),
        }, async { Ok(private) }).await.unwrap();
        let base = service.url();
        let ordinary = view_key(&directory.0).await;
        assert!(view_state(base, &ordinary).await["audio"]["offer"].is_null());
        let mut key = String::new();
        service.runtime().present_capture(&started.meeting_id, "private-page", async |token| { key = token; true }).await;
        assert_ne!(key, ordinary);
        let view = view_state(base, &key).await;
        let offer = &view["audio"]["offer"];
        assert_eq!(offer["meetingID"], started.meeting_id);
        assert_eq!(offer["source"], "meet-tab");
        assert_eq!(offer["microphone"], false);
        let capture = offer["captureID"].as_str().unwrap();
        let status = Control::connect(&directory.0).unwrap().send(&json!({"action":"status"})).await.unwrap();
        assert!(!status.to_string().contains(capture));
        assert_eq!(status["meeting"]["status"], "ready");
        let approve = json!({"type":"confirm", "captureID":capture, "source":"meet-tab", "microphone":false});
        assert_eq!(post_result(base, &ordinary, "/view/capture", approve.clone()).await.0, 403);
        assert_eq!(post(base, &key, "/view/capture", approve.clone()).await["accepted"], true);
        let listening = view_state(base, &key).await;
        assert_eq!(listening["audio"]["captureState"], "silent");
        assert!(listening["audio"]["offer"].is_null());
        let pcm = samples_base64(&vec![0.2; 16000]);
        let sent = post(base, &key, "/view/capture", json!({"type":"audio", "captureID":capture, "source":"remote", "sequence":0, "startMs":0, "sampleRate":16000, "pcm":pcm})).await;
        assert_eq!(sent["accepted"], true);
        assert_eq!(view_state(base, &key).await["audio"]["captureState"], "flowing");
        let stopped = post(base, &key, "/view/capture", json!({"type":"stop", "captureID":capture, "reason":"user"})).await;
        assert_eq!(stopped["stop"], true);
        assert_eq!(post(base, &key, "/view/capture", approve).await["stop"], true);
        let end = owner.snapshot(Some(&started.meeting_id)).unwrap().unwrap();
        assert!(end.capture_state.is_none());
        assert_eq!(end.phase.as_str(), "left");
        assert_eq!(owner.evidence(&end.meeting_id).await.unwrap().segments[0].text, "Service speech");
        owner.shutdown().await.unwrap();
        service.shutdown().await.unwrap();
        drop(owner);
        keys.shutdown().unwrap();
    }).await;
}
