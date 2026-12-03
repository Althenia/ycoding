use crate::{
    actions::{Variant, toast},
    chrome::{ERROR, WARNING},
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, row, style},
    keymap::DIALOG_PROMPT_SUBMIT,
    listing::{Glyph, Item, List, Outcome, Spec, item},
    palette::Command,
    session::{App, Modal},
    terminal::{self, Editor, Key},
    wire,
};
use crossterm::style::ContentStyle;
use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use serde_json::{Value, json};
use std::{
    ops::Range,
    time::{Duration, Instant},
};
use tokio::time::timeout;
use ycoding_client::{Client, Location, Scope};
use ycoding_schema::{
    DomainDecode, JsonPath, LosslessString, ObjectDecoder, ObjectEncoder, isolated_browser,
};

pub(crate) const DOCS: &str = "https://ycoding.althenia.app/docs";
const BROWSER_START_TIMEOUT: Duration = Duration::from_secs(45);
const BROWSER_CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
const DOTS_TIMEOUT: Duration = Duration::from_secs(30);
const ATTACH_TIMEOUT: Duration = Duration::from_secs(90);
const KEEP_AWAKE: &str = "Keep machine awake";
const REMOTE_HINT: &str =
    "Run `ycoding service set hostname 0.0.0.0` to access the service remotely.";

pub(crate) struct State {
    pub antigravity_models: Vec<Value>,
    pub antigravity_observation: Option<(Option<String>, String, Value, u64)>,
    isolated_browser_serial: u64,
    browser_start_cancel: Option<(BrowserOrigin, Instant)>,
    pub keep_awake: Option<Value>,
    pub remote: RemoteState,
    pub telemetry: bool,
    pub diagnostics: Vec<Value>,
    pub info: Info,
}

impl State {
    pub(crate) fn clear_browser_start_cancel(&mut self) {
        self.browser_start_cancel = None;
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            antigravity_models: Vec::new(),
            antigravity_observation: None,
            isolated_browser_serial: 0,
            browser_start_cancel: None,
            keep_awake: None,
            remote: RemoteState::default(),
            telemetry: false,
            diagnostics: Vec::new(),
            info: Info::detect(),
        }
    }
}

#[derive(Default)]
pub(crate) struct RemoteState {
    status: Value,
    generation: u64,
    reading: bool,
    pending: Option<bool>,
    read_failure: Option<String>,
    enabling: bool,
    reported: Option<String>,
}

impl RemoteState {
    fn state(&self) -> &str {
        wire::field(&self.status, "state").unwrap_or("off")
    }

    pub(crate) fn refresh(&mut self) -> Vec<Request> {
        if self.reading || self.pending.is_some() {
            return Vec::new();
        }
        self.reading = true;
        vec![Request::Remote(self.generation, None)]
    }

    fn toggle(&mut self) -> Result<Request, String> {
        if self.pending.is_none()
            && let Some(error) = &self.read_failure
        {
            return Err(error.clone());
        }
        let enabled = self
            .pending
            .map_or(self.state() == "off", |pending| !pending);
        self.generation += 1;
        self.reading = false;
        self.pending = Some(enabled);
        self.enabling = enabled;
        self.reported = None;
        Ok(Request::Remote(self.generation, Some(enabled)))
    }

    fn settle(
        &mut self,
        generation: u64,
        requested: Option<bool>,
        result: Result<Value, String>,
    ) -> (bool, Option<String>) {
        if generation != self.generation || requested != self.pending {
            return (false, None);
        }
        self.reading = false;
        self.pending = None;
        let next = match result.and_then(|status| {
            if matches!(
                wire::field(&status, "state"),
                Some("off" | "connecting" | "on" | "error")
            ) {
                Ok(status)
            } else {
                Err("Remote status was unavailable.".into())
            }
        }) {
            Ok(next) => next,
            Err(message) => {
                self.status = json!({"state":"error","message":message});
                self.read_failure = Some(message.clone());
                if requested.is_some() {
                    self.enabling = false;
                    return (false, Some(message));
                }
                let report = self.enabling && self.reported.as_ref() != Some(&message);
                if report {
                    self.reported = Some(message.clone());
                }
                return (false, report.then_some(message));
            }
        };
        self.read_failure = None;
        self.status = next;
        let notice = requested == Some(true) && matches!(self.state(), "connecting" | "on");
        let message = if self.enabling {
            match self.state() {
                "error" => Some(
                    wire::field(&self.status, "message")
                        .unwrap_or("Remote connection failed. Check the runtime log.")
                        .to_owned(),
                ),
                "connecting" => wire::field(&self.status, "message").map(str::to_owned),
                "off" => Some(
                    "Remote connection stayed off. Check the server status before trying again."
                        .into(),
                ),
                _ => None,
            }
        } else {
            None
        };
        self.enabling &= self.state() == "connecting";
        let message = message.filter(|message| self.reported.as_ref() != Some(message));
        if let Some(message) = &message {
            self.reported = Some(message.clone());
        }
        (notice, message)
    }
}

pub(crate) struct Info {
    pub version: String,
    pub channel: String,
    pub bun: String,
    pub os: String,
    pub terminal: String,
    pub username: String,
    pub password: String,
}

impl Info {
    fn detect() -> Self {
        let variable = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let program = variable("TERM_PROGRAM")
            .or_else(|| variable("TERM"))
            .unwrap_or_else(|| "unknown".into());
        let version = variable("TERM_PROGRAM_VERSION")
            .map(|version| format!(" {version}"))
            .unwrap_or_default();
        let multiplexer = if variable("TMUX").is_some() {
            " in tmux"
        } else if variable("STY").is_some() {
            " in screen"
        } else {
            ""
        };
        Self {
            version: crate::launch::VERSION.into(),
            channel: option_env!("YCODING_CHANNEL").unwrap_or("local").into(),
            bun: "unknown".into(),
            os: describe_os(),
            terminal: format!("{program}{version}{multiplexer}"),
            username: "ycoding".into(),
            password: String::new(),
        }
    }
}

fn describe_os() -> String {
    let name = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{name} {} ({arch})", release())
}

fn release() -> String {
    let mut name = unsafe { std::mem::zeroed::<libc::utsname>() };
    if unsafe { libc::uname(&mut name) } != 0 {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(name.release.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

pub(crate) enum Dialog {
    Status(List),
    Debug {
        list: List,
        date: String,
        copied: bool,
    },
    Settings {
        list: List,
        values: Value,
    },
    Dots(Box<Dots>),
    Pair(Pair),
    IsolatedBrowser(IsolatedBrowser),
    Connect(Box<crate::connect::Connect>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserOrigin {
    session: String,
    location: Location,
    epoch: String,
    serial: u64,
}

impl BrowserOrigin {
    fn capture(app: &mut App) -> Option<Self> {
        let session = app.id.clone()?;
        app.services.isolated_browser_serial += 1;
        Some(Self {
            session,
            location: app.location.clone(),
            epoch: app.backend_epoch().to_owned(),
            serial: app.services.isolated_browser_serial,
        })
    }

    fn current(&self, app: &App) -> bool {
        app.id.as_deref() == Some(self.session.as_str())
            && app.location == self.location
            && app.backend_epoch() == self.epoch
    }
}

pub(crate) struct IsolatedBrowser {
    origin: BrowserOrigin,
    status: BrowserStatus,
    notice: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BrowserControl {
    Pause,
    Resume,
}

impl BrowserControl {
    fn action(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
        }
    }

    fn pending_label(self) -> &'static str {
        match self {
            Self::Pause => "Pausing",
            Self::Resume => "Resuming",
        }
    }

    fn uncertain(self) -> &'static str {
        match self {
            Self::Pause => "Pause result was uncertain. Checking current status.",
            Self::Resume => "Resume result was uncertain. Checking current status.",
        }
    }
}

pub(crate) enum BrowserRegistration {
    Pending,
    Registered,
    Rejected,
}

pub(crate) enum BrowserStatus {
    Loading,
    Controlling(BrowserControl),
    Stopping,
    StartPrompt {
        input: Editor,
        invalid: bool,
        leader: Option<Instant>,
    },
    Starting,
    CancelStarting,
    Reported {
        state: isolated_browser::State,
        control: Option<BrowserControl>,
        reason: Option<String>,
        target: Option<String>,
    },
    Failed(String),
}

impl BrowserStatus {
    fn has_mode_conflict(&self) -> bool {
        let Self::Reported {
            state: isolated_browser::State::Unavailable,
            reason: Some(reason),
            ..
        } = self
        else {
            return false;
        };
        let reason = reason.to_ascii_lowercase();
        ["conflict", "selected-tab", "selected extension"]
            .into_iter()
            .any(|marker| reason.contains(marker))
    }

    fn guidance(&self) -> Option<(&'static str, crossterm::style::Color)> {
        match self {
            Self::Reported {
                state: isolated_browser::State::Paused,
                ..
            } => Some((
                "Pause blocks new actions. In-flight work and page scripts may continue. Stop to end the browser.",
                WARNING,
            )),
            Self::Reported {
                state: isolated_browser::State::Ready,
                control: None,
                ..
            } => Some((
                "Current tab is stale or unreported. Stop and start fresh before browser actions.",
                WARNING,
            )),
            _ if self.has_mode_conflict() => Some((
                "Selected extension mode conflicts with isolated mode. Stop before switching modes in this Session.",
                ERROR,
            )),
            _ => None,
        }
    }

    fn read(session: &str, result: Result<isolated_browser::Status, String>) -> Self {
        let status = match result {
            Ok(status) => status,
            Err(message) => return Self::Failed(message),
        };
        if status
            .tab
            .as_ref()
            .is_some_and(|tab| tab.session_id.as_lossless() != &LosslessString::from(session))
        {
            return Self::Failed(
                "Browser status belongs to another Session. Refresh to check again.".into(),
            );
        }
        let control = match status.state {
            isolated_browser::State::Ready
                if status.tab.as_ref().is_some_and(|tab| {
                    tab.status != ycoding_schema::browser::TabStatus::Unavailable
                }) =>
            {
                Some(BrowserControl::Pause)
            }
            isolated_browser::State::Paused => Some(BrowserControl::Resume),
            _ => None,
        };
        let target = status.tab.and_then(|tab| {
            let page = tab.page;
            Some(format!(
                "{}{}",
                page.origin.to_utf8().ok()?,
                page.path.to_utf8().ok()?
            ))
        });
        Self::Reported {
            state: status.state,
            control,
            reason: status.reason.and_then(|reason| reason.to_utf8().ok()),
            target,
        }
    }
}

impl IsolatedBrowser {
    fn can_start(&self, app: &App) -> bool {
        if !self.origin.current(app) {
            return false;
        }
        matches!(
            self.status,
            BrowserStatus::Reported {
                state: isolated_browser::State::Stopped | isolated_browser::State::Unavailable,
                ..
            }
        ) && !self.status.has_mode_conflict()
    }

    fn can_stop(&self, app: &App) -> bool {
        self.origin.current(app)
            && matches!(
                self.status,
                BrowserStatus::Reported { state, .. } if state != isolated_browser::State::Stopped
            )
    }

    fn pending(&self) -> bool {
        matches!(
            self.status,
            BrowserStatus::Controlling(_)
                | BrowserStatus::Stopping
                | BrowserStatus::Starting
                | BrowserStatus::CancelStarting
        )
    }

    fn control(&self, app: &App) -> Option<BrowserControl> {
        if let BrowserStatus::Reported { control, .. } = self.status
            && self.origin.current(app)
        {
            control
        } else {
            None
        }
    }

    fn panel(&self, app: &App, size: (usize, usize)) -> Panel {
        if let BrowserStatus::StartPrompt { input, invalid, .. } = &self.status
            && self.origin.current(app)
        {
            return isolated_browser_start_panel(app, input, *invalid, size);
        }
        let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
        let height = dialog::bounded_height(size.1, size.1);
        let ink = |role, bold| style(role, PANEL, bold);
        let visible =
            |text: &str| -> String { text.chars().filter(|ch| !ch.is_control()).collect() };
        let line = |text, role, bold| row(width, vec![(3, text, ink(role, bold))]);
        let blank = || row(width, Vec::new());
        let padding = usize::from(height >= 10);
        let (state, reason, target) = if !self.origin.current(app) {
            (
                "Status unknown",
                Some("The Session or connection changed. Refresh to check again."),
                None,
            )
        } else {
            match &self.status {
                BrowserStatus::Loading => ("Loading", None, None),
                BrowserStatus::Controlling(action) => (action.pending_label(), None, None),
                BrowserStatus::Stopping => ("Stopping", None, None),
                BrowserStatus::Starting => ("Starting isolated browser…", None, None),
                BrowserStatus::CancelStarting => ("Waiting to stop browser startup…", None, None),
                BrowserStatus::StartPrompt { .. } => unreachable!("current prompt rendered above"),
                BrowserStatus::Failed(message) => ("Status unknown", Some(message.as_str()), None),
                BrowserStatus::Reported {
                    state,
                    reason,
                    target,
                    ..
                } => (
                    match state {
                        isolated_browser::State::Unavailable => "Unavailable",
                        isolated_browser::State::Starting => "Starting",
                        isolated_browser::State::Ready => "Ready",
                        isolated_browser::State::Paused => "Paused",
                        isolated_browser::State::Stopped => "Stopped",
                    },
                    reason.as_deref(),
                    target.as_deref(),
                ),
            }
        };
        let wrap =
            |text: &str| crate::projects::wrap(&visible(text), width.saturating_sub(6).max(1));
        let reason = reason
            .into_iter()
            .flat_map(wrap)
            .map(|text| line(text, ERROR, false));
        let target = target
            .into_iter()
            .flat_map(|text| wrap(&format!("Target {text}")))
            .map(|text| line(text, SUBDUED, false));
        let mut lines = Vec::new();
        if padding > 0 {
            lines.push(blank());
        }
        lines.push(line("Isolated browser".into(), TEXT, true));
        if padding > 0 {
            lines.push(blank());
        }
        lines.push(line(state.into(), TEXT, false));
        let notices = self
            .notice
            .filter(|_| self.origin.current(app))
            .into_iter()
            .flat_map(wrap)
            .map(|text| line(text, ERROR, false));
        let guidance = self
            .status
            .guidance()
            .filter(|_| self.origin.current(app))
            .into_iter()
            .flat_map(|(message, role)| {
                wrap(message)
                    .into_iter()
                    .map(move |text| line(text, role, false))
            });
        let boundaries = [
            ("Temporary disposable Chrome profile. Do not sign in to personal accounts. Closing this dialog does not stop it.", WARNING),
            ("Isolated mode only. It never uses or changes selected-extension pairing. Stop before switching browser modes in this Session.", SUBDUED),
        ].into_iter().flat_map(|(message, role)| {
            wrap(message).into_iter().map(move |text| line(text, role, false))
        });
        let mut shortcuts = Vec::new();
        if self.can_start(app) {
            shortcuts.push("s start");
        }
        match self.control(app) {
            Some(BrowserControl::Pause) => shortcuts.push("p pause"),
            Some(BrowserControl::Resume) => shortcuts.push("p resume"),
            None => {}
        }
        if self.can_stop(app)
            || (self.origin.current(app) && matches!(self.status, BrowserStatus::Starting))
        {
            shortcuts.push("x stop");
        }
        if !self.pending() {
            shortcuts.push("r refresh");
        }
        shortcuts.push("esc close");
        let mut footer = Vec::new();
        let mut hints = String::new();
        for shortcut in shortcuts {
            if !hints.is_empty()
                && terminal::cell_width(&hints) + 3 + terminal::cell_width(shortcut)
                    > width.saturating_sub(6)
            {
                footer.push(line(std::mem::take(&mut hints), SUBDUED, false));
            }
            if !hints.is_empty() {
                hints.push_str(" · ");
            }
            hints.push_str(shortcut);
        }
        footer.push(line(hints, SUBDUED, false));
        let body_rows = height.saturating_sub(lines.len() + footer.len() + 2 * padding);
        lines.extend(
            notices
                .chain(reason)
                .chain(guidance)
                .chain(target)
                .chain(boundaries)
                .take(body_rows),
        );
        if padding > 0 {
            lines.push(blank());
        }
        lines.extend(footer);
        if padding > 0 {
            lines.push(blank());
        }
        lines.truncate(height);
        let (x, y) = dialog::centered_origin(size, width, lines.len());
        Panel {
            x,
            y,
            width,
            lines,
            cursor: None,
        }
    }
}

fn isolated_browser_start_panel(
    app: &App,
    input: &Editor,
    invalid: bool,
    size: (usize, usize),
) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let height = dialog::bounded_height(size.1, size.1);
    let inset = 3;
    let room = width.saturating_sub(2 * inset).max(1);
    let line = |text, role, bold| row(width, vec![(inset, text, style(role, PANEL, bold))]);
    let wrap = |text: &str, role| {
        crate::projects::wrap(text, room)
            .into_iter()
            .map(move |text| line(text, role, false))
    };
    let padding = usize::from(height >= 10);
    let blank = || row(width, Vec::new());
    let mut lines = Vec::new();
    if padding > 0 {
        lines.push(blank());
    }
    lines.push(line("Start isolated browser".into(), TEXT, true));
    if padding > 0 {
        lines.push(blank());
    }
    let mut description: Vec<_> = wrap(
        "Uses a fresh temporary Chrome profile. Do not sign in to personal accounts.",
        WARNING,
    )
    .collect();
    if invalid {
        description.extend(wrap(
            "Enter an http:// or https:// URL without embedded credentials.",
            ERROR,
        ));
    }
    let body_rows = height.saturating_sub(lines.len() + 2 + padding);
    lines.extend(description.into_iter().take(body_rows));
    let field_row = lines.len();
    let text = input.text();
    if text.is_empty() {
        lines.push(line("https://example.com/path".into(), SUBDUED, false));
    } else {
        lines.push(line(
            terminal::trim_cells(&terminal::safe(&text), room),
            TEXT,
            false,
        ));
    }
    let submit = app
        .keymap
        .display(DIALOG_PROMPT_SUBMIT)
        .replace("enter", "Enter");
    let hint = if submit.is_empty() {
        "esc close".into()
    } else {
        format!("{submit} confirm · esc close")
    };
    lines.push(line(hint, SUBDUED, false));
    if padding > 0 {
        lines.push(blank());
    }
    lines.truncate(height);
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    Panel {
        x,
        y,
        width,
        lines,
        cursor: (width > inset && field_row < height).then(|| {
            (
                x + inset + input.cursor_cells().min(room.saturating_sub(1)),
                y + field_row,
            )
        }),
    }
}

fn validated_isolated_browser_url(value: &str) -> Option<String> {
    isolated_browser::StartInput::decode(
        &ObjectEncoder::new()
            .field("url", &LosslessString::from(value.trim()))
            .finish(),
    )
    .ok()?
    .url
    .to_utf8()
    .ok()
}

#[derive(Default)]
pub(crate) struct Dots {
    pub list: List,
    pub status: Option<Value>,
    pub ready: bool,
    pub pending: bool,
    pub failure: Option<String>,
    pub attach_failure: Option<String>,
    pub detach_failure: Option<String>,
    pub confirm: Option<(Confirm, List)>,
    pub target: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Confirm {
    Attach,
    Detach,
}

pub(crate) enum Pair {
    Loading,
    Failed(String),
    Loaded {
        urls: Vec<String>,
        revealed: bool,
        scroll: usize,
    },
}

#[derive(Debug)]
pub(crate) enum Request {
    KeepAwakeGet,
    IsolatedBrowser(BrowserOrigin),
    IsolatedBrowserControl(BrowserOrigin, BrowserControl),
    IsolatedBrowserStop(BrowserOrigin),
    IsolatedBrowserStart(BrowserOrigin, String),
    IsolatedBrowserCancelCheck(BrowserOrigin, bool),
    KeepAwakeSet(bool),
    Remote(u64, Option<bool>),
    Telemetry,
    Diagnostics,
    DotsGet,
    DotsSet(bool, u64),
    DotsAttach(Option<Value>),
    DotsDetach(Option<Value>),
    Server,
    Connect(crate::connect::Request),
}

pub(crate) enum Response {
    KeepAwake(Option<bool>, Result<Value, String>),
    IsolatedBrowser(BrowserOrigin, BrowserStatus),
    IsolatedBrowserControl(BrowserOrigin, Result<BrowserStatus, String>),
    IsolatedBrowserStop(BrowserOrigin, Result<(), String>),
    IsolatedBrowserStart(BrowserOrigin, Result<(), String>),
    IsolatedBrowserCancelCheck(BrowserOrigin, BrowserRegistration, BrowserStatus),
    Remote(u64, Option<bool>, Result<Value, String>),
    Telemetry(Result<Value, String>),
    Diagnostics(Result<Value, String>),
    Dots(
        Option<Confirm>,
        Option<Result<Value, String>>,
        Result<Value, String>,
    ),
    Server(Result<Value, String>),
    Connect(crate::connect::Response),
}

pub(crate) enum Next {
    None,
    AntigravityLogin,
    Requests(Vec<Request>),
    Copy(String),
    Mcp,
}

pub(crate) fn startup(app: &mut App) -> Vec<Request> {
    app.services.remote = RemoteState::default();
    let mut requests = app.services.remote.refresh();
    requests.push(Request::KeepAwakeGet);
    requests
}

pub(crate) fn open(app: &mut App, command: Command) -> Next {
    let (dialog, requests) = match command {
        Command::IsolatedBrowser => {
            if let Some((origin, _)) = &app.services.browser_start_cancel
                && origin.current(app)
            {
                app.modal = Modal::Service(Box::new(Dialog::IsolatedBrowser(IsolatedBrowser {
                    origin: origin.clone(),
                    status: BrowserStatus::CancelStarting,
                    notice: None,
                })));
                return Next::None;
            }
            app.services.clear_browser_start_cancel();
            let Some(origin) = BrowserOrigin::capture(app) else {
                return Next::None;
            };
            (
                Dialog::IsolatedBrowser(IsolatedBrowser {
                    origin: origin.clone(),
                    status: BrowserStatus::Loading,
                    notice: None,
                }),
                vec![Request::IsolatedBrowser(origin)],
            )
        }
        Command::Status => (
            Dialog::Status(List::default()),
            vec![
                Request::Telemetry,
                Request::Diagnostics,
                Request::KeepAwakeGet,
            ],
        ),
        Command::Debug => (
            Dialog::Debug {
                list: List::default(),
                date: iso(crate::session::epoch_millis()),
                copied: false,
            },
            Vec::new(),
        ),
        Command::Settings => (
            Dialog::Settings {
                list: List::default(),
                values: saved(),
            },
            Vec::new(),
        ),
        Command::Dots => (Dialog::Dots(Box::default()), vec![Request::DotsGet]),
        Command::Pair => (Dialog::Pair(Pair::Loading), vec![Request::Server]),
        Command::Connect => (
            Dialog::Connect(Box::new(crate::connect::Connect {
                cli_connected: !app.services.antigravity_models.is_empty(),
                ..Default::default()
            })),
            vec![Request::Connect(crate::connect::Request::Load)],
        ),
        Command::KeepAwake => return keep_awake(app),
        Command::RemoteToggle => {
            return match app.services.remote.toggle() {
                Ok(request) => Next::Requests(vec![request]),
                Err(message) => {
                    toast(
                        app,
                        Variant::Error,
                        Some("Remote connection"),
                        message,
                        6000,
                    );
                    Next::None
                }
            };
        }
        Command::Docs => {
            if let Err(error) = browse(DOCS) {
                toast(app, Variant::Error, None, error.to_string(), 5000);
            }
            return Next::None;
        }
        _ => return Next::None,
    };
    app.modal = Modal::Service(Box::new(dialog));
    Next::Requests(requests)
}

pub(crate) fn browse(url: &str) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

fn keep_awake(app: &mut App) -> Next {
    let Some(current) = &app.services.keep_awake else {
        return Next::None;
    };
    if current["state"] == "unsupported" {
        let message = wire::field(current, "message")
            .unwrap_or("Not supported on this machine.")
            .to_owned();
        toast(app, Variant::Info, Some(KEEP_AWAKE), message, 6000);
        return Next::None;
    }
    let enabled = !current["manual"]
        .as_bool()
        .unwrap_or(current["state"] == "on");
    Next::Requests(vec![Request::KeepAwakeSet(enabled)])
}

pub(crate) fn keep_awake_label(status: Option<&Value>) -> String {
    let Some(status) = status else {
        return "Checking".into();
    };
    let state = status["state"].as_str().unwrap_or_default();
    let lid = match status["lid"].as_str() {
        Some("held") => "held elsewhere".to_owned(),
        Some(value) => value.to_owned(),
        None => "unreported".to_owned(),
    };
    let defer = status["deferHold"] == true;
    let system = status["system"].as_str();
    if state != "on" {
        return format!(
            "{state} · lid {lid}{}{}",
            if defer { " · defer-held" } else { "" },
            match system {
                Some(system @ ("on" | "error")) => format!(" · system {system}"),
                _ => String::new(),
            }
        );
    }
    let mut parts = vec!["idle".to_owned()];
    if status["lid"] == "on" {
        parts.push("lid".into());
    } else {
        parts.push(format!("lid {lid}"));
    }
    if defer {
        parts.push("defer-held".into());
    }
    if let Some(system) = match system {
        Some("on") => Some("system"),
        Some("setup") => Some("system needs setup"),
        Some("held") => Some("system held elsewhere"),
        Some("error") => Some("system error"),
        _ => None,
    } {
        parts.push(system.into());
    }
    format!("on · {}", parts.join(" + "))
}

fn assertion(status: Option<&Value>) -> String {
    let field = |key: &str| {
        status
            .and_then(|status| status[key].as_str())
            .unwrap_or("unreported")
            .to_owned()
    };
    format!(
        "Display {}; activity {}.",
        field("display"),
        field("activity")
    )
}

fn settled_awake(app: &mut App, enabled: bool, result: Result<Value, String>) {
    let next = match result {
        Ok(next) => next,
        Err(message) => {
            app.services.keep_awake = Some(json!({"state":"error","message":message}));
            toast(app, Variant::Error, Some(KEEP_AWAKE), message, 6000);
            return;
        }
    };
    let state = next["state"].as_str().unwrap_or_default().to_owned();
    if state == "on" && !enabled && next["deferHold"] == true {
        toast(
            app,
            Variant::Info,
            Some(KEEP_AWAKE),
            "Manual keep-awake is off. Session deferrals still prevent idle sleep.",
            6000,
        );
    }
    if state == "on" && enabled {
        let message = format!(
            "{}. Use /keep-awake again to turn off the manual setting. {} {} Deliberate locks and managed policy apply; verify automatic-lock prevention on this Mac. On battery this drains the battery and a closed lid traps heat.",
            if next["lid"] == "on" {
                "Idle and lid-closed sleep held off"
            } else {
                "Idle sleep held off; closing the lid may still sleep this machine"
            },
            assertion(Some(&next)),
            if next["system"] == "on" {
                "System sleep disabled; choosing Sleep does not sleep."
            } else {
                "System sleep is not confirmed disabled."
            }
        );
        toast(app, Variant::Info, Some(KEEP_AWAKE), message, 6000);
    }
    if state == "error" || state == "unsupported" {
        let message = wire::field(&next, "message")
            .unwrap_or("Keep machine awake is unavailable.")
            .to_owned();
        toast(app, Variant::Error, Some(KEEP_AWAKE), message, 6000);
    }
    app.services.keep_awake = Some(next);
}

const SETTINGS: &[(&str, &str, &[&str], &str)] = &[
    ("Theme", "Appearance", &["theme", "name"], "ycoding"),
    ("Color mode", "Appearance", &["theme", "mode"], "system"),
    ("Animations", "Appearance", &["animations"], "true"),
    ("Onboarding", "Appearance", &["hints", "onboarding"], "true"),
    ("Sidebar", "Session", &["session", "sidebar"], "auto"),
    ("Scrollbar", "Session", &["session", "scrollbar"], "false"),
    ("Thinking", "Session", &["session", "thinking"], "hide"),
    ("Grouping", "Session", &["session", "grouping"], "auto"),
    ("Layout", "Diffs", &["diffs", "view"], "auto"),
    ("Wrapping", "Diffs", &["diffs", "wrap"], "word"),
    ("File tree", "Diffs", &["diffs", "tree"], "true"),
    ("Single patch", "Diffs", &["diffs", "single"], "false"),
    ("Scroll speed", "Input", &["scroll", "speed"], "3"),
    (
        "Acceleration",
        "Input",
        &["scroll", "acceleration"],
        "false",
    ),
    ("Mouse", "Input", &["mouse"], "true"),
    ("Editor context", "Input", &["prompt", "editor"], "true"),
    ("Large pastes", "Input", &["prompt", "paste"], "compact"),
    ("Leader timeout", "Input", &["leader", "timeout"], "2000"),
    ("Attention", "Alerts", &["attention", "enabled"], "true"),
    (
        "Notifications",
        "Alerts",
        &["attention", "notifications"],
        "true",
    ),
    ("Sounds", "Alerts", &["attention", "sound"], "true"),
    ("Volume", "Alerts", &["attention", "volume"], "0.4"),
    ("Window title", "Terminal", &["terminal", "title"], "true"),
    (
        "Dialog copy on select",
        "Terminal",
        &["terminal", "copy_on_select"],
        "true",
    ),
    ("DevTools", "Debug", &["debug", "devtools"], "false"),
    ("Timing", "Debug", &["debug", "timing"], "false"),
];

const CANONICAL: &[&str] = &[
    "Theme",
    "Color mode",
    "Animations",
    "Sidebar",
    "Thinking",
    "Layout",
    "File tree",
];

fn choices(title: &str) -> Option<Vec<Value>> {
    let text = |values: &[&str]| Some(values.iter().map(|value| json!(value)).collect());
    match title {
        "Theme" => Some(crate::theme::names().map(|name| json!(name)).collect()),
        "Color mode" => text(&["system", "dark", "light"]),
        "Sidebar" => text(&["hide", "auto"]),
        "Thinking" => text(&["hide", "show"]),
        "Grouping" => text(&["none", "auto"]),
        "Layout" => text(&["auto", "split", "unified"]),
        "Wrapping" => text(&["none", "word"]),
        "Large pastes" => text(&["compact", "full"]),
        "Scroll speed" | "Leader timeout" | "Volume" => None,
        _ => Some(vec![json!(false), json!(true)]),
    }
}

fn range(title: &str) -> (f64, f64, f64) {
    match title {
        "Scroll speed" => (0.25, 0.25, 10.0),
        "Leader timeout" => (250.0, 250.0, 10_000.0),
        _ => (0.1, 0.0, 1.0),
    }
}

fn setting_value(values: &Value, index: usize) -> Value {
    let (_, _, path, default) = SETTINGS[index];
    let current = path.iter().try_fold(values, |node, key| node.get(*key));
    match current {
        Some(value) if !value.is_null() => value.clone(),
        _ => serde_json::from_str(default).unwrap_or_else(|_| json!(default)),
    }
}

fn display(index: usize, value: &Value) -> String {
    match (SETTINGS[index].0, value) {
        ("Scroll speed", value) => format!("{:.2}", value.as_f64().unwrap_or_default()),
        ("Leader timeout", value) => format!("{value} ms"),
        ("Volume", value) => format!("{}%", (value.as_f64().unwrap_or_default() * 100.0).round()),
        (_, Value::Bool(true)) => "on".into(),
        (_, Value::Bool(false)) => "off".into(),
        (_, Value::String(text)) => text.clone(),
        (_, value) => value.to_string(),
    }
}

fn saved() -> Value {
    crate::settings::Settings::path_from(|name| std::env::var_os(name))
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| ycoding_jsonc::parse(text.trim_start_matches('\u{feff}')).ok())
        .and_then(|value| serde_json::from_str(&ycoding_schema::stringify_json(&value)).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn settings_items(values: &Value, query: &str) -> (Vec<Item>, Vec<usize>) {
    SETTINGS
        .iter()
        .enumerate()
        .filter(|(_, (title, ..))| !query.is_empty() || CANONICAL.contains(title))
        .map(|(index, (title, category, ..))| {
            (
                item(*title)
                    .category(category)
                    .footer(display(index, &setting_value(values, index))),
                index,
            )
        })
        .unzip()
}

fn change(app: &mut App, values: &mut Value, index: usize, direction: i32) {
    let (title, _, path, _) = SETTINGS[index];
    let current = setting_value(values, index);
    let next = match choices(title) {
        Some(list) => {
            let at = list.iter().position(|value| *value == current).unwrap_or(0) as i32;
            list[(at + direction).rem_euclid(list.len() as i32) as usize].clone()
        }
        None => {
            let (step, min, max) = range(title);
            let value = (current.as_f64().unwrap_or_default() + f64::from(direction) * step)
                .clamp(min, max);
            let value = (value * 1000.0).round() / 1000.0;
            if value.fract() == 0.0 {
                json!(value as i64)
            } else {
                json!(value)
            }
        }
    };
    if next == current {
        return;
    }
    if let Err(error) = app.settings.update(path, next.clone()) {
        toast(app, Variant::Error, None, error, 5000);
        return;
    }
    let parent = path[..path.len() - 1].iter().fold(values, |node, key| {
        if !node[*key].is_object() {
            node[*key] = json!({});
        }
        &mut node[*key]
    });
    parent[path[path.len() - 1]] = next;
    app.rail.hidden = app.settings.sidebar_hidden();
}

fn status_items(app: &App) -> Vec<Item> {
    let info = &app.services.info;
    let awake = app.services.keep_awake.as_ref();
    let remote = &app.services.remote;
    let remote_state = remote.state();
    let mcp = &app.mcp;
    let count = |status: &str| {
        mcp.iter()
            .filter(|server| crate::mcp::status(server) == status)
            .count()
    };
    let attention = count("failed") + count("needs_auth") + count("needs_client_registration");
    let mut items = vec![
        item("YCoding")
            .describe(info.version.clone())
            .footer("Connected")
            .category("Runtime"),
        item("Bun").footer(info.bun.clone()).category("Runtime"),
        Item {
            description: wire::field(&remote.status, "message").map(str::to_owned),
            ..item("Remote")
                .footer(remote_state)
                .category("Services")
                .state(match remote_state {
                    "error" => Some(Glyph::Error),
                    "on" => Some(Glyph::Connected),
                    _ => None,
                })
        },
        item("Keep awake")
            .details(
                std::iter::once(assertion(awake))
                    .chain(
                        awake.and_then(|status| wire::field(status, "message").map(str::to_owned)),
                    )
                    .collect(),
            )
            .footer(keep_awake_label(awake))
            .category("Services")
            .state(match awake.and_then(|status| status["state"].as_str()) {
                Some("error") => Some(Glyph::Error),
                Some("on") => Some(Glyph::Connected),
                _ => None,
            }),
        item("Telemetry")
            .footer(if app.services.telemetry { "on" } else { "off" })
            .category("Services"),
        item("MCP servers")
            .describe(format!("{} configured", mcp.len()))
            .footer(format!("{} connected", count("connected")))
            .category("Services")
            .state(Some(if attention > 0 {
                Glyph::Error
            } else if count("pending") > 0 {
                Glyph::Connecting
            } else {
                Glyph::Connected
            })),
    ];
    items.extend(
        mcp.iter()
            .filter(|server| {
                matches!(
                    crate::mcp::status(server),
                    "failed" | "needs_auth" | "needs_client_registration"
                )
            })
            .map(|server| Item {
                description: wire::field(server, "transport").map(str::to_owned),
                keywords: "mcp".into(),
                ..item(crate::mcp::name(server))
                    .footer(crate::mcp::presentation(crate::mcp::status(server)).0)
                    .category("Services")
                    .state((crate::mcp::status(server) != "needs_auth").then_some(Glyph::Error))
            }),
    );
    items.extend(app.services.diagnostics.iter().map(|diagnostic| {
        item(wire::field(diagnostic, "path").unwrap_or_default())
            .details(
                wire::field(diagnostic, "jsonPath")
                    .into_iter()
                    .chain(wire::field(diagnostic, "message"))
                    .map(str::to_owned)
                    .collect(),
            )
            .footer(format!(
                "{}{}",
                wire::field(diagnostic, "reason").unwrap_or_default(),
                if diagnostic["failClosed"] == true {
                    " · fails closed"
                } else {
                    ""
                }
            ))
            .category("Configuration")
            .state(Some(Glyph::Error))
    }));
    items.push(
        item("Plugins")
            .describe("0 loaded")
            .footer("Healthy")
            .category("Services")
            .state(Some(Glyph::Connected)),
    );
    items.push(
        item("Durable store")
            .footer("Healthy")
            .category("Session")
            .state(Some(Glyph::Connected)),
    );
    items
}

fn debug_entries(app: &App, date: &str) -> Vec<(&'static str, String)> {
    let info = &app.services.info;
    let model = &app.transcript.info["model"];
    vec![
        ("Version", format!("{} ({})", info.version, info.channel)),
        ("Date", date.to_owned()),
        ("OS", info.os.clone()),
        ("Terminal", info.terminal.clone()),
        ("Session ID", app.id.clone().unwrap_or_else(|| "n/a".into())),
        (
            "Model",
            match (
                wire::field(model, "providerID"),
                wire::field(model, "id").or_else(|| wire::field(model, "modelID")),
            ) {
                (Some(provider), Some(id)) => format!("{provider}/{id}"),
                _ => "n/a".into(),
            },
        ),
    ]
}

fn debug_items(app: &App, date: &str, copied: bool) -> Vec<Item> {
    let mut items = ["Renderer stats", "Event log", "Heap snapshot", "Console"]
        .into_iter()
        .map(|title| item(title).category("Panels"))
        .collect::<Vec<_>>();
    items.extend(
        debug_entries(app, date)
            .into_iter()
            .map(|(label, value)| item(label).describe(value).category("Information")),
    );
    items.push(
        item(if copied {
            "Copied debug info"
        } else {
            "Copy debug info"
        })
        .category("Information"),
    );
    items
}

fn dots_action(dots: &Dots) -> &'static str {
    if dots
        .status
        .as_ref()
        .is_some_and(|status| status["access"]["enabled"] == true)
    {
        "Disconnect"
    } else {
        "Connect"
    }
}

fn can_toggle(dots: &Dots, online: bool) -> bool {
    online
        && dots.ready
        && !dots.pending
        && dots.status.as_ref().is_some_and(|status| {
            status["access"]["enabled"] == true || status["configuration"]["ready"] == true
        })
}

fn computer(dots: &Dots, state: &str, online: bool) -> bool {
    online
        && !dots.pending
        && dots.failure.is_none()
        && dots.status.as_ref().is_some_and(|status| {
            status["access"]["enabled"] == true && status["computer"]["state"] == state
        })
}

fn dots_items(dots: &Dots, online: bool) -> (Vec<Item>, Vec<&'static str>) {
    let status = dots.status.as_ref();
    let unreported = |value: Option<&str>| value.unwrap_or("Unreported").to_owned();
    let enabled = status.is_some_and(|status| status["access"]["enabled"] == true);
    let computer_value = status
        .filter(|_| enabled)
        .map(|status| &status["computer"])
        .filter(|computer| computer.is_object());
    let mut details = vec![
        "All existing and future eligible Sessions on this backend.".to_owned(),
        "Disconnect does not interrupt admitted work.".to_owned(),
        format!(
            "Access: {}",
            match status {
                Some(_) if enabled => "On",
                Some(_) => "Off",
                None => "Unreported",
            }
        ),
        format!(
            "Configuration: {}",
            match status {
                Some(status) if status["configuration"]["ready"] == true => "Ready",
                Some(_) => "Not ready",
                None => "Unreported",
            }
        ),
        format!(
            "Profile: {}",
            unreported(status.and_then(|status| wire::field(&status["configuration"], "profile")))
        ),
        format!(
            "Computer: {}",
            unreported(status.and_then(|status| wire::field(&status["connection"], "hostname")))
        ),
    ];
    if let Some(name) = status.and_then(|status| wire::field(&status["connection"], "name")) {
        details.push(format!("Name: {name}"));
    }
    if let Some(computer) = computer_value {
        if let Some(name) = wire::field(computer, "name") {
            details.push(format!("Executor name: {name}"));
        }
        details.push(format!(
            "Executor: {}",
            match computer["state"].as_str() {
                Some("attached") => "Attached",
                Some("detached") => "Not attached",
                Some("unavailable") => "Unavailable",
                _ => "Removed",
            }
        ));
        if let Some(readiness) = computer["readiness"].as_str() {
            details.push(format!(
                "Cloud readiness: {}",
                match readiness {
                    "connected" => "Connected",
                    "offline" => "Offline",
                    _ => "Unknown",
                }
            ));
        }
        if let Some(usable) = computer["usableForTasks"].as_bool() {
            details.push(format!(
                "Usable for Dot threads: {}",
                if usable { "Yes" } else { "No" }
            ));
        }
        if let Some(environment) = computer["dotEnvironment"].as_object() {
            let mut parts = vec![
                environment
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ];
            parts.extend(
                environment
                    .get("capabilities")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        format!(
                            "{} {}",
                            item["type"].as_str().unwrap_or_default(),
                            item["status"].as_str().unwrap_or_default()
                        )
                    }),
            );
            details.push(format!("Dot environment: {}", parts.join(" · ")));
        }
        if let Some(message) = wire::field(computer, "message") {
            details.push(message.to_owned());
        }
    }
    let reported = status.and_then(|status| wire::field(&status["connection"], "state"));
    details.push(format!(
        "Connection: {}{}",
        reported.map_or_else(
            || "Unreported".to_owned(),
            |state| {
                let mut chars = state.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
        ),
        if status.is_some() && !dots.ready && !dots.pending {
            " (last reported)"
        } else {
            ""
        }
    ));
    if !online {
        details.push("Backend disconnected. Reconnect to refresh status.".into());
    }
    for key in ["configuration", "connection"] {
        if let Some(message) = status.and_then(|status| wire::field(&status[key], "message")) {
            details.push(message.to_owned());
        }
    }
    if let Some(failure) = &dots.attach_failure {
        details.push(format!("Could not use this computer: {failure}"));
    }
    if let Some(failure) = &dots.detach_failure {
        details.push(format!("Could not detach this computer: {failure}"));
    }
    if let Some(failure) = &dots.failure {
        details.push(format!("Status unavailable: {failure}"));
        details.push("Press r to refresh.".into());
    }
    let main = Item {
        description: if dots.pending {
            Some("Updating access…".into())
        } else if !dots.ready {
            Some("Waiting for current status".into())
        } else {
            None
        },
        ..item(if status.is_some() {
            dots_action(dots)
        } else {
            "Dots access unavailable"
        })
        .details(details)
    };
    let mut items = vec![main];
    let mut values = vec!["access"];
    if computer(dots, "detached", online) {
        items.push(item("Use this computer for Dot threads").describe("Asks to confirm first"));
        values.push("attach");
    }
    if computer(dots, "attached", online) {
        items.push(item("Detach this computer from Dot threads").describe("Asks to confirm first"));
        values.push("detach");
    }
    (items, values)
}

fn confirm_items(confirm: Confirm) -> Vec<Item> {
    match confirm {
        Confirm::Attach => vec![
            item("Use this computer").details(vec![
                "Other computers stay connected. Choose which computer runs a Dot thread in ChatGPT."
                    .into(),
            ]),
            item("Cancel"),
        ],
        Confirm::Detach => vec![
            item("Detach this computer").details(vec![
                "This computer will stop running Dot threads. Other computers stay connected."
                    .into(),
            ]),
            item("Cancel"),
        ],
    }
}

fn confirm_title(confirm: Confirm) -> &'static str {
    match confirm {
        Confirm::Attach => "Use this computer for Dot threads?",
        Confirm::Detach => "Detach this computer from Dot threads?",
    }
}

fn dots_footer(dots: &Dots, online: bool) -> String {
    format!(
        "{}r refresh · esc close",
        if can_toggle(dots, online) {
            format!("enter {} · ", dots_action(dots).to_lowercase())
        } else {
            String::new()
        }
    )
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    let Modal::Service(mut dialog) = std::mem::take(&mut app.modal) else {
        return Next::None;
    };
    let (keep, next) = handle(app, &mut dialog, key, size);
    if keep && matches!(app.modal, Modal::None) {
        app.modal = Modal::Service(dialog);
    }
    next
}

fn handle(app: &mut App, dialog: &mut Dialog, key: Key, size: (usize, usize)) -> (bool, Next) {
    match dialog {
        Dialog::IsolatedBrowser(browser)
            if matches!(browser.status, BrowserStatus::StartPrompt { .. }) =>
        {
            if key == Key::Escape {
                return (false, Next::None);
            }
            if !browser.origin.current(app) {
                return (true, Next::None);
            }
            let BrowserStatus::StartPrompt {
                input,
                invalid,
                leader,
            } = &mut browser.status
            else {
                unreachable!("matched start prompt")
            };
            if app.keymap.uses_leader(DIALOG_PROMPT_SUBMIT) && app.keymap.leader(&key) {
                *leader = Some(Instant::now());
                return (true, Next::None);
            }
            let prefixed = leader
                .take()
                .is_some_and(|started| started.elapsed() <= app.settings.leader_timeout());
            if !app
                .keymap
                .commands(prefixed, &key)
                .contains(&DIALOG_PROMPT_SUBMIT)
            {
                if !prefixed {
                    input.edit(key);
                }
                return (true, Next::None);
            }
            let Some(url) = validated_isolated_browser_url(&input.text()) else {
                *invalid = true;
                return (true, Next::None);
            };
            browser.status = BrowserStatus::Starting;
            let origin = browser.origin.clone();
            (
                true,
                Next::Requests(vec![Request::IsolatedBrowserStart(origin, url)]),
            )
        }
        Dialog::IsolatedBrowser(browser) => match key {
            Key::Escape => (false, Next::None),
            Key::Char('r') if !browser.pending() => match BrowserOrigin::capture(app) {
                Some(origin) => {
                    browser.origin = origin.clone();
                    browser.status = BrowserStatus::Loading;
                    browser.notice = None;
                    (true, Next::Requests(vec![Request::IsolatedBrowser(origin)]))
                }
                None => (false, Next::None),
            },
            Key::Char('p') => {
                let Some(control) = browser.control(app) else {
                    return (true, Next::None);
                };
                let Some(origin) = BrowserOrigin::capture(app) else {
                    return (true, Next::None);
                };
                browser.origin = origin.clone();
                browser.status = BrowserStatus::Controlling(control);
                browser.notice = None;
                (
                    true,
                    Next::Requests(vec![Request::IsolatedBrowserControl(origin, control)]),
                )
            }
            Key::Char('s') if browser.can_start(app) => {
                let Some(origin) = BrowserOrigin::capture(app) else {
                    return (true, Next::None);
                };
                browser.origin = origin;
                browser.status = BrowserStatus::StartPrompt {
                    input: Editor::default(),
                    invalid: false,
                    leader: None,
                };
                browser.notice = None;
                (true, Next::None)
            }
            Key::Char('x')
                if browser.origin.current(app)
                    && matches!(browser.status, BrowserStatus::Starting) =>
            {
                let origin = browser.origin.clone();
                browser.status = BrowserStatus::CancelStarting;
                app.services.browser_start_cancel =
                    Some((origin.clone(), Instant::now() + BROWSER_START_TIMEOUT));
                (
                    true,
                    Next::Requests(vec![Request::IsolatedBrowserCancelCheck(origin, false)]),
                )
            }
            Key::Char('x') if browser.can_stop(app) => {
                let Some(origin) = BrowserOrigin::capture(app) else {
                    return (true, Next::None);
                };
                browser.origin = origin.clone();
                browser.status = BrowserStatus::Stopping;
                browser.notice = None;
                (
                    true,
                    Next::Requests(vec![Request::IsolatedBrowserStop(origin)]),
                )
            }
            _ => (true, Next::None),
        },
        Dialog::Status(list) => {
            let items = status_items(app);
            let spec = spec("Status", &items);
            match list.key(key, &spec, size) {
                Outcome::Close => (false, Next::None),
                Outcome::Submit(index)
                    if items[index].title == "MCP servers" || items[index].keywords == "mcp" =>
                {
                    (false, Next::Mcp)
                }
                _ => (true, Next::None),
            }
        }
        Dialog::Debug { list, date, copied } => {
            let items = debug_items(app, date, *copied);
            match list.key(key, &spec("Debug", &items), size) {
                Outcome::Close => (false, Next::None),
                Outcome::Submit(index) if index < 4 => (false, Next::None),
                Outcome::Submit(index) if index == items.len() - 1 => {
                    let text = debug_entries(app, date)
                        .into_iter()
                        .map(|(label, value)| format!("{label}: {value}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    *copied = true;
                    toast(
                        app,
                        Variant::Info,
                        None,
                        "Debug info copied to clipboard",
                        5000,
                    );
                    (true, Next::Copy(text))
                }
                _ => (true, Next::None),
            }
        }
        Dialog::Settings { list, values } => {
            let (items, indices) = settings_items(values, &list.filter.text());
            let footer = crate::listing::keyed("←/→", "change");
            let spec = Spec {
                footer,
                ..spec("Settings", &items)
            };
            let focused = list.focused(&spec, size).map(|at| indices[at]);
            match key {
                Key::Left | Key::Right => {
                    if let Some(index) = focused {
                        change(app, values, index, if key == Key::Left { -1 } else { 1 });
                    }
                    return (true, Next::None);
                }
                _ => {}
            }
            match list.key(key, &spec, size) {
                Outcome::Close => (false, Next::None),
                Outcome::Submit(at) => {
                    change(app, values, indices[at], 1);
                    (true, Next::None)
                }
                Outcome::None => (true, Next::None),
            }
        }
        Dialog::Dots(dots) => dots_key(app.online, dots, key, size),
        Dialog::Pair(pair) => pair_key(&app.services.info, pair, key, size),
        Dialog::Connect(connect) => crate::connect::key(app, connect, key, size),
    }
}

fn spec<'a>(title: &'a str, items: &'a [Item]) -> Spec<'a> {
    Spec {
        title,
        items,
        filter: true,
        locked: false,
        footer: Vec::new(),
    }
}

fn dots_key(online: bool, dots: &mut Dots, key: Key, size: (usize, usize)) -> (bool, Next) {
    if let Some((confirm, list)) = &mut dots.confirm {
        let confirm = *confirm;
        let items = confirm_items(confirm);
        let spec = Spec {
            filter: false,
            ..spec(confirm_title(confirm), &items)
        };
        return match list.key(key, &spec, size) {
            Outcome::Close => (false, Next::None),
            Outcome::Submit(0) => {
                dots.confirm = None;
                let target = dots.target.take();
                if !computer(
                    dots,
                    if confirm == Confirm::Attach {
                        "detached"
                    } else {
                        "attached"
                    },
                    online,
                ) {
                    return (true, Next::None);
                }
                dots.pending = true;
                dots.ready = false;
                match confirm {
                    Confirm::Attach => dots.attach_failure = None,
                    Confirm::Detach => dots.detach_failure = None,
                }
                (
                    true,
                    Next::Requests(vec![match confirm {
                        Confirm::Attach => Request::DotsAttach(target),
                        Confirm::Detach => Request::DotsDetach(target),
                    }]),
                )
            }
            Outcome::Submit(_) => {
                dots.confirm = None;
                (true, Next::None)
            }
            Outcome::None => (true, Next::None),
        };
    }
    let (items, values) = dots_items(dots, online);
    let locked = !can_toggle(dots, online)
        && !computer(dots, "detached", online)
        && !computer(dots, "attached", online);
    if key == Key::Char('r') {
        if dots.pending || !online {
            return (true, Next::None);
        }
        return (true, Next::Requests(vec![Request::DotsGet]));
    }
    let spec = Spec {
        filter: false,
        locked,
        ..spec("Dots connection", &items)
    };
    match dots.list.key(key, &spec, size) {
        Outcome::Close => (false, Next::None),
        Outcome::Submit(at) => match values[at] {
            "attach" | "detach" => {
                let confirm = if values[at] == "attach" {
                    Confirm::Attach
                } else {
                    Confirm::Detach
                };
                match confirm {
                    Confirm::Attach => dots.attach_failure = None,
                    Confirm::Detach => dots.detach_failure = None,
                }
                dots.target = dots
                    .status
                    .as_ref()
                    .map(|status| status["computer"]["target"].clone())
                    .filter(|target| !target.is_null());
                dots.confirm = Some((confirm, List::default()));
                (true, Next::None)
            }
            _ => {
                if !can_toggle(dots, online) {
                    return (true, Next::None);
                }
                let Some(status) = &dots.status else {
                    return (true, Next::None);
                };
                let enabled = status["access"]["enabled"] != true;
                let revision = status["access"]["revision"].as_u64().unwrap_or_default();
                dots.pending = true;
                dots.ready = false;
                (
                    true,
                    Next::Requests(vec![Request::DotsSet(enabled, revision)]),
                )
            }
        },
        Outcome::None => (true, Next::None),
    }
}

pub(crate) fn panel(app: &App, dialog: &Dialog, size: (usize, usize)) -> Panel {
    match dialog {
        Dialog::IsolatedBrowser(browser) => browser.panel(app, size),
        Dialog::Status(list) => {
            let items = status_items(app);
            crate::listing::panel(&spec("Status", &items), list, size)
        }
        Dialog::Debug { list, date, copied } => {
            let items = debug_items(app, date, *copied);
            crate::listing::panel(&spec("Debug", &items), list, size)
        }
        Dialog::Settings { list, values } => {
            let (items, _) = settings_items(values, &list.filter.text());
            let spec = Spec {
                footer: crate::listing::keyed("←/→", "change"),
                ..spec("Settings", &items)
            };
            crate::listing::panel(&spec, list, size)
        }
        Dialog::Dots(dots) => {
            if let Some((confirm, list)) = &dots.confirm {
                let items = confirm_items(*confirm);
                let spec = Spec {
                    filter: false,
                    footer: crate::listing::hint("enter choose · esc close"),
                    ..spec(confirm_title(*confirm), &items)
                };
                return crate::listing::panel(&spec, list, size);
            }
            let (items, _) = dots_items(dots, app.online);
            let locked = !can_toggle(dots, app.online)
                && !computer(dots, "detached", app.online)
                && !computer(dots, "attached", app.online);
            let spec = Spec {
                filter: false,
                locked,
                footer: crate::listing::hint(&dots_footer(dots, app.online)),
                ..spec("Dots connection", &items)
            };
            crate::listing::panel(&spec, &dots.list, size)
        }
        Dialog::Pair(pair) => pair_panel(&app.services.info, pair, size).0,
        Dialog::Connect(connect) => crate::connect::panel(connect, size),
    }
}

pub(crate) fn clickable(app: &App) -> bool {
    matches!(&app.modal, Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Pair(_)))
}

fn pair_key(info: &Info, pair: &mut Pair, key: Key, size: (usize, usize)) -> (bool, Next) {
    let (panel, password, overflow) = pair_panel(info, pair, size);
    let close = panel.x + panel.width.saturating_sub(5)..panel.x + panel.width.saturating_sub(2);
    match (key, pair) {
        (Key::Escape, _) => (false, Next::None),
        (Key::Click { col, row }, _) if row == panel.y + 1 && close.contains(&col) => {
            (false, Next::None)
        }
        (Key::Click { col, row }, Pair::Loaded { revealed, .. }) => {
            if password.is_some_and(|(rows, columns)| rows.contains(&row) && columns.contains(&col))
            {
                *revealed = !*revealed;
            }
            (true, Next::None)
        }
        (Key::Up, Pair::Loaded { scroll, .. }) => {
            *scroll = (*scroll).min(overflow).saturating_sub(1);
            (true, Next::None)
        }
        (Key::Down, Pair::Loaded { scroll, .. }) => {
            *scroll = (*scroll + 1).min(overflow);
            (true, Next::None)
        }
        _ => (true, Next::None),
    }
}

type Target = Option<(Range<usize>, Range<usize>)>;

fn pair_panel(info: &Info, pair: &Pair, size: (usize, usize)) -> (Panel, Target, usize) {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let height = dialog::bounded_height(size.1, size.1);
    let blank = || row(width, Vec::new());
    let subdued = style(SUBDUED, PANEL, false);
    let text = style(TEXT, PANEL, false);
    let mut lines = vec![
        blank(),
        row(
            width,
            vec![
                (2, "Pair".into(), style(TEXT, PANEL, true)),
                (width.saturating_sub(5), "esc".into(), subdued),
            ],
        ),
        blank(),
    ];
    let mut password = None;
    let mut overflow = 0;
    match pair {
        Pair::Loading => lines.push(row(
            width,
            vec![(2, "Loading server information…".into(), subdued)],
        )),
        Pair::Failed(message) => {
            lines.push(row(
                width,
                vec![(
                    2,
                    "Could not load server information".into(),
                    style(ERROR, PANEL, true),
                )],
            ));
            lines.extend(
                crate::rail::words(message, width.saturating_sub(4))
                    .into_iter()
                    .map(|line| row(width, vec![(2, line, subdued)])),
            );
            lines.push(row(
                width,
                vec![(2, "Close and reopen Pair to try again.".into(), subdued)],
            ));
        }
        Pair::Loaded {
            urls,
            revealed,
            scroll,
        } => {
            let horizontal = size.0 >= 96;
            let column = if horizontal {
                29
            } else {
                width.saturating_sub(4)
            };
            let wrap = |value: &str, ink: ContentStyle| {
                crate::rail::words(value, column)
                    .into_iter()
                    .map(move |line| (line, ink))
            };
            let mut left = vec![("URLs".to_owned(), subdued)];
            left.extend(urls.iter().flat_map(|url| wrap(url, text)));
            left.extend([(String::new(), text), ("Username".into(), subdued)]);
            left.extend(wrap(&info.username, text));
            left.extend([(String::new(), text), ("Password".into(), subdued)]);
            let start = left.len();
            left.extend(wrap(
                if *revealed {
                    &info.password
                } else {
                    "************"
                },
                subdued,
            ));
            let end = left.len();
            let local = urls.iter().any(|url| {
                url::Url::parse(url).ok().is_some_and(|url| {
                    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
                })
            });
            if local {
                left.push((String::new(), text));
                left.extend(wrap(REMOTE_HINT, subdued));
            }
            let code = qr(&format!(
                "{{\"urls\":{},\"username\":{},\"password\":{}}}",
                json!(urls),
                json!(info.username),
                json!(info.password)
            ));
            let side = code.first().map_or(0, |line| line.chars().count());
            let content = if horizontal {
                let at = width.saturating_sub(2 + side);
                (0..left.len().max(code.len()))
                    .map(|index| {
                        let cells = left
                            .get(index)
                            .map(|(value, ink)| (2, value.clone(), *ink))
                            .into_iter()
                            .chain(code.get(index).map(|value| (at, value.clone(), text)))
                            .collect();
                        row(width, cells)
                    })
                    .collect::<Vec<_>>()
            } else {
                let at = 2 + column.saturating_sub(side) / 2;
                left.iter()
                    .map(|(value, ink)| row(width, vec![(2, value.clone(), *ink)]))
                    .chain([blank(), blank()])
                    .chain(
                        code.iter()
                            .map(|value| row(width, vec![(at, value.clone(), text)])),
                    )
                    .collect()
            };
            let window = if size.1 >= 36 {
                content.len()
            } else {
                size.1.saturating_sub(size.1 / 4 + 6).max(8)
            }
            .min(height.saturating_sub(lines.len() + 1));
            overflow = content.len().saturating_sub(window);
            let scroll = (*scroll).min(overflow);
            let top = lines.len();
            password = Some((
                top + start.saturating_sub(scroll)
                    ..top + end.min(scroll + window).saturating_sub(scroll),
                2..2 + column,
            ));
            lines.extend(
                content
                    .into_iter()
                    .skip(scroll)
                    .chain(std::iter::repeat_with(blank))
                    .take(window),
            );
        }
    }
    lines.push(blank());
    lines.truncate(height);
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    let password = password.map(|(rows, columns)| {
        (
            rows.start + y..rows.end + y,
            columns.start + x..columns.end + x,
        )
    });
    (
        Panel {
            x,
            y,
            width,
            lines,
            cursor: None,
        },
        password,
        overflow,
    )
}

fn qr(text: &str) -> Vec<String> {
    let Some(code) = encode_qr(text) else {
        return Vec::new();
    };
    let size = code.size() + 2;
    let dark = |x: i32, y: i32| y >= size || code.get_module(x - 1, y - 1);
    (0..size)
        .step_by(2)
        .map(|y| {
            (0..size)
                .map(|x| match (dark(x, y), dark(x, y + 1)) {
                    (false, false) => '█',
                    (false, true) => '▀',
                    (true, false) => '▄',
                    (true, true) => ' ',
                })
                .collect()
        })
        .collect()
}

fn encode_qr(text: &str) -> Option<QrCode> {
    QrCode::encode_segments_advanced(
        &QrSegment::make_segments(text),
        QrCodeEcc::Low,
        Version::MIN,
        Version::MAX,
        None,
        false,
    )
    .ok()
}

pub(crate) async fn perform(client: &Client, location: &Location, request: Request) -> Response {
    let machine = |operation: &'static str, input: Value| async move {
        call(client, operation, Scope::Machine, input, DOTS_TIMEOUT).await
    };
    let data = |result: Result<Value, String>| {
        result.map(|mut value| {
            if value["data"].is_null() {
                value
            } else {
                value["data"].take()
            }
        })
    };
    match request {
        Request::IsolatedBrowser(origin) => {
            let status = BrowserStatus::read(
                &origin.session,
                isolated_browser_status(client, &origin.session).await,
            );
            Response::IsolatedBrowser(origin, status)
        }
        Request::IsolatedBrowserControl(origin, control) => {
            let result = call_isolated_browser_control(client, &origin.session, control)
                .await
                .map(|status| BrowserStatus::read(&origin.session, Ok(status)));
            Response::IsolatedBrowserControl(origin, result)
        }
        Request::IsolatedBrowserStop(origin) => {
            let result = timeout(
                BROWSER_CONTROL_TIMEOUT,
                client.call(
                    "isolatedBrowser.stop",
                    Scope::Session(origin.session.clone()),
                    wire::encode(isolated_browser_stop_payload(&origin.session)),
                ),
            )
            .await
            .map_err(|_| "Isolated browser stop timed out.".to_owned())
            .and_then(|reply| reply.map(|_| ()).map_err(crate::actions::failure));
            Response::IsolatedBrowserStop(origin, result)
        }
        Request::IsolatedBrowserStart(origin, url) => {
            let result = timeout(
                BROWSER_START_TIMEOUT,
                client.call(
                    "isolatedBrowser.start",
                    Scope::Session(origin.session.clone()),
                    wire::encode(isolated_browser_start_payload(&origin.session, &url)),
                ),
            )
            .await
            .map_err(|_| "Isolated browser start timed out.".to_owned())
            .and_then(|reply| reply.map(|_| ()).map_err(crate::actions::failure));
            Response::IsolatedBrowserStart(origin, result)
        }
        Request::IsolatedBrowserCancelCheck(origin, delayed) => {
            if delayed {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            let result = isolated_browser_status(client, &origin.session).await;
            isolated_browser_cancel_result(origin, result)
        }
        Request::KeepAwakeGet => {
            Response::KeepAwake(None, data(machine("keepAwake.get", json!({})).await))
        }
        Request::KeepAwakeSet(enabled) => Response::KeepAwake(
            Some(enabled),
            data(machine("keepAwake.set", json!({"payload":{"enabled":enabled}})).await),
        ),
        Request::Remote(generation, enabled) => {
            let result = match enabled {
                Some(enabled) => {
                    machine("remote.set", json!({"payload":{"enabled":enabled}})).await
                }
                None => machine("remote.get", json!({})).await,
            };
            Response::Remote(generation, enabled, data(result))
        }
        Request::Telemetry => {
            Response::Telemetry(machine("telemetry.consent.get", json!({})).await)
        }
        Request::Diagnostics => Response::Diagnostics(data(
            call(
                client,
                "config.diagnostics",
                Scope::Location(location.clone()),
                json!({"query":{}}),
                DOTS_TIMEOUT,
            )
            .await,
        )),
        Request::DotsGet => Response::Dots(None, None, data(machine("dots.get", json!({})).await)),
        Request::DotsSet(enabled, revision) => {
            let changed = data(
                machine(
                    "dots.set",
                    json!({"payload":{"enabled":enabled,"expectedRevision":revision}}),
                )
                .await,
            );
            let current = data(machine("dots.get", json!({})).await);
            Response::Dots(None, Some(changed), current)
        }
        Request::DotsAttach(target) => {
            let mut payload = json!({"replaceOthers":false});
            if let Some(target) = target {
                payload["expectedTarget"] = target;
            }
            let changed = data(
                call(
                    client,
                    "dots.attach",
                    Scope::Machine,
                    json!({"payload":payload}),
                    ATTACH_TIMEOUT,
                )
                .await,
            );
            let current = data(machine("dots.get", json!({})).await);
            Response::Dots(Some(Confirm::Attach), Some(changed), current)
        }
        Request::DotsDetach(target) => {
            let mut payload = json!({});
            if let Some(target) = target {
                payload["expectedTarget"] = target;
            }
            let changed = data(
                call(
                    client,
                    "dots.detach",
                    Scope::Machine,
                    json!({"payload":payload}),
                    ATTACH_TIMEOUT,
                )
                .await,
            );
            let current = data(machine("dots.get", json!({})).await);
            Response::Dots(Some(Confirm::Detach), Some(changed), current)
        }
        Request::Server => Response::Server(machine("server.get", json!({})).await),
        Request::Connect(request) => {
            Response::Connect(crate::connect::perform(client, location, request).await)
        }
    }
}

async fn isolated_browser_status(
    client: &Client,
    session: &str,
) -> Result<isolated_browser::Status, String> {
    let result = timeout(
        wire::READ_TIMEOUT,
        client.call(
            "isolatedBrowser.status",
            Scope::Session(session.into()),
            wire::encode(json!({"params": {"sessionID": session}})),
        ),
    )
    .await
    .map_err(|_| "Reading isolated browser status timed out.".to_owned())?
    .map_err(crate::actions::failure)?;
    decode_isolated_browser_status(result)
}

fn isolated_browser_cancel_result(
    origin: BrowserOrigin,
    result: Result<isolated_browser::Status, String>,
) -> Response {
    let registration = match &result {
        Ok(status)
            if status.tab.as_ref().is_some_and(|tab| {
                tab.session_id.as_lossless() != &LosslessString::from(origin.session.as_str())
            }) =>
        {
            BrowserRegistration::Rejected
        }
        Ok(status)
            if status.instance_id.is_some() && status.state != isolated_browser::State::Stopped =>
        {
            BrowserRegistration::Registered
        }
        _ => BrowserRegistration::Pending,
    };
    let status = BrowserStatus::read(&origin.session, result);
    Response::IsolatedBrowserCancelCheck(origin, registration, status)
}

fn isolated_browser_start_payload(session: &str, url: &str) -> Value {
    json!({"params": {"sessionID": session}, "payload": {"url": url}})
}

fn isolated_browser_stop_payload(session: &str) -> Value {
    json!({"params": {"sessionID": session}})
}

fn isolated_browser_control_payload(session: &str, control: BrowserControl) -> Value {
    json!({"params": {"sessionID": session}, "payload": {"action": control.action()}})
}

async fn call_isolated_browser_control(
    client: &Client,
    session: &str,
    control: BrowserControl,
) -> Result<isolated_browser::Status, String> {
    let result = timeout(
        BROWSER_CONTROL_TIMEOUT,
        client.call(
            "isolatedBrowser.control",
            Scope::Session(session.into()),
            wire::encode(isolated_browser_control_payload(session, control)),
        ),
    )
    .await
    .map_err(|_| "Isolated browser control timed out.".to_owned())?
    .map_err(crate::actions::failure)?;
    decode_isolated_browser_status(result)
}

fn decode_isolated_browser_status(
    result: ycoding_client::Domain,
) -> Result<isolated_browser::Status, String> {
    let value = ycoding_client::to_json(result).map_err(|error| error.to_string())?;
    let path = JsonPath::default();
    ObjectDecoder::new(&value, &path)
        .and_then(|result| result.field("data"))
        .map_err(|_| "The backend returned an invalid isolated browser status.".to_owned())
}

pub(crate) async fn call(
    client: &Client,
    operation: &'static str,
    scope: Scope,
    request: Value,
    limit: Duration,
) -> Result<Value, String> {
    let result = timeout(limit, client.call(operation, scope, wire::encode(request)))
        .await
        .map_err(|_| format!("{operation} timed out"))?
        .map_err(crate::actions::failure)?;
    wire::decode(result).map_err(|error| error.to_string())
}

pub(crate) fn settle(app: &mut App, response: Response) -> Option<Request> {
    match response {
        Response::IsolatedBrowser(origin, status) => {
            if origin.current(app)
                && let Modal::Service(dialog) = &mut app.modal
                && let Dialog::IsolatedBrowser(browser) = dialog.as_mut()
                && browser.origin == origin
            {
                browser.status = status;
            }
        }
        Response::IsolatedBrowserControl(origin, result) => {
            if origin.current(app)
                && let Modal::Service(dialog) = &mut app.modal
                && let Dialog::IsolatedBrowser(browser) = dialog.as_mut()
                && browser.origin == origin
                && let BrowserStatus::Controlling(control) = browser.status
            {
                match result {
                    Ok(status) => browser.status = status,
                    Err(_) => {
                        browser.status = BrowserStatus::Loading;
                        browser.notice = Some(control.uncertain());
                        return Some(Request::IsolatedBrowser(origin));
                    }
                }
            }
        }
        Response::IsolatedBrowserStop(origin, result) => {
            if origin.current(app)
                && let Modal::Service(dialog) = &mut app.modal
                && let Dialog::IsolatedBrowser(browser) = dialog.as_mut()
                && browser.origin == origin
                && matches!(browser.status, BrowserStatus::Stopping)
            {
                browser.status = BrowserStatus::Loading;
                browser.notice = result
                    .is_err()
                    .then_some("Stop result was uncertain. Checking current status.");
                return Some(Request::IsolatedBrowser(origin));
            }
        }
        Response::IsolatedBrowserStart(origin, result) => {
            if origin.current(app)
                && let Modal::Service(dialog) = &mut app.modal
                && let Dialog::IsolatedBrowser(browser) = dialog.as_mut()
                && browser.origin == origin
                && matches!(browser.status, BrowserStatus::Starting)
            {
                browser.status = BrowserStatus::Loading;
                browser.notice = result
                    .is_err()
                    .then_some("Start result was uncertain. Checking current status.");
                return Some(Request::IsolatedBrowser(origin));
            }
        }
        Response::IsolatedBrowserCancelCheck(origin, registration, status) => {
            let (pending, deadline) = app.services.browser_start_cancel.as_ref()?;
            if pending != &origin {
                return None;
            }
            if !app.online || !origin.current(app) {
                app.services.clear_browser_start_cancel();
                return None;
            }
            if matches!(registration, BrowserRegistration::Pending) && Instant::now() < *deadline {
                return Some(Request::IsolatedBrowserCancelCheck(origin, true));
            }
            // Consume the explicit cancellation before dispatching a mutation. A
            // late or duplicate status reply cannot dispatch a second Stop.
            app.services.clear_browser_start_cancel();
            let registered = matches!(registration, BrowserRegistration::Registered);
            if let Modal::Service(dialog) = &mut app.modal
                && let Dialog::IsolatedBrowser(browser) = dialog.as_mut()
                && browser.origin == origin
                && matches!(browser.status, BrowserStatus::CancelStarting)
            {
                if registered {
                    browser.status = BrowserStatus::Stopping;
                } else {
                    browser.status = status;
                    browser.notice =
                        Some("Could not confirm startup cancellation. Refresh browser status.");
                }
            } else if !registered {
                toast(
                    app,
                    Variant::Error,
                    Some("Isolated browser"),
                    "Could not confirm startup cancellation. Refresh browser status.",
                    6000,
                );
            }
            if registered {
                return Some(Request::IsolatedBrowserStop(origin));
            }
        }
        Response::KeepAwake(None, result) => {
            app.services.keep_awake =
                Some(result.unwrap_or_else(|message| json!({"state":"error","message":message})));
        }
        Response::KeepAwake(Some(enabled), result) => settled_awake(app, enabled, result),
        Response::Remote(generation, enabled, result) => {
            let (notice, failure) = app.services.remote.settle(generation, enabled, result);
            if notice {
                toast(
                    app,
                    Variant::Info,
                    Some("Remote access"),
                    "Connecting grants the machine owner access to every existing and future Session on this backend.",
                    6000,
                );
            }
            if let Some(message) = failure {
                toast(
                    app,
                    Variant::Error,
                    Some("Remote connection"),
                    message,
                    6000,
                );
            }
        }
        Response::Telemetry(result) => {
            app.services.telemetry = result.ok().is_some_and(|value| {
                value["consent"]["enabled"] == true || value["data"]["consent"]["enabled"] == true
            });
        }
        Response::Diagnostics(result) => {
            if let Ok(Value::Array(list)) = result {
                app.services.diagnostics = list;
            }
        }
        Response::Dots(confirm, changed, current) => {
            let online = app.online;
            let Modal::Service(dialog) = &mut app.modal else {
                return None;
            };
            let Dialog::Dots(dots) = dialog.as_mut() else {
                return None;
            };
            let mut failed = None;
            if let Some(Err(message)) = &changed {
                match confirm {
                    Some(Confirm::Attach) => dots.attach_failure = Some(message.clone()),
                    Some(Confirm::Detach) => dots.detach_failure = Some(message.clone()),
                    None => dots.failure = Some(message.clone()),
                }
                failed = Some(message.clone());
            }
            if let Some(Ok(next)) = changed {
                accept(dots, next);
            }
            match current {
                Ok(next) if online => accept(dots, next),
                Ok(_) => {}
                Err(message) => {
                    dots.ready = false;
                    if failed.is_none() {
                        dots.failure = Some(message);
                    }
                }
            }
            dots.pending = false;
            if let Some(message) = failed {
                toast(app, Variant::Error, None, message, 5000);
            }
        }
        Response::Server(result) => {
            let Modal::Service(dialog) = &mut app.modal else {
                return None;
            };
            if let Dialog::Pair(pair) = dialog.as_mut() {
                *pair = match result {
                    Ok(value) => Pair::Loaded {
                        urls: value["urls"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect(),
                        revealed: false,
                        scroll: 0,
                    },
                    Err(message) => Pair::Failed(message),
                };
            }
        }
        Response::Connect(response) => crate::connect::settle(app, response),
    }
    None
}

fn accept(dots: &mut Dots, next: Value) {
    let revision = |status: &Value| status["access"]["revision"].as_u64().unwrap_or_default();
    if dots
        .status
        .as_ref()
        .is_some_and(|current| revision(&next) < revision(current))
    {
        dots.failure = Some("Dots access changed. Refresh to read the current state.".into());
        dots.ready = false;
        return;
    }
    dots.failure = None;
    dots.ready = true;
    dots.status = Some(next);
}

fn iso(ms: u64) -> String {
    let (year, month, day, hour, minute, second, milli) = crate::usage::civil(ms as f64);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

pub(crate) fn remote_palette_status(app: &App) -> String {
    format!("● {}", app.services.remote.state())
}

pub(crate) fn palette_status(app: &App) -> String {
    format!("● {}", keep_awake_label(app.services.keep_awake.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::{
        App, BrowserOrigin, BrowserStatus, Command, Dialog, Info, Key, Location, Modal, Next,
        Request, Response, Value, decode_isolated_browser_status, dialog, encode_qr, json, key,
        open, palette_status, panel, settle, wire,
    };
    use crate::{
        launch::Selection,
        testing::{compare, encode, fixture},
        view,
    };

    const SIZE: (usize, usize) = (110, 50);

    #[test]
    fn isolated_browser_prompt_keeps_insets_and_confirmation_visible() {
        let app = app();
        for size in [(80, 24), (32, 12)] {
            let panel = super::isolated_browser_start_panel(
                &app,
                &crate::terminal::Editor::default(),
                false,
                size,
            );
            assert!(panel.x > 0 && panel.y > 0);
            assert!(panel.lines[0].text.trim().is_empty());
            assert_eq!(panel.lines[1].text.find("Start isolated browser"), Some(3));
            assert!(panel.lines.last().unwrap().text.trim().is_empty());
            assert!(panel.lines.iter().any(|line| line.text.contains("confirm")));
            assert!(panel.cursor.is_some());
        }
    }

    #[test]
    fn remote_palette_row_uses_the_shared_status_and_one_command() {
        let mut app = app();
        let (options, _, commands) = crate::palette::options(&app, SIZE.0);
        let remote = options
            .iter()
            .zip(commands)
            .filter(|(row, _)| row.category == "Remote")
            .collect::<Vec<_>>();
        assert_eq!(remote.len(), 1);
        assert_eq!(remote[0].1, Command::RemoteToggle);
        assert_eq!(remote[0].0.footer, "● off");
        settle(
            &mut app,
            Response::Remote(0, None, Ok(json!({"state":"on"}))),
        );
        let (options, _, _) = crate::palette::options(&app, SIZE.0);
        assert!(
            options
                .iter()
                .any(|row| row.title == "Remote connection" && row.footer == "● on")
        );
    }

    #[test]
    fn remote_second_toggle_fences_the_initial_read_and_pending_enable() {
        let mut remote = super::RemoteState::default();
        assert!(matches!(&remote.refresh()[..], [Request::Remote(0, None)]));
        assert!(matches!(
            remote.toggle(),
            Ok(Request::Remote(1, Some(true)))
        ));
        assert!(remote.refresh().is_empty());
        assert!(matches!(
            remote.toggle(),
            Ok(Request::Remote(2, Some(false)))
        ));
        assert_eq!(
            remote.settle(0, None, Ok(json!({"state":"on"}))),
            (false, None)
        );
        assert_eq!(
            remote.settle(1, Some(true), Ok(json!({"state":"on"}))),
            (false, None)
        );
        assert_eq!(
            remote.settle(2, Some(false), Ok(json!({"state":"off"}))),
            (false, None)
        );
        assert_eq!(remote.state(), "off");
        assert!(matches!(&remote.refresh()[..], [Request::Remote(2, None)]));
    }

    #[test]
    fn remote_read_failure_locks_writes_but_backend_error_can_be_disabled() {
        let mut remote = super::RemoteState::default();
        remote.refresh();
        assert_eq!(remote.settle(0, None, Err("offline".into())), (false, None));
        assert_eq!(remote.toggle().unwrap_err(), "offline");
        remote.refresh();
        remote.settle(
            0,
            None,
            Ok(json!({"state":"error","message":"not enrolled"})),
        );
        assert!(matches!(
            remote.toggle(),
            Ok(Request::Remote(1, Some(false)))
        ));
    }

    #[test]
    fn settings_theme_cycles_available_names() {
        let mut app = app();
        let mut values = json!({"theme":{"name":"ycoding"}});
        super::change(&mut app, &mut values, 0, 1);
        assert_ne!(values["theme"]["name"], "ycoding");
        assert!(crate::theme::known(
            values["theme"]["name"].as_str().unwrap()
        ));
        super::change(&mut app, &mut values, 0, -1);
        assert_eq!(values["theme"]["name"], "ycoding");
    }

    fn app() -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_palette_keyboard".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Palette keyboard",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
            "cost": 0,
        });
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = json!({
            "mode": "normal",
            "permissions": "manual",
            "guardrails": "manual",
            "answers": "manual",
            "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "inherited": {}, "deferred": false},
        });
        app.services.keep_awake = Some(json!({"state": "off"}));
        app.services.info = Info {
            version: "local".into(),
            channel: "local".into(),
            bun: "1.4.4".into(),
            os: "Linux 6.18.44-fc-v880 (x64)".into(),
            terminal: "linux".into(),
            username: "ycoding".into(),
            password: String::new(),
        };
        app
    }

    fn isolated_browser_request(next: Next) -> BrowserOrigin {
        let Next::Requests(mut requests) = next else {
            panic!("expected a browser status read")
        };
        assert_eq!(requests.len(), 1);
        let Request::IsolatedBrowser(origin) = requests.remove(0) else {
            panic!("expected an isolated browser status read")
        };
        origin
    }

    fn browser_read_result(origin: BrowserOrigin, result: Value) -> Response {
        let status = decode_isolated_browser_status(wire::encode(result));
        let status = BrowserStatus::read(&origin.session, status);
        Response::IsolatedBrowser(origin, status)
    }

    #[test]
    fn isolated_browser_palette_reads_and_refreshes_status_without_mutations() {
        let mut app = app();
        let size = (48, 16);
        app.press(Key::Ctrl('p'), size);
        for ch in "isolated browser".chars() {
            app.press(Key::Char(ch), size);
        }
        app.press(Key::Enter, size);
        let Modal::Service(dialog) = &app.modal else {
            panic!("expected a service dialog")
        };
        let Dialog::IsolatedBrowser(browser) = dialog.as_ref() else {
            panic!("expected isolated browser status")
        };
        let first = browser.origin.clone();
        assert_eq!(first.session, "ses_palette_keyboard");
        assert_eq!(first.location, app.location);
        assert!(render(&app, size).contains("Loading"));
        let second = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        settle(
            &mut app,
            browser_read_result(
                first,
                json!({
                    "data": { "mode": "isolated", "state": "stopped" }
                }),
            ),
        );
        assert!(render(&app, size).contains("Loading"));
        settle(
            &mut app,
            browser_read_result(
                second,
                json!({
                    "data": { "mode": "isolated", "state": "unavailable",
                        "reason": "Isolated browser requires macOS arm64" }
                }),
            ),
        );
        let screen = render(&app, size);
        assert!(screen.contains("Unavailable"));
        assert!(screen.contains("Isolated browser requires macOS arm64"));
        assert!(matches!(key(&mut app, Key::Char('p'), size), Next::None));
        let closed = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        app.press(Key::Escape, size);
        settle(
            &mut app,
            browser_read_result(
                closed,
                json!({
                    "data": { "mode": "isolated", "state": "starting" }
                }),
            ),
        );
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn isolated_browser_rejects_foreign_tabs_and_obsolete_locations() {
        let mut app = app();
        let size = (85, 20);
        let first = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        let fixture = |session: &str| {
            json!({
                "data": { "mode": "isolated", "state": "ready", "tab": {
                    "id": "btab_fixture", "sessionID": session, "title": "Hidden title",
                    "page": {"origin": "https://example.test", "path": "/page"},
                    "status": "shared", "generation": 1, "documentGeneration": 1,
                    "observationRevision": 0
                }}
            })
        };
        settle(&mut app, browser_read_result(first, fixture("ses_other")));
        let screen = render(&app, size);
        assert!(screen.contains("another Session"));
        assert!(!screen.contains("example.test"));

        let second = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        app.location.directory.push_str("/moved");
        settle(
            &mut app,
            browser_read_result(second, fixture("ses_palette_keyboard")),
        );
        let screen = render(&app, size);
        assert!(screen.contains("Session or connection changed"));
        assert!(!screen.contains("example.test"));

        let third = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        settle(
            &mut app,
            browser_read_result(third, fixture("ses_palette_keyboard")),
        );
        let screen = render(&app, size);
        assert!(screen.contains("Ready"));
        assert!(screen.contains("Target https://example.test/page"));
        assert!(!screen.contains("Hidden title"));
    }

    #[test]
    fn isolated_browser_pause_resume_uses_owned_status_and_reconciles_without_replay() {
        use super::{BrowserControl, isolated_browser_control_payload};

        let mut app = app();
        let size = (85, 20);
        let session = "ses_palette_keyboard";
        let fixture = |state, tab: Option<(&str, &str)>| {
            let mut data = json!({"mode": "isolated", "state": state});
            if let Some((owner, status)) = tab {
                data["tab"] = json!({
                    "id": "btab_fixture", "sessionID": owner, "title": "Hidden title",
                    "page": {"origin": "https://example.test", "path": "/page"},
                    "status": status, "generation": 1, "documentGeneration": 1,
                    "observationRevision": 0
                });
            }
            json!({"data": data})
        };
        let press_control = |app: &mut App, expected: BrowserControl| {
            let Next::Requests(requests) = key(app, Key::Char('p'), size) else {
                panic!("expected browser control request");
            };
            let [Request::IsolatedBrowserControl(origin, control)] = requests.as_slice() else {
                panic!("expected exactly one browser control request");
            };
            assert_eq!(*control, expected);
            assert_eq!(origin.session, session);
            assert_eq!(origin.location, app.location);
            let action = match expected {
                BrowserControl::Pause => "pause",
                BrowserControl::Resume => "resume",
            };
            assert_eq!(
                isolated_browser_control_payload(&origin.session, *control),
                json!({"params": {"sessionID": session}, "payload": {"action": action}})
            );
            origin.clone()
        };
        let mut origin = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        for tab in [
            None,
            Some((session, "unavailable")),
            Some(("ses_foreign", "shared")),
        ] {
            assert!(matches!(key(&mut app, Key::Char('p'), size), Next::None));
            assert!(settle(&mut app, browser_read_result(origin, fixture("ready", tab))).is_none());
            assert!(!render(&app, size).contains("p pause"));
            assert!(matches!(key(&mut app, Key::Char('p'), size), Next::None));
            origin = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        }
        assert!(
            settle(
                &mut app,
                browser_read_result(origin, fixture("ready", Some((session, "shared"))))
            )
            .is_none()
        );
        assert!(render(&app, size).contains("p pause"));
        let pause = press_control(&mut app, BrowserControl::Pause);
        assert!(render(&app, size).contains("Pausing"));
        for ch in ['p', 'r'] {
            assert!(matches!(key(&mut app, Key::Char(ch), size), Next::None));
        }
        let result = decode_isolated_browser_status(wire::encode(fixture("paused", None)))
            .map(|status| BrowserStatus::read(&pause.session, Ok(status)));
        assert!(settle(&mut app, Response::IsolatedBrowserControl(pause, result)).is_none());
        assert!(render(&app, size).contains("p resume"));

        let resume = press_control(&mut app, BrowserControl::Resume);
        let err = || Response::IsolatedBrowserControl(resume.clone(), Err("disconnected".into()));
        assert!(matches!(
            settle(&mut app, err()),
            Some(Request::IsolatedBrowser(origin)) if origin == resume
        ));
        assert!(settle(&mut app, err()).is_none());
        assert!(matches!(key(&mut app, Key::Char('p'), size), Next::None));
        assert!(render(&app, size).contains("Resume result was uncertain"));
        assert!(
            settle(
                &mut app,
                browser_read_result(resume, fixture("ready", Some((session, "shared"))))
            )
            .is_none()
        );
        assert!(render(&app, size).contains("p pause"));

        let late = press_control(&mut app, BrowserControl::Pause);
        app.press(Key::Escape, size);
        assert!(
            settle(
                &mut app,
                Response::IsolatedBrowserControl(late, Err("closed".into())),
            )
            .is_none()
        );
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn isolated_browser_stop_uses_the_exact_session_and_refreshes_once() {
        use super::isolated_browser_stop_payload;

        let mut app = app();
        let size = (42, 19);
        let session = "ses_palette_keyboard";
        let press_stop = |app: &mut App| {
            let Next::Requests(requests) = key(app, Key::Char('x'), size) else {
                panic!("expected browser stop request");
            };
            let [Request::IsolatedBrowserStop(origin)] = requests.as_slice() else {
                panic!("expected exactly one browser stop request");
            };
            assert_eq!(origin.session, session);
            assert_eq!(origin.location, app.location);
            assert_eq!(
                isolated_browser_stop_payload(&origin.session),
                json!({"params": {"sessionID": session}})
            );
            origin.clone()
        };
        let fixture = |state| json!({"data": {"mode": "isolated", "state": state}});
        let mut origin = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        assert!(matches!(key(&mut app, Key::Char('x'), size), Next::None));
        settle(&mut app, browser_read_result(origin, fixture("stopped")));
        assert!(!render(&app, size).contains("x stop"));
        assert!(matches!(key(&mut app, Key::Char('x'), size), Next::None));

        origin = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        settle(
            &mut app,
            browser_read_result(
                origin,
                json!({"data": {
                    "mode": "isolated", "state": "ready", "tab": {
                        "id": "btab_fixture", "sessionID": "ses_foreign", "title": "Foreign tab",
                        "page": {"origin": "https://example.test", "path": "/page"},
                        "status": "shared", "generation": 1, "documentGeneration": 1,
                        "observationRevision": 0
                    }
                }}),
            ),
        );
        assert!(matches!(key(&mut app, Key::Char('x'), size), Next::None));

        origin = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        settle(
            &mut app,
            browser_read_result(
                origin,
                json!({"data": {
                    "mode": "isolated", "state": "unavailable", "reason": "selected-tab conflict"
                }}),
            ),
        );
        assert!(render(&app, size).contains("x stop"));
        let stop = press_stop(&mut app);
        assert!(render(&app, size).contains("Stopping"));
        for ch in ['x', 'p', 'r'] {
            assert!(matches!(key(&mut app, Key::Char(ch), size), Next::None));
        }
        let stopped = || Response::IsolatedBrowserStop(stop.clone(), Ok(()));
        assert!(matches!(
            settle(&mut app, stopped()),
            Some(Request::IsolatedBrowser(actual)) if actual == stop
        ));
        assert!(settle(&mut app, stopped()).is_none());
        assert!(matches!(key(&mut app, Key::Char('x'), size), Next::None));

        settle(
            &mut app,
            browser_read_result(stop.clone(), fixture("ready")),
        );
        let uncertain = press_stop(&mut app);
        assert!(matches!(
            settle(
                &mut app,
                Response::IsolatedBrowserStop(uncertain.clone(), Err("lost reply".into()))
            ),
            Some(Request::IsolatedBrowser(actual)) if actual == uncertain
        ));
        assert!(render(&app, size).contains("Stop result was uncertain"));
        assert!(matches!(key(&mut app, Key::Char('x'), size), Next::None));

        settle(
            &mut app,
            browser_read_result(uncertain, fixture("starting")),
        );
        let late = press_stop(&mut app);
        app.press(Key::Escape, size);
        let replacement = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        assert!(settle(&mut app, Response::IsolatedBrowserStop(late, Ok(()))).is_none());
        settle(
            &mut app,
            browser_read_result(replacement, fixture("stopped")),
        );
        assert!(render(&app, size).contains("Stopped"));
    }

    #[test]
    fn isolated_browser_start_confirms_a_valid_url_once_and_reconciles() {
        use super::isolated_browser_start_payload;

        let mut app = app();
        let size = (46, 20);
        let session = "ses_palette_keyboard";
        let fixture = |state, reason: Option<&str>| {
            let mut data = json!({"mode": "isolated", "state": state});
            if let Some(reason) = reason {
                data["reason"] = json!(reason);
            }
            json!({"data": data})
        };
        let read = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
        settle(
            &mut app,
            browser_read_result(read, fixture("unavailable", Some("Selected-TAB conflict"))),
        );
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
        assert!(!render(&app, size).contains("s start"));

        let read = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        settle(
            &mut app,
            browser_read_result(read, fixture("stopped", None)),
        );
        assert!(render(&app, size).contains("s start"));
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
        assert!(render(&app, size).contains("Start isolated browser"));
        assert!(render(&app, size).contains("temporary Chrome"));
        assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
        assert!(matches!(app.modal, Modal::None));

        let read = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        settle(
            &mut app,
            browser_read_result(read, fixture("unavailable", None)),
        );
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
        let paste = |app: &mut App, text: &str| {
            assert!(matches!(key(app, Key::Ctrl('u'), size), Next::None));
            assert!(matches!(
                key(app, Key::Paste(text.to_owned()), size),
                Next::None
            ));
        };
        for bad in ["file:///tmp/target", "https://user:pass@example.test/path"] {
            paste(&mut app, bad);
            assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
            assert!(render(&app, size).contains("embedded credentials"));
        }
        let text = "http://127.0.0.1:8080/test";
        paste(&mut app, &format!("  {text}  "));
        let Next::Requests(requests) = key(&mut app, Key::Enter, size) else {
            panic!("expected one Start");
        };
        let [Request::IsolatedBrowserStart(origin, target)] = requests.as_slice() else {
            panic!("expected only Start");
        };
        let origin = origin.clone();
        assert_eq!(origin.session, session);
        assert_eq!(origin.location, app.location);
        assert_eq!(target, text);
        assert_eq!(
            isolated_browser_start_payload(session, target),
            json!({"params": {"sessionID": session}, "payload": {"url": text}})
        );
        assert!(render(&app, size).contains("Starting isolated browser"));
        assert!(render(&app, size).contains("x stop"));
        for stroke in [Key::Enter, Key::Char('s'), Key::Char('r')] {
            assert!(matches!(key(&mut app, stroke, size), Next::None));
        }
        let lost = || Response::IsolatedBrowserStart(origin.clone(), Err("lost reply".into()));
        assert!(matches!(
            settle(&mut app, lost()),
            Some(Request::IsolatedBrowser(actual)) if actual == origin
        ));
        assert!(settle(&mut app, lost()).is_none());
        assert!(render(&app, size).contains("Start result was uncertain"));
        settle(
            &mut app,
            browser_read_result(origin, fixture("starting", None)),
        );
        assert!(render(&app, size).contains("x stop"));

        let read = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        settle(
            &mut app,
            browser_read_result(read, fixture("stopped", None)),
        );
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
        paste(&mut app, text);
        let Next::Requests(mut requests) = key(&mut app, Key::Enter, size) else {
            panic!("expected Start");
        };
        let Request::IsolatedBrowserStart(origin, _) = requests.remove(0) else {
            panic!("expected Start");
        };
        assert!(matches!(
            settle(&mut app, Response::IsolatedBrowserStart(origin.clone(), Ok(()))),
            Some(Request::IsolatedBrowser(actual)) if actual == origin
        ));
        app.location.directory.push_str("/new");
        assert!(
            settle(
                &mut app,
                browser_read_result(origin, fixture("ready", None)),
            )
            .is_none()
        );
        assert!(render(&app, size).contains("Status unknown"));
    }

    #[test]
    fn isolated_browser_start_prompt_accepts_its_configured_leader_submit() {
        let mut app = app();
        let size = (56, 20);
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "dialog.prompt.submit": "<leader>s"
        }})));
        let read = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        settle(
            &mut app,
            browser_read_result(
                read,
                json!({"data": {"mode": "isolated", "state": "stopped"}}),
            ),
        );
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
        assert!(render(&app, size).contains("⌃x s confirm"));
        let url = "https://example.test";
        assert!(matches!(
            key(&mut app, Key::Paste(url.into()), size),
            Next::None
        ));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        for stroke in [Key::Ctrl('x'), Key::Char('p'), Key::Ctrl('x')] {
            assert!(matches!(key(&mut app, stroke, size), Next::None));
        }
        let Next::Requests(requests) = key(&mut app, Key::Char('s'), size) else {
            panic!("expected one Start from the scoped leader chord");
        };
        assert!(
            matches!(requests.as_slice(), [Request::IsolatedBrowserStart(_, target)] if target == url)
        );
        assert!(matches!(key(&mut app, Key::Ctrl('x'), size), Next::None));
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
    }

    #[test]
    fn isolated_browser_cancel_waits_for_delayed_registration() {
        use super::isolated_browser_cancel_result;

        let mut app = app();
        let size = (50, 20);
        let read = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        let stopped = json!({"data": {"mode": "isolated", "state": "stopped"}});
        settle(&mut app, browser_read_result(read, stopped.clone()));
        assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
        assert!(matches!(
            key(&mut app, Key::Paste("https://example.test".into()), size),
            Next::None
        ));
        let Next::Requests(start) = key(&mut app, Key::Enter, size) else {
            panic!("expected Start");
        };
        let [Request::IsolatedBrowserStart(origin, _)] = start.as_slice() else {
            panic!("expected only Start");
        };
        let Next::Requests(check) = key(&mut app, Key::Char('x'), size) else {
            panic!("expected status check");
        };
        assert!(matches!(
            check.as_slice(),
            [Request::IsolatedBrowserCancelCheck(actual, false)] if actual == origin
        ));
        assert!(matches!(key(&mut app, Key::Char('x'), size), Next::None));
        assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
        assert!(matches!(app.modal, Modal::None));

        let observed = |body| {
            isolated_browser_cancel_result(
                origin.clone(),
                decode_isolated_browser_status(wire::encode(body)),
            )
        };
        assert!(matches!(
            settle(&mut app, observed(stopped.clone())),
            Some(Request::IsolatedBrowserCancelCheck(actual, true)) if actual == *origin
        ));
        assert!(matches!(
            open(&mut app, Command::IsolatedBrowser),
            Next::None
        ));
        assert!(render(&app, size).contains("Waiting to stop browser startup"));
        assert!(
            settle(
                &mut app,
                Response::IsolatedBrowserStart(origin.clone(), Ok(()))
            )
            .is_none()
        );
        assert!(matches!(
            settle(&mut app, isolated_browser_cancel_result(origin.clone(), Err("status timeout".into()))),
            Some(Request::IsolatedBrowserCancelCheck(actual, true)) if actual == *origin
        ));
        let registered = || {
            observed(json!({
                "data": { "mode": "isolated", "state": "starting", "instanceID": "ibrowser_fixture" }
            }))
        };
        assert!(matches!(
            settle(&mut app, registered()),
            Some(Request::IsolatedBrowserStop(actual)) if actual == *origin
        ));
        assert!(settle(&mut app, registered()).is_none());
        assert!(matches!(
            settle(&mut app, Response::IsolatedBrowserStop(origin.clone(), Ok(()))),
            Some(Request::IsolatedBrowser(actual)) if actual == *origin
        ));
        settle(&mut app, browser_read_result(origin.clone(), stopped));
        assert!(render(&app, size).contains("Stopped"));
    }

    #[test]
    fn isolated_browser_dismissal_does_not_stop_implicitly_or_across_scopes() {
        use super::isolated_browser_cancel_result;

        let size = (50, 20);
        for (explicit_stop, change_session, change_location) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
            (true, false, false),
        ] {
            let mut app = app();
            let initial = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
            settle(
                &mut app,
                browser_read_result(
                    initial,
                    json!({
                        "data": {"mode":"isolated","state":"stopped"}
                    }),
                ),
            );
            assert!(matches!(key(&mut app, Key::Char('s'), size), Next::None));
            assert!(matches!(
                key(&mut app, Key::Paste("https://example.test".into()), size),
                Next::None
            ));
            let Next::Requests(start) = key(&mut app, Key::Enter, size) else {
                panic!("expected Start");
            };
            let [Request::IsolatedBrowserStart(origin, _)] = start.as_slice() else {
                panic!("expected only Start");
            };
            if explicit_stop {
                assert!(matches!(
                    key(&mut app, Key::Char('x'), size),
                    Next::Requests(_)
                ));
            }
            assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
            assert!(matches!(app.modal, Modal::None));
            if change_session {
                app.id = Some("ses_foreign".into());
            }
            if change_location {
                app.location.workspace_id = Some("ws_foreign".into());
            }
            let registration = || {
                isolated_browser_cancel_result(
                    origin.clone(),
                    decode_isolated_browser_status(wire::encode(
                        json!({"data":{"mode":"isolated","state":"starting","instanceID":"ibrowser_fixture"}}),
                    )),
                )
            };
            let stop = settle(&mut app, registration());
            if explicit_stop && !change_session && !change_location {
                assert!(
                    matches!(stop, Some(Request::IsolatedBrowserStop(actual)) if actual == *origin)
                );
            } else {
                assert!(stop.is_none());
            }
            assert!(settle(&mut app, registration()).is_none());
        }
    }

    #[test]
    fn isolated_browser_guidance_explains_state_and_keeps_narrow_controls_visible() {
        let mut app = app();
        let size = (42, 22);
        let first = isolated_browser_request(open(&mut app, Command::IsolatedBrowser));
        let cases = [
            (
                json!({"mode": "isolated", "state": "ready"}),
                "stale or unreported",
                "p pause",
            ),
            (
                json!({"mode": "isolated", "state": "paused"}),
                "page scripts may continue",
                "p pause",
            ),
            (
                json!({"mode": "isolated", "state": "unavailable", "reason": "selected-tab conflict"}),
                "Stop before switching",
                "s start",
            ),
        ];
        let mut origin = first;
        for (data, guidance, disabled) in cases {
            let is_paused = data["state"] == "paused";
            settle(&mut app, browser_read_result(origin, json!({"data": data})));
            let Modal::Service(dialog) = &app.modal else {
                panic!("isolated browser panel closed");
            };
            let panel = panel(&app, dialog, size);
            let screen = panel
                .lines
                .iter()
                .flat_map(|line| line.text.split_whitespace())
                .collect::<Vec<_>>()
                .join(" ");
            assert!(screen.contains(guidance), "{screen}");
            assert!(screen.contains("Temporary disposable Chrome"));
            assert!(screen.contains("Closing this dialog does not stop it"));
            assert!(screen.contains("selected-extension pairing"));
            assert!(screen.contains("x stop"));
            assert!(screen.contains("r refresh"));
            assert!(screen.contains("esc close"));
            assert!(!screen.contains(disabled));
            assert_eq!(screen.contains("p resume"), is_paused);
            origin = isolated_browser_request(key(&mut app, Key::Char('r'), size));
        }
    }

    fn keys(app: &mut App, keys: &[Key], size: (usize, usize)) {
        for key in keys {
            app.press(key.clone(), size);
        }
    }

    fn render(app: &App, size: (usize, usize)) -> String {
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
        let mut frame = view::session_frame(app, size, "local", None, &hints, 0);
        crate::actions::overlay(app, &mut frame, size);
        if let Modal::Service(dialog) = &app.modal {
            dialog::overlay(&mut frame, panel(app, dialog, size));
        }
        encode(&frame, (0, 0, size.0, size.1))
    }

    fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
        let name = format!("services-{name}-{}x{}", size.0, size.1);
        compare(
            &name,
            &fixture(&format!("{name}.panel")),
            &render(app, size),
        )
    }

    fn open_in(mut app: App, command: Command, size: (usize, usize)) -> App {
        let name = crate::palette::slash_entries(&app)
            .into_iter()
            .find(|(entry, ..)| *entry == command)
            .map(|(_, _, names)| names[0])
            .unwrap();
        for ch in format!("/{name}").chars() {
            app.press(Key::Char(ch), size);
        }
        app.press(Key::Enter, size);
        if let Modal::Service(dialog) = &mut app.modal {
            match dialog.as_mut() {
                Dialog::Settings { values, .. } => *values = json!({}),
                Dialog::Debug { date, .. } => *date = "2026-01-02T03:04:05.678Z".into(),
                _ => {}
            }
        }
        app
    }

    fn opened(command: Command, size: (usize, usize)) -> App {
        open_in(app(), command, size)
    }

    fn dots(status: Value) -> Response {
        Response::Dots(None, None, Ok(status))
    }

    fn unready() -> Value {
        json!({"access": {"enabled": false, "revision": 0}, "configuration": {"ready": false}, "connection": {"state": "unavailable"}})
    }

    fn ready() -> Value {
        json!({"access": {"enabled": true, "revision": 2}, "configuration": {"ready": true, "profile": "work"}, "connection": {"state": "connected", "hostname": "devbox"}, "computer": {"state": "detached", "name": "devbox", "readiness": "connected", "usableForTasks": false}})
    }

    fn integrations() -> Response {
        Response::Connect(crate::connect::Response::Loaded(Ok((
            vec![
                json!({"id": "openai", "name": "OpenAI", "methods": [{"type": "oauth", "id": "chatgpt", "label": "ChatGPT Plus/Pro"}, {"type": "key"}], "connections": []}),
                json!({"id": "anthropic", "name": "Anthropic", "methods": [{"type": "key"}], "connections": [{"type": "credential", "id": "cred_1", "label": "default", "active": true, "kind": "key", "status": "connected"}]}),
                json!({"id": "openrouter", "name": "OpenRouter", "methods": [{"type": "key"}], "connections": []}),
            ],
            vec!["openai".into(), "anthropic".into(), "openrouter".into()],
        ))))
    }

    fn connect(keys: &[Key]) -> App {
        let mut app = opened(Command::Connect, SIZE);
        settle(&mut app, integrations());
        self::keys(&mut app, keys, SIZE);
        app
    }

    #[test]
    fn centered_service_dialogs_keep_their_visible_states() {
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            assert!(render(&opened(Command::Status, size), size).contains("Status"));
            assert!(render(&opened(Command::Settings, size), size).contains("Settings"));
            let mut app = opened(Command::Dots, size);
            settle(&mut app, dots(unready()));
            assert!(render(&app, size).contains("Configuration: Not ready"));
            let mut app = opened(Command::Connect, size);
            settle(&mut app, integrations());
            assert!(render(&app, size).contains("Connect a service"));
        }
        let mut app = opened(Command::Status, SIZE);
        keys(&mut app, &[Key::Down, Key::Down], SIZE);
        assert!(render(&app, SIZE).contains("YCoding local"));
        let mut attention = app_with_mcp();
        attention = open_in(attention, Command::Status, SIZE);
        assert!(render(&attention, SIZE).contains("Status"));
        failures.extend(check("debug", &opened(Command::Debug, SIZE), SIZE));
        let mut app = opened(Command::Settings, SIZE);
        keys(&mut app, &[Key::Down, Key::Down, Key::Down], SIZE);
        assert!(render(&app, SIZE).contains("Theme"));
        let mut app = opened(Command::Settings, SIZE);
        keys(
            &mut app,
            &"scroll".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        assert!(render(&app, SIZE).contains("Scroll speed"));
        let mut app = opened(Command::Dots, SIZE);
        settle(&mut app, dots(ready()));
        assert!(render(&app, SIZE).contains("Profile: work"));
        keys(&mut app, &[Key::Down, Key::Enter], SIZE);
        assert!(render(&app, SIZE).contains("Use this computer"));
        assert!(render(&connect(&[Key::Enter]), SIZE).contains("ChatGPT Plus/Pro"));
        assert!(
            render(&connect(&[Key::Down, Key::Enter]), SIZE).contains("Replace key for default")
        );
        assert!(
            render(&connect(&[Key::Down, Key::Down, Key::Enter]), SIZE)
                .contains("Name this OpenRouter profile")
        );
        let mut sequence = vec![Key::Down, Key::Down, Key::Enter, Key::Enter];
        sequence.extend("sk-abc".chars().map(Key::Char));
        assert!(render(&connect(&sequence), SIZE).contains("Connect OpenRouter"));
        let mut app = opened(Command::Pair, SIZE);
        assert!(render(&app, SIZE).contains("Loading server information…"));
        settle(&mut app, Response::Server(Err("UnexpectedStatus".into())));
        assert!(render(&app, SIZE).contains("Could not load server information"));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn paired(size: (usize, usize)) -> App {
        let mut app = opened(Command::Pair, size);
        settle(
            &mut app,
            Response::Server(Ok(
                json!({"urls": ["http://192.168.1.20:4096", "http://127.0.0.1:4096"]}),
            )),
        );
        app
    }

    fn locate(app: &App, text: &str, size: (usize, usize)) -> Key {
        render(app, size)
            .lines()
            .filter_map(|line| line.strip_prefix('|'))
            .enumerate()
            .find_map(|(row, line)| {
                line.find(text).map(|at| Key::Click {
                    col: line[..at].chars().count(),
                    row,
                })
            })
            .unwrap()
    }

    #[test]
    fn centered_pair_keeps_qr_scroll_and_password_hit_target() {
        for size in [(110, 50), (80, 24), (80, 60)] {
            let app = paired(size);
            let screen = render(&app, size);
            assert!(screen.contains("192.168.1.20"));
            assert!(screen.contains("************"));
        }
        let mut app = paired((80, 24));
        keys(&mut app, &vec![Key::Down; 5], (80, 24));
        assert!(render(&app, (80, 24)).contains("Password"));
        keys(&mut app, &vec![Key::Down; 30], (80, 24));
        app.press(Key::Click { col: 4, row: 10 }, (80, 24));
        assert!(render(&app, (80, 24)).contains("▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀"));
        let mut app = paired(SIZE);
        let click = locate(&app, "************", SIZE);
        app.press(click, SIZE);
        assert!(!render(&app, SIZE).contains("************"));
    }

    #[test]
    fn pair_password_reveals_on_click_and_esc_closes() {
        let mut app = paired(SIZE);
        app.services.info.password = "hunter2".into();
        let click = locate(&app, "************", SIZE);
        app.press(click.clone(), SIZE);
        assert!(render(&app, SIZE).contains("hunter2"));
        app.press(click, SIZE);
        assert!(!render(&app, SIZE).contains("hunter2"));
        app.press(Key::Click { col: 20, row: 2 }, SIZE);
        assert!(matches!(app.modal, Modal::Service(_)));
        let close = locate(&app, "esc", SIZE);
        app.press(close, SIZE);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn pair_qr_matrix_matches_uqr() {
        for line in crate::testing::fixture("pair-qr-uqr.tsv").lines() {
            let cells = line.split('\t').collect::<Vec<_>>();
            let input = serde_json::from_str::<String>(cells[0]).unwrap();
            let code = encode_qr(&input).unwrap();
            let size = code.size() + 2;
            let matrix = (0..size)
                .map(|y| {
                    (0..size)
                        .map(|x| {
                            if code.get_module(x - 1, y - 1) {
                                '1'
                            } else {
                                '0'
                            }
                        })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("/");
            assert_eq!(
                (
                    code.version().value().to_string(),
                    code.mask().value().to_string(),
                    matrix
                ),
                (cells[1].into(), cells[2].into(), cells[3].to_owned()),
                "{input}"
            );
        }
    }

    fn app_with_mcp() -> App {
        let mut app = app();
        app.mcp = vec![
            json!({"name": "browser", "status": {"status": "connected"}}),
            json!({"name": "linear", "status": {"status": "failed", "error": "spawn npx ENOENT"}}),
            json!({"name": "github", "status": {"status": "needs_auth"}}),
        ];
        app
    }

    #[test]
    fn keep_awake_toggles_and_reports_like_the_bun_oracle() {
        let mut failures = Vec::new();
        let mut app = app();
        assert_eq!(
            crate::palette::slash(&app, "keep-awake"),
            Some(Command::KeepAwake)
        );
        let Next::Requests(requests) = open(&mut app, Command::KeepAwake) else {
            panic!("keep-awake did not request a change");
        };
        assert!(matches!(requests[..], [Request::KeepAwakeSet(true)]));
        settle(
            &mut app,
            Response::KeepAwake(
                Some(true),
                Ok(
                    json!({"state": "on", "manual": true, "lid": "off", "display": "off", "activity": "on", "system": "off"}),
                ),
            ),
        );
        failures.extend(check("keep-awake-on", &app, SIZE));
        assert_eq!(palette_status(&app), "● on · idle + lid off");
        let mut app = self::app();
        app.services.keep_awake =
            Some(json!({"state": "unsupported", "message": "Not supported on Linux."}));
        assert!(matches!(open(&mut app, Command::KeepAwake), Next::None));
        failures.extend(check("keep-awake-unsupported", &app, SIZE));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn dots_toggle_waits_for_readiness_and_sends_the_revision() {
        let mut app = opened(Command::Dots, SIZE);
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        settle(&mut app, dots(ready()));
        assert!(matches!(
            &key(&mut app, Key::Enter, SIZE),
            Next::Requests(requests) if matches!(requests[..], [Request::DotsSet(false, 2)])
        ));
        assert!(matches!(key(&mut app, Key::Char('r'), SIZE), Next::None));
        settle(
            &mut app,
            Response::Dots(None, Some(Err("Revision conflict".into())), Ok(ready())),
        );
        assert_eq!(
            app.actions
                .toast
                .as_ref()
                .map(|toast| toast.message.as_str()),
            Some("Revision conflict")
        );
        assert!(matches!(
            &key(&mut app, Key::Char('r'), SIZE),
            Next::Requests(requests) if matches!(requests[..], [Request::DotsGet])
        ));
        key(&mut app, Key::Escape, SIZE);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn settings_cycle_values_and_status_opens_mcp() {
        let mut app = opened(Command::Settings, SIZE);
        keys(&mut app, &[Key::Down, Key::Right], SIZE);
        let Modal::Service(dialog) = &app.modal else {
            panic!("settings closed");
        };
        let Dialog::Settings { values, .. } = dialog.as_ref() else {
            panic!("settings replaced");
        };
        assert_eq!(values["theme"]["mode"], "dark");
        let mut app = opened(Command::Status, SIZE);
        keys(&mut app, &vec![Key::Down; 5], SIZE);
        app.press(Key::Enter, SIZE);
        assert!(matches!(app.modal, Modal::Mcp(_)));
    }

    #[test]
    fn antigravity_ready_returns_to_the_origin_and_preserves_discovery() {
        for from_models in [false, true] {
            let mut app = crate::browse::sample();
            if from_models {
                app.return_to_models();
                app.press(Key::Ctrl('a'), SIZE);
            } else {
                app = opened(Command::Connect, SIZE);
            }
            settle(&mut app, integrations());
            keys(
                &mut app,
                &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
                SIZE,
            );
            key(&mut app, Key::Enter, SIZE);
            let Next::Requests(requests) = key(&mut app, Key::Enter, SIZE) else {
                panic!("expected lookup")
            };
            let [Request::Connect(crate::connect::Request::Antigravity(ticket))] = &requests[..]
            else {
                panic!("expected catalog")
            };
            settle(
                &mut app,
                Response::Connect(crate::connect::Response::Antigravity(
                    ticket.clone(),
                    crate::connect::catalog::decode(
                        json!({"status":"ready","models":[{"slug":"fixture","label":"Fixture","id":"fixture","name":"Fixture"}]}),
                    )
                    .unwrap(),
                )),
            );
            assert!(!app.services.antigravity_models.is_empty());
            if from_models {
                assert!(matches!(app.modal, Modal::Models { .. }));
                let panel = crate::model::panel(&app, SIZE).unwrap();
                assert!(panel.lines.iter().any(|line| line.text.contains("Fixture")));
            } else {
                assert!(matches!(app.modal, Modal::None));
            }
        }
    }

    #[test]
    fn antigravity_subscription_catalog_settles_without_a_profile() {
        for size in [(40, 24), SIZE] {
            let mut app = opened(Command::Connect, size);
            settle(&mut app, integrations());
            assert!(render(&app, size).contains("Antigravity"));
            let Response::Connect(crate::connect::Response::Loaded(Ok((
                mut integrations,
                mut ids,
            )))) = integrations()
            else {
                panic!("expected loaded integration fixture");
            };
            integrations.push(json!({
                "id": "antigravity", "name": "Antigravity", "methods": [{"type": "key"}],
                "connections": [{"type": "credential", "label": "legacy-personal"}]
            }));
            ids.push("antigravity".into());
            settle(
                &mut app,
                Response::Connect(crate::connect::Response::Loaded(Ok((integrations, ids)))),
            );
            keys(
                &mut app,
                &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
                size,
            );
            let frame = render(&app, size);
            assert!(frame.contains("Antigravity"), "{frame}");
            assert!(!frame.contains("legacy-personal"));
            assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
            let frame = render(&app, size);
            assert!(frame.contains("Subscription (Headless CLI)"), "{frame}");
            assert!(frame.contains("API key (Google AI API key)"), "{frame}");
            let Next::Requests(requests) = key(&mut app, Key::Enter, size) else {
                panic!("expected local catalog lookup");
            };
            let [Request::Connect(crate::connect::Request::Antigravity(ticket))] = &requests[..]
            else {
                panic!("expected only local catalog lookup");
            };
            let frame = render(&app, size);
            for text in ["Antigravity account", "Loading local models", "esc"] {
                assert!(frame.contains(text), "missing {text}: {frame}");
            }
            assert!(!frame.contains("Add profile") && !frame.contains("API key"));
            use crate::connect::{
                Response::Antigravity,
                catalog::{Result, decode},
            };
            settle(
                &mut app,
                Response::Connect(Antigravity(ticket.clone(), Result::Missing)),
            );
            let frame = render(&app, size);
            let (hint, install) = if cfg!(any(target_os = "macos", target_os = "linux")) {
                (
                    "copy install command",
                    "curl -fsSL https://antigravity.google/cli/install.sh | bash",
                )
            } else {
                (
                    "copy installation guide",
                    "https://antigravity.google/docs/cli/getting-started",
                )
            };
            assert!(
                frame.contains("agy was not found") && frame.contains(hint),
                "{frame}"
            );
            assert!(
                matches!(key(&mut app, Key::Char('c'), size), Next::Copy(value) if value == install)
            );
            assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
            assert!(render(&app, size).contains("Subscription (Headless CLI)"));
            let Next::Requests(requests) = key(&mut app, Key::Enter, size) else {
                panic!("expected reload")
            };
            let [Request::Connect(crate::connect::Request::Antigravity(current))] = &requests[..]
            else {
                panic!("expected catalog reload")
            };
            assert!(app.services.antigravity_models.is_empty());
            settle(
                &mut app,
                Response::Connect(Antigravity(
                    ticket.clone(),
                    decode(json!({"status":"ready","models":[{"slug":"stale-low","label":"Stale (Low)","id":"stale","name":"Stale","variant":"low"}]})).unwrap(),
                )),
            );
            assert!(render(&app, size).contains("Loading local models"));
            assert!(app.services.antigravity_models.is_empty());
            settle(
                &mut app,
                Response::Connect(Antigravity(current.clone(), Result::Missing)),
            );
            assert!(render(&app, size).contains("agy was not found"));
            assert!(app.services.antigravity_models.is_empty());
            assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
            assert!(render(&app, size).contains("Subscription (Headless CLI)"));
            for (wire, visible) in [
                (
                    json!({"status": "unavailable", "reason": "home_directory"}),
                    "terminal home",
                ),
                (
                    json!({"status": "unavailable", "reason": "timeout"}),
                    "timed out",
                ),
                (
                    json!({"status": "unavailable", "reason": "output_limit"}),
                    "much output",
                ),
                (
                    json!({"status": "unavailable", "reason": "invalid_listing"}),
                    "unrecognized",
                ),
                (
                    json!({"status": "unavailable", "reason": "process_error"}),
                    "could not start",
                ),
                (
                    json!({"status": "unavailable", "reason": "cli_failure"}),
                    "agy models exited",
                ),
                (
                    json!({"status": "unavailable", "reason": "authentication_required"}),
                    "Sign in with agy",
                ),
                (
                    json!({"status": "unavailable", "reason": "fixture-sensitive-diagnostic"}),
                    "usable model list",
                ),
                (json!({"status": "unavailable"}), "usable model list"),
                (
                    json!({"status": "ready", "models": []}),
                    "No models reported by agy",
                ),
            ] {
                let Next::Requests(requests) = key(&mut app, Key::Enter, size) else {
                    panic!("expected another local lookup");
                };
                let [Request::Connect(crate::connect::Request::Antigravity(current))] =
                    &requests[..]
                else {
                    panic!("expected catalog lookup");
                };
                settle(
                    &mut app,
                    Response::Connect(Antigravity(current.clone(), decode(wire).unwrap())),
                );
                let frame = render(&app, size);
                let visible_text = frame
                    .lines()
                    .filter_map(|line| line.strip_prefix('|'))
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" ");
                assert!(
                    visible_text.contains(visible) && frame.contains("retry"),
                    "{frame}"
                );
                assert!(!frame.contains("fixture-sensitive-diagnostic"));
                assert!(!frame.contains("Loading local models"));
                if visible == "Sign in with agy" {
                    assert!(frame.contains("agy acp --login"));
                    assert!(matches!(
                        key(&mut app, Key::Enter, size),
                        Next::AntigravityLogin
                    ));
                    assert!(
                        matches!(key(&mut app, Key::Char('c'), size), Next::Copy(command) if command == "agy acp --login")
                    );
                }
                assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
            }
        }
    }

    #[test]
    fn antigravity_connection_survives_reopening_the_service_picker() {
        let mut app = opened(Command::Connect, SIZE);
        settle(&mut app, integrations());
        keys(
            &mut app,
            &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        key(&mut app, Key::Enter, SIZE);
        let Next::Requests(requests) = key(&mut app, Key::Enter, SIZE) else {
            panic!("missing CLI check")
        };
        let [Request::Connect(crate::connect::Request::Antigravity(ticket))] = &requests[..] else {
            panic!("missing CLI request")
        };
        settle(&mut app, Response::Connect(crate::connect::Response::Antigravity(ticket.clone(), crate::connect::catalog::decode(json!({"status":"ready","models":[{"slug":"fixture-low","label":"Fixture (Low)","id":"fixture","name":"Fixture","variant":"low"},{"slug":"fixture-high","label":"Fixture (High)","id":"fixture","name":"Fixture","variant":"high"}]})).unwrap())));
        assert!(matches!(app.modal, Modal::None));
        crate::services::open(&mut app, Command::Connect);
        settle(&mut app, integrations());
        let reopened = render(&app, SIZE);
        assert!(
            reopened.contains("Linked · agy") && reopened.contains("✓"),
            "{reopened}"
        );
        app.modal = Modal::Models {
            selected: 0,
            filter: crate::terminal::Editor::default(),
            stage: crate::model::Stage::List,
        };
        let panel = crate::model::panel(&app, SIZE).unwrap();
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("All Models") && text.contains("Fixture"),
            "{text}"
        );
        for ch in "fixture".chars() {
            app.press(Key::Char(ch), SIZE);
        }
        let panel = crate::model::panel(&app, SIZE).unwrap();
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Fixture") && text.contains("Antigravity"),
            "{text}"
        );
        app.press(Key::Enter, SIZE);
        let panel = crate::model::panel(&app, SIZE).unwrap();
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("low") && text.contains("high"), "{text}");
        app.press(Key::Enter, SIZE);
        assert_eq!(
            app.preferred_models[&app.id],
            json!({"providerID":"antigravity","id":"fixture","variant":"low"})
        );
    }

    #[test]
    fn antigravity_current_failed_recheck_invalidates_previous_discovery() {
        use crate::connect::{Response::Antigravity, catalog::decode};
        for (failed, message) in [
            (
                json!({"status":"unavailable","reason":"authentication_required"}),
                "Sign in with agy",
            ),
            (json!({"status":"ready","models":[]}), "No models reported"),
            (
                json!({"status":"unavailable","reason":"invalid_listing"}),
                "unrecognized model list",
            ),
            (json!({"status":"missing"}), "agy was not found"),
        ] {
            let mut app = opened(Command::Connect, SIZE);
            settle(&mut app, integrations());
            keys(
                &mut app,
                &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
                SIZE,
            );
            key(&mut app, Key::Enter, SIZE);
            let Next::Requests(requests) = key(&mut app, Key::Enter, SIZE) else {
                panic!("missing lookup")
            };
            let [Request::Connect(crate::connect::Request::Antigravity(first))] = &requests[..]
            else {
                panic!("missing request")
            };
            settle(
                &mut app,
                Response::Connect(Antigravity(
                    first.clone(),
                    decode(
                        json!({"status":"ready","models":[{"slug":"fixture","label":"Fixture","id":"fixture","name":"Fixture"}]}),
                    )
                    .unwrap(),
                )),
            );
            crate::services::open(&mut app, Command::Connect);
            settle(&mut app, integrations());
            keys(
                &mut app,
                &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
                SIZE,
            );
            key(&mut app, Key::Enter, SIZE);
            let Next::Requests(requests) = key(&mut app, Key::Enter, SIZE) else {
                panic!("missing retry")
            };
            let [Request::Connect(crate::connect::Request::Antigravity(retry))] = &requests[..]
            else {
                panic!("missing retry request")
            };
            settle(
                &mut app,
                Response::Connect(Antigravity(first.clone(), decode(failed.clone()).unwrap())),
            );
            assert!(render(&app, SIZE).contains("Loading local models"));
            assert!(!app.services.antigravity_models.is_empty());
            settle(
                &mut app,
                Response::Connect(Antigravity(retry.clone(), decode(failed.clone()).unwrap())),
            );
            assert!(app.services.antigravity_models.is_empty());
            assert!(render(&app, SIZE).contains(message));
            key(&mut app, Key::Enter, SIZE);
            key(&mut app, Key::Escape, SIZE);
            assert!(!render(&app, SIZE).contains("Linked · agy"));
        }
    }

    #[test]
    fn antigravity_variantless_selection_requests_and_records_capacity_observation() {
        let selected = json!({"providerID": "antigravity", "id": "gemini-pro-orchestrator-neon"});
        let mut app = opened(Command::Connect, SIZE);
        app.preferred_models
            .insert(app.id.clone(), selected.clone());
        settle(&mut app, integrations());
        keys(
            &mut app,
            &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        key(&mut app, Key::Enter, SIZE);
        let Next::Requests(requests) = key(&mut app, Key::Enter, SIZE) else {
            panic!("expected selected catalog lookup");
        };
        let [Request::Connect(crate::connect::Request::AntigravitySelected(ticket, requested))] =
            &requests[..]
        else {
            panic!("expected AntigravitySelected for variant-less model: {requests:?}");
        };
        assert_eq!(requested, &selected);
        settle(
            &mut app,
            Response::Connect(crate::connect::Response::Antigravity(
                ticket.clone(),
                crate::connect::catalog::decode(json!({
                    "status": "ready",
                    "models": [{
                        "slug": "gemini-pro-orchestrator-neon",
                        "label": "Gemini Pro Orchestrator Neon",
                        "id": "gemini-pro-orchestrator-neon",
                        "name": "Gemini Pro Orchestrator Neon"
                    }],
                    "observation": {
                        "selection": selected,
                        "capacity": 1048576
                    }
                }))
                .unwrap(),
            )),
        );
        assert_eq!(
            app.services.antigravity_observation,
            Some((
                app.id.clone(),
                app.backend_epoch().to_owned(),
                selected,
                1048576
            ))
        );

        let mut profiled = opened(Command::Connect, SIZE);
        profiled.preferred_models.insert(
            profiled.id.clone(),
            json!({"providerID": "antigravity", "id": "gemini-pro-orchestrator-neon", "profile": "work"}),
        );
        settle(&mut profiled, integrations());
        keys(
            &mut profiled,
            &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        key(&mut profiled, Key::Enter, SIZE);
        let Next::Requests(requests) = key(&mut profiled, Key::Enter, SIZE) else {
            panic!("expected catalog lookup");
        };
        assert!(matches!(
            &requests[..],
            [Request::Connect(crate::connect::Request::Antigravity(_))]
        ));
    }

    #[test]
    fn antigravity_api_key_uses_named_google_profiles() {
        let mut app = opened(Command::Connect, SIZE);
        let Response::Connect(crate::connect::Response::Loaded(Ok((mut entries, mut ids)))) =
            integrations()
        else {
            panic!("expected integrations");
        };
        entries.push(json!({"id": "google", "name": "Google", "methods": [{"type": "key"}],
            "connections": [{"type": "credential", "id": "cred_google", "label": "Existing", "active": true, "kind": "key", "status": "connected"}]}));
        ids.push("google".into());
        settle(
            &mut app,
            Response::Connect(crate::connect::Response::Loaded(Ok((entries, ids)))),
        );
        keys(
            &mut app,
            &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        assert!(matches!(key(&mut app, Key::Down, SIZE), Next::None));
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        let frame = render(&app, SIZE);
        assert!(
            frame.contains("Default profile") && frame.contains("Existing"),
            "{frame}"
        );
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        keys(
            &mut app,
            &"Second".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        keys(
            &mut app,
            &"fixture".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        let frame = render(&app, SIZE);
        assert!(!frame.contains("fixture"), "{frame}");
        let Next::Requests(requests) = key(&mut app, Key::Enter, SIZE) else {
            panic!("expected Google API key submission");
        };
        assert!(matches!(requests.as_slice(),
            [Request::Connect(crate::connect::Request::Key { integration, label: Some(label), credential: None, .. })]
            if integration == "google" && label == "Second"));
    }

    #[test]
    fn connect_key_submits_the_profile_and_reports_failures() {
        let mut app = connect(&[Key::Down, Key::Down, Key::Enter, Key::Enter]);
        keys(
            &mut app,
            &"sk-abc".chars().map(Key::Char).collect::<Vec<_>>(),
            SIZE,
        );
        let Next::Requests(requests) = key(&mut app, Key::Enter, SIZE) else {
            panic!("no connect request");
        };
        assert!(matches!(
            &requests[..],
            [Request::Connect(crate::connect::Request::Key { integration, key, label: Some(label), credential: None, .. })]
                if integration == "openrouter" && key == "sk-abc" && label == "default"
        ));
        settle(
            &mut app,
            Response::Connect(crate::connect::Response::Key(
                "openrouter".into(),
                "OpenRouter".into(),
                None,
                Err("Invalid key".into()),
            )),
        );
        assert!(matches!(app.modal, Modal::Service(_)));
        settle(
            &mut app,
            Response::Connect(crate::connect::Response::Key(
                "openrouter".into(),
                "OpenRouter".into(),
                None,
                Ok(()),
            )),
        );
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(
            app.actions
                .toast
                .as_ref()
                .map(|toast| toast.message.as_str()),
            Some("Connected OpenRouter")
        );
    }

    #[test]
    fn service_palette_rows_and_slash_names_follow_the_bun_catalog() {
        let bun = fixture("palette-catalog-session.tsv")
            .lines()
            .map(|line| {
                let cells = line.split('\t').collect::<Vec<_>>();
                (
                    cells[0].to_owned(),
                    cells[1].to_owned(),
                    cells[2].to_owned(),
                    cells[3].to_owned(),
                    cells[4].to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let app = app();
        let (options, promoted, _) = crate::palette::options(&app, 110);
        assert!(
            promoted
                .iter()
                .any(|&index| options[index].title == "Open settings")
        );
        let view = dialog::View::new(&options, "", &[]);
        let titles = [
            "Connect integration",
            "Open settings",
            "View status",
            "Pair device",
            "View debug info",
            "Open documentation",
            "Dots connection",
            "Keep machine awake",
        ];
        let rows = view
            .order
            .iter()
            .map(|&index| &options[index])
            .filter(|option| titles.contains(&option.title.as_str()))
            .map(|option| {
                (
                    option.category.clone(),
                    option.title.clone(),
                    option.description.clone().unwrap_or_default(),
                    option.footer.clone(),
                    option.keywords.clone(),
                )
            })
            .collect::<Vec<_>>();
        let expected = bun
            .iter()
            .filter(|row| titles.contains(&row.1.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(rows, expected);
        let catalog = fixture("slash-catalog.tsv");
        for name in [
            "connect",
            "settings",
            "status",
            "pair",
            "debug",
            "dots",
            "keep-awake",
            "docs",
        ] {
            let description = catalog
                .lines()
                .find_map(|line| line.strip_prefix(&format!("/{name}\t")))
                .unwrap();
            let entry = crate::palette::slash_entries(&app)
                .into_iter()
                .find(|(_, _, names)| names[0] == name)
                .unwrap();
            assert_eq!(entry.1, description, "/{name}");
        }
    }

    #[test]
    fn status_leader_opens_the_status_dialog() {
        let mut app = app();
        keys(&mut app, &[Key::Ctrl('x'), Key::Char('s')], SIZE);
        assert!(matches!(
            &app.modal,
            Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Status(_))
        ));
    }
}
