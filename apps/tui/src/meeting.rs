use crate::{
    chrome,
    decision::Call,
    keymap::SelectAction,
    session::{App, Modal},
    style::Color,
    terminal::{self, Editor, Key},
    wire::{self, field},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use ycoding_client::{Client, Location, Scope, voice_device::Provider};

mod presentation;
pub(crate) use presentation::panel;
#[cfg(test)]
mod tests;

const MODES: [(&str, &str); 4] = [
    ("when-addressed", "When addressed"),
    ("active", "Active"),
    ("listen", "Listen"),
    ("private", "Private"),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub loaded: bool,
    pub error: Option<String>,
    pub meeting_enabled: bool,
    pub meeting_configured: bool,
    pub meeting_provider: Option<String>,
    pub meeting_model: Option<String>,
    pub meeting_profile: Option<String>,
    pub meeting_voice: Option<String>,
    pub meeting_setup_issue: Option<String>,
    pub voice_enabled: bool,
    pub voice_configured: bool,
    pub voice_provider: Option<String>,
    pub voice_profile: Option<String>,
    pub voice_setup_issue: Option<String>,
}

impl Capabilities {
    pub(crate) fn from_value(value: Value) -> Self {
        Self {
            loaded: true,
            error: None,
            meeting_enabled: value["enabled"] == true,
            meeting_configured: value["configured"] == true,
            meeting_provider: field(&value, "default_provider").map(terminal::safe),
            meeting_model: field(&value, "default_model").map(terminal::safe),
            meeting_profile: field(&value, "default_profile").map(terminal::safe),
            meeting_voice: field(&value, "default_voice").map(terminal::safe),
            meeting_setup_issue: field(&value, "setup_issue").map(terminal::safe),
            voice_enabled: value["voice_enabled"] == true,
            voice_configured: value["voice_configured"] == true,
            voice_provider: field(&value, "voice_provider").map(terminal::safe),
            voice_profile: field(&value, "voice_profile").map(terminal::safe),
            voice_setup_issue: field(&value, "voice_setup_issue").map(terminal::safe),
        }
    }

    pub(crate) fn record_error(&mut self, error: &str) {
        self.error = Some(terminal::safe(error));
    }

    pub(crate) fn meeting_ready(&self) -> bool {
        self.meeting_enabled && self.meeting_configured
    }

    pub(crate) fn voice_ready(&self) -> bool {
        self.voice_enabled && self.voice_configured
    }

    pub(crate) fn voice_route_provider(&self) -> Option<Provider> {
        match self.voice_provider.as_deref() {
            Some("google" | "gemini_live") => Some(Provider::GeminiLive),
            Some("openai" | "openai_live" | "openai_realtime") => Some(Provider::OpenAIRealtime),
            _ => None,
        }
    }

    pub(crate) fn provider_label(provider: &str) -> String {
        match provider {
            "openai" | "openai_live" => "OpenAI Live".into(),
            "openai_realtime" => "OpenAI Realtime".into(),
            "google" | "gemini_live" => "Google Live".into(),
            other => terminal::safe(other),
        }
    }

    pub(crate) fn voice_short(&self) -> String {
        if self.voice_ready() {
            return match (
                self.voice_provider.as_deref(),
                self.voice_profile.as_deref(),
            ) {
                (Some(provider), Some(profile)) => {
                    format!("{} · {profile}", Self::provider_label(provider))
                }
                (Some(provider), None) => Self::provider_label(provider),
                _ => "Ready".into(),
            };
        }
        if !self.loaded {
            return if self.error.is_some() {
                "Voice unavailable".into()
            } else {
                "Checking…".into()
            };
        }
        if !self.voice_enabled {
            return "Voice disabled".into();
        }
        match self.voice_provider.as_deref() {
            Some(provider) => format!("{} profile unset", Self::provider_label(provider)),
            None => "Voice profile unset".into(),
        }
    }

    pub(crate) fn meeting_short(&self) -> String {
        if self.meeting_ready() {
            return match (
                self.meeting_provider.as_deref(),
                self.meeting_profile.as_deref(),
            ) {
                (Some(provider), Some(profile)) => {
                    format!("{} · {profile}", Self::provider_label(provider))
                }
                (Some(provider), None) => Self::provider_label(provider),
                _ => "Ready".into(),
            };
        }
        if !self.loaded {
            return if self.error.is_some() {
                "Meeting unavailable".into()
            } else {
                "Checking…".into()
            };
        }
        if !self.meeting_enabled {
            return "Meeting capture disabled".into();
        }
        match self.meeting_provider.as_deref() {
            Some(provider) => format!("{} profile unset", Self::provider_label(provider)),
            None => "Meeting profile unset".into(),
        }
    }

    fn provider_article_name(provider: &str) -> &'static str {
        match provider {
            "google" | "gemini_live" => "a Google",
            _ => "an OpenAI",
        }
    }

    pub(crate) fn voice_issue(&self) -> String {
        if let Some(issue) = &self.voice_setup_issue {
            return issue.clone();
        }
        if let Some(error) = &self.error {
            return error.clone();
        }
        if !self.loaded {
            return "Checking voice readiness…".into();
        }
        let provider = self.voice_provider.as_deref().unwrap_or("openai");
        if !self.voice_enabled {
            format!(
                "Voice is off. Set voice.enable to true and voice.{provider}.profile to an API-key profile in ycoding.json."
            )
        } else {
            format!(
                "voice.{provider}.profile is not set. Add {} API-key profile in Integrations, then set voice.{provider}.profile in ycoding.json.",
                Self::provider_article_name(provider)
            )
        }
    }

    pub(crate) fn meeting_issue(&self) -> String {
        if let Some(issue) = &self.meeting_setup_issue {
            return issue.clone();
        }
        if let Some(error) = &self.error {
            return error.clone();
        }
        if !self.loaded {
            return "Checking meeting readiness…".into();
        }
        let provider = self.meeting_provider.as_deref().unwrap_or("google");
        if !self.meeting_enabled {
            format!(
                "Meeting capture is off. Set meeting.enable to true and meeting.{provider}.profile to an API-key profile in ycoding.json."
            )
        } else {
            format!(
                "meeting.{provider}.profile is not set. Add {} API-key profile in Integrations, then set meeting.{provider}.profile in ycoding.json.",
                Self::provider_article_name(provider)
            )
        }
    }

    pub(crate) fn voice_footer_badge(&self) -> Option<(String, Color)> {
        if !self.loaded {
            return None;
        }
        if self.voice_ready() {
            let label = match (
                self.voice_provider.as_deref(),
                self.voice_profile.as_deref(),
            ) {
                (Some(provider), Some(profile)) => format!("Voice: {provider}/{profile}"),
                (Some(provider), None) => format!("Voice: {provider}"),
                _ => "Voice: ready".into(),
            };
            Some((label, chrome::SUCCESS))
        } else {
            Some(("Voice: disabled".into(), chrome::WARNING))
        }
    }

    pub(crate) fn meeting_footer_badge(&self) -> Option<(String, Color)> {
        if !self.loaded {
            return None;
        }
        if self.meeting_ready() {
            let label = match (
                self.meeting_provider.as_deref(),
                self.meeting_profile.as_deref(),
            ) {
                (Some(provider), Some(profile)) => format!("Meeting: {provider}/{profile}"),
                (Some(provider), None) => format!("Meeting: {provider}"),
                _ => "Meeting: ready".into(),
            };
            Some((label, chrome::SUCCESS))
        } else {
            Some(("Meeting: disabled".into(), chrome::WARNING))
        }
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
enum Screen {
    #[default]
    Room,
    Transcript,
    Notes,
    Activity,
    Speech,
    Review,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Item {
    Mode,
    Enable,
    Start,
    Chat,
    Transcript,
    Notes,
    Activity,
    Mute,
    Interrupt,
    Speak,
    Leave,
    Refresh,
}

fn label(value: &str) -> bool {
    if crate::terminal_text::needs_escape(value) {
        return false;
    }
    let value = value.trim_start();
    !value.contains(['@', '/', ':', '='])
        && !value.starts_with("sk-")
        && !value.starts_with("AIza")
        && !value
            .split_whitespace()
            .rev()
            .skip(1)
            .any(|word| word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic"))
}

#[derive(Default)]
pub(crate) struct State {
    screen: Screen,
    selected: usize,
    room: Value,
    notes: Value,
    speech: Editor,
    scroll: Option<usize>,
    scroll_width: usize,
    review_size: (usize, usize),
    read_error: Option<String>,
    feedback: Option<String>,
    fresh: bool,
    serial: u64,
    pending: Option<Op>,
    queued: Option<Call>,
    refresh: Option<Instant>,
    prefixed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Capabilities,
    Current,
    Snapshot,
    Intelligence,
    Start,
    Control,
    Speak,
    Leave,
}

impl Op {
    fn writes(self) -> bool {
        !matches!(
            self,
            Self::Capabilities | Self::Current | Self::Snapshot | Self::Intelligence
        )
    }

    fn name(self) -> &'static str {
        match self {
            Self::Capabilities => "meeting.capabilities",
            Self::Current | Self::Snapshot => "meeting.snapshot",
            Self::Intelligence => "meeting.intelligence",
            Self::Start => "meeting.start",
            Self::Control => "meeting.control",
            Self::Speak => "meeting.speak",
            Self::Leave => "meeting.leave",
        }
    }
}

pub(crate) struct Job {
    serial: u64,
    call: Call,
}

pub(crate) struct Outcome {
    serial: u64,
    result: Result<Value, String>,
}

impl Job {
    pub(crate) async fn perform(self, client: &Client) -> Outcome {
        let Call {
            operation,
            scope,
            request,
        } = self.call;
        let result = wire::read(client, operation, scope, request)
            .await
            .map_err(|e| e.to_string());
        Outcome {
            serial: self.serial,
            result,
        }
    }
}

impl State {
    fn phase(&self) -> &str {
        field(&self.room, "phase").unwrap_or("unknown")
    }

    pub(crate) fn active(&self) -> bool {
        matches!(
            self.phase(),
            "joining" | "waiting" | "listening" | "reconnecting" | "leaving"
        )
    }

    fn live(&self) -> bool {
        self.phase() == "listening" && self.fresh
    }

    fn can_speak(&self) -> bool {
        self.live()
            && self.room["muted"] == false
            && self.room["speaking_enabled"] == true
            && self.room["speaking"] == false
            && matches!(field(&self.room, "mode"), Some("when-addressed" | "active"))
    }

    fn return_to_room(&mut self, item: Item) {
        self.screen = Screen::Room;
        self.selected = presentation::items(self)
            .iter()
            .position(|&i| i == item)
            .unwrap_or_default();
        self.speech.clear();
    }

    fn writing(&self) -> bool {
        self.pending.is_some_and(Op::writes)
    }

    fn reading(&self) -> bool {
        matches!(self.screen, Screen::Transcript | Screen::Notes)
    }

    fn queue(&mut self, op: Op, call: Call) {
        self.serial = self.serial.wrapping_add(1);
        self.pending = Some(op);
        self.queued = Some(call);
        self.refresh = None;
    }

    fn request(&mut self, location: &Location, op: Op, mut body: Value) {
        if !matches!(op, Op::Capabilities | Op::Start | Op::Current) {
            if let Some(id) = field(&self.room, "meeting_id") {
                body["meeting_id"] = json!(id);
            } else if op != Op::Snapshot {
                return;
            }
        }
        if op.writes() {
            let Ok(id) = crate::launch::random_hex() else {
                self.feedback = Some("Could not create a request ID".into());
                return;
            };
            self.feedback = None;
            body["request_id"] = json!(id);
        }
        body["query"] = json!({});
        self.queue(
            op,
            Call {
                operation: op.name(),
                scope: Scope::Location(location.clone()),
                request: body,
            },
        );
    }

    pub(crate) fn disconnected(&mut self) {
        if self.writing() {
            if self.pending == Some(Op::Start) {
                self.forget_room();
            }
            self.feedback = Some("Outcome unknown · check the room before acting again".into());
            self.screen = Screen::Room;
            self.selected = 0;
            self.speech.clear();
        } else if self.screen == Screen::Review {
            self.screen = Screen::Speech;
        }
        self.pending = None;
        self.queued = None;
        self.fresh = false;
        self.refresh = Some(Instant::now());
    }

    fn forget_room(&mut self) {
        self.room = Value::Null;
        self.read_error = None;
        self.notes = Value::Null;
        self.speech.clear();
        self.screen = Screen::Room;
        self.selected = 0;
    }
}

pub(crate) fn reset(app: &mut App) {
    if matches!(app.modal, Modal::Meeting) {
        app.modal = Modal::None;
    }
    app.capabilities = Capabilities::default();
    app.meeting = State {
        serial: app.meeting.serial,
        ..State::default()
    };
}

pub(crate) fn open(app: &mut App) {
    app.modal = Modal::Meeting;
    if app.meeting.writing() {
        return;
    }
    app.meeting.selected = 0;
    app.meeting.prefixed = false;
    app.meeting.read_error = None;
    app.meeting.speech.clear();
    app.meeting.fresh = false;
    app.meeting.screen = Screen::Room;
    if !app.capabilities.loaded {
        app.meeting
            .request(&app.location, Op::Capabilities, json!({}));
    } else {
        app.meeting.request(&app.location, Op::Current, json!({}));
    }
}

fn attached(app: &App) -> bool {
    app.id.is_some() && app.id.as_deref() == field(&app.meeting.room, "session_id")
}

pub(crate) fn chat_label(app: &App) -> Option<String> {
    if !attached(app) {
        return None;
    }
    let state = &app.meeting;
    let phase = if state.fresh {
        terminal::safe(state.phase())
    } else if let Some(message) = &state.feedback {
        terminal::safe(message)
    } else {
        "sync pending".into()
    };
    let mic = if !state.fresh {
        ""
    } else if state.room["muted"] == true {
        " · muted"
    } else if state.room["speaking"] == true {
        " · speaking"
    } else {
        ""
    };
    Some(format!("Private · /meetings · {phase}{mic}"))
}

pub(crate) fn refresh_at(app: &App) -> Option<Instant> {
    if matches!(app.modal, Modal::Meeting) || attached(app) {
        app.meeting.refresh
    } else {
        None
    }
}

pub(crate) fn due(app: &mut App, now: Instant) -> Option<Job> {
    if !app.online {
        return None;
    }
    if refresh_at(app).is_some_and(|at| at <= now) {
        let state = &mut app.meeting;
        state.request(&app.location, Op::Snapshot, json!({}));
    }
    let state = &mut app.meeting;
    let call = state.queued.take()?;
    Some(Job {
        serial: state.serial,
        call,
    })
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) -> Option<String> {
    let visible = matches!(app.modal, Modal::Meeting);
    let state = &mut app.meeting;
    if state.serial != outcome.serial {
        return None;
    }
    let op = state.pending.take()?;
    let value = match outcome.result {
        Ok(value) => {
            if !op.writes() && (op == Op::Intelligence || !state.reading()) {
                state.read_error = None;
            }
            value
        }
        Err(error) => {
            if op == Op::Capabilities {
                app.capabilities.record_error(&error);
            }
            if op.writes() {
                state.feedback = Some(error);
            } else {
                state.read_error = Some(error);
                if state.active() && matches!(op, Op::Snapshot | Op::Intelligence) {
                    state.refresh = Some(Instant::now() + Duration::from_secs(2));
                }
            }
            if op == Op::Speak {
                state.screen = Screen::Room;
                state.selected = 0;
            }
            if op.writes() || matches!(op, Op::Snapshot | Op::Current) {
                state.fresh = false;
                if state.screen == Screen::Review {
                    state.screen = Screen::Speech;
                    state.selected = 0;
                    if state.feedback.is_none() {
                        state.feedback = Some("Room changed · speech was not sent".into());
                    }
                }
                if op == Op::Start {
                    state.forget_room();
                }
                if op.writes() {
                    state.request(&app.location, Op::Snapshot, json!({}));
                }
            }
            return None;
        }
    };
    if op == Op::Capabilities {
        let previous_issue =
            (!app.capabilities.voice_ready()).then(|| app.capabilities.voice_issue());
        app.capabilities = Capabilities::from_value(value);
        app.voice.sync_capabilities(&app.capabilities);
        if app.capabilities.voice_ready()
            && let Some(issue) = previous_issue
        {
            crate::interaction::clear_notice_if(app, &issue);
        }
        if app.capabilities.meeting_ready() {
            app.meeting.feedback = None;
        }
        if visible && !app.meeting.fresh {
            app.meeting.request(&app.location, Op::Current, json!({}));
        }
        return None;
    }
    if op == Op::Intelligence {
        if value["meeting_id"] != state.room["meeting_id"] {
            state.read_error = Some("Evidence belongs to a different meeting".into());
        } else {
            if state.screen == Screen::Transcript
                && let Some(top) = state.scroll.as_mut()
                && let Some(first) = field(&value["segments"][0], "id")
                && let Some(previous) = state.notes["segments"].as_array()
            {
                for segment in previous
                    .iter()
                    .take_while(|s| field(s, "id") != Some(first))
                {
                    if *top == 0 {
                        break;
                    }
                    let lines = presentation::segment_lines(segment, state.scroll_width);
                    if lines > 0 {
                        *top = top.saturating_sub(lines);
                    }
                }
            }
            state.notes = value;
        }
    } else {
        if op == Op::Current
            && (value["meeting_id"] != state.room["meeting_id"]
                || value["session_id"] != state.room["session_id"]
                || state.room["revision"].as_u64() > value["revision"].as_u64())
        {
            state.forget_room();
            state.feedback = None;
        }
        if op != Op::Start
            && state.room["meeting_id"].is_string()
            && (state.room["meeting_id"] != value["meeting_id"]
                || state.room["session_id"] != value["session_id"]
                || state.room["revision"].as_u64() > value["revision"].as_u64())
        {
            state.feedback = Some("Room changed · refresh Meetings".into());
            state.fresh = false;
            if state.screen == Screen::Review {
                state.screen = Screen::Speech;
                state.selected = 0;
            }
            return None;
        }
        let selected = presentation::items(state).get(state.selected).copied();
        let previous_mode = field(&state.room, "mode").map(str::to_owned);
        state.room = value;
        if matches!(state.phase(), "denied" | "failed" | "left") {
            state.feedback = None;
        }
        if state.screen == Screen::Room {
            state.selected = selected
                .and_then(|id| presentation::items(state).iter().position(|&i| i == id))
                .unwrap_or_default();
        }
        state.fresh = true;
        if state.screen == Screen::Review
            && (!state.can_speak() || previous_mode.as_deref() != field(&state.room, "mode"))
        {
            state.screen = Screen::Speech;
            state.selected = 0;
            state.feedback = Some("Room changed · speech was not sent".into());
        }
    }
    if op == Op::Start {
        state.notes = Value::Null;
        state.screen = Screen::Room;
        state.selected = 0;
    }
    if state.active() {
        state.refresh = Some(Instant::now() + Duration::from_secs(2));
    }
    if matches!(op, Op::Snapshot | Op::Current) && visible && state.reading() {
        state.request(&app.location, Op::Intelligence, json!({}));
    }
    if op == Op::Start && visible {
        return field(&state.room, "session_id").map(str::to_owned);
    }
    None
}

pub(crate) enum Next {
    None,
    Chat(String),
}

fn activate(app: &mut App, item: Item) -> Next {
    let model = crate::target::model(app);
    let ready_to_start = app.capabilities.meeting_ready();
    let issue = app.capabilities.meeting_issue();
    let capabilities_loaded = app.capabilities.loaded;
    let state = &mut app.meeting;
    let place = &app.location;
    let ready = state.phase() == "ready";
    match item {
        Item::Refresh => {
            state.feedback = None;
            state.request(place, Op::Current, json!({}));
        }
        Item::Chat => {
            if let Some(id) = field(&state.room, "session_id") {
                return Next::Chat(id.to_owned());
            }
        }
        Item::Activity => {
            state.screen = Screen::Activity;
            state.scroll = Some(0);
        }
        Item::Transcript | Item::Notes => {
            state.screen = if item == Item::Transcript {
                Screen::Transcript
            } else {
                Screen::Notes
            };
            state.scroll = (item == Item::Notes).then_some(0);
            state.request(place, Op::Intelligence, json!({}));
        }
        Item::Start => {
            if !ready_to_start {
                state.feedback = Some(issue);
                if app.online && !capabilities_loaded {
                    state.request(place, Op::Capabilities, json!({}));
                }
                return Next::None;
            }
            if !app.online {
                state.feedback = Some("Offline · controls unavailable".into());
                return Next::None;
            }
            let mut body = json!({});
            if let Some(model) = model {
                body["engineering_model"] = model;
            }
            state.request(place, Op::Start, body);
        }
        _ if !app.online || !state.fresh => {
            state.feedback = Some("Refresh Meetings before using this control".into())
        }
        Item::Speak if state.can_speak() => {
            state.screen = Screen::Speech;
            state.speech.clear();
        }
        Item::Speak => {
            state.feedback =
                Some("Speak needs live audio, speech enabled and an unmuted voice mode".into())
        }
        Item::Leave if state.active() || ready => state.request(place, Op::Leave, json!({})),
        Item::Mute | Item::Interrupt | Item::Enable | Item::Mode
            if state.active() && state.phase() != "leaving" =>
        {
            let action = match item {
                Item::Mute if state.room["muted"] == true => "unmute",
                Item::Mute => "mute",
                Item::Enable if state.room["speaking_enabled"] == true => "disable-speaking",
                Item::Enable => "enable-speaking",
                Item::Interrupt => "interrupt",
                _ => "mode",
            };
            let mut body = json!({"action":action});
            if item == Item::Mode {
                let mode = MODES
                    .iter()
                    .position(|(m, _)| state.room["mode"] == *m)
                    .unwrap_or_default();
                body["mode"] = json!(MODES[(mode + 1) % MODES.len()].0);
            }
            state.request(place, Op::Control, body);
        }
        _ => state.feedback = Some("Not available in this meeting state".into()),
    }
    Next::None
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    use SelectAction::{End, Home, Next as Down, PageDown, PageUp, Previous, Submit};
    if app.meeting.writing() {
        return Next::None;
    }
    if matches!(
        key,
        Key::MouseDown { .. }
            | Key::MouseDrag { .. }
            | Key::MouseMove { .. }
            | Key::MenuClick { .. }
    ) {
        return Next::None;
    }
    let prefixed = std::mem::take(&mut app.meeting.prefixed);
    if !prefixed && app.keymap.select_uses_leader() && app.keymap.leader(&key) {
        app.meeting.prefixed = true;
        return Next::None;
    }
    let mut action = app.keymap.select_in_scope(prefixed, &key);
    let mut back = matches!(key, Key::Escape | Key::Ctrl('c'));
    if let Key::Click { row, col } = key {
        let view = presentation::layout(app, size);
        let p = &view.panel;
        if !(p.y..p.y + p.lines.len()).contains(&row)
            || !(p.x..p.x + p.width).contains(&col)
            || (row == p.y + view.close_row && col >= p.x + p.width.saturating_sub(7))
        {
            back = true;
        } else if let Some((_, index)) = view.options.iter().find(|(y, _)| row == p.y + y) {
            app.meeting.selected = *index;
            action = Some(Submit);
        } else {
            return Next::None;
        }
    } else if let Key::Wheel { up, .. } = key {
        action = Some(if up { Previous } else { Down });
    }
    let state = &mut app.meeting;
    if back {
        match state.screen {
            Screen::Review => state.screen = Screen::Speech,
            Screen::Transcript => state.return_to_room(Item::Transcript),
            Screen::Notes => state.return_to_room(Item::Notes),
            Screen::Activity => state.return_to_room(Item::Activity),
            Screen::Speech => state.return_to_room(Item::Speak),
            Screen::Room => app.modal = Modal::None,
        }
        return Next::None;
    }
    if !presentation::usable(size) {
        return Next::None;
    }
    if state.screen == Screen::Speech {
        if matches!(action, Some(Submit)) {
            let text = state.speech.text();
            if !app.online || !state.can_speak() {
                state.feedback = Some("Room changed · speech was not sent".into());
            } else if text.trim().is_empty()
                || text.encode_utf16().count() > 2000
                || crate::terminal_text::needs_escape(&text.replace('\n', ""))
            {
                state.feedback = Some("Enter 1–2000 characters without controls".into());
            } else {
                state.feedback = None;
                state.screen = Screen::Review;
                state.review_size = size;
                state.selected = 0;
                state.scroll = Some(0);
            }
        } else {
            state.speech.edit(key);
        }
        return Next::None;
    }
    if state.reading() || matches!(state.screen, Screen::Review | Screen::Activity) {
        let review = state.screen == Screen::Review;
        if review && state.review_size != size {
            state.review_size = size;
            state.selected = 0;
            state.scroll = Some(0);
            state.feedback = Some("Size changed · review from the start".into());
            return Next::None;
        }
        state.scroll_width =
            crate::dialog::bounded_width(size.0, crate::dialog::PANEL_WIDTH).saturating_sub(6);
        let (page, max) = presentation::range(app, size);
        let state = &mut app.meeting;
        let top = state.scroll.unwrap_or(max).min(max);
        match action {
            Some(Previous) if review => state.selected = 0,
            Some(Down) if review => state.selected = 1,
            Some(Submit) if review => {
                if state.selected == 0 {
                    state.screen = Screen::Speech;
                } else if top < max {
                    state.feedback = Some("Review the rest of the message first".into());
                    state.scroll = Some((top + page).min(max));
                    state.selected = 0;
                } else if app.online && state.can_speak() && state.pending.is_none() {
                    let text = state.speech.text();
                    state.request(
                        &app.location,
                        Op::Speak,
                        json!({"text":text,"reviewed":true}),
                    );
                    state.return_to_room(Item::Speak);
                } else {
                    state.feedback = Some("Room changed · speech was not sent".into());
                    state.screen = Screen::Speech;
                }
            }
            Some(Home) => state.scroll = Some(0),
            Some(End) if review && top < max => {
                state.feedback = Some("Review the rest of the message first".into());
                state.selected = 0;
            }
            Some(End) => state.scroll = None,
            Some(PageUp | Previous) => {
                state.scroll = Some(top.saturating_sub(if matches!(action, Some(PageUp)) {
                    page
                } else {
                    1
                }))
            }
            Some(PageDown | Down) => {
                if review {
                    state.feedback = None;
                    state.selected = 0;
                }
                state.scroll = Some(
                    (top + if matches!(action, Some(PageDown)) {
                        page
                    } else {
                        1
                    })
                    .min(max),
                )
            }
            _ => {}
        }
        return Next::None;
    }
    let items = presentation::items(state);
    let last = items.len() - 1;
    state.selected = state.selected.min(last);
    let item = items[state.selected];
    match action {
        Some(Submit) => return activate(app, item),
        Some(Down) => state.selected = (state.selected + 1) % items.len(),
        Some(Previous) => state.selected = state.selected.checked_sub(1).unwrap_or(last),
        Some(PageUp) => state.selected = state.selected.saturating_sub(8),
        Some(PageDown) => state.selected = (state.selected + 8).min(last),
        Some(Home) => state.selected = 0,
        Some(End) => state.selected = last,
        _ => {}
    }
    Next::None
}
