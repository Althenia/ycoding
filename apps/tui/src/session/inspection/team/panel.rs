use super::{
    App, Control, Editor, Entry, Filter, Kind, Mode, Pick, Roster, Size, Subject, Team, kind,
    retirement,
};
use crate::{
    chrome::{
        ACTIVE, BACKGROUND, BODY, BORDER, CHROME, EDGE, ERROR, GOOD, LABEL, ON_ACCENT, RAISED,
        SELECTED, SHEET, SUBDUED, TEXT, WARNING,
    },
    dialog::Panel,
    projects::Canvas,
    style::Color,
    terminal::{self, cell_width, trim_cells},
    wire::field,
};
use std::ops::Range;

pub(super) fn split(size: Size) -> bool {
    size.0 >= 96
}

#[derive(Default)]
struct Area {
    cols: Range<usize>,
    rows: Range<usize>,
}

impl Area {
    fn contains(&self, row: usize, col: usize) -> bool {
        self.rows.contains(&row) && self.cols.contains(&col)
    }
}

pub(super) struct Layout {
    pub(super) panel: Panel,
    pub(super) size: Size,
    pub(super) start: usize,
    pub(super) capacity: usize,
    pub(super) room: usize,
    pub(super) last: usize,
    pub(super) animated: bool,
    tabs: Vec<Pick>,
    hits: Vec<(Area, Pick)>,
    list: Area,
    details: Area,
    editor: Option<(Pick, usize, usize)>,
}

impl Layout {
    pub(super) fn inside(&self, row: usize, col: usize) -> bool {
        (self.panel.y..self.panel.y + self.panel.lines.len()).contains(&row)
            && (self.panel.x..self.panel.x + self.panel.width).contains(&col)
    }
    pub(super) fn hit(&self, row: usize, col: usize) -> Option<Pick> {
        if col >= self.size.0 || row >= self.size.1 {
            return None;
        }
        if !self.inside(row, col) {
            return Some(Pick::Dismiss);
        }
        self.hits
            .iter()
            .find(|(area, _)| area.contains(row - self.panel.y, col - self.panel.x))
            .map(|(_, pick)| pick.clone())
    }
    pub(super) fn field(&self, pick: &Pick) -> Option<Size> {
        self.editor
            .as_ref()
            .filter(|(id, _, _)| id == pick)
            .map(|(_, x, width)| (self.panel.x + x, *width))
    }
    pub(super) fn over_list(&self, row: usize, col: usize) -> bool {
        self.list.contains(row - self.panel.y, col - self.panel.x)
    }
    pub(super) fn over_details(&self, row: usize, col: usize) -> bool {
        self.details
            .contains(row - self.panel.y, col - self.panel.x)
    }
    pub(super) fn contains(&self, pick: &Pick) -> bool {
        self.tabs.contains(pick)
    }
    pub(super) fn traverse(&self, current: &Pick, previous: bool) -> Option<Pick> {
        let count = self.tabs.len();
        if count == 0 {
            return None;
        }
        let index = self.tabs.iter().position(|pick| pick == current);
        let next = if previous {
            (index.unwrap_or(0) + count - 1) % count
        } else {
            index.map_or(0, |at| (at + 1) % count)
        };
        Some(self.tabs[next].clone())
    }
    pub(super) fn first_action(&self) -> Option<Pick> {
        self.tabs
            .iter()
            .find(|pick| matches!(pick, Pick::Control(_, control) if !matches!(control, Control::Stop | Control::Session)))
            .cloned()
    }
}

struct Sheet<'a> {
    app: &'a App,
    team: &'a Team,
    paper: Canvas,
    height: usize,
    layout: Layout,
}

fn hint(app: &App, binding: &str) -> String {
    app.keymap
        .platform(binding, false)
        .split(", ")
        .next()
        .unwrap_or_default()
        .replace("Return", "Enter")
}

fn label(control: &Control) -> &'static str {
    match control {
        Control::Steer(_) => "Steer",
        Control::Pause => "Pause",
        Control::Resume => "Resume",
        Control::Stop => "Stop",
        Control::Retry => "Try again",
        Control::Output => "Output",
        Control::Activity => "View activity",
        Control::Session => "Open Session",
    }
}

impl<'a> Sheet<'a> {
    fn new(app: &'a App, team: &'a Team, size: Size, (width, height): Size) -> Self {
        let panel = Panel {
            x: (size.0 - width) / 2,
            y: (size.1 - height) / 2,
            width,
            lines: Vec::new(),
            cursor: None,
        };
        Self {
            app,
            team,
            height,
            paper: Canvas::filled((width, height), SHEET),
            layout: Layout {
                panel,
                size,
                start: team.selected.borrow().start,
                capacity: 1,
                room: 1,
                last: 0,
                animated: false,
                tabs: Vec::new(),
                hits: Vec::new(),
                list: Area::default(),
                details: Area::default(),
                editor: None,
            },
        }
    }
    fn finish(mut self) -> Layout {
        self.layout.panel.lines = self.paper.frame(None).lines;
        self.layout
    }
    fn text(
        &mut self,
        x: usize,
        y: usize,
        end: usize,
        text: &str,
        ink: Color,
        bold: bool,
    ) -> usize {
        self.paper.text(
            x,
            y,
            end,
            &trim_cells(&terminal::safe(text), end.saturating_sub(x)),
            ink,
            bold,
        )
    }
    fn rule(&mut self, cols: Range<usize>, y: usize) {
        self.paper.text(
            cols.start,
            y,
            cols.end,
            &"─".repeat(cols.len()),
            BORDER,
            false,
        );
    }
    fn target(&mut self, cols: Range<usize>, y: usize, pick: Pick) {
        if y >= self.height || cols.is_empty() || cols.end > self.paper.width() {
            return;
        }
        self.layout.tabs.push(pick.clone());
        self.layout.hits.push((
            Area {
                cols,
                rows: y..y + 1,
            },
            pick,
        ));
    }
    fn button(
        &mut self,
        cols: Range<usize>,
        y: usize,
        text: &str,
        pick: Pick,
        ink: Color,
    ) -> usize {
        let width = cell_width(text) + 2;
        let x = cols.start;
        if width > cols.len() || y >= self.height {
            return x;
        }
        let focused = self.team.focus == pick;
        let filled = matches!(
            pick,
            Pick::Send | Pick::Control(_, Control::Steer(_) | Control::Retry | Control::Output)
        );
        let bg = if filled {
            ACTIVE
        } else if focused {
            SELECTED
        } else {
            RAISED
        };
        let ink = if filled { ON_ACCENT } else { ink };
        self.paper.band(x, y, width, bg);
        if focused {
            self.paper.text(
                x,
                y,
                x + 1,
                "▸",
                if filled { ON_ACCENT } else { ACTIVE },
                true,
            );
        }
        self.paper
            .text(x + 1, y, x + width, text, ink, focused || filled);
        self.target(x..x + width, y, pick);
        x + width
    }
    fn field(
        &mut self,
        cols: Range<usize>,
        y: usize,
        pick: Pick,
        input: &Editor,
        placeholder: &str,
    ) {
        if cols.len() < 3 || y >= self.height {
            return;
        }
        let active = self.team.focus == pick;
        let x = cols.start + 1;
        let width = cols.len() - 2;
        self.paper.band(cols.start, y, cols.len(), CHROME);
        if active {
            self.paper.text(cols.start, y, x, "▌", ACTIVE, true);
        }
        let (lines, (column, _)) = input.view(width, 1);
        if input.is_empty() {
            self.text(x, y, x + width, placeholder, LABEL, false);
        } else if let Some(line) = lines.first() {
            self.text(x, y, x + width, line, TEXT, false);
        }
        if active {
            self.layout.panel.cursor = Some((
                self.layout.panel.x + x + column.min(width),
                self.layout.panel.y + y,
            ));
        }
        self.layout.editor = Some((pick.clone(), x, width));
        self.target(cols, y, pick);
    }
    fn heading(&mut self, title: &str, y: usize, back: bool) {
        let width = self.paper.width();
        let inset = if width >= 58 { 3 } else { 1 };
        let end = width.saturating_sub(inset);
        let close = if back || !matches!(self.team.mode, Mode::Browse) {
            "Esc Back"
        } else {
            "Esc Close"
        };
        let at = end.saturating_sub(close.len());
        let more = !back && width >= 41 && matches!(self.team.mode, Mode::Browse);
        let limit = at.saturating_sub(if more { 9 } else { 1 });
        let mut x = inset;
        if !back && width >= 56 {
            x = self.paper.text(x, y, limit, "⌘  ", ACTIVE, true);
        }
        let x = self.text(x, y, limit, title, TEXT, true);
        if !back
            && x + 6 < limit
            && let Some(session) = field(self.app.session_info(), "title")
        {
            self.text(x + 1, y, limit, &format!("/ {session}"), LABEL, false);
        }
        if more {
            self.button(at - 8..at - 1, y, "More", Pick::More, SUBDUED);
        }
        if width >= 18 {
            let pick = if back { Pick::Back } else { Pick::Close };
            if self.team.focus == pick {
                self.paper.text(at - 1, y, at, "▸", ACTIVE, true);
            }
            self.paper.text(at, y, end, close, SUBDUED, false);
            if matches!(self.team.mode, Mode::Browse) {
                self.target(at..end, y, pick);
            } else {
                self.layout.hits.push((
                    Area {
                        cols: at..end,
                        rows: y..y + 1,
                    },
                    Pick::Back,
                ));
            }
        }
    }
    fn tools(&mut self, roster: &Roster, row: usize, underline: bool) -> usize {
        let width = self.paper.width();
        let left = if width >= 60 { 3 } else { 1 };
        let end = width.saturating_sub(left);
        let mut x = left;
        let active = self.team.filter != Filter::Finished;
        let interactive = matches!(self.team.mode, Mode::Browse);
        let filter = match self.team.filter {
            Filter::Agents => "Running agents ×",
            Filter::Shells => "Running shells ×",
            Filter::Held => "On hold ×",
            _ => "",
        };
        let field_width = (width / 3).clamp(16, 30);
        let required =
            25 + cell_width(&roster.active) + cell_width(&roster.finished) + cell_width(filter);
        let wrap = width < 53 || required + left * 2 + 16 > width;
        for (name, count, selected, scope) in [
            ("Active", &roster.active, active, Filter::All),
            ("Finished", &roster.finished, !active, Filter::Finished),
        ] {
            let pick = Pick::Scope(scope);
            let text = format!("{name} {count}");
            let ink = if selected { ACTIVE } else { SUBDUED };
            if self.team.focus == pick {
                self.paper.text(x - 1, row, x, "▸", ACTIVE, true);
            }
            let last = self.text(x, row, end, &text, ink, selected);
            if selected && underline && !wrap {
                self.paper.text(
                    x,
                    row + 1,
                    last,
                    &"━".repeat(last.saturating_sub(x)),
                    ACTIVE,
                    true,
                );
            }
            if interactive {
                self.target(x..last, row, pick);
            }
            x = last + 3;
        }
        let input_row = row + usize::from(wrap);
        let mut field_left = if wrap {
            left
        } else {
            x.max(end.saturating_sub(field_width))
        };
        if !filter.is_empty() {
            let at = if wrap { left } else { x };
            let n = cell_width(filter) + 2;
            let y = if wrap { input_row } else { row };
            let limit = if wrap {
                end.saturating_sub(6)
            } else {
                end.saturating_sub(14)
            };
            if limit > at + 2 {
                let used = n.min(limit - at);
                self.paper.band(at, y, used, GOOD);
                if self.team.focus == Pick::Reset {
                    self.paper.text(at, y, at + 1, "▸", ACTIVE, true);
                }
                self.text(at + 1, y, at + used, filter, ACTIVE, false);
                if interactive {
                    self.target(at..at + used, y, Pick::Reset);
                }
                field_left = field_left.max(at + used + 1);
            }
        }
        if interactive {
            let hint = hint(self.app, "team_search");
            let key = if self.team.query.is_empty()
                && field_left + cell_width(&hint) + 15 < end
                && !hint.is_empty()
            {
                let x = end - cell_width(&hint) - 1;
                self.paper.band(x - 1, input_row, end - x + 1, RAISED);
                self.text(x, input_row, end, &hint, LABEL, false);
                self.layout.hits.push((
                    Area {
                        cols: x - 1..end,
                        rows: input_row..input_row + 1,
                    },
                    Pick::Search,
                ));
                x - 1
            } else {
                end
            };
            self.field(
                field_left..key,
                input_row,
                Pick::Search,
                &self.team.query,
                "Find a task",
            );
        } else {
            let query = self.team.query.text();
            self.text(
                field_left,
                input_row,
                end,
                if query.is_empty() {
                    "Find a task"
                } else {
                    &query
                },
                LABEL,
                false,
            );
        }
        input_row + 1 + usize::from(underline && !wrap)
    }
    fn help(&mut self, back: bool) {
        let width = self.paper.width();
        let row = self
            .height
            .saturating_sub(if self.height >= 20 { 2 } else { 1 });
        let inset = if width >= 57 { 3 } else { 1 };
        let end = width.saturating_sub(inset);
        let exit = if back { "Esc Back" } else { "Esc Close" };
        let limit = end.saturating_sub(exit.len());
        self.paper.band(0, row, width, CHROME);
        self.text(limit, row, end, exit, ACTIVE, true);
        let binding = |s| hint(self.app, s);
        let keys = |left, right| {
            [binding(left), binding(right)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut items = vec![
            (keys("dialog.select.prev", "dialog.select.next"), "Move"),
            (
                binding("dialog.select.submit"),
                if back { "Select" } else { "Details" },
            ),
        ];
        if !back {
            items.extend([
                (binding("team_search"), "Search"),
                (keys("team_active", "team_finished"), "Groups"),
            ]);
        }
        items.push((binding("team_next"), "Controls"));
        if self.layout.last > 0 {
            items.insert(
                0,
                (
                    keys("dialog.select.page_up", "dialog.select.page_down"),
                    "Scroll",
                ),
            );
        }
        let mut x = inset;
        for (key, action) in items {
            let n = cell_width(&key);
            if key.is_empty() || x + n + action.len() + 3 > limit {
                continue;
            }
            x = self.text(x, row, limit, &key, TEXT, true);
            x = self.text(x + 1, row, limit, action, SUBDUED, false) + 3;
        }
    }
    fn list(&mut self, area: Area, roster: &Roster, entries: &[&Entry], at: usize) {
        let width = area.cols.len();
        let mut top = area.rows.start;
        let mut end = area.rows.end;
        let browsing = matches!(self.team.mode, Mode::Browse);
        for y in area.rows.clone() {
            self.paper.band(0, y, width, CHROME);
        }
        let page = retirement::page(self.app).filter(|_| self.team.filter != Filter::Shells);
        let paged = page.is_some_and(|page| page.has_page(false) || page.has_page(true));
        let finished = self.team.filter == Filter::Finished;
        let search = !self.team.query.is_empty();
        let partial = |value: &str| value.contains(['+', '?']);
        let partial = match self.team.filter {
            Filter::Agents => partial(&roster.running_agents),
            Filter::Shells => partial(&roster.running_shells),
            Filter::Held => partial(&roster.waiting) || partial(&roster.paused),
            Filter::All => partial(&roster.active),
            Filter::Finished => partial(&roster.finished),
        };
        let notice = self
            .team
            .notice
            .as_deref()
            .or(roster.issue.as_deref())
            .or_else(|| roster.stale.then_some("Reconnecting… · Last known state"));
        if let Some(note) = notice
            && end > top + 2
        {
            self.text(2, top, width.saturating_sub(1), note, WARNING, false);
            top += 1;
        }
        if browsing && end > top + 2 {
            let compact = self.paper.width() < 41;
            if paged || compact || finished && roster.failed != "0" {
                end -= 1;
                let more = if compact {
                    width.saturating_sub(8)
                } else {
                    width - 1
                };
                if compact {
                    self.button(more..width, end, "More", Pick::More, SUBDUED);
                }
                let mut x = 1;
                if let Some(page) = page.filter(|_| {
                    self.app.online && self.app.fresh && self.app.composer.tasks_ready()
                }) {
                    let labels = if more >= 34 {
                        ["Newer agents", "Older agents"]
                    } else {
                        ["Newer", "Older"]
                    };
                    for (older, name) in [(false, labels[0]), (true, labels[1])] {
                        if page.has_page(older) {
                            x = self.button(x..more, end, name, Pick::Page(older), SUBDUED) + 1;
                        }
                    }
                }
                if paged {
                    let remaining = more.saturating_sub(x + 1);
                    if remaining >= 5 {
                        self.text(
                            x,
                            end,
                            more.saturating_sub(1),
                            if remaining >= 12 {
                                "Agents paged"
                            } else {
                                "Paged"
                            },
                            LABEL,
                            false,
                        );
                    }
                } else if finished && roster.failed != "0" {
                    self.text(
                        2,
                        end,
                        more.saturating_sub(1),
                        &format!("{} failed", roster.failed),
                        if roster.failed == "?" { LABEL } else { ERROR },
                        false,
                    );
                }
            }
            if finished
                && let Some(report) = retirement::report(self.app)
                && end > top + 2
            {
                end -= 1;
                let check = report.check.as_ref();
                let label = if check.is_some() {
                    "Check removal receipt"
                } else {
                    &report.title
                };
                let action = check.map_or(Pick::Report, |id| Pick::Check(id.clone()));
                self.button(1..width, end, label, action, WARNING);
            }
            if finished && !search && end > top + 2 {
                end -= 1;
                if let Some(preview) = retirement::preview(self.app) {
                    let count = preview.count();
                    let x = self.button(
                        1..width,
                        end,
                        "Remove finished agents",
                        Pick::Remove(preview),
                        ERROR,
                    );
                    self.text(
                        x + 1,
                        end,
                        width.saturating_sub(1),
                        &format!("{count} on this page"),
                        LABEL,
                        false,
                    );
                } else {
                    let reason = if self.app.remote_runtime() || self.app.retirement_unsupported {
                        "Removal requires a matching local runtime"
                    } else {
                        "No verified removal targets on this page"
                    };
                    self.text(2, end, width.saturating_sub(1), reason, LABEL, false);
                }
            }
        }
        if end <= top {
            return;
        }
        if entries.is_empty() {
            let (title, message) = if search {
                ("No matches", "Try an agent name, task or state.")
            } else if roster.issue.is_some() {
                (
                    "Could not refresh",
                    roster.issue.as_deref().unwrap_or_default(),
                )
            } else if roster.stale {
                ("Last known state", "Waiting for current Session state.")
            } else if paged {
                (
                    "No matches on this page",
                    "Use Newer or Older to inspect other agents.",
                )
            } else if self.app.session_info()["parentID"].is_string()
                && self.team.filter == Filter::Agents
            {
                (
                    "No agents here",
                    "Open the parent Session to manage its agents.",
                )
            } else if partial && !self.app.composer.tasks_ready() {
                ("Loading…", "Waiting for a confirmed list.")
            } else if partial {
                ("No confirmed matches", "Some counts are unavailable.")
            } else if !matches!(self.team.filter, Filter::All | Filter::Finished) {
                (
                    "No matching tasks",
                    "Show all work to inspect other states.",
                )
            } else if finished {
                ("No finished work", "This list is empty.")
            } else {
                ("No active work", "This list is empty.")
            };
            self.text(3, top, width, title, TEXT, true);
            if end > top + 1 {
                self.text(3, top + 1, width, message, SUBDUED, false);
            }
            if browsing
                && (search || !matches!(self.team.filter, Filter::All | Filter::Finished))
                && end > top + 2
            {
                self.button(3..width, top + 2, "Clear filters", Pick::Clear, ACTIVE);
            }
            return;
        }
        let groups = entries
            .chunk_by(|a, b| a.target.kind == b.target.kind)
            .count();
        let room = end - top;
        let gap = usize::from(room + 1 >= 2 * groups + 3 * entries.len());
        let stride = 2 + gap;
        let mut rows = Vec::with_capacity(entries.len());
        let mut headings = Vec::with_capacity(groups);
        let mut y = 0usize;
        for group in entries.chunk_by(|a, b| a.target.kind == b.target.kind) {
            let shell = group[0].target.kind == Kind::Shell;
            let name = if shell { "SHELLS" } else { "SUBAGENTS" };
            let count = if search || finished || self.team.filter == Filter::Held {
                if paged || partial {
                    format!("{} shown", group.len())
                } else {
                    group.len().to_string()
                }
            } else {
                format!(
                    "{} running",
                    if shell {
                        &roster.running_shells
                    } else {
                        &roster.running_agents
                    }
                )
            };
            headings.push((y, name, count));
            y += 1 + gap;
            for entry in group {
                rows.push((y, *entry));
                y += stride;
            }
        }
        let total = y.saturating_sub(gap);
        let selected = rows[at].0;
        let start = self
            .layout
            .start
            .min(selected)
            .max((selected + 2).saturating_sub(room))
            .min(total.saturating_sub(room));
        self.layout.start = start;
        self.layout.capacity = (room / stride).max(1);
        self.layout.list = Area {
            cols: area.cols,
            rows: top..end,
        };
        if browsing {
            self.layout.tabs.push(Pick::List);
        }
        let right = self
            .paper
            .viewport((0, top, width, room), total, start, false)
            .saturating_sub(1);
        for (row, name, count) in headings {
            if !(start..start + room).contains(&row) {
                continue;
            }
            if row > start && gap > 0 {
                self.rule(1..right, top + row - start - 1);
            }
            let x = self.text(2, top + row - start, right, name, SUBDUED, true);
            self.text(x + 2, top + row - start, right, &count, LABEL, false);
        }
        for (i, (row, entry)) in rows.into_iter().enumerate() {
            if row < start || row + 2 > start + room || right < 3 {
                continue;
            }
            let at_y = top + row - start;
            entry.paint(self.app, &mut self.paper, (1, at_y, right - 1), i == at);
            self.layout.animated |= entry.running;
            if browsing {
                if i == at && self.team.focus == Pick::List {
                    self.paper.text(0, at_y, 1, "▸", ACTIVE, true);
                }
                self.layout.hits.push((
                    Area {
                        cols: 0..right,
                        rows: at_y..at_y + 2,
                    },
                    Pick::Row(Subject::of(entry)),
                ));
            }
        }
    }
}

struct DetailLine {
    text: String,
    tone: Color,
    bold: bool,
    output: bool,
}

#[derive(Default)]
struct Details(Vec<DetailLine>);

impl Details {
    fn add(&mut self, text: &str, tone: Color, bold: bool, width: usize) {
        self.0.extend(
            terminal::wrap_words(text, width)
                .into_iter()
                .map(|text| DetailLine {
                    text,
                    tone,
                    bold,
                    output: false,
                }),
        );
    }
    fn blank(&mut self) {
        self.0.push(DetailLine {
            text: String::new(),
            tone: LABEL,
            bold: false,
            output: false,
        });
    }
    fn log(&mut self, text: &str, width: usize) {
        self.0.extend(
            terminal::wrap(text, width)
                .into_iter()
                .map(|text| DetailLine {
                    text,
                    tone: BODY,
                    bold: false,
                    output: true,
                }),
        );
    }
}

impl Sheet<'_> {
    fn content(&mut self, area: Area, details: Details) {
        let room = area.rows.len();
        let last = details.0.len().saturating_sub(room);
        let first = self.team.scroll.min(last);
        self.layout.last = last;
        self.layout.room = room.max(1);
        let x = area.cols.start;
        let right = area.cols.end;
        self.paper.viewport(
            (x, area.rows.start, area.cols.len() + 1, room),
            details.0.len(),
            first,
            false,
        );
        for (y, line) in area.rows.clone().zip(details.0.iter().skip(first)) {
            if line.output {
                self.paper.band(x, y, area.cols.len(), BACKGROUND);
            }
            self.paper
                .text(x, y, right, &line.text, line.tone, line.bold);
        }
        self.layout.details = area;
    }

    fn detail(&mut self, area: Area, entry: Option<&Entry>) {
        let inset = if area.cols.len() >= 42 { 3 } else { 1 };
        let left = area.cols.start + inset;
        let right = area.cols.end.saturating_sub(inset);
        let width = right.saturating_sub(left);
        let mut top = area.rows.start;
        let mut end = area.rows.end;
        let room = area.rows.len();
        if width < 4 || room < 2 {
            return;
        }
        if !self.team.mode.matches(entry) {
            self.text(
                left,
                top,
                right,
                "This run changed. Nothing was sent.",
                WARNING,
                true,
            );
            self.button(left..right, end - 1, "Back", Pick::Back, ACTIVE);
            return;
        }
        let Some(entry) = entry else {
            self.text(left, top, right, "Task details", TEXT, true);
            self.text(
                left,
                top + 1,
                right,
                "Select a task to see its activity.",
                SUBDUED,
                false,
            );
            return;
        };
        let reading = matches!(self.team.mode, Mode::Reading(_));
        let mut details = Details::default();
        let mut blocked = Vec::new();
        match &self.team.mode {
            Mode::Stopping(_) => {
                let title = format!("Stop {}?", entry.name);
                if room >= 3 {
                    end -= 1;
                }
                self.text(left, end.saturating_sub(2), right, &title, ERROR, true);
                let x = self.button(left..right, end - 1, "Keep task", Pick::Keep, TEXT);
                if let Some(reason) = self.app.task_blocked(entry, &Control::Stop) {
                    blocked.push(("Stop", reason));
                } else {
                    self.button(x + 1..right, end - 1, "Stop task", Pick::Stop, ERROR);
                }
                end = end.saturating_sub(2);
            }
            Mode::Steering(_, editor) => {
                end -= 1;
                let send = right.saturating_sub(6);
                if let Some(reason) = self.app.task_blocked(entry, &Control::Steer(String::new())) {
                    blocked.push(("Steer", reason));
                    self.button(send..right, end, "Back", Pick::Back, ACTIVE);
                } else {
                    self.button(send..right, end, "Send", Pick::Send, ACTIVE);
                }
                self.field(
                    left..send.saturating_sub(1),
                    end,
                    Pick::Guide,
                    editor,
                    &format!("Guide {}…", entry.name),
                );
                if self.layout.tabs.ends_with(&[Pick::Send, Pick::Guide]) {
                    self.layout.tabs.reverse();
                }
            }
            Mode::Reading(_) => {
                end -= 1;
                self.button(left..right, end, "‹ Task details", Pick::Back, ACTIVE);
            }
            Mode::Browse => {
                let subject = Subject::of(entry);
                let extra = room >= 5;
                end -= 1 + usize::from(extra);
                let controls = Team::controls(entry);
                let mut x = left;
                for control in controls {
                    let caption = label(&control);
                    let n = cell_width(caption) + 2;
                    let danger = control == Control::Stop;
                    if danger || control == Control::Retry {
                        x = x.max(right.saturating_sub(n));
                    }
                    if let Some(reason) = self.app.task_blocked(entry, &control) {
                        blocked.push((caption, reason));
                        x = self.text(x + 1, end, right, caption, LABEL, false) + 2;
                    } else {
                        let ink = if danger { ERROR } else { TEXT };
                        x = self.button(
                            x..right,
                            end,
                            caption,
                            Pick::Control(subject.clone(), control),
                            ink,
                        ) + 1;
                    }
                }
                if extra {
                    let mut x = left;
                    if entry.target.kind == Kind::Agent {
                        if let Some(reason) = self.app.task_blocked(entry, &Control::Session) {
                            blocked.push((label(&Control::Session), reason));
                            x = self.text(
                                x + 1,
                                end + 1,
                                right,
                                label(&Control::Session),
                                LABEL,
                                false,
                            ) + 2;
                        } else {
                            x = self.button(
                                x..right,
                                end + 1,
                                label(&Control::Session),
                                Pick::Control(subject.clone(), Control::Session),
                                SUBDUED,
                            ) + 1;
                        }
                    }
                    self.button(x..right, end + 1, "Manage", Pick::Manage(subject), SUBDUED);
                }
            }
            _ => return,
        }
        if end <= top {
            return;
        }
        if end - top >= 7 {
            end -= 1;
            self.rule(area.cols.clone(), end);
        }
        if !reading && end.saturating_sub(top) >= 10 {
            let height = (self.layout.size.1 * 14 / 100)
                .clamp(3, 6)
                .min(end - top - 7);
            entry.portrait(
                self.app,
                &mut self.paper,
                (area.cols.start, top, area.cols.len(), height),
            );
            top += height;
            if end.saturating_sub(top) > 10 {
                top += 1;
            }
        }
        let (state, ink) = entry.status(self.app);
        let state_at = left.max(right.saturating_sub(cell_width(&state)));
        self.text(
            left,
            top,
            state_at.saturating_sub(1),
            &entry.name,
            TEXT,
            true,
        );
        self.text(state_at, top, right, &state, ink, true);
        self.layout.animated |= entry.running;
        top += 1;
        if let Some(message) = self
            .team
            .notice
            .as_deref()
            .or_else(|| self.app.task_status(entry))
        {
            details.add(message, WARNING, true, width);
        }
        if let Some(reason) = entry.protected.as_deref() {
            details.add(&format!("Protected: {reason}"), WARNING, false, width);
        } else if !entry.active
            && entry.target.kind == Kind::Agent
            && retirement::preview(self.app)
                .is_some_and(|p| p.includes(&entry.target, entry.revision))
        {
            details.add("Eligible for removal", SUBDUED, false, width);
        }
        while let Some(&(first, reason)) = blocked.first() {
            let mut unavailable = String::from(first);
            blocked.remove(0);
            blocked.retain(|&(caption, why)| {
                if why != reason {
                    return true;
                }
                unavailable.push_str(", ");
                unavailable.push_str(caption);
                false
            });
            details.add(&format!("{unavailable}: {reason}"), WARNING, false, width);
        }
        if !entry.description.is_empty() {
            details.add(&entry.description, BODY, false, width);
        } else {
            details.add(&entry.label, BODY, false, width);
        }
        let mut metadata = kind(entry).to_owned();
        for value in [&entry.machine, &entry.elapsed] {
            if !value.is_empty() {
                metadata.push_str(" · ");
                metadata.push_str(value);
            }
        }
        if let Some(run) = entry.target.run {
            metadata.push_str(&format!(" · Run {run}"));
        }
        details.add(&metadata, SUBDUED, false, width);
        if end.saturating_sub(top) > 6 {
            details.blank();
        }
        let shell = entry.target.kind == Kind::Shell;
        details.add(
            if shell {
                "Shell output"
            } else {
                "Recent activity"
            },
            SUBDUED,
            true,
            width,
        );
        let data = if reading {
            self.app
                .task_detail(entry)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&entry.progress)
        } else {
            &entry.progress
        };
        if data.is_empty() {
            details.add(
                if shell {
                    "No output loaded."
                } else {
                    "No activity reported."
                },
                LABEL,
                false,
                width,
            );
        } else if shell {
            details.log(data, width);
        } else {
            for line in data.lines() {
                details.add(&format!("· {line}"), BODY, false, width);
            }
        }
        if reading {
            details.blank();
            details.add("Task information", SUBDUED, true, width);
            if let Some(name) = field(self.app.session_info(), "title") {
                details.add(&format!("{name} / {}", entry.label), BODY, false, width);
            } else {
                details.add(&entry.label, BODY, false, width);
            }
        }
        self.content(
            Area {
                cols: left..right,
                rows: top..end,
            },
            details,
        );
    }
}

impl Team {
    fn secondary(&self, app: &App, size: Size) -> Layout {
        let width = size.0.saturating_sub(4).clamp(28, 86).min(size.0);
        let inset = if width >= 48 { 3 } else { 1 };
        let end = width.saturating_sub(inset);
        let mut actions = Vec::new();
        let mut body = Details::default();
        let inner = end.saturating_sub(inset);
        let title = match &self.mode {
            Mode::Removing(frozen) => {
                for line in frozen.evidence() {
                    body.add(&line, BODY, false, inner);
                }
                actions.push(("Cancel", Pick::Keep, TEXT));
                if retirement::preview(app).as_ref() == Some(frozen) {
                    actions.push(("Confirm removal", Pick::Confirm, ERROR));
                } else {
                    body.add(
                        "The selection changed. Review the current agents again.",
                        WARNING,
                        true,
                        inner,
                    );
                }
                format!("Confirm removal of {} finished agents", frozen.count())
            }
            Mode::Report => {
                actions.push(("Back", Pick::Back, TEXT));
                if let Some(report) = retirement::report(app) {
                    for line in report.lines {
                        body.add(&line, BODY, false, inner);
                    }
                    if let Some(id) = report.check {
                        actions.push(("Check removal receipt", Pick::Check(id), ACTIVE));
                    }
                    report.title
                } else {
                    "No removal receipt".into()
                }
            }
            _ => {
                actions.push(("Back", Pick::Back, ACTIVE));
                if app.online && app.fresh && app.session_info()["parentID"].is_null() {
                    actions.push(("Refresh agents", Pick::Refresh, TEXT));
                }
                actions.push(("Manage individual agents", Pick::Agents, TEXT));
                actions.push(("Open shell output", Pick::Shells, TEXT));
                actions.push(("Team & processes", Pick::Processes, TEXT));
                "Team & shells".into()
            }
        };
        let stacked = matches!(self.mode, Mode::More)
            || actions
                .iter()
                .map(|(label, _, _)| cell_width(label) + 3)
                .sum::<usize>()
                > inner + 1;
        let rows = if stacked { actions.len() } else { 1 };
        let height = (body.0.len() + rows + 7)
            .min(size.1.saturating_sub(2).max(7))
            .min(size.1);
        let mut sheet = Sheet::new(app, self, size, (width, height));
        let spacious = height >= 10;
        let heading = usize::from(spacious);
        let bottom = height.saturating_sub(if spacious { 3 } else { 1 });
        let y = bottom.saturating_sub(rows);
        sheet.heading(&title, heading, true);
        let top = heading + 1 + usize::from(spacious);
        sheet.content(
            Area {
                cols: inset..end,
                rows: top..y,
            },
            body,
        );
        let mut x = inset;
        for (index, (text, pick, ink)) in actions.into_iter().enumerate() {
            if stacked {
                x = inset;
            }
            x = sheet.button(x..end, y + if stacked { index } else { 0 }, text, pick, ink) + 1;
        }
        sheet.help(true);
        sheet.finish()
    }

    pub(super) fn layout(
        &self,
        app: &App,
        size: Size,
        roster: &Roster,
        entries: &[&Entry],
        at: usize,
    ) -> Layout {
        let width = if size.0 < 54 {
            size.0
        } else {
            (size.0 * 95 / 100).min(120)
        };
        let height = if size.1 < 11 {
            size.1
        } else {
            (size.1 * 93 / 100).min(31)
        };
        if width < 27 || height < 7 {
            let mut sheet = Sheet::new(app, self, size, (width, height));
            sheet.text(0, 0, width, "Team & shells · Esc Close", TEXT, true);
            sheet.text(
                0,
                1,
                width,
                "Enlarge the terminal to inspect tasks.",
                SUBDUED,
                false,
            );
            return sheet.finish();
        }
        if matches!(self.mode, Mode::Removing(_) | Mode::Report | Mode::More) {
            return self.secondary(app, size);
        }
        let mut sheet = Sheet::new(app, self, size, (width, height));
        let wide = split(size);
        let roomy = height >= 18;
        let detail =
            !wide && (self.zoom && !entries.is_empty() || !matches!(self.mode, Mode::Browse));
        if let Some(elapsed) = self.entering(app)
            && roomy
        {
            let stroke = ["▀", "▔", "▔", "▔"][elapsed as usize / 40];
            let color = crate::ink::mix(EDGE, SHEET, elapsed as f64 / super::ENTER_MS as f64);
            sheet
                .paper
                .text(0, 0, width, &stroke.repeat(width), color, false);
        }
        let title = usize::from(roomy);
        sheet.heading("Team & shells", title, false);
        if roomy {
            sheet.rule(0..width, title + 1);
        }
        let mut top = title + 1 + usize::from(roomy);
        if detail {
            if matches!(self.mode, Mode::Browse) {
                sheet.button(1..width, top, "‹ Back", Pick::Back, ACTIVE);
            } else {
                sheet.text(2, top, width, "Task details", LABEL, false);
            }
            top += 1;
        } else {
            top = sheet.tools(roster, top, roomy);
        }
        let end = height.saturating_sub(if height >= 20 { 3 } else { 1 });
        if end <= top {
            return sheet.finish();
        }
        let divider = if wide { width * 54 / 100 } else { width };
        if !detail {
            sheet.list(
                Area {
                    cols: 0..divider,
                    rows: top..end,
                },
                roster,
                entries,
                at,
            );
        }
        if wide || detail {
            let start = if wide {
                for y in top..end {
                    sheet
                        .paper
                        .text(divider, y, divider + 1, "│", BORDER, false);
                }
                divider + 1
            } else {
                0
            };
            sheet.detail(
                Area {
                    cols: start..width,
                    rows: top..end,
                },
                entries.get(at).copied(),
            );
        }
        if height >= 20 {
            sheet.rule(0..width, end);
            sheet.paper.band(0, height - 1, width, CHROME);
        }
        sheet.help(
            detail
                || !matches!(self.mode, Mode::Browse)
                || !self.query.is_empty()
                || self.focus == Pick::Search,
        );
        sheet.finish()
    }
}
