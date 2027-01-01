use super::BoxFuture;
use super::ask::Questions;
use super::bridge::{
    Bridge, CallbackFailed, CaptureMessage, ChatNote, ChatOutcome, Handlers, Options, ViewAssets,
};
use super::config::MeetingConfig;
use super::discovery::{Descriptor, RuntimeLock, publish_descriptor, remove_descriptor};
use super::history;
use super::intelligence::{Generate, Mcp, from_generator};
use super::owner::{Catalog, Outcome, OwnerSettings, Update};
use super::runtime::{
    HEARTBEAT_TIMEOUT, MeetingRuntime, ProviderFactory, RuntimeOptions, SessionFactory,
};
use super::store::MeetingDatabase;
use super::yecho::YechoHost;
use crate::exec::TaskHandle;
use crate::resources::credential;
use crate::session::analysis::{Analysis, Generator};
use crate::tools::registry::{Registration, RegistrationError, Registry};
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Value, json};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SETTINGS: &str = "settings.json";
const DATABASE: &str = "meetings.redb";
const MAX_ERROR_UNITS: usize = 300;
pub const EXPIRY_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceError(pub String);

impl fmt::Display for ServiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ServiceError {}

fn failed(error: impl fmt::Display) -> ServiceError {
    ServiceError(error.to_string())
}

pub struct ServiceOptions {
    pub directory: PathBuf,
    pub config: MeetingConfig,
    pub create_session: SessionFactory,
    pub provider_factory: Option<ProviderFactory>,
    pub generate: Option<Generate>,
    pub generator: Option<Arc<Generator>>,
    pub analysis: Option<Arc<Analysis>>,
    pub mcp: Option<Arc<dyn Mcp>>,
    pub catalog: Option<Catalog>,
    pub yecho_credentials: Option<credential::Service>,
    pub yecho_audio_sink: Option<Arc<dyn super::yecho::PrivateAudioSink>>,
    pub yecho_system_voice: Option<Arc<dyn super::yecho::SystemVoice>>,
    pub yecho_options: yecho_sdk::Options,
    pub assets: ViewAssets,
    pub heartbeat_timeout: Duration,
    pub expiry_interval: Duration,
}

impl ServiceOptions {
    pub fn new(directory: PathBuf, config: MeetingConfig, create_session: SessionFactory) -> Self {
        Self {
            directory,
            config,
            create_session,
            provider_factory: None,
            generate: None,
            generator: None,
            analysis: None,
            mcp: None,
            catalog: None,
            yecho_credentials: None,
            yecho_audio_sink: None,
            yecho_system_voice: None,
            yecho_options: yecho_sdk::Options::default(),
            assets: ViewAssets::default(),
            heartbeat_timeout: HEARTBEAT_TIMEOUT,
            expiry_interval: EXPIRY_INTERVAL,
        }
    }
}

struct CaptureActivity {
    last_seen: Mutex<Option<Instant>>,
    wake: maitake_sync::WaitQueue,
}

impl CaptureActivity {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            last_seen: Mutex::new(None),
            wake: maitake_sync::WaitQueue::new(),
        })
    }

    fn note_active(&self) {
        let mut state = self
            .last_seen
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let was_idle = state.is_none();
        *state = Some(Instant::now());
        drop(state);
        if was_idle {
            self.wake.wake();
        }
    }

    fn note_inactive(&self) {
        let mut state = self
            .last_seen
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.take().is_some() {
            drop(state);
            self.wake.wake();
        }
    }
}

struct RuntimeHandlers {
    runtime: Arc<MeetingRuntime>,
    questions: Option<Arc<Questions>>,
    owner: Option<OwnerSettings>,
    activity: Arc<CaptureActivity>,
}

impl Handlers for RuntimeHandlers {
    fn host_key(&self) -> Option<String> {
        self.runtime.host_key()
    }
    fn control(&self, input: Value) -> BoxFuture<'_, Result<Value, CallbackFailed>> {
        Box::pin(async move {
            let stopping = input.get("action").and_then(Value::as_str) == Some("stop");
            let outcome = self.runtime.control(input).await;
            if stopping && outcome.is_ok() {
                self.activity.note_inactive();
            }
            Ok(outcome.unwrap_or_else(|error| json!({ "error": truncate(&error.0) })))
        })
    }

    fn capture(&self, input: CaptureMessage) -> BoxFuture<'_, Result<Value, CallbackFailed>> {
        Box::pin(async move {
            let liveness = matches!(
                input,
                CaptureMessage::Start { .. }
                    | CaptureMessage::StartNative { .. }
                    | CaptureMessage::Confirm { .. }
                    | CaptureMessage::Heartbeat { .. }
            );
            let stopping = matches!(input, CaptureMessage::Stop { .. });
            let result = self
                .runtime
                .capture(input)
                .await
                .map_err(|_| CallbackFailed)?;
            if stopping || result.get("stop") == Some(&Value::Bool(true)) {
                if !self.runtime.capturing() {
                    self.activity.note_inactive();
                }
            } else if liveness && result.get("accepted") == Some(&Value::Bool(true)) {
                self.activity.note_active();
            }
            Ok(result)
        })
    }

    fn view(&self) -> Option<BoxFuture<'_, Result<Value, CallbackFailed>>> {
        Some(Box::pin(async move {
            let runtime = self.runtime.clone();
            let questions = self.questions.clone();
            let mut view = crate::exec::spawn_blocking(move || match questions {
                Some(questions) => questions.state(),
                None => runtime.status(None).map_err(|error| error.0),
            })
            .await
            .map_err(|_| CallbackFailed)?
            .map_err(|_| CallbackFailed)?;
            if let Some(offer) = self.runtime.host_offer()
                && offer["meetingID"] == view["meeting"]["id"]
            {
                view["audio"]["offer"] = offer;
            }
            Ok(view)
        }))
    }

    fn ask(&self, question: String) -> Option<BoxFuture<'_, Result<Value, CallbackFailed>>> {
        let questions = self.questions.clone()?;
        Some(Box::pin(async move { Ok(questions.ask(question).await) }))
    }

    fn chat_note(
        &self,
        note: ChatNote,
    ) -> Option<BoxFuture<'_, Result<ChatOutcome, CallbackFailed>>> {
        Some(Box::pin(async move {
            self.runtime
                .add_chat_note(note)
                .await
                .map_err(|_| CallbackFailed)
        }))
    }

    fn associate_meet(
        &self,
        code: Option<String>,
    ) -> Option<BoxFuture<'_, Result<bool, CallbackFailed>>> {
        Some(Box::pin(async move {
            self.runtime
                .associate_meet(code)
                .await
                .map_err(|_| CallbackFailed)
        }))
    }

    fn owner_read(&self) -> Option<BoxFuture<'_, Result<Value, CallbackFailed>>> {
        let owner = self.owner.as_ref()?;
        Some(Box::pin(async move {
            owner.read().await.map_err(|_| CallbackFailed)
        }))
    }

    fn owner_update(
        &self,
        update: Update,
    ) -> Option<BoxFuture<'_, Result<Outcome, CallbackFailed>>> {
        let owner = self.owner.as_ref()?;
        Some(Box::pin(async move {
            owner.update(update).await.map_err(|_| CallbackFailed)
        }))
    }
}

struct Parts {
    runtime: Arc<MeetingRuntime>,
    questions: Option<Arc<Questions>>,
    bridge: Bridge,
    expiry: TaskHandle<()>,
    stop_expiry: watch::Sender<bool>,
}

pub struct MeetingService {
    runtime: Arc<MeetingRuntime>,
    questions: Option<Arc<Questions>>,
    registrations: Mutex<Vec<Registration>>,
    bridge: Bridge,
    lock: RuntimeLock,
    directory: PathBuf,
    expiry: TaskHandle<()>,
    stop_expiry: watch::Sender<bool>,
}

impl MeetingService {
    pub async fn start(options: ServiceOptions) -> Result<Self, ServiceError> {
        let lock = RuntimeLock::acquire(&options.directory).map_err(failed)?;
        let directory = options.directory.clone();
        match Self::launch(options).await {
            Ok(parts) => Ok(Self {
                runtime: parts.runtime,
                questions: parts.questions,
                registrations: Mutex::new(Vec::new()),
                bridge: parts.bridge,
                lock,
                directory,
                expiry: parts.expiry,
                stop_expiry: parts.stop_expiry,
            }),
            Err(error) => {
                let _ = remove_descriptor(&directory);
                let _ = lock.release();
                Err(error)
            }
        }
    }

    async fn launch(options: ServiceOptions) -> Result<Parts, ServiceError> {
        let config = saved_config(&options.directory, options.config)?;
        let database = MeetingDatabase::open(&options.directory.join(DATABASE)).map_err(failed)?;
        if let Some(analysis) = &options.analysis {
            for meeting in database.list_meetings("", 10_000).map_err(failed)? {
                let Some(session) = meeting["sessionID"].as_str() else {
                    continue;
                };
                let Ok(id) = ycoding_schema::session::Id::new(session) else {
                    continue;
                };
                if let Some(generator) = options.generator.as_ref()
                    && !generator.owns(&id).await
                {
                    continue;
                }
                analysis.register(id);
            }
        }
        let generate = options.generate.clone().or_else(|| {
            options
                .generator
                .as_ref()
                .map(|generator| from_generator(generator.clone()))
        });
        let directory = options.directory.clone();
        let db = database.clone();
        let yecho = match crate::exec::spawn_blocking(move || {
            YechoHost::open_with(
                directory,
                db,
                options.yecho_credentials,
                options.yecho_audio_sink,
                options.yecho_system_voice,
                options.yecho_options,
            )
            .map_err(failed)
        })
        .await
        .map_err(|_| failed("Meeting voice initialization interrupted"))
        .and_then(std::convert::identity)
        {
            Ok(host) => Some(Arc::new(host)),
            Err(error) => {
                let _ = database.close().await;
                return Err(error);
            }
        };
        let runtime = match MeetingRuntime::with_sessions_and_yecho(
            RuntimeOptions {
                directory: options.directory.clone(),
                database: database.clone(),
                config,
                create_session: options.create_session,
                provider_factory: options.provider_factory,
                heartbeat_timeout: options.heartbeat_timeout,
                generate: options.generate,
                mcp: options.mcp.clone(),
            },
            options.generator,
            yecho.clone(),
        )
        .await
        {
            Ok(runtime) => runtime,
            Err(error) => {
                if let Some(host) = yecho {
                    let _ = crate::exec::spawn_blocking(move || host.shutdown()).await;
                }
                let _ = database.close().await;
                return Err(failed(error));
            }
        };
        let questions = generate.map(|generate| Questions::new(runtime.clone(), generate));
        let owner = options
            .catalog
            .map(|catalog| OwnerSettings::new(runtime.clone(), catalog, options.mcp));
        let activity = CaptureActivity::new();
        let bridge = match start_bridge(
            &runtime,
            questions.clone(),
            owner,
            activity.clone(),
            options.assets,
            &options.directory,
        )
        .await
        {
            Ok(bridge) => bridge,
            Err(error) => {
                let _ = runtime.close().await;
                return Err(error);
            }
        };
        let (stop_expiry, stopped) = watch::channel(false);
        let expiry = crate::exec::spawn(expire(
            runtime.clone(),
            activity,
            stopped,
            options.heartbeat_timeout,
            options.expiry_interval,
        ));
        Ok(Parts {
            runtime,
            questions,
            bridge,
            expiry,
            stop_expiry,
        })
    }

    pub fn runtime(&self) -> &Arc<MeetingRuntime> {
        &self.runtime
    }

    pub fn yecho(&self) -> Option<&Arc<YechoHost>> {
        self.runtime.yecho()
    }

    pub fn url(&self) -> &str {
        self.bridge.url()
    }

    pub fn view_url(&self) -> String {
        self.bridge.view_url()
    }

    pub fn register_history(&self, registry: &Registry) -> Result<(), RegistrationError> {
        let registration = history::register(registry, self.runtime.database().clone())?;
        self.registrations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(registration);
        Ok(())
    }

    pub async fn shutdown(self) -> Result<(), ServiceError> {
        let _ = self.stop_expiry.send(true);
        let _ = self.expiry.await;
        self.bridge.close().await;
        if let Some(questions) = &self.questions {
            questions.settled().await;
        }
        let closed = self.runtime.close().await.map_err(failed);
        drop(self.registrations);
        let descriptor = match remove_descriptor(&self.directory) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(failed(error)),
            _ => Ok(()),
        };
        let released = self.lock.release().map_err(failed);
        closed.and(descriptor).and(released)
    }
}

async fn start_bridge(
    runtime: &Arc<MeetingRuntime>,
    questions: Option<Arc<Questions>>,
    owner: Option<OwnerSettings>,
    activity: Arc<CaptureActivity>,
    assets: ViewAssets,
    directory: &Path,
) -> Result<Bridge, ServiceError> {
    let token = crate::platform::random::<32>()
        .map_err(failed)?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let mut options = Options::new(token.clone());
    options.assets = assets;
    let bridge = Bridge::start(
        options,
        Arc::new(RuntimeHandlers {
            runtime: runtime.clone(),
            questions,
            owner,
            activity,
        }),
    )
    .await
    .map_err(failed)?;
    let descriptor = Descriptor {
        url: bridge.url().to_owned(),
        token,
        pid: u64::from(std::process::id()),
    };
    if let Err(error) = publish_descriptor(directory, &descriptor) {
        bridge.close().await;
        return Err(failed(error));
    }
    Ok(bridge)
}

async fn expire(
    runtime: Arc<MeetingRuntime>,
    activity: Arc<CaptureActivity>,
    mut stopped: watch::Receiver<bool>,
    heartbeat_timeout: Duration,
    interval: Duration,
) {
    loop {
        let mut woke = std::pin::pin!(activity.wake.wait());
        let _ = woke.as_mut().subscribe();
        let last_seen = *activity
            .last_seen
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(seen) = last_seen else {
            let stop = stopped.wait_for(|stopped| *stopped).fuse();
            let woke = woke.fuse();
            futures_util::pin_mut!(stop, woke);
            let finished = futures_util::select! {
                _ = stop => true,
                _ = woke => false,
            };
            if finished {
                return;
            }
            continue;
        };
        let due = seen + heartbeat_timeout;
        let now = Instant::now();
        if now < due {
            let stop = stopped.wait_for(|stopped| *stopped).fuse();
            let woke = woke.fuse();
            let sleep = crate::exec::sleep_until(due + Duration::from_millis(1)).fuse();
            futures_util::pin_mut!(stop, woke, sleep);
            let finished = futures_util::select! {
                _ = stop => true,
                _ = woke => false,
                _ = sleep => false,
            };
            if finished {
                return;
            }
            continue;
        }
        let _ = runtime.expire_capture(Instant::now()).await;
        if !runtime.capturing() {
            let mut state = activity
                .last_seen
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if *state == Some(seen) {
                *state = None;
            }
            continue;
        }
        let retry = interval
            .min(heartbeat_timeout)
            .max(Duration::from_millis(10));
        let stop = stopped.wait_for(|stopped| *stopped).fuse();
        let woke = woke.fuse();
        let sleep = crate::exec::sleep(retry).fuse();
        futures_util::pin_mut!(stop, woke, sleep);
        let finished = futures_util::select! {
            _ = stop => true,
            _ = woke => false,
            _ = sleep => false,
        };
        if finished {
            return;
        }
    }
}

pub fn saved_config(
    directory: &Path,
    fallback: MeetingConfig,
) -> Result<MeetingConfig, ServiceError> {
    match std::fs::read_to_string(directory.join(SETTINGS)) {
        Ok(text) => {
            let value = serde_json::from_str(&text)
                .map_err(|_| ServiceError("Meeting settings are not valid JSON".into()))?;
            MeetingConfig::parse(&value).map_err(failed)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(fallback),
        Err(error) => Err(failed(error)),
    }
}

fn truncate(message: &str) -> String {
    let mut units = 0;
    message
        .chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= MAX_ERROR_UNITS
        })
        .collect()
}
