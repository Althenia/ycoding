use super::{Action, App, Key, Size};
use crate::{
    composer, dialog,
    keymap::SelectAction,
    operations::{Kind, Page, Target},
    palette::Command,
    session::{
        Modal,
        retirement::{self, Preview},
    },
    team::{Control, Entry, Filter, Roster},
    terminal::{self, Editor},
};
use std::{
    cell::{Cell, RefCell},
    time::Instant,
};

mod panel;

const ENTER_MS: u64 = 160;
const BINDINGS: [&str; 8] = [
    "team_search",
    "team_active",
    "team_finished",
    "team_next",
    "team_previous",
    "chat_team",
    "landscape_motion",
    "input_paste",
];

#[derive(Clone, PartialEq, Eq)]
struct Subject {
    target: Target,
    revision: Option<u64>,
}

impl Subject {
    fn of(entry: &Entry) -> Self {
        Self {
            target: entry.target.clone(),
            revision: entry.revision,
        }
    }
    fn current(&self, entry: &Entry) -> bool {
        self.target == entry.target && self.revision == entry.revision
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Pick {
    Dismiss,
    Close,
    Back,
    Scope(Filter),
    Reset,
    Clear,
    Search,
    List,
    Row(Subject),
    Page(bool),
    Refresh,
    Guide,
    Send,
    Keep,
    Stop,
    Control(Subject, Control),
    Manage(Subject),
    More,
    Agents,
    Shells,
    Processes,
    Remove(Preview),
    Confirm,
    Report,
    Check(String),
}

enum Mode {
    Browse,
    Steering(Subject, Box<Editor>),
    Stopping(Subject),
    Reading(Target),
    Removing(Preview),
    Report,
    More,
}

impl Mode {
    fn matches(&self, entry: Option<&Entry>) -> bool {
        match self {
            Self::Steering(bound, _) | Self::Stopping(bound) => {
                entry.is_some_and(|e| bound.current(e))
            }
            Self::Reading(target) => entry.is_some_and(|e| &e.target == target),
            _ => true,
        }
    }
}

struct Press {
    size: Size,
    cell: Size,
    pick: Pick,
}

#[derive(Default)]
struct Selection {
    target: Option<Target>,
    index: usize,
    start: usize,
}

pub(super) struct Team {
    filter: Filter,
    query: Editor,
    selected: RefCell<Selection>,
    zoom: bool,
    mode: Mode,
    focus: Pick,
    notice: Option<String>,
    scroll: usize,
    press: Option<Press>,
    prefix: Option<Instant>,
    editor: Cell<Option<u64>>,
    entered: Option<u64>,
    animated: Cell<bool>,
}

fn kind(entry: &Entry) -> &'static str {
    match entry.target.kind {
        Kind::Agent => "Subagent",
        Kind::Shell => "Shell",
    }
}

fn step(action: SelectAction, at: usize, last: usize, page: usize) -> usize {
    match action {
        SelectAction::Next => at + 1,
        SelectAction::Previous => at.saturating_sub(1),
        SelectAction::Home => 0,
        SelectAction::End => last,
        SelectAction::PageUp => at.saturating_sub(page),
        SelectAction::PageDown => at + page,
        SelectAction::Submit => at,
    }
    .min(last)
}

impl Team {
    pub(super) fn new(app: &App, mut filter: Filter, selected: Option<Target>) -> Self {
        let roster = Roster::read(app);
        let requested = selected
            .as_ref()
            .and_then(|id| roster.entries.iter().find(|e| &e.target == id));
        if let Some(entry) = requested
            && !filter.matches(entry)
        {
            filter = if entry.active {
                Filter::All
            } else {
                Filter::Finished
            };
        }
        let notice = (selected.is_some() && requested.is_none())
            .then(|| "That run is no longer on this page.".into());
        let mut team = Self {
            filter,
            query: Editor::default(),
            selected: RefCell::new(Selection {
                target: selected,
                ..Default::default()
            }),
            zoom: requested.is_some(),
            mode: Mode::Browse,
            focus: Pick::List,
            notice,
            scroll: 0,
            press: None,
            prefix: None,
            editor: Cell::new(None),
            entered: crate::team_motion::enabled(app).then(|| app.landscape.time(app)),
            animated: Cell::new(false),
        };
        team.choose_first(&roster);
        team
    }

    pub(super) fn moving(&self, app: &App) -> bool {
        self.animated.get() && crate::team_motion::enabled(app) || self.entering(app).is_some()
    }

    pub(super) fn entering(&self, app: &App) -> Option<u64> {
        let elapsed = app.landscape.time(app).saturating_sub(self.entered?);
        (elapsed < ENTER_MS
            && crate::team_motion::enabled(app)
            && matches!(self.mode, Mode::Browse))
        .then_some(elapsed)
    }

    pub(super) fn cancel_press(&mut self) {
        self.press = None;
        self.prefix = None;
    }

    pub(super) fn paste_token(&self, app: &App) -> Option<u64> {
        let token = self.editor.get()?;
        match (&self.mode, &self.focus) {
            (Mode::Browse, Pick::Search) => Some(token),
            (Mode::Steering(subject, _), Pick::Guide) => Roster::read(app)
                .entries
                .iter()
                .any(|e| subject.current(e))
                .then_some(token),
            _ => None,
        }
    }

    fn focus(&mut self, app: &mut App, pick: Pick) {
        self.editor.set(None);
        if matches!(pick, Pick::Search | Pick::Guide)
            && let Some(token) = app.team_editor_serial.checked_add(1)
        {
            app.team_editor_serial = token;
            self.editor.set(Some(token));
        }
        self.focus = pick;
    }

    fn entries<'a>(&self, roster: &'a Roster) -> Vec<&'a Entry> {
        let query = self.query.text().trim().to_lowercase();
        let mut entries: Vec<_> = roster
            .entries
            .iter()
            .filter(|entry| {
                self.filter.matches(entry)
                    && (query.is_empty()
                        || [
                            entry.name.as_str(),
                            &entry.label,
                            &entry.description,
                            kind(entry),
                            &entry.state,
                        ]
                        .join(" ")
                        .to_lowercase()
                        .contains(&query))
            })
            .collect();
        entries.sort_by_key(|entry| entry.target.kind == Kind::Shell);
        entries
    }

    fn index(&self, entries: &[&Entry]) -> usize {
        let selection = self.selected.borrow();
        selection
            .target
            .as_ref()
            .and_then(|id| entries.iter().position(|e| &e.target == id))
            .unwrap_or_else(|| selection.index.min(entries.len().saturating_sub(1)))
    }

    fn choose_first(&mut self, roster: &Roster) {
        let entries = self.entries(roster);
        let selection = self.selected.get_mut();
        let index = entries
            .iter()
            .position(|entry| Some(&entry.target) == selection.target.as_ref())
            .unwrap_or(0);
        if let Some(entry) = entries.get(index) {
            selection.target = Some(entry.target.clone());
        }
        selection.index = index;
        selection.start = 0;
        self.scroll = 0;
    }

    fn select(&mut self, app: &mut App, entries: &[&Entry], index: usize, zoom: bool) {
        let Some(entry) = entries.get(index) else {
            return;
        };
        let selected = self.selected.get_mut();
        selected.target = Some(entry.target.clone());
        selected.index = index;
        self.scroll = 0;
        self.zoom = zoom;
        self.mode = Mode::Browse;
        self.notice = None;
        self.focus(app, Pick::List);
    }

    fn reset(&mut self, app: &mut App, roster: &Roster, filter: Filter) {
        self.filter = filter;
        self.query.clear();
        self.notice = None;
        self.mode = Mode::Browse;
        self.zoom = false;
        self.focus(app, Pick::List);
        self.choose_first(roster);
    }

    fn back(&mut self, app: &mut App, size: Size) -> bool {
        self.cancel_press();
        if !matches!(self.mode, Mode::Browse) {
            self.mode = Mode::Browse;
            self.scroll = 0;
        } else if self.focus == Pick::Search || !self.query.is_empty() {
            self.query.clear();
            self.choose_first(&Roster::read(app));
        } else if self.zoom && !panel::split(size) {
            self.zoom = false;
            self.scroll = 0;
        } else {
            return false;
        }
        self.focus(app, Pick::List);
        self.notice = None;
        true
    }

    pub(super) fn panel(&self, app: &App, size: Size) -> dialog::Panel {
        let roster = Roster::read(app);
        let entries = self.entries(&roster);
        let at = self.index(&entries);
        let layout = self.layout(app, size, &roster, &entries, at);
        self.animated.set(layout.animated);
        if layout.panel.cursor.is_none() {
            self.editor.set(None);
        }
        let mut selection = self.selected.borrow_mut();
        selection.start = layout.start;
        if let Some(entry) = entries.get(at) {
            selection.index = at;
            if !roster.stale && matches!(self.mode, Mode::Browse) {
                selection.target = Some(entry.target.clone());
            }
        }
        layout.panel
    }

    fn controls(entry: &Entry) -> Vec<Control> {
        let mut controls = Vec::new();
        match entry.target.kind {
            Kind::Agent if entry.running => {
                controls.push(Control::Steer(String::new()));
                controls.push(Control::Pause);
            }
            Kind::Agent if entry.state == "Paused" => controls.push(Control::Resume),
            Kind::Agent => controls.push(Control::Activity),
            Kind::Shell => controls.push(Control::Output),
        }
        if entry.active {
            controls.push(Control::Stop);
        } else if matches!(entry.state.as_str(), "Failed" | "Stopped" | "Cancelled") {
            controls.push(Control::Retry);
        }
        controls
    }

    fn task(&mut self, app: &mut App, entry: &Entry, control: Control) -> (bool, Action) {
        if let Some(reason) = app.task_blocked(entry, &control) {
            self.notice = Some(reason.into());
            return (true, Action::None);
        }
        match control {
            Control::Steer(ref text) if text.is_empty() => {
                self.mode = Mode::Steering(Subject::of(entry), Box::default());
                self.focus(app, Pick::Guide);
                return (true, Action::None);
            }
            Control::Stop if !matches!(self.mode, Mode::Stopping(_)) => {
                self.mode = Mode::Stopping(Subject::of(entry));
                self.focus(app, Pick::Keep);
                return (true, Action::None);
            }
            Control::Output | Control::Activity => {
                self.mode = Mode::Reading(entry.target.clone());
                self.scroll = 0;
                self.focus(app, Pick::Back);
            }
            _ => {}
        }
        let action = app.control_task(entry, control);
        if !matches!(self.mode, Mode::Reading(_)) && !matches!(action, Action::None) {
            self.mode = Mode::Browse;
            self.focus(app, Pick::List);
        }
        (!matches!(action, Action::Switch(_)), action)
    }

    fn apply(
        &mut self,
        app: &mut App,
        layout: &panel::Layout,
        roster: &Roster,
        entries: &[&Entry],
        pick: Pick,
    ) -> (bool, Action) {
        let keep = (true, Action::None);
        let at = self.index(entries);
        let current = entries.get(at).copied();
        self.notice = None;
        match pick {
            Pick::Dismiss if !matches!(self.mode, Mode::Browse) => {
                return (self.back(app, layout.size), Action::None);
            }
            Pick::Dismiss | Pick::Close => return (false, Action::None),
            Pick::Back | Pick::Keep => {
                if matches!(self.mode, Mode::Browse) {
                    self.zoom = false;
                    self.scroll = 0;
                    self.focus(app, Pick::List);
                } else {
                    self.back(app, layout.size);
                }
            }
            Pick::Scope(filter) => self.reset(app, roster, filter),
            Pick::Clear | Pick::Reset => self.reset(
                app,
                roster,
                if self.filter == Filter::Finished {
                    Filter::Finished
                } else {
                    Filter::All
                },
            ),
            Pick::Search | Pick::Guide => self.focus(app, pick),
            Pick::Row(ref subject) => {
                if let Some(index) = entries.iter().position(|e| subject.current(e)) {
                    self.select(app, entries, index, true);
                }
            }
            Pick::List => {
                self.select(app, entries, at, true);
                if panel::split(layout.size)
                    && let Some(action) = layout.first_action()
                {
                    self.focus(app, action);
                }
            }
            Pick::Control(subject, control) => {
                if let Some(entry) = current.filter(|entry| subject.current(entry)) {
                    return self.task(app, entry, control);
                }
            }
            Pick::Send | Pick::Stop => {
                let Some(entry) = current.filter(|entry| self.mode.matches(Some(entry))) else {
                    return keep;
                };
                let control = match (&self.mode, pick) {
                    (Mode::Steering(_, input), Pick::Send) => {
                        let text = input.text();
                        if text.trim().is_empty() {
                            self.notice = Some("Enter guidance before sending.".into());
                            self.focus(app, Pick::Guide);
                            return keep;
                        }
                        if text.encode_utf16().count() > 65_536 {
                            self.notice = Some("Guidance exceeds 65,536 UTF-16 units.".into());
                            return keep;
                        }
                        Control::Steer(text)
                    }
                    (Mode::Stopping(_), Pick::Stop) => Control::Stop,
                    _ => return keep,
                };
                return self.task(app, entry, control);
            }
            Pick::Page(older) => {
                if app.online
                    && app.fresh
                    && app.composer.tasks_ready()
                    && let Some(op) = composer::rail_task_page(app, older)
                {
                    self.zoom = false;
                    self.scroll = 0;
                    self.focus(app, Pick::List);
                    return (true, Action::Composer(op));
                }
            }
            Pick::Refresh => {
                app.composer.refresh_tasks();
                self.focus(app, Pick::List);
                self.mode = Mode::Browse;
            }
            Pick::Manage(subject) => {
                if current.is_some_and(|entry| subject.current(entry)) {
                    app.remember_page();
                    app.modal = Modal::Operations(Box::new(Page::inspect(subject.target, false)));
                    return (false, Action::None);
                }
            }
            Pick::More => {
                self.mode = Mode::More;
                self.focus(app, Pick::Back);
                self.scroll = 0;
            }
            Pick::Agents | Pick::Processes | Pick::Shells => {
                let command = match pick {
                    Pick::Agents => Command::Subagents,
                    Pick::Processes => Command::Processes,
                    _ => Command::Shells,
                };
                app.remember_page();
                return (false, app.run(command));
            }
            Pick::Remove(frozen) if self.filter == Filter::Finished && self.query.is_empty() => {
                if retirement::preview(app).as_ref() != Some(&frozen) {
                    return keep;
                }
                self.mode = Mode::Removing(frozen);
                self.focus(app, Pick::Keep);
                self.scroll = 0;
            }
            Pick::Confirm => {
                if let Mode::Removing(frozen) = &self.mode {
                    let result = retirement::remove(app, frozen.clone());
                    self.focus(app, Pick::List);
                    self.scroll = 0;
                    match result {
                        Ok(action) => {
                            self.mode = Mode::Report;
                            self.focus(app, Pick::Back);
                            return (true, action);
                        }
                        Err(message) => {
                            self.mode = Mode::Browse;
                            self.notice = Some(message.into());
                        }
                    }
                }
            }
            Pick::Report => {
                self.mode = Mode::Report;
                self.focus(app, Pick::Back);
                self.scroll = 0;
            }
            Pick::Check(command) => return (true, retirement::check(app, &command)),
            Pick::Remove(_) => {}
        }
        keep
    }

    fn edit(&mut self, key: &Key, roster: &Roster) {
        let search = self.focus == Pick::Search;
        let input = match (&mut self.mode, &self.focus) {
            (Mode::Steering(_, guide), Pick::Guide) => guide.as_mut(),
            (Mode::Browse, Pick::Search) => &mut self.query,
            _ => return,
        };
        let addition = match key {
            Key::Paste(text) => {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                Some(if search {
                    terminal::safe(&text)
                } else {
                    terminal::safe_multiline(&text)
                })
            }
            Key::Char(c) if !c.is_control() => Some(terminal::safe(&c.to_string())),
            Key::Char(_) | Key::Newline => return,
            _ => None,
        };
        if let Some(addition) = addition {
            let used = input.text().encode_utf16().count();
            if addition.encode_utf16().count().saturating_add(used) > 65_536 {
                self.notice = Some("Text exceeds 65,536 UTF-16 units. Nothing was added.".into());
                return;
            }
            input.paste(addition, false);
        } else {
            input.edit(key.clone());
        }
        self.notice = None;
        if search {
            self.choose_first(roster);
        }
    }

    pub(super) fn input(&mut self, app: &mut App, key: &Key, size: Size) -> (bool, Action) {
        let keep = (true, Action::None);
        if matches!(key, Key::Escape | Key::Ctrl('c') | Key::CtrlCPress) {
            return (self.back(app, size), Action::None);
        }
        if let Key::MouseMove { row, col } = key {
            if self
                .press
                .as_ref()
                .is_some_and(|press| press.size != size || press.cell != (*row, *col))
            {
                self.cancel_press();
            }
            return keep;
        }
        let press = self.press.take();
        if matches!(key, Key::MouseDrag { .. } | Key::MenuClick { .. }) {
            return keep;
        }
        if matches!(
            key,
            Key::MouseDown { .. } | Key::Click { .. } | Key::Wheel { .. }
        ) && !app.settings.mouse()
        {
            return keep;
        }
        let repeat = matches!(key, Key::Repeat(_));
        let key = match key {
            Key::Repeat(key) => key.as_ref(),
            key => key,
        };
        if !repeat
            && app.keymap.leader(key)
            && (app.keymap.select_uses_leader()
                || BINDINGS
                    .iter()
                    .any(|binding| app.keymap.uses_leader(binding)))
        {
            self.prefix = Some(Instant::now());
            return keep;
        }
        let prefix = self
            .prefix
            .take()
            .is_some_and(|start| start.elapsed() <= app.settings.leader_timeout());
        let commands = app.keymap.commands(prefix, key);
        let bound = |name: &str| commands.contains(&name);
        let selection = app.keymap.select_in_scope(prefix, key);
        if repeat
            && (matches!(selection, Some(SelectAction::Submit))
                || matches!(key, Key::Escape | Key::Enter)
                || bound("input_paste"))
        {
            return keep;
        }
        let roster = Roster::read(app);
        let entries = self.entries(&roster);
        let at = self.index(&entries);
        let layout = self.layout(app, size, &roster, &entries, at);
        let editing = layout.panel.cursor.is_some();
        if !editing {
            self.editor.set(None);
        }
        if matches!(self.mode, Mode::Stopping(_)) && !self.mode.matches(entries.get(at).copied()) {
            self.back(app, size);
            self.notice = Some("That run changed. Nothing was sent.".into());
            return keep;
        }
        if let Mode::Removing(frozen) = &self.mode
            && retirement::preview(app).as_ref() != Some(frozen)
        {
            self.back(app, size);
            self.notice = Some("The selection changed. Review the current agents again.".into());
            return keep;
        }
        match *key {
            Key::MouseDown { row, col } => {
                self.press = layout.hit(row, col).map(|pick| Press {
                    size,
                    cell: (row, col),
                    pick,
                });
                return keep;
            }
            Key::Click { row, col } => {
                if let Some(press) = press.filter(|press| {
                    press.size == size
                        && press.cell == (row, col)
                        && layout.hit(row, col).as_ref() == Some(&press.pick)
                }) {
                    if let Some((x, width)) = layout.field(&press.pick) {
                        let input = match (&mut self.mode, &press.pick) {
                            (Mode::Browse, Pick::Search) => &mut self.query,
                            (Mode::Steering(_, guide), Pick::Guide) => guide.as_mut(),
                            _ => return keep,
                        };
                        input.place_cursor(0, col.saturating_sub(x), width, 1);
                    }
                    return self.apply(app, &layout, &roster, &entries, press.pick);
                }
                return keep;
            }
            Key::Wheel { up, row, col } => {
                if !layout.inside(row, col) {
                    return keep;
                }
                let movement = if up {
                    SelectAction::Previous
                } else {
                    SelectAction::Next
                };
                if layout.over_details(row, col) {
                    self.scroll = step(movement, self.scroll.min(layout.last), layout.last, 1);
                } else if layout.over_list(row, col) && matches!(self.mode, Mode::Browse) {
                    self.select(
                        app,
                        &entries,
                        step(movement, at, entries.len().saturating_sub(1), 1),
                        false,
                    );
                }
                return keep;
            }
            _ => {}
        }
        if editing && (matches!(key, Key::PasteEvent) || bound("input_paste")) {
            if self.editor.get().is_none() {
                self.focus(app, self.focus.clone());
            }
            return if self.editor.get().is_some() {
                (true, Action::ClipboardText)
            } else {
                keep
            };
        }
        let typing = !prefix
            && matches!(
                key,
                Key::Paste(_)
                    | Key::Char(_)
                    | Key::Left
                    | Key::Right
                    | Key::Home
                    | Key::End
                    | Key::Delete
                    | Key::Backspace
                    | Key::Newline
            );
        if editing && typing {
            self.edit(key, &roster);
            return keep;
        }
        if bound("team_next") || bound("team_previous") {
            if let Some(next) = layout.traverse(&self.focus, bound("team_previous")) {
                self.focus(app, next);
            }
            return keep;
        }
        if !repeat && !editing && bound("landscape_motion") {
            self.entered = None;
            return (true, app.run(Command::LandscapeMotion));
        }
        if matches!(self.mode, Mode::Browse) && !editing && !repeat {
            if bound("chat_team") {
                return (false, Action::None);
            }
            if bound("team_search") && size.0 >= 27 && size.1 >= 7 {
                self.zoom = false;
                self.focus(app, Pick::Search);
                return keep;
            }
            if bound("team_active") || bound("team_finished") {
                self.reset(
                    app,
                    &roster,
                    if bound("team_active") {
                        Filter::All
                    } else {
                        Filter::Finished
                    },
                );
                return keep;
            }
        }
        if matches!(selection, Some(SelectAction::Submit)) {
            let pick = match self.focus {
                Pick::Search if !entries.is_empty() => Pick::List,
                Pick::Guide => Pick::Send,
                _ => self.focus.clone(),
            };
            if layout.contains(&pick) {
                return self.apply(app, &layout, &roster, &entries, pick);
            }
            if matches!(
                pick,
                Pick::Control(..) | Pick::Manage(_) | Pick::Remove(_) | Pick::Stop | Pick::Confirm
            ) {
                self.focus(
                    app,
                    if matches!(self.mode, Mode::Browse) {
                        Pick::List
                    } else {
                        Pick::Keep
                    },
                );
                self.notice = Some("This action changed. Review the current task again.".into());
            }
            return keep;
        }
        if editing && (self.focus == Pick::Guide || selection.is_none()) {
            if !prefix {
                self.edit(key, &roster);
            }
            return keep;
        }
        if matches!(self.mode, Mode::Removing(_) | Mode::Stopping(_))
            && (bound("team_active")
                || bound("team_finished")
                || matches!(selection, Some(SelectAction::Next | SelectAction::Previous)))
        {
            if let Some(pick) = layout.traverse(
                &self.focus,
                bound("team_active") || matches!(selection, Some(SelectAction::Previous)),
            ) {
                self.focus(app, pick);
            }
            return keep;
        }
        let Some(movement) = selection else {
            return keep;
        };
        let paging = matches!(movement, SelectAction::PageDown | SelectAction::PageUp);
        if !matches!(self.mode, Mode::Browse)
            || paging
                && (self.zoom && !panel::split(size)
                    || matches!(self.focus, Pick::Control(..) | Pick::Manage(_)))
        {
            self.scroll = step(
                movement,
                self.scroll.min(layout.last),
                layout.last,
                layout.room,
            );
            return keep;
        }
        let last = entries.len().saturating_sub(1);
        let older = matches!(movement, SelectAction::PageDown);
        if paging
            && (entries.is_empty() || if older { at == last } else { at == 0 })
            && layout.contains(&Pick::Page(older))
        {
            return self.apply(app, &layout, &roster, &entries, Pick::Page(older));
        }
        let index = step(movement, at, last, layout.capacity);
        self.select(app, &entries, index, false);
        keep
    }
}
