use super::{Action, App, Key, Location, Modal, session_location, view, wire};
use crate::{
    atelier::{self, Hotspot, Intent},
    chrome::{ACTIVE, BACKGROUND, BORDER, CHROME, LABEL, SELECTED, SHEET, SUBDUED, TEXT},
    decision::Pending,
    dialog,
    keymap::SelectAction,
    palette::Command,
    projects::Canvas,
    sheet::{self, View},
    switcher,
    terminal::{self, Editor, Frame},
};
use std::{collections::VecDeque, time::Instant};

type Screen = (&'static str, &'static str, &'static str);
type Size = (usize, usize);
const PRIMARY: [Screen; 4] = [
    ("focus", "Focus", "Workspace"),
    ("board", "Board", "Workspace"),
    ("timeline", "Timeline", "Workspace"),
    ("home", "New session", "Workspace"),
];

fn screens() -> impl Iterator<Item = Screen> {
    PRIMARY
        .into_iter()
        .chain(super::destinations::SCREENS.iter().copied())
}

pub(crate) fn screen(id: &str) -> Option<Screen> {
    screens().find(|row| row.0 == id)
}

fn primary(id: &str) -> Option<View> {
    match id {
        "focus" => Some(View::Focus),
        "board" => Some(View::Board),
        "timeline" => Some(View::Timeline),
        _ => None,
    }
}

#[derive(Default)]
struct Finder {
    query: Editor,
    selected: usize,
    prefixed: Option<Instant>,
}

impl Finder {
    fn matches(&self) -> Vec<Screen> {
        let query = self.query.text().to_lowercase();
        if query.is_empty() {
            return screens().collect();
        }
        let mut entries = screens()
            .filter(|(id, title, group)| {
                [id, title, group]
                    .into_iter()
                    .any(|value| value.to_lowercase().contains(&query))
                    || *id == "focus" && "chat".contains(&query)
            })
            .collect::<Vec<_>>();
        entries.sort_by_key(|(id, title, _)| {
            !(id.eq_ignore_ascii_case(&query)
                || title.eq_ignore_ascii_case(&query)
                || *id == "focus" && query == "chat")
        });
        entries
    }

    fn layout(&self, (cols, rows): Size) -> (dialog::Panel, Vec<Hotspot>) {
        let width = if cols < 36 { cols } else { (cols - 6).min(87) };
        let height = if rows < 15 { rows } else { (rows - 4).min(32) };
        let x = (cols - width) / 2;
        let y = (rows - height) / 2;
        let mut canvas = Canvas::filled((width, height), CHROME);
        let entries = self.matches();
        let room = height >= 10;
        let inset = if width >= 16 { 3 } else { 1 };
        let end = width.saturating_sub(inset);
        let search = if room { 4 } else { usize::from(height > 3) };
        let first = if room { 6 } else { search + 1 };
        let shown = height.saturating_sub(first + if room { 2 } else { 0 });
        let start = self
            .selected
            .saturating_sub(shown / 2)
            .min(entries.len().saturating_sub(shown));
        let mut hits = Vec::new();
        if height > 3 {
            for row in 0..if room { 3 } else { 1 } {
                canvas.band(0, row, width, SHEET);
            }
            let total = PRIMARY.len() + super::destinations::SCREENS.len();
            let count = format!("{} / {total}", entries.len());
            let col = end.saturating_sub(count.len());
            let row = usize::from(room);
            canvas.text(
                inset,
                row,
                end.min(col.saturating_sub(1)),
                "ALL SCREENS",
                TEXT,
                true,
            );
            canvas.text(col, row, end, &count, ACTIVE, false);
        }
        let prefix = if width >= 12 { "/  " } else { "" };
        let field = inset + prefix.len();
        let available = end.saturating_sub(field + 1);
        let query = terminal::safe(&self.query.text());
        let display = if query.is_empty() {
            "Search screens and components…".to_owned()
        } else {
            terminal::trim_cells(&query, available)
        };
        let ink = if query.is_empty() { LABEL } else { TEXT };
        canvas.text(inset, search, end, prefix, ink, false);
        canvas.text(field, search, end, &display, ink, false);
        let caret = field + self.query.cursor_cells().min(available);
        if !query.is_empty() {
            canvas.text(caret, search, end, "▎", ACTIVE, false);
        }
        if entries.is_empty() {
            canvas.text(
                inset,
                (first + 1).min(height.saturating_sub(1)),
                end,
                "No match. Try a shorter name.",
                LABEL,
                false,
            );
        }
        for (i, &(id, title, group)) in entries.iter().enumerate().skip(start).take(shown) {
            let row = first + i - start;
            let on = i == self.selected;
            if on {
                canvas.band(1, row, width.saturating_sub(2), SELECTED);
                canvas.text(1, row, end, "▌", ACTIVE, false);
            }
            let right = if width >= 58 {
                let col = end.saturating_sub(terminal::cell_width(group));
                canvas.text(col, row, end, group, if on { TEXT } else { LABEL }, false);
                col.saturating_sub(2)
            } else {
                end
            };
            canvas.text(
                inset,
                row,
                right,
                &terminal::trim_cells(title, right.saturating_sub(inset)),
                if on { ACTIVE } else { SUBDUED },
                on,
            );
            if width > 2 {
                hits.push(Hotspot {
                    row: y + row,
                    cols: x + 1..x + width - 1,
                    intent: Intent::Destination(id),
                });
            }
        }
        if room {
            canvas.text(
                inset,
                height - 1,
                end,
                "↑↓  Move    ↵  Open    PgDn  Page    Esc  Close",
                LABEL,
                false,
            );
        }
        let panel = dialog::Panel {
            x,
            y,
            width,
            lines: canvas.frame(None).lines,
            cursor: (caret < width && search < height).then_some((x + caret, y + search)),
        };
        (panel, hits)
    }
}

#[derive(PartialEq)]
struct Scope {
    location: Location,
    session: Option<String>,
    epoch: String,
}

impl Scope {
    fn capture(app: &App) -> Self {
        Self {
            location: app.location.clone(),
            session: app.id.clone(),
            epoch: app.epoch.clone(),
        }
    }
    fn current(&self, app: &App) -> bool {
        self.location == app.location
            && self.epoch == app.epoch
            && self.session == app.id
            && self
                .session
                .as_deref()
                .is_none_or(|id| !switcher::suppressed(app, id))
    }
}

struct DecisionTarget {
    request: Box<Pending>,
    arrival: Option<u64>,
}

impl DecisionTarget {
    fn capture(app: &App, request: &Pending) -> Self {
        Self {
            request: Box::new(request.clone()),
            arrival: app.decision_order.get(&request.identity).copied(),
        }
    }

    fn command(app: &App, command: Command) -> Option<Self> {
        let label = crate::palette::gate_label(command)?;
        let (id, actions) = crate::palette::pending_gate(app)?;
        if !actions.contains(&label) {
            return None;
        }
        app.live_decisions()
            .find(|request| request.identity == id)
            .map(|request| Self::capture(app, request))
    }
}

impl PartialEq for DecisionTarget {
    fn eq(&self, other: &Self) -> bool {
        self.arrival == other.arrival
            && self.request.identity == other.request.identity
            && self.request.location == other.request.location
            && self.request.same_content(&other.request)
    }
}

#[derive(PartialEq)]
struct CommandSelection {
    scope: Scope,
    command: Command,
    title: String,
    target: Option<DecisionTarget>,
}

impl CommandSelection {
    fn current(app: &App, command: Command, title: String) -> Self {
        Self {
            scope: Scope::capture(app),
            command,
            title,
            target: DecisionTarget::command(app, command),
        }
    }
}

struct Return {
    scope: Scope,
    page: Box<Modal>,
    sheets: crate::sheet::State,
    anchor: Option<crate::transcript::Anchor>,
    aligned: Option<String>,
    focus: Option<Intent>,
    chooser: Option<&'static str>,
}

struct Choice {
    target: Scope,
    destination: &'static str,
}

struct Press {
    scope: Scope,
    size: Size,
    layer: (&'static str, std::mem::Discriminant<Modal>, u64),
    hit: Option<Hotspot>,
    decision: Option<DecisionTarget>,
    cell: (usize, usize),
    fallback: Option<String>,
    dragged: bool,
}

#[derive(Default)]
pub(super) struct Workbench {
    command: Option<CommandSelection>,
    finder: Option<Finder>,
    back: VecDeque<Return>,
    chooser: Option<&'static str>,
    choice: Option<Choice>,
    pressed: Option<Press>,
    generation: u64,
    focus: Option<Intent>,
}

impl App {
    pub(crate) fn editing_draft(&self) -> bool {
        self.sheets.composing
            || self.sheets.view == View::Focus
                && !self.sheets.parked
                && !self.sheets.from_board
                && !crate::composer::worker(self)
                && (self.draft.cursor() != 0
                    || self.draft.has_attachments()
                    || !self.draft.text().is_empty())
    }

    pub(super) fn focus_draft(&mut self) {
        self.workbench.focus = None;
        self.activity_focus = None;
        self.sheets.parked = false;
        self.sheets.composing = true;
    }

    pub(super) fn open_command_search(&mut self) -> Action {
        self.remember_page();
        self.modal = Modal::Commands(dialog::Select::default());
        self.bind_command_selection();
        Action::None
    }

    fn command_hit(&self, size: Size, row: usize, col: usize) -> Option<(usize, Command)> {
        let Modal::Commands(select) = &self.modal else {
            return None;
        };
        let (x, y, width, _) = dialog::palette_geometry(size);
        if !(x..x + width).contains(&col) {
            return None;
        }
        let (options, commands) = crate::palette::options(self);
        let view = dialog::View::new(&options, &select.filter.text());
        let index = select.hit(&view, row.checked_sub(y)?, dialog::palette_viewport(size.1))?;
        Some((index, commands[view.order[index]]))
    }

    pub(super) fn command_index_at(&self, size: Size, row: usize, col: usize) -> Option<usize> {
        self.command_hit(size, row, col).map(|(index, _)| index)
    }

    pub(super) fn bind_command_selection(&mut self) {
        let Modal::Commands(select) = &self.modal else {
            return;
        };
        let (options, commands) = crate::palette::options(self);
        let view = dialog::View::new(&options, &select.filter.text());
        self.workbench.command = view.order.get(select.selected).map(|&index| {
            CommandSelection::current(self, commands[index], options[index].title.clone())
        });
    }

    pub(super) fn command_search_key(&mut self, key: Key, size: Size) -> Action {
        let (options, commands) = crate::palette::options(self);
        let Modal::Commands(select) = &mut self.modal else {
            return Action::None;
        };
        let view = dialog::View::new(&options, &select.filter.text());
        let viewport = dialog::palette_viewport(size.1);
        let index = match select.bound_key(key, &self.keymap, &view, viewport) {
            dialog::Outcome::Close => {
                self.workbench.command = None;
                self.modal = Modal::None;
                return Action::None;
            }
            dialog::Outcome::None => {
                self.bind_command_selection();
                return Action::None;
            }
            dialog::Outcome::Submit(index) => index,
        };
        let selected =
            CommandSelection::current(self, commands[index], options[index].title.clone());
        if !selected.scope.current(self) || self.workbench.command.as_ref() != Some(&selected) {
            self.workbench.command = None;
            self.status("The command or request changed. Select it again.", true);
            return Action::None;
        }
        self.workbench.command = None;
        self.modal = Modal::None;
        if let Some(target) = selected.target {
            self.open_decision(*target.request);
            if let Some(draft) = &mut self.decision_draft {
                draft.selected = None;
            }
            return Action::None;
        }
        if matches!(
            selected.command,
            Command::Find
                | Command::FirstMessage
                | Command::LastMessage
                | Command::LastUser
                | Command::ReturnPosition
                | Command::NextMessage
                | Command::PreviousMessage
                | Command::NextUser
                | Command::PreviousUser
                | Command::LineUp
                | Command::LineDown
                | Command::HalfPageUp
                | Command::HalfPageDown
        ) {
            self.back_page();
            self.modal = Modal::None;
            self.open_focus_sheet();
        }
        self.run(selected.command)
    }

    pub(crate) fn workbench_id(&self) -> &'static str {
        if self.workbench.finder.is_some() {
            return "finder";
        }
        self.visible_destination().unwrap_or_else(|| {
            if self.id.is_none() && !self.has_local_submissions() {
                "home"
            } else {
                match self.sheets.view {
                    View::Focus => "focus",
                    View::Board => "board",
                    View::Timeline => "timeline",
                }
            }
        })
    }

    pub(crate) fn finder_open(&self) -> bool {
        self.workbench.finder.is_some()
    }

    pub(crate) fn choosing_session(&self) -> bool {
        self.workbench.chooser.is_some()
    }

    pub(crate) fn choosing_primary(&self) -> bool {
        self.workbench
            .chooser
            .is_some_and(|id| primary(id).is_some())
    }

    pub(super) fn show_finder(&mut self) -> Action {
        self.leader = None;
        self.workbench.finder = Some(Finder::default());
        self.workbench.generation = self.workbench.generation.wrapping_add(1);
        Action::None
    }

    pub(crate) fn render_finder(&self, frame: &mut Frame, size: Size) {
        let Some(finder) = self.workbench.finder.as_ref() else {
            return;
        };
        let (panel, hits) = finder.layout(size);
        for line in &mut frame.lines {
            if line.spans.is_empty() {
                line.spans
                    .push((dialog::style(BORDER, BACKGROUND, false), line.text.clone()));
            }
            for (ink, _) in &mut line.spans {
                *ink = dialog::style(BORDER, BACKGROUND, false);
            }
            line.links.clear();
        }
        dialog::sheet(frame, panel);
        *self.page_spots.borrow_mut() = hits;
    }

    fn finder_input(&mut self, key: &Key) -> Action {
        let Some(finder) = self.workbench.finder.as_mut() else {
            return Action::None;
        };
        if matches!(key, Key::Escape | Key::Ctrl('c') | Key::CtrlCPress) {
            self.workbench.finder = None;
            self.workbench.generation = self.workbench.generation.wrapping_add(1);
            return Action::None;
        }
        if self.keymap.select_uses_leader() && self.keymap.leader(key) {
            finder.prefixed = Some(Instant::now());
            return Action::None;
        }
        let prefixed = finder
            .prefixed
            .take()
            .is_some_and(|t| t.elapsed() <= self.settings.leader_timeout());
        let op = match key {
            Key::BackTab | Key::Wheel { up: true, .. } => Some(SelectAction::Previous),
            Key::Tab | Key::Wheel { up: false, .. } => Some(SelectAction::Next),
            _ => self.keymap.select_in_scope(prefixed, key),
        };
        let Some(op) = op else {
            if !prefixed
                && matches!(
                    key,
                    Key::Char(_)
                        | Key::Backspace
                        | Key::Delete
                        | Key::Paste(_)
                        | Key::Left
                        | Key::Right
                        | Key::Ctrl('u' | 'w' | 'k' | 'a' | 'e')
                )
            {
                if let Key::Paste(text) = key {
                    finder.query.insert(&terminal::safe(text));
                } else {
                    finder.query.edit(key.clone());
                }
                finder.selected = 0;
            }
            return Action::None;
        };
        let entries = finder.matches();
        let last = entries.len().saturating_sub(1);
        match op {
            SelectAction::Previous => finder.selected = finder.selected.saturating_sub(1),
            SelectAction::Next => finder.selected = (finder.selected + 1).min(last),
            SelectAction::PageUp => finder.selected = finder.selected.saturating_sub(14),
            SelectAction::PageDown => finder.selected = (finder.selected + 14).min(last),
            SelectAction::Home => finder.selected = 0,
            SelectAction::End => finder.selected = last,
            SelectAction::Submit => {
                if let Some(&(id, _, _)) = entries.get(finder.selected) {
                    return self.show_destination(id);
                }
            }
        }
        Action::None
    }

    pub(crate) fn remember_page(&mut self) {
        if self.workbench.back.len() >= 24 {
            self.workbench.back.pop_front();
        }
        let previous = Return {
            scope: Scope::capture(self),
            page: Box::new(std::mem::take(&mut self.modal)),
            sheets: self.sheets.clone(),
            anchor: self.transcript.anchor.clone(),
            aligned: self.navigation.aligned.clone(),
            focus: self.workbench.focus.take(),
            chooser: self.workbench.chooser.take(),
        };
        self.workbench.back.push_back(previous);
        self.sheets.composing = false;
        self.workbench.generation = self.workbench.generation.wrapping_add(1);
        self.leader = None;
        self.workbench.choice = None;
        self.close_message_menu();
        self.text_selection = None;
        self.activity_focus = None;
        self.slash = None;
        self.completion = None;
        if let Some(job) = self.completion_job.take() {
            job.abort();
        }
    }

    fn back_page(&mut self) -> bool {
        self.workbench.chooser = None;
        self.workbench.choice = None;
        self.workbench.generation = self.workbench.generation.wrapping_add(1);
        while let Some(previous) = self.workbench.back.pop_back() {
            if !previous.scope.current(self) {
                continue;
            }
            self.modal = *previous.page;
            self.sheets = previous.sheets;
            if previous
                .anchor
                .as_ref()
                .is_none_or(|anchor| self.transcript.find(&anchor.id).is_some())
            {
                self.transcript.anchor = previous.anchor;
                self.navigation.aligned = previous.aligned;
            }
            self.workbench.focus = previous.focus;
            self.workbench.chooser = previous.chooser;
            return true;
        }
        false
    }

    pub(super) fn choose_session_for(&mut self, id: &'static str) -> Action {
        self.remember_page();
        self.workbench.chooser = Some(id);
        self.run(Command::Sessions)
    }

    pub(super) fn choose_target(&mut self, id: String, index: usize) -> Action {
        if switcher::retired(self, &id) {
            return Action::None;
        }
        if let Some(destination) = self.workbench.chooser {
            let Modal::Sessions(select) = &self.modal else {
                return Action::None;
            };
            let rows = switcher::sessions(self, &select.filter.text());
            let Some(&(record, _)) = rows.get(index) else {
                return Action::None;
            };
            if wire::field(record, "id") != Some(&id)
                || record["time"]["archived"].is_number()
                || switcher::is_removed(record)
                || switcher::suppressed(self, &id)
            {
                return Action::None;
            }
            let target = Scope {
                epoch: self.epoch.clone(),
                session: Some(id.clone()),
                location: session_location(record).unwrap_or_else(|| self.location.clone()),
            };
            if target.current(self) {
                self.modal = Modal::None;
                self.workbench.chooser = None;
                return self.show_destination(destination);
            }
            self.workbench.choice = Some(Choice {
                target,
                destination,
            });
        }
        self.dot_thread = None;
        Action::Switch(id)
    }

    pub(super) fn reset_workbench(&mut self) {
        let choice = self
            .workbench
            .choice
            .take()
            .filter(|choice| choice.target.current(self));
        self.workbench = Workbench {
            choice,
            pressed: self.workbench.pressed.take(),
            generation: self.workbench.generation.wrapping_add(1),
            ..Default::default()
        };
    }

    pub(super) fn destination_ready(&mut self) -> bool {
        let Some(choice) = self.workbench.choice.as_ref() else {
            return false;
        };
        if !choice.target.current(self)
            || !matches!(self.modal, Modal::None)
            || self.finder_open()
            || self.session_sync_error.is_some()
        {
            self.workbench.choice = None;
            return false;
        }
        self.fresh
            && self.online
            && wire::field(&self.transcript.info, "id") == self.id.as_deref()
            && super::matches_location(&self.transcript.info, &self.location)
    }

    pub(super) fn resume_destination(&mut self) -> Action {
        if self.destination_ready()
            && let Some(choice) = self.workbench.choice.take()
        {
            return self.show_destination(choice.destination);
        }
        Action::None
    }

    pub(super) fn show_destination(&mut self, id: &'static str) -> Action {
        self.workbench.finder = None;
        if self.workbench_id() == id {
            return Action::None;
        }
        if id == "home" && self.id.is_some() {
            return Action::Landing;
        }
        if primary(id).is_some()
            && self
                .id
                .as_deref()
                .is_none_or(|id| switcher::suppressed(self, id))
        {
            return self.choose_session_for(id);
        }
        self.remember_page();
        if id == "home" {
            return Action::None;
        }
        if let Some(view) = primary(id) {
            self.switch_view(view);
            return Action::None;
        }
        self.open_destination(id)
    }

    pub(super) fn close_workbench_layer(
        &mut self,
        previous: bool,
        generation: u64,
        action: &Action,
    ) {
        if previous
            && generation == self.workbench.generation
            && matches!(action, Action::None)
            && matches!(self.modal, Modal::None)
            && self.visible_destination().is_none()
            && !self.finder_open()
        {
            self.back_page();
        }
    }

    pub(super) fn layer_generation(&self) -> u64 {
        self.workbench.generation
    }

    fn layer(&self) -> (&'static str, std::mem::Discriminant<Modal>, u64) {
        (
            self.workbench_id(),
            std::mem::discriminant(&self.modal),
            self.workbench.generation,
        )
    }

    fn pointer_decision(
        &self,
        size: Size,
        row: usize,
        col: usize,
        hit: Option<&Hotspot>,
        frame: &Frame,
    ) -> Option<DecisionTarget> {
        if self.finder_open() || self.decisions.is_empty() {
            return None;
        }
        let by_id = |id: &crate::decision::Identity| {
            self.decisions
                .iter()
                .find(|request| &request.identity == id)
        };
        let request = match &self.modal {
            Modal::Commands(_) => {
                let (_, command) = self.command_hit(size, row, col)?;
                return DecisionTarget::command(self, command);
            }
            Modal::Decision => {
                let draft = self.decision_draft.as_ref()?;
                by_id(&draft.request.identity).filter(|request| draft.matches(request))?
            }
            Modal::Decisions(_) => {
                let index = view::legacy_dialog_index(self, size, row, col)?;
                by_id(&self.alert_rows().get(index)?.alert.identity)?
            }
            Modal::None => match hit.map(|spot| &spot.intent) {
                Some(Intent::Gate(id, _) | Intent::Sheet(sheet::Key::Gate(id))) => by_id(id)?,
                Some(Intent::Moment(point)) => {
                    let board = crate::sheet_view::model(self);
                    let chronology = crate::river::chronology_for(self, &board);
                    let item = chronology.locate(&board, point)?;
                    let Intent::Sheet(sheet::Key::Gate(id)) = chronology.target(&board, item)?
                    else {
                        return None;
                    };
                    by_id(&id)?
                }
                None if view::collapsed_decision_at(self, size, row) => self.collapsed_request()?,
                None => {
                    let terminal::Hit::Toggle {
                        target,
                        message,
                        part,
                    } = frame.lines.get(row)?.hit.as_ref()?
                    else {
                        return None;
                    };
                    if target != "review-item" {
                        return None;
                    }
                    self.decisions
                        .iter()
                        .find(|request| request.review_key() == Some((message, part)))?
                }
                _ => return None,
            },
            _ => return None,
        };
        Some(DecisionTarget::capture(self, request))
    }

    fn pointer_target(&self, size: Size, row: usize, col: usize) -> Press {
        let frame = view::frame(self, size);
        let spots = self.page_spots.borrow().clone();
        let hit = spots
            .into_iter()
            .rev()
            .find(|spot| spot.row == row && spot.cols.contains(&col));
        let fallback = if hit.is_none() && !self.finder_open() {
            frame.lines.get(row).map(|line| {
                let project = if let Modal::Projects(projects) = &self.modal
                    && let Some(y) = atelier::page_row(row, size, crate::projects::PAGE_SKIP)
                    && let Some(x) = atelier::page_col(col, size)
                {
                    projects.pointer_identity(y, x)
                } else {
                    None
                };
                let target = format!(
                    "{project:?}:{:?}:{:?}:{:?}:{}",
                    line.hit,
                    line.link_at(col),
                    line.images
                        .iter()
                        .map(|image| &image.label)
                        .collect::<Vec<_>>(),
                    line.text
                );
                super::destinations::fingerprint(target.as_bytes())
            })
        } else {
            None
        };
        Press {
            scope: Scope::capture(self),
            size,
            layer: self.layer(),
            decision: self.pointer_decision(size, row, col, hit.as_ref(), &frame),
            hit,
            cell: (row, col),
            fallback,
            dragged: false,
        }
    }

    fn pointer_input(&mut self, key: &Key, size: Size) -> Option<Action> {
        if !self.settings.mouse() {
            self.pointer = None;
            self.workbench.pressed = None;
            return Some(Action::None);
        }
        match *key {
            Key::MouseDown { row, col } => {
                let pressed = self.pointer_target(size, row, col);
                let captured = pressed.hit.is_some()
                    && !matches!(
                        pressed.hit.as_ref().map(|h| &h.intent),
                        Some(Intent::Compose)
                    );
                self.workbench.pressed = Some(pressed);
                let selectable = !self.pointer_overlays()
                    && view::chrome_selection_plane(self, size, row, col).is_some();
                if self.finder_open() || captured && !selectable {
                    self.pointer = None;
                    return Some(Action::None);
                }
            }
            Key::MouseDrag { .. } => {
                if let Some(pressed) = self.workbench.pressed.as_mut() {
                    pressed.dragged = true;
                    if self.pointer.is_none() {
                        return Some(Action::None);
                    }
                }
            }
            Key::Click { row, col } => {
                let before = self.workbench.pressed.take();
                if let Some(press) = before.as_ref().filter(|press| press.dragged) {
                    if !press.scope.current(self)
                        || press.layer != self.layer()
                        || press.size != size
                    {
                        self.pointer = None;
                        self.text_selection = None;
                        return Some(Action::None);
                    }
                    return if self.pointer.is_some() {
                        self.edit_intent_at(key.clone(), size, Instant::now())
                            .into()
                    } else {
                        Some(Action::None)
                    };
                }
                let now = self.pointer_target(size, row, col);
                if let Some(before) = before
                    && (!before.scope.current(self)
                        || before.layer != now.layer
                        || before.size != size
                        || before.hit != now.hit
                        || before.decision != now.decision
                        || before.fallback != now.fallback
                        || before.cell != (row, col))
                {
                    self.pointer = None;
                    return Some(Action::None);
                }
                if let Some(hit) = now.hit {
                    self.pointer = None;
                    self.workbench.focus = None;
                    self.text_selection = None;
                    if hit.intent == Intent::Compose {
                        self.focus_draft();
                        if let Some(area) = view::composer_area(self, size) {
                            let (line, column) = area.endpoint(row, col);
                            self.draft
                                .place_cursor(line, column, area.width, area.viewport);
                        }
                        return Some(Action::None);
                    }
                    return Some(self.perform_intent(hit.intent, size));
                }
                if self.finder_open() {
                    return Some(Action::None);
                }
                if self.message_menu.is_some() {
                    self.close_message_menu();
                    self.pointer = None;
                    return Some(Action::None);
                }
            }
            Key::Wheel { up, row, col }
                if !self.finder_open()
                    && !self.pointer_overlays()
                    && self.id.is_some()
                    && self.sheets.view != View::Focus
                    && view::board_rows(self, size).contains(&row)
                    && atelier::page_col(col, size).is_some() =>
            {
                self.workbench.focus = None;
                return Some(if self.sheets.view == View::Timeline {
                    self.timeline_step(super::TimelineStep::By(if up { -3 } else { 3 }), size)
                } else if self.sheets.classic {
                    self.pan_view(up)
                } else {
                    let board = crate::sheet_view::model(self);
                    let binding = if up { "board_up" } else { "board_down" };
                    self.page_key(&board, &[binding], key, size)
                        .unwrap_or(Action::None)
                });
            }
            _ => {}
        }
        None
    }

    pub(crate) fn action_focus(&self) -> Option<&Intent> {
        self.workbench.focus.as_ref()
    }

    fn traverse(&mut self, reverse: bool, size: Size) {
        let hits = atelier::actions(view::hotspots(self, size), size);
        if hits.is_empty() {
            self.workbench.focus = None;
            return;
        }
        let current = hits
            .iter()
            .position(|hit| Some(&hit.intent) == self.workbench.focus.as_ref());
        let index = if reverse {
            current
                .unwrap_or(0)
                .checked_sub(1)
                .unwrap_or(hits.len() - 1)
        } else {
            current.map_or(0, |i| (i + 1) % hits.len())
        };
        self.workbench.focus = Some(hits[index].intent.clone());
    }

    pub(super) fn workbench_input(&mut self, key: &Key, size: Size) -> Option<Action> {
        if matches!(key, Key::Focus(_) | Key::ThemeMode(_) | Key::Reply(_)) {
            if matches!(key, Key::Focus(false)) {
                self.workbench.generation = self.workbench.generation.wrapping_add(1);
            }
            return None;
        }
        if matches!(self.modal, Modal::Meeting) && self.meeting.reviewing() && !self.finder_open() {
            return None;
        }
        if matches!(
            key,
            Key::MouseDown { .. }
                | Key::MouseDrag { .. }
                | Key::Click { .. }
                | Key::MouseMove { .. }
                | Key::MenuClick { .. }
                | Key::Wheel { .. }
        ) && let Some(result) = self.pointer_input(key, size)
        {
            return Some(result);
        }
        if let Key::Repeat(repeat) = key {
            if matches!(
                repeat.as_ref(),
                Key::Enter | Key::Escape | Key::Function(..) | Key::Ctrl('d') | Key::CtrlCPress
            ) {
                return Some(Action::None);
            }
            if self.finder_open() {
                return Some(self.finder_input(repeat));
            }
        }
        if self.finder_open() {
            return Some(self.finder_input(key));
        }
        if switcher::confirming(self)
            || matches!(self.modal, Modal::Meeting) && matches!(key, Key::Char('/' | '?'))
            || matches!(
                self.modal,
                Modal::Shortcuts(_) | Modal::Help | Modal::MemberExecution { .. }
            )
        {
            return None;
        }
        if let Modal::Tool(page) = &self.modal
            && (page.editing()
                || page.popup()
                || page.heading() == "Settings" && *key == Key::Char('/'))
        {
            return Some(self.tool_key(key.clone(), size));
        }
        if self.more_tools.is_some()
            || self.message_menu.is_some()
            || self.frontend_route().is_some()
            || self.dot_thread.is_some()
            || matches!(
                self.modal,
                Modal::Decision
                    | Modal::PendingEdit
                    | Modal::Commands(_)
                    | Modal::Scrap
                    | Modal::Update(_)
                    | Modal::Image(_)
                    | Modal::Keys(_)
            )
            || self.dialog_over_sheet()
            || crate::find::engaged(self)
            || crate::composer::visible(self).is_some()
            || self.rail.menu.is_some()
            || self
                .rail
                .sessions
                .as_ref()
                .is_some_and(|panel| panel.focused)
            || self.activity_focus.is_some()
            || self.answer_question().is_some()
        {
            return None;
        }
        let prefixed = self
            .leader
            .is_some_and(|time| time.elapsed() <= self.settings.leader_timeout());
        if self.keymap.leader(key) {
            return None;
        }
        let bindings = self.keymap.commands(prefixed, key);
        let has = |name: &str| bindings.contains(&name);
        let main = matches!(self.modal, Modal::None);
        let editing = main && self.editing_draft();
        let completion = main && (self.completion.is_some() || self.slash.is_some());
        let printable = matches!(key, Key::Char(_)) && !prefixed;
        if main && !editing && (has("input_undo") || has("input_redo")) {
            self.leader = None;
            return Some(Action::None);
        }
        if main
            && !completion
            && (has("prompt.prediction.accept")
                || !prefixed && matches!(key, Key::Escape | Key::Tab))
            && self.prediction_text().is_some()
        {
            return None;
        }
        let picker = matches!(
            self.modal,
            Modal::Models { .. }
                | Modal::Sessions(_)
                | Modal::Agents(_)
                | Modal::DotThreads(_)
                | Modal::Mcp(_)
                | Modal::Shortcuts(_)
                | Modal::Service(_)
                | Modal::Workspaces(_)
                | Modal::Files(_)
                | Modal::Projects(_)
        );
        if completion
            && bindings
                .iter()
                .any(|name| name.starts_with("prompt.autocomplete."))
        {
            return None;
        }
        if picker && (printable || self.keymap.select_in_scope(prefixed, key).is_some()) {
            return None;
        }
        if !printable || !editing && !completion {
            if has("command_search") && (main || self.visible_destination() == Some("help")) {
                return Some(self.open_command_search());
            }
            if has("command_list")
                || (printable
                    && matches!(key, Key::Char('/' | ':'))
                    && !self.keymap.is_custom("command_list")
                    && !self.keymap.user_bound(key))
            {
                return Some(self.show_finder());
            }
            if has("help_show") && prefixed {
                return None;
            }
            if has("help_show")
                || (printable
                    && *key == Key::Char('?')
                    && !self.keymap.is_custom("help_show")
                    && !self.keymap.user_bound(key))
            {
                self.leader = None;
                if self.visible_destination() == Some("help") {
                    return Some(self.tool_key(Key::Escape, size));
                }
                return Some(self.show_destination("help"));
            }
            for (name, id) in [
                ("view_focus", "focus"),
                ("view_board", "board"),
                ("view_timeline", "timeline"),
                ("view_meetings", "meet"),
            ] {
                if has(name)
                    && (!printable
                        || self.id.is_some() && self.sheets.view != View::Focus
                        || self.keymap.is_custom(name))
                {
                    self.leader = None;
                    return Some(self.show_destination(id));
                }
            }
        }
        if !prefixed
            && self.visible_destination() == Some("help")
            && let Some(action) = self.keymap.keys_pane_action(key)
            && dialog::keys::entries(&self.keymap, self.id.is_some())
                .iter()
                .any(|entry| entry.action == action)
        {
            self.modal = Modal::None;
            self.back_page();
            return Some(self.invoke_keys_action(action));
        }
        if !main
            || prefixed
            || completion
            || self.text_selection.is_some()
            || self.clipboard_pending
            || self
                .rail
                .sessions
                .as_ref()
                .is_some_and(|panel| panel.focused)
        {
            return None;
        }
        if *key == Key::Escape {
            if self.panel_dismissible(size) {
                return None;
            }
            if self.workbench.focus.take().is_some() {
                return Some(Action::None);
            }
            if editing && self.draft.clear_selection() {
                return Some(Action::None);
            }
            if self.sheets.composing
                || editing && !self.transcript.running && self.receipt.is_none()
            {
                self.sheets.composing = false;
                self.sheets.parked = true;
                return Some(Action::None);
            }
            if self.sheets.view != View::Focus
                || self.sheets.from_board
                || !self.transcript.running && self.receipt.is_none()
            {
                if self.back_page() {
                    return Some(Action::None);
                }
                if self.sheets.view != View::Focus {
                    self.open_focus_sheet();
                    return Some(Action::None);
                }
            }
            return None;
        }
        if !editing && self.id.is_some() && self.sheets.view != View::Focus && !self.sheets.classic
        {
            if has("board_next") || has("board_previous") {
                self.traverse(has("board_previous"), size);
                return Some(Action::None);
            }
            if has("board_open")
                && let Some(intent) = self.workbench.focus.take()
            {
                if atelier::actions(view::hotspots(self, size), size)
                    .iter()
                    .any(|hit| hit.intent == intent)
                {
                    return Some(self.perform_intent(intent, size));
                }
                return Some(Action::None);
            }
            if matches!(
                key,
                Key::Up
                    | Key::Down
                    | Key::Left
                    | Key::Right
                    | Key::PageUp
                    | Key::PageDown
                    | Key::Home
                    | Key::End
                    | Key::Char(_)
            ) {
                self.workbench.focus = None;
            }
        }
        if self.id.is_some() && self.sheets.view != View::Focus || crate::composer::worker(self) {
            return None;
        }
        if !editing {
            let chat_key = self.id.is_some()
                && self.workbench.focus.is_none()
                && (has("session_child_first")
                    || has("history_previous")
                    || crate::composer::project_member_step(self, key).is_some());
            if matches!(
                key,
                Key::Tab | Key::BackTab | Key::Up | Key::Down | Key::Left | Key::Right
            ) && !chat_key
                && !self.keymap.user_bound(key)
            {
                self.traverse(matches!(key, Key::Up | Key::Left | Key::BackTab), size);
                return Some(Action::None);
            }
            if *key == Key::Enter
                && let Some(intent) = self.workbench.focus.take()
            {
                if atelier::actions(view::hotspots(self, size), size)
                    .iter()
                    .any(|hit| hit.intent == intent)
                {
                    return Some(self.perform_intent(intent, size));
                }
                return Some(Action::None);
            }
            if (*key == Key::Char('i') && !self.keymap.user_bound(key))
                || (*key == Key::Enter && self.collapsed_request().is_none())
            {
                self.focus_draft();
                return Some(Action::None);
            }
        }
        if printable
            || matches!(key, Key::Paste(text) if !text.is_empty())
            || matches!(key, Key::Newline | Key::PasteEvent)
            || has("input_paste")
            || has("input_newline")
        {
            self.focus_draft();
        }
        None
    }
}
