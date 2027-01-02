use crate::style::{Color, ContentStyle};
use crate::{
    chrome::{BAND, ERROR, INFO, LABEL, SUBDUED, SUCCESS, TEXT, WARNING},
    dialog::style,
    session::{App, antigravity_context_conflicts, context_estimate_prefix},
    terminal::{self, Ink, Line},
    wire::field,
};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(crate) mod side;
pub(crate) use side::{Tab, tab_at};

const BORDER: Color = crate::chrome::BORDER;
const PANEL: Color = crate::dialog::PANEL;
const OVERLAY_ALPHA: u8 = 70;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Session,
    Context,
    Todo,
    Goal,
    Subagents,
    Mcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panel {
    Sessions,
    Evidence,
    Menu,
    Search,
}

#[derive(Default)]
pub(crate) struct Sessions {
    pub search: String,
    pub focused: bool,
    pub selected: usize,
}

pub(crate) struct State {
    pub sessions: Option<Sessions>,
    pub inspector: bool,
    pub changes: Option<bool>,
    pub menu: Option<bool>,
    pub transition: Option<(Panel, u64)>,
    pub expanded: Vec<Section>,
    pub open: bool,
    pub hidden: bool,
    pub wide: bool,
    pub scroll: usize,
    pub tab: Tab,
    pub fold_agents: bool,
    pub fold_shells: bool,
    pub running_visible: std::cell::Cell<bool>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            sessions: None,
            inspector: false,
            changes: None,
            menu: None,
            transition: None,
            expanded: vec![Section::Session, Section::Context, Section::Todo],
            open: false,
            hidden: false,
            wide: false,
            scroll: 0,
            tab: Tab::default(),
            fold_agents: false,
            fold_shells: false,
            running_visible: std::cell::Cell::new(false),
        }
    }
}

impl State {
    pub(crate) fn toggle_section(&mut self, section: Section) {
        if let Some(index) = self.expanded.iter().position(|item| *item == section) {
            self.expanded.remove(index);
        } else {
            self.expanded.push(section);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    Docked,
    Overlay,
}

pub(crate) fn width(total: usize) -> f64 {
    (32.0 + (total as f64 - 120.0) * 18.0 / 40.0).clamp(32.0, 50.0)
}

pub(crate) fn evidence(app: &App) -> bool {
    match app.sheets.view {
        crate::sheet::View::Timeline => app.rail.inspector,
        crate::sheet::View::Focus => visible(app),
        _ => false,
    }
}

pub(crate) fn sessions_width(app: &App, width: usize) -> usize {
    if app.rail.sessions.is_none()
        || app.sheets.view == crate::sheet::View::Board
        || matches!(app.modal, crate::session::Modal::Decision)
    {
        return 0;
    }
    (width / 5).clamp(28, 36).min(width)
}

pub(crate) fn visible(app: &App) -> bool {
    if app.id.is_none() || !app.transcript.info.is_object() {
        return false;
    }
    app.rail.changes.unwrap_or(
        (app.rail.open || app.rail.wide)
            && !app.rail.hidden
            && field(&app.transcript.info, "parentID").is_none(),
    )
}

pub(crate) fn details(app: &App) -> bool {
    visible(app)
        && (app.rail.changes == Some(true) || app.rail.open || app.rail.tab != Tab::Changes)
}

pub(crate) fn placement(app: &App, total: usize) -> Option<Placement> {
    (app.sheets.view == crate::sheet::View::Focus && visible(app)).then_some(if total >= 120 {
        Placement::Docked
    } else {
        Placement::Overlay
    })
}

pub(crate) fn join_left(base: &Line, rail: Line, width: usize, cols: usize) -> Line {
    crate::dialog::replace_row(base, width, 0..cols, &rail, None)
}

pub(crate) fn toggle_panel(app: &mut App) {
    if app.sheets.view == crate::sheet::View::Timeline {
        app.rail.inspector = !app.rail.inspector;
    } else {
        let shown = details(app);
        app.rail.changes = Some(!shown);
        app.rail.scroll = 0;
        if app.rail.wide {
            remember(app, shown);
        }
    }
}

pub(crate) fn toggle(app: &mut App) {
    if app.sheets.view == crate::sheet::View::Timeline && app.dot_thread.is_none() {
        toggle_panel(app);
        return;
    }
    let shown = if app.dot_thread.is_some() {
        app.rail.open && !app.rail.hidden
    } else {
        visible(app)
    };
    app.rail.changes = None;
    app.rail.open = !shown;
    remember(app, shown);
}

fn remember(app: &mut App, shown: bool) {
    app.rail.hidden = shown;
    let sidebar = if shown { "hide" } else { "auto" };
    if app
        .settings
        .update(&["session", "sidebar"], sidebar.into())
        .is_err()
    {
        crate::actions::toast(
            app,
            crate::actions::Variant::Error,
            None,
            "Failed to update CLI config",
            5000,
        );
    }
}

pub(crate) fn columns(placement: Placement, total: usize) -> usize {
    match placement {
        Placement::Docked => total - (total as f64 - width(total) + 0.5).floor() as usize,
        Placement::Overlay => (width(total) as usize).min(total),
    }
}

struct Canvas {
    cells: Vec<(ContentStyle, String)>,
}

impl Canvas {
    fn new(cols: usize) -> Self {
        let mut cells = vec![(style(TEXT, PANEL, false), " ".to_owned()); cols];
        if let Some(first) = cells.first_mut() {
            *first = (style(BORDER, PANEL, false), "│".into());
        }
        Self { cells }
    }

    fn band(cols: usize) -> Self {
        let mut canvas = Self::new(cols);
        for cell in canvas.cells.iter_mut().take(cols.saturating_sub(1)).skip(1) {
            cell.0 = style(TEXT, BAND, false);
        }
        canvas
    }

    fn put(&mut self, mut col: usize, text: &str, fg: Color, bold: bool) {
        for part in text.graphemes(true) {
            let cells = part.width();
            if cells == 0 {
                continue;
            }
            if col + cells > self.cells.len() {
                break;
            }
            let bg = self.cells[col].0.background_color.unwrap_or(PANEL);
            let cell = style(fg, bg, bold);
            self.cells[col] = (cell, part.to_owned());
            for index in 1..cells {
                self.cells[col + index] = (cell, String::new());
            }
            col += cells;
        }
    }

    fn line(self) -> Line {
        let mut spans: Vec<(ContentStyle, String)> = Vec::new();
        for (cell, text) in self.cells {
            match spans.last_mut() {
                Some((last, value)) if *last == cell => value.push_str(&text),
                _ => spans.push((cell, text)),
            }
        }
        let mut line = Line::new(
            spans
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<String>(),
            Ink::Normal,
        );
        line.spans = spans;
        line
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Section(Section),
    Child(String),
    TaskPage { older: bool },
    TaskGroup(bool),
    Task(usize, usize),
    Inspect(crate::operations::Target, bool),
    Finished,
    Run(crate::palette::Command),
    Tab(Tab),
}

pub(crate) struct Rendered {
    pub lines: Vec<Line>,
    pub targets: Vec<(usize, Target)>,
    pub max_scroll: usize,
}

struct Builder {
    cols: usize,
    rail: f64,
    label_pad: usize,
    rows: Vec<Canvas>,
    targets: Vec<(usize, Target)>,
}

impl Builder {
    fn blank(&mut self) {
        self.rows.push(Canvas::new(self.cols));
    }

    fn header(&mut self, section: Section, title: &str, summary: Option<&str>, expanded: bool) {
        self.banner(section, title, summary, expanded, false);
    }

    fn banner(
        &mut self,
        section: Section,
        title: &str,
        summary: Option<&str>,
        expanded: bool,
        attention: bool,
    ) {
        let edge = if attention {
            WARNING
        } else if expanded {
            crate::chrome::ACTIVE
        } else {
            BORDER
        };
        let heading = if attention {
            WARNING
        } else if expanded {
            TEXT
        } else {
            SUBDUED
        };
        let band = || {
            let mut canvas = Canvas::band(self.cols);
            canvas.put(0, "│", edge, false);
            canvas
        };
        let title = truncate_graphemes(title.trim(), 80);
        let title = if title.is_empty() {
            "—".to_owned()
        } else {
            title
        };
        let mut middle = band();
        middle.put(
            3,
            if expanded { "\u{2212}" } else { "+" },
            if attention { WARNING } else { INFO },
            true,
        );
        middle.put(5 + self.label_pad, &title, heading, true);
        let available = self.rail - 1.0 - 6.0 - self.label_pad as f64 - title.width() as f64 - 3.0;
        let summary = fit_summary(summary.unwrap_or_default().trim(), available);
        if !summary.is_empty() {
            let column = self.cols.saturating_sub(4 + summary.width());
            middle.put(
                column,
                &summary,
                if attention { WARNING } else { SUBDUED },
                false,
            );
        }
        let start = self.rows.len();
        self.rows.push(band());
        self.rows.push(middle);
        self.rows.push(band());
        self.targets
            .extend((start..start + 3).map(|row| (row, Target::Section(section))));
    }

    fn text(&mut self, text: &str, fg: Color, bold: bool, width: usize) {
        for line in words(text, width) {
            let mut canvas = Canvas::new(self.cols);
            canvas.put(3, &line, fg, bold);
            self.rows.push(canvas);
        }
    }

    fn row(&mut self, label: &str, value: &str, color: Color) {
        let end = self.cols.saturating_sub(3);
        self.row_between(label, value, color, 3, end);
    }

    fn row_between(&mut self, label: &str, value: &str, color: Color, start: usize, end: usize) {
        let label = truncate_graphemes(label.trim(), 120);
        let label = if label.is_empty() {
            "—".to_owned()
        } else {
            label
        };
        let value = value.trim();
        let value = if value.is_empty() { "—" } else { value };
        let (label_width, value_width) = (label.width(), value.width());
        let span = end.saturating_sub(start);
        let stacked =
            value_width > label_width && (label_width + value_width + 1) as f64 > self.rail - 6.0;
        let mut canvas = Canvas::new(self.cols);
        if stacked {
            canvas.put(start, &middle(&label, span), SUBDUED, false);
            self.rows.push(canvas);
            for line in words(value, span) {
                let mut canvas = Canvas::new(self.cols);
                canvas.put(start, &line, color, false);
                self.rows.push(canvas);
            }
            return;
        }
        let room = span.saturating_sub(value_width + 1);
        canvas.put(start, &middle(&label, room), SUBDUED, false);
        canvas.put(end.saturating_sub(value_width), value, color, false);
        self.rows.push(canvas);
    }

    fn subheading(&mut self, text: &str) {
        let mut canvas = Canvas::new(self.cols);
        canvas.put(3, &truncate_graphemes(text, 80), LABEL, false);
        self.rows.push(canvas);
    }
}

pub(crate) struct DotRailInfo<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    pub status: &'a str,
    pub status_color: Color,
    pub thread_id: &'a str,
    pub updated: Option<&'a str>,
    pub pinned: bool,
    pub archived: bool,
    pub turns: usize,
    pub messages: usize,
    pub activities: usize,
    pub active_turn: bool,
    pub requests: &'a [String],
}

pub(crate) fn render_dot(info: &DotRailInfo<'_>, cols: usize, rail: f64, rows: usize) -> Rendered {
    let mut builder = Builder {
        cols,
        rail,
        label_pad: 1,
        rows: Vec::new(),
        targets: Vec::new(),
    };
    builder.blank();
    builder.header(Section::Session, "DOT THREAD", Some(info.kind), true);
    builder.blank();
    builder.text(info.title, TEXT, true, cols.saturating_sub(7));
    builder.blank();
    builder.row("Status", info.status, info.status_color);
    builder.row(
        "Pinned",
        if info.pinned { "yes" } else { "no" },
        if info.pinned { SUCCESS } else { SUBDUED },
    );
    builder.row(
        "Archived",
        if info.archived { "yes" } else { "no" },
        if info.archived { WARNING } else { SUBDUED },
    );
    if let Some(updated) = info.updated {
        builder.row("Updated", updated, TEXT);
    }
    builder.row("Thread", info.thread_id, SUBDUED);
    builder.blank();

    let turn_summary = if info.turns == 1 {
        "1 turn".to_owned()
    } else {
        format!("{} turns", info.turns)
    };
    builder.header(Section::Context, "ACTIVITY", Some(&turn_summary), true);
    builder.blank();
    builder.row("Messages", &info.messages.to_string(), TEXT);
    builder.row("Tools", &info.activities.to_string(), TEXT);
    builder.row(
        "Turn",
        if info.active_turn { "running" } else { "idle" },
        if info.active_turn { INFO } else { SUBDUED },
    );
    builder.blank();

    let req_summary = if info.requests.is_empty() {
        "0 pending".to_owned()
    } else {
        format!("{} pending", info.requests.len())
    };
    builder.banner(
        Section::Todo,
        "REQUESTS",
        Some(&req_summary),
        !info.requests.is_empty(),
        !info.requests.is_empty(),
    );
    if !info.requests.is_empty() {
        builder.blank();
        for heading in info.requests {
            builder.text(heading, WARNING, false, cols.saturating_sub(7));
        }
        builder.blank();
    }

    let mut lines = builder
        .rows
        .into_iter()
        .take(rows)
        .map(Canvas::line)
        .collect::<Vec<_>>();
    while lines.len() < rows {
        lines.push(Canvas::new(cols).line());
    }
    Rendered {
        lines,
        targets: Vec::new(),
        max_scroll: 0,
    }
}

fn shell_outcome(state: &Value, status: &str) -> (String, Color) {
    let result = &state["structured"];
    if result["timeout"] == true {
        return ("timed out".into(), ERROR);
    }
    if result["memoryLimit"] == true {
        return ("memory limit".into(), ERROR);
    }
    if status == "error" {
        return ("error".into(), ERROR);
    }
    if let Some(exit) = result["exit"].as_f64() {
        return (
            format!("exit {exit}"),
            if exit == 0. { SUCCESS } else { ERROR },
        );
    }
    if status != "completed" {
        return (terminal::safe(status), SUBDUED);
    }
    if field(result, "shellID").is_some() {
        return ("background".into(), SUBDUED);
    }
    ("no result recorded".into(), SUBDUED)
}

fn changes(builder: &mut Builder, app: &App) {
    let room = builder.cols.saturating_sub(6);
    if app.changes.is_empty() {
        builder.text("No changes reported", SUBDUED, false, room);
    }
    for change in app.changes.iter().rev().take(5) {
        let Some(path) = field(change, "path") else {
            continue;
        };
        let name = terminal::safe(path);
        if let Some((added, deleted)) = change["additions"]
            .as_u64()
            .zip(change["deletions"].as_u64())
        {
            builder.row(&name, &format!("+{added} −{deleted}"), TEXT);
        } else {
            builder.text(&name, TEXT, true, room);
        }
        for line in crate::sheet::hunk(change) {
            let ink = match line.as_bytes().first() {
                Some(b'+') => SUCCESS,
                Some(b'-') => ERROR,
                _ => SUBDUED,
            };
            let mut row = Canvas::band(builder.cols);
            row.put(2, &terminal::trim_cells(&line, room + 2), ink, false);
            builder.rows.push(row);
        }
    }
    let mut activity = Vec::new();
    let mut checks = Vec::new();
    for part in app
        .transcript
        .messages
        .iter()
        .rev()
        .take(32)
        .flat_map(|message| message["content"].as_array().into_iter().flatten().rev())
        .take(128)
        .filter(|part| part["type"] == "tool")
        .take(12)
    {
        let state = &part["state"];
        let Some(status) = field(state, "status") else {
            continue;
        };
        let name = field(part, "name").unwrap_or("tool");
        let shell = crate::message::display(name) == "shell";
        let (status, ink) = if shell {
            shell_outcome(state, status)
        } else {
            (
                terminal::safe(status),
                match status {
                    "completed" => SUCCESS,
                    "error" => ERROR,
                    _ => SUBDUED,
                },
            )
        };
        if shell
            && let Some(command) = field(&state["input"], "command")
            && command.split_whitespace().any(|word| {
                matches!(
                    word,
                    "test"
                        | "check"
                        | "lint"
                        | "typecheck"
                        | "clippy"
                        | "pytest"
                        | "vitest"
                        | "jest"
                )
            })
        {
            checks.push((terminal::safe(command), status.clone(), ink));
        }
        activity.push((terminal::safe(name), status, ink));
    }
    for (label, items) in [("CHECKS", checks), ("ACTIVITY", activity)] {
        if items.is_empty() {
            continue;
        }
        builder.blank();
        builder.subheading(label);
        for (name, status, ink) in items.into_iter().take(5) {
            builder.row(&name, &status, ink);
        }
    }
    builder.blank();
}

pub(crate) fn sessions(
    app: &App,
    cols: usize,
    rows: usize,
    start: usize,
    spots: &mut Vec<crate::atelier::Hotspot>,
) -> Vec<Line> {
    use crate::atelier::{Hotspot, Intent};
    let Some(state) = &app.rail.sessions else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let mut add = |at: usize, text: &str, ink: Color, selected: bool, intent: Option<Intent>| {
        let mut row = if selected {
            Canvas::band(cols)
        } else {
            Canvas::new(cols)
        };
        row.put(0, " ", BORDER, false);
        row.put(
            1,
            &terminal::trim_cells(text, cols.saturating_sub(3)),
            ink,
            selected || at == 0,
        );
        row.put(cols.saturating_sub(1), "│", BORDER, false);
        if let Some(intent) = intent {
            spots.push(Hotspot {
                row: start + at,
                cols: 0..cols,
                intent,
            });
        }
        lines.push(row.line());
    };
    add(
        0,
        "SESSIONS   ‹",
        INFO,
        false,
        Some(Intent::Panel(Panel::Sessions)),
    );
    let search = if state.search.is_empty() {
        "Find a session…"
    } else {
        &state.search
    };
    add(
        1,
        &format!("{} {search}", if state.focused { "▌" } else { "⌕" }),
        if state.focused { INFO } else { SUBDUED },
        true,
        Some(Intent::Panel(Panel::Search)),
    );
    let options = crate::switcher::sessions(app, &state.search);
    let page = rows.saturating_sub(3);
    let selected = state.selected.min(options.len().saturating_sub(1));
    let offset = (selected + 1).saturating_sub(page);
    let mut category = "";
    let mut at = 2;
    if options.is_empty() {
        add(at, "No sessions found", SUBDUED, false, None);
        at += 1;
    }
    for (index, (item, group)) in options.into_iter().enumerate().skip(offset) {
        if at >= rows {
            break;
        }
        if group != category && rows - at > selected.saturating_sub(index) + 1 {
            category = group;
            add(at, category, SUBDUED, false, None);
            at += 1;
        }
        let id = field(item, "id");
        let current = id == app.id.as_deref();
        let chosen = if state.focused {
            index == selected
        } else {
            current
        };
        let prefix = if chosen {
            "▌"
        } else if current {
            "●"
        } else {
            "·"
        };
        let label = format!("{prefix} {}", terminal::safe(crate::switcher::title(item)));
        add(
            at,
            &label,
            if chosen { INFO } else { TEXT },
            chosen,
            id.map(|id| Intent::Switch(id.to_owned())),
        );
        at += 1;
    }
    while at < rows {
        add(at, "", SUBDUED, false, None);
        at += 1;
    }
    lines
}

fn sections(builder: &mut Builder, app: &App) {
    let cols = builder.cols;
    changes(builder, app);
    let expanded = |section: Section| app.rail.expanded.contains(&section);
    builder.header(
        Section::Session,
        "SESSION",
        None,
        expanded(Section::Session),
    );
    if expanded(Section::Session) {
        builder.blank();
        let title = field(&app.transcript.info, "title").unwrap_or_default();
        builder.text(title, TEXT, true, cols.saturating_sub(7));
        builder.blank();
    }
    goal(
        builder,
        &app.autonomy,
        expanded(Section::Goal),
        app.transcript.zone,
    );
    let reviews = app.decisions.iter().filter(|item| item.is_review()).count();
    if reviews > 0 {
        builder.row_between("Review", &format!("{reviews} waiting"), WARNING, 1, cols);
    }
    if app.settings.builtin_enabled("internal:sidebar-context") {
        context(builder, app, expanded(Section::Context));
    }
    if app.settings.builtin_enabled("internal:sidebar-todo") {
        todo(builder, &app.todos, expanded(Section::Todo));
    }
    if app.settings.builtin_enabled("internal:sidebar-subagents") {
        subagents(builder, app, expanded(Section::Subagents));
    }
    if app.settings.builtin_enabled("internal:sidebar-mcp") {
        mcp(builder, &app.mcp, expanded(Section::Mcp));
    }
    for text in
        crate::view::frontend_slot_lines(app, crate::frontend_extensions::Slot::SidebarContent)
    {
        builder.text(text, TEXT, false, cols.saturating_sub(6));
    }
}

pub(crate) fn render(app: &App, cols: usize, rail: f64, rows: usize) -> Rendered {
    let mut builder = Builder {
        cols,
        rail,
        label_pad: usize::from(rail >= 50.0),
        rows: Vec::new(),
        targets: Vec::new(),
    };
    let roster = matches!(app.rail.tab, Tab::Running | Tab::Activity)
        .then(|| crate::team::Roster::read(app));
    if app.rail.tab == Tab::Changes {
        sections(&mut builder, app);
    } else {
        side::fill(&mut builder, app, app.rail.tab, roster.as_ref());
    }
    let foot = (rows > 3).then_some(roster.as_ref()).flatten();
    let viewport = rows.saturating_sub(2 + usize::from(foot.is_some()));
    let max_scroll = builder.rows.len().saturating_sub(viewport);
    let offset = app.rail.scroll.min(max_scroll);
    let overflow = max_scroll > 0;
    let mut canvases = builder
        .rows
        .into_iter()
        .skip(offset)
        .take(viewport)
        .collect::<Vec<_>>();
    let mut targets = Vec::new();
    for (row, target) in builder.targets {
        let Some(at) = row.checked_sub(offset).filter(|&r| r < viewport) else {
            continue;
        };
        let target = if let Target::Task(index, part) = target {
            let Some(entry) = roster.as_ref().and_then(|r| r.entries.get(index)) else {
                continue;
            };
            if part == 0 || at == 0 {
                let mut paper = crate::projects::Canvas::filled((cols, 2), PANEL);
                entry.paint(app, &mut paper, (1, 0, cols.saturating_sub(1)), false);
                for (row, line) in canvases[at..]
                    .iter_mut()
                    .zip(paper.frame(None).lines.into_iter().skip(part))
                {
                    row.cells = terminal::cells(&line, cols);
                    row.put(0, "│", BORDER, false);
                }
            }
            Target::Inspect(entry.target.clone(), entry.running)
        } else {
            target
        };
        targets.push((at + 2, target));
    }
    if overflow
        && let Some(cell) = canvases
            .first_mut()
            .and_then(|canvas| canvas.cells.last_mut())
    {
        cell.0.foreground_color = Some(BORDER);
        cell.1 = "▀".into();
    }
    let mut lines = canvases.into_iter().map(Canvas::line).collect::<Vec<_>>();
    let mut header = Canvas::band(cols);
    if app.rail.tab == Tab::Running {
        header.put(2, "Team & shells", TEXT, true);
        targets.push((0, Target::Run(crate::palette::Command::Team)));
    } else {
        header.put(2, app.rail.tab.title(), INFO, true);
    }
    if app.rail.tab == Tab::Changes && cols >= 29 {
        header.put(cols - 18, "Diff ›", INFO, true);
    }
    for (col, text, _) in side::header_controls(cols) {
        header.put(col, text, INFO, true);
    }
    lines.insert(0, header.line());
    lines.insert(1, side::tab_row(app.rail.tab, cols).line());
    while lines.len() < rows {
        lines.push(Canvas::new(cols).line());
    }
    if let Some(roster) = foot {
        lines[rows - 1] = side::finished(cols, roster).line();
        targets.push((rows - 1, Target::Finished));
    }
    Rendered {
        lines,
        targets,
        max_scroll,
    }
}

fn subagent_page(app: &App) -> Option<&crate::composer::Page> {
    app.composer
        .page
        .as_ref()
        .filter(|page| app.id.as_ref() == Some(&page.parent))
}

fn has_question(task: &Value) -> bool {
    field(&task["question"], "text").is_some_and(|text| !text.trim().is_empty())
}

pub(crate) fn subagent_clock_visible(app: &App, width: usize) -> bool {
    if !matches!(app.modal, crate::session::Modal::None)
        || placement(app, width).is_none()
        || !app.settings.builtin_enabled("internal:sidebar-subagents")
    {
        return false;
    }
    let Some(page) = subagent_page(app) else {
        return false;
    };
    (app.rail.expanded.contains(&Section::Subagents)
        || page.summary["waiting"].as_u64().map_or_else(
            || page.tasks.iter().any(has_question),
            |waiting| waiting > 0,
        ))
        && page.tasks.iter().any(|task| {
            !has_question(task)
                && matches!(
                    field(task, "state"),
                    Some("starting" | "running" | "cancelling")
                )
        })
}

fn subagents(builder: &mut Builder, app: &App, expanded: bool) {
    let Some(page) = subagent_page(app) else {
        return;
    };
    let count = |key: &str, test: &dyn Fn(&Value) -> bool| {
        page.summary[key]
            .as_u64()
            .unwrap_or_else(|| page.tasks.iter().filter(|task| test(task)).count() as u64)
    };
    let total = count("total", &|_| true);
    if page.tasks.is_empty() && total == 0 {
        return;
    }
    let waiting = count("waiting", &has_question);
    let running = count("running", &|task| task["state"] == "running");
    let mut summary = format!("{running}/{total} running");
    if waiting > 0 {
        summary.push_str(&format!(" · {waiting} waiting"));
    }
    let attention = waiting > 0;
    builder.banner(
        Section::Subagents,
        "SUBAGENTS",
        Some(&summary),
        expanded || attention,
        attention,
    );
    if !(expanded || attention) {
        return;
    }
    builder.blank();
    subagent_tasks(builder, page, total);
    builder.blank();
}

fn subagent_tasks(builder: &mut Builder, page: &crate::composer::Page, total: u64) {
    let pinned = page
        .tasks
        .iter()
        .filter(|task| task["pinnedAt"].is_number())
        .collect::<Vec<_>>();
    if !pinned.is_empty() {
        builder.row("Pinned", &pinned.len().to_string(), TEXT);
    }
    let now = crate::session::epoch_millis();
    let remaining = page
        .tasks
        .iter()
        .filter(|task| !task["pinnedAt"].is_number());
    for task in pinned.iter().copied().chain(remaining) {
        let blocked = has_question(task);
        let description = field(task, "description").unwrap_or_default().trim();
        let label = format!("{} {description}", if blocked { "?" } else { "◦" });
        let label = if label.trim().is_empty() {
            field(task, "sessionID")
                .unwrap_or_default()
                .chars()
                .take(8)
                .collect()
        } else {
            truncate_graphemes(label.trim(), 80)
        };
        let state = field(task, "state").unwrap_or_default();
        let value = match field(&task["question"], "text").map(str::trim) {
            Some(text) if !text.is_empty() => truncate_graphemes(text, 60),
            _ if state == "supervising" => "supervising".into(),
            _ if state == "waiting" => "awaiting input".into(),
            _ => {
                let created = task["time"]["created"].as_u64().unwrap_or(now);
                let end = if matches!(
                    state,
                    "starting" | "running" | "waiting" | "cancelling" | "supervising"
                ) {
                    now
                } else {
                    task["time"]["updated"].as_u64().unwrap_or(now)
                };
                let elapsed = crate::shell::elapsed(
                    &serde_json::json!({"time": {"started": created, "completed": end}}),
                    now,
                );
                if elapsed.is_empty() {
                    "running".into()
                } else {
                    truncate_graphemes(&elapsed, 60)
                }
            }
        };
        if let Some(child) = field(task, "sessionID").filter(|child| !child.is_empty())
            && child != page.parent
            && field(task, "parentID") == Some(&page.parent)
        {
            builder
                .targets
                .push((builder.rows.len(), Target::Child(child.into())));
        }
        builder.row(&label, &value, if blocked { WARNING } else { INFO });
    }
    let more = if page.top {
        (total as usize).saturating_sub(page.tasks.len())
    } else {
        0
    };
    if more > 0 {
        builder
            .targets
            .push((builder.rows.len(), Target::TaskPage { older: true }));
        builder.row(&format!("+{more} more"), "older", TEXT);
    }
    if !page.top {
        builder
            .targets
            .push((builder.rows.len(), Target::TaskPage { older: false }));
        builder.row("newer", "top", TEXT);
    }
}

fn goal(builder: &mut Builder, autonomy: &Value, expanded: bool, zone: Option<i64>) {
    let goal = &autonomy["goal"];
    let request = &autonomy["goalRequest"];
    let progress = field(request, "status")
        .filter(|status| matches!(*status, "accepted" | "generating" | "failed"));
    let active = field(goal, "status") == Some("active");
    if !active && progress.is_none() {
        return;
    }
    builder.header(Section::Goal, "GOAL", progress.or(Some("active")), expanded);
    if !expanded {
        return;
    }
    let width = builder.cols.saturating_sub(6);
    builder.blank();
    if let Some(status) = progress {
        builder.text(
            field(request, "text").unwrap_or_default(),
            TEXT,
            false,
            width,
        );
        builder.row(
            "Request",
            field(request, "failure").unwrap_or(status),
            if status == "failed" { ERROR } else { INFO },
        );
        if matches!(status, "accepted" | "generating") {
            builder.row("Accepted", "pending", SUBDUED);
        }
        builder.blank();
    }
    if !active {
        return;
    }
    builder.text(field(goal, "text").unwrap_or_default(), TEXT, false, width);
    builder.blank();
    builder.row("Status", "active", SUCCESS);
    if let Some(accepted) = goal["accepted"].as_u64() {
        let ms = accepted as i64;
        let offset = zone.unwrap_or_else(|| crate::fork::local_offset(ms));
        builder.row("Accepted", &crate::fork::clock(ms, offset), SUBDUED);
    }
    if let Some(phase) = field(goal, "phase") {
        let value = match field(goal, "wait") {
            Some(wait) => format!("{phase} · {wait}"),
            None => phase.to_owned(),
        };
        let color = match phase {
            "stalled" => ERROR,
            "rework" => WARNING,
            _ => INFO,
        };
        builder.row("Phase", &value, color);
    }
    let open = goal["reworkOpen"].as_array().map_or(&[][..], Vec::as_slice);
    if let Some(rework) = goal["rework"].as_f64().filter(|value| *value != 0.0) {
        let rework = number(rework);
        if open.is_empty() {
            builder.row("Rework", &rework, TEXT);
        } else {
            builder.row(
                "Rework",
                &format!("{rework} · {} open", open.len()),
                WARNING,
            );
        }
    }
    for item in open {
        let line = format!(
            "↻ {}: {}",
            field(item, "unit").unwrap_or_default(),
            field(item, "reason").unwrap_or_default()
        );
        builder.text(&line, SUBDUED, false, width);
    }
    if let Some(stalls) = goal["stalls"].as_f64().filter(|value| *value != 0.0) {
        builder.row("Stalled", &format!("{} stopped", number(stalls)), TEXT);
    }
    if goal["failure"].is_object() {
        let failure = &goal["failure"];
        let count = failure["count"].as_f64().unwrap_or(1.0);
        let suffix = if count > 1.0 {
            format!(" ×{}", number(count))
        } else {
            String::new()
        };
        builder.row(
            "Failure",
            &format!(
                "{} · {}{suffix}",
                field(failure, "class").unwrap_or_default(),
                field(failure, "unit").unwrap_or_default()
            ),
            ERROR,
        );
    }
    builder.blank();
}

/// The diagnostics whose context window belongs to the selected model, if any were reported.
fn context_window(app: &App) -> Option<&Value> {
    let selected = crate::target::model(app);
    app.diagnostics
        .as_ref()
        .filter(|value| value.is_object())
        .filter(|value| {
            selected
                .as_ref()
                .is_none_or(|selected| !antigravity_context_conflicts(value, selected))
        })
}

pub(crate) fn last_reported(app: &App) -> Option<String> {
    let window = context_window(app)?;
    if window["model"]["providerID"] != "antigravity" {
        return None;
    }
    let total = window["context"]["total"].as_f64()?;
    Some(format!("Last reported: {} tokens", grouped(total)))
}

/// The context window's used percent the runtime reported for the selected model, with its
/// estimate prefix; `None` when unreported.
pub(crate) fn context_percent(app: &App) -> Option<(f64, &'static str)> {
    let window = context_window(app)?;
    let percent = window["context"]["percent"].as_f64()?;
    percent
        .is_finite()
        .then(|| (percent, context_estimate_prefix(window)))
}

/// The latest Step's cache hit percent, only when the provider reported cache reads.
pub(crate) fn cache_hit(app: &App) -> Option<f64> {
    app.diagnostics
        .as_ref()
        .and_then(step_cache_ratio)
        .map(|value| (value * 100.0).round())
}

pub(crate) fn step_cache_ratio(diagnostics: &Value) -> Option<f64> {
    let cache = &diagnostics["cache"];
    if cache["readReported"] != true || cache["eligible"].as_f64().is_some_and(|input| input <= 0.0)
    {
        return None;
    }
    cache["hitRatio"]
        .as_f64()
        .filter(|ratio| (0.0..=1.0).contains(ratio))
}

fn context(builder: &mut Builder, app: &App, expanded: bool) {
    let diagnostics = app.diagnostics.as_ref().filter(|value| value.is_object());
    let selected = crate::target::model(app);
    let antigravity =
        diagnostics.is_some_and(|value| value["model"]["providerID"] == "antigravity");
    let window = context_window(app);
    let hit = cache_hit(app);
    let summary = diagnostics.map(|_| {
        let mut parts = Vec::new();
        if let Some((percent, prefix)) = context_percent(app) {
            parts.push(format!(
                "{prefix}{}%{}",
                number(percent),
                if antigravity { " last" } else { "" },
            ));
        }
        if let Some(hit) = hit {
            parts.push(format!("{}% step hit", number(hit)));
        }
        parts.join(" · ")
    });
    builder.header(Section::Context, "CONTEXT", summary.as_deref(), expanded);
    if !expanded {
        return;
    }
    let row_width = (builder.rail.floor() as usize).saturating_sub(6);
    let fit = |text: &str, opposite: usize| {
        truncate_width(text, row_width.saturating_sub(opposite + 1).max(1))
    };
    builder.blank();
    if !app.changes.is_empty() {
        builder.row("CHANGED FILES", &app.changes.len().to_string(), INFO);
        for change in app.changes.iter().rev().take(3) {
            let Some(path) = field(change, "path") else {
                continue;
            };
            let name = terminal::safe(path.rsplit('/').next().unwrap_or(path));
            let counts = change["additions"]
                .as_u64()
                .zip(change["deletions"].as_u64())
                .map(|(plus, minus)| format!("+{plus} −{minus}"))
                .unwrap_or_default();
            builder.row(&fit(&name, counts.width()), &counts, TEXT);
        }
        builder.blank();
    }
    if let Some(value) = diagnostics {
        let model = selected.as_ref().unwrap_or(&value["model"]);
        builder.row(
            "Provider",
            &fit(
                match field(model, "providerID") {
                    Some("grok") => "Grok",
                    other => other.unwrap_or_default(),
                },
                "Provider".len(),
            ),
            TEXT,
        );
        builder.row(
            "Model",
            &fit(
                &match (field(model, "providerID"), field(model, "id")) {
                    (Some("grok"), Some(id)) => ycoding_schema::model::grok_display_name(id),
                    (_, Some(id)) => id.to_owned(),
                    _ => String::new(),
                },
                "Model".len(),
            ),
            TEXT,
        );
        if let Some(variant) = field(model, "variant") {
            builder.row("Variant", &fit(variant, "Variant".len()), TEXT);
        }
        let text = match window.and_then(|value| value["context"]["total"].as_f64()) {
            Some(total) => format!(
                "{}{} / {}",
                context_estimate_prefix(value),
                grouped(total),
                value["context"]["limit"]
                    .as_f64()
                    .filter(|limit| *limit > 0.0)
                    .map_or_else(|| "unknown".to_owned(), grouped)
            ),
            None => "not measured".to_owned(),
        };
        builder.row(
            if antigravity && window.is_some() {
                "Last reported"
            } else {
                "Context"
            },
            &text,
            TEXT,
        );
        if let Some((total, limit)) = window
            .and_then(|value| {
                Some((
                    value["context"]["total"].as_f64()?,
                    value["context"]["limit"].as_f64()?,
                ))
            })
            .filter(|(total, limit)| total.is_finite() && limit.is_finite() && *limit > 0.0)
        {
            let slots = row_width.clamp(8, 32);
            let segments: [(Color, f64); 4] = [
                (
                    INFO,
                    value["tokens"]["input"]
                        .as_f64()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or(0.0),
                ),
                (
                    SUCCESS,
                    step_cache_count(value, "readReported", "cacheRead").unwrap_or(0.0)
                        + step_cache_count(value, "writeReported", "cacheWrite").unwrap_or(0.0),
                ),
                (
                    WARNING,
                    value["tokens"]["output"]
                        .as_f64()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or(0.0),
                ),
                (
                    SUBDUED,
                    value["tokens"]["reasoning"]
                        .as_f64()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .unwrap_or(0.0),
                ),
            ];
            let reported_sum: f64 = segments.iter().map(|(_, v)| *v).sum();
            let mut canvas = Canvas::new(builder.cols);
            let mut col = 3;
            if reported_sum > 0.0 {
                for i in 0..slots {
                    let threshold = (i as f64) * limit / (slots as f64);
                    if threshold >= total.min(reported_sum) {
                        canvas.put(col, "░", LABEL, false);
                    } else {
                        let mut acc = 0.0;
                        let color = segments
                            .iter()
                            .find_map(|(ink, v)| {
                                acc += *v;
                                (acc > threshold).then_some(*ink)
                            })
                            .unwrap_or(LABEL);
                        canvas.put(col, "█", color, false);
                    }
                    col += 1;
                }
            } else {
                let filled = ((total / limit).clamp(0.0, 1.0) * slots as f64).round() as usize;
                for i in 0..slots {
                    let (glyph, ink) = if i < filled {
                        ("█", INFO)
                    } else {
                        ("░", LABEL)
                    };
                    canvas.put(col, glyph, ink, false);
                    col += 1;
                }
            }
            builder.rows.push(canvas);
            let left = (limit - total).max(0.0);
            builder.row(
                &format!("{} used", grouped(total)),
                &format!("{} left", grouped(left)),
                SUCCESS,
            );
        }
        if let Some((bars, compacted)) =
            crate::context_page::turn_bars(&app.transcript.recorded(), row_width)
        {
            builder.blank();
            let scope = if app.transcript.before.is_some() {
                "loaded turns"
            } else {
                "per turn"
            };
            builder.row("Window history", scope, TEXT);
            if !bars.is_empty() {
                builder.row(&bars, "", SUCCESS);
            }
            if let Some((turn, before, after)) = compacted {
                builder.row(&format!("Compacted at turn {turn}"), "", INFO);
                builder.row(&fit(&format!("{before} → {after} tokens"), 0), "", SUBDUED);
            }
        }
    }
    match hit {
        Some(hit) => builder.row("Step cache", &format!("{}%", number(hit)), SUCCESS),
        None => builder.row("Step cache", "not reported", SUBDUED),
    }
    for (label, flag, key) in [
        ("Step cache read", "readReported", "cacheRead"),
        ("Step cache write", "writeReported", "cacheWrite"),
    ] {
        match diagnostics.and_then(|value| step_cache_count(value, flag, key)) {
            Some(count) => builder.row(label, &grouped(count), TEXT),
            None => builder.row(label, "not reported", SUBDUED),
        }
    }
    if let Some(value) = diagnostics
        && let Some((label, trend)) =
            speed(&value["generationSpeed"], &app.transcript.info["model"])
    {
        let limit = row_width.saturating_sub("Speed".len() + 1).max(1);
        let label = truncate_width(&label, limit);
        let text = match trend {
            Some(trend) if row_width >= "Speed".len() + 1 + label.width() + 1 + trend.width() => {
                format!("{label} {trend}")
            }
            _ => label,
        };
        builder.row("Speed", &text, TEXT);
    }
    let Some(usage) = app.usage_summary() else {
        builder.blank();
        return;
    };
    let models = usage["models"].as_array().map_or(&[][..], Vec::as_slice);
    let total = usage["cost"].as_f64();
    let tree = app
        .usage_tree
        .as_ref()
        .and_then(|tree| Some((usage_scope(tree)?, tree)));
    let unpriced = crate::usage::incomplete_cost(usage);
    if total.is_some() || unpriced || !models.is_empty() || tree.is_some() {
        builder.blank();
        builder.subheading(if usage["scope"] == "session" {
            "SESSION ESTIMATED COST"
        } else {
            "ESTIMATED COST"
        });
        for entry in models {
            let (value, ink) = match entry["cost"].as_f64() {
                Some(cost) => (money(cost), TEXT),
                None => (ycoding_client::wording::NOT_PRICED.to_owned(), SUBDUED),
            };
            let label = fit(&spend_label(&entry["model"]), value.width());
            builder.row(&label, &value, ink);
        }
        match total {
            Some(total) if unpriced => builder.row(
                "Total",
                &ycoding_client::wording::recorded(&money(total)),
                TEXT,
            ),
            Some(total) => builder.row("Total", &money(total), TEXT),
            None if unpriced => builder.row("Total", ycoding_client::wording::NOT_PRICED, SUBDUED),
            None => builder.row("Total", ycoding_client::wording::NO_RECORDED_COST, SUBDUED),
        }
        if let Some((scope, tree)) = tree {
            let label = format!("{scope} total");
            let unpriced = crate::usage::incomplete_cost(tree);
            match tree["cost"].as_f64() {
                Some(cost) if unpriced => builder.row(
                    &label,
                    &ycoding_client::wording::recorded(&money(cost)),
                    TEXT,
                ),
                Some(cost) => builder.row(&label, &money(cost), TEXT),
                None if unpriced => {
                    builder.row(&label, ycoding_client::wording::NOT_PRICED, SUBDUED)
                }
                None => builder.row(&label, ycoding_client::wording::NO_RECORDED_COST, SUBDUED),
            }
        }
    }
    builder.blank();
}

pub(crate) fn usage_scope(summary: &Value) -> Option<&'static str> {
    match summary["scope"].as_str() {
        Some("session") => Some("Session"),
        Some("family") => Some("Family"),
        Some("subtree") => Some("Subtree"),
        Some("backend") => Some("Backend"),
        _ => None,
    }
}

pub(crate) fn step_cache_count(diagnostics: &Value, flag: &str, key: &str) -> Option<f64> {
    diagnostics["tokens"][key]
        .as_f64()
        .filter(|count| diagnostics["cache"][flag] == true && count.is_finite() && *count >= 0.0)
}

fn todo(builder: &mut Builder, todos: &[Value], expanded: bool) {
    let open = todos
        .iter()
        .filter(|item| field(item, "status") != Some("completed"))
        .count();
    if open == 0 {
        return;
    }
    let summary = format!("{open}/{} open", todos.len());
    builder.header(Section::Todo, "TODO LIST", Some(&summary), expanded);
    if !expanded {
        return;
    }
    builder.blank();
    for (at, item) in todos.iter().enumerate() {
        if at > 0 {
            builder.blank();
        }
        let (marker, color) = match field(item, "status") {
            Some("completed") => ("ok", SUCCESS),
            Some("in_progress") => ("..", WARNING),
            Some("cancelled") => ("xx", ERROR),
            _ => ("--", SUBDUED),
        };
        let text = if marker == "ok" { SUBDUED } else { color };
        let content = field(item, "content").unwrap_or_default();
        for (index, line) in words(content, builder.cols.saturating_sub(11))
            .into_iter()
            .enumerate()
        {
            let mut canvas = Canvas::new(builder.cols);
            if index == 0 {
                canvas.put(3, marker, color, false);
            }
            canvas.put(8, &line, text, false);
            builder.rows.push(canvas);
        }
    }
    builder.blank();
}

fn mcp(builder: &mut Builder, servers: &[Value], expanded: bool) {
    if servers.is_empty() {
        return;
    }
    let count = |status: &str| {
        servers
            .iter()
            .filter(|server| crate::mcp::status(server) == status)
            .count()
    };
    let failed = count("failed");
    let summary = format!(
        "{}/{} connected{}",
        count("connected"),
        servers.len(),
        if failed > 0 {
            format!(" · {failed} failed")
        } else {
            String::new()
        }
    );
    builder.header(Section::Mcp, "MCP", Some(&summary), expanded);
    if !expanded {
        return;
    }
    builder.blank();
    for server in servers {
        let (label, color) = crate::mcp::presentation(crate::mcp::status(server));
        builder.row(crate::mcp::name(server), label, color);
    }
    builder.blank();
}

fn model_label(model: &Value) -> String {
    let id = field(model, "id").unwrap_or_default();
    match field(model, "variant") {
        Some(variant) => format!("{id}#{variant}"),
        None => id.to_owned(),
    }
}

fn spend_label(model: &Value) -> String {
    let label = match field(model, "providerID") {
        Some("grok") => {
            let name =
                ycoding_schema::model::grok_display_name(field(model, "id").unwrap_or_default());
            match field(model, "variant") {
                Some(variant) => format!("{name} · {variant}"),
                None => name,
            }
        }
        Some(provider) => format!(
            "{}/{}",
            crate::connect::provider_label(provider),
            model_label(model)
        ),
        None => model_label(model),
    };
    match field(model, "profile") {
        Some(profile) => format!("{label} · {profile}"),
        None => label,
    }
}

#[cfg(test)]
#[test]
fn goal_request_has_vertical_padding() {
    for status in ["accepted", "generating", "failed"] {
        let mut builder = Builder {
            cols: 50,
            rail: 50.0,
            label_pad: 0,
            rows: Vec::new(),
            targets: Vec::new(),
        };
        goal(
            &mut builder,
            &serde_json::json!({"goalRequest":{"status":status,"text":"Example goal"}}),
            true,
            Some(0),
        );
        let lines = builder
            .rows
            .into_iter()
            .map(|row| row.line().text)
            .collect::<Vec<_>>();
        let text = lines
            .iter()
            .position(|line| line.contains("Example goal"))
            .unwrap();
        let request = lines
            .iter()
            .position(|line| line.contains("Request"))
            .unwrap();
        assert_eq!(text, 4, "missing top padding: {lines:?}");
        let tail = if matches!(status, "accepted" | "generating") {
            let accepted = lines
                .iter()
                .position(|line| line.contains("Accepted") && line.contains("pending"))
                .unwrap();
            assert_eq!(
                accepted,
                request + 1,
                "missing pending accepted row: {lines:?}"
            );
            accepted
        } else {
            request
        };
        assert_eq!(
            lines.get(tail + 1).map(|line| line.trim()),
            Some("│"),
            "missing bottom padding: {lines:?}"
        );
    }
    let mut builder = Builder {
        cols: 50,
        rail: 50.0,
        label_pad: 0,
        rows: Vec::new(),
        targets: Vec::new(),
    };
    goal(
        &mut builder,
        &serde_json::json!({"goal":{"status":"active","text":"Verify release","accepted":1_700_000_100_000u64}}),
        true,
        Some(0),
    );
    let lines = builder
        .rows
        .into_iter()
        .map(|row| row.line().text)
        .collect::<Vec<_>>();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Accepted") && line.contains("10:15 PM")),
        "missing formatted accepted time: {lines:?}"
    );
}

#[cfg(test)]
#[test]
fn antigravity_spend_label_uses_display_name() {
    assert_eq!(
        spend_label(&serde_json::json!({"providerID":"antigravity","id":"neon","variant":"low"})),
        "Antigravity/neon#low"
    );
}

#[cfg(test)]
#[test]
fn antigravity_context_shows_selected_code_model_and_variant() {
    let mut app = App::new(
        ycoding_client::Location {
            directory: "/synthetic".into(),
            workspace_id: None,
        },
        crate::launch::Selection::Exact("ses_test".into()),
    );
    app.transcript.info = serde_json::json!({"model":{"providerID":"antigravity","id":"gemini-4-neon","variant":"high"}});
    app.preferred_models.insert(
        app.id.clone(),
        serde_json::json!({"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}),
    );
    app.diagnostics = Some(
        serde_json::json!({"model":{"providerID":"antigravity","id":"gemini-4-neon","variant":"high"}}),
    );
    let text = render(&app, 50, 50.0, 50)
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.lines()
            .any(|line| line.contains("Provider") && line.contains("antigravity")),
        "{text}"
    );
    assert!(
        text.lines().any(|line| line.contains("Model")
            && line.contains("gemini-4-neon")
            && !line.contains("#")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.contains("Variant") && line.contains("low")),
        "{text}"
    );
}

#[cfg(test)]
#[test]
fn grok_rail_displays_friendly_model_and_provider_without_prefix() {
    let mut app = App::new(
        ycoding_client::Location {
            directory: "/synthetic".into(),
            workspace_id: None,
        },
        crate::launch::Selection::Exact("ses_grok".into()),
    );
    app.transcript.info =
        serde_json::json!({"model":{"providerID":"grok","id":"grok-4.7","variant":"medium"}});
    app.diagnostics =
        Some(serde_json::json!({"model":{"providerID":"grok","id":"grok-4.7","variant":"medium"}}));
    let text = render(&app, 50, 50.0, 50)
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.lines()
            .any(|line| line.contains("Provider") && line.contains("Grok")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.contains("Model") && line.contains("Grok 4.7")),
        "{text}"
    );
    assert!(!text.contains("grok/grok-4.7"), "{text}");
    assert!(!text.contains("Grok/grok-4.7"), "{text}");
}

#[cfg(test)]
#[test]
fn antigravity_rail_labels_last_reported_context_and_hides_an_incompatible_sample() {
    let mut app = App::new(
        ycoding_client::Location {
            directory: "/synthetic".into(),
            workspace_id: None,
        },
        crate::launch::Selection::Exact("ses_test".into()),
    );
    let model =
        serde_json::json!({"providerID":"antigravity","id":"gemini-4-neon","variant":"high"});
    app.transcript.info = serde_json::json!({"model":model});
    let render_context = |app: &App| {
        render(app, 50, 50.0, 50)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    for used in [42_000, 42_000, 57_000] {
        app.diagnostics = Some(serde_json::json!({
            "model":model,"context":{"total":used,"limit":100_000}
        }));
        let text = render_context(&app);
        assert!(
            text.contains("Last reported") && text.contains(&grouped(used as f64)),
            "{text}"
        );
    }
    app.transcript.info["model"]["id"] = serde_json::json!("another-model");
    let text = render_context(&app);
    assert!(!text.contains("57,000"), "{text}");
}

#[cfg(test)]
#[test]
fn rail_shows_last_step_cache_without_accumulating_session_or_family() {
    let mut app = App::new(
        ycoding_client::Location {
            directory: "/synthetic".into(),
            workspace_id: None,
        },
        crate::launch::Selection::Exact("ses_test".into()),
    );
    app.diagnostics = Some(serde_json::json!({
        "model": {"providerID": "anthropic", "id": "claude-synthetic"},
        "context": {"total": 68_000, "limit": 100_000, "percent": 68},
        "cache": {"hitRatio": 1.0, "readReported": true, "writeReported": true},
        "tokens": {"cacheRead": 40_000, "cacheWrite": 0}
    }));
    let render_text = |app: &App| {
        render(app, 50, 50.0, 50)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let row = |text: &str, label: &str, value: &str| {
        text.lines()
            .any(|line| line.contains(label) && line.trim_end().ends_with(value))
    };
    let text = render_text(&app);
    assert!(text.contains("68% · 100% step hit"), "{text}");
    assert!(row(&text, "Step cache", "100%"), "{text}");
    assert!(row(&text, "Step cache read", "40,000"), "{text}");
    assert!(row(&text, "Step cache write", "0"), "{text}");
    assert!(!text.contains("SESSION CACHE"), "{text}");

    app.usage = Some(serde_json::json!({
        "scope": "family",
        "cost": 12.93,
        "cacheReadReported": true,
        "models": [
            {"model": {"providerID": "anthropic", "id": "claude-synthetic"}, "cost": 12.926},
            {"model": {"providerID": "openai", "id": "helper-synthetic"}, "cost": 0.00004}
        ],
        "tokens": {"input": 600, "output": 10, "reasoning": 0, "cache": {"read": 32_749_750, "write": 645_724}}
    }));
    let text = render_text(&app);
    assert!(!text.contains("FAMILY CACHE"), "{text}");
    assert!(!text.contains("32,749,750"), "{text}");
    assert!(!text.contains("645,724"), "{text}");
    assert!(row(&text, "Step cache", "100%"), "{text}");

    app.usage = Some(serde_json::json!({
        "scope": "session",
        "cost": 1.25,
        "cacheReadReported": false,
        "models": [
            {"model": {"providerID": "anthropic", "id": "claude-synthetic"}, "cost": 1.25},
            {"model": {"providerID": "local", "id": "unpriced-synthetic"}}
        ],
        "tokens": {"input": 10, "output": 1, "reasoning": 0, "cache": {"read": 145_000, "write": 0}}
    }));
    let text = render_text(&app);
    assert!(text.contains("SESSION ESTIMATED COST"), "{text}");
    assert!(!text.contains("SESSION CACHE"), "{text}");
    assert!(row(&text, "unpriced-synthetic", "Not priced"), "{text}");
    assert!(row(&text, "Total", "$1.25 recorded"), "{text}");
    assert!(!text.contains("145,000"), "{text}");
    assert!(row(&text, "Step cache read", "40,000"), "{text}");
    assert!(!text.contains("Family total"), "{text}");

    app.usage = Some(serde_json::json!({
        "scope": "session",
        "cost": 3.0,
        "models": [
            {"model": {"providerID": "openai", "id": "gpt", "profile": "personal"}, "cost": 2.0},
            {"model": {"providerID": "openai", "id": "gpt", "profile": "work"}, "cost": 1.0}
        ],
        "tokens": {"input": 20, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 74}}
    }));
    app.usage_tree = Some(serde_json::json!({
        "scope": "family",
        "cost": 15.0,
        "models": [
            {"model": {"providerID": "openai", "id": "gpt", "profile": "work"}, "cost": 5.0},
            {"model": {"providerID": "openai", "id": "gpt", "profile": "personal"}, "cost": 2.0},
            {"model": {"providerID": "openai", "id": "gpt"}}
        ],
        "tokens": {"input": 50, "output": 0, "reasoning": 0, "cache": {"read": 456_789, "write": 987_654}}
    }));
    let text = render_text(&app);
    assert!(text.contains("SESSION ESTIMATED COST"), "{text}");
    assert!(row(&text, "gpt · personal", "$2.00"), "{text}");
    assert!(row(&text, "gpt · work", "$1.00"), "{text}");
    assert!(row(&text, "Total", "$3.00"), "{text}");
    assert!(row(&text, "Family total", "$15.00 recorded"), "{text}");
    let diagnostics = app.diagnostics.as_mut().unwrap();
    diagnostics["cache"] = serde_json::json!({"readReported": false, "writeReported": true});
    diagnostics["tokens"] = serde_json::json!({"cacheRead": 0, "cacheWrite": 8});
    let text = render_text(&app);
    assert!(row(&text, "Step cache read", "not reported"), "{text}");
    assert!(row(&text, "Step cache", "not reported"), "{text}");
    assert!(row(&text, "Step cache write", "8"), "{text}");
    assert!(
        !text.contains("456,789") && !text.contains("987,654"),
        "{text}"
    );

    app.usage_tree = Some(serde_json::json!({
        "scope": "subtree",
        "cost": 4.0,
        "models": [{"model": {"providerID": "openai", "id": "gpt"}, "cost": 4.0}],
        "tokens": {"input": 20, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}}
    }));
    let text = render_text(&app);
    assert!(row(&text, "Subtree total", "$4.00"), "{text}");
}

pub(crate) fn speed(history: &Value, selected: &Value) -> Option<(String, Option<String>)> {
    if !history.is_object() {
        return None;
    }
    let live = &history["live"];
    if live.is_object() {
        let sample = live["sample"].is_object().then(|| &live["sample"]);
        let last = live["final"].is_object().then(|| &live["final"]);
        let label = match field(live, "phase") {
            Some("reasoning") => sample.map(|value| format!("{} reasoning", rate(value))),
            Some("streaming") => sample.map(rate),
            Some("tool") => sample.or(last).map(|value| format!("{} tool", rate(value))),
            Some("completed") => last.map(rate),
            Some(phase @ ("failed" | "cancelled")) => last
                .or(sample)
                .map(|value| format!("{} · {phase}", rate(value))),
            _ => None,
        };
        if let Some(label) = label {
            return Some((label, None));
        }
    }
    let latest = &history["latest"];
    if !latest.is_object() {
        return None;
    }
    if selected.is_object()
        && (field(&latest["model"], "providerID") != field(selected, "providerID")
            || field(&latest["model"], "id") != field(selected, "id"))
    {
        return None;
    }
    let recent = history["recent"].as_array().map_or(&[][..], Vec::as_slice);
    let trend = (latest["estimated"] != true && recent.len() >= 2).then(|| {
        trend(
            &recent
                .iter()
                .map(|sample| sample["tokensPerSecond"].as_f64().unwrap_or(0.0))
                .collect::<Vec<_>>(),
        )
    });
    Some((rate(latest), trend))
}

fn rate(speed: &Value) -> String {
    let value = speed["tokensPerSecond"].as_f64().unwrap_or(0.0);
    let text = if value >= 1.0 {
        grouped(value.round())
    } else {
        precision(value)
    };
    let prefix = if speed["estimated"] == true {
        "≈ "
    } else {
        ""
    };
    format!("{prefix}{text} tok/s")
}

fn precision(value: f64) -> String {
    if value == 0.0 {
        return "0.0".into();
    }
    let decimals = (1 - value.abs().log10().floor() as i32).max(0) as usize;
    format!("{value:.decimals$}")
}

fn trend(values: &[f64]) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let peak = values.iter().copied().fold(0.0, f64::max);
    values
        .iter()
        .map(|value| {
            if peak <= 0.0 {
                LEVELS[0]
            } else {
                LEVELS[((value / peak) * 7.0).floor().clamp(0.0, 7.0) as usize]
            }
        })
        .collect()
}

fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn grouped(value: f64) -> String {
    let negative = value < 0.0;
    let whole = value.abs().trunc() as u64;
    let fraction = value.abs().fract();
    let digits = whole.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    if fraction > 0.0 {
        let rounded = format!("{:.3}", fraction);
        let trimmed = rounded.trim_end_matches('0');
        if trimmed.len() > 2 {
            text.push_str(&trimmed[1..]);
        }
    }
    if negative { format!("-{text}") } else { text }
}

pub(crate) fn money(value: f64) -> String {
    let cents = (value.abs() * 100.0).round() as u64;
    if value > 0.0 && cents == 0 {
        return "<$0.01".into();
    }
    let sign = if value < 0.0 && cents > 0 { "-" } else { "" };
    format!(
        "{sign}${}.{:02}",
        grouped((cents / 100) as f64),
        cents % 100
    )
}

fn truncate_graphemes(text: &str, limit: usize) -> String {
    let parts = text.graphemes(true).collect::<Vec<_>>();
    if parts.len() <= limit {
        return text.to_owned();
    }
    format!("{}…", parts[..limit - 1].concat())
}

fn middle(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width < 4 {
        return terminal::trim_cells(text, width);
    }
    fn take<'a>(parts: impl Iterator<Item = &'a str>, mut room: usize) -> Vec<&'a str> {
        parts
            .take_while(|part| {
                let fits = part.width() <= room;
                room = room.saturating_sub(part.width());
                fits
            })
            .collect()
    }
    let left = (width - 3) / 2;
    let head = take(text.graphemes(true), left).concat();
    let mut tail = take(text.graphemes(true).rev(), width - 3 - left);
    tail.reverse();
    format!("{head}...{}", tail.concat())
}

fn truncate_width(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    terminal::trim_cells(text, width)
}

fn fit_summary(value: &str, width: f64) -> String {
    if value.is_empty() {
        return String::new();
    }
    let parts = value.split(" · ").collect::<Vec<_>>();
    for count in (1..=parts.len()).rev() {
        let mut items = parts[..count]
            .iter()
            .map(|part| (*part).to_owned())
            .collect::<Vec<_>>();
        if count < parts.len() {
            items.push(format!("+{}", parts.len() - count));
        }
        let summary = items.join(" · ");
        if summary.width() as f64 <= width {
            return summary;
        }
    }
    if parts[0].width() as f64 <= width {
        return parts[0].to_owned();
    }
    let omitted = format!("+{}", parts.len());
    if omitted.width() as f64 <= width {
        omitted
    } else {
        String::new()
    }
}

pub(crate) fn words(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        for word in paragraph.split(' ').filter(|word| !word.is_empty()) {
            if !current.is_empty() && current.width() + 1 + word.width() <= width {
                current.push(' ');
                current.push_str(word);
                continue;
            }
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            let mut rest = word.to_owned();
            while rest.width() > width {
                let mut head = String::new();
                let mut tail = String::new();
                for part in rest.graphemes(true) {
                    if tail.is_empty() && head.width() + part.width() <= width {
                        head.push_str(part);
                    } else {
                        tail.push_str(part);
                    }
                }
                if head.is_empty() {
                    break;
                }
                lines.push(head);
                rest = tail;
            }
            current = rest;
        }
        lines.push(current);
    }
    lines
}

pub(crate) fn join(mut left: Line, right: Line, main: usize) -> Line {
    left.spans = terminal::cells(&left, main);
    left.spans.extend(right.spans);
    left.text = left.spans.iter().map(|(_, text)| text.as_str()).collect();
    left.links.retain_mut(|link| {
        link.cols.end = link.cols.end.min(main);
        link.cols.start < link.cols.end
    });
    left
}

pub(crate) fn cover(base: &Line, width: usize, rail: Line, cols: usize) -> Line {
    crate::dialog::replace_row(
        base,
        width,
        width.saturating_sub(cols)..width,
        &rail,
        Some(OVERLAY_ALPHA),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn signal_disclosures_keep_their_target_and_show_expansion() {
        let mut app = crate::browse::sample();
        for expanded in [true, false] {
            let rail = render(&app, 42, 42.0, 24);
            let edge = if expanded {
                crate::chrome::ACTIVE
            } else {
                BORDER
            };
            for index in 0..3 {
                let row = index + 4;
                assert_eq!(
                    rail.targets[index],
                    (row, Target::Section(Section::Session))
                );
                assert_eq!(
                    terminal::cells(&rail.lines[row], 42)[0].0.foreground_color,
                    Some(edge)
                );
            }
            assert!(rail.lines[5].text.contains(if expanded {
                "− SESSION"
            } else {
                "+ SESSION"
            }));
            app.rail.toggle_section(Section::Session);
        }
    }

    #[test]
    fn subagents_rail_and_footer_count_only_own_tasks() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_lead".into()),
        );
        app.online = true;
        app.transcript.info = json!({"id":"ses_lead","title":"Lead"});
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                "ses_lead".into(),
                true,
                0,
                Ok((
                    json!({"data":[
                        {"sessionID":"ses_scout","parentID":"ses_lead","agent":"worker","description":"Scout","state":"running"},
                        {"sessionID":"ses_audit","parentID":"ses_lead","agent":"worker","description":"Audit","state":"completed"},
                    ],"summary":{"total":2,"active":1,"running":1,"waiting":0}}),
                    Default::default(),
                )),
            ),
        );
        let mut swarm =
            crate::board::RailSwarm::new("proj_swarm".into(), "ses_lead".into(), "ses_lead".into());
        swarm.dirty = false;
        let members = (0..9).map(|index| {
            json!({"sessionID":format!("ses_member_{index}"),"parentSessionID":"ses_lead",
                "title":format!("Member {index}"),"role":"member",
                "state":if index == 0 { "waiting" } else { "running" }})
        });
        let nodes = [
            json!({"sessionID":"ses_lead","title":"Lead","role":"master","state":"running"}),
            json!({"sessionID":"ses_scout","parentSessionID":"ses_lead","title":"Scout","role":"subagent","state":"running"}),
        ]
        .into_iter()
        .chain(members)
        .collect::<Vec<_>>();
        swarm.settle(Ok(json!({"groupID":"proj_swarm","nodes":nodes})));
        app.rail_swarm = Some(swarm);
        app.rail.toggle_section(Section::Subagents);
        let lines = render(&app, 52, 52.0, 60)
            .lines
            .into_iter()
            .map(|line| line.text.trim_end().to_owned())
            .collect::<Vec<_>>();
        let header = lines
            .iter()
            .position(|line| line.contains("SUBAGENTS"))
            .expect("the Subagents section renders");
        assert!(lines[header].ends_with("1/2 running"), "{lines:#?}");
        let body = lines[header + 1..].join("\n");
        assert!(body.contains("Scout") && body.contains("Audit"), "{body}");
        assert!(
            !body.contains("Member") && !body.contains("Swarm") && !body.contains("master"),
            "{body}"
        );
        assert_eq!(app.subagents, 1);
        let frame = crate::view::frame(&app, (160, 40));
        let footer = frame.lines[frame.lines.len() - 5..]
            .iter()
            .map(|line| line.text.clone())
            .collect::<String>();
        assert!(
            footer.contains("1 subagent") && !footer.contains("2 subagents"),
            "{footer}"
        );
        let at = frame.lines[37]
            .text
            .find("1 subagent")
            .expect("footer subagent control");
        let col = terminal::cell_width(&frame.lines[37].text[..at]);
        assert_eq!(
            crate::atelier::at(&app.page_spots.borrow(), 37, col),
            Some(&crate::atelier::Intent::Team(
                crate::team::Filter::Agents,
                None
            ))
        );
    }

    #[test]
    fn docked_join_pads_plain_rows_before_the_sidebar() {
        let hit = crate::terminal::Hit::Change {
            message: "msg_test".into(),
            path: None,
        };
        let left = Line::new("hi", Ink::Normal).action(hit.clone());
        let mut sidebar = Canvas::new(4);
        sidebar.put(1, "abc", TEXT, false);
        let joined = join(left, sidebar.line(), 6);
        let cells = terminal::cells(&joined, 10);
        assert_eq!(cells[0].1, "h");
        assert_eq!(cells[5].1, " ");
        assert_eq!(cells[6].1, "│");
        assert_eq!(cells[7].1, "a");
        assert_eq!(cells[5].0.background_color, cells[0].0.background_color);
        assert_eq!(joined.hit, Some(hit));
        let left = Line::new("abc世界", Ink::Normal);
        let mut sidebar = Canvas::new(4);
        sidebar.put(1, "abc", TEXT, false);
        let joined = join(left, sidebar.line(), 6);
        let cells = terminal::cells(&joined, 10);
        assert_eq!(cells[3].1, "世");
        assert_eq!(cells[4].1, "");
        assert_eq!(cells[5].1, " ");
        assert_eq!(cells[6].1, "│");
    }

    #[test]
    fn overlay_edges_right_drawer_drops_a_link_on_the_erased_half_of_a_wide_character() {
        let mut parent = Line::new("abcde界xyz", Ink::Normal);
        parent.links.push(terminal::LinkSpan {
            cols: 1..9,
            url: "https://example.org/visible".into(),
        });
        parent.selectable = terminal::SelectionArea::Text(1..9);
        let shown = cover(&parent, 10, Canvas::new(4).line(), 4);
        assert_eq!(terminal::cells(&shown, 10)[5].1, " ");
        assert_eq!(shown.link_at(4), parent.link_at(4));
        assert!(shown.link_at(5).is_none());
        assert_eq!(shown.selectable, terminal::SelectionArea::Text(1..5));
    }

    #[test]
    fn overlay_cover_does_not_split_wide_text() {
        let mut left = Line::new("abcde界z", Ink::Normal);
        left.spans = vec![
            (ContentStyle::default(), "abcde界".into()),
            (ContentStyle::default(), "z".into()),
        ];
        let mut sidebar = Canvas::new(4);
        sidebar.put(1, "abc", TEXT, false);
        let joined = cover(&left, 10, sidebar.line(), 4);
        let cells = terminal::cells(&joined, 10);
        assert_eq!(cells[5].1, " ");
        assert_eq!(cells[6].1, "│");
    }

    #[test]
    fn overlay_edges_left_drawer_repairs_the_split_cell_without_moving_the_tail() {
        use crate::{style::Attribute, terminal::Frame, testing};

        let tail = style(WARNING, BAND, true);
        let mut expected = Line::new("│界ก้   zก้🪷R", Ink::Normal);
        expected.spans = vec![
            (style(BORDER, PANEL, false), "│".into()),
            (style(INFO, PANEL, true), "界ก้".into()),
            (style(TEXT, PANEL, false), "  ".into()),
            (
                ContentStyle {
                    background_color: Some(BAND),
                    ..Default::default()
                },
                " ".into(),
            ),
            (tail, "zก้🪷R".into()),
        ];
        let mut lines = vec![expected];
        for (prefix, tone) in [("12345界", ERROR), ("pqrst🪷", SUCCESS)] {
            let mut under = style(tone, BAND, true);
            under.attributes.set(Attribute::Reverse);
            let mut base = Line::new(format!("{prefix}zก้🪷R"), Ink::Normal);
            base.spans = vec![(under, prefix.into()), (tail, "zก้🪷R".into())];
            assert_eq!(terminal::cells(&base, 12)[6].1, "");
            let mut drawer = Canvas::new(6);
            drawer.put(1, "界ก้", INFO, true);
            lines.push(join_left(&base, drawer.line(), 12, 6));
        }
        let frame = Frame {
            width: 12,
            lines,
            cursor: None,
        };
        let grid = testing::grid(&frame);
        for y in 1..=2 {
            assert_eq!(grid.rows()[y], "│界ก้   zก้🪷R");
            assert_eq!(grid.row(y), grid.row(0));
            assert_eq!(
                terminal::cells(&frame.lines[y], 12),
                terminal::cells(&frame.lines[0], 12)
            );
        }
    }

    #[test]
    fn overlay_edges_left_drawer_masks_only_covered_link_and_copy_positions() {
        use crate::terminal::{Frame, LinkSpan};

        let mut base = Line::new("1@345界z@abC", Ink::Normal);
        base.links = vec![
            LinkSpan {
                cols: 0..9,
                url: "https://example.org/span".into(),
            },
            LinkSpan {
                cols: 9..12,
                url: "https://example.org/tail".into(),
            },
        ];
        base.skill_dollars = vec![1, 8];
        let mut frame = Frame {
            width: 12,
            lines: vec![base],
            cursor: None,
        };
        crate::image_view::brand_mark(&mut frame, 0, true);
        let parent = &frame.lines[0];
        assert!(parent.mark.is_some());
        let joined = join_left(parent, Canvas::new(6).line(), 12, 6);
        for col in 0..12 {
            let visible = if col < 7 { None } else { parent.link_at(col) };
            assert_eq!(joined.link_at(col), visible, "link at {col}");
        }
        assert_eq!(joined.skill_dollars, [8]);
        assert!(joined.mark.is_none());
        frame.lines[0] = joined;
        let mut selected = crate::text_selection::Selection::new(frame, 0, 7, false);
        selected.update(0, 11);
        assert_eq!(selected.text(), "z$abC");
    }

    #[test]
    fn overlay_edges_left_drawer_never_exposes_a_fully_hidden_row_action() {
        let base = Line::new("change", Ink::Normal).action(terminal::Hit::Change {
            message: "msg_under".into(),
            path: None,
        });
        assert_eq!(join_left(&base, Canvas::new(0).line(), 6, 0).hit, base.hit);
        assert!(join_left(&base, Canvas::new(6).line(), 6, 6).hit.is_none());
    }

    #[test]
    fn money_and_grouping_follow_intl_en_us() {
        assert_eq!(money(0.0), "$0.00");
        assert_eq!(money(0.004), "<$0.01");
        assert_eq!(money(0.005), "$0.01");
        assert_eq!(money(1234.567), "$1,234.57");
        assert_eq!(grouped(1234567.0), "1,234,567");
        assert_eq!(precision(0.5), "0.50");
        assert_eq!(precision(0.0123), "0.012");
        assert_eq!(trend(&[1.0, 2.0, 4.0]), "▂▄█");
    }

    #[test]
    fn summaries_drop_trailing_parts_with_a_count() {
        assert_eq!(fit_summary("40% · 80% hit", 20.0), "40% · 80% hit");
        assert_eq!(fit_summary("40% · 80% hit", 9.0), "40% · +1");
        assert_eq!(fit_summary("40% · 80% hit", 3.0), "40%");
        assert_eq!(fit_summary("40% · 80% hit", 2.0), "+2");
    }

    #[test]
    fn context_section_renders_segmented_meter_and_compaction_count() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/sample/context".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_ctx".into()),
        );
        app.transcript.info = serde_json::json!({
            "id": "ses_ctx",
            "title": "Context check",
            "model": {"providerID": "test", "id": "test-model"},
        });
        app.transcript.compactions = ["c1", "c2"]
            .map(|id| crate::transcript::Compaction {
                after: None,
                message: serde_json::json!({"id": id, "type": "compaction", "status": "completed"}),
            })
            .into();
        app.diagnostics = Some(serde_json::json!({
            "model": {"providerID": "test", "id": "test-model"},
            "context": {"total": 50_000.0, "limit": 200_000.0, "percent": 25.0},
            "tokens": {"input": 40_000.0, "output": 10_000.0},
            "cache": {"readReported": false, "writeReported": false}
        }));
        let rendered = render(&app, 44, 44.0, 40)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains('█'),
            "missing filled meter cells:\n{rendered}"
        );
        assert!(
            rendered.contains('░'),
            "missing empty meter cells:\n{rendered}"
        );
        assert!(
            rendered.contains("150,000 left"),
            "missing remaining count:\n{rendered}"
        );
        assert!(
            rendered.contains("Compacted"),
            "missing compaction mark:\n{rendered}"
        );
        assert!(
            rendered.contains("not reported"),
            "missing unreported cache state:\n{rendered}"
        );
    }
}

#[cfg(test)]
mod panel_side_tests {
    use super::*;

    #[test]
    fn a_left_panel_docks_before_the_conversation_and_keeps_its_tabs_clickable() {
        let size = (160, 40);
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.id = Some("ses_test".into());
        app.transcript.info = serde_json::json!({"id":"ses_test"});
        app.rail.open = true;
        app.settings
            .update(&["session", "sidebar_side"], serde_json::json!("left"))
            .unwrap();
        let cols = columns(Placement::Docked, size.0);
        assert!(crate::view::transcript_columns(&app, size).start >= cols);
        assert!((0..cols).any(|col| (0..size.1).any(|row| matches!(
            crate::view::rail_hit(&app, size, row, col),
            Some(Target::Tab(_))
        ))));
    }
}
