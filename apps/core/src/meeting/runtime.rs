mod host;
pub mod review;

use super::BoxFuture;
use super::audio::{
    AudioError, AudioInput, AudioProcessor, Options as AudioOptions, reconcile_overlap,
};
use super::bridge::{CaptureMessage, ChatNote, ChatOutcome, parse_meet};
use super::capture::{
    NativeCapture, SystemAudioTap, TapSource, native_capture_supported, native_failure_reason,
};
use super::config::{AnalysisModel, ConfigError, MeetingConfig, TranscriptionConfig};
use super::intelligence::{Generate, Generation, Intelligence, Mcp, Settings};
use super::owner::Update;
use super::participant::CaptureChoice;
use super::pcm::{AudioChunk, AudioSource};
use super::store::{CaptureMeeting, Change, MeetingDatabase, StoreError, now, to_store, uuid};
use super::transcription::{
    TranscribeContext, Transcript, TranscriptionError, TranscriptionProvider, create_provider,
    install_model, list_models, sanitize_error,
};
use crate::exec::TaskHandle;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use ycoding_schema::{JsonValue, meeting::Phase};
use ycoding_store::meeting as records;

pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(15);
const INVALID_COMMAND: &str = "Invalid meeting command or configuration";
const UNAVAILABLE: &str = "Meeting intelligence is not available in this runtime";
const ACTIONS: [&str; 21] = [
    "start",
    "stop",
    "status",
    "summary",
    "plan",
    "transcript",
    "knowledge-review",
    "models",
    "config",
    "select",
    "configure",
    "model-select",
    "model-install",
    "approve",
    "reject",
    "confirm",
    "reject-finding",
    "correct",
    "delete",
    "retry",
    "reconcile",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeError(pub String);

pub(crate) enum NativeAudioOutcome {
    Accepted,
    Backpressure,
    Stopped,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for RuntimeError {}

macro_rules! runtime_error_from {
    ($($error:ty),*) => {$(
        impl From<$error> for RuntimeError {
            fn from(error: $error) -> Self {
                Self(error.to_string())
            }
        }
    )*};
}
runtime_error_from!(StoreError, AudioError, ConfigError, TranscriptionError);

fn fail<T>(message: &str) -> Result<T, RuntimeError> {
    Err(RuntimeError(message.into()))
}

pub type SessionFactory = Arc<
    dyn Fn(Option<String>, AnalysisModel) -> BoxFuture<'static, Result<String, String>>
        + Send
        + Sync,
>;
pub type ProviderFactory = Arc<
    dyn Fn(&TranscriptionConfig) -> Result<Arc<dyn TranscriptionProvider>, TranscriptionError>
        + Send
        + Sync,
>;

pub struct RuntimeOptions {
    pub directory: PathBuf,
    pub database: MeetingDatabase,
    pub config: MeetingConfig,
    pub create_session: SessionFactory,
    pub provider_factory: Option<ProviderFactory>,
    pub heartbeat_timeout: Duration,
    pub generate: Option<Generate>,
    pub mcp: Option<Arc<dyn Mcp>>,
}

#[derive(Clone)]
struct Health {
    model: String,
    provider: String,
    device: String,
    status: &'static str,
    warning: Option<String>,
    error: Option<String>,
}

impl Health {
    fn unloaded(config: &TranscriptionConfig) -> Self {
        Self {
            model: config.model.clone(),
            provider: config.provider.clone(),
            device: config.device.clone(),
            status: "unloaded",
            warning: None,
            error: None,
        }
    }

    fn to_value(&self) -> Value {
        let mut value = json!({
            "model": self.model,
            "provider": self.provider,
            "device": self.device,
            "status": self.status,
        });
        if let Some(warning) = &self.warning {
            value["warning"] = json!(warning);
        }
        if let Some(error) = &self.error {
            value["error"] = json!(error);
        }
        value
    }
}

struct State {
    config: MeetingConfig,
    selected: Option<String>,
    active: Option<String>,
    active_capture_id: Option<String>,
    passive: Option<review::Passive>,
    audible: Option<(Instant, u64)>,
    host: Option<host::HostCapture>,
    audio: Option<AudioProcessor>,
    audio_meeting_id: Option<String>,
    native_capture: Option<NativeCapture>,
    failed_capture: Option<(String, String)>,
    provider: Option<Arc<dyn TranscriptionProvider>>,
    health: Health,
    changing: bool,
    last_heartbeat: Instant,
    microphone: bool,
    pause: Option<(String, bool, u64)>,
    provisional: Option<Value>,
    previous: HashMap<String, Value>,
    shutdown: bool,
    work: Vec<TaskHandle<()>>,
}

pub struct MeetingRuntime {
    directory: PathBuf,
    database: MeetingDatabase,
    create_session: SessionFactory,
    provider_factory: ProviderFactory,
    intelligence: Arc<Intelligence>,
    yecho: Option<Arc<super::yecho::YechoHost>>,
    heartbeat_timeout: Duration,
    state: Mutex<State>,
    control_turn: maitake_sync::Mutex<()>,
    import_turn: async_lock::Mutex<()>,
    closed: maitake_sync::Mutex<Option<Result<(), RuntimeError>>>,
}

struct Control {
    action: &'static str,
    meeting_id: Option<String>,
    session_id: Option<String>,
    title: Option<String>,
    proposal_id: Option<String>,
    finding_id: Option<String>,
    segment_id: Option<String>,
    model: Option<String>,
    text: Option<String>,
    config: Option<Value>,
    authorized: bool,
    confirmed: bool,
    meet: Option<String>,
}

impl MeetingRuntime {
    pub async fn new(options: RuntimeOptions) -> Result<Arc<Self>, RuntimeError> {
        Self::with_sessions(options, None).await
    }

    pub(super) async fn with_sessions(
        options: RuntimeOptions,
        generator: Option<Arc<crate::session::analysis::Generator>>,
    ) -> Result<Arc<Self>, RuntimeError> {
        Self::with_sessions_and_yecho(options, generator, None).await
    }

    pub(super) async fn with_sessions_and_yecho(
        options: RuntimeOptions,
        generator: Option<Arc<crate::session::analysis::Generator>>,
        yecho: Option<Arc<super::yecho::YechoHost>>,
    ) -> Result<Arc<Self>, RuntimeError> {
        options.database.recover().await?;
        if let Some(owner) = &generator {
            options.database.bind_sessions(owner.clone()).await?;
        }
        if let Some(days) = options.config.storage.retention_days {
            options.database.retain(f64::from(days)).await?;
        }
        if let Some(host) = yecho.clone() {
            crate::exec::spawn_blocking(move || host.forget_missing_meetings())
                .await
                .map_err(|_| RuntimeError("Meeting voice recovery interrupted".into()))?
                .map_err(|error| RuntimeError(error.message.into()))?;
        }
        let database = options.database.clone();
        let (selected, passive) = crate::exec::spawn_blocking(move || {
            let rows = database.list_meetings("", 9_007_199_254_740_991)?;
            let selected = rows
                .first()
                .and_then(|row| row["id"].as_str().map(str::to_owned));
            Ok::<_, StoreError>((selected, review::Passive::recover(&rows)?))
        })
        .await
        .map_err(|_| RuntimeError("Meeting recovery interrupted".into()))??;
        let intelligence = Intelligence::with_generation(
            options.database.clone(),
            options
                .generate
                .map(Generation::Provided)
                .or_else(|| generator.map(Generation::Session)),
            options.mcp,
            intelligence_settings(&options.config),
        );
        let health = Health::unloaded(&options.config.transcription);
        Ok(Arc::new(Self {
            directory: options.directory,
            database: options.database,
            create_session: options.create_session,
            intelligence,
            yecho,
            provider_factory: options
                .provider_factory
                .unwrap_or_else(|| Arc::new(create_provider)),
            heartbeat_timeout: options.heartbeat_timeout,
            state: Mutex::new(State {
                config: options.config,
                selected,
                active: None,
                active_capture_id: None,
                passive,
                audible: None,
                host: None,
                audio: None,
                audio_meeting_id: None,
                native_capture: None,
                failed_capture: None,
                provider: None,
                health,
                changing: false,
                last_heartbeat: Instant::now(),
                microphone: false,
                pause: None,
                provisional: None,
                previous: HashMap::new(),
                shutdown: false,
                work: Vec::new(),
            }),
            control_turn: maitake_sync::Mutex::new(()),
            import_turn: async_lock::Mutex::new(()),
            closed: maitake_sync::Mutex::new(None),
        }))
    }

    pub fn database(&self) -> &MeetingDatabase {
        &self.database
    }

    pub fn yecho(&self) -> Option<&Arc<super::yecho::YechoHost>> {
        self.yecho.as_ref()
    }

    pub(super) async fn claim_participant(
        &self,
        id: String,
        attempt: &str,
    ) -> Result<(), StoreError> {
        let patch = to_store(&json!({"status":"recording", "participantAttempt":attempt}))?;
        let host = self.yecho.clone();
        let database = self.database.clone();
        crate::exec::spawn_blocking(move || {
            let _claim = host.as_ref().map(|host| host.participant_guard());
            if host
                .as_ref()
                .is_some_and(|host| host.pending_room().is_some())
            {
                return Err(StoreError("Unconfirmed room departure".into()));
            }
            database.write_blocking(move |tx| {
                records::update_meeting(tx, &id.into(), &patch, &now()).map(|_| ())
            })
        })
        .await
        .map_err(|_| StoreError("Meeting reservation interrupted".into()))?
    }

    pub(super) async fn begin_question(
        &self,
        id: String,
        entry: &Value,
    ) -> Result<super::ask::Pending<'_>, Value> {
        let _turn = self.control_turn.lock().await;
        let selected = {
            let state = self.state();
            state.selected.clone().filter(|_| !state.shutdown)
        };
        let Some(meeting) = selected else {
            return Err(json!({"status":"error","error":"select_meeting"}));
        };
        let db = self.database.clone();
        let key = meeting.clone();
        if !matches!(
            crate::exec::spawn_blocking(move || db.get_meeting(&key)).await,
            Ok(Ok(Some(_)))
        ) {
            return Err(json!({"status":"error","error":"select_meeting"}));
        }
        self.database.questions.begin(meeting, id, entry)
    }

    async fn forget_voice(&self, id: &str) -> Result<(), RuntimeError> {
        if let Some(host) = self.yecho.clone() {
            let id = id.to_owned();
            crate::exec::spawn_blocking(move || host.forget_meeting(&id))
                .await
                .map_err(|_| RuntimeError("Meeting voice deletion interrupted".into()))?
                .map_err(|error| RuntimeError(error.message.into()))?;
        }
        Ok(())
    }

    async fn forget_meeting(&self, id: &str) {
        self.intelligence.forget(id);
        let provider = {
            let mut state = self.state();
            if state.selected.as_deref() == Some(id) {
                state.selected = None;
            }
            if state.host.as_ref().is_some_and(|host| host.meeting == id) {
                state.host = None;
            }
            if state
                .pause
                .as_ref()
                .is_some_and(|(meeting, _, _)| meeting == id)
            {
                state.pause = None;
            }
            if state
                .failed_capture
                .as_ref()
                .is_some_and(|(_, meeting)| meeting == id)
            {
                state.failed_capture = None;
            }
            if state.audio_meeting_id.as_deref() != Some(id) {
                return;
            }
            state.audio_meeting_id = None;
            state.audio = None;
            state.previous.clear();
            state.provisional = None;
            if state.health.status != "error" {
                return;
            }
            state.health = Health::unloaded(&state.config.transcription);
            state.provider.take()
        };
        if let Some(provider) = provider {
            provider.dispose().await;
        }
    }

    pub(super) async fn question_session(
        &self,
        meeting: &str,
        question: &str,
        model: AnalysisModel,
    ) -> Result<String, String> {
        let _turn = self.control_turn.lock().await;
        if self.state().shutdown || !self.database.questions.is_pending(meeting, question) {
            return Err("Question no longer active".into());
        }
        let parent = self.database.question_parent(meeting).await?;
        self.create_session(parent, model).await.map_err(|e| e.0)
    }

    pub fn config(&self) -> MeetingConfig {
        self.state().config.clone()
    }

    pub(super) fn passive_busy(&self) -> bool {
        self.import_turn.try_lock().is_none() || self.state().passive.is_some()
    }

    fn check_capture(&self) -> Result<(), RuntimeError> {
        if self.passive_busy() {
            return fail("Finish or stop YMinutes before starting another capture");
        }
        Ok(())
    }

    pub fn capture_meeting(
        &self,
        id: Option<&str>,
    ) -> Result<Option<CaptureMeeting>, RuntimeError> {
        let (armed, active, pause) = {
            let state = self.state();
            (
                state.provider.is_some(),
                state.active.clone(),
                state.pause.clone(),
            )
        };
        let meeting = match id {
            Some(id) => self
                .database
                .capture_meeting(id, armed, active.as_deref())?,
            None => self.database.running_capture(armed, active.as_deref())?,
        };
        Ok(meeting.map(|mut meeting| {
            if let Some((id, paused, changed)) = pause
                && id == meeting.meeting_id
            {
                meeting.paused = paused && matches!(meeting.phase, Phase::Ready | Phase::Listening);
                meeting.revision = meeting.revision.max(changed);
            }
            if meeting.phase == Phase::Listening {
                let state = self.state();
                meeting.capture_state = state.capture_status(&meeting.meeting_id);
                if let Some(revision) = state.audio_revision() {
                    meeting.revision = meeting.revision.max(revision);
                }
            }
            meeting
        }))
    }

    pub async fn stop_capture(&self, id: &str) -> Result<(), RuntimeError> {
        self.control(json!({ "action": "stop", "meetingID": id }))
            .await
            .map(drop)
    }

    pub async fn retry_capture(&self, id: &str) -> Result<(), RuntimeError> {
        self.control(json!({ "action": "retry", "meetingID": id }))
            .await
            .map(drop)
    }

    pub async fn pause_capture(
        self: &Arc<Self>,
        id: &str,
        paused: bool,
    ) -> Result<CaptureMeeting, RuntimeError> {
        let _turn = self.control_turn.lock().await;
        let meeting = self.capture_meeting(Some(id))?;
        let Some(meeting) =
            meeting.filter(|meeting| matches!(meeting.phase, Phase::Ready | Phase::Listening))
        else {
            return fail("Retry or start the meeting before pausing it");
        };
        if meeting.paused == paused {
            return Ok(meeting);
        }
        self.set_paused(id, paused).await?;
        self.capture_meeting(Some(id))?
            .ok_or_else(|| RuntimeError("Meeting not found".into()))
    }

    async fn set_paused(self: &Arc<Self>, id: &str, paused: bool) -> Result<(), RuntimeError> {
        let audio = {
            let mut state = self.state();
            state.host_paused(id, paused);
            state.pause = Some((
                id.to_owned(),
                paused,
                chrono::Utc::now().timestamp_millis().max(0) as u64,
            ));
            state
                .audio
                .clone()
                .filter(|_| paused && state.active.as_deref() == Some(id))
        };
        if let Some(audio) = audio {
            audio.flush().await?;
            let fresh = AudioProcessor::new(self.audio_options(id, &self.config()))?;
            self.state().audio = Some(fresh);
        }
        Ok(())
    }

    fn paused(&self, id: &str) -> bool {
        matches!(&self.state().pause, Some((meeting, true, _)) if meeting == id)
    }

    pub fn status(&self, meeting_id: Option<&str>) -> Result<Value, RuntimeError> {
        let (selected, health, audio, active, microphone, config) = {
            let state = self.state();
            (
                state.selected.clone(),
                state.health.to_value(),
                state.audio.as_ref().map(AudioProcessor::stats),
                state.active.is_some(),
                state.microphone,
                state.config.to_value(),
            )
        };
        let meeting = match meeting_id.map(str::to_owned).or(selected) {
            Some(id) => self.database.get_meeting(&id)?,
            None => None,
        };
        let id = meeting
            .as_ref()
            .and_then(|meeting| meeting["id"].as_str())
            .map(str::to_owned);
        let mut audio_view = json!({
            "bufferedSeconds": audio.as_ref().map_or(0.0, |stats| stats.buffered_seconds),
            "processedSeconds": audio.as_ref().map_or(0.0, |stats| stats.processed_seconds),
            "backlog": audio.as_ref().map_or(0, |stats| stats.backlog),
            "sources": {
                "remote": if active { "capturing" } else { "inactive" },
                "microphone": if active && microphone { "capturing" } else { "disabled" },
            },
        });
        if let Some(error) = audio.and_then(|stats| stats.error) {
            audio_view["error"] = json!(error);
        }
        let mut view = Map::new();
        if let Some(meeting) = meeting {
            view.insert("meeting".into(), meeting);
        }
        view.insert(
            "meetings".into(),
            json!(self.database.list_meetings("", 100)?),
        );
        let mut segments = Vec::new();
        let mut findings = Vec::new();
        let mut proposals = Vec::new();
        if let Some(id) = &id {
            let after = (self.database.next_sequence(id)? - 101).max(0);
            segments = self.database.segments(id, after, 101)?;
            findings = self.database.findings(id)?;
            proposals = self.database.proposals(id)?;
            if let Some(summary) = self.database.checkpoints(id)?.pop() {
                view.insert("summary".into(), summary);
            }
            if let Some(plan) = self.database.plan(id)? {
                view.insert("plan".into(), plan);
            }
        }
        view.insert("segments".into(), json!(segments));
        view.insert("findings".into(), json!(findings));
        view.insert("proposals".into(), json!(proposals));
        view.insert("health".into(), health);
        audio_view["native"] = json!(native_capture_supported());
        if let Some(current) = id.as_deref().and_then(|id| self.state().capture_status(id)) {
            audio_view["captureState"] = json!(current.as_str());
        }
        view.insert("audio".into(), audio_view);
        view.insert(
            "analysis".into(),
            id.as_deref().map_or_else(
                || json!({ "status": "idle" }),
                |id| self.intelligence.state(id),
            ),
        );
        view.insert("config".into(), config);
        Ok(Value::Object(view))
    }

    pub async fn control(&self, value: Value) -> Result<Value, RuntimeError> {
        let input = parse_control(&value)?;
        if self.state().shutdown && !["status", "retry"].contains(&input.action) {
            return fail("Meeting runtime is closing");
        }
        if ["status", "transcript", "knowledge-review", "config"].contains(&input.action) {
            return self.status(input.meeting_id.as_deref());
        }
        let _turn = self.control_turn.lock().await;
        self.mutate(input).await
    }

    pub async fn add_chat_note(&self, note: ChatNote) -> Result<ChatOutcome, RuntimeError> {
        let _turn = self.control_turn.lock().await;
        let (id, incremental) = {
            let state = self.state();
            if state.shutdown {
                return fail("Meeting runtime is closing");
            }
            (
                state.active.clone().or_else(|| state.selected.clone()),
                state.config.analysis.incremental,
            )
        };
        let Some(meeting) = id
            .map(|id| self.database.get_meeting(&id))
            .transpose()?
            .flatten()
        else {
            return Ok(ChatOutcome::Inactive);
        };
        if meeting["importKey"].is_string() {
            return Ok(ChatOutcome::Inactive);
        }
        let id = meeting["id"].as_str().unwrap_or_default().to_owned();
        let start_ms = meeting["createdAt"]
            .as_str()
            .and_then(|created| chrono::DateTime::parse_from_rfc3339(created).ok())
            .map_or(0, |created| {
                (chrono::Utc::now().timestamp_millis() - created.timestamp_millis()).max(0)
            });
        let outcome = self
            .database
            .append_segment(&json!({
                "id": format!("{id}:chat:{}", note.note_id),
                "meetingID": id,
                "source": "chat",
                "speakerID": chat_speaker(note.sender.as_deref()),
                "startMs": start_ms,
                "endMs": start_ms + 1,
                "rawText": note.text,
                "text": note.text.trim(),
                "model": "google-meet-chat",
                "createdAt": now(),
            }))
            .await?;
        if outcome == ChatOutcome::Added && incremental {
            self.analyze_later(&id, false, false);
        }
        Ok(outcome)
    }

    pub async fn associate_meet(&self, code: Option<String>) -> Result<bool, RuntimeError> {
        let _turn = self.control_turn.lock().await;
        let id = {
            let state = self.state();
            if state.shutdown {
                return fail("Meeting runtime is closing");
            }
            state.active.clone().or_else(|| state.selected.clone())
        };
        let Some(id) = id else {
            return Ok(false);
        };
        if self
            .database
            .get_meeting(&id)?
            .is_none_or(|meeting| meeting["importKey"].is_string())
        {
            return Ok(false);
        }
        self.database.set_meet(&id, code.as_deref()).await?;
        Ok(true)
    }

    async fn mutate(&self, input: Control) -> Result<Value, RuntimeError> {
        let id = input
            .meeting_id
            .clone()
            .or_else(|| self.state().selected.clone());
        match input.action {
            "start" => return self.start(&input).await,
            "select" => {
                let Some(id) = id.filter(|id| self.exists(id)) else {
                    return fail("Meeting not found");
                };
                if self
                    .state()
                    .host
                    .as_ref()
                    .is_some_and(|host| host.live() && host.meeting != id)
                {
                    return fail("Leave the current host capture before selecting another meeting");
                }
                self.state().selected = Some(id);
                return self.status(None);
            }
            "models" => {
                let config = self.config().transcription;
                let mut view = self.status(id.as_deref())?;
                view["models"] = json!(list_models(&config).await?);
                return Ok(view);
            }
            "model-install" => {
                let (Some(model), true) = (&input.model, input.authorized) else {
                    return fail("Explicit model download authorization is required");
                };
                install_model(model, true, &self.config().transcription).await?;
                return self.status(id.as_deref());
            }
            "configure" | "model-select" => {
                let next = if input.action == "configure" {
                    MeetingConfig::parse(input.config.as_ref().unwrap_or(&Value::Null))?
                } else {
                    let mut value = self.config().to_value();
                    match &input.model {
                        Some(model) => value["transcription"]["model"] = json!(model),
                        None => {
                            value["transcription"]
                                .as_object_mut()
                                .map(|transcription| transcription.remove("model"));
                        }
                    }
                    MeetingConfig::parse(&value)?
                };
                self.configure(next).await?;
                return self.status(id.as_deref());
            }
            _ => (),
        }
        let Some(id) = id.filter(|id| self.exists(id)) else {
            return fail("Select or start a meeting first");
        };
        if self.database.get_meeting(&id)?.is_some_and(|row| {
            row["importKey"].is_string()
                && (row["captureID"].is_string()
                    || (input.action == "delete" && self.import_turn.try_lock().is_none())
                    || (row["status"] != "stopped" && input.action != "delete"))
        }) {
            return fail(
                "Stop the selected YMinutes source and finish importing its evidence first",
            );
        }
        if matches!(
            input.action,
            "stop" | "retry" | "delete" | "correct" | "reconcile"
        ) && self.database.get_meeting(&id)?.is_some_and(|row| {
            row["engineeringSessionID"].is_string()
                && (row["participantAttempt"].is_string()
                    || self
                        .host_status(&id)
                        .is_some_and(|(_, status)| status.is_some())
                    || matches!(
                        row["status"].as_str(),
                        Some("starting" | "ready" | "recording" | "stopping")
                    ))
        }) {
            return fail("Leave the participant through Meeting controls first");
        }
        match input.action {
            "stop" => self.stop(&id).await?,
            "summary" | "reconcile" | "plan" if !self.intelligence.generates() => {
                return fail(UNAVAILABLE);
            }
            "summary" => {
                let recovered = self.state().active.as_deref() != Some(&id);
                if recovered {
                    self.finalize_recovered(&id).await?;
                }
                self.analyze_later(&id, recovered, false);
            }
            "reconcile" => {
                if self.state().active.as_deref() == Some(&id) {
                    return fail("Stop capture before historical reconciliation");
                }
                self.finalize_recovered(&id).await?;
                self.analyze_later(&id, true, true);
            }
            "plan" => {
                let (intelligence, meeting) = (self.intelligence.clone(), id.clone());
                self.schedule_checked(&id, async move { intelligence.plan(&meeting).await });
            }
            "approve" | "reject" => {
                let Some(proposal) = input.proposal_id.as_deref() else {
                    return fail("Proposal ID is required");
                };
                self.intelligence
                    .review(&id, proposal, input.action == "approve")
                    .await
                    .map_err(RuntimeError)?;
            }
            "retry" => self.resume_interrupted(&id).await?,
            "confirm" | "reject-finding" => self.review_finding(&id, &input).await?,
            "correct" => self.correct(&id, &input).await?,
            "delete" => {
                let idle = {
                    let mut state = self.state();
                    state.work.retain(|work| !work.is_finished());
                    state.active.as_deref() != Some(&id) && state.work.is_empty()
                };
                if !input.confirmed || !idle {
                    return fail("Deletion needs confirmation and an idle meeting runtime");
                }
                self.forget_voice(&id).await?;
                let surfaces_older = self
                    .capture_meeting(None)?
                    .is_none_or(|meeting| meeting.meeting_id == id);
                self.database.delete_meeting(&id).await?;
                self.forget_meeting(&id).await;
                if surfaces_older && let Some(older) = self.capture_meeting(None)? {
                    self.stop(&older.meeting_id).await?;
                }
                return self.status(None);
            }
            _ => (),
        }
        self.status(Some(&id))
    }

    async fn start(&self, input: &Control) -> Result<Value, RuntimeError> {
        self.check_capture()?;
        let (active, backlog) = {
            let state = self.state();
            (
                state.active.is_some() || state.host.as_ref().is_some_and(host::HostCapture::live),
                state
                    .audio
                    .as_ref()
                    .is_some_and(|audio| audio.stats().backlog > 0),
            )
        };
        if active {
            return fail("Stop the current recording before arming another");
        }
        if backlog {
            return fail("Explicitly retry retained failed audio before arming another meeting");
        }
        let code = match &input.meet {
            Some(meet) => Some(
                parse_meet(meet)
                    .flatten()
                    .ok_or_else(|| RuntimeError(INVALID_COMMAND.into()))?,
            ),
            None => self.open_call_meet()?,
        };
        self.load().await?;
        let model = self.config().analysis.model;
        let session = (self.create_session)(input.session_id.clone(), model)
            .await
            .map_err(RuntimeError)?;
        let meeting = self
            .database
            .create_meeting(
                &uuid()?,
                input.title.as_deref().unwrap_or("Meeting"),
                &session,
            )
            .await?;
        if let Some((id, code)) = meeting["id"].as_str().zip(code) {
            self.database.set_meet(id, Some(&code)).await?;
        }
        let mut state = self.state();
        state.previous.clear();
        state.selected = meeting["id"].as_str().map(str::to_owned);
        drop(state);
        self.status(None)
    }

    fn open_call_meet(&self) -> Result<Option<String>, RuntimeError> {
        let Some(id) = self.state().selected.clone() else {
            return Ok(None);
        };
        Ok(self
            .database
            .get_meeting(&id)?
            .filter(|meeting| matches!(meeting["status"].as_str(), Some("ready" | "interrupted")))
            .and_then(|meeting| meeting["meet"]["code"].as_str().map(str::to_owned)))
    }

    fn exists(&self, id: &str) -> bool {
        self.database
            .get_meeting(id)
            .is_ok_and(|meeting| meeting.is_some())
    }

    async fn review_finding(&self, id: &str, input: &Control) -> Result<(), RuntimeError> {
        let _gate = self.intelligence.commit().await;
        let Some(mut finding) = self
            .database
            .findings(id)?
            .into_iter()
            .find(|item| input.finding_id.as_deref() == item["id"].as_str())
        else {
            return fail("Finding not found");
        };
        let confirm = input.action == "confirm";
        if confirm && finding["stale"] == true {
            return fail("Supporting evidence changed; analyze the correction before confirming");
        }
        let status = if confirm { "confirmed" } else { "rejected" };
        if finding["status"] == status {
            return Ok(());
        }
        finding["status"] = json!(status);
        let approval = json!({
            "id": uuid()?,
            "meetingID": id,
            "targetID": finding["id"],
            "decision": if confirm { "approve" } else { "reject" },
            "detail": finding["summary"],
            "createdAt": now(),
        });
        let (finding, approval) = (to_store(&finding)?, to_store(&approval)?);
        self.database
            .write(move |tx| {
                records::put_finding(tx, &finding)?;
                records::put_approval(tx, &approval)
            })
            .await?;
        Ok(())
    }

    async fn correct(&self, id: &str, input: &Control) -> Result<(), RuntimeError> {
        if self.state().active.as_deref() == Some(id) || self.intelligence.writing() {
            return fail("Stop capture and finish knowledge writes before correcting evidence");
        }
        if let Some(running) = self.intelligence.running(id) {
            running.wait().await.map_err(RuntimeError)?;
        }
        let _gate = self.intelligence.commit().await;
        let text = input.text.clone().unwrap_or_default();
        let segment_id = input.segment_id.clone().unwrap_or_default();
        let (db, meeting, key) = (self.database.clone(), id.to_owned(), segment_id.clone());
        let segment = crate::exec::spawn_blocking(move || db.segment(&meeting, &key))
            .await
            .map_err(|_| RuntimeError("Evidence read interrupted".into()))??;
        let Some(segment) =
            segment.filter(|item| item["state"] == "final" && !text.trim().is_empty())
        else {
            return fail("A finalized segment and nonempty correction are required");
        };
        if segment["text"] == text {
            return Ok(());
        }
        let cites = |value: &Value| {
            value["sourceSegmentIds"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|item| *item == segment["id"]))
        };
        let findings = self
            .database
            .findings(id)?
            .into_iter()
            .filter(|finding| cites(finding))
            .map(|mut finding| {
                if finding["status"] == "confirmed" {
                    finding["status"] = json!("unconfirmed");
                }
                finding["stale"] = json!(true);
                finding
            })
            .collect::<Vec<_>>();
        let proposals = self
            .database
            .proposals(id)?
            .into_iter()
            .filter(|proposal| {
                cites(proposal)
                    && ["pending", "approved", "manual", "failed"]
                        .iter()
                        .any(|status| proposal["status"] == *status)
            })
            .map(|mut proposal| {
                proposal["status"] = json!("stale");
                proposal["error"] =
                    json!("Supporting transcript was corrected; reconcile and review again");
                proposal
            })
            .collect::<Vec<_>>();
        let plan = self.database.plan(id)?.filter(cites).map(|mut plan| {
            plan["status"] = json!("rejected");
            plan
        });
        let approval = json!({
            "id": uuid()?,
            "meetingID": id,
            "targetID": segment["id"],
            "decision": "correct",
            "detail": text,
            "createdAt": now(),
        });
        let records_to_write = findings
            .iter()
            .chain(&proposals)
            .chain(&plan)
            .chain([&approval])
            .map(to_store)
            .collect::<Result<Vec<_>, _>>()?;
        let (segment_key, corrected, meeting) = (segment_id.clone(), text.clone(), id.to_owned());
        let revision = segment["revision"].as_u64().unwrap_or(1);
        let counts = (findings.len(), proposals.len(), plan.is_some());
        self.database
            .write(move |tx| {
                records::revise_segment(
                    tx,
                    &meeting.as_str().into(),
                    &segment_key.as_str().into(),
                    revision,
                    &corrected.as_str().into(),
                )?;
                let (findings, rest) = records_to_write.split_at(counts.0);
                let (proposals, rest) = rest.split_at(counts.1);
                findings
                    .iter()
                    .try_for_each(|value| records::put_finding(tx, value))?;
                proposals
                    .iter()
                    .try_for_each(|value| records::put_proposal(tx, value))?;
                let (plan, approval) = rest.split_at(usize::from(counts.2));
                plan.iter()
                    .try_for_each(|value| records::put_plan(tx, value))?;
                approval
                    .iter()
                    .try_for_each(|value| records::put_approval(tx, value))
            })
            .await?;
        let mut hints = self.config().vocabulary.hints;
        for term in technical_terms(&text) {
            if !hints.contains(&term) {
                hints.push(term);
            }
        }
        hints.truncate(64);
        let mut value = self.config().to_value();
        value["vocabulary"]["hints"] = json!(hints);
        let next = MeetingConfig::parse(&value)?;
        self.save_config(&next).await?;
        self.state().config = next;
        if segment.get("evidenceID").is_none() {
            self.analyze_later(id, true, false);
        }
        Ok(())
    }

    async fn load(&self) -> Result<(), RuntimeError> {
        let existing = self.state().provider.clone();
        if let Some(provider) = existing {
            if provider.pins_profile() && !provider.health_check().await?.healthy {
                return fail("Reselect the Meeting API-key profile before starting capture");
            }
            return Ok(());
        }
        let config = {
            let mut state = self.state();
            state.health.status = "loading";
            state.health.error = None;
            state.config.transcription.clone()
        };
        match self.prepare_provider(&config, false).await {
            Ok((provider, health)) => {
                let mut state = self.state();
                state.health = health;
                state.provider = Some(provider);
                Ok(())
            }
            Err(error) => {
                let mut state = self.state();
                state.health.status = "error";
                state.health.error = Some(sanitize_error(&error.0));
                Err(error)
            }
        }
    }

    async fn prepare_provider(
        &self,
        config: &TranscriptionConfig,
        recovering: bool,
    ) -> Result<(Arc<dyn TranscriptionProvider>, Health), RuntimeError> {
        let provider = (self.provider_factory)(config)?;
        let started = async {
            if recovering && provider.pins_profile() {
                return fail("Retained audio cannot be sent to a different live profile");
            }
            provider.initialize(config).await?;
            let health = provider.health_check().await?;
            if !health.healthy {
                return fail("Transcription provider is unhealthy");
            }
            let metrics = health.metrics.unwrap_or_default();
            Ok(Health {
                model: config.model.clone(),
                provider: provider.id().to_owned(),
                device: metrics.device.unwrap_or_else(|| config.device.clone()),
                status: "ready",
                warning: metrics.warning,
                error: None,
            })
        }
        .await;
        match started {
            Ok(health) => Ok((provider, health)),
            Err(error) => {
                provider.dispose().await;
                Err(error)
            }
        }
    }

    pub async fn capture(self: &Arc<Self>, input: CaptureMessage) -> Result<Value, RuntimeError> {
        self.capture_with(input, SystemAudioTap::start).await
    }

    pub async fn capture_with<T: TapSource>(
        self: &Arc<Self>,
        input: CaptureMessage,
        open: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<Value, RuntimeError> {
        let capture_id = input.capture_id().to_owned();
        let _turn = if matches!(
            input,
            CaptureMessage::Audio { .. } | CaptureMessage::Heartbeat { .. }
        ) {
            None
        } else {
            Some(self.control_turn.lock().await)
        };
        let active = {
            let mut state = self.state();
            if state.shutdown {
                return Ok(json!({ "stop": true }));
            }
            if state
                .failed_capture
                .as_ref()
                .is_some_and(|(failed, _)| *failed == capture_id)
            {
                return Ok(json!({ "stop": true, "reason": "inference_failed" }));
            }
            let active = state
                .active
                .clone()
                .filter(|_| state.active_capture_id.as_deref() == Some(&capture_id));
            if matches!(input, CaptureMessage::Heartbeat { .. }) {
                return Ok(if active.is_some() {
                    state.last_heartbeat = Instant::now();
                    json!({ "accepted": true })
                } else {
                    json!({ "stop": true })
                });
            }
            if state.changing {
                return Ok(json!({ "busy": true }));
            }
            active
        };
        match input {
            CaptureMessage::Confirm {
                source, microphone, ..
            } => {
                self.confirm_host(
                    &capture_id,
                    CaptureChoice {
                        source,
                        include_mic: microphone,
                    },
                    open,
                )
                .await
            }
            CaptureMessage::Decline { unavailable, .. } => {
                self.decline_capture(&capture_id, unavailable);
                Ok(json!({ "stop": true }))
            }
            CaptureMessage::Start { microphone, .. } => {
                self.begin_capture(&capture_id, microphone, false).await
            }
            CaptureMessage::StartNative { .. } => {
                Ok(match self.begin_native(&capture_id, open, None).await {
                    Ok(started) => started,
                    Err(error) => json!({
                        "accepted": false,
                        "native": true,
                        "reason": native_failure_reason(&error.0),
                        "message": error.0,
                    }),
                })
            }
            CaptureMessage::Stop { reason, .. } => {
                if let Some(id) = active {
                    self.finish_active(&id, reason != "user").await?;
                }
                Ok(json!({ "stop": true }))
            }
            CaptureMessage::Audio {
                source,
                sequence,
                start_ms,
                sample_rate,
                samples,
                ..
            } => {
                let Some(id) = active else {
                    return Ok(json!({ "stop": true }));
                };
                self.accept_audio(
                    &id,
                    AudioInput {
                        capture_id,
                        source,
                        sequence,
                        start_ms,
                        sample_rate,
                        samples,
                    },
                )
                .await
            }
            CaptureMessage::Heartbeat { .. } => Ok(json!({ "stop": true })),
        }
    }

    pub(super) fn set_microphone_enabled(&self, enabled: bool) {
        self.state().microphone = enabled;
    }

    async fn begin_capture(
        self: &Arc<Self>,
        capture_id: &str,
        microphone: bool,
        confirmed: bool,
    ) -> Result<Value, RuntimeError> {
        self.check_capture()?;
        let (config, active, selected, ready) = {
            let state = self.state();
            (
                state.config.clone(),
                state.active.clone(),
                state.selected.clone(),
                state.provider.is_some(),
            )
        };
        if !config.streaming.enabled {
            return fail("Enable incremental chunking before live capture");
        }
        if let Some(active) = active {
            let same = self
                .database
                .get_meeting(&active)?
                .is_some_and(|meeting| meeting["captureID"] == capture_id);
            if same {
                return Ok(json!({ "accepted": true, "duplicate": true }));
            }
            return fail("Another capture is already active");
        }
        let meeting = match selected {
            Some(id) => self.database.get_meeting(&id)?,
            None => None,
        };
        let Some(meeting) = meeting.filter(|meeting| {
            meeting["status"] == "ready"
                && ready
                && meeting["engineeringSessionID"].is_string() == confirmed
        }) else {
            return fail("Arm a ready meeting in YCoding before capture");
        };
        let id = meeting["id"].as_str().unwrap_or_default().to_owned();
        let audio = AudioProcessor::new(self.audio_options(&id, &config))?;
        self.database
            .update_meeting(
                &id,
                Some("recording"),
                Change::Set(capture_id.into()),
                Change::Keep,
            )
            .await?;
        let mut state = self.state();
        state.active = Some(id.clone());
        state.active_capture_id = Some(capture_id.to_owned());
        state.audible = None;
        if confirmed {
            state.host_started(capture_id);
        }
        state.audio_meeting_id = Some(id);
        state.failed_capture = None;
        state.microphone = microphone;
        state.last_heartbeat = Instant::now();
        state.audio = Some(audio);
        Ok(json!({ "accepted": true }))
    }

    pub async fn start_native_capture(
        self: &Arc<Self>,
        capture_id: &str,
    ) -> Result<Value, RuntimeError> {
        self.start_native_capture_with(capture_id, SystemAudioTap::start)
            .await
    }

    pub async fn start_native_capture_with<T: TapSource>(
        self: &Arc<Self>,
        capture_id: &str,
        open: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<Value, RuntimeError> {
        let _turn = self.control_turn.lock().await;
        self.begin_native(capture_id, open, None).await
    }

    async fn begin_native<T: TapSource>(
        self: &Arc<Self>,
        capture_id: &str,
        open: impl FnOnce() -> Result<T, String> + Send + 'static,
        microphone: Option<bool>,
    ) -> Result<Value, RuntimeError> {
        self.check_capture()?;
        let confirmed = microphone.is_some();
        if capture_id.is_empty()
            || capture_id.len() > 128
            || !capture_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return fail("Invalid capture identifier");
        }
        let (config, active, selected, ready) = {
            let state = self.state();
            if state.shutdown {
                return fail("Meeting runtime is closing");
            }
            if state.changing {
                return Ok(json!({ "busy": true }));
            }
            (
                state.config.clone(),
                state.active.clone(),
                state.selected.clone(),
                state.provider.is_some(),
            )
        };
        if !config.streaming.enabled {
            return fail("Enable incremental chunking before live capture");
        }
        if active.is_some() {
            return fail("Another capture is already active");
        }
        let meeting = match selected {
            Some(id) => self.database.get_meeting(&id)?,
            None => None,
        };
        if !meeting.is_some_and(|meeting| {
            meeting["status"] == "ready"
                && ready
                && meeting["engineeringSessionID"].is_string() == confirmed
        }) {
            return fail("Arm a ready meeting in YCoding before capture");
        }
        let tap = crate::exec::spawn_blocking(open)
            .await
            .map_err(|_| RuntimeError("Unable to open the system audio source".into()))?
            .map_err(RuntimeError)?;
        let sample_rate = tap.sample_rate();
        self.begin_capture(capture_id, microphone.unwrap_or(false), confirmed)
            .await?;
        let Some(meeting_id) = self.state().active.clone() else {
            return fail("Capture did not start");
        };
        let native = NativeCapture::spawn(
            self.clone(),
            meeting_id,
            capture_id.to_owned(),
            Box::new(tap),
        );
        self.state().native_capture = Some(native);
        Ok(json!({ "accepted": true, "native": true, "sampleRate": sample_rate }))
    }

    pub(crate) async fn accept_native_audio(
        self: &Arc<Self>,
        meeting_id: &str,
        input: AudioInput,
    ) -> Result<NativeAudioOutcome, RuntimeError> {
        let audio = {
            let state = self.state();
            if state.shutdown
                || state.active.as_deref() != Some(meeting_id)
                || state.active_capture_id.as_ref() != Some(&input.capture_id)
                || state.failed_capture.is_some()
            {
                return Ok(NativeAudioOutcome::Stopped);
            }
            if state.changing {
                return Ok(NativeAudioOutcome::Backpressure);
            }
            state.audio.clone()
        };
        let Some(audio) = audio else {
            return Ok(NativeAudioOutcome::Stopped);
        };
        if self.paused(meeting_id) {
            return Ok(NativeAudioOutcome::Accepted);
        }
        match self.admit_audio(meeting_id, &audio, input) {
            Ok(_) => Ok(NativeAudioOutcome::Accepted),
            Err(AudioError::Backpressure) => Ok(NativeAudioOutcome::Backpressure),
            Err(_) if audio.stats().error.is_some() => Ok(NativeAudioOutcome::Stopped),
            Err(error) => {
                self.database
                    .update_meeting(
                        meeting_id,
                        None,
                        Change::Keep,
                        Change::Set(sanitize_error(&error.to_string())),
                    )
                    .await?;
                Err(error.into())
            }
        }
    }

    fn audio_options(self: &Arc<Self>, meeting_id: &str, config: &MeetingConfig) -> AudioOptions {
        let (chunks, gaps) = (Arc::downgrade(self), Arc::downgrade(self));
        let (chunk_meeting, gap_meeting) = (meeting_id.to_owned(), meeting_id.to_owned());
        AudioOptions {
            chunk_seconds: f64::from(config.transcription.chunk_seconds),
            overlap_seconds: f64::from(config.transcription.overlap_seconds),
            sample_rate: config.streaming.sample_rate,
            vad: config.streaming.vad,
            max_buffered_seconds: Some(config.streaming.max_buffered_seconds),
            on_chunk: Arc::new(move |chunk| {
                let runtime = Weak::clone(&chunks);
                let meeting = chunk_meeting.clone();
                Box::pin(async move {
                    match runtime.upgrade() {
                        Some(runtime) => runtime.transcribe(&meeting, chunk).await,
                        None => Err("Meeting runtime is closed".into()),
                    }
                })
            }),
            on_gap: Arc::new(move |_| {
                let Some(runtime) = gaps.upgrade() else {
                    return;
                };
                let meeting = gap_meeting.clone();
                let owner = runtime.clone();
                runtime.schedule(async move {
                    let _ = owner
                        .database
                        .update_meeting(
                            &meeting,
                            None,
                            Change::Keep,
                            Change::Set(
                                "Audio discontinuity detected; timestamps preserve the gap".into(),
                            ),
                        )
                        .await;
                });
            }),
        }
    }

    fn admit_audio(
        self: &Arc<Self>,
        id: &str,
        audio: &AudioProcessor,
        input: AudioInput,
    ) -> Result<bool, AudioError> {
        let capture = input.capture_id.clone();
        let audible = input.source == AudioSource::Remote && super::audio::speech(&input.samples);
        let accepted = audio.accept(input)?;
        if !accepted.duplicate {
            if audible {
                self.note_audio(&capture);
            }
            let (runtime, id, audio) = (self.clone(), id.to_owned(), audio.clone());
            self.schedule(async move {
                if audio.drain(false).await.is_err() {
                    let _turn = runtime.control_turn.lock().await;
                    let stoppable = {
                        let state = runtime.state();
                        state.active_capture_id.as_ref() == Some(&capture) && !state.changing
                    };
                    if stoppable {
                        let _ = runtime.stop(&id).await;
                    }
                }
            });
        }
        Ok(accepted.duplicate)
    }

    async fn accept_audio(
        self: &Arc<Self>,
        id: &str,
        input: AudioInput,
    ) -> Result<Value, RuntimeError> {
        let (audio, microphone) = {
            let state = self.state();
            if state.active_capture_id.as_ref() != Some(&input.capture_id) {
                return Ok(json!({"stop": true}));
            }
            if input.source == AudioSource::Remote && state.native_capture.is_some() {
                return fail("System audio is supplied only by the native capture");
            }
            (state.audio.clone(), state.microphone)
        };
        let Some(audio) = audio else {
            return Ok(json!({ "stop": true }));
        };
        if input.source == AudioSource::Microphone && !microphone {
            return fail("Microphone capture was not enabled");
        }
        if self.paused(id) {
            return Ok(json!({ "accepted": true, "duplicate": false }));
        }
        match self.admit_audio(id, &audio, input) {
            Ok(duplicate) => Ok(json!({ "accepted": true, "duplicate": duplicate })),
            Err(AudioError::Backpressure) => Ok(json!({ "busy": true })),
            Err(_) if audio.stats().error.is_some() => {
                Ok(json!({ "stop": true, "reason": "inference_failed" }))
            }
            Err(error) => {
                self.database
                    .update_meeting(
                        id,
                        None,
                        Change::Keep,
                        Change::Set(sanitize_error(&error.to_string())),
                    )
                    .await?;
                Err(error.into())
            }
        }
    }

    async fn transcribe(&self, meeting_id: &str, chunk: AudioChunk) -> Result<(), String> {
        self.transcribe_chunk(meeting_id, chunk)
            .await
            .map_err(|error| error.0)
    }

    async fn transcribe_chunk(
        &self,
        meeting_id: &str,
        chunk: AudioChunk,
    ) -> Result<(), RuntimeError> {
        let job = self
            .database
            .jobs(meeting_id)?
            .into_iter()
            .find(|item| item["id"] == chunk.id.as_str());
        if job.as_ref().is_some_and(|job| job["status"] == "done") {
            return Ok(());
        }
        let attempts = job.and_then(|job| job["attempts"].as_u64()).unwrap_or(0) + 1;
        self.finalize_provisional().await?;
        self.database
            .put_job(&job_record(
                &chunk.id, meeting_id, "running", attempts, None,
            ))
            .await?;
        let results = match self.infer(&chunk).await {
            Ok(results) => results,
            Err(error) => {
                let detail = sanitize_error(&error.message);
                self.database
                    .put_job(&job_record(
                        &chunk.id,
                        meeting_id,
                        "failed",
                        attempts,
                        Some(&detail),
                    ))
                    .await?;
                self.database
                    .update_meeting(meeting_id, None, Change::Keep, Change::Set(detail.clone()))
                    .await?;
                let capture = self
                    .database
                    .get_meeting(meeting_id)?
                    .and_then(|meeting| meeting["captureID"].as_str().map(str::to_owned));
                let mut state = self.state();
                state.health.status = "error";
                state.health.error = Some(detail);
                if let Some(capture) = capture {
                    state.failed_capture = Some((capture, meeting_id.to_owned()));
                }
                return Err(error.into());
            }
        };
        let (mut provisional, mut previous, model, provider) = {
            let state = self.state();
            (
                state.provisional.clone(),
                state.previous.clone(),
                state.health.model.clone(),
                state.health.provider.clone(),
            )
        };
        let (meeting, id) = (meeting_id.to_owned(), chunk.id.clone());
        let source = chunk.source;
        let job = to_store(&job_record(&chunk.id, meeting_id, "done", attempts, None))?;
        let (provisional, previous, promoted) = self
            .database
            .write(move |tx| {
                let mut promoted = false;
                for (index, result) in results.iter().enumerate() {
                    let key = format!("{meeting}:{}", source.as_str());
                    let text = match previous.get(&key) {
                        Some(earlier) => reconcile_overlap(
                            earlier["text"].as_str().unwrap_or_default(),
                            earlier["endMs"].as_f64().unwrap_or(f64::NAN),
                            &result.text,
                            result.start_ms,
                        ),
                        None => result.text.clone(),
                    };
                    if text.trim().is_empty() {
                        continue;
                    }
                    if let Some(mut earlier) = provisional.take() {
                        earlier["state"] = json!("final");
                        records::put_segment(tx, &record(&earlier)?)?;
                        promoted = true;
                    }
                    let sequence = records::next_sequence_tx(tx, &meeting.as_str().into())?;
                    let mut segment = json!({
                        "id": format!("{id}:{index}"),
                        "meetingID": meeting,
                        "sequence": sequence,
                        "source": source.as_str(),
                        "speakerID": format!("{}-unknown", source.as_str()),
                        "startMs": result.start_ms,
                        "endMs": result.end_ms,
                        "rawText": result.text,
                        "text": text,
                        "state": "temporary",
                        "model": model,
                        "provider": provider,
                        "createdAt": now(),
                    });
                    if let Some(translation) = &result.translation {
                        translation.record(&mut segment, &result.text);
                    }
                    records::put_segment(tx, &record(&segment)?)?;
                    previous.insert(key, segment.clone());
                    provisional = Some(segment);
                }
                records::put_job(tx, &job)?;
                Ok((provisional, previous, promoted))
            })
            .await?;
        let incremental = {
            let mut state = self.state();
            state.provisional = provisional;
            state.previous = previous;
            promoted && state.config.analysis.incremental && !state.shutdown
        };
        if incremental {
            self.analyze_later(meeting_id, false, false);
        }
        Ok(())
    }

    async fn infer(&self, chunk: &AudioChunk) -> Result<Vec<Transcript>, TranscriptionError> {
        let (provider, config, model) = {
            let state = self.state();
            (
                state.provider.clone(),
                state.config.clone(),
                state.health.model.clone(),
            )
        };
        let hints = if config.vocabulary.preserve_technical_terms {
            config.vocabulary.hints.clone()
        } else {
            Vec::new()
        };
        let context = || TranscribeContext {
            hints: hints.clone(),
            signal: None,
        };
        let error = match &provider {
            Some(provider) => match provider.transcribe_confirmed(chunk, context()).await {
                Ok(results) => return Ok(results),
                Err(error) => error,
            },
            None => TranscriptionError {
                kind: super::transcription::ErrorKind::Failure,
                message: "Transcription provider is not loaded".into(),
            },
        };
        let fallback = &config.fallback;
        let (Some(fallback_provider), Some(fallback_model), true) = (
            &fallback.provider,
            &fallback.model,
            fallback.enabled && provider.is_some(),
        ) else {
            return Err(error);
        };
        if *fallback_model == model || super::transcription::is_live_provider(fallback_provider) {
            return Err(error);
        }
        let mut selected = config.transcription.clone();
        selected.provider = fallback_provider.clone();
        selected.model = fallback_model.clone();
        let replacement = (self.provider_factory)(&selected)?;
        let attempt: Result<_, TranscriptionError> = async {
            replacement.initialize(&selected).await?;
            let results = replacement.transcribe_confirmed(chunk, context()).await?;
            Ok((results, replacement.health_check().await?))
        }
        .await;
        match attempt {
            Ok((results, health)) => {
                if let Some(provider) = provider {
                    provider.dispose().await;
                }
                let metrics = health.metrics.unwrap_or_default();
                let mut state = self.state();
                state.health = Health {
                    model: fallback_model.clone(),
                    provider: fallback_provider.clone(),
                    device: metrics.device.unwrap_or(selected.device),
                    status: "fallback",
                    warning: Some(format!(
                        "The selected model failed; using explicitly configured fallback {fallback_model}"
                    )),
                    error: None,
                };
                state.provider = Some(replacement);
                Ok(results)
            }
            Err(failure) => {
                replacement.dispose().await;
                let mut state = self.state();
                state.health.status = "error";
                state.health.error = Some(sanitize_error(&failure.message));
                Err(failure)
            }
        }
    }

    async fn finalize_provisional(&self) -> Result<(), RuntimeError> {
        let Some(mut segment) = self.state().provisional.clone() else {
            return Ok(());
        };
        segment["state"] = json!("final");
        self.database.put_segment(&segment).await?;
        self.state().provisional = None;
        let incremental = {
            let state = self.state();
            state.config.analysis.incremental && !state.shutdown
        };
        if incremental && let Some(meeting) = segment["meetingID"].as_str() {
            self.analyze_later(meeting, false, false);
        }
        Ok(())
    }

    async fn finalize_recovered(&self, id: &str) -> Result<(), RuntimeError> {
        for mut segment in self.database.segments(id, -1, 10_000)? {
            if segment["state"] == "temporary" && segment.get("evidenceID").is_none() {
                segment["state"] = json!("final");
                self.database.put_segment(&segment).await?;
            }
        }
        Ok(())
    }

    async fn resume_interrupted(&self, id: &str) -> Result<(), RuntimeError> {
        self.check_capture()?;
        let Some(meeting) = self.capture_meeting(Some(id))? else {
            return fail("Select a capture meeting before retrying");
        };
        if meeting.phase == Phase::Left {
            return self.retry(id).await;
        }
        if self
            .capture_meeting(None)?
            .is_none_or(|running| running.meeting_id != id)
        {
            return fail("Select the current meeting before retrying");
        }
        match meeting.phase {
            Phase::Ready => return Ok(()),
            Phase::Listening => return self.retry(id).await,
            Phase::Reconnecting => (),
            _ => return fail("Wait for capture to finish before retrying"),
        }
        let retained = {
            let state = self.state();
            state.audio.is_some() && state.audio_meeting_id.as_deref() == Some(id)
        };
        if retained {
            self.retry(id).await?;
        }
        self.load().await?;
        self.finalize_recovered(id).await?;
        self.database
            .update_meeting(id, Some("ready"), Change::Clear, Change::Clear)
            .await?;
        let mut state = self.state();
        state.selected = Some(id.to_owned());
        state.pause = None;
        Ok(())
    }

    async fn retry(&self, id: &str) -> Result<(), RuntimeError> {
        let (audio, retained, provider, shutdown) = {
            let state = self.state();
            (
                state.audio.clone(),
                state.audio_meeting_id.as_deref() == Some(id),
                state.provider.clone(),
                state.shutdown,
            )
        };
        let (Some(audio), true) = (audio, retained) else {
            return fail("No retained audio is available for this meeting");
        };
        if !shutdown {
            let healthy = match &provider {
                Some(provider) => provider
                    .health_check()
                    .await
                    .is_ok_and(|health| health.healthy),
                None => false,
            };
            if !healthy {
                if provider
                    .as_ref()
                    .is_some_and(|provider| provider.pins_profile())
                {
                    return fail(
                        "The selected live profile is unavailable. Retained audio was not sent to another account.",
                    );
                }
                let config = self.config().transcription;
                let (replacement, health) = self.prepare_provider(&config, true).await?;
                {
                    let mut state = self.state();
                    state.provider = Some(replacement);
                    state.health = health;
                }
                if let Some(provider) = provider {
                    provider.dispose().await;
                }
            }
        }
        audio.drain(true).await?;
        if self.state().active.as_deref() != Some(id) {
            audio.close().await?;
            self.finalize_provisional().await?;
        }
        self.database
            .update_meeting(id, None, Change::Keep, Change::Clear)
            .await?;
        let mut state = self.state();
        if state.health.status == "error" {
            state.health.status = "ready";
            state.health.error = None;
        }
        Ok(())
    }

    pub async fn stop(&self, id: &str) -> Result<(), RuntimeError> {
        if self.state().active.as_deref() != Some(id) {
            let row = self.database.get_meeting(id)?;
            if row.as_ref().is_some_and(|row| row["importKey"].is_string()) {
                return fail("Use the selected YMinutes meeting to stop passive capture");
            }
            let interrupted = row.is_some_and(|row| row["status"] == "interrupted");
            self.finalize_recovered(id).await?;
            self.database
                .update_meeting(id, Some("stopped"), Change::Keep, Change::Keep)
                .await?;
            if interrupted {
                self.analyze_later(id, true, false);
            }
            return Ok(());
        }
        self.finish_active(id, false).await
    }

    async fn finish_active(&self, id: &str, interrupted: bool) -> Result<(), RuntimeError> {
        self.state().changing = true;
        let outcome = self.stop_active(id, interrupted).await;
        self.state().changing = false;
        outcome
    }

    async fn stop_active(&self, id: &str, interrupted: bool) -> Result<(), RuntimeError> {
        self.database
            .update_meeting(id, Some("stopping"), Change::Keep, Change::Keep)
            .await?;
        let native = self.state().native_capture.take();
        if let Some(native) = native {
            native.stop().await;
        }
        let audio = self.state().audio.clone();
        if let Some(audio) = &audio
            && let Err(error) = audio.close().await
            && audio.stats().error.is_none()
        {
            return Err(error.into());
        }
        self.finalize_provisional().await?;
        let detail = audio.and_then(|audio| audio.stats().error);
        {
            let mut state = self.state();
            state.active = None;
            state.active_capture_id = None;
            state.audible = None;
            if let Some(host) = state.host.as_mut().filter(|host| host.meeting == id) {
                host.ended(interrupted || detail.is_some());
            }
        }
        self.database
            .update_meeting(
                id,
                Some(if interrupted {
                    "interrupted"
                } else {
                    "stopped"
                }),
                Change::Keep,
                match detail {
                    Some(detail) => Change::Set(format!(
                        "{detail}; retained failed audio requires explicit retry in this process"
                    )),
                    None if interrupted => Change::Set(
                        "Capture source disconnected. Retry continues this meeting; Stop ends it."
                            .into(),
                    ),
                    None => Change::Clear,
                },
            )
            .await?;
        self.analyze_later(id, !interrupted, false);
        Ok(())
    }

    pub async fn expire_capture(&self, now: Instant) -> Result<(), RuntimeError> {
        let _turn = self.control_turn.lock().await;
        let id = {
            let state = self.state();
            match &state.active {
                Some(id)
                    if now.saturating_duration_since(state.last_heartbeat)
                        >= self.heartbeat_timeout
                        && !state.changing
                        && !state.shutdown =>
                {
                    id.clone()
                }
                _ => return Ok(()),
            }
        };
        self.finish_active(&id, true).await
    }

    async fn configure(&self, next: MeetingConfig) -> Result<(), RuntimeError> {
        {
            let state = self.state();
            if state.active.is_some()
                && (next.streaming != state.config.streaming
                    || next.transcription.chunk_seconds != state.config.transcription.chunk_seconds
                    || next.transcription.overlap_seconds
                        != state.config.transcription.overlap_seconds)
            {
                return fail("Stop capture before changing streaming configuration");
            }
        }
        let changing_provider = self.state().config.transcription != next.transcription;
        if changing_provider {
            self.state().changing = true;
        }
        let outcome = self.apply_configuration(next, changing_provider).await;
        if changing_provider {
            self.state().changing = false;
        }
        outcome
    }

    async fn apply_configuration(
        &self,
        next: MeetingConfig,
        changing_provider: bool,
    ) -> Result<(), RuntimeError> {
        let audio = self.state().audio.clone();
        let recovering = changing_provider
            && audio
                .as_ref()
                .is_some_and(|audio| audio.stats().error.is_some());
        if recovering {
            let state = self.state();
            if state
                .provider
                .as_ref()
                .is_none_or(|provider| provider.pins_profile())
                || state.config.transcription.model == next.transcription.model
            {
                return fail(
                    "Retry retained audio with the original profile or delete the meeting before changing transcription settings",
                );
            }
        } else if changing_provider {
            if let Some(audio) = &audio {
                audio.flush().await?;
            }
            self.finalize_provisional().await?;
        }
        let replacement = if changing_provider {
            Some(
                self.prepare_provider(&next.transcription, recovering)
                    .await?,
            )
        } else {
            None
        };
        if let Err(error) = self.save_config(&next).await {
            if let Some((provider, _)) = replacement {
                provider.dispose().await;
            }
            return Err(error);
        }
        let previous = {
            let mut state = self.state();
            state.config = next.clone();
            replacement.and_then(|(provider, health)| {
                state.health = health;
                state.provider.replace(provider)
            })
        };
        self.intelligence.configure(intelligence_settings(&next));
        if let Some(provider) = previous {
            provider.dispose().await;
        }
        if recovering && let Some(audio) = &audio {
            let (active, meeting) = {
                let state = self.state();
                (state.active.clone(), state.audio_meeting_id.clone())
            };
            audio.drain(true).await?;
            if active != meeting {
                audio.close().await?;
            } else {
                audio.flush().await?;
            }
            self.finalize_provisional().await?;
            if let Some(meeting) = meeting {
                self.database
                    .update_meeting(&meeting, None, Change::Keep, Change::Clear)
                    .await?;
            }
        }
        if let Some(days) = next.storage.retention_days {
            let removed = self.database.retain_meetings(f64::from(days)).await?;
            let mut failure = None;
            for id in removed {
                self.forget_meeting(&id).await;
                if let Err(error) = self.forget_voice(&id).await {
                    failure.get_or_insert(error);
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
        Ok(())
    }

    async fn save_config(&self, next: &MeetingConfig) -> Result<(), RuntimeError> {
        let file = self.directory.join("settings.json");
        let temporary = self.directory.join("settings.json.tmp");
        let text = serde_json::to_string_pretty(&next.to_value())
            .map_err(|error| RuntimeError(error.to_string()))?;
        crate::exec::spawn_blocking(move || {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(&temporary)?.write_all(text.as_bytes())?;
            std::fs::rename(&temporary, file)
        })
        .await
        .map_err(|_| RuntimeError("Meeting settings write interrupted".into()))?
        .map_err(|error| RuntimeError(error.to_string()))
    }

    pub async fn settled(&self) {
        loop {
            let work = std::mem::take(&mut self.state().work);
            if work.is_empty() {
                return;
            }
            for work in work {
                let _ = work.await;
            }
        }
    }

    pub async fn close(&self) -> Result<(), RuntimeError> {
        let mut closed = self.closed.lock().await;
        if let Some(outcome) = &*closed {
            return outcome.clone();
        }
        self.state().shutdown = true;
        let outcome = self.close_owned_work().await;
        *closed = Some(outcome.clone());
        outcome
    }

    async fn close_owned_work(&self) -> Result<(), RuntimeError> {
        self.state().changing = true;
        let mut failure = self.shutdown_passive().await.err().map(RuntimeError);
        let (active, audio, native) = {
            let mut state = self.state();
            (
                state.active.clone(),
                state.audio.clone(),
                state.native_capture.take(),
            )
        };
        if let Some(native) = native {
            native.stop().await;
        }
        if let Some(active) = active {
            if let Err(error) = self
                .database
                .update_meeting(
                    &active,
                    Some("interrupted"),
                    Change::Keep,
                    Change::Set(
                        "Recording service stopped. Untranscribed volatile audio is not recoverable after restart."
                            .into(),
                    ),
                )
                .await
            {
                failure.get_or_insert(error.into());
            }
            if let Some(audio) = &audio
                && let Err(error) = audio.close().await
            {
                failure.get_or_insert(error.into());
            }
            if let Err(error) = self.finalize_provisional().await {
                failure.get_or_insert(error);
            }
        }
        self.settled().await;
        drop(self.control_turn.lock().await);
        let provider = self.state().provider.take();
        if let Some(provider) = provider {
            provider.dispose().await;
        }
        if let Some(yecho) = self.yecho.clone() {
            let result = crate::exec::spawn_blocking(move || yecho.shutdown())
                .await
                .map_err(|_| RuntimeError("Meeting voice shutdown interrupted".into()))
                .and_then(|out| out.map_err(|error| RuntimeError(error.message.into())));
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        if let Err(error) = self.database.close().await {
            failure.get_or_insert(error.into());
        }
        failure.map_or(Ok(()), Err)
    }

    pub(super) fn analyze_later(&self, meeting_id: &str, last: bool, reconcile: bool) {
        if !self.intelligence.generates() {
            return;
        }
        let analysis = self.intelligence.analyze(meeting_id, last, reconcile);
        self.schedule_checked(meeting_id, async move { analysis.wait().await });
    }

    fn schedule_checked(
        &self,
        meeting_id: &str,
        work: impl Future<Output = Result<(), String>> + Send + 'static,
    ) {
        let (intelligence, meeting) = (self.intelligence.clone(), meeting_id.to_owned());
        self.schedule(async move {
            if work.await.is_err()
                && matches!(
                    intelligence.state(&meeting)["error"].as_str(),
                    None | Some(super::intelligence::RETRYABLE)
                )
            {
                intelligence.fail(
                    &meeting,
                    "Meeting processing failed; retained evidence is available. Retry explicitly.",
                );
            }
        });
    }

    pub async fn create_session(
        &self,
        parent: Option<String>,
        model: AnalysisModel,
    ) -> Result<String, RuntimeError> {
        (self.create_session)(parent, model)
            .await
            .map_err(RuntimeError)
    }

    pub async fn update_owner_settings(&self, update: &Update) -> Result<(), RuntimeError> {
        let _turn = self.control_turn.lock().await;
        if self.state().shutdown {
            return fail("Meeting runtime is closing");
        }
        let mut next = self.config();
        if let Some(model) = &update.ask_model {
            next.analysis.ask_model = model.clone();
        }
        if let Some(knowledge) = &update.knowledge {
            next.knowledge.mcp_enabled = knowledge.mcp_enabled;
            next.knowledge.bindings = knowledge.bindings.clone();
        }
        self.save_config(&next).await?;
        self.state().config = next.clone();
        self.intelligence.configure(intelligence_settings(&next));
        Ok(())
    }

    fn schedule(&self, work: impl Future<Output = ()> + Send + 'static) {
        let handle = crate::exec::spawn(work);
        let mut state = self.state();
        state.work.retain(|work| !work.is_finished());
        state.work.push(handle);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

fn intelligence_settings(config: &MeetingConfig) -> Settings {
    Settings {
        bindings: if config.knowledge.mcp_enabled {
            config
                .knowledge
                .bindings
                .iter()
                .filter(|binding| binding.enabled)
                .cloned()
                .collect()
        } else {
            Vec::new()
        },
        max_characters: config.analysis.max_characters as usize,
        retrieval_ttl: Duration::from_millis(u64::from(config.knowledge.retrieval_ttl)),
    }
}

fn chat_speaker(sender: Option<&str>) -> String {
    let collapsed = sender
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let capped: String = collapsed.chars().take(48).collect();
    match capped.trim() {
        "" => "chat:participant".into(),
        name => format!("chat:{name}"),
    }
}

fn record(value: &Value) -> Result<JsonValue, ycoding_store::Error> {
    to_store(value).map_err(|_| ycoding_store::Error::Rejected("meeting record is not valid JSON"))
}

fn job_record(
    id: &str,
    meeting_id: &str,
    status: &str,
    attempts: u64,
    error: Option<&str>,
) -> Value {
    let mut job = json!({
        "id": id,
        "meetingID": meeting_id,
        "kind": "transcription",
        "status": status,
        "attempts": attempts,
        "updatedAt": now(),
    });
    if let Some(error) = error {
        job["error"] = json!(error);
    }
    job
}

fn parse_control(value: &Value) -> Result<Control, RuntimeError> {
    let invalid = || RuntimeError(INVALID_COMMAND.into());
    let map = value.as_object().ok_or_else(invalid)?;
    let text = |name: &str, limit: usize| -> Result<Option<String>, RuntimeError> {
        match map.get(name) {
            None => Ok(None),
            Some(Value::String(text)) if text.encode_utf16().count() <= limit => {
                Ok(Some(text.clone()))
            }
            Some(_) => Err(invalid()),
        }
    };
    let literal = |name: &str| -> Result<bool, RuntimeError> {
        match map.get(name) {
            None => Ok(false),
            Some(Value::Bool(true)) => Ok(true),
            Some(_) => Err(invalid()),
        }
    };
    const KEYS: [&str; 13] = [
        "action",
        "meetingID",
        "sessionID",
        "title",
        "proposalID",
        "findingID",
        "segmentID",
        "model",
        "text",
        "config",
        "authorized",
        "confirmed",
        "meet",
    ];
    if map.keys().any(|key| !KEYS.contains(&key.as_str())) {
        return Err(invalid());
    }
    let action = ACTIONS
        .iter()
        .find(|candidate| map.get("action").and_then(Value::as_str) == Some(**candidate))
        .ok_or_else(invalid)?;
    let proposal_id = text("proposalID", 200)?;
    Ok(Control {
        action,
        proposal_id,
        meeting_id: text("meetingID", 200)?,
        session_id: text("sessionID", 200)?,
        title: text("title", 200)?,
        finding_id: text("findingID", 200)?,
        segment_id: text("segmentID", 200)?,
        model: text("model", 200)?,
        text: text("text", 8000)?,
        config: map.get("config").cloned(),
        authorized: literal("authorized")?,
        confirmed: literal("confirmed")?,
        meet: text("meet", 512)?,
    })
}

fn technical_terms(text: &str) -> Vec<String> {
    let characters = text.chars().collect::<Vec<_>>();
    let word = |character: char| character.is_ascii_alphanumeric() || "._-".contains(character);
    let mut terms = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        if !characters[index].is_ascii_alphabetic() {
            index += 1;
            continue;
        }
        let end = characters[index + 1..]
            .iter()
            .take(60)
            .take_while(|character| word(**character))
            .count();
        if end == 0 {
            index += 1;
            continue;
        }
        terms.push(characters[index..=index + end].iter().collect());
        index += end + 1;
    }
    terms
}
