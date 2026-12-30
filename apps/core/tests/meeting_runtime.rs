use maitake_sync::{Semaphore, WaitQueue};
use serde_json::{Value, json};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ycoding_core::meeting::BoxFuture;
use ycoding_core::meeting::bridge::CaptureMessage;
use ycoding_core::meeting::config::{MeetingConfig, TranscriptionConfig};
use ycoding_core::meeting::intelligence::Generate;
use ycoding_core::meeting::pcm::{AudioChunk, AudioSource};
use ycoding_core::meeting::runtime::{
    HEARTBEAT_TIMEOUT, MeetingRuntime, ProviderFactory, RuntimeOptions,
};
use ycoding_core::meeting::store::{Change, MeetingDatabase, now};
use ycoding_core::meeting::transcription::{
    ErrorKind, Health, TranscribeContext, Transcript, TranscriptionError, TranscriptionProvider,
    Translation,
};
use ycoding_core::ycoding_schema::meeting::Phase;

const DEFAULT_MODEL: &str = "gemini-4-live-translate";
const ALTERNATE_MODEL: &str = "gemini-4-live";

async fn bounded<T>(work: impl Future<Output = T>) -> T {
    ycoding_core::exec::timeout(Duration::from_secs(25), work)
        .await
        .expect("runtime test exceeded 25 seconds")
}

struct Call {
    chunk: AudioChunk,
    model: String,
    healthy: Arc<AtomicBool>,
}

type Outcome = Result<Vec<Transcript>, String>;

#[derive(Clone)]
struct Script(Arc<dyn Fn(Call) -> BoxFuture<'static, Outcome> + Send + Sync>);

fn script<F, Fut>(run: F) -> Script
where
    F: Fn(Call) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Outcome> + Send + 'static,
{
    Script(Arc::new(move |call| Box::pin(run(call))))
}

fn said(start_ms: f64, end_ms: f64, text: &str) -> Vec<Transcript> {
    vec![Transcript {
        start_ms,
        end_ms,
        text: text.into(),
        translation: None,
    }]
}

struct Fake {
    model: String,
    provider: String,
    healthy: Arc<AtomicBool>,
    script: Script,
}

impl TranscriptionProvider for Fake {
    fn id(&self) -> &str {
        &self.provider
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
        let run = (self.script.0)(Call {
            chunk: chunk.clone(),
            model: self.model.clone(),
            healthy: self.healthy.clone(),
        });
        let healthy = self.healthy.load(Ordering::SeqCst);
        Box::pin(async move {
            let failure = |message: String| TranscriptionError {
                kind: ErrorKind::Failure,
                message,
            };
            if !healthy {
                return Err(failure("Provider process is gone".into()));
            }
            run.await.map_err(failure)
        })
    }

    fn health_check(&self) -> BoxFuture<'_, Result<Health, TranscriptionError>> {
        Box::pin(async move {
            let healthy = self.healthy.load(Ordering::SeqCst);
            Ok(Health {
                healthy,
                initialized: healthy,
                metrics: None,
            })
        })
    }

    fn dispose(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.healthy.store(false, Ordering::SeqCst) })
    }
}

struct Fixture {
    directory: PathBuf,
    database: MeetingDatabase,
    runtime: Arc<MeetingRuntime>,
    initializations: Arc<AtomicUsize>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if !self.directory.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
}

fn directory() -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "ycoding-meeting-runtime-{}",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    std::fs::create_dir(&directory).unwrap();
    directory
}

fn base() -> Value {
    json!({ "transcription": { "chunkSeconds": 1, "overlapSeconds": 0 } })
}

async fn fixture(run: Script) -> Fixture {
    fixture_with(run, base()).await
}

async fn fixture_with(run: Script, config: Value) -> Fixture {
    open(directory(), run, config).await
}

async fn open(directory: PathBuf, run: Script, config: Value) -> Fixture {
    open_with(directory, run, config, None).await
}

async fn open_with(
    directory: PathBuf,
    run: Script,
    config: Value,
    generate: Option<Generate>,
) -> Fixture {
    open_timed(directory, run, config, generate, HEARTBEAT_TIMEOUT).await
}

async fn open_timed(
    directory: PathBuf,
    run: Script,
    config: Value,
    generate: Option<Generate>,
    heartbeat_timeout: Duration,
) -> Fixture {
    let initializations = Arc::new(AtomicUsize::new(0));
    let counter = initializations.clone();
    let factory: ProviderFactory = Arc::new(move |config: &TranscriptionConfig| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(Fake {
            model: config.model.clone(),
            provider: config.provider.clone(),
            healthy: Arc::new(AtomicBool::new(true)),
            script: run.clone(),
        }) as Arc<dyn TranscriptionProvider>)
    });
    let database = MeetingDatabase::open(&directory.join("meetings.redb")).unwrap();
    let runtime = MeetingRuntime::new(RuntimeOptions {
        directory: directory.clone(),
        database: database.clone(),
        config: MeetingConfig::parse(&config).unwrap(),
        create_session: Arc::new(|_, _| Box::pin(async { Ok("analysis-session".to_owned()) })),
        provider_factory: Some(factory),
        heartbeat_timeout,
        generate,
        mcp: None,
    })
    .await
    .unwrap();
    Fixture {
        directory,
        database,
        runtime,
        initializations,
    }
}

fn silent() -> Script {
    script(|_| async { Ok(Vec::new()) })
}

#[compio::test]
async fn model_switch_drains_healthy_audio_before_disposal_and_preserves_model_attribution() {
    bounded(async {
        let models = Arc::new(Mutex::new(Vec::new()));
        let recorded = models.clone();
        let fixture = fixture(script(move |call| {
            let recorded = recorded.clone();
            async move {
                assert!(call.healthy.load(Ordering::SeqCst));
                recorded.lock().unwrap().push(call.model);
                Ok(said(
                    call.chunk.start_ms,
                    call.chunk.start_ms + 400.0,
                    "Speech",
                ))
            }
        }))
        .await;
        let old = arm(&fixture.runtime).await;
        fixture
            .runtime
            .capture(CaptureMessage::Audio {
                capture_id: "capture".into(),
                source: AudioSource::Remote,
                sequence: 0,
                start_ms: 0.0,
                sample_rate: 16000,
                samples: vec![0.2; 8000],
            })
            .await
            .unwrap();
        assert!(models.lock().unwrap().is_empty());
        let view = fixture
            .runtime
            .control(json!({ "action": "model-select", "model": ALTERNATE_MODEL }))
            .await
            .unwrap();
        assert_eq!(models.lock().unwrap().as_slice(), &[DEFAULT_MODEL]);
        assert_eq!(segments(&fixture, &old)[0]["model"], DEFAULT_MODEL);
        assert_eq!(view["health"]["model"], ALTERNATE_MODEL);
        fixture.runtime.close().await.unwrap();
    })
    .await;
}

fn audio(sequence: u64, start_ms: f64) -> CaptureMessage {
    CaptureMessage::Audio {
        capture_id: "capture".into(),
        source: AudioSource::Remote,
        sequence,
        start_ms,
        sample_rate: 16000,
        samples: vec![0.2; 16000],
    }
}

fn start() -> CaptureMessage {
    CaptureMessage::Start {
        capture_id: "capture".into(),
        microphone: false,
    }
}

fn heartbeat() -> CaptureMessage {
    CaptureMessage::Heartbeat {
        capture_id: "capture".into(),
    }
}

async fn arm(runtime: &Arc<MeetingRuntime>) -> String {
    let view = runtime.control(json!({ "action": "start" })).await.unwrap();
    let id = view["meeting"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        runtime.capture(start()).await.unwrap(),
        json!({ "accepted": true })
    );
    id
}

fn segments(fixture: &Fixture, id: &str) -> Vec<Value> {
    fixture.database.segments(id, -1, 100).unwrap()
}

fn meeting(fixture: &Fixture, id: &str) -> Value {
    fixture.database.get_meeting(id).unwrap().unwrap()
}

fn backlog(fixture: &Fixture, id: &str) -> u64 {
    fixture.runtime.status(Some(id)).unwrap()["audio"]["backlog"]
        .as_u64()
        .unwrap()
}

struct Gate {
    entered: Arc<WaitQueue>,
    permits: Arc<Semaphore>,
}

impl Gate {
    fn new() -> Self {
        Self {
            entered: Arc::new(WaitQueue::new()),
            permits: Arc::new(Semaphore::new(0)),
        }
    }

    fn script(&self, outcome: fn(&AudioChunk) -> Outcome) -> Script {
        let entered = self.entered.clone();
        let permits = self.permits.clone();
        script(move |call| {
            let entered = entered.clone();
            let permits = permits.clone();
            async move {
                entered.wake();
                permits.acquire(1).await.unwrap().forget();
                outcome(&call.chunk)
            }
        })
    }

    fn open(&self) {
        self.permits.add_permits(64);
    }
}

#[compio::test]
async fn live_page_admission_preserves_duplicates_bounded_backlog_stop_finalization_and_expiry() {
    bounded(async {
        let gate = Gate::new();
        let fixture = fixture(gate.script(|chunk| {
            Ok(said(
                chunk.start_ms,
                chunk.start_ms + 900.0,
                "Retained speech",
            ))
        }))
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        assert_eq!(
            runtime.capture(start()).await.unwrap(),
            json!({ "accepted": true, "duplicate": true })
        );
        assert_eq!(
            runtime.capture(audio(0, 0.0)).await.unwrap(),
            json!({ "accepted": true, "duplicate": false })
        );
        let _ = gate.entered.wait().await;
        assert_eq!(
            runtime.capture(audio(0, 0.0)).await.unwrap(),
            json!({ "accepted": true, "duplicate": true })
        );
        assert_eq!(
            runtime.capture(audio(1, 1000.0)).await.unwrap(),
            json!({ "accepted": true, "duplicate": false })
        );
        assert_eq!(backlog(&fixture, &id), 2);
        assert_eq!(
            runtime.capture(heartbeat()).await.unwrap(),
            json!({ "accepted": true })
        );
        gate.open();
        assert_eq!(
            runtime
                .capture(CaptureMessage::Stop {
                    capture_id: "capture".into(),
                    reason: "user".into()
                })
                .await
                .unwrap(),
            json!({ "stop": true })
        );
        assert_eq!(meeting(&fixture, &id)["status"], "stopped");
        let stored = segments(&fixture, &id);
        assert_eq!(stored.len(), 2);
        assert!(stored.iter().all(|segment| segment["state"] == "final"));
        assert_eq!(backlog(&fixture, &id), 0);
        assert_eq!(
            runtime.capture(heartbeat()).await.unwrap(),
            json!({ "stop": true })
        );

        let second = arm(runtime).await;
        runtime
            .expire_capture(Instant::now() + Duration::from_secs(20))
            .await
            .unwrap();
        assert_eq!(meeting(&fixture, &second)["status"], "interrupted");
        assert_eq!(
            runtime.capture(heartbeat()).await.unwrap(),
            json!({ "stop": true })
        );
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn failed_inference_stops_capture_once_keeps_diagnostics_and_permits_retry_after_terminal_stop()
 {
    bounded(async {
        let failing = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fixture = fixture(script({
            let failing = failing.clone();
            let calls = calls.clone();
            move |call| {
                let failing = failing.clone();
                let calls = calls.clone();
                async move {
                    calls.lock().unwrap().push(call.chunk.start_ms);
                    if call.chunk.start_ms > 0.0 && failing.load(Ordering::SeqCst) {
                        return Err("ValueError: microphone\n\u{0}sample range invalid".into());
                    }
                    Ok(said(
                        call.chunk.start_ms,
                        call.chunk.start_ms + 900.0,
                        "Speech that succeeded",
                    ))
                }
            }
        }))
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        runtime.settled().await;
        runtime.capture(audio(1, 1000.0)).await.unwrap();
        runtime.settled().await;
        for sequence in [2, 3] {
            assert_eq!(
                runtime
                    .capture(audio(sequence, sequence as f64 * 1000.0))
                    .await
                    .unwrap(),
                json!({ "stop": true, "reason": "inference_failed" })
            );
        }
        assert_eq!(*calls.lock().unwrap(), vec![0.0, 1000.0]);
        let jobs = fixture.database.jobs(&id).unwrap();
        let failed = jobs.iter().find(|job| job["status"] == "failed").unwrap();
        assert_eq!(failed["attempts"], 1);
        assert_eq!(
            failed["error"],
            "ValueError: microphone sample range invalid"
        );
        let health = &runtime.status(Some(&id)).unwrap()["health"];
        assert_eq!(health["status"], "error");
        assert_eq!(health["error"], failed["error"]);
        assert!(
            meeting(&fixture, &id)["error"]
                .as_str()
                .unwrap()
                .contains("ValueError: microphone sample range invalid")
        );
        let stopped = runtime
            .control(json!({ "action": "stop", "meetingID": id }))
            .await
            .unwrap();
        assert_eq!(stopped["meeting"]["status"], "stopped");
        assert!(
            stopped["meeting"]["error"]
                .as_str()
                .unwrap()
                .contains("retained failed audio")
        );
        let stored = segments(&fixture, &id);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0]["state"], "final");
        assert_eq!(stored[0]["text"], "Speech that succeeded");
        assert_eq!(*calls.lock().unwrap(), vec![0.0, 1000.0]);
        assert_eq!(
            runtime.capture(heartbeat()).await.unwrap(),
            json!({ "stop": true, "reason": "inference_failed" })
        );

        failing.store(false, Ordering::SeqCst);
        runtime
            .control(json!({ "action": "retry", "meetingID": id }))
            .await
            .unwrap();
        let retried = fixture.database.jobs(&id).unwrap();
        let job = retried
            .iter()
            .find(|job| job["id"] == failed["id"])
            .unwrap();
        assert_eq!(
            (job["status"].clone(), job["attempts"].clone()),
            (json!("done"), json!(2))
        );
        assert_eq!(meeting(&fixture, &id)["status"], "stopped");
        assert!(meeting(&fixture, &id).get("error").is_none());
        let view = runtime.status(Some(&id)).unwrap();
        assert_eq!(view["audio"]["sources"]["remote"], "inactive");
        assert_eq!(view["health"]["status"], "ready");
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn packets_queued_during_a_failing_inference_never_retry_automatically() {
    bounded(async {
        let gate = Gate::new();
        let attempts = Arc::new(AtomicUsize::new(0));
        let fixture = fixture(script({
            let entered = gate.entered.clone();
            let permits = gate.permits.clone();
            let attempts = attempts.clone();
            move |_| {
                let entered = entered.clone();
                let permits = permits.clone();
                let attempts = attempts.clone();
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    entered.wake();
                    permits.acquire(1).await.unwrap().forget();
                    Err("RuntimeError: MPS execution failed".into())
                }
            }
        }))
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        let _ = gate.entered.wait().await;
        runtime.capture(audio(1, 1000.0)).await.unwrap();
        gate.open();
        runtime.settled().await;
        assert_eq!(
            runtime.capture(heartbeat()).await.unwrap(),
            json!({ "stop": true, "reason": "inference_failed" })
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(backlog(&fixture, &id), 2);
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn an_explicitly_selected_replacement_model_recovers_retained_failed_audio() {
    bounded(async {
        let fixture = fixture(script(|call| async move {
            if call.model == DEFAULT_MODEL {
                return Err("Permanent selected-model failure".into());
            }
            Ok(said(0.0, 1000.0, "Recovered retained speech"))
        }))
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        runtime.settled().await;
        let jobs = fixture.database.jobs(&id).unwrap();
        assert_eq!(jobs[0]["status"], "failed");
        runtime
            .control(json!({ "action": "model-select", "model": ALTERNATE_MODEL }))
            .await
            .unwrap();
        let stored = segments(&fixture, &id);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0]["rawText"], "Recovered retained speech");
        assert_eq!(stored[0]["model"], ALTERNATE_MODEL);
        assert_eq!(stored[0]["state"], "final");
        assert_eq!(backlog(&fixture, &id), 0);
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(fixture.directory.join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["transcription"]["model"], ALTERNATE_MODEL);
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn explicit_retry_replaces_a_crashed_provider_before_processing_its_retained_window() {
    bounded(async {
        let crashed = Arc::new(AtomicBool::new(false));
        let fixture = fixture(script(move |call| {
            let crashed = crashed.clone();
            async move {
                if !crashed.swap(true, Ordering::SeqCst) {
                    call.healthy.store(false, Ordering::SeqCst);
                    return Err("Provider process crashed".into());
                }
                Ok(said(0.0, 1000.0, "Recovered speech"))
            }
        }))
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        runtime.settled().await;
        assert_eq!(fixture.database.jobs(&id).unwrap()[0]["status"], "failed");
        runtime
            .control(json!({ "action": "retry", "meetingID": id }))
            .await
            .unwrap();
        assert_eq!(fixture.initializations.load(Ordering::SeqCst), 2);
        let stored = segments(&fixture, &id);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0]["rawText"], "Recovered speech");
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_retry_that_joins_a_failing_inference_shares_its_failure_and_duplicates_never_re_infer() {
    bounded(async {
        let gate = Gate::new();
        let attempts = Arc::new(AtomicUsize::new(0));
        let fixture = fixture(script({
            let entered = gate.entered.clone();
            let permits = gate.permits.clone();
            let attempts = attempts.clone();
            move |_| {
                let entered = entered.clone();
                let permits = permits.clone();
                let attempts = attempts.clone();
                async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    entered.wake();
                    permits.acquire(1).await.unwrap().forget();
                    Err("Controlled inference failure".into())
                }
            }
        }))
        .await;
        let runtime = fixture.runtime.clone();
        let id = arm(&runtime).await;
        assert_eq!(
            runtime.capture(audio(0, 0.0)).await.unwrap(),
            json!({ "accepted": true, "duplicate": false })
        );
        let _ = gate.entered.wait().await;
        let joined = runtime.control(json!({ "action": "retry", "meetingID": id }));
        futures_util::pin_mut!(joined);
        match futures_util::future::select(joined.as_mut(), std::future::ready(())).await {
            futures_util::future::Either::Left(_) => {
                panic!("retry settled before the running inference was released")
            }
            futures_util::future::Either::Right(_) => {}
        }
        runtime
            .control(json!({ "action": "status", "meetingID": id }))
            .await
            .unwrap();
        gate.open();
        let error = joined.await.unwrap_err();
        assert_eq!(error.0, "Controlled inference failure");
        let jobs = fixture.database.jobs(&id).unwrap();
        assert_eq!(
            (jobs[0]["status"].clone(), jobs[0]["attempts"].clone()),
            (json!("failed"), json!(1))
        );
        runtime.settled().await;
        assert_eq!(
            runtime.capture(audio(0, 0.0)).await.unwrap(),
            json!({ "stop": true, "reason": "inference_failed" })
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn overlapping_windows_are_reconciled_into_one_continuous_transcript() {
    bounded(async {
        let fixture = fixture_with(
            script(|call| async move {
                Ok(if call.chunk.start_ms == 0.0 {
                    said(0.0, 2000.0, "hello world")
                } else {
                    said(
                        call.chunk.start_ms,
                        call.chunk.start_ms + 2000.0,
                        "world again",
                    )
                })
            }),
            json!({ "transcription": { "chunkSeconds": 2, "overlapSeconds": 1 } }),
        )
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        let message = CaptureMessage::Audio {
            capture_id: "capture".into(),
            source: AudioSource::Remote,
            sequence: 0,
            start_ms: 0.0,
            sample_rate: 16000,
            samples: vec![0.2; 48000],
        };
        runtime.capture(message).await.unwrap();
        runtime.settled().await;
        runtime
            .control(json!({ "action": "stop", "meetingID": id }))
            .await
            .unwrap();
        let stored = segments(&fixture, &id);
        let texts = stored
            .iter()
            .map(|segment| segment["text"].clone())
            .collect::<Vec<_>>();
        assert_eq!(texts, vec![json!("hello world"), json!("again")]);
        assert_eq!(stored[1]["rawText"], "world again");
        assert_eq!(stored[1]["sequence"], 2);
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_translated_chunk_retains_both_provider_channels_across_finalization_and_correction() {
    bounded(async {
        let fixture = fixture_with(
            script(|call| async move {
                assert_eq!(call.model, DEFAULT_MODEL);
                assert_eq!(call.chunk.source, AudioSource::Remote);
                assert_eq!(call.chunk.start_ms, 0.0);
                Ok(vec![Transcript {
                    start_ms: 0.0,
                    end_ms: 900.0,
                    text: "ปล่อยวันศุกร์".into(),
                    translation: Some(Translation {
                        original: Some("Ship on Friday".into()),
                        target_language: "th".into(),
                    }),
                }])
            }),
            json!({"transcription":{"provider":"google","model":DEFAULT_MODEL,"language":"th","chunkSeconds":1,"overlapSeconds":0}}),
        ).await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        runtime.settled().await;
        runtime.control(json!({"action":"stop","meetingID":id})).await.unwrap();
        let saved = segments(&fixture, &id);
        assert_eq!(saved.len(), 1);
        let segment = &saved[0];
        assert_eq!(segment["state"], "final");
        assert_eq!(segment["text"], "ปล่อยวันศุกร์");
        assert_eq!(segment["originalText"], "Ship on Friday");
        assert_eq!(segment["translatedText"], "ปล่อยวันศุกร์");
        assert_eq!(segment["targetLanguage"], "th");
        assert_eq!(segment["model"], DEFAULT_MODEL);
        assert_eq!(segment["provider"], "google");
        assert_eq!(segment["source"], "remote");
        assert_eq!(segment["startMs"].as_f64(), Some(0.0));
        assert_eq!(segment["endMs"].as_f64(), Some(900.0));
        fixture.database.correct_segment(segment["id"].as_str().unwrap(), "แก้ไข").await.unwrap();
        let mut corrected = saved;
        corrected[0]["text"] = json!("แก้ไข");
        assert_eq!(segments(&fixture, &id), corrected);
        assert_eq!(fixture.initializations.load(Ordering::SeqCst), 1);
        runtime.close().await.unwrap();
    }).await;
}

#[compio::test]
async fn an_explicitly_configured_fallback_model_takes_over_and_is_reported() {
    bounded(async {
        let fixture = fixture_with(
            script(|call| async move {
                if call.model == DEFAULT_MODEL {
                    return Err("Selected model failed".into());
                }
                Ok(said(0.0, 900.0, "Fallback speech"))
            }),
            json!({
                "transcription": { "chunkSeconds": 1, "overlapSeconds": 0 },
                "fallback": { "enabled": true, "provider": "huggingface", "model": ALTERNATE_MODEL },
            }),
        )
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        runtime.settled().await;
        runtime
            .control(json!({ "action": "stop", "meetingID": id }))
            .await
            .unwrap();
        let stored = segments(&fixture, &id);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0]["model"], ALTERNATE_MODEL);
        assert_eq!(stored[0]["provider"], "huggingface");
        assert!(stored[0].get("translatedText").is_none());
        assert!(stored[0].get("targetLanguage").is_none());
        let health = &runtime.status(Some(&id)).unwrap()["health"];
        assert_eq!(health["status"], "fallback");
        assert!(health["warning"].as_str().unwrap().contains(ALTERNATE_MODEL));
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn pressure_replies_busy_without_admitting_input_and_recovers_after_inference() {
    bounded(async {
        let gate = Gate::new();
        let fixture = fixture_with(
            gate.script(|_| Ok(Vec::new())),
            json!({
                "transcription": { "chunkSeconds": 1, "overlapSeconds": 0 },
                "streaming": { "maxBufferedSeconds": 30 },
            }),
        )
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        let _ = gate.entered.wait().await;
        for sequence in 1..30 {
            assert_eq!(
                runtime
                    .capture(audio(sequence, sequence as f64 * 1000.0))
                    .await
                    .unwrap(),
                json!({ "accepted": true, "duplicate": false })
            );
        }
        assert_eq!(backlog(&fixture, &id), 30);
        assert_eq!(
            runtime.capture(audio(30, 30000.0)).await.unwrap(),
            json!({ "busy": true })
        );
        assert_eq!(backlog(&fixture, &id), 30);
        gate.open();
        runtime.settled().await;
        assert_eq!(backlog(&fixture, &id), 0);
        assert_eq!(
            runtime.capture(audio(30, 30000.0)).await.unwrap(),
            json!({ "accepted": true, "duplicate": false })
        );
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn capture_admission_requires_an_armed_ready_meeting_enabled_streaming_and_microphone_consent()
 {
    bounded(async {
        let fixture = fixture(silent()).await;
        let runtime = &fixture.runtime;
        let error = runtime.capture(start()).await.unwrap_err();
        assert_eq!(error.0, "Arm a ready meeting in YCoding before capture");
        arm(runtime).await;
        let error = runtime
            .capture(CaptureMessage::Start {
                capture_id: "other".into(),
                microphone: false,
            })
            .await
            .unwrap_err();
        assert_eq!(error.0, "Another capture is already active");
        let microphone = CaptureMessage::Audio {
            capture_id: "capture".into(),
            source: AudioSource::Microphone,
            sequence: 0,
            start_ms: 0.0,
            sample_rate: 16000,
            samples: vec![0.2; 1600],
        };
        let error = runtime.capture(microphone).await.unwrap_err();
        assert_eq!(error.0, "Microphone capture was not enabled");
        assert_eq!(
            runtime
                .capture(CaptureMessage::Audio {
                    capture_id: "unknown".into(),
                    source: AudioSource::Remote,
                    sequence: 0,
                    start_ms: 0.0,
                    sample_rate: 16000,
                    samples: vec![0.2; 1600],
                })
                .await
                .unwrap(),
            json!({ "stop": true })
        );
        let error = runtime
            .control(json!({ "action": "start" }))
            .await
            .unwrap_err();
        assert_eq!(error.0, "Stop the current recording before arming another");
        runtime.close().await.unwrap();

        let disabled = fixture_with(silent(), json!({ "streaming": { "enabled": false } })).await;
        disabled
            .runtime
            .control(json!({ "action": "start" }))
            .await
            .unwrap();
        let error = disabled.runtime.capture(start()).await.unwrap_err();
        assert_eq!(error.0, "Enable incremental chunking before live capture");
        disabled.runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn restart_interrupts_lost_captures_never_resumes_volatile_audio_and_closing_records_the_limitation()
 {
    bounded(async {
        let directory = directory();
        let fixture = open(directory.clone(), silent(), base()).await;
        fixture.database.create_meeting("lost", "Lost", "analysis-session").await.unwrap();
        fixture
            .database
            .update_meeting("lost", Some("recording"), Change::Set("lost-capture".into()), Change::Keep)
            .await
            .unwrap();
        fixture
            .database
            .put_segment(&json!({
                "id": "evidence", "meetingID": "lost", "sequence": 1, "source": "remote",
                "speakerID": "remote-unknown", "startMs": 0, "endMs": 900,
                "rawText": "Approve release", "text": "Approve release", "state": "temporary",
                "model": "test-model", "createdAt": "2026-10-12T00:00:00.000Z",
            }))
            .await
            .unwrap();
        fixture.runtime.close().await.unwrap();
        let directory = {
            let mut fixture = fixture;
            std::mem::take(&mut fixture.directory)
        };
        std::fs::create_dir_all(&directory).unwrap();

        let restarted = open(directory.clone(), silent(), base()).await;
        let recovered = meeting(&restarted, "lost");
        assert_eq!(recovered["status"], "interrupted");
        assert_eq!(
            recovered["error"],
            "Capture interrupted; volatile raw audio is unavailable after restart"
        );
        let view = restarted.runtime.status(Some("lost")).unwrap();
        assert_eq!(view["audio"]["sources"]["remote"], "inactive");
        assert_eq!(view["meeting"]["id"], "lost");
        let lost_audio = CaptureMessage::Audio {
            capture_id: "lost-capture".into(),
            source: AudioSource::Remote,
            sequence: 0,
            start_ms: 0.0,
            sample_rate: 16000,
            samples: vec![0.2; 16000],
        };
        assert_eq!(
            restarted.runtime.capture(lost_audio).await.unwrap(),
            json!({ "stop": true })
        );
        assert_eq!(segments(&restarted, "lost")[0]["state"], "temporary");
        restarted
            .runtime
            .control(json!({ "action": "stop", "meetingID": "lost" }))
            .await
            .unwrap();
        assert_eq!(segments(&restarted, "lost")[0]["state"], "final");
        assert_eq!(restarted.runtime.status(Some("lost")).unwrap()["audio"]["backlog"], 0);

        let id = arm(&restarted.runtime).await;
        restarted.runtime.capture(audio(0, 0.0)).await.unwrap();
        restarted.runtime.close().await.unwrap();
        assert_eq!(
            restarted.runtime.control(json!({ "action": "stop" })).await.unwrap_err().0,
            "Meeting runtime is closing"
        );
        assert_eq!(
            restarted.runtime.capture(heartbeat()).await.unwrap(),
            json!({ "stop": true })
        );
        restarted.runtime.close().await.unwrap();
        let reopened = MeetingDatabase::open(&directory.join("meetings.redb")).unwrap();
        let interrupted = reopened.get_meeting(&id).unwrap().unwrap();
        assert_eq!(interrupted["status"], "interrupted");
        assert_eq!(
            interrupted["error"],
            "Recording service stopped. Untranscribed volatile audio is not recoverable after restart."
        );
        reopened.close().await.unwrap();
        let mut restarted = restarted;
        restarted.directory = directory;
    })
    .await;
}

#[compio::test]
async fn correcting_evidence_unconfirms_findings_stales_proposals_rejects_plans_and_persists_vocabulary()
 {
    bounded(async {
        let fixture = fixture(silent()).await;
        let runtime = &fixture.runtime;
        let database = &fixture.database;
        database.create_meeting("m", "Meeting", "analysis-session").await.unwrap();
        database
            .put_segment(&json!({
                "id": "evidence", "meetingID": "m", "sequence": 1, "source": "remote",
                "speakerID": "remote-unknown", "startMs": 0, "endMs": 900,
                "rawText": "Approve release", "text": "Approve release", "state": "final",
                "model": "test-model", "createdAt": now(),
            }))
            .await
            .unwrap();
        database
            .put_finding(&json!({
                "id": "decision", "meetingID": "m", "kind": "decision", "summary": "Approve release",
                "sourceSegmentIds": ["evidence"], "confidence": 1, "status": "confirmed", "createdAt": now(),
            }))
            .await
            .unwrap();
        database
            .put_proposal(&json!({
                "id": "proposal", "meetingID": "m", "server": "wiki", "target": "page", "operation": "replace",
                "existingContent": "old", "suggestedContent": "new", "explanation": "why",
                "sourceSegmentIds": ["evidence"], "references": [], "expectedRevision": "1",
                "confidence": 0.5, "status": "approved", "createdAt": now(),
            }))
            .await
            .unwrap();
        database
            .put_plan(&json!({
                "meetingID": "m", "content": "Ship", "findingIds": ["decision"],
                "sourceSegmentIds": ["evidence"], "status": "proposed", "createdAt": now(),
            }))
            .await
            .unwrap();
        runtime.control(json!({ "action": "select", "meetingID": "m" })).await.unwrap();
        for (text, segment, message) in [
            ("  ", "evidence", "A finalized segment and nonempty correction are required"),
            ("Reject", "missing", "A finalized segment and nonempty correction are required"),
        ] {
            let error = runtime
                .control(json!({ "action": "correct", "meetingID": "m", "segmentID": segment, "text": text }))
                .await
                .unwrap_err();
            assert_eq!(error.0, message);
        }
        runtime
            .control(json!({
                "action": "correct", "meetingID": "m", "segmentID": "evidence",
                "text": "Reject release via Kubernetes-v2",
            }))
            .await
            .unwrap();
        assert_eq!(database.findings("m").unwrap()[0]["status"], "unconfirmed");
        let proposal = &database.proposals("m").unwrap()[0];
        assert_eq!(proposal["status"], "stale");
        assert_eq!(proposal["error"], "Supporting transcript was corrected; reconcile and review again");
        assert_eq!(database.plan("m").unwrap().unwrap()["status"], "rejected");
        let approvals = database.approvals("m").unwrap();
        assert_eq!((approvals[0]["decision"].clone(), approvals[0]["targetID"].clone()), (json!("correct"), json!("evidence")));
        let stored = segments(&fixture, "m");
        assert_eq!(stored[0]["text"], "Reject release via Kubernetes-v2");
        assert_eq!(stored[0]["rawText"], "Approve release");
        let hints = runtime.config().vocabulary.hints;
        for term in ["Reject", "release", "via", "Kubernetes-v2"] {
            assert!(hints.iter().any(|hint| hint == term), "{term} in {hints:?}");
        }
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(fixture.directory.join("settings.json")).unwrap(),
        )
        .unwrap();
        assert!(saved["vocabulary"]["hints"].as_array().unwrap().contains(&json!("Kubernetes-v2")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(fixture.directory.join("settings.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        arm(runtime).await;
        let error = runtime
            .control(json!({ "action": "correct", "meetingID": "m", "segmentID": "evidence", "text": "x" }))
            .await;
        assert!(error.is_ok(), "an inactive meeting stays correctable while another records");
        let active = runtime.status(None).unwrap()["meeting"]["id"].as_str().unwrap().to_owned();
        let error = runtime
            .control(json!({ "action": "correct", "meetingID": active, "segmentID": "evidence", "text": "x" }))
            .await
            .unwrap_err();
        assert_eq!(error.0, "Stop capture and finish knowledge writes before correcting evidence");
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn control_validates_commands_gates_intelligence_and_reviews_findings() {
    bounded(async {
        let fixture = fixture(silent()).await;
        let runtime = &fixture.runtime;
        let invalid = "Invalid meeting command or configuration";
        for command in [
            json!({ "action": "bogus" }),
            json!({ "action": "status", "extra": 1 }),
            json!({ "action": "stop", "meetingID": 5 }),
            json!({ "action": "delete", "confirmed": false }),
            json!({ "action": "model-install", "authorized": "yes" }),
            json!({ "action": "start", "title": "t".repeat(201) }),
            json!("status"),
        ] {
            assert_eq!(runtime.control(command).await.unwrap_err().0, invalid);
        }
        let view = runtime.control(json!({ "action": "status" })).await.unwrap();
        assert!(view.get("meeting").is_none());
        assert_eq!(view["health"]["status"], "unloaded");
        assert_eq!(view["analysis"], json!({ "status": "idle" }));
        assert_eq!(
            runtime.control(json!({ "action": "stop" })).await.unwrap_err().0,
            "Select or start a meeting first"
        );
        assert_eq!(
            runtime
                .control(json!({ "action": "select", "meetingID": "missing" }))
                .await
                .unwrap_err()
                .0,
            "Meeting not found"
        );
        assert_eq!(
            runtime.control(json!({ "action": "model-install", "model": ALTERNATE_MODEL })).await.unwrap_err().0,
            "Explicit model download authorization is required"
        );

        let view = runtime
            .control(json!({ "action": "start", "title": "Planning", "sessionID": "parent" }))
            .await
            .unwrap();
        let id = view["meeting"]["id"].as_str().unwrap().to_owned();
        assert_eq!(view["meeting"]["title"], "Planning");
        assert_eq!(view["meeting"]["status"], "ready");
        assert_eq!(view["health"]["status"], "ready");
        for action in ["summary", "plan", "reconcile"] {
            let error = runtime
                .control(json!({ "action": action, "meetingID": id }))
                .await
                .unwrap_err();
            assert_eq!(error.0, "Meeting intelligence is not available in this runtime");
        }
        for (action, proposal, message) in [
            ("approve", Some("p"), "Proposal is not awaiting review"),
            ("reject", Some("p"), "Proposal is not awaiting review"),
            ("approve", None, "Proposal ID is required"),
        ] {
            let mut command = json!({ "action": action, "meetingID": id });
            if let Some(proposal) = proposal {
                command["proposalID"] = json!(proposal);
            }
            assert_eq!(runtime.control(command).await.unwrap_err().0, message);
        }

        let finding = |name: &str| json!({
            "id": name, "meetingID": id, "kind": "decision", "summary": "Ship",
            "sourceSegmentIds": [], "confidence": 1, "status": "unconfirmed", "createdAt": now(),
        });
        fixture.database.put_finding(&finding("a")).await.unwrap();
        fixture.database.put_finding(&finding("b")).await.unwrap();
        runtime.control(json!({ "action": "confirm", "meetingID": id, "findingID": "a" })).await.unwrap();
        runtime.control(json!({ "action": "reject-finding", "meetingID": id, "findingID": "b" })).await.unwrap();
        let statuses = fixture
            .database
            .findings(&id)
            .unwrap()
            .iter()
            .map(|finding| finding["status"].clone())
            .collect::<Vec<_>>();
        assert_eq!(statuses, vec![json!("confirmed"), json!("rejected")]);
        let decisions = fixture
            .database
            .approvals(&id)
            .unwrap()
            .iter()
            .map(|approval| (approval["decision"].clone(), approval["targetID"].clone()))
            .collect::<Vec<_>>();
        assert_eq!(decisions, vec![(json!("approve"), json!("a")), (json!("reject"), json!("b"))]);
        assert_eq!(
            runtime
                .control(json!({ "action": "confirm", "meetingID": id, "findingID": "missing" }))
                .await
                .unwrap_err()
                .0,
            "Finding not found"
        );

        assert_eq!(
            runtime.control(json!({ "action": "delete", "meetingID": id })).await.unwrap_err().0,
            "Deletion needs confirmation and an idle meeting runtime"
        );
        runtime.capture(start()).await.unwrap();
        assert_eq!(
            runtime
                .control(json!({ "action": "delete", "meetingID": id, "confirmed": true }))
                .await
                .unwrap_err()
                .0,
            "Deletion needs confirmation and an idle meeting runtime"
        );
        let streaming = runtime
            .control(json!({ "action": "configure", "config": { "streaming": { "vad": false } } }))
            .await
            .unwrap_err();
        assert_eq!(streaming.0, "Stop capture before changing streaming configuration");
        runtime.control(json!({ "action": "stop", "meetingID": id })).await.unwrap();
        let configured = runtime
            .control(json!({ "action": "configure", "config": { "streaming": { "vad": false }, "transcription": { "chunkSeconds": 2, "overlapSeconds": 0 } } }))
            .await
            .unwrap();
        assert_eq!(configured["config"]["streaming"]["vad"], false);
        assert!(runtime.control(json!({ "action": "configure", "config": { "streaming": { "enabled": "yes" } } })).await.is_err());
        assert_eq!(runtime.config().transcription.chunk_seconds, 2);
        let deleted = runtime
            .control(json!({ "action": "delete", "meetingID": id, "confirmed": true }))
            .await
            .unwrap();
        assert!(deleted.get("meeting").is_none());
        assert!(fixture.database.get_meeting(&id).unwrap().is_none());
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn arming_is_refused_while_failed_audio_is_retained_and_unsupported_models_surface_diagnostics()
 {
    bounded(async {
        let fixture = fixture(script(|_| async { Err("Controlled failure".to_owned()) })).await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        runtime.settled().await;
        runtime
            .control(json!({ "action": "stop", "meetingID": id }))
            .await
            .unwrap();
        assert_eq!(
            runtime
                .control(json!({ "action": "start" }))
                .await
                .unwrap_err()
                .0,
            "Explicitly retry retained failed audio before arming another meeting"
        );
        runtime.close().await.unwrap();
    })
    .await;
}

fn summarizing(prompts: &Arc<Mutex<Vec<String>>>, summary: &'static str) -> Generate {
    let prompts = prompts.clone();
    Arc::new(move |_, prompt| {
        let prompts = prompts.clone();
        Box::pin(async move {
            prompts.lock().unwrap().push(prompt);
            Ok(json!({ "summary": summary, "findings": [], "proposals": [] }).to_string())
        })
    })
}

fn final_segment(meeting: &str, id: &str, sequence: u64, text: &str, state: &str) -> Value {
    json!({
        "id": id, "meetingID": meeting, "sequence": sequence, "source": "remote",
        "speakerID": "remote-unknown", "startMs": 0, "endMs": 900, "rawText": text, "text": text,
        "state": state, "model": "test-model", "createdAt": "2026-10-12T00:00:00.000Z",
    })
}

#[compio::test]
async fn engineering_correction_preserves_the_quote_and_retires_only_dependent_conclusions() {
    let fixture = fixture(silent()).await;
    let db = &fixture.database;
    db.create_meeting("contract", "Contract", "analysis")
        .await
        .unwrap();
    for (sequence, id, quote) in [
        (1, "speech", "เสนอให้ data_date เป็น required"),
        (2, "tests", "เพิ่ม timezone tests"),
    ] {
        db.put_segment(&final_segment("contract", id, sequence, quote, "final"))
            .await
            .unwrap();
        db.put_finding(&json!({"meetingID":"contract", "id":format!("item-{id}"), "kind":"requirement", "status":"confirmed", "summary":quote, "confidence":1, "sourceSegmentIds":[id], "createdAt":now()})).await.unwrap();
    }
    db.put_checkpoint(&json!({"id":"summary", "meetingID":"contract", "throughSequence":2, "summary":"Require data_date", "final":true, "createdAt":now(), "latencyMs":5})).await.unwrap();
    let change = json!({"action":"correct", "meetingID":"contract", "segmentID":"speech", "text":"ถอนข้อเสนอ ไม่บังคับ data_date"});
    let view = fixture.runtime.control(change.clone()).await.unwrap();
    assert!(
        view.get("summary").is_none(),
        "a corrected summary cannot remain current"
    );
    assert_eq!(
        view["segments"][0]["rawText"],
        "เสนอให้ data_date เป็น required"
    );
    assert_eq!(view["segments"][0]["text"], "ถอนข้อเสนอ ไม่บังคับ data_date");
    assert_eq!(view["segments"][0]["revision"], 2);
    assert_eq!(view["findings"][0]["status"], "unconfirmed");
    assert_eq!(view["findings"][0]["stale"], true);
    assert_eq!(view["findings"][1]["status"], "confirmed");
    assert!(
        fixture
            .runtime
            .control(json!({"action":"confirm", "meetingID":"contract", "findingID":"item-speech"}))
            .await
            .is_err()
    );
    fixture.runtime.control(change).await.unwrap();
    assert_eq!(db.approvals("contract").unwrap().len(), 1);
    fixture.runtime.close().await.unwrap();
}

#[compio::test]
async fn engineering_reopen_and_summary_retry_cannot_bill_for_a_completed_revision() {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let fixture = open_with(
        directory(),
        silent(),
        base(),
        Some(summarizing(&prompts, "Advice")),
    )
    .await;
    let db = &fixture.database;
    db.create_meeting("contract", "Contract", "analysis")
        .await
        .unwrap();
    db.put_segment(&final_segment(
        "contract",
        "a",
        1,
        "data_date optional",
        "final",
    ))
    .await
    .unwrap();
    for action in ["summary", "summary", "reconcile", "status"] {
        fixture
            .runtime
            .control(json!({"action":action, "meetingID":"contract"}))
            .await
            .unwrap();
        fixture.runtime.settled().await;
    }
    assert_eq!(prompts.lock().unwrap().len(), 1);
    assert_eq!(db.checkpoints("contract").unwrap().len(), 1);
    fixture.runtime.close().await.unwrap();
}

#[compio::test]
async fn stopping_a_capture_runs_incremental_then_final_analysis_into_durable_checkpoints() {
    bounded(async {
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let fixture = open_with(
            directory(),
            script(|call| async move {
                Ok(said(
                    call.chunk.start_ms,
                    call.chunk.start_ms + 900.0,
                    "Retained speech",
                ))
            }),
            base(),
            Some(summarizing(&prompts, "Meeting summary")),
        )
        .await;
        let runtime = &fixture.runtime;
        let id = arm(runtime).await;
        runtime.capture(audio(0, 0.0)).await.unwrap();
        runtime.capture(audio(1, 1000.0)).await.unwrap();
        runtime.settled().await;
        runtime
            .control(json!({ "action": "stop", "meetingID": id }))
            .await
            .unwrap();
        runtime.settled().await;
        assert!(
            prompts
                .lock()
                .unwrap()
                .iter()
                .any(|prompt| prompt.contains("Retained speech"))
        );
        let checkpoint = fixture.database.checkpoints(&id).unwrap().pop().unwrap();
        assert_eq!(
            (
                checkpoint["throughSequence"].clone(),
                checkpoint["final"].clone(),
                checkpoint["summary"].clone()
            ),
            (json!(2), json!(true), json!("Meeting summary"))
        );
        let view = runtime.status(Some(&id)).unwrap();
        assert_eq!(view["summary"]["summary"], "Meeting summary");
        assert_eq!(view["analysis"]["status"], "idle");
        let job = fixture
            .database
            .jobs(&id)
            .unwrap()
            .into_iter()
            .find(|job| job["kind"] == "analysis")
            .unwrap();
        assert_eq!(job["status"], "done");
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn explicit_stop_and_reconciliation_finalize_durable_temporary_evidence_after_restart() {
    bounded(async {
        let first = open(directory(), silent(), base()).await;
        first
            .database
            .create_meeting("meeting", "Meeting", "analysis-session")
            .await
            .unwrap();
        first
            .database
            .update_meeting(
                "meeting",
                Some("recording"),
                Change::Set("lost-capture".into()),
                Change::Keep,
            )
            .await
            .unwrap();
        first
            .database
            .put_segment(&final_segment(
                "meeting",
                "evidence",
                1,
                "Approve release",
                "temporary",
            ))
            .await
            .unwrap();
        first.runtime.close().await.unwrap();
        let directory = {
            let mut first = first;
            std::mem::take(&mut first.directory)
        };

        let prompts = Arc::new(Mutex::new(Vec::new()));
        let restarted = open_with(
            directory,
            silent(),
            base(),
            Some(summarizing(&prompts, "Release was discussed")),
        )
        .await;
        let runtime = &restarted.runtime;
        assert_eq!(meeting(&restarted, "meeting")["status"], "interrupted");
        assert_eq!(
            runtime.status(Some("meeting")).unwrap()["audio"]["sources"]["remote"],
            "inactive"
        );
        runtime
            .control(json!({ "action": "stop", "meetingID": "meeting" }))
            .await
            .unwrap();
        runtime
            .control(json!({ "action": "reconcile", "meetingID": "meeting" }))
            .await
            .unwrap();
        runtime.settled().await;
        assert!(
            prompts
                .lock()
                .unwrap()
                .iter()
                .any(|prompt| prompt.contains("Approve release"))
        );
        let stored = segments(&restarted, "meeting");
        assert_eq!(
            (stored[0]["state"].clone(), stored[0]["rawText"].clone()),
            (json!("final"), json!("Approve release"))
        );
        let checkpoint = restarted
            .database
            .checkpoints("meeting")
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            (
                checkpoint["throughSequence"].clone(),
                checkpoint["final"].clone(),
                checkpoint["summary"].clone()
            ),
            (json!(1), json!(true), json!("Release was discussed"))
        );
        assert_eq!(
            runtime.status(Some("meeting")).unwrap()["audio"]["sources"]["remote"],
            "inactive"
        );
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn summary_failures_surface_as_state_and_a_running_analysis_blocks_deletion() {
    bounded(async {
        let entered = Arc::new(WaitQueue::new());
        let release = Arc::new(Semaphore::new(0));
        let generate: Generate = {
            let (entered, release) = (entered.clone(), release.clone());
            Arc::new(move |_, _| {
                let (entered, release) = (entered.clone(), release.clone());
                Box::pin(async move {
                    entered.wake();
                    release.acquire(1).await.unwrap().forget();
                    Err("provider down".to_owned())
                })
            })
        };
        let fixture = open_with(directory(), silent(), base(), Some(generate)).await;
        let runtime = &fixture.runtime;
        fixture
            .database
            .create_meeting("m", "Meeting", "analysis-session")
            .await
            .unwrap();
        fixture
            .database
            .update_meeting("m", Some("stopped"), Change::Keep, Change::Keep)
            .await
            .unwrap();
        fixture
            .database
            .put_segment(&final_segment(
                "m",
                "evidence",
                1,
                "Approve release",
                "final",
            ))
            .await
            .unwrap();
        runtime
            .control(json!({ "action": "select", "meetingID": "m" }))
            .await
            .unwrap();
        runtime
            .control(json!({ "action": "summary", "meetingID": "m" }))
            .await
            .unwrap();
        let _ = entered.wait().await;
        assert_eq!(
            runtime.status(Some("m")).unwrap()["analysis"]["status"],
            "analyzing"
        );
        let error = runtime
            .control(json!({ "action": "delete", "meetingID": "m", "confirmed": true }))
            .await
            .unwrap_err();
        assert_eq!(
            error.0,
            "Deletion needs confirmation and an idle meeting runtime"
        );
        release.add_permits(8);
        runtime.settled().await;
        let analysis = &runtime.status(Some("m")).unwrap()["analysis"];
        assert_eq!(analysis["status"], "error");
        assert_eq!(
            analysis["error"],
            "Meeting processing failed; retained evidence is available. Retry explicitly."
        );
        let job = fixture
            .database
            .jobs("m")
            .unwrap()
            .into_iter()
            .find(|job| job["kind"] == "analysis")
            .unwrap();
        assert_eq!(job["status"], "failed");
        assert_eq!(segments(&fixture, "m").len(), 1);
        let deleted = runtime
            .control(json!({ "action": "delete", "meetingID": "m", "confirmed": true }))
            .await
            .unwrap();
        assert!(deleted.get("meeting").is_none());
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_plan_generated_from_corrected_evidence_never_becomes_the_current_plan() {
    bounded(async {
        let entered = Arc::new(WaitQueue::new());
        let release = Arc::new(Semaphore::new(0));
        let generate: Generate = {
            let (entered, release) = (entered.clone(), release.clone());
            Arc::new(move |_, prompt| {
                let (entered, release) = (entered.clone(), release.clone());
                Box::pin(async move {
                    if prompt.starts_with("Create a proposed engineering plan") {
                        entered.wake();
                        release.acquire(1).await.unwrap().forget();
                        return Ok("Implement the approved release".to_owned());
                    }
                    Ok(json!({ "summary": "Release rejected", "findings": [], "proposals": [] }).to_string())
                })
            })
        };
        let fixture = open_with(directory(), silent(), base(), Some(generate)).await;
        let runtime = &fixture.runtime;
        let database = &fixture.database;
        database.create_meeting("meeting", "Meeting", "analysis-session").await.unwrap();
        database.update_meeting("meeting", Some("stopped"), Change::Keep, Change::Keep).await.unwrap();
        database.put_segment(&final_segment("meeting", "evidence", 1, "Approve release", "final")).await.unwrap();
        database
            .put_finding(&json!({
                "id": "decision", "meetingID": "meeting", "kind": "decision", "summary": "Approve release",
                "sourceSegmentIds": ["evidence"], "confidence": 1, "status": "confirmed", "createdAt": now(),
            }))
            .await
            .unwrap();
        runtime.control(json!({ "action": "select", "meetingID": "meeting" })).await.unwrap();
        runtime.control(json!({ "action": "plan", "meetingID": "meeting" })).await.unwrap();
        let _ = entered.wait().await;
        runtime
            .control(json!({ "action": "correct", "meetingID": "meeting", "segmentID": "evidence", "text": "Reject release" }))
            .await
            .unwrap();
        release.add_permits(8);
        runtime.settled().await;
        assert_eq!(database.findings("meeting").unwrap()[0]["status"], "unconfirmed");
        assert!(database.plan("meeting").unwrap().is_none());
        let approvals = database.approvals("meeting").unwrap();
        assert_eq!((approvals[0]["decision"].clone(), approvals[0]["targetID"].clone()), (json!("correct"), json!("evidence")));
        assert_eq!(runtime.status(Some("meeting")).unwrap()["analysis"]["status"], "idle");

        database.put_finding(&json!({
            "id": "decision", "meetingID": "meeting", "kind": "decision", "summary": "Approve release",
            "sourceSegmentIds": ["evidence"], "confidence": 1, "status": "confirmed", "createdAt": now(),
        })).await.unwrap();
        runtime.control(json!({ "action": "plan", "meetingID": "meeting" })).await.unwrap();
        runtime.settled().await;
        assert_eq!(database.plan("meeting").unwrap().unwrap()["status"], "proposed");
        assert_eq!(runtime.status(Some("meeting")).unwrap()["plan"]["content"], "Implement the approved release");
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn closing_joins_owned_analysis_before_the_database_closes() {
    bounded(async {
        let entered = Arc::new(WaitQueue::new());
        let release = Arc::new(Semaphore::new(0));
        let generate: Generate = {
            let (entered, release) = (entered.clone(), release.clone());
            Arc::new(move |_, _| {
                let (entered, release) = (entered.clone(), release.clone());
                Box::pin(async move {
                    entered.wake();
                    release.acquire(1).await.unwrap().forget();
                    Ok(json!({ "summary": "Retained analysis result", "findings": [], "proposals": [] }).to_string())
                })
            })
        };
        let fixture = open_with(directory(), silent(), base(), Some(generate)).await;
        let runtime = fixture.runtime.clone();
        fixture.database.create_meeting("m", "Meeting", "analysis-session").await.unwrap();
        fixture.database.put_segment(&final_segment("m", "evidence", 1, "Approve release", "final")).await.unwrap();
        runtime.control(json!({ "action": "select", "meetingID": "m" })).await.unwrap();
        runtime.control(json!({ "action": "summary", "meetingID": "m" })).await.unwrap();
        let _ = entered.wait().await;
        let closing = ycoding_core::exec::spawn({
            let runtime = runtime.clone();
            async move { runtime.close().await }
        });
        release.add_permits(8);
        closing.await.unwrap().unwrap();
        let reopened = MeetingDatabase::open(&fixture.directory.join("meetings.redb")).unwrap();
        assert_eq!(reopened.checkpoints("m").unwrap().pop().unwrap()["summary"], "Retained analysis result");
        reopened.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn approve_and_reject_controls_review_proposals_without_a_knowledge_writer() {
    bounded(async {
        let fixture = fixture(silent()).await;
        let runtime = &fixture.runtime;
        let database = &fixture.database;
        database.create_meeting("m", "Meeting", "analysis-session").await.unwrap();
        for id in ["accept", "decline"] {
            database
                .put_proposal(&json!({
                    "id": id, "meetingID": "m", "server": "wiki", "target": "page", "operation": "replace",
                    "existingContent": "old", "suggestedContent": "new", "explanation": "why",
                    "sourceSegmentIds": [], "references": [], "expectedRevision": "1",
                    "confidence": 0.5, "status": "pending", "createdAt": now(),
                }))
                .await
                .unwrap();
        }
        runtime.control(json!({ "action": "select", "meetingID": "m" })).await.unwrap();
        let view = runtime.control(json!({ "action": "approve", "proposalID": "accept" })).await.unwrap();
        let statuses = |view: &Value| view["proposals"].as_array().unwrap().iter().map(|item| item["status"].clone()).collect::<Vec<_>>();
        assert_eq!(statuses(&view), vec![json!("manual"), json!("pending")]);
        let view = runtime.control(json!({ "action": "reject", "proposalID": "decline" })).await.unwrap();
        assert_eq!(statuses(&view), vec![json!("manual"), json!("rejected")]);
        let decisions = database
            .approvals("m")
            .unwrap()
            .iter()
            .map(|approval| (approval["decision"].clone(), approval["targetID"].clone()))
            .collect::<Vec<_>>();
        assert_eq!(decisions, vec![(json!("approve"), json!("accept")), (json!("reject"), json!("decline"))]);
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn native_capture_streams_non_retained_pcm_stops_cleanly_and_preserves_ready_state_on_error()
{
    use ycoding_core::meeting::capture::{TapSource, native_capture_supported};

    struct MockTap {
        rate: u32,
        samples: Vec<f32>,
        dropped_flag: Arc<AtomicBool>,
    }

    impl TapSource for MockTap {
        fn sample_rate(&self) -> u32 {
            self.rate
        }

        fn drain(&mut self, out: &mut [f32]) -> usize {
            let count = out.len().min(self.samples.len());
            out[..count].copy_from_slice(&self.samples[..count]);
            self.samples.drain(..count);
            count
        }

        fn dropped(&self) -> u64 {
            0
        }
    }

    impl Drop for MockTap {
        fn drop(&mut self) {
            self.dropped_flag.store(true, Ordering::SeqCst);
        }
    }

    bounded(async {
        assert_eq!(native_capture_supported(), cfg!(target_os = "macos"));
        let fixture = fixture(script(|call| async move {
            Ok(said(
                call.chunk.start_ms,
                call.chunk.start_ms + 900.0,
                "Native tap speech",
            ))
        }))
        .await;
        let runtime = &fixture.runtime;
        let opened = Arc::new(AtomicBool::new(false));
        let opened_check = opened.clone();
        let error = runtime
            .start_native_capture_with("native-1", move || {
                opened_check.store(true, Ordering::SeqCst);
                Err::<MockTap, _>("should not open before arming".into())
            })
            .await
            .unwrap_err();
        assert_eq!(error.0, "Arm a ready meeting in YCoding before capture");
        assert!(!opened.load(Ordering::SeqCst));

        let view = runtime.control(json!({ "action": "start" })).await.unwrap();
        let id = view["meeting"]["id"].as_str().unwrap().to_owned();
        let error = runtime
            .start_native_capture_with("native-1", || {
                Err::<MockTap, _>("CoreAudio permission denied".into())
            })
            .await
            .unwrap_err();
        assert_eq!(error.0, "CoreAudio permission denied");
        assert_eq!(meeting(&fixture, &id)["status"], "ready");

        let dropped = Arc::new(AtomicBool::new(false));
        let tap = MockTap {
            rate: 16_000,
            samples: vec![0.25; 16_000],
            dropped_flag: dropped.clone(),
        };
        let started = runtime
            .start_native_capture_with("native-1", move || Ok(tap))
            .await
            .unwrap();
        assert_eq!(started["accepted"], true);
        assert_eq!(started["native"], true);
        assert_eq!(
            runtime.status(Some(&id)).unwrap()["audio"]["sources"]["remote"],
            "capturing"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while segments(&fixture, &id).is_empty() && Instant::now() < deadline {
            ycoding_core::exec::sleep(Duration::from_millis(25)).await;
        }
        assert!(!segments(&fixture, &id).is_empty());

        runtime
            .control(json!({ "action": "stop", "meetingID": id }))
            .await
            .unwrap();
        assert!(dropped.load(Ordering::SeqCst));
        let stored = segments(&fixture, &id);
        assert_eq!(stored[0]["rawText"], "Native tap speech");
        assert_eq!(stored[0]["state"], "final");
        for entry in std::fs::read_dir(&fixture.directory).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                !name.ends_with(".wav") && !name.ends_with(".pcm") && !name.ends_with(".raw"),
                "unexpected retained audio file {name}"
            );
        }
        runtime.close().await.unwrap();
    })
    .await;
}

struct ScriptedTap {
    samples: Vec<f32>,
    endless: bool,
    idle_next: bool,
    released: Arc<AtomicBool>,
}

impl ScriptedTap {
    fn finite(samples: usize, released: Arc<AtomicBool>) -> Self {
        Self {
            samples: vec![0.0; samples],
            endless: false,
            idle_next: false,
            released,
        }
    }

    fn endless(released: Arc<AtomicBool>) -> Self {
        Self {
            samples: Vec::new(),
            endless: true,
            idle_next: false,
            released,
        }
    }
}

impl ycoding_core::meeting::capture::TapSource for ScriptedTap {
    fn sample_rate(&self) -> u32 {
        16_000
    }

    fn drain(&mut self, out: &mut [f32]) -> usize {
        if self.endless {
            self.idle_next = !self.idle_next;
            let count = if self.idle_next {
                out.len().min(800)
            } else {
                0
            };
            out[..count].fill(0.0);
            return count;
        }
        let count = out.len().min(self.samples.len());
        out[..count].copy_from_slice(&self.samples[..count]);
        self.samples.drain(..count);
        count
    }

    fn dropped(&self) -> u64 {
        0
    }
}

impl Drop for ScriptedTap {
    fn drop(&mut self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

fn start_native(capture_id: &str) -> CaptureMessage {
    CaptureMessage::StartNative {
        capture_id: capture_id.into(),
    }
}

#[compio::test]
async fn native_start_message_reports_typed_failures_and_opens_no_tap_until_armed() {
    bounded(async {
        let fixture = fixture(silent()).await;
        let runtime = &fixture.runtime;
        let opened = Arc::new(AtomicBool::new(false));
        let probe = opened.clone();
        let refused = runtime
            .capture_with(start_native("native-1"), move || {
                probe.store(true, Ordering::SeqCst);
                Err::<ScriptedTap, _>("unreachable".into())
            })
            .await
            .unwrap();
        assert_eq!(refused["accepted"], false);
        assert_eq!(refused["native"], true);
        assert_eq!(refused["reason"], "native_failed");
        assert_eq!(
            refused["message"],
            "Arm a ready meeting in YCoding before capture"
        );
        assert!(!opened.load(Ordering::SeqCst));

        let view = runtime.control(json!({ "action": "start" })).await.unwrap();
        let id = view["meeting"]["id"].as_str().unwrap().to_owned();
        for (failure, reason) in [
            (
                "System audio capture could not start (OSStatus 1). Allow System Audio Recording for YCoding in System Settings.",
                "native_permission_denied",
            ),
            (
                "Native system audio capture requires macOS 14.2 or newer; use the live Meeting page for tab audio capture.",
                "native_unsupported",
            ),
            ("Unable to create CoreAudio tap aggregate device (OSStatus 7)", "native_failed"),
        ] {
            let result = runtime
                .capture_with(start_native("native-1"), move || {
                    Err::<ScriptedTap, _>(failure.into())
                })
                .await
                .unwrap();
            assert_eq!(result["accepted"], false);
            assert_eq!(result["reason"], reason);
            assert_eq!(result["message"], failure);
            assert_eq!(meeting(&fixture, &id)["status"], "ready");
        }
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn native_start_message_records_through_the_capture_route_and_stop_releases_the_tap() {
    bounded(async {
        let fixture = fixture(silent()).await;
        let runtime = &fixture.runtime;
        let view = runtime.control(json!({ "action": "start" })).await.unwrap();
        let id = view["meeting"]["id"].as_str().unwrap().to_owned();
        let released = Arc::new(AtomicBool::new(false));
        let tap = ScriptedTap::finite(1_600, released.clone());
        let started = runtime
            .capture_with(start_native("native-1"), move || Ok(tap))
            .await
            .unwrap();
        assert_eq!(started["accepted"], true);
        assert_eq!(started["native"], true);
        assert_eq!(meeting(&fixture, &id)["status"], "recording");
        assert_eq!(
            runtime
                .capture(CaptureMessage::Heartbeat {
                    capture_id: "native-1".into()
                })
                .await
                .unwrap(),
            json!({ "accepted": true })
        );
        assert_eq!(
            runtime
                .capture(CaptureMessage::Stop {
                    capture_id: "native-1".into(),
                    reason: "user".into()
                })
                .await
                .unwrap(),
            json!({ "stop": true })
        );
        assert!(released.load(Ordering::SeqCst));
        assert_eq!(meeting(&fixture, &id)["status"], "stopped");
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn native_audio_alone_never_keeps_a_capture_alive_after_the_page_stops_its_heartbeat() {
    bounded(async {
        let fixture = open_timed(
            directory(),
            silent(),
            base(),
            None,
            Duration::from_millis(300),
        )
        .await;
        let runtime = &fixture.runtime;
        let view = runtime.control(json!({ "action": "start" })).await.unwrap();
        let id = view["meeting"]["id"].as_str().unwrap().to_owned();
        let released = Arc::new(AtomicBool::new(false));
        let tap = ScriptedTap::endless(released.clone());
        runtime
            .capture_with(start_native("native-1"), move || Ok(tap))
            .await
            .unwrap();
        ycoding_core::exec::sleep(Duration::from_millis(900)).await;
        runtime.expire_capture(Instant::now()).await.unwrap();
        assert_eq!(meeting(&fixture, &id)["status"], "interrupted");
        assert!(released.load(Ordering::SeqCst));
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn status_reports_whether_native_system_audio_is_supported_on_this_platform() {
    let fixture = fixture(silent()).await;
    assert_eq!(
        fixture.runtime.status(None).unwrap()["audio"]["native"],
        cfg!(target_os = "macos")
    );
    fixture.runtime.close().await.unwrap();
}

async fn armed(runtime: &Arc<MeetingRuntime>) -> String {
    let view = runtime.control(json!({ "action": "start" })).await.unwrap();
    view["meeting"]["id"].as_str().unwrap().to_owned()
}

fn phase(runtime: &Arc<MeetingRuntime>) -> Option<(String, Phase)> {
    runtime
        .capture_meeting(None)
        .unwrap()
        .map(|meeting| (meeting.meeting_id, meeting.phase))
}

async fn ended(runtime: &Arc<MeetingRuntime>, reason: &str) {
    assert_eq!(
        runtime
            .capture(CaptureMessage::Stop {
                capture_id: "capture".into(),
                reason: reason.into()
            })
            .await
            .unwrap(),
        json!({ "stop": true })
    );
}

async fn spoken(fixture: &Fixture, sequence: u64) {
    assert_eq!(
        fixture
            .runtime
            .capture(audio(sequence, sequence as f64 * 1000.0))
            .await
            .unwrap(),
        json!({ "accepted": true, "duplicate": false })
    );
    fixture.runtime.settled().await;
}

fn talking() -> Script {
    script(|call| async move {
        Ok(said(
            call.chunk.start_ms,
            call.chunk.start_ms + 400.0,
            "Speech",
        ))
    })
}

#[compio::test]
async fn running_capture_meeting_is_none_until_one_is_started_and_gone_after_user_stop() {
    bounded(async {
        let fixture = fixture(talking()).await;
        let runtime = &fixture.runtime;
        assert_eq!(phase(runtime), None);
        let id = armed(runtime).await;
        assert_eq!(phase(runtime), Some((id.clone(), Phase::Ready)));
        runtime.capture(start()).await.unwrap();
        assert_eq!(phase(runtime), Some((id.clone(), Phase::Listening)));
        ended(runtime, "user").await;
        assert_eq!(phase(runtime), None);
        assert_eq!(
            runtime.capture_meeting(Some(&id)).unwrap().unwrap().phase,
            Phase::Left
        );
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn stop_sharing_keeps_the_meeting_and_retry_continues_it_with_its_transcript() {
    bounded(async {
        let fixture = fixture(talking()).await;
        let runtime = &fixture.runtime;
        let id = armed(runtime).await;
        let evidence = || {
            runtime
                .capture_meeting(Some(&id))
                .unwrap()
                .unwrap()
                .capture_state
                .map(|state| state.as_str())
        };
        assert_eq!(evidence(), None);
        runtime.capture(start()).await.unwrap();
        assert_eq!(evidence(), Some("silent"));
        spoken(&fixture, 0).await;
        assert_eq!(evidence(), Some("flowing"));
        ended(runtime, "track_ended").await;
        assert_eq!(evidence(), Some("lost"));
        assert_eq!(phase(runtime), Some((id.clone(), Phase::Reconnecting)));
        assert!(!segments(&fixture, &id).is_empty());
        ended(runtime, "delivery_unknown").await;
        assert_eq!(phase(runtime), Some((id.clone(), Phase::Reconnecting)));

        let before = segments(&fixture, &id);
        let session = meeting(&fixture, &id)["sessionID"].clone();
        fixture
            .database
            .rename_meeting(&id, "Renamed while offline")
            .await
            .unwrap();
        runtime.retry_capture(&id).await.unwrap();
        runtime.retry_capture(&id).await.unwrap();
        let rearmed = runtime.capture_meeting(None).unwrap().unwrap();
        assert_eq!(rearmed.title, "Renamed while offline");
        assert_eq!(meeting(&fixture, &id)["sessionID"], session);
        assert_eq!(segments(&fixture, &id), before);
        assert_eq!(phase(runtime), Some((id.clone(), Phase::Ready)));
        assert_eq!(
            runtime.capture(start()).await.unwrap(),
            json!({ "accepted": true })
        );
        assert_eq!(phase(runtime), Some((id.clone(), Phase::Listening)));
        assert_eq!(
            evidence(),
            Some("silent"),
            "previous transcript is not live audio"
        );
        assert_eq!(
            runtime.capture(audio(0, 2000.0)).await.unwrap(),
            json!({ "accepted": true, "duplicate": false })
        );
        runtime.settled().await;
        ended(runtime, "user").await;
        assert_eq!(phase(runtime), None);
        let after = segments(&fixture, &id);
        assert!(after.starts_with(&before));
        assert!(after.len() > before.len());
        assert!(after.iter().all(|segment| segment["state"] == "final"));
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn paused_capture_meeting_transcribes_nothing_until_resumed() {
    bounded(async {
        let fixture = fixture(talking()).await;
        let runtime = &fixture.runtime;
        let id = armed(runtime).await;
        runtime.capture(start()).await.unwrap();
        let before = runtime.capture_meeting(None).unwrap().unwrap().revision;
        let paused = runtime.pause_capture(&id, true).await.unwrap();
        assert!(paused.paused);
        assert_eq!(paused.phase, Phase::Listening);
        assert_eq!(paused.capture_state.unwrap().as_str(), "paused");
        assert!(paused.revision >= before);
        spoken(&fixture, 0).await;
        spoken(&fixture, 1).await;
        assert!(segments(&fixture, &id).is_empty());

        assert!(!runtime.pause_capture(&id, false).await.unwrap().paused);
        spoken(&fixture, 2).await;
        ended(runtime, "user").await;
        runtime.settled().await;
        let heard = segments(&fixture, &id);
        assert!(!heard.is_empty());
        assert!(
            heard
                .iter()
                .all(|segment| segment["startMs"].as_f64().unwrap() >= 2000.0)
        );
        assert!(meeting(&fixture, &id)["error"].is_null());
        assert!(runtime.pause_capture(&id, true).await.is_err());
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn capture_meeting_interrupted_by_a_restart_stays_running_and_can_be_stopped() {
    bounded(async {
        for recording in [false, true] {
            let first = fixture(silent()).await;
            let id = if recording {
                arm(&first.runtime).await
            } else {
                armed(&first.runtime).await
            };
            first.runtime.close().await.unwrap();
            let directory = {
                let mut first = first;
                std::mem::take(&mut first.directory)
            };
            std::fs::create_dir_all(&directory).unwrap();

            let restarted = open(directory, silent(), base()).await;
            let runtime = &restarted.runtime;
            assert_eq!(phase(runtime), Some((id.clone(), Phase::Reconnecting)));
            assert!(runtime.pause_capture(&id, true).await.is_err());
            runtime.retry_capture(&id).await.unwrap();
            assert_eq!(phase(runtime), Some((id.clone(), Phase::Ready)));
            runtime.capture(start()).await.unwrap();
            assert_eq!(phase(runtime), Some((id.clone(), Phase::Listening)));
            runtime
                .control(json!({ "action": "stop", "meetingID": id }))
                .await
                .unwrap();
            assert_eq!(phase(runtime), None);
            runtime.close().await.unwrap();
        }
    })
    .await;
}

#[compio::test]
async fn only_the_newest_capture_meeting_runs_and_deleting_it_revives_none() {
    bounded(async {
        let fixture = fixture(silent()).await;
        let runtime = &fixture.runtime;
        let older = armed(runtime).await;
        ycoding_core::exec::sleep(Duration::from_millis(5)).await;
        let newest = armed(runtime).await;
        assert!(runtime.retry_capture(&older).await.is_err());
        assert_eq!(phase(runtime), Some((newest.clone(), Phase::Ready)));
        runtime
            .control(json!({ "action": "delete", "meetingID": newest, "confirmed": true }))
            .await
            .unwrap();
        assert_eq!(phase(runtime), None);
        runtime.close().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn linkless_capture_binds_host_consent_and_live_evidence_to_one_room_and_source() {
    use ycoding_core::meeting::participant::{
        CaptureChoice, CaptureSource, Control, Coordinator, Join, Overrides, Start,
    };
    use ycoding_core::resources::credential;
    use ycoding_core::ycoding_schema::{meeting::Mode, session};
    use ycoding_core::ycoding_store::{Catalog, Metadata, Options, Store, resources};
    bounded(async {
        let fixture = fixture(script(|call| async move {
            Ok(said(
                call.chunk.start_ms,
                call.chunk.start_ms + 800.0,
                "Host speech",
            ))
        }))
        .await;
        let runtime = &fixture.runtime;
        let keys = Store::disposable(
            Options::core(),
            Catalog::new(1, resources::TABLES),
            Metadata::new([3; 16], 1),
        )
        .unwrap();
        let owner = Coordinator::new(
            runtime.clone(),
            fixture.directory.clone(),
            credential::Service::new(keys.client()),
        )
        .await;
        let choice = CaptureChoice {
            source: CaptureSource::MeetTab,
            include_mic: false,
        };
        let private = session::Id::new("ses_host_private").unwrap();
        let request = || Start {
            request_id: "blank-link".into(),
            title: "Planning".into(),
            session_id: private.clone(),
            engineering_model: None,
            live: Overrides::default(),
            capture: Some(choice),
        };
        let room = owner
            .start(request(), async { Ok(private.clone()) })
            .await
            .unwrap();
        let id = &room.meeting_id;
        let read = || owner.snapshot(Some(id)).unwrap().unwrap();
        let status = || read().capture_state.unwrap().as_str();
        let offer = || {
            runtime.host_offer().unwrap()["captureID"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let confirm = |capture_id: &str, microphone| CaptureMessage::Confirm {
            capture_id: capture_id.into(),
            source: CaptureSource::MeetTab,
            microphone,
        };
        let frame = |nonce: &str, sequence: u64, level: f32| CaptureMessage::Audio {
            capture_id: nonce.into(),
            source: AudioSource::Remote,
            sequence,
            start_ms: sequence as f64 * 1000.0,
            sample_rate: 16000,
            samples: vec![level; 16000],
        };
        assert_eq!(room.phase, Phase::Ready);
        assert_eq!(room.source, Some(choice.source));
        assert_eq!(room.include_mic, Some(false));
        assert_eq!(status(), "pending");
        let first = offer();
        let mut shown = 0;
        for _ in 0..2 {
            runtime
                .present_capture(id, "blank-link", async |key| {
                    assert_eq!(key.len(), 64);
                    shown += 1;
                    true
                })
                .await;
        }
        assert_eq!(shown, 1);
        let repeated = owner
            .start(request(), async { panic!("duplicate Session") })
            .await
            .unwrap();
        assert_eq!(repeated.meeting_id, *id);
        assert_eq!(offer(), first);
        assert_eq!(fixture.initializations.load(Ordering::SeqCst), 0);
        assert_eq!(meeting(&fixture, id)["sessionID"], "analysis-session");
        assert_eq!(
            meeting(&fixture, id)["engineeringSessionID"],
            "ses_host_private"
        );
        assert!(!runtime.status(None).unwrap().to_string().contains(&first));
        assert!(runtime.capture(start()).await.is_err());
        assert_eq!(
            runtime.capture(confirm(&first, true)).await.unwrap()["stop"],
            true
        );
        assert_eq!(
            runtime.capture(frame(&first, 0, 0.5)).await.unwrap()["stop"],
            true
        );
        assert_eq!(status(), "pending");
        runtime
            .capture(CaptureMessage::Decline {
                capture_id: first.clone(),
                unavailable: false,
            })
            .await
            .unwrap();
        assert_eq!(status(), "denied");
        assert_eq!(read().phase, Phase::Ready);
        assert!(runtime.host_offer().is_none());
        assert_eq!(
            runtime.capture(confirm(&first, false)).await.unwrap()["stop"],
            true
        );
        owner.control(id, "retry", Control::Retry).await.unwrap();
        let second = offer();
        assert_ne!(second, first);
        owner.control(id, "retry", Control::Retry).await.unwrap();
        assert_eq!(offer(), second);
        runtime
            .capture(CaptureMessage::Decline {
                capture_id: second.clone(),
                unavailable: true,
            })
            .await
            .unwrap();
        assert_eq!(status(), "unavailable");
        owner
            .control(id, "no-browser", Control::Retry)
            .await
            .unwrap();
        let no_browser = offer();
        runtime
            .present_capture(id, "no-browser", async |_| false)
            .await;
        assert_eq!(status(), "unavailable");
        assert_eq!(
            runtime.capture(confirm(&no_browser, false)).await.unwrap()["stop"],
            true
        );
        owner.control(id, "another", Control::Retry).await.unwrap();
        let live = offer();
        assert_eq!(
            runtime.capture(confirm(&live, false)).await.unwrap()["accepted"],
            true
        );
        assert_eq!(read().phase, Phase::Listening);
        assert_eq!(status(), "silent");
        assert!(runtime.control(json!({"action":"start"})).await.is_err());
        assert!(runtime.host_offer().is_none());
        assert_eq!(
            runtime.capture(frame(&live, 0, 0.0)).await.unwrap()["accepted"],
            true
        );
        assert_eq!(status(), "silent");
        assert_eq!(
            runtime.capture(frame(&live, 1, 0.2)).await.unwrap()["accepted"],
            true
        );
        assert_eq!(status(), "flowing");
        ycoding_core::exec::sleep(Duration::from_millis(2050)).await;
        assert_eq!(
            runtime.capture(frame(&live, 1, 0.2)).await.unwrap()["duplicate"],
            true
        );
        assert_eq!(
            runtime
                .capture(CaptureMessage::Heartbeat {
                    capture_id: live.clone()
                })
                .await
                .unwrap()["accepted"],
            true
        );
        assert_eq!(
            status(),
            "silent",
            "neither a replay nor a heartbeat establishes fresh audio"
        );
        let joined = owner
            .join(
                id,
                "active-join",
                Join {
                    meet: "abc-defg-hij".into(),
                    mode: Mode::Listen,
                    speaking_enabled: false,
                    source: None,
                    include_mic: None,
                },
            )
            .await;
        assert!(matches!(
            joined,
            Err(ycoding_core::meeting::participant::Error::Conflict(_))
        ));
        owner.control(id, "pause", Control::Pause).await.unwrap();
        assert_eq!(status(), "paused");
        runtime.capture(frame(&live, 2, 0.2)).await.unwrap();
        assert_eq!(status(), "paused");
        owner.control(id, "resume", Control::Resume).await.unwrap();
        assert_eq!(status(), "silent");
        runtime.capture(frame(&live, 3, 0.2)).await.unwrap();
        assert_eq!(status(), "flowing");
        let changed = CaptureChoice {
            include_mic: true,
            ..choice
        };
        let switched = owner
            .control(id, "switch", Control::Capture(changed))
            .await
            .unwrap();
        assert_eq!(switched.session_id, private);
        assert_eq!(switched.include_mic, Some(true));
        assert_eq!(status(), "pending");
        let next = offer();
        assert_ne!(next, live);
        for stale in [
            frame(&live, 4, 0.5),
            confirm(&live, false),
            CaptureMessage::Stop {
                capture_id: live.clone(),
                reason: "user".into(),
            },
        ] {
            assert_eq!(runtime.capture(stale).await.unwrap()["stop"], true);
        }
        assert_eq!(offer(), next);
        assert_eq!(
            runtime.capture(confirm(&next, true)).await.unwrap()["accepted"],
            true
        );
        assert_eq!(status(), "silent");
        runtime
            .capture(CaptureMessage::Audio {
                capture_id: next.clone(),
                source: AudioSource::Microphone,
                sequence: 0,
                start_ms: 0.0,
                sample_rate: 16000,
                samples: vec![0.5; 800],
            })
            .await
            .unwrap();
        assert_eq!(
            status(),
            "silent",
            "microphone alone cannot prove audio from the chosen source"
        );
        runtime.capture(frame(&next, 0, 0.2)).await.unwrap();
        assert_eq!(status(), "flowing");
        let page_deadline = Instant::now() + HEARTBEAT_TIMEOUT;
        owner
            .control(id, "remote-pause", Control::Pause)
            .await
            .unwrap();
        owner
            .control(id, "remote-resume", Control::Resume)
            .await
            .unwrap();
        runtime.expire_capture(page_deadline).await.unwrap();
        assert_eq!(
            status(),
            "lost",
            "a client control cannot extend host consent"
        );
        assert_eq!(read().phase, Phase::Reconnecting);
        for action in ["stop", "retry", "delete"] {
            assert!(
                runtime
                    .control(json!({"action":action, "meetingID":id}))
                    .await
                    .is_err()
            );
        }
        assert_eq!(status(), "lost");
        assert_eq!(
            runtime.capture(confirm(&next, true)).await.unwrap()["stop"],
            true
        );
        let fresh = owner.control(id, "recover", Control::Retry).await.unwrap();
        assert_eq!(fresh.meeting_id, *id);
        assert_eq!(fresh.source, Some(choice.source));
        assert_eq!(fresh.include_mic, Some(true));
        let recovered = offer();
        assert_ne!(recovered, next);
        let native = CaptureChoice {
            source: CaptureSource::SystemAudio,
            include_mic: true,
        };
        owner
            .control(id, "native", Control::Capture(native))
            .await
            .unwrap();
        assert_eq!(
            runtime.capture(confirm(&recovered, true)).await.unwrap()["stop"],
            true
        );
        if cfg!(target_os = "macos") {
            let declined = offer();
            let answer = |capture_id: String| CaptureMessage::Confirm {
                capture_id,
                source: CaptureSource::SystemAudio,
                microphone: true,
            };
            let denied = runtime
                .capture_with(answer(declined.clone()), || {
                    Err::<ScriptedTap, _>("System audio capture could not start: denied".into())
                })
                .await
                .unwrap();
            assert_eq!(denied["reason"], "native_permission_denied");
            assert_eq!(status(), "denied");
            owner
                .control(id, "native-retry", Control::Retry)
                .await
                .unwrap();
            let accepted = offer();
            assert_ne!(accepted, declined);
            let released = Arc::new(AtomicBool::new(false));
            let tap = ScriptedTap::finite(800, released.clone());
            assert_eq!(
                runtime
                    .capture_with(answer(accepted.clone()), move || Ok(tap))
                    .await
                    .unwrap()["accepted"],
                true
            );
            assert_eq!(status(), "silent");
            assert!(runtime.capture(frame(&accepted, 0, 0.8)).await.is_err());
            assert_eq!(status(), "silent");
            owner
                .control(id, "back-to-tab", Control::Capture(choice))
                .await
                .unwrap();
            assert!(released.load(Ordering::SeqCst));
        } else {
            assert_eq!(status(), "unavailable");
            owner
                .control(id, "back-to-tab", Control::Capture(choice))
                .await
                .unwrap();
        }
        let last = offer();
        assert_ne!(last, next);
        assert_eq!(status(), "pending");
        let stopped = owner.control(id, "leave", Control::Leave).await.unwrap();
        assert_eq!(stopped.phase, Phase::Left);
        assert_eq!(stopped.capture_state, None);
        assert!(runtime.host_offer().is_none());
        assert_eq!(
            runtime.capture(confirm(&last, true)).await.unwrap()["stop"],
            true
        );
        assert_eq!(meeting(&fixture, id)["status"], "stopped");
        assert_eq!(meeting(&fixture, id)["sessionID"], "analysis-session");
        assert!(!owner.evidence(id).await.unwrap().segments.is_empty());
        assert_eq!(fixture.database.list_meetings("", 10).unwrap().len(), 1);
        owner.shutdown().await.unwrap();
        runtime.close().await.unwrap();
        drop(owner);
        keys.shutdown().unwrap();
    })
    .await;
}

#[compio::test]
async fn imported_provisionals_cannot_be_promoted_on_recovery_or_change_another_meeting() {
    let fixture = fixture(silent()).await;
    let db = &fixture.database;
    for id in ["left", "right"] {
        db.create_meeting(id, "Demo", "session").await.unwrap();
    }
    let mut slide = final_segment("left", "slide", 1, "data_date: optional", "final");
    slide["source"] = json!("ocr");
    slide["track"] = json!("screen");
    slide["evidenceID"] = json!("ev_slide");
    slide["evidenceRevision"] = json!(3);
    db.put_segment(&slide)
        .await
        .expect("timestamped screen observation");
    let mut partial = final_segment("left", "partial", 2, "maybe", "temporary");
    partial["evidenceID"] = json!("ev_partial");
    partial["evidenceRevision"] = json!(2);
    db.put_segment(&partial).await.unwrap();
    assert!(fixture.runtime.control(json!({"action":"correct","meetingID":"right","segmentID":"slide","text":"required"})).await.is_err());
    fixture
        .runtime
        .control(json!({"action":"stop","meetingID":"left"}))
        .await
        .unwrap();
    assert_eq!(db.segments("left", -1, 10).unwrap(), vec![slide, partial]);
    fixture
        .runtime
        .control(json!({"action":"delete","meetingID":"left","confirmed":true}))
        .await
        .unwrap();
    assert!(db.segments("left", -1, 10).unwrap().is_empty());
    assert!(db.get_meeting("right").unwrap().is_some());
    fixture.runtime.close().await.unwrap();
}
