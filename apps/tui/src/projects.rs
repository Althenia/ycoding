use crate::style::{Color, ContentStyle};
use crate::{
    chrome::{ACTIVE, LABEL},
    dialog::style,
    terminal::{Frame, Key, Line},
    wire,
};
use serde_json::{Value, json};
use std::{cell::RefCell, ops::Range};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
use ycoding_client::{Client, Scope};

/// The leading rows the Projects page hides under the top bar: the blank row and the title row.
pub(crate) const PAGE_SKIP: usize = 2;
pub(crate) const BACKGROUND: Color = crate::chrome::BACKGROUND;
pub(crate) const TEXT: Color = crate::chrome::TEXT;
pub(crate) const QUIET: Color = crate::chrome::SUBDUED;
pub(crate) const INFO: Color = crate::chrome::INFO;
pub(crate) const BORDER: Color = crate::chrome::BORDER;
pub(crate) const SELECTED: Color = crate::chrome::SELECTED;
pub(crate) const SELECTED_TEXT: Color = crate::chrome::TEXT;
pub(crate) const SUCCESS: Color = crate::chrome::SUCCESS;
pub(crate) const WARNING: Color = crate::chrome::WARNING;
pub(crate) const ERROR: Color = crate::chrome::ERROR;
pub(crate) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Debug, Clone)]
pub(crate) enum Target {
    Project(String, u64),
    Member(String),
    Open(String),
    Section(usize),
    Field(String, Key),
    Home,
    Key(Key),
}

#[derive(Default)]
struct Layout {
    size: (usize, usize),
    hits: Vec<(usize, Range<usize>, Target)>,
    rows: Range<usize>,
    columns: Range<usize>,
}

impl Layout {
    fn target(&self, row: usize, col: usize) -> Option<&Target> {
        self.hits
            .iter()
            .rev()
            .find(|(y, cols, _)| *y == row && cols.contains(&col))
            .map(|(_, _, target)| target)
    }
}

pub(crate) struct Canvas {
    rows: Vec<Vec<(ContentStyle, String)>>,
    images: Vec<(usize, crate::graphics::Slice)>,
    width: usize,
    layout: Layout,
}

impl Canvas {
    pub fn new(size: (usize, usize)) -> Self {
        Self::filled(size, BACKGROUND)
    }

    pub fn filled((width, height): (usize, usize), bg: Color) -> Self {
        Self {
            rows: vec![vec![(style(TEXT, bg, false), " ".into()); width]; height],
            images: Vec::new(),
            width,
            layout: Layout::default(),
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn image(&mut self, y: usize, slice: crate::graphics::Slice) {
        if y < self.rows.len() {
            self.images.push((y, slice));
        }
    }

    pub fn text(
        &mut self,
        x: usize,
        y: usize,
        limit: usize,
        text: &str,
        fg: Color,
        bold: bool,
    ) -> usize {
        let limit = limit.min(self.width);
        let Some(row) = self.rows.get_mut(y) else {
            return x;
        };
        let mut at = x;
        for part in text.graphemes(true) {
            let cells = part.width();
            if cells == 0 {
                continue;
            }
            if at + cells > limit {
                break;
            }
            let bg = row[at].0.background_color.unwrap_or(BACKGROUND);
            row[at] = (style(fg, bg, bold), part.to_owned());
            for offset in 1..cells {
                row[at + offset] = (style(fg, bg, bold), String::new());
            }
            at += cells;
        }
        at
    }

    pub fn band(&mut self, x: usize, y: usize, width: usize, bg: Color) {
        let limit = (x + width).min(self.width);
        if let Some(row) = self.rows.get_mut(y) {
            for cell in row.iter_mut().take(limit).skip(x) {
                cell.0.background_color = Some(bg);
            }
        }
    }

    pub(crate) fn opaque(&mut self, (x, y, w, h): (usize, usize, usize, usize), bg: Color) {
        let right = x.saturating_add(w).min(self.width);
        let bottom = y.saturating_add(h).min(self.rows.len());
        if x >= right || y >= bottom {
            return;
        }
        self.layout = Layout::default();
        self.images.retain(|(row, slice)| {
            !(y..bottom).contains(row) || !crate::dialog::overlaps(slice, &(x..right))
        });
        for row in &mut self.rows[y..bottom] {
            crate::dialog::repair_edges(row, x..right);
            row[x..right].fill((style(TEXT, bg, false), " ".into()));
        }
    }

    pub(crate) fn hit(&mut self, row: usize, columns: Range<usize>, target: Target) {
        if row < self.rows.len() && !columns.is_empty() && columns.end <= self.width {
            self.layout.hits.push((row, columns, target));
        }
    }

    pub(crate) fn button(
        &mut self,
        x: usize,
        y: usize,
        limit: usize,
        text: &str,
        target: Target,
    ) -> usize {
        let end = self.text(x, y, limit, text, INFO, false);
        if end == x + text.width() {
            self.hit(y, x..end, target);
        }
        end
    }

    pub(crate) fn viewport(
        &mut self,
        (x, y, width, height): (usize, usize, usize, usize),
        total: usize,
        first: usize,
        active: bool,
    ) -> usize {
        if active {
            self.layout.rows = y..y + height;
            self.layout.columns = x..x + width;
        }
        if total <= height || height == 0 || width < 2 {
            return width;
        }
        let column = x + width - 1;
        let rail = height * 2;
        let thumb = (rail * height / total).max(1);
        let range = total - height;
        let start = ((rail - thumb) * first.min(range) + range / 2) / range;
        let end = start + thumb;
        for row in 0..height {
            self.band(column, y + row, 1, BORDER);
            let lower = row * 2;
            let upper = lower + 2;
            if upper <= start || lower >= end {
                if active {
                    let key = if upper <= start {
                        Key::PageUp
                    } else {
                        Key::PageDown
                    };
                    self.hit(y + row, column..column + 1, Target::Key(key));
                }
                continue;
            }
            let glyph = if lower < start {
                "▄"
            } else if upper > end {
                "▀"
            } else {
                "█"
            };
            self.text(column, y + row, column + 1, glyph, LABEL, false);
        }
        width - 1
    }

    /// A section sheet: the area filled with the panel tone, no rule or frame, and its title on
    /// the first row. Cells already banded (a selected row) keep their band.
    pub fn sheet(&mut self, area: (usize, usize, usize, usize), title: (&str, Color)) {
        let (x, y, w, h) = area;
        if w < 2 || h < 2 {
            return;
        }
        let end = (x + w).min(self.width);
        for row in self.rows.iter_mut().skip(y).take(h) {
            for cell in row.iter_mut().take(end).skip(x) {
                if cell.0.background_color.is_none_or(|bg| bg == BACKGROUND) {
                    cell.0.background_color = Some(crate::dialog::PANEL);
                }
            }
        }
        if !title.0.is_empty() && title.0.width() + 4 <= w {
            self.text(x + 2, y, end - 1, title.0, title.1, true);
        }
    }

    pub fn frame(self, cursor: Option<(u16, u16)>) -> Frame {
        let width = self.width;
        let images = self.images;
        let lines = self
            .rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let mut spans: Vec<(ContentStyle, String)> = Vec::new();
                for (style, text) in row.into_iter().filter(|(_, text)| !text.is_empty()) {
                    match spans.last_mut() {
                        Some((last, joined)) if *last == style => joined.push_str(&text),
                        _ => spans.push((style, text)),
                    }
                }
                let mut line = Line::new(
                    spans
                        .iter()
                        .map(|(_, text)| text.as_str())
                        .collect::<String>(),
                    crate::terminal::Ink::Normal,
                );
                line.spans = spans;
                let slices = images
                    .iter()
                    .filter(|(row, _)| *row == index)
                    .map(|(_, slice)| slice.clone())
                    .collect::<Vec<_>>();
                if slices.is_empty() {
                    line
                } else {
                    line.with_images(width, slices)
                }
            })
            .collect();
        Frame {
            width,
            lines,
            cursor,
        }
    }
}

pub(crate) fn truncate(text: &str, width: usize) -> String {
    crate::terminal::trim_cells(text, width)
}

pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    for part in text.graphemes(true) {
        current.push_str(part);
        if part == " " || part == "-" || part == "/" {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    let mut line = String::new();
    for word in words {
        if line.width() + word.trim_end().width() <= width {
            line.push_str(&word);
            continue;
        }
        if !line.is_empty() {
            lines.push(line.trim_end().to_owned());
        }
        if word.trim_end().width() > width {
            let mut parts = crate::terminal::wrap(&word, width);
            line = parts.pop().unwrap_or_default();
            lines.extend(parts);
        } else {
            line = word;
        }
    }
    if !line.trim_end().is_empty() || lines.is_empty() {
        lines.push(line.trim_end().to_owned());
    }
    lines
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Idle,
    Running,
    Waiting,
    Failed,
}

impl State {
    fn parse(value: &Value) -> Self {
        match value.as_str() {
            Some("running") => Self::Running,
            Some("waiting") => Self::Waiting,
            Some("failed") => Self::Failed,
            _ => Self::Idle,
        }
    }
    pub fn word(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
        }
    }
    pub fn glyph(self, animated: Option<usize>) -> &'static str {
        match (self, animated) {
            (Self::Running, Some(tick)) => SPINNER[tick % SPINNER.len()],
            (Self::Running, None) => "●",
            (Self::Idle, _) => "○",
            (Self::Waiting, _) => "?",
            (Self::Failed, _) => "✗",
        }
    }
    pub fn color(self, selected: bool) -> Color {
        if selected {
            return SELECTED_TEXT;
        }
        match self {
            Self::Running => SUCCESS,
            Self::Waiting => WARNING,
            Self::Failed => ERROR,
            Self::Idle => QUIET,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Member {
    pub session: String,
    pub title: String,
    pub state: State,
    pub directory: String,
    pub driven_by: Option<String>,
    pub owner: Option<String>,
    pub last_activity: u64,
}

impl Member {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            session: wire::field(value, "sessionID")?.to_owned(),
            title: value["title"].as_str().unwrap_or_default().to_owned(),
            state: State::parse(&value["state"]),
            directory: value["location"]["directory"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            driven_by: value["drivenBy"]["title"].as_str().map(str::to_owned),
            owner: wire::field(&value["owner"], "sessionID").map(str::to_owned),
            last_activity: value["lastActivity"].as_u64().unwrap_or(0),
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Project {
    pub id: String,
    pub name: String,
    pub outcome: Option<String>,
    pub active: bool,
    pub concurrency: Option<u64>,
    pub master: Member,
    pub members: Vec<Member>,
    pub revision: u64,
    pub created: u64,
    pub paused_reason: Option<String>,
    pub delegated: Option<Value>,
    pub inbox: Vec<ycoding_client::project::Entry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectRole {
    Master,
    Supervisor,
    Member,
}

impl Project {
    pub(crate) fn role(&self, session: &str) -> Option<ProjectRole> {
        if self.master.session == session {
            Some(ProjectRole::Master)
        } else if self.members.iter().any(|member| member.session == session) {
            Some(ProjectRole::Member)
        } else if self
            .members
            .iter()
            .any(|member| member.owner.as_deref() == Some(session))
        {
            Some(ProjectRole::Supervisor)
        } else {
            None
        }
    }

    pub fn parse(value: &Value) -> Option<Self> {
        let outcome = match value.get("outcome") {
            None | Some(Value::Null) => None,
            Some(Value::String(text))
                if ycoding_schema::coordination::is_valid_outcome(
                    &ycoding_schema::LosslessString::from(text.as_str()),
                ) =>
            {
                Some(text.clone())
            }
            Some(_) => return None,
        };
        Some(Self {
            id: wire::field(value, "id")?.to_owned(),
            name: value["name"].as_str().unwrap_or_default().to_owned(),
            outcome,
            active: value["active"] == true,
            concurrency: value["settings"]["concurrency"].as_u64(),
            master: Member::parse(&value["master"])?,
            members: value["members"]
                .as_array()
                .map(|items| items.iter().filter_map(Member::parse).collect())
                .unwrap_or_default(),
            revision: value["revision"].as_u64().unwrap_or(0),
            created: value["time"]["created"].as_u64().unwrap_or(0),
            paused_reason: value["pausedReason"].as_str().map(str::to_owned),
            delegated: Some(value["settings"]["delegatedDecisions"].clone())
                .filter(|value| !value.is_null()),
            inbox: ycoding_client::project::inbox(value),
        })
    }

    pub fn roster(&self) -> impl Iterator<Item = (&'static str, &Member)> {
        std::iter::once(("MASTER", &self.master))
            .chain(self.members.iter().map(|member| ("MEMBER", member)))
    }

    fn roster_mut(&mut self) -> impl Iterator<Item = &mut Member> {
        std::iter::once(&mut self.master).chain(self.members.iter_mut())
    }

    fn running(&self) -> usize {
        self.members
            .iter()
            .filter(|member| member.state == State::Running)
            .count()
    }

    pub fn meter(&self) -> String {
        let running = self.running();
        let Some(limit) = self.concurrency else {
            let noun = if running == 1 { "member" } else { "members" };
            return format!("{running} {noun} running · no limit");
        };
        let cells = limit.min(8) as usize;
        let ratio = if limit == 0 {
            0.0
        } else {
            running as f64 / limit as f64
        };
        let filled = ((ratio.min(1.0) * cells as f64).round() as usize).min(cells);
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(cells - filled));
        let at_limit = if running as u64 >= limit {
            " · at limit"
        } else {
            ""
        };
        format!("{bar} {running}/{limit} members running{at_limit}")
    }

    pub fn meter_bar(&self) -> String {
        let meter = self.meter();
        let Some(limit) = self.concurrency else {
            return meter;
        };
        let limit = limit.max(1);
        let cells = limit.min(8) as usize;
        let filled =
            ((self.running() as f64 / limit as f64).min(1.0) * cells as f64).round() as usize;
        let bar = format!(
            "{}{}",
            "█".repeat(filled.min(cells)),
            "░".repeat(cells - filled.min(cells))
        );
        let rest = meter.split(' ').skip(1).collect::<Vec<_>>().join(" ");
        format!("{bar} {rest}")
    }

    fn live(&self) -> Vec<(State, String)> {
        [State::Running, State::Waiting, State::Failed, State::Idle]
            .into_iter()
            .filter_map(|state| {
                let count = self
                    .roster()
                    .filter(|(_, member)| member.state == state)
                    .count();
                (count > 0).then(|| {
                    let glyph = if state == State::Running {
                        "⠋"
                    } else {
                        state.glyph(None)
                    };
                    (state, format!("{glyph}{count}"))
                })
            })
            .collect()
    }
}

fn status_label(active: bool) -> &'static str {
    if active { "● active" } else { "○ paused" }
}

fn active_color(active: bool, selected: bool) -> Color {
    if selected {
        SELECTED_TEXT
    } else if active {
        SUCCESS
    } else {
        QUIET
    }
}

fn cell(text: &str, width: usize) -> String {
    let fitted = truncate(text, width);
    let pad = width.saturating_sub(fitted.width());
    format!("{fitted}{}", " ".repeat(pad))
}

fn age(elapsed: u64) -> String {
    let seconds = elapsed / 1000;
    if seconds < 60 {
        return format!("{seconds}s ago");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}

pub(crate) enum Outcome {
    None,
    Back,
    Open(String),
    Refresh,
    DeleteSession(String),
    Write(Write),
}

#[derive(Default)]
pub(crate) struct Projects {
    pub recipients: std::collections::BTreeMap<String, Value>,
    pub items: Option<Vec<Project>>,
    pub error: Option<String>,
    pub loaded_at: Option<u64>,
    pub global: Option<Value>,
    pub choices: Vec<Choice>,
    pub current: Option<String>,
    pub clock: u64,
    pub view: crate::project_views::View,
    pub section: usize,
    pub busy: Option<crate::project_views::Origin>,
    pub failure: Option<String>,
    pub draft: crate::project_views::Draft,
    pub form: crate::project_form::Form,
    pub pane: Option<crate::project_members::Pane>,
    pub entry: crate::project_members::Mode,
    pub confirm: Option<(crate::confirm::Confirm, Confirmation)>,
    pub scheduled: bool,
    pub revalidating: bool,
    pub home: crate::project_home::Home,
    pub home_key: Option<String>,
    pub recovery: Option<crate::project_views::Recovery>,
    position: usize,
    selected: Option<String>,
    layout: RefCell<Layout>,
}

pub(crate) struct ProjectRows {
    pub first_row: usize,
    pub projects: Range<usize>,
    pub new_row: Option<usize>,
    pub limit: usize,
}

impl Projects {
    fn len(&self) -> usize {
        self.items.as_ref().map_or(0, Vec::len)
    }

    pub(crate) fn cursor_index(&self) -> usize {
        let Some(selected) = &self.selected else {
            return self.position.min(self.len());
        };
        self.items
            .iter()
            .flatten()
            .position(|item| item.id == *selected)
            .unwrap_or_else(|| self.len())
    }

    pub(crate) fn select_index(&mut self, index: usize) {
        self.position = index;
        self.selected = self
            .items
            .as_ref()
            .and_then(|items| items.get(index))
            .map(|item| item.id.clone());
    }

    fn project(&self) -> Option<&Project> {
        self.project_ref()
    }

    pub(crate) fn pointer_identity(&self, row: usize, col: usize) -> Option<String> {
        let layout = self.layout.borrow();
        let target = layout.target(row, col);
        if target.is_none()
            && self.confirm.is_none()
            && self.view != crate::project_views::View::Home
        {
            return None;
        }
        let project = self.project_ref();
        let member = self.pane.as_ref().map(|pane| {
            (
                pane.mode,
                project
                    .and_then(|p| p.roster().nth(pane.index))
                    .map(|(_, m)| &m.session),
            )
        });
        let subject = project.map(|p| (&p.id, p.revision, &p.master.session));
        let identity = (
            self.view,
            self.section,
            subject,
            member,
            self.confirm.is_some(),
            target,
        );
        Some(crate::session::destinations::fingerprint(
            format!("{identity:?}").as_bytes(),
        ))
    }

    pub(crate) fn target(&self, row: usize, col: usize) -> Option<Target> {
        self.layout.borrow().target(row, col).cloned()
    }

    pub(crate) fn page_size(&self) -> (usize, usize) {
        self.layout.borrow().size
    }

    pub(crate) fn page_step(&self) -> usize {
        self.layout.borrow().rows.len().max(1)
    }

    pub(crate) fn scrollable(&self, row: usize, col: usize) -> bool {
        let layout = self.layout.borrow();
        layout.rows.contains(&row) && layout.columns.contains(&col)
    }

    pub(crate) fn clear_targets(&mut self) {
        self.layout.get_mut().hits.clear();
    }

    pub(crate) fn list_rows(
        &self,
        canvas: &mut Canvas,
        (x, y, w, h): (usize, usize, usize, usize),
        active: bool,
    ) -> ProjectRows {
        let inner = x + 2;
        let left = if active { x } else { inner };
        let right = x + w - 2;
        let mut first_row = y;
        if let Some(error) = &self.error {
            if h > 0 {
                canvas.text(inner, y, right, error, ERROR, false);
            }
            if h > 1 {
                let end = canvas.text(inner, y + 1, right, "[r] Retry", TEXT, false);
                if active && end == inner + "[r] Retry".len() {
                    canvas.hit(y + 1, inner..end, Target::Key(Key::Char('r')));
                }
            }
            first_row += 2;
        } else if self.len() == 0 && h > 0 {
            let message = if self.items.is_some() {
                "No projects"
            } else {
                "Loading projects…"
            };
            canvas.text(inner, y, right, message, TEXT, false);
            first_row += 1;
        }
        let height = (y + h).saturating_sub(first_row);
        let gap = usize::from(height > 1);
        let new = self.len() + gap;
        let selected = self.cursor_index();
        let focus = if selected == self.len() {
            new
        } else {
            selected
        };
        let first = focus
            .saturating_sub(height / 2)
            .min((new + 1).saturating_sub(height));
        let limit = left
            + canvas.viewport(
                (left, first_row, right - left, height),
                new + 1,
                first,
                active,
            );
        ProjectRows {
            first_row,
            projects: first..(first + height).min(self.len()),
            new_row: (new < first + height).then_some(first_row + new - first),
            limit,
        }
    }

    pub fn new(current: Option<String>, clock: u64) -> Self {
        Self {
            current,
            clock,
            home_key: crate::keymap::Keymap::default().label("projects.home", false),
            ..Self::default()
        }
    }

    pub(crate) fn exclude_deleted(&mut self, hidden: impl Fn(&str) -> bool) {
        self.clear_targets();
        self.choices.retain(|choice| !hidden(&choice.session));
        let selected = self.pane.as_ref().and_then(|pane| {
            self.project_ref()?
                .roster()
                .nth(pane.index)
                .map(|(_, row)| row.session.clone())
        });
        let Some(projects) = &mut self.items else {
            return;
        };
        retain_projects(projects, &hidden);
        if let Some((
            _,
            Confirmation::DeleteSession { session, .. }
            | Confirmation::Write(Write::Detach { session, .. }),
        )) = &self.confirm
            && hidden(session)
        {
            self.confirm = None;
        }
        if let Some(project) = self.project_ref() {
            let found =
                selected.and_then(|id| project.roster().position(|(_, row)| row.session == id));
            if let Some(pane) = &mut self.pane {
                pane.index = found.unwrap_or(0);
                if found.is_none() {
                    self.confirm = None;
                }
            }
        } else {
            self.confirm = None;
            self.pane = None;
            if self.view != crate::project_views::View::New {
                self.form = Default::default();
                self.view = crate::project_views::View::List;
            }
        }
        self.invalidate_home();
    }

    pub(crate) fn invalidate_home(&mut self) {
        self.home = Default::default();
        self.revalidating = true;
    }

    pub fn apply(&mut self, result: Result<Snapshot, String>, now: u64) {
        use crate::project_views::View;
        self.clear_targets();
        let initial = self.view == View::List && self.items.is_none();
        self.scheduled = false;
        self.revalidating = false;
        match result {
            Ok(mut snapshot) => {
                self.recipients = std::mem::take(&mut snapshot.recipients);
                let observed = self
                    .items
                    .iter()
                    .flatten()
                    .flat_map(Project::roster)
                    .map(|(_, member)| (member.session.clone(), member.last_activity))
                    .collect::<std::collections::HashMap<_, _>>();
                for member in snapshot.projects.iter_mut().flat_map(Project::roster_mut) {
                    if let Some(at) = observed.get(&member.session) {
                        member.last_activity = member.last_activity.max(*at);
                    }
                }
                let previous = self.project_ref();
                let next = previous
                    .and_then(|old| snapshot.projects.iter().find(|item| item.id == old.id));
                let member = self.pane.as_ref().and_then(|pane| {
                    let session = &previous?.roster().nth(pane.index)?.1.session;
                    next?
                        .roster()
                        .position(|(_, candidate)| candidate.session == *session)
                });
                let invalidate = previous.zip(next).is_none_or(|(old, fresh)| {
                    old.revision != fresh.revision
                        || old.name != fresh.name
                        || old
                            .roster()
                            .map(|(role, row)| (role, &row.session, &row.directory, &row.title))
                            .ne(fresh.roster().map(|(role, row)| {
                                (role, &row.session, &row.directory, &row.title)
                            }))
                });
                if invalidate {
                    self.confirm = None;
                }
                if let Some(pane) = &mut self.pane {
                    pane.index = member.unwrap_or(0);
                }
                self.items = Some(snapshot.projects);
                if initial && self.selected.is_none() {
                    self.select_index(0);
                }
                self.global = snapshot.global;
                self.choices = snapshot.roots;
                self.error = None;
                self.loaded_at = Some(now);
                if initial
                    && let Some(current) = &self.current
                    && let Some(index) = self
                        .items
                        .iter()
                        .flatten()
                        .position(|item| item.role(current).is_some())
                {
                    self.select_index(index);
                    self.open_home();
                } else if self.view == View::Home {
                    if let Some(project) = self
                        .items
                        .as_ref()
                        .and_then(|items| items.get(self.cursor_index()))
                        && Some(&project.id) == self.selected.as_ref()
                    {
                        self.home.refresh(project);
                    } else {
                        self.home = Default::default();
                        self.view = View::List;
                    }
                }
            }
            Err(error) => {
                self.home = Default::default();
                self.confirm = None;
                self.error = Some(error);
            }
        }
        if !matches!(
            self.view,
            crate::project_views::View::List | crate::project_views::View::New
        ) && self.project_ref().is_none()
        {
            self.view = View::List;
            self.pane = None;
            self.confirm = None;
            self.form = Default::default();
            self.failure = Some("The selected Project is no longer available.".into());
        }
    }

    pub(crate) fn observe(&mut self, event: &Value) {
        let (Some(session), Some(created)) = (
            wire::field(&event["durable"], "aggregateID"),
            event["created"].as_u64(),
        ) else {
            return;
        };
        for member in self
            .items
            .iter_mut()
            .flatten()
            .flat_map(Project::roster_mut)
            .filter(|member| member.session == session)
        {
            member.last_activity = member.last_activity.max(created);
        }
    }

    pub fn at(&self, now: u64) -> u64 {
        self.clock + now.saturating_sub(self.clock) / 5_000 * 5_000
    }

    pub fn render(&self, size: (usize, usize), now: u64, home: &str, tick: usize) -> Frame {
        use crate::project_views::View;
        let clock = self.at(now);
        let (width, height) = size;
        let mut canvas = Canvas::new(size);
        self.layout.replace(Layout::default());
        if self.view == View::Home
            && let Some(project) = self.project_ref()
        {
            if self.revalidating && self.error.is_none() {
                canvas.text(3, 3, width, "Refreshing Project…", QUIET, false);
                canvas.text(3, height.saturating_sub(1), width, "esc back", QUIET, false);
                return canvas.frame(None);
            }
            return self
                .home
                .render(canvas, size, project, self.error.as_deref());
        }
        if width < 8 || height < 6 {
            return canvas.frame(None);
        }
        let wide = width >= 120;
        let right = width - 3;
        let name = self
            .project_ref()
            .map(|project| project.name.as_str())
            .unwrap_or_default();
        let suffix = match self.view {
            View::List | View::Home => String::new(),
            View::New => " › New project".into(),
            View::Settings => format!(" › {name} › Settings"),
            View::Members => format!(" › {name} › Members"),
        };
        canvas.text(3, 1, right, &format!("Projects{suffix}"), TEXT, true);
        let back = if self.view == View::New {
            " esc cancel"
        } else {
            " esc back"
        };
        let mut end = right.saturating_sub(back.width());
        canvas.text(end, 1, right, back, TEXT, false);
        if wide && self.view != View::New {
            let label = updated_label(self.loaded_at, clock);
            end = end.saturating_sub(label.width().max(1));
            canvas.text(end, 1, right, &label, QUIET, false);
        }
        let hint = middle(&self.hint(), width - 3);
        if self.view != View::List {
            let caret = self.render_detail(&mut canvas, size, clock, home, tick);
            canvas.text(3, height - 1, width, &hint, QUIET, false);
            return self.finish(canvas, size, caret);
        }
        let content = height - 4;
        let project = self.project();
        let preview = wide && project.is_some();
        let left = width - 6 - if preview { 44 } else { 0 };
        let summary = content >= 14;
        let list = if summary {
            content.saturating_sub(8).max(8)
        } else {
            content
        };
        self.list(&mut canvas, (3, 3, left, list), width, wide);
        if summary && let Some(projects) = &self.items {
            let top = height - 7;
            let active = projects.iter().filter(|project| project.active).count();
            let sessions = |state| {
                projects
                    .iter()
                    .flat_map(Project::roster)
                    .filter(|(_, member)| member.state == state)
                    .count()
            };
            for (index, (label, count, color)) in [
                ("Active projects", active, SUCCESS),
                ("Running", sessions(State::Running), SUCCESS),
                ("Waiting on you", sessions(State::Waiting), WARNING),
                ("Failed", sessions(State::Failed), ERROR),
            ]
            .into_iter()
            .enumerate()
            {
                let x = 3 + (left + 1) * index / 4;
                let w = 2 + (left + 1) * (index + 1) / 4 - x;
                if w < 5 {
                    continue;
                }
                canvas.sheet((x, top, w, 5), ("", TEXT));
                canvas.text(x + 1, top + 1, x + w, &truncate(label, w - 1), QUIET, false);
                canvas.text(
                    x + 1,
                    top + 3,
                    x + w,
                    &count.to_string(),
                    if count > 0 { color } else { QUIET },
                    true,
                );
            }
        }
        if let (true, Some(project)) = (preview, project) {
            preview_panel(&mut canvas, project, (width - 45, 3, 42, content), tick);
        }
        canvas.text(3, height - 1, width, &hint, QUIET, false);
        self.finish(canvas, size, None)
    }

    fn finish(&self, mut canvas: Canvas, size: (usize, usize), caret: Option<(u16, u16)>) -> Frame {
        canvas.layout.size = size;
        if self.confirm.is_some() {
            canvas.layout.hits.clear();
        }
        self.layout.replace(std::mem::take(&mut canvas.layout));
        let mut frame = canvas.frame(caret);
        if let Some((confirm, _)) = &self.confirm {
            confirm.overlay(&mut frame, size);
            frame.cursor = None;
        }
        frame
    }

    fn list(
        &self,
        canvas: &mut Canvas,
        area: (usize, usize, usize, usize),
        width: usize,
        wide: bool,
    ) {
        let (x, y, w, h) = area;
        if h < 3 || w < 5 {
            return;
        }
        let title = self.items.as_ref().map_or_else(
            || "Projects".to_owned(),
            |items| format!("Projects   {}", items.len()),
        );
        canvas.sheet(area, (&title, ACTIVE));
        let inner = x + 2;
        let limit = x + w - 2;
        let available = width.saturating_sub(11 + if wide { 44 } else { 0 });
        let (status, master) = (available >= 53, available >= 63);
        let mut header = vec![cell("PROJECT", 16)];
        if status {
            header.push(cell("STATUS", 9));
        }
        if master {
            header.push(cell("MASTER", 8));
        }
        header.push(cell("MEMBERS", 7));
        header.push("LIVE".into());
        canvas.text(
            inner,
            y + 1,
            limit,
            &truncate(&format!("  {}", header.join(" ")), limit - inner),
            QUIET,
            false,
        );
        let cursor = self.cursor_index();
        let len = self.len();
        let footer = if cursor < len && h >= 6 { 2 } else { 0 };
        let top = y + 2;
        let window = self.list_rows(canvas, (x, top, w, h - 3 - footer), true);
        let limit = window.limit;
        for (offset, index) in window.projects.enumerate() {
            let project = &self.items.as_deref().unwrap_or_default()[index];
            let row = window.first_row + offset;
            let selected = cursor == index;
            canvas.hit(
                row,
                x..limit,
                Target::Project(project.id.clone(), project.revision),
            );
            if selected {
                canvas.band(x, row, limit - x, SELECTED);
                canvas.text(x, row, limit, "▌", ACTIVE, false);
            }
            let plain = if selected { SELECTED_TEXT } else { TEXT };
            let mut at = canvas.text(inner, row, limit, "  ", plain, false);
            at = canvas.text(
                at,
                row,
                limit,
                &format!("{} ", cell(&project.name, 16)),
                plain,
                selected,
            );
            if status {
                at = canvas.text(
                    at,
                    row,
                    limit,
                    &format!("{} ", cell(status_label(project.active), 9)),
                    active_color(project.active, selected),
                    false,
                );
            }
            if master {
                at = canvas.text(
                    at,
                    row,
                    limit,
                    &format!("{} ", cell(&project.master.title, 8)),
                    plain,
                    false,
                );
            }
            at = canvas.text(
                at,
                row,
                limit,
                &format!("{} ", cell(&project.members.len().to_string(), 7)),
                plain,
                false,
            );
            for (position, (state, text)) in project.live().into_iter().enumerate() {
                let text = if position == 0 {
                    text
                } else {
                    format!(" {text}")
                };
                at = canvas.text(at, row, limit, &text, state.color(selected), false);
            }
            canvas.text(
                at,
                row,
                limit,
                " ›",
                if selected { plain } else { QUIET },
                false,
            );
        }
        if let Some(row) = window.new_row {
            if cursor == len {
                canvas.band(x, row, limit - x, SELECTED);
                canvas.text(x, row, limit, "▌", ACTIVE, false);
            }
            canvas.button(
                inner + 2,
                row,
                limit,
                "[n] + New project",
                Target::Key(Key::Char('n')),
            );
        }
        if footer > 0 {
            let row = y + h - 3;
            let mut at = inner;
            if let Some(key) = &self.home_key {
                at = canvas.button(
                    at,
                    row,
                    limit,
                    &format!("[{key}] Project home"),
                    Target::Home,
                ) + 2;
            }
            at = canvas.button(
                at,
                row,
                limit,
                "[a] Add session",
                Target::Key(Key::Char('a')),
            ) + 2;
            canvas.button(at, row, limit, "[m] Members", Target::Key(Key::Char('m')));
            at = canvas.button(
                inner,
                row + 1,
                limit,
                "[Enter] Open master",
                Target::Key(Key::Enter),
            ) + 2;
            at = canvas.button(
                at,
                row + 1,
                limit,
                "[D] Delete",
                Target::Key(Key::Char('D')),
            ) + 2;
            canvas.button(
                at,
                row + 1,
                limit,
                "[s] Settings",
                Target::Key(Key::Char('s')),
            );
        }
    }
}

fn preview_panel(
    canvas: &mut Canvas,
    project: &Project,
    area: (usize, usize, usize, usize),
    tick: usize,
) {
    let (x, y, w, h) = area;
    if h < 3 {
        return;
    }
    canvas.sheet(area, ("Selected project", INFO));
    let inner = x + 2;
    let limit = x + w - 2;
    let content = limit - inner;
    let bottom = y + h - 1;
    let mut row = y + 1;
    let mut lines: Vec<Vec<(String, Color)>> = Vec::new();
    for text in wrap(&project.name, content) {
        lines.push(vec![(text, TEXT)]);
    }
    for text in wrap(&format!("Master {}", project.master.title), content) {
        lines.push(vec![(text, TEXT)]);
    }
    lines.push(vec![(truncate(&project.master.directory, content), TEXT)]);
    lines.push(vec![
        ("Status ".into(), TEXT),
        (
            status_label(project.active).into(),
            active_color(project.active, false),
        ),
    ]);
    lines.push(vec![(truncate(&project.meter_bar(), content), QUIET)]);
    lines.push(vec![(" ".into(), TEXT)]);
    lines.push(vec![(
        format!("MEMBERS {} + MASTER", project.members.len()),
        TEXT,
    )]);
    for spans in lines {
        if row >= bottom.saturating_sub(1) {
            break;
        }
        let mut at = inner;
        for (text, color) in spans {
            at = canvas.text(at, row, limit, &text, color, false);
        }
        row += 1;
    }
    for (role, member) in project.roster() {
        row += 1;
        if row >= bottom - 1 {
            break;
        }
        let status = format!(
            " {} {}",
            member.state.glyph(Some(tick)),
            member.state.word()
        );
        let name = truncate(
            &format!("{role} {}", member.title),
            content.saturating_sub(status.width()),
        );
        let at = canvas.text(inner, row, limit, &name, TEXT, false);
        let end = canvas.text(at, row, limit, &status, member.state.color(false), false);
        canvas.hit(row, inner..end, Target::Open(member.session.clone()));
        row += 1;
        if let Some(driver) = &member.driven_by
            && row < bottom - 1
        {
            canvas.text(
                inner,
                row,
                limit,
                &format!("↳ driven by {driver}"),
                QUIET,
                false,
            );
            row += 1;
        }
    }
    canvas.button(
        inner,
        bottom - 1,
        limit,
        "[Enter] Open master chat",
        Target::Key(Key::Enter),
    );
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Choice {
    pub session: String,
    pub title: String,
    pub directory: String,
    pub updated: u64,
    pub project: Option<String>,
    pub dots: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Snapshot {
    pub projects: Vec<Project>,
    pub global: Option<Value>,
    pub roots: Vec<Choice>,
    pub recipients: std::collections::BTreeMap<String, Value>,
    pub adopted: bool,
}

fn retain_projects(projects: &mut Vec<Project>, hidden: impl Fn(&str) -> bool) {
    projects.retain_mut(|project| {
        if hidden(&project.master.session) {
            return false;
        }
        project.members.retain(|member| !hidden(&member.session));
        project
            .inbox
            .retain(|item| item.session_id.as_deref().is_none_or(|id| !hidden(id)));
        true
    });
}

impl Snapshot {
    pub(crate) fn exclude_deleted(&mut self, app: &crate::session::App) {
        let hidden = |id: &str| crate::switcher::deleting(app, id);
        retain_projects(&mut self.projects, hidden);
        self.roots.retain(|choice| !hidden(&choice.session));
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Master {
    Session(String),
    Directory(String, Option<String>),
    Created(String),
    Unconfirmed,
}

pub(crate) const OUTCOME_MAX_UTF16: usize = ycoding_schema::coordination::MAX_OUTCOME_LENGTH;

fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'..='\u{000d}'
            | '\u{0020}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

pub(crate) fn parse_outcome(text: &str) -> Result<Option<String>, String> {
    if text.encode_utf16().count() > OUTCOME_MAX_UTF16 {
        return Err(format!(
            "Outcome must be {OUTCOME_MAX_UTF16} UTF-16 code units or fewer"
        ));
    }
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !ycoding_schema::coordination::is_valid_outcome(&ycoding_schema::LosslessString::from(
        trimmed,
    )) {
        return Err(format!(
            "Outcome must be {OUTCOME_MAX_UTF16} UTF-16 code units or fewer"
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

pub(crate) fn create_payload(name: &str, session: &str, outcome: Option<&str>) -> Value {
    let mut payload = json!({
        "name": name,
        "masterSessionID": session,
        "memberSessionIDs": [],
    });
    if let Some(outcome) = outcome.and_then(|value| parse_outcome(value).ok().flatten()) {
        payload["outcome"] = json!(outcome);
    }
    json!({"payload": payload})
}

pub(crate) enum Confirmation {
    Write(Write),
    DeleteSession {
        project: String,
        revision: u64,
        session: String,
        title: String,
        directory: String,
    },
}

#[derive(Debug, PartialEq)]
pub(crate) enum Write {
    Create {
        name: String,
        master: Master,
        outcome: Option<String>,
    },
    Update {
        project: String,
        revision: u64,
        change: Value,
        action: &'static str,
    },
    Attach {
        project: String,
        session: String,
    },
    NewMember {
        project: String,
        directory: String,
        title: Option<String>,
    },
    Detach {
        project: String,
        session: String,
        stop: bool,
    },
    DeleteProject {
        project: String,
    },
    Recipients {
        project: String,
        value: Value,
    },
}

impl Write {
    pub fn action(&self) -> &'static str {
        match self {
            Self::Create { .. } => "create project",
            Self::Update { action, .. } => action,
            Self::Attach { .. } => "add Session",
            Self::NewMember { .. } => "create Session",
            Self::Detach { .. } => "remove Session",
            Self::DeleteProject { .. } => "delete project",
            Self::Recipients { .. } => "save notifications",
        }
    }
}

pub(crate) fn age_label(elapsed: u64) -> String {
    if elapsed < 1_000 {
        "now".into()
    } else {
        age(elapsed)
    }
}

pub(crate) fn updated_label(loaded_at: Option<u64>, clock: u64) -> String {
    loaded_at
        .map(|at| format!("updated {}", age(clock.saturating_sub(at))))
        .unwrap_or_default()
}

pub(crate) fn middle(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width <= 3 {
        return truncate(text, width);
    }
    let parts = text.graphemes(true).collect::<Vec<_>>();
    let left = (width - 3) / 2;
    let right = width - 3 - left;
    let mut head = String::new();
    let mut used = 0;
    for part in &parts {
        if used + part.width() > left {
            break;
        }
        used += part.width();
        head.push_str(part);
    }
    let mut tail = Vec::new();
    let mut used = 0;
    for part in parts.iter().rev() {
        if used + part.width() > right {
            break;
        }
        used += part.width();
        tail.push(*part);
    }
    tail.reverse();
    format!("{head}...{}", tail.concat())
}

pub(crate) fn recent_directories(choices: &[Choice]) -> Vec<String> {
    let mut sorted = choices.iter().collect::<Vec<_>>();
    sorted.sort_by_key(|choice| std::cmp::Reverse(choice.updated));
    let mut seen = Vec::new();
    for choice in sorted {
        if !choice.directory.is_empty() && !seen.contains(&choice.directory) {
            seen.push(choice.directory.clone());
        }
    }
    seen
}

pub(crate) fn picker_rows(
    choices: &[Choice],
    query: &str,
    hide: bool,
    chosen: Option<&str>,
) -> Vec<crate::project_form::Row> {
    use crate::project_form::Row;
    let words = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let matches = choices
        .iter()
        .filter(|choice| !hide || choice.project.is_none())
        .filter(|choice| {
            let haystack = format!("{} {}", choice.title, choice.directory).to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        })
        .collect::<Vec<_>>();
    let mut rows = vec![
        Row::item("find", "Find")
            .edit(query)
            .value(if query.is_empty() {
                "title or directory"
            } else {
                query
            }),
    ];
    for choice in matches.iter().take(50) {
        let row = match &choice.project {
            Some(project) => {
                let mut row =
                    Row::item(choice.session.clone(), choice.title.clone()).disabled(true);
                row.badge = Some(if choice.dots {
                    format!("Dots · in {project}")
                } else {
                    format!("in {project}")
                });
                row.tone = Some(QUIET);
                row
            }
            None => {
                let mark = if chosen == Some(choice.session.as_str()) {
                    "● "
                } else {
                    ""
                };
                let mut row = Row::item(choice.session.clone(), format!("{mark}{}", choice.title));
                if choice.dots {
                    row.badge = Some("Dots".into());
                }
                row
            }
        };
        rows.push(crate::project_form::Row {
            detail: Some(choice.directory.clone()),
            ..row
        });
    }
    if matches.is_empty() {
        rows.push(Row::info("find:none", "No matching Sessions"));
    }
    if matches.len() > 50 {
        rows.push(Row::info(
            "find:more",
            format!("{} more · type to narrow", matches.len() - 50),
        ));
    }
    rows
}

fn list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

pub(crate) fn delegation_summary(project: Option<&Value>, global: Option<&Value>) -> String {
    let Some(global) = global else {
        return "global policy unavailable".into();
    };
    if global["enabled"] != true {
        return "globally disabled".into();
    }
    let Some(project) = project else {
        return format!(
            "inherit global ({})",
            list(&global["categories"]).join(", ")
        );
    };
    let categories = list(&project["categories"]);
    if categories.is_empty() {
        return "custom · delegation disabled".into();
    }
    format!("custom narrowing ({})", categories.join(", "))
}

pub(crate) fn narrowing_error(proposed: &Value, global: &Value) -> Option<String> {
    if global["enabled"] != true {
        return Some("Delegated decisions are disabled by the global policy".into());
    }
    let allowed = list(&global["categories"]);
    if let Some(widened) = list(&proposed["categories"])
        .into_iter()
        .find(|item| !allowed.contains(item))
    {
        return Some(format!(
            "{widened} is not allowed by the global policy ({})",
            allowed.join(", ")
        ));
    }
    for (field, label) in [("actions", "Actions"), ("resources", "Resources")] {
        if global[field].is_array() {
            let bound = list(&global[field]);
            if list(&proposed[field])
                .iter()
                .any(|item| !bound.contains(item))
            {
                return Some(format!(
                    "{label} must stay within the global policy: {}",
                    bound.join(", ")
                ));
            }
        }
    }
    match (global["expiresAt"].as_u64(), proposed["expiresAt"].as_u64()) {
        (Some(limit), Some(value)) if value > limit => {
            Some("Expiry cannot be later than the global policy allows".into())
        }
        _ => None,
    }
}

pub(crate) fn parse_concurrency(text: &str) -> Result<Option<u64>, String> {
    let trimmed = text.trim().to_lowercase();
    if trimmed.is_empty() || trimmed == "none" || trimmed == "no limit" {
        return Ok(None);
    }
    match trimmed.parse::<u64>() {
        Ok(value) if value >= 1 && trimmed.chars().all(|ch| ch.is_ascii_digit()) => Ok(Some(value)),
        _ => Err("Concurrency must be a whole number of at least 1, or no limit".into()),
    }
}

pub(crate) fn parse_list(text: &str, field: &str) -> Result<Option<Vec<String>>, String> {
    let (singular, plural) = if field == "actions" {
        ("action", "actions")
    } else {
        ("resource", "resources")
    };
    let items = text
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if items.is_empty() {
        return Ok(None);
    }
    if items.len() > 32 {
        return Err(format!("At most 32 {plural} are allowed"));
    }
    if items.iter().any(|item| item.encode_utf16().count() > 512) {
        return Err(format!("Each {singular} must be 1 to 512 characters"));
    }
    Ok(Some(items))
}

pub(crate) fn parse_expiry(text: &str, now: u64) -> Result<Option<u64>, String> {
    let trimmed = text.trim().to_lowercase();
    if trimmed.is_empty() || trimmed == "never" || trimmed == "none" {
        return Ok(None);
    }
    let error = || "Expiry must be never or a duration such as 30m, 2h, or 1d".to_owned();
    let unit = match trimmed.chars().last() {
        Some('m') => 60_000,
        Some('h') => 3_600_000,
        Some('d') => 86_400_000,
        _ => return Err(error()),
    };
    let digits = &trimmed[..trimmed.len() - 1];
    if digits.is_empty() || digits.starts_with('0') || !digits.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(error());
    }
    let count = digits.parse::<u64>().map_err(|_| error())?;
    Ok(Some(now + count * unit))
}

pub(crate) fn created_label(millis: u64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = (millis / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{} {day}", MONTHS[(month - 1) as usize])
}

pub(crate) fn refreshes(kind: &str) -> bool {
    matches!(
        kind,
        "session.created"
            | "session.deleted"
            | "session.archived"
            | "session.moved"
            | "session.renamed"
            | "server.connected"
    ) || [
        "session.execution.",
        "session.review.",
        "form.",
        "question.",
        "permission.",
        "guardrail.",
        "coordination.",
    ]
    .iter()
    .any(|prefix| kind.starts_with(prefix))
}

pub(crate) const NOTIFICATION_KINDS: [&str; 5] =
    ["question", "permission", "review", "failure", "completion"];
pub(crate) const DELEGATED_CATEGORIES: [&str; 3] = ["question", "permission", "review"];

pub(crate) async fn read(
    client: &Client,
    operation: &str,
    scope: Scope,
    request: Value,
) -> Result<Value, String> {
    attempt(client, operation, scope, request)
        .await
        .map_err(|(error, _)| error)
}

async fn attempt(
    client: &Client,
    operation: &str,
    scope: Scope,
    request: Value,
) -> Result<Value, (String, bool)> {
    match compio::time::timeout(
        wire::READ_TIMEOUT,
        client.call(operation, scope, wire::encode(request)),
    )
    .await
    {
        Err(_) => Err((format!("{operation} timed out"), false)),
        Ok(Err(ycoding_client::Error::Server { type_name, payload })) => Err((
            wire::decode(payload)
                .ok()
                .and_then(|value| wire::field(&value, "message").map(str::to_owned))
                .unwrap_or(type_name),
            true,
        )),
        Ok(Err(error)) => Err((error.to_string(), false)),
        Ok(Ok(value)) => wire::decode(value).map_err(|error| (error.to_string(), false)),
    }
}

pub(crate) async fn subscribe(client: &Client) -> Option<ycoding_client::Subscription> {
    compio::time::timeout(wire::READ_TIMEOUT, client.subscribe_index())
        .await
        .ok()?
        .ok()
}

pub(crate) async fn load(
    client: &Client,
    recovery: &wire::Recovery,
    full: bool,
) -> Result<Snapshot, String> {
    let request = |operation: &'static str, input| async move {
        recovery.wait().await;
        read(client, operation, Scope::Machine, input).await
    };
    let list = request("coordination.list", json!({})).await?;
    if !full && list["data"].as_array().is_some_and(Vec::is_empty) {
        return Ok(Snapshot::default());
    }
    let global = request("coordination.settings", json!({}))
        .await
        .ok()
        .map(|value| value["data"].clone())
        .filter(|value| value.is_object());
    let mut projects = Vec::new();
    for summary in list["data"].as_array().into_iter().flatten() {
        let Some(id) = wire::field(summary, "id") else {
            continue;
        };
        let detail = request("coordination.get", json!({"params":{"groupID":id}})).await?;
        projects.push(
            Project::parse(&detail["data"])
                .filter(|project| project.id == id)
                .ok_or_else(|| "Invalid Project data".to_owned())?,
        );
    }
    let mut roots = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut query = json!({"parentID":null,"background":"exclude","limit":200});
        if let Some(cursor) = &cursor {
            query["cursor"] = json!(cursor);
        }
        let page = request("session.list", json!({"query":query})).await?;
        for session in page["data"]["data"].as_array().into_iter().flatten() {
            if let Some(choice) = parse_choice(session) {
                roots.push(choice);
            }
        }
        cursor = page["data"]["cursor"]["next"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    for root in &mut roots {
        root.project = projects
            .iter()
            .find(|project| {
                project
                    .roster()
                    .any(|(_, member)| member.session == root.session)
            })
            .map(|project| project.name.clone());
    }
    let mut recipients = std::collections::BTreeMap::new();
    for project in &projects {
        if let Ok(value) = request(
            "coordination.recipients.get",
            json!({"params":{"groupID":project.id}}),
        )
        .await
        {
            recipients.insert(project.id.clone(), value["data"].clone());
        }
    }
    Ok(Snapshot {
        projects,
        global,
        roots,
        recipients,
        adopted: false,
    })
}

fn parse_choice(session: &Value) -> Option<Choice> {
    if !session["time"]["archived"].is_null() || session["origin"] == "dots-unattributed" {
        return None;
    }
    let id = wire::field(session, "id")?;
    Some(Choice {
        session: id.to_owned(),
        title: session["title"].as_str().unwrap_or_default().to_owned(),
        directory: session["location"]["directory"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        updated: session["time"]["updated"].as_u64().unwrap_or(0),
        project: None,
        dots: session["origin"] == "dots-executor",
    })
}

async fn save_recipients(client: &Client, project: &str, value: &Value) -> Result<(), String> {
    read(
        client,
        "coordination.recipients.set",
        Scope::Machine,
        json!({"params":{"groupID":project},"payload":value}),
    )
    .await
    .map(|_| ())
}

fn adopted(value: &Value, old: &Value, master: &str) -> Option<Value> {
    let chosen = value["scope"] != "all"
        || value["categories"]
            .as_array()
            .is_none_or(|kinds| kinds.len() < 4)
        || value["machine"] != true
        || value["master"] != true
        || value.as_object()?.iter().any(|(key, item)| {
            key.starts_with("excluded") && item.as_array().is_some_and(|ids| !ids.is_empty())
        });
    if chosen {
        return None;
    }
    let mut next = value.clone();
    match old["scope"].as_str() {
        Some("coordinators") => next["scope"] = json!("master"),
        Some("selected") => {
            next["scope"] = json!("master");
            next["master"] = json!(
                old["sessionIDs"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == master))
            );
        }
        _ => {}
    }
    if let Some(kinds) = old["categories"].as_array() {
        next["categories"] = json!(
            ["question", "permission", "completion", "failure"]
                .into_iter()
                .filter(|kind| kinds.iter().any(|item| item == kind))
                .collect::<Vec<_>>()
        );
    }
    (next != *value).then_some(next)
}

pub(crate) async fn take_over(client: &Client, old: &Value, snapshot: &mut Snapshot) {
    let mut complete = !snapshot.projects.is_empty();
    for project in &snapshot.projects {
        let Some(value) = snapshot.recipients.get_mut(&project.id) else {
            complete = false;
            continue;
        };
        if let Some(next) = adopted(value, old, &project.master.session) {
            match save_recipients(client, &project.id, &next).await {
                Ok(()) => *value = next,
                Err(_) => complete = false,
            }
        }
    }
    snapshot.adopted = complete;
}

pub(crate) async fn execute(client: &Client, write: &mut Write) -> Result<Option<String>, String> {
    match write {
        Write::Recipients { project, value } => {
            save_recipients(client, project, value).await?;
            Ok(None)
        }
        Write::Create {
            name,
            master,
            outcome,
        } => {
            let outcome = outcome.as_deref().map(parse_outcome).transpose()?.flatten();
            let session = match master {
                Master::Session(id) | Master::Created(id) => id.clone(),
                Master::Unconfirmed => return Err(UNCONFIRMED.into()),
                Master::Directory(directory, title) => {
                    let title = title.clone().unwrap_or_else(|| name.clone());
                    match create_session(client, directory, Some(&title)).await {
                        Ok(id) => {
                            *master = Master::Created(id.clone());
                            id
                        }
                        Err((error, true)) => return Err(error),
                        Err((error, false)) => {
                            *master = Master::Unconfirmed;
                            return Err(error);
                        }
                    }
                }
            };
            if matches!(master, Master::Created(_)) {
                let list = read(client, "coordination.list", Scope::Machine, json!({})).await?;
                if let Some(owner) = list["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|summary| {
                        wire::field(summary, "masterSessionID") == Some(session.as_str())
                    })
                {
                    if wire::field(owner, "name") == Some(name.as_str()) {
                        return Ok(Some(session));
                    }
                    return Err("The Session belongs to another Project".into());
                }
            }
            let created = read(
                client,
                "coordination.create",
                Scope::Machine,
                create_payload(name, &session, outcome.as_deref()),
            )
            .await?;
            Ok(Some(
                wire::field(&created["data"]["master"], "sessionID")
                    .unwrap_or(&session)
                    .to_owned(),
            ))
        }
        Write::Update {
            project,
            revision,
            change,
            ..
        } => {
            let mut payload = change.clone();
            payload["revision"] = json!(revision);
            read(
                client,
                "coordination.update",
                Scope::Machine,
                json!({"params":{"groupID":project},"payload":payload}),
            )
            .await?;
            Ok(None)
        }
        Write::Attach { project, session } => {
            read(
                client,
                "coordination.attach",
                Scope::Machine,
                json!({"params":{"groupID":project},"payload":{"sessionID":session}}),
            )
            .await?;
            Ok(None)
        }
        Write::NewMember {
            project,
            directory,
            title,
        } => {
            let session = create_session(client, directory, title.as_deref())
                .await
                .map_err(|(error, _)| error)?;
            read(
                client,
                "coordination.attach",
                Scope::Machine,
                json!({"params":{"groupID":project},"payload":{"sessionID":session}}),
            )
            .await?;
            Ok(None)
        }
        Write::Detach {
            project,
            session,
            stop,
        } => {
            read(
                client,
                "coordination.detach",
                Scope::Machine,
                if *stop {
                    json!({"params":{"groupID":project,"sessionID":session,"stop":true}})
                } else {
                    json!({"params":{"groupID":project,"sessionID":session}})
                },
            )
            .await?;
            Ok(None)
        }
        Write::DeleteProject { project } => {
            read(
                client,
                "coordination.delete",
                Scope::Machine,
                json!({"params":{"groupID":project}}),
            )
            .await?;
            Ok(None)
        }
    }
}

pub(crate) const UNCONFIRMED: &str = "Session creation outcome unknown. Check Sessions before choosing an existing Session; creation will not be repeated.";

async fn create_session(
    client: &Client,
    directory: &str,
    title: Option<&str>,
) -> Result<String, (String, bool)> {
    let directory = directory.trim().to_owned();
    if !(directory == "~" || directory.starts_with("~/") || directory.starts_with('/')) {
        return Err(("Choose an absolute directory".to_owned(), true));
    }
    let id = crate::session::new_id("ses").map_err(|error| (error.to_string(), true))?;
    let mut payload = json!({"id":id,"location":{"directory":directory}});
    if let Some(title) = title.filter(|title| !title.trim().is_empty()) {
        payload["title"] = json!(title.trim());
    }
    let location = ycoding_client::Location {
        directory,
        workspace_id: None,
    };
    let created = attempt(
        client,
        "session.create",
        Scope::Location(location),
        json!({"payload":payload}),
    )
    .await?;
    Ok(wire::field(&created["data"], "id")
        .unwrap_or(&id)
        .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Key;
    use crate::testing::{compare, encode};

    const MINUTE: u64 = 60_000;
    const NOW: u64 = 1_800_000_000_000;

    struct Fixture {
        id: &'static str,
        title: &'static str,
        directory: &'static str,
        state: &'static str,
        activity: u64,
        updated: u64,
    }

    fn fixtures() -> Vec<Fixture> {
        let row = |id, title, directory, state, activity, updated| Fixture {
            id,
            title,
            directory,
            state,
            activity,
            updated,
        };
        vec![
            row(
                "ses_lead00000001",
                "Lead",
                "/home/dev/Workspace/api",
                "running",
                0,
                4 * MINUTE,
            ),
            row(
                "ses_docsworker001",
                "Docs worker",
                "/home/dev/Workspace/docs",
                "idle",
                90_000,
                90 * MINUTE,
            ),
            row(
                "ses_apiworker0001",
                "Api worker",
                "/home/dev/Workspace/api",
                "running",
                180 * MINUTE,
                180 * MINUTE,
            ),
            row(
                "ses_infraworker01",
                "Infra worker",
                "/home/dev/Workspace/infra",
                "waiting",
                240 * MINUTE,
                240 * MINUTE,
            ),
            row(
                "ses_designrev0001",
                "Design review",
                "/home/dev/Workspace/design",
                "running",
                300 * MINUTE,
                300 * MINUTE,
            ),
            row(
                "ses_scribe0000001",
                "Scribe",
                "/home/dev/Workspace/docs",
                "idle",
                600 * MINUTE,
                600 * MINUTE,
            ),
            row(
                "ses_notesworker01",
                "Notes worker",
                "/home/dev/Workspace/docs",
                "idle",
                700 * MINUTE,
                700 * MINUTE,
            ),
            row(
                "ses_scratch000001",
                "Scratch",
                "/home/dev/tmp",
                "idle",
                2880 * MINUTE,
                2880 * MINUTE,
            ),
            row(
                "ses_planning00001",
                "Planning",
                "/home/dev/Workspace/plan",
                "idle",
                5000 * MINUTE,
                5000 * MINUTE,
            ),
        ]
    }

    fn participant(id: &str) -> Value {
        let item = fixtures().into_iter().find(|item| item.id == id).unwrap();
        let mut value = json!({
            "sessionID":item.id,"title":item.title,"location":{"directory":item.directory},
            "state":item.state,"lastActivity":NOW - item.activity,"pending":[]
        });
        if id == "ses_apiworker0001" {
            value["drivenBy"] = json!({"sessionID":"ses_driver000001","title":"Migration agent"});
        }
        value
    }

    fn project(
        id: &str,
        name: &str,
        active: bool,
        master: &str,
        members: &[&str],
        concurrency: Value,
    ) -> Project {
        Project::parse(&json!({
            "id":id,"name":name,"revision":1,"active":active,"master":participant(master),
            "members":members.iter().map(|id| participant(id)).collect::<Vec<_>>(),
            "settings":{"concurrency":concurrency},"time":{"created":1_700_000_000_000u64,"updated":1_700_000_100_000u64}
        }))
        .unwrap()
    }

    fn ready() -> Vec<Project> {
        vec![
            project(
                "cgrp_docssweep001",
                "Docs sweep",
                false,
                "ses_scribe0000001",
                &["ses_notesworker01"],
                Value::Null,
            ),
            project(
                "cgrp_release0001",
                "Release train",
                true,
                "ses_lead00000001",
                &[
                    "ses_docsworker001",
                    "ses_apiworker0001",
                    "ses_infraworker01",
                    "ses_designrev0001",
                ],
                json!(2),
            ),
            project(
                "cgrp_paused000001",
                "A very long project name that truncates",
                true,
                "ses_scratch000001",
                &[],
                json!(1),
            ),
        ]
    }

    fn snapshot(projects: Vec<Project>) -> Snapshot {
        let roots = fixtures()
            .into_iter()
            .map(|item| Choice {
                session: item.id.into(),
                title: item.title.into(),
                directory: item.directory.into(),
                updated: NOW - item.updated,
                project: projects
                    .iter()
                    .find(|project| {
                        project
                            .roster()
                            .any(|(_, member)| member.session == item.id)
                    })
                    .map(|project| project.name.clone()),
                dots: false,
            })
            .collect();
        let recipients = projects
            .iter()
            .map(|project| {
                (
                    project.id.clone(),
                    json!({"scope":"all","categories":["question","permission","completion","failure"],"machine":true,"master":true,"excluded":[]}),
                )
            })
            .collect();
        Snapshot {
            projects,
            global: Some(json!({"enabled":true,"categories":["permission","review"]})),
            roots,
            recipients,
            adopted: false,
        }
    }

    fn keys(script: &str) -> Vec<Key> {
        script
            .split(' ')
            .filter(|part| !part.is_empty())
            .flat_map(|part| match part {
                "up" => vec![Key::Up],
                "down" => vec![Key::Down],
                "left" => vec![Key::Left],
                "right" => vec![Key::Right],
                "home" => vec![Key::Home],
                "end" => vec![Key::End],
                "enter" => vec![Key::Enter],
                "escape" => vec![Key::Escape],
                "tab" => vec![Key::Tab],
                "backtab" => vec![Key::BackTab],
                "ctrl+u" => vec![Key::Ctrl('u')],
                text if text.starts_with("type:") => text[5..].chars().map(Key::Char).collect(),
                text => text.chars().map(Key::Char).collect(),
            })
            .collect()
    }

    fn state(result: Option<Result<Vec<Project>, String>>, script: &str) -> Projects {
        let mut state = Projects::new(None, NOW);
        if let Some(result) = result {
            state.apply(result.map(snapshot), NOW);
        }
        for key in keys(script) {
            state.key(&key);
        }
        state
    }

    fn check(cases: Vec<(&str, (usize, usize), Projects)>, tick: usize) {
        let failures = cases
            .into_iter()
            .filter_map(|(name, size, state)| {
                let frame = state.render(size, NOW, "", tick);
                compare(
                    name,
                    &crate::testing::selection_fixture(&format!("{name}.panel")),
                    &encode(&frame, (0, 0, size.0, size.1)),
                )
            })
            .collect::<Vec<_>>();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn project_overview_shows_live_counts_without_the_legend() {
        let frame = state(Some(Ok(ready())), "").render((140, 40), NOW, "", 0);
        let text = frame
            .lines
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Active projects") && text.contains("Waiting on you"),
            "{text}"
        );
        assert!(text.contains("▌") && !text.contains("LEGEND"));
    }

    #[test]
    fn projects_cells_match_the_bun_oracle() {
        check(
            vec![
                (
                    "projects-list-80x24",
                    (80, 24),
                    state(Some(Ok(ready())), ""),
                ),
                (
                    "projects-list-110x30",
                    (110, 30),
                    state(Some(Ok(ready())), ""),
                ),
                (
                    "projects-list-140x40",
                    (140, 40),
                    state(Some(Ok(ready())), ""),
                ),
                (
                    "projects-down-110x30",
                    (110, 30),
                    state(Some(Ok(ready())), "down"),
                ),
                (
                    "projects-down-140x40",
                    (140, 40),
                    state(Some(Ok(ready())), "down down"),
                ),
                (
                    "projects-end-110x30",
                    (110, 30),
                    state(Some(Ok(ready())), "end"),
                ),
                (
                    "projects-end-up-80x24",
                    (80, 24),
                    state(Some(Ok(ready())), "down down down down up"),
                ),
                (
                    "projects-home-80x24",
                    (80, 24),
                    state(Some(Ok(ready())), "end home"),
                ),
                ("projects-loading-110x30", (110, 30), state(None, "")),
                (
                    "projects-error-110x30",
                    (110, 30),
                    state(Some(Err("Projects backend offline".into())), ""),
                ),
                (
                    "projects-empty-140x40",
                    (140, 40),
                    state(Some(Ok(Vec::new())), ""),
                ),
            ],
            0,
        );
    }

    #[test]
    fn project_actions_match_the_bun_oracle() {
        let ready = |script| state(Some(Ok(ready())), script);
        check(
            vec![
                ("projects-new-110x30", (110, 30), ready("n")),
                ("projects-new-80x24", (80, 24), ready("n")),
                (
                    "projects-new-named-110x30",
                    (110, 30),
                    ready("n type:Alpha enter"),
                ),
                (
                    "projects-new-directory-110x30",
                    (110, 30),
                    ready("n type:Alpha enter right"),
                ),
                (
                    "projects-new-chosen-110x30",
                    (110, 30),
                    ready("n type:Alpha enter down down enter"),
                ),
                (
                    "projects-new-find-110x30",
                    (110, 30),
                    ready("n type:Alpha enter down enter type:docs enter"),
                ),
                (
                    "projects-new-required-110x30",
                    (110, 30),
                    ready("n enter c"),
                ),
                (
                    "projects-new-master-110x30",
                    (110, 30),
                    ready("n type:Alpha enter c"),
                ),
                ("projects-open-new-110x30", (110, 30), ready("end enter")),
                ("projects-settings-110x30", (110, 30), ready("s")),
                ("projects-settings-80x24", (80, 24), ready("s")),
                ("projects-settings-edit-110x30", (110, 30), ready("s enter")),
                (
                    "projects-settings-down-110x30",
                    (110, 30),
                    ready("s down down down"),
                ),
                (
                    "projects-settings-members-110x30",
                    (110, 30),
                    ready("s tab"),
                ),
                (
                    "projects-settings-delegation-110x30",
                    (110, 30),
                    ready("down s tab tab"),
                ),
                (
                    "projects-settings-notifications-110x30",
                    (110, 30),
                    ready("s backtab"),
                ),
                (
                    "projects-settings-required-110x30",
                    (110, 30),
                    ready("s enter ctrl+u enter"),
                ),
                ("projects-members-110x30", (110, 30), ready("m")),
                ("projects-members-140x40", (140, 40), ready("m")),
                (
                    "projects-members-down-110x30",
                    (110, 30),
                    ready("down m down down"),
                ),
                ("projects-members-add-110x30", (110, 30), ready("a")),
                ("projects-members-new-110x30", (110, 30), ready("m n")),
            ],
            0,
        );
    }

    #[test]
    fn project_confirmations_keep_their_route_and_center_the_actions() {
        for (size, input) in [
            ((110, 30), "down m down x"),
            ((110, 30), "D"),
            ((80, 24), "D"),
            ((110, 30), "D up"),
            ((140, 40), "D left"),
            ((110, 30), "down m down D"),
        ] {
            let projects = state(Some(Ok(ready())), input);
            let (confirm, _) = projects.confirm.as_ref().unwrap();
            let frame = projects.render(size, NOW, "", 0);
            if input == "down m down x" {
                for message in [
                    "The Session keeps its history.",
                    "Removal does not wake it.",
                ] {
                    assert!(frame.lines.iter().any(|line| line.text.contains(message)));
                }
            }
            let heading = frame
                .lines
                .iter()
                .find(|line| line.text.contains(&confirm.title))
                .expect("confirmation title is visible");
            let cells = crate::terminal::cells(heading, size.0);
            let panel: Vec<_> = cells
                .iter()
                .enumerate()
                .filter(|(_, cell)| cell.0.background_color == Some(crate::dialog::PANEL))
                .map(|(column, _)| column)
                .collect();
            let edges = (panel[0], size.0 - panel[panel.len() - 1] - 1);
            assert!(edges.0 > 0 && edges.1 > 0 && edges.0.abs_diff(edges.1) <= 1);
            assert!(frame.lines.iter().any(|line| line.text.contains("Cancel")));
            let action = crate::project_form::titlecase(&confirm.label);
            assert!(frame.lines.iter().any(|line| line.text.contains(&action)));
        }
    }

    #[test]
    fn project_home_opens_on_the_current_project_and_keeps_the_master_explicit() {
        let mut projects = Projects::new(Some("ses_apiworker0001".into()), NOW);
        projects.apply(Ok(snapshot(ready())), NOW);
        assert_eq!(projects.project().unwrap().name, "Release train");
        for size in [(80, 24), (140, 40)] {
            let frame = projects.render(size, NOW, "", 0);
            let lines = frame
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                lines.contains("Project home") && lines.contains("Release train"),
                "{lines}"
            );
            assert!(
                lines.contains("Loading brief") && lines.contains("Master conversation"),
                "{lines}"
            );
            assert!(!lines.contains("Migration agent"));
        }
        assert!(matches!(projects.key(&Key::Enter), Outcome::Open(id) if id == "ses_lead00000001"));
        assert!(matches!(projects.key(&Key::Escape), Outcome::None));
        assert_eq!(projects.view, crate::project_views::View::List);
        assert_eq!(projects.cursor_index(), 1);
        assert!(matches!(projects.key(&Key::Escape), Outcome::Back));
    }

    #[test]
    fn project_home_inbox_names_the_reported_request_without_answering_it() {
        let project = Project::parse(&json!({
            "id":"cgrp_release0001", "name":"Release", "active":true, "revision":5,
            "master":participant("ses_lead00000001"),
            "members":[{"sessionID":"ses_infraworker01", "title":"Infra worker", "state":"waiting",
                "pending":[{"kind":"question", "requestID":"req_1", "summary":"Which target?", "fingerprint":"private-marker"}]}]
        })).unwrap();
        let mut projects = Projects::new(Some("ses_lead00000001".into()), NOW);
        projects.apply(Ok(snapshot(vec![project])), NOW);
        let frame = projects.render((80, 24), NOW, "", 0);
        let lines = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            lines.contains("Inbox")
                && lines.contains("Which target?")
                && lines.contains("Infra worker"),
            "{lines}"
        );
        assert!(!lines.contains("private-marker"));
        assert!(matches!(projects.key(&Key::Down), Outcome::None));
        assert!(
            matches!(projects.key(&Key::Enter), Outcome::Open(id) if id == "ses_infraworker01")
        );
    }

    #[test]
    fn projects_keys_open_the_master_and_return() {
        let mut projects = state(Some(Ok(ready())), "down");
        assert!(matches!(projects.key(&Key::Enter), Outcome::Open(id) if id == "ses_lead00000001"));
        assert!(matches!(projects.key(&Key::Escape), Outcome::Back));
        assert!(matches!(projects.key(&Key::Char('r')), Outcome::Refresh));
        projects.key(&Key::End);
        assert!(matches!(projects.key(&Key::Enter), Outcome::None));
        assert_eq!(projects.view, crate::project_views::View::New);
    }

    fn written(projects: &mut Projects, script: &str) -> Option<Write> {
        let mut last = None;
        for key in keys(script) {
            if let Outcome::Write(write) = projects.key(&key) {
                last = Some(write);
            }
        }
        last
    }

    #[test]
    fn a_removal_refused_for_running_work_offers_stop_and_remove() {
        let mut projects = Projects::default();
        let write = Write::Detach {
            project: "cgrp_release0001".into(),
            session: "ses_docsworker001".into(),
            stop: false,
        };
        let refusal = "Session ses_docsworker001 was not removed from the Project because work is running now. Use Stop and remove, or interrupt and cancel it first: job shl_1 (make) is running in Session ses_docsworker001.";
        projects.settle(&write, Err(refusal.into()));
        let (confirm, offered) = projects.confirm.as_ref().unwrap();
        assert_eq!(confirm.label, "Stop and remove");
        assert_eq!(confirm.message, refusal);
        assert!(!confirm.confirm);
        assert!(matches!(
            offered,
            Confirmation::Write(Write::Detach { stop: true, .. })
        ));
        projects.confirm = None;
        projects.settle(&write, Err("Project not found".into()));
        assert!(projects.confirm.is_none());
    }

    #[test]
    fn project_deletion_confirms_before_writing_and_reports_failures() {
        let mut projects = state(Some(Ok(ready())), "");
        assert!(written(&mut projects, "D up enter").is_none());
        assert!(projects.confirm.is_none());
        let write = written(&mut projects, "D enter").unwrap();
        assert!(
            matches!(&write, Write::DeleteProject { project } if project == "cgrp_docssweep001")
        );
        assert!(projects.busy.is_some());
        assert!(written(&mut projects, "D enter").is_none());
        assert_eq!(
            projects.settle(&write, Err("Project not found".into())),
            None
        );
        assert_eq!(
            projects.failure.as_deref(),
            Some("Failed to delete project: Project not found")
        );
        assert!(projects.busy.is_none());
    }

    #[test]
    fn new_project_creates_with_the_chosen_master_and_opens_it() {
        let mut projects = state(Some(Ok(ready())), "");
        let write = written(
            &mut projects,
            "n type:Alpha enter down enter type:plan enter down enter c",
        )
        .unwrap();
        assert!(
            matches!(&write, Write::Create { name, master: Master::Session(id), outcome: None } if name == "Alpha" && id == "ses_planning00001")
        );
        assert_eq!(
            projects.settle(&write, Ok(Some("ses_planning00001".into()))),
            Some("ses_planning00001".into())
        );
        let mut fresh = state(Some(Ok(ready())), "");
        let write = written(
            &mut fresh,
            "n type:Beta enter right down enter type:/srv/beta enter c",
        )
        .unwrap();
        assert!(
            matches!(&write, Write::Create { master: Master::Directory(directory, None), .. } if directory == "/srv/beta")
        );
        let mut taken = state(Some(Ok(ready())), "");
        assert!(written(&mut taken, "n type:Gamma enter c").is_none());
        assert_eq!(taken.failure.as_deref(), Some("Choose a master Session"));
    }

    #[test]
    fn a_long_session_list_keeps_outcome_and_create_beside_every_choice() {
        let mut projects = state(Some(Ok(ready())), "n enter");
        projects.choices = (0..30)
            .map(|index| Choice {
                session: format!("ses_choice{index:02}"),
                title: format!("Choice {index:02}"),
                directory: "/srv/app".into(),
                updated: 100 - index,
                project: None,
                dots: false,
            })
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..40 {
            let keys = projects
                .rows()
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>();
            assert!(keys.len() <= 14, "{keys:?}");
            for expected in ["outcome", "create"] {
                assert!(
                    keys.iter().any(|key| key == expected),
                    "{expected}: {keys:?}"
                );
            }
            seen.extend(keys.into_iter().filter(|key| key.starts_with("ses_choice")));
            projects.key(&Key::Down);
        }
        assert_eq!(seen.len(), 30, "{seen:?}");
    }

    #[test]
    fn project_settings_send_revisioned_updates() {
        let mut projects = state(Some(Ok(ready())), "");
        let write = written(&mut projects, "s enter ctrl+u type:Docs enter").unwrap();
        assert!(
            matches!(&write, Write::Update { project, revision: 1, change, action: "rename project" }
            if project == "cgrp_docssweep001" && change == &json!({"name":"Docs"}))
        );
        projects.settle(&write, Ok(None));
        assert!(written(&mut projects, "down down enter ctrl+u type:0 enter").is_none());
        assert_eq!(
            projects.failure.as_deref(),
            Some("Concurrency must be a whole number of at least 1, or no limit")
        );
        let write = written(&mut projects, "enter ctrl+u type:3 enter").unwrap();
        assert!(
            matches!(&write, Write::Update { change, .. } if change == &json!({"settings":{"concurrency":3}}))
        );
        let mut release = state(Some(Ok(ready())), "");
        let write = written(&mut release, "down s down right").unwrap();
        assert!(
            matches!(&write, Write::Update { change, action: "change master", .. } if change == &json!({
                "masterSessionID":"ses_docsworker001",
                "memberSessionIDs":["ses_lead00000001","ses_apiworker0001","ses_infraworker01","ses_designrev0001"]
            }))
        );
        let mut delegated = state(Some(Ok(ready())), "");
        let write = written(&mut delegated, "s tab tab enter").unwrap();
        assert!(
            matches!(&write, Write::Update { change, action: "update delegation", .. }
            if change == &json!({"settings":{"concurrency":null,"delegatedDecisions":{"categories":["permission","review"]}}}))
        );
    }

    #[test]
    fn project_members_attach_create_and_detach() {
        let mut projects = state(Some(Ok(ready())), "");
        let write = written(&mut projects, "a down enter").unwrap();
        assert!(
            matches!(&write, Write::Attach { project, session } if project == "cgrp_docssweep001" && session == "ses_planning00001")
        );
        projects.settle(&write, Ok(None));
        assert_eq!(
            projects.pane.as_ref().map(|pane| pane.mode),
            Some(crate::project_members::Mode::Members)
        );
        let write = written(&mut projects, "n type:/srv/notes enter c").unwrap();
        assert!(
            matches!(&write, Write::NewMember { directory, title: None, .. } if directory == "/srv/notes")
        );
        projects.settle(&write, Err("Choose an absolute directory".into()));
        assert_eq!(
            projects
                .pane
                .as_ref()
                .and_then(|pane| pane.failure.as_deref()),
            Some("Failed to create Session: Choose an absolute directory")
        );
        let mut release = state(Some(Ok(ready())), "");
        let write = written(&mut release, "down m down x down enter").unwrap();
        assert!(
            matches!(&write, Write::Detach { project, session, stop: false } if project == "cgrp_release0001" && session == "ses_docsworker001")
        );
        let mut master = state(Some(Ok(ready())), "");
        assert!(written(&mut master, "m x").is_none());
        assert!(master.confirm.is_none());
    }

    #[test]
    fn the_old_terminal_choice_is_taken_over_only_into_a_project_left_at_its_default() {
        let default = json!({"scope":"all","categories":["question","permission","completion","failure"],"machine":true,"master":true,"excludedSubscriptionIDs":[]});
        let old = json!({"scope":"selected","sessionIDs":["ses_other"],"categories":["question","review"]});
        let next = adopted(&default, &old, "ses_master").unwrap();
        assert_eq!(next["scope"], "master");
        assert_eq!(next["master"], false);
        assert_eq!(next["categories"], json!(["question"]));
        assert_eq!(adopted(&next, &json!({"scope":"all"}), "ses_master"), None);
    }

    #[test]
    fn projects_refresh_on_live_events_and_tick_every_five_seconds() {
        for kind in [
            "session.created",
            "session.renamed",
            "session.execution.started",
            "session.execution.succeeded",
            "session.execution.failed",
            "session.execution.interrupted",
            "coordination.updated",
            "permission.asked",
            "question.asked",
            "question.replied",
            "server.connected",
        ] {
            assert!(refreshes(kind), "{kind}");
        }
        for kind in [
            "session.usage.updated",
            "vcs.branch.updated",
            "message.updated",
        ] {
            assert!(!refreshes(kind), "{kind}");
        }
        let projects = Projects::new(None, NOW);
        assert_eq!(projects.at(NOW + 4_999), NOW);
        assert_eq!(projects.at(NOW + 12_000), NOW + 10_000);
        let mut loaded = state(Some(Ok(ready())), "m");
        loaded.loaded_at = Some(NOW);
        let frame = loaded.render((110, 30), NOW + 12_000, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("updated 10s ago"))
        );
    }

    fn many() -> Vec<Project> {
        (1..=12)
            .map(|index| {
                project(
                    &format!("cgrp_many{index:08}"),
                    &format!("Project {index:02}"),
                    index % 2 == 1,
                    "ses_planning00001",
                    &[],
                    Value::Null,
                )
            })
            .collect()
    }

    fn rendered(projects: Vec<Project>, script: &str, size: (usize, usize)) -> Projects {
        let mut state = Projects::new(None, NOW);
        state.render(size, NOW, "", 0);
        state.apply(Ok(snapshot(projects)), NOW);
        state.render(size, NOW, "", 0);
        for key in keys(script) {
            state.key(&key);
            state.render(size, NOW, "", 0);
        }
        state
    }

    fn click_label(frame: &Frame, text: &str) -> Key {
        frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                let offset = line.text.find(text)?;
                Some(Key::Click {
                    row,
                    col: line.text[..offset].width(),
                })
            })
            .unwrap_or_else(|| panic!("missing {text}: {:?}", crate::testing::grid(frame).rows()))
    }

    #[test]
    fn project_focus_stays_visible_through_scroll_resize_and_return() {
        let size = (80, 24);
        let mut page = rendered(many(), &["down"; 10].join(" "), size);
        for (width, height) in [size, (76, 18), (140, 40), size] {
            let grid = crate::testing::grid(&page.render((width, height), NOW, "", 0));
            let lines = grid.rows();
            let selected = lines
                .iter()
                .position(|row| row.contains("▌   Project 11"))
                .unwrap_or_else(|| panic!("{width}×{height}: {}", lines.join("\n")));
            assert_eq!(lines.iter().filter(|row| row.contains('▌')).count(), 1);
            let edge = &grid[(3, selected as u16)];
            assert_eq!(edge.bg, crate::testing::rgb(crate::chrome::SELECTED));
            assert_eq!(edge.fg, crate::testing::rgb(crate::chrome::ACTIVE));
        }
        let frame = page.render(size, NOW, "", 0);
        assert!(matches!(
            page.key(&click_label(&frame, "Project 09")),
            Outcome::None
        ));
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("▌   Project 09"))
        );
        assert!(matches!(page.key(&Key::Char('n')), Outcome::None));
        let frame = page.render((110, 24), NOW, "", 0);
        assert!(frame.lines.iter().any(|r| r.text.contains("▸ Project 09")));
        page.key(&Key::Escape);
        page.key(&Key::Escape);
        page.key(&Key::End);
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("▌   [n] + New project"))
        );
        assert!(matches!(
            page.key(&Key::Click { row: 13, col: 74 }),
            Outcome::None
        ));
        assert!(
            page.render(size, NOW, "", 0)
                .lines
                .iter()
                .any(|r| r.text.contains("▌   [n]"))
        );
        page.key(&Key::Click { row: 5, col: 74 });
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("▌   Project 04"))
        );
        let grid = crate::testing::grid(&frame);
        assert_eq!(grid[(74, 5)].symbol(), "█");
        assert_eq!(grid[(74, 5)].fg, crate::testing::rgb(crate::chrome::LABEL));
        assert_eq!(
            grid[(74, 11)].bg,
            crate::testing::rgb(crate::chrome::BORDER)
        );
        page.key(&Key::PageDown);
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("▌   Project 11"))
        );
        assert_eq!(crate::testing::grid(&frame)[(74, 11)].symbol(), "█");
        page.key(&Key::PageUp);
        assert!(
            page.render(size, NOW, "", 0)
                .lines
                .iter()
                .any(|r| r.text.contains("▌   Project 04"))
        );
    }

    #[test]
    fn project_clicks_follow_the_displayed_identity_and_leave_gaps_inert() {
        let size = (140, 40);
        let mut page = state(Some(Ok(ready())), "");
        let frame = page.render(size, NOW, "", 0);
        assert!(matches!(
            page.key(&click_label(&frame, "Release train")),
            Outcome::None
        ));
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("▌   Release train"))
        );
        assert!(
            matches!(page.key(&click_label(&frame, "MEMBER Api worker")), Outcome::Open(id) if id == "ses_apiworker0001")
        );
        let frame = page.render(size, NOW, "", 0);
        assert!(
            matches!(page.key(&click_label(&frame, "[Enter] Open master")), Outcome::Open(id) if id == "ses_lead00000001")
        );
        let frame = page.render(size, NOW, "", 0);
        let Key::Click { row, col } = click_label(&frame, "[D] Delete") else {
            unreachable!()
        };
        assert!(matches!(
            page.key(&Key::Click { row, col: col - 1 }),
            Outcome::None
        ));
        assert!(matches!(page.key(&Key::Enter), Outcome::Open(id) if id == "ses_lead00000001"));
        let frame = page.render(size, NOW, "", 0);
        assert!(matches!(
            page.key(&click_label(&frame, "[D] Delete")),
            Outcome::None
        ));
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("Delete Release train?"))
        );
        assert!(matches!(
            page.key(&click_label(&frame, "Cancel")),
            Outcome::None
        ));
        assert!(matches!(page.key(&Key::Enter), Outcome::None));
        assert!(matches!(page.key(&Key::Enter), Outcome::Open(id) if id == "ses_lead00000001"));
        let frame = page.render(size, NOW, "", 0);
        page.key(&click_label(&frame, "[tab] Project home"));
        assert!(
            page.render(size, NOW, "", 0)
                .lines
                .iter()
                .any(|r| r.text.contains("Project home · active · Release train"))
        );
    }

    #[test]
    fn project_pointer_uses_body_coordinates_and_rejects_a_replaced_subject() {
        use crate::{
            composer::Next,
            launch::Selection,
            session::{App, Modal},
        };
        let mut projects = ready();
        let mut duplicate = projects[1].clone();
        duplicate.id = "cgrp_other000001".into();
        duplicate.master.session = "ses_other0000001".into();
        projects[2] = duplicate;
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.modal = Modal::Projects(Box::new(state(Some(Ok(projects.clone())), "")));
        let size = (80, 24);
        let frame = crate::view::frame(&app, size);
        let Key::Click { row, col } = click_label(&frame, "Release train") else {
            unreachable!()
        };
        assert!(matches!(
            app.react(Key::MouseDown { row, col }, size),
            Some(Next::None)
        ));
        projects.swap(1, 2);
        let Modal::Projects(page) = &mut app.modal else {
            unreachable!()
        };
        page.apply(Ok(snapshot(projects)), NOW + 1);
        assert!(matches!(
            app.react(Key::Click { row, col }, size),
            Some(Next::None)
        ));
        assert!(matches!(
            app.react(
                Key::Wheel {
                    up: false,
                    row,
                    col: 0
                },
                size
            ),
            Some(Next::None)
        ));
        assert!(
            crate::view::frame(&app, size)
                .lines
                .iter()
                .any(|r| r.text.contains("▌   Docs sweep"))
        );
        assert!(matches!(
            app.react(
                Key::Wheel {
                    up: false,
                    row,
                    col
                },
                size
            ),
            Some(Next::None)
        ));
        assert!(
            matches!(app.react(Key::Enter,size),Some(Next::Switch(id)) if id=="ses_other0000001")
        );
    }

    #[test]
    fn project_roster_scroll_and_detail_clicks_keep_the_member_target() {
        let size = (76, 17);
        let mut page = state(Some(Ok(ready())), "down");
        let frame = page.render(size, NOW, "", 0);
        page.key(&click_label(&frame, "[m] Members"));
        page.key(&Key::End);
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("▸ Design review") && r.text.contains("[o] Open"))
        );
        page.key(&click_label(&frame, "↳ driven by Migration agent"));
        let frame = page.render(size, NOW, "", 0);
        let row = frame
            .lines
            .iter()
            .position(|r| r.text.contains("▸ Api worker"))
            .unwrap();
        let grid = crate::testing::grid(&frame);
        assert_eq!(
            grid[(6, row as u16)].bg,
            crate::testing::rgb(crate::chrome::SELECTED)
        );
        assert_eq!(
            grid[(6, row as u16 + 1)].bg,
            crate::testing::rgb(crate::chrome::SELECTED)
        );
        assert!(
            matches!(page.key(&click_label(&frame,"[o] Open")),Outcome::Open(id) if id=="ses_apiworker0001")
        );
        page.key(&Key::Home);
        let frame = page.render(size, NOW, "", 0);
        assert!(matches!(
            page.key(&click_label(&frame, "(D) Delete")),
            Outcome::None
        ));
        assert!(matches!(page.key(&Key::Enter),Outcome::Open(id) if id=="ses_lead00000001"));
    }

    #[test]
    fn project_forms_bind_two_line_choices_and_only_the_active_settings_section() {
        let size = (110, 30);
        let mut page = state(Some(Ok(ready())), "n type:Example enter");
        let frame = page.render(size, NOW, "", 0);
        assert!(matches!(
            page.key(&click_label(&frame, "/home/dev/Workspace/api")),
            Outcome::None
        ));
        let frame = page.render(size, NOW, "", 0);
        assert!(
            frame
                .lines
                .iter()
                .any(|r| r.text.contains("Already in Release train; unavailable"))
        );
        assert!(written(&mut page, "c").is_none());
        let mut page = state(Some(Ok(ready())), "a");
        let frame = page.render(size, NOW, "", 0);
        let Key::Click { row, col } = click_label(&frame, "/home/dev/Workspace/plan") else {
            unreachable!()
        };
        assert!(matches!(
            page.key(&Key::Click { row, col: col + 30 }),
            Outcome::None
        ));
        assert!(
            matches!(page.key(&click_label(&frame,"/home/dev/Workspace/plan")),Outcome::Write(Write::Attach {project,session}) if project=="cgrp_docssweep001" && session=="ses_planning00001")
        );
        assert!(matches!(
            page.key(&click_label(&frame, "/home/dev/Workspace/plan")),
            Outcome::None
        ));
        let mut page = state(Some(Ok(ready())), "s");
        let frame = page.render(size, NOW, "", 0);
        assert!(matches!(
            page.key(&click_label(&frame, "Scribe › MASTER")),
            Outcome::None
        ));
        assert!(matches!(page.key(&Key::Enter), Outcome::None));
        let frame = page.render(size, NOW, "", 0);
        page.key(&click_label(&frame, "Notifications"));
        let frame = page.render(size, NOW, "", 0);
        assert!(
            matches!(page.key(&click_label(&frame,"Master")),Outcome::Write(Write::Recipients{value,..}) if value["master"]==false)
        );
    }

    #[test]
    fn project_settings_track_reveals_help_and_keeps_the_focused_field_visible() {
        let mut page = state(Some(Ok(ready())), "s");
        let size = (80, 24);
        let frame = page.render(size, NOW, "", 0);
        assert_eq!(crate::testing::grid(&frame)[(74, 11)].symbol(), " ");
        assert!(matches!(
            page.key(&Key::Click { row: 11, col: 74 }),
            Outcome::None
        ));
        let grid = crate::testing::grid(&page.render(size, NOW, "", 0));
        assert_eq!(grid[(74, 4)].symbol(), " ");
        assert_eq!(grid[(74, 11)].symbol(), "█");
        assert!(grid.rows()[11].contains("Edits save on Enter"));
        assert!(
            grid.rows()
                .iter()
                .any(|line| line.contains("▸ Concurrent members"))
        );
        assert!(matches!(
            page.key(&Key::Click { row: 4, col: 74 }),
            Outcome::None
        ));
        let frame = page.render(size, NOW, "", 0);
        assert!(frame.lines[4].text.contains("▸ Name"));
        let mut page = state(Some(Ok(ready())), "n type:Draft");
        let frame = page.render((110, 30), NOW, "", 0);
        assert!(matches!(
            page.key(&click_label(&frame, "[esc] Cancel")),
            Outcome::None
        ));
        assert!(
            page.render(size, NOW, "", 0)
                .lines
                .iter()
                .any(|r| r.text.contains("▸ NEW PROJECT"))
        );
        assert!(matches!(page.key(&Key::Escape), Outcome::None));
        assert!(
            page.render(size, NOW, "", 0)
                .lines
                .iter()
                .any(|r| r.text.contains("▌   Docs sweep"))
        );
    }

    #[test]
    fn project_roster_keeps_the_selected_session_when_an_earlier_member_disappears() {
        let mut page = state(Some(Ok(ready())), "down m down down");
        let size = (110, 30);
        let frame = page.render(size, NOW, "", 0);
        assert!(frame.lines.iter().any(|r| r.text.contains("▸ Api worker")));
        page.exclude_deleted(|id| id == "ses_docsworker001");
        assert!(matches!(
            page.key(&click_label(&frame, "[o] Open")),
            Outcome::None
        ));
        let frame = page.render(size, NOW, "", 0);
        assert!(frame.lines.iter().any(|r| r.text.contains("▸ Api worker")));
        assert!(matches!(page.key(&Key::Enter), Outcome::Open(id) if id == "ses_apiworker0001"));
        page.key(&Key::Char('x'));
        page.exclude_deleted(|id| id == "ses_apiworker0001");
        let frame = page.render(size, NOW, "", 0);
        assert!(frame.lines.iter().any(|r| r.text.contains("▸ Lead")));
        assert!(
            !frame
                .lines
                .iter()
                .any(|r| r.text.contains("Remove Api worker"))
        );
        assert!(matches!(page.key(&Key::Enter), Outcome::Open(id) if id == "ses_lead00000001"));
    }

    #[test]
    fn project_lists_scroll_like_the_bun_oracle() {
        let size = (80, 24);
        check(
            vec![
                (
                    "projects-many-down-80x24",
                    size,
                    rendered(many(), &["down"; 10].join(" "), size),
                ),
                (
                    "projects-many-end-80x24",
                    size,
                    rendered(many(), "end", size),
                ),
                (
                    "projects-many-back-80x24",
                    size,
                    rendered(many(), "end up up up up up up up up", size),
                ),
                (
                    "projects-many-new-110x30",
                    (110, 30),
                    rendered(many(), &format!("{} n", ["down"; 11].join(" ")), (110, 30)),
                ),
            ],
            0,
        );
    }

    #[test]
    fn project_creation_recovers_and_retries_with_the_created_session() {
        let script = "n type:Alpha enter right down enter type:/srv/alpha enter c";
        let mut projects = state(Some(Ok(ready())), "");
        let mut write = written(&mut projects, script).unwrap();
        assert!(
            matches!(&write, Write::Create { master: Master::Directory(directory, None), .. } if directory == "/srv/alpha")
        );
        if let Write::Create { master, .. } = &mut write {
            *master = Master::Created("ses_new00000001".into());
        }
        assert_eq!(
            projects.settle(&write, Err("Coordination unavailable".into())),
            None
        );
        assert!(projects.failure.is_none());
        let mut reopened = state(Some(Ok(ready())), "");
        let mut again = written(&mut reopened, script).unwrap();
        if let Write::Create { master, .. } = &mut again {
            *master = Master::Created("ses_new00000001".into());
        }
        reopened.settle(&again, Err("Coordination unavailable".into()));
        reopened.key(&Key::Escape);
        reopened.key(&Key::Char('n'));
        check(
            vec![
                ("projects-recovery-110x30", (110, 30), projects),
                ("projects-recovery-reopen-110x30", (110, 30), reopened),
            ],
            0,
        );
        let mut retry = state(Some(Ok(ready())), "");
        let mut write = written(&mut retry, script).unwrap();
        if let Write::Create { master, .. } = &mut write {
            *master = Master::Created("ses_new00000001".into());
        }
        retry.settle(&write, Err("Coordination unavailable".into()));
        assert!(written(&mut retry, "left up up up enter").is_none());
        assert_eq!(retry.draft.directory, "/srv/alpha");
        let write = written(&mut retry, "c").unwrap();
        assert!(
            matches!(&write, Write::Create { name, master: Master::Created(id), outcome: None } if name == "Alpha" && id == "ses_new00000001")
        );
        assert_eq!(
            retry.settle(&write, Ok(Some("ses_new00000001".into()))),
            Some("ses_new00000001".into())
        );
        assert!(retry.recovery.is_none());
        let mut unknown = state(Some(Ok(ready())), "");
        let mut write = written(&mut unknown, script).unwrap();
        if let Write::Create { master, .. } = &mut write {
            *master = Master::Unconfirmed;
        }
        unknown.settle(&write, Err("session.create timed out".into()));
        assert_eq!(
            unknown
                .recovery
                .as_ref()
                .map(|recovery| recovery.message.as_str()),
            Some(UNCONFIRMED)
        );
        assert!(written(&mut unknown, "c").is_none());
        let mut plain = state(Some(Ok(ready())), "");
        let write = written(&mut plain, script).unwrap();
        plain.settle(&write, Err("Choose an absolute directory".into()));
        assert!(plain.recovery.is_none());
        assert_eq!(
            plain.failure.as_deref(),
            Some("Failed to create project: Choose an absolute directory")
        );
    }

    #[test]
    fn project_reload_never_redirects_a_member_or_an_edit_to_the_next_project() {
        use crate::project_views::View;
        for route in [
            "m",
            "s enter",
            "s tab",
            "down m down D down",
            "down s enter",
        ] {
            let mut page = state(Some(Ok(ready())), route);
            let mut next = ready();
            next.remove(usize::from(route.starts_with("down")));
            page.apply(Ok(snapshot(next)), NOW + 1);
            assert_eq!(page.view, View::List, "{route}");
            assert!(page.confirm.is_none());
            assert!(page.pane.is_none());
            assert!(matches!(page.key(&Key::Char('D')), Outcome::None));
            assert!(page.confirm.is_none(), "{route}");
        }
    }

    #[test]
    fn project_reload_keeps_the_chosen_member_but_invalidates_old_confirmations() {
        for action in ["x", "D"] {
            let mut page = state(Some(Ok(ready())), &format!("down m down {action} down"));
            assert!(page.confirm.is_some());
            let mut newer = ready();
            newer[1].revision += 1;
            newer[1].members.swap(0, 1);
            page.apply(Ok(snapshot(newer)), NOW + 1);
            assert!(page.confirm.is_none());
            assert!(
                matches!(page.key(&Key::Enter), Outcome::Open(id) if id == "ses_docsworker001")
            );
        }
        let mut page = state(Some(Ok(ready())), "D down");
        let mut next = ready();
        next[0].revision += 1;
        page.apply(Ok(snapshot(next)), NOW + 1);
        assert!(page.confirm.is_none());
        assert!(!matches!(page.key(&Key::Enter), Outcome::Write(_)));
    }

    #[test]
    fn project_creation_row_is_not_a_settings_route_for_the_last_project() {
        let page = state(Some(Ok(ready())), "end s");
        assert_eq!(page.view, crate::project_views::View::List);
        assert!(page.project_ref().is_none());
    }

    #[test]
    fn projects_keep_the_selected_project_across_reloads() {
        let mut projects = state(Some(Ok(ready())), "down");
        let mut reordered = ready();
        reordered.reverse();
        projects.apply(Ok(snapshot(reordered)), 0);
        assert_eq!(projects.cursor_index(), 1);
        assert_eq!(projects.project().unwrap().name, "Release train");
    }

    #[test]
    fn project_session_choices_badge_dots_executor_and_exclude_dots_unattributed() {
        assert!(
            parse_choice(&json!({
                "id": "ses_unattributed",
                "title": "Ordinary title",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": 10},
            }))
            .is_none()
        );
        let free_dots = parse_choice(&json!({
            "id": "ses_dots_free",
            "title": "Dots thread",
            "origin": "dots-executor",
            "location": {"directory": "/srv/repo"},
            "time": {"updated": 20},
        }))
        .unwrap();
        let mut assigned_dots = parse_choice(&json!({
            "id": "ses_dots_assigned",
            "title": "Assigned dots",
            "origin": "dots-executor",
            "location": {"directory": "/srv/repo"},
            "time": {"updated": 15},
        }))
        .unwrap();
        assigned_dots.project = Some("Alpha".into());
        let plain = parse_choice(&json!({
            "id": "ses_plain_titled",
            "title": "Dots · unattributed",
            "location": {"directory": "/srv/repo"},
            "time": {"updated": 12},
        }))
        .unwrap();

        let rows = picker_rows(&[free_dots, assigned_dots, plain], "", false, None);
        let row = |key: &str| rows.iter().find(|row| row.key == key).unwrap();
        assert_eq!(row("ses_dots_free").badge.as_deref(), Some("Dots"));
        assert_eq!(
            row("ses_dots_assigned").badge.as_deref(),
            Some("Dots · in Alpha")
        );
        assert_eq!(row("ses_plain_titled").badge, None);
    }

    #[test]
    fn new_project_outcome_validates_utf16_single_creation_and_restores_on_failure() {
        let mut projects = state(
            Some(Ok(ready())),
            "n type:Alpha enter down enter type:plan enter down enter",
        );
        let rows = projects.rows();
        assert!(
            rows.iter().any(|row| row.key == "outcome"),
            "New project form must expose an optional outcome field"
        );
        projects.form.focus(&rows, "outcome");
        assert!(matches!(projects.key(&Key::Enter), Outcome::None));
        for ch in "Check v3 parity".chars() {
            assert!(matches!(projects.key(&Key::Char(ch)), Outcome::None));
        }
        assert!(matches!(projects.key(&Key::Enter), Outcome::None));
        assert!(projects.busy.is_none());
        assert_eq!(projects.view, crate::project_views::View::New);
        assert_eq!(
            projects
                .rows()
                .iter()
                .find(|row| row.key == "outcome")
                .and_then(|row| row.value.as_deref()),
            Some("Check v3 parity")
        );

        let too_long_utf16 = "🚀".repeat(1001);
        assert_eq!(too_long_utf16.chars().count(), 1001);
        assert_eq!(too_long_utf16.encode_utf16().count(), 2002);
        assert!(matches!(projects.key(&Key::Enter), Outcome::None));
        assert!(matches!(projects.key(&Key::Ctrl('u')), Outcome::None));
        for ch in too_long_utf16.chars() {
            assert!(matches!(projects.key(&Key::Char(ch)), Outcome::None));
        }
        assert!(matches!(projects.key(&Key::Enter), Outcome::None));
        assert!(
            projects
                .failure
                .as_deref()
                .is_some_and(|message| message.contains("2000")),
            "Expected UTF-16 length failure, got {:?}",
            projects.failure
        );
        assert!(written(&mut projects, "c").is_none());
        assert!(projects.busy.is_none());

        let exact_utf16 = "🚀".repeat(1000);
        assert_eq!(exact_utf16.encode_utf16().count(), 2000);
        assert!(matches!(projects.key(&Key::Enter), Outcome::None));
        assert!(matches!(projects.key(&Key::Ctrl('u')), Outcome::None));
        for ch in exact_utf16.chars() {
            assert!(matches!(projects.key(&Key::Char(ch)), Outcome::None));
        }
        assert!(matches!(projects.key(&Key::Enter), Outcome::None));
        assert!(projects.failure.is_none());

        let write = written(&mut projects, "c").unwrap();
        assert!(matches!(
            &write,
            Write::Create {
                name,
                master: Master::Session(id),
                outcome,
            } if name == "Alpha" && id == "ses_planning00001" && outcome.as_deref() == Some(exact_utf16.as_str())
        ));
        assert!(projects.busy.is_some());
        assert!(written(&mut projects, "c").is_none());

        assert_eq!(
            projects.settle(&write, Err("Backend rejected".into())),
            None
        );
        assert!(projects.busy.is_none());
        assert_eq!(projects.view, crate::project_views::View::New);
        assert_eq!(
            projects.failure.as_deref(),
            Some("Failed to create project: Backend rejected")
        );
        assert_eq!(
            projects
                .rows()
                .iter()
                .find(|row| row.key == "outcome")
                .and_then(|row| row.value.as_deref()),
            Some(exact_utf16.as_str())
        );

        let mut fresh = state(
            Some(Ok(ready())),
            "n type:Gamma enter right down enter type:/srv/gamma enter",
        );
        let fresh_rows = fresh.rows();
        fresh.form.focus(&fresh_rows, "outcome");
        assert!(matches!(fresh.key(&Key::Enter), Outcome::None));
        for ch in "   ".chars() {
            assert!(matches!(fresh.key(&Key::Char(ch)), Outcome::None));
        }
        assert!(matches!(fresh.key(&Key::Enter), Outcome::None));
        assert!(fresh.failure.is_none());
        let mut fresh_write = written(&mut fresh, "c").unwrap();
        assert!(matches!(
            &fresh_write,
            Write::Create {
                name,
                master: Master::Directory(directory, None),
                ..
            } if name == "Gamma" && directory == "/srv/gamma"
        ));
        if let Write::Create { master, .. } = &mut fresh_write {
            *master = Master::Created("ses_new00000002".into());
        }
        assert_eq!(
            fresh.settle(&fresh_write, Err("Coordination unavailable".into())),
            None
        );
        assert!(fresh.recovery.is_some());
        let retry = written(&mut fresh, "c").unwrap();
        assert!(matches!(
            &retry,
            Write::Create {
                name,
                master: Master::Created(id),
                outcome: None,
            } if name == "Gamma" && id == "ses_new00000002"
        ));
    }

    #[test]
    fn create_payload_omits_blank_outcome_and_bounds_utf16() {
        assert_eq!(parse_outcome(""), Ok(None));
        assert_eq!(parse_outcome("   \t  "), Ok(None));
        assert_eq!(parse_outcome("  Ship v3  "), Ok(Some("Ship v3".into())));
        let exact_ascii = "a".repeat(OUTCOME_MAX_UTF16);
        assert_eq!(parse_outcome(&exact_ascii), Ok(Some(exact_ascii)));
        assert!(parse_outcome(&"a".repeat(OUTCOME_MAX_UTF16 + 1)).is_err());
        let exact_surrogate = "🚀".repeat(OUTCOME_MAX_UTF16 / 2);
        assert_eq!(exact_surrogate.encode_utf16().count(), OUTCOME_MAX_UTF16);
        assert_eq!(parse_outcome(&exact_surrogate), Ok(Some(exact_surrogate)));
        let over_surrogate = "🚀".repeat(OUTCOME_MAX_UTF16 / 2 + 1);
        assert_eq!(over_surrogate.encode_utf16().count(), OUTCOME_MAX_UTF16 + 2);
        assert!(parse_outcome(&over_surrogate).is_err());

        let omitted = create_payload("Alpha", "ses_1", None);
        assert!(omitted["payload"].get("outcome").is_none());
        let blank = create_payload("Alpha", "ses_1", Some("   "));
        assert!(blank["payload"].get("outcome").is_none());
        let bom_only = create_payload("Alpha", "ses_1", Some(" \u{feff} "));
        assert!(bom_only["payload"].get("outcome").is_none());
        let nel_only = create_payload("Alpha", "ses_1", Some("\u{0085}"));
        assert_eq!(nel_only["payload"]["outcome"], json!("\u{0085}"));
        let present = create_payload("Alpha", "ses_1", Some("  \u{feff}Ship v3 parity\u{feff}  "));
        assert_eq!(present["payload"]["outcome"], json!("Ship v3 parity"));
        assert_eq!(present["payload"]["name"], json!("Alpha"));
        assert_eq!(present["payload"]["masterSessionID"], json!("ses_1"));
        assert_eq!(present["payload"]["memberSessionIDs"], json!([]));

        assert_eq!(parse_outcome("\u{feff}"), Ok(None));
        assert_eq!(parse_outcome(" \u{feff} "), Ok(None));
        assert_eq!(
            parse_outcome(" \u{feff}Ship v3\u{feff} "),
            Ok(Some("Ship v3".into()))
        );
        assert_eq!(parse_outcome("\u{0085}"), Ok(Some("\u{0085}".into())));
        assert_eq!(
            parse_outcome("\u{0085}Ship v3\u{0085}"),
            Ok(Some("\u{0085}Ship v3\u{0085}".into()))
        );
        assert!(parse_outcome(&format!(" {}", "a".repeat(OUTCOME_MAX_UTF16))).is_err());
        assert!(parse_outcome(&" ".repeat(OUTCOME_MAX_UTF16 + 1)).is_err());
    }

    #[test]
    fn project_parse_preserves_valid_outcomes_verbatim_and_rejects_invalid() {
        let with_outcome = |outcome: Option<Value>| {
            let mut value = json!({
                "id": "cgrp_outcome",
                "name": "Outcome read",
                "revision": 2,
                "active": true,
                "master": {"sessionID": "ses_lead", "title": "Lead", "pending": []},
                "members": [],
            });
            if let Some(outcome) = outcome {
                value["outcome"] = outcome;
            }
            value
        };

        assert_eq!(Project::parse(&with_outcome(None)).unwrap().outcome, None);
        assert_eq!(
            Project::parse(&with_outcome(Some(Value::Null)))
                .unwrap()
                .outcome,
            None
        );
        assert_eq!(
            Project::parse(&with_outcome(Some(json!("  Keep spaces  "))))
                .unwrap()
                .outcome
                .as_deref(),
            Some("  Keep spaces  ")
        );
        assert_eq!(
            Project::parse(&with_outcome(Some(json!("\u{0085}"))))
                .unwrap()
                .outcome
                .as_deref(),
            Some("\u{0085}")
        );
        let exact_utf16 = "🚀".repeat(OUTCOME_MAX_UTF16 / 2);
        assert_eq!(
            Project::parse(&with_outcome(Some(json!(exact_utf16))))
                .unwrap()
                .outcome
                .as_deref(),
            Some(exact_utf16.as_str())
        );

        for invalid in [
            json!(""),
            json!("   "),
            json!("\u{feff}"),
            json!(" \u{feff} "),
            json!(format!(" {}", "a".repeat(OUTCOME_MAX_UTF16))),
            json!(format!("{}a", "🚀".repeat(OUTCOME_MAX_UTF16 / 2))),
            json!(123),
        ] {
            assert!(
                Project::parse(&with_outcome(Some(invalid.clone()))).is_none(),
                "expected invalid persisted outcome to be rejected: {invalid:?}"
            );
        }
    }
}
