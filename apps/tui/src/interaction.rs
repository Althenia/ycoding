use crate::{
    chrome::{ERROR, INFO, SUCCESS, WARNING},
    decision::Call,
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, style},
    keymap::{
        INTERACTION_CORRECT, INTERACTION_PAUSE, INTERACTION_RESUME, INTERACTION_STOP,
        INTERACTION_STOP_ACTION,
    },
    session::{self, App, Modal},
    style::Color,
    terminal::{self, Key},
    wire::{self, field},
};
use serde_json::{Value, json};
use ycoding_client::{Client, Scope};

pub(crate) mod voice;

const LABEL_CHARS: usize = 256;
const NOTICE_CHARS: usize = 160;
const CORRECTION_CHARS: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    Pending,
    Active,
    Paused(String),
    Stopped { reason: String, cleanup: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Task {
    step: Option<String>,
    outcome: Option<&'static str>,
    summary: Option<String>,
    decisions: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Status {
    phase: Phase,
    platform: &'static str,
    generation: String,
    label: String,
    mode: Option<&'static str>,
    machine: Option<String>,
    task: Option<Task>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Read,
    Stop,
    Resume,
    Control(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Capabilities { reveal: bool },
    Reveal,
}

impl Step {
    fn operation(self) -> &'static str {
        match self {
            Self::Capabilities { .. } => "session.interaction.capabilities",
            Self::Reveal => "session.interaction.request",
        }
    }
}

const MACOS_ONLY: &str =
    "Live control opens only on the Mac that runs YCoding. Open it from a terminal there.";
const NO_PILL: &str =
    "The floating control is not available. Start the YCoding Mac helper, then press f.";

impl Op {
    fn name(self) -> &'static str {
        match self {
            Self::Read => "session.interaction.status",
            Self::Stop => "session.interaction.stop",
            Self::Resume => "session.interaction.resume",
            Self::Control(_) => "session.interaction.control",
        }
    }

    fn unconfirmed(self) -> &'static str {
        match self {
            Self::Read => "Status unavailable",
            Self::Stop => "Stop control was not confirmed",
            Self::Resume => "Resume was not confirmed",
            Self::Control("pause") => "Pause was not confirmed",
            Self::Control("stop_action") => "Stop action was not confirmed",
            Self::Control(_) => "The correction was not confirmed and was not resent",
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    session: Option<String>,
    status: Option<Status>,
    unreadable: bool,
    serial: u64,
    pending_serial: u64,
    pending: Option<Op>,
    queued: Option<Call>,
    stale: bool,
    notice: Option<String>,
    correction: Option<String>,
    show_me: bool,
    step: Option<(u64, Step)>,
    step_call: Option<Call>,
    opened: Option<String>,
    missing: Vec<&'static str>,
    voice: voice::State,
    pill_events: std::collections::VecDeque<String>,
    browse: Option<&'static str>,
    claims: Option<std::path::PathBuf>,
}

fn client_name() -> String {
    format!("tui:{}", std::process::id())
}

pub(crate) struct Job {
    serial: u64,
    call: Call,
    pill: bool,
    permit: Option<voice::Permit>,
}

pub(crate) struct Outcome {
    serial: u64,
    pill: bool,
    lost: bool,
    result: Result<Value, String>,
}

impl Job {
    pub(crate) fn is_read(&self) -> bool {
        matches!(
            self.call.operation,
            "session.interaction.status"
                | "session.interaction.detail"
                | "session.interaction.capabilities"
        )
    }

    pub(crate) async fn perform(self, client: &Client) -> Outcome {
        if let Some(permit) = self.permit
            && !permit.current().await
        {
            return Outcome {
                serial: self.serial,
                pill: self.pill,
                lost: false,
                result: Err(voice::OWNER_CHANGED.into()),
            };
        }
        let Call {
            operation,
            scope,
            request,
        } = self.call;
        let answer = wire::read(client, operation, scope, request).await;
        let lost = answer.as_ref().is_err_and(|error| {
            matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::WouldBlock
            )
        });
        Outcome {
            serial: self.serial,
            pill: self.pill,
            lost,
            result: answer.map_err(|error| error.to_string()),
        }
    }
}

fn bounded(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut kept: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        kept.push('…');
    }
    terminal::safe(&kept)
}

fn mode(value: &str) -> Option<&'static str> {
    match value {
        "attended" => Some("Work with me"),
        "show_me" => Some("Show me"),
        "background" => Some("Work in background"),
        _ => None,
    }
}

fn outcome(value: &str) -> Option<&'static str> {
    match value {
        "offered" => Some("Offered"),
        "dispatched" => Some("Sent, not yet verified"),
        "verified" => Some("Verified"),
        "unverified" => Some("Expected result not observed"),
        "uncertain" => Some("Not verified whether the last step took effect"),
        "failed" => Some("Failed"),
        _ => None,
    }
}

fn optional<T>(value: &Value, read: impl FnOnce(&Value) -> Option<T>) -> Option<Option<T>> {
    if value.is_null() {
        Some(None)
    } else {
        read(value).map(Some)
    }
}

fn read_task(value: &Value) -> Option<Task> {
    let text = |value: &Value, limit: usize| value.as_str().map(|text| bounded(text, limit));
    value["intent"].as_u64().filter(|intent| *intent >= 1)?;
    Some(Task {
        step: optional(&value["step"], |step| text(step, 128))?,
        outcome: optional(&value["outcome"], |value| outcome(value.as_str()?))?,
        summary: optional(&value["summary"], |summary| text(summary, 256))?,
        decisions: value["pendingDecisions"].as_u64()?,
    })
}

fn read_status(value: &Value) -> Option<Status> {
    let platform = match field(value, "platform")? {
        "chrome" => "Chrome",
        "macos" => "macOS",
        _ => return None,
    };
    let generation = field(value, "generation")?.to_owned();
    let label = value
        .get("label")
        .and_then(Value::as_str)
        .map(|label| bounded(label, LABEL_CHARS))
        .unwrap_or_default();
    let phase = match field(value, "state")? {
        "pending" => Phase::Pending,
        "active" => Phase::Active,
        "paused" => Phase::Paused(field(value, "reason")?.to_owned()),
        "stopped" => Phase::Stopped {
            reason: field(value, "reason")?.to_owned(),
            cleanup: field(value, "cleanup")?.to_owned(),
        },
        _ => return None,
    };
    Some(Status {
        phase,
        platform,
        generation,
        label,
        mode: optional(&value["control"], |control| mode(control.as_str()?))?,
        machine: optional(&value["machine"], |machine| {
            machine.as_str().map(|machine| bounded(machine, 128))
        })?,
        task: optional(&value["task"], read_task)?,
    })
}

fn pause_reason(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "foreground_required" => ("Window needs attention", "Check the window, then Resume"),
        "file_chooser" => (
            "File picker needs you",
            "Finish the file chooser, then Resume",
        ),
        "dialog" => ("Dialog needs you", "Answer the dialog, then Resume"),
        "captcha" => (
            "CAPTCHA needs you",
            "Complete the check yourself, then Resume",
        ),
        "sensitive" => (
            "Private field needs you",
            "Fill the sensitive field yourself, then Resume",
        ),
        "protected" => ("Protected app needs you", "Continue yourself, then Resume"),
        "planner_offline" => ("Planner offline", "Continue yourself or Resume later"),
        "user_takeover" => ("Stepped back", "Resume when ready"),
        _ => ("Paused", "Resume when ready"),
    }
}

fn stop_reason(reason: &str) -> &'static str {
    match reason {
        "rejected" => " · Approval declined",
        "expired" => " · Grant expired",
        "disconnected" => " · Platform disconnected",
        "target_lost" => " · Target lost",
        "uncertain" => " · Last action unconfirmed",
        "permission" => " · Permission lost",
        "shutdown" => " · Backend stopped",
        _ => "",
    }
}

impl Status {
    fn line(&self) -> (String, Color) {
        let platform = self.platform;
        let (mut line, ink) = match &self.phase {
            Phase::Pending => (format!("{platform} · Awaiting approval"), INFO),
            Phase::Active => (format!("{platform} active"), INFO),
            Phase::Paused(reason) => (
                format!("{platform} paused · {}", pause_reason(reason).0),
                WARNING,
            ),
            Phase::Stopped { reason, cleanup } => (
                format!(
                    "{platform} stopped · Cleanup {cleanup}{}",
                    stop_reason(reason)
                ),
                if cleanup == "failed" { ERROR } else { SUCCESS },
            ),
        };
        for part in [self.mode, self.machine.as_deref()].into_iter().flatten() {
            line.push_str(" · ");
            line.push_str(part);
        }
        (line, ink)
    }

    fn headline(&self) -> String {
        let target = if self.label.is_empty() {
            String::new()
        } else {
            format!(" · {}", self.label)
        };
        let mode = self
            .mode
            .map(|mode| format!(" · {mode}"))
            .unwrap_or_default();
        let platform = self.platform;
        match &self.phase {
            Phase::Pending if platform == "Chrome" => {
                format!("Chrome control · Awaiting local approval{mode}")
            }
            Phase::Pending => format!("Awaiting approval in macOS{mode}"),
            Phase::Active => format!("{platform} control active{target}{mode}"),
            Phase::Paused(_) => format!("{platform} control paused{target}{mode}"),
            Phase::Stopped { .. } => format!("{platform} control stopped{target}{mode}"),
        }
    }

    fn instruction(&self) -> Option<String> {
        match &self.phase {
            Phase::Paused(reason)
                if reason == "foreground_required"
                    && self.platform == "macOS"
                    && matches!(self.mode, None | Some("Work in background")) =>
            {
                Some("Switch away from the app, then Resume".into())
            }
            Phase::Paused(reason) => Some(pause_reason(reason).1.into()),
            Phase::Stopped { reason, cleanup } => {
                Some(format!("Cleanup {cleanup}{}", stop_reason(reason)))
            }
            _ => None,
        }
    }

    fn task_line(&self) -> Option<String> {
        let task = self.task.as_ref()?;
        let parts = [
            task.step.as_ref().map(|step| format!("Step {step}")),
            task.outcome.map(str::to_owned),
            task.summary.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn decisions(&self) -> Option<String> {
        match self.task.as_ref()?.decisions {
            0 => None,
            1 => Some("1 decision pending on the Mac".into()),
            count => Some(format!("{count} decisions pending on the Mac")),
        }
    }

    fn stoppable(&self) -> bool {
        !matches!(self.phase, Phase::Stopped { .. })
    }

    fn resumable(&self) -> bool {
        matches!(self.phase, Phase::Paused(_))
    }

    fn steerable(&self) -> bool {
        self.mode.is_some() && matches!(self.phase, Phase::Active | Phase::Paused(_))
    }
}

fn current(app: &App) -> Option<&Status> {
    let state = &app.interaction;
    (state.session.is_some() && state.session == app.id)
        .then_some(state.status.as_ref())
        .flatten()
}

pub(crate) fn can_stop(app: &App) -> bool {
    current(app).is_some_and(Status::stoppable) && app.interaction.pending != Some(Op::Stop)
}

pub(crate) fn can_resume(app: &App) -> bool {
    !app.interaction.unreadable
        && current(app).is_some_and(Status::resumable)
        && app.interaction.pending.is_none()
}

pub(crate) fn verified_grant(app: &App) -> Option<(&str, String)> {
    let state = &app.interaction;
    if !app.online
        || !app.fresh
        || state.stale
        || state.unreadable
        || state.pending.is_some()
        || state.notice.is_some()
    {
        return None;
    }
    let status = current(app).filter(|s| s.stoppable())?;
    Some((&status.generation, status.headline()))
}

pub(crate) fn can_control(app: &App, action: &str) -> bool {
    !app.interaction.unreadable
        && app.interaction.pending.is_none()
        && current(app).is_some_and(|status| {
            status.steerable() && (action != "pause" || status.phase == Phase::Active)
        })
}

pub(crate) fn invalidate(app: &mut App, session: Option<&str>) {
    if session.is_none() || session == app.id.as_deref() {
        app.interaction.stale = true;
    }
}

pub(crate) fn observe_live(app: &mut App, event: &Value) {
    if field(event, "type") != Some("session.interaction.changed") {
        return;
    }
    let session = field(&event["data"], "sessionID");
    if session.is_none() || session != app.id.as_deref() {
        return;
    }
    if event.get("durable").is_some() || field(&event["data"], "pillAction").is_none() {
        invalidate(app, session);
        return;
    }
    let Some(id) =
        field(event, "id").filter(|id| id.len() <= 128 && !id.chars().any(char::is_control))
    else {
        return;
    };
    let recent = &mut app.interaction.pill_events;
    if recent.iter().any(|seen| seen == id) {
        invalidate(app, session);
        return;
    }
    if recent.len() == 64 {
        recent.pop_front();
    }
    recent.push_back(id.to_owned());
    observe(app, event);
}

fn observe(app: &mut App, event: &Value) {
    if field(event, "type") != Some("session.interaction.changed") {
        return;
    }
    let data = &event["data"];
    let session = field(data, "sessionID");
    invalidate(app, session);
    if let Some(id) = session
        && Some(id) == app.id.as_deref()
        && let Some(action) = field(data, "pillAction")
        && let Some(generation) = field(data, "generation")
    {
        adopt(app, id);
        voice::press(app, generation, action);
    }
}

#[cfg(all(test, target_os = "macos"))]
fn opened_here(app: &App) -> bool {
    let state = &app.interaction;
    let (Some(id), Some(claims)) = (app.id.as_deref(), state.claims.as_deref()) else {
        return false;
    };
    state.opened.as_deref() == Some(id)
        && ycoding_client::interaction::pill_claim(claims, id) == Some(client_name())
}

fn adopt(app: &mut App, id: &str) {
    let state = &mut app.interaction;
    if state.session.as_deref() != Some(id) {
        *state = State {
            session: Some(id.to_owned()),
            serial: state.serial.wrapping_add(1),
            stale: true,
            show_me: state.show_me,
            claims: state.claims.take(),
            pill_events: std::mem::take(&mut state.pill_events),
            ..State::default()
        };
    }
}

fn step(app: &mut App, id: &str, step: Step) {
    let state = &mut app.interaction;
    state.serial = state.serial.wrapping_add(1);
    state.step = Some((state.serial, step));
    let mut request = json!({"params": {"sessionID": id}});
    if step == Step::Reveal {
        let control = if state.show_me { "show_me" } else { "attended" };
        request["payload"] = json!({"platform": "macos", "control": control});
        request["revealOnly"] = json!(true);
    }
    state.step_call = Some(Call {
        operation: step.operation(),
        scope: Scope::Session(id.to_owned()),
        request,
    });
}

pub(crate) fn open_pill(app: &mut App) {
    let Some(id) = app.id.clone() else {
        return;
    };
    adopt(app, &id);
    if app.remote_runtime() || !cfg!(target_os = "macos") {
        app.interaction.notice = Some(MACOS_ONLY.into());
        return;
    }
    if !app.online {
        app.interaction.notice = Some("Connect to the runtime, then press f.".into());
        return;
    }
    if app.interaction.step.is_some() || voice::in_use(app) {
        return;
    }
    app.interaction.notice = None;
    if app.interaction.claims.is_none() {
        app.interaction.claims = ycoding_client::interaction::pill_claims();
    }
    step(app, &id, Step::Capabilities { reveal: true });
}

pub(crate) fn focused(app: &mut App) {
    let Some(id) = app.id.clone() else {
        return;
    };
    if matches!(app.modal, Modal::Interaction)
        && !app.interaction.missing.is_empty()
        && app.interaction.step.is_none()
        && app.online
    {
        step(app, &id, Step::Capabilities { reveal: false });
    }
}

pub(crate) fn take_listen(app: &mut App) -> bool {
    voice::start(app)
}

pub(crate) fn take_browse(app: &mut App) -> Option<&'static str> {
    app.interaction.browse.take()
}

fn settle_step(app: &mut App, outcome: Outcome) {
    let Some((serial, current)) = app.interaction.step else {
        return;
    };
    if serial != outcome.serial {
        return;
    }
    app.interaction.step = None;
    let value = match outcome.result {
        Ok(value) => value,
        Err(error) => {
            let label = if outcome.lost {
                "Not confirmed, and not sent again"
            } else {
                "The floating control did not open"
            };
            app.interaction.notice = Some(format!("{label} · {}", bounded(&error, NOTICE_CHARS)));
            return;
        }
    };
    let Some(id) = app.id.clone() else {
        return;
    };
    match current {
        Step::Capabilities { reveal } => {
            let data = &value["data"];
            app.interaction.missing = ["accessibility", "screenRecording"]
                .into_iter()
                .filter(|name| data["capabilities"][*name] == "missing")
                .collect();
            if !reveal {
                return;
            }
            if data["pill"] != true {
                app.interaction.notice = Some(NO_PILL.into());
                return;
            }
            step(app, &id, Step::Reveal);
        }
        Step::Reveal => voice::opened(app, id),
    }
}

fn missing_name(capability: &str) -> &'static str {
    match capability {
        "screenRecording" => "Screen Recording",
        _ => "Accessibility",
    }
}

fn mutate(app: &mut App, op: Op, extra: Value) {
    let (Some(id), Some(status)) = (app.id.clone(), current(app)) else {
        return;
    };
    let mut payload = json!({"generation": status.generation});
    if let Op::Control(action) = op {
        payload["action"] = json!(action);
    }
    if let (Some(payload), Value::Object(extra)) = (payload.as_object_mut(), extra) {
        payload.extend(extra);
    }
    let state = &mut app.interaction;
    state.serial = state.serial.wrapping_add(1);
    state.pending_serial = state.serial;
    state.pending = Some(op);
    state.notice = None;
    state.queued = Some(session::session_call(op.name(), &id, payload));
}

pub(crate) fn stop(app: &mut App) {
    if can_stop(app) {
        voice::cancel(app);
        mutate(app, Op::Stop, Value::Null);
    }
}

pub(crate) fn resume(app: &mut App) {
    if can_resume(app) {
        mutate(app, Op::Resume, Value::Null);
    }
}

fn control(app: &mut App, action: &'static str) {
    if can_control(app, action) {
        mutate(app, Op::Control(action), Value::Null);
    }
}

fn send_correction(app: &mut App) {
    let text = app
        .interaction
        .correction
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    if text.is_empty() || !can_control(app, "steer") {
        return;
    }
    mutate(
        app,
        Op::Control("steer"),
        json!({"text": text, "source": "typed"}),
    );
}

pub(crate) fn disconnected(app: &mut App) {
    voice::cancel(app);
    let state = &mut app.interaction;
    if matches!(state.pending, Some(Op::Stop | Op::Resume | Op::Control(_))) {
        state.notice = Some("Outcome unknown · status will be read again, nothing resent".into());
    }
    state.serial = state.serial.wrapping_add(1);
    state.pending = None;
    state.queued = None;
    state.stale = true;
    if state
        .step
        .take()
        .is_some_and(|(_, step)| step == Step::Reveal)
    {
        state.notice = Some("Not confirmed, and not sent again · check the Mac".into());
    }
    state.step_call = None;
}

pub(crate) fn due(app: &mut App) -> Option<Job> {
    voice::check_owner(app);
    if !app.online {
        return None;
    }
    let id = app.id.clone()?;
    adopt(app, &id);
    let state = &mut app.interaction;
    if state.stale && state.pending.is_none() {
        state.stale = false;
        state.serial = state.serial.wrapping_add(1);
        state.pending_serial = state.serial;
        state.pending = Some(Op::Read);
        state.queued = Some(Call {
            operation: Op::Read.name(),
            scope: Scope::Session(id.clone()),
            request: json!({"params": {"sessionID": id}}),
        });
    }
    let Some(call) = state.queued.take() else {
        if let Some((serial, _)) = state.step
            && let Some(call) = state.step_call.take()
        {
            return Some(Job {
                serial,
                call,
                pill: true,
                permit: None,
            });
        }
        return voice::due(app);
    };
    Some(Job {
        serial: state.pending_serial,
        call,
        pill: false,
        permit: None,
    })
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) {
    if voice::owns(app, outcome.serial) {
        return voice::settle(app, outcome);
    }
    if outcome.pill {
        return settle_step(app, outcome);
    }
    let state = &mut app.interaction;
    if outcome.serial != state.pending_serial {
        return;
    }
    let Some(op) = state.pending.take() else {
        return;
    };
    match outcome.result {
        Ok(value) => {
            state.status = value.get("data").and_then(read_status);
            state.unreadable = false;
            if op == Op::Read {
                state.notice = None;
            }
            if op == Op::Control("steer") {
                state.correction = None;
            }
            voice::status(app, &value["data"]);
        }
        Err(error) => {
            state.stale = op != Op::Read;
            if op == Op::Read {
                state.unreadable = true;
            }
            state.notice = Some(format!(
                "{} · {}",
                op.unconfirmed(),
                bounded(&error, NOTICE_CHARS)
            ));
            voice::cancel(app);
        }
    }
}

pub(crate) fn footer(app: &App) -> Option<(String, Color)> {
    let status = current(app)?;
    let state = &app.interaction;
    let (label, ink) = match state.pending {
        Some(Op::Stop) => ("Stopping control…".into(), WARNING),
        Some(Op::Resume) => ("Resuming control…".into(), INFO),
        _ if state.unreadable => return None,
        _ => status.line(),
    };
    Some((label, ink))
}

fn edit_correction(app: &mut App, key: &Key) {
    let Some(correction) = app.interaction.correction.as_mut() else {
        return;
    };
    match key {
        Key::Escape => app.interaction.correction = None,
        Key::Enter => send_correction(app),
        Key::Backspace => {
            correction.pop();
        }
        Key::Char(char) if !char.is_control() => correction.push(*char),
        Key::Paste(text) => correction.extend(text.chars().filter(|char| !char.is_control())),
        _ => {}
    }
    if let Some(correction) = app.interaction.correction.as_mut()
        && correction.chars().count() > CORRECTION_CHARS
    {
        *correction = correction.chars().take(CORRECTION_CHARS).collect();
    }
}

pub(crate) fn key(app: &mut App, key: &Key) -> bool {
    if app.interaction.correction.is_some() {
        edit_correction(app, key);
        return false;
    }
    match key {
        Key::Escape => app.modal = Modal::None,
        Key::Char('v') => return toggle_voice(app),
        Key::Enter if current(app).is_none() => return toggle_voice(app),
        Key::Char('f') => open_pill(app),
        Key::Char('m') => app.interaction.show_me = !app.interaction.show_me,
        Key::Char('o') => {
            app.interaction.browse = app
                .interaction
                .missing
                .first()
                .map(|capability| crate::controls::settings_url(capability));
        }
        Key::Char(INTERACTION_STOP) => stop(app),
        Key::Char(INTERACTION_RESUME) => resume(app),
        Key::Char(INTERACTION_PAUSE) => control(app, "pause"),
        Key::Char(INTERACTION_STOP_ACTION) => control(app, "stop_action"),
        Key::Char(INTERACTION_CORRECT) if can_control(app, "steer") => {
            app.interaction.correction = Some(String::new());
        }
        _ => {}
    }
    false
}

pub(crate) fn clear_notice_if(app: &mut App, text: &str) {
    if app.interaction.notice.as_deref() == Some(text) {
        app.interaction.notice = None;
    }
}

fn toggle_voice(app: &mut App) -> bool {
    if app.voice.is_active() {
        app.voice.stop();
        return false;
    }
    if !app.capabilities.voice_ready() {
        app.interaction.notice = Some(app.capabilities.voice_issue());
        return false;
    }
    if !app.online || app.id.is_none() {
        app.interaction.notice = Some("Connect to a Session before starting voice".into());
        return false;
    }
    app.voice.sync_capabilities(&app.capabilities);
    true
}

pub(crate) fn panel(app: &App, size: (usize, usize)) -> Panel {
    let (x, _, width, height) = dialog::palette_geometry(size);
    let content = width.saturating_sub(6);
    let row = |text: &str, ink, bold| {
        dialog::row(
            width,
            vec![(
                3,
                terminal::trim_cells(text, content),
                style(ink, PANEL, bold),
            )],
        )
    };
    let wrapped = |lines: &mut Vec<_>, text: &str, ink, bold| {
        for text in terminal::wrap_words(text, content.max(1)) {
            lines.push(row(&text, ink, bold));
        }
    };
    let mut lines = vec![row("Live control", TEXT, true)];
    match (current(app), footer(app)) {
        (Some(status), Some((_, ink))) => {
            wrapped(&mut lines, &status.headline(), ink, true);
            if let Some(machine) = &status.machine {
                lines.push(row(&format!("Controlling {machine}"), TEXT, false));
            }
            let paused = matches!(status.phase, Phase::Paused(_));
            if matches!(&status.phase, Phase::Paused(reason) if reason == "user_takeover") {
                lines.push(row("You have control", TEXT, true));
            }
            if let Some(instruction) = status.instruction() {
                wrapped(&mut lines, &instruction, ink, false);
            }
            if let Some(task) = status.task_line() {
                let task = if paused {
                    format!("Last step · {task}")
                } else {
                    task
                };
                wrapped(&mut lines, &task, TEXT, false);
            }
            if let Some(decisions) = status.decisions() {
                lines.push(row(&decisions, WARNING, false));
            }
            if let Some(correction) = &app.interaction.correction {
                let text = terminal::safe(correction);
                wrapped(&mut lines, &format!("Correction: {text}▏"), INFO, false);
                lines.push(row("Enter send · Esc cancel", SUBDUED, false));
            } else {
                let actions = [
                    (can_resume(app), INTERACTION_RESUME, "Resume", INFO),
                    (can_control(app, "pause"), INTERACTION_PAUSE, "Pause", TEXT),
                    (
                        can_control(app, "stop_action"),
                        INTERACTION_STOP_ACTION,
                        "Stop action",
                        TEXT,
                    ),
                    (
                        can_control(app, "steer"),
                        INTERACTION_CORRECT,
                        "Correct…",
                        TEXT,
                    ),
                    (can_stop(app), INTERACTION_STOP, "Stop control", ERROR),
                ];
                for (_, key, label, ink) in actions.into_iter().filter(|action| action.0) {
                    lines.push(row(&format!("{key} {label}"), ink, false));
                }
                if !status.stoppable() {
                    lines.push(row(
                        "A new grant is needed to control again",
                        SUBDUED,
                        false,
                    ));
                }
            }
        }
        (Some(_), None) if can_stop(app) => {
            lines.push(row(
                &format!("{INTERACTION_STOP} Stop control"),
                ERROR,
                false,
            ));
        }
        _ => lines.push(row("No live control in this Session", SUBDUED, false)),
    }
    if app.interaction.correction.is_none() {
        let mode = if app.interaction.show_me {
            "Show me"
        } else {
            "Work with me"
        };
        lines.push(row(
            &format!("f Open the floating control · {mode}"),
            INFO,
            false,
        ));
        lines.push(row("m Change mode", SUBDUED, false));
        if !app.interaction.missing.is_empty() {
            let names = app
                .interaction
                .missing
                .iter()
                .map(|capability| missing_name(capability))
                .collect::<Vec<_>>()
                .join(" and ");
            wrapped(
                &mut lines,
                &format!("{names} access is missing. Press o to open Settings."),
                WARNING,
                false,
            );
        }
    }
    let disabled_issue = (!app.capabilities.voice_ready()).then(|| app.capabilities.voice_issue());
    if app.interaction.correction.is_none() {
        if app.voice.is_active() {
            lines.push(row("v End Live Control voice", INFO, false));
        } else if app.capabilities.voice_ready() {
            lines.push(row(
                &format!(
                    "v Start Live Control voice · {}",
                    app.capabilities.voice_short()
                ),
                SUCCESS,
                false,
            ));
        } else {
            lines.push(row("v Start Live Control voice [disabled]", WARNING, false));
            lines.push(row(&app.capabilities.voice_short(), WARNING, false));
            if let Some(issue) = &disabled_issue {
                for text in terminal::wrap_words(issue, content.max(1))
                    .into_iter()
                    .take(6)
                {
                    lines.push(row(&text, WARNING, false));
                }
            }
        }
        lines.push(row("Shared: Voice Chat & Live Control", SUBDUED, false));
    }
    if let Some(notice) = &app.interaction.notice
        && disabled_issue.as_deref() != Some(notice.as_str())
    {
        for text in terminal::wrap_words(notice, content.max(1))
            .into_iter()
            .take(3)
        {
            lines.push(row(&text, ERROR, false));
        }
    }
    if app.interaction.correction.is_none() {
        lines.push(row("Esc close", SUBDUED, false));
    }
    if height > lines.len() + 1 {
        lines.insert(0, row("", TEXT, false));
        lines.push(row("", TEXT, false));
    }
    lines.truncate(height);
    Panel {
        x,
        y: 0,
        width,
        lines,
        cursor: None,
    }
    .centered(size)
}

pub(crate) fn fact_row(metadata: &Value) -> Option<(String, Color, Option<String>)> {
    let fact = metadata.get("liveControl")?;
    let spoken = if field(fact, "source") == Some("spoken") {
        "spoken"
    } else {
        "typed"
    };
    let (status, ink) = match field(fact, "kind")? {
        "instruction" => (format!("{spoken} instruction"), INFO),
        "correction" => (format!("{spoken} correction"), INFO),
        "approval" => ("approved on the Mac".into(), INFO),
        "pause" => (
            format!("paused · {}", pause_reason(field(fact, "reason")?).0),
            WARNING,
        ),
        "termination" => match field(fact, "scope")? {
            "action" => ("stopped action".into(), WARNING),
            "control" => ("stopped control".into(), WARNING),
            _ => return None,
        },
        "outcome" => {
            let value = field(fact, "outcome").filter(|value| *value != "offered")?;
            let ink = match value {
                "verified" => SUCCESS,
                "dispatched" => INFO,
                "failed" => ERROR,
                _ => WARNING,
            };
            (outcome(value)?.to_lowercase(), ink)
        }
        _ => return None,
    };
    let summary = field(fact, "summary").map(|summary| bounded(summary, 256));
    Some((status, ink, summary))
}

#[cfg(test)]
mod tests;
