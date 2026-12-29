use crate::style::Color;
use crate::{
    actions::{Variant, toast},
    dialog::{self, Layout, Panel, Select, SelectOption, View},
    palette::Command,
    session::App,
    terminal::{Frame, Key},
    transcript::Anchor,
    wire::{self, field},
};
use serde_json::{Value, json};
use std::path::PathBuf;
use ycoding_client::{Client, Scope, transcript::Place};

const STASH_LIMIT: usize = 50;
const DROP: Color = Color::Rgb {
    r: 255,
    g: 255,
    b: 255,
};

#[derive(Default)]
pub(crate) struct State {
    pub stash: Stash,
    pub dialog: Option<StashDialog>,
    pub aligned: Option<String>,
    paging: Option<Jump>,
    origin: Option<Position>,
    returns: Option<Position>,
}

struct Position {
    session: Option<String>,
    anchor: Option<Anchor>,
    view: Option<crate::sheet::View>,
}

pub(crate) fn hold(app: &mut App) {
    app.navigation.origin = Some(Position {
        session: app.id.clone(),
        anchor: app.transcript.anchor.clone(),
        view: None,
    });
}

pub(crate) fn jumped(app: &mut App) {
    if let Some(origin) = app.navigation.origin.take() {
        app.navigation.returns = Some(origin);
    }
}

pub(crate) fn jumped_from_view(app: &mut App) {
    jumped(app);
    let view = app.sheets.view;
    if let Some(position) = &mut app.navigation.returns {
        position.view = Some(view);
    }
}

pub(crate) fn can_return(app: &App) -> bool {
    app.navigation
        .returns
        .as_ref()
        .is_some_and(|position| position.session == app.id)
}

impl State {
    pub(crate) fn load() -> Self {
        Self {
            stash: Stash::load(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Jump {
    First,
    LastUser,
}

#[derive(Default)]
pub(crate) struct Stash {
    pub file: Option<PathBuf>,
    pub entries: Vec<Value>,
}

#[derive(Default)]
pub(crate) struct StashDialog {
    pub select: Select,
    pub armed: Option<usize>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Op {
    Background(String),
    Sibling {
        parent: String,
        current: String,
        forward: bool,
    },
    QuickSwitch(usize),
}

pub(crate) enum Outcome {
    Done,
    Switch(Option<String>),
}

#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    None,
    Older,
    Op(Op),
    Switch(String),
}

pub(crate) fn run(app: &mut App, command: Command) -> Next {
    match command {
        Command::FirstMessage => {
            hold(app);
            jumped(app);
            first(app)
        }
        Command::LastMessage => {
            hold(app);
            jumped(app);
            app.transcript.return_to_latest();
            app.navigation.aligned = None;
            app.navigation.paging = None;
            Next::None
        }
        Command::LastUser => {
            hold(app);
            jumped(app);
            last_user(app)
        }
        Command::ReturnPosition => {
            if can_return(app)
                && let Some(position) = app.navigation.returns.take()
            {
                app.transcript.anchor = position.anchor;
                app.navigation.aligned = None;
                app.navigation.paging = None;
                if let Some(view) = position.view {
                    app.sheets.view = view;
                }
            }
            Next::None
        }
        Command::Scrollbar => {
            let next = !app.settings.scrollbar();
            save(app, "scrollbar", json!(next));
            Next::None
        }
        Command::Grouping => {
            let next = if app.settings.grouping() {
                "none"
            } else {
                "auto"
            };
            save(app, "grouping", json!(next));
            Next::None
        }
        Command::Background => app
            .id
            .clone()
            .map_or(Next::None, |id| Next::Op(Op::Background(id))),
        Command::Parent => field(&app.transcript.info, "parentID")
            .filter(|id| !crate::switcher::suppressed(app, id))
            .map_or(Next::None, |parent| Next::Switch(parent.to_owned())),
        Command::NextChild | Command::PreviousChild => {
            match (field(&app.transcript.info, "parentID"), app.id.clone()) {
                (Some(parent), Some(current)) => Next::Op(Op::Sibling {
                    parent: parent.to_owned(),
                    current,
                    forward: command == Command::NextChild,
                }),
                _ => Next::None,
            }
        }
        Command::QuickSwitch(slot) => {
            let slots = crate::switcher::quick_slots(app);
            slot.checked_sub(1)
                .and_then(|at| slots.get(at))
                .cloned()
                .map_or(Next::Op(Op::QuickSwitch(slot)), Next::Switch)
        }
        Command::Stash => {
            let text = app.draft.text().clone();
            if text.is_empty() {
                return Next::None;
            }
            stash(app).push(&text, crate::session::epoch_millis());
            app.draft.clear();
            Next::None
        }
        Command::StashPop => {
            if let Some(entry) = stash(app).pop() {
                restore(app, &entry);
            }
            Next::None
        }
        Command::StashList => {
            app.navigation.dialog = Some(StashDialog::default());
            Next::None
        }
        _ => Next::None,
    }
}

pub(crate) fn title(app: &App, command: Command) -> Option<String> {
    (command == Command::Grouping).then(|| {
        if app.settings.grouping() {
            "Show tool calls individually"
        } else {
            "Group related tool calls"
        }
        .into()
    })
}

pub(crate) fn stashed(app: &App) -> bool {
    !app.navigation.stash.entries.is_empty()
}

fn save(app: &mut App, key: &str, value: Value) {
    if app.settings.update(&["session", key], value).is_err() {
        toast(
            app,
            Variant::Error,
            None,
            "Failed to update CLI config",
            5000,
        );
    }
}

fn first(app: &mut App) -> Next {
    app.navigation.aligned = None;
    if app.transcript.before.is_some() {
        if app.transcript.bounded {
            app.navigation.paging = None;
            app.transcript.want(Place::Oldest);
            return Next::None;
        }
        app.navigation.paging = Some(Jump::First);
        return Next::Older;
    }
    app.navigation.paging = None;
    to_first(app);
    Next::None
}

pub(crate) fn to_first(app: &mut App) {
    let Some(id) = app
        .transcript
        .messages
        .first()
        .and_then(|item| field(item, "id"))
    else {
        return;
    };
    app.transcript.anchor = Some(Anchor {
        id: id.to_owned(),
        line: 0,
    });
}

fn last_user(app: &mut App) -> Next {
    if app.transcript.away() {
        app.transcript.return_to_latest();
    }
    let found = app.transcript.messages.iter().rev().find_map(|message| {
        (field(message, "type") == Some("user")
            && message["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty()))
        .then(|| field(message, "id"))
        .flatten()
        .map(str::to_owned)
    });
    match found {
        Some(id) => {
            app.navigation.paging = None;
            app.transcript.anchor = Some(Anchor {
                id: id.clone(),
                line: 1,
            });
            app.navigation.aligned = Some(id);
            Next::None
        }
        None if app.transcript.before.is_some() => {
            app.navigation.paging = Some(Jump::LastUser);
            Next::Older
        }
        None => Next::None,
    }
}

pub(crate) fn paged(app: &mut App, loaded: bool) -> bool {
    let Some(jump) = app.navigation.paging.take() else {
        return false;
    };
    if !loaded {
        return false;
    }
    let next = match jump {
        Jump::First => first(app),
        Jump::LastUser => last_user(app),
    };
    matches!(next, Next::Older)
}

pub(crate) fn scrolled(app: &mut App) {
    app.transcript.cancel_jump();
    app.navigation.aligned = None;
    app.navigation.paging = None;
}

pub(crate) async fn perform(client: &Client, op: Op) -> Outcome {
    match op {
        Op::Background(id) => {
            let _ = wire::read(
                client,
                "session.background",
                Scope::Session(id.clone()),
                json!({"params":{"sessionID":id}}),
            )
            .await;
            Outcome::Done
        }
        Op::Sibling {
            parent,
            current,
            forward,
        } => Outcome::Switch(sibling(client, &parent, &current, forward).await),
        Op::QuickSwitch(slot) => Outcome::Switch(quick(client, slot).await),
    }
}

pub(crate) fn apply(app: &App, outcome: Outcome) -> Option<String> {
    match outcome {
        Outcome::Done => None,
        Outcome::Switch(target) => {
            target.filter(|id| app.id.as_ref() != Some(id) && !crate::switcher::suppressed(app, id))
        }
    }
}

async fn sibling(client: &Client, parent: &str, current: &str, forward: bool) -> Option<String> {
    let mut children = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let page = wire::read(
            client,
            "session.subagent.list",
            Scope::Session(parent.to_owned()),
            crate::composer::tasks_request(parent, cursor.as_deref()),
        )
        .await
        .ok()?;
        let page = &page["data"];
        children.extend(
            page["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|task| field(task, "sessionID"))
                .map(str::to_owned),
        );
        cursor = field(&page["cursor"], "next").map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    neighbor(&children, current, forward)
}

pub(crate) fn neighbor(children: &[String], current: &str, forward: bool) -> Option<String> {
    let at = children.iter().position(|id| id == current)?;
    let count = children.len();
    let next = if forward {
        (at + 1) % count
    } else {
        (at + count - 1) % count
    };
    (next != at).then(|| children[next].clone())
}

async fn quick(client: &Client, slot: usize) -> Option<String> {
    let result = wire::read(
        client,
        "session.list",
        Scope::Machine,
        json!({"query":{"parentID":null,"background":"exclude","order":"pinned","limit":50}}),
    )
    .await
    .ok()?;
    slots(result["data"]["data"].as_array()?)
        .get(slot.checked_sub(1)?)
        .cloned()
}

pub(crate) fn slots(sessions: &[Value]) -> Vec<String> {
    let mut pinned = sessions
        .iter()
        .filter(|item| {
            item["parentID"].is_null()
                && item["origin"] != "dots-unattributed"
                && !item["time"]["archived"].is_number()
                && !crate::switcher::is_removed(item)
        })
        .filter_map(|item| Some((item["time"]["pinned"].as_f64()?, field(item, "id")?)))
        .collect::<Vec<_>>();
    pinned.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    let mut seen = std::collections::BTreeSet::new();
    pinned.retain(|(_, id)| seen.insert(*id));
    pinned
        .into_iter()
        .take(9)
        .map(|(_, id)| id.to_owned())
        .collect()
}

fn stash(app: &mut App) -> &mut Stash {
    &mut app.navigation.stash
}

fn restore(app: &mut App, entry: &Value) {
    let text = entry["prompt"]["text"].as_str().unwrap_or_default();
    app.draft.clear();
    app.draft.insert(text);
}

impl Stash {
    fn load() -> Self {
        let file = stash_path();
        let entries = file
            .as_deref()
            .and_then(|file| std::fs::read_to_string(file).ok())
            .map(|text| parse(&text))
            .unwrap_or_default();
        Self { file, entries }
    }

    fn push(&mut self, text: &str, now: u64) {
        let entry = json!({"prompt":{"text":text,"pasted":[]},"timestamp":now});
        self.entries.push(entry.clone());
        if self.entries.len() > STASH_LIMIT {
            let excess = self.entries.len() - STASH_LIMIT;
            self.entries.drain(..excess);
            self.write();
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        use std::io::Write as _;
        let _ = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(file)
            })
            .and_then(|mut handle| writeln!(handle, "{entry}"));
    }

    fn pop(&mut self) -> Option<Value> {
        let entry = self.entries.pop()?;
        self.write();
        Some(entry)
    }

    fn remove(&mut self, index: usize) -> Option<Value> {
        if index >= self.entries.len() {
            return None;
        }
        let entry = self.entries.remove(index);
        self.write();
        Some(entry)
    }

    fn write(&self) {
        let Some(file) = &self.file else {
            return;
        };
        let text = self
            .entries
            .iter()
            .map(|entry| format!("{entry}\n"))
            .collect::<String>();
        let _ = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(file, text));
    }
}

fn stash_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    if let Some(state) = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(state.join("ycoding").join("prompt-stash.jsonl"));
    }
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())?;
    Some(
        home.join(".ycoding")
            .join("state")
            .join("prompt-stash.jsonl"),
    )
}

pub(crate) fn parse(text: &str) -> Vec<Value> {
    let entries = text
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| {
            entry["prompt"]["text"].is_string()
                && entry["prompt"]["pasted"].is_array()
                && entry["timestamp"].is_number()
        })
        .collect::<Vec<_>>();
    let skip = entries.len().saturating_sub(STASH_LIMIT);
    entries.into_iter().skip(skip).collect()
}

pub(crate) fn engaged(app: &App) -> bool {
    app.navigation.dialog.is_some()
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) {
    let now = crate::session::epoch_millis();
    let shortcut = delete_shortcut(app);
    let entries = stash(app).entries.clone();
    let Some(state) = app.navigation.dialog.as_mut() else {
        return;
    };
    let options = options(&entries, state.armed, &shortcut, now);
    let view = View::new(&options, &state.select.filter.text());
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
    let index = |state: &StashDialog| {
        view.order
            .get(state.select.selected)
            .map(|at| entries.len() - 1 - at)
    };
    if app.keymap.commands(false, &key).contains(&"stash_delete") {
        let Some(target) = index(state) else {
            return;
        };
        if state.armed == Some(target) {
            state.armed = None;
            stash(app).remove(target);
            return;
        }
        state.armed = Some(target);
        return;
    }
    let before = state.select.selected;
    match state.select.bound_key(key, &app.keymap, &view, viewport) {
        dialog::Outcome::Close => app.navigation.dialog = None,
        dialog::Outcome::Submit(at) => {
            app.navigation.dialog = None;
            if let Some(entry) = stash(app).remove(entries.len() - 1 - at) {
                restore(app, &entry);
            }
        }
        dialog::Outcome::None => {
            if state.select.selected != before {
                state.armed = None;
            }
        }
    }
}

fn delete_shortcut(app: &App) -> String {
    app.keymap
        .display("stash_delete")
        .split(", ")
        .next()
        .unwrap_or_default()
        .replace('⌃', "ctrl+")
}

fn options(entries: &[Value], armed: Option<usize>, shortcut: &str, now: u64) -> Vec<SelectOption> {
    entries
        .iter()
        .enumerate()
        .rev()
        .map(|(index, entry)| {
            let text = entry["prompt"]["text"].as_str().unwrap_or_default();
            let pasted = entry["prompt"]["pasted"].as_array().map_or(0, Vec::len);
            let lines = text.matches('\n').count() + 1;
            SelectOption {
                title: if armed == Some(index) {
                    format!("Press {shortcut} again to confirm")
                } else {
                    preview(text)
                },
                description: Some(relative(entry["timestamp"].as_f64().unwrap_or(0.0), now)),
                category: String::new(),
                keywords: String::new(),
                footer: match (pasted, lines) {
                    (1, _) => "1 file".into(),
                    (0, 1) => String::new(),
                    (0, lines) => format!("~{lines} lines"),
                    (pasted, _) => format!("{pasted} files"),
                },
                current: false,
            }
        })
        .collect()
}

fn preview(text: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    let first = text.split('\n').next().unwrap_or_default().trim();
    let parts = first.graphemes(true).collect::<Vec<_>>();
    if parts.len() <= 50 {
        return first.to_owned();
    }
    format!("{}…", parts[..49].concat())
}

pub(crate) fn relative(timestamp: f64, now: u64) -> String {
    let diff = now as f64 - timestamp;
    let seconds = (diff / 1000.0).floor();
    let minutes = (seconds / 60.0).floor();
    let hours = (minutes / 60.0).floor();
    let days = (hours / 24.0).floor();
    if seconds < 60.0 {
        return "just now".into();
    }
    if minutes < 60.0 {
        return format!("{minutes} min ago");
    }
    if hours < 24.0 {
        return format!("{hours} hr ago");
    }
    if days == 1.0 {
        return "yesterday".into();
    }
    if days < 7.0 {
        return format!("{days} days ago");
    }
    let ms = timestamp as i64;
    let offset = crate::fork::local_offset(ms);
    let day = (ms.div_euclid(1000) + offset).div_euclid(86_400);
    let (year, month, date) = civil(day);
    format!("{} · {month}/{date}/{year}", crate::fork::clock(ms, offset))
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

pub(crate) fn overlay(app: &App, frame: &mut Frame, size: (usize, usize)) {
    let Some(state) = &app.navigation.dialog else {
        return;
    };
    let entries = &app.navigation.stash.entries;
    dialog::overlay(
        frame,
        panel(
            state,
            entries,
            &delete_shortcut(app),
            size,
            crate::session::epoch_millis(),
        ),
    );
}

pub(crate) fn panel(
    state: &StashDialog,
    entries: &[Value],
    shortcut: &str,
    size: (usize, usize),
    now: u64,
) -> Panel {
    let options = options(entries, state.armed, shortcut, now);
    let view = View::new(&options, &state.select.filter.text());
    let mut panel = dialog::select_panel(
        "Stashes",
        &state.select,
        &options,
        &view,
        size,
        Layout::Dialog,
    );
    if state.armed.is_some() {
        let viewport = dialog::viewport(Layout::Dialog, size, &view);
        let row = dialog::LIST_TOP + state.select.selected.saturating_sub(state.select.offset);
        if state.select.selected >= state.select.offset
            && state.select.selected < state.select.offset + viewport
            && let Some(line) = panel.lines.get_mut(row)
        {
            for (style, _) in &mut line.spans {
                if style.background_color == Some(dialog::SELECTED) {
                    style.foreground_color = Some(crate::chrome::ERROR);
                }
            }
        }
    }
    let width = panel.width;
    let room = size.1.saturating_sub(panel.y + panel.lines.len());
    let footer = dialog::row(
        width,
        vec![
            (6, "⌃x".into(), dialog::style(DROP, dialog::PANEL, false)),
            (9, "k".into(), dialog::style(DROP, dialog::PANEL, false)),
            (11, "drop".into(), dialog::style(DROP, dialog::PANEL, false)),
            (
                17,
                shortcut.to_owned(),
                dialog::style(dialog::TEXT, dialog::PANEL, false),
            ),
            (
                18 + crate::terminal::cell_width(shortcut),
                "drop".into(),
                dialog::style(dialog::SUBDUED, dialog::PANEL, false),
            ),
        ],
    );
    panel.lines.extend(
        [
            footer,
            dialog::row(width, Vec::new()),
            dialog::row(width, Vec::new()),
        ]
        .into_iter()
        .take(room),
    );
    panel
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        testing::{compare, encode, fixture},
        view,
    };
    use ycoding_client::Location;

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
        });
        app.transcript.messages = (0..6)
            .flat_map(|index| {
                let answer = (1..=4)
                    .map(|line| format!("Answer {} line {line}", index + 1))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                [
                    json!({"id": format!("msg_user_{index}"), "type": "user", "text": format!("Question {}", index + 1),
                        "time": {"created": index * 10_000 + 1, "consumed": index * 10_000 + 2}}),
                    json!({"id": format!("msg_assistant_{index}"), "type": "assistant", "agent": "build",
                        "model": {"providerID": "test", "id": "test-model"},
                        "content": [{"type": "text", "text": answer}], "finish": "stop",
                        "time": {"created": index * 10_000 + 2_000, "completed": index * 10_000 + 4_000}}),
                ]
            })
            .collect();
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = json!({
            "mode": "normal", "permissions": "manual", "guardrails": "manual", "answers": "manual",
            "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual",
                "inherited": {}, "deferred": false, "guardrailsEnabled": true},
        });
        app.transcript.still = true;
        app.transcript.zone = Some(0);
        app
    }

    fn render(app: &App, size: (usize, usize)) -> String {
        encode(&view::frame(app, size), (0, 0, size.0, size.1))
    }

    fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
        let label = format!("commands-{name}-{}x{}", size.0, size.1);
        compare(
            &label,
            &fixture(&format!("{label}.panel")),
            &render(app, size),
        )
    }

    fn palette(app: &mut App, title: &str, size: (usize, usize)) {
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('/'), size);
        for letter in title.chars() {
            app.press(Key::Char(letter), size);
        }
        app.press(Key::Enter, size);
    }

    #[test]
    fn transcript_jumps_match_the_bun_oracle() {
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            let mut first = app();
            palette(&mut first, "First message", size);
            failures.extend(check("first", &first, size));
            palette(&mut first, "Last message", size);
            failures.extend(check("last", &first, size));
            let mut last = app();
            palette(&mut last, "Jump to last user message", size);
            assert_eq!(last.navigation.aligned.as_deref(), Some("msg_user_5"));
            failures.extend(check("last-user", &last, size));
            last.press(Key::PageUp, size);
            assert!(last.navigation.aligned.is_none());
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn jump_keys_fire_only_on_an_empty_draft() {
        let size = (110, 50);
        let mut app = app();
        app.press(Key::Home, size);
        assert_eq!(
            app.transcript
                .anchor
                .as_ref()
                .map(|anchor| anchor.id.as_str()),
            Some("msg_user_0")
        );
        app.press(Key::End, size);
        assert!(app.transcript.anchor.is_none());
        app.press(Key::Ctrl('g'), size);
        assert!(app.transcript.anchor.is_some());
        app.press(Key::End, size);
        app.press(Key::Char('a'), size);
        app.press(Key::Home, size);
        assert!(app.transcript.anchor.is_none());
        assert_eq!(app.draft.text(), "a");
    }

    #[test]
    fn jumps_page_older_history_until_the_target_is_loaded() {
        let mut app = app();
        app.transcript
            .messages
            .retain(|item| item["type"] == "assistant");
        app.transcript.before = Some("cursor".into());
        assert_eq!(run(&mut app, Command::LastUser), Next::Older);
        assert!(paged(&mut app, true));
        app.transcript.before = None;
        assert_eq!(run(&mut app, Command::FirstMessage), Next::None);
        app.transcript.before = Some("cursor".into());
        assert_eq!(run(&mut app, Command::FirstMessage), Next::Older);
        assert!(!paged(&mut app, false));
        assert!(!paged(&mut app, true));
    }

    #[test]
    fn scrolling_does_not_paint_over_the_time_or_hide_the_thumb() {
        for size in [(110, 50), (80, 24)] {
            let mut app = app();
            app.apply_settings(crate::settings::Settings::with(
                json!({"session": {"scrollbar": true}}),
            ));
            for title in ["First message", "Last message"] {
                palette(&mut app, title, size);
                let grid = crate::testing::grid(&view::frame(&app, size));
                let rows = grid.rows();
                let mut times = 0;
                let mut thumbs = 0;
                for (y, row) in rows.iter().enumerate() {
                    if row.contains("▰  You") || row.contains("✦  YCoding") {
                        assert!(row.contains("00:00"), "{size:?} {title}: {row}");
                        times += 1;
                    }
                    let cell = &grid.row(y)[size.0 - 4];
                    if matches!(cell.symbol(), "▀" | "▄" | "█") {
                        assert_eq!(cell.fg, crate::testing::rgb(crate::chrome::LABEL));
                        thumbs += 1;
                    }
                }
                assert!(times > 0 && thumbs > 0, "{size:?} {title}: {rows:?}");
            }
        }
    }

    #[test]
    fn the_scrollbar_matches_the_bun_oracle() {
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            let mut app = app();
            app.apply_settings(crate::settings::Settings::with(
                json!({"session": {"scrollbar": true}}),
            ));
            failures.extend(check("scrollbar", &app, size));
            if size.0 == 110 {
                palette(&mut app, "First message", size);
                failures.extend(check("scrollbar-first", &app, size));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn session_toggles_save_to_the_cli_config() {
        let size = (110, 50);
        let mut app = app();
        assert!(!app.settings.scrollbar());
        palette(&mut app, "Toggle session scrollbar", size);
        assert!(app.settings.scrollbar());
        let titles = |app: &App| {
            crate::palette::options(app)
                .0
                .into_iter()
                .map(|option| option.title)
                .collect::<Vec<_>>()
        };
        assert!(titles(&app).contains(&"Show tool calls individually".to_owned()));
        palette(&mut app, "Show tool calls individually", size);
        assert!(!app.settings.grouping());
        assert!(titles(&app).contains(&"Group related tool calls".to_owned()));
        palette(&mut app, "Group related tool calls", size);
        assert!(app.settings.grouping());
        palette(&mut app, "Toggle session scrollbar", size);
        assert!(!app.settings.scrollbar());
    }

    fn stashed(now: u64) -> App {
        let mut app = app();
        app.navigation.stash.entries = vec![
            json!({"prompt": {"text": "Refactor the cache layer", "pasted": []}, "timestamp": now - 3 * 3_600_000}),
            json!({"prompt": {"text": "Write release notes\nfor the native client\nand the docs", "pasted": []}, "timestamp": now - 5 * 60_000}),
            json!({"prompt": {"text": "Check the usage page", "pasted": []}, "timestamp": now - 10_000}),
        ];
        app
    }

    #[test]
    fn the_centered_stash_dialog_keeps_select_and_delete_actions() {
        let now = crate::session::epoch_millis();
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            let mut app = stashed(now);
            palette(&mut app, "Stash list", size);
            assert!(render(&app, size).contains("Stashes"));
        }
        let size = (110, 50);
        let mut app = stashed(now);
        palette(&mut app, "Stash list", size);
        app.press(Key::Down, size);
        assert!(render(&app, size).contains("Write release notes"));

        let mut app = stashed(now);
        palette(&mut app, "Stash list", size);
        app.press(Key::Ctrl('d'), size);
        assert!(render(&app, size).contains("Press ctrl+d again to confirm"));
        app.press(Key::Ctrl('d'), size);
        assert_eq!(app.navigation.stash.entries.len(), 2);
        assert!(engaged(&app));

        let mut app = stashed(now);
        palette(&mut app, "Stash list", size);
        app.press(Key::Down, size);
        app.press(Key::Enter, size);
        failures.extend(check("stash-selected", &app, size));
        assert_eq!(app.navigation.stash.entries.len(), 2);

        let mut app = stashed(now);
        palette(&mut app, "Stash pop", size);
        failures.extend(check("stash-pop", &app, size));

        let mut app = stashed(now);
        for letter in "draft to keep".chars() {
            app.press(Key::Char(letter), size);
        }
        palette(&mut app, "Stash prompt", size);
        failures.extend(check("stash-prompt", &app, size));
        assert_eq!(
            app.navigation.stash.entries.last().unwrap()["prompt"]["text"],
            "draft to keep"
        );
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn stash_files_keep_bun_entries_and_drop_invalid_lines() {
        let text = "{\"prompt\":{\"text\":\"a\",\"pasted\":[]},\"timestamp\":1}\nnot json\n{\"prompt\":{\"text\":\"b\"},\"timestamp\":2}\n\n{\"prompt\":{\"text\":\"c\",\"pasted\":[],\"files\":[]},\"timestamp\":3}\n";
        let entries = parse(text);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1]["prompt"]["files"], json!([]));
        let many = (0..60)
            .map(|index| {
                format!(
                    "{{\"prompt\":{{\"text\":\"{index}\",\"pasted\":[]}},\"timestamp\":{index}}}\n"
                )
            })
            .collect::<String>();
        let entries = parse(&many);
        assert_eq!(entries.len(), 50);
        assert_eq!(entries[0]["prompt"]["text"], "10");
        assert_eq!(relative(0.0, 59_000), "just now");
        assert_eq!(relative(0.0, 120_000), "2 min ago");
        assert_eq!(relative(0.0, 2 * 3_600_000), "2 hr ago");
        assert_eq!(relative(0.0, 30 * 3_600_000), "yesterday");
        assert_eq!(relative(0.0, 3 * 86_400_000), "3 days ago");
    }

    #[test]
    fn child_navigation_wraps_siblings_and_quick_slots_follow_pin_order() {
        let children = ["a", "b", "c"].map(str::to_owned);
        assert_eq!(neighbor(&children, "c", true).as_deref(), Some("a"));
        assert_eq!(neighbor(&children, "a", false).as_deref(), Some("c"));
        assert_eq!(neighbor(&children, "b", true).as_deref(), Some("c"));
        assert_eq!(neighbor(&children[..1], "a", true), None);
        assert_eq!(neighbor(&children, "z", true), None);
        let sessions = [
            json!({"id": "ses_b", "time": {"pinned": 20}}),
            json!({"id": "ses_a", "time": {"pinned": 20}}),
            json!({"id": "ses_c", "time": {"pinned": 5}}),
            json!({"id": "ses_d", "time": {}}),
            json!({"id": "ses_e", "parentID": "ses_c", "time": {"pinned": 1}}),
        ];
        assert_eq!(slots(&sessions), ["ses_c", "ses_a", "ses_b"]);

        let size = (110, 50);
        let mut child = app();
        child.transcript.info["parentID"] = json!("ses_parent");
        let titles = |app: &App| {
            crate::palette::options(app)
                .0
                .into_iter()
                .map(|option| option.title)
                .collect::<Vec<_>>()
        };
        for title in ["Go to parent session", "Next subagent", "Previous subagent"] {
            assert!(titles(&child).contains(&title.to_owned()), "{title}");
        }
        assert!(matches!(
            child.react(Key::Up, size),
            Some(crate::composer::Next::Switch(id)) if id == "ses_parent"
        ));
        assert_eq!(
            run(&mut child, Command::NextChild),
            Next::Op(Op::Sibling {
                parent: "ses_parent".into(),
                current: "ses_palette_keyboard".into(),
                forward: true,
            })
        );
        let mut root = app();
        assert!(!titles(&root).contains(&"Next subagent".to_owned()));
        assert!(!titles(&root).contains(&"Background blocking tools".to_owned()));
        root.transcript.running = true;
        assert!(titles(&root).contains(&"Background blocking tools".to_owned()));
        assert_eq!(
            run(&mut root, Command::Background),
            Next::Op(Op::Background("ses_palette_keyboard".into()))
        );
        assert_eq!(
            run(&mut root, Command::QuickSwitch(3)),
            Next::Op(Op::QuickSwitch(3))
        );
    }

    #[test]
    fn quick_slots_include_dots_executor_and_exclude_dots_unattributed() {
        let sessions = [
            json!({"id": "ses_unattributed", "title": "Ordinary title", "origin": "dots-unattributed", "time": {"pinned": 5}}),
            json!({"id": "ses_dots_exec", "title": "Dots thread", "origin": "dots-executor", "time": {"pinned": 10}}),
            json!({"id": "ses_plain_titled", "title": "Dots · unattributed", "time": {"pinned": 15}}),
            json!({"id": "ses_child", "parentID": "ses_dots_exec", "time": {"pinned": 1}}),
        ];
        assert_eq!(slots(&sessions), ["ses_dots_exec", "ses_plain_titled"]);
    }

    #[compio::test]
    async fn quick_switch_resolves_its_slot_from_the_pinned_session_list() {
        let session = |id: &str, pinned: Option<u64>| {
            let mut info = json!({
                "id": id,
                "projectID": "prj_quick",
                "scope": "bound",
                "cost": 0,
                "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                "time": {"created": 1, "updated": 1},
                "title": id,
                "location": {"directory": "/tmp/ycoding/quick"},
            });
            if let Some(pinned) = pinned {
                info["time"]["pinned"] = json!(pinned);
            }
            info
        };
        let (client, mut peer) = crate::testing::peer().await;
        let (outcome, (operation, request)) = futures_util::join!(
            perform(&client, Op::QuickSwitch(2)),
            peer.answer(json!({
                "data": {
                    "data": [
                        session("ses_quick_first", Some(10)),
                        session("ses_quick_second", Some(20)),
                        session("ses_quick_unpinned", None),
                    ],
                    "cursor": {},
                }
            }))
        );
        assert_eq!(operation, "session.list");
        assert_eq!(
            request,
            json!({"query":{"parentID":null,"background":"exclude","order":"pinned","limit":50}})
        );
        assert!(
            matches!(outcome, Outcome::Switch(Some(ref id)) if id == "ses_quick_second"),
            "quick slot 2 did not resolve to the second pinned Session"
        );
        let _ = client.shutdown().await;
    }
}
