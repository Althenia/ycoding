mod floor;
mod lanes;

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

/// The first width at which the selected Session's detail pane sits beside the list.
const SPLIT: usize = 110;
const FOUR_LANES: usize = 140;
const OPEN: &str = "Open Session";

#[derive(Default)]
pub(crate) struct Page {
    selected: Option<String>,
    office: bool,
    lanes: bool,
    card: Option<String>,
    collapsed_buckets: Vec<&'static str>,
    collapsed_rows: std::collections::BTreeSet<String>,
    machines: crate::machine_menu::Menu,
}

pub(crate) enum Outcome {
    None,
    Close,
    Open(String),
    Processes,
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
    Bucket(&'static str),
    Open,
}

impl Page {
    pub(crate) fn open(office: bool, selected: Option<String>) -> Self {
        Self {
            selected,
            office,
            lanes: false,
            card: None,
            collapsed_buckets: Vec::new(),
            collapsed_rows: Default::default(),
            machines: Default::default(),
        }
    }

    pub(crate) fn board(selected: Option<String>) -> Self {
        Self {
            lanes: true,
            ..Self::open(false, selected)
        }
    }

    pub(crate) fn is_office(&self) -> bool {
        self.office
    }

    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub(crate) fn is_collapsed(&self, bucket: &str) -> bool {
        self.collapsed_buckets.contains(&bucket)
    }

    pub(crate) fn toggle_bucket(&mut self, bucket: &'static str) {
        if let Some(pos) = self.collapsed_buckets.iter().position(|&b| b == bucket) {
            self.collapsed_buckets.remove(pos);
        } else {
            self.collapsed_buckets.push(bucket);
        }
    }

    fn visible_indices(&self, nodes: &[Node<'_>]) -> Vec<usize> {
        if self.office {
            let rooms = office_rooms(nodes);
            let visible: Vec<usize> = rooms
                .iter()
                .filter(|(bucket, _)| !self.is_collapsed(bucket))
                .flat_map(|(_, members)| members.iter().copied())
                .collect();
            if !visible.is_empty() {
                return visible;
            }
            return rooms.into_iter().flat_map(|(_, members)| members).collect();
        }
        (0..nodes.len()).collect()
    }

    fn shown<'a>(&self, nodes: Vec<Node<'a>>) -> Vec<Node<'a>> {
        if self.office {
            return nodes;
        }
        let mut kept = Vec::<Node<'a>>::new();
        let mut places = vec![None; nodes.len()];
        for (index, node) in nodes.into_iter().enumerate() {
            let parent = node.parent.and_then(|parent| places[parent]);
            if node.parent.is_some()
                && parent
                    .is_none_or(|parent: usize| self.collapsed_rows.contains(kept[parent].row.id))
            {
                continue;
            }
            places[index] = Some(kept.len());
            if let Some(parent) = parent {
                let at = kept.len();
                kept[parent].children.push(at);
            }
            kept.push(Node {
                row: node.row,
                parent,
                children: Vec::new(),
            });
        }
        kept
    }

    pub(crate) fn key(&mut self, app: &App, key: &Key, size: (usize, usize)) -> Outcome {
        let source = source(app);
        let Source::Chart(nodes) = source else {
            return match (key, source) {
                (Key::Escape, _) => Outcome::Close,
                (Key::Char('r'), Source::Unavailable) => Outcome::Retry,
                _ => Outcome::None,
            };
        };
        if self.lanes && !self.office {
            return self.board_key(app, &nodes, key, size);
        }
        if self.machines.key(key) {
            return Outcome::None;
        }
        if *key == Key::Char('p') {
            return Outcome::Processes;
        }
        if *key == Key::Char('b') {
            self.lanes = true;
            self.office = false;
            return Outcome::None;
        }
        let nodes = self.shown(nodes);
        let visible = self.visible_indices(&nodes);
        let selected = self.index(app, &nodes);
        let pos = visible.iter().position(|&i| i == selected).unwrap_or(0);
        let next = match key {
            Key::Escape => return Outcome::Close,
            Key::Enter => return open(app, &nodes[visible[pos]]),
            Key::Char('o') => {
                if self.selected.is_none() {
                    self.selected = Some(nodes[selected].row.id.to_owned());
                }
                self.office = !self.office;
                return Outcome::None;
            }
            Key::Char(' ') if !self.office => {
                let node = &nodes[visible[pos]];
                if !self.collapsed_rows.remove(node.row.id) && !node.children.is_empty() {
                    self.collapsed_rows.insert(node.row.id.to_owned());
                }
                self.selected = Some(node.row.id.to_owned());
                return Outcome::None;
            }
            Key::Char(' ') => {
                let bucket = nodes[visible[pos]].row.bucket;
                if let Some(&known) = SWARM_BUCKETS.iter().find(|&&b| b == bucket) {
                    self.toggle_bucket(known);
                }
                let updated = self.visible_indices(&nodes);
                if !updated.contains(&visible[pos])
                    && let Some(&first) = updated.first()
                {
                    self.selected = Some(nodes[first].row.id.to_owned());
                }
                return Outcome::None;
            }
            Key::Up | Key::Char('k') | Key::Wheel { up: true, .. } => {
                visible[pos.saturating_sub(1)]
            }
            Key::Down | Key::Char('j') | Key::Wheel { up: false, .. } => {
                visible[(pos + 1).min(visible.len() - 1)]
            }
            Key::Left => nodes[visible[pos]].parent.unwrap_or(visible[pos]),
            Key::Right => nodes[visible[pos]]
                .children
                .first()
                .copied()
                .unwrap_or(visible[pos]),
            Key::Home => visible[0],
            Key::End => visible[visible.len() - 1],
            Key::Click { row, col } => match hit(app, self, &nodes, selected, size, *row, *col) {
                Some(Hit::Open) => return open(app, &nodes[selected]),
                Some(Hit::Entry(hit)) if hit == selected => return open(app, &nodes[selected]),
                Some(Hit::Entry(hit)) => hit,
                Some(Hit::Bucket(bucket)) => {
                    self.toggle_bucket(bucket);
                    let updated = self.visible_indices(&nodes);
                    if !updated.contains(&selected)
                        && let Some(&first) = updated.first()
                    {
                        self.selected = Some(nodes[first].row.id.to_owned());
                    }
                    return Outcome::None;
                }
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
    if page.lanes && !page.office {
        return lanes::render(app, page, &nodes, size);
    }
    let suspended = page.office && app.terminal_hidden();
    let battery = page.office && app.settings.office_quality() == "battery";
    if panes.top == 4 && !page.office {
        activity(&mut canvas, &nodes, width);
    } else {
        let heading = if page.office {
            if suspended {
                "Team · Office floor · paused"
            } else if battery {
                "Team · Office floor · battery saver"
            } else {
                "Team · Office floor"
            }
        } else {
            "Team"
        };
        let at = canvas.text(3, 0, right, heading, TEXT, true);
        canvas.text(at, 0, right, &summary(&nodes, right - at), QUIET, false);
    }
    let nodes = page.shown(nodes);
    let selected = page.index(app, &nodes);
    let tick =
        (app.settings.animations() && !suspended && !battery).then_some(crate::ink::step(now));
    if page.office {
        if suspended {
            let row = height.saturating_sub(6) / 3;
            let w = width.saturating_sub(4).min(62);
            let x = (width - w) / 2;
            canvas.sheet((x, row.max(2), w, 4), ("", TEXT));
            for y in row.max(2)..row.max(2) + 4 {
                canvas.text(x, y, x + w, "▌", INFO, false);
            }
            canvas.text(
                x + 3,
                row.max(2) + 1,
                x + w - 1,
                "Office rendering paused while hidden",
                INFO,
                true,
            );
            canvas.text(
                x + 3,
                row.max(2) + 2,
                x + w - 1,
                "Focus the terminal to resume Office updates.",
                QUIET,
                false,
            );
        } else {
            office_floor(&mut canvas, app, page, &nodes, selected, size, tick);
        }
        selected_footer(
            &mut canvas,
            app,
            &nodes[selected],
            width,
            height,
            right,
            app.settings.office_labels(),
        );
    } else {
        list(&mut canvas, app, page, &nodes, selected, &panes, tick);
        if let Some(pane) = panes.detail {
            detail(&mut canvas, app, &nodes, selected, pane, &panes, tick);
        } else {
            selected_footer(
                &mut canvas,
                app,
                &nodes[selected],
                width,
                height,
                right,
                true,
            );
        }
    }
    let node = &nodes[selected];
    let openable = node.row.bucket != "blocked";
    let mode_hint = if page.office { "o tree" } else { "o office" };
    let board_hint = if page.office { "" } else { " · b board" };
    let wide_hint = format!(
        "↑↓ move · {mode_hint}{board_hint} · space collapse · enter open · p processes · esc back"
    );
    let mid_hint = format!("↑↓ move · {mode_hint} · enter open · esc back");
    let hint = [
        wide_hint.as_str(),
        mid_hint.as_str(),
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
    let filter_row = if page.office {
        1
    } else {
        panes.top.saturating_sub(1).max(1)
    };
    page.machines.draw(&mut canvas, filter_row, size);
    canvas.frame(None)
}

fn selected_footer(
    canvas: &mut Canvas,
    app: &App,
    node: &Node<'_>,
    width: usize,
    height: usize,
    right: usize,
    show_labels: bool,
) {
    let current = app.id.as_deref() == Some(node.row.id);
    let alert = alert(&node.row);
    let title = crate::terminal::safe(node.row.title);
    let id = crate::terminal::safe(node.row.id);
    let header = if show_labels {
        if width >= 36 && !id.is_empty() {
            format!("▸ {title} · {id}")
        } else {
            format!("▸ {title}")
        }
    } else if width >= 36 && !id.is_empty() {
        format!("▸ {} · {id}", node.row.role)
    } else if !id.is_empty() {
        format!("▸ {id}")
    } else {
        format!("▸ {}", node.row.role)
    };
    canvas.text(
        3,
        height - 3,
        right,
        &truncate(&header, right.saturating_sub(3)),
        TEXT,
        true,
    );
    let mut meta = format!("{} · {}", node.row.role, node.row.state);
    if current {
        meta.push_str(" · current Session");
    }
    let at = canvas.text(
        3,
        height - 2,
        right,
        &truncate(&meta, right.saturating_sub(3)),
        QUIET,
        false,
    );
    if let Some(text) = node.row.detail {
        let detail = format!(" · {}", crate::terminal::safe(text));
        canvas.text(
            at,
            height - 2,
            right,
            &truncate(&detail, right.saturating_sub(at)),
            alert,
            false,
        );
    }
}

fn office_rooms<'a>(nodes: &'a [Node<'a>]) -> Vec<(&'static str, Vec<usize>)> {
    SWARM_BUCKETS
        .into_iter()
        .filter_map(|bucket| {
            let members: Vec<usize> = nodes
                .iter()
                .enumerate()
                .filter_map(|(i, node)| (node.row.bucket == bucket).then_some(i))
                .collect();
            (!members.is_empty()).then_some((bucket, members))
        })
        .collect()
}

fn office_bottom(height: usize) -> usize {
    height.saturating_sub(3)
}

enum OfficeRow {
    Header {
        bucket: &'static str,
        count: usize,
        collapsed: bool,
    },
    Member(usize),
}

fn office_narrow_rows(
    page: &Page,
    rooms: &[(&'static str, Vec<usize>)],
    selected: usize,
) -> Vec<OfficeRow> {
    let mut rows = Vec::new();
    for (bucket, members) in rooms {
        let collapsed = page.is_collapsed(bucket);
        rows.push(OfficeRow::Header {
            bucket,
            count: members.len(),
            collapsed,
        });
        if collapsed {
            if members.contains(&selected) {
                rows.push(OfficeRow::Member(selected));
            }
            continue;
        }
        for &node_idx in members {
            rows.push(OfficeRow::Member(node_idx));
        }
    }
    rows
}

fn draw_office_row(
    canvas: &mut Canvas,
    app: &App,
    node: &Node<'_>,
    (x, y, w, left, right): (usize, usize, usize, usize, usize),
    (active, wide): (bool, bool),
    tick: Option<usize>,
) {
    if active {
        canvas.band(x, y, w, SELECTED);
        canvas.text(x, y, right, "▌", INFO, false);
    }
    let (symbol, ink) = state_glyph(&node.row, tick);
    let current = app.id.as_deref() == Some(node.row.id);
    let show_labels = app.settings.office_labels();
    let bubble_mode = app.settings.office_bubbles();
    canvas.text(left, y, right, symbol, ink, false);
    let text_x = left + 2;
    let room = right.saturating_sub(text_x);
    let title = crate::terminal::safe(node.row.title);
    let id = crate::terminal::safe(node.row.id);
    let bubble_word = match bubble_mode {
        "off" => None,
        "excerpt" => Some(match node.row.detail {
            Some(detail) => truncate(
                &format!("\"{}\"", crate::terminal::safe(detail)),
                (room / 2).max(8),
            ),
            None if current && wide => format!("{} · current", node.row.state),
            None => node.row.state.to_owned(),
        }),
        _ => Some(if current && wide {
            format!("{} · current", node.row.state)
        } else {
            node.row.state.to_owned()
        }),
    };
    let keeps_state = bubble_word
        .as_ref()
        .is_some_and(|word| room >= word.width() + 1 + 12);
    let end = match &bubble_word {
        Some(word) if keeps_state => right.saturating_sub(word.width() + 1),
        _ => right,
    };
    let label = if show_labels {
        if bubble_mode == "off" {
            if wide {
                if current {
                    format!("{title} · {} · {id} · current", node.row.role)
                } else {
                    format!("{title} · {} · {id}", node.row.role)
                }
            } else if current {
                format!("{title} · {id} · current")
            } else {
                format!("{title} · {id}")
            }
        } else if wide {
            if keeps_state {
                format!("{title} · {} · {id}", node.row.role)
            } else if current {
                format!("{title} · {} · {id} · current", node.row.state)
            } else {
                format!("{title} · {} · {id}", node.row.state)
            }
        } else if keeps_state {
            if current {
                format!("{title} · {id} · current")
            } else {
                format!("{title} · {id}")
            }
        } else if current {
            format!("{title} · {} · {id} · current", node.row.state)
        } else {
            format!("{title} · {} · {id}", node.row.state)
        }
    } else if bubble_mode == "off" {
        if wide {
            if current {
                format!("{} · {id} · current", node.row.role)
            } else {
                format!("{} · {id}", node.row.role)
            }
        } else if current {
            format!("{id} · current")
        } else {
            id
        }
    } else if wide {
        if keeps_state {
            format!("{} · {id}", node.row.role)
        } else if current {
            format!("{} · {} · {id} · current", node.row.role, node.row.state)
        } else {
            format!("{} · {} · {id}", node.row.role, node.row.state)
        }
    } else if keeps_state {
        if current {
            format!("{id} · current")
        } else {
            id
        }
    } else if current {
        format!("{} · {id} · current", node.row.state)
    } else {
        format!("{} · {id}", node.row.state)
    };
    canvas.text(
        text_x,
        y,
        end,
        &truncate(&label, end.saturating_sub(text_x)),
        TEXT,
        active || current,
    );
    if keeps_state && let Some(word) = bubble_word {
        canvas.text(
            right.saturating_sub(word.width()),
            y,
            right,
            &word,
            ink,
            false,
        );
    }
}

fn office_floor(
    canvas: &mut Canvas,
    app: &App,
    page: &Page,
    nodes: &[Node<'_>],
    selected: usize,
    (width, height): (usize, usize),
    tick: Option<usize>,
) {
    let rooms = office_rooms(nodes);
    let top = 2 + floor::draw(canvas, nodes, selected, (width, height));
    let bottom = office_bottom(height);
    if bottom <= top || rooms.is_empty() {
        return;
    }
    if width >= SPLIT {
        let cols = if width >= FOUR_LANES {
            rooms.len().clamp(2, 4)
        } else {
            2
        };
        let gap = 2usize;
        let card_w = (width.saturating_sub(4 + gap * (cols - 1))) / cols;
        let rows_needed = rooms.len().div_ceil(cols).max(1);
        let card_h = ((bottom - top) / rows_needed).max(4);
        for (idx, (bucket, members)) in rooms.iter().enumerate() {
            let col = idx % cols;
            let row = idx / cols;
            let x = 2 + col * (card_w + gap);
            let y = top + row * card_h;
            if y >= bottom {
                break;
            }
            let h = card_h.min(bottom - y).saturating_sub(1).max(2);
            let collapsed = page.is_collapsed(bucket);
            let marker = if collapsed { "▸" } else { "▾" };
            let header = format!("{marker} {} ({})", small_caps(bucket), members.len());
            canvas.sheet((x, y, card_w, h), ("", TEXT));
            let left = x + 2;
            let right = x + card_w.saturating_sub(2);
            canvas.text(
                left,
                y,
                right,
                &truncate(&header, right - left),
                LABEL,
                true,
            );
            if collapsed {
                if y + 1 < y + h {
                    if members.contains(&selected) && y + 2 < y + h {
                        canvas.text(left, y + 1, right, "collapsed", QUIET, false);
                        draw_office_row(
                            canvas,
                            app,
                            &nodes[selected],
                            (x, y + 2, card_w, left, right),
                            (true, true),
                            tick,
                        );
                    } else if members.contains(&selected) {
                        let node = &nodes[selected];
                        let note = if app.settings.office_labels() {
                            format!(
                                "collapsed · ▸ {} · {} · {}",
                                crate::terminal::safe(node.row.title),
                                node.row.state,
                                crate::terminal::safe(node.row.id)
                            )
                        } else {
                            format!(
                                "collapsed · ▸ {} · {} · {}",
                                node.row.role,
                                node.row.state,
                                crate::terminal::safe(node.row.id)
                            )
                        };
                        canvas.text(
                            left,
                            y + 1,
                            right,
                            &truncate(&note, right.saturating_sub(left)),
                            QUIET,
                            false,
                        );
                    } else {
                        canvas.text(left, y + 1, right, "collapsed", QUIET, false);
                    }
                }
                continue;
            }
            let cap = h.saturating_sub(1);
            let start = if app.settings.office_follow() {
                members
                    .iter()
                    .position(|&idx| idx == selected)
                    .map_or(0, |pos| pos.saturating_sub(cap.saturating_sub(1)))
            } else {
                0
            };
            for (offset, &node_idx) in members.iter().skip(start).take(cap).enumerate() {
                let ry = y + 1 + offset;
                if ry >= y + h {
                    break;
                }
                draw_office_row(
                    canvas,
                    app,
                    &nodes[node_idx],
                    (x, ry, card_w, left, right),
                    (node_idx == selected, true),
                    tick,
                );
            }
        }
    } else {
        let x = 2;
        let w = width.saturating_sub(4);
        let left = x + 2;
        let right = x + w.saturating_sub(2);
        canvas.sheet((x, top, w, bottom - top), ("", TEXT));
        let rows = office_narrow_rows(page, &rooms, selected);
        let viewport = bottom - top;
        let selected_row = rows
            .iter()
            .position(|entry| matches!(entry, OfficeRow::Member(idx) if *idx == selected))
            .unwrap_or(0);
        let scroll = if app.settings.office_follow() {
            (selected_row + 1)
                .saturating_sub(viewport)
                .min(selected_row)
        } else {
            0
        };
        for (offset, entry) in rows.iter().skip(scroll).take(viewport).enumerate() {
            let y = top + offset;
            match entry {
                OfficeRow::Header {
                    bucket,
                    count,
                    collapsed,
                } => {
                    let marker = if *collapsed { "▸" } else { "▾" };
                    let header = format!("{marker} {} ({count})", small_caps(bucket));
                    canvas.text(
                        left,
                        y,
                        right,
                        &truncate(&header, right.saturating_sub(left)),
                        LABEL,
                        true,
                    );
                }
                OfficeRow::Member(node_idx) => {
                    draw_office_row(
                        canvas,
                        app,
                        &nodes[*node_idx],
                        (x, y, w, left, right),
                        (*node_idx == selected, false),
                        tick,
                    );
                }
            }
        }
    }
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
    page: &Page,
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
            let mut title = crate::terminal::safe(node.row.title);
            if page.collapsed_rows.contains(node.row.id) {
                title = format!("▸ {title}");
            }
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
            for shell in app
                .shells
                .iter()
                .filter(|shell| shell.owner == node.row.id && shell.status() == "running")
            {
                let elapsed = crate::shell::elapsed(&shell.info, app.presentation_time());
                meta.push_str(&format!(
                    " · $ {} {elapsed}",
                    crate::terminal::safe(shell.command())
                ));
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
    page: &Page,
    nodes: &[Node<'_>],
    selected: usize,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<Hit> {
    if size.0 < 24 || size.1 < 8 {
        return None;
    }
    if page.office {
        let (width, height) = size;
        let rooms = office_rooms(nodes);
        let top = 2 + floor::rows(size, nodes.len());
        let bottom = office_bottom(height);
        if bottom <= top || rooms.is_empty() {
            return None;
        }
        if width >= SPLIT {
            let cols = 2usize;
            let gap = 2usize;
            let card_w = (width.saturating_sub(4 + gap)) / cols;
            let rows_needed = rooms.len().div_ceil(cols).max(1);
            let card_h = ((bottom - top) / rows_needed).max(4);
            for (idx, (bucket, members)) in rooms.iter().enumerate() {
                let c = idx % cols;
                let r = idx / cols;
                let x = 2 + c * (card_w + gap);
                let y = top + r * card_h;
                if y >= bottom {
                    break;
                }
                let h = card_h.min(bottom - y).saturating_sub(1).max(2);
                if !(x..x + card_w).contains(&col) || !(y..y + h).contains(&row) {
                    continue;
                }
                if row == y {
                    return Some(Hit::Bucket(bucket));
                }
                let collapsed = page.is_collapsed(bucket);
                if collapsed {
                    if members.contains(&selected) && row == y + 2 && y + 2 < y + h {
                        return Some(Hit::Entry(selected));
                    }
                    return Some(Hit::Bucket(bucket));
                }
                let cap = h.saturating_sub(1);
                let start = if app.settings.office_follow() {
                    members
                        .iter()
                        .position(|&idx| idx == selected)
                        .map_or(0, |pos| pos.saturating_sub(cap.saturating_sub(1)))
                } else {
                    0
                };
                let offset = row.checked_sub(y + 1)?;
                return members
                    .iter()
                    .skip(start)
                    .take(cap)
                    .nth(offset)
                    .copied()
                    .map(Hit::Entry);
            }
            return None;
        }
        let x = 2;
        let w = width.saturating_sub(4);
        if !(top..bottom).contains(&row) || !(x..x + w).contains(&col) {
            return None;
        }
        let rows = office_narrow_rows(page, &rooms, selected);
        let viewport = bottom - top;
        let selected_row = rows
            .iter()
            .position(|entry| matches!(entry, OfficeRow::Member(idx) if *idx == selected))
            .unwrap_or(0);
        let scroll = if app.settings.office_follow() {
            (selected_row + 1)
                .saturating_sub(viewport)
                .min(selected_row)
        } else {
            0
        };
        return rows
            .iter()
            .skip(scroll)
            .take(viewport)
            .nth(row - top)
            .map(|entry| match entry {
                OfficeRow::Header { bucket, .. } => Hit::Bucket(bucket),
                OfficeRow::Member(node_idx) => Hit::Entry(*node_idx),
            });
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
    let room = width - 13;
    for (i, bucket) in buckets.enumerate() {
        let x = 2 + room * i / columns;
        let right = 1 + room * (i + 1) / columns;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::RailSwarm;
    use serde_json::json;

    #[test]
    fn the_count_tiles_leave_room_for_the_back_link() {
        let frame = render(&app_with_board(), &Page::open(false, None), (140, 36), 0);
        for line in &frame.lines[..3] {
            assert!(
                line.text.chars().skip(129).all(char::is_whitespace),
                "{}",
                line.text
            );
        }
    }

    fn app_with_board() -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/swarm-test".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses-master".into()),
        );
        app.online = true;
        app.id = Some("ses-master".into());
        let mut swarm = RailSwarm::new("proj-1".into(), "ses-master".into(), "ses-master".into());
        swarm.settle(Ok(json!({
            "groupID": "proj-1",
            "masterSessionID": "ses-master",
            "nodes": [
                {
                    "sessionID": "ses-master",
                    "title": "Master",
                    "role": "master",
                    "state": "running"
                },
                {
                    "sessionID": "ses-worker",
                    "parentSessionID": "ses-master",
                    "title": "Builder",
                    "role": "worker",
                    "state": "waiting",
                    "detail": "Approve release"
                },
                {
                    "sessionID": "ses-done",
                    "parentSessionID": "ses-master",
                    "title": "Verifier",
                    "role": "worker",
                    "state": "completed"
                }
            ]
        })));
        app.rail_swarm = Some(swarm);
        app
    }

    #[test]
    fn a_team_row_names_the_shells_its_session_is_running() {
        let mut app = app_with_board();
        app.shells = vec![crate::shell::Shell {
            id: "sh_one".into(),
            owner: "ses-worker".into(),
            session: "Release plan".into(),
            label: "Builder".into(),
            location: None,
            info: json!({"command":"cargo test","status":"running"}),
        }];
        let frame = render(&app, &Page::open(false, None), (120, 30), 0);
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("worker · $ cargo test"), "{text}");
    }

    #[test]
    fn machine_menu_filters_to_a_known_machine_and_keeps_counts_and_selection() {
        for size in [(80, 24), (140, 42)] {
            let app = app_with_board();
            let mut page = Page::default();
            let text = |page: &Page| {
                render(&app, page, size, 0)
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            page.key(&app, &Key::Down, size);
            let before = page.selected_id().map(str::to_owned);
            assert!(text(&page).contains("m Machine: All machines · this project"));
            page.key(&app, &Key::Char('m'), size);
            assert!(text(&page).contains("Only the connected runtime is known."));
            assert!(matches!(page.key(&app, &Key::Escape, size), Outcome::None));
            page.key(&app, &Key::Char('m'), size);
            page.key(&app, &Key::Down, size);
            page.key(&app, &Key::Enter, size);
            let filtered = text(&page);
            assert!(
                filtered.contains("m Machine: This machine · this project"),
                "{filtered}"
            );
            assert!(filtered.contains("Builder") && filtered.contains("Verifier"));
            assert_eq!(page.selected_id().map(str::to_owned), before);
            assert!(matches!(page.key(&app, &Key::Escape, size), Outcome::Close));
        }
    }

    #[test]
    fn office_floor_renders_spatial_rooms_narrow_list_and_opens_selected_agent() {
        let app = app_with_board();
        let mut page = Page::default();
        assert!(matches!(
            page.key(&app, &Key::Char('o'), (120, 32)),
            Outcome::None
        ));
        assert!(page.office);

        let wide = render(&app, &page, (120, 32), 0);
        let wide_text = wide
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(wide_text.contains("Team · Office floor"));
        assert!(wide_text.contains("Master"));
        assert!(wide_text.contains("Builder"));
        assert!(wide_text.contains("Verifier"));

        let narrow = render(&app, &page, (72, 24), 0);
        let narrow_text = narrow
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(narrow_text.contains("Team · Office floor"));
        assert!(narrow_text.contains("Builder"));

        let _ = page.key(&app, &Key::Down, (120, 32));
        assert!(matches!(
            page.key(&app, &Key::Enter, (120, 32)),
            Outcome::Open(ref id) if id == "ses-worker"
        ));
    }

    #[test]
    fn team_tree_space_hides_the_rows_under_the_selection_and_brings_them_back() {
        for size in [(80, 24), (140, 42)] {
            let app = app_with_board();
            let mut page = Page::default();
            let text = |page: &Page| {
                render(&app, page, size, 0)
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            page.key(&app, &Key::Home, size);
            page.key(&app, &Key::Char(' '), size);
            let folded = text(&page);
            assert!(folded.contains("▸ Master"), "{folded}");
            assert!(!folded.contains("Verifier"), "{folded}");
            page.key(&app, &Key::Char(' '), size);
            assert!(text(&page).contains("Verifier"));
            assert!(matches!(
                page.key(&app, &Key::Char('p'), size),
                Outcome::Processes
            ));
        }
    }

    #[test]
    fn swarm_lanes_collapse_and_expand_independently() {
        let app = app_with_board();
        let mut page = Page::default();
        let _ = page.key(&app, &Key::Char('o'), (120, 32));
        assert!(!page.is_collapsed("running"));
        let _ = page.key(&app, &Key::Char(' '), (120, 32));
        assert!(page.is_collapsed("running"));
        assert!(!page.is_collapsed("waiting"));

        let frame = render(&app, &page, (120, 32), 0);
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("collapsed"));
        assert!(text.contains("Builder"));

        page.toggle_bucket("running");
        assert!(!page.is_collapsed("running"));
    }

    fn app_with_reordered_and_many_nodes(count: usize) -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/swarm-test".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses-master".into()),
        );
        app.online = true;
        app.id = Some("ses-master".into());
        let mut nodes = vec![
            json!({
                "sessionID": "ses-master",
                "title": "Master",
                "role": "master",
                "state": "completed"
            }),
            json!({
                "sessionID": "ses-wait",
                "parentSessionID": "ses-master",
                "title": "Gatekeeper",
                "role": "worker",
                "state": "waiting",
                "detail": "Needs approval"
            }),
            json!({
                "sessionID": "ses-run",
                "parentSessionID": "ses-master",
                "title": "Runner",
                "role": "worker",
                "state": "running"
            }),
        ];
        for i in 0..count {
            nodes.push(json!({
                "sessionID": format!("ses-extra-{i}"),
                "parentSessionID": "ses-master",
                "title": format!("Extra-{i}"),
                "role": "worker",
                "state": "running"
            }));
        }
        let mut swarm = RailSwarm::new("proj-1".into(), "ses-master".into(), "ses-master".into());
        swarm.settle(Ok(json!({
            "groupID": "proj-1",
            "masterSessionID": "ses-master",
            "nodes": nodes
        })));
        app.rail_swarm = Some(swarm);
        app
    }

    #[test]
    fn office_floor_preserves_id_state_current_and_summary_on_wide_and_narrow() {
        let app = app_with_board();
        let mut page = Page::default();
        let _ = page.key(&app, &Key::Char('o'), (120, 32));

        let wide = render(&app, &page, (120, 32), 0)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(wide.contains("ses-master"), "wide missing id:\n{wide}");
        assert!(wide.contains("ses-worker"), "wide missing id:\n{wide}");
        assert!(wide.contains("ses-done"), "wide missing id:\n{wide}");
        assert!(wide.contains("running"), "wide missing state:\n{wide}");
        assert!(wide.contains("waiting"), "wide missing state:\n{wide}");
        assert!(wide.contains("completed"), "wide missing state:\n{wide}");
        assert!(
            wide.contains("current Session"),
            "wide missing current Session marker:\n{wide}"
        );
        assert!(
            wide.contains("▸ Master"),
            "wide missing focus footer:\n{wide}"
        );

        let narrow = render(&app, &page, (72, 24), 0)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            narrow.contains("ses-master"),
            "narrow missing id:\n{narrow}"
        );
        assert!(
            narrow.contains("ses-worker"),
            "narrow missing id:\n{narrow}"
        );
        assert!(
            narrow.contains("running"),
            "narrow missing state:\n{narrow}"
        );
        assert!(
            narrow.contains("waiting"),
            "narrow missing state:\n{narrow}"
        );
        assert!(
            narrow.contains("current Session"),
            "narrow missing current Session marker:\n{narrow}"
        );
        assert!(
            narrow.contains("▸ Master"),
            "narrow missing selected summary:\n{narrow}"
        );

        let _ = page.key(&app, &Key::Down, (72, 24));
        let moved = render(&app, &page, (72, 24), 0)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            moved.contains("Approve release"),
            "narrow footer missing selected detail:\n{moved}"
        );
        assert!(
            moved.contains("▸ Builder"),
            "narrow footer missing moved selection:\n{moved}"
        );
    }

    #[test]
    fn office_floor_navigation_and_clicks_follow_room_order_and_collapse() {
        let app = app_with_reordered_and_many_nodes(0);
        let mut page = Page::default();
        let _ = page.key(&app, &Key::Char('o'), (72, 24));
        // SWARM_BUCKETS order: running (ses-run), waiting (ses-wait), finished (ses-master).
        // Home selects ses-run (first in Office room order, even though ses-master is root).
        let _ = page.key(&app, &Key::Home, (72, 24));
        assert_eq!(page.selected.as_deref(), Some("ses-run"));
        let _ = page.key(&app, &Key::Down, (72, 24));
        assert_eq!(page.selected.as_deref(), Some("ses-wait"));
        let _ = page.key(&app, &Key::Down, (72, 24));
        assert_eq!(page.selected.as_deref(), Some("ses-master"));

        // Click running room header at row 2 to collapse it.
        let _ = page.key(&app, &Key::Click { row: 2, col: 6 }, (72, 24));
        assert!(page.is_collapsed("running"));
        let _ = page.key(&app, &Key::Click { row: 2, col: 6 }, (72, 24));
        assert!(!page.is_collapsed("running"));

        // Click ses-run row (row 3) once to select, again to open.
        assert!(matches!(
            page.key(&app, &Key::Click { row: 3, col: 6 }, (72, 24)),
            Outcome::None
        ));
        assert_eq!(page.selected.as_deref(), Some("ses-run"));
        assert!(matches!(
            page.key(&app, &Key::Click { row: 3, col: 6 }, (72, 24)),
            Outcome::Open(ref id) if id == "ses-run"
        ));
    }

    #[test]
    fn office_floor_keeps_selected_row_visible_across_collapse_and_overflow() {
        let app = app_with_reordered_and_many_nodes(10);
        let mut page = Page::default();
        let _ = page.key(&app, &Key::Char('o'), (72, 14));
        page.selected = Some("ses-extra-9".into());

        // Narrow overflow scrolls the selected row into view.
        let narrow = render(&app, &page, (72, 14), 0)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            narrow.contains("Extra-9"),
            "overflow hid selected row:\n{narrow}"
        );
        assert!(
            narrow.contains("ses-extra-9"),
            "overflow hid selected id:\n{narrow}"
        );

        // Collapsing the selected row's bucket keeps it visible in the frame and footer.
        page.toggle_bucket("running");
        let collapsed = render(&app, &page, (120, 24), 0)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(collapsed.contains("collapsed"), "{collapsed}");
        assert!(
            collapsed.contains("Extra-9") && collapsed.contains("ses-extra-9"),
            "collapsed selected row missing:\n{collapsed}"
        );
    }

    #[test]
    fn office_settings_control_labels_follow_bubbles_quality_and_hidden_suspension() {
        let size = (120, 28);
        let text = |app: &App, page: &Page, now: u64| {
            render(app, page, size, now)
                .lines
                .into_iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join("\n")
        };

        let mut app = app_with_board();
        let mut page = Page::default();
        page.key(&app, &Key::Char('o'), size);

        // Character labels off hides character names while keeping role and agent identity.
        app.apply_settings(crate::settings::Settings::with(json!({
            "office": { "labels": false }
        })));
        let no_labels = text(&app, &page, 0);
        assert!(
            !no_labels.contains("Builder"),
            "labels=false should hide character names:\n{no_labels}"
        );
        assert!(
            no_labels.contains("ses-worker") && no_labels.contains("worker"),
            "labels=false must preserve agent identity and role:\n{no_labels}"
        );

        // Speech bubbles: excerpt shows detail quote, off hides status/detail bubbles on rows.
        app.apply_settings(crate::settings::Settings::with(json!({
            "office": { "labels": true, "bubbles": "excerpt" }
        })));
        let excerpt = text(&app, &page, 0);
        assert!(
            excerpt.contains("\"Approve release\""),
            "bubbles=excerpt should render completed/detail speech bubble:\n{excerpt}"
        );

        app.apply_settings(crate::settings::Settings::with(json!({
            "office": { "labels": true, "bubbles": "off" }
        })));
        let no_bubbles = text(&app, &page, 0);
        assert!(
            !no_bubbles.contains("\"Approve release\""),
            "bubbles=off should omit speech bubbles:\n{no_bubbles}"
        );
        let worker_row = no_bubbles
            .lines()
            .find(|line| line.contains("Builder") && line.contains("ses-worker"))
            .unwrap_or_else(|| panic!("worker row missing:\n{no_bubbles}"));
        assert!(
            !worker_row.contains("waiting"),
            "bubbles=off should omit status bubble on office row: {worker_row}"
        );

        // Quality battery saver stops spinner animation between ticks.
        app.apply_settings(crate::settings::Settings::with(json!({
            "office": { "quality": "standard" }
        })));
        let step_ms = crate::ink::STEP_MS;
        let std_t0 = text(&app, &page, 0);
        let std_t1 = text(&app, &page, step_ms);
        assert_ne!(
            std_t0, std_t1,
            "standard quality should animate running spinners across steps"
        );

        app.apply_settings(crate::settings::Settings::with(json!({
            "office": { "quality": "battery" }
        })));
        let bat_t0 = text(&app, &page, 0);
        let bat_t1 = text(&app, &page, step_ms);
        assert_eq!(
            bat_t0, bat_t1,
            "battery quality should suspend animated spinner ticks"
        );
        assert!(bat_t0.contains("battery saver"), "{bat_t0}");

        // Follow mode off keeps overflow floor pinned at top instead of auto-scrolling.
        let mut overflow = app_with_board();
        let mut nodes = vec![json!({
            "sessionID": "ses-master",
            "title": "Master",
            "role": "master",
            "state": "running"
        })];
        for i in 0..10 {
            nodes.push(json!({
                "sessionID": format!("ses-extra-{i}"),
                "parentSessionID": "ses-master",
                "title": format!("Extra-{i}"),
                "role": "worker",
                "state": "running"
            }));
        }
        let mut swarm = RailSwarm::new("proj-1".into(), "ses-master".into(), "ses-master".into());
        swarm.settle(Ok(json!({
            "groupID": "proj-1",
            "masterSessionID": "ses-master",
            "nodes": nodes
        })));
        overflow.rail_swarm = Some(swarm);
        overflow.apply_settings(crate::settings::Settings::with(json!({
            "office": { "follow": false }
        })));
        let mut follow_page = Page::default();
        follow_page.key(&overflow, &Key::Char('o'), (72, 14));
        follow_page.key(&overflow, &Key::End, (72, 14));
        let pinned = render(&overflow, &follow_page, (72, 14), 0)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            pinned.contains("Master") && pinned.contains("ses-extra-9"),
            "follow=false should keep top of floor pinned while footer keeps selected identity:\n{pinned}"
        );

        // Hidden terminal suspends Office rendering and resumes on focus.
        app.apply_settings(crate::settings::Settings::with(json!({
            "office": { "quality": "standard" }
        })));
        app.press(Key::Focus(false), size);
        let hidden = text(&app, &page, 0);
        assert!(
            hidden.contains("Office rendering paused while hidden"),
            "unfocused terminal should suspend Office rendering:\n{hidden}"
        );
        assert_eq!(
            hidden,
            text(&app, &page, step_ms),
            "suspended Office should not animate"
        );
        app.press(Key::Focus(true), size);
        let resumed = text(&app, &page, 0);
        assert!(
            resumed.contains("Builder") && !resumed.contains("Office rendering paused"),
            "focus return should resume Office rendering:\n{resumed}"
        );
    }
}
