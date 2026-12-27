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
    if app.sheets.view == View::Board && width >= 32 && app.id.is_some() {
        let sessions_at = width.saturating_sub(22);
        if let Some(title) = crate::atelier::title_of(app) {
            page.put((1, top, sessions_at.saturating_sub(2)), &title, TEXT, true);
        }
        page.link(
            (sessions_at, top, width),
            "▦ Sessions",
            INFO,
            Intent::Run(Command::Sessions),
        );
    }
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
        column(
            page,
            app,
            board,
            chosen,
            shown,
            (1, top + 3, width.saturating_sub(1)),
        );
        return;
    }
    let first = width * 28 / 100;
    let third = width - (width * 22 / 100).max(24);
    for (index, (from, to)) in [(1, first), (first + 2, third), (third + 2, width - 1)]
        .into_iter()
        .enumerate()
    {
        page.canvas.sheet(
            (
                from.saturating_sub(1),
                top + 1,
                to + 1 - from,
                page.height.saturating_sub(top + 1),
            ),
            ("", TEXT),
        );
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
    let width = limit.saturating_sub(x);
    let room = page.height.saturating_sub(y);
    if room == 0 || width < 2 {
        return;
    }
    let wrapped = |(index, unit): (usize, &Unit)| {
        (
            index,
            wrap(&terminal::trim_cells(title(unit), width * room), width),
        )
    };
    let mut visible = Vec::new();
    let mut used = 0;
    for (index, lines) in board
        .units
        .iter()
        .enumerate()
        .take(chosen + 1)
        .rev()
        .map(wrapped)
    {
        if used > 0 && used + lines.len() > room {
            break;
        }
        used += lines.len() + 1;
        visible.push((index, lines));
        if used >= room {
            break;
        }
    }
    let mut row = y;
    let following = board.units.iter().enumerate().skip(chosen + 1).map(wrapped);
    for (index, lines) in visible.into_iter().rev().chain(following) {
        let unit = &board.units[index];
        let ink = if index == chosen { TEXT } else { SUBDUED };
        for line in lines {
            if row >= page.height {
                return;
            }
            if index == chosen {
                page.canvas.band(x, row, width, SELECTED);
            }
            page.link((x, row, limit), &line, ink, Intent::Unit(unit.id.clone()));
            row += 1;
        }
        row += 1;
        if row >= page.height {
            break;
        }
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
    let width = limit.saturating_sub(x);
    let lines = crate::rail::side::live_summary(app, width);
    if lines.is_empty() {
        return false;
    }
    crate::live::draw_summary(
        &mut page.canvas,
        &mut page.spots,
        lines,
        (x, y, width, page.height),
    );
    true
}

fn result(
    page: &mut Page,
    app: &App,
    unit: Option<&Unit>,
    latest: bool,
    (x, mut y, limit): (usize, usize, usize),
) {
    if app.sheets.view == View::Timeline
        && let Some(unit) = unit
    {
        let width = limit.saturating_sub(x).max(2);
        let room = page.height.saturating_sub(y + 2).max(1);
        for line in wrap(&terminal::trim_cells(title(unit), width * room), width)
            .into_iter()
            .take(room)
        {
            page.put((x, y, limit), &line, TEXT, true);
            y += 1;
        }
    }
    if latest && running_work(page, app, (x, y, limit)) {
        return;
    }
    let Some(unit) = unit else {
        page.put((x, y, limit), "No result yet", SUBDUED, false);
        return;
    };
    if app.sheets.view != View::Timeline {
        page.put((x, y, limit), title(unit), TEXT, true);
        y += 1;
    }
    let steps = format!("{} · {}", unit.outcome.word(), plural(unit.steps, "step"));
    page.put((x, y, limit), &steps, outcome(unit), false);
    y += 2;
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
        .flat_map(|line| wrap(&terminal::safe(line), limit.saturating_sub(x).max(2)))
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

pub(crate) fn saved_selection(app: &App, board: &Board) -> Option<usize> {
    if app.sheets.view != View::Board
        || app.sheets.column != 2
        || !matches!(
            board.saved.first(),
            Some(Saved::Scenario(_) | Saved::Document(_))
        )
    {
        return None;
    }
    Some(match app.sheets.focus {
        Some(crate::sheet::Key::Saved(index)) => index.min(board.saved.len() - 1),
        _ => 0,
    })
}

fn saved_intent(index: usize, item: &Saved) -> Intent {
    match item {
        Saved::Scenario(row) => Intent::Scenario(index, Box::new(row.clone())),
        Saved::Document(file) => Intent::Document(index, Box::new(file.clone())),
        Saved::File { .. } => Intent::Run(Command::Diff),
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
    let selection = saved_selection(app, board);
    let start = (selection.unwrap_or_default() + 1)
        .saturating_sub(listed)
        .min(total - listed);
    let visible = &board.saved[start..start + listed];
    let titles = crate::answer::saved_titles(
        app,
        visible
            .iter()
            .enumerate()
            .filter_map(|(index, item)| match item {
                Saved::Scenario(row) => Some((index, row)),
                _ => None,
            }),
    );
    for (offset, item) in visible.iter().enumerate() {
        let index = start + offset;
        let (text, detail) = match item {
            Saved::Scenario(scenario) => {
                let revision = format!(
                    "{} · revision {}",
                    terminal::safe(&scenario.label),
                    scenario.revision
                );
                match titles.get(&offset) {
                    Some(title) => (format!("◇ {title}"), Some(revision)),
                    None => (revision, None),
                }
            }
            Saved::Document(file) => (
                format!("▤ {}", terminal::safe(&file.name)),
                Some(terminal::safe(file.source())),
            ),
            Saved::File { path, .. } => (terminal::safe(path), None),
        };
        let ink = if selection == Some(index) { INFO } else { TEXT };
        let intent = saved_intent(index, item);
        page.link((x, y, limit), &text, ink, intent.clone());
        if let Some(detail) = detail {
            page.link((x, y + 1, limit), &detail, SUBDUED, intent);
        }
        y += 2;
    }
    if listed < total && (y < last || !linked) {
        let visible = start..start + listed;
        let mut hidden = board
            .saved
            .iter()
            .enumerate()
            .filter(|(index, _)| !visible.contains(index));
        let (index, item) = hidden
            .clone()
            .next_back()
            .filter(|(_, item)| matches!(item, Saved::File { .. }))
            .or_else(|| hidden.next())
            .expect("the remainder is nonempty");
        page.link(
            (x, y, limit),
            &format!("{} more", total - listed),
            INFO,
            saved_intent(index, item),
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
    let list = if wide {
        (width * 31 / 100).clamp(36, 52)
    } else {
        width.saturating_sub(1)
    };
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
        if index + 1 < board.units.len().min(first + room) {
            for at in y + 1..y + 4 {
                page.put((2, at, list), "│", SEPARATOR, false);
            }
        }
        let when = format!(
            "{at} · {} · {}",
            unit.outcome.word(),
            plural(unit.steps, "step")
        );
        page.put((4, y, list), &when, SUBDUED, false);
        page.link(
            (4, y + 1, list),
            &terminal::trim_cells(title(unit), list.saturating_sub(4)),
            TEXT,
            Intent::Unit(unit.id.clone()),
        );
        page.link(
            (4, y + 2, list),
            unit.preview(),
            LABEL,
            Intent::Unit(unit.id.clone()),
        );
        y += 4;
    }
    let (x, start) = if wide {
        page.canvas.sheet(
            (
                list + 2,
                top + 1,
                width.saturating_sub(list + 3),
                page.height.saturating_sub(top + 1),
            ),
            ("", TEXT),
        );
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
            (x, start, width.saturating_sub(1)),
        );
    }
}
