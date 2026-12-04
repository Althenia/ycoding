use crate::{
    board::{RailRow, SWARM_BUCKETS, rail_rows},
    projects::{
        BORDER, Canvas, ERROR, FOCUSED, FOCUSED_TEXT, INFO, QUIET, SPINNER, SUCCESS, TEXT, WARNING,
        truncate,
    },
    session::App,
    terminal::{Frame, Key},
};
use crossterm::style::Color;
use std::collections::BTreeMap;
use unicode_width::UnicodeWidthStr;

const STEP_MS: u64 = 160;
const GAP: usize = 2;
const MAX_COLUMN: usize = 30;
const MIN_COLUMN: usize = 16;
const TOP: usize = 2;
const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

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

struct Card {
    x: usize,
    y: usize,
    width: usize,
}

struct Layout {
    outline: bool,
    cards: Vec<Card>,
    grid: BTreeMap<(usize, usize), u8>,
    edges: Vec<(usize, Vec<(usize, usize)>)>,
    height: usize,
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
            Key::Click { row, col } => {
                let Some(hit) = hit(&nodes, selected, size, *row, *col) else {
                    return Outcome::None;
                };
                if hit == selected {
                    return open(app, &nodes[selected]);
                }
                hit
            }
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
        canvas.text(3.min(width), 0, width, "Swarm", TEXT, true);
        canvas.text(
            3.min(width),
            1,
            width,
            &truncate(
                "Enlarge the terminal to see the swarm · esc back",
                width.saturating_sub(3),
            ),
            QUIET,
            false,
        );
        return canvas.frame(None);
    }
    let at = canvas.text(3, 0, right, "Swarm", TEXT, true);
    let footer = height - 1;
    let state = |canvas: &mut Canvas, lines: &[(&str, Color, bool)], hint: &str| {
        for (row, (text, color, bold)) in lines.iter().enumerate() {
            canvas.text(3, TOP + row, right, text, *color, *bold);
        }
        canvas.text(3, footer, right, hint, QUIET, false);
    };
    let nodes = match source(app) {
        Source::Loading => {
            state(&mut canvas, &[("Loading swarm…", QUIET, false)], "esc back");
            return canvas.frame(None);
        }
        Source::Offline => {
            state(
                &mut canvas,
                &[
                    ("Swarm unavailable", WARNING, true),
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
                    ("Swarm unavailable", WARNING, true),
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
                    ("No swarm", INFO, true),
                    ("This Session is not part of a Project.", QUIET, false),
                ],
                "esc back",
            );
            return canvas.frame(None);
        }
        Source::Chart(nodes) => nodes,
    };
    canvas.text(at, 0, right, &summary(&nodes, right - at), QUIET, false);
    let selected = page.index(app, &nodes);
    let layout = layout(&nodes, width);
    let viewport = height - 4 - TOP;
    let scroll = scroll(&layout, selected, viewport);
    let animated = app.settings.animations();
    let tick = (now / STEP_MS) as usize;
    let live = layout
        .edges
        .iter()
        .filter(|(child, _)| nodes[*child].row.bucket == "running")
        .flat_map(|(_, cells)| {
            let pulse = tick % (cells.len() + 3);
            cells.iter().enumerate().filter_map(move |(index, cell)| {
                (!animated || index == pulse || index + 1 == pulse).then_some(*cell)
            })
        })
        .collect::<std::collections::BTreeSet<_>>();
    let visible = |y: usize| (scroll..scroll + viewport).contains(&y);
    for (&(x, y), &mask) in &layout.grid {
        if visible(y) {
            let ink = if live.contains(&(x, y)) {
                SUCCESS
            } else {
                BORDER
            };
            canvas.text(x, TOP + y - scroll, width, glyph(mask), ink, false);
        }
    }
    for (index, (node, card)) in nodes.iter().zip(&layout.cards).enumerate() {
        let rows = if layout.outline { 1 } else { 2 };
        let chosen = index == selected;
        let limit = (card.x + card.width).min(right);
        for offset in 0..rows {
            if chosen && visible(card.y + offset) {
                canvas.band(
                    card.x,
                    TOP + card.y + offset - scroll,
                    limit - card.x,
                    FOCUSED,
                );
            }
        }
        if !visible(card.y) {
            continue;
        }
        let y = TOP + card.y - scroll;
        let (symbol, color) = state_glyph(&node.row, animated.then_some(tick));
        let ink = |color| if chosen { FOCUSED_TEXT } else { color };
        if chosen {
            canvas.text(card.x, y, limit, "▸", FOCUSED_TEXT, false);
        }
        canvas.text(card.x + 1, y, limit, symbol, ink(color), false);
        let current = app.id.as_deref() == Some(node.row.id);
        let title = crate::terminal::safe(node.row.title);
        let meta = format!("{} · {}", node.row.role, node.row.state);
        if layout.outline {
            let room = limit.saturating_sub(card.x + 3);
            let fits = |least: usize| {
                [meta.as_str(), node.row.state]
                    .into_iter()
                    .find(|tail| tail.width() + 1 + least <= room)
            };
            let tail = fits(title.width()).or_else(|| fits(8)).unwrap_or("");
            let end = limit.saturating_sub(tail.width() + usize::from(!tail.is_empty()));
            canvas.text(
                card.x + 3,
                y,
                end,
                &truncate(&title, end - card.x - 3),
                ink(TEXT),
                current,
            );
            canvas.text(limit - tail.width(), y, limit, tail, ink(QUIET), false);
            continue;
        }
        canvas.text(
            card.x + 3,
            y,
            limit,
            &truncate(&title, limit - card.x - 3),
            ink(TEXT),
            current,
        );
        if visible(card.y + 1) {
            let room = limit - card.x - 3;
            let meta = if meta.width() <= room {
                meta.as_str()
            } else {
                node.row.state
            };
            canvas.text(
                card.x + 3,
                y + 1,
                limit,
                &truncate(meta, room),
                ink(QUIET),
                false,
            );
        }
    }
    if nodes.len() == 1 {
        canvas.text(
            3,
            TOP + 3,
            right,
            "No subagents, supervisors or members yet",
            QUIET,
            false,
        );
    }
    let node = &nodes[selected];
    canvas.text(
        3,
        height - 3,
        right,
        &format!("▸ {}", crate::terminal::safe(node.row.title)),
        TEXT,
        true,
    );
    let mut detail = format!("{} · {}", node.row.role, node.row.state);
    if app.id.as_deref() == Some(node.row.id) {
        detail.push_str(" · current Session");
    }
    let at = canvas.text(3, height - 2, right, &detail, QUIET, false);
    if let Some(text) = node.row.detail {
        canvas.text(
            at,
            height - 2,
            right,
            &format!(" · {}", crate::terminal::safe(text)),
            if matches!(node.row.bucket, "waiting" | "failed" | "blocked") {
                WARNING
            } else {
                QUIET
            },
            false,
        );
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

fn glyph(mask: u8) -> &'static str {
    match mask {
        m if m == UP | DOWN | LEFT | RIGHT => "┼",
        m if m == UP | DOWN | RIGHT => "├",
        m if m == UP | DOWN | LEFT => "┤",
        m if m == DOWN | LEFT | RIGHT => "┬",
        m if m == UP | LEFT | RIGHT => "┴",
        m if m == DOWN | RIGHT => "┌",
        m if m == DOWN | LEFT => "┐",
        m if m == UP | RIGHT => "└",
        m if m == UP | LEFT => "┘",
        m if m & (LEFT | RIGHT) != 0 && m & (UP | DOWN) == 0 => "─",
        _ => "│",
    }
}

fn scroll(layout: &Layout, selected: usize, viewport: usize) -> usize {
    let card = &layout.cards[selected];
    let bottom = card.y + if layout.outline { 1 } else { 2 };
    bottom
        .saturating_sub(viewport)
        .min(layout.height.saturating_sub(viewport))
}

fn hit(
    nodes: &[Node<'_>],
    selected: usize,
    (width, height): (usize, usize),
    row: usize,
    col: usize,
) -> Option<usize> {
    if width < 24 || height < 8 || row < TOP || row >= height - 4 {
        return None;
    }
    let layout = layout(nodes, width);
    let y = row - TOP + scroll(&layout, selected, height - 4 - TOP);
    let rows = if layout.outline { 1 } else { 2 };
    layout.cards.iter().position(|card| {
        (card.y..card.y + rows).contains(&y) && (card.x..card.x + card.width).contains(&col)
    })
}

fn layout(nodes: &[Node<'_>], width: usize) -> Layout {
    let roots = (0..nodes.len())
        .filter(|index| nodes[*index].parent.is_none())
        .collect::<Vec<_>>();
    let total = roots
        .iter()
        .map(|root| columns(nodes, *root))
        .sum::<usize>();
    let column = ((width - 4) / total).saturating_sub(GAP).min(MAX_COLUMN);
    let mut layout = Layout {
        outline: column < MIN_COLUMN,
        cards: (0..nodes.len())
            .map(|_| Card {
                x: 0,
                y: 0,
                width: 0,
            })
            .collect(),
        grid: BTreeMap::new(),
        edges: Vec::new(),
        height: 0,
    };
    if layout.outline {
        let deepest = width.saturating_sub(17) / 3;
        for (index, node) in nodes.iter().enumerate() {
            let x = 3 + 3 * node.row.depth.min(deepest);
            layout.cards[index] = Card {
                x,
                y: index,
                width: width - 3 - x,
            };
            if let Some(parent) = node.parent {
                let rail = layout.cards[parent].x + 1;
                layout.edge(
                    index,
                    &[(rail, parent + 1), (rail, index), (rail + 1, index)],
                );
            }
        }
        layout.height = nodes.len();
        return layout;
    }
    let chart = total * (column + GAP) - GAP;
    let mut start = 3 + (width - 6 - chart) / 2;
    for root in roots {
        place(nodes, root, start, 0, column, &mut layout);
        start += columns(nodes, root) * (column + GAP);
    }
    layout
}

fn columns(nodes: &[Node<'_>], index: usize) -> usize {
    let children = &nodes[index].children;
    let branches = children
        .iter()
        .filter(|child| !nodes[**child].children.is_empty())
        .map(|child| columns(nodes, *child))
        .sum::<usize>();
    if branches == 0 {
        return 1;
    }
    branches
        + usize::from(
            children
                .iter()
                .any(|child| nodes[*child].children.is_empty()),
        )
}

fn place(
    nodes: &[Node<'_>],
    index: usize,
    left: usize,
    y: usize,
    column: usize,
    layout: &mut Layout,
) {
    let span = columns(nodes, index) * (column + GAP) - GAP;
    let children = &nodes[index].children;
    let (leaves, branches): (Vec<usize>, Vec<usize>) = children
        .iter()
        .partition(|child| nodes[**child].children.is_empty());
    let x = if branches.is_empty() {
        left
    } else {
        left + (span - column) / 2
    };
    layout.cards[index] = Card {
        x,
        y,
        width: column,
    };
    layout.height = layout.height.max(y + 2);
    let anchor = x + 1;
    if branches.is_empty() {
        stack(&leaves, anchor, y + 2, &[(anchor, y + 2)], column, layout);
        return;
    }
    let bus = y + 3;
    let mut at = left;
    if !leaves.is_empty() {
        let rail = at + 1;
        stack(
            &leaves,
            rail,
            y + 4,
            &[(anchor, y + 2), (anchor, bus), (rail, bus)],
            column,
            layout,
        );
        at += column + GAP;
    }
    for child in branches {
        place(nodes, child, at, y + 5, column, layout);
        let drop = layout.cards[child].x + 1;
        layout.edge(
            child,
            &[(anchor, y + 2), (anchor, bus), (drop, bus), (drop, y + 4)],
        );
        at += columns(nodes, child) * (column + GAP);
    }
}

fn stack(
    leaves: &[usize],
    rail: usize,
    top: usize,
    lead: &[(usize, usize)],
    column: usize,
    layout: &mut Layout,
) {
    for (offset, leaf) in leaves.iter().enumerate() {
        let y = top + 1 + 2 * offset;
        layout.cards[*leaf] = Card {
            x: rail + 2,
            y,
            width: column - 3,
        };
        layout.height = layout.height.max(y + 2);
        let points = lead
            .iter()
            .copied()
            .chain([(rail, top), (rail, y), (rail + 1, y)])
            .collect::<Vec<_>>();
        layout.edge(*leaf, &points);
    }
}

impl Layout {
    fn edge(&mut self, child: usize, points: &[(usize, usize)]) {
        let mut cells: Vec<(usize, usize)> = Vec::new();
        for pair in points.windows(2) {
            let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
            let segment: Vec<(usize, usize)> = if x0 == x1 {
                range(y0, y1).map(|y| (x0, y)).collect()
            } else {
                range(x0, x1).map(|x| (x, y0)).collect()
            };
            for cell in segment {
                if cells.last() != Some(&cell) {
                    cells.push(cell);
                }
            }
        }
        if let Some(first) = cells.first() {
            *self.grid.entry(*first).or_default() |= UP;
        }
        for pair in cells.windows(2) {
            let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
            let (from, to) = match (x1.cmp(&x0), y1.cmp(&y0)) {
                (std::cmp::Ordering::Greater, _) => (RIGHT, LEFT),
                (std::cmp::Ordering::Less, _) => (LEFT, RIGHT),
                (_, std::cmp::Ordering::Greater) => (DOWN, UP),
                _ => (UP, DOWN),
            };
            *self.grid.entry(pair[0]).or_default() |= from;
            *self.grid.entry(pair[1]).or_default() |= to;
        }
        self.edges.push((child, cells));
    }
}

fn range(from: usize, to: usize) -> Box<dyn Iterator<Item = usize>> {
    if from <= to {
        Box::new(from..=to)
    } else {
        Box::new((to..=from).rev())
    }
}
