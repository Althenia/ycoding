use crate::{
    decision::Call,
    keymap::SelectAction,
    session::{self, App, Modal},
    terminal::{self, Editor, Key},
    wire::{self, field},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use ycoding_client::{Client, Location, Scope};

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

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
enum Screen {
    Setup,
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
    Link,
    Workspace,
    Agent,
    Engineering,
    Provider,
    Model,
    Profile,
    Voice,
    Mode,
    Enable,
    Start,
    Join,
    Chat,
    RetryAgent,
    Transcript,
    Notes,
    Activity,
    Mute,
    Interrupt,
    Speak,
    Leave,
    Refresh,
    New,
}

#[derive(Default)]
struct Setup {
    link: Editor,
    agent: Option<String>,
    engineering: Option<Value>,
    provider: Option<String>,
    model: Editor,
    profile: Editor,
    voice: Editor,
    invalid_labels: Vec<Item>,
    mode: usize,
    enable: bool,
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

impl Setup {
    fn editor(&mut self, item: Item) -> Option<&mut Editor> {
        match item {
            Item::Link => Some(&mut self.link),
            Item::Model => Some(&mut self.model),
            Item::Profile => Some(&mut self.profile),
            Item::Voice => Some(&mut self.voice),
            _ => None,
        }
    }

    fn start(&self, app: &App) -> Option<Value> {
        if !self.invalid_labels.is_empty() {
            return None;
        }
        let mut body = json!({});
        if let Some(model) = self
            .engineering
            .clone()
            .or_else(|| crate::target::model(app))
        {
            body["engineering_model"] = model;
        }
        if let Some(provider) = &self.provider {
            body["live_provider"] = json!(provider);
        }
        for (name, value) in [
            ("live_model", &self.model),
            ("live_profile", &self.profile),
            ("voice", &self.voice),
        ] {
            let value = value.text();
            if !label(&value) {
                return None;
            }
            if !value.trim().is_empty() {
                body[name] = json!(value.trim());
            }
        }
        Some(body)
    }

    fn join(&self) -> Value {
        json!({"meet": self.link.text().trim(), "mode": MODES[self.mode].0,
            "speaking_enabled": self.enable})
    }
}

#[derive(Default)]
pub(crate) struct State {
    screen: Screen,
    selected: usize,
    setup: Setup,
    pending_agent: Option<String>,
    caps: Value,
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
    joining: bool,
    admission_unknown: bool,
    prefixed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Capabilities,
    Current,
    Snapshot,
    Intelligence,
    Start,
    Agent,
    Join,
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
            Self::Agent => "session.switchAgent",
            Self::Join => "meeting.join",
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

    fn active(&self) -> bool {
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

    fn switch_agent(&mut self) {
        if let Some(agent) = &self.pending_agent
            && let Some(id) = field(&self.room, "session_id")
        {
            self.feedback = None;
            self.queue(
                Op::Agent,
                session::session_call(Op::Agent.name(), id, json!({"agent":agent})),
            );
        }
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
            self.admission_unknown = self.pending == Some(Op::Join);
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
        self.joining = false;
        self.fresh = false;
        self.refresh = Some(Instant::now());
    }

    fn forget_room(&mut self) {
        self.room = Value::Null;
        self.admission_unknown = false;
        self.read_error = None;
        self.pending_agent = None;
        self.notes = Value::Null;
        self.setup = Setup::default();
        self.speech.clear();
        self.screen = Screen::Room;
        self.selected = 0;
        self.joining = false;
    }
}

pub(crate) fn reset(app: &mut App) {
    if matches!(app.modal, Modal::Meeting) {
        app.modal = Modal::None;
    }
    app.meeting = State {
        serial: app.meeting.serial,
        ..State::default()
    };
}

pub(crate) fn open(app: &mut App, new: bool) {
    let agent = crate::target::agent(app)
        .and_then(|v| field(v, "id"))
        .map(str::to_owned);
    let state = &mut app.meeting;
    app.modal = Modal::Meeting;
    if state.writing() {
        return;
    }
    state.selected = 0;
    state.prefixed = false;
    state.read_error = None;
    state.speech.clear();
    state.fresh = false;
    if new
        && (state.pending_agent.is_none() || matches!(state.phase(), "left" | "denied" | "failed"))
    {
        state.screen = Screen::Setup;
        state.setup = Setup {
            agent,
            ..Setup::default()
        };
        state.feedback = None;
        state.caps = Value::Null;
        state.request(&app.location, Op::Capabilities, json!({}));
    } else {
        state.screen = Screen::Room;
        state.request(&app.location, Op::Current, json!({}));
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
        let op = if matches!(app.modal, Modal::Meeting) && state.screen == Screen::Setup {
            Op::Capabilities
        } else {
            Op::Snapshot
        };
        state.request(&app.location, op, json!({}));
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
            if op.writes() {
                state.feedback = Some(error);
            } else {
                state.read_error = Some(error);
                if state.active() && matches!(op, Op::Snapshot | Op::Intelligence) {
                    state.refresh = Some(Instant::now() + Duration::from_secs(2));
                }
            }
            state.joining = false;
            if op == Op::Agent || op == Op::Join || op == Op::Speak {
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
        if state.caps.is_null() {
            state.setup.provider = field(&value, "default_provider")
                .filter(|value| label(value))
                .map(str::to_owned);
        }
        state.caps = value;
        if state.screen == Screen::Room
            && state.caps["configured"] == true
            && state.pending_agent.is_none()
        {
            state.feedback = None;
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
    } else if op != Op::Agent {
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
        if (state.admission_unknown && state.active())
            || matches!(state.phase(), "denied" | "failed" | "left")
        {
            state.admission_unknown = false;
            state.feedback = None;
            state.setup = Setup::default();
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
        state.pending_agent = state.setup.agent.take();
        if state.pending_agent.is_some() {
            state.switch_agent();
            return None;
        }
    }
    if op == Op::Agent {
        state.pending_agent = None;
    }
    if matches!(op, Op::Start | Op::Agent)
        && std::mem::take(&mut state.joining)
        && visible
        && state.phase() == "ready"
    {
        state.request(&app.location, Op::Join, state.setup.join());
        return None;
    }
    if op == Op::Join {
        state.setup = Setup::default();
        state.screen = Screen::Room;
        state.selected = 0;
    }
    if state.active() {
        state.refresh = Some(Instant::now() + Duration::from_secs(2));
    }
    if matches!(op, Op::Snapshot | Op::Current) && visible {
        if state.reading() {
            state.request(&app.location, Op::Intelligence, json!({}));
        } else if state.phase() == "ready" && state.caps.is_null() {
            state.request(&app.location, Op::Capabilities, json!({}));
        }
    }
    if matches!(op, Op::Start | Op::Agent | Op::Join) && visible {
        return field(&state.room, "session_id").map(str::to_owned);
    }
    None
}

pub(crate) enum Next {
    None,
    Chat(String),
    Workspaces,
}

fn next<T: PartialEq + Clone>(values: impl Iterator<Item = T>, current: &Option<T>) -> Option<T> {
    let values = values.collect::<Vec<_>>();
    let index = values
        .iter()
        .position(|s| Some(s) == current.as_ref())
        .map_or(0, |i| i + 1);
    values.get(index).or_else(|| values.first()).cloned()
}

fn activate(app: &mut App, item: Item) -> Next {
    let creating = app.meeting.screen == Screen::Setup;
    if item == Item::New {
        open(app, true);
        return Next::None;
    }
    if item == Item::Agent {
        app.meeting.setup.agent = next(
            app.selectable_agents()
                .into_iter()
                .filter_map(|a| field(a, "id").map(str::to_owned)),
            &app.meeting.setup.agent,
        );
        return Next::None;
    }
    if item == Item::Engineering {
        let current = app
            .meeting
            .setup
            .engineering
            .clone()
            .or_else(|| crate::target::model(app));
        if let Some(route) = next(crate::model::engineering_routes(&app.models), &current) {
            app.meeting.setup.engineering = Some(route);
            app.meeting.feedback = None;
        } else {
            app.meeting.feedback = Some("No alternate engineering model available".into());
        }
        return Next::None;
    }
    let state = &mut app.meeting;
    let place = &app.location;
    let ready = creating || state.phase() == "ready";
    let form = &mut state.setup;
    match item {
        Item::Workspace => return Next::Workspaces,
        Item::Provider => {
            form.provider = next(
                state.caps["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p.as_str().filter(|value| label(value)).map(str::to_owned)),
                &form.provider,
            );
            form.model.clear();
            form.profile.clear();
            form.voice.clear();
            form.invalid_labels.clear();
        }
        Item::Mode if ready => form.mode = (form.mode + 1) % MODES.len(),
        Item::Enable if ready => form.enable = !form.enable,
        Item::Link | Item::Model | Item::Profile | Item::Voice => state.selected += 1,
        Item::Refresh => {
            state.feedback = None;
            state.request(
                place,
                if creating {
                    Op::Capabilities
                } else {
                    Op::Current
                },
                json!({}),
            );
        }
        Item::Chat | Item::Join if !creating && state.pending_agent.is_some() => {
            state.feedback = Some("Agent not confirmed · Retry agent first".into());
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
        _ if !app.online || (!creating && !state.fresh) => {
            state.feedback = Some("Refresh Meetings before using this control".into())
        }
        Item::RetryAgent => state.switch_agent(),
        Item::Join if ycoding_schema::meeting::meet_code(form.link.text().trim()).is_none() => {
            state.feedback = Some("Enter a valid Google Meet link or code".into())
        }
        Item::Join if state.caps["configured"] != true || state.caps["enabled"] != true => {
            state.feedback = Some(
                field(&state.caps, "setup_issue")
                    .unwrap_or("Set up the host participant before joining")
                    .to_owned(),
            );
            if !creating {
                state.request(place, Op::Capabilities, json!({}));
            }
        }
        Item::Start | Item::Join if creating => {
            let Some(body) = app.meeting.setup.start(app) else {
                app.meeting.feedback =
                    Some("Invalid label · use a model, profile or voice name".into());
                return Next::None;
            };
            app.meeting.joining = item == Item::Join;
            app.meeting.request(place, Op::Start, body);
        }
        Item::Join if ready => state.request(place, Op::Join, state.setup.join()),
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
            if app.meeting.screen != Screen::Review
                && app
                    .meeting
                    .setup
                    .editor(presentation::items(&app.meeting)[*index])
                    .is_some()
            {
                return Next::None;
            }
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
            _ => {
                if state.screen == Screen::Setup {
                    state.setup = Setup::default();
                    state.pending = None;
                    state.queued = None;
                    state.refresh = Some(Instant::now());
                }
                state.screen = Screen::Room;
                app.modal = Modal::None;
            }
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
        Some(Home | End) if state.setup.editor(item).is_none() => {
            state.selected = if matches!(action, Some(Home)) {
                0
            } else {
                last
            }
        }
        _ => {
            if state.setup.invalid_labels.contains(&item) {
                if matches!(key, Key::Backspace | Key::Delete) {
                    state.setup.invalid_labels.retain(|bad| *bad != item);
                    state.feedback = None;
                }
            } else if let Some(editor) = state.setup.editor(item) {
                if let Key::Paste(text) = key {
                    editor.insert(if item == Item::Link {
                        text.trim()
                    } else {
                        &text
                    });
                } else if !matches!(key, Key::Newline) {
                    editor.edit(key);
                }
                let limit = if item == Item::Model { 256 } else { 128 };
                if item != Item::Link
                    && (!label(&editor.text()) || editor.text().encode_utf16().count() > limit)
                {
                    editor.clear();
                    state.setup.invalid_labels.push(item);
                }
            }
        }
    }
    Next::None
}
