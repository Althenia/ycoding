use super::{
    Action, App, Key, Location, Modal,
    recorded_history::Reader,
    retirement::{self, Preview},
};
use crate::{
    chrome::{self, ACTIVE, CHROME, EDGE, LABEL, SELECTED, TEXT, WARNING},
    dialog,
    keymap::SelectAction,
    operations::{Page, Target},
    palette::Command,
    projects::Canvas,
    terminal::{self, Frame},
};
use std::time::Instant;

type Size = (usize, usize);

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Pick {
    Close,
    Term(String),
    Call(String),
    Burst(String, String, Option<usize>),
    Finished,
    Remove(Preview),
    Confirm,
    Check,
    Refresh,
    Tasks(bool),
    Inspect(Target),
    More,
    Processes,
    Shells,
}

pub(super) struct Item {
    pub text: String,
    pub pick: Option<Pick>,
}
impl Item {
    pub fn new(text: impl Into<String>, pick: Pick) -> Self {
        Self {
            text: text.into(),
            pick: Some(pick),
        }
    }
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            pick: None,
        }
    }
}

pub(super) struct List {
    pub title: String,
    pub note: String,
    pub items: Vec<Item>,
}
impl List {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.into(),
            note: String::new(),
            items: Vec::new(),
        }
    }
    fn at(&self, current: Option<&Pick>) -> usize {
        current
            .and_then(|key| {
                self.items
                    .iter()
                    .position(|item| item.pick.as_ref() == Some(key))
            })
            .or_else(|| self.items.iter().position(|item| item.pick.is_some()))
            .unwrap_or(0)
    }
}

#[derive(Default)]
pub(super) struct Team {
    pub finished: bool,
    pub confirm: Option<Preview>,
    pub notice: Option<String>,
}

enum Content {
    History(Reader),
    Team(Team),
}
struct Press {
    size: Size,
    cell: Size,
    pick: Pick,
}
pub(super) struct Inspection {
    session: String,
    location: Location,
    epoch: String,
    content: Content,
    focus: Option<Pick>,
    offset: usize,
    press: Option<Press>,
    prefix: Option<Instant>,
}
struct Layout {
    panel: dialog::Panel,
    targets: Vec<(usize, std::ops::Range<usize>, Pick)>,
    room: usize,
    last: usize,
}
impl Layout {
    fn pick(&self, row: usize, col: usize) -> Option<Pick> {
        self.targets
            .iter()
            .find(|(y, cols, _)| *y == row && cols.contains(&col))
            .map(|(_, _, pick)| pick.clone())
    }
}
impl Inspection {
    fn current(&self, app: &App) -> bool {
        app.id.as_ref() == Some(&self.session)
            && self.epoch == app.epoch
            && self.location == app.location
            && !crate::switcher::suppressed(app, &self.session)
    }
    fn list(&self, app: &App) -> List {
        if !self.current(app) {
            let mut list = List::new("Session changed");
            list.note = "Close this view and reopen the current Session.".into();
            return list;
        }
        match &self.content {
            Content::History(reader) => reader.list(app),
            Content::Team(team) => retirement::list(app, team),
        }
    }
    fn layout(&self, app: &App, list: &List, size: Size) -> Layout {
        let width = size.0.min((size.0.saturating_sub(4)).clamp(32, 88));
        let height = size.1.min((size.1.saturating_sub(4)).clamp(12, 36));
        let (x, y) = ((size.0 - width) / 2, (size.1 - height) / 2);
        let mut canvas = Canvas::filled((width, height), CHROME);
        let mut targets = Vec::new();
        let end = width.saturating_sub(3);
        let inner = end.saturating_sub(3).max(1);
        let title_row = usize::from(height > 5);
        let at = end.saturating_sub(9);
        canvas.text(
            3,
            title_row,
            at.saturating_sub(1),
            &terminal::trim_cells(&list.title, at.saturating_sub(4)),
            TEXT,
            true,
        );
        if width > 16 {
            canvas.text(at, title_row, end, "Esc Close", LABEL, false);
            targets.push((y + title_row, x + at..x + end, Pick::Close));
        }
        let first = if height >= 9 { 4 } else { title_row + 1 };
        if first == 4 {
            canvas.text(
                3,
                2,
                end,
                &terminal::trim_cells(&terminal::safe(&list.note), inner),
                LABEL,
                false,
            );
        }
        let room = height.saturating_sub(first + if height > 8 { 3 } else { 0 });
        let mut lines = Vec::new();
        let focus = list.at(self.focus.as_ref());
        let mut focus_at = 0;
        for (i, item) in list.items.iter().enumerate() {
            if i == focus {
                focus_at = lines.len();
            }
            for text in terminal::wrap_words(&terminal::safe(&item.text), inner) {
                lines.push((i, text));
            }
        }
        let last = lines.len().saturating_sub(room);
        let scroll = if self.focus.is_some() {
            focus_at.saturating_sub(room / 2).min(last)
        } else {
            self.offset.min(last)
        };
        for (n, (index, text)) in lines.iter().skip(scroll).take(room).enumerate() {
            let row = first + n;
            let selected = *index == focus && list.items[*index].pick.is_some();
            let mut color = chrome::BODY;
            if let Some(pick) = &list.items[*index].pick {
                color = if matches!(pick, Pick::Remove(_) | Pick::Confirm) {
                    WARNING
                } else if selected {
                    ACTIVE
                } else {
                    TEXT
                };
                if selected {
                    canvas.band(1, row, width.saturating_sub(2), SELECTED);
                    canvas.text(1, row, 2, "▌", color, true);
                }
                if width > 2 {
                    targets.push((y + row, x + 1..x + width - 1, pick.clone()));
                }
            }
            canvas.text(3, row, end, text, color, selected);
        }
        if height > 8 {
            canvas.text(
                2,
                height - 3,
                width,
                &"─".repeat(width.saturating_sub(4)),
                EDGE,
                false,
            );
            let mut help = Vec::new();
            for (binding, name) in [
                ("dialog.select.prev", ""),
                ("dialog.select.next", "Move"),
                ("dialog.select.submit", "Open"),
            ] {
                if let Some(key) = app
                    .keymap
                    .platform(binding, false)
                    .split(", ")
                    .next()
                    .filter(|key| !key.is_empty())
                {
                    help.push(format!("{key} {name}"));
                }
            }
            help.push("Esc Back".into());
            if last > 0 {
                help.push(format!(
                    "{}–{} / {}",
                    scroll + 1,
                    (scroll + room).min(lines.len()),
                    lines.len()
                ));
            }
            canvas.text(
                3,
                height - 2,
                end,
                &terminal::trim_cells(&help.join("  "), inner),
                LABEL,
                false,
            );
        }
        let panel = dialog::Panel {
            x,
            y,
            width,
            lines: canvas.frame(None).lines,
            cursor: None,
        };
        Layout {
            panel,
            targets,
            room,
            last,
        }
    }
    fn back(&mut self) -> bool {
        self.press = None;
        self.offset = 0;
        match &mut self.content {
            Content::History(reader) => {
                if let Some(detail) = reader.detail.take() {
                    self.focus = Some(Pick::Call(detail));
                    return true;
                }
                if let Some(term) = reader.term.take() {
                    self.focus = Some(Pick::Term(term));
                    return true;
                }
            }
            Content::Team(team) => {
                if team.confirm.take().is_some() {
                    self.focus = Some(Pick::Finished);
                    return true;
                }
            }
        }
        false
    }
    fn apply(&mut self, app: &mut App, pick: Pick) -> (bool, Action) {
        self.press = None;
        self.offset = 0;
        self.focus = None;
        if pick == Pick::Close {
            return (self.back(), Action::None);
        }
        match (&mut self.content, pick) {
            (Content::History(reader), Pick::Term(key)) => reader.term = Some(key),
            (Content::History(reader), Pick::Call(id)) => reader.detail = Some(id),
            (Content::History(reader), Pick::Burst(id, part, nested)) => {
                reader.target = Some((id, part, nested))
            }
            (Content::Team(_), Pick::Inspect(target)) => {
                app.remember_page();
                app.modal = Modal::Operations(Box::new(Page::inspect(target, false)));
                return (false, Action::None);
            }
            (Content::Team(_), Pick::More) => {
                app.remember_page();
                return (false, app.run(Command::Subagents));
            }
            (Content::Team(_), Pick::Processes) => {
                app.remember_page();
                return (false, app.run(Command::Processes));
            }
            (Content::Team(_), Pick::Shells) => {
                app.remember_page();
                return (false, app.run(Command::Shells));
            }
            (Content::Team(team), choice) => {
                let action = retirement::activate(app, team, choice);
                if team.confirm.is_some() {
                    self.focus = Some(Pick::Confirm);
                }
                return (true, action);
            }
            _ => {}
        }
        (true, Action::None)
    }
    fn input(&mut self, app: &mut App, key: &Key, size: Size) -> (bool, Action) {
        let keep = (true, Action::None);
        if matches!(key, Key::Escape | Key::Ctrl('c') | Key::CtrlCPress) {
            return (self.back(), Action::None);
        }
        if !self.current(app) {
            return (false, Action::None);
        }
        if app.keymap.select_uses_leader() && app.keymap.leader(key) {
            self.prefix = Some(Instant::now());
            return keep;
        }
        let prefixed = self
            .prefix
            .take()
            .is_some_and(|time| time.elapsed() <= app.settings.leader_timeout());
        let list = self.list(app);
        let layout = self.layout(app, &list, size);
        let selection = match *key {
            Key::MouseDown { row, col } if app.settings.mouse() => {
                self.press = layout.pick(row, col).map(|pick| Press {
                    size,
                    cell: (row, col),
                    pick,
                });
                return keep;
            }
            Key::Click { row, col } if app.settings.mouse() => {
                if let Some(press) = self.press.take().filter(|p| {
                    p.size == size
                        && p.cell == (row, col)
                        && Some(&p.pick) == layout.pick(row, col).as_ref()
                }) {
                    return self.apply(app, press.pick);
                }
                return keep;
            }
            Key::MouseDrag { .. } => {
                self.press = None;
                return keep;
            }
            Key::Tab | Key::Wheel { up: false, .. } => SelectAction::Next,
            Key::BackTab | Key::Wheel { up: true, .. } => SelectAction::Previous,
            _ => match app.keymap.select_in_scope(prefixed, key) {
                Some(action) => action,
                None => return keep,
            },
        };
        self.press = None;
        let options = list
            .items
            .iter()
            .filter_map(|item| item.pick.as_ref())
            .collect::<Vec<_>>();
        let current = self
            .focus
            .as_ref()
            .and_then(|pick| options.iter().position(|p| *p == pick));
        let index = if options.is_empty() {
            self.offset
        } else {
            current.unwrap_or(0)
        };
        let last = if options.is_empty() {
            layout.last
        } else {
            options.len() - 1
        };
        let next = match selection {
            SelectAction::Submit => {
                if self.focus.is_some() && current.is_none() {
                    self.focus = None;
                    return keep;
                }
                if let Some(pick) = options.get(index) {
                    return self.apply(app, (*pick).clone());
                }
                return keep;
            }
            SelectAction::Next => index + 1,
            SelectAction::Previous => index.saturating_sub(1),
            SelectAction::Home => 0,
            SelectAction::End => last,
            SelectAction::PageUp => index.saturating_sub(layout.room.max(1)),
            SelectAction::PageDown => index + layout.room.max(1),
        }
        .min(last);
        if options.is_empty() {
            self.offset = next;
        } else {
            self.focus = Some(options[next].clone());
        }
        keep
    }
}

impl App {
    fn inspect_content(&mut self, content: Content) -> Action {
        let Some(session) = self.id.clone() else {
            return Action::None;
        };
        self.inspection = Some(Inspection {
            session,
            location: self.location.clone(),
            epoch: self.epoch.clone(),
            content,
            focus: None,
            offset: 0,
            press: None,
            prefix: None,
        });
        self.pointer = None;
        self.text_selection = None;
        self.leader = None;
        self.quit_confirmation = None;
        Action::None
    }
    pub(super) fn inspect_history(
        &mut self,
        target: Option<(String, String, Option<usize>)>,
    ) -> Action {
        self.inspect_content(Content::History(Reader {
            target,
            ..Default::default()
        }))
    }
    pub(super) fn inspect_team(&mut self) -> Action {
        if self
            .composer
            .page
            .as_ref()
            .is_none_or(|page| Some(&page.parent) != self.id.as_ref())
            && self.session_info()["parentID"].is_null()
        {
            self.composer.dirty = true;
        }
        self.inspect_content(Content::Team(Team::default()))
    }
    pub(crate) fn inspecting(&self) -> bool {
        self.inspection.is_some()
    }
    pub(crate) fn render_inspection(&self, frame: &mut Frame, size: Size) {
        let Some(page) = &self.inspection else {
            return;
        };
        self.page_spots.borrow_mut().clear();
        dialog::overlay(frame, page.layout(self, &page.list(self), size).panel);
        frame.cursor = None;
    }
    pub(super) fn inspection_input(&mut self, key: &Key, size: Size) -> Option<Action> {
        let mut page = self.inspection.take()?;
        if matches!(key, Key::Focus(_) | Key::ThemeMode(_) | Key::Reply(_)) {
            page.press = None;
            self.inspection = Some(page);
            return None;
        }
        let (keep, action) = page.input(self, key, size);
        if keep {
            self.inspection = Some(page);
        }
        Some(action)
    }
}
