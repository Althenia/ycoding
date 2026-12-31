use crate::style::ContentStyle;
use crate::{
    actions::{Variant, toast},
    chrome::{ERROR, INFO, SUCCESS, WARNING},
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, row, style},
    keymap::DIALOG_PROMPT_SUBMIT,
    listing::{Glyph, Item, List, Outcome, Spec, item},
    palette::Command,
    session::{App, Modal},
    terminal::{self, Editor, Key},
    wire,
};
use compio::time::timeout;
use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use serde_json::{Value, json};
use std::{
    ops::Range,
    time::{Duration, Instant},
};
use ycoding_client::{Client, Location, Scope};
use ycoding_schema::{
    DomainDecode, JsonPath, LosslessString, ObjectDecoder, ObjectEncoder, isolated_browser,
};

pub(crate) const DOCS: &str = "https://ycoding.althenia.app/docs";
const BROWSER_START_TIMEOUT: Duration = Duration::from_secs(45);
const BROWSER_CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
const DOTS_TIMEOUT: Duration = Duration::from_secs(30);
const DOTS_WRITE_TIMEOUT: Duration = Duration::from_secs(90);
const DOTS_REFRESH: Duration = Duration::from_secs(2);
const KEEP_AWAKE: &str = "Keep machine awake";
const REMOTE_HINT: &str =
    "Run `ycoding service set hostname 0.0.0.0` to access the service remotely.";

const MONITOR_REFRESH: Duration = Duration::from_secs(5);
const QUOTA_REFRESH_GET: &str = "providerUsage.refreshInterval.get";
const QUOTA_REFRESH_SET: &str = "providerUsage.refreshInterval.set";
const QUOTA_REFRESH_MIN_SECONDS: u32 = 1;
const QUOTA_REFRESH_MAX_SECONDS: u32 = 86_400;
const QUOTA_REFRESH_PRESETS: &[u32] = &[60, 300, 600, 1_800];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QuotaRefreshInterval {
    pub seconds: u32,
    pub configured: bool,
}

pub(crate) mod examples;
pub(crate) mod states;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum QuotaRefreshState {
    #[default]
    Unavailable,
    Loading,
    Ready(QuotaRefreshInterval),
    Failed(String),
}

fn format_quota_refresh_seconds(seconds: u32) -> String {
    match seconds {
        1 => "1 sec".into(),
        60 => "1 min".into(),
        s if s > 60 && s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} sec"),
    }
}

fn next_quota_refresh_seconds(current: u32, direction: i32) -> u32 {
    if let Some(index) = QUOTA_REFRESH_PRESETS
        .iter()
        .position(|&seconds| seconds == current)
    {
        let next = (index as i32 + direction).rem_euclid(QUOTA_REFRESH_PRESETS.len() as i32);
        return QUOTA_REFRESH_PRESETS[next as usize];
    }
    if direction >= 0 {
        QUOTA_REFRESH_PRESETS
            .iter()
            .copied()
            .find(|&seconds| seconds > current)
            .unwrap_or(QUOTA_REFRESH_PRESETS[0])
    } else {
        QUOTA_REFRESH_PRESETS
            .iter()
            .rev()
            .copied()
            .find(|&seconds| seconds < current)
            .unwrap_or(*QUOTA_REFRESH_PRESETS.last().unwrap_or(&300))
    }
}

fn decode_quota_refresh(value: &Value) -> Result<QuotaRefreshInterval, String> {
    let seconds = value
        .get("refresh_interval_seconds")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|seconds| (QUOTA_REFRESH_MIN_SECONDS..=QUOTA_REFRESH_MAX_SECONDS).contains(seconds))
        .ok_or_else(|| "Backend returned an invalid quota refresh interval.".to_owned())?;
    let configured = value
        .get("configured")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            "Backend returned an invalid quota refresh configuration flag.".to_owned()
        })?;
    Ok(QuotaRefreshInterval {
        seconds,
        configured,
    })
}

pub(crate) fn quota_refresh_footer(state: &State) -> String {
    if state.quota_refresh_writing.is_some() {
        return "Saving…".into();
    }
    match &state.quota_refresh {
        QuotaRefreshState::Unavailable => "Not loaded".into(),
        QuotaRefreshState::Loading => "Loading".into(),
        QuotaRefreshState::Failed(_) => "Read failed".into(),
        QuotaRefreshState::Ready(interval) => format_quota_refresh_seconds(interval.seconds),
    }
}

fn quota_refresh_description(state: &State) -> String {
    if let Some(error) = &state.quota_refresh_error {
        return error.clone();
    }
    match &state.quota_refresh {
        QuotaRefreshState::Unavailable => {
            "Runtime provider quota refresh interval (not yet reported)".into()
        }
        QuotaRefreshState::Loading => "Reading runtime provider quota refresh interval…".into(),
        QuotaRefreshState::Failed(error) => error.clone(),
        QuotaRefreshState::Ready(interval) => {
            if interval.configured {
                "Configured runtime interval for provider quota refreshes".into()
            } else {
                "Default runtime interval for provider quota refreshes".into()
            }
        }
    }
}

pub(crate) struct MonitorSample {
    pub round_trip_ms: Option<f64>,
    pub rss_mb: Option<f64>,
    pub cpu_pct: Option<f64>,
}

#[derive(Default)]
pub(crate) struct Monitor {
    samples: Vec<MonitorSample>,
}

impl Monitor {
    const LIMIT: usize = 24;

    pub(crate) fn clear(&mut self) {
        self.samples.clear();
    }

    pub(crate) fn latest(&self) -> Option<&MonitorSample> {
        self.samples.last()
    }

    pub(crate) fn len(&self) -> usize {
        self.samples.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub(crate) fn record(&mut self, sample: MonitorSample) {
        self.samples.push(sample);
        if self.samples.len() > Self::LIMIT {
            let extra = self.samples.len() - Self::LIMIT;
            self.samples.drain(0..extra);
        }
    }

    pub(crate) fn record_from_monitoring(&mut self, value: &Value, round_trip_ms: Option<f64>) {
        let live = &value["live"];
        let latency = round_trip_ms
            .or_else(|| live["roundTripMs"].as_f64())
            .or_else(|| {
                value["historical"]["rows"].as_array().and_then(|rows| {
                    rows.iter().find_map(|row| {
                        let unit = row["unit"].as_str()?;
                        let mean = row["mean"].as_f64()?;
                        match unit {
                            "ms" | "milliseconds" => Some(mean),
                            "us" | "microseconds" => Some(mean / 1000.0),
                            _ => None,
                        }
                    })
                })
            });
        let rss_mb = live["rssMb"].as_f64().or_else(|| {
            live["rssBytes"]
                .as_f64()
                .map(|bytes| bytes / (1024.0 * 1024.0))
        });
        let cpu_pct = live["cpuPct"].as_f64();
        if latency.is_some() || rss_mb.is_some() || cpu_pct.is_some() {
            self.record(MonitorSample {
                round_trip_ms: latency,
                rss_mb,
                cpu_pct,
            });
        }
    }

    fn series(&self, extract: impl Fn(&MonitorSample) -> Option<f64>) -> Vec<f64> {
        self.samples.iter().filter_map(extract).collect()
    }

    pub(crate) fn round_trip_line(&self) -> (String, String) {
        let values = self.series(|sample| sample.round_trip_ms);
        match values.last().copied() {
            Some(ms) => (format!("{ms:.1} ms"), sparkline(&values)),
            None => ("No sample".into(), "—".into()),
        }
    }

    pub(crate) fn rss_line(&self) -> (String, String) {
        let values = self.series(|sample| sample.rss_mb);
        match values.last().copied() {
            Some(mb) => (format!("{mb:.0} MB"), sparkline(&values)),
            None => ("No sample".into(), "—".into()),
        }
    }

    pub(crate) fn cpu_line(&self) -> (String, String) {
        let values = self.series(|sample| sample.cpu_pct);
        match values.last().copied() {
            Some(pct) => (format!("{pct:.1}%"), sparkline(&values)),
            None => ("No sample".into(), "—".into()),
        }
    }
}

pub(crate) fn sparkline(values: &[f64]) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if values.is_empty() {
        return "—".into();
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    values
        .iter()
        .map(|&value| {
            let level = if span <= f64::EPSILON {
                3
            } else {
                (((value - min) / span) * 7.0).round().clamp(0.0, 7.0) as usize
            };
            BARS[level]
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginKind {
    Builtin,
    Extension,
    Unknown,
}

impl PluginKind {
    fn label(self) -> &'static str {
        match self {
            Self::Builtin => "Built-in",
            Self::Extension => "Extension",
            Self::Unknown => "Plugin",
        }
    }

    fn category(self) -> &'static str {
        match self {
            Self::Builtin => "Built-in",
            Self::Extension => "Extensions",
            Self::Unknown => "Plugins",
        }
    }

    fn keyword(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Extension => "extension",
            Self::Unknown => "plugin",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginEntry {
    pub id: String,
    pub kind: PluginKind,
    pub tools: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum PluginsState {
    #[default]
    Unavailable,
    Loading,
    Ready(Vec<PluginEntry>),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct PluginsDialog {
    pub select: dialog::Select,
    pub detail: Option<PluginDetail>,
}

pub(crate) struct PluginDetail {
    pub plugin: PluginEntry,
    pub scroll: usize,
}

pub(crate) fn decode_plugins(value: &Value) -> Result<Vec<PluginEntry>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| "Backend returned an invalid plugin list.".to_owned())?;
    let mut plugins = Vec::with_capacity(items.len());
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .and_then(wire::logical_identifier)
        else {
            continue;
        };
        let kind = match item.get("kind").and_then(Value::as_str) {
            Some("builtin") => PluginKind::Builtin,
            Some("extension") => PluginKind::Extension,
            _ => PluginKind::Unknown,
        };
        let tools = match item.get("tools") {
            Some(Value::Array(raw_tools)) => {
                let mut list = Vec::new();
                for tool in raw_tools {
                    if let Some(name) = tool.as_str().and_then(wire::logical_identifier)
                        && !list.contains(&name)
                    {
                        list.push(name);
                    }
                }
                Some(list)
            }
            _ => None,
        };
        plugins.push(PluginEntry { id, kind, tools });
    }
    Ok(plugins)
}

pub(crate) struct State {
    isolated_browser_serial: u64,
    dots_serial: u64,
    dots_write: Option<u64>,
    browser_start_cancel: Option<(BrowserOrigin, Instant)>,
    pub keep_awake: Option<Value>,
    pub remote: RemoteState,
    pub telemetry: bool,
    pub diagnostics: Vec<Value>,
    plugins_serial: u64,
    pub plugins: PluginsState,
    monitoring: Option<Result<Value, String>>,
    monitoring_serial: u64,
    pub(crate) monitoring_pending: Option<u64>,
    pub(crate) monitoring_refresh_at: Option<Instant>,
    pub monitor: Monitor,
    quota_refresh_serial: u64,
    quota_refresh_writing: Option<u64>,
    pub quota_refresh: QuotaRefreshState,
    quota_refresh_error: Option<String>,
    account_serial: u64,
    pub(crate) backend: Option<String>,
    pub info: Info,
}

impl State {
    pub(crate) fn clear_browser_start_cancel(&mut self) {
        self.browser_start_cancel = None;
    }

    pub(crate) fn next_account_serial(&mut self) -> u64 {
        self.account_serial = self.account_serial.wrapping_add(1);
        self.account_serial
    }

    fn next_plugins_request(&mut self) -> Request {
        self.plugins_serial = self.plugins_serial.wrapping_add(1);
        if matches!(
            self.plugins,
            PluginsState::Unavailable | PluginsState::Failed(_)
        ) {
            self.plugins = PluginsState::Loading;
        }
        Request::Plugins(self.plugins_serial)
    }

    pub(crate) fn next_monitoring_request(&mut self) -> Request {
        self.monitoring_serial = self.monitoring_serial.wrapping_add(1);
        self.monitoring_pending = Some(self.monitoring_serial);
        self.monitoring_refresh_at = None;
        Request::Monitoring(self.monitoring_serial)
    }

    pub(crate) fn next_quota_refresh_get(&mut self) -> Request {
        self.quota_refresh_serial = self.quota_refresh_serial.wrapping_add(1);
        if matches!(
            self.quota_refresh,
            QuotaRefreshState::Unavailable | QuotaRefreshState::Failed(_)
        ) {
            self.quota_refresh = QuotaRefreshState::Loading;
        }
        Request::QuotaRefreshGet(self.quota_refresh_serial)
    }

    fn next_quota_refresh_set(&mut self, seconds: u32) -> Request {
        self.quota_refresh_serial = self.quota_refresh_serial.wrapping_add(1);
        self.quota_refresh_writing = Some(self.quota_refresh_serial);
        self.quota_refresh_error = None;
        Request::QuotaRefreshSet(self.quota_refresh_serial, seconds)
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            isolated_browser_serial: 0,
            dots_serial: 0,
            dots_write: None,
            browser_start_cancel: None,
            keep_awake: None,
            remote: RemoteState::default(),
            telemetry: false,
            diagnostics: Vec::new(),
            plugins_serial: 0,
            plugins: PluginsState::default(),
            monitoring: None,
            monitoring_serial: 0,
            monitoring_pending: None,
            monitoring_refresh_at: None,
            monitor: Monitor::default(),
            quota_refresh_serial: 0,
            quota_refresh_writing: None,
            quota_refresh: QuotaRefreshState::default(),
            quota_refresh_error: None,
            account_serial: 0,
            backend: crate::controls::backend::running(),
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
    pub(crate) fn unchanged(&self, response: &Response) -> bool {
        matches!(response, Response::Remote(_, None, Ok(value)) if value == &self.status && self.read_failure.is_none() && !self.enabling)
    }

    pub(crate) fn state(&self) -> &str {
        wire::field(&self.status, "state").unwrap_or("off")
    }

    pub(crate) fn status(&self) -> &Value {
        &self.status
    }

    pub(crate) fn read_failure(&self) -> Option<&str> {
        self.read_failure.as_deref()
    }

    fn signed_out(&self) -> bool {
        self.pending.is_none()
            && self.state() == "off"
            && self.status.is_object()
            && !self.status["device"].is_object()
    }

    pub(crate) fn refresh(&mut self) -> Vec<Request> {
        if self.reading || self.pending.is_some() {
            return Vec::new();
        }
        self.reading = true;
        vec![Request::Remote(self.generation, None)]
    }

    pub(crate) fn toggle(&mut self) -> Result<Request, String> {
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

#[cfg(unix)]
fn release() -> String {
    let mut name = unsafe { std::mem::zeroed::<libc::utsname>() };
    if unsafe { libc::uname(&mut name) } != 0 {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(name.release.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(windows)]
fn release() -> String {
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };
    let mut info = unsafe { std::mem::zeroed::<OSVERSIONINFOW>() };
    info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
    if unsafe { RtlGetVersion(&mut info) } != 0 {
        return String::new();
    }
    format!(
        "{}.{}.{}",
        info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
    )
}

pub(crate) enum Dialog {
    Status(List),
    Monitor(List),
    Plugins(PluginsDialog),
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
    Account(Box<crate::account::Account>),
    Controls(Box<crate::controls::Controls>),
    Manage(crate::manage::Manage),
    IsolatedBrowser(IsolatedBrowser),
    Connect(Box<crate::connect::Connect>),
    States(Box<states::Gallery>),
    Examples(Box<examples::Examples>),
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
    scroll: usize,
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

    fn guidance(&self) -> Option<(&'static str, crate::style::Color)> {
        match self {
            Self::Reported {
                state: isolated_browser::State::Paused,
                ..
            } => Some((
                "Paused: no new actions. In-flight work and page scripts may continue. Stop to end the browser.",
                WARNING,
            )),
            Self::Reported {
                state: isolated_browser::State::Ready,
                control: None,
                ..
            } => Some((
                "The tab is out of date or was not reported. Stop and start again.",
                WARNING,
            )),
            _ if self.has_mode_conflict() => Some((
                "Selected tab in use. Stop before switching browser modes.",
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
        self.status_panel(app, size).0
    }

    fn status_panel(&self, app: &App, size: (usize, usize)) -> (Panel, usize, usize) {
        let (_, _, width, height) = dialog::page_geometry(size);
        let line = |text, role, bold| row(width, vec![(3, text, style(role, PANEL, bold))]);
        let blank = || row(width, Vec::new());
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
                        isolated_browser::State::Unavailable => "Not available on this runtime",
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
        let wrap = |text: &str| terminal::wrap_words(text, width.saturating_sub(6));
        let reason = reason
            .into_iter()
            .flat_map(wrap)
            .map(|text| line(text, ERROR, false));
        let target = target
            .into_iter()
            .flat_map(|text| wrap(&format!("Target {text}")))
            .map(|text| line(text, SUBDUED, false));
        let mut lines = Vec::new();
        if height >= 30 {
            lines.push(line("Browser targets".into(), INFO, true));
            lines.push(blank());
            for (name, note) in [
                ("◍ Chrome", "Paired tabs: not reported"),
                ("◍ New tab", "Opens in the paired browser"),
                ("◍ Isolated browser", "Separate browsing data"),
            ] {
                lines.push(line(name.into(), TEXT, false));
                lines.push(line(format!("  {note}"), SUBDUED, false));
            }
            lines.push(blank());
        }
        lines.push(line("Isolated browser".into(), TEXT, true));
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
            ("Temporary disposable Chrome profile. Avoid personal sign-ins. Closing this dialog does not stop it.", WARNING),
            ("Does not use or change selected-extension pairing.", SUBDUED),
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
        let body = notices
            .chain(reason)
            .chain(guidance)
            .chain(target)
            .chain(boundaries)
            .collect::<Vec<_>>();
        let available = height.saturating_sub(lines.len() + footer.len());
        let padded = available >= body.len() + 4;
        let scrollable = body.len() > available && available > 1;
        let room = available.saturating_sub(if padded { 4 } else { usize::from(scrollable) });
        let overflow = body.len().saturating_sub(room);
        let start = self.scroll.min(overflow);
        if padded {
            lines.insert(0, blank());
            lines.insert(lines.len() - 1, blank());
        }
        lines.extend(body.into_iter().skip(start).take(room));
        if scrollable {
            lines.push(line(
                format!("↑↓ scroll · {}/{}", start + 1, overflow + 1),
                SUBDUED,
                false,
            ));
        }
        if padded {
            lines.push(blank());
        }
        lines.extend(footer);
        let panel = Panel {
            x: 0,
            y: 0,
            width,
            lines,
            cursor: None,
        }
        .paged(size);
        (panel, overflow, room.max(1))
    }
}

fn isolated_browser_start_panel(
    app: &App,
    input: &Editor,
    invalid: bool,
    size: (usize, usize),
) -> Panel {
    let width = dialog::page_geometry(size).2;
    let height = dialog::page_geometry(size).3;
    let inset = 3;
    let room = width.saturating_sub(2 * inset).max(1);
    let line = |text, role, bold| row(width, vec![(inset, text, style(role, PANEL, bold))]);
    let wrap = |text: &str, role| {
        crate::projects::wrap(text, room)
            .into_iter()
            .map(move |text| line(text, role, false))
    };
    let padding = usize::from(height >= 6);
    let blank = || row(width, Vec::new());
    let mut lines = Vec::new();
    if padding > 0 {
        lines.push(blank());
    }
    lines.push(line("Start isolated browser".into(), TEXT, true));
    if height >= 10 {
        lines.push(blank());
    }
    let mut description = Vec::new();
    if invalid {
        description.extend(wrap(
            "Enter an http:// or https:// URL without embedded credentials.",
            ERROR,
        ));
    }
    description.extend(wrap(
        "Uses a fresh temporary Chrome profile. Do not sign in to personal accounts.",
        WARNING,
    ));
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
    .paged(size)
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
    list: List,
    detail_offset: usize,
    status: Option<Value>,
    ready: bool,
    request: Option<u64>,
    refresh_at: Option<Instant>,
    failure: Option<String>,
    write_failure: Option<String>,
    confirm: Option<(Option<DotsOp>, crate::confirm::Confirm)>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum DotsOp {
    Read,
    Allow {
        revision: u64,
        profile: String,
        binding: String,
    },
    Revoke(u64),
    Detach(Value),
}

impl Dots {
    fn request(&mut self, state: &mut State, op: DotsOp) -> Request {
        state.dots_serial += 1;
        let serial = state.dots_serial;
        self.request = Some(serial);
        if op != DotsOp::Read {
            state.dots_write = Some(serial);
            self.ready = false;
            self.write_failure = None;
        }
        Request::Dots(serial, op)
    }
}

pub(crate) fn dots_refresh_at(app: &mut App) -> Option<Instant> {
    if !app.online || app.services.dots_write.is_some() {
        return None;
    }
    let dots = current_dots(&mut app.modal)?;
    dots.refresh_at.filter(|_| dots.request.is_none())
}

pub(crate) fn dots_due(app: &mut App) -> Option<Request> {
    if !app.online || app.services.dots_write.is_some() {
        return None;
    }
    let dots = current_dots(&mut app.modal)?;
    if dots.request.is_some() || dots.refresh_at.is_some_and(|at| Instant::now() < at) {
        return None;
    }
    Some(dots.request(&mut app.services, DotsOp::Read))
}

pub(crate) fn dots_disconnected(app: &mut App) {
    let writing = app.services.dots_write.take().is_some();
    if let Some(dots) = current_dots(&mut app.modal) {
        if writing {
            dots.write_failure =
                Some("Connection lost. Check the reported status before trying again.".into());
        }
        dots.request = None;
        dots.refresh_at = None;
        dots.ready = false;
        dots.confirm = None;
    }
}

fn current_dots(modal: &mut Modal) -> Option<&mut Dots> {
    let Modal::Service(dialog) = modal else {
        return None;
    };
    match dialog.as_mut() {
        Dialog::Dots(dots) => Some(dots),
        _ => None,
    }
}

fn status_open(modal: &Modal) -> bool {
    matches!(
        modal,
        Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Status(_) | Dialog::Monitor(_))
    )
}

/// The runtime samples on their own, with the way into the full diagnostics.
pub(crate) fn open_monitor(app: &mut App) -> Next {
    app.services.monitoring = None;
    let monitoring = app.services.next_monitoring_request();
    app.modal = Modal::Service(Box::new(Dialog::Monitor(List::default())));
    Next::Requests(vec![monitoring])
}

fn monitor_items(app: &App) -> Vec<Item> {
    status_items(app)
        .into_iter()
        .filter(|item| ["Round trip", "RSS", "CPU"].contains(&item.title.as_str()))
        .chain([item("Runtime diagnostics").footer("↵ Open")])
        .collect()
}

pub(crate) fn monitor_refresh_at(app: &App) -> Option<Instant> {
    if !app.online || !status_open(&app.modal) || app.services.monitoring_pending.is_some() {
        return None;
    }
    app.services.monitoring_refresh_at
}

pub(crate) fn monitor_due(app: &mut App) -> Option<Request> {
    if !app.online || !status_open(&app.modal) || app.services.monitoring_pending.is_some() {
        return None;
    }
    let due = app.services.monitoring_refresh_at?;
    if Instant::now() < due {
        return None;
    }
    Some(app.services.next_monitoring_request())
}

pub(crate) fn monitor_disconnected(app: &mut App) {
    app.services.monitoring_pending = None;
    app.services.monitoring_refresh_at = None;
    app.services.quota_refresh_writing = None;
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
    Plugins(u64),
    Monitoring(u64),
    QuotaRefreshGet(u64),
    QuotaRefreshSet(u64, u32),
    Dots(u64, DotsOp),
    Server,
    Account(crate::account::Enroll),
    Invitation(u64, ycoding_client::invitation::Invitation),
    Controls(crate::controls::Job),
    Devices(crate::manage::Job),
    Connect(crate::connect::Request),
}

pub(crate) enum Response {
    Invitation(u64, ycoding_client::invitation::Outcome),
    KeepAwake(Option<bool>, Result<Value, String>),
    IsolatedBrowser(BrowserOrigin, BrowserStatus),
    IsolatedBrowserControl(BrowserOrigin, Result<BrowserStatus, String>),
    IsolatedBrowserStop(BrowserOrigin, Result<(), String>),
    IsolatedBrowserStart(BrowserOrigin, Result<(), String>),
    IsolatedBrowserCancelCheck(BrowserOrigin, BrowserRegistration, BrowserStatus),
    Remote(u64, Option<bool>, Result<Value, String>),
    Telemetry(Result<Value, String>),
    Diagnostics(Result<Value, String>),
    Plugins(u64, Result<Vec<PluginEntry>, String>),
    Monitoring(u64, Result<Value, String>, Option<f64>),
    QuotaRefresh(u64, Option<u32>, Result<QuotaRefreshInterval, String>),
    Dots(u64, Option<Result<Value, String>>, Result<Value, String>),
    Server(Result<Value, String>),
    Account(u64, Result<Value, String>),
    Controls(u64, crate::controls::Topic, Result<Value, String>),
    Devices(crate::manage::Devices),
    Connect(crate::connect::Response),
}

pub(crate) enum Next {
    None,
    AntigravityLogin,
    Requests(Vec<Request>),
    Copy(String),
    Mcp,
    Voice,
    Office,
    Shortcuts,
    Browse(String),
    Sandbox,
    Command(crate::palette::Command),
}

pub(crate) fn quota_step(app: &mut App, direction: i32) -> Next {
    if !app.online {
        toast(
            app,
            Variant::Error,
            Some("Quota refresh"),
            "Connect to change the runtime quota refresh interval",
            5000,
        );
        return Next::None;
    }
    if app.services.quota_refresh_writing.is_some() {
        return Next::None;
    }
    match app.services.quota_refresh {
        QuotaRefreshState::Ready(interval) => {
            let next = next_quota_refresh_seconds(interval.seconds, direction);
            if next == interval.seconds {
                return Next::None;
            }
            Next::Requests(vec![app.services.next_quota_refresh_set(next)])
        }
        QuotaRefreshState::Unavailable | QuotaRefreshState::Failed(_) => {
            Next::Requests(vec![app.services.next_quota_refresh_get()])
        }
        QuotaRefreshState::Loading => Next::None,
    }
}

pub(crate) fn startup(app: &mut App) -> Vec<Request> {
    app.services.remote = RemoteState::default();
    let mut requests = app.services.remote.refresh();
    requests.push(Request::KeepAwakeGet);
    requests.push(Request::Diagnostics);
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
                    scroll: 0,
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
                    scroll: 0,
                }),
                vec![Request::IsolatedBrowser(origin)],
            )
        }
        Command::Status => {
            app.services.monitoring = None;
            let monitoring = app.services.next_monitoring_request();
            let plugins = app.services.next_plugins_request();
            let mut requests = vec![
                Request::Telemetry,
                Request::Diagnostics,
                Request::KeepAwakeGet,
                monitoring,
                plugins,
            ];
            if app.online && app.services.quota_refresh_writing.is_none() {
                requests.push(app.services.next_quota_refresh_get());
            }
            (Dialog::Status(List::default()), requests)
        }
        Command::Plugins => {
            let plugins = app.services.next_plugins_request();
            (Dialog::Plugins(PluginsDialog::default()), vec![plugins])
        }
        Command::Debug => (
            Dialog::Debug {
                list: List::default(),
                date: iso(crate::session::epoch_millis()),
                copied: false,
            },
            Vec::new(),
        ),
        Command::Settings => {
            let mut requests = Vec::new();
            if app.online && app.services.quota_refresh_writing.is_none() {
                requests.push(app.services.next_quota_refresh_get());
            }
            (
                Dialog::Settings {
                    list: List::default(),
                    values: app.settings.snapshot(),
                },
                requests,
            )
        }
        Command::Dots => {
            let mut dots = Box::<Dots>::default();
            let requests = if app.online && app.services.dots_write.is_none() {
                vec![dots.request(&mut app.services, DotsOp::Read)]
            } else {
                Vec::new()
            };
            (Dialog::Dots(dots), requests)
        }
        Command::Pair => (Dialog::Pair(Pair::Loading), vec![Request::Server]),
        Command::Connect => (
            Dialog::Connect(Box::new(crate::connect::Connect {
                cli_connected: app
                    .providers
                    .iter()
                    .any(crate::connect::is_antigravity_cli_provider),
                ..Default::default()
            })),
            vec![Request::Connect(crate::connect::Request::Load)],
        ),
        Command::Overview => {
            let mut requests = app.services.remote.refresh();
            requests.push(app.services.next_monitoring_request());
            (
                Dialog::Manage(crate::manage::Manage::new(crate::manage::View::Overview)),
                requests,
            )
        }
        Command::Machines => {
            let mut manage = crate::manage::Manage::new(crate::manage::View::Machines);
            let mut requests = app.services.remote.refresh();
            requests.push(crate::manage::load(app, &mut manage));
            (Dialog::Manage(manage), requests)
        }
        Command::ComponentStates => (Dialog::States(Box::new(states::Gallery::new())), Vec::new()),
        Command::ComposerExample => (
            Dialog::Examples(Box::new(examples::Examples::new(examples::Kind::Composer))),
            Vec::new(),
        ),
        Command::MotionExample => (
            Dialog::Examples(Box::new(examples::Examples::new(examples::Kind::Motion))),
            Vec::new(),
        ),
        Command::KeepAwake => return keep_awake(app),
        Command::MeetingDefaults => {
            return crate::controls::open(app, crate::controls::Start::Meetings);
        }
        Command::MachinePairing => {
            return crate::controls::open(app, crate::controls::Start::Machine);
        }
        Command::Privacy => return crate::controls::open(app, crate::controls::Start::Privacy),
        Command::StartSource => return crate::controls::open(app, crate::controls::Start::Source),
        Command::RemoteToggle if app.services.remote.signed_out() => {
            return crate::account::open(app, crate::account::Start::SignIn);
        }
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LinkTarget {
    Web(String),
    File {
        path: String,
        line: Option<usize>,
        col: Option<usize>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OpenLinkOutcome {
    Opened,
    RemotePath(String),
}

pub(crate) fn parse_link_target(raw: &str) -> Option<LinkTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        match parsed.scheme() {
            "http" | "https" | "mailto" => return Some(LinkTarget::Web(parsed.to_string())),
            "file" => {
                let path = parsed.to_file_path().ok()?;
                let mut line = None;
                let mut col = None;
                if let Some(fragment) = parsed.fragment() {
                    let rest = fragment
                        .strip_prefix('L')
                        .or_else(|| fragment.strip_prefix('l'))
                        .unwrap_or(fragment);
                    let mut parts = rest.split([':', ',']);
                    if let Some(first) = parts.next().and_then(|v| v.parse::<usize>().ok())
                        && first > 0
                    {
                        line = Some(first);
                        if let Some(second) = parts.next().and_then(|v| v.parse::<usize>().ok())
                            && second > 0
                        {
                            col = Some(second);
                        }
                    }
                }
                return Some(LinkTarget::File {
                    path: path.to_string_lossy().into_owned(),
                    line,
                    col,
                });
            }
            _ => {}
        }
    }
    let (path, line, col) = crate::terminal::split_line_col(trimmed);
    if path.is_empty() {
        return None;
    }
    Some(LinkTarget::File {
        path: path.to_owned(),
        line,
        col,
    })
}

pub(crate) fn resolve_file_path(path: &str, cwd: &std::path::Path) -> std::path::PathBuf {
    let candidate = std::path::Path::new(path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        cwd.join(candidate)
    }
}

pub(crate) fn file_open_command(
    path: &std::path::Path,
    line: Option<usize>,
    col: Option<usize>,
    editor_env: Option<&str>,
) -> (String, Vec<String>) {
    let location = match (line, col) {
        (Some(line), Some(col)) => format!("{}:{line}:{col}", path.display()),
        (Some(line), None) => format!("{}:{line}", path.display()),
        _ => path.display().to_string(),
    };
    if let Some(editor) = editor_env
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| value.split_whitespace().next())
    {
        let bin = std::path::Path::new(editor)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(editor)
            .to_ascii_lowercase();
        if matches!(
            bin.as_str(),
            "code" | "code-insiders" | "cursor" | "windsurf" | "codium"
        ) {
            let mut args = Vec::new();
            if line.is_some() {
                args.push("--goto".to_owned());
            }
            args.push(location);
            return (editor.to_owned(), args);
        }
        if matches!(bin.as_str(), "zed" | "subl" | "sublime_text") {
            return (editor.to_owned(), vec![location]);
        }
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    (opener.to_owned(), vec![path.display().to_string()])
}

pub(crate) fn open_link(
    target: &str,
    cwd: &std::path::Path,
    remote: bool,
) -> std::io::Result<OpenLinkOutcome> {
    let Some(parsed) = parse_link_target(target) else {
        return Err(std::io::Error::other("Unsupported link target"));
    };
    match parsed {
        LinkTarget::Web(url) => {
            browse(&url)?;
            Ok(OpenLinkOutcome::Opened)
        }
        LinkTarget::File { path, line, col } => {
            let resolved = resolve_file_path(&path, cwd);
            let formatted = match (line, col) {
                (Some(line), Some(col)) => format!("{}:{line}:{col}", resolved.display()),
                (Some(line), None) => format!("{}:{line}", resolved.display()),
                _ => resolved.display().to_string(),
            };
            if remote {
                return Ok(OpenLinkOutcome::RemotePath(formatted));
            }
            if !resolved.exists() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{formatted} does not exist"),
                ));
            }
            let editor = std::env::var("VISUAL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| {
                    std::env::var("EDITOR")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                });
            let (program, args) = file_open_command(&resolved, line, col, editor.as_deref());
            std::process::Command::new(program)
                .args(args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|_| OpenLinkOutcome::Opened)
        }
    }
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
        None => "not provided".to_owned(),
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
            .unwrap_or("not provided")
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
            match next["message"].as_str() {
                Some(message) => message.trim_end_matches('.'),
                None if next["lid"] == "on" => "Idle and lid-closed sleep held off",
                None => "Idle sleep held off; closing the lid may still sleep this machine",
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

const SETTINGS: &[(&str, &str, &[&str], &str, &str)] = &[
    (
        "Theme",
        "Appearance",
        &["theme", "name"],
        "ycoding",
        "Built-in colour theme",
    ),
    (
        "Color mode",
        "Appearance",
        &["theme", "mode"],
        "system",
        "System follows the terminal's light or dark report",
    ),
    (
        "Animations",
        "Appearance",
        &["animations"],
        "true",
        "Spinners, live-row shimmer, breathing gates and intro",
    ),
    (
        "Accent color",
        "Appearance",
        &["theme", "accent"],
        "theme",
        "Selected controls and highlights; theme keeps the theme's own",
    ),
    (
        "Panel position",
        "Appearance",
        &["session", "sidebar_side"],
        "right",
        "Which side the Session panel docks on",
    ),
    (
        "Onboarding",
        "Appearance",
        &["hints", "onboarding"],
        "true",
        "First-run guidance",
    ),
    (
        "Sidebar",
        "Session",
        &["session", "sidebar"],
        "auto",
        "Auto shows the Session rail when the width permits",
    ),
    (
        "Scrollbar",
        "Session",
        &["session", "scrollbar"],
        "false",
        "Transcript scrollbar track",
    ),
    (
        "Thinking",
        "Session",
        &["session", "thinking"],
        "hide",
        "Default reasoning visibility",
    ),
    (
        "Grouping",
        "Session",
        &["session", "grouping"],
        "auto",
        "Group related exploration tool calls",
    ),
    (
        "Layout",
        "Diffs",
        &["diffs", "view"],
        "auto",
        "Diff layout; auto picks split or unified by width",
    ),
    (
        "Wrapping",
        "Diffs",
        &["diffs", "wrap"],
        "word",
        "Diff line wrapping",
    ),
    (
        "File tree",
        "Diffs",
        &["diffs", "tree"],
        "true",
        "File tree in the diff viewer",
    ),
    (
        "Single patch",
        "Diffs",
        &["diffs", "single"],
        "false",
        "One file's patch at a time in the diff viewer",
    ),
    (
        "Scroll speed",
        "Input",
        &["scroll", "speed"],
        "3",
        "Distance per scroll-input tick",
    ),
    (
        "Acceleration",
        "Input",
        &["scroll", "acceleration"],
        "false",
        "Repeated scroll-input acceleration",
    ),
    (
        "Mouse",
        "Input",
        &["mouse"],
        "true",
        "Terminal mouse capture",
    ),
    (
        "Editor context",
        "Input",
        &["prompt", "editor"],
        "true",
        "Add the active editor file or selection to prompts",
    ),
    (
        "Large pastes",
        "Input",
        &["prompt", "paste"],
        "compact",
        "Compact summarizes large pastes; full inserts them",
    ),
    (
        "Leader timeout",
        "Input",
        &["leader", "timeout"],
        "2000",
        "Wait after the leader key",
    ),
    (
        "Attention",
        "Alerts",
        &["attention", "enabled"],
        "true",
        "Master switch for attention alerts",
    ),
    (
        "Notifications",
        "Alerts",
        &["attention", "notifications"],
        "true",
        "System notifications for attention events",
    ),
    (
        "Sounds",
        "Alerts",
        &["attention", "sound"],
        "true",
        "Attention sound",
    ),
    (
        "Volume",
        "Alerts",
        &["attention", "volume"],
        "0.4",
        "Attention-sound volume",
    ),
    (
        "Window title",
        "Terminal",
        &["terminal", "title"],
        "true",
        "Terminal title updates",
    ),
    (
        "Dialog copy on select",
        "Terminal",
        &["terminal", "copy_on_select"],
        "true",
        "Copy a dialog's mouse selection on release",
    ),
    (
        "Graphics mode",
        "Terminal",
        &["terminal", "graphics"],
        "kitty",
        "Kitty graphics protocol or text fallback",
    ),
    (
        "Start view",
        "Office",
        &["office", "start_view"],
        "conversation",
        "Default workspace view on launch (conversation or office)",
    ),
    (
        "Character labels",
        "Office",
        &["office", "labels"],
        "true",
        "Show agent names beside roles and states in Office",
    ),
    (
        "Follow selected character",
        "Office",
        &["office", "follow"],
        "true",
        "Keep the Office floor centered on the selected agent",
    ),
    (
        "Speech bubbles",
        "Office",
        &["office", "bubbles"],
        "status",
        "Show off, status or completed-text speech bubbles in Office",
    ),
    (
        "Rendering quality",
        "Office",
        &["office", "quality"],
        "standard",
        "Standard animations or battery saver static Office floor",
    ),
    (
        "DevTools",
        "Debug",
        &["debug", "devtools"],
        "false",
        "Developer diagnostics",
    ),
    (
        "Timing",
        "Debug",
        &["debug", "timing"],
        "false",
        "Timing diagnostics",
    ),
];

const CANONICAL: &[&str] = &[
    "Theme",
    "Color mode",
    "Animations",
    "Sidebar",
    "Thinking",
    "Layout",
    "File tree",
    "Start view",
    "Character labels",
    "Follow selected character",
    "Speech bubbles",
    "Rendering quality",
];

fn choices(title: &str) -> Option<Vec<Value>> {
    let text = |values: &[&str]| Some(values.iter().map(|value| json!(value)).collect());
    match title {
        "Theme" => Some(crate::theme::names().map(|name| json!(name)).collect()),
        "Color mode" => text(&["system", "dark", "light"]),
        "Sidebar" => text(&["hide", "auto"]),
        "Accent color" => text(&["theme", "cyan", "violet", "rose", "orange"]),
        "Panel position" => text(&["right", "left"]),
        "Thinking" => text(&["hide", "show"]),
        "Grouping" => text(&["none", "auto"]),
        "Layout" => text(&["auto", "split", "unified"]),
        "Wrapping" => text(&["none", "word"]),
        "Large pastes" => text(&["compact", "full"]),
        "Graphics mode" => text(&["kitty", "text"]),
        "Start view" => text(&["conversation", "office"]),
        "Speech bubbles" => text(&["off", "status", "excerpt"]),
        "Rendering quality" => text(&["standard", "battery"]),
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
    let (_, _, path, default, _) = SETTINGS[index];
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
        ("Speech bubbles", Value::String(text)) if text == "excerpt" => "completed text".into(),
        ("Rendering quality", Value::String(text)) if text == "battery" => "battery saver".into(),
        (_, Value::Bool(true)) => "on".into(),
        (_, Value::Bool(false)) => "off".into(),
        (_, Value::String(text)) => text.clone(),
        (_, value) => value.to_string(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingRow {
    Value(usize),
    QuotaRefresh,
    Voice,
    Office,
    Shortcuts,
    OfficeReset,
    Access(crate::account::Start),
    Controls(crate::controls::Start),
    Page(crate::pages::PageId),
    Sandbox,
    LiveControl,
}

fn settings_items(app: &App, values: &Value, query: &str) -> (Vec<Item>, Vec<SettingRow>) {
    let (mut items, mut rows): (Vec<Item>, Vec<SettingRow>) = SETTINGS
        .iter()
        .enumerate()
        .filter(|(_, (title, ..))| !query.is_empty() || CANONICAL.contains(title))
        .map(|(index, (title, category, .., description))| {
            let keywords = match *title {
                "Start view" => "office launch view default workspace conversation",
                "Character labels" => "office character labels names agents",
                "Follow selected character" => "office follow tracking selected agent camera",
                "Speech bubbles" => "office speech bubbles status completed text excerpt",
                "Rendering quality" => {
                    "office rendering quality performance standard battery saver"
                }
                _ => "",
            };
            (
                Item {
                    keywords: keywords.into(),
                    ..item(*title)
                        .category(category)
                        .footer(display(index, &setting_value(values, index)))
                        .describe(*description)
                },
                SettingRow::Value(index),
            )
        })
        .unzip();
    items.push(Item {
        keywords: "usage quota refresh interval seconds minutes".into(),
        ..item("Quota refresh")
            .category("Usage")
            .footer(quota_refresh_footer(&app.services))
            .describe(quota_refresh_description(&app.services))
    });
    rows.push(SettingRow::QuotaRefresh);
    let route = app.voice.route_summary(&app.capabilities);
    let footer = if route.is_empty() {
        "↵ Open".to_owned()
    } else {
        route
    };
    items.push(Item {
        keywords: "voice audio preview realtime live".into(),
        ..item("Voice & audio")
            .category("Voice")
            .footer(footer)
            .describe("Open Voice & audio route and preview without an open session")
    });
    rows.push(SettingRow::Voice);
    items.push(Item {
        keywords: "office floor team swarm characters launch open".into(),
        ..item("Open Office floor")
            .category("Office")
            .footer("↵ Open")
            .describe("Open the Team Office floor with the current agent selection")
    });
    rows.push(SettingRow::Office);
    items.push(Item {
        keywords: "office reset defaults restore labels follow bubbles quality".into(),
        ..item("Reset Office defaults")
            .category("Office")
            .footer("↵ Reset")
            .describe("Restore Office view, labels, follow, bubbles and quality defaults")
    });
    rows.push(SettingRow::OfficeReset);
    items.push(Item {
        keywords: "keyboard shortcuts keys bindings keybinds stop".into(),
        ..item("Keyboard shortcuts")
            .category("Input")
            .footer("↵ Open")
            .describe("Record, unbind and reset terminal shortcuts")
    });
    rows.push(SettingRow::Shortcuts);
    for (title, keywords, description, start) in [
        (
            "Account & devices",
            "profile registered devices offline revoked remote",
            "This machine's enrollment and where your account lists devices",
            crate::account::Start::Devices,
        ),
        (
            "Sign in",
            "login enroll device remote account",
            "Enter a one-use code to enroll this machine",
            crate::account::Start::SignIn,
        ),
        (
            "Workspace invitation",
            "invite accept decline issuer",
            "Check an invitation link before accepting or declining",
            crate::account::Start::Invitation,
        ),
        (
            "Pair a device",
            "pairing code qr enrollment",
            "Where pairing codes are created and devices revoked",
            crate::account::Start::Pairing,
        ),
    ] {
        items.push(Item {
            keywords: keywords.into(),
            ..item(title)
                .category("Access")
                .footer("↵ Open")
                .describe(description)
        });
        rows.push(SettingRow::Access(start));
    }
    for (title, keywords, description, start) in [
        (
            "Meeting defaults",
            "audio source microphone transcript language follow recap",
            "Source, microphone, language and follow for the next meeting",
            crate::controls::Start::Meetings,
        ),
        (
            "Machine & pairing",
            "shared dedicated runtime keep awake wake remote revoke",
            "Backend, wake policy, remote access and this device",
            crate::controls::Start::Machine,
        ),
        (
            "Privacy & permissions",
            "accessibility screen recording grants saved decisions measurements",
            "Device access, local measurements and saved decisions",
            crate::controls::Start::Privacy,
        ),
        (
            "Start YCoding",
            "saved machine backend launch",
            "Choose the machine or local backend used at start",
            crate::controls::Start::Source,
        ),
    ] {
        items.push(Item {
            keywords: keywords.into(),
            ..item(title)
                .category("Setup")
                .footer("↵ Open")
                .describe(description)
        });
        rows.push(SettingRow::Controls(start));
    }
    for (title, id) in [
        ("Appearance settings", crate::pages::PageId::Appearance),
        ("Workspace settings", crate::pages::PageId::Workspace),
        ("Models & providers", crate::pages::PageId::Models),
        ("Agents & skills", crate::pages::PageId::Agents),
        ("Integrations", crate::pages::PageId::Integrations),
        ("App & diagnostics", crate::pages::PageId::App),
    ] {
        items.push(
            item(title)
                .category("Pages")
                .footer("↵ Open")
                .describe("Settings page with the page list and search"),
        );
        rows.push(SettingRow::Page(id));
    }
    items.push(Item {
        keywords: "sandbox execution full access autonomy".into(),
        ..item("Sandbox")
            .category("Autonomy")
            .footer(crate::chrome::execution_label(app.approval()))
            .describe("Command execution mode; enter switches sandboxed and full access")
    });
    rows.push(SettingRow::Sandbox);
    items.push(Item {
        keywords: "live control voice screen pill takeover".into(),
        ..item("Live control")
            .category("Setup")
            .footer("↵ Open")
            .describe("Open Live Control for this Session")
    });
    rows.push(SettingRow::LiveControl);
    (items, rows)
}

fn reset_office_defaults(app: &mut App, values: &mut Value) {
    let defaults = json!({
        "start_view": "conversation",
        "labels": true,
        "follow": true,
        "bubbles": "status",
        "quality": "standard",
    });
    if let Err(error) = app.settings.update(&["office"], defaults.clone()) {
        toast(app, Variant::Error, None, error, 5000);
        return;
    }
    values["office"] = defaults;
    toast(
        app,
        Variant::Info,
        Some("Office settings"),
        "Restored Office defaults",
        3000,
    );
}

fn change(app: &mut App, values: &mut Value, index: usize, direction: i32) {
    let (title, _, path, ..) = SETTINGS[index];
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

const STALE_AFTER_MS: u64 = 15_000;
const ROUTES_SHOWN: usize = 6;

fn reading_time(at: u64, now: u64, connected: bool) -> String {
    let stale = if !connected || now.saturating_sub(at) > STALE_AFTER_MS {
        " · stale"
    } else {
        ""
    };
    format!("read {}{stale}", iso(at))
}

fn workload_items(app: &App, observed: Option<u64>) -> Vec<Item> {
    let now = app
        .transcript
        .clock
        .unwrap_or_else(crate::session::epoch_millis);
    let mut items = vec![
        item("Monitoring reading")
            .footer(observed.map_or_else(
                || "not reported".to_owned(),
                |at| reading_time(at, now, app.online),
            ))
            .category("Diagnostics"),
    ];
    match crate::switcher::workload(app) {
        None => items.push(
            item("Active workload")
                .footer("not read yet")
                .category("Workload"),
        ),
        Some(workload) => {
            items.push(
                item("Active workload")
                    .describe(reading_time(workload.read_at, now, app.online))
                    .footer(format!(
                        "{} running · {} waiting",
                        workload.running.len(),
                        workload.waiting
                    ))
                    .category("Workload"),
            );
            let more = workload.running.len().saturating_sub(ROUTES_SHOWN);
            items.extend(
                workload
                    .running
                    .into_iter()
                    .take(ROUTES_SHOWN)
                    .map(|(title, route)| item(title).footer(route).category("Routing")),
            );
            if more > 0 {
                items.push(
                    item(format!("{more} more running Sessions"))
                        .footer("/sessions")
                        .category("Routing"),
                );
            }
        }
    }
    if app.id.is_some() {
        items.push(
            item("This Session")
                .footer(format!(
                    "shells running: {} · {} subagents",
                    crate::composer::running_label(app),
                    app.subagents
                ))
                .category("Workload"),
        );
    }
    items.push(
        item("This terminal")
            .footer(if app.online {
                "connected to the runtime"
            } else {
                "reconnecting"
            })
            .category("Routing"),
    );
    items
}

fn diagnostic_items(app: &App) -> Vec<Item> {
    let value = app
        .services
        .monitoring
        .as_ref()
        .and_then(|monitoring| monitoring.as_ref().ok());
    let live = value.map(|value| &value["live"]);
    let reading = |field: &str, unit: &str| {
        live.and_then(|live| live[field].as_f64()).map_or_else(
            || "not reported".to_owned(),
            |value| format!("{value}{unit}"),
        )
    };
    let samples = app.services.monitor.series(|sample| sample.round_trip_ms);
    let chart = samples
        .last()
        .map(|last| {
            let recent = &samples[samples.len().saturating_sub(60)..];
            vec![
                format!("{last:.0} ms · round trip · last {} samples", recent.len()),
                sparkline(recent),
            ]
        })
        .unwrap_or_else(|| vec!["Round trip not reported".to_owned()]);
    let interruption = value
        .and_then(|value| value["historical"]["incidents"].as_array())
        .and_then(|incidents| {
            incidents
                .iter()
                .max_by_key(|incident| incident["atMs"].as_u64())
        })
        .map(|incident| {
            format!(
                "{} {} · {}",
                wire::field(incident, "metric").unwrap_or("work"),
                wire::field(incident, "outcome").unwrap_or("interrupted"),
                incident["atMs"]
                    .as_u64()
                    .map_or_else(|| "time not reported".to_owned(), iso)
            )
        })
        .unwrap_or_else(|| "not reported".to_owned());
    let mut items = vec![
        item("Last 60 seconds")
            .details(chart)
            .category("Diagnostics"),
        item("Transport")
            .footer(
                live.and_then(|live| live["transport"].as_str())
                    .unwrap_or("not reported"),
            )
            .category("Diagnostics"),
        item("Projection delay")
            .footer(reading("projectionDelayMs", " ms"))
            .category("Diagnostics"),
        item("Active streams")
            .footer(reading("activeStreams", ""))
            .category("Diagnostics"),
        item("Last interruption")
            .footer(interruption)
            .category("Diagnostics"),
        item("Reconnect")
            .describe("Close this connection and open a new one")
            .footer("↵ Reconnect")
            .category("Diagnostics"),
        item("Diagnostic preferences")
            .describe("Telemetry, graphics and runtime settings")
            .footer("↵ Open")
            .category("Diagnostics"),
    ];
    items.extend(workload_items(
        app,
        live.and_then(|live| live["observedAtMs"].as_u64()),
    ));
    items
}

fn metric_name(key: &str) -> String {
    let words = ["_micros", "_millis", "_ms"]
        .iter()
        .find_map(|unit| key.strip_suffix(unit))
        .unwrap_or(key)
        .replace('_', " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn monitoring_item(line: &str) -> Item {
    let (label, detail) = line.split_once(": ").unwrap_or((line, ""));
    let mut metric = None;
    let detail = detail
        .split(" · ")
        .filter_map(|part| match part.split_once(": ") {
            Some(("metric", key)) => {
                metric = Some(crate::terminal_text::safe(key));
                (label != "Metric").then(|| format!("metric: {}", metric_name(key)))
            }
            Some((key, value)) => Some(
                match (key.strip_suffix(" (Unix ms)"), value.parse::<u64>()) {
                    (Some(key), Ok(at)) => format!(
                        "{key}: {}",
                        crate::decision_history::format_timestamp(Some(at))
                    ),
                    _ => part.to_owned(),
                },
            ),
            None => Some(part.to_owned()),
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let title = match &metric {
        Some(key) if label == "Metric" => metric_name(key),
        _ => label.to_owned(),
    };
    Item {
        keywords: metric.unwrap_or_default(),
        ..item(crate::terminal_text::safe(&title))
            .details(vec![crate::terminal_text::safe(&detail)])
            .category("Operational monitoring · machine")
    }
}

fn plugin_status(plugins: &PluginsState) -> Item {
    match plugins {
        PluginsState::Unavailable => item("Plugins")
            .describe("Read-only · configuration only")
            .footer("Not loaded")
            .category("Services"),
        PluginsState::Loading => item("Plugins")
            .describe("Loading plugin inventory…")
            .footer("Loading")
            .category("Services")
            .state(Some(Glyph::Connecting)),
        PluginsState::Failed(error) => item("Plugins")
            .describe("Could not load plugins")
            .details(vec![error.clone()])
            .footer("Failed")
            .category("Services")
            .state(Some(Glyph::Error)),
        PluginsState::Ready(plugins) => {
            let unreported = plugins.iter().any(|plugin| plugin.tools.is_none());
            let tool_count: usize = plugins
                .iter()
                .filter_map(|plugin| plugin.tools.as_deref())
                .map(<[String]>::len)
                .sum();
            let summary = if plugins.is_empty() {
                "0 loaded".to_owned()
            } else if unreported {
                if tool_count > 0 {
                    format!(
                        "{} loaded · {}+ tools (some not listed)",
                        plugins.len(),
                        tool_count
                    )
                } else {
                    format!("{} loaded · tools not listed", plugins.len())
                }
            } else {
                format!(
                    "{} loaded · {} {}",
                    plugins.len(),
                    tool_count,
                    if tool_count == 1 { "tool" } else { "tools" }
                )
            };
            item("Plugins")
                .describe(summary)
                .footer("↵ Inspect")
                .category("Services")
                .state(Some(Glyph::Connected))
        }
    }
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
    let (rtt_val, rtt_spark) = app.services.monitor.round_trip_line();
    let (rss_val, rss_spark) = app.services.monitor.rss_line();
    let (cpu_val, cpu_spark) = app.services.monitor.cpu_line();
    let mut items = diagnostic_items(app);
    items.extend([
        item("YCoding")
            .describe(info.version.clone())
            .footer("Connected")
            .category("Runtime"),
        plugin_status(&app.services.plugins),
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
        item("Round trip")
            .describe(rtt_spark)
            .footer(rtt_val)
            .category("Runtime monitor"),
        item("RSS")
            .describe(rss_spark)
            .footer(rss_val)
            .category("Runtime monitor"),
        item("CPU")
            .describe(cpu_spark)
            .footer(cpu_val)
            .category("Runtime monitor"),
        item("Sample monitor")
            .describe("Capture a fresh runtime monitoring sample")
            .footer(if app.services.monitoring_pending.is_some() {
                "Sampling…"
            } else {
                "↵ Sample"
            })
            .category("Runtime monitor"),
        item("Clear monitor history")
            .describe("Reset retained round trip, RSS and CPU sparkline history")
            .footer(if app.services.monitor.is_empty() {
                "Empty".into()
            } else {
                format!("{} samples", app.services.monitor.len())
            })
            .category("Runtime monitor"),
        item("Debug snapshot")
            .describe("Open the runtime debug snapshot")
            .footer("↵ Open")
            .category("Runtime monitor"),
        item("Graphics")
            .footer(app.settings.graphics_mode())
            .category("Runtime"),
        item("Quota refresh")
            .footer(quota_refresh_footer(&app.services))
            .category("Runtime"),
    ]);
    match &app.services.monitoring {
        None => items.push(
            item("Operational monitoring")
                .footer("Loading")
                .category("Machine"),
        ),
        Some(Err(error)) => items.push(
            item("Operational monitoring")
                .footer("Degraded")
                .details(vec![error.clone()])
                .category("Machine"),
        ),
        Some(Ok(value)) => {
            items.extend(
                ycoding_client::monitoring::lines(value)
                    .iter()
                    .map(|line| monitoring_item(line)),
            );
        }
    }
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

fn allow(status: &Value, revision: u64) -> Option<DotsOp> {
    let configuration = &status["configuration"];
    if configuration["ready"] != true {
        return None;
    }
    Some(DotsOp::Allow {
        revision,
        profile: wire::field(configuration, "profile")?.to_owned(),
        binding: wire::field(configuration, "consentBinding")?.to_owned(),
    })
}

fn dots_card(dots: &Dots) -> Vec<crate::listing::CardRow> {
    let status = dots.status.as_ref();
    let soft = style(SUBDUED, PANEL, false);
    let assistant = status
        .and_then(|status| wire::field(&status["configuration"], "profile"))
        .unwrap_or("not reported");
    let access = match status.and_then(|status| status["access"]["enabled"].as_bool()) {
        Some(true) => "[ ✓ ]",
        Some(false) => "[   ]",
        None => "not reported",
    };
    vec![
        vec![("LINKED ASSISTANT".into(), style(INFO, PANEL, false))],
        vec![(assistant.to_owned(), style(TEXT, PANEL, true))],
        vec![
            ("Available to this workspace".into(), soft),
            (access.into(), style(SUCCESS, PANEL, false)),
        ],
        vec![(
            " Integration settings · s ".into(),
            style(TEXT, crate::chrome::RAISED, false),
        )],
    ]
}

fn dots_items(dots: &Dots, online: bool, writing: bool) -> (Vec<Item>, Vec<Option<DotsOp>>) {
    let status = dots.status.as_ref();
    let provided = |value: Option<&str>| value.unwrap_or("Not provided by the runtime").to_owned();
    let enabled = status.and_then(|status| status["access"]["enabled"].as_bool());
    let computer_value = status
        .map(|status| &status["computer"])
        .filter(|computer| computer.is_object());
    let mut details = vec![
        format!(
            "Access: {}",
            match enabled {
                Some(true) => "On",
                Some(false) => "Off",
                None => "Not provided by the runtime",
            }
        ),
        format!(
            "Configuration: {}",
            match status.and_then(|status| status["configuration"]["ready"].as_bool()) {
                Some(true) => "Ready",
                Some(false) => "Not ready",
                None => "Not provided by the runtime",
            }
        ),
        format!(
            "Profile: {}",
            provided(status.and_then(|status| wire::field(&status["configuration"], "profile")))
        ),
        format!(
            "Computer: {}",
            provided(status.and_then(|status| wire::field(&status["connection"], "hostname")))
        ),
    ];
    let reported = status.and_then(|status| wire::field(&status["connection"], "state"));
    details.push(format!(
        "Connection: {}{}",
        reported.map_or_else(
            || "Not provided by the runtime".to_owned(),
            |state| {
                let mut chars = state.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
        ),
        if status.is_some() && !dots.ready {
            " (last reported)"
        } else {
            ""
        }
    ));
    if let Some(computer) = computer_value {
        details.push(format!(
            "Executor: {}",
            match computer["state"].as_str() {
                Some("attached") => "Attached",
                Some("detached") => "Not attached",
                Some("unavailable") => "Not available to Dots",
                Some("removed") => "Removed",
                _ => "Not provided by the runtime",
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
    } else {
        details.push("Executor: Not provided by the runtime".into());
    }
    if let Some(failure) = &dots.write_failure {
        details.push(format!("Dots change not confirmed: {failure}"));
    }
    if let Some(failure) = &dots.failure {
        details.push(format!("Status unavailable: {failure}"));
    }
    if let Some(name) = status.and_then(|status| wire::field(&status["connection"], "name")) {
        details.push(format!("Name: {name}"));
    }
    if let Some(computer) = computer_value {
        if let Some(name) = wire::field(computer, "name") {
            details.push(format!("Executor name: {name}"));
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
    if !online {
        details.push("Backend disconnected. Reconnect to refresh status.".into());
    }
    for key in ["configuration", "connection"] {
        if let Some(message) = status.and_then(|status| wire::field(&status[key], "message")) {
            details.push(message.to_owned());
        }
    }
    details.extend([
        "All existing and future eligible Sessions on this backend.".into(),
        "Revoking access does not interrupt admitted work.".into(),
    ]);
    let main = Item {
        description: if writing {
            Some("Updating access…".into())
        } else if !dots.ready {
            Some("Waiting for current status".into())
        } else {
            None
        },
        ..item(match enabled {
            Some(true) => "Revoke access",
            Some(false) => "Allow access",
            None => "Dots access unavailable",
        })
        .details(details)
    };
    let mut items = vec![main];
    let mut operations = vec![None];
    if let Some((status, revision)) = status
        .filter(|_| online && dots.ready && !writing)
        .and_then(|status| Some((status, status["access"]["revision"].as_u64()?)))
    {
        match enabled {
            Some(false) => operations[0] = allow(status, revision),
            Some(true) => {
                operations[0] = Some(DotsOp::Revoke(revision));
                if status["computer"]["state"] == "detached"
                    && let Some(op) = allow(status, revision)
                {
                    items.push(item("Use this computer for Dot threads"));
                    operations.push(Some(op));
                }
                if status["computer"]["state"] == "attached"
                    && let Some(target) = status["computer"].get("target").filter(|v| v.is_object())
                {
                    items.push(item("Detach this computer from Dot threads"));
                    operations.push(Some(DotsOp::Detach(target.clone())));
                }
            }
            None => {}
        }
    }
    (items, operations)
}

fn dots_confirmation(op: &DotsOp) -> Option<crate::confirm::Confirm> {
    let (title, label, message) = match op {
        DotsOp::Allow { profile, .. } => (
            "Allow Dots access?",
            "Allow access",
            format!(
                "Use this computer for Dot threads. Dot threads can read and write local files and run commands with your host-user access, without per-operation YCoding approvals. Direct YCoding Session tools keep their own target policy. Access covers all existing and future eligible Sessions on this backend. You are responsible for these actions. Other computers stay connected. OpenAI profile: {profile}."
            ),
        ),
        DotsOp::Detach(_) => (
            "Detach this computer from Dot threads?",
            "Detach this computer",
            "This computer will stop running Dot threads. Other computers stay connected.".into(),
        ),
        _ => return None,
    };
    let mut confirm = crate::confirm::Confirm::new(title, label, message);
    confirm.confirm = false;
    confirm.preserve = true;
    Some(confirm)
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    if key == Key::Char(crate::keymap::meeting::RECAP)
        && app.online
        && let Modal::Service(dialog) = &app.modal
        && let Dialog::Controls(controls) = dialog.as_ref()
        && let Some(id) = controls.reviewed_recap().map(str::to_owned)
    {
        crate::meeting::open_review(app, crate::meeting::Entry::Recap(id));
        return Next::None;
    }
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
            Key::Up
            | Key::Down
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::Wheel { .. } => {
                let (_, overflow, page) = browser.status_panel(app, size);
                let current = browser.scroll.min(overflow);
                browser.scroll = match key {
                    Key::Home => 0,
                    Key::End => overflow,
                    Key::PageUp => current.saturating_sub(page),
                    Key::PageDown => (current + page).min(overflow),
                    Key::Up | Key::Wheel { up: true, .. } => current.saturating_sub(1),
                    _ => (current + 1).min(overflow),
                };
                (true, Next::None)
            }
            Key::Char('r') if !browser.pending() => match BrowserOrigin::capture(app) {
                Some(origin) => {
                    browser.origin = origin.clone();
                    browser.scroll = 0;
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
                browser.scroll = 0;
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
                browser.scroll = 0;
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
                browser.scroll = 0;
                browser.status = BrowserStatus::Stopping;
                browser.notice = None;
                (
                    true,
                    Next::Requests(vec![Request::IsolatedBrowserStop(origin)]),
                )
            }
            _ => (true, Next::None),
        },
        Dialog::Monitor(list) => {
            let items = monitor_items(app);
            let spec = monitor_spec(&items);
            match list.key(key, &spec, size) {
                Outcome::Close => (false, Next::None),
                Outcome::Submit(index) if items[index].title == "Runtime diagnostics" => {
                    (false, Next::Command(Command::Status))
                }
                _ => (true, Next::None),
            }
        }
        Dialog::Status(list) => {
            let items = status_items(app);
            let spec = spec("Runtime diagnostics", &items);
            let outcome = list.key(key, &spec, size);
            match outcome {
                Outcome::Close => (false, Next::None),
                Outcome::Submit(index)
                    if items[index].title == "MCP servers" || items[index].keywords == "mcp" =>
                {
                    (false, Next::Mcp)
                }
                Outcome::Submit(index) if items[index].title == "Sample monitor" => {
                    if !app.online {
                        toast(
                            app,
                            Variant::Error,
                            Some("Runtime monitor"),
                            "Connect to sample runtime monitoring",
                            5000,
                        );
                        return (true, Next::None);
                    }
                    if app.services.monitoring_pending.is_some() {
                        return (true, Next::None);
                    }
                    let request = app.services.next_monitoring_request();
                    (true, Next::Requests(vec![request]))
                }
                Outcome::Submit(index) if items[index].title == "Clear monitor history" => {
                    app.services.monitor.clear();
                    (true, Next::None)
                }
                Outcome::Submit(index) if items[index].title == "Debug snapshot" => {
                    *dialog = Dialog::Debug {
                        list: List::default(),
                        date: iso(crate::session::epoch_millis()),
                        copied: false,
                    };
                    (true, Next::None)
                }
                Outcome::Submit(index) if items[index].title == "Reconnect" => {
                    app.reconnect_requested = true;
                    (false, Next::None)
                }
                Outcome::Submit(index) if items[index].title == "Diagnostic preferences" => {
                    (false, Next::Command(Command::Settings))
                }
                Outcome::Submit(index) if items[index].title == "Plugins" => {
                    let request = app.services.next_plugins_request();
                    *dialog = Dialog::Plugins(PluginsDialog::default());
                    (true, Next::Requests(vec![request]))
                }
                _ => (true, Next::None),
            }
        }
        Dialog::Plugins(plugins_dialog) => plugins_key(app, plugins_dialog, key, size),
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
            let (items, rows) = settings_items(app, values, &list.filter.text());
            let footer = crate::listing::keyed("←/→", "change");
            let spec = Spec {
                footer,
                ..spec("Settings", &items)
            };
            let focused = list.focused(&spec, size).map(|at| rows[at]);
            match key {
                Key::Left | Key::Right => {
                    let direction = if key == Key::Left { -1 } else { 1 };
                    return match focused {
                        Some(SettingRow::Value(index)) => {
                            change(app, values, index, direction);
                            (true, Next::None)
                        }
                        Some(SettingRow::QuotaRefresh) => (true, quota_step(app, direction)),
                        _ => (true, Next::None),
                    };
                }
                _ => {}
            }
            match list.key(key, &spec, size) {
                Outcome::Close => (false, Next::None),
                Outcome::Submit(at) => match rows[at] {
                    SettingRow::Value(index) => {
                        change(app, values, index, 1);
                        (true, Next::None)
                    }
                    SettingRow::QuotaRefresh => (true, quota_step(app, 1)),
                    SettingRow::Voice => (false, Next::Voice),
                    SettingRow::Office => (false, Next::Office),
                    SettingRow::Shortcuts => (false, Next::Shortcuts),
                    SettingRow::Access(start) => (false, crate::account::open(app, start)),
                    SettingRow::Controls(start) => (false, crate::controls::open(app, start)),
                    SettingRow::Page(id) => (false, crate::controls::open_page(app, id)),
                    SettingRow::Sandbox => (true, Next::Sandbox),
                    SettingRow::LiveControl => (false, Next::Command(Command::Interaction)),
                    SettingRow::OfficeReset => {
                        reset_office_defaults(app, values);
                        (true, Next::None)
                    }
                },
                Outcome::None => (true, Next::None),
            }
        }
        Dialog::Dots(dots) => dots_key(app.online, &mut app.services, dots, key, size),
        Dialog::Pair(pair) => pair_key(&app.services.info, pair, key, size),
        Dialog::Account(account) => crate::account::key(app, account, key, size),
        Dialog::Controls(controls) => crate::controls::key(app, controls, key, size),
        Dialog::Manage(manage) => crate::manage::key(app, manage, key, size),
        Dialog::Connect(connect) => crate::connect::key(app, connect, key, size),
        Dialog::States(gallery) => (gallery.key(app, key), Next::None),
        Dialog::Examples(page) => page.key(app, key),
    }
}

fn spec<'a>(title: &'a str, items: &'a [Item]) -> Spec<'a> {
    Spec {
        title,
        items,
        filter: true,
        locked: false,
        footer: Vec::new(),
        page: true,
    }
}

fn monitor_spec(items: &[Item]) -> Spec<'_> {
    Spec {
        filter: false,
        page: false,
        ..spec("Runtime monitor", items)
    }
}

fn plugin_scroll_height(size: (usize, usize)) -> usize {
    dialog::page_geometry(size).3.saturating_sub(7).max(3)
}

fn plugins_ordered(plugins: &[PluginEntry]) -> Vec<PluginEntry> {
    let mut list = plugins.to_vec();
    list.sort_by_key(|plugin| match plugin.kind {
        PluginKind::Builtin => 0,
        PluginKind::Extension => 1,
        PluginKind::Unknown => 2,
    });
    list
}

fn plugin_tools_summary(tools: Option<&[String]>) -> String {
    match tools {
        None => "tools not listed".into(),
        Some([]) => "0 tools".into(),
        Some([_]) => "1 tool".into(),
        Some(list) => format!("{} tools", list.len()),
    }
}

fn plugin_name(id: &str) -> String {
    let words = id.rsplit('.').next().unwrap_or(id).replace(['-', '_'], " ");
    let mut letters = words.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => id.to_owned(),
    }
}

fn shortened(id: &str, room: usize) -> String {
    let length = id.chars().count();
    if length <= room {
        return id.to_owned();
    }
    let head = (room - 1) / 2;
    let start = id.chars().take(head).collect::<String>();
    let end = id
        .chars()
        .skip(length - (room - 1 - head))
        .collect::<String>();
    format!("{start}…{end}")
}

fn plugin_row(id: &str, tools: Option<&[String]>) -> String {
    let summary = plugin_tools_summary(tools);
    let source = match id.strip_prefix("ycoding.") {
        Some(rest) => rest.rsplit_once('.').map(|(family, _)| family.to_owned()),
        None => Some(shortened(id, 24)),
    };
    match source {
        Some(source) => format!("{summary} · {source}"),
        None => summary,
    }
}

fn plugin_options(plugins: &[PluginEntry]) -> Vec<dialog::SelectOption> {
    plugins
        .iter()
        .map(|plugin| {
            let tools_keywords = plugin
                .tools
                .as_deref()
                .map(|tools| tools.join(" "))
                .unwrap_or_default();
            dialog::SelectOption {
                title: plugin_name(&plugin.id),
                description: Some(plugin_row(&plugin.id, plugin.tools.as_deref())),
                category: plugin.kind.category().into(),
                keywords: format!("{} {} {}", plugin.id, plugin.kind.keyword(), tools_keywords),
                footer: plugin.kind.label().into(),
                current: false,
            }
        })
        .collect()
}

fn plugins_key(
    app: &mut App,
    state: &mut PluginsDialog,
    key: Key,
    size: (usize, usize),
) -> (bool, Next) {
    if matches!(key, Key::Wheel { .. } | Key::Click { .. }) {
        return (true, Next::None);
    }
    if let Some(detail) = state.detail.as_mut() {
        let height = plugin_scroll_height(size);
        match key {
            Key::Escape => state.detail = None,
            Key::Up => detail.scroll = detail.scroll.saturating_sub(1),
            Key::Down => detail.scroll += 1,
            Key::PageUp => detail.scroll = detail.scroll.saturating_sub(height),
            Key::PageDown => detail.scroll += height,
            Key::Home => detail.scroll = 0,
            Key::End => detail.scroll = usize::MAX,
            _ => {}
        }
        return (true, Next::None);
    }
    let PluginsState::Ready(plugins) = &app.services.plugins else {
        return match key {
            Key::Escape => (false, Next::None),
            Key::Char('r')
                if matches!(
                    app.services.plugins,
                    PluginsState::Failed(_) | PluginsState::Unavailable
                ) =>
            {
                (
                    true,
                    Next::Requests(vec![app.services.next_plugins_request()]),
                )
            }
            _ => (true, Next::None),
        };
    };
    let ordered = plugins_ordered(plugins);
    let options = plugin_options(&ordered);
    let view = dialog::View::new(&options, &state.select.filter.text());
    let viewport = dialog::viewport(dialog::Layout::Page, size, &view);
    match state.select.bound_key(key, &app.keymap, &view, viewport) {
        dialog::Outcome::Close => (false, Next::None),
        dialog::Outcome::Submit(index) => {
            state.detail = Some(PluginDetail {
                plugin: ordered[index].clone(),
                scroll: 0,
            });
            (true, Next::None)
        }
        dialog::Outcome::None => (true, Next::None),
    }
}

fn plugins_heading(title: &str, width: usize) -> crate::terminal::Line {
    let content = width.saturating_sub(1);
    row(
        width,
        vec![
            (3, title.to_owned(), style(TEXT, PANEL, true)),
            (
                content.saturating_sub(dialog::INSET_RIGHT + 3),
                "esc".into(),
                style(SUBDUED, PANEL, false),
            ),
        ],
    )
}

fn plugins_locked(title: &str, body: Vec<(String, ContentStyle)>, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::page_geometry(size);
    let blank = || row(width, Vec::new());
    let mut lines = vec![blank(), blank(), plugins_heading(title, width), blank()];
    for (text, style) in body {
        for line in terminal::wrap(&text, width.saturating_sub(8)) {
            lines.push(row(width, vec![(4, line, style)]));
        }
    }
    lines.extend([blank(), blank()]);
    lines.truncate(dialog::page_geometry(size).3);
    Panel {
        x,
        y: 0,
        width,
        lines,
        cursor: None,
    }
    .paged(size)
}

fn plugin_detail_rows(plugin: &PluginEntry, room: usize) -> Vec<dialog::PaneRow> {
    let label = style(crate::chrome::LABEL, PANEL, false);
    let plain = |text: String| (14, text, style(TEXT, PANEL, false));
    let mut rows = vec![
        vec![(0, plugin.id.clone(), style(TEXT, PANEL, true))],
        Vec::new(),
        vec![
            (0, "Kind".into(), label),
            plain(plugin.kind.label().to_owned()),
        ],
        vec![
            (0, "Mode".into(), label),
            plain("Read-only · config only".into()),
        ],
        vec![
            (0, "Controls".into(), label),
            (
                14,
                "Managed via plugins config".into(),
                style(SUBDUED, PANEL, false),
            ),
        ],
        Vec::new(),
        vec![(
            0,
            match &plugin.tools {
                Some(tools) => format!("Supplied tools ({})", tools.len()),
                None => "Supplied tools".into(),
            },
            label,
        )],
    ];
    match &plugin.tools {
        None => {
            rows.push(vec![(0, "Not listed".into(), style(SUBDUED, PANEL, false))]);
        }
        Some(tools) if tools.is_empty() => {
            rows.push(vec![(0, "None".into(), style(SUBDUED, PANEL, false))]);
        }
        Some(tools) => {
            for tool in tools {
                for wrapped in crate::rail::words(tool, room) {
                    rows.push(vec![(0, wrapped, style(TEXT, PANEL, false))]);
                }
            }
        }
    }
    rows.push(Vec::new());
    rows.push(vec![
        (0, "enter".into(), style(TEXT, PANEL, true)),
        (6, "details".into(), style(SUBDUED, PANEL, false)),
    ]);
    rows
}

fn plugin_detail_panel(detail: &PluginDetail, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::page_geometry(size);
    let inner = width.saturating_sub(8);
    let subdued = style(SUBDUED, PANEL, false);
    let plain = style(TEXT, PANEL, false);
    let plugin = &detail.plugin;
    let mut body = vec![
        (format!("Kind: {}", plugin.kind.label()), plain),
        (
            "Configuration: Read-only (managed via plugins in config)".to_owned(),
            subdued,
        ),
        (
            "Controls: Configuration-only · no live mutations".to_owned(),
            subdued,
        ),
        (String::new(), subdued),
        (
            match &plugin.tools {
                Some(tools) => format!("Supplied tools ({})", tools.len()),
                None => "Supplied tools".to_owned(),
            },
            plain,
        ),
    ];
    match &plugin.tools {
        None => body.push(("  Not listed".to_owned(), subdued)),
        Some(tools) if tools.is_empty() => body.push(("  None".to_owned(), subdued)),
        Some(tools) => {
            body.extend(tools.iter().map(|tool| (format!("  {tool}"), plain)));
        }
    }
    let wrapped = body
        .into_iter()
        .flat_map(|(text, style)| {
            terminal::wrap(&text, inner)
                .into_iter()
                .map(move |line| (line, style))
        })
        .collect::<Vec<_>>();
    let height = plugin_scroll_height(size);
    let start = detail.scroll.min(wrapped.len().saturating_sub(height));
    let blank = || row(width, Vec::new());
    let mut lines = vec![
        blank(),
        blank(),
        plugins_heading(&format!("Plugin: {}", plugin.id), width),
        blank(),
    ];
    lines.extend((0..height).map(|at| {
        wrapped.get(start + at).map_or_else(blank, |(text, style)| {
            row(width, vec![(4, text.clone(), *style)])
        })
    }));
    lines.push(blank());
    lines.push(row(
        width,
        vec![(
            4,
            "read-only · esc back".into(),
            style(crate::chrome::LABEL, PANEL, false),
        )],
    ));
    lines.truncate(dialog::page_geometry(size).3);
    Panel {
        x,
        y: 0,
        width,
        lines,
        cursor: None,
    }
    .paged(size)
}

fn plugins_panel(app: &App, state: &PluginsDialog, size: (usize, usize)) -> Panel {
    if let Some(detail) = &state.detail {
        return plugin_detail_panel(detail, size);
    }
    let subdued = style(SUBDUED, PANEL, false);
    let plugins = match &app.services.plugins {
        PluginsState::Ready(plugins) => plugins,
        PluginsState::Failed(error) => {
            return plugins_locked(
                "Plugins",
                vec![
                    (
                        "Could not load plugins".to_owned(),
                        style(ERROR, PANEL, true),
                    ),
                    (error.clone(), subdued),
                    ("Press r to retry.".to_owned(), subdued),
                ],
                size,
            );
        }
        PluginsState::Loading | PluginsState::Unavailable => {
            return plugins_locked(
                "Plugins",
                vec![("Loading plugins…".to_owned(), subdued)],
                size,
            );
        }
    };
    let ordered = plugins_ordered(plugins);
    let mut options = plugin_options(&ordered);
    if dialog::pane(size).is_some() {
        for option in &mut options {
            option.footer.clear();
        }
    }
    let view = dialog::View::new(&options, &state.select.filter.text());
    let mut panel = dialog::select_panel(
        "Plugins",
        &state.select,
        &options,
        &view,
        size,
        dialog::Layout::Page,
    );
    let width = panel.width;
    let blank = |width| row(width, Vec::new());
    let hint = row(
        width,
        vec![(
            6,
            "read-only · configured via plugins".into(),
            style(crate::chrome::LABEL, PANEL, false),
        )],
    );
    if view.order.is_empty() {
        let message = if plugins.is_empty() {
            "No plugins loaded"
        } else {
            "No plugins found"
        };
        panel.lines.truncate(dialog::LIST_TOP);
        panel.lines.extend([
            blank(width),
            row(width, vec![(4, message.into(), subdued)]),
            row(
                width,
                vec![(
                    4,
                    "Plugins are read-only and managed via configuration.".into(),
                    subdued,
                )],
            ),
            blank(width),
            hint,
            blank(width),
            blank(width),
        ]);
        panel.lines.truncate(dialog::page_geometry(size).3);
        return panel.paged(size);
    }
    panel.lines.push(hint);
    panel.lines.extend([blank(width), blank(width)]);
    panel.lines.truncate(dialog::page_geometry(size).3);
    let mut panel = panel.paged(size);
    if let (Some(left), Some(&index)) = (dialog::pane(size), view.order.get(state.select.selected))
    {
        let room = width.saturating_sub(left + 6 + dialog::INSET_RIGHT).max(1);
        let rows = plugin_detail_rows(&ordered[index], room);
        dialog::detail_pane(&mut panel, left, dialog::LIST_TOP, rows);
    }
    panel
}

fn dots_page<'a>(
    dots: &Dots,
    items: &'a mut [Item],
    operations: &[Option<DotsOp>],
    online: bool,
    writing: bool,
    size: (usize, usize),
) -> (Spec<'a>, usize, usize) {
    let locked = operations.iter().all(Option::is_none);
    let hint = if writing || !online {
        "esc close"
    } else if locked {
        "r refresh · esc close"
    } else {
        "enter choose · r refresh · esc close"
    };
    let mut footer = crate::listing::hint(hint);
    let (page, limit) =
        crate::listing::page_details(items, size, dots.detail_offset, !footer.is_empty());
    if limit > 0 && size.0 >= 70 {
        footer = crate::listing::hint(&format!("{hint} · PgUp/PgDn details"));
    }
    (
        Spec {
            filter: false,
            locked: locked || page == 0,
            footer,
            ..spec("Dots", items)
        },
        page,
        limit,
    )
}

fn dots_key(
    online: bool,
    state: &mut State,
    dots: &mut Dots,
    key: Key,
    size: (usize, usize),
) -> (bool, Next) {
    let writing = state.dots_write.is_some();
    let (mut items, mut operations) = dots_items(dots, online, writing);
    if let Some((_, confirm)) = &mut dots.confirm {
        let Some(accepted) = confirm.key_at(&key, size) else {
            return (true, Next::None);
        };
        let (op, _) = dots.confirm.take().expect("visible Dots confirmation");
        if accepted
            && let Some(op) = op
            && operations.iter().flatten().any(|current| *current == op)
        {
            return (true, Next::Requests(vec![dots.request(state, op)]));
        }
        return (true, Next::None);
    }
    if key == Key::Char('s') {
        return (false, Next::Command(Command::Settings));
    }
    if key == Key::Char('r') {
        if writing || !online || dots.request.is_some() {
            return (true, Next::None);
        }
        return (
            true,
            Next::Requests(vec![dots.request(state, DotsOp::Read)]),
        );
    }
    let (spec, page, limit) = dots_page(dots, &mut items, &operations, online, writing, size);
    if matches!(key, Key::PageDown | Key::PageUp | Key::Wheel { .. }) {
        let step = if matches!(key, Key::Wheel { .. }) {
            1
        } else {
            page.saturating_sub(1).max(1)
        };
        let offset = dots.detail_offset.min(limit);
        dots.detail_offset = if matches!(key, Key::PageUp | Key::Wheel { up: true, .. }) {
            offset.saturating_sub(step)
        } else {
            (offset + step).min(limit)
        };
        return (true, Next::None);
    }
    if key == Key::Home {
        dots.detail_offset = 0;
    }
    match dots.list.key(key, &spec, size) {
        Outcome::Close => (false, Next::None),
        Outcome::Submit(at) => {
            let Some(op) = operations[at].take() else {
                return (true, Next::None);
            };
            if let Some(confirm) = dots_confirmation(&op) {
                dots.confirm = Some((Some(op), confirm));
                return (true, Next::None);
            }
            (true, Next::Requests(vec![dots.request(state, op)]))
        }
        Outcome::None => (true, Next::None),
    }
}

pub(crate) fn panel(app: &App, dialog: &Dialog, size: (usize, usize)) -> Panel {
    match dialog {
        Dialog::IsolatedBrowser(browser) => browser.panel(app, size),
        Dialog::Monitor(list) => {
            let items = monitor_items(app);
            crate::listing::panel(&monitor_spec(&items), list, size)
        }
        Dialog::Status(list) => {
            let items = status_items(app);
            crate::listing::panel_with_columns(
                &spec("Runtime diagnostics", &items),
                list,
                size,
                Some((29, 32)),
            )
        }
        Dialog::Plugins(plugins_dialog) => plugins_panel(app, plugins_dialog, size),
        Dialog::Debug { list, date, copied } => {
            let items = debug_items(app, date, *copied);
            crate::listing::panel(&spec("Debug", &items), list, size)
        }
        Dialog::Settings { list, values } => {
            let (items, _) = settings_items(app, values, &list.filter.text());
            let spec = Spec {
                footer: crate::listing::keyed("←/→", "change"),
                ..spec("Settings", &items)
            };
            crate::listing::panel(&spec, list, size)
        }
        Dialog::Dots(dots) => {
            if let Some((_, confirm)) = &dots.confirm {
                return confirm.panel(size).0;
            }
            let writing = app.services.dots_write.is_some();
            let (mut items, operations) = dots_items(dots, app.online, writing);
            let (spec, _, _) = dots_page(dots, &mut items, &operations, app.online, writing, size);
            crate::listing::panel_with_card(&spec, &dots.list, size, |_| dots_card(dots))
        }
        Dialog::Pair(pair) => pair_panel(&app.services.info, pair, size).0,
        Dialog::Account(account) => crate::account::panel(app, account, size),
        Dialog::Controls(controls) => crate::controls::panel(app, controls, size),
        Dialog::Manage(manage) => crate::manage::panel(app, manage, size),
        Dialog::Connect(connect) => crate::connect::panel(connect, size),
        Dialog::States(gallery) => gallery.panel(size),
        Dialog::Examples(page) => page.panel(app, size),
    }
}

pub(crate) fn clickable(app: &App) -> bool {
    matches!(&app.modal, Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Pair(_) | Dialog::Account(_) | Dialog::Controls(_) | Dialog::Manage(_)))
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
    let width = dialog::page_geometry(size).2;
    let height = dialog::page_geometry(size).3;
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
    let (x, y, _, _) = dialog::page_geometry(size);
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
        }
        .paged(size),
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
                compio::time::sleep(Duration::from_millis(250)).await;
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
        Request::Monitoring(serial) => {
            let started = Instant::now();
            let result = data(machine("monitoring.get", json!({})).await);
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            Response::Monitoring(serial, result, Some(elapsed_ms))
        }
        Request::QuotaRefreshGet(serial) => {
            perform_quota_refresh(serial, None, |operation, scope, input, limit| async move {
                data(call(client, operation, scope, input, limit).await)
            })
            .await
        }
        Request::QuotaRefreshSet(serial, seconds) => {
            perform_quota_refresh(
                serial,
                Some(seconds),
                |operation, scope, input, limit| async move {
                    data(call(client, operation, scope, input, limit).await)
                },
            )
            .await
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
        Request::Plugins(serial) => Response::Plugins(
            serial,
            data(
                call(
                    client,
                    "plugin.list",
                    Scope::Location(location.clone()),
                    json!({"query":{}}),
                    DOTS_TIMEOUT,
                )
                .await,
            )
            .and_then(|value| decode_plugins(&value)),
        ),
        Request::Dots(serial, op) => {
            perform_dots(serial, op, |operation, scope, input, limit| async move {
                data(call(client, operation, scope, input, limit).await)
            })
            .await
        }
        Request::Server => Response::Server(machine("server.get", json!({})).await),
        Request::Account(request) => {
            let serial = request.serial;
            Response::Account(serial, crate::account::enroll(client, request).await)
        }
        Request::Invitation(serial, invitation) => {
            Response::Invitation(serial, invitation.accept().await)
        }
        Request::Devices(job) => Response::Devices(crate::manage::perform(job).await),
        Request::Controls(job) => {
            let (serial, topic, result) = crate::controls::perform(client, job).await;
            Response::Controls(serial, topic, result)
        }
        Request::Connect(request) => {
            Response::Connect(crate::connect::perform(client, location, request).await)
        }
    }
}

async fn perform_dots<F>(
    serial: u64,
    op: DotsOp,
    mut call: impl FnMut(&'static str, Scope, Value, Duration) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<Value, String>>,
{
    let request = match op {
        DotsOp::Read => None,
        DotsOp::Allow {
            revision,
            profile,
            binding,
        } => Some((
            "dots.allow",
            json!({"expectedRevision":revision,"expectedProfile":profile,"expectedBinding":binding}),
            DOTS_WRITE_TIMEOUT,
        )),
        DotsOp::Revoke(revision) => Some((
            "dots.set",
            json!({"enabled":false,"expectedRevision":revision}),
            DOTS_TIMEOUT,
        )),
        DotsOp::Detach(target) => Some((
            "dots.detach",
            json!({"expectedTarget":target}),
            DOTS_WRITE_TIMEOUT,
        )),
    };
    let changed = if let Some((operation, payload, limit)) = request {
        Some(call(operation, Scope::Machine, json!({"payload":payload}), limit).await)
    } else {
        None
    };
    let current = call("dots.get", Scope::Machine, json!({}), DOTS_TIMEOUT).await;
    Response::Dots(serial, changed, current)
}

async fn perform_quota_refresh<F>(
    serial: u64,
    set_seconds: Option<u32>,
    mut call: impl FnMut(&'static str, Scope, Value, Duration) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<Value, String>>,
{
    let result = match set_seconds {
        None => call(QUOTA_REFRESH_GET, Scope::Machine, json!({}), DOTS_TIMEOUT)
            .await
            .and_then(|value| decode_quota_refresh(&value)),
        Some(seconds) => {
            if !(QUOTA_REFRESH_MIN_SECONDS..=QUOTA_REFRESH_MAX_SECONDS).contains(&seconds) {
                Err("Refresh interval must be between 1 and 86400 seconds.".to_owned())
            } else {
                call(
                    QUOTA_REFRESH_SET,
                    Scope::Machine,
                    json!({"payload": {"refresh_interval_seconds": seconds}}),
                    DOTS_WRITE_TIMEOUT,
                )
                .await
                .and_then(|value| decode_quota_refresh(&value))
                .and_then(|confirmed| {
                    if confirmed.seconds != seconds {
                        Err(
                            "The backend did not confirm the requested quota refresh interval."
                                .to_owned(),
                        )
                    } else {
                        Ok(confirmed)
                    }
                })
            }
        }
    };
    Response::QuotaRefresh(serial, set_seconds, result)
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
        Response::Monitoring(serial, result, elapsed_ms) => {
            if app.services.monitoring_pending == Some(serial) {
                app.services.monitoring_pending = None;
            }
            if serial == app.services.monitoring_serial {
                if let Ok(value) = &result {
                    app.services
                        .monitor
                        .record_from_monitoring(value, elapsed_ms);
                }
                app.services.monitoring = Some(result);
                if app.online && status_open(&app.modal) {
                    app.services.monitoring_refresh_at = Some(Instant::now() + MONITOR_REFRESH);
                }
            }
        }
        Response::QuotaRefresh(serial, requested, result) => {
            if app.services.quota_refresh_writing == Some(serial) {
                app.services.quota_refresh_writing = None;
            }
            if serial != app.services.quota_refresh_serial {
                return None;
            }
            match result {
                Ok(interval) => {
                    app.services.quota_refresh = QuotaRefreshState::Ready(interval);
                    app.services.quota_refresh_error = None;
                }
                Err(message) => {
                    if requested.is_some() {
                        app.services.quota_refresh_error = Some(message.clone());
                        toast(app, Variant::Error, Some("Quota refresh"), message, 5000);
                    } else {
                        app.services.quota_refresh_error = None;
                        app.services.quota_refresh = QuotaRefreshState::Failed(message);
                    }
                }
            }
        }
        Response::Diagnostics(result) => {
            if let Ok(Value::Array(list)) = result {
                let left_out = list.iter().find(|diagnostic| {
                    !app.services.diagnostics.contains(diagnostic)
                        && wire::field(diagnostic, "reason") == Some("invalid-json")
                });
                if let Some(diagnostic) = left_out {
                    let message = format!(
                        "{}: {}",
                        wire::field(diagnostic, "path").unwrap_or_default(),
                        wire::field(diagnostic, "message").unwrap_or_default()
                    );
                    toast(
                        app,
                        Variant::Error,
                        Some("Settings file left out"),
                        crate::terminal::safe(&message),
                        15000,
                    );
                }
                app.services.diagnostics = list;
            }
        }
        Response::Plugins(serial, result) => {
            if serial == app.services.plugins_serial {
                app.services.plugins = match result {
                    Ok(items) => PluginsState::Ready(items),
                    Err(error) => PluginsState::Failed(error),
                };
            }
        }
        Response::Dots(serial, changed, current) => {
            if app.services.dots_write == Some(serial) {
                app.services.dots_write = None;
            }
            let online = app.online;
            let dots = current_dots(&mut app.modal).filter(|dots| dots.request == Some(serial))?;
            dots.request = None;
            dots.refresh_at = Some(Instant::now() + DOTS_REFRESH);
            let mut failed = None;
            if let Some(result) = changed {
                match result {
                    Ok(next) => dots.status = Some(next),
                    Err(message) => {
                        dots.write_failure = Some(message.clone());
                        failed = Some(message);
                    }
                }
            }
            match current {
                Ok(next) if online => {
                    dots.status = Some(next);
                    dots.ready = true;
                    dots.failure = None;
                }
                Ok(_) => dots.ready = false,
                Err(message) => {
                    dots.ready = false;
                    dots.failure = Some(message);
                }
            }
            let (_, operations) = dots_items(dots, online, false);
            if dots.list.selected >= operations.len() {
                dots.list = List::default();
            }
            if let Some((op, confirm)) = &mut dots.confirm
                && op
                    .as_ref()
                    .is_some_and(|op| !operations.iter().flatten().any(|current| current == op))
            {
                *op = None;
                confirm.message = "Status changed. Review access before confirming again.".into();
                confirm.label = "Review status".into();
                confirm.confirm = false;
                confirm.scroll = 0;
            }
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
        Response::Account(serial, result) => return crate::account::settle(app, serial, result),
        Response::Invitation(serial, outcome) => {
            crate::account::settle_invitation(app, serial, outcome)
        }
        Response::Devices(devices) => crate::manage::settle(app, devices),
        Response::Controls(serial, topic, result) => {
            return crate::controls::settle(app, serial, topic, result);
        }
        Response::Connect(response) => crate::connect::settle(app, response),
    }
    None
}

pub(crate) fn iso(ms: u64) -> String {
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
        App, BrowserOrigin, BrowserStatus, Command, Dialog, DotsOp, Duration, Info, Instant, Key,
        Location, Modal, Next, Request, Response, Value, decode_isolated_browser_status, dialog,
        encode_qr, json, key, open, palette_status, panel, settle, startup, wire,
    };
    use crate::{
        launch::Selection,
        testing::{encode, fixture},
        view,
    };

    const SIZE: (usize, usize) = (110, 50);

    #[test]
    fn runtime_diagnostics_reconnects_on_request() {
        let mut app = opened(Command::Status, (110, 40));
        for ch in "Reconnect".chars() {
            key(&mut app, Key::Char(ch), (110, 40));
        }
        key(&mut app, Key::Enter, (110, 40));
        assert!(app.reconnect_requested);
    }

    #[test]
    fn transcript_links_resolve_against_the_session_directory_and_keep_line_and_column() {
        use super::{LinkTarget, OpenLinkOutcome, file_open_command, open_link, parse_link_target};
        use std::path::Path;
        assert_eq!(
            parse_link_target("src/lib.rs:12:4"),
            Some(LinkTarget::File {
                path: "src/lib.rs".into(),
                line: Some(12),
                col: Some(4),
            })
        );
        assert_eq!(
            parse_link_target("file:///tmp/notes.rs#L7"),
            Some(LinkTarget::File {
                path: "/tmp/notes.rs".into(),
                line: Some(7),
                col: None,
            })
        );
        assert_eq!(
            parse_link_target("https://example.test/docs"),
            Some(LinkTarget::Web("https://example.test/docs".into()))
        );
        assert_eq!(
            open_link("src/lib.rs:12:4", Path::new("/repo/project"), true).unwrap(),
            OpenLinkOutcome::RemotePath("/repo/project/src/lib.rs:12:4".into())
        );
        assert_eq!(
            open_link("/abs/main.rs:3", Path::new("/repo/project"), true).unwrap(),
            OpenLinkOutcome::RemotePath("/abs/main.rs:3".into())
        );
        let missing = open_link(
            "missing/never.rs:3",
            Path::new("/nonexistent-ycoding-root"),
            false,
        )
        .unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        assert!(
            missing
                .to_string()
                .contains("/nonexistent-ycoding-root/missing/never.rs:3")
        );
        assert_eq!(
            file_open_command(
                Path::new("/repo/a.rs"),
                Some(3),
                Some(2),
                Some("code --wait")
            ),
            (
                "code".to_owned(),
                vec!["--goto".to_owned(), "/repo/a.rs:3:2".to_owned()]
            )
        );
    }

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
    fn invalid_browser_input_keeps_the_problem_and_confirmation_in_the_short_pane() {
        let app = app();
        let size = (32, 12);
        let mut input = crate::terminal::Editor::default();
        input.insert("file:///tmp/example");
        let panel = super::isolated_browser_start_panel(&app, &input, true, size);
        let shown = panel
            .lines
            .iter()
            .map(|line| line.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(shown.contains("http:// or https://"), "{shown}");
        assert!(shown.contains("file:///tmp/example"), "{shown}");
        assert!(shown.contains("confirm"), "{shown}");
        assert!(panel.lines[0].text.trim().is_empty());
        assert!(panel.lines.last().unwrap().text.trim().is_empty());
        assert!(
            panel
                .cursor
                .is_some_and(|(x, y)| (1..31).contains(&x) && (2..10).contains(&y))
        );
    }

    #[test]
    fn remote_palette_row_uses_the_shared_status_and_one_command() {
        let mut app = app();
        let (options, commands) = crate::palette::options(&app);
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
        let (options, _) = crate::palette::options(&app);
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
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('/'), size);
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
        assert!(screen.contains("Not available on this runtime"));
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
                "out of date or was not reported",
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
        let mut frame = view::session_frame(app, size, "local", None, 0);
        crate::actions::overlay(app, &mut frame, size);
        if let Modal::Service(dialog) = &app.modal {
            dialog::overlay(&mut frame, panel(app, dialog, size));
        }
        crate::actions::present_toast(app.actions.toast.as_ref(), &mut frame, size);
        encode(&frame, (0, 0, size.0, size.1))
    }

    fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
        let name = format!("services-{name}-{}x{}", size.0, size.1);
        crate::testing::shell::check(&name, &render(app, size))
    }

    fn open_in(mut app: App, command: Command, size: (usize, usize)) -> App {
        let name = crate::palette::slash_entries(&app)
            .into_iter()
            .find(|(entry, ..)| *entry == command)
            .map(|(_, _, names)| names[0])
            .unwrap();
        if !app.sheets.composing {
            assert_eq!(app.press(Key::Char('i'), size), None);
        }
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

    fn dots_serial(app: &mut App) -> u64 {
        super::current_dots(&mut app.modal)
            .unwrap()
            .request
            .unwrap()
    }

    fn report_dots(app: &mut App, status: Value) {
        let serial = dots_serial(app);
        settle(app, Response::Dots(serial, None, Ok(status)));
    }

    const BINDING: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn unready() -> Value {
        json!({"access": {"enabled": false, "revision": 0}, "configuration": {"ready": false}, "connection": {"state": "unavailable"}})
    }

    fn ready() -> Value {
        json!({"access": {"enabled": true, "revision": 2}, "configuration": {"ready": true, "profile": "work", "consentBinding": BINDING}, "connection": {"state": "connected", "hostname": "devbox"}, "computer": {"state": "detached", "name": "devbox", "readiness": "connected", "usableForTasks": false}})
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
            assert!(render(&opened(Command::Status, size), size).contains("Runtime diagnostics"));
            assert!(render(&opened(Command::Settings, size), size).contains("Settings"));
            let mut app = opened(Command::Dots, size);
            report_dots(&mut app, unready());
            assert!(render(&app, size).contains("Configuration: Not ready"));
            let mut app = opened(Command::Connect, size);
            settle(&mut app, integrations());
            assert!(render(&app, size).contains("Provider registry"));
        }
        let mut app = opened(Command::Status, SIZE);
        keys(&mut app, &[Key::Down, Key::Down], SIZE);
        let status = render(&app, SIZE);
        assert!(
            status
                .lines()
                .any(|line| line.split_whitespace().collect::<Vec<_>>()
                    == ["|", "YCoding", "Connected", "local"]),
            "{status}"
        );
        let mut attention = app_with_mcp();
        attention = open_in(attention, Command::Status, SIZE);
        assert!(render(&attention, SIZE).contains("Runtime diagnostics"));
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
        report_dots(&mut app, ready());
        assert!(render(&app, SIZE).contains("Profile: work"));
        keys(&mut app, &[Key::Down, Key::Enter], SIZE);
        assert!(render(&app, SIZE).contains("Allow Dots access?"));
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
    fn dots_detail_scroll_exposes_the_last_reason_without_consent_on_short_screens() {
        let size = (80, 24);
        let mut app = opened(Command::Dots, size);
        let mut status = ready();
        status["access"] = json!({"enabled":false,"revision":12});
        status["connection"]["message"] = json!("One line of detail. ".repeat(44) + "EndOfDetails");
        report_dots(&mut app, status);
        let shown = |app: &App| {
            crate::testing::grid(&view::frame(app, size))
                .rows()
                .join("\n")
        };
        let before = shown(&app);
        assert!(before.contains("Allow access") && before.contains("Access: Off"));
        assert!(!before.contains("EndOfDetails"));
        for _ in 0..12 {
            assert_eq!(app.probe(Key::PageDown, size), "none");
        }
        let after = shown(&app);
        assert!(
            after.contains("EndOfDetails")
                && after.contains("Revoking access does not interrupt admitted work."),
            "{after}"
        );
        assert!(after.contains("Allow access") && after.contains("Access: Off"));
        assert!(app.services.dots_write.is_none());
        assert!(!after.contains("Allow Dots access?"));
        for _ in 0..12 {
            assert_eq!(app.probe(Key::PageUp, size), "none");
        }
        assert_eq!(shown(&app), before);
        assert_eq!(app.probe(Key::Enter, size), "none");
        assert!(shown(&app).contains("Allow Dots access?"));
        assert_eq!(app.probe(Key::Escape, size), "none");
        assert_eq!(shown(&app), before);
        assert!(app.services.dots_write.is_none());
    }

    #[test]
    fn dots_allow_journey_requires_one_explicit_consent() {
        let size = (80, 24);
        let mut app = opened(Command::Dots, size);
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        let mut status = ready();
        status["access"] = json!({"enabled":false,"revision":12});
        status["connection"] = json!({"state":"unavailable","hostname":"devbox"});
        status["computer"] = Value::Null;
        report_dots(&mut app, status.clone());
        assert!(render(&app, size).contains("Access: Off"));
        assert!(
            matches!(key(&mut app, Key::Enter, size), Next::None),
            "opening consent must not grant access"
        );
        let mut screen = render(&app, size);
        for _ in 0..6 {
            assert!(matches!(key(&mut app, Key::PageDown, size), Next::None));
            screen.push('\n');
            screen.push_str(&render(&app, size));
        }
        let screen = screen
            .lines()
            .filter_map(|line| line.strip_prefix('|'))
            .flat_map(str::split_whitespace)
            .collect::<Vec<_>>()
            .join(" ");
        for text in [
            "Allow Dots access?",
            "read and write local files",
            "run commands with your host-user access",
            "without per-operation YCoding approvals",
            "Direct YCoding Session tools keep their own target policy",
            "existing and future eligible Sessions",
            "You are responsible for these actions",
            "Other computers stay connected",
            "Cancel",
            "Allow access",
        ] {
            assert!(screen.contains(text), "missing {text}: {screen}");
        }
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        assert!(render(&app, size).contains("Access: Off"));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
        assert!(render(&app, size).contains("Access: Off"));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        assert!(matches!(key(&mut app, Key::Down, size), Next::None));
        assert!(matches!(
            key(&mut app, Key::Enter, size),
            Next::Requests(requests) if matches!(requests.as_slice(),
                [Request::Dots(_, DotsOp::Allow {revision: 12, profile, binding})]
                if profile == "work" && binding == BINDING)
        ));
        assert!(render(&app, size).contains("Access: Off"));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        assert!(matches!(key(&mut app, Key::Char('r'), size), Next::None));
        let serial = dots_serial(&mut app);
        status["access"] = json!({"enabled":true,"revision":13});
        status["connection"]["state"] = json!("connecting");
        status["computer"] =
            json!({"state":"attached","readiness":"offline","usableForTasks":false});
        settle(
            &mut app,
            Response::Dots(serial, Some(Ok(status.clone())), Ok(status)),
        );
        let screen = render(&app, size);
        for text in [
            "Access: On",
            "Executor: Attached",
            "Connection: Connecting",
            "Cloud readiness: Offline",
            "Usable for Dot threads: No",
        ] {
            assert!(screen.contains(text), "missing {text}: {screen}");
        }
        assert!(!screen.contains("Use this computer for Dot threads"));
        assert!(!screen.contains(BINDING));
    }

    #[test]
    fn dots_access_requires_a_reported_revision_and_profile_but_can_be_revoked_when_unavailable() {
        let mut app = opened(Command::Dots, SIZE);
        let mut missing_profile = unready();
        missing_profile["configuration"]["ready"] = json!(true);
        missing_profile["configuration"]["consentBinding"] = json!(BINDING);
        report_dots(&mut app, missing_profile);
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));

        assert!(matches!(
            key(&mut app, Key::Char('r'), SIZE),
            Next::Requests(_)
        ));
        let mut missing_binding = ready();
        missing_binding["access"] = json!({"enabled":false,"revision":2});
        missing_binding["configuration"]
            .as_object_mut()
            .unwrap()
            .remove("consentBinding");
        report_dots(&mut app, missing_binding);
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));

        assert!(matches!(
            key(&mut app, Key::Char('r'), SIZE),
            Next::Requests(_)
        ));
        let mut missing_revision = ready();
        missing_revision["access"] = json!({"enabled":true});
        report_dots(&mut app, missing_revision);
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));

        assert!(matches!(
            key(&mut app, Key::Char('r'), SIZE),
            Next::Requests(_)
        ));
        let mut unavailable = unready();
        unavailable["access"] = json!({"enabled":true,"revision":6});
        unavailable["computer"] = json!({"state":"unavailable"});
        report_dots(&mut app, unavailable);
        let screen = render(&app, SIZE);
        assert!(screen.contains("Revoke access"));
        assert!(screen.contains("Access: On"));
        assert!(screen.contains("Connection: Unavailable"));
        assert!(matches!(
            &key(&mut app, Key::Enter, SIZE),
            Next::Requests(requests) if matches!(requests[..], [Request::Dots(_, DotsOp::Revoke(6))])
        ));
    }

    #[test]
    fn dots_consent_cannot_be_reused_after_a_binding_change_or_disconnect() {
        let mut app = opened(Command::Dots, SIZE);
        report_dots(&mut app, ready());
        assert!(matches!(
            key(&mut app, Key::Char('r'), SIZE),
            Next::Requests(_)
        ));
        let old_read = dots_serial(&mut app);
        keys(&mut app, &[Key::Down, Key::Enter, Key::Down], SIZE);
        assert!(render(&app, SIZE).contains("Allow Dots access?"));
        let mut changed = ready();
        let binding = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        changed["configuration"]["consentBinding"] = json!(binding);
        report_dots(&mut app, changed.clone());
        assert!(render(&app, SIZE).contains("Status changed."));
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        assert!(!render(&app, SIZE).contains("Allow Dots access?"));

        keys(&mut app, &[Key::Enter, Key::Down], SIZE);
        assert!(render(&app, SIZE).contains("Allow Dots access?"));
        super::dots_disconnected(&mut app);
        app.online = false;
        assert!(super::dots_due(&mut app).is_none());
        app.online = true;
        assert!(matches!(
            super::dots_due(&mut app),
            Some(Request::Dots(_, DotsOp::Read))
        ));
        settle(&mut app, Response::Dots(old_read, None, Ok(ready())));
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        report_dots(&mut app, changed);
        keys(&mut app, &[Key::Enter, Key::Down], SIZE);
        assert!(matches!(
            key(&mut app, Key::Enter, SIZE),
            Next::Requests(requests) if matches!(requests.as_slice(),
                [Request::Dots(_, DotsOp::Allow {revision: 2, profile, binding: received})]
                if profile == "work" && received == binding)
        ));
        let write = dots_serial(&mut app);
        assert!(matches!(key(&mut app, Key::Escape, SIZE), Next::None));
        assert!(
            matches!(open(&mut app, Command::Dots), Next::Requests(requests) if requests.is_empty())
        );
        assert!(super::dots_due(&mut app).is_none());
        settle(
            &mut app,
            Response::Dots(write, Some(Err("Not confirmed".into())), Ok(ready())),
        );
        assert!(matches!(
            super::dots_due(&mut app),
            Some(Request::Dots(_, DotsOp::Read))
        ));
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
    }

    #[compio::test]
    async fn dots_mutations_send_one_machine_request_and_refresh_after_settlement() {
        for (op, name, input, limit, result) in [
            (
                DotsOp::Allow {
                    revision: 2,
                    profile: "work".into(),
                    binding: BINDING.into(),
                },
                "dots.allow",
                json!({"payload":{"expectedRevision":2,"expectedProfile":"work","expectedBinding":BINDING}}),
                super::DOTS_WRITE_TIMEOUT,
                Err("dots.allow timed out".to_owned()),
            ),
            (
                DotsOp::Revoke(2),
                "dots.set",
                json!({"payload":{"enabled":false,"expectedRevision":2}}),
                super::DOTS_TIMEOUT,
                Ok(unready()),
            ),
        ] {
            let mut expected = [
                (name, input, limit, result.clone()),
                ("dots.get", json!({}), super::DOTS_TIMEOUT, Ok(unready())),
            ]
            .into_iter();
            let response = super::perform_dots(7, op, |name, scope, input, limit| {
                let (expected_name, expected_input, expected_limit, reply) =
                    expected.next().expect("unexpected request");
                assert_eq!(
                    (name, &scope, &input, limit),
                    (
                        expected_name,
                        &super::Scope::Machine,
                        &expected_input,
                        expected_limit
                    )
                );
                let descriptor = ycoding_protocol::OPERATIONS
                    .iter()
                    .find(|operation| operation.diagnostic_name == name)
                    .unwrap();
                assert!(
                    ycoding_protocol::domain_json::encode(
                        &descriptor.request_type,
                        &wire::encode(input),
                        4096
                    )
                    .is_ok()
                );
                std::future::ready(reply)
            })
            .await;
            assert!(expected.next().is_none());
            assert!(
                matches!(response, Response::Dots(7, Some(changed), Ok(status)) if changed == result && status == unready())
            );
        }
    }

    #[test]
    fn dots_toggle_waits_for_readiness_and_sends_the_revision() {
        let mut app = opened(Command::Dots, SIZE);
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        report_dots(&mut app, ready());
        assert!(matches!(
            &key(&mut app, Key::Enter, SIZE),
            Next::Requests(requests) if matches!(requests[..], [Request::Dots(_, DotsOp::Revoke(2))])
        ));
        assert!(matches!(key(&mut app, Key::Char('r'), SIZE), Next::None));
        let serial = dots_serial(&mut app);
        settle(
            &mut app,
            Response::Dots(serial, Some(Err("Revision conflict".into())), Ok(ready())),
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
            Next::Requests(requests) if matches!(requests[..], [Request::Dots(_, DotsOp::Read)])
        ));
        key(&mut app, Key::Escape, SIZE);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn settings_rows_explain_each_setting_in_the_description_column() {
        let app = app();
        let (canonical, _) = super::settings_items(&app, &json!({}), "");
        let (all, _) = super::settings_items(&app, &json!({}), "x");
        assert_eq!(all.len(), super::SETTINGS.len() + 21);
        for item in canonical.iter().chain(&all) {
            assert!(
                item.description
                    .as_deref()
                    .is_some_and(|text| !text.is_empty()),
                "{} explains itself",
                item.title
            );
        }
        let description = "Spinners, live-row shimmer, breathing gates and intro";
        for size in [(200, 52), (160, 48), (110, 50)] {
            let app = opened(Command::Settings, size);
            let frame = crate::view::frame(&app, size);
            let line = frame
                .lines
                .iter()
                .find(|line| line.text.contains("Animations"))
                .unwrap_or_else(|| panic!("{size:?}: the Animations row"));
            let at = line
                .text
                .find(description)
                .unwrap_or_else(|| panic!("{size:?}: {}", line.text));
            let column = crate::terminal::cell_width(&line.text[..at]);
            let label = line.text.find("Animations").unwrap() + "Animations".len();
            let label = crate::terminal::cell_width(&line.text[..label]);
            assert!(
                column >= label + 3 + 2 + 3,
                "{size:?}: the description follows the value column"
            );
            assert_eq!(
                crate::terminal::cells(line, size.0)[column]
                    .0
                    .foreground_color,
                Some(crate::dialog::SUBDUED),
                "{size:?}: descriptions are muted"
            );
        }
    }

    #[test]
    fn settings_search_finds_sandbox_with_the_execution_mode_in_force() {
        let mut app = app();
        app.autonomy["effective"]["execution"] = json!("sandboxed");
        let _ = super::open(&mut app, Command::Settings);
        for character in "sandbox".chars() {
            key(&mut app, Key::Char(character), SIZE);
        }
        let row = |app: &App| {
            render(app, SIZE)
                .lines()
                .find(|line| line.contains("Sandbox") && line.contains("Command execution mode"))
                .unwrap_or_else(|| panic!("{}", render(app, SIZE)))
                .to_owned()
        };
        assert!(row(&app).contains("Sandboxed"), "{}", row(&app));
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::Sandbox));
        assert!(matches!(app.modal, Modal::Service(_)));
        app.autonomy["effective"]["execution"] = json!("full_access");
        assert!(row(&app).contains("Full Access"), "{}", row(&app));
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
        for character in "MCP servers".chars() {
            app.press(Key::Char(character), SIZE);
        }
        app.press(Key::Enter, SIZE);
        assert!(matches!(app.modal, Modal::Mcp(_)));
    }

    fn antigravity_catalog_fixture(id: &str, name: &str) -> crate::connect::catalog::Result {
        crate::connect::catalog::Result::Ready(crate::model::ProviderCatalog {
            models: vec![
                json!({"providerID":"antigravity","id":id,"name":name,"enabled":true,"package":"antigravity-acp","variants":[{"id":"low"},{"id":"high"}]}),
            ],
            providers: vec![
                json!({"id":"antigravity","name":"Antigravity","package":"antigravity-acp"}),
            ],
        })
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
                    antigravity_catalog_fixture("fixture", "Fixture"),
                )),
            );
            assert!(app.models.iter().any(crate::model::is_antigravity));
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
            assert!(frame.contains("Connect Antigravity ACP"), "{frame}");
            assert!(frame.contains("Subscription (agy CLI)"), "{frame}");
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
                catalog::{Result, failure},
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
            assert!(render(&app, size).contains("Subscription (agy CLI)"));
            let Next::Requests(requests) = key(&mut app, Key::Enter, size) else {
                panic!("expected reload")
            };
            let [Request::Connect(crate::connect::Request::Antigravity(current))] = &requests[..]
            else {
                panic!("expected catalog reload")
            };
            assert!(!app.models.iter().any(crate::model::is_antigravity));
            settle(
                &mut app,
                Response::Connect(Antigravity(
                    ticket.clone(),
                    antigravity_catalog_fixture("stale", "Stale"),
                )),
            );
            assert!(render(&app, size).contains("Loading local models"));
            assert!(!app.models.iter().any(crate::model::is_antigravity));
            settle(
                &mut app,
                Response::Connect(Antigravity(current.clone(), Result::Missing)),
            );
            assert!(render(&app, size).contains("agy was not found"));
            assert!(!app.models.iter().any(crate::model::is_antigravity));
            assert!(matches!(key(&mut app, Key::Escape, size), Next::None));
            assert!(render(&app, size).contains("Subscription (agy CLI)"));
            for (wire, visible) in [
                (Some("antigravity.home_directory"), "backend home"),
                (Some("antigravity.timeout"), "timed out"),
                (Some("antigravity.output_limit"), "much output"),
                (Some("antigravity.invalid_listing"), "unrecognized"),
                (Some("antigravity.process_error"), "could not start"),
                (Some("antigravity.cli_failure"), "agy models exited"),
                (
                    Some("antigravity.authentication_required"),
                    "Sign in with agy",
                ),
                (
                    Some("antigravity.fixture-sensitive-diagnostic"),
                    "could not verify",
                ),
                (None, "could not verify"),
                (Some("antigravity.empty"), "No models reported by agy"),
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
                    Response::Connect(Antigravity(current.clone(), failure(wire))),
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

    fn antigravity_oauth(linked: bool) -> Response {
        let Response::Connect(crate::connect::Response::Loaded(Ok((mut integrations, mut ids)))) =
            integrations()
        else {
            panic!("expected loaded integration fixture");
        };
        integrations.push(json!({
            "id": "antigravity", "name": "Antigravity",
            "methods": [{"type": "oauth", "id": "google", "label": "Google AI Ultra plan"}],
            "connections": if linked {
                json!([{"type": "credential", "id": "cred_9", "label": "work", "active": true, "kind": "oauth", "status": "connected"}])
            } else {
                json!([])
            }
        }));
        ids.push("antigravity".into());
        Response::Connect(crate::connect::Response::Loaded(Ok((integrations, ids))))
    }

    fn agy_row(app: &mut App, size: (usize, usize)) -> Next {
        keys(app, &"agy".chars().map(Key::Char).collect::<Vec<_>>(), size);
        key(app, Key::Enter, size)
    }

    fn probe(
        app: &mut App,
        size: (usize, usize),
    ) -> std::sync::Arc<crate::connect::catalog::Ticket> {
        assert!(matches!(agy_row(app, size), Next::None));
        let Next::Requests(requests) = key(app, Key::Enter, size) else {
            panic!("expected local catalog lookup");
        };
        let [Request::Connect(crate::connect::Request::Antigravity(ticket))] = &requests[..] else {
            panic!("expected only the local catalog lookup");
        };
        ticket.clone()
    }

    #[test]
    fn antigravity_acp_row_manages_oauth_profiles_while_oauth_is_linked() {
        for size in [(40, 24), SIZE] {
            let mut app = opened(Command::Connect, size);
            settle(&mut app, antigravity_oauth(true));
            keys(
                &mut app,
                &"agy".chars().map(Key::Char).collect::<Vec<_>>(),
                size,
            );
            let list = render(&app, size);
            assert!(list.contains("Manage OA"), "{size:?}: {list}");
            assert!(!list.contains("Linked · agy"), "{size:?}: {list}");
            assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
            let frame = render(&app, size);
            assert!(frame.contains("Disconnect work"), "{size:?}: {frame}");
            assert!(
                !frame.contains("Subscription (agy CLI)"),
                "{size:?}: {frame}"
            );
            assert!(
                !frame.contains("Connect Antigravity ACP"),
                "{size:?}: {frame}"
            );
        }
    }

    #[test]
    fn oauth_linked_during_an_acp_probe_never_signals_success() {
        let mut app = opened(Command::Connect, SIZE);
        settle(&mut app, antigravity_oauth(false));
        let ticket = probe(&mut app, SIZE);
        assert!(render(&app, SIZE).contains("Loading local models"));
        settle(&mut app, antigravity_oauth(true));
        settle(
            &mut app,
            Response::Connect(crate::connect::Response::Antigravity(
                ticket,
                antigravity_catalog_fixture("fixture", "Fixture"),
            )),
        );
        assert!(!app.models.iter().any(crate::model::is_antigravity));
        assert!(matches!(app.modal, Modal::Service(_)));
        let frame = render(&app, SIZE);
        assert!(frame.contains("OAuth owns"), "{frame}");
        assert!(frame.contains("manage profiles"), "{frame}");
        assert!(matches!(key(&mut app, Key::Enter, SIZE), Next::None));
        let frame = render(&app, SIZE);
        assert!(frame.contains("Disconnect work"), "{frame}");
    }

    #[test]
    fn mixed_or_unlisted_acp_responses_never_signal_success() {
        let ready = |mixed: bool| {
            let crate::connect::catalog::Result::Ready(mut catalog) =
                antigravity_catalog_fixture("fixture", "Fixture")
            else {
                panic!("fixture is ready");
            };
            if mixed {
                catalog.models.push(json!({"providerID":"antigravity","id":"other","enabled":true,"package":"@ai-sdk/google"}));
            } else {
                catalog.providers.clear();
            }
            crate::connect::catalog::accept(
                &json!({"id":"antigravity","package":"antigravity-acp"}),
                catalog,
            )
        };
        for mixed in [true, false] {
            let mut app = opened(Command::Connect, SIZE);
            settle(&mut app, antigravity_oauth(false));
            let ticket = probe(&mut app, SIZE);
            settle(
                &mut app,
                Response::Connect(crate::connect::Response::Antigravity(ticket, ready(mixed))),
            );
            assert!(!app.models.iter().any(crate::model::is_antigravity));
            assert!(matches!(app.modal, Modal::Service(_)));
            assert!(render(&app, SIZE).contains("OAuth owns"));
        }
    }

    #[test]
    fn acp_connects_after_the_last_oauth_profile_is_removed() {
        let mut app = opened(Command::Connect, SIZE);
        settle(&mut app, antigravity_oauth(true));
        settle(&mut app, antigravity_oauth(false));
        let ticket = probe(&mut app, SIZE);
        settle(
            &mut app,
            Response::Connect(crate::connect::Response::Antigravity(
                ticket,
                antigravity_catalog_fixture("fixture", "Fixture"),
            )),
        );
        assert!(app.models.iter().any(crate::model::is_antigravity));
        assert!(matches!(app.modal, Modal::None));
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
        settle(
            &mut app,
            Response::Connect(crate::connect::Response::Antigravity(
                ticket.clone(),
                antigravity_catalog_fixture("fixture", "Fixture"),
            )),
        );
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
    fn antigravity_recheck_invalidates_only_confirmed_loss_of_inventory() {
        use crate::connect::{Response::Antigravity, catalog::failure};
        for (failed, message, linked) in [
            (
                Some("antigravity.authentication_required"),
                "Sign in with agy",
                false,
            ),
            (Some("antigravity.empty"), "No models reported", false),
            (
                Some("antigravity.invalid_listing"),
                "unrecognized model list",
                true,
            ),
            (Some("antigravity.missing"), "agy was not found", false),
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
                    antigravity_catalog_fixture("fixture", "Fixture"),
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
                Response::Connect(Antigravity(first.clone(), failure(failed))),
            );
            assert!(render(&app, SIZE).contains("Loading local models"));
            assert!(app.models.iter().any(crate::model::is_antigravity));
            settle(
                &mut app,
                Response::Connect(Antigravity(retry.clone(), failure(failed))),
            );
            assert_eq!(app.models.iter().any(crate::model::is_antigravity), linked);
            assert!(render(&app, SIZE).contains(message));
            key(&mut app, Key::Escape, SIZE);
            key(&mut app, Key::Escape, SIZE);
            assert_eq!(render(&app, SIZE).contains("Linked · agy"), linked);
        }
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
            frame.contains("Active profile") && frame.contains("Existing"),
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
                    cells.get(4).copied().unwrap_or_default().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let app = app();
        let (options, _) = crate::palette::options(&app);
        assert!(options.iter().any(|option| option.title == "Open settings"));
        let view = dialog::View::new(&options, "");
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
    fn a_left_out_settings_file_is_named_on_screen_once() {
        let mut app = app();
        let diagnostics = || {
            Response::Diagnostics(Ok(json!([{
                "path": "/work/ycoding.json",
                "reason": "invalid-json",
                "message": "every tool asks first"
            }])))
        };
        assert!(
            startup(&mut app)
                .iter()
                .any(|request| matches!(request, Request::Diagnostics))
        );
        settle(&mut app, diagnostics());
        let shown = app.actions.toast.take().expect("the file is named");
        assert!(shown.message.contains("/work/ycoding.json"));
        assert!(shown.message.contains("every tool asks first"));
        settle(&mut app, diagnostics());
        assert!(app.actions.toast.is_none());
    }

    #[test]
    fn status_names_the_model_a_running_session_uses_and_says_when_it_is_loading_or_failed() {
        let session = |id: &str, title: &str, directory: &str| json!({"id":id,"title":title,"location":{"directory":directory}});
        let mut explicit = session("ses_explicit", "Explicit work", "/loaded");
        explicit["model"] = json!({"providerID":"openai","id":"gpt","variant":"high"});
        let roots = vec![
            explicit,
            session("ses_default", "Default work", "/loaded"),
            session("ses_loading", "Loading work", "/pending"),
            session("ses_failed", "Failed work", "/broken"),
        ];
        let running = roots
            .iter()
            .map(|root| root["id"].as_str().unwrap().to_owned())
            .collect();
        let mut app = opened(Command::Status, (110, 160));
        crate::switcher::apply(
            &mut app,
            crate::switcher::Outcome::Activity(crate::switcher::Activity {
                roots,
                running: Some(running),
                waiting: Some(Default::default()),
                defaults: [
                    (
                        ("/loaded".to_owned(), None),
                        Ok(crate::switcher::Defaults {
                            model: Some(json!({"providerID":"anthropic","id":"sonnet"})),
                            agents: vec![json!({"id":"build","mode":"primary"})],
                        }),
                    ),
                    (("/broken".to_owned(), None), Err(())),
                ]
                .into(),
                ..Default::default()
            }),
        );
        let shown = render(&app, (110, 160));
        for (title, model) in [
            ("Explicit work", "openai/gpt · high"),
            ("Default work", "anthropic/sonnet · default"),
            ("Loading work", "loading default model"),
            ("Failed work", "default model failed to load"),
        ] {
            assert!(
                shown
                    .lines()
                    .any(|line| line.contains(title) && line.contains(model)),
                "{title}: {model}\n{shown}"
            );
        }
        assert!(!shown.contains("route not loaded"), "{shown}");
    }

    #[test]
    fn diagnostics_show_running_sessions_their_routes_and_when_a_reading_is_stale() {
        let mut app = app();
        app.online = true;
        let row = |app: &App, title: &str| {
            super::diagnostic_items(app)
                .into_iter()
                .find(|row| row.title == title)
                .unwrap_or_else(|| panic!("no {title} row"))
        };
        assert_eq!(row(&app, "Active workload").footer, "not read yet");
        crate::switcher::apply(
            &mut app,
            crate::switcher::Outcome::Activity(crate::switcher::Activity {
                roots: vec![json!({"id":"ses_run","title":"Release planning",
                    "model":{"providerID":"openai","id":"gpt","variant":"high"}})],
                running: Some(["ses_run".to_owned()].into()),
                waiting: Some(["ses_wait".to_owned()].into()),
                ..Default::default()
            }),
        );
        app.services.monitoring = Some(Ok(
            json!({"scope":"machine", "live":{"state":"healthy", "observedAtMs":7}}),
        ));
        assert_eq!(row(&app, "Active workload").footer, "1 running · 1 waiting");
        assert_eq!(row(&app, "Release planning").footer, "openai/gpt · high");
        assert!(
            !row(&app, "Active workload")
                .description
                .unwrap()
                .contains("stale")
        );
        assert!(row(&app, "Monitoring reading").footer.ends_with("stale"));
        app.online = false;
        assert!(
            row(&app, "Active workload")
                .description
                .unwrap()
                .contains("stale")
        );
    }

    #[test]
    fn status_items_present_monitoring_states_and_evidence() {
        let mut app = app();
        assert!(
            super::status_items(&app)
                .iter()
                .any(|row| row.title == "Operational monitoring" && row.footer == "Loading")
        );
        app.services.monitoring = Some(Ok(
            json!({"scope":"machine", "live":{"state":"stalled", "observedAtMs":7}, "historical":{"availability":"stale", "incidents":[{"metric":"work", "outcome":"failed", "atMs":5, "precedingSamples":2}]}}),
        ));
        let rows = super::status_items(&app);
        assert!(rows.iter().any(|row| row.title == "Live"
            && row.details.iter().any(|detail| detail.contains("stalled"))));
        assert!(rows.iter().any(|row| {
            row.title == "Incident"
                && row
                    .details
                    .iter()
                    .any(|detail| detail.contains("preceding samples: 2"))
        }));
    }

    #[test]
    fn status_renders_searchable_operational_metric_evidence() {
        let size = (110, 50);
        let mut app = app();
        let _ = super::open(&mut app, Command::Status);
        app.services.monitoring = Some(Ok(json!({
            "scope": "machine", "live": {"state": "healthy", "observedAtMs": 30},
            "historical": {"availability": "fresh", "rows": [{
              "metric": "snapshot_lookup", "unit": "microseconds", "cohort": "warm",
              "lastObservedAtMs": 29, "samples": 12, "failures": 1, "mean": 42
            }]}
        })));
        for character in "snapshot_lookup".chars() {
            app.press(Key::Char(character), size);
        }
        let screen = render(&app, size);
        assert!(screen.contains("cohort: warm"));
        let details = super::status_items(&app)
            .into_iter()
            .find(|row| row.keywords.contains("snapshot_lookup"))
            .unwrap()
            .details
            .join(" ");
        assert!(details.contains("last observed: 1970-01-01 00:00:00Z"));
        assert!(details.contains("retained samples: 12"));
        assert!(!details.contains("metric:"));
        assert!(screen.contains("Snapshot lookup"), "{screen}");
    }

    #[test]
    fn status_search_leaves_out_metrics_that_do_not_match() {
        let size = (110, 50);
        let mut app = app();
        let _ = super::open(&mut app, Command::Status);
        app.services.monitoring = Some(Ok(json!({
            "scope": "machine", "live": {"state": "healthy", "observedAtMs": 30},
            "historical": {"availability": "fresh", "version": "0.4.7", "build": "native",
              "runtimeGeneration": "rg_1", "rows": [{
              "metric": "projection_work_micros", "unit": "microseconds", "samples": 3
            }]}
        })));
        for character in "round trip".chars() {
            app.press(Key::Char(character), size);
        }
        let screen = render(&app, size);
        assert!(screen.contains("Round trip"), "{screen}");
        assert!(!screen.contains("Projection work"), "{screen}");
        assert!(!screen.contains("rg_1"), "{screen}");
    }

    #[test]
    fn management_pages_show_their_cards_and_unreported_readings() {
        let size = (110, 50);
        let status = render(&opened(Command::Status, size), size);
        for expected in ["Runtime diagnostics", "Projection delay", "not reported"] {
            assert!(status.contains(expected), "{expected}\n{status}");
        }
        let dots = render(&opened(Command::Dots, size), size);
        for expected in ["LINKED ASSISTANT", "Integration settings", "esc close"] {
            assert!(dots.contains(expected), "{expected}\n{dots}");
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

    #[test]
    fn runtime_monitor_records_real_samples_and_never_invents_values() {
        let mut app = app();
        let initial = super::status_items(&app);
        for title in ["Round trip", "RSS", "CPU"] {
            let row = initial.iter().find(|row| row.title == title).unwrap();
            assert_eq!(row.footer, "No sample");
            assert_eq!(row.description.as_deref(), Some("—"));
        }

        app.services.monitor.record_from_monitoring(
            &json!({
                "live": {
                    "observedAtMs": 100,
                    "roundTripMs": 22.0,
                    "rssMb": 256.0,
                    "cpuPct": 4.5
                }
            }),
            None,
        );
        app.services.monitor.record_from_monitoring(
            &json!({
                "live": {
                    "observedAtMs": 200,
                    "roundTripMs": 44.0,
                    "rssBytes": 402_653_184,
                    "cpuPct": 6.8
                }
            }),
            None,
        );
        let sampled = super::status_items(&app);
        let rtt = sampled
            .iter()
            .find(|row| row.title == "Round trip")
            .unwrap();
        assert_eq!(rtt.footer, "44.0 ms");
        assert_eq!(rtt.description.as_deref(), Some("▁█"));
        let rss = sampled.iter().find(|row| row.title == "RSS").unwrap();
        assert_eq!(rss.footer, "384 MB");
        let cpu = sampled.iter().find(|row| row.title == "CPU").unwrap();
        assert_eq!(cpu.footer, "6.8%");
    }

    #[test]
    fn status_dialog_opens_runtime_diagnostics_from_monitor_action() {
        let size = (110, 50);
        let mut app = app();
        let _ = super::open(&mut app, Command::Status);
        for ch in "Debug snapshot".chars() {
            app.press(Key::Char(ch), size);
        }
        app.press(Key::Enter, size);
        assert!(matches!(
            &app.modal,
            Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Debug { .. })
        ));
    }

    #[test]
    fn settings_cycles_graphics_mode_without_local_quota_shadow() {
        let mut app = app();
        let mut values = json!({});
        let (items, rows) = super::settings_items(&app, &values, "Graphics mode");
        let graphics_pos = items
            .iter()
            .position(|item| item.title == "Graphics mode")
            .expect("Graphics mode row");
        assert_eq!(items[graphics_pos].footer, "kitty");
        let super::SettingRow::Value(graphics_index) = rows[graphics_pos] else {
            panic!("expected value setting row");
        };
        super::change(&mut app, &mut values, graphics_index, 1);
        assert_eq!(values["terminal"]["graphics"], json!("text"));

        let (quota_items, quota_rows) = super::settings_items(&app, &values, "Quota refresh");
        let quota_pos = quota_items
            .iter()
            .position(|item| item.title == "Quota refresh")
            .expect("Quota refresh row");
        assert_eq!(quota_rows[quota_pos], super::SettingRow::QuotaRefresh);
        assert_eq!(quota_items[quota_pos].footer, "Not loaded");
        assert!(values.get("usage").is_none());
    }

    #[test]
    fn office_settings_cycle_reset_and_open_office_floor() {
        let mut app = app();
        let mut values = json!({});
        let (canonical, _) = super::settings_items(&app, &values, "");
        for title in [
            "Start view",
            "Character labels",
            "Follow selected character",
            "Speech bubbles",
            "Rendering quality",
            "Open Office floor",
            "Reset Office defaults",
        ] {
            assert!(
                canonical.iter().any(|item| item.title == title),
                "missing canonical Office setting row: {title}"
            );
        }

        let cycle = |app: &mut App, values: &mut Value, title: &str, dir: i32| {
            let (items, rows) = super::settings_items(app, values, title);
            let pos = items
                .iter()
                .position(|item| item.title == title)
                .unwrap_or_else(|| panic!("missing setting {title}"));
            let super::SettingRow::Value(index) = rows[pos] else {
                panic!("expected value row for {title}");
            };
            super::change(app, values, index, dir);
        };

        cycle(&mut app, &mut values, "Start view", 1);
        cycle(&mut app, &mut values, "Character labels", -1);
        cycle(&mut app, &mut values, "Follow selected character", -1);
        cycle(&mut app, &mut values, "Speech bubbles", 1);
        cycle(&mut app, &mut values, "Rendering quality", 1);

        assert_eq!(values["office"]["start_view"], json!("office"));
        assert_eq!(values["office"]["labels"], json!(false));
        assert_eq!(values["office"]["follow"], json!(false));
        assert_eq!(values["office"]["bubbles"], json!("excerpt"));
        assert_eq!(values["office"]["quality"], json!("battery"));

        let (updated, _) = super::settings_items(&app, &values, "office");
        let footer_of = |title: &str| {
            updated
                .iter()
                .find(|item| item.title == title)
                .map(|item| item.footer.as_str())
        };
        assert_eq!(footer_of("Start view"), Some("office"));
        assert_eq!(footer_of("Character labels"), Some("off"));
        assert_eq!(footer_of("Follow selected character"), Some("off"));
        assert_eq!(footer_of("Speech bubbles"), Some("completed text"));
        assert_eq!(footer_of("Rendering quality"), Some("battery saver"));

        let mut app = opened(Command::Settings, SIZE);
        for ch in "Reset Office defaults".chars() {
            app.press(Key::Char(ch), SIZE);
        }
        app.press(Key::Enter, SIZE);
        let Modal::Service(dialog) = &app.modal else {
            panic!("settings closed after Office reset");
        };
        let Dialog::Settings { values, .. } = dialog.as_ref() else {
            panic!("settings dialog replaced after Office reset");
        };
        assert_eq!(values["office"]["start_view"], json!("conversation"));
        assert_eq!(values["office"]["labels"], json!(true));
        assert_eq!(values["office"]["follow"], json!(true));
        assert_eq!(values["office"]["bubbles"], json!("status"));
        assert_eq!(values["office"]["quality"], json!("standard"));

        let mut app = opened(Command::Settings, SIZE);
        for ch in "Open Office floor".chars() {
            app.press(Key::Char(ch), SIZE);
        }
        app.press(Key::Enter, SIZE);
        assert!(
            matches!(app.modal, Modal::Swarm(_)),
            "Open Office floor should transition directly to Team/Office"
        );
        let rendered = crate::view::frame(&app, SIZE)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("Office"), "{rendered}");
    }

    #[compio::test]
    async fn quota_refresh_reads_writes_rejects_unconfirmed_and_handles_denial() {
        let mut app = app();
        app.online = true;

        let next = super::open(&mut app, Command::Settings);
        let Next::Requests(requests) = next else {
            panic!("opening settings online should fetch runtime quota refresh interval");
        };
        let [Request::QuotaRefreshGet(read_serial)] = requests.as_slice() else {
            panic!("expected Request::QuotaRefreshGet, got {requests:?}");
        };
        assert_eq!(
            super::quota_refresh_footer(&app.services),
            "Loading",
            "must never display an invented default before runtime reports"
        );

        let read_response =
            super::perform_quota_refresh(*read_serial, None, |name, scope, input, limit| {
                assert_eq!(name, "providerUsage.refreshInterval.get");
                assert_eq!(scope, super::Scope::Machine);
                assert_eq!(input, json!({}));
                assert_eq!(limit, super::DOTS_TIMEOUT);
                let descriptor = ycoding_protocol::OPERATIONS
                    .iter()
                    .find(|operation| operation.diagnostic_name == name)
                    .expect("providerUsage.refreshInterval.get descriptor");
                assert!(
                    ycoding_protocol::domain_json::encode(
                        &descriptor.request_type,
                        &wire::encode(input),
                        4096
                    )
                    .is_ok()
                );
                std::future::ready(Ok(json!({
                    "refresh_interval_seconds": 300,
                    "configured": false
                })))
            })
            .await;
        settle(&mut app, read_response);
        assert_eq!(super::quota_refresh_footer(&app.services), "5 min");

        let status_quota = super::status_items(&app)
            .into_iter()
            .find(|row| row.title == "Quota refresh")
            .expect("Status Quota refresh row");
        assert_eq!(status_quota.footer, "5 min");

        for ch in "Quota refresh".chars() {
            let _ = key(&mut app, Key::Char(ch), SIZE);
        }
        let next = key(&mut app, Key::Right, SIZE);
        let Next::Requests(requests) = next else {
            panic!("cycling Quota refresh should issue providerUsage.refreshInterval.set");
        };
        let [Request::QuotaRefreshSet(write_serial, 600)] = requests.as_slice() else {
            panic!("expected Request::QuotaRefreshSet(_, 600), got {requests:?}");
        };
        assert_eq!(super::quota_refresh_footer(&app.services), "Saving…");

        let unconfirmed =
            super::perform_quota_refresh(*write_serial, Some(600), |name, scope, input, limit| {
                assert_eq!(name, "providerUsage.refreshInterval.set");
                assert_eq!(scope, super::Scope::Machine);
                assert_eq!(input, json!({"payload": {"refresh_interval_seconds": 600}}));
                assert_eq!(limit, super::DOTS_WRITE_TIMEOUT);
                let descriptor = ycoding_protocol::OPERATIONS
                    .iter()
                    .find(|operation| operation.diagnostic_name == name)
                    .expect("providerUsage.refreshInterval.set descriptor");
                assert!(
                    ycoding_protocol::domain_json::encode(
                        &descriptor.request_type,
                        &wire::encode(input),
                        4096
                    )
                    .is_ok()
                );
                std::future::ready(Ok(json!({
                    "refresh_interval_seconds": 300,
                    "configured": true
                })))
            })
            .await;
        assert!(matches!(
            unconfirmed,
            Response::QuotaRefresh(_, Some(600), Err(_))
        ));
        settle(&mut app, unconfirmed);
        assert_eq!(
            super::quota_refresh_footer(&app.services),
            "5 min",
            "unconfirmed write must preserve last reported runtime value"
        );

        let next = key(&mut app, Key::Right, SIZE);
        let Next::Requests(requests) = next else {
            panic!("retry after unconfirmed write should issue set");
        };
        let [Request::QuotaRefreshSet(ok_serial, 600)] = requests.as_slice() else {
            panic!("expected Request::QuotaRefreshSet(_, 600), got {requests:?}");
        };
        let confirmed = super::perform_quota_refresh(*ok_serial, Some(600), |_, _, _, _| {
            std::future::ready(Ok(json!({
                "refresh_interval_seconds": 600,
                "configured": true
            })))
        })
        .await;
        settle(&mut app, confirmed);
        assert_eq!(super::quota_refresh_footer(&app.services), "10 min");

        let next = key(&mut app, Key::Right, SIZE);
        let Next::Requests(requests) = next else {
            panic!("cycling from 600s should request 1800s");
        };
        let [Request::QuotaRefreshSet(denied_serial, 1_800)] = requests.as_slice() else {
            panic!("expected Request::QuotaRefreshSet(_, 1800), got {requests:?}");
        };
        let denied = super::perform_quota_refresh(*denied_serial, Some(1_800), |_, _, _, _| {
            std::future::ready(Err(
                "Remote clients cannot change the provider quota refresh interval.".to_owned(),
            ))
        })
        .await;
        settle(&mut app, denied);
        assert_eq!(
            super::quota_refresh_footer(&app.services),
            "10 min",
            "denied write must preserve last reported runtime value"
        );
        assert!(
            app.actions.toast.as_ref().is_some_and(|toast| toast
                .message
                .contains("Remote clients cannot change the provider quota refresh interval")),
            "denial must surface a visible toast"
        );

        let mut called = false;
        let out_of_range = super::perform_quota_refresh(99, Some(0), |_, _, _, _| {
            called = true;
            std::future::ready(Ok(json!({})))
        })
        .await;
        assert!(
            !called,
            "out-of-range interval must fail before calling backend"
        );
        assert!(matches!(
            out_of_range,
            Response::QuotaRefresh(99, Some(0), Err(_))
        ));
    }

    #[test]
    fn runtime_monitor_supports_live_sample_polling_and_clear_path() {
        let size = (110, 50);
        let mut app = app();
        app.online = true;

        let next = super::open(&mut app, Command::Status);
        let Next::Requests(requests) = next else {
            panic!("opening status should request monitoring");
        };
        let serial = requests
            .iter()
            .find_map(|req| match req {
                Request::Monitoring(serial) => Some(*serial),
                _ => None,
            })
            .expect("initial Request::Monitoring");
        assert!(super::monitor_refresh_at(&app).is_none());

        settle(
            &mut app,
            Response::Monitoring(
                serial,
                Ok(json!({
                    "live": {
                        "observedAtMs": 100,
                        "rssMb": 256.0,
                        "cpuPct": 4.2
                    }
                })),
                Some(18.4),
            ),
        );
        assert_eq!(app.services.monitor.len(), 1);
        assert!(super::monitor_refresh_at(&app).is_some());
        let sampled = super::status_items(&app);
        let rtt = sampled
            .iter()
            .find(|row| row.title == "Round trip")
            .expect("Round trip row");
        assert_eq!(rtt.footer, "18.4 ms");

        app.services.monitoring_refresh_at =
            Some(Instant::now().checked_sub(Duration::from_secs(1)).unwrap());
        let due = super::monitor_due(&mut app);
        let Some(Request::Monitoring(poll_serial)) = due else {
            panic!("expected due monitoring poll request");
        };
        assert_ne!(poll_serial, serial);
        assert!(super::monitor_due(&mut app).is_none());

        settle(
            &mut app,
            Response::Monitoring(
                poll_serial,
                Ok(json!({
                    "live": {
                        "observedAtMs": 200,
                        "rssMb": 300.0,
                        "cpuPct": 5.0
                    }
                })),
                Some(24.0),
            ),
        );
        assert_eq!(app.services.monitor.len(), 2);

        for ch in "Sample monitor".chars() {
            let _ = key(&mut app, Key::Char(ch), size);
        }
        let manual = key(&mut app, Key::Enter, size);
        let Next::Requests(manual_reqs) = manual else {
            panic!("Sample monitor action should emit Request::Monitoring");
        };
        let [Request::Monitoring(manual_serial)] = manual_reqs.as_slice() else {
            panic!("expected single Request::Monitoring, got {manual_reqs:?}");
        };
        settle(
            &mut app,
            Response::Monitoring(
                *manual_serial,
                Ok(json!({"live": {"rssMb": 310.0, "cpuPct": 5.5}})),
                Some(15.2),
            ),
        );
        assert_eq!(app.services.monitor.len(), 3);

        let _ = super::open(&mut app, Command::Status);
        for ch in "Clear monitor history".chars() {
            let _ = key(&mut app, Key::Char(ch), size);
        }
        let _ = key(&mut app, Key::Enter, size);
        assert_eq!(app.services.monitor.len(), 0);
        let cleared = super::status_items(&app);
        for title in ["Round trip", "RSS", "CPU"] {
            let row = cleared.iter().find(|row| row.title == title).unwrap();
            assert_eq!(row.footer, "No sample");
            assert_eq!(row.description.as_deref(), Some("—"));
        }

        super::monitor_disconnected(&mut app);
        assert!(super::monitor_refresh_at(&app).is_none());
        assert!(super::monitor_due(&mut app).is_none());
    }

    #[test]
    fn settings_exposes_voice_and_audio_with_no_session_and_routes_to_voice_modal() {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/settings-no-session".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = true;
        app.capabilities = crate::meeting::Capabilities::from_value(json!({
            "voice_enabled": true,
            "voice_configured": true,
            "voice_provider": "openai",
            "voice_profile": "work-openai",
        }));
        assert!(app.id.is_none());

        let expected_route = app.voice.route_summary(&app.capabilities);
        let _ = super::open(&mut app, Command::Settings);
        for ch in "voice".chars() {
            let next = super::key(&mut app, Key::Char(ch), SIZE);
            assert!(matches!(next, Next::None));
        }
        let rendered = render(&app, SIZE);
        assert!(rendered.contains("Voice & audio"), "{rendered}");
        if !expected_route.is_empty() {
            assert!(rendered.contains(&expected_route), "{rendered}");
        }
        assert!(matches!(super::key(&mut app, Key::Left, SIZE), Next::None));
        assert!(matches!(super::key(&mut app, Key::Right, SIZE), Next::None));
        assert!(matches!(app.modal, Modal::Service(_)));

        let next = super::key(&mut app, Key::Enter, SIZE);
        assert!(matches!(next, Next::Voice));
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn status_plugins_row_does_not_fabricate_zero_loaded_and_opens_read_only_inspector() {
        let mut app = opened(Command::Status, SIZE);
        let initial = render(&app, SIZE);
        assert!(initial.contains("Plugins"), "{initial}");
        assert!(
            !initial.contains("0 loaded"),
            "Status must not fabricate 0 loaded before plugin.list settles:\n{initial}"
        );

        for ch in "Plugins".chars() {
            let _ = key(&mut app, Key::Char(ch), SIZE);
        }
        let next = key(&mut app, Key::Enter, SIZE);
        assert!(matches!(next, Next::Requests(_)));
        let plugins_view = render(&app, SIZE);
        assert!(plugins_view.contains("Plugins"), "{plugins_view}");
        assert!(!plugins_view.contains("Status"), "{plugins_view}");
    }

    #[test]
    fn status_displays_real_plugin_inventory_and_opens_plugins_page() {
        let mut app = app();
        let next = super::open(&mut app, Command::Status);
        let Next::Requests(requests) = next else {
            panic!("Status should request telemetry, diagnostics, monitoring and plugins");
        };
        let plugin_serial = requests
            .iter()
            .find_map(|request| match request {
                Request::Plugins(serial) => Some(*serial),
                _ => None,
            })
            .expect("Status open must request plugin.list");

        let decoded = super::decode_plugins(&json!([
            {
                "id": "ycoding.scrap",
                "kind": "builtin",
                "tools": ["scrap.open", "scrap.save"]
            },
            {
                "id": "acme.lint",
                "kind": "extension",
                "tools": ["lint.check"]
            }
        ]))
        .expect("valid plugin.list payload");
        settle(&mut app, Response::Plugins(plugin_serial, Ok(decoded)));

        let rendered = render(&app, SIZE);
        assert!(rendered.contains("Plugins"), "{rendered}");
        assert!(rendered.contains("2 loaded · 3 tools"), "{rendered}");
        assert!(!rendered.contains("0 loaded"), "{rendered}");

        for ch in "Plugins".chars() {
            let _ = key(&mut app, Key::Char(ch), SIZE);
        }
        let opened = key(&mut app, Key::Enter, SIZE);
        assert!(matches!(opened, Next::Requests(_)));
        assert!(matches!(
            &app.modal,
            Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Plugins(_))
        ));
    }

    #[test]
    fn settings_search_finds_live_control() {
        let app = app();
        let (items, rows) = super::settings_items(&app, &serde_json::Value::Null, "live control");
        assert!(items.iter().any(|item| item.title == "Live control"));
        assert_eq!(items.len(), rows.len());
    }

    #[test]
    fn a_plugin_row_never_holds_a_part_of_an_id() {
        assert_eq!(
            super::plugin_row("ycoding.system-prompt.openai", Some(&[])),
            "0 tools · system-prompt"
        );
        assert_eq!(super::plugin_row("ycoding.wellknown", Some(&[])), "0 tools");
        assert!(super::plugin_row("acme.deploy", Some(&[])).ends_with("acme.deploy"));
        assert_eq!(
            super::plugin_row("com.northwind.tools.deploy", Some(&[])),
            "0 tools · com.northwi…tools.deploy"
        );
        assert_ne!(
            super::plugin_row("com.northwind.tools.deploy", Some(&[])),
            super::plugin_row("org.contoso.tools.deploy-x", Some(&[]))
        );
    }

    #[test]
    fn plugins_page_searches_renders_details_and_stays_read_only_across_widths() {
        let mut app = app();
        let Next::Requests(requests) = super::open(&mut app, Command::Plugins) else {
            panic!("Command::Plugins should request plugin.list");
        };
        let [Request::Plugins(serial)] = requests.as_slice() else {
            panic!("expected single Request::Plugins, got {requests:?}");
        };
        let decoded = super::decode_plugins(&json!([
            {
                "id": "ycoding.scrap",
                "kind": "builtin",
                "tools": ["scrap.open", "scrap.save"]
            },
            {
                "id": "acme.deploy",
                "kind": "extension",
                "tools": ["deploy.preview", "deploy.status"]
            },
            {
                "id": "acme.unreported",
                "kind": "extension"
            },
            {
                "id": "acme.empty",
                "kind": "extension",
                "tools": []
            }
        ]))
        .expect("decoded plugin.list array");
        settle(&mut app, Response::Plugins(*serial, Ok(decoded)));

        let wide_size = (114, 50);
        let narrow_size = (110, 50);

        let wide = render(&app, wide_size);
        assert!(wide.contains("Plugins"), "{wide}");
        assert!(wide.contains("ycoding.scrap"), "{wide}");
        assert!(wide.contains("acme.deploy"), "{wide}");
        assert!(wide.contains("Unreported"), "{wide}");
        assert!(wide.contains("tools not listed"), "{wide}");
        assert!(wide.contains("acme.empty"), "{wide}");
        assert!(wide.contains("0 tools"), "{wide}");
        assert!(wide.contains("Built-in"), "{wide}");
        assert!(wide.contains("Read-only"), "{wide}");
        assert!(wide.contains("scrap.open"), "{wide}");

        for ch in "acme.unreported".chars() {
            assert!(matches!(
                key(&mut app, Key::Char(ch), wide_size),
                Next::None
            ));
        }
        let unreported_wide = render(&app, wide_size);
        assert!(unreported_wide.contains("Not listed"), "{unreported_wide}");
        assert!(
            !unreported_wide.contains("Supplied tools (0)"),
            "{unreported_wide}"
        );

        let _ = super::open(&mut app, Command::Plugins);
        for ch in "deploy.preview".chars() {
            assert!(matches!(
                key(&mut app, Key::Char(ch), wide_size),
                Next::None
            ));
        }
        let filtered = render(&app, wide_size);
        assert!(filtered.contains("acme.deploy"), "{filtered}");
        assert!(filtered.contains("deploy.preview"), "{filtered}");
        assert!(filtered.contains("deploy.status"), "{filtered}");
        assert!(!filtered.contains("ycoding.scrap"), "{filtered}");

        let narrow_list = render(&app, narrow_size);
        assert!(narrow_list.contains("acme.deploy"), "{narrow_list}");
        assert!(!narrow_list.contains("Read-only"), "{narrow_list}");
        assert!(matches!(key(&mut app, Key::Enter, narrow_size), Next::None));
        let narrow_110_detail = render(&app, narrow_size);
        assert!(
            narrow_110_detail.contains("Plugin: acme.deploy"),
            "{narrow_110_detail}"
        );
        assert!(
            narrow_110_detail.contains("Extension"),
            "{narrow_110_detail}"
        );
        assert!(
            narrow_110_detail.contains("Read-only"),
            "{narrow_110_detail}"
        );
        assert!(
            narrow_110_detail.contains("deploy.preview"),
            "{narrow_110_detail}"
        );
        assert!(
            narrow_110_detail.contains("deploy.status"),
            "{narrow_110_detail}"
        );
        assert!(matches!(
            key(&mut app, Key::Escape, narrow_size),
            Next::None
        ));

        assert!(matches!(key(&mut app, Key::Enter, (80, 24)), Next::None));
        let narrow_detail = render(&app, (80, 24));
        assert!(
            narrow_detail.contains("Plugin: acme.deploy"),
            "{narrow_detail}"
        );
        assert!(narrow_detail.contains("Extension"), "{narrow_detail}");
        assert!(narrow_detail.contains("Read-only"), "{narrow_detail}");
        assert!(narrow_detail.contains("deploy.preview"), "{narrow_detail}");
        assert!(narrow_detail.contains("deploy.status"), "{narrow_detail}");
        assert!(matches!(
            key(&mut app, Key::Char(' '), (80, 24)),
            Next::None
        ));
        assert!(matches!(key(&mut app, Key::Escape, (80, 24)), Next::None));
        assert!(matches!(
            &app.modal,
            Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Plugins(_))
        ));
        assert!(matches!(key(&mut app, Key::Escape, (80, 24)), Next::None));
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn plugins_decode_protects_paths_and_secrets_and_retries_on_error() {
        let decoded = super::decode_plugins(&json!([
            {
                "id": "acme.safe",
                "kind": "extension",
                "tools": [
                    "safe.tool",
                    "rel/path.tool",
                    "dir\\tool",
                    "/Users/alice/private/tool.sh",
                    "~/secret/bin",
                    "https://internal.local/token=abc",
                    "bad\ntool",
                    "bad\x1btool",
                    "sk-live-secret-token",
                    "ghp_secret123456",
                    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.sig",
                    "safe.tool"
                ],
                "path": "/Users/alice/.ycoding/plugins/acme",
                "secret": "sk-live-secret-token"
            },
            {
                "id": "acme.unreported",
                "kind": "extension"
            },
            {
                "id": "acme.empty",
                "kind": "extension",
                "tools": []
            },
            {
                "id": "rel/bad-plugin",
                "kind": "extension",
                "tools": ["ignored.tool"]
            },
            {
                "id": "/Users/alice/bad-path-plugin",
                "kind": "extension",
                "tools": ["ignored.tool"]
            }
        ]))
        .expect("sanitized plugins");
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[0].id, "acme.safe");
        assert_eq!(decoded[0].tools, Some(vec!["safe.tool".to_owned()]));
        assert_eq!(decoded[1].id, "acme.unreported");
        assert_eq!(decoded[1].tools, None);
        assert_eq!(decoded[2].id, "acme.empty");
        assert_eq!(decoded[2].tools, Some(Vec::new()));

        let mut app = app();
        let Next::Requests(requests) = super::open(&mut app, Command::Plugins) else {
            panic!("expected Request::Plugins");
        };
        let [Request::Plugins(serial)] = requests.as_slice() else {
            panic!("expected single Request::Plugins");
        };
        settle(
            &mut app,
            Response::Plugins(*serial, Err("plugin.list unavailable".into())),
        );
        let failed = render(&app, SIZE);
        assert!(failed.contains("Could not load plugins"), "{failed}");
        assert!(failed.contains("Press r to retry."), "{failed}");
        assert!(!failed.contains("/Users/alice"), "{failed}");
        assert!(!failed.contains("sk-live-secret-token"), "{failed}");

        let retry = key(&mut app, Key::Char('r'), SIZE);
        assert!(
            matches!(retry, Next::Requests(reqs) if matches!(reqs.as_slice(), [Request::Plugins(_)]))
        );
    }

    #[test]
    fn status_and_plugins_show_no_runtime_leftover_and_no_cut_hint() {
        let mut app = app();
        assert!(
            super::status_items(&app)
                .iter()
                .all(|item| item.title != "Bun")
        );
        let Next::Requests(requests) = super::open(&mut app, Command::Plugins) else {
            panic!("Command::Plugins should request plugin.list");
        };
        let [Request::Plugins(serial)] = requests.as_slice() else {
            panic!("expected single Request::Plugins, got {requests:?}");
        };
        let decoded = super::decode_plugins(&json!([
            {"id": "ycoding.scrap", "kind": "builtin", "tools": ["scrap.open"]}
        ]))
        .expect("valid plugin.list payload");
        settle(&mut app, Response::Plugins(*serial, Ok(decoded)));
        let rendered = render(&app, (140, 42));
        assert!(
            rendered.contains("read-only \u{b7} configured via plugins"),
            "{rendered}"
        );
        assert_eq!(
            rendered.matches("enter detai").count(),
            rendered.matches("enter details").count(),
            "{rendered}"
        );
    }
}

#[cfg(test)]
mod monitoring_presentation_tests {
    use serde_json::json;
    use ycoding_client::monitoring::lines;

    #[test]
    fn reports_live_history_and_missing_optional_values() {
        let lines = lines(&json!({"scope":"machine", "live":{"state":"stalled", "observedAtMs":12}, "historical":{"availability":"stale", "rows":[{"metric":"queue", "samples":3, "mean":2.0, "unit":"ms"}]}, "provider":{"availability":"fresh", "completed":2}})).join("\n");
        assert!(lines.contains("state: stalled"));
        assert!(lines.contains("availability: stale"));
        assert!(lines.contains("retained samples: 3"));
        assert!(lines.contains("unit: ms"));
        assert!(lines.contains("completed: 2"));
        assert!(!lines.contains("failed:"));
        assert!(lines.contains("Incident count: 0"));
        assert!(!lines.contains("p95:"));
        assert!(!lines.contains("non-OK samples:"));
    }

    #[test]
    fn unavailable_history_does_not_invent_counts() {
        let lines = lines(&json!({"scope":"machine", "live":{"state":"healthy", "observedAtMs":1}, "historical":{"availability":"unavailable"}})).join("\n");
        assert!(lines.contains("state: healthy"));
        assert!(lines.contains("availability: unavailable"));
        assert!(!lines.contains("count:"));
    }
}
