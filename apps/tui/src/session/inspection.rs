use super::{
    Action, App, Key, Location,
    recorded_history::{CACHE_BYTES, CallKey, Reader, Snapshot, SourceStamp},
};
use crate::{
    chrome::{self, ACTIVE, CHROME, EDGE, LABEL, SELECTED, TEXT},
    dialog,
    keymap::SelectAction,
    operations::Target,
    projects::Canvas,
    team::Filter,
    terminal::{self, Frame},
};
use std::{cell::RefCell, rc::Rc, time::Instant};

mod team;

type Size = (usize, usize);

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Pick {
    Close,
    OtherGroups,
    Term(String),
    Call(CallKey),
    Group(CallKey),
}

pub(super) struct Item {
    pub text: String,
    pub pick: Option<Pick>,
    pub tone: Option<crate::style::Color>,
}

impl Item {
    pub fn new(text: impl Into<String>, pick: Pick) -> Self {
        Self {
            text: text.into(),
            pick: Some(pick),
            tone: None,
        }
    }
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            pick: None,
            tone: None,
        }
    }
    pub fn warning(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            pick: None,
            tone: Some(chrome::WARNING),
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

    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.title.capacity()
            + self.note.capacity()
            + self.items.capacity() * size_of::<Item>()
            + self
                .items
                .iter()
                .map(|item| item.text.capacity())
                .sum::<usize>()
    }

    fn focused_index(&self, current: Option<&Pick>) -> Option<usize> {
        match current {
            Some(key) => self
                .items
                .iter()
                .position(|item| item.pick.as_ref() == Some(key)),
            None => self.items.iter().position(|item| item.pick.is_some()),
        }
    }
}

enum Content {
    History(Box<History>),
    Team(Box<team::Team>),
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
}

#[derive(Default)]
struct HistoryCache {
    source: Option<SourceStamp>,
    snapshot: Option<Rc<Snapshot>>,
    reader: Option<Reader>,
    list: Option<Rc<List>>,
    #[cfg(test)]
    scans: usize,
}

impl HistoryCache {
    fn clear(&mut self) {
        self.source = None;
        self.snapshot = None;
        self.reader = None;
        self.list = None;
    }

    fn seed(stamp: SourceStamp, snapshot: Rc<Snapshot>, reader: &Reader, list: Rc<List>) -> Self {
        let mut cache = Self {
            #[cfg(test)]
            scans: 1,
            ..Self::default()
        };
        let snap_bytes = snapshot.bytes();
        if snap_bytes <= CACHE_BYTES {
            cache.source = Some(stamp);
            cache.snapshot = Some(snapshot);
            if snap_bytes.saturating_add(list.bytes()) <= CACHE_BYTES {
                cache.reader = Some(reader.clone());
                cache.list = Some(list);
            }
        }
        cache
    }
}

struct History {
    reader: Reader,
    focus: Option<Pick>,
    offset: usize,
    stack: Vec<(Option<Pick>, usize)>,
    press: Option<Press>,
    prefix: Option<Instant>,
    cache: RefCell<HistoryCache>,
}

struct Layout {
    panel: dialog::Panel,
    targets: Vec<(usize, std::ops::Range<usize>, Pick)>,
    room: usize,
    last: usize,
    scroll: usize,
}

impl Layout {
    fn pick(&self, row: usize, col: usize) -> Option<Pick> {
        self.targets
            .iter()
            .find(|(y, cols, _)| *y == row && cols.contains(&col))
            .map(|(_, _, pick)| pick.clone())
    }

    fn contains(&self, row: usize, col: usize) -> bool {
        row >= self.panel.y
            && row < self.panel.y + self.panel.lines.len()
            && col >= self.panel.x
            && col < self.panel.x + self.panel.width
    }
}

impl Inspection {
    fn current(&self, app: &App) -> bool {
        app.id.as_ref() == Some(&self.session)
            && self.epoch == app.epoch
            && self.location == app.location
            && !crate::switcher::suppressed(app, &self.session)
    }
}

fn effective_scroll(
    offset: usize,
    focus_range: Option<std::ops::Range<usize>>,
    room: usize,
    total_lines: usize,
) -> usize {
    let last = total_lines.saturating_sub(room);
    let mut scroll = offset.min(last);
    if let Some(range) = focus_range
        && room > 0
    {
        if range.start < scroll {
            scroll = range.start;
        } else if range.end > scroll + room {
            scroll = range.end.saturating_sub(room);
            if range.start < scroll {
                scroll = range.start;
            }
        }
    }
    scroll.min(last)
}

fn first_key(app: &App, binding: &str) -> Option<String> {
    app.keymap
        .platform(binding, false)
        .split(", ")
        .next()
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
}

fn help_line(
    app: &App,
    has_picks: bool,
    escape_label: &str,
    scroll: usize,
    room: usize,
    total_lines: usize,
) -> String {
    let mut parts = Vec::new();
    let move_keys = match (
        first_key(app, "dialog.select.prev"),
        first_key(app, "dialog.select.next"),
    ) {
        (Some(prev), Some(next)) => Some(format!("{prev}/{next}")),
        (Some(key), None) | (None, Some(key)) => Some(key),
        (None, None) => None,
    };
    if has_picks {
        if let Some(keys) = move_keys {
            parts.push(format!("{keys} Move"));
        }
        if let Some(submit) = first_key(app, "dialog.select.submit") {
            parts.push(format!("{submit} Open"));
        }
    } else if total_lines > room
        && let Some(keys) = move_keys
    {
        parts.push(format!("{keys} Scroll"));
    }
    parts.push(escape_label.to_owned());
    if total_lines > room && room > 0 {
        parts.push(format!(
            "{}–{} / {}",
            scroll + 1,
            (scroll + room).min(total_lines),
            total_lines
        ));
    }
    parts.join("  ")
}

impl History {
    fn clear_cache(&self) {
        self.cache.borrow_mut().clear();
    }

    fn list(&self, app: &App) -> Rc<List> {
        let stamp = SourceStamp::capture(app);
        let mut cache = self.cache.borrow_mut();
        let snapshot = if cache.source.as_ref() == Some(&stamp)
            && let Some(snapshot) = cache.snapshot.as_ref()
        {
            Rc::clone(snapshot)
        } else {
            #[cfg(test)]
            {
                cache.scans += 1;
            }
            let snapshot = Rc::new(Snapshot::scan(app));
            cache.clear();
            if snapshot.bytes() <= CACHE_BYTES {
                cache.source = Some(stamp);
                cache.snapshot = Some(Rc::clone(&snapshot));
            }
            snapshot
        };
        if cache.source.as_ref() == Some(&stamp)
            && cache.reader.as_ref() == Some(&self.reader)
            && let Some(list) = cache.list.as_ref()
        {
            return Rc::clone(list);
        }
        let list = Rc::new(self.reader.list(&snapshot));
        if cache.snapshot.is_some() && snapshot.bytes().saturating_add(list.bytes()) <= CACHE_BYTES
        {
            cache.reader = Some(self.reader.clone());
            cache.list = Some(Rc::clone(&list));
        } else {
            cache.reader = None;
            cache.list = None;
        }
        list
    }

    fn layout(&self, app: &App, list: &List, size: Size) -> Layout {
        if size.0 == 0 || size.1 == 0 {
            return Layout {
                panel: dialog::Panel {
                    x: 0,
                    y: 0,
                    width: 0,
                    lines: Vec::new(),
                    cursor: None,
                },
                targets: Vec::new(),
                room: 0,
                last: 0,
                scroll: 0,
            };
        }

        let escape_label = if self.reader.inside() {
            "Esc Back"
        } else {
            "Esc Close"
        };
        let has_picks = list.items.iter().any(|item| item.pick.is_some());
        let safe_title = terminal::safe(&list.title);
        let safe_note = terminal::safe(&list.note);
        let safe_items = list
            .items
            .iter()
            .map(|item| terminal::safe(&item.text))
            .collect::<Vec<_>>();
        let help_base = help_line(app, has_picks, escape_label, 0, 1, 1);

        let header_inner = terminal::cell_width(&safe_title)
            .saturating_add(2)
            .saturating_add(terminal::cell_width(escape_label));
        let note_width = terminal::cell_width(&safe_note);
        let items_width = safe_items
            .iter()
            .map(|text| terminal::cell_width(text))
            .max()
            .unwrap_or(0);
        let help_width = terminal::cell_width(&help_base);
        let desired_inner = header_inner
            .max(note_width)
            .max(items_width)
            .max(help_width);
        let max_width = if size.0 <= 6 {
            size.0
        } else {
            size.0.saturating_sub(4).min(88)
        };
        let min_width = 32.min(max_width);
        let mut width = desired_inner.saturating_add(6).clamp(min_width, max_width);
        if !width.abs_diff(size.0).is_multiple_of(2) {
            if width < max_width {
                width += 1;
            } else if width > 1 {
                width -= 1;
            }
        }

        let left_margin = 3.min(width.saturating_sub(1));
        let end = width
            .saturating_sub(left_margin)
            .max(left_margin.saturating_add(1))
            .min(width);
        let inner = end.saturating_sub(left_margin).max(1);

        let note_lines = if safe_note.is_empty() {
            Vec::new()
        } else {
            terminal::wrap_words(&safe_note, inner)
        };

        let focus = list.focused_index(self.focus.as_ref());
        let mut lines = Vec::new();
        let mut focus_range = None;
        for (i, text) in safe_items.iter().enumerate() {
            let start = lines.len();
            let wrapped = terminal::wrap_words(text, inner);
            if wrapped.is_empty() {
                lines.push((i, String::new()));
            } else {
                for line in wrapped {
                    lines.push((i, line));
                }
            }
            if focus == Some(i) {
                focus_range = Some(start..lines.len());
            }
        }

        let max_height = if size.1 <= 6 {
            size.1
        } else {
            size.1
                .saturating_sub(2)
                .min(size.1.saturating_sub(4).max(10))
                .min(36)
        };
        let show_footer = max_height >= 7;
        let top_pad = usize::from(show_footer);
        let title_row = top_pad;
        let footer_rows = if show_footer { 3 } else { 0 };
        let min_body = usize::from(!lines.is_empty());
        let shown_note = if note_lines.is_empty() {
            0
        } else if show_footer {
            let available = max_height
                .saturating_sub(top_pad + 1 + footer_rows + min_body)
                .max(usize::from(min_body == 0));
            note_lines.len().min(available)
        } else {
            usize::from(max_height >= 3)
        };
        let note_gap = if show_footer
            && shown_note > 0
            && top_pad + 1 + shown_note + 1 + min_body + footer_rows <= max_height
        {
            1
        } else {
            0
        };
        let first = top_pad + 1 + shown_note + note_gap;
        let desired_height = first + lines.len() + footer_rows;
        let height = desired_height.min(max_height).max(1);
        let room = height.saturating_sub(first + footer_rows);

        let (x, y) = ((size.0 - width) / 2, (size.1 - height) / 2);
        let mut canvas = Canvas::filled((width, height), CHROME);
        let mut targets = Vec::new();

        let escape_width = terminal::cell_width(escape_label);
        let show_escape = width > left_margin.saturating_add(escape_width).saturating_add(4);
        let escape_at = end.saturating_sub(escape_width);
        let title_limit = if show_escape {
            escape_at.saturating_sub(1)
        } else {
            end
        };
        let title_room = title_limit.saturating_sub(left_margin);
        canvas.text(
            left_margin,
            title_row,
            title_limit,
            &terminal::trim_cells(&safe_title, title_room),
            TEXT,
            true,
        );
        if show_escape {
            canvas.text(escape_at, title_row, end, escape_label, LABEL, false);
            targets.push((y + title_row, x + escape_at..x + end, Pick::Close));
        }

        for (offset, text) in note_lines.iter().take(shown_note).enumerate() {
            canvas.text(left_margin, title_row + 1 + offset, end, text, LABEL, false);
        }

        let last = lines.len().saturating_sub(room);
        let scroll = effective_scroll(self.offset, focus_range, room, lines.len());

        for (n, (index, text)) in lines.iter().skip(scroll).take(room).enumerate() {
            let row = first + n;
            let item = &list.items[*index];
            let selected = focus == Some(*index) && item.pick.is_some();
            let (color, bold) = if let Some(pick) = &item.pick {
                if selected {
                    canvas.band(1, row, width.saturating_sub(2), SELECTED);
                    canvas.text(1, row, 2, "▌", ACTIVE, true);
                }
                if width > 2 {
                    targets.push((y + row, x + 1..x + width - 1, pick.clone()));
                }
                if selected {
                    (ACTIVE, true)
                } else if matches!(pick, Pick::OtherGroups) {
                    (LABEL, false)
                } else {
                    (TEXT, false)
                }
            } else {
                (item.tone.unwrap_or(chrome::BODY), item.tone.is_some())
            };
            canvas.text(left_margin, row, end, text, color, bold);
        }

        if show_footer && height >= 4 {
            canvas.text(
                2.min(width),
                height - 3,
                width,
                &"─".repeat(width.saturating_sub(4)),
                EDGE,
                false,
            );
            let help = help_line(app, has_picks, escape_label, scroll, room, lines.len());
            canvas.text(
                left_margin,
                height - 2,
                end,
                &terminal::trim_cells(&help, inner),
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
            scroll,
        }
    }

    fn back(&mut self) -> bool {
        self.press = None;
        if self.reader.detail.take().is_some() {
            let (focus, offset) = self.stack.pop().unwrap_or((None, 0));
            self.focus = focus;
            self.offset = offset;
            return true;
        }
        if self.reader.term.take().is_some() {
            let (focus, offset) = self.stack.pop().unwrap_or((None, 0));
            self.focus = focus;
            self.offset = offset;
            return true;
        }
        false
    }

    fn apply(&mut self, pick: Pick) -> (bool, Action) {
        self.press = None;
        match pick {
            Pick::Close => return (self.back(), Action::None),
            Pick::OtherGroups => {
                self.reader.other_groups_open = !self.reader.other_groups_open;
                self.focus = Some(Pick::OtherGroups);
            }
            Pick::Term(key) => {
                if self.reader.term.is_none() && self.stack.len() < 4 {
                    self.stack
                        .push((Some(Pick::Term(key.clone())), self.offset));
                }
                self.reader.term = Some(key);
                self.focus = None;
                self.offset = 0;
            }
            Pick::Call(key) => {
                if self.reader.detail.is_none() && self.stack.len() < 4 {
                    self.stack
                        .push((Some(Pick::Call(key.clone())), self.offset));
                }
                self.reader.detail = Some(key);
                self.focus = None;
                self.offset = 0;
            }
            Pick::Group(key) => {
                self.reader.target = Some(key);
                self.reader.term = None;
                self.reader.detail = None;
                self.reader.other_groups_open = false;
                self.stack.clear();
                self.focus = None;
                self.offset = 0;
            }
        }
        (true, Action::None)
    }

    fn input(&mut self, app: &mut App, key: &Key, size: Size) -> (bool, Action) {
        let keep = (true, Action::None);
        if matches!(key, Key::Escape | Key::Ctrl('c') | Key::CtrlCPress) {
            return (self.back(), Action::None);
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
                    return self.apply(press.pick);
                }
                return keep;
            }
            Key::MouseDown { .. } | Key::Click { .. } | Key::MouseDrag { .. } => {
                self.press = None;
                return keep;
            }
            Key::Wheel { up, row, col } if app.settings.mouse() && layout.contains(row, col) => {
                if up {
                    SelectAction::Previous
                } else {
                    SelectAction::Next
                }
            }
            Key::Wheel { .. } => return keep,
            Key::Tab => SelectAction::Next,
            Key::BackTab => SelectAction::Previous,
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
        let current = match &self.focus {
            Some(pick) => options.iter().position(|p| *p == pick),
            None if !options.is_empty() => Some(0),
            None => None,
        };
        let last = if options.is_empty() {
            layout.last
        } else {
            options.len() - 1
        };
        let next = match selection {
            SelectAction::Submit => {
                if let Some(index) = current
                    && let Some(pick) = options.get(index)
                {
                    return self.apply((*pick).clone());
                }
                return keep;
            }
            SelectAction::Next => {
                if options.is_empty() {
                    self.offset + 1
                } else {
                    current.map_or(0, |index| index + 1)
                }
            }
            SelectAction::Previous => {
                if options.is_empty() {
                    self.offset.saturating_sub(1)
                } else {
                    current.map_or(0, |index| index.saturating_sub(1))
                }
            }
            SelectAction::Home => 0,
            SelectAction::End => last,
            SelectAction::PageUp => {
                let step = layout.room.max(1);
                if options.is_empty() {
                    self.offset.saturating_sub(step)
                } else {
                    current.map_or(0, |index| index.saturating_sub(step))
                }
            }
            SelectAction::PageDown => {
                let step = layout.room.max(1);
                if options.is_empty() {
                    self.offset + step
                } else {
                    current.map_or(0, |index| index + step)
                }
            }
        }
        .min(last);
        if options.is_empty() {
            self.offset = next;
        } else {
            self.focus = Some(options[next].clone());
            let updated = self.layout(app, &list, size);
            self.offset = updated.scroll;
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
        });
        self.pointer = None;
        self.clicks = None;
        self.leader = None;
        self.quit_confirmation = None;
        Action::None
    }
    pub(super) fn inspect_history(
        &mut self,
        target: Option<(String, String, Option<usize>)>,
    ) -> Action {
        self.text_selection = None;
        let stamp = SourceStamp::capture(self);
        let snapshot = Rc::new(Snapshot::scan(self));
        let pinned = match target {
            Some(raw) => Some(snapshot.resolve_raw_target(raw)),
            None => snapshot.latest_group_key(),
        };
        let reader = Reader {
            target: pinned,
            ..Default::default()
        };
        let list = Rc::new(reader.list(&snapshot));
        let cache = HistoryCache::seed(stamp, snapshot, &reader, list);
        self.inspect_content(Content::History(Box::new(History {
            reader,
            focus: None,
            offset: 0,
            stack: Vec::new(),
            press: None,
            prefix: None,
            cache: RefCell::new(cache),
        })))
    }
    #[cfg(test)]
    pub(super) fn history_cache_state(&self) -> Option<(usize, bool, bool)> {
        let page = self.inspection.as_ref()?;
        let Content::History(history) = &page.content else {
            return None;
        };
        let cache = history.cache.borrow();
        Some((cache.scans, cache.snapshot.is_some(), cache.list.is_some()))
    }
    pub(super) fn inspect_team(&mut self) -> Action {
        self.open_team(Filter::All, None)
    }
    pub(super) fn open_team(&mut self, filter: Filter, selected: Option<Target>) -> Action {
        if self.id.is_none()
            || self
                .id
                .as_deref()
                .is_some_and(|id| crate::switcher::suppressed(self, id))
        {
            return Action::None;
        }
        if self
            .composer
            .page
            .as_ref()
            .is_none_or(|page| Some(&page.parent) != self.id.as_ref())
            && self.session_info()["parentID"].is_null()
        {
            self.composer.dirty = true;
        }
        self.inspect_content(Content::Team(Box::new(team::Team::new(
            self, filter, selected,
        ))))
    }
    pub(crate) fn inspecting(&self) -> bool {
        self.inspection.is_some()
    }
    fn current_team(&self) -> Option<&team::Team> {
        let page = self.inspection.as_ref()?;
        match &page.content {
            Content::Team(team) if page.current(self) => Some(team),
            _ => None,
        }
    }
    pub(crate) fn team_open(&self) -> bool {
        self.current_team().is_some()
    }
    pub(crate) fn team_moving(&self) -> bool {
        self.current_team().is_some_and(|team| team.moving(self))
    }
    pub(crate) fn team_entering(&self) -> bool {
        self.current_team()
            .is_some_and(|team| team.entering(self).is_some())
    }
    pub(super) fn team_paste_token(&self) -> Option<u64> {
        self.current_team()?.paste_token(self)
    }
    pub(crate) fn render_inspection(&self, frame: &mut Frame, size: Size) {
        let Some(page) = &self.inspection else {
            return;
        };
        self.page_spots.borrow_mut().clear();
        let panel = match &page.content {
            content if !page.current(self) => {
                if let Content::History(history) = content {
                    history.clear_cache();
                }
                let width = size.0.min(56);
                let height = size.1.min(5);
                let mut paper = Canvas::filled((width, height), CHROME);
                paper.text(
                    2,
                    height / 2,
                    width,
                    "Session changed · Esc Close",
                    TEXT,
                    true,
                );
                dialog::Panel {
                    x: (size.0 - width) / 2,
                    y: (size.1 - height) / 2,
                    width,
                    lines: paper.frame(None).lines,
                    cursor: None,
                }
            }
            Content::History(history) => {
                let list = history.list(self);
                history.layout(self, &list, size).panel
            }
            Content::Team(team) => {
                self.landscape.team_overlay();
                team.panel(self, size)
            }
        };
        dialog::overlay(frame, panel);
        for line in &mut frame.lines {
            line.links.clear();
            line.selectable = terminal::SelectionArea::None;
            line.copy = terminal::CopyMeta::Normal;
        }
    }
    pub(super) fn inspection_input(&mut self, key: &Key, size: Size) -> Option<Action> {
        let mut page = self.inspection.take()?;
        if matches!(key, Key::Focus(_) | Key::ThemeMode(_) | Key::Reply(_)) {
            match &mut page.content {
                Content::History(history) => history.press = None,
                Content::Team(team) => team.cancel_press(),
            }
            self.inspection = Some(page);
            return None;
        }
        self.clicks = None;
        if !page.current(self) {
            return Some(Action::None);
        }
        let (keep, action) = match &mut page.content {
            Content::History(history) => history.input(self, key, size),
            Content::Team(team) => team.input(self, key, size),
        };
        if keep {
            self.inspection = Some(page);
        }
        Some(action)
    }
}
