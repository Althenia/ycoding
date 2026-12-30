use crate::{
    account::{self, Body, note, say},
    chrome::{ERROR, LABEL},
    dialog::{self, PANEL, Panel, TEXT, style},
    pages::{self, PageId},
    palette::Command,
    services::{Dialog, Next, Request},
    session::{App, Modal},
    terminal::{Editor, Key},
    wire::{self, field},
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use ycoding_client::{Client, Scope};

pub(crate) mod backend;
mod settings_pages;
#[cfg(test)]
mod tests;

use backend::Choice;

static SERIAL: AtomicU64 = AtomicU64::new(1);

const DISCONNECTED: &str = "Disconnected from the runtime. Nothing cached is shown.";
const RECHECK: &str = "Reconnecting to the runtime. Try again in a moment.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    Meetings,
    Machine,
    Privacy,
    Source,
    Recaps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Meetings,
    Recaps,
    Recap,
    Machine,
    Privacy,
    Source,
    Setting(PageId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Topic {
    Recaps,
    Recap,
    Grants,
    Saved,
    Removed,
    Defaults,
    DefaultsSaved,
    Switches,
    SwitchesSaved,
}

#[derive(Debug)]
pub(crate) struct Job {
    pub(crate) serial: u64,
    pub(crate) topic: Topic,
    pub(crate) operation: &'static str,
    pub(crate) scope: Scope,
    pub(crate) input: Value,
}

#[derive(Default)]
enum Read {
    #[default]
    Idle,
    Loading(u64),
    Ready(Value),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    Source,
    Microphone,
    Language,
    Follow,
    Restore,
    Live,
    Recaps,
    Recap(usize),
    Close,
    Runtime,
    Awake,
    Remote,
    Pair,
    Revoke,
    Settings(&'static str),
    Saved(usize),
    Use(Choice),
    Add,
    Flag(&'static str, &'static str, bool),
    Cycle(&'static [&'static str], &'static [&'static str]),
    Default(&'static str),
    Reset,
    Updates,
    Connection,
    Quota,
    Run(Command),
    Leave(settings_pages::Leave),
    Page(PageId),
    Switch(&'static str),
    DefaultAgent,
    Global(&'static str, &'static str),
}

pub(crate) struct Controls {
    view: View,
    root: View,
    selected: usize,
    scroll: usize,
    recaps: Read,
    recap: Read,
    recap_id: Option<String>,
    recap_title: String,
    grants: Read,
    saved: Read,
    removing: Option<String>,
    notice: Option<String>,
    adding: Option<Editor>,
    frame: pages::Frame,
    defaults: Read,
    details: bool,
    confirm_access: bool,
    switches: Read,
}

impl Controls {
    pub(crate) fn reviewed_recap(&self) -> Option<&str> {
        if self.view != View::Recap || self.frame.on_list || !matches!(self.recap, Read::Ready(_)) {
            return None;
        }
        self.recap_id.as_deref()
    }

    pub(crate) fn destination(&self) -> &'static str {
        match self.view {
            View::Recaps => "recaps",
            View::Recap => "recap",
            View::Source => "start",
            other => crate::session::destinations::preference_id(page_id(other)),
        }
    }
}

struct Meeting {
    source: &'static str,
    include_mic: bool,
    language: Option<&'static str>,
    follow: bool,
}

fn meeting(app: &App) -> Meeting {
    let value = app.settings.snapshot();
    let value = &value["meeting"];
    Meeting {
        source: if value["source"] == "system-audio" {
            "system-audio"
        } else {
            "meet-tab"
        },
        include_mic: value["include_mic"] == true,
        language: match value["language"].as_str() {
            Some("en") => Some("en"),
            Some("th") => Some("th"),
            _ => None,
        },
        follow: value["follow"] != false,
    }
}

pub(crate) fn capture_summary(app: &App) -> String {
    let value = meeting(app);
    let source = if value.source == "system-audio" {
        "System audio"
    } else {
        "Meet tab"
    };
    let mic = if value.include_mic {
        "mic on"
    } else {
        "mic off"
    };
    format!("{source} · {mic}")
}

pub(crate) fn follow_transcript(app: &App) -> bool {
    meeting(app).follow
}

pub(crate) fn transcript_language(app: &App) -> Option<&'static str> {
    meeting(app).language
}

pub(crate) fn capture_defaults(app: &App) -> (&'static str, bool) {
    let value = meeting(app);
    (value.source, value.include_mic)
}

pub(crate) fn open(app: &mut App, start: Start) -> Next {
    let view = match start {
        Start::Meetings => View::Meetings,
        Start::Machine => View::Machine,
        Start::Privacy => View::Privacy,
        Start::Source => View::Source,
        Start::Recaps => View::Recaps,
    };
    show(app, view, pages::Frame::default())
}

pub(crate) fn open_page(app: &mut App, id: PageId) -> Next {
    if id == PageId::Account {
        return account::open(app, account::Start::Devices);
    }
    show(app, view_of(id), pages::Frame::default())
}

pub(crate) fn open_list(app: &mut App, current: PageId) -> Next {
    let view = match current {
        PageId::Account => View::Setting(PageId::Appearance),
        id => view_of(id),
    };
    show(app, view, pages::listed(current))
}

fn view_of(id: PageId) -> View {
    match id {
        PageId::Meetings => View::Meetings,
        PageId::Machine => View::Machine,
        PageId::Privacy => View::Privacy,
        id => View::Setting(id),
    }
}

fn page_id(view: View) -> PageId {
    match view {
        View::Meetings | View::Recaps | View::Recap => PageId::Meetings,
        View::Machine | View::Source => PageId::Machine,
        View::Privacy => PageId::Privacy,
        View::Setting(id) => id,
    }
}

fn go_page(app: &mut App, controls: &mut Controls, id: PageId) -> Next {
    if id == PageId::Account {
        return account::open(app, account::Start::Devices);
    }
    controls.root = view_of(id);
    Next::Requests(go(app, controls, view_of(id)))
}

fn show(app: &mut App, view: View, frame: pages::Frame) -> Next {
    let mut controls = Controls {
        view,
        root: view,
        selected: 0,
        scroll: 0,
        recaps: Read::Idle,
        recap: Read::Idle,
        recap_id: None,
        recap_title: String::new(),
        grants: Read::Idle,
        saved: Read::Idle,
        removing: None,
        notice: None,
        adding: None,
        frame,
        defaults: Read::Idle,
        details: false,
        confirm_access: false,
        switches: Read::Idle,
    };
    let requests = refresh(app, &mut controls);
    app.modal = Modal::Service(Box::new(Dialog::Controls(Box::new(controls))));
    Next::Requests(requests)
}

pub(crate) fn job(
    topic: Topic,
    operation: &'static str,
    scope: Scope,
    input: Value,
) -> (u64, Request) {
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let request = Request::Controls(Job {
        serial,
        topic,
        operation,
        scope,
        input,
    });
    (serial, request)
}

/// The recorded meetings listed under the side panel's Sessions page.
pub(crate) fn side_meetings(app: &mut App) -> Request {
    let (serial, request) = job(
        Topic::Recaps,
        "meeting.list",
        Scope::Location(app.location.clone()),
        json!({"query":{},"limit":5}),
    );
    app.side_meetings = Some((serial, None));
    request
}

fn list_saved(app: &App, controls: &mut Controls) -> Request {
    let (serial, request) = job(
        Topic::Saved,
        "permission.saved.list",
        Scope::Location(app.location.clone()),
        json!({"query":{}}),
    );
    controls.saved = Read::Loading(serial);
    request
}

fn refresh(app: &mut App, controls: &mut Controls) -> Vec<Request> {
    controls.removing = None;
    if !app.online {
        return Vec::new();
    }
    let mut requests = Vec::new();
    match controls.view {
        View::Machine => {
            requests = app.services.remote.refresh();
            requests.push(Request::KeepAwakeGet);
        }
        View::Privacy => {
            match &app.id {
                Some(id) => {
                    let (serial, request) = job(
                        Topic::Grants,
                        "session.interaction.capabilities",
                        Scope::Session(id.as_str().into()),
                        json!({"params":{"sessionID":id}}),
                    );
                    controls.grants = Read::Loading(serial);
                    requests.push(request);
                }
                None => controls.grants = Read::Idle,
            }
            requests.push(list_saved(app, controls));
            requests.push(app.services.next_monitoring_request());
        }
        View::Recaps => {
            let (serial, request) = job(
                Topic::Recaps,
                "meeting.list",
                Scope::Location(app.location.clone()),
                json!({"query":{},"limit":50}),
            );
            controls.recaps = Read::Loading(serial);
            requests.push(request);
        }
        View::Setting(PageId::Workspace) => {
            requests.push(settings_pages::read_defaults(controls));
        }
        View::Setting(PageId::Integrations) => {
            requests.push(settings_pages::read_switches(controls));
        }
        View::Setting(PageId::Models) => requests.push(app.services.next_quota_refresh_get()),
        View::Meetings | View::Recap | View::Source | View::Setting(_) => {}
    }
    requests
}

pub(crate) fn focused(app: &mut App) -> Next {
    if !matches!(app.modal, Modal::Service(_)) {
        return Next::None;
    }
    let Modal::Service(mut dialog) = std::mem::take(&mut app.modal) else {
        return Next::None;
    };
    let next = match dialog.as_mut() {
        Dialog::Controls(controls) if controls.view == View::Privacy => {
            Next::Requests(refresh(app, controls))
        }
        _ => Next::None,
    };
    app.modal = Modal::Service(dialog);
    next
}

pub(crate) async fn perform(client: &Client, job: Job) -> (u64, Topic, Result<Value, String>) {
    let result = wire::read(client, job.operation, job.scope, job.input)
        .await
        .map_err(|error| error.to_string());
    (job.serial, job.topic, result)
}

pub(crate) fn settle(
    app: &mut App,
    serial: u64,
    topic: Topic,
    result: Result<Value, String>,
) -> Option<Request> {
    if let Some((expected, rows)) = &mut app.side_meetings
        && *expected == serial
    {
        *rows = Some(result.map(|value| {
            items(&value, "meetings")
                .iter()
                .map(|entry| {
                    let title = field(entry, "title").unwrap_or("Untitled meeting");
                    let status = field(entry, "status").unwrap_or("unknown");
                    (title.to_owned(), status.to_owned())
                })
                .collect()
        }));
        return None;
    }
    if matches!(app.modal, Modal::Tool(_)) && matches!(topic, Topic::Recaps | Topic::Recap) {
        app.recorded_meetings(serial, result);
        return None;
    }
    if !matches!(app.modal, Modal::Service(_)) {
        return None;
    }
    let Modal::Service(mut dialog) = std::mem::take(&mut app.modal) else {
        return None;
    };
    let mut follow = None;
    if let Dialog::Controls(controls) = dialog.as_mut() {
        let slot = match topic {
            Topic::Recaps => &mut controls.recaps,
            Topic::Recap => &mut controls.recap,
            Topic::Grants => &mut controls.grants,
            Topic::Saved | Topic::Removed => &mut controls.saved,
            Topic::Defaults | Topic::DefaultsSaved => &mut controls.defaults,
            Topic::Switches | Topic::SwitchesSaved => &mut controls.switches,
        };
        if matches!(slot, Read::Loading(expected) if *expected == serial) {
            match result {
                Ok(_) if topic == Topic::Removed => {
                    controls.notice = Some("Saved decision revoked.".into());
                    follow = Some(list_saved(app, controls));
                }
                Ok(_) if topic == Topic::DefaultsSaved => {
                    follow = Some(settings_pages::read_defaults(controls));
                }
                Ok(_) if topic == Topic::SwitchesSaved => {
                    follow = Some(settings_pages::read_switches(controls));
                }
                Ok(value)
                    if topic == Topic::Recap
                        && field(data(&value), "meeting_id") != controls.recap_id.as_deref() =>
                {
                    *slot = Read::Failed("The recap belongs to another meeting.".into());
                }
                Ok(value) => *slot = Read::Ready(value),
                Err(message) => *slot = Read::Failed(message),
            }
        }
    }
    app.modal = Modal::Service(dialog);
    follow
}

fn data(value: &Value) -> &Value {
    if value["data"].is_null() {
        value
    } else {
        &value["data"]
    }
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    let value = data(value);
    value
        .as_array()
        .or_else(|| value[key].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn device(app: &App) -> Option<&Value> {
    let device = &app.services.remote.status()["device"];
    (app.online && device.is_object()).then_some(device)
}

fn relay(app: &App) -> String {
    device(app)
        .and_then(|device| field(device, "relayOrigin"))
        .unwrap_or(account::DEFAULT_RELAY)
        .trim_end_matches('/')
        .to_owned()
}

pub(crate) fn settings_url(capability: &str) -> &'static str {
    match capability {
        "screenRecording" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        _ => "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    }
}

struct Page<'a> {
    title: &'static str,
    body: Vec<Body<'a>>,
    rows: Vec<Row>,
    hint: String,
}

impl Page<'_> {
    fn choice(
        &mut self,
        row: Row,
        selected: usize,
        label: impl Into<String>,
        value: impl Into<String>,
    ) {
        let at = self.rows.len();
        self.body
            .push(Body::Choice(label.into(), value.into(), at == selected));
        self.rows.push(row);
    }

    fn failure(&mut self, text: String) {
        self.body.push(say(text, style(ERROR, PANEL, false)));
    }
}

fn meetings_page(app: &App, controls: &Controls, page: &mut Page<'_>) {
    let value = meeting(app);
    let at = controls.selected;
    page.title = "Meeting defaults";
    page.body.push(Body::Heading("Recording defaults"));
    page.choice(
        Row::Source,
        at,
        "Audio source",
        if value.source == "system-audio" {
            "System audio"
        } else {
            "Meet tab"
        },
    );
    page.choice(
        Row::Microphone,
        at,
        "Include my microphone",
        if value.include_mic { "On" } else { "Off" },
    );
    page.choice(
        Row::Language,
        at,
        "Transcript language",
        match value.language {
            Some("en") => "English",
            Some(_) => "Thai",
            None => "As recorded",
        },
    );
    page.choice(
        Row::Follow,
        at,
        "Follow latest speech",
        if value.follow { "On" } else { "Off" },
    );
    page.choice(Row::Restore, at, "Restore defaults", "");
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("History"));
    page.choice(Row::Live, at, "Open live meeting", "");
    page.choice(Row::Recaps, at, "Past meeting recaps", "");
    page.body.push(Body::Gap);
    page.body.push(note(
        "Saved on this machine. Source and microphone apply when you join a Meet link from Meetings; follow and language apply to the transcript there.",
    ));
    page.hint = "↑↓ select · enter change · esc close".into();
}

fn recaps_page(app: &App, controls: &Controls, page: &mut Page<'_>) {
    page.title = "Meeting recaps";
    page.hint = "↑↓ select · enter open · r refresh · esc back".into();
    if !app.online {
        page.body.push(note(DISCONNECTED));
        return;
    }
    match &controls.recaps {
        Read::Idle => page.body.push(note("Press r to read meetings.")),
        Read::Loading(_) => page.body.push(note("Reading meetings…")),
        Read::Failed(message) => page.failure(format!("Could not read meetings: {message}")),
        Read::Ready(value) => {
            let list = items(value, "meetings");
            if list.is_empty() {
                page.body.push(note("No meetings recorded here yet."));
            }
            for (index, entry) in list.iter().enumerate() {
                page.choice(
                    Row::Recap(index),
                    controls.selected,
                    field(entry, "title").unwrap_or("Untitled meeting"),
                    field(entry, "status").unwrap_or("unknown"),
                );
            }
        }
    }
}

fn recap_page(app: &App, controls: &Controls, page: &mut Page<'_>) {
    page.title = "Meeting recap";
    page.hint = "↑↓ scroll · esc back".into();
    if !app.online {
        page.body.push(note(DISCONNECTED));
        return;
    }
    if controls.reviewed_recap().is_some() {
        page.hint = "E Engineering · ↑↓ scroll · esc back".into();
    }
    page.body
        .push(say(controls.recap_title.clone(), style(TEXT, PANEL, true)));
    match &controls.recap {
        Read::Idle | Read::Loading(_) => page.body.push(note("Reading the recap…")),
        Read::Failed(message) => page.failure(format!("Could not read the recap: {message}")),
        Read::Ready(value) => {
            let value = data(value);
            let mut empty = true;
            for (heading, key) in [("Summary", "summary"), ("Plan", "plan")] {
                if let Some(text) = field(value, key) {
                    empty = false;
                    page.body.push(Body::Gap);
                    page.body.push(Body::Heading(heading));
                    for line in text.lines() {
                        page.body
                            .push(say(line.to_owned(), style(TEXT, PANEL, false)));
                    }
                }
            }
            for (heading, key) in [("Findings", "findings"), ("Proposals", "proposals")] {
                let list = value[key].as_array().map(Vec::as_slice).unwrap_or_default();
                if list.is_empty() {
                    continue;
                }
                empty = false;
                page.body.push(Body::Gap);
                page.body.push(Body::Heading(heading));
                for entry in list {
                    page.body.push(say(
                        format!("• {}", field(entry, "text").unwrap_or("")),
                        style(TEXT, PANEL, false),
                    ));
                }
            }
            if empty {
                page.body
                    .push(note("No recap was recorded for this meeting."));
            }
        }
    }
}

fn machine_page(app: &App, controls: &Controls, page: &mut Page<'_>) {
    let at = controls.selected;
    page.title = "Machine & pairing";
    page.hint = "↑↓ select · enter open or change · r refresh · esc close".into();
    page.body.push(Body::Heading("Connection"));
    page.body.push(Body::Field(
        "Backend",
        app.services
            .backend
            .clone()
            .unwrap_or_else(|| "Unknown".into()),
    ));
    page.body.push(Body::Field(
        "Status",
        if app.online {
            "Connected".into()
        } else {
            "Disconnected from the runtime".into()
        },
    ));
    page.body.push(Body::Gap);
    page.choice(
        Row::Runtime,
        at,
        "Active machine",
        backend::saved(&app.settings).label().to_owned(),
    );
    if !app.online {
        page.body.push(Body::Gap);
        page.body.push(note(DISCONNECTED));
        return;
    }
    page.choice(
        Row::Awake,
        at,
        "Keep machine awake",
        match &app.services.keep_awake {
            Some(status) => crate::services::keep_awake_label(Some(status)),
            None => "Unknown".into(),
        },
    );
    if let Some(message) = app
        .services
        .keep_awake
        .as_ref()
        .and_then(|status| status["message"].as_str())
    {
        page.body.push(crate::account::note(message));
    }
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("Remote & pairing"));
    let status = app.services.remote.status();
    let remote = if let Some(failure) = app.services.remote.read_failure() {
        format!("Unknown · {failure}")
    } else if !status.is_object() {
        "Reading…".into()
    } else if device(app).is_none() {
        "Not signed in".into()
    } else {
        app.services.remote.state().to_owned()
    };
    page.choice(Row::Remote, at, "Remote access", remote);
    page.choice(Row::Pair, at, "Pair a device", "");
    if let Some(device) = device(app) {
        let name = field(device, "name").unwrap_or("this machine").to_owned();
        let id = field(device, "deviceID").unwrap_or("unknown").to_owned();
        page.choice(
            Row::Revoke,
            at,
            "Revoke this device",
            "Signed-in browser only",
        );
        page.body.push(Body::Gap);
        page.body.push(note(format!(
            "Revoke only {name} ({id}) at {}/remote/settings#screen/63. Remote access gives the machine owner every Session on this backend.",
            relay(app)
        )));
    }
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("Related pages"));
    page.choice(Row::Run(Command::Machines), at, "Machine manager", "›");
    page.choice(Row::Run(Command::Status), at, "Runtime diagnostics", "›");
}

fn privacy_page(app: &App, controls: &Controls, page: &mut Page<'_>) {
    let at = controls.selected;
    page.title = "Privacy & permissions";
    page.hint = "↑↓ select · enter open · x revoke · r recheck · esc close".into();
    if !app.online {
        page.body.push(note(DISCONNECTED));
        return;
    }
    let mut missing = Vec::new();
    let mut machine = None;
    page.body.push(Body::Heading("On this Mac"));
    match &controls.grants {
        Read::Idle => page.body.push(Body::Field(
            "Device access",
            "Unknown · open a Session to read grants".into(),
        )),
        Read::Loading(_) => page.body.push(note("Reading device access…")),
        Read::Failed(message) => {
            page.failure(format!("Device access unknown: {message}"));
        }
        Read::Ready(value) => {
            let value = data(value);
            machine = field(value, "machine").map(str::to_owned);
            page.body.push(Body::Field(
                "Machine",
                machine.clone().unwrap_or_else(|| "Unknown".into()),
            ));
            for (label, key) in [
                ("Accessibility", "accessibility"),
                ("Screen capture", "screenRecording"),
                ("Mac helper", "helperAttended"),
                ("Extension", "extensionAttended"),
            ] {
                let state = match value["capabilities"][key].as_str() {
                    Some("granted") => "Granted",
                    Some("missing") => "Missing",
                    Some("unsupported") => "Unsupported",
                    _ => "Unknown",
                };
                if state == "Missing" && key != "extensionAttended" {
                    missing.push((label, key));
                }
                page.body.push(Body::Field(label, state.into()));
            }
        }
    }
    page.body.push(Body::Field(
        "Microphone",
        "Unknown · the runtime does not report it".into(),
    ));
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("Data"));
    let sample = app.services.monitor.latest();
    let number = |value: Option<f64>, unit: &str| {
        value.map_or_else(|| "unknown".into(), |value| format!("{value:.0} {unit}"))
    };
    page.body.push(Body::Field(
        "Round trip",
        number(sample.and_then(|sample| sample.round_trip_ms), "ms"),
    ));
    page.body.push(Body::Field(
        "Memory / CPU",
        format!(
            "{} · {}",
            number(sample.and_then(|sample| sample.rss_mb), "MB"),
            number(sample.and_then(|sample| sample.cpu_pct), "%")
        ),
    ));
    if !missing.is_empty() {
        page.body.push(Body::Gap);
        if app.remote_runtime {
            page.body.push(note(format!(
                "Open System Settings › Privacy & Security on {} to grant access.",
                machine.as_deref().unwrap_or("that machine")
            )));
        } else {
            for (label, key) in missing {
                page.choice(
                    Row::Settings(settings_url(key)),
                    at,
                    format!("Open {label} settings"),
                    "",
                );
            }
        }
    }
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("Saved decisions"));
    match &controls.saved {
        Read::Idle => page.body.push(note("Press r to read saved decisions.")),
        Read::Loading(_) => page.body.push(note("Reading saved decisions…")),
        Read::Failed(message) => {
            page.failure(format!("Saved decisions unknown: {message}"));
        }
        Read::Ready(value) => {
            let list = items(value, "items");
            if list.is_empty() {
                page.body.push(note("No saved decisions for this project."));
            }
            for (index, entry) in list.iter().enumerate() {
                let confirming = controls.removing.as_deref() == field(entry, "id");
                page.choice(
                    Row::Saved(index),
                    at,
                    format!(
                        "{} {}",
                        field(entry, "action").unwrap_or("unknown"),
                        field(entry, "resource").unwrap_or("unknown")
                    ),
                    if confirming {
                        "Press x again to revoke".to_owned()
                    } else {
                        format!("Project {}", field(entry, "projectID").unwrap_or("unknown"))
                    },
                );
            }
        }
    }
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("Related pages"));
    page.choice(
        Row::Run(Command::DecisionHistory),
        at,
        "Decision history",
        "›",
    );
    page.choice(Row::Run(Command::Interaction), at, "Open Live Control", "›");
    page.choice(Row::Page(PageId::App), at, "Diagnostics", "›");
}

fn source_page<'a>(app: &App, controls: &'a Controls, page: &mut Page<'a>) {
    let at = controls.selected;
    page.title = "Start YCoding";
    page.hint = "↑↓ select · enter use · a add · d forget · esc close".into();
    let current = backend::saved(&app.settings);
    let chosen = |choice: &Choice| if *choice == current { "Chosen" } else { "" };
    page.body.push(Body::Heading("Welcome back"));
    page.body.push(say(
        "Where are you working?".to_owned(),
        style(TEXT, PANEL, true),
    ));
    page.body.push(Body::Field(
        "Running now",
        app.services
            .backend
            .clone()
            .unwrap_or_else(|| "Unknown".into()),
    ));
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("This device"));
    for choice in [Choice::Managed, Choice::Private] {
        page.choice(
            Row::Use(choice.clone()),
            at,
            choice.label().to_owned(),
            chosen(&choice),
        );
    }
    page.body.push(Body::Gap);
    page.body.push(Body::Heading("Remote"));
    let machines = backend::machines(&app.settings);
    if machines.is_empty() {
        page.body.push(note("No saved machines."));
    }
    for machine in machines {
        let choice = Choice::Machine(machine);
        page.choice(
            Row::Use(choice.clone()),
            at,
            choice.label().to_owned(),
            chosen(&choice),
        );
    }
    match &controls.adding {
        Some(input) => {
            page.body.push(Body::Gap);
            page.body.push(Body::Input("Machine address", input, false));
            page.hint = "enter save · esc cancel".into();
        }
        None => page.choice(Row::Add, at, "Add a machine…", ""),
    }
    page.body.push(Body::Gap);
    page.choice(Row::Close, at, "Open workspace", "›");
    page.choice(Row::Remote, at, "Sign in", "›");
    page.body.push(Body::Gap);
    page.body.push(note(
        "Used the next time YCoding starts. An unreachable machine is reported, never replaced. --server, --standalone or --managed override one run.",
    ));
}

fn page<'a>(app: &App, controls: &'a Controls) -> Page<'a> {
    let mut page = Page {
        title: "",
        body: Vec::new(),
        rows: Vec::new(),
        hint: String::new(),
    };
    match controls.view {
        View::Meetings => meetings_page(app, controls, &mut page),
        View::Recaps => recaps_page(app, controls, &mut page),
        View::Recap => recap_page(app, controls, &mut page),
        View::Machine => machine_page(app, controls, &mut page),
        View::Privacy => privacy_page(app, controls, &mut page),
        View::Source => source_page(app, controls, &mut page),
        View::Setting(id) => settings_pages::build(app, controls, id, &mut page),
    }
    if controls.selected >= page.rows.len()
        && let Some(Body::Choice(_, _, selected)) = page
            .body
            .iter_mut()
            .rev()
            .find(|item| matches!(item, Body::Choice(..)))
        && !matches!(controls.view, View::Setting(_))
    {
        *selected = true;
    }
    if let Some(notice) = &controls.notice {
        let line = say(notice.clone(), style(LABEL, PANEL, false));
        let selected = page.body.iter().position(|item| {
            matches!(
                item,
                Body::HeaderReset(true) | Body::Choice(_, _, true) | Body::Setting(_, _, _, true)
            )
        });
        let input = page
            .body
            .iter()
            .position(|item| matches!(item, Body::Input(..)));
        match input
            .filter(|_| matches!(controls.view, View::Source))
            .or(selected.filter(|_| matches!(controls.view, View::Setting(_))))
        {
            Some(at) => page.body.insert(at, line),
            None => {
                page.body.push(Body::Gap);
                page.body.push(line);
            }
        }
    }
    page
}

fn paint(app: &App, controls: &Controls, size: (usize, usize)) -> (Panel, usize) {
    let page = page(app, controls);
    let mut body = page.body;
    if app.settings.compact() {
        body.retain(|item| !matches!(item, Body::Gap));
    }
    let content = pages::Content {
        title: page.title,
        body,
        hint: &page.hint,
        scroll: controls.scroll,
    };
    pages::panel(&controls.frame, page_id(controls.view), content, size)
}

pub(crate) fn panel(app: &App, controls: &Controls, size: (usize, usize)) -> Panel {
    paint(app, controls, size).0
}

fn go(app: &mut App, controls: &mut Controls, view: View) -> Vec<Request> {
    controls.view = view;
    controls.selected = 0;
    controls.scroll = 0;
    controls.notice = None;
    refresh(app, controls)
}

pub(crate) fn key(
    app: &mut App,
    controls: &mut Controls,
    key: Key,
    size: (usize, usize),
) -> (bool, Next) {
    let geometry = dialog::page_geometry(size);
    let close =
        geometry.0 + geometry.2.saturating_sub(5)..geometry.0 + geometry.2.saturating_sub(2);
    let escape = key == Key::Escape
        || matches!(&key, Key::Click { col, row } if *row == geometry.1 + 1 && close.contains(col));
    if let Some(input) = &mut controls.adding {
        if escape {
            controls.adding = None;
            controls.notice = None;
            return (true, Next::None);
        }
        match key {
            Key::Paste(text) => input.insert(text.trim()),
            Key::Enter => add(app, controls),
            key => input.edit(key),
        }
        return (true, Next::None);
    }
    let nested = controls.view != controls.root && !controls.frame.on_list;
    let key = if escape { Key::Escape } else { key };
    let key = if escape && nested {
        key
    } else {
        match pages::key(&mut controls.frame, page_id(controls.view), key, size) {
            pages::Step::Stay => return (true, Next::None),
            pages::Step::Close => return (false, Next::None),
            pages::Step::Open(id) => {
                return (id != PageId::Account, go_page(app, controls, id));
            }
            pages::Step::Pass(key) => key,
        }
    };
    if escape {
        if controls.view == controls.root {
            return (false, Next::None);
        }
        let back = match controls.view {
            View::Recap => View::Recaps,
            _ => controls.root,
        };
        let requests = go(app, controls, back);
        return (true, Next::Requests(requests));
    }
    let rows = page(app, controls).rows;
    controls.selected = controls.selected.min(rows.len().saturating_sub(1));
    let row = rows.get(controls.selected).cloned();
    match key {
        Key::Click { col, row }
            if controls.view == View::Setting(PageId::Notifications)
                && (!controls.frame.on_list || pages::split(size))
                && row == geometry.1 + 1
                && col >= geometry.0
                && account::reset_columns(geometry.2).contains(&(col - geometry.0)) =>
        {
            controls.frame.on_list = false;
            return activate(app, controls, Row::Reset);
        }
        Key::Up if rows.is_empty() => controls.scroll = controls.scroll.saturating_sub(1),
        Key::Down if rows.is_empty() => {
            let overflow = paint(app, controls, size).1;
            controls.scroll = (controls.scroll + 1).min(overflow);
        }
        Key::Up => {
            controls.selected = controls.selected.checked_sub(1).unwrap_or(rows.len() - 1);
            controls.removing = None;
        }
        Key::Down if !rows.is_empty() => {
            controls.selected = (controls.selected + 1) % rows.len();
            controls.removing = None;
        }
        Key::Char('r') => return (true, Next::Requests(refresh(app, controls))),
        Key::Char('a') if controls.view == View::Source => {
            controls.adding = Some(Editor::default());
            controls.notice = None;
        }
        Key::Char('d') => forget(app, controls, row),
        Key::Char('x') => return (true, revoke(app, controls, row)),
        Key::Enter => {
            if let Some(row) = row {
                return activate(app, controls, row);
            }
        }
        _ => {}
    }
    (true, Next::None)
}

fn store(app: &mut App, controls: &mut Controls, name: &str, value: Value) {
    if let Err(error) = app.settings.update(&["meeting", name], value) {
        controls.notice = Some(format!("Could not save: {error}"));
    }
}

fn choose(app: &mut App, controls: &mut Controls, choice: &Choice, machines: &[String]) {
    controls.notice = Some(match backend::save(&mut app.settings, choice, machines) {
        Ok(()) => format!(
            "Saved. {} is used the next time YCoding starts.",
            choice.label()
        ),
        Err(error) => format!("Could not save: {error}"),
    });
}

fn add(app: &mut App, controls: &mut Controls) {
    let Some(input) = &controls.adding else {
        return;
    };
    let Some(url) = backend::origin(&input.text()) else {
        controls.adding = Some(Editor::default());
        controls.notice =
            Some("Enter an http(s) address without a user, password, path or query.".into());
        return;
    };
    controls.adding = None;
    let mut machines = backend::machines(&app.settings);
    if !machines.contains(&url) {
        machines.push(url.clone());
    }
    choose(app, controls, &Choice::Machine(url), &machines);
}

fn forget(app: &mut App, controls: &mut Controls, row: Option<Row>) {
    let Some(Row::Use(Choice::Machine(url))) = row else {
        return;
    };
    let mut machines = backend::machines(&app.settings);
    machines.retain(|machine| *machine != url);
    let current = backend::saved(&app.settings);
    let next = if current == Choice::Machine(url) {
        Choice::Managed
    } else {
        current
    };
    choose(app, controls, &next, &machines);
}

fn revoke(app: &mut App, controls: &mut Controls, row: Option<Row>) -> Next {
    let Some(Row::Saved(index)) = row else {
        return Next::None;
    };
    if !app.online {
        controls.notice = Some(RECHECK.into());
        return Next::None;
    }
    let Read::Ready(value) = &controls.saved else {
        return Next::None;
    };
    let Some(id) = items(value, "items")
        .get(index)
        .and_then(|entry| field(entry, "id"))
        .map(str::to_owned)
    else {
        return Next::None;
    };
    if controls.removing.as_deref() != Some(id.as_str()) {
        controls.removing = Some(id);
        controls.notice = None;
        return Next::None;
    }
    controls.removing = None;
    let (serial, request) = job(
        Topic::Removed,
        "permission.saved.remove",
        Scope::Location(app.location.clone()),
        json!({"params":{"id":id}}),
    );
    controls.saved = Read::Loading(serial);
    Next::Requests(vec![request])
}

fn activate(app: &mut App, controls: &mut Controls, row: Row) -> (bool, Next) {
    let value = meeting(app);
    match row {
        row @ (Row::Flag(..)
        | Row::Cycle(..)
        | Row::Default(_)
        | Row::Reset
        | Row::Updates
        | Row::Connection
        | Row::Quota
        | Row::Run(_)
        | Row::Leave(_)
        | Row::Page(_)
        | Row::Switch(_)
        | Row::DefaultAgent
        | Row::Global(..)) => return settings_pages::activate(app, controls, row),
        Row::Source => store(
            app,
            controls,
            "source",
            json!(if value.source == "meet-tab" {
                "system-audio"
            } else {
                "meet-tab"
            }),
        ),
        Row::Microphone => store(app, controls, "include_mic", json!(!value.include_mic)),
        Row::Language => store(
            app,
            controls,
            "language",
            match value.language {
                None => json!("en"),
                Some("en") => json!("th"),
                Some(_) => Value::Null,
            },
        ),
        Row::Follow => store(app, controls, "follow", json!(!value.follow)),
        Row::Restore => {
            let defaults = json!({"source":"meet-tab","include_mic":false,"follow":true});
            controls.notice = Some(match app.settings.update(&["meeting"], defaults) {
                Ok(()) => "Restored meeting defaults.".into(),
                Err(error) => format!("Could not save: {error}"),
            });
        }
        Row::Live => {
            crate::meeting::open(app);
            return (false, Next::None);
        }
        Row::Close => return (false, Next::None),
        Row::Recaps => return (true, Next::Requests(go(app, controls, View::Recaps))),
        Row::Recap(index) => {
            let Read::Ready(list) = &controls.recaps else {
                return (true, Next::None);
            };
            let Some(entry) = items(list, "meetings").get(index) else {
                return (true, Next::None);
            };
            let Some(id) = field(entry, "meeting_id").map(str::to_owned) else {
                return (true, Next::None);
            };
            if !app.online {
                return (true, Next::None);
            }
            controls.recap_title = field(entry, "title")
                .unwrap_or("Untitled meeting")
                .to_owned();
            let (serial, request) = job(
                Topic::Recap,
                "meeting.intelligence",
                Scope::Location(app.location.clone()),
                json!({"query":{},"meeting_id":id}),
            );
            controls.view = View::Recap;
            controls.recap_id = Some(id);
            controls.scroll = 0;
            controls.recap = Read::Loading(serial);
            return (true, Next::Requests(vec![request]));
        }
        Row::Runtime => return (true, Next::Requests(go(app, controls, View::Source))),
        Row::Awake => {
            return (
                true,
                crate::services::open(app, crate::palette::Command::KeepAwake),
            );
        }
        Row::Remote if device(app).is_some() => return (true, account::connection(app)),
        Row::Remote => return (false, account::open(app, account::Start::SignIn)),
        Row::Pair => return (false, account::open(app, account::Start::Pairing)),
        Row::Revoke => {
            return (
                true,
                Next::Browse(format!("{}/remote/settings#screen/63", relay(app))),
            );
        }
        Row::Settings(url) => return (true, Next::Browse(url.to_owned())),
        Row::Saved(_) => controls.notice = Some("Press x twice to revoke this decision.".into()),
        Row::Use(choice) => {
            let machines = backend::machines(&app.settings);
            choose(app, controls, &choice, &machines);
        }
        Row::Add => {
            controls.adding = Some(Editor::default());
            controls.notice = None;
        }
    }
    (true, Next::None)
}
