use super::BoxFuture;
use super::runtime::MeetingRuntime;
use super::store::{from_store, to_store};
use crate::tools::registry::{
    DynamicTool, Failure, Options, Registration, RegistrationError, Registry, Tool,
};
use serde_json::{Value, json};
use std::sync::Arc;
use ycoding_ai::llm::ToolOutput;
use ycoding_schema::JsonValue;
use ycoding_schema::llm::{ToolContent, ToolTextContent};

pub const NAME: &str = "meeting";
const DESCRIPTION: &str = "Bootstrap and control a local meeting session for live Chrome tab capture and transcription. Use when the user shares a meeting URL or asks to join, start, check, or stop a meeting. On start, returns viewUrl (the local capture page) and meet; open the meet URL and viewUrl in Chrome using interaction so tab audio can be shared.";

#[derive(Clone)]
pub struct StartedMeeting {
    pub runtime: Arc<MeetingRuntime>,
    pub view_url: String,
}

pub type MeetingStarter =
    Arc<dyn Fn() -> BoxFuture<'static, Result<StartedMeeting, String>> + Send + Sync>;

pub fn register(
    registry: &Registry,
    starter: MeetingStarter,
) -> Result<Registration, RegistrationError> {
    registry.register(vec![(NAME.into(), tool_with(starter))], Options::direct())
}

pub fn tool_with(starter: MeetingStarter) -> Arc<dyn Tool> {
    Arc::new(DynamicTool::new(
        DESCRIPTION,
        input_schema(),
        None,
        None,
        move |input, _| {
            let starter = starter.clone();
            Box::pin(async move {
                let output = run_action(input, starter).await.map_err(Failure::message)?;
                let text = output.to_string();
                Ok(ToolOutput {
                    structured: to_store(&output).map_err(|error| Failure::message(error.0))?,
                    content: vec![ToolContent::Text(ToolTextContent { text: text.into() })],
                })
            })
        },
    ))
}

fn input_schema() -> JsonValue {
    to_store(&json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["start", "status", "stop"] },
            "meet": { "type": "string", "maxLength": 512 },
            "title": { "type": "string", "maxLength": 200 },
            "meetingID": { "type": "string", "maxLength": 200 },
        },
        "required": ["action"],
        "additionalProperties": false,
    }))
    .unwrap_or(JsonValue::Null)
}

async fn run_action(input: JsonValue, starter: MeetingStarter) -> Result<Value, String> {
    let input = from_store(&input).map_err(|error| error.0)?;
    let map = input
        .as_object()
        .ok_or("Invalid tool input: expected an object")?;
    if map
        .keys()
        .any(|key| !["action", "meet", "title", "meetingID"].contains(&key.as_str()))
    {
        return Err("Invalid tool input: unexpected field".into());
    }
    let text = |key: &str, max: usize| -> Result<Option<String>, String> {
        match map.get(key) {
            None => Ok(None),
            Some(Value::String(text))
                if !text.trim().is_empty() && text.encode_utf16().count() <= max =>
            {
                Ok(Some(text.trim().to_owned()))
            }
            Some(_) => Err(format!("Invalid tool input: {key}")),
        }
    };
    let action = text("action", 32)?.ok_or("Invalid tool input: action is required")?;
    if !matches!(action.as_str(), "start" | "status" | "stop") {
        return Err("Invalid tool input: action must be start, status, or stop".into());
    }
    let meet = text("meet", 512)?;
    let title = text("title", 200)?;
    let meeting_id = text("meetingID", 200)?;
    let meet = match meet {
        Some(meet) if action == "start" => Some(
            super::bridge::parse_meet(&meet)
                .flatten()
                .map(|code| format!("https://meet.google.com/{code}"))
                .ok_or(
                    "Invalid Google Meet link: use a meet.google.com link or a code like abc-defg-hij",
                )?,
        ),
        other => other,
    };

    let started = starter().await?;
    let mut output = match action.as_str() {
        "start" => {
            let mut payload = json!({ "action": "start" });
            if let Some(title) = title {
                payload["title"] = json!(title);
            }
            if let Some(meet_url) = &meet {
                payload["meet"] = json!(meet_url);
            }
            let mut view = started
                .runtime
                .control(payload)
                .await
                .map_err(|error| error.0)?;
            if let Some(meet_url) = meet
                && let Some(obj) = view.as_object_mut()
            {
                obj.insert("meet".into(), json!(meet_url));
            }
            view
        }
        "status" => {
            let mut payload = json!({ "action": "status" });
            if let Some(id) = meeting_id {
                payload["meetingID"] = json!(id);
            }
            started
                .runtime
                .control(payload)
                .await
                .map_err(|error| error.0)?
        }
        "stop" => {
            let mut payload = json!({ "action": "stop" });
            if let Some(id) = meeting_id {
                payload["meetingID"] = json!(id);
            }
            started
                .runtime
                .control(payload)
                .await
                .map_err(|error| error.0)?
        }
        _ => unreachable!("action validated before starting meeting runtime"),
    };
    if output["meeting"]["engineeringSessionID"].is_string() {
        return Err("Manage this private meeting in the Meeting controls".into());
    }
    if let Some(obj) = output.as_object_mut() {
        obj.insert("viewUrl".into(), json!(started.view_url));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting::config::{MeetingConfig, TranscriptionConfig};
    use crate::meeting::pcm::AudioChunk;
    use crate::meeting::runtime::{HEARTBEAT_TIMEOUT, ProviderFactory, RuntimeOptions};
    use crate::meeting::store::MeetingDatabase;
    use crate::meeting::transcription::{
        Health, TranscribeContext, Transcript, TranscriptionError, TranscriptionProvider,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeProvider;

    impl TranscriptionProvider for FakeProvider {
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
            _: &'a AudioChunk,
            _: TranscribeContext,
        ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
            Box::pin(async { Ok(Vec::new()) })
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

    async fn make_runtime(label: &str) -> (std::path::PathBuf, Arc<MeetingRuntime>) {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-meeting-tool-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let database = MeetingDatabase::open(&dir.join("meetings.redb")).unwrap();
        let config = MeetingConfig::parse(&json!({
            "transcription": {
                "chunkSeconds": 1,
                "overlapSeconds": 0
            }
        }))
        .unwrap();
        let provider_factory: ProviderFactory =
            Arc::new(|_| Ok(Arc::new(FakeProvider) as Arc<dyn TranscriptionProvider>));
        let runtime = MeetingRuntime::new(RuntimeOptions {
            directory: dir.clone(),
            database,
            config,
            create_session: Arc::new(|_, _| Box::pin(async { Ok("analysis-session".to_owned()) })),
            provider_factory: Some(provider_factory),
            heartbeat_timeout: HEARTBEAT_TIMEOUT,
            generate: None,
            mcp: None,
        })
        .await
        .unwrap();
        (dir, runtime)
    }

    #[compio::test]
    async fn status_never_returns_a_page_or_controls_for_a_private_new_meeting() {
        use crate::meeting::participant::{
            CaptureChoice, CaptureSource, Coordinator, Overrides, Start,
        };
        use crate::resources::credential;
        use ycoding_schema::session;
        use ycoding_store::{Catalog, Metadata, Options as StoreOptions, Store, resources};
        let (directory, runtime) = make_runtime("private-room").await;
        let store = Store::disposable(
            StoreOptions::core(),
            Catalog::new(1, resources::TABLES),
            Metadata::new([8; 16], 1),
        )
        .unwrap();
        let owner = Coordinator::new(
            runtime.clone(),
            directory,
            credential::Service::new(store.client()),
        )
        .await;
        let private = session::Id::new("ses_private_meeting").unwrap();
        let room = owner
            .start(
                Start {
                    request_id: "private".into(),
                    session_id: private.clone(),
                    title: "Private".into(),
                    engineering_model: None,
                    live: Overrides::default(),
                    capture: Some(CaptureChoice {
                        source: CaptureSource::MeetTab,
                        include_mic: false,
                    }),
                },
                async { Ok(private) },
            )
            .await
            .unwrap();
        let starter: MeetingStarter = Arc::new({
            let runtime = runtime.clone();
            move || {
                let runtime = runtime.clone();
                Box::pin(async move {
                    Ok(StartedMeeting {
                        runtime,
                        view_url: "ordinary".into(),
                    })
                })
            }
        });
        let offer = runtime.host_offer().unwrap();
        for input in [
            json!({"action":"status"}),
            json!({"action":"status", "meetingID":room.meeting_id}),
            json!({"action":"stop"}),
            json!({"action":"start"}),
        ] {
            assert!(
                run_action(to_store(&input).unwrap(), starter.clone())
                    .await
                    .is_err()
            );
            assert_eq!(runtime.host_offer(), Some(offer.clone()));
        }
        owner.shutdown().await.unwrap();
        runtime.close().await.unwrap();
        drop(owner);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn invalid_inputs_reject_before_starting_meeting_runtime() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let starter: MeetingStarter = Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("should not be called".into()) })
        });
        for bad in [
            json!(null),
            json!({}),
            json!({ "action": "start", "extra": true }),
            json!({ "action": "   " }),
            json!({ "action": "join" }),
            json!({ "action": "start", "meet": 42 }),
            json!({ "action": "start", "title": "x".repeat(201) }),
        ] {
            let input = to_store(&bad).unwrap();
            assert!(
                run_action(input, starter.clone()).await.is_err(),
                "expected error for {bad}"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[compio::test]
    async fn an_invalid_meet_url_is_rejected_before_the_runtime_starts() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let starter: MeetingStarter = Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("should not be called".into()) })
        });
        for meet in [
            "https://example.com/abc-defg-hij",
            "meet.google.com/not-a-code",
            "https://meet.google.com.evil.test/abc-defg-hij",
            "abc",
        ] {
            let error = run_action(
                to_store(&json!({ "action": "start", "meet": meet })).unwrap(),
                starter.clone(),
            )
            .await
            .unwrap_err();
            assert_eq!(
                error,
                "Invalid Google Meet link: use a meet.google.com link or a code like abc-defg-hij"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[compio::test]
    async fn start_status_and_stop_bootstrap_lazily_and_canonicalize_meet_url() {
        let (dir, runtime) = make_runtime("lifecycle").await;
        let view_url = "http://127.0.0.1:43210/view#key=abc".to_owned();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let rt = runtime.clone();
        let url = view_url.clone();
        let starter: MeetingStarter = Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            let started = StartedMeeting {
                runtime: rt.clone(),
                view_url: url.clone(),
            };
            Box::pin(async move { Ok(started) })
        });

        let started = run_action(
            to_store(&json!({
                "action": "start",
                "meet": "abc-defg-hij",
                "title": "Design sync"
            }))
            .unwrap(),
            starter.clone(),
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(started["meet"], "https://meet.google.com/abc-defg-hij");
        assert_eq!(started["viewUrl"], view_url);
        assert_eq!(started["meeting"]["status"], "ready");
        assert_eq!(started["meeting"]["title"], "Design sync");
        assert_eq!(started["meeting"]["meet"]["code"], "abc-defg-hij");
        let id = started["meeting"]["id"].as_str().unwrap().to_owned();

        let status = run_action(
            to_store(&json!({ "action": "status", "meetingID": id })).unwrap(),
            starter.clone(),
        )
        .await
        .unwrap();
        assert_eq!(status["viewUrl"], view_url);
        assert_eq!(status["meeting"]["id"], id);

        let stopped = run_action(
            to_store(&json!({ "action": "stop", "meetingID": id })).unwrap(),
            starter,
        )
        .await
        .unwrap();
        assert_eq!(stopped["viewUrl"], view_url);
        assert_eq!(stopped["meeting"]["status"], "stopped");
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        runtime.close().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[compio::test]
    async fn starter_errors_propagate_without_masking() {
        let starter: MeetingStarter =
            Arc::new(|| Box::pin(async { Err("Meeting service unavailable".into()) }));
        let error = run_action(to_store(&json!({ "action": "start" })).unwrap(), starter)
            .await
            .unwrap_err();
        assert_eq!(error, "Meeting service unavailable");
    }
}
