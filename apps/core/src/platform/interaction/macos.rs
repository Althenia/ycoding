use super::{
    Authority, Capabilities, ConsentError, Driver, Error, Fence, Native, Operation, Source, now,
    refused, text, uuid, validation,
};
use crate::{exec::TaskHandle, platform::computer::Future};
use futures_channel::oneshot;
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub const APPLICATION: &str = "YCoding Interaction.app";
pub const BUNDLE_ID: &str = "app.ycoding.interaction";
pub const EXECUTABLE: &str = "ycoding-interaction";
const HELPER_VERSION: u32 = 3;
const HELPER_LIVE_VERSION: u32 = 4;
pub const SIGNING_SHA1: &str = "f1e7c84dcbf980e9bfd3aa046f56111796a7d363";
pub fn login_agent(application: &Path, enabled: bool) -> Result<bool, Error> {
    if !enabled {
        return Ok(false);
    }
    std::process::Command::new(application.join("Contents/MacOS").join(EXECUTABLE))
        .args(["--login-agent", "register"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()
        .filter(|status| status.success())
        .map(|_| true)
        .ok_or(Error("unavailable"))
}
pub struct IsolatedConsent {
    link: Arc<Link>,
    candidate: String,
}
impl IsolatedConsent {
    pub fn cancelled(&self) -> watch::Receiver<bool> {
        self.link.cancel.subscribe()
    }
    pub async fn bind(&self, lease: &str, cancel: watch::Receiver<bool>) -> Result<bool, Error> {
        let reply = self
            .link
            .request(
                "bindIsolated",
                json!({"candidateID":self.candidate,"lease":lease}),
                cancel,
            )
            .await?;
        Ok(
            text(&reply, "candidateID").eq_ignore_ascii_case(&self.candidate)
                && text(&reply, "lease").eq_ignore_ascii_case(lease),
        )
    }
    pub async fn close(&self) -> Result<(), Error> {
        self.link.close();
        self.link.join().await
    }
}
pub type Verify = Arc<dyn Fn(String, watch::Receiver<bool>) -> Future<'static, bool> + Send + Sync>;
pub struct Options {
    pub application: PathBuf,
    pub executable: PathBuf,
    pub verify: Verify,
}
enum Launcher {
    Bundle,
    Executable,
}
type PillAction = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

pub struct Adapter {
    pill_action: std::sync::OnceLock<PillAction>,
    options: Options,
    launcher: Launcher,
    pill: Mutex<Option<IdlePill>>,
    admit: super::admission::Submit,
    native: Mutex<Option<Native>>,
    offers: Mutex<HashMap<String, Offer>>,
    claims: Mutex<HashMap<String, Arc<Claim>>>,
    prepared: Mutex<HashMap<String, (Arc<Claim>, Value)>>,
    identities: Mutex<HashMap<WindowIdentity, String>>,
    approving: Mutex<HashSet<String>>,
    tasks: Mutex<Vec<TaskHandle<()>>>,
    cancel: watch::Sender<bool>,
    capabilities: Mutex<Option<Capabilities>>,
}
struct IdlePill {
    session: String,
    control: super::Control,
    link: Arc<Link>,
    first: Option<Value>,
}

impl Authority {
    fn mac_adapter(&self) -> Option<Arc<Adapter>> {
        self.platforms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()?
            .macos
            .clone()
    }

    pub async fn register_login_agent(&self) -> Result<(), Error> {
        let adapter = self.mac_adapter().ok_or(Error("unavailable"))?;
        if !adapter.preflight(adapter.subscribe_cancel()).await {
            return Err(Error("unavailable"));
        }
        crate::exec::spawn_blocking(move || {
            if *adapter.cancel.borrow() {
                return Err(Error("stopped"));
            }
            login_agent(&adapter.options.application, true).map(drop)
        })
        .await
        .map_err(|_| Error("unavailable"))?
    }

    pub fn update_pill(&self, session: &str, generation: &str) {
        let Some(adapter) = self.mac_adapter() else {
            return;
        };
        let (lease, view) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state
                .entries
                .get(session)
                .filter(|entry| entry.current(generation) && entry.key == "macos")
            else {
                return;
            };
            let Some(lease) = entry.lease.clone() else {
                return;
            };
            (lease, entry.view())
        };
        let Some(claim) = adapter
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&lease)
            .cloned()
        else {
            return;
        };
        if !claim.link.live.load(Ordering::Acquire) {
            return;
        }
        let task = &view["task"];
        let decision = task["pendingDecisions"].as_u64().unwrap_or_default() > 0;
        let (phase, message) = if decision {
            ("waiting", "Review the confirmation to continue")
        } else if view["state"] == "paused" {
            (
                "waiting",
                match text(&view, "reason") {
                    "planner_offline" => "Planner offline. Reconnect and resume.",
                    "permission" => "Check access in System Settings.",
                    _ => "Paused. Resume when ready.",
                },
            )
        } else if let Some(summary) = task["summary"].as_str().filter(|s| !s.is_empty()) {
            (
                if task["outcome"] == "verified" {
                    "done"
                } else if task["outcome"] == "unverified" {
                    "failed"
                } else {
                    "reading"
                },
                summary,
            )
        } else if let Some(step) = task["step"].as_str() {
            ("acting", step)
        } else {
            return;
        };
        let status = json!({"phase":phase,"text":message.chars().filter(|c| !c.is_control()).take(160).collect::<String>(),"decision":decision});
        if claim
            .update
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(status)
            .is_some()
        {
            return;
        }
        crate::exec::spawn(async move {
            loop {
                let Some(status) = claim
                    .update
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                else {
                    return;
                };
                let result = claim
                    .link
                    .request(
                        "status",
                        json!({"lease":lease,"status":status}),
                        super::signal(),
                    )
                    .await;
                let mut update = claim.update.lock().unwrap_or_else(|e| e.into_inner());
                if result.is_err() || update.as_ref() == Some(&status) {
                    *update = None;
                    return;
                }
            }
        })
        .detach();
    }

    pub fn first_spoken(
        self: &Arc<Self>,
        session: &str,
        request: &str,
        instruction: &str,
    ) -> Result<(), Error> {
        if !matches!(instruction.chars().count(), 1..=4096)
            || instruction.trim().is_empty()
            || instruction.chars().any(char::is_control)
            || self.speech().input == super::planner::SpeechInput::Off
        {
            return Err(Error("invalid"));
        }
        self.first_instruction(
            session,
            None,
            json!({"requestID":request,"instruction":instruction,"spoken":true}),
        )
    }
    fn first_instruction(
        self: &Arc<Self>,
        session: &str,
        connection: Option<&str>,
        event: Value,
    ) -> Result<(), Error> {
        let adapter = self.mac_adapter().ok_or(Error("unsupported"))?;
        let mut idle = adapter.pill.lock().unwrap_or_else(|e| e.into_inner());
        let pill = idle
            .as_mut()
            .filter(|p| {
                p.session == session
                    && p.first.is_none()
                    && !*p.link.cancel.borrow()
                    && connection.is_none_or(|g| p.link.generation == g)
            })
            .ok_or(Error("stale"))?;
        if !matches!(
            text(&self.status(session), "state"),
            "unavailable" | "stopped"
        ) {
            return Err(Error("busy"));
        }
        let status = self.request_control(session, json!({"platform":"macos"}), pill.control)?;
        if status["state"] != "pending" {
            return Err(Error("busy"));
        }
        pill.first = Some(event);
        Ok(())
    }
    pub async fn pill_audio(
        &self,
        session: &str,
        generation: Option<&str>,
        phase: &str,
        caption: &str,
        level: Option<f64>,
    ) -> Result<(), Error> {
        let phase = if phase == "preparing" {
            "waiting"
        } else {
            phase
        };
        if !matches!(
            phase,
            "waiting" | "listening" | "speaking" | "idle" | "failed"
        ) || caption.chars().count() > 160
            || caption.chars().any(char::is_control)
            || level.is_some_and(|v| !(0.0..=1.0).contains(&v))
        {
            return Err(Error("invalid"));
        }
        let adapter = self.mac_adapter().ok_or(Error("unsupported"))?;
        let mut body = json!({"status":{"phase":phase,"text":caption,"level":level,"voice":true}});
        let link = if let Some(generation) = generation {
            let lease = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let entry = state
                    .entries
                    .get(session)
                    .filter(|e| e.key == "macos" && e.current(generation))
                    .ok_or(Error("stale"))?;
                if entry.pending_decisions() > 0
                    || (entry.control != super::Control::Background
                        && entry.status["state"] == "paused")
                {
                    return Err(Error("busy"));
                }
                entry.lease.clone().ok_or(Error("stale"))?
            };
            body["lease"] = json!(lease);
            adapter
                .claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&lease)
                .map(|c| c.link.clone())
        } else {
            adapter
                .pill
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .filter(|p| p.session == session && p.first.is_none())
                .map(|p| p.link.clone())
        }
        .ok_or(Error("stale"))?;
        link.request("status", body, adapter.cancel.subscribe())
            .await
            .map_err(|_| Error("unavailable"))?;
        Ok(())
    }
    pub fn close_idle_pill(&self, session: &str) {
        if let Some(adapter) = self.mac_adapter()
            && let Some(idle) = adapter
                .pill
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take_if(|p| p.session == session)
        {
            idle.link.close();
        }
    }
    pub fn revealed_pill(&self, session: &str) -> Option<String> {
        self.mac_adapter()?
            .pill
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|p| p.session == session && !*p.link.cancel.borrow())
            .map(|p| p.link.generation.clone())
    }
    pub fn has_pill(&self) -> bool {
        self.mac_adapter().is_some_and(|adapter| {
            adapter
                .capabilities
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|c| c.attended || c.show_me)
        })
    }

    pub async fn reveal_pill(&self, session: &str, control: super::Control) -> Result<(), Error> {
        let adapter = self.mac_adapter().ok_or(Error("unsupported"))?;
        if !matches!(control, super::Control::Attended | super::Control::ShowMe)
            || !adapter
                .claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        {
            return Err(Error("busy"));
        }
        let cached = adapter
            .pill
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let link = adapter
            .take_or_start(
                cached.and_then(|p| {
                    if p.session == session && p.first.is_none() {
                        Some(p.link)
                    } else {
                        p.link.close();
                        None
                    }
                }),
                adapter.cancel.subscribe(),
            )
            .await?;
        if !link.live.load(Ordering::Acquire)
            || link
                .request("reveal", json!({}), adapter.cancel.subscribe())
                .await
                .is_err()
        {
            link.close();
            return Err(Error("unsupported"));
        }
        let mut pill = adapter.pill.lock().unwrap_or_else(|e| e.into_inner());
        if *adapter.cancel.borrow() || pill.is_some() {
            link.close();
            return Err(Error("busy"));
        }
        *pill = Some(IdlePill {
            session: session.into(),
            control,
            link,
            first: None,
        });
        Ok(())
    }
}

struct Offer {
    first: Option<Value>,
    request: Value,
    windows: HashMap<String, (Value, Value)>,
    link: Option<Arc<Link>>,
}
impl Drop for Offer {
    fn drop(&mut self) {
        if let Some(link) = self.link.take() {
            link.close();
        }
    }
}
struct Claim {
    target: Value,
    window: Value,
    control: Option<String>,
    lease: String,
    link: Arc<Link>,
    state: Mutex<ClaimState>,
    streaming: AtomicBool,
    update: Mutex<Option<Value>>,
}
#[derive(Clone, PartialEq, Eq)]
struct ObservedControl {
    path: String,
    actionable: bool,
}

#[derive(Default)]
struct ClaimState {
    last: u64,
    revision: Option<(u64, String, HashMap<String, ObservedControl>)>,
    elements: HashMap<String, String>,
    paused: Option<String>,
    confirmation: Option<(Value, u64, Value, String, u64)>,
}
impl Adapter {
    pub async fn confirm_isolated(
        self: &Arc<Self>,
        request: Value,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<IsolatedConsent>, Error> {
        if request["expiresAt"]
            .as_u64()
            .is_none_or(|v| v <= now() || v > now() + 60000)
        {
            return Ok(None);
        }
        let Ok(link) = self.start(cancel.clone()).await else {
            return Ok(None);
        };
        let result = link
            .request("confirmIsolated", json!({"isolated":request}), cancel)
            .await;
        if result.as_ref().is_ok_and(|v| {
            v["consent"] == "approved"
                && text(v, "candidateID").eq_ignore_ascii_case(text(&request, "candidateID"))
        }) {
            return Ok(Some(IsolatedConsent {
                link,
                candidate: text(&request, "candidateID").into(),
            }));
        }
        link.close();
        link.join().await?;
        Ok(None)
    }
    pub fn installed(application: PathBuf, certificate_sha1: &str) -> Result<Arc<Self>, Error> {
        if !cfg!(target_os = "macos")
            || !application.is_absolute()
            || application.file_name().is_none_or(|n| n != APPLICATION)
            || certificate_sha1.len() != 40
            || !certificate_sha1.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(Error("unavailable"));
        }
        let requirement = format!(
            "=identifier \"{BUNDLE_ID}\" and certificate leaf = H\"{}\"",
            certificate_sha1.to_ascii_lowercase()
        );
        let verify: Verify = Arc::new(move |subject, mut cancel| {
            let requirement = requirement.clone();
            Box::pin(async move {
                crate::exec::spawn_local(async move {
                    let mut command = compio::process::Command::new("/usr/bin/codesign");
                    command.args([
                        "--verify",
                        "--strict",
                        "--verbose=1",
                        "-R",
                        &requirement,
                        &subject,
                    ]);
                    let _ = command.stdin(std::process::Stdio::null());
                    let _ = command.stdout(std::process::Stdio::null());
                    let _ = command.stderr(std::process::Stdio::null());
                    let Ok(child) = command.spawn() else {
                        return false;
                    };
                    #[cfg(unix)]
                    struct KillOnDrop(Option<u32>);
                    #[cfg(unix)]
                    impl Drop for KillOnDrop {
                        fn drop(&mut self) {
                            if let Some(pid) = self.0.take() {
                                unsafe {
                                    libc::kill(pid as i32, libc::SIGKILL);
                                }
                            }
                        }
                    }
                    #[cfg(unix)]
                    let mut guard = KillOnDrop(Some(child.id()));
                    let mut wait_fut = pin!(child.wait().fuse());
                    let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
                    futures_util::select! {
                        result = wait_fut => {
                            #[cfg(unix)]
                            {
                                guard.0 = None;
                            }
                            result.is_ok_and(|s| s.success())
                        }
                        _ = cancel_fut => false,
                    }
                })
                .await
                .unwrap_or(false)
            })
        });
        let executable = application.join("Contents/MacOS").join(EXECUTABLE);
        Ok(Self::with_launcher(
            Options {
                application,
                executable,
                verify,
            },
            Launcher::Bundle,
        ))
    }
    pub fn new(options: Options) -> Arc<Self> {
        Self::with_launcher(options, Launcher::Executable)
    }
    fn with_launcher(options: Options, launcher: Launcher) -> Arc<Self> {
        Arc::new(Self {
            options,
            launcher,
            pill_action: std::sync::OnceLock::new(),
            pill: Mutex::new(None),
            admit: super::admission::submit,
            native: Mutex::new(None),
            offers: Mutex::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
            prepared: Mutex::new(HashMap::new()),
            identities: Mutex::new(HashMap::new()),
            approving: Mutex::new(HashSet::new()),
            tasks: Mutex::new(vec![]),
            cancel: watch::channel(false).0,
            capabilities: Mutex::new(None),
        })
    }
    pub fn mount(self: &Arc<Self>, authority: &Arc<Authority>) -> Result<Native, Error> {
        let native = authority.register("macos", Arc::new(MacDriver(Arc::downgrade(self))))?;
        let mut events = native.subscribe().ok_or(Error("unavailable"))?;
        *self.native.lock().unwrap_or_else(|e| e.into_inner()) = Some(native.clone());
        let weak = Arc::downgrade(self);
        let mut cancel = self.cancel.subscribe();
        let channel = native.clone();
        let task = crate::exec::spawn(async move {
            loop {
                enum LoopEvent {
                    Cancel,
                    Event(Result<(String, Value), async_broadcast::RecvError>),
                }
                let event = {
                    let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
                    let mut recv_fut = pin!(events.recv().fuse());
                    futures_util::select! {
                        _ = cancel_fut => LoopEvent::Cancel,
                        event = recv_fut => LoopEvent::Event(event),
                    }
                };
                match event {
                    LoopEvent::Cancel => break,
                    LoopEvent::Event(Ok((key, request))) if key == "macos" => {
                        let Some(adapter) = weak.upgrade() else {
                            break;
                        };
                        let native = channel.clone();
                        let id = text(&request, "candidateID").to_owned();
                        let pending = crate::exec::spawn(async move {
                            let Some(scoped) = native.cancellation(&id) else {
                                return;
                            };
                            let choice = request.clone();
                            let cleanup = adapter.clone();
                            let candidate_id = id.clone();
                            native
                                .consent(&request, scoped, move |targets, scoped| async move {
                                    let selected = adapter
                                        .choose(&choice, &targets, scoped.clone())
                                        .await
                                        .map_err(|_| Error("not_chosen"))?
                                        .ok_or(Error("not_chosen"))?;
                                    if *scoped.borrow() {
                                        return Err(Error("aborted").into());
                                    }
                                    adapter.approve(&id, &selected, scoped).await
                                })
                                .await;
                            cleanup.discard_offer(&candidate_id).await;
                        });
                        if let Some(adapter) = weak.upgrade() {
                            adapter
                                .tasks
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(pending);
                        }
                    }
                    LoopEvent::Event(Ok(_)) => {}
                    LoopEvent::Event(Err(_)) => break,
                }
            }
        });
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(task);
        Ok(native)
    }
    async fn start(self: &Arc<Self>, cancel: watch::Receiver<bool>) -> Result<Arc<Link>, Error> {
        if *self.cancel.borrow() || *cancel.borrow() {
            return Err(Error("stopped"));
        }
        if !self.preflight(cancel.clone()).await {
            return Err(Error("unavailable"));
        }
        let weak = Arc::downgrade(self);
        let event = Arc::new(move |event| {
            if let Some(adapter) = weak.upgrade() {
                adapter.event(event);
            }
        });
        let link = match self.launcher {
            Launcher::Executable => Link::start(&self.options.executable, event).await?,
            #[cfg(target_os = "macos")]
            Launcher::Bundle => {
                Link::launch(
                    self.options.application.clone(),
                    event,
                    cancel.clone(),
                    |args| {
                        crate::platform::computer::macos::run_status_with_timeout(
                            "/usr/bin/open",
                            args,
                            Duration::from_secs(4),
                        )
                    },
                )
                .await?
            }
            #[cfg(not(target_os = "macos"))]
            Launcher::Bundle => return Err(Error("unavailable")),
        };
        if !(self.options.verify)(link.pid.to_string(), cancel.clone()).await {
            link.close();
            link.join().await?;
            return Err(Error("unavailable"));
        }
        let hello = match link
            .request(
                "hello",
                json!({"version":HELPER_VERSION,"maxVersion":HELPER_LIVE_VERSION,"ownerPID":std::process::id()}),
                cancel,
            )
            .await
        {
            Ok(hello) => hello,
            Err(error) => {
                link.close();
                link.join().await?;
                return Err(error.into());
            }
        };
        let capabilities = helper_capabilities(&hello);
        link.session_grants
            .store(hello["sessionGrants"] == true, Ordering::Release);
        link.live
            .store(hello["version"] == HELPER_LIVE_VERSION, Ordering::Release);
        *self.capabilities.lock().unwrap_or_else(|e| e.into_inner()) = Some(capabilities);
        Ok(link)
    }
    pub(super) fn subscribe_cancel(&self) -> watch::Receiver<bool> {
        self.cancel.subscribe()
    }
    pub async fn preflight(&self, cancel: watch::Receiver<bool>) -> bool {
        if *self.cancel.borrow() || *cancel.borrow() {
            return false;
        }
        let executable_path = self.options.executable.clone();
        let opened = crate::exec::spawn_blocking(move || {
            let file = std::fs::File::open(&executable_path)?;
            let metadata = file.metadata()?;
            std::io::Result::Ok((file, metadata))
        })
        .await;
        let Ok(Ok((_file, before))) = opened else {
            return false;
        };
        if !before.is_file()
            || !(self.options.verify)(
                self.options.application.to_string_lossy().into_owned(),
                cancel,
            )
            .await
        {
            return false;
        }
        let Ok(after) = crate::exec::fs::metadata(&self.options.executable).await else {
            return false;
        };
        same_file(&before, &after)
    }
    pub fn on_pill_action(&self, action: PillAction) {
        let _ = self.pill_action.set(action);
    }
    fn event(&self, event: Value) {
        let state = text(&event, "state");
        if matches!(state, "voice" | "settings" | "request") {
            let Some(native) = self
                .native
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            else {
                return;
            };
            let lease = text(&event, "lease").to_ascii_lowercase();
            let owner = if lease.is_empty() {
                let pill = self.pill.lock().unwrap_or_else(|e| e.into_inner());
                pill.as_ref()
                    .filter(|p| {
                        p.link
                            .generation
                            .eq_ignore_ascii_case(text(&event, "generation"))
                            && !*p.link.cancel.borrow()
                    })
                    .map(|p| (p.session.clone(), p.link.generation.clone()))
            } else {
                native.owner(&lease).map(|(_, s, g)| (s, g))
            };
            let Some((session, generation)) = owner else {
                return;
            };
            if state == "request" {
                if let Some(authority) = native.authority.upgrade() {
                    let _ = authority.first_instruction(&session, Some(&generation), event);
                }
                return;
            }
            if let Some(emit) = self.pill_action.get() {
                emit(
                    &session,
                    &generation,
                    if state == "settings" {
                        "settings"
                    } else if event["enabled"] == true {
                        "listen"
                    } else {
                        "end_voice"
                    },
                );
            }
            if lease.is_empty() || state == "settings" {
                return;
            }
        }
        if event["state"] == "shortcut" {
            if let Some(native) = self
                .native
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            {
                native.shortcut();
            }
            return;
        }
        let lease = text(&event, "lease").to_ascii_lowercase();
        if event["state"] == "blocked" {
            if let (Some(native), Some(stopped_at), Some(blocked_at)) = (
                self.native
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
                event["stoppedAt"].as_u64(),
                event["blockedAt"].as_u64(),
            ) {
                native.blocked(&lease, stopped_at, blocked_at);
            }
            return;
        }
        let claim = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&lease)
            .cloned();
        let native = self
            .native
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (Some(claim), Some(native)) = (claim, native) else {
            return;
        };
        match text(&event, "state") {
            "paused" => {
                let reason = text(&event, "reason");
                if validation::pause_reason(reason) {
                    claim.streaming.store(false, Ordering::Release);
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.paused = Some(reason.into());
                    state.revision = None;
                    state.confirmation = None;
                    drop(state);
                    native.pause(&lease, reason);
                }
            }
            "resumed" => {
                claim.state.lock().unwrap_or_else(|e| e.into_inner()).paused = None;
                native.resume(&lease);
            }
            "steer" => self.steer(&native, &claim, event),
            "stopAction" => {
                if let Some((authority, session, generation)) = native.owner(&lease) {
                    authority.stop_action(&session, &generation);
                }
            }
            "pen" | "drawingCleared" | "inhibited" => {}
            "voice" => {
                native.voice(&lease, event["enabled"] == true);
            }
            "userInput" => {
                let (at, quiet_until) = (
                    event["at"].as_u64().unwrap_or_default(),
                    event["quietUntil"].as_u64().unwrap_or_default(),
                );
                crate::exec::spawn(async move {
                    native.user_input(&lease, at, quiet_until).await;
                })
                .detach();
            }
            _ => {
                let retired = native.stop(
                    &lease,
                    if event["state"] == "stopped" {
                        "stopped"
                    } else {
                        "target_lost"
                    },
                );
                if !retired && native.owner(&lease).is_some() {
                    claim.link.close();
                }
            }
        }
    }
    fn steer(&self, native: &Native, claim: &Arc<Claim>, event: Value) {
        let Some((authority, session, generation)) = native.owner(&claim.lease) else {
            return;
        };
        let Ok(id) = event["requestID"]
            .as_str()
            .map(|id| Ok(id.to_lowercase()))
            .unwrap_or_else(uuid)
        else {
            return;
        };
        let instruction = text(&event, "instruction");
        let submit = self.admit;
        let link = claim.link.clone();
        let lease = claim.lease.clone();
        let pending = super::admission::begin(
            &authority,
            &session,
            &generation,
            &id,
            instruction,
            if event["spoken"] == true {
                Source::Spoken
            } else {
                Source::Typed
            },
            submit,
        );
        crate::exec::spawn(async move {
            if pending.await.is_err() && authority.status(&session)["generation"] == generation {
                let _ = link.request("status", json!({"lease":lease,"status":{"phase":"failed","text":"Instruction not confirmed. Check the Session before trying again."}}), super::signal()).await;
            }
        }).detach();
    }
    pub async fn available(self: &Arc<Self>, cancel: watch::Receiver<bool>) -> bool {
        let result = self.start(cancel).await;
        if let Ok(link) = result {
            link.close();
            link.join().await.is_ok()
        } else {
            false
        }
    }
    async fn discard_offer(&self, candidate: &str) {
        let link = self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(candidate)
            .and_then(|mut offer| offer.link.take());
        if let Some(link) = link {
            link.close();
            let _ = link.join().await;
        }
    }
    async fn take_or_start(
        self: &Arc<Self>,
        cached: Option<Arc<Link>>,
        cancel: watch::Receiver<bool>,
    ) -> Result<Arc<Link>, Error> {
        match cached {
            Some(link) if !*link.cancel.borrow() => Ok(link),
            Some(stale) => {
                stale.close();
                let _ = stale.join().await;
                self.start(cancel).await
            }
            None => self.start(cancel).await,
        }
    }
    async fn choose(
        self: &Arc<Self>,
        request: &Value,
        targets: &[Value],
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<String>, Error> {
        let candidate = text(request, "candidateID");
        if request["routineAllowed"] == true {
            return Ok(match targets {
                [target]
                    if target["id"] == request["targetID"]
                        && target["bundleID"] == request["bundleID"] =>
                {
                    Some(text(target, "id").to_owned())
                }
                _ => None,
            });
        }
        let (windows, cached) = {
            let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
            let offer = offers.get_mut(candidate).ok_or(Error("stale"))?;
            let windows = targets
                .iter()
                .map(|t| {
                    offer
                        .windows
                        .get(text(t, "id"))
                        .map(|(_, w)| json!({"id":t["id"],"target":w}))
                })
                .collect::<Option<Vec<_>>>()
                .ok_or(Error("stale"))?;
            let cached =
                if request["purpose"] == "confirm" || windows.is_empty() || windows.len() > 64 {
                    None
                } else {
                    offer.link.take()
                };
            (windows, cached)
        };
        if windows.is_empty() || windows.len() > 64 {
            self.discard_offer(candidate).await;
            return Ok(None);
        }
        if request["purpose"] == "confirm" {
            return Ok(windows
                .first()
                .filter(|t| t["id"] == request["targetID"])
                .map(|t| text(t, "id").into()));
        }
        let link = self.take_or_start(cached, cancel.clone()).await?;
        let result = link
            .request(
                "choose",
                json!({"choices":{"candidateID":request["candidateID"],"sessionID":request["sessionID"],"expiresAt":request["expiresAt"],"windows":windows}}),
                cancel.clone(),
            )
            .await;
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                link.close();
                link.join().await?;
                return Err(error.into());
            }
        };
        let selected = text(&reply, "selected").to_ascii_lowercase();
        let chosen = windows
            .iter()
            .any(|t| t["id"] == selected)
            .then_some(selected);
        if chosen.is_some() && !*cancel.borrow() && !*self.cancel.borrow() && !*link.cancel.borrow()
        {
            let (stored, replaced) = {
                let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(offer) = offers.get_mut(candidate) {
                    (true, offer.link.replace(link.clone()))
                } else {
                    (false, None)
                }
            };
            if let Some(prev) = replaced {
                prev.close();
                let _ = prev.join().await;
            }
            if !stored {
                link.close();
                link.join().await?;
                return Err(Error("stale"));
            }
        } else {
            link.close();
            link.join().await?;
        }
        Ok(chosen)
    }
    pub async fn approve(
        self: &Arc<Self>,
        candidate: &str,
        target_id: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<(), ConsentError> {
        let prepared = {
            let offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
            offers.get(candidate).and_then(|o| {
                o.windows
                    .get(target_id)
                    .map(|(t, w)| (o.request.clone(), t.clone(), w.clone()))
            })
        };
        let Some((request, target, window)) = prepared else {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        };
        if request["expiresAt"].as_u64().is_none_or(|v| v <= now())
            || *cancel.borrow()
            || *self.cancel.borrow()
        {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        }
        let scope = super::Scope::new(
            cancel,
            Duration::from_millis(
                request["expiresAt"]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_sub(now())
                    .min(60_000),
            ),
        );
        let cancel = scope.cancel.subscribe();
        let Some(native) = self
            .native
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        };
        if !native
            .pending()
            .iter()
            .any(|p| p["candidateID"] == candidate && p["sessionID"] == request["sessionID"])
        {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        }
        if !self
            .approving
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(candidate.into())
        {
            return Err(Error("stale").into());
        }
        let _approval = Approval {
            adapter: self,
            candidate,
        };
        let Ok(authorization) = uuid() else {
            return Err(Error("error").into());
        };
        let proof = json!({"candidateID":candidate,"sessionID":request["sessionID"],"targetID":target_id,"authorization":authorization});
        let result: Result<(), ConsentError> = async {
            if request["purpose"] == "confirm" {
                let claim = self
                    .claims
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .find(|c| c.target["id"] == target_id)
                    .cloned()
                    .ok_or(Error("stale"))?;
                let revision = claim
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .revision
                    .clone()
                    .ok_or(Error("stale"))?;
                let (number, stamp, controls) = &revision;
                let current = || {
                    !*cancel.borrow()
                        && !*claim.link.cancel.borrow()
                        && native.owner(&claim.lease).is_some()
                        && claim
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .revision
                            .as_ref()
                            == Some(&revision)
                };
                if request["revision"] != *number
                    || request["action"]["platform"] != "macos"
                    || !current()
                {
                    return Err(Error("stale").into());
                }
                let mut wire = wire_action(&request["action"], controls)?;
                wire["target"] = window;
                wire["lease"] = json!(claim.lease);
                wire["revision"] = json!(stamp);
                let mut reply = claim
                    .link
                    .request("authorize", wire.clone(), cancel.clone())
                    .await;
                for delay in [100, 200, 400, 800] {
                    if !reply
                        .as_ref()
                        .is_err_and(|error| matches!(error.0.as_str(), "unverified" | "busy"))
                    {
                        break;
                    }
                    {
                        let mut sleep_fut =
                            pin!(crate::exec::sleep(Duration::from_millis(delay)).fuse());
                        let mut stop = cancel.clone();
                        let mut cancel_fut = pin!(stop.wait_for(|v| *v).fuse());
                        futures_util::select! {
                            () = sleep_fut => {},
                            _ = cancel_fut => return Err(Error("stale").into()),
                        }
                    }
                    if !current() {
                        return Err(Error("stale").into());
                    }
                    reply = claim
                        .link
                        .request("authorize", wire.clone(), cancel.clone())
                        .await;
                }
                if !current() {
                    return Err(Error("stale").into());
                }
                let reply = reply.inspect_err(|error| {
                    if error.0 == "staleRevision" {
                        let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                        if state.revision.as_ref() == Some(&revision) {
                            state.revision = None;
                        }
                        drop(state);
                        native.reject_stale(candidate);
                    }
                })?;
                if !validation::id(&text(&reply, "authorization").to_ascii_lowercase()) {
                    return Err(Error("invalid_reply").into());
                }
                {
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.revision.as_ref() != Some(&revision) {
                        return Err(Error("stale").into());
                    }
                    state.confirmation = Some((
                        proof.clone(),
                        *number,
                        request["action"].clone(),
                        text(&reply, "authorization").into(),
                        request["expiresAt"].as_u64().unwrap_or(0),
                    ));
                }
                let accepted = native.approve(proof).await;
                if !accepted {
                    claim
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .confirmation = None;
                }
                return if accepted {
                    Ok(())
                } else {
                    Err(Error("authority_declined").into())
                };
            }
            let cached = self
                .offers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(candidate)
                .and_then(|o| o.link.take());
            let link = self.take_or_start(cached, cancel.clone()).await?;
            if (request["routineAllowed"] == true || matches!(self.launcher, Launcher::Bundle))
                && !link.session_grants.load(Ordering::Acquire)
            {
                link.close();
                link.join().await?;
                return Err(Error("permissionMissing").into());
            }
            let control = request["control"].as_str().map(str::to_owned);
            let mut attach = json!({"target":window});
            if let Some(control) = &control {
                if !link.live.load(Ordering::Acquire) {
                    link.close();
                    link.join().await?;
                    return Err(Error("unsupported").into());
                }
                attach["control"] = json!(control);
            }
            let reply = match link.request("attach", attach, cancel.clone()).await {
                Ok(reply) => reply,
                Err(error) => {
                    link.close();
                    link.join().await?;
                    return Err(error);
                }
            };
            let lease = text(&reply, "lease").to_ascii_lowercase();
            if *link.cancel.borrow() || *cancel.borrow() {
                link.close();
                link.join().await?;
                return Err(Error("stale").into());
            }
            if !validation::id(&lease) {
                link.close();
                link.join().await?;
                return Err(Error("invalid_reply").into());
            }
            let claim = Arc::new(Claim {
                target,
                window,
                control,
                lease: lease.clone(),
                link: link.clone(),
                state: Mutex::new(ClaimState::default()),
                streaming: AtomicBool::new(false),
                update: Mutex::new(None),
            });
            self.prepared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(authorization.clone(), (claim, proof.clone()));
            let accepted = native.approve(proof).await;
            self.prepared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&authorization);
            if !accepted {
                link.close();
                link.join().await?;
            }
            if accepted && !*link.cancel.borrow() {
                let first = self
                    .offers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(candidate)
                    .and_then(|o| o.first.take());
                if let Some(event) = first {
                    let claim = self
                        .claims
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&lease)
                        .cloned();
                    if let Some(claim) = claim {
                        self.steer(&native, &claim, event);
                    }
                }
                Ok(())
            } else {
                Err(Error("authority_declined").into())
            }
        }
        .await;
        result
    }
    async fn operation(
        self: &Arc<Self>,
        op: Operation,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Result<Value, Error> {
        if op == Operation::Inventory {
            let launch = input["purpose"] == "launch";
            let discovery = launch || input["purpose"] == "windows";
            let mut windows = HashMap::new();
            let mut cached = None;
            let mut first = None;
            if input["purpose"] == "confirm" {
                if let Some(claim) = self
                    .claims
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .find(|c| c.target["id"] == input["targetID"])
                    .cloned()
                {
                    windows.insert(
                        text(&claim.target, "id").to_owned(),
                        (claim.target.clone(), claim.window.clone()),
                    );
                }
            } else if input["selection"]["platform"] == "macos" {
                let idle = {
                    let mut pill = self.pill.lock().unwrap_or_else(|e| e.into_inner());
                    if pill.as_ref().is_some_and(|p| {
                        p.session == input["sessionID"] && input["control"] == p.control.as_str()
                    }) {
                        pill.take()
                    } else {
                        None
                    }
                };
                let link = if let Some(pill) = idle {
                    if *pill.link.cancel.borrow() {
                        return Err(Error("stopped"));
                    }
                    first = pill.first;
                    pill.link
                } else {
                    self.start(cancel.clone()).await?
                };
                let bundle = input
                    .get("bundleID")
                    .or_else(|| input["selection"].get("bundleID"));
                if launch
                    && (!link.session_grants.load(Ordering::Acquire)
                        || !link.live.load(Ordering::Acquire)
                        || !bundle
                            .and_then(Value::as_str)
                            .is_some_and(validation::allows_bundle))
                {
                    link.close();
                    link.join().await?;
                    return Err(Error("unsupported"));
                }
                let body = bundle.map_or_else(|| json!({}), |id| json!({"bundleID":id}));
                let result = match link
                    .request(
                        if launch { "launch" } else { "inventory" },
                        body,
                        cancel.clone(),
                    )
                    .await
                {
                    Ok(reply) => reply,
                    Err(error) => {
                        link.close();
                        link.join().await?;
                        return Err(error.into());
                    }
                };
                let Some(targets) = result["targets"].as_array().filter(|v| v.len() <= 64) else {
                    link.close();
                    link.join().await?;
                    return Err(Error("unavailable"));
                };
                for entry in targets {
                    let window = &entry["target"];
                    let Some(key) = WindowIdentity::from_target(window) else {
                        continue;
                    };
                    if !entry["label"].is_string()
                        || input["selection"]
                            .get("bundleID")
                            .is_some_and(|id| id != &window["bundleID"])
                        || input
                            .get("bundleID")
                            .is_some_and(|id| id != &window["bundleID"])
                    {
                        continue;
                    }
                    let id = {
                        let mut identities =
                            self.identities.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(id) = identities.get(&key) {
                            Ok(id.clone())
                        } else {
                            uuid().inspect(|id| {
                                identities.insert(key, id.clone());
                            })
                        }
                    };
                    let id = match id {
                        Ok(id) => id,
                        Err(error) => {
                            link.close();
                            link.join().await?;
                            return Err(error);
                        }
                    };
                    let target = json!({"kind":"macos-window","id":id,"bundleID":window["bundleID"],"label":label(&format!("{} · Window {}",text(entry,"label"),window["windowID"]))});
                    if windows.insert(id, (target, window.clone())).is_some() {
                        link.close();
                        link.join().await?;
                        return Err(Error("unavailable"));
                    }
                }
                if discovery
                    || windows.is_empty()
                    || *cancel.borrow()
                    || *self.cancel.borrow()
                    || *link.cancel.borrow()
                {
                    link.close();
                    link.join().await?;
                } else {
                    cached = Some(link);
                }
            }
            let result = windows.values().map(|(t, _)| t.clone()).collect::<Vec<_>>();
            if discovery {
                return Ok(json!(result));
            }
            let mut stale = Vec::new();
            let candidate = text(&input, "candidateID").to_owned();
            let current = now();
            let valid_expiry = input["expiresAt"].as_u64().is_some_and(|v| v > current);
            {
                let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
                offers.retain(|_, o| {
                    let keep = o.request["expiresAt"].as_u64().is_some_and(|v| v > current);
                    if !keep && let Some(link) = o.link.take() {
                        stale.push(link);
                    }
                    keep
                });
                const MAX_OFFERS: usize = 16;
                let link = if valid_expiry
                    && (offers.contains_key(&candidate) || offers.len() < MAX_OFFERS)
                {
                    cached.take()
                } else {
                    if let Some(link) = cached.take() {
                        stale.push(link);
                    }
                    None
                };
                if let Some(mut replaced) = offers.insert(
                    candidate,
                    Offer {
                        first,
                        request: input,
                        windows,
                        link,
                    },
                ) && let Some(link) = replaced.link.take()
                {
                    stale.push(link);
                }
            }
            for link in &stale {
                link.close();
            }
            for link in stale {
                let _ = link.join().await;
            }
            return Ok(json!(result));
        }
        if op == Operation::Attach {
            let proof = &input["proof"];
            let ready = self
                .prepared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(text(proof, "authorization"))
                .ok_or(Error("notAuthorized"))?;
            if ready.1 != *proof
                || ready.0.target != input["target"]
                || input["control"].as_str() != ready.0.control.as_deref()
                || *cancel.borrow()
            {
                ready.0.link.close();
                return Err(Error("notAuthorized"));
            }
            let lease = ready.0.lease.clone();
            self.claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(lease.clone(), ready.0);
            return Ok(json!({"id":lease}));
        }
        let id = text(&input, "id");
        let claim = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or(Error("target_lost"))?;
        if op == Operation::Detach {
            self.claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
            let result = claim
                .link
                .request("detach", json!({"lease":id}), cancel)
                .await;
            claim.link.close();
            claim.link.join().await?;
            return result.map_err(Error::from);
        }
        if op == Operation::Run {
            return Ok(refused("unsupported"));
        }
        if let Some(reason) = claim
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .paused
            .clone()
            && !matches!(op, Operation::Resume | Operation::Preview)
        {
            return if op == Operation::Observe {
                Err(Error("paused"))
            } else {
                Ok(json!({"outcome":"paused","reason":reason}))
            };
        }
        match op {
            Operation::Observe => {
                {
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.revision = None;
                    state.confirmation = None;
                }
                let reply = claim
                    .link
                    .request("observe", json!({"target":claim.window,"lease":id}), cancel)
                    .await?;
                let observed = &reply["observation"];
                let stamp = text(observed, "revision");
                if stamp.len() != 64 || !stamp.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(Error("unavailable"));
                }
                let controls = observed["controls"]
                    .as_array()
                    .filter(|v| v.len() <= 200)
                    .ok_or(Error("unavailable"))?;
                let known = claim
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .elements
                    .clone();
                let mut mapping = HashMap::new();
                let mut element_ids = HashMap::new();
                let mut elements = vec![];
                for control in controls {
                    let native = text(control, "id");
                    if native.split('.').count() > 17
                        || native.split('.').next() != Some("0")
                        || !native
                            .split('.')
                            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        || !control["role"].is_string()
                        || !control["label"].is_string()
                    {
                        return Err(Error("unavailable"));
                    }
                    let id = match known.get(native) {
                        Some(id) => id.clone(),
                        None => uuid()?,
                    };
                    if element_ids.insert(native.to_owned(), id.clone()).is_some() {
                        return Err(Error("unavailable"));
                    }
                    let actions = control["actions"]
                        .as_array()
                        .ok_or(Error("unavailable"))?
                        .iter()
                        .map(|action| match action.as_str() {
                            Some("replaceText") => Ok("setValue"),
                            Some(name @ ("press" | "click" | "key" | "drag")) => Ok(name),
                            _ => Err(Error("unavailable")),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let mut element = json!({"id":id,"role":label(text(control,"role")),"label":label(text(control,"label")),"editable":actions.contains(&"setValue")});
                    let actionable = !actions.is_empty();
                    mapping.insert(
                        id,
                        ObservedControl {
                            path: native.to_owned(),
                            actionable,
                        },
                    );
                    if actionable {
                        element["actions"] = json!(actions);
                    }
                    if let Some(value) = control["value"].as_str() {
                        element["value"] = json!(label(value));
                    }
                    elements.push(element);
                }
                let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                state.last += 1;
                let number = state.last;
                state.revision = Some((number, stamp.into(), mapping));
                state.elements = element_ids;
                Ok(json!({"revision":number,"elements":elements}))
            }
            Operation::Perform => {
                let action = &input["action"];
                let revision = input["revision"].as_u64().ok_or(Error("stale"))?;
                let (current, confirmation) = {
                    let state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    (state.revision.clone(), state.confirmation.clone())
                };
                let Some((number, stamp, controls)) = current else {
                    return Ok(refused("stale"));
                };
                if number != revision || *cancel.borrow() {
                    return Ok(refused("stale"));
                }
                let authorized = confirmation
                    .as_ref()
                    .is_some_and(|(proof, r, a, _, expires)| {
                        input["consent"] == *proof
                            && *r == revision
                            && a == action
                            && *expires > now()
                    });
                let mut fields = match wire_action(action, &controls) {
                    Ok(fields) => fields,
                    Err(error) => return Ok(refused(refusal(error.0))),
                };
                fields["target"] = claim.window.clone();
                fields["lease"] = json!(id);
                fields["revision"] = json!(stamp);
                if authorized && let Some((_, _, _, receipt, _)) = confirmation {
                    fields["authorization"] = json!(receipt);
                } else if input["permission"] == "session"
                    || action["destructive"] == true
                    || matches!(text(action, "type"), "press" | "click" | "drag" | "key")
                {
                    if !claim.link.session_grants.load(Ordering::Acquire)
                        || input.get("consent").is_some()
                        || (action["destructive"] == true && input["permission"] != "session")
                    {
                        return Ok(refused("confirmation_required"));
                    }
                    let reply = match claim
                        .link
                        .request("authorize", fields.clone(), cancel.clone())
                        .await
                    {
                        Ok(reply) => reply,
                        Err(error) if error.0 == "paused" => {
                            let reason = claim
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .paused
                                .clone()
                                .ok_or(Error("stale"))?;
                            return Ok(json!({"outcome":"paused","reason":reason}));
                        }
                        Err(error) => return Ok(refused(refusal(&error.0))),
                    };
                    if !validation::id(&text(&reply, "authorization").to_ascii_lowercase())
                        || !text(&reply, "lease").eq_ignore_ascii_case(id)
                    {
                        return Ok(refused("permission"));
                    }
                    fields["authorization"] = reply["authorization"].clone();
                }
                if claim.link.live.load(Ordering::Acquire) {
                    if let Some(intent) = input["intent"].as_u64() {
                        fields["intent"] = json!(intent);
                    }
                    if let Some(captured_at) = input["capturedAt"].as_u64() {
                        fields["capturedAt"] = json!(captured_at);
                    }
                }
                {
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    if *cancel.borrow()
                        || *claim.link.cancel.borrow()
                        || state
                            .revision
                            .as_ref()
                            .is_none_or(|(r, s, _)| *r != number || s != &stamp)
                    {
                        return Ok(refused("stale"));
                    }
                    state.revision = None;
                    state.confirmation = None;
                }
                match claim.link.request("perform", fields, cancel).await {
                    Ok(_) => Ok(json!({"outcome":"applied"})),
                    Err(error) if error.0 == "paused" => Ok(
                        json!({"outcome":"paused","reason":claim.state.lock().unwrap_or_else(|e|e.into_inner()).paused.clone().ok_or(Error("stale"))?}),
                    ),
                    Err(error) if error.0 == "uncertain" => Ok(json!({"outcome":"uncertain"})),
                    Err(error) => {
                        if error.0 == "confirmationRequired" {
                            claim
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .revision = Some((number, stamp, controls));
                        }
                        Ok(refused(refusal(&error.0)))
                    }
                }
            }
            Operation::Preview => {
                let reply = claim
                    .link
                    .request("preview", json!({"target":claim.window,"lease":id}), cancel)
                    .await?;
                let frame = json!({"mimeType":"image/jpeg","base64":reply["preview"]["image"],"width":reply["preview"]["width"],"height":reply["preview"]["height"]});
                Ok(
                    if text(&reply, "lease").eq_ignore_ascii_case(id) && validation::frame(&frame) {
                        frame
                    } else {
                        Value::Null
                    },
                )
            }
            Operation::Resume => {
                let reply = claim
                    .link
                    .request("resume", json!({"lease":id}), cancel)
                    .await?;
                let resumed = text(&reply, "lease").eq_ignore_ascii_case(id);
                if resumed {
                    claim.state.lock().unwrap_or_else(|e| e.into_inner()).paused = None;
                }
                Ok(json!(resumed))
            }
            _ => Err(Error("unsupported")),
        }
    }
    async fn frame(&self, input: Value, cancel: watch::Receiver<bool>) -> Result<Value, Error> {
        let id = text(&input, "id");
        let claim = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or(Error("target_lost"))?;
        if !claim.link.live.load(Ordering::Acquire) {
            return Err(Error("unsupported"));
        }
        if !claim.streaming.load(Ordering::Acquire) {
            claim
                .link
                .request(
                    "stream",
                    json!({"lease":id,"scope":"window","visual":"planner"}),
                    cancel.clone(),
                )
                .await?;
            claim.streaming.store(true, Ordering::Release);
        }
        let mut request = json!({"lease":id});
        if let Some(after) = input.get("after") {
            request["after"] = after.clone();
        }
        Ok(claim.link.request("frame", request, cancel).await?)
    }
    async fn present(&self, input: Value, cancel: watch::Receiver<bool>) -> Result<Value, Error> {
        let id = text(&input, "id");
        let claim = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or(Error("target_lost"))?;
        if !claim.link.live.load(Ordering::Acquire) {
            return Err(Error("unsupported"));
        }
        let overlay = &input["overlay"];
        let (stamp, control) = {
            let state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some((number, stamp, controls)) = state.revision.as_ref() else {
                return Err(Error("stale"));
            };
            if input["revision"].as_u64() != Some(*number) {
                return Err(Error("stale"));
            }
            let control = match overlay.get("elementID") {
                Some(element) => Some(
                    controls
                        .get(element.as_str().unwrap_or_default())
                        .map(|control| control.path.clone())
                        .ok_or(Error("stale"))?,
                ),
                None => None,
            };
            (stamp.clone(), control)
        };
        let mut wire = json!({"kind":overlay["kind"]});
        if let Some(control) = control {
            wire["controlID"] = json!(control);
        }
        for key in ["label", "points", "id", "expiresMs"] {
            if let Some(value) = overlay.get(key) {
                wire[key] = value.clone();
            }
        }
        let reply = claim
            .link
            .request(
                "present",
                json!({"lease":id,"target":claim.window,"revision":stamp,"overlay":wire}),
                cancel,
            )
            .await?;
        Ok(json!({"shown":reply["shown"] == true}))
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        let _ = self.cancel.send_replace(true);
        let idle = self.pill.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(pill) = idle {
            pill.link.close();
            pill.link.join().await?;
        }
        if let Some(native) = self.native.lock().unwrap_or_else(|e| e.into_inner()).take() {
            native.disconnect();
        }
        let claims = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for claim in &claims {
            claim.link.close();
        }
        for claim in claims {
            claim.link.join().await?;
        }
        let offer_links = self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .filter_map(|(_, mut offer)| offer.link.take())
            .collect::<Vec<_>>();
        for link in &offer_links {
            link.close();
        }
        for link in offer_links {
            link.join().await?;
        }
        loop {
            let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
            if tasks.is_empty() {
                break;
            }
            for task in tasks {
                task.await.map_err(|_| Error("unavailable"))?;
            }
        }
        let offer_links = self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .filter_map(|(_, mut offer)| offer.link.take())
            .collect::<Vec<_>>();
        for link in &offer_links {
            link.close();
        }
        for link in offer_links {
            link.join().await?;
        }
        Ok(())
    }
}
impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.cancel.send_replace(true);
        for offer in self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
        {
            if let Some(link) = offer.link.take() {
                link.close();
            }
        }
        for claim in self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            claim.link.close();
        }
    }
}
struct MacDriver(Weak<Adapter>);
impl Driver for MacDriver {
    fn platform(&self) -> &'static str {
        "macos"
    }
    fn capabilities(&self) -> Capabilities {
        self.0
            .upgrade()
            .map_or_else(Capabilities::default, |adapter| {
                adapter
                    .capabilities
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .unwrap_or_else(|| Capabilities {
                        attended: true,
                        show_me: true,
                        overlay: true,
                        permissions: serde_json::Map::new(),
                    })
            })
    }
    fn needs_block_receipt(&self) -> bool {
        true
    }
    fn fence(&self, lease: &str, fence: Fence) {
        let Some(claim) = self.0.upgrade().and_then(|adapter| {
            adapter
                .claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(lease)
                .cloned()
        }) else {
            return;
        };
        if !claim.link.live.load(Ordering::Acquire) {
            return;
        }
        match fence {
            Fence::Intent(intent) => {
                if !claim
                    .link
                    .notify("fence", json!({"lease":lease,"intent":intent}))
                {
                    claim.link.close();
                }
            }
            Fence::Block => {
                if !claim
                    .link
                    .notify("block", json!({"lease":lease,"stoppedAt":uptime_nanos()}))
                {
                    claim.link.close();
                }
            }
            Fence::Inhibit { intent, until } => {
                if !claim.link.notify("inhibit",json!({"lease":lease,"enabled":true,"intent":intent,"until":until,"stoppedAt":uptime_nanos()})) {
                    claim.link.close();
                }
            }
        }
    }
    fn frame(
        &self,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            self.0
                .upgrade()
                .ok_or(Error("unavailable"))?
                .frame(input, cancel)
                .await
        })
    }
    fn present(
        &self,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            self.0
                .upgrade()
                .ok_or(Error("unavailable"))?
                .present(input, cancel)
                .await
        })
    }
    fn call(
        &self,
        op: Operation,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            self.0
                .upgrade()
                .ok_or(Error("unavailable"))?
                .operation(op, input, cancel)
                .await
        })
    }
}
struct WireRequest {
    operation: String,
    body: Value,
    reply: oneshot::Sender<Result<Value, ConsentError>>,
}
struct Approval<'a> {
    adapter: &'a Adapter,
    candidate: &'a str,
}
impl Drop for Approval<'_> {
    fn drop(&mut self) {
        self.adapter
            .approving
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.candidate);
        if let Some(mut offer) = self
            .adapter
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.candidate)
            && let Some(link) = offer.link.take()
        {
            link.close();
        }
    }
}
struct Link {
    generation: String,
    pid: u32,
    live: AtomicBool,
    session_grants: AtomicBool,
    requests: async_channel::Sender<WireRequest>,
    notices: async_channel::Sender<(String, Value)>,
    cancel: watch::Sender<bool>,
    task: maitake_sync::Mutex<Option<TaskHandle<Result<(), Error>>>>,
}
impl Link {
    #[cfg(target_os = "macos")]
    async fn launch<F: std::future::Future<Output = bool> + 'static>(
        application: PathBuf,
        event: Arc<dyn Fn(Value) + Send + Sync>,
        mut cancel: watch::Receiver<bool>,
        open: impl FnOnce(Vec<std::ffi::OsString>) -> F + 'static,
    ) -> Result<Arc<Self>, Error> {
        use std::os::unix::{fs::DirBuilderExt, io::AsRawFd};
        crate::exec::spawn_local(async move {
            let directory = PathBuf::from("/tmp").join(format!("ycoding-{}", uuid()?));
            let root = directory.clone();
            crate::exec::spawn_blocking(move || {
                std::fs::DirBuilder::new().mode(0o700).create(root)
            })
            .await
            .map_err(|_| Error("unavailable"))?
            .map_err(|_| Error("unavailable"))?;
            let path = directory.join("interaction.sock");
            let result = async {
                let listener = compio::net::UnixListener::bind(&path)
                    .await
                    .map_err(|_| Error("unavailable"))?;
                let args = vec![
                    "-n".into(),
                    "-g".into(),
                    "-j".into(),
                    "-a".into(),
                    application.into_os_string(),
                    "--args".into(),
                    "--interaction".into(),
                    path.clone().into_os_string(),
                    std::process::id().to_string().into(),
                ];
                let connect = async {
                    if !open(args).await {
                        return Err(Error("unavailable"));
                    }
                    let (stream, _) = listener.accept().await.map_err(|_| Error("unavailable"))?;
                    let mut pid: libc::pid_t = 0;
                    let mut size = size_of::<libc::pid_t>() as libc::socklen_t;
                    if unsafe {
                        libc::getsockopt(
                            stream.as_raw_fd(),
                            libc::SOL_LOCAL,
                            libc::LOCAL_PEERPID,
                            (&raw mut pid).cast(),
                            &mut size,
                        )
                    } != 0
                        || size as usize != size_of::<libc::pid_t>()
                        || pid <= 1
                    {
                        return Err(Error("unavailable"));
                    }
                    Ok((pid as u32, stream))
                };
                let mut ready = pin!(crate::exec::timeout(Duration::from_secs(6), connect).fuse());
                let mut stopped = pin!(cancel.wait_for(|v| *v).fuse());
                futures_util::select_biased! {
                    _ = stopped => Err(Error("stopped")),
                    result = ready => result.map_err(|_| Error("unavailable"))?,
                }
            }
            .await;
            let unlink = crate::exec::fs::remove_file(&path).await;
            crate::exec::fs::remove_dir(&directory)
                .await
                .map_err(|_| Error("cleanup"))?;
            let (pid, stream) = result?;
            unlink.map_err(|_| Error("cleanup"))?;
            let (output, input) = stream.into_split();
            Self::connected(pid, input, output, event, async { Ok(()) })
        })
        .await
        .map_err(|_| Error("unavailable"))?
    }
    async fn start(
        executable: &Path,
        event: Arc<dyn Fn(Value) + Send + Sync>,
    ) -> Result<Arc<Self>, Error> {
        let executable = executable.to_path_buf();
        crate::exec::spawn_local(async move {
            let mut command = compio::process::Command::new(&executable);
            command.env_clear();
            for key in ["HOME", "TMPDIR"] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            let _ = command.stdin(std::process::Stdio::piped());
            let _ = command.stdout(std::process::Stdio::piped());
            let _ = command.stderr(std::process::Stdio::null());
            let mut child = crate::platform::process::tree::Owned::new(
                command.spawn().map_err(|_| Error("unavailable"))?,
                false,
            );
            let pid = child.id().ok_or(Error("unavailable"))?;
            let input = child.stdin.take().ok_or(Error("unavailable"))?;
            let output = child.stdout.take().ok_or(Error("unavailable"))?;
            Self::connected(pid, input, output, event, async move {
                let killed = match child.id() {
                    None => Ok(()),
                    Some(pid) => {
                        #[cfg(unix)]
                        {
                            if unsafe { libc::kill(pid as i32, libc::SIGKILL) } != 0 {
                                let err = std::io::Error::last_os_error();
                                if err.raw_os_error() == Some(libc::ESRCH) {
                                    Ok(())
                                } else {
                                    Err(Error("cleanup"))
                                }
                            } else {
                                Ok(())
                            }
                        }
                        #[cfg(windows)]
                        {
                            let _ = pid;
                            child.start_kill().map_err(|_| Error("cleanup"))
                        }
                    }
                };
                let waited = child.wait().await.map(|_| ()).map_err(|_| Error("cleanup"));
                killed.and(waited)
            })
        })
        .await
        .map_err(|_| Error("unavailable"))?
    }
    fn connected(
        pid: u32,
        mut input: impl compio::io::AsyncWrite + 'static,
        mut output: impl compio::io::AsyncRead + 'static,
        event: Arc<dyn Fn(Value) + Send + Sync>,
        cleanup: impl std::future::Future<Output = Result<(), Error>> + 'static,
    ) -> Result<Arc<Self>, Error> {
        let generation = uuid()?;
        let (requests, receive) = async_channel::bounded::<WireRequest>(4);
        let (notices, noticed) = async_channel::bounded::<(String, Value)>(16);
        let (cancel, mut cancelled) = watch::channel(false);
        let task = {
            let generation = generation.clone();
            let ended = cancel.clone();
            crate::exec::spawn_local(async move {
                use compio::{BufResult, io::AsyncWriteExt};
                let (line_tx, line_rx) = async_channel::bounded::<Result<Vec<u8>, ()>>(4);
                let mut line_task = crate::exec::spawn_local(async move {
                    let mut buf = Vec::new();
                    let mut chunk = Vec::with_capacity(8192);
                    loop {
                        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                            let line: Vec<u8> = buf.drain(..=pos).collect();
                            if line.len() > 1048576 {
                                let _ = line_tx.send(Err(())).await;
                                return;
                            }
                            if line_tx.send(Ok(line)).await.is_err() {
                                return;
                            }
                        }
                        if buf.len() > 1048576 {
                            let _ = line_tx.send(Err(())).await;
                            return;
                        }
                        chunk.clear();
                        let BufResult(res, returned) = output.read(chunk).await;
                        chunk = returned;
                        match res {
                            Ok(0) => {
                                if !buf.is_empty() {
                                    let _ = line_tx.send(Ok(std::mem::take(&mut buf))).await;
                                }
                                return;
                            }
                            Ok(count) => buf.extend_from_slice(&chunk[..count]),
                            Err(_) => {
                                let _ = line_tx.send(Err(())).await;
                                return;
                            }
                        }
                    }
                });
                let mut next = 0u32;
                let mut waiting = HashMap::new();
                let mut lease = String::new();
                let mut stop_stamp = None;
                loop {
                    enum LoopEvent {
                        Cancelled,
                        Notice(Result<(String, Value), async_channel::RecvError>),
                        Request(Result<WireRequest, async_channel::RecvError>),
                        Line(Result<Result<Vec<u8>, ()>, async_channel::RecvError>),
                    }
                    let ev = {
                        let mut cancel_fut = pin!(
                            async {
                                let _ = cancelled.wait_for(|v| *v).await;
                            }
                            .fuse()
                        );
                        let mut notice_fut = pin!(noticed.recv().fuse());
                        let mut req_fut = pin!(receive.recv().fuse());
                        let mut line_fut = pin!(line_rx.recv().fuse());
                        futures_util::select_biased! {
                            () = cancel_fut => LoopEvent::Cancelled,
                            notice = notice_fut => LoopEvent::Notice(notice),
                            request = req_fut => LoopEvent::Request(request),
                            result = line_fut => LoopEvent::Line(result),
                        }
                    };
                    match ev {
                        LoopEvent::Cancelled => break,
                        LoopEvent::Notice(notice) => {
                            let Ok((operation, mut body)) = notice else {
                                break;
                            };
                            if next == u32::MAX {
                                break;
                            }
                            next += 1;
                            body["id"] = json!(next);
                            body["generation"] = json!(generation);
                            body["operation"] = json!(operation);
                            if operation == "block" {
                                stop_stamp = body["stoppedAt"].as_u64();
                            }
                            if input
                                .write_all(format!("{body}\n").into_bytes())
                                .await
                                .0
                                .is_err()
                            {
                                break;
                            }
                        }
                        LoopEvent::Request(request) => {
                            let Ok(request) = request else {
                                break;
                            };
                            if next == u32::MAX || waiting.len() >= 4 {
                                let _ = request.reply.send(Err(Error("busy").into()));
                                continue;
                            }
                            next += 1;
                            let mut body = request.body;
                            body["id"] = json!(next);
                            body["generation"] = json!(generation);
                            body["operation"] = json!(request.operation);
                            let payload = body.to_string();
                            if payload.len() > 1048576 {
                                let _ = request.reply.send(Err(Error("invalidRequest").into()));
                                continue;
                            }
                            waiting.insert(next, (request.operation, request.reply));
                            if input
                                .write_all(format!("{payload}\n").into_bytes())
                                .await
                                .0
                                .is_err()
                            {
                                break;
                            }
                        }
                        LoopEvent::Line(result) => {
                            let Ok(Ok(line)) = result else {
                                break;
                            };
                            if line.is_empty() || line.len() > 1048576 {
                                break;
                            }
                            let Ok(reply) = serde_json::from_slice::<Value>(&line) else {
                                break;
                            };
                            if !text(&reply, "generation").eq_ignore_ascii_case(&generation) {
                                break;
                            }
                            if reply.get("id").is_none() {
                                let state = text(&reply, "state");
                                let reported = text(&reply, "lease").to_ascii_lowercase();
                                let instruction = text(&reply, "instruction");
                                if state == "shortcut"
                                    || state == "settings"
                                    || (state == "request"
                                        && lease.is_empty()
                                        && (1..=4096).contains(&instruction.chars().count())
                                        && !instruction.chars().any(char::is_control))
                                    || (state == "voice"
                                        && lease.is_empty()
                                        && reported.is_empty()
                                        && reply["enabled"].is_boolean())
                                    || (reported == lease
                                        && validation::id(&reported)
                                        && matches!(
                                            state,
                                            "stopAction" | "drawingCleared" | "pen" | "inhibited"
                                        ))
                                    || (validation::id(&reported)
                                        && (matches!(state, "stopped" | "resumed")
                                            || (state == "paused"
                                                && reported == lease
                                                && validation::pause_reason(text(
                                                    &reply, "reason",
                                                )))
                                            || (state == "steer"
                                                && reported == lease
                                                && (1..=4096)
                                                    .contains(&instruction.chars().count())
                                                && !instruction.chars().any(char::is_control))
                                            || (state == "voice"
                                                && reported == lease
                                                && reply["enabled"].is_boolean())
                                            || (state == "blocked"
                                                && reported == lease
                                                && stop_stamp.is_some_and(|at| {
                                                    reply["stoppedAt"] == at
                                                        && reply["blockedAt"]
                                                            .as_u64()
                                                            .is_some_and(|end| end >= at)
                                                }))
                                            || (state == "userInput"
                                                && reported == lease
                                                && reply["at"].as_u64().is_some_and(|at| {
                                                    reply["quietUntil"]
                                                        .as_u64()
                                                        .is_some_and(|until| until >= at)
                                                }))))
                                {
                                    event(reply);
                                    continue;
                                }
                                break;
                            }
                            let Some(id) = reply["id"].as_u64().and_then(|n| u32::try_from(n).ok())
                            else {
                                break;
                            };
                            let Some((op, sender)) = waiting.remove(&id) else {
                                break;
                            };
                            if op == "attach"
                                && validation::id(&text(&reply, "lease").to_ascii_lowercase())
                            {
                                lease = text(&reply, "lease").to_ascii_lowercase();
                            }
                            let result = match text(&reply, "state") {
                                "ok" => Ok(reply),
                                "paused"
                                    if validation::pause_reason(text(&reply, "reason"))
                                        && validation::id(
                                            &text(&reply, "lease").to_ascii_lowercase(),
                                        ) =>
                                {
                                    event(reply);
                                    Err(Error("paused").into())
                                }
                                "uncertain" => Err(Error("uncertain").into()),
                                "refused"
                                    if !text(&reply, "code").is_empty()
                                        && text(&reply, "code").len() <= 40
                                        && text(&reply, "code")
                                            .bytes()
                                            .all(|b| b.is_ascii_alphabetic()) =>
                                {
                                    Err(ConsentError(text(&reply, "code").into()))
                                }
                                _ => {
                                    let _ = sender.send(Err(lost_reply(&op).into()));
                                    break;
                                }
                            };
                            let _ = sender.send(result);
                        }
                    }
                }
                drop(input);
                line_task.abort();
                let _ = line_task.await;
                let result = cleanup.await;
                for (_, (op, sender)) in waiting {
                    let _ = sender.send(Err(lost_reply(&op).into()));
                }
                let _ = ended.send_replace(true);
                event(json!({"state":"disconnected","lease":lease}));
                result
            })
        };
        Ok(Arc::new(Self {
            generation,
            pid,
            live: AtomicBool::new(false),
            session_grants: AtomicBool::new(false),
            requests,
            notices,
            cancel,
            task: maitake_sync::Mutex::new(Some(task)),
        }))
    }
    async fn request(
        &self,
        operation: &str,
        body: Value,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Value, ConsentError> {
        if *self.cancel.borrow() || *cancel.borrow() {
            return Err(Error("stopped").into());
        }
        let mut lifetime = self.cancel.subscribe();
        let (reply, receive) = oneshot::channel();
        let request = WireRequest {
            operation: operation.into(),
            body,
            reply,
        };
        {
            let mut req_fut = pin!(
                async {
                    self.requests
                        .send(request)
                        .await
                        .map_err(|_| Error("unavailable"))?;
                    receive.await.map_err(|_| lost_reply(operation))?
                }
                .fuse()
            );
            let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
            let mut life_fut = pin!(lifetime.wait_for(|v| *v).fuse());
            let mut timeout_fut = pin!(
                crate::exec::sleep(Duration::from_secs(
                    if matches!(operation, "choose" | "authorize" | "confirmIsolated") {
                        60
                    } else {
                        10
                    }
                ))
                .fuse()
            );
            futures_util::select_biased! {
                result = req_fut => result,
                _ = cancel_fut => {
                    if matches!(operation, "choose" | "confirmIsolated") {
                        self.close();
                    }
                    Err(Error("stopped").into())
                }
                _ = life_fut => Err(lost_reply(operation).into()),
                () = timeout_fut => {
                    self.close();
                    Err(Error("uncertain").into())
                }
            }
        }
    }
    fn notify(&self, operation: &str, body: Value) -> bool {
        self.notices.try_send((operation.into(), body)).is_ok()
    }
    fn close(&self) {
        let _ = self.cancel.send_replace(true);
    }
    async fn join(&self) -> Result<(), Error> {
        if let Some(task) = self.task.lock().await.take() {
            task.await.map_err(|_| Error("unavailable"))??;
        }
        Ok(())
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.cancel.send_replace(true);
    }
}
fn wire_action(
    action: &Value,
    controls: &HashMap<String, ObservedControl>,
) -> Result<Value, Error> {
    if action["platform"] != "macos" {
        return Err(Error("policy"));
    }
    if action["type"] == "scroll" {
        return Ok(json!({"action":"scroll","deltaY":action["deltaY"]}));
    }
    let control = controls
        .get(text(action, "elementID"))
        .ok_or(Error("staleRevision"))?;
    if !control.actionable {
        return Err(Error("unsupported"));
    }
    let control = &control.path;
    let mut fields = match text(action, "type") {
        verb @ ("press" | "click") => json!({"action":verb,"controlID":control}),
        "setValue" => json!({"action":"replaceText","controlID":control,"text":action["text"]}),
        "key" => json!({"action":"key","controlID":control,"key":action["key"]}),
        "drag" => {
            json!({"action":"drag","controlID":control,"positionPercent":action["positionPercent"]})
        }
        _ => return Err(Error("policy")),
    };
    if action.get("destructive").is_some() {
        fields["destructive"] = action["destructive"].clone();
    }
    Ok(fields)
}
fn uptime_nanos() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_UPTIME_RAW;
    #[cfg(not(target_os = "macos"))]
    let clock = libc::CLOCK_MONOTONIC;
    if unsafe { libc::clock_gettime(clock, &mut now) } != 0 {
        return 0;
    }
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}
fn helper_capabilities(hello: &Value) -> Capabilities {
    if hello["version"] != HELPER_LIVE_VERSION {
        return Capabilities::default();
    }
    let reported = &hello["capabilities"];
    let modes = reported["modes"].as_array().cloned().unwrap_or_default();
    Capabilities {
        attended: modes.contains(&json!("attended")),
        show_me: modes.contains(&json!("show_me")),
        overlay: reported["overlay"] == true,
        permissions: ["accessibility", "screenRecording"]
            .into_iter()
            .filter_map(|name| {
                let value = text(&reported["permissions"], name);
                matches!(value, "granted" | "missing").then(|| (name.to_owned(), json!(value)))
            })
            .collect(),
    }
}
#[derive(PartialEq, Eq, Hash)]
struct WindowIdentity {
    pid: u64,
    started: String,
    bundle_id: String,
    window_id: u64,
}

impl WindowIdentity {
    fn from_target(window: &Value) -> Option<Self> {
        let pid = window["pid"].as_u64()?;
        let window_id = window["windowID"].as_u64()?;
        let started = text(window, "started");
        let (seconds, micros) = started.split_once(':')?;
        let bundle_id = text(window, "bundleID");
        if !(2..=2147483647).contains(&pid)
            || !(1..=4294967295).contains(&window_id)
            || !(1..=18).contains(&seconds.len())
            || !(1..=6).contains(&micros.len())
            || !seconds
                .bytes()
                .chain(micros.bytes())
                .all(|c| c.is_ascii_digit())
            || bundle_id.len() > 256
            || !bundle_id.contains('.')
            || !bundle_id.split('.').all(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        Some(Self {
            pid,
            started: started.to_owned(),
            bundle_id: bundle_id.to_owned(),
            window_id,
        })
    }
}

fn label(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}' | '\u{202e}'))
        .take(256)
        .collect()
}
fn lost_reply(operation: &str) -> Error {
    match operation {
        "perform" | "launch" => Error("uncertain"),
        _ => Error("unavailable"),
    }
}

impl From<ConsentError> for Error {
    fn from(error: ConsentError) -> Self {
        Self(native_code(&error.0))
    }
}
fn native_code(code: &str) -> &'static str {
    match code {
        "uncertain" => "uncertain",
        "staleRevision" | "staleIntent" => "staleRevision",
        "staleInputContext" => "staleInputContext",
        "stopped" => "stopped",
        "sensitive" => "sensitive",
        "captcha" => "captcha",
        "permissionMissing" => "permissionMissing",
        "notAuthorized" => "notAuthorized",
        "targetChanged" => "targetChanged",
        "unavailable" => "unavailable",
        "confirmationRequired" => "confirmationRequired",
        "busy" => "busy",
        "paused" => "paused",
        "unsupported" => "unsupported",
        "unverified" => "unverified",
        _ => "invalid",
    }
}
fn refusal(code: &str) -> &'static str {
    match code {
        "staleInputContext" => "stale_input",
        "staleRevision" | "staleIntent" | "stopped" => "stale",
        "sensitive" => "sensitive",
        "captcha" => "captcha",
        "permissionMissing" | "notAuthorized" => "permission",
        "targetChanged" | "unavailable" => "target_lost",
        "confirmationRequired" => "confirmation_required",
        "busy" | "paused" => "busy",
        "unsupported" | "unverified" => "unsupported",
        _ => "policy",
    }
}
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.len() == b.len()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        a.len() == b.len() && a.modified().ok() == b.modified().ok()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn executable(source: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("ycoding-interaction-helper-{}", uuid().unwrap()));
        std::fs::write(&path, format!("#!/bin/sh\n{source}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn bundle_launch_binds_peer_pid_and_cleans_up_on_success_and_failure() {
        use compio::io::{AsyncRead, AsyncWriteExt};
        use std::os::unix::fs::PermissionsExt;
        for success in [false, true] {
            let (send, receive) = oneshot::channel();
            let result = Link::launch(
                PathBuf::from("/synthetic/YCoding Interaction.app"),
                Arc::new(|_| {}),
                super::super::signal(),
                move |args| async move {
                    let path = PathBuf::from(&args[args.len() - 2]);
                    let directory = path.parent().unwrap().to_owned();
                    assert_eq!(
                        crate::exec::fs::metadata(&directory)
                            .await
                            .unwrap()
                            .permissions()
                            .mode()
                            & 0o777,
                        0o700
                    );
                    let stream = if success {
                        Some(compio::net::UnixStream::connect(path).await.unwrap())
                    } else {
                        None
                    };
                    send.send((directory, stream, args)).unwrap();
                    success
                },
            )
            .await;
            let (directory, stream, args) = receive.await.unwrap();
            assert_eq!(
                crate::exec::fs::metadata(&directory)
                    .await
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::NotFound
            );
            assert_eq!(args.len(), 9);
            assert_eq!(
                args[..7],
                [
                    "-n",
                    "-g",
                    "-j",
                    "-a",
                    "/synthetic/YCoding Interaction.app",
                    "--args",
                    "--interaction"
                ]
            );
            assert_eq!(PathBuf::from(&args[7]), directory.join("interaction.sock"));
            assert_eq!(args[8].to_str().unwrap(), std::process::id().to_string());
            let Some(mut stream) = stream else {
                assert!(matches!(result, Err(Error("unavailable"))));
                continue;
            };
            let link = result.unwrap();
            assert_eq!(link.pid, std::process::id());
            let peer = crate::exec::spawn_local(async move {
                let compio::BufResult(read, bytes) = stream.read(Vec::with_capacity(1024)).await;
                let hello: Value = serde_json::from_slice(&bytes[..read.unwrap()]).unwrap();
                assert_eq!(hello["operation"], "hello");
                let reply =
                    json!({"id": hello["id"], "generation": hello["generation"], "state":"ok"});
                stream
                    .write_all(format!("{reply}\n").into_bytes())
                    .await
                    .0
                    .unwrap();
                assert_eq!(stream.read(Vec::with_capacity(1)).await.0.unwrap(), 0);
            });
            link.request(
                "hello",
                json!({"ownerPID":std::process::id(),"version":HELPER_VERSION}),
                super::super::signal(),
            )
            .await
            .unwrap();
            link.close();
            link.join().await.unwrap();
            crate::exec::timeout(Duration::from_secs(2), peer)
                .await
                .unwrap()
                .unwrap();
        }
    }
    #[compio::test]
    async fn a_launch_that_loses_focus_or_its_reply_is_uncertain_not_invalid() {
        for response in [
            r#"printf '{"id":1,"generation":"%s","state":"uncertain","code":"uncertain"}\n' "$generation""#,
            r#"printf '{"id":1,"generation":"%s","state":"bad"}\n' "$generation""#,
            "exit 0",
        ] {
            let executable = executable(&format!(
                r#"IFS= read -r line || exit 1
case "$line" in *'"operation":"launch"'*) ;; *) exit 1;; esac
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
{response}"#
            ));
            let link = Link::start(&executable, Arc::new(|_| {})).await.unwrap();
            let reply = link
                .request(
                    "launch",
                    json!({"bundleID":"local.synthetic.Example"}),
                    super::super::signal(),
                )
                .await;
            link.close();
            link.join().await.unwrap();
            crate::exec::fs::remove_file(&executable).await.unwrap();
            assert_eq!(reply.map_err(Error::from), Err(Error("uncertain")));
        }
    }

    #[compio::test]
    async fn unsolicited_takeover_pauses_only_the_attached_window() {
        let executable = executable(
            r#"while IFS= read -r line; do
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
case "$line" in *'"operation":"attach"'*) ;; *) exit 1;; esac
printf '{"id":1,"generation":"%s","state":"ok","lease":"10000000-0000-4000-8000-000000000001"}\n' "$generation"
printf '{"generation":"%s","state":"paused","lease":"10000000-0000-4000-8000-000000000001","reason":"user_takeover"}\n' "$generation"
done"#,
        );
        let (send, receive) = async_channel::unbounded();
        let link = Link::start(
            &executable,
            Arc::new(move |event| {
                let _ = send.try_send(event);
            }),
        )
        .await
        .unwrap();
        let reply = link
            .request("attach", json!({}), super::super::signal())
            .await
            .unwrap();
        let event = crate::exec::timeout(Duration::from_secs(2), receive.recv())
            .await
            .unwrap()
            .unwrap();
        link.close();
        link.join().await.unwrap();
        std::fs::remove_file(executable).unwrap();
        assert_eq!(event["lease"], reply["lease"]);
        assert_eq!(event["state"], "paused");
        assert_eq!(event["reason"], "user_takeover");
    }
    #[compio::test]
    async fn helper_disconnect_revokes_the_bound_lease_and_notifies_its_lifetime() {
        let executable = executable(
            r#"while IFS= read -r line; do
case "$line" in *'"operation":"die"'*) exit 0;; esac
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
printf '{"id":%s,"generation":"%s","state":"ok","lease":"10000000-0000-4000-8000-000000000001"}\n' "$id" "$generation"
done"#,
        );
        let (events, receive) = async_channel::unbounded();
        let link = Link::start(
            &executable,
            Arc::new(move |event| {
                events.try_send(event).unwrap();
            }),
        )
        .await
        .unwrap();
        let attached = link
            .request("attach", json!({}), super::super::signal())
            .await
            .unwrap();
        assert_eq!(attached["lease"], "10000000-0000-4000-8000-000000000001");
        assert!(
            link.request("die", json!({}), super::super::signal())
                .await
                .is_err()
        );
        link.join().await.unwrap();
        assert!(*link.cancel.borrow());
        let lost = receive.recv().await.unwrap();
        assert_eq!(lost["state"], "disconnected");
        assert_eq!(lost["lease"], attached["lease"]);
        std::fs::remove_file(executable).unwrap();
    }
    #[compio::test]
    async fn helper_identity_and_generation_are_verified_before_accepting_replies() {
        let executable = executable(
            "while IFS= read -r line; do printf '{\"id\":1,\"generation\":\"invalid\",\"state\":\"ok\"}\\n'; done",
        );
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { false })),
        });
        assert!(!adapter.available(super::super::signal()).await);
        adapter.shutdown().await.unwrap();
        let link = Link::start(&executable, Arc::new(|_| {})).await.unwrap();
        assert_eq!(
            link.request("hello", json!({}), super::super::signal())
                .await,
            Err(ConsentError("unavailable".into()))
        );
        link.join().await.unwrap();
        assert!(*link.cancel.borrow());
        std::fs::remove_file(executable).unwrap();
    }
    #[test]
    fn background_actions_are_exact_and_window_scoped() {
        let id = "10000000-0000-4000-8000-000000000004";
        let controls = HashMap::from([(
            id.to_owned(),
            ObservedControl {
                path: "0.1".into(),
                actionable: true,
            },
        )]);
        for (action, wire) in [
            (json!({"type":"click"}), json!({"action":"click"})),
            (
                json!({"type":"drag","positionPercent":75}),
                json!({"action":"drag","positionPercent":75}),
            ),
            (
                json!({"type":"key","key":"left"}),
                json!({"action":"key","key":"left"}),
            ),
        ] {
            let mut input = action;
            input["elementID"] = json!(id);
            input["platform"] = json!("macos");
            let mut expected = wire;
            expected["controlID"] = json!("0.1");
            assert_eq!(wire_action(&input, &controls).unwrap(), expected);
            assert!(validation::valid("Action", &input));
            assert!(
                super::super::boundary::decode_input(
                    &json!({"operation":"perform","generation":id,"revision":1,"action":input})
                )
                .is_ok()
            );
            assert!(wire_action(&input, &HashMap::new()).is_err());
        }
        for mut invalid in [
            json!({"type":"key","key":"cmd+v"}),
            json!({"type":"drag","positionPercent":101}),
            json!({"type":"click","x":0,"y":0}),
        ] {
            invalid["platform"] = json!("macos");
            invalid["elementID"] = json!(id);
            assert!(!validation::valid("Action", &invalid));
            assert!(
                super::super::boundary::decode_input(
                    &json!({"operation":"confirm","generation":id,"revision":1,"action":invalid})
                )
                .is_err()
            );
        }
        assert!(
            wire_action(
                &json!({"type":"unknown","platform":"macos","elementID":id}),
                &controls
            )
            .is_err()
        );
    }
    async fn confirm_fixture(mode: &str) -> (Result<(), ConsentError>, Vec<String>) {
        let log =
            std::env::temp_dir().join(format!("ycoding-interaction-consent-{}", uuid().unwrap()));
        let executable = executable(&format!(
            r#"authorized=0
while IFS= read -r line; do
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
operation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"operation":"\([^"]*\)".*/\1/p')
printf '%s\n' "$operation" >> '{}'
state=ok
fields=''
case "$operation" in
inventory) fields=',"targets":[{{"target":{{"pid":4100,"started":"100:21","bundleID":"local.synthetic.Example","windowID":72}},"label":"Synthetic"}}]';;
attach|resume) fields=',"lease":"10000000-0000-4000-8000-000000000001"';;
observe) fields=',"lease":"10000000-0000-4000-8000-000000000001","observation":{{"revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","controls":[{{"id":"0.1","role":"AXButton","label":"Increment","actions":["press","click"]}},{{"id":"0.2","role":"AXTextField","label":"Subject","actions":["replaceText"]}}]}}';;
perform)
if [ '{mode}' = pointer ]; then
  case "$line" in *'"action":"click"'*'"controlID":"0.1"'*) ;; *) exit 1;; esac
  case "$line" in *'"authorization":"10000000-0000-4000-8000-000000000002"'*) ;; *) exit 1;; esac
fi
if [ '{mode}' = overwrite ]; then
  case "$line" in *'"action":"replaceText"'*'"controlID":"0.2"'*'"text":"New subject"'*) ;; *) exit 1;; esac
  case "$line" in *'"authorization":"10000000-0000-4000-8000-000000000002"'*) ;; *) state=refused; fields=',"code":"confirmationRequired"';; esac
fi;;
authorize)
if [ '{mode}' = pointer ]; then
  case "$line" in *'"action":"click"'*'"controlID":"0.1"'*) ;; *) exit 1;; esac
fi
authorized=$((authorized + 1))
if [ '{mode}' = stopped_in_flight ]; then
  printf '{{"generation":"%s","state":"stopped","lease":"10000000-0000-4000-8000-000000000001"}}\n' "$generation"
  continue
fi
if [ '{mode}' = stopped ] || [ '{mode}' = revision ]; then state=refused; fields=',"code":"unverified"'
elif [ '{mode}' = cold ] && [ "$authorized" -eq 1 ]; then state=refused; fields=',"code":"unverified"'
elif [ '{mode}' = cold ] && [ "$authorized" -eq 2 ]; then state=refused; fields=',"code":"busy"'
elif [ '{mode}' = denied ]; then state=refused; fields=',"code":"notAuthorized"'
elif [ '{mode}' = busy ]; then state=refused; fields=',"code":"busy"'
elif [ '{mode}' = invalid ]; then fields=',"authorization":"invalid"'
elif [ '{mode}' = custom ]; then state=refused; fields=',"code":"customRefusal"'
elif [ '{mode}' = drifted ]; then state=refused; fields=',"code":"staleRevision"'
else fields=',"authorization":"10000000-0000-4000-8000-000000000002"'; fi;;
esac
printf '{{"id":%s,"generation":"%s","state":"%s"%s}}\n' "$id" "$generation" "$state" "$fields"
if [ '{mode}' = stopped ] && [ "$operation" = authorize ]; then printf '{{"generation":"%s","state":"stopped","lease":"10000000-0000-4000-8000-000000000001"}}\n' "$generation"; fi
done"#,
            log.display()
        ));
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        let authority = Authority::new(super::super::Options::default());
        let native = authority
            .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
            .unwrap();
        *adapter.native.lock().unwrap() = Some(native.clone());
        let status = authority
            .request("ses_confirm", json!({"platform":"macos"}))
            .unwrap();
        let generation = text(&status, "generation");
        let request = native.pending()[0].clone();
        let targets = native.inventory(text(&request, "candidateID")).await;
        assert_eq!(targets.len(), 1);
        adapter
            .approve(
                text(&request, "candidateID"),
                text(&targets[0], "id"),
                super::super::signal(),
            )
            .await
            .unwrap();
        let observation = authority.observe("ses_confirm", generation).await.unwrap();
        let action = if mode == "pointer" {
            assert_eq!(
                observation["elements"][0]["actions"],
                json!(["press", "click"])
            );
            let action = json!({"platform":"macos","type":"click","elementID":observation["elements"][0]["id"]});
            let first = authority
                .perform(
                    "ses_confirm",
                    generation,
                    1,
                    "10000000-0000-4000-8000-000000000004",
                    action.clone(),
                )
                .await;
            assert_eq!(first, refused("confirmation_required"));
            action
        } else if mode == "overwrite" {
            assert_eq!(observation["elements"][1]["actions"], json!(["setValue"]));
            assert_eq!(observation["elements"][1]["editable"], true);
            let action = json!({"platform":"macos","type":"setValue","elementID":observation["elements"][1]["id"],"text":"New subject"});
            let first = authority
                .perform(
                    "ses_confirm",
                    generation,
                    1,
                    "10000000-0000-4000-8000-000000000004",
                    action.clone(),
                )
                .await;
            assert_eq!(first, refused("confirmation_required"));
            action
        } else {
            json!({"platform":"macos","type":"press","elementID":observation["elements"][0]["id"],"destructive":true})
        };
        assert!(
            authority
                .confirmation("ses_confirm", generation, 1, action.clone())
                .unwrap()
                .is_none()
        );
        let request = native.pending()[0].clone();
        let targets = native.inventory(text(&request, "candidateID")).await;
        let approval = adapter.approve(
            text(&request, "candidateID"),
            text(&targets[0], "id"),
            super::super::signal(),
        );
        let approved = if mode == "revision" {
            let (approved, observed) =
                futures_util::future::join(approval, authority.observe("ses_confirm", generation))
                    .await;
            assert_eq!(observed.unwrap()["revision"], 2);
            approved
        } else {
            approval.await
        };
        let result = authority
            .perform(
                "ses_confirm",
                generation,
                1,
                "10000000-0000-4000-8000-000000000003",
                action,
            )
            .await;
        if approved.is_ok() {
            assert_eq!(result["outcome"], "applied");
        } else if matches!(
            mode,
            "stopped" | "stopped_in_flight" | "revision" | "drifted"
        ) {
            assert_eq!(result["reason"], "stale");
        } else {
            assert_eq!(result["reason"], "confirmation_required");
        }
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        let operations = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
        (approved, operations)
    }
    #[compio::test]
    async fn named_window_attaches_and_clicks_without_a_picker_or_an_external_confirmation() {
        let log = std::env::temp_dir().join(format!("interaction-window-{}", uuid().unwrap()));
        let program = executable(&format!(
            r#"
while IFS= read -r line; do
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
op=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"operation":"\([^"]*\)".*/\1/p')
log='{}'
printf '%s\n' "$op" >> "$log"
fields=''
case "$op" in
hello) fields=',"version":3,"sessionGrants":true';;
inventory)
    if [ "$(/usr/bin/grep -c ^inventory "$log")" -gt 1 ]; then
        fields=',"targets":[{{"target":{{"windowID":72,"bundleID":"local.synthetic.Example","started":"100:21","pid":4100}},"label":"Example"}},{{"target":{{"pid":4101,"started":"100:25","bundleID":"local.other.App","windowID":75}},"label":"Unrelated"}}]'
    else
        fields=',"targets":[{{"target":{{"pid":4100,"started":"100:21","bundleID":"local.synthetic.Example","windowID":72}},"label":"Example"}},{{"target":{{"pid":4101,"started":"100:25","bundleID":"local.other.App","windowID":75}},"label":"Unrelated"}}]'
    fi;;
attach) case "$line" in *'"windowID":72'*) fields=',"lease":"10000000-0000-4000-8000-000000000001"';; *) exit 1;; esac;;
observe) fields=',"lease":"10000000-0000-4000-8000-000000000001","observation":{{"revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","controls":[{{"id":"0.1","role":"AXButton","label":"Increment","actions":["click"]}}]}}';;
authorize) case "$line" in *'"action":"click"'*'"controlID":"0.1"'*) fields=',"lease":"10000000-0000-4000-8000-000000000001","authorization":"10000000-0000-4000-8000-000000000002"';; *) exit 1;; esac;;
perform)
for field in '"action":"click"' '"controlID":"0.1"' '"authorization":"10000000-0000-4000-8000-000000000002"' '"lease":"10000000-0000-4000-8000-000000000001"' '"windowID":72' '"revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"'; do
    case "$line" in *"$field"*) ;; *) exit 1;; esac
done;;
detach) ;;
*) exit 1;;
esac
printf '{{"id":%s,"generation":"%s","state":"ok"%s}}\n' "$id" "$generation" "$fields"
done"#,
            log.display()
        ));
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: program.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        let (changed, events) = async_channel::unbounded();
        let authority = Authority::new(super::super::Options {
            changed: Arc::new(move |_, _| {
                let _ = changed.try_send(());
            }),
            ..Default::default()
        });
        let native = adapter.mount(&authority).unwrap();
        let discovery = json!({"purpose":"windows","selection":{"platform":"macos","bundleID":"local.synthetic.Example"}});
        let inventory = adapter
            .operation(Operation::Inventory, discovery, super::super::signal())
            .await
            .unwrap();
        let window = inventory
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["bundleID"] == "local.synthetic.Example")
            .unwrap();
        let pending = authority
            .open(
                "ses_window",
                json!({"platform":"macos"}),
                super::super::Control::Background,
                Some(window),
            )
            .unwrap();
        let id = text(&pending, "generation");
        crate::exec::timeout(Duration::from_secs(8), async {
            while authority.status("ses_window")["state"] == "pending" {
                events.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        let status = authority.status("ses_window");
        let mut outcomes = vec![];
        if status["state"] == "active" {
            for revision in 1..=2 {
                let observed = authority.observe("ses_window", id).await.unwrap();
                let mut action = json!({"platform":"macos","type":"click","elementID":observed["elements"][0]["id"]});
                if revision == 2 {
                    action["destructive"] = json!(true);
                    authority
                        .confirm_by_permission("ses_window", id, revision, action.clone())
                        .unwrap();
                }
                outcomes.push(
                    authority
                        .perform("ses_window", id, revision, &uuid().unwrap(), action)
                        .await,
                );
            }
        }
        assert!(native.pending().is_empty());
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        let operations = std::fs::read_to_string(&log).unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(program).unwrap();
        assert!(!operations.contains("choose"), "{operations}");
        assert_eq!(status["state"], "active", "{status} {operations}");
        assert_eq!(outcomes, vec![json!({"outcome":"applied"}); 2]);
        assert_eq!(operations.lines().filter(|s| *s == "authorize").count(), 2);
        assert_eq!(operations.lines().filter(|s| *s == "perform").count(), 2);
    }
    #[compio::test]
    async fn targeted_click_requires_exact_confirmation_before_dispatch() {
        let (approved, operations) = confirm_fixture("pointer").await;
        assert_eq!(approved, Ok(()));
        assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 1);
        assert_eq!(operations.iter().filter(|op| *op == "perform").count(), 1);
    }
    #[compio::test]
    async fn helper_requested_overwrite_keeps_the_exact_unflagged_action() {
        let (approved, operations) = confirm_fixture("overwrite").await;
        assert_eq!(approved, Ok(()));
        assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 1);
        assert_eq!(operations.iter().filter(|op| *op == "perform").count(), 2);
    }
    #[compio::test]
    async fn confirmation_retries_only_pre_authentication_refusals() {
        let (approved, operations) = confirm_fixture("cold").await;
        assert_eq!(approved, Ok(()));
        assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 3);
    }
    #[compio::test]
    async fn confirmation_preserves_declined_and_invalid_receipts_without_retry() {
        for (mode, reason, attempts) in [
            ("denied", "notAuthorized", 1),
            ("invalid", "invalid_reply", 1),
            ("busy", "busy", 5),
            ("custom", "customRefusal", 1),
        ] {
            let (approved, operations) = confirm_fixture(mode).await;
            assert_eq!(approved, Err(ConsentError(reason.into())));
            assert_eq!(
                operations.iter().filter(|op| *op == "authorize").count(),
                attempts
            );
        }
    }
    #[compio::test]
    async fn confirmation_does_not_retry_after_lease_or_revision_changes() {
        for mode in ["stopped", "revision", "stopped_in_flight"] {
            let (approved, operations) = confirm_fixture(mode).await;
            assert_eq!(
                approved,
                Err(ConsentError("stale".into())),
                "{mode}: {operations:?}"
            );
            assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 1);
            assert!(!operations.iter().any(|op| op == "perform"));
        }
    }
    #[compio::test]
    async fn a_window_changed_since_observation_makes_the_retried_perform_stale_not_reconfirm() {
        let (approved, operations) = confirm_fixture("drifted").await;
        assert_eq!(approved, Err(ConsentError("staleRevision".into())));
        assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 1);
        assert_eq!(operations.iter().filter(|op| *op == "perform").count(), 0);
    }
    #[compio::test]
    async fn an_idle_pill_presents_audio_without_authority_then_one_spoken_request_enters_consent()
    {
        let log = std::env::temp_dir().join(format!("ycoding-idle-{}", uuid().unwrap()));
        let executable = live_helper(4, &log);
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        let authority = Authority::new(Default::default());
        let native = authority
            .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
            .unwrap();
        *adapter.native.lock().unwrap() = Some(native.clone());
        *authority.platforms.lock().unwrap() = Some(super::super::Platforms {
            macos: Some(adapter.clone()),
            macos_probe: None,
            profiles: Default::default(),
            chrome: None,
        });
        authority
            .reveal_pill("ses_live", super::super::Control::ShowMe)
            .await
            .unwrap();
        assert!(authority.has_pill());
        assert!(authority.revealed_pill("ses_live").is_some());
        assert_eq!(authority.revealed_pill("ses_other"), None);
        assert_eq!(text(&authority.status("ses_live"), "state"), "unavailable");
        authority
            .pill_audio("ses_live", None, "speaking", "Synthetic preview", Some(0.2))
            .await
            .unwrap();
        assert!(
            authority
                .pill_audio("ses_other", None, "idle", "", None)
                .await
                .is_err()
        );
        assert!(
            authority
                .pill_audio("ses_live", None, "listening", "", Some(1.01))
                .await
                .is_err()
        );
        assert!(
            authority
                .first_spoken("ses_other", "first", "Show me")
                .is_err()
        );
        assert!(native.pending().is_empty());
        assert_eq!(
            wire(&log)
                .iter()
                .map(|v| text(v, "operation"))
                .collect::<Vec<_>>(),
            ["hello", "reveal", "status"]
        );
        authority
            .first_spoken("ses_live", "first", "Where can I change parallel jobs?")
            .unwrap();
        assert!(
            authority
                .first_spoken("ses_live", "first", "Where can I change parallel jobs?")
                .is_err()
        );
        assert_eq!(native.pending().len(), 1);
        assert_eq!(native.pending()[0]["control"], "show_me");
        assert_eq!(authority.status("ses_live")["state"], "pending");
        authority.revoke("ses_live");
        authority.shutdown().await.unwrap();
        std::fs::remove_file(executable).unwrap();
        std::fs::remove_file(log).unwrap();
    }
    #[compio::test]
    async fn a_missing_block_receipt_cannot_confirm_stop_or_restore_dispatch() {
        let (authority, adapter, native, log, executable, status) =
            live_fixture(4, super::super::Control::Attended, Default::default()).await;
        let script = std::fs::read_to_string(&executable)
            .unwrap()
            .replace("block)\n", "block) continue;;\nunused)\n");
        std::fs::write(&executable, script).unwrap();
        let generation = text(&status, "generation");
        let request = native.pending()[0].clone();
        let candidate = text(&request, "candidateID");
        let targets = native.inventory(candidate).await;
        adapter
            .approve(candidate, text(&targets[0], "id"), super::super::signal())
            .await
            .unwrap();
        assert!(
            !authority.stop_confirmed("ses_live", generation).await,
            "Stop needs a controller receipt"
        );
        assert_eq!(authority.status("ses_live")["state"], "stopped");
        assert!(authority.observe("ses_live", generation).await.is_err());
        authority.drain().await.unwrap();
        assert_eq!(
            wire(&log)
                .iter()
                .filter(|m| m["operation"] == "block")
                .count(),
            1
        );
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(executable).unwrap();
        std::fs::remove_file(log).unwrap();
    }
    fn live_helper(version: u32, log: &Path) -> PathBuf {
        live_helper_holding(version, log, false)
    }
    fn live_helper_holding(version: u32, log: &Path, hold_observe: bool) -> PathBuf {
        observed_helper(
            version,
            log,
            hold_observe,
            json!([
                {"id":"0.1","role":"AXSlider","label":"Parallel jobs","actions":["drag"],"value":"4"}
            ]),
        )
    }
    fn observed_helper(version: u32, log: &Path, hold_observe: bool, controls: Value) -> PathBuf {
        assert!(!controls.to_string().contains('\''));
        let hold = if hold_observe { 1 } else { 0 };
        let hello = if version >= 4 {
            r#","version":4,"capabilities":{"modes":["background","attended","show_me"],"overlay":true,"visual":true,"permissions":{"accessibility":"granted","screenRecording":"missing"}}"#
        } else {
            ""
        };
        executable(&format!(
            r#"steered=0
pending=''
while IFS= read -r line; do
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
operation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"operation":"\([^"]*\)".*/\1/p')
printf '%s\n' "$line" >> '{log}'
fields=''
case "$operation" in
fence|inhibit) continue;;
block)
  lease=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"lease":"\([^"]*\)".*/\1/p')
  stopped=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"stoppedAt":\([0-9]*\).*/\1/p')
  if [ -n "$pending" ]; then
    printf '{{"id":%s,"generation":"%s","state":"refused","code":"stopped"}}\n' "$pending" "$generation"
    pending=''
  fi
  printf '{{"generation":"%s","state":"blocked","lease":"%s","stoppedAt":%s,"blockedAt":%s}}\n' "$generation" "$lease" "$stopped" $((stopped + 250000))
  continue;;
hello) fields='{hello}';;
inventory) fields=',"targets":[{{"target":{{"pid":4100,"started":"100:21","bundleID":"local.synthetic.BuildSettings","windowID":72}},"label":"Synthetic"}}]';;
attach|resume|present) fields=',"lease":"10000000-0000-4000-8000-000000000001","shown":true';;
observe) if [ {hold} -eq 1 ]; then pending=$id; continue; fi; fields=',"lease":"10000000-0000-4000-8000-000000000001","observation":{{"revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","controls":{controls}}}';;
authorize) fields=',"authorization":"10000000-0000-4000-8000-000000000002"';;
frame) fields=',"frame":{{"sequence":3,"capturedAt":777000,"capturedAtMs":1700000000000,"width":4,"height":4,"jpeg":"AAAA"}},"dropped":0,"pictureRequiredAfter":1';;
esac
state=ok
if [ "$operation" = perform ]; then state=refused; fields=',"code":"staleInputContext"'; fi
printf '{{"id":%s,"generation":"%s","state":"%s"%s}}\n' "$id" "$generation" "$state" "$fields"
if [ "$operation" = stream ]; then
  printf '{{"generation":"%s","state":"shortcut"}}\n' "$generation"
fi
if [ "$operation" = observe ] && [ $steered -eq 0 ] && [ {version} -ge 4 ]; then
  steered=1
  printf '{{"generation":"%s","state":"steer","lease":"10000000-0000-4000-8000-000000000001","instruction":"just show me where it is"}}\n' "$generation"
  printf '{{"generation":"%s","state":"voice","lease":"10000000-0000-4000-8000-000000000001","enabled":true}}\n' "$generation"
fi
if [ "$operation" = present ]; then
  printf '{{"generation":"%s","state":"userInput","lease":"10000000-0000-4000-8000-000000000001","at":1,"quietUntil":2}}\n' "$generation"
fi
done"#,
            log = log.display()
        ))
    }
    fn wire(log: &Path) -> Vec<Value> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    async fn live_fixture(
        version: u32,
        control: super::super::Control,
        options: super::super::Options,
    ) -> (
        Arc<Authority>,
        Arc<Adapter>,
        Native,
        PathBuf,
        PathBuf,
        Value,
    ) {
        let log =
            std::env::temp_dir().join(format!("ycoding-interaction-live-{}", uuid().unwrap()));
        let executable = live_helper(version, &log);
        let mut adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        Arc::get_mut(&mut adapter).unwrap().admit = |input| {
            Box::pin(async move {
                assert_eq!(input.session_id.as_lossless().as_str(), Some("ses_live"));
                Ok(())
            })
        };
        let authority = Authority::new(options);
        let native = authority
            .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
            .unwrap();
        *adapter.native.lock().unwrap() = Some(native.clone());
        let status = authority
            .request_control("ses_live", json!({"platform":"macos"}), control)
            .unwrap();
        (authority, adapter, native, log, executable, status)
    }
    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn a_streamed_frame_time_reaches_the_helper_and_its_stale_input_refusal_skips_the_command()
     {
        let shortcuts = Arc::new(Mutex::new(0));
        let results = Arc::new(Mutex::new(vec![]));
        let pressed = shortcuts.clone();
        let reported = results.clone();
        let (authority, adapter, native, log, executable, status) = live_fixture(
            4,
            super::super::Control::Attended,
            super::super::Options {
                destinations: Arc::new(|_| json!({"planner":{"kind":"remote","name":"fixture"},"visual":{"kind":"remote","name":"fixture"}})),
                shortcut: Arc::new(move || *pressed.lock().unwrap() += 1),
                command_result: Arc::new(move |_, result| reported.lock().unwrap().push(result)),
                ..Default::default()
            },
        )
        .await;
        let generation = text(&status, "generation").to_owned();
        let request = native.pending()[0].clone();
        let targets = native.inventory(text(&request, "candidateID")).await;
        adapter
            .approve(
                text(&request, "candidateID"),
                text(&targets[0], "id"),
                super::super::signal(),
            )
            .await
            .unwrap();
        let frame = authority
            .frame("ses_live", &generation, None)
            .await
            .unwrap();
        assert_eq!(
            (frame["sequence"].clone(), frame["capturedAt"].clone()),
            (json!(3), json!(777000))
        );
        authority.observe("ses_live", &generation).await.unwrap();
        crate::exec::timeout(Duration::from_secs(2), async {
            while authority.status("ses_live")["task"]["intent"] != 2 {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("helper steer notification did not reach the authority");
        let observation = authority.observe("ses_live", &generation).await.unwrap();
        let revision = observation["revision"].as_u64().unwrap();
        let action = json!({"platform":"macos","type":"setValue","elementID":observation["elements"][0]["id"],"text":"8"});
        let id = uuid().unwrap();
        let captured_at = super::super::now();
        authority
            .command(
                "ses_live",
                &generation,
                json!({"op":"begin","commandID":id,"intent":2,"capturedAt":captured_at,"frameCapturedAt":frame["capturedAt"]}),
            )
            .await;
        let ready = json!({"op":"ready","commandID":id,"intent":2,"capturedAt":captured_at,"revision":revision,"action":action});
        let skipped = json!({"commandID":id,"outcome":"skipped","reason":"stale_input","message":"Skipped command: stale input context."});
        assert_eq!(
            authority
                .command("ses_live", &generation, ready.clone())
                .await,
            skipped
        );
        assert_eq!(*results.lock().unwrap(), [skipped]);
        assert_eq!(
            authority.command("ses_live", &generation, ready).await["reason"],
            "unknown"
        );
        let wire = wire(&log);
        let operations = wire
            .iter()
            .filter_map(|m| m["operation"].as_str())
            .filter(|op| matches!(*op, "stream" | "frame" | "perform"))
            .collect::<Vec<_>>();
        assert_eq!(operations, ["stream", "frame", "perform"]);
        let stream = wire.iter().find(|m| m["operation"] == "stream").unwrap();
        assert_eq!(stream["scope"], "window");
        assert_eq!(stream["visual"], "planner");
        let perform = wire.iter().find(|m| m["operation"] == "perform").unwrap();
        assert_eq!(perform["capturedAt"], 777000);
        crate::exec::timeout(Duration::from_secs(2), async {
            while *shortcuts.lock().unwrap() == 0 {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("helper shortcut notice did not reach the shortcut entry point");
        assert_eq!(*shortcuts.lock().unwrap(), 1);
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn attended_control_negotiates_v4_fences_intent_and_blocks_before_detach() {
        let (authority, adapter, native, log, executable, status) =
            live_fixture(4, super::super::Control::Attended, Default::default()).await;
        assert_eq!(status["state"], "pending");
        let generation = text(&status, "generation").to_owned();
        let request = native.pending()[0].clone();
        let targets = native.inventory(text(&request, "candidateID")).await;
        adapter
            .approve(
                text(&request, "candidateID"),
                text(&targets[0], "id"),
                super::super::signal(),
            )
            .await
            .unwrap();
        let hello = wire(&log)
            .into_iter()
            .find(|m| m["operation"] == "hello")
            .unwrap();
        assert_eq!(
            (hello["version"].clone(), hello["maxVersion"].clone()),
            (json!(3), json!(4))
        );
        let attach = wire(&log)
            .into_iter()
            .find(|m| m["operation"] == "attach")
            .unwrap();
        assert_eq!(attach["control"], "attended");
        assert_eq!(
            authority.capabilities()["macos"]["permissions"],
            json!({"accessibility":"granted","screenRecording":"missing"})
        );
        authority.observe("ses_live", &generation).await.unwrap();
        crate::exec::timeout(Duration::from_secs(2), async {
            while authority.status("ses_live")["task"]["intent"] != 2 {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("helper steer notification did not reach the authority");
        let observation = authority.observe("ses_live", &generation).await.unwrap();
        assert_eq!(observation["elements"][0]["value"], "4");
        let element = observation["elements"][0]["id"].clone();
        let revision = observation["revision"].as_u64().unwrap();
        assert_eq!(
            authority
                .highlight(
                    "ses_live",
                    &generation,
                    revision,
                    json!({"kind":"spotlight","elementID":element,"label":"Parallel jobs","id":"jobs","expiresMs":3000})
                )
                .await,
            json!({"outcome":"shown"})
        );
        assert_eq!(authority.status("ses_live")["task"]["voice"], "requested");
        crate::exec::timeout(Duration::from_secs(2), async {
            while authority
                .highlight("ses_live", &generation, revision, json!({"kind":"clear"}))
                .await
                == json!({"outcome":"shown"})
            {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("helper user input did not clear the observation");
        let present = wire(&log)
            .into_iter()
            .find(|m| m["operation"] == "present")
            .unwrap();
        assert_eq!(
            present["overlay"],
            json!({"kind":"spotlight","controlID":"0.1","label":"Parallel jobs","id":"jobs","expiresMs":3000})
        );
        assert_eq!(present["revision"].as_str().unwrap().len(), 64);
        authority
            .steer(
                "ses_live",
                &generation,
                "Actually, just show me where it is",
                super::super::Source::Typed,
            )
            .unwrap();
        let uptime = || {
            let mut now = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            assert_eq!(
                unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut now) },
                0
            );
            now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
        };
        let before_stop = uptime();
        assert!(authority.stop_confirmed("ses_live", &generation).await);
        let after_stop = uptime();
        authority.drain().await.unwrap();
        let stopped_at = wire(&log)
            .into_iter()
            .find(|m| m["operation"] == "block")
            .and_then(|m| m["stoppedAt"].as_u64());
        let stopped = authority.status("ses_live");
        assert_eq!(
            (stopped["blockedAt"].as_u64(), stopped["cleanup"].clone()),
            (stopped_at.map(|at| at + 250_000), json!("complete")),
            "{stopped}"
        );
        assert!(
            stopped_at.is_some_and(|at| (before_stop..=after_stop).contains(&at)),
            "{stopped_at:?} outside {before_stop}..={after_stop}"
        );
        let operations = wire(&log)
            .into_iter()
            .filter(|m| matches!(m["operation"].as_str(), Some("fence" | "block" | "detach")))
            .map(|m| {
                (
                    m["operation"].as_str().unwrap().to_owned(),
                    m["intent"].as_u64(),
                )
            })
            .collect::<Vec<_>>();
        let block = operations
            .iter()
            .position(|(op, _)| op == "block")
            .expect("no block");
        assert!(
            operations[..block].contains(&("fence".to_owned(), Some(3))),
            "{operations:?}"
        );
        assert!(
            operations[block + 1..].iter().all(|(op, _)| op == "detach"),
            "{operations:?}"
        );
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn a_new_attended_grant_on_the_same_window_goes_active_after_stop_cleanup_settles() {
        let (authority, adapter, native, log, executable, status) =
            live_fixture(4, super::super::Control::Attended, Default::default()).await;
        let grant = |native: &Native| {
            let native = native.clone();
            let adapter = adapter.clone();
            async move {
                let request = native.pending()[0].clone();
                let targets = native.inventory(text(&request, "candidateID")).await;
                adapter
                    .approve(
                        text(&request, "candidateID"),
                        text(&targets[0], "id"),
                        super::super::signal(),
                    )
                    .await
            }
        };
        grant(&native).await.unwrap();
        assert!(authority.stop("ses_live", text(&status, "generation")));
        authority.drain().await.unwrap();
        let again = authority
            .request_control(
                "ses_live",
                json!({"platform":"macos"}),
                super::super::Control::Attended,
            )
            .unwrap();
        assert_eq!(again["state"], "pending", "{again}");
        assert_eq!(grant(&native).await, Ok(()));
        let active = authority.status("ses_live");
        assert_eq!(
            (active["state"].clone(), active["generation"].clone()),
            (json!("active"), again["generation"].clone())
        );
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
    async fn granted(adapter: &Arc<Adapter>, native: &Native) {
        let request = native.pending()[0].clone();
        let targets = native.inventory(text(&request, "candidateID")).await;
        adapter
            .approve(
                text(&request, "candidateID"),
                text(&targets[0], "id"),
                super::super::signal(),
            )
            .await
            .unwrap();
    }
    #[compio::test]
    async fn background_pill_audio_is_bound_to_one_live_generation_even_while_paused() {
        let (authority, adapter, native, log, executable, status) =
            live_fixture(4, super::super::Control::Background, Default::default()).await;
        *authority.platforms.lock().unwrap() = Some(super::super::Platforms {
            macos: Some(adapter.clone()),
            macos_probe: None,
            profiles: Default::default(),
            chrome: None,
        });
        let generation = text(&status, "generation");
        granted(&adapter, &native).await;
        let show = |phase| authority.pill_audio("ses_live", Some(generation), phase, "Voice", None);
        assert!(
            authority
                .pill_audio("ses_other", Some(generation), "listening", "", None)
                .await
                .is_err()
        );
        assert!(
            authority
                .pill_audio("ses_live", Some("wrong"), "listening", "", None)
                .await
                .is_err()
        );
        assert!(show("unrecognized").await.is_err());
        let preparing = show("preparing").await;
        let lease = adapter
            .claims
            .lock()
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .clone();
        assert!(native.pause(&lease, "user_takeover"));
        let listening = show("listening").await;
        let failed = show("failed").await;
        let paused = authority.status("ses_live");
        assert_eq!(paused["state"], "paused");
        assert_eq!(paused["reason"], "user_takeover");
        assert!(authority.observe("ses_live", generation).await.is_err());
        assert!(authority.stop("ses_live", generation));
        authority.drain().await.unwrap();
        assert!(show("listening").await.is_err());
        authority.shutdown().await.unwrap();
        let sent = wire(&log);
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
        assert_eq!([preparing, listening, failed], [Ok(()), Ok(()), Ok(())]);
        let updates = sent
            .iter()
            .filter(|r| r["operation"] == "status")
            .collect::<Vec<_>>();
        assert_eq!(updates.len(), 3);
        assert!(updates.iter().all(|r| r["lease"] == lease));
        assert!(
            !sent
                .iter()
                .any(|r| matches!(text(r, "operation"), "resume" | "perform" | "observe"))
        );
    }
    #[compio::test]
    async fn helper_stop_keeps_the_link_until_detach_and_releases_the_window() {
        let (authority, adapter, native, log, executable, status) =
            live_fixture(4, super::super::Control::Background, Default::default()).await;
        granted(&adapter, &native).await;
        let lease = adapter
            .claims
            .lock()
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .clone();
        adapter.event(json!({"state":"stopped","lease":lease}));
        let stopped = authority.status("ses_live");
        assert_eq!(stopped["generation"], status["generation"]);
        assert_eq!(stopped["state"], "stopped");
        assert!(
            authority
                .observe("ses_live", text(&status, "generation"))
                .await
                .is_err()
        );
        authority.drain().await.unwrap();
        let settled = authority.status("ses_live");
        let released = authority.state.lock().unwrap().targets.is_empty();
        let requests = wire(&log);
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
        assert_eq!(settled["cleanup"], "complete");
        assert!(released);
        assert_eq!(
            requests
                .iter()
                .filter(|r| r["operation"] == "detach" && r["lease"] == lease)
                .count(),
            1
        );
    }
    #[compio::test]
    async fn background_window_read_only_controls_reach_the_session_without_input_authority() {
        for (role, label, controls) in [
            (
                "AXStaticText",
                "Ready",
                json!([
                    {"id":"0.1","role":"AXButton","label":"Export","actions":["press"]},
                    {"id":"0.2","role":"AXStaticText","label":"Ready","actions":[]}
                ]),
            ),
            (
                "AXWindow",
                "Project notes",
                json!([
                    {"id":"0","role":"AXWindow","label":"Project notes","actions":[]}
                ]),
            ),
        ] {
            let log = std::env::temp_dir().join(format!("ycoding-read-only-{}", uuid().unwrap()));
            let executable = observed_helper(4, &log, false, controls);
            let adapter = Adapter::new(Options {
                application: PathBuf::from("/synthetic/YCoding Interaction.app"),
                executable: executable.clone(),
                verify: Arc::new(|_, _| Box::pin(async { true })),
            });
            let authority = Authority::new(Default::default());
            let native = authority
                .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
                .unwrap();
            *adapter.native.lock().unwrap() = Some(native.clone());
            let status = authority
                .request("ses_live", json!({"platform":"macos"}))
                .unwrap();
            let generation = text(&status, "generation");
            granted(&adapter, &native).await;
            let observed = authority
                .observe("ses_live", generation)
                .await
                .expect("readable controls must not retire the grant");
            assert_eq!(authority.status("ses_live")["state"], "active");
            let elements = observed["elements"].as_array().unwrap();
            let row = elements.last().unwrap();
            assert_eq!(row["role"], role);
            assert_eq!(row["label"], label);
            assert_eq!(row["editable"], false);
            assert!(row.get("actions").is_none());
            if role == "AXStaticText" {
                assert_eq!(elements.len(), 2);
                assert_eq!(elements[0]["actions"], json!(["press"]));
            } else {
                assert_eq!(elements.len(), 1);
            }
            let action = json!({"platform":"macos","type":"setValue","elementID":row["id"],"text":"do not send"});
            let result = authority
                .perform(
                    "ses_live",
                    generation,
                    1,
                    "10000000-0000-4000-8000-000000000003",
                    action,
                )
                .await;
            assert_eq!(result, refused("unsupported"));
            assert_eq!(authority.status("ses_live")["state"], "active");
            assert!(
                !wire(&log)
                    .iter()
                    .any(|call| matches!(text(call, "operation"), "authorize" | "perform"))
            );
            authority.shutdown().await.unwrap();
            adapter.shutdown().await.unwrap();
            std::fs::remove_file(log).unwrap();
            std::fs::remove_file(executable).unwrap();
        }
    }
    #[compio::test]
    async fn the_same_control_keeps_its_element_id_across_observations() {
        let (authority, adapter, native, log, executable, status) =
            live_fixture(4, super::super::Control::Background, Default::default()).await;
        let generation = text(&status, "generation").to_owned();
        granted(&adapter, &native).await;
        let first = authority.observe("ses_live", &generation).await.unwrap();
        let second = authority.observe("ses_live", &generation).await.unwrap();
        assert_ne!(first["revision"], second["revision"]);
        assert_eq!(first["elements"][0]["label"], "Parallel jobs");
        assert_eq!(
            first["elements"][0]["id"], second["elements"][0]["id"],
            "{first} {second}"
        );
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
    #[compio::test]
    async fn stop_during_an_in_flight_observation_still_detaches_and_completes_cleanup() {
        let log =
            std::env::temp_dir().join(format!("ycoding-interaction-live-{}", uuid().unwrap()));
        let executable = live_helper_holding(4, &log, true);
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        let authority = Authority::new(Default::default());
        let native = authority
            .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
            .unwrap();
        *adapter.native.lock().unwrap() = Some(native.clone());
        let status = authority
            .request_control(
                "ses_live",
                json!({"platform":"macos"}),
                super::super::Control::Attended,
            )
            .unwrap();
        let generation = text(&status, "generation").to_owned();
        granted(&adapter, &native).await;
        let observing = {
            let authority = authority.clone();
            let generation = generation.clone();
            crate::exec::spawn_local(
                async move { authority.observe("ses_live", &generation).await },
            )
        };
        crate::exec::timeout(Duration::from_secs(2), async {
            while !wire(&log).iter().any(|m| m["operation"] == "observe") {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the observation never reached the helper");
        assert!(authority.stop("ses_live", &generation));
        assert!(observing.await.unwrap().is_err());
        authority.drain().await.unwrap();
        let stopped = authority.status("ses_live");
        assert_eq!(
            (stopped["state"].clone(), stopped["cleanup"].clone()),
            (json!("stopped"), json!("complete")),
            "{stopped}"
        );
        assert!(wire(&log).iter().any(|m| m["operation"] == "detach"));
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
    #[compio::test]
    async fn protocol_3_helper_reports_background_only_and_never_attaches_attended() {
        let (authority, adapter, native, log, executable, _) =
            live_fixture(3, super::super::Control::Background, Default::default()).await;
        let request = native.pending()[0].clone();
        native.inventory(text(&request, "candidateID")).await;
        assert_eq!(
            authority.capabilities()["macos"]["modes"],
            json!(["background"])
        );
        let generation = text(&authority.status("ses_live"), "generation").to_owned();
        assert!(authority.stop("ses_live", &generation));
        authority.drain().await.unwrap();
        let refused = authority
            .request_control(
                "ses_old",
                json!({"platform":"macos"}),
                super::super::Control::Attended,
            )
            .unwrap();
        assert_eq!(
            refused,
            json!({"state":"unavailable","reason":"unsupported"})
        );
        assert!(wire(&log).iter().all(|m| m["operation"] != "attach"));
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
    fn process_alive(pid: i32) -> bool {
        unsafe { libc::kill(pid, 0) == 0 }
    }
    #[compio::test]
    async fn reuses_single_helper_across_inventory_choose_attach_and_cleans_up_abandoned_offers() {
        let log =
            std::env::temp_dir().join(format!("ycoding-interaction-reuse-{}", uuid().unwrap()));
        let executable = executable(&format!(
            r#"printf 'pid:%s\n' "$$" >> '{log}'
while IFS= read -r line; do
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
operation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"operation":"\([^"]*\)".*/\1/p')
printf 'op:%s\n' "$operation" >> '{log}'
fields=''
case "$operation" in
inventory) fields=',"targets":[{{"target":{{"pid":4100,"started":"100:21","bundleID":"local.synthetic.Example","windowID":72}},"label":"Synthetic"}}]' ;;
choose)
  case "$line" in
  *'"sessionID":"ses_reject"'*) ;;
  *)
    selected=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"windows":\[{{"id":"\([^"]*\)".*/\1/p')
    fields=",\"selected\":\"$selected\""
    ;;
  esac ;;
attach) fields=',"lease":"10000000-0000-4000-8000-000000000001"' ;;
esac
printf '{{"id":%s,"generation":"%s","state":"ok"%s}}\n' "$id" "$generation" "$fields"
done"#,
            log = log.display()
        ));
        let read_log = || {
            let content = std::fs::read_to_string(&log).unwrap_or_default();
            let mut pids = Vec::new();
            let mut ops = Vec::new();
            for line in content.lines() {
                if let Some(pid) = line.strip_prefix("pid:") {
                    pids.push(pid.parse::<i32>().unwrap());
                } else if let Some(op) = line.strip_prefix("op:") {
                    ops.push(op.to_owned());
                }
            }
            (pids, ops)
        };
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        let authority = Authority::new(super::super::Options::default());
        let native = authority
            .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
            .unwrap();
        *adapter.native.lock().unwrap() = Some(native.clone());

        let status = authority
            .request("ses_reuse", json!({"platform":"macos"}))
            .unwrap();
        let generation = text(&status, "generation");
        let request = native.pending()[0].clone();
        let candidate = text(&request, "candidateID");
        let targets = native.inventory(candidate).await;
        assert_eq!(targets.len(), 1);
        let selected = adapter
            .choose(&request, &targets, super::super::signal())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(selected, text(&targets[0], "id"));
        adapter
            .approve(candidate, &selected, super::super::signal())
            .await
            .unwrap();
        assert_eq!(authority.status("ses_reuse")["state"], "active");
        let (pids, ops) = read_log();
        assert_eq!(pids.len(), 1);
        assert_eq!(ops, vec!["hello", "inventory", "choose", "attach"]);
        assert!(authority.stop("ses_reuse", generation));
        authority.drain().await.unwrap();
        assert!(!process_alive(pids[0]));

        authority
            .request("ses_reject", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_reject")
            .unwrap();
        let candidate = text(&request, "candidateID");
        let targets = native.inventory(candidate).await;
        assert_eq!(targets.len(), 1);
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 2);
        let reject_pid = pids[1];
        assert!(process_alive(reject_pid));
        assert_eq!(
            adapter
                .choose(&request, &targets, super::super::signal())
                .await
                .unwrap(),
            None
        );
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 2);
        assert!(!process_alive(reject_pid));

        authority
            .request("ses_cancel", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_cancel")
            .unwrap();
        let candidate = text(&request, "candidateID");
        let targets = native.inventory(candidate).await;
        assert_eq!(targets.len(), 1);
        let selected = adapter
            .choose(&request, &targets, super::super::signal())
            .await
            .unwrap()
            .unwrap();
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 3);
        let cancel_pid = pids[2];
        assert!(process_alive(cancel_pid));
        let (cancel_tx, cancel_rx) = watch::channel(true);
        drop(cancel_tx);
        assert_eq!(
            adapter.approve(candidate, &selected, cancel_rx).await,
            Err(ConsentError("stale".into()))
        );
        assert!(!process_alive(cancel_pid));

        authority
            .request("ses_expire", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_expire")
            .unwrap();
        let expire_candidate = text(&request, "candidateID").to_owned();
        let targets = native.inventory(&expire_candidate).await;
        assert_eq!(targets.len(), 1);
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 4);
        let expire_pid = pids[3];
        assert!(process_alive(expire_pid));
        adapter
            .offers
            .lock()
            .unwrap()
            .get_mut(&expire_candidate)
            .unwrap()
            .request["expiresAt"] = json!(0);

        authority
            .request("ses_shutdown", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_shutdown")
            .unwrap();
        let shutdown_candidate = text(&request, "candidateID").to_owned();
        let targets = native.inventory(&shutdown_candidate).await;
        assert_eq!(targets.len(), 1);
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 5);
        let shutdown_pid = pids[4];
        assert!(!process_alive(expire_pid));
        assert!(process_alive(shutdown_pid));

        adapter.shutdown().await.unwrap();
        assert!(!process_alive(shutdown_pid));
        authority.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
}
