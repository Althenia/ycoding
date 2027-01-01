pub mod admission;
pub mod boundary;
pub mod chrome;
#[cfg(test)]
mod consent_tests;
pub(crate) mod flow;
#[cfg(unix)]
pub mod isolated;
#[cfg(unix)]
mod isolated_pipe;
mod live;
pub mod macos;
pub mod planner;
mod script;
mod validation;

use super::computer::Future;
use crate::exec::TaskHandle;
use futures_util::FutureExt;
use see::sync as watch;
pub use serde_json::Value;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    pin::pin,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use url::Url;
use validation::valid_overlay;
pub use validation::{uuid, valid};
fn signal() -> watch::Receiver<bool> {
    static SIGNAL: std::sync::LazyLock<watch::Sender<bool>> =
        std::sync::LazyLock::new(|| watch::channel(false).0);
    SIGNAL.subscribe()
}

pub fn from_domain(value: &impl ycoding_schema::DomainEncode) -> Result<serde_json::Value, Error> {
    serde_json::from_str(&ycoding_schema::stringify_json(&value.encode()))
        .map_err(|_| Error("invalid"))
}
pub fn to_domain<T: ycoding_schema::DomainDecode>(value: &serde_json::Value) -> Result<T, Error> {
    let value = ycoding_schema::parse_json(&value.to_string()).map_err(|_| Error("invalid"))?;
    T::decode(&value).map_err(|_| Error("invalid"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Inventory,
    Attach,
    Observe,
    Perform,
    Preview,
    Resume,
    Run,
    Detach,
}
impl Operation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inventory => "inventory",
            Self::Attach => "attach",
            Self::Observe => "observe",
            Self::Perform => "perform",
            Self::Preview => "preview",
            Self::Resume => "resume",
            Self::Run => "run",
            Self::Detach => "detach",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Interaction {0}")]
pub struct Error(pub &'static str);
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentError(pub String);
impl From<Error> for ConsentError {
    fn from(error: Error) -> Self {
        Self(
            if error.0 == "cleanup" {
                "error"
            } else {
                error.0
            }
            .into(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Background,
    Attended,
    ShowMe,
}
impl Control {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Attended => "attended",
            Self::ShowMe => "show_me",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "background" => Some(Self::Background),
            "attended" => Some(Self::Attended),
            "show_me" => Some(Self::ShowMe),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fence {
    Intent(u64),
    Block,
    Inhibit { intent: u64, until: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Typed,
    Spoken,
}
impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Typed => "typed",
            Self::Spoken => "spoken",
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    pub attended: bool,
    pub show_me: bool,
    pub overlay: bool,
    pub permissions: serde_json::Map<String, Value>,
}
impl Capabilities {
    fn supports(&self, control: Control) -> bool {
        match control {
            Control::Background => true,
            Control::Attended => self.attended,
            Control::ShowMe => self.show_me,
        }
    }
    fn report(&self) -> Value {
        let modes = [Control::Background, Control::Attended, Control::ShowMe]
            .into_iter()
            .filter(|c| self.supports(*c))
            .map(Control::as_str)
            .collect::<Vec<_>>();
        json!({"modes":modes,"overlay":self.overlay,"permissions":self.permissions})
    }
}

pub trait Driver: Send + Sync {
    fn platform(&self) -> &'static str;
    fn supports_flow(&self) -> bool {
        false
    }
    fn flow(
        &self,
        _input: Value,
        _cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async { Err(Error("unsupported")) })
    }
    fn call(
        &self,
        operation: Operation,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>>;
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn needs_block_receipt(&self) -> bool {
        false
    }
    fn fence(&self, _lease: &str, _fence: Fence) {}
    fn present(
        &self,
        _input: Value,
        _cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async { Err(Error("unsupported")) })
    }
    fn frame(
        &self,
        _input: Value,
        _cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async { Err(Error("unsupported")) })
    }
}
pub type SessionCheck = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type SessionLabel = Arc<dyn Fn(&str) -> Result<String, Error> + Send + Sync>;
pub type Changed = Arc<dyn Fn(&str, &str) + Send + Sync>;
pub type Record = Arc<dyn Fn(&str, Value) + Send + Sync>;
pub type Destinations = Arc<dyn Fn(&str) -> Value + Send + Sync>;
pub type CommandResult = Arc<dyn Fn(&str, Value) + Send + Sync>;
pub type PointerSpeed = Arc<dyn Fn(&str) -> String + Send + Sync>;
pub type Shortcut = Arc<dyn Fn() + Send + Sync>;
pub type PlannerSource =
    Arc<dyn Fn(&str) -> Future<'static, Option<Arc<planner::Planner>>> + Send + Sync>;
type Talker = live::Line;
pub type CaptureAdmission =
    Arc<dyn Fn(String, String, Value) -> Future<'static, Result<(), Error>> + Send + Sync>;
pub struct Options {
    pub usable: SessionCheck,
    pub label: SessionLabel,
    pub changed: Changed,
    pub record: Record,
    pub destinations: Destinations,
    pub command_result: CommandResult,
    pub pointer_speed: PointerSpeed,
    pub planner: PlannerSource,
    pub shortcut: Shortcut,
    pub timeout: Duration,
    pub speech: planner::Speech,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            usable: Arc::new(|_| true),
            label: Arc::new(|_| Ok(String::new())),
            changed: Arc::new(|_, _| {}),
            record: Arc::new(|_, _| {}),
            destinations: Arc::new(
                |_| json!({"planner":{"kind":"unknown"},"visual":{"kind":"off"}}),
            ),
            command_result: Arc::new(|_, _| {}),
            pointer_speed: Arc::new(|_| "normal".into()),
            planner: Arc::new(|_| Box::pin(async { None })),
            shortcut: Arc::new(|| {}),
            timeout: Duration::from_secs(10),
            speech: planner::Speech::default(),
        }
    }
}
const ATTENDED_LIFETIME: Duration = Duration::from_secs(300);
const BACKGROUND_LIFETIME: Duration = Duration::from_secs(900);
const MAX_SIGNALS: usize = 32;
const MAX_STEERS: usize = 512;
const MAX_STEER_INSTRUCTIONS: usize = 8;
const MAX_REQUEST: usize = 128;
pub enum Reservation {
    Reserved { intent: u64 },
    Committed(Value),
}
struct Reserved {
    request: String,
    instruction: String,
    intent: u64,
    source: Source,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Admission {
    Pending,
    Committed,
    Retired,
}
#[derive(Default)]
struct Steering {
    reserved: Option<Reserved>,
    requests: HashMap<String, (String, Admission)>,
}
#[derive(Default)]
struct Task {
    instructed: bool,
    step: Option<String>,
    outcome: Option<&'static str>,
    expect: Option<Value>,
    voice: Option<&'static str>,
    anchor: Option<Value>,
    note: Option<String>,
    instructions: Vec<String>,
    settled: Option<u64>,
}
#[derive(Default)]
struct Stream {
    commands: HashMap<String, Command>,
    settled: VecDeque<String>,
    last_input: u64,
    guard_until: u64,
    picture_after: u64,
}
impl Stream {
    fn end(&mut self, id: &str) -> Option<Command> {
        if self.settled.len() == MAX_SETTLED {
            self.settled.pop_front();
        }
        self.settled.push_back(id.to_owned());
        self.commands.remove(id)
    }
    fn is_settled(&self, id: &str) -> bool {
        self.settled.iter().any(|settled| settled == id)
    }
}
struct Command {
    intent: u64,
    captured_at: u64,
    revision: Option<u64>,
    action: Value,
    expect: Option<Value>,
    frame_at: Option<u64>,
}
impl Command {
    fn merge(&mut self, update: &Value) {
        if let Some(captured_at) = update["capturedAt"].as_u64() {
            self.captured_at = captured_at;
        }
        if let Some(revision) = update["revision"].as_u64() {
            self.revision = Some(revision);
        }
        if update["action"].is_object() {
            self.action = update["action"].clone();
        }
        if update["expect"].is_object() {
            self.expect = Some(update["expect"].clone());
        }
        if let Some(frame_at) = update["frameCapturedAt"].as_u64() {
            self.frame_at = Some(frame_at);
        }
    }
    fn preview(&self, id: &str) -> Option<Value> {
        let element = self.action["elementID"].as_str()?;
        Some(match self.action["text"].as_str() {
            Some(text) => {
                json!({"kind":"typing","elementID":element,"label":text.chars().take(128).collect::<String>(),"commandID":id})
            }
            None => json!({"kind":"pointer","elementID":element,"commandID":id}),
        })
    }
}
const MAX_COMMANDS: usize = 16;
const MAX_SETTLED: usize = 64;
const INHIBIT_QUIET: u64 = 2_000;
type Presenter = (Arc<dyn Driver>, String, watch::Receiver<bool>);
fn skipped(id: &str, reason: &str) -> Value {
    json!({"commandID":id,"outcome":"skipped","reason":reason,"message":"Skipped command: stale input context."})
}
struct Candidate {
    request: Value,
    targets: HashMap<String, Value>,
    busy: bool,
    proof: Option<Value>,
}
struct Entry {
    flow: Option<flow::Grant>,
    blocked: watch::Sender<Option<bool>>,
    key: String,
    driver: Arc<dyn Driver>,
    generation: String,
    status: Value,
    label: String,
    candidate: Option<Candidate>,
    target: Option<Value>,
    lease: Option<String>,
    revision: Option<u64>,
    // Element IDs and their confirmation requirements belong to one observation.
    confirmation_targets: HashSet<String>,
    last_revision: u64,
    busy: bool,
    previewing: bool,
    capturing: bool,
    calls: HashSet<String>,
    cancel: watch::Sender<bool>,
    timer: Option<TaskHandle<()>>,
    control: Control,
    capabilities: Capabilities,
    intent: watch::Sender<u64>,
    elements: HashSet<String>,
    anchors: HashMap<String, String>,
    task: Task,
    stream: Stream,
    talker: Option<Talker>,
    steering: Steering,
    frames: Option<bool>,
    route: Option<Value>,
}
impl Entry {
    fn signal(&self, signal: planner::talker::Signal) {
        if let Some(talker) = &self.talker {
            let _ = talker.try_send(signal);
        }
    }
    fn instruct(&self, instruction: &str) {
        self.signal(planner::talker::Signal::Instruction {
            text: instruction.into(),
            intent: self.intent(),
        });
    }
    fn presenter(&self) -> Option<Presenter> {
        self.lease
            .clone()
            .filter(|_| self.capabilities.overlay)
            .map(|lease| (self.driver.clone(), lease, self.cancel.subscribe()))
    }
    fn live(&self) -> bool {
        self.capabilities.attended || self.capabilities.show_me
    }
    fn recorded(&self) -> bool {
        self.control != Control::Background || self.task.instructed
    }
    fn current(&self, generation: &str) -> bool {
        self.generation == generation
            && !*self.cancel.borrow()
            && matches!(text(&self.status, "state"), "active" | "paused")
    }
    fn intent(&self) -> u64 {
        *self.intent.borrow()
    }
    fn advance(&mut self) -> u64 {
        if let Some(grant) = self.flow.as_mut() {
            grant.transfer = None;
        }
        let next = self.intent() + 1;
        let _ = self.intent.send_replace(next);
        self.revision = None;
        self.candidate = None;
        self.task.expect = None;
        self.task.note = None;
        next
    }
    fn pending_decisions(&self) -> u64 {
        u64::from(self.candidate.as_ref().is_some_and(|c| {
            c.request["purpose"] == "confirm"
                && c.proof.is_none()
                && c.request["expiresAt"].as_u64().is_some_and(|v| v > now())
        }))
    }
    fn view(&self) -> Value {
        let mut status = self.status.clone();
        if self.control != Control::Background {
            status["control"] = json!(self.control.as_str());
        }
        if self.recorded() && matches!(text(&status, "state"), "active" | "paused" | "stopped") {
            let mut task =
                json!({"intent":self.intent(),"pendingDecisions":self.pending_decisions()});
            if let Some(step) = &self.task.step {
                task["step"] = json!(step);
            }
            if let Some(outcome) = self.task.outcome {
                task["outcome"] = json!(outcome);
                if let Some(step) = &self.task.step {
                    task["summary"] = json!(format!("{step} {outcome}"));
                }
            }
            if let Some(note) = &self.task.note {
                task["summary"] = json!(note);
            }
            if let Some(voice) = self.task.voice {
                task["voice"] = json!(voice);
            }
            if let Some(anchor) = &self.task.anchor {
                task["anchor"] = anchor.clone();
            }
            status["task"] = task;
        }
        status
    }
    fn fact(&self, kind: &str) -> Option<Value> {
        self.recorded().then(|| {
            let mut fact = json!({"kind":kind,"generation":self.generation,"intent":self.intent(),"time":now(),"control":self.control.as_str()});
            fact["summary"] = json!(match kind {
                "instruction" => "Instruction accepted".to_owned(),
                "correction" => "Correction accepted".to_owned(),
                "approval" => "Action approved".to_owned(),
                _ => match (&self.task.step, self.task.outcome) {
                    (Some(step), Some(outcome)) if kind == "outcome" => format!("{step} {outcome}"),
                    _ => kind.to_owned(),
                },
            });
            fact
        })
    }
}
fn step(action: &Value) -> String {
    let kind = text(action, "type");
    match (
        kind,
        action["positionPercent"].as_u64(),
        text(action, "direction"),
    ) {
        ("drag", Some(percent), _) => format!("drag {percent}%"),
        ("key", _, direction) if !direction.is_empty() => format!("key {direction}"),
        _ => kind.chars().take(32).collect(),
    }
}
fn observable(mut expect: Value, elements: &HashSet<String>) -> Value {
    if expect.get("value").is_none()
        && expect.get("absent").is_none()
        && elements.contains(text(&expect, "elementID"))
    {
        expect["unverifiable"] = json!(true);
    }
    expect
}
fn chrome_expectation(
    kind: &str,
    expect: Value,
    action: &Value,
    anchors: &HashMap<String, String>,
    elements: &HashSet<String>,
) -> Value {
    let unverifiable = json!({"unverifiable": true});
    if expect["elementID"].is_null() {
        return if expect.get("absent").is_some() {
            unverifiable
        } else {
            observable(expect, elements)
        };
    }
    let plain = expect.as_object().is_some_and(|fields| {
        fields
            .keys()
            .all(|key| matches!(key.as_str(), "elementID" | "value" | "absent"))
    });
    let anchor = match kind {
        "chrome-owned" | "chrome-isolated" => {
            expect["elementID"].as_str().and_then(|id| anchors.get(id))
        }
        _ => None,
    };
    let tied = match expect.get("value") {
        Some(value) => {
            action["type"] == "fill"
                && action["elementID"] == expect["elementID"]
                && action["text"] == *value
        }
        None => expect["absent"] == true && action["elementID"] == expect["elementID"],
    };
    match anchor {
        Some(anchor) if plain && tied => {
            let mut bound = json!({"anchor": anchor});
            for key in ["value", "absent"] {
                if let Some(wanted) = expect.get(key) {
                    bound[key] = wanted.clone();
                }
            }
            bound
        }
        _ => unverifiable,
    }
}
fn satisfied(expect: &Value, observation: &Value, evidence: Option<&str>) -> bool {
    if expect["unverifiable"] == true {
        return false;
    }
    if let Some(evidence) = evidence {
        return expect["bound"] == true && evidence == "verified";
    }
    if expect["bound"] == true {
        return false;
    }
    if expect.get("anchor").is_some() {
        return observation["check"]["verified"] == true;
    }
    if expect["unverifiable"] == true || expect["absent"] == true {
        return false;
    }
    let matches = |element: &Value| {
        ["elementID", "role", "label", "value"].iter().all(|key| {
            let field = if *key == "elementID" { "id" } else { key };
            expect
                .get(*key)
                .is_none_or(|wanted| element.get(field) == Some(wanted))
        })
    };
    observation["elements"]
        .as_array()
        .is_some_and(|elements| elements.iter().any(matches))
}
impl Drop for Entry {
    fn drop(&mut self) {
        let _ = self.cancel.send_replace(true);
        if let Some(mut timer) = self.timer.take() {
            timer.abort();
        }
    }
}
#[derive(Default)]
struct State {
    entries: HashMap<String, Entry>,
    drivers: HashMap<String, Arc<dyn Driver>>,
    targets: HashMap<(String, String), String>,
    closed: bool,
}
pub struct Authority {
    platforms: Mutex<Option<Platforms>>,
    launching: async_lock::Mutex<()>,
    state: Mutex<State>,
    options: Options,
    pending: async_broadcast::Sender<(String, Value)>,
    _pending_inactive: async_broadcast::InactiveReceiver<(String, Value)>,
    tasks: Mutex<Vec<TaskHandle<()>>>,
    capture: Mutex<Option<CaptureAdmission>>,
}
struct MacosProbe {
    ready: watch::Receiver<Option<bool>>,
    cancel: watch::Sender<bool>,
    task: Option<TaskHandle<()>>,
}
struct Platforms {
    macos: Option<Arc<macos::Adapter>>,
    macos_probe: Option<MacosProbe>,
    profiles: std::path::PathBuf,
    chrome: Option<Arc<chrome::Transport>>,
}
impl Platforms {
    fn chrome_ready(&self) -> Option<&Arc<macos::Adapter>> {
        self.macos.as_ref().filter(|_| {
            self.macos_probe
                .as_ref()
                .is_some_and(|probe| *probe.ready.borrow() == Some(true))
        })
    }
}
struct Cleanup {
    session: String,
    generation: String,
    driver: Arc<dyn Driver>,
    lease: String,
    key: String,
    target: Option<String>,
    reason: &'static str,
}

impl Authority {
    pub fn new(options: Options) -> Arc<Self> {
        let (mut pending, pending_rx) = async_broadcast::broadcast(128);
        pending.set_overflow(true);
        let _pending_inactive = pending_rx.deactivate();
        Arc::new(Self {
            platforms: Mutex::new(None),
            launching: async_lock::Mutex::new(()),
            state: Mutex::new(State::default()),
            options,
            pending,
            _pending_inactive,
            tasks: Mutex::new(vec![]),
            capture: Mutex::new(None),
        })
    }
    pub async fn mount_platforms(
        self: &Arc<Self>,
        macos: Option<Arc<macos::Adapter>>,
        profiles: std::path::PathBuf,
    ) -> Result<(), Error> {
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).closed {
            return Err(Error("unavailable"));
        }
        if self
            .platforms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return Err(Error("busy"));
        }
        if let Some(macos) = &macos {
            macos.mount(self)?;
        }
        let macos_probe = macos.as_ref().map(|macos| {
            let (ready_tx, ready) = watch::channel(None);
            let (cancel, cancelled) = watch::channel(false);
            let adapter = macos.clone();
            let timeout_cancel = cancel.clone();
            let task = crate::exec::spawn(async move {
                let mut probe = pin!(adapter.preflight(cancelled).fuse());
                let available = {
                    let mut sleep_fut = pin!(crate::exec::sleep(Duration::from_secs(10)).fuse());
                    futures_util::select! {
                        available = probe => Some(available),
                        () = sleep_fut => None,
                    }
                };
                let available = match available {
                    Some(true) => true,
                    Some(false) => {
                        tracing::info!("Interaction helper failed passive file or signature check");
                        false
                    }
                    None => {
                        tracing::info!("Interaction helper verification timed out");
                        let _ = timeout_cancel.send_replace(true);
                        probe.await;
                        false
                    }
                };
                let _ = ready_tx.send_replace(Some(available));
            });
            MacosProbe {
                ready,
                cancel,
                task: Some(task),
            }
        });
        *self.platforms.lock().unwrap_or_else(|e| e.into_inner()) = Some(Platforms {
            macos,
            macos_probe,
            profiles,
            chrome: None,
        });
        Ok(())
    }
    pub fn bind_chrome(
        self: &Arc<Self>,
        origin: &str,
    ) -> Result<Option<Arc<chrome::Transport>>, Error> {
        let mut platforms = self.platforms.lock().unwrap_or_else(|e| e.into_inner());
        let Some(platforms) = platforms.as_mut() else {
            return Ok(None);
        };
        if let Some(chrome) = &platforms.chrome {
            return if chrome.origin() == origin {
                Ok(Some(chrome.clone()))
            } else {
                Err(Error("origin_changed"))
            };
        }
        let Some(macos) = platforms.chrome_ready().cloned() else {
            return Ok(None);
        };
        let chrome =
            chrome::Transport::new_bound(self, &macos, origin, platforms.profiles.clone())?;
        platforms.chrome = Some(chrome.clone());
        Ok(Some(chrome))
    }
    pub async fn bind_chrome_async(
        self: &Arc<Self>,
        origin: &str,
    ) -> Result<Option<Arc<chrome::Transport>>, Error> {
        let wait = {
            let mut platforms = self.platforms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(platforms) = platforms.as_mut() else {
                return Ok(None);
            };
            if let Some(chrome) = &platforms.chrome {
                return if chrome.origin() == origin {
                    Ok(Some(chrome.clone()))
                } else {
                    Err(Error("origin_changed"))
                };
            }
            if let Some(macos) = platforms.chrome_ready().cloned() {
                let chrome =
                    chrome::Transport::new_bound(self, &macos, origin, platforms.profiles.clone())?;
                platforms.chrome = Some(chrome.clone());
                return Ok(Some(chrome));
            }
            platforms
                .macos_probe
                .as_ref()
                .filter(|probe| probe.ready.borrow().is_none())
                .map(|probe| probe.ready.clone())
        };
        let Some(mut ready) = wait else {
            return Ok(None);
        };
        let _ = ready.wait_for(Option::is_some).await;
        self.bind_chrome(origin)
    }
    pub(super) async fn verify_native_helper(&self, helper: &Arc<macos::Adapter>) -> bool {
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).closed {
            return false;
        }
        let (cancel, cancelled) = watch::channel(false);
        let mut shutdown = helper.subscribe_cancel();
        let mut probe = pin!(helper.available(cancelled).fuse());
        let mut sleep_fut = pin!(crate::exec::sleep(Duration::from_secs(10)).fuse());
        let mut stop_fut = pin!(shutdown.wait_for(|v| *v).fuse());
        let available = futures_util::select! {
            available = probe => Some(available),
            () = sleep_fut => None,
            _ = stop_fut => None,
        };
        match available {
            Some(available) => available,
            None => {
                let _ = cancel.send_replace(true);
                probe.await;
                false
            }
        }
    }
    pub fn register(self: &Arc<Self>, key: &str, driver: Arc<dyn Driver>) -> Result<Native, Error> {
        if key != driver.platform() && !(key == "chrome-isolated" && driver.platform() == "chrome")
        {
            return Err(Error("unavailable"));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(Error("unavailable"));
        }
        if state.drivers.contains_key(key) {
            return Err(Error("busy"));
        }
        state.drivers.insert(key.into(), driver.clone());
        Ok(Native {
            authority: Arc::downgrade(self),
            key: key.into(),
            driver,
        })
    }
    pub fn usable(&self, session: &str) -> bool {
        (self.options.usable)(session)
    }
    pub fn owns_resources(&self, session: &str) -> bool {
        let Ok(state) = self.state.try_lock() else {
            return true;
        };
        state.closed
            || state.entries.get(session).is_some_and(|entry| {
                !matches!(text(&entry.status, "state"), "unavailable" | "stopped")
                    || entry.status["cleanup"]
                        .as_str()
                        .is_some_and(|status| status != "complete")
                    || entry.busy
                    || entry.capturing
                    || entry.previewing
                    || !entry.calls.is_empty()
            })
    }

    pub fn status(&self, session: &str) -> Value {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(session)
            .map(Entry::view)
            .unwrap_or_else(|| json!({"state":"unavailable"}))
    }
    pub fn detail(&self, session: &str) -> Value {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state.entries.get(session) else {
            return json!({});
        };
        let mut detail = json!({"generation":entry.generation});
        if let Some(target) = &entry.target {
            detail["target"] = target["kind"].clone();
        }
        detail
    }
    pub fn intent(&self, session: &str) -> Option<watch::Receiver<u64>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(session)
            .map(|e| e.intent.subscribe())
    }
    pub fn capabilities(&self) -> Value {
        let macos_probe_ready = self
            .platforms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|platforms| platforms.macos_probe.as_ref())
            .map(|probe| *probe.ready.borrow());
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Value::Object(
            state
                .drivers
                .iter()
                .filter(|(key, _)| {
                    !(key.as_str() == "macos"
                        && matches!(macos_probe_ready, Some(None | Some(false))))
                })
                .map(|(key, driver)| (key.clone(), driver.capabilities().report()))
                .collect(),
        )
    }
    pub fn destinations(&self, session: &str) -> Value {
        (self.options.destinations)(session)
    }
    pub async fn resolved_destinations(&self, session: &str) -> Value {
        let attached = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(session)
            .and_then(|entry| entry.route.clone());
        if let Some(route) = attached {
            return route;
        }
        match (self.options.planner)(session).await {
            Some(planner) => planner.destinations(),
            None => (self.options.destinations)(session),
        }
    }
    pub fn speech(&self) -> &planner::Speech {
        &self.options.speech
    }
    pub fn request_control(
        self: &Arc<Self>,
        session: &str,
        selection: Value,
        control: Control,
    ) -> Result<Value, Error> {
        self.open(session, selection, control, None)
    }
    pub fn steer(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        instruction: &str,
        source: Source,
    ) -> Result<Value, Error> {
        let request = uuid()?;
        match self.reserve_steer(session, generation, &request, instruction, source)? {
            Reservation::Committed(view) => Ok(view),
            Reservation::Reserved { .. } => self.commit(session, generation, &request, None),
        }
    }
    pub fn reserve_steer(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        request: &str,
        instruction: &str,
        source: Source,
    ) -> Result<Reservation, Error> {
        let length = instruction.chars().count();
        if !(1..=planner::MAX_INSTRUCTION).contains(&length)
            || instruction.chars().any(char::is_control)
            || !(1..=MAX_REQUEST).contains(&request.chars().count())
            || request.chars().any(char::is_control)
        {
            return Err(Error("invalid"));
        }
        let digest = crate::session::prompt_cache::sha256(instruction);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.entries.get_mut(session).ok_or(Error("stale"))?;
        if !entry.current(generation) {
            return Err(Error("stale"));
        }
        if let Some((known, admission)) = entry.steering.requests.get(request) {
            if *known != digest {
                return Err(Error("invalid"));
            }
            return match admission {
                Admission::Committed => Ok(Reservation::Committed(entry.view())),
                Admission::Pending
                    if entry
                        .steering
                        .reserved
                        .as_ref()
                        .is_some_and(|r| r.request == request && r.intent == entry.intent()) =>
                {
                    Ok(Reservation::Reserved {
                        intent: entry.intent(),
                    })
                }
                Admission::Pending | Admission::Retired => Err(Error("stale")),
            };
        }
        if entry.steering.requests.len() >= MAX_STEERS {
            drop(state);
            self.retire(session, Some(generation), "expired");
            return Err(Error("stale"));
        }
        let busy = entry
            .talker
            .as_ref()
            .is_some_and(|talker| talker.len() >= MAX_SIGNALS);
        let intent = entry.advance();
        if let Some(previous) = entry.steering.reserved.take()
            && let Some((_, admission)) = entry.steering.requests.get_mut(&previous.request)
        {
            *admission = Admission::Retired;
        }
        if busy {
            entry.task.instructions.clear();
            entry.signal(planner::talker::Signal::StopAction);
        } else {
            entry
                .steering
                .requests
                .insert(request.into(), (digest, Admission::Pending));
            entry.steering.reserved = Some(Reserved {
                request: request.into(),
                instruction: instruction.into(),
                intent,
                source,
            });
        }
        let fence = entry
            .lease
            .clone()
            .map(|lease| (entry.driver.clone(), lease));
        drop(state);
        if let Some((driver, lease)) = fence {
            driver.fence(&lease, Fence::Intent(intent));
        }
        (self.options.changed)(session, generation);
        match busy {
            true => Err(Error("busy")),
            false => Ok(Reservation::Reserved { intent }),
        }
    }
    pub fn commit_steer(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        request: &str,
        message_id: &str,
    ) -> Result<Value, Error> {
        self.commit(session, generation, request, Some(message_id))
    }
    pub fn release_steer(&self, session: &str, generation: &str, request: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state
            .entries
            .get_mut(session)
            .filter(|e| e.generation == generation)
        else {
            return false;
        };
        let Some(admission) = entry
            .steering
            .requests
            .get_mut(request)
            .map(|(_, admission)| admission)
            .filter(|admission| **admission == Admission::Pending)
        else {
            return false;
        };
        *admission = Admission::Retired;
        if entry
            .steering
            .reserved
            .take_if(|r| r.request == request)
            .is_some_and(|r| r.intent == entry.intent())
        {
            entry.task.instructions.clear();
            entry.signal(planner::talker::Signal::StopAction);
        }
        drop(state);
        (self.options.changed)(session, generation);
        true
    }
    fn commit(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        request: &str,
        message_id: Option<&str>,
    ) -> Result<Value, Error> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.entries.get_mut(session).ok_or(Error("stale"))?;
        if entry.generation != generation {
            return Err(Error("stale"));
        }
        match entry.steering.requests.get(request) {
            Some((_, Admission::Committed)) => return Ok(entry.view()),
            None => return Err(Error("stale")),
            Some(_) => {}
        }
        let (current, intent) = (entry.current(generation), entry.intent());
        let reserved = entry
            .steering
            .reserved
            .take_if(|r| r.request == request)
            .filter(|r| r.intent == intent && current);
        if let Some((_, admission)) = entry.steering.requests.get_mut(request) {
            *admission = match reserved {
                Some(_) => Admission::Committed,
                None => Admission::Retired,
            };
        }
        let Some(reserved) = reserved else {
            return Err(Error("stale"));
        };
        let kind = if entry.task.instructed {
            "correction"
        } else {
            "instruction"
        };
        entry.task.instructed = true;
        if entry.task.instructions.len() == MAX_STEER_INSTRUCTIONS {
            entry.task.instructions.remove(0);
        }
        entry.task.instructions.push(reserved.instruction.clone());
        entry.instruct(&reserved.instruction);
        if let Some(message_id) = message_id {
            entry.task.anchor = Some(json!({"messageID":bounded_label(message_id)}));
        }
        if entry.control != Control::Background {
            if let Some(mut timer) = entry.timer.take() {
                timer.abort();
            }
            entry.timer = Some(self.expiry(session, generation, ATTENDED_LIFETIME));
        }
        let mut fact = entry.fact(kind);
        if let Some(fact) = fact.as_mut() {
            fact["source"] = json!(reserved.source.as_str());
        }
        let view = entry.view();
        drop(state);
        (self.options.changed)(session, generation);
        if let Some(fact) = fact {
            (self.options.record)(session, fact);
        }
        Ok(view)
    }
    pub fn pause(&self, session: &str, generation: &str, reason: &str) -> bool {
        self.pause_session(session, generation, reason)
    }
    pub fn stop_action(&self, session: &str, generation: &str) -> Value {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state.entries.get_mut(session) else {
            return json!({"state":"unavailable"});
        };
        if !entry.current(generation) {
            return entry.view();
        }
        let intent = entry.advance();
        entry.task.instructions.clear();
        entry.signal(planner::talker::Signal::StopAction);
        let fact = entry.fact("termination").map(|mut fact| {
            fact["scope"] = json!("action");
            fact["reason"] = json!("stopped");
            fact
        });
        let fence = entry
            .lease
            .clone()
            .map(|lease| (entry.driver.clone(), lease));
        let view = entry.view();
        drop(state);
        if let Some((driver, lease)) = fence {
            driver.fence(&lease, Fence::Intent(intent));
        }
        (self.options.changed)(session, generation);
        if let Some(fact) = fact {
            (self.options.record)(session, fact);
        }
        view
    }
    pub async fn highlight(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        overlay: Value,
    ) -> Value {
        let prepared = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state.entries.get_mut(session) else {
                return refused("stale");
            };
            if !entry.current(generation)
                || entry.status["state"] != "active"
                || entry.revision != Some(revision)
            {
                return refused("stale");
            }
            if !valid_overlay(&overlay, &entry.elements) {
                return refused("policy");
            }
            if !entry.capabilities.overlay {
                return refused("unsupported");
            }
            let Some(lease) = entry.lease.clone() else {
                return refused("stale");
            };
            entry.task.step = Some("highlight".into());
            entry.task.outcome = None;
            (entry.driver.clone(), lease, entry.cancel.subscribe())
        };
        let (driver, lease, cancel) = prepared;
        let shown = crate::exec::timeout(
            self.options.timeout,
            driver.present(
                json!({"id":lease,"revision":revision,"overlay":overlay}),
                cancel,
            ),
        )
        .await;
        (self.options.changed)(session, generation);
        match shown {
            Ok(Ok(_)) => json!({"outcome":"shown"}),
            _ => refused("unsupported"),
        }
    }
    pub fn target(&self, session: &str, generation: &str) -> Option<Value> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.entries.get(session)?;
        (entry.generation == generation
            && entry.status["state"] == "active"
            && !*entry.cancel.borrow())
        .then(|| entry.target.clone())
        .flatten()
    }
    pub fn request(self: &Arc<Self>, session: &str, selection: Value) -> Result<Value, Error> {
        self.open(session, selection, Control::Background, None)
    }
    fn open(
        self: &Arc<Self>,
        session: &str,
        selection: Value,
        control: Control,
        window: Option<&Value>,
    ) -> Result<Value, Error> {
        self.open_scoped(session, selection, control, window, None)
    }
    fn open_scoped(
        self: &Arc<Self>,
        session: &str,
        mut selection: Value,
        control: Control,
        window: Option<&Value>,
        flow: Option<flow::Grant>,
    ) -> Result<Value, Error> {
        if !valid("Request", &selection) {
            return Ok(json!({"state":"unavailable"}));
        }
        if let Some(raw) = selection["url"].as_str() {
            let parsed = Url::parse(raw).map_err(|_| Error("unavailable"))?;
            selection["url"] = json!(parsed.as_str());
        }
        let key = if selection["mode"] == "isolated" {
            "chrome-isolated"
        } else {
            selection["platform"].as_str().ok_or(Error("unavailable"))?
        }
        .to_owned();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prior) = state.entries.get(session)
            && (prior.status["state"] != "stopped" || prior.status["cleanup"] == "pending")
        {
            if flow.is_some() || prior.flow.is_some() {
                return Err(Error("busy"));
            }
            if let Some(window) = window {
                let matches = prior.target.as_ref().map_or_else(
                    || {
                        prior.candidate.as_ref().is_some_and(|c| {
                            c.request["targetID"] == window["id"]
                                && c.request["bundleID"] == window["bundleID"]
                        })
                    },
                    |target| {
                        target["id"] == window["id"] && target["bundleID"] == window["bundleID"]
                    },
                );
                if !matches || prior.control != Control::Background {
                    return Err(Error("busy"));
                }
            }
            return Ok(prior.view());
        }
        if state.closed || !state.drivers.contains_key(&key) {
            return Ok(json!({"state":"unavailable"}));
        }
        if flow.is_some() && !state.drivers[&key].supports_flow() {
            return Err(Error("unsupported"));
        }
        let capabilities = state.drivers[&key].capabilities();
        if !capabilities.supports(control)
            || (control != Control::Background && selection.get("url").is_some())
        {
            return Ok(json!({"state":"unavailable","reason":"unsupported"}));
        }
        if !state.entries.contains_key(session) && state.entries.len() >= 128 {
            let terminal = state
                .entries
                .iter()
                .find(|(_, e)| e.status["state"] == "stopped" && e.status["cleanup"] != "pending")
                .map(|(s, _)| s.clone());
            let Some(terminal) = terminal else {
                return Ok(json!({"state":"unavailable"}));
            };
            state.entries.remove(&terminal);
        }
        let generation = uuid()?;
        let status =
            json!({"state":"pending","platform":selection["platform"],"generation":generation});
        let label = (self.options.label)(session);
        let mut request = json!({"candidateID":uuid()?,"sessionID":session,"sessionLabel":label.as_ref().map(|s|bounded_label(s)).unwrap_or_default(),"purpose":"attach","selection":selection,"expiresAt":now()+60000});
        if let Some(window) = window {
            request["targetID"] = window["id"].clone();
            request["bundleID"] = window["bundleID"].clone();
        }
        if key == "chrome" || window.is_some() {
            request["routineAllowed"] = json!(true);
        }
        if control != Control::Background {
            request["control"] = json!(control.as_str());
        }
        let timer = self.expiry(session, &generation, Duration::from_secs(60));
        let driver = state.drivers[&key].clone();
        state.entries.insert(
            session.into(),
            Entry {
                flow,
                blocked: watch::channel(None).0,
                key: key.clone(),
                driver,
                generation: generation.clone(),
                status: status.clone(),
                label: label.as_ref().map(|s| bounded_label(s)).unwrap_or_default(),
                candidate: Some(Candidate {
                    request: request.clone(),
                    targets: HashMap::new(),
                    busy: false,
                    proof: None,
                }),
                target: None,
                lease: None,
                revision: None,
                confirmation_targets: HashSet::new(),
                last_revision: 0,
                busy: false,
                previewing: false,
                capturing: false,
                calls: HashSet::new(),
                cancel: watch::channel(false).0,
                timer: Some(timer),
                control,
                capabilities,
                intent: watch::channel(1).0,
                elements: HashSet::new(),
                anchors: HashMap::new(),
                task: Task::default(),
                stream: Stream::default(),
                talker: None,
                steering: Steering::default(),
                frames: None,
                route: None,
            },
        );
        let status = state.entries[session].view();
        drop(state);
        (self.options.changed)(session, &generation);
        if label.is_err() {
            self.revoke(session);
            return Ok(self.status(session));
        }
        let _ = self.pending.try_broadcast((key, request));
        Ok(status)
    }
    fn expiry(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        delay: Duration,
    ) -> TaskHandle<()> {
        let weak = Arc::downgrade(self);
        let session = session.to_owned();
        let generation = generation.to_owned();
        crate::exec::spawn(async move {
            crate::exec::sleep(delay).await;
            if let Some(authority) = weak.upgrade() {
                authority.retire(&session, Some(&generation), "expired");
            }
        })
    }
    fn talk(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        platform: &'static str,
        planner: Arc<planner::Planner>,
        read_only: bool,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state
            .entries
            .get_mut(session)
            .filter(|e| e.current(generation) && e.talker.is_none())
        {
            entry.frames = Some(planner.shares_frames());
            entry.route = Some(planner.destinations());
            entry.talker = Some(live::start(
                self, session, generation, platform, planner, read_only,
            ));
            for instruction in &entry.task.instructions {
                entry.instruct(instruction);
            }
        }
    }
    pub fn stop(self: &Arc<Self>, session: &str, generation: &str) -> bool {
        self.retire(session, Some(generation), "stopped")
    }
    pub async fn stop_confirmed(self: &Arc<Self>, session: &str, generation: &str) -> bool {
        let receipt = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state
                .entries
                .get(session)
                .filter(|e| e.generation == generation)
            else {
                return false;
            };
            (entry.lease.is_some()
                && entry.control != Control::Background
                && entry.driver.needs_block_receipt())
            .then(|| entry.blocked.subscribe())
        };
        self.stop(session, generation);
        let Some(mut receipt) = receipt else {
            return true;
        };
        crate::exec::timeout(self.options.timeout, async move {
            receipt
                .wait_for(Option::is_some)
                .await
                .is_ok_and(|result| *result == Some(true))
        })
        .await
        .unwrap_or(false)
    }
    pub fn revoke(self: &Arc<Self>, session: &str) {
        self.retire(session, None, "permission");
        self.close_idle_pill(session);
    }
    fn retire(
        self: &Arc<Self>,
        session: &str,
        generation: Option<&str>,
        reason: &'static str,
    ) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state.entries.get_mut(session) else {
            return false;
        };
        if generation.is_some_and(|g| g != entry.generation) || entry.status["state"] == "stopped" {
            return false;
        }
        entry.status = json!({"state":"stopped","platform":entry.driver.platform(),"generation":entry.generation,"reason":reason,"cleanup":if entry.target.is_some(){"pending"}else{"complete"}});
        let _ = entry.cancel.send_replace(true);
        entry.advance();
        entry.signal(planner::talker::Signal::Stop);
        entry.talker = None;
        let fact = entry.fact("termination").map(|mut fact| {
            fact["scope"] = json!("control");
            fact["reason"] = json!(reason);
            fact
        });
        if let Some(mut timer) = entry.timer.take() {
            timer.abort();
        }
        let generation = entry.generation.clone();
        let cleanup = entry.lease.as_ref().map(|lease| {
            (
                entry.driver.clone(),
                lease.clone(),
                entry.key.clone(),
                entry.target.as_ref().map(|t| text(t, "id").to_owned()),
            )
        });
        drop(state);
        if reason == "stopped"
            && let Some((driver, lease, _, _)) = &cleanup
        {
            driver.fence(lease, Fence::Block);
        }
        (self.options.changed)(session, &generation);
        if let Some(fact) = fact {
            (self.options.record)(session, fact);
        }
        if let Some((driver, lease, key, target)) = cleanup {
            self.detach(Cleanup {
                session: session.to_owned(),
                generation,
                driver,
                lease,
                key,
                target,
                reason,
            });
        }
        true
    }
    fn detach(self: &Arc<Self>, cleanup: Cleanup) {
        let Cleanup {
            session,
            generation,
            driver,
            lease,
            key,
            target,
            reason,
        } = cleanup;
        let weak = Arc::downgrade(self);
        let timeout = self.options.timeout;
        let task = crate::exec::spawn(async move {
            let result = crate::exec::timeout(
                timeout,
                driver.call(
                    Operation::Detach,
                    json!({"id":lease,"reason":reason}),
                    signal(),
                ),
            )
            .await;
            if let Some(authority) = weak.upgrade() {
                let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
                let complete = matches!(result, Ok(Ok(_)));
                if complete && let Some(target) = target {
                    state.targets.remove(&(key, target));
                }
                if let Some(entry) = state.entries.get_mut(&session)
                    && entry.generation == generation
                    && entry.status["state"] == "stopped"
                {
                    if entry.blocked.borrow().is_none() {
                        let _ = entry.blocked.send_replace(Some(false));
                    }
                    entry.status["cleanup"] = json!(if complete { "complete" } else { "failed" });
                }
                drop(state);
                (authority.options.changed)(&session, &generation);
            }
        });
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }
    pub async fn drain(&self) -> Result<(), Error> {
        loop {
            let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
            if tasks.is_empty() {
                return Ok(());
            }
            for task in tasks {
                task.await.map_err(|_| Error("unavailable"))?;
            }
        }
    }
    pub async fn shutdown(self: &Arc<Self>) -> Result<(), Error> {
        let mut platforms = self
            .platforms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let probe_task = platforms
            .as_mut()
            .and_then(|p| p.macos_probe.take())
            .and_then(|mut probe| {
                let _ = probe.cancel.send_replace(true);
                probe.task.take()
            });
        if let Some(chrome) = platforms.as_ref().and_then(|p| p.chrome.as_ref()) {
            chrome.close();
        }
        let sessions = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            state.entries.keys().cloned().collect::<Vec<_>>()
        };
        for session in sessions {
            self.retire(&session, None, "shutdown");
        }
        let drained = self.drain().await;
        if let Some(task) = probe_task {
            let _ = task.await;
        }
        let macos = match platforms.and_then(|p| p.macos) {
            Some(macos) => macos.shutdown().await,
            None => Ok(()),
        };
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drivers
            .clear();
        drained.and(macos)
    }
    fn begin(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        preview: bool,
    ) -> Result<Call, Error> {
        self.begin_scoped(session, generation, preview, None)
    }
    fn begin_scoped(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        preview: bool,
        job: Option<&str>,
    ) -> Result<Call, Error> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.entries.get_mut(session).ok_or(Error("stale"))?;
        if !preview && entry.flow.as_ref().map(|grant| grant.job.as_str()) != job {
            return Err(Error("ownership"));
        }
        if entry.generation != generation || *entry.cancel.borrow() || entry.lease.is_none() {
            return Err(Error("stale"));
        }
        if entry.status["state"] == "paused" && !preview {
            return Err(Error("paused"));
        }
        if entry.status["state"] != "active" && !(preview && entry.status["state"] == "paused") {
            return Err(Error("stale"));
        }
        if entry.busy || (preview && entry.previewing) {
            return Err(Error("busy"));
        }
        if preview {
            entry.previewing = true;
        } else {
            entry.busy = true;
        }
        Ok(Call {
            authority: self.clone(),
            session: session.into(),
            generation: generation.into(),
            driver: entry.driver.clone(),
            lease: entry.lease.clone().ok_or(Error("stale"))?,
            target: entry.target.clone().ok_or(Error("stale"))?,
            cancel: entry.cancel.subscribe(),
            preview,
            settled: false,
            mutating: false,
        })
    }
    pub async fn observe(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
    ) -> Result<Value, Error> {
        let mut call = self.begin(session, generation, false)?;
        let check;
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state.entries.get_mut(session).ok_or(Error("stale"))?;
            entry.revision = None;
            entry.candidate = None;
            check = entry
                .task
                .expect
                .clone()
                .filter(|expect| expect.get("anchor").is_some());
        }
        let mut input = json!({"id":call.lease});
        if let Some(check) = check {
            input["check"] = check;
        }
        let mut result = call
            .invoke(Operation::Observe, input, self.options.timeout)
            .await;
        let evidence = result
            .as_mut()
            .ok()
            .and_then(Value::as_object_mut)
            .and_then(|observation| observation.remove("postcondition"))
            .filter(|evidence| evidence == "verified" || evidence == "unverified");
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.entries.get_mut(session).ok_or(Error("stale"))?;
        if !call.live(entry) {
            return Err(Error("stale"));
        }
        if entry.status["state"] == "paused" {
            call.settled = true;
            return Err(Error("paused"));
        }
        let result = result.ok().filter(|value| {
            valid("Observation", value)
                && value["revision"]
                    .as_u64()
                    .is_some_and(|r| r > entry.last_revision)
                && value.get("pathname") == call.target.get("pathname")
        });
        let Some(result) = result else {
            drop(state);
            self.retire(session, Some(generation), "target_lost");
            call.settled = true;
            return Err(Error("unavailable"));
        };
        entry.revision = result["revision"].as_u64();
        entry.confirmation_targets.clear();
        entry.last_revision = entry.revision.unwrap_or_default();
        entry.elements = result["elements"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| text(e, "id").to_owned())
            .collect();
        entry.anchors = result["elements"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                Some((
                    e["id"].as_str()?.to_owned(),
                    e["anchor"].as_str()?.to_owned(),
                ))
            })
            .collect();
        let mut result = result;
        for element in result["elements"].as_array_mut().into_iter().flatten() {
            if let Some(fields) = element.as_object_mut() {
                fields.remove("anchor");
            }
        }
        result["intent"] = json!(entry.intent());
        let fact = entry.task.expect.take().and_then(|expect| {
            let outcome = if satisfied(&expect, &result, evidence.as_ref().and_then(Value::as_str))
            {
                "verified"
            } else {
                "unverified"
            };
            result["postcondition"] = json!(outcome);
            entry.task.outcome = Some(outcome);
            entry.task.settled = Some(entry.intent());
            entry.fact("outcome").map(|mut fact| {
                fact["outcome"] = json!(outcome);
                fact
            })
        });
        call.settled = true;
        drop(state);
        if let Some(fact) = fact {
            (self.options.changed)(session, generation);
            (self.options.record)(session, fact);
        }
        if let Some(fields) = result.as_object_mut() {
            fields.remove("check");
        }
        Ok(result)
    }
    pub fn confirmation(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        action: Value,
    ) -> Result<Option<Value>, Error> {
        self.offer(session, generation, revision, action, false)
    }
    pub fn confirm_by_permission(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        action: Value,
    ) -> Result<Option<Value>, Error> {
        self.offer(session, generation, revision, action, true)
    }
    fn offer(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        action: Value,
        permitted: bool,
    ) -> Result<Option<Value>, Error> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.entries.get_mut(session).ok_or(Error("stale"))?;
        if entry.generation != generation
            || entry.status["state"] != "active"
            || entry.revision != Some(revision)
        {
            return Err(Error("stale"));
        }
        if entry.control == Control::ShowMe {
            return Err(Error("unavailable"));
        }
        if entry.busy
            || entry
                .candidate
                .as_ref()
                .is_some_and(|c| c.request["expiresAt"].as_u64().is_some_and(|v| v > now()))
        {
            return Err(Error("busy"));
        }
        let target = entry.target.as_ref().ok_or(Error("stale"))?;
        if !valid_action(target, &action) {
            return Err(Error("unavailable"));
        }
        if target["kind"] == "chrome-isolated" {
            require_confirmation(&mut entry.confirmation_targets, &action);
            return Ok(Some(refused("unsupported")));
        }
        if matches!(text(&action, "type"), "scroll" | "navigate") {
            return Err(Error("unavailable"));
        }
        require_confirmation(&mut entry.confirmation_targets, &action);
        let request = json!({"candidateID":uuid()?,"sessionID":session,"sessionLabel":entry.label,"purpose":"confirm","targetID":target["id"],"revision":revision,"action":action,"expiresAt":now()+60000});
        entry.candidate = Some(Candidate {
            request: request.clone(),
            targets: HashMap::new(),
            busy: false,
            proof: permitted.then(|| json!({"permission":"session"})),
        });
        entry.task.step = Some(step(&request["action"]));
        entry.task.outcome = Some("offered");
        let fact = permitted.then(|| entry.fact("approval")).flatten();
        let key = entry.key.clone();
        drop(state);
        (self.options.changed)(session, generation);
        if let Some(fact) = fact {
            (self.options.record)(session, fact);
        }
        if !permitted {
            let _ = self.pending.try_broadcast((key, request));
        }
        Ok(None)
    }
    pub async fn perform(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        call_id: &str,
        action: Value,
    ) -> Value {
        self.propose(session, generation, revision, call_id, action, None, None)
            .await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn propose(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        call_id: &str,
        action: Value,
        intent: Option<u64>,
        expect: Option<Value>,
    ) -> Value {
        let picture_after = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(session)
            .filter(|e| e.current(generation) && e.live())
            .map(|e| e.stream.picture_after);
        let frame_at = match picture_after {
            Some(after) => self.frame_after(session, generation, after).await,
            None => None,
        };
        self.dispatch(
            session, generation, revision, call_id, action, intent, expect, frame_at,
        )
        .await
    }
    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        call_id: &str,
        action: Value,
        intent: Option<u64>,
        expect: Option<Value>,
        frame_at: Option<u64>,
    ) -> Value {
        let mut call = match self.begin(session, generation, false) {
            Ok(call) => call,
            Err(error) => return self.rejected(session, generation, error),
        };
        let (consent, live, expect, armed_intent) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state
                .entries
                .get_mut(session)
                .expect("active call owns an entry");
            if entry.control == Control::ShowMe {
                call.settled = true;
                return refused("policy");
            }
            if entry.revision != Some(revision)
                || entry.calls.contains(call_id)
                || intent.is_some_and(|i| i != entry.intent())
            {
                call.settled = true;
                return refused("stale");
            }
            if !valid_action(&call.target, &action) || !validation::id(call_id) {
                call.settled = true;
                return refused("policy");
            }
            if action["destructive"] == true {
                require_confirmation(&mut entry.confirmation_targets, &action);
            }
            if call.target["kind"] == "chrome-isolated"
                && requires_confirmation(&entry.confirmation_targets, &action)
            {
                call.settled = true;
                return refused("unsupported");
            }
            let consent = entry
                .candidate
                .as_ref()
                .filter(|c| {
                    c.request["purpose"] == "confirm"
                        && c.request["revision"] == revision
                        && c.request["action"] == action
                        && c.request["expiresAt"].as_u64().is_some_and(|v| v > now())
                })
                .and_then(|c| c.proof.clone());
            if requires_confirmation(&entry.confirmation_targets, &action) && consent.is_none() {
                call.settled = true;
                return refused("confirmation_required");
            }
            if entry.calls.len() >= 512 {
                drop(state);
                self.retire(session, Some(generation), "expired");
                call.settled = true;
                return refused("stale");
            }
            entry.calls.insert(call_id.into());
            entry.revision = None;
            entry.candidate = None;
            entry.task.step = Some(step(&action));
            entry.task.outcome = None;
            entry.task.expect = None;
            entry.task.note = None;
            let kind = entry
                .target
                .as_ref()
                .and_then(|target| target["kind"].as_str())
                .unwrap_or_default()
                .to_owned();
            let expect = expect
                .filter(valid_expectation)
                .map(|expect| match kind.as_str() {
                    "chrome-tab" => {
                        let mut expect = observable(expect, &entry.elements);
                        let wanted =
                            expect.get("value").is_some() || expect.get("absent").is_some();
                        if expect["unverifiable"] == true
                            || expect.get("elementID").is_none()
                            || !wanted
                        {
                            return expect;
                        }
                        let tied = match expect.get("value") {
                            Some(value) => {
                                action["type"] == "fill"
                                    && action["elementID"] == expect["elementID"]
                                    && action["text"] == *value
                            }
                            None => action["elementID"] == expect["elementID"],
                        };
                        if tied {
                            expect["bound"] = json!(true);
                            expect
                        } else {
                            json!({"unverifiable": true})
                        }
                    }
                    kind if kind.starts_with("chrome-") => {
                        chrome_expectation(kind, expect, &action, &entry.anchors, &entry.elements)
                    }
                    _ => observable(expect, &entry.elements),
                });
            let live = entry
                .live()
                .then(|| (entry.intent(), entry.control.as_str()));
            (consent, live, expect, entry.intent())
        };
        call.mutating = true;
        let mut input =
            json!({"id":call.lease,"revision":revision,"callID":call_id,"action":action});
        match consent {
            Some(consent) if consent == json!({"permission":"session"}) => {
                input["permission"] = json!("session");
            }
            Some(consent) => input["consent"] = consent,
            None => {}
        }
        if let Some(expect) = &expect
            && expect["bound"] == true
        {
            let mut armed = expect.clone();
            armed.as_object_mut().map(|fields| fields.remove("bound"));
            input["expect"] = armed;
        }
        if let Some((intent, control)) = live {
            input["intent"] = json!(intent);
            input["control"] = json!(control);
            if let Some(frame_at) = frame_at {
                input["capturedAt"] = json!(frame_at);
            }
        }
        let result = call
            .invoke(Operation::Perform, input, self.options.timeout)
            .await
            .ok()
            .filter(|v| valid("ActionResult", v));
        let Some(result) = result else {
            self.outcome(session, generation, "uncertain");
            self.retire(session, Some(generation), "uncertain");
            call.settled = true;
            return json!({"outcome":"uncertain"});
        };
        let live = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state
                .entries
                .get_mut(session)
                .expect("active call owns an entry");
            if result["reason"] == "confirmation_required" && call.live(entry) {
                entry.revision = Some(revision);
                require_confirmation(&mut entry.confirmation_targets, &action);
            }
            call.live(entry)
        };
        if !live {
            self.outcome(session, generation, "uncertain");
            call.settled = true;
            return json!({"outcome":"uncertain"});
        }
        match text(&result, "outcome") {
            "applied" => {
                if let Some(entry) = self
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entries
                    .get_mut(session)
                    .filter(|e| e.generation == generation)
                {
                    entry.stream.picture_after = now();
                    if entry.intent() == armed_intent {
                        entry.task.expect = expect;
                    }
                }
                self.outcome(session, generation, "dispatched")
            }
            "refused" => self.outcome(session, generation, "failed"),
            "uncertain" => self.outcome(session, generation, "uncertain"),
            _ => {}
        }
        self.settle_result(session, generation, &result);
        call.settled = true;
        result
    }
    pub async fn command(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        update: Value,
    ) -> Value {
        let id = text(&update, "commandID").to_owned();
        let (Some(intent), Some(captured_at)) =
            (update["intent"].as_u64(), update["capturedAt"].as_u64())
        else {
            return refused("policy");
        };
        if !validation::id(&id) {
            return refused("policy");
        }
        enum Next {
            Preview(Option<Value>, Option<u64>),
            Settle(Value),
            Dispatch(Command),
        }
        let (next, presenter) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state
                .entries
                .get_mut(session)
                .filter(|e| e.current(generation))
            else {
                return refused("stale");
            };
            if entry.status["state"] != "active" {
                return json!({"outcome":"paused","reason":entry.status["reason"]});
            }
            let presenter = entry.presenter();
            let current = entry.intent();
            let op = text(&update, "op");
            if entry.stream.is_settled(&id)
                && matches!(op, "begin" | "delta" | "ready" | "cancelled")
            {
                return match op {
                    "ready" => skipped(&id, "unknown"),
                    "cancelled" => json!({"commandID":id,"outcome":"cancelled"}),
                    _ => refused("stale"),
                };
            }
            let next = match op {
                "begin" | "delta" if intent != current => {
                    entry.stream.end(&id);
                    Next::Settle(skipped(&id, "stale_intent"))
                }
                "begin"
                    if entry.stream.commands.contains_key(&id)
                        || entry.stream.commands.len() >= MAX_COMMANDS =>
                {
                    return refused("stale");
                }
                "begin" | "delta" => {
                    let command = match entry.stream.commands.get_mut(&id) {
                        Some(command) => command,
                        None if update["op"] == "begin" => {
                            entry.stream.commands.entry(id.clone()).or_insert(Command {
                                intent,
                                captured_at,
                                revision: None,
                                action: Value::Null,
                                expect: None,
                                frame_at: None,
                            })
                        }
                        None => return refused("stale"),
                    };
                    command.merge(&update);
                    Next::Preview(command.preview(&id), command.revision)
                }
                "ready" => match entry.stream.end(&id) {
                    None => Next::Settle(skipped(&id, "unknown")),
                    Some(mut command) => {
                        command.merge(&update);
                        let stream = &entry.stream;
                        if command.intent != current || intent != current {
                            Next::Settle(skipped(&id, "stale_intent"))
                        } else if command.captured_at < stream.last_input.max(stream.picture_after)
                        {
                            Next::Settle(skipped(&id, "stale_input"))
                        } else if now() < stream.guard_until {
                            Next::Settle(skipped(&id, "user_input"))
                        } else if command.revision.is_none() || !command.action.is_object() {
                            Next::Settle(skipped(&id, "incomplete"))
                        } else {
                            Next::Dispatch(command)
                        }
                    }
                },
                "cancelled" => {
                    entry.stream.end(&id);
                    Next::Settle(json!({"commandID":id,"outcome":"cancelled"}))
                }
                _ => return refused("policy"),
            };
            (next, presenter)
        };
        let result = match next {
            Next::Preview(overlay, revision) => {
                let Some(overlay) = overlay else {
                    return json!({"state":"pending"});
                };
                return match self.show(presenter, revision, overlay).await {
                    true => json!({"state":"previewing"}),
                    false => json!({"state":"pending"}),
                };
            }
            Next::Settle(result) => result,
            Next::Dispatch(command) => {
                let result = self
                    .dispatch(
                        session,
                        generation,
                        command.revision.expect("dispatch has a revision"),
                        &id,
                        command.action,
                        Some(command.intent),
                        command.expect,
                        command.frame_at,
                    )
                    .await;
                if result == refused("stale_input") {
                    skipped(&id, "stale_input")
                } else {
                    json!({"commandID":id,"outcome":"executed","result":result})
                }
            }
        };
        self.show(presenter, None, json!({"kind":"clear","commandID":id}))
            .await;
        (self.options.command_result)(session, result.clone());
        result
    }
    async fn show(
        &self,
        presenter: Option<Presenter>,
        revision: Option<u64>,
        overlay: Value,
    ) -> bool {
        let Some((driver, lease, cancel)) = presenter else {
            return false;
        };
        let mut input = json!({"id":lease,"overlay":overlay});
        if let Some(revision) = revision {
            input["revision"] = json!(revision);
        }
        matches!(
            crate::exec::timeout(self.options.timeout, driver.present(input, cancel)).await,
            Ok(Ok(_))
        )
    }
    pub async fn frame(
        &self,
        session: &str,
        generation: &str,
        after: Option<u64>,
    ) -> Option<Value> {
        let streaming = |e: &&Entry| {
            e.current(generation)
                && e.status["state"] == "active"
                && e.control != Control::Background
        };
        let (driver, lease, cancel, frames, intent) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state.entries.get(session).filter(streaming)?;
            (
                entry.driver.clone(),
                entry.lease.clone()?,
                entry.cancel.subscribe(),
                entry.frames,
                entry.intent(),
            )
        };
        let shared = frames.unwrap_or_else(|| {
            let destinations = (self.options.destinations)(session);
            !matches!(
                destinations["visual"]["kind"].as_str(),
                None | Some("off" | "local" | "unknown")
            )
        });
        if !shared {
            return None;
        }
        let mut input = json!({"id":lease});
        if let Some(after) = after {
            input["after"] = json!(after);
        }
        let reply = crate::exec::timeout(self.options.timeout, driver.frame(input, cancel))
            .await
            .ok()?
            .ok()?;
        let unchanged = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(session)
            .filter(streaming)
            .is_some_and(|e| e.lease.as_ref() == Some(&lease) && e.intent() == intent);
        let frame = &reply["frame"];
        (unchanged
            && frame["sequence"].as_u64().is_some()
            && frame["capturedAt"].as_u64().is_some()
            && frame["capturedAtMs"].as_u64().is_some()
            && frame["jpeg"].as_str().is_some())
        .then(|| frame.clone())
    }
    async fn frame_after(&self, session: &str, generation: &str, after_ms: u64) -> Option<u64> {
        for _ in 0..5 {
            let frame = self.frame(session, generation, None).await?;
            if frame["capturedAtMs"].as_u64()? > after_ms {
                return frame["capturedAt"].as_u64();
            }
            crate::exec::sleep(Duration::from_millis(100)).await;
        }
        None
    }
    pub async fn inhibit(&self, session: &str, generation: &str) -> bool {
        let fence = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(session)
            .filter(|e| e.current(generation))
            .and_then(|e| {
                e.lease
                    .clone()
                    .map(|lease| (e.driver.clone(), lease, e.intent()))
            });
        let at = now();
        if let Some((driver, lease, intent)) = fence {
            driver.fence(
                &lease,
                Fence::Inhibit {
                    intent,
                    until: at + INHIBIT_QUIET,
                },
            );
        }
        self.user_input(session, generation, at, at + INHIBIT_QUIET)
            .await
    }
    pub fn anchor(
        &self,
        session: &str,
        generation: &str,
        message_id: &str,
        agent: Option<&str>,
    ) -> bool {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state
                .entries
                .get_mut(session)
                .filter(|e| e.current(generation))
            else {
                return false;
            };
            let mut anchor = json!({"messageID":bounded_label(message_id)});
            if let Some(agent) = agent {
                anchor["agent"] = json!(bounded_label(agent));
            }
            entry.task.anchor = Some(anchor);
        }
        (self.options.changed)(session, generation);
        true
    }
    pub(super) fn guide(
        &self,
        session: &str,
        generation: &str,
        intent: u64,
        guidance: &str,
        failed: bool,
    ) -> bool {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state
                .entries
                .get_mut(session)
                .filter(|e| e.current(generation) && e.intent() == intent)
            else {
                return false;
            };
            let guidance = guidance
                .trim()
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(256)
                .collect::<String>();
            if guidance.is_empty() {
                return false;
            }
            if !failed && entry.task.settled == Some(intent) {
                return true;
            }
            entry.task.step = Some(if failed { "highlight" } else { "guidance" }.into());
            entry.task.outcome = failed.then_some("failed");
            entry.task.note = Some(guidance);
        }
        (self.options.changed)(session, generation);
        true
    }
    async fn user_input(&self, session: &str, generation: &str, at: u64, quiet_until: u64) -> bool {
        let (skipped_ids, presenter) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state
                .entries
                .get_mut(session)
                .filter(|e| e.current(generation))
            else {
                return false;
            };
            entry.stream.last_input = entry.stream.last_input.max(at);
            entry.stream.guard_until = entry.stream.guard_until.max(quiet_until);
            entry.revision = None;
            let mut ids = entry.stream.commands.keys().cloned().collect::<Vec<_>>();
            ids.sort();
            for id in &ids {
                entry.stream.end(id);
            }
            (ids, entry.presenter())
        };
        for id in skipped_ids {
            self.show(
                presenter.clone(),
                None,
                json!({"kind":"clear","commandID":id}),
            )
            .await;
            (self.options.command_result)(session, skipped(&id, "user_input"));
        }
        true
    }
    fn outcome(&self, session: &str, generation: &str, outcome: &'static str) {
        let fact = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state
                .entries
                .get_mut(session)
                .filter(|e| e.generation == generation)
            else {
                return;
            };
            entry.task.outcome = Some(outcome);
            entry.task.settled = Some(entry.intent());
            if outcome == "dispatched" && entry.task.expect.is_some() {
                None
            } else {
                entry.fact("outcome").map(|mut fact| {
                    fact["outcome"] = json!(outcome);
                    fact
                })
            }
        };
        if let Some(fact) = fact {
            (self.options.record)(session, fact);
        }
    }
    fn rejected(&self, session: &str, generation: &str, error: Error) -> Value {
        let current = self.status(session);
        if error.0 == "paused" && current["generation"] == generation {
            return json!({"outcome":"paused","reason":current["reason"]});
        }
        refused(if error.0 == "busy" { "busy" } else { "stale" })
    }
    fn settle_result(self: &Arc<Self>, session: &str, generation: &str, result: &Value) {
        match text(result, "outcome") {
            "uncertain" => {
                self.retire(session, Some(generation), "uncertain");
            }
            "paused" => {
                self.pause_session(session, generation, text(result, "reason"));
            }
            "refused" => match text(result, "reason") {
                "target_lost" => {
                    self.retire(session, Some(generation), "target_lost");
                }
                "permission" => {
                    self.retire(session, Some(generation), "permission");
                }
                _ => {}
            },
            _ => (self.options.changed)(session, generation),
        }
    }
    pub async fn run(
        self: &Arc<Self>,
        session: &str,
        generation: &str,
        revision: u64,
        mut script: Value,
    ) -> Result<Value, Error> {
        let mut call = match self.begin(session, generation, false) {
            Ok(call) => call,
            Err(error) => return Ok(self.rejected(session, generation, error)),
        };
        if call.target["kind"] == "macos-window" {
            call.settled = true;
            return Ok(refused("unsupported"));
        }
        if !valid("ScriptRequest", &script) || self.control(session) == Some(Control::ShowMe) {
            call.settled = true;
            return Ok(refused("policy"));
        }
        if script.get("timeoutMs").is_none() {
            script["timeoutMs"] = json!(10000);
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = state
                .entries
                .get_mut(session)
                .expect("active call owns an entry");
            if entry.revision != Some(revision) {
                call.settled = true;
                return Ok(refused("stale"));
            }
            if entry.calls.len() >= 512 {
                drop(state);
                self.retire(session, Some(generation), "expired");
                call.settled = true;
                return Ok(refused("stale"));
            }
            if !entry.confirmation_targets.is_empty() {
                call.settled = true;
                return Ok(refused("confirmation_required"));
            }
            entry.calls.insert(uuid()?);
            entry.revision = None;
            entry.candidate = None;
        }
        call.mutating = true;
        let timeout = Duration::from_millis(script["timeoutMs"].as_u64().unwrap_or(10000))
            + self.options.timeout;
        let result = call
            .invoke(
                Operation::Run,
                json!({"id":call.lease,"script":script}),
                timeout,
            )
            .await
            .ok()
            .filter(|v| {
                valid("ScriptResult", v)
                    && v.get("value").is_none_or(|v| v.to_string().len() <= 65536)
            });
        let Some(result) = result else {
            self.retire(session, Some(generation), "uncertain");
            call.settled = true;
            return Err(Error("uncertain"));
        };
        self.settle_result(session, generation, &result);
        call.settled = true;
        Ok(result)
    }
    fn pause_session(&self, session: &str, generation: &str, reason: &str) -> bool {
        if !validation::pause_reason(reason) {
            return false;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state.entries.get_mut(session) else {
            return false;
        };
        if entry.generation != generation
            || entry.lease.is_none()
            || !matches!(text(&entry.status, "state"), "active" | "paused")
        {
            return false;
        }
        if entry.status["state"] == "paused" && entry.status["reason"] == reason {
            return true;
        }
        entry.status["state"] = json!("paused");
        entry.status["reason"] = json!(reason);
        let intent = entry.advance();
        entry.signal(planner::talker::Signal::Pause {
            reason: reason.into(),
        });
        let fact = entry.fact("pause").map(|mut fact| {
            fact["reason"] = json!(reason);
            fact
        });
        let fence = entry
            .lease
            .clone()
            .map(|lease| (entry.driver.clone(), lease));
        drop(state);
        if let Some((driver, lease)) = fence {
            driver.fence(&lease, Fence::Intent(intent));
        }
        (self.options.changed)(session, generation);
        if let Some(fact) = fact {
            (self.options.record)(session, fact);
        }
        true
    }
    fn control(&self, session: &str) -> Option<Control> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(session)
            .map(|e| e.control)
    }
    fn voice(&self, session: &str, generation: &str, enabled: bool) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state.entries.get_mut(session) else {
            return false;
        };
        if !entry.current(generation) {
            return false;
        }
        entry.task.voice = Some(if enabled { "requested" } else { "off" });
        drop(state);
        (self.options.changed)(session, generation);
        true
    }
    fn unpause(&self, session: &str, generation: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = state.entries.get_mut(session) else {
            return false;
        };
        if entry.generation != generation
            || entry.status["state"] != "paused"
            || *entry.cancel.borrow()
        {
            return false;
        }
        entry.status["state"] = json!("active");
        entry
            .status
            .as_object_mut()
            .expect("status object")
            .remove("reason");
        entry.revision = None;
        entry.signal(planner::talker::Signal::Resume {
            intent: entry.intent(),
        });
        drop(state);
        (self.options.changed)(session, generation);
        true
    }
    pub async fn resume(self: &Arc<Self>, session: &str, generation: &str) -> bool {
        if self.status(session)["state"] != "paused" {
            return false;
        }
        let Ok(mut call) = self.begin(session, generation, true) else {
            return false;
        };
        let resumed = call
            .invoke(
                Operation::Resume,
                json!({"id":call.lease}),
                self.options.timeout,
            )
            .await
            == Ok(json!(true));
        call.settled = true;
        resumed && self.unpause(session, generation)
    }
    pub async fn preview(self: &Arc<Self>, session: &str, generation: &str) -> Value {
        let unavailable = json!({"state":"unavailable","generation":generation});
        let Ok(mut call) = self.begin(session, generation, true) else {
            return unavailable;
        };
        let stamp = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = &state.entries[session];
            (entry.calls.len(), entry.last_revision)
        };
        let frame = call
            .invoke(
                Operation::Preview,
                json!({"id":call.lease}),
                self.options.timeout,
            )
            .await
            .ok()
            .filter(validation::frame);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = &state.entries[session];
        let current =
            call.live(entry) && !entry.busy && (entry.calls.len(), entry.last_revision) == stamp;
        call.settled = true;
        if current && let Some(frame) = frame {
            return json!({"state":"ready","generation":generation,"frame":frame});
        }
        unavailable
    }
    pub fn admit_captures(&self, admission: Option<CaptureAdmission>) {
        *self.capture.lock().unwrap_or_else(|e| e.into_inner()) = admission;
    }
}
struct Call {
    authority: Arc<Authority>,
    session: String,
    generation: String,
    driver: Arc<dyn Driver>,
    lease: String,
    target: Value,
    cancel: watch::Receiver<bool>,
    preview: bool,
    settled: bool,
    mutating: bool,
}
impl Call {
    fn live(&self, entry: &Entry) -> bool {
        entry.generation == self.generation
            && !*entry.cancel.borrow()
            && matches!(text(&entry.status, "state"), "active" | "paused")
    }
    async fn invoke(&self, op: Operation, input: Value, timeout: Duration) -> Result<Value, Error> {
        let mut cancel = self.cancel.clone();
        if *cancel.borrow() {
            return Err(Error("stale"));
        }
        let mut call_fut = pin!(
            crate::exec::timeout(timeout, self.driver.call(op, input, cancel.clone()),).fuse()
        );
        let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
        futures_util::select! {
            result = call_fut => result.map_err(|_| Error("uncertain"))?,
            _ = cancel_fut => Err(Error("stale")),
        }
    }
}
impl Drop for Call {
    fn drop(&mut self) {
        {
            let mut state = self
                .authority
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = state.entries.get_mut(&self.session)
                && entry.generation == self.generation
            {
                if self.preview {
                    entry.previewing = false;
                } else {
                    entry.busy = false;
                }
            }
        }
        if !self.settled {
            self.authority.retire(
                &self.session,
                Some(&self.generation),
                if self.mutating {
                    "uncertain"
                } else {
                    "target_lost"
                },
            );
        }
    }
}

#[derive(Clone)]
pub struct Native {
    authority: Weak<Authority>,
    key: String,
    driver: Arc<dyn Driver>,
}
impl Native {
    async fn consent<F, Fut>(&self, request: &Value, cancel: watch::Receiver<bool>, approve: F)
    where
        F: FnOnce(Vec<Value>, watch::Receiver<bool>) -> Fut,
        Fut: std::future::Future<Output = Result<(), ConsentError>>,
    {
        let id = text(request, "candidateID");
        if *cancel.borrow() || request["expiresAt"].as_u64().is_none_or(|v| v <= now()) {
            return;
        }
        let scope = Scope::new(
            cancel,
            Duration::from_millis(
                request["expiresAt"]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_sub(now()),
            ),
        );
        let mut cancel = scope.cancel.subscribe();
        let mut targets = self.inventory(id).await;
        for delay in [100, 200, 400, 800] {
            if !targets.is_empty() {
                break;
            }
            {
                let mut sleep_fut = pin!(crate::exec::sleep(Duration::from_millis(delay)).fuse());
                let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
                futures_util::select! {
                    () = sleep_fut => {},
                    _ = cancel_fut => return,
                }
            }
            if *cancel.borrow() || !self.pending().iter().any(|c| c["candidateID"] == id) {
                return;
            }
            targets = self.inventory(id).await;
        }
        if *cancel.borrow() {
            return;
        }
        let outcome = if targets.is_empty() {
            Err(Error("inventory_empty").into())
        } else {
            approve(targets, cancel.clone()).await
        };
        if let Err(reason) = outcome
            && !*cancel.borrow()
            && self.reject_with_reason(
                id,
                if self.key() == "macos" && reason.0 == "permissionMissing" {
                    "permission"
                } else {
                    "rejected"
                },
                false,
            )
        {
            tracing::warn!(
                driver = self.key(),
                purpose = text(request, "purpose"),
                sessionID = text(request, "sessionID"),
                reason = reason.0.as_str(),
                "Native interaction consent was rejected"
            );
        }
    }
    pub fn cancellation(&self, candidate: &str) -> Option<watch::Receiver<bool>> {
        let authority = self.authority.upgrade()?;
        let state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .values()
            .find(|e| {
                self.owned(&state, e)
                    && e.candidate
                        .as_ref()
                        .is_some_and(|c| c.request["candidateID"] == candidate)
            })
            .map(|e| e.cancel.subscribe())
    }
    pub fn subscribe(&self) -> Option<async_broadcast::Receiver<(String, Value)>> {
        Some(self.authority.upgrade()?.pending.new_receiver())
    }
    pub fn key(&self) -> &str {
        &self.key
    }
    fn owned(&self, state: &State, entry: &Entry) -> bool {
        entry.key == self.key
            && state
                .drivers
                .get(&self.key)
                .is_some_and(|d| Arc::ptr_eq(d, &self.driver))
            && !*entry.cancel.borrow()
    }
    pub fn pending(&self) -> Vec<Value> {
        let Some(authority) = self.authority.upgrade() else {
            return vec![];
        };
        let state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .values()
            .filter(|e| self.owned(&state, e))
            .filter_map(|e| e.candidate.as_ref())
            .filter(|c| {
                c.proof.is_none() && c.request["expiresAt"].as_u64().is_some_and(|v| v > now())
            })
            .map(|c| c.request.clone())
            .collect()
    }
    pub async fn inventory(&self, candidate_id: &str) -> Vec<Value> {
        let Some(authority) = self.authority.upgrade() else {
            return vec![];
        };
        let current = {
            let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            let session = state
                .entries
                .iter()
                .find(|(_, e)| {
                    self.owned(&state, e)
                        && e.candidate
                            .as_ref()
                            .is_some_and(|c| c.request["candidateID"] == candidate_id)
                })
                .map(|(s, _)| s.clone());
            let Some(session) = session else {
                return vec![];
            };
            let entry = state.entries.get_mut(&session).expect("found entry");
            let c = entry.candidate.as_mut().expect("found candidate");
            if c.busy
                || c.proof.is_some()
                || c.request["expiresAt"].as_u64().is_none_or(|v| v <= now())
            {
                return vec![];
            }
            c.busy = true;
            (
                session,
                entry.generation.clone(),
                c.request.clone(),
                entry.cancel.subscribe(),
                entry.target.clone(),
            )
        };
        let (session, generation, request, mut cancel, pinned) = current;
        let result = {
            let mut call_fut = pin!(
                crate::exec::timeout(
                    authority.options.timeout,
                    self.driver
                        .call(Operation::Inventory, request.clone(), cancel.clone()),
                )
                .fuse()
            );
            let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
            futures_util::select! {
                r = call_fut => r.ok().and_then(Result::ok),
                _ = cancel_fut => None,
            }
        };
        let mut targets = HashMap::new();
        if let Some(Value::Array(values)) = result
            && values.len() <= 100
        {
            for target in values {
                if !validation::allows_target(self.driver.platform(), &target) {
                    continue;
                }
                let matches = if request["purpose"] == "confirm" {
                    pinned.as_ref().is_some_and(|p| {
                        p["id"] == target["id"]
                            && p["kind"] == target["kind"]
                            && p.get("bundleID") == target.get("bundleID")
                            && p.get("origin") == target.get("origin")
                            && p.get("pathname") == target.get("pathname")
                    })
                } else {
                    validation::matches_target(&request["selection"], &target)
                        && (self.key != "macos"
                            || request.get("targetID").is_none()
                            || (request["targetID"] == target["id"]
                                && request["bundleID"] == target["bundleID"]))
                };
                if !matches {
                    continue;
                }
                let id = text(&target, "id").to_owned();
                if targets.insert(id, target).is_some() {
                    targets.clear();
                    break;
                }
            }
        }
        let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
        let owned = state
            .entries
            .get(&session)
            .is_some_and(|e| self.owned(&state, e));
        let Some(entry) = state.entries.get_mut(&session) else {
            return vec![];
        };
        if !owned || entry.generation != generation {
            return vec![];
        }
        let Some(c) = entry
            .candidate
            .as_mut()
            .filter(|c| c.request["candidateID"] == candidate_id)
        else {
            return vec![];
        };
        c.busy = false;
        if c.request["expiresAt"].as_u64().is_none_or(|v| v <= now()) {
            return vec![];
        }
        c.targets = targets;
        c.targets.values().cloned().collect()
    }
    pub async fn approve(&self, proof: Value) -> bool {
        let Some(authority) = self.authority.upgrade() else {
            return false;
        };
        let session = text(&proof, "sessionID").to_owned();
        if !authority.usable(&session) || !validation::proof(&proof) {
            return false;
        }
        let prepared = {
            let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state.entries.get(&session) else {
                return false;
            };
            if !self.owned(&state, entry) {
                return false;
            }
            let Some(c) = entry.candidate.as_ref() else {
                return false;
            };
            if c.busy
                || c.proof.is_some()
                || c.request["candidateID"] != proof["candidateID"]
                || c.request["expiresAt"].as_u64().is_none_or(|v| v <= now())
            {
                return false;
            }
            let Some(target) = c.targets.get(text(&proof, "targetID")).cloned() else {
                return false;
            };
            if c.request["purpose"] == "confirm" {
                if entry.busy
                    || entry.revision != c.request["revision"].as_u64()
                    || entry
                        .target
                        .as_ref()
                        .is_none_or(|t| t["id"] != proof["targetID"])
                {
                    return false;
                }
                let entry = state.entries.get_mut(&session).expect("found entry");
                entry.candidate.as_mut().expect("found candidate").proof = Some(proof);
                let fact = entry.fact("approval");
                let generation = entry.generation.clone();
                drop(state);
                (authority.options.changed)(&session, &generation);
                if let Some(fact) = fact {
                    (authority.options.record)(&session, fact);
                }
                return true;
            }
            let target_key = (self.key.clone(), text(&target, "id").to_owned());
            if state.targets.contains_key(&target_key) || state.targets.len() >= 128 {
                return false;
            }
            state.targets.insert(target_key, session.clone());
            let entry = state.entries.get_mut(&session).expect("found entry");
            entry.candidate = None;
            entry.target = Some(target.clone());
            (
                entry.generation.clone(),
                target,
                entry.cancel.subscribe(),
                entry.control,
            )
        };
        let (generation, target, mut cancel, control) = prepared;
        let mut input = json!({"target":target,"proof":proof});
        if control != Control::Background {
            input["control"] = json!(control.as_str());
            input["pointerSpeed"] = json!((authority.options.pointer_speed)(&session));
        }
        let attached = {
            let mut call_fut = pin!(
                crate::exec::timeout(
                    authority.options.timeout,
                    self.driver.call(Operation::Attach, input, cancel.clone(),),
                )
                .fuse()
            );
            let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
            futures_util::select! {
                r = call_fut => r.ok().and_then(Result::ok),
                _ = cancel_fut => None,
            }
        };
        let lease = attached
            .as_ref()
            .and_then(|v| v["id"].as_str())
            .filter(|s| validation::id(s))
            .map(str::to_owned);
        let Some(lease) = lease else {
            authority.retire(&session, Some(&generation), "target_lost");
            let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = state.entries.get_mut(&session)
                && entry.generation == generation
            {
                entry.status["cleanup"] = json!("failed");
            }
            return false;
        };
        {
            let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            let owned = state
                .entries
                .get(&session)
                .is_some_and(|e| self.owned(&state, e));
            let Some(entry) = state.entries.get_mut(&session) else {
                return false;
            };
            if !owned || entry.generation != generation || entry.status["state"] != "pending" {
                drop(state);
                authority.detach(Cleanup {
                    session,
                    generation,
                    driver: self.driver.clone(),
                    lease,
                    key: self.key.clone(),
                    target: Some(text(&target, "id").into()),
                    reason: "target_lost",
                });
                return false;
            }
            entry.lease = Some(lease);
            entry.status = json!({"state":"active","platform":self.driver.platform(),"generation":generation,"label":validation::target_label(&target)});
            if let Some(mut timer) = entry.timer.take() {
                timer.abort();
            }
            let lifetime = if control == Control::Background {
                BACKGROUND_LIFETIME
            } else {
                ATTENDED_LIFETIME
            };
            entry.timer = Some(authority.expiry(&session, &generation, lifetime));
        }
        (authority.options.changed)(&session, &generation);
        if control != Control::Background
            && let Some(planner) = (authority.options.planner)(&session).await
        {
            authority.talk(
                &session,
                &generation,
                self.driver.platform(),
                planner,
                control == Control::ShowMe,
            );
        }
        true
    }
    pub fn reject(&self, candidate_id: &str) -> bool {
        self.reject_with_reason(candidate_id, "rejected", false)
    }
    pub(super) fn reject_stale(&self, candidate_id: &str) -> bool {
        self.reject_with_reason(candidate_id, "rejected", true)
    }
    fn reject_with_reason(&self, candidate_id: &str, reason: &'static str, stale: bool) -> bool {
        let Some(authority) = self.authority.upgrade() else {
            return false;
        };
        let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
        let session = state
            .entries
            .iter()
            .find(|(_, e)| {
                self.owned(&state, e)
                    && e.candidate.as_ref().is_some_and(|c| {
                        c.request["candidateID"] == candidate_id && c.proof.is_none()
                    })
            })
            .map(|(s, _)| s.clone());
        let Some(session) = session else {
            return false;
        };
        let entry = state.entries.get_mut(&session).expect("found entry");
        if entry
            .candidate
            .as_ref()
            .is_some_and(|c| c.request["purpose"] == "confirm")
        {
            entry.candidate = None;
            if stale {
                entry.revision = None;
            }
            return true;
        }
        let generation = entry.generation.clone();
        drop(state);
        authority.retire(&session, Some(&generation), reason)
    }
    fn owner(&self, lease: &str) -> Option<(Arc<Authority>, String, String)> {
        let authority = self.authority.upgrade()?;
        let found = {
            let state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .entries
                .iter()
                .find(|(_, e)| self.owned(&state, e) && e.lease.as_deref() == Some(lease))
                .map(|(s, e)| (s.clone(), e.generation.clone()))
        }?;
        Some((authority, found.0, found.1))
    }
    pub fn pause(&self, lease: &str, reason: &str) -> bool {
        self.owner(lease)
            .is_some_and(|(a, s, g)| a.pause_session(&s, &g, reason))
    }
    pub fn resume(&self, lease: &str) -> bool {
        self.owner(lease).is_some_and(|(a, s, g)| a.unpause(&s, &g))
    }
    pub async fn user_input(&self, lease: &str, at: u64, quiet_until: u64) -> bool {
        let Some((authority, session, generation)) = self.owner(lease) else {
            return false;
        };
        authority
            .user_input(&session, &generation, at, quiet_until)
            .await
    }
    pub fn blocked(&self, lease: &str, stopped_at: u64, blocked_at: u64) -> bool {
        let Some(authority) = self.authority.upgrade() else {
            return false;
        };
        let stopped = {
            let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            let current = state
                .drivers
                .get(&self.key)
                .is_some_and(|d| Arc::ptr_eq(d, &self.driver));
            state
                .entries
                .iter_mut()
                .find(|(_, e)| {
                    current
                        && e.key == self.key
                        && e.lease.as_deref() == Some(lease)
                        && e.status["state"] == "stopped"
                })
                .map(|(session, entry)| {
                    entry.status["stoppedAt"] = json!(stopped_at);
                    entry.status["blockedAt"] = json!(blocked_at);
                    let _ = entry.blocked.send_replace(Some(true));
                    (session.clone(), entry.generation.clone())
                })
        };
        let Some((session, generation)) = stopped else {
            return false;
        };
        tracing::info!(
            latency_us = blocked_at.saturating_sub(stopped_at) / 1_000,
            "Live control Stop blocked helper input"
        );
        (authority.options.changed)(&session, &generation);
        true
    }
    pub fn shortcut(&self) -> bool {
        let Some(authority) = self.authority.upgrade() else {
            return false;
        };
        if authority
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
        {
            return false;
        }
        (authority.options.shortcut)();
        true
    }
    pub fn voice(&self, lease: &str, enabled: bool) -> bool {
        self.owner(lease)
            .is_some_and(|(a, s, g)| a.voice(&s, &g, enabled))
    }
    pub fn stop(&self, lease: &str, reason: &'static str) -> bool {
        if !matches!(reason, "stopped" | "target_lost" | "permission") {
            return false;
        }
        self.owner(lease)
            .is_some_and(|(a, s, g)| a.retire(&s, Some(&g), reason))
    }
    pub async fn capture(&self, lease: &str, input: Value) -> bool {
        let Some((authority, session, generation)) = self.owner(lease) else {
            return false;
        };
        let admission = authority
            .capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(admission) = admission else {
            return false;
        };
        if !authority.usable(&session) {
            authority.revoke(&session);
            return false;
        }
        if !validation::frame(&input["frame"]) {
            return false;
        }
        let mut capture = {
            let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state.entries.get_mut(&session) else {
                return false;
            };
            if entry.capturing || !matches!(text(&entry.status, "state"), "active" | "paused") {
                return false;
            }
            entry.capturing = true;
            json!({"label":entry.status["label"],"frame":input["frame"]})
        };
        if let Some(title) = input["title"].as_str() {
            let title = bounded_label(&validation::redact(title));
            if !title.is_empty() {
                capture["title"] = json!(title);
            }
        }
        if let Some(raw) = input["url"].as_str()
            && let Ok(mut url) = Url::parse(raw)
            && matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
        {
            url.set_query(None);
            url.set_fragment(None);
            capture["url"] = json!(url.as_str());
        }
        let result = admission(session.clone(), generation.clone(), capture)
            .await
            .is_ok();
        let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.entries.get_mut(&session)
            && entry.generation == generation
        {
            entry.capturing = false;
        }
        result
    }
    pub fn disconnect(&self) {
        let Some(authority) = self.authority.upgrade() else {
            return;
        };
        let mut state = authority.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .drivers
            .get(&self.key)
            .is_none_or(|d| !Arc::ptr_eq(d, &self.driver))
        {
            return;
        }
        let sessions = state
            .entries
            .iter()
            .filter(|(_, e)| self.owned(&state, e))
            .map(|(s, _)| s.clone())
            .collect::<Vec<_>>();
        state.drivers.remove(&self.key);
        drop(state);
        for session in sessions {
            authority.retire(&session, None, "disconnected");
        }
    }
}
struct Scope {
    cancel: watch::Sender<bool>,
    task: TaskHandle<()>,
}
impl Scope {
    fn new(mut parent: watch::Receiver<bool>, timeout: Duration) -> Self {
        let (cancel, _) = watch::channel(*parent.borrow());
        let signal = cancel.clone();
        let task = crate::exec::spawn(async move {
            let mut sleep_fut = pin!(crate::exec::sleep(timeout).fuse());
            let mut parent_fut = pin!(parent.wait_for(|v| *v).fuse());
            futures_util::select! {
                () = sleep_fut => {},
                _ = parent_fut => {},
            }
            let _ = signal.send_replace(true);
        });
        Self { cancel, task }
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        let _ = self.cancel.send_replace(true);
        self.task.abort();
    }
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}
pub(crate) fn now() -> u64 {
    super::now() as u64
}
pub(crate) fn refused(reason: &str) -> Value {
    json!({"outcome":"refused","reason":reason})
}
fn bounded_label(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(128)
        .collect()
}
// Empty denotes a driver requirement with no addressable element. The native
// observation contract exposes at most 200 elements. Invalid extra IDs cannot
// grow the set indefinitely or silently discard a requirement.
fn require_confirmation(targets: &mut HashSet<String>, action: &Value) {
    let element = text(action, "elementID");
    if targets.contains("") || targets.contains(element) {
        return;
    }
    if element.is_empty() || targets.len() >= 200 {
        targets.clear();
        targets.insert(String::new());
    } else {
        targets.insert(element.to_owned());
    }
}

fn requires_confirmation(targets: &HashSet<String>, action: &Value) -> bool {
    targets.contains("") || targets.contains(text(action, "elementID"))
}

fn bounded_text(value: &Value, max: usize) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.chars().count() <= max && !s.chars().any(char::is_control))
}
fn valid_expectation(expect: &Value) -> bool {
    expect.as_object().is_some_and(|fields| {
        !fields.is_empty()
            && fields.iter().all(|(key, value)| match key.as_str() {
                "elementID" => value.as_str().is_some_and(validation::id),
                "role" | "label" | "value" => bounded_text(value, 256),
                "absent" => value == true,
                _ => false,
            })
    })
}
fn valid_action(target: &Value, action: &Value) -> bool {
    if !valid("Action", action)
        || action["platform"]
            != if target["kind"] == "macos-window" {
                "macos"
            } else {
                "chrome"
            }
    {
        return false;
    }
    if action["type"] != "navigate" {
        return true;
    }
    let Ok(url) = Url::parse(text(action, "url")) else {
        return false;
    };
    url.origin().ascii_serialization() == text(target, "origin")
        && url.path() == text(target, "pathname")
        && (target["kind"] == "chrome-tab"
            || target["url"]
                .as_str()
                .and_then(|u| Url::parse(u).ok())
                .as_ref()
                == Some(&url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maitake_sync::WaitQueue;
    use std::time::Instant;

    #[compio::test]
    async fn passive_interaction_status_never_reopens_a_closed_authority() {
        let authority = Authority::new(Options::default());
        let path = std::env::temp_dir().join(uuid().unwrap());
        let session = uuid().unwrap();
        authority.mount_platforms(None, path.clone()).await.unwrap();
        for _ in 0..2 {
            assert_eq!(authority.status(&session)["state"], "unavailable");
            assert!(!authority.owns_resources(&session));
            assert!(authority.capabilities().as_object().unwrap().is_empty());
        }
        assert!(!path.exists());
        authority.shutdown().await.unwrap();
        assert!(authority.mount_platforms(None, path).await.is_err());
    }

    #[cfg(unix)]
    fn synthetic_helper(directory: &std::path::Path, verify: macos::Verify) -> Arc<macos::Adapter> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(directory).unwrap();
        let executable = directory.join("helper");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
while IFS= read -r line; do
    case "$line" in *'"operation":"hello"'*) ;; *) exit 1;; esac
    id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
    printf '{"id":%s,"generation":"%s","state":"ok"}\n' "$id" "$generation"
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        macos::Adapter::new(macos::Options {
            application: directory.join(macos::APPLICATION),
            executable,
            verify,
        })
    }

    #[cfg(unix)]
    #[compio::test]
    async fn mount_platforms_is_nonblocking_and_bind_chrome_async_awaits_probe() {
        let directory =
            std::env::temp_dir().join(format!("ycoding-interaction-probe-{}", uuid().unwrap()));
        let gate = Arc::new(WaitQueue::new());
        let entered = Arc::new(WaitQueue::new());
        let release = gate.clone();
        let signal_entered = entered.clone();
        let adapter = synthetic_helper(
            &directory,
            Arc::new(move |subject, mut cancel| {
                let release = release.clone();
                let signal_entered = signal_entered.clone();
                Box::pin(async move {
                    if subject.ends_with(macos::APPLICATION) {
                        signal_entered.wake();
                        let mut wait_fut = pin!(release.wait().fuse());
                        let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
                        futures_util::select! {
                            _ = wait_fut => true,
                            _ = cancel_fut => false,
                        }
                    } else {
                        true
                    }
                })
            }),
        );
        let authority = Authority::new(Options::default());
        let started = Instant::now();
        authority
            .mount_platforms(Some(adapter), directory.join("profiles.json"))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(200));

        let _ = entered.wait().await;
        assert!(
            authority
                .bind_chrome("http://127.0.0.1:4096")
                .unwrap()
                .is_none()
        );

        let binder = authority.clone();
        let bind_task =
            crate::exec::spawn(
                async move { binder.bind_chrome_async("http://127.0.0.1:4096").await },
            );
        crate::exec::yield_now().await;
        assert!(!bind_task.is_finished());

        gate.wake_all();
        let transport = bind_task.await.unwrap().unwrap().unwrap();
        assert_eq!(transport.origin(), "http://127.0.0.1:4096");
        assert!(
            authority
                .bind_chrome("http://127.0.0.1:4096")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            authority
                .bind_chrome_async("http://127.0.0.1:1")
                .await
                .err(),
            Some(Error("origin_changed"))
        );

        authority.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn capabilities_omit_macos_when_installed_helper_is_missing() {
        let directory =
            std::env::temp_dir().join(format!("ycoding-interaction-missing-{}", uuid().unwrap()));
        let missing = directory.join(macos::APPLICATION);
        assert!(!missing.exists());
        let adapter = macos::Adapter::installed(missing, macos::SIGNING_SHA1).unwrap();
        let authority = Authority::new(Options::default());
        authority
            .mount_platforms(Some(adapter), directory.join("profiles.json"))
            .await
            .unwrap();
        assert!(authority.capabilities().get("macos").is_none());
        assert!(
            authority
                .bind_chrome_async("http://127.0.0.1:4096")
                .await
                .unwrap()
                .is_none()
        );
        assert!(authority.capabilities().get("macos").is_none());
        assert!(!directory.exists());
        authority.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[compio::test]
    async fn shutdown_cancels_in_flight_macos_probe_promptly() {
        let directory =
            std::env::temp_dir().join(format!("ycoding-interaction-cancel-{}", uuid().unwrap()));
        let entered = Arc::new(WaitQueue::new());
        let signal_entered = entered.clone();
        let adapter = synthetic_helper(
            &directory,
            Arc::new(move |_, mut cancel| {
                let signal_entered = signal_entered.clone();
                Box::pin(async move {
                    signal_entered.wake();
                    let _ = cancel.wait_for(|v| *v).await;
                    false
                })
            }),
        );
        let authority = Authority::new(Options::default());
        authority
            .mount_platforms(Some(adapter), directory.join("profiles.json"))
            .await
            .unwrap();
        let _ = entered.wait().await;

        let started = Instant::now();
        authority.shutdown().await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(&directory);
    }
}

#[cfg(test)]
mod chrome_expectations {
    use super::*;

    const FIELD: &str = "10000000-0000-4000-8000-000000000001";
    const OTHER: &str = "10000000-0000-4000-8000-000000000002";
    const ANCHOR: &str = "10000000-0000-4000-8000-0000000000a1";

    fn anchors() -> HashMap<String, String> {
        HashMap::from([
            (FIELD.to_owned(), ANCHOR.to_owned()),
            (
                OTHER.to_owned(),
                "10000000-0000-4000-8000-0000000000a2".to_owned(),
            ),
        ])
    }

    fn bind(kind: &str, expect: Value, action: Value) -> Value {
        let elements = HashSet::from([FIELD.to_owned(), OTHER.to_owned()]);
        chrome_expectation(kind, expect, &action, &anchors(), &elements)
    }

    fn fill(text: &str) -> Value {
        json!({"platform":"chrome","type":"fill","elementID":FIELD,"text":text})
    }

    #[test]
    fn a_fill_check_binds_the_dispatched_field_and_its_written_value() {
        let expect = json!({"elementID":FIELD,"value":"8"});
        for kind in ["chrome-owned", "chrome-isolated"] {
            assert_eq!(
                bind(kind, expect.clone(), fill("8")),
                json!({"anchor":ANCHOR,"value":"8"})
            );
        }
        for (expect, action) in [
            (json!({"elementID":FIELD,"value":"9"}), fill("8")),
            (json!({"elementID":OTHER,"value":"8"}), fill("8")),
            (
                expect.clone(),
                json!({"platform":"chrome","type":"click","elementID":FIELD}),
            ),
            (
                json!({"elementID":FIELD,"value":"8","label":"Parallel jobs"}),
                fill("8"),
            ),
        ] {
            assert_eq!(
                bind("chrome-owned", expect, action),
                json!({"unverifiable":true})
            );
        }
    }

    #[test]
    fn removal_binds_the_dispatched_anchored_element_and_nothing_else() {
        let click = json!({"platform":"chrome","type":"click","elementID":OTHER});
        let same = json!({"platform":"chrome","type":"click","elementID":FIELD});
        for kind in ["chrome-owned", "chrome-isolated"] {
            assert_eq!(
                bind(kind, json!({"elementID":FIELD,"absent":true}), same.clone()),
                json!({"anchor":ANCHOR,"absent":true})
            );
            assert_eq!(
                bind(
                    kind,
                    json!({"elementID":FIELD,"absent":true}),
                    click.clone()
                ),
                json!({"unverifiable":true}),
                "{kind}: removing another element is not the dispatched operation"
            );
            assert_eq!(
                bind(kind, json!({"elementID":OTHER,"absent":true}), same.clone()),
                json!({"unverifiable":true})
            );
        }
        for expect in [
            json!({"role":"button","label":"Row A","absent":true}),
            json!({"elementID":"10000000-0000-4000-8000-0000000000ff","absent":true}),
            json!({"elementID":FIELD,"label":"Row A","absent":true}),
        ] {
            assert_eq!(
                bind("chrome-owned", expect, click.clone()),
                json!({"unverifiable":true})
            );
        }
    }

    #[test]
    fn the_isolated_browser_proves_a_same_field_fill_and_an_anchored_removal_only_by_anchor() {
        assert_eq!(
            bind(
                "chrome-isolated",
                json!({"elementID":FIELD,"value":"8"}),
                fill("8")
            ),
            json!({"anchor":ANCHOR,"value":"8"})
        );
        let click = json!({"platform":"chrome","type":"click","elementID":OTHER});
        let same = json!({"platform":"chrome","type":"click","elementID":FIELD});
        assert_eq!(
            bind(
                "chrome-isolated",
                json!({"elementID":FIELD,"absent":true}),
                same
            ),
            json!({"anchor":ANCHOR,"absent":true})
        );
        assert_eq!(
            bind(
                "chrome-isolated",
                json!({"elementID":FIELD,"absent":true}),
                click.clone()
            ),
            json!({"unverifiable":true}),
            "removing FIELD is not the click on OTHER"
        );
        for (expect, action) in [
            (json!({"elementID":FIELD,"value":"9"}), fill("8")),
            (json!({"elementID":OTHER,"value":"8"}), fill("8")),
            (json!({"label":"Row A","absent":true}), click.clone()),
            (json!({"role":"button","absent":true}), click.clone()),
            (
                json!({"elementID":"10000000-0000-4000-8000-0000000000ff","absent":true}),
                click,
            ),
        ] {
            assert_eq!(
                bind("chrome-isolated", expect, action),
                json!({"unverifiable":true})
            );
        }
    }

    #[test]
    fn a_role_or_label_presence_check_stays_on_the_fresh_observation() {
        let expect = json!({"role":"textbox","label":"Parallel jobs"});
        for kind in ["chrome-tab", "chrome-owned", "chrome-isolated"] {
            assert_eq!(bind(kind, expect.clone(), fill("8")), expect);
        }
    }
}
