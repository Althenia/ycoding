//! The Board and Timeline pages: an approval gate on top, then conversation, working result and
//! saved items side by side, or the events beside the selected one's preview.

use super::{Canvas, gate_rows, plural};
use crate::{
    atelier::{Hotspot, Intent},
    chrome::{BACKGROUND, ERROR, INFO, LABEL, SEPARATOR, SUBDUED, SUCCESS, TEXT, WARNING},
    palette::Command,
    projects::{SELECTED, wrap},
    session::App,
    sheet::{Board, GateInput, Outcome, Saved, Unit, View},
    style::Color,
    terminal::{self, Key, Line},
};

const WIDE: usize = 100;
const DETAIL_ROWS: usize = 6;
pub(super) const COLUMNS: [&str; 3] = ["Conversation", "Working result", "Saved"];

struct Page {
    canvas: Canvas,
    spots: Vec<Hotspot>,
    width: usize,
    height: usize,
}

impl Page {
    fn put(&mut self, (x, y, limit): (usize, usize, usize), text: &str, ink: Color, bold: bool) {
        if y < self.height && x < self.width {
            let limit = limit.min(self.width);
            let shown = terminal::trim_cells(text, limit.saturating_sub(x));
            self.canvas.text(x, y, limit, &shown, ink, bold);
        }
    }

    fn link(
        &mut self,
        (x, y, limit): (usize, usize, usize),
        text: &str,
        ink: Color,
        intent: Intent,
    ) {
        let end = (x + terminal::cell_width(text)).min(limit.min(self.width));
        if y < self.height && x < end {
            self.put((x, y, limit), text, ink, false);
            self.spots.push(Hotspot {
                row: y,
                cols: x..end,
                intent,
            });
        }
    }
}

pub(super) fn region(
    app: &App,
    board: &Board,
    width: usize,
    height: usize,
) -> (Vec<Line>, Vec<Hotspot>) {
    let mut page = Page {
        canvas: Canvas::filled((width, height), BACKGROUND),
        spots: Vec::new(),
        width,
        height,
    };
    let top = gate(&mut page, app, board);
    let more = "More ›";
    page.link(
        (
            width.saturating_sub(terminal::cell_width(more) + 2),
            top,
            width,
        ),
        more,
        SUBDUED,
        Intent::Classic,
    );
    let chosen = selected(app, board);
    if app.sheets.view == View::Timeline {
        timeline(&mut page, app, board, chosen, top);
    } else {
        columns(&mut page, app, board, chosen, top);
    }
    (page.canvas.frame(None).lines, page.spots)
}

fn selected(app: &App, board: &Board) -> usize {
    let id = if app.sheets.view == View::Timeline {
        app.sheets.event.as_ref().map(|event| event.0.as_str())
    } else {
        app.sheets.unit.as_deref()
    };
    id.and_then(|id| board.unit_index(id))
        .unwrap_or_else(|| board.units.len().saturating_sub(1))
}

fn detail(input: &GateInput, width: usize) -> Vec<String> {
    input
        .detail
        .iter()
        .flat_map(|(label, value)| {
            format!("{label}: {value}")
                .split('\n')
                .flat_map(|line| wrap(line, width.saturating_sub(4)))
                .collect::<Vec<_>>()
        })
        .collect()
}

pub(crate) fn readable(input: &GateInput, (width, height): (usize, usize)) -> bool {
    let rows = detail(input, width).len();
    rows <= DETAIL_ROWS && rows + 6 <= height
}

/// The oldest open approval. Allowing is offered only while the whole request is readable here;
/// otherwise the line opens the full review.
fn gate(page: &mut Page, app: &App, board: &Board) -> usize {
    let Some(gate) = board.gates.first() else {
        return 0;
    };
    let input = &gate.input;
    let waiting = board.gates.len() - 1;
    let more = if waiting > 0 {
        format!(" · +{waiting} more")
    } else {
        String::new()
    };
    let width = page.width;
    page.put(
        (1, 0, width),
        &format!("◆ {} · {}{more}", input.kind, input.title),
        WARNING,
        true,
    );
    let detail = detail(input, width);
    let readable = readable(input, (width, page.height));
    let mut y = 1;
    for line in detail.iter().take(if readable { DETAIL_ROWS } else { 1 }) {
        page.put((3, y, width), line, TEXT, false);
        y += 1;
    }
    let mut x = 3;
    for row in gate_rows(app, &input.id, &input.actions, width) {
        let Some((text, ink, bold)) = row.spans.into_iter().next() else {
            continue;
        };
        let Some(intent) = row.act else {
            continue;
        };
        if !readable && !matches!(&intent, Intent::Gate(_, label) if label == "Deny") {
            continue;
        }
        let cells = terminal::cell_width(&text);
        if x + cells > width {
            x = 3;
            y += 1;
        }
        page.link((x, y, width), &text, ink, intent);
        if bold {
            page.put((x, y, width), &text, ink, true);
        }
        x += cells + 3;
    }
    if !readable {
        page.link(
            (x, y, width),
            "Read it all to allow ›",
            INFO,
            Intent::Reviews,
        );
    } else if input.actions.is_empty() {
        page.put(
            (3, y, width),
            "Waiting for the request to sync",
            SUBDUED,
            false,
        );
    }
    page.put((0, y + 1, width), &"─".repeat(width), SEPARATOR, false);
    y + 2
}

fn columns(page: &mut Page, app: &App, board: &Board, chosen: usize, top: usize) {
    let width = page.width;
    let shown = app.sheets.column.min(COLUMNS.len() - 1);
    if width < WIDE {
        let mut x = 1;
        for (index, name) in COLUMNS.iter().enumerate() {
            let ink = if index == shown { INFO } else { SUBDUED };
            page.link((x, top + 1, width), name, ink, Intent::Column(index));
            x += name.len() + 3;
        }
        column(page, app, board, chosen, shown, (1, top + 3, width - 1));
        return;
    }
    let first = width * 28 / 100;
    let third = width - width * 22 / 100;
    for (index, (from, to)) in [(1, first), (first + 2, third), (third + 2, width - 1)]
        .into_iter()
        .enumerate()
    {
        page.put(
            (from, top + 1, to),
            &COLUMNS[index].to_uppercase(),
            INFO,
            true,
        );
        column(page, app, board, chosen, index, (from, top + 3, to));
        if index < 2 {
            for y in top + 1..page.height {
                page.put((to, y, to + 1), "│", SEPARATOR, false);
            }
        }
    }
}

fn column(
    page: &mut Page,
    app: &App,
    board: &Board,
    chosen: usize,
    index: usize,
    area: (usize, usize, usize),
) {
    match index {
        0 => conversation(page, board, chosen, area),
        1 => result(
            page,
            app,
            board.units.get(chosen),
            chosen + 1 >= board.units.len(),
            area,
        ),
        _ => saved(page, app, board, area),
    }
}

fn title(unit: &Unit) -> &str {
    unit.title
        .as_deref()
        .unwrap_or("Earlier prompt (history not loaded)")
}

fn conversation(
    page: &mut Page,
    board: &Board,
    chosen: usize,
    (x, y, limit): (usize, usize, usize),
) {
    if board.units.is_empty() {
        page.put((x, y, limit), "No messages yet", SUBDUED, false);
    }
    let room = page.height.saturating_sub(y) / 2;
    let first = chosen.saturating_sub(room.saturating_sub(1));
    for (offset, (index, unit)) in board
        .units
        .iter()
        .enumerate()
        .skip(first)
        .take(room.max(1))
        .enumerate()
    {
        let ink = if index == chosen { TEXT } else { SUBDUED };
        if index == chosen {
            page.canvas
                .band(x, y + offset * 2, limit.saturating_sub(x), SELECTED);
        }
        page.link(
            (x, y + offset * 2, limit),
            &terminal::trim_cells(title(unit), limit.saturating_sub(x)),
            ink,
            Intent::Unit(unit.id.clone()),
        );
    }
}

fn outcome(unit: &Unit) -> Color {
    match unit.outcome {
        Outcome::Done => SUCCESS,
        Outcome::Failed => ERROR,
        Outcome::Running => INFO,
        _ => WARNING,
    }
}

fn running_work(page: &mut Page, app: &App, (x, y, limit): (usize, usize, usize)) -> bool {
    use crate::rail::side::Summary;
    let lines = crate::rail::side::live_summary(app, limit.saturating_sub(x));
    let shown = !lines.is_empty();
    for (row, line) in (y..page.height).zip(lines) {
        let area = (x, row, limit);
        match line {
            Summary::Sky(stars, sun) => {
                page.put(area, &stars, INFO, false);
                page.put((x + sun, row, limit), "☀", WARNING, true);
            }
            Summary::Landscape(text) => page.put(area, &text, INFO, false),
            Summary::Title(text) => page.put(area, &text, SUCCESS, true),
            Summary::Text(text) => page.put(area, &text, TEXT, false),
            Summary::Heading(text) => page.put(area, &text, LABEL, true),
            Summary::Detail(text) => page.put(area, &text, SUBDUED, false),
            Summary::Links => {
                page.link(area, "↳ Team", INFO, Intent::Run(Command::Swarm));
                page.link(
                    (x + 10, row, limit),
                    "↳ Review",
                    INFO,
                    Intent::Run(Command::Reviews),
                );
            }
        }
    }
    shown
}

fn result(
    page: &mut Page,
    app: &App,
    unit: Option<&Unit>,
    latest: bool,
    (x, mut y, limit): (usize, usize, usize),
) {
    if latest && running_work(page, app, (x, y, limit)) {
        return;
    }
    let Some(unit) = unit else {
        page.put((x, y, limit), "No result yet", SUBDUED, false);
        return;
    };
    page.put((x, y, limit), title(unit), TEXT, true);
    let steps = format!("{} · {}", unit.outcome.word(), plural(unit.steps, "step"));
    page.put((x, y + 1, limit), &steps, outcome(unit), false);
    y += 3;
    if let Some(reason) = &unit.reason {
        page.put((x, y, limit), reason, ERROR, false);
        y += 1;
    }
    let body = unit
        .answer
        .as_deref()
        .or(unit.activity.as_deref())
        .unwrap_or("No answer yet");
    for line in body
        .split('\n')
        .flat_map(|line| wrap(&terminal::safe(line), limit.saturating_sub(x)))
        .take(page.height.saturating_sub(y) / 2)
    {
        page.put((x, y, limit), &line, TEXT, false);
        y += 1;
    }
    if !unit.changes.is_empty() {
        y += 1;
        page.put((x, y, limit), "CHANGED FILES", LABEL, true);
        for change in &unit.changes {
            y += 1;
            let text = format!(
                "{}  +{} −{}",
                terminal::safe(&change.path),
                change.additions,
                change.deletions
            );
            page.link((x, y, limit), &text, TEXT, Intent::Run(Command::Diff));
        }
        y += 1;
    }
    if !unit.children.is_empty() {
        y += 1;
        page.put((x, y, limit), "SUBAGENTS", LABEL, true);
        for child in &unit.children {
            y += 1;
            let text = format!(
                "{} · {} · {}",
                terminal::safe(&child.agent),
                terminal::safe(&child.description),
                child.state
            );
            page.link((x, y, limit), &text, TEXT, Intent::Tasks(1));
        }
        y += 1;
    }
    if !unit.shells.is_empty() {
        y += 1;
        page.put((x, y, limit), "SHELLS", LABEL, true);
        for shell in &unit.shells {
            y += 1;
            let text = format!("{} · {}", terminal::safe(&shell.command), shell.status);
            page.link((x, y, limit), &text, TEXT, Intent::Tasks(2));
        }
    }
}

fn saved(page: &mut Page, app: &App, board: &Board, (x, mut y, limit): (usize, usize, usize)) {
    let Some(last) = page.height.checked_sub(1).filter(|last| *last >= y) else {
        return;
    };
    let linked = app.id.is_some();
    if board.saved.is_empty() && (y < last || !linked) {
        page.put((x, y, limit), "Nothing saved yet", SUBDUED, false);
        y += 2;
    }
    let room = page.height.saturating_sub(y);
    let total = board.saved.len();
    let listed = if total * 2 < room {
        total
    } else {
        room.saturating_sub(3) / 2
    };
    for item in board.saved.iter().take(listed) {
        let (text, command) = match item {
            Saved::Scenario(scenario) => (
                format!(
                    "{} · revision {}",
                    terminal::safe(&scenario.label),
                    scenario.revision
                ),
                Command::Files,
            ),
            Saved::File { path, .. } => (terminal::safe(path), Command::Diff),
        };
        page.link((x, y, limit), &text, TEXT, Intent::Run(command));
        y += 2;
    }
    if listed < total && (y < last || !linked) {
        let opens = match board.saved.last() {
            Some(Saved::File { .. }) => Command::Diff,
            _ => Command::Files,
        };
        page.link(
            (x, y, limit),
            &format!("{} more", total - listed),
            INFO,
            Intent::Run(opens),
        );
        y += 2;
    }
    if linked {
        page.link(
            (x, y.min(last), limit),
            "Files and artifacts ›",
            INFO,
            Intent::Run(Command::Files),
        );
    }
}

fn timeline(page: &mut Page, app: &App, board: &Board, chosen: usize, top: usize) {
    let width = page.width;
    let wide = width >= WIDE;
    let list = if wide { 36 } else { width - 1 };
    page.put((2, top + 1, list), "Timeline", TEXT, true);
    if board.units.is_empty() {
        page.put((2, top + 3, list), "No events yet", SUBDUED, false);
        return;
    }
    let bottom = if wide {
        page.height
    } else {
        page.height.saturating_sub(top + 3) / 2 + top + 3
    };
    let room = (bottom.saturating_sub(top + 3) / 4).max(1);
    let first = chosen.saturating_sub(room - 1);
    let mut y = top + 3;
    for (index, unit) in board.units.iter().enumerate().skip(first).take(room) {
        let at = unit
            .started
            .and_then(|ms| i64::try_from(ms).ok())
            .map_or_else(
                || "time not reported".to_owned(),
                |ms| crate::fork::clock(ms, crate::fork::local_offset(ms)),
            );
        if index == chosen {
            for row in y..y + 3 {
                page.canvas.band(1, row, list.saturating_sub(1), SELECTED);
            }
        }
        page.put((2, y, list), "●", outcome(unit), false);
        page.put((4, y, list), &at, SUBDUED, false);
        page.link(
            (4, y + 1, list),
            &terminal::trim_cells(title(unit), list.saturating_sub(4)),
            TEXT,
            Intent::Unit(unit.id.clone()),
        );
        let steps = format!("{} · {}", unit.outcome.word(), plural(unit.steps, "step"));
        page.put((4, y + 2, list), &steps, LABEL, false);
        y += 4;
    }
    let (x, start) = if wide {
        for row in top + 1..page.height {
            page.put((list + 1, row, list + 2), "│", SEPARATOR, false);
        }
        (list + 4, top + 3)
    } else {
        (2, bottom + 1)
    };
    page.link(
        (width.saturating_sub(16), start.saturating_sub(1), width),
        "Open in Focus",
        INFO,
        Intent::Keys(vec![Key::Enter]),
    );
    if app.id.is_some() {
        result(
            page,
            app,
            board.units.get(chosen),
            chosen + 1 >= board.units.len(),
            (x, start, width - 1),
        );
    }
}
