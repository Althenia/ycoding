use crate::style::Color;
use crate::{
    board::{RailRow, SWARM_BUCKETS, rail_rows},
    chrome::{LABEL, small_caps},
    projects::{
        BORDER, Canvas, ERROR, INFO, QUIET, SELECTED, SPINNER, SUCCESS, TEXT, WARNING, truncate,
    },
    session::App,
    terminal::{Frame, Key},
};
use unicode_width::UnicodeWidthStr;

const STEP_MS: u64 = 160;
/// The first width at which the selected Session's detail pane sits beside the list.
const SPLIT: usize = 110;
const OPEN: &str = "Open Session";

#[derive(Default)]
pub(crate) struct Page {
    selected: Option<String>,
}

pub(crate) enum Outcome {
    None,
    Close,
    Open(String),
    Retry,
}

enum Source<'a> {
    Loading,
    Offline,
    Unavailable,
    Empty,
    Chart(Vec<Node<'a>>),
}

struct Node<'a> {
    row: RailRow<'a>,
    parent: Option<usize>,
    children: Vec<usize>,
}

/// The page's panes: the list's and the detail pane's left column and width, and the row the
/// panes end above.
struct Panes {
    top: usize,
    list: (usize, usize),
    detail: Option<(usize, usize)>,
    bottom: usize,
}

enum Hit {
    Entry(usize),
    Open,
}

impl Page {
    pub(crate) fn key(&mut self, app: &App, key: &Key, size: (usize, usize)) -> Outcome {
        let source = source(app);
        let Source::Chart(nodes) = source else {
            return match (key, source) {
                (Key::Escape, _) => Outcome::Close,
                (Key::Char('r'), Source::Unavailable) => Outcome::Retry,
                _ => Outcome::None,
            };
        };
        let selected = self.index(app, &nodes);
        let next = match key {
            Key::Escape => return Outcome::Close,
            Key::Enter => return open(app, &nodes[selected]),
            Key::Up | Key::Char('k') | Key::Wheel { up: true, .. } => selected.saturating_sub(1),
            Key::Down | Key::Char('j') | Key::Wheel { up: false, .. } => {
                (selected + 1).min(nodes.len() - 1)
            }
            Key::Left => nodes[selected].parent.unwrap_or(selected),
            Key::Right => nodes[selected]
                .children
                .first()
                .copied()
                .unwrap_or(selected),
            Key::Home => 0,
            Key::End => nodes.len() - 1,
            Key::Click { row, col } => match hit(app, &nodes, selected, size, *row, *col) {
                Some(Hit::Open) => return open(app, &nodes[selected]),
                Some(Hit::Entry(hit)) if hit == selected => return open(app, &nodes[selected]),
                Some(Hit::Entry(hit)) => hit,
                None => return Outcome::None,
            },
            _ => return Outcome::None,
        };
        self.selected = Some(nodes[next].row.id.to_owned());
        Outcome::None
    }

    fn index(&self, app: &App, nodes: &[Node<'_>]) -> usize {
        [self.selected.as_deref(), app.id.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|id| nodes.iter().position(|node| node.row.id == id))
            .unwrap_or(0)
    }
}

pub(crate) fn render(app: &App, page: &Page, size: (usize, usize), now: u64) -> Frame {
    let (width, height) = size;
    let mut canvas = Canvas::new(size);
    let right = width.saturating_sub(3);
    if width < 24 || height < 8 {
        canvas.text(3.min(width), 0, width, "Team", TEXT, true);
        canvas.text(
            3.min(width),
            1,
            width,
            &truncate(
                "Enlarge the terminal to see the team · esc back",
                width.saturating_sub(3),
            ),
            QUIET,
            false,
        );
        return canvas.frame(None);
    }
    let panes = panes(size);
    let footer = height - 1;
    let state = |canvas: &mut Canvas, lines: &[(&str, Color, bool)], hint: &str| {
        let row = height.saturating_sub(5) / 3;
        let w = (width - 4).min(62);
        let x = (width - w) / 2;
        canvas.sheet((x, row, w, 4), ("", TEXT));
        for y in row..row + 4 {
            canvas.text(x, y, x + w, "▌", lines[0].1, false);
        }
        for (offset, (text, color, bold)) in lines.iter().enumerate() {
            canvas.text(x + 3, row + 1 + offset, x + w - 1, text, *color, *bold);
        }
        canvas.text(3, footer, right, hint, QUIET, false);
    };
    let nodes = match source(app) {
        Source::Loading => {
            state(&mut canvas, &[("Loading team…", QUIET, false)], "esc back");
            return canvas.frame(None);
        }
        Source::Offline => {
            state(
                &mut canvas,
                &[
                    ("Team unavailable", WARNING, true),
                    ("Disconnected from the backend.", QUIET, false),
                ],
                "esc back",
            );
            return canvas.frame(None);
        }
        Source::Unavailable => {
            state(
                &mut canvas,
                &[
                    ("Team unavailable", WARNING, true),
                    ("The Project board could not be read.", QUIET, false),
                ],
                "r retry · esc back",
            );
            return canvas.frame(None);
        }
        Source::Empty => {
            state(
                &mut canvas,
                &[
                    ("No team yet", INFO, true),
                    ("This Session is not part of a Project.", QUIET, false),
                ],
                "esc back",
            );
            return canvas.frame(None);
        }
        Source::Chart(nodes) => nodes,
    };
    if panes.top == 4 {
        activity(&mut canvas, &nodes, width);
    } else {
        let at = canvas.text(3, 0, right, "Team", TEXT, true);
        canvas.text(at, 0, right, &summary(&nodes, right - at), QUIET, false);
    }
    let selected = page.index(app, &nodes);
    let tick = app
        .settings
        .animations()
        .then_some((now / STEP_MS) as usize);
    list(&mut canvas, app, &nodes, selected, &panes, tick);
    let node = &nodes[selected];
    let current = app.id.as_deref() == Some(node.row.id);
    let alert = alert(&node.row);
    if let Some(pane) = panes.detail {
        detail(&mut canvas, app, &nodes, selected, pane, &panes, tick);
    } else {
        let title = crate::terminal::safe(node.row.title);
        let mut meta = format!("{} · {}", node.row.role, node.row.state);
        if current {
            meta.push_str(" · current Session");
        }
        canvas.text(3, height - 3, right, &format!("▸ {title}"), TEXT, true);
        let at = canvas.text(3, height - 2, right, &meta, QUIET, false);
        if let Some(text) = node.row.detail {
            canvas.text(
                at,
                height - 2,
                right,
                &format!(" · {}", crate::terminal::safe(text)),
                alert,
                false,
            );
        }
    }
    let openable = node.row.bucket != "blocked";
    let hint = [
        "↑↓ move · ← parent · → child · enter open · esc back",
        "↑↓ move · enter open · esc back",
        "enter open · esc back",
        "esc back",
    ]
    .into_iter()
    .map(|hint| {
        if openable {
            hint.to_owned()
        } else {
            hint.replace("enter open · ", "")
        }
    })
    .find(|hint| hint.width() <= right - 3)
    .unwrap_or_default();
    canvas.text(3, footer, right, &hint, QUIET, false);
    canvas.frame(None)
}

fn panes((width, height): (usize, usize)) -> Panes {
    if width >= SPLIT {
        let list = (width - 6) / 2;
        let x = 2 + list + 2;
        Panes {
            top: if height >= 24 { 4 } else { 2 },
            list: (2, list),
            detail: Some((x, width - 2 - x)),
            bottom: height - 1,
        }
    } else {
        Panes {
            top: 2,
            list: (2, width - 4),
            detail: None,
            bottom: height - 3,
        }
    }
}

/// Each node's first row below the list heading and its height: the title row, the role row and
/// the reported question or blocker, with a blank row when there is no detail.
fn entries(nodes: &[Node<'_>]) -> Vec<(usize, usize)> {
    let mut at = 0;
    nodes
        .iter()
        .map(|node| {
            let rows = 2 + usize::from(node.row.detail.is_some());
            let entry = (at, rows);
            at += 3;
            entry
        })
        .collect()
}

fn scroll(entries: &[(usize, usize)], selected: usize, viewport: usize) -> usize {
    let (top, rows) = entries[selected];
    (top + rows).saturating_sub(viewport).min(top)
}

/// The column of a node's state glyph: three cells further in per level, up to the depth that
/// still leaves its title room.
fn glyph_column(left: usize, room: usize, depth: usize) -> usize {
    left + 3 * depth.min(room.saturating_sub(14) / 3)
}

fn alert(row: &RailRow<'_>) -> Color {
    if matches!(row.bucket, "waiting" | "failed" | "blocked") {
        WARNING
    } else {
        QUIET
    }
}

/// The open action the detail pane offers for a node: none for the current Session or a blocked
/// request.
fn action(app: &App, node: &Node<'_>) -> Option<&'static str> {
    (node.row.bucket != "blocked" && app.id.as_deref() != Some(node.row.id)).then_some(OPEN)
}

/// Draws the Session list: a `panel` sheet whose small-caps heading sits over a hairline, then
/// one entry per node in reading order, indented by depth on `├─`/`└─` twigs and a `│` rail,
/// with the selected entry on the raised band behind a cobalt `▌`.
fn list(
    canvas: &mut Canvas,
    app: &App,
    nodes: &[Node<'_>],
    selected: usize,
    panes: &Panes,
    tick: Option<usize>,
) {
    let (x, width) = panes.list;
    let (left, right) = (x + 2, x + width - 2);
    canvas.sheet((x, panes.top, width, panes.bottom - panes.top), ("", TEXT));
    canvas.text(
        left,
        panes.top,
        right,
        &small_caps("sessions"),
        LABEL,
        false,
    );
    canvas.text(
        left,
        panes.top + 1,
        right,
        &"─".repeat(right - left),
        BORDER,
        false,
    );
    let top = panes.top + 2;
    let viewport = panes.bottom.saturating_sub(top);
    let entries = entries(nodes);
    let scroll = scroll(&entries, selected, viewport);
    let shown = |offset: usize| (scroll..scroll + viewport).contains(&offset);
    let column = |index: usize| glyph_column(left, right - left, nodes[index].row.depth);
    let (start, rows) = entries[selected];
    for offset in start..start + rows {
        if shown(offset) {
            canvas.band(x, top + offset - scroll, width, SELECTED);
            canvas.text(x, top + offset - scroll, right, "▌", INFO, false);
        }
    }
    for (index, node) in nodes.iter().enumerate() {
        let Some(parent) = node.parent else {
            continue;
        };
        let rail = column(parent);
        let siblings = &nodes[parent].children;
        let at = siblings
            .iter()
            .position(|child| *child == index)
            .unwrap_or(0);
        let from = at
            .checked_sub(1)
            .map_or(entries[parent].0, |before| entries[siblings[before]].0);
        for offset in from + 1..entries[index].0 {
            if shown(offset) {
                canvas.text(rail, top + offset - scroll, right, "│", BORDER, false);
            }
        }
        if shown(entries[index].0) {
            let twig = if at + 1 == siblings.len() {
                "└─"
            } else {
                "├─"
            };
            canvas.text(
                rail,
                top + entries[index].0 - scroll,
                right,
                twig,
                BORDER,
                false,
            );
        }
    }
    for (index, node) in nodes.iter().enumerate() {
        let (offset, rows) = entries[index];
        let glyph = column(index);
        let text = glyph + 2;
        let (symbol, ink) = state_glyph(&node.row, tick);
        let current = app.id.as_deref() == Some(node.row.id);
        if shown(offset) {
            let y = top + offset - scroll;
            canvas.text(glyph, y, right, symbol, ink, false);
            let word = node.row.state;
            let room = right.saturating_sub(text);
            let keeps = room >= word.width() + 1 + 8;
            let end = if keeps {
                right - word.width() - 1
            } else {
                right
            };
            let title = crate::terminal::safe(node.row.title);
            canvas.text(text, y, end, &truncate(&title, end - text), TEXT, current);
            if keeps {
                canvas.text(right - word.width(), y, right, word, ink, false);
            }
        }
        if shown(offset + 1) {
            let mut meta = node.row.role.to_owned();
            if current {
                meta.push_str(" · current Session");
            }
            canvas.text(
                text,
                top + offset + 1 - scroll,
                right,
                &truncate(&meta, right.saturating_sub(text)),
                QUIET,
                false,
            );
        }
        if let Some(detail) = node.row.detail.filter(|_| rows > 2 && shown(offset + 2)) {
            canvas.text(
                text,
                top + offset + 2 - scroll,
                right,
                &truncate(&crate::terminal::safe(detail), right.saturating_sub(text)),
                alert(&node.row),
                false,
            );
        }
    }
    if nodes.len() == 1 && shown(3) {
        canvas.text(
            left,
            top + 3 - scroll,
            right,
            "No subagents, supervisors or members yet",
            QUIET,
            false,
        );
    }
}

/// Draws the selected Session's detail pane: its glyph, bold title and state word over a
/// hairline with the open action at the right, its labelled role, state and parent, the reported
/// question or blocker, and the Sessions beneath it.
fn detail(
    canvas: &mut Canvas,
    app: &App,
    nodes: &[Node<'_>],
    selected: usize,
    (x, width): (usize, usize),
    panes: &Panes,
    tick: Option<usize>,
) {
    let bottom = panes.bottom;
    let (left, right) = (x + 2, x + width - 2);
    canvas.sheet((x, panes.top, width, bottom - panes.top), ("", TEXT));
    let node = &nodes[selected];
    let (symbol, ink) = state_glyph(&node.row, tick);
    let current = app.id.as_deref() == Some(node.row.id);
    let tail = action(app, node).or(current.then_some("current Session"));
    let end = tail.map_or(right, |tail| right.saturating_sub(tail.width() + 2));
    canvas.text(left, panes.top, end, symbol, ink, false);
    let title = crate::terminal::safe(node.row.title);
    let word = format!("  {}", node.row.state);
    let at = canvas.text(
        left + 2,
        panes.top,
        end,
        &truncate(&title, end.saturating_sub(left + 2 + word.width())),
        TEXT,
        true,
    );
    canvas.text(at, panes.top, end, &word, ink, false);
    match tail {
        Some(OPEN) => {
            canvas.text(right - OPEN.width(), panes.top, right, OPEN, INFO, true);
        }
        Some(tail) => {
            canvas.text(right - tail.width(), panes.top, right, tail, QUIET, false);
        }
        None => {}
    }
    canvas.text(
        left,
        panes.top + 1,
        right,
        &"─".repeat(right - left),
        BORDER,
        false,
    );
    let parent = node
        .parent
        .map(|parent| crate::terminal::safe(nodes[parent].row.title));
    let mut at = left;
    for (label, value) in [
        ("role", Some(node.row.role.to_owned())),
        ("state", Some(node.row.state.to_owned())),
        ("parent", parent),
    ] {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            continue;
        };
        let label = small_caps(label);
        if at + label.width() + 2 + value.width() > right {
            break;
        }
        let next = canvas.text(at, panes.top + 3, right, &label, LABEL, false);
        at = canvas.text(next + 2, panes.top + 3, right, &value, TEXT, false) + 3;
    }
    let mut row = panes.top + 5;
    if bottom >= panes.top + 16 && attention(nodes).next().is_some() {
        canvas.text(
            left,
            row,
            right,
            &small_caps("needs attention"),
            WARNING,
            true,
        );
        for index in attention(nodes).take(4) {
            row += 1;
            let issue = &nodes[index].row;
            let (mark, color) = state_glyph(issue, tick);
            canvas.band(left, row, right - left, crate::chrome::BAND);
            let title = crate::terminal::safe(issue.title);
            let detail = crate::terminal::safe(issue.detail.unwrap_or(issue.state));
            let at = canvas.text(left, row, right, &format!("{mark} "), color, true);
            let at = canvas.text(
                at,
                row,
                right,
                &truncate(&title, (right - left) / 3),
                TEXT,
                true,
            );
            canvas.text(
                at + 2,
                row,
                right,
                &truncate(&detail, right.saturating_sub(at + 2)),
                color,
                false,
            );
        }
        row += 2;
    }
    if let Some(text) = node.row.detail {
        let label = match node.row.bucket {
            "waiting" => "pending question",
            "blocked" => "blocked request",
            _ => "detail",
        };
        canvas.text(left, row, right, &small_caps(label), LABEL, false);
        for line in crate::rail::words(&crate::terminal::safe(text), right - left)
            .iter()
            .take(4)
        {
            row += 1;
            canvas.text(left, row, right, line, alert(&node.row), false);
        }
        row += 2;
    }
    if row >= bottom {
        return;
    }
    canvas.text(left, row, right, &small_caps("beneath"), LABEL, false);
    if node.children.is_empty() {
        canvas.text(left, row + 1, right, "No Sessions beneath it", QUIET, false);
        return;
    }
    for (index, child) in node.children.iter().enumerate() {
        let y = row + 1 + index;
        if y >= bottom {
            break;
        }
        let child = &nodes[*child].row;
        let (symbol, ink) = state_glyph(child, tick);
        canvas.text(left, y, right, symbol, ink, false);
        let word = child.state;
        let end = right.saturating_sub(word.width() + 1);
        let title = crate::terminal::safe(child.title);
        canvas.text(
            left + 2,
            y,
            end,
            &truncate(&title, end - left - 2),
            TEXT,
            false,
        );
        canvas.text(right - word.width(), y, right, word, ink, false);
    }
}

fn hit(
    app: &App,
    nodes: &[Node<'_>],
    selected: usize,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<Hit> {
    if size.0 < 24 || size.1 < 8 {
        return None;
    }
    let panes = panes(size);
    if let Some((x, width)) = panes.detail {
        if panes.bottom >= panes.top + 16
            && (x + 2..x + width - 2).contains(&col)
            && let Some(offset) = row.checked_sub(panes.top + 6)
            && let Some(index) = attention(nodes).take(4).nth(offset)
        {
            return Some(Hit::Entry(index));
        }
        let right = x + width - 2;
        if row == panes.top
            && let Some(action) = action(app, &nodes[selected])
            && (right - action.width()..right).contains(&col)
        {
            return Some(Hit::Open);
        }
    }
    let (x, width) = panes.list;
    let top = panes.top + 2;
    if !(top..panes.bottom).contains(&row) || !(x..x + width).contains(&col) {
        return None;
    }
    let entries = entries(nodes);
    let offset = row - top + scroll(&entries, selected, panes.bottom - top);
    entries
        .iter()
        .position(|(start, rows)| (*start..start + rows).contains(&offset))
        .map(Hit::Entry)
}

fn source(app: &App) -> Source<'_> {
    if !app.online {
        return Source::Offline;
    }
    let swarm = app
        .rail_swarm
        .as_ref()
        .filter(|swarm| app.id.as_deref() == Some(swarm.owner.as_str()));
    let Some(swarm) = swarm else {
        return if app.project_membership_read() {
            Source::Empty
        } else {
            Source::Loading
        };
    };
    if swarm.data.is_null() {
        return if swarm.dirty || swarm.read.is_some() {
            Source::Loading
        } else {
            Source::Unavailable
        };
    }
    let rows = rail_rows(&swarm.data);
    if rows.is_empty() {
        return Source::Unavailable;
    }
    let mut nodes = Vec::<Node>::with_capacity(rows.len());
    let mut path = Vec::<usize>::new();
    for row in rows {
        path.truncate(row.depth);
        let parent = path.last().copied();
        let index = nodes.len();
        if let Some(parent) = parent {
            nodes[parent].children.push(index);
        }
        path.push(index);
        nodes.push(Node {
            row,
            parent,
            children: Vec::new(),
        });
    }
    Source::Chart(nodes)
}

fn open(app: &App, node: &Node<'_>) -> Outcome {
    if node.row.bucket == "blocked" {
        return Outcome::None;
    }
    if app.id.as_deref() == Some(node.row.id) {
        return Outcome::Close;
    }
    Outcome::Open(node.row.id.to_owned())
}

fn activity(canvas: &mut Canvas, nodes: &[Node<'_>], width: usize) {
    let sessions = nodes
        .iter()
        .filter(|node| node.row.bucket != "blocked")
        .count();
    let buckets = std::iter::once("sessions").chain(SWARM_BUCKETS);
    let columns = SWARM_BUCKETS.len() + 1;
    for (i, bucket) in buckets.enumerate() {
        let x = 2 + (width - 3) * i / columns;
        let right = 1 + (width - 3) * (i + 1) / columns;
        let count = if i == 0 {
            sessions
        } else {
            nodes
                .iter()
                .filter(|node| node.row.bucket == bucket)
                .count()
        };
        let ink = match bucket {
            _ if count == 0 => LABEL,
            "sessions" => TEXT,
            "waiting" => WARNING,
            "failed" | "blocked" => ERROR,
            "running" => INFO,
            "finished" => SUCCESS,
            _ => QUIET,
        };
        canvas.sheet((x, 0, right - x, 3), ("", TEXT));
        let noun = if i == 0 && count == 1 {
            "session"
        } else {
            bucket
        };
        canvas.text(x + 1, 1, right, &format!("{count} {noun}"), ink, count > 0);
        let span = right - x - 2;
        let total = if bucket == "blocked" {
            nodes.len()
        } else {
            sessions
        };
        let filled = (span * count).div_ceil(total.max(1));
        canvas.text(x + 1, 2, right, &"━".repeat(filled), ink, false);
        canvas.text(
            x + 1 + filled,
            2,
            right,
            &"─".repeat(span - filled),
            BORDER,
            false,
        );
    }
}

fn attention<'a>(nodes: &'a [Node<'_>]) -> impl Iterator<Item = usize> + 'a {
    nodes.iter().enumerate().filter_map(|(index, node)| {
        matches!(node.row.bucket, "waiting" | "failed" | "blocked").then_some(index)
    })
}

fn summary(nodes: &[Node<'_>], room: usize) -> String {
    let sessions = nodes
        .iter()
        .filter(|node| node.row.bucket != "blocked")
        .count();
    let noun = if sessions == 1 { "session" } else { "sessions" };
    let parts = std::iter::once(format!("{sessions} {noun}"))
        .chain(SWARM_BUCKETS.into_iter().filter_map(|bucket| {
            let count = nodes
                .iter()
                .filter(|node| node.row.bucket == bucket)
                .count();
            (count > 0).then(|| format!("{count} {bucket}"))
        }))
        .collect::<Vec<_>>();
    (1..=parts.len())
        .rev()
        .map(|count| {
            let mut items = parts[..count].to_vec();
            if count < parts.len() {
                items.push(format!("+{}", parts.len() - count));
            }
            format!(" · {}", items.join(" · "))
        })
        .find(|text| text.width() <= room)
        .unwrap_or_default()
}

fn state_glyph(row: &RailRow<'_>, tick: Option<usize>) -> (&'static str, Color) {
    match row.state {
        "running" | "starting" => (
            tick.map_or("●", |tick| SPINNER[tick % SPINNER.len()]),
            SUCCESS,
        ),
        "supervising" => ("⋯", INFO),
        "cancelling" => ("⋯", QUIET),
        "waiting" => ("?", WARNING),
        "completed" => ("✓", SUCCESS),
        "failed" | "lost" | "blocked" => (if row.state == "blocked" { "!" } else { "✗" }, ERROR),
        _ => ("○", QUIET),
    }
}
