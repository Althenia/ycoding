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
