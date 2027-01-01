mod floor;
mod lanes;
mod team;

use crate::style::Color;
use crate::{
    board::{RailRow, SWARM_BUCKETS, rail_rows},
    chrome::{LABEL, small_caps},
    projects::{Canvas, ERROR, INFO, QUIET, SELECTED, SPINNER, SUCCESS, TEXT, WARNING, truncate},
    session::App,
    terminal::{Frame, Key},
};
use unicode_width::UnicodeWidthStr;

const SPLIT: usize = 110;
const FOUR_LANES: usize = 140;

#[derive(Default)]
pub(crate) struct Page {
    selected: Option<String>,
    office: bool,
    lanes: bool,
    card: Option<String>,
    collapsed_buckets: Vec<&'static str>,
    collapsed_rows: std::collections::BTreeSet<String>,
    machines: crate::machine_menu::Menu,
    team: Box<team::State>,
}

pub(crate) enum Outcome {
    None,
    Close,
    Open(String),
    Output(String),
    Stop(crate::operations::Kind, String, String),
    Processes,
    Destination(&'static str),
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

enum Hit {
    Entry(usize),
    Bucket(&'static str),
}

impl Page {
    pub(crate) fn open(office: bool, selected: Option<String>) -> Self {
        Self {
            selected,
            office,
            ..Self::default()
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
        let rooms = office_rooms(nodes);
        let visible: Vec<usize> = rooms
            .iter()
            .filter(|(bucket, _)| !self.is_collapsed(bucket))
            .flat_map(|(_, members)| members.iter().copied())
            .collect();
        if !visible.is_empty() {
            return visible;
        }
        rooms.into_iter().flat_map(|(_, members)| members).collect()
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
        if !self.office {
            if size.0 < 24 || size.1 < 8 {
                return if *key == Key::Escape {
                    Outcome::Close
                } else {
                    Outcome::None
                };
            }
            return team::key(app, self, &nodes, key);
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
    if !page.office {
        team::draw(&mut canvas, app, page, &nodes, size, now);
        return canvas.frame(None);
    }
    let suspended = app.terminal_hidden();
    let battery = app.settings.office_quality() == "battery";
    let heading = if suspended {
        "Team · Office floor · paused"
    } else if battery {
        "Team · Office floor · battery saver"
    } else {
        "Team · Office floor"
    };
    let at = canvas.text(3, 0, right, heading, TEXT, true);
    canvas.text(at, 0, right, &summary(&nodes, right - at), QUIET, false);
    let selected = page.index(app, &nodes);
    let tick =
        (app.settings.animations() && !suspended && !battery).then_some(crate::ink::step(now));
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
    let openable = nodes[selected].row.bucket != "blocked";
    let hint = [
        "↑↓ move · o tree · space collapse · enter open · p processes · esc back",
        "↑↓ move · o tree · enter open · esc back",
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
    page.machines.draw(&mut canvas, 1, size);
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

fn alert(row: &RailRow<'_>) -> Color {
    if matches!(row.bucket, "waiting" | "failed" | "blocked") {
        WARNING
    } else {
        QUIET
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
    rows.iter()
        .skip(scroll)
        .take(viewport)
        .nth(row - top)
        .map(|entry| match entry {
            OfficeRow::Header { bucket, .. } => Hit::Bucket(bucket),
            OfficeRow::Member(node_idx) => Hit::Entry(*node_idx),
        })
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
        "paused" => ("Ⅱ", WARNING),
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
    fn the_team_heading_leaves_room_for_the_back_link() {
        let frame = render(&app_with_board(), &Page::open(false, None), (140, 36), 0);
        assert!(
            frame.lines[0]
                .text
                .chars()
                .skip(129)
                .all(char::is_whitespace)
        );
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

    fn live_team() -> App {
        let mut app = app_with_board();
        app.fresh = true;
        app.id = Some("api".into());
        app.transcript.info = json!({"id":"api","projectID":"repo-a","projectName":"Checkout"});
        app.list = vec![
            json!({"id":"lead","projectID":"repo-a","projectName":"Checkout"}),
            json!({"id":"docs","projectID":"repo-b","projectName":"Handbook"}),
        ];
        let mut swarm = RailSwarm::new("proj-1".into(), "lead".into(), "api".into());
        swarm.dirty = false;
        swarm.settle(Ok(json!({"groupID":"proj-1","nodes":[
            {"sessionID":"lead","title":"Release master","role":"master","state":"idle","model":{"providerID":"team","id":"lead-model"}},
            {"sessionID":"api","title":"API worker","parentSessionID":"lead","role":"member","state":"running","model":{"providerID":"api","id":"worker-model"}},
            {"sessionID":"review","title":"Review the API handler","parentSessionID":"api","role":"subagent","state":"running","agentID":"Atlas","model":{"providerID":"fixture","id":"scripted","variant":"high"}},
            {"sessionID":"docs","title":"Docs writer","parentSessionID":"lead","role":"member","state":"idle"}
        ]})));
        app.rail_swarm = Some(swarm);
        app.composer.page = Some(crate::composer::Page::listing(
            "api",
            vec![
                json!({"sessionID":"review","parentID":"api","state":"running","time":{"created":1000}}),
            ],
        ));
        app.shell_coverage = crate::shell::Coverage::Complete;
        app.shells = [
            ("sh-watch", "api", "watch --release"),
            ("sh-test", "review", "cargo test --workspace"),
            ("sh-wrong", "foreign", "unrelated output"),
        ]
        .into_iter()
        .map(|(id, owner, command)| crate::shell::Shell {
            id: id.into(),
            owner: owner.into(),
            session: owner.into(),
            label: owner.into(),
            location: None,
            info: json!({"command":command,"status":"running","time":{"started":3000}}),
        })
        .collect();
        app
    }

    fn team_text(app: &App, page: &Page, size: (usize, usize)) -> String {
        let frame = render(app, page, size, 26000);
        assert_eq!(frame.lines.len(), size.1);
        assert!(
            frame
                .lines
                .iter()
                .all(|line| crate::terminal::cell_width(&line.text) <= size.0)
        );
        frame
            .lines
            .iter()
            .map(|line| line.text.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn team_card_links_each_live_shell_to_its_owner_and_exposes_only_targeted_controls() {
        let app = live_team();
        let page = Page::open(false, Some("api".into()));
        for size in [(140, 36), (110, 36), (80, 32)] {
            let shown = team_text(&app, &page, size);
            for fact in [
                "All projects",
                "All machines",
                "Team lead",
                "4 sessions",
                "1 active subagent",
                "2 shells",
                "team/lead-model",
                "api/worker-model",
                "fixture/scripted",
                "high",
                "Atlas",
                "25s",
                "23s",
                "current Session",
                "model unknown",
            ] {
                assert!(shown.contains(fact), "{fact}: {shown}");
            }
            assert_eq!(shown.matches("This machine").count(), 6, "{shown}");
            assert!(
                !shown.contains(&small_caps("beneath")) && !shown.contains("unrelated output"),
                "{shown}"
            );
            let lines = shown.lines().collect::<Vec<_>>();
            let at = |text: &str| {
                lines
                    .iter()
                    .position(|line| line.contains(text))
                    .unwrap_or_else(|| panic!("missing {text}: {shown}"))
            };
            let review = at("Review the API handler");
            let command = at("cargo test --workspace");
            let watch = at("watch --release");
            assert!(
                at("API worker") < review
                    && review < command
                    && command < watch
                    && watch < at("Docs writer"),
                "{shown}"
            );
            for row in [review, command, watch] {
                assert!(
                    lines[row].contains("Stop") && lines[row].contains("running"),
                    "{shown}"
                );
                assert!(
                    lines[row].contains("└─") || lines[row].contains("├─"),
                    "{shown}"
                );
            }
        }
    }

    #[test]
    fn a_remote_team_names_the_connected_machine_and_excludes_unidentified_processes() {
        let mut app = live_team();
        app.remote_runtime = true;
        app.shells[0].id.clear();
        let mut page = Page::open(false, Some("api".into()));
        let size = (110, 32);
        page.key(&app, &Key::Char('m'), size);
        let menu = team_text(&app, &page, size);
        assert!(
            menu.contains("Connected machine") && !menu.contains("This machine"),
            "{menu}"
        );
        page.key(&app, &Key::Down, size);
        page.key(&app, &Key::Enter, size);
        let text = team_text(&app, &page, size);
        assert!(
            text.contains("m Connected machine") && !text.contains("This machine"),
            "{text}"
        );
        assert!(
            text.contains("1 shell") && !text.contains("watch --release"),
            "{text}"
        );
        assert!(text.contains("cargo test --workspace"), "{text}");
    }

    #[test]
    fn compact_team_keeps_the_first_branch_and_opens_the_visible_selection_after_scroll() {
        use crate::session::Modal;

        let mut app = app_with_board();
        app.fresh = true;
        app.transcript.info = json!({"id":"ses-master","title":"Lead"});
        app.draft.insert("keep this");
        let swarm = app.rail_swarm.as_mut().unwrap();
        swarm.dirty = false;
        swarm.settle(Ok(json!({"groupID":"proj-1","nodes":[
            {"sessionID":"ses-master","title":"Lead","role":"master","state":"running"},
            {"sessionID":"scout","parentSessionID":"ses-master","title":"Scout","role":"subagent","state":"running"},
            {"sessionID":"sup","parentSessionID":"ses-master","title":"Supervisor","role":"supervisor","state":"supervising"},
            {"sessionID":"api","parentSessionID":"sup","title":"API member","role":"member","state":"running","model":{"providerID":"local","id":"api-model"}},
            {"sessionID":"tests","parentSessionID":"api","title":"Test runner","role":"subagent","state":"completed","model":{"providerID":"local","id":"test-model"}},
            {"sessionID":"lint","parentSessionID":"api","title":"Lint","role":"subagent","state":"failed"},
            {"sessionID":"ui","parentSessionID":"sup","title":"UI member","role":"member","state":"waiting","detail":"Which layout?"},
            {"sessionID":"docs","parentSessionID":"ui","title":"Docs","role":"subagent","state":"idle"}
        ]})));
        app.modal = Modal::Swarm(Page::board(app.id.clone()));
        let small = (48, 24);
        let wide = (200, 52);
        let draw = |app: &App, size| crate::testing::grid(&crate::view::frame(app, size));
        let selected = |app: &App, size| {
            let grid = draw(app, size);
            let edge = if size == small { 3 } else { 63 };
            grid.rows()
                .into_iter()
                .enumerate()
                .filter_map(|(y, line)| (grid.row(y)[edge].symbol() == "▌").then_some(line))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(app.probe(Key::Char('t'), small), "none");
        let rows = draw(&app, small).rows();
        let mut previous = 6;
        for (name, col, status) in [
            ("Lead", 7, "running"),
            ("Scout", 10, "running"),
            ("Supervisor", 10, "supervising"),
            ("API member", 13, "running"),
            ("Test runner", 16, "completed"),
        ] {
            let row = rows
                .iter()
                .position(|line| line.contains(name))
                .unwrap_or_else(|| panic!("{name}: {}", rows.join("\n")));
            assert!(
                row > previous && row < 19 && rows[row].contains(status),
                "{}",
                rows[row]
            );
            assert_eq!(
                crate::terminal::cell_width(rows[row].split_once(name).unwrap().0),
                col
            );
            previous = row;
        }
        for key in [
            Key::MouseDown {
                row: previous,
                col: 16,
            },
            Key::Click {
                row: previous,
                col: 16,
            },
        ] {
            assert_eq!(app.probe(key, small), "none");
        }
        for size in [small, wide, small] {
            let shown = selected(&app, size);
            for detail in [
                "Test runner",
                "completed",
                "subagent",
                "This machine",
                "local/test-model",
            ] {
                assert!(shown.contains(detail), "{size:?} {detail}: {shown}");
            }
            assert!(
                !shown.contains("Stop") && !shown.contains("api-model"),
                "{shown}"
            );
        }
        for (key, name) in [
            (Key::End, "Docs"),
            (
                Key::Wheel {
                    up: true,
                    row: 12,
                    col: 14,
                },
                "Which layout?",
            ),
            (
                Key::Wheel {
                    up: false,
                    row: 12,
                    col: 14,
                },
                "Docs",
            ),
            (Key::Home, "Lead"),
            (Key::Down, "Scout"),
            (Key::Down, "Supervisor"),
            (Key::Down, "API member"),
        ] {
            assert_eq!(app.probe(key, small), "none");
            let shown = selected(&app, small);
            assert!(shown.contains(name), "{name}: {shown}");
        }
        let shown = selected(&app, wide);
        assert!(
            shown.contains("API member") && shown.contains("local/api-model"),
            "{shown}"
        );
        let Modal::Swarm(mut page) = std::mem::replace(&mut app.modal, Modal::None) else {
            panic!("lost Team")
        };
        assert!(
            matches!(page.key(&app, &Key::Enter, crate::atelier::page_body(wide, 0)), Outcome::Open(id) if id == "api")
        );
        assert_eq!(app.draft.text(), "keep this");
        assert!(!app.has_local_submissions());
    }

    #[test]
    fn team_navigation_keeps_session_order_and_never_opens_a_reassigned_shell() {
        let mut app = live_team();
        let mut page = Page::open(false, Some("api".into()));
        let size = (140, 36);
        page.key(&app, &Key::Down, size);
        assert!(matches!(page.key(&app, &Key::Enter, size), Outcome::Open(id) if id == "review"));
        page.key(&app, &Key::Down, size);
        assert!(
            matches!(page.key(&app, &Key::Enter, (48, 18)), Outcome::Output(id) if id == "sh-test")
        );
        page.key(&app, &Key::Left, size);
        assert!(matches!(page.key(&app, &Key::Enter, size), Outcome::Open(id) if id == "review"));
        page.key(&app, &Key::Right, size);
        app.shells.reverse();
        assert!(
            matches!(page.key(&app, &Key::Enter, size), Outcome::Output(id) if id == "sh-test")
        );
        app.shells
            .iter_mut()
            .find(|shell| shell.id == "sh-test")
            .unwrap()
            .owner = "api".into();
        assert!(matches!(page.key(&app, &Key::Enter, size), Outcome::None));
        assert!(matches!(
            page.key(&app, &Key::Char('x'), size),
            Outcome::None
        ));
    }

    #[test]
    fn stop_and_output_target_the_exact_active_row_by_key_or_click() {
        use crate::operations::Kind;
        let mut app = live_team();
        let mut page = Page::open(false, Some("api".into()));
        for size in [(140, 36), (80, 24)] {
            page.key(&app, &Key::Home, size);
            assert!(matches!(
                page.key(&app, &Key::Char('x'), size),
                Outcome::None
            ));
            page.key(&app, &Key::Down, size);
            page.key(&app, &Key::Down, size);
            assert!(matches!(page.key(&app, &Key::Char('x'), size),
                Outcome::Stop(Kind::Agent, id, parent) if id == "review" && parent == "api"));
            let text = team_text(&app, &page, size);
            let (row, line) = text
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains("cargo test --workspace"))
                .unwrap();
            let col = crate::terminal::cell_width(&line[..line.find("Stop").unwrap()]);
            assert!(matches!(page.key(&app, &Key::Click { row, col }, size),
                Outcome::Stop(Kind::Shell, id, owner) if id == "sh-test" && owner == "review"));
            app.fresh = false;
            assert!(matches!(
                page.key(&app, &Key::Char('x'), size),
                Outcome::None
            ));
            app.fresh = true;
        }
    }

    #[test]
    fn attention_reveals_folded_questions_and_controls_ignore_stale_ownership() {
        let mut app = live_team();
        let mut page = Page::open(false, Some("api".into()));
        let size = (110, 32);
        app.rail_swarm.as_mut().unwrap().data["nodes"][2]["state"] = json!("waiting");
        app.rail_swarm.as_mut().unwrap().data["nodes"][2]["detail"] = json!("Approve the change?");
        page.key(&app, &Key::Char(' '), size);
        assert!(!team_text(&app, &page, size).contains("Approve the change?"));
        page.key(&app, &Key::Tab, size);
        assert_eq!(page.selected_id(), Some("review"));
        let text = team_text(&app, &page, size);
        assert!(text.contains("Approve the change?"), "{text}");
        let (row, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("Atlas"))
            .unwrap();
        let col = crate::terminal::cell_width(&line[..line.find("Stop").unwrap()]);
        let mut restored = Page::open(false, Some("review".into()));
        assert!(team_text(&app, &restored, size).contains("Approve the change?"));
        app.rail_swarm.as_mut().unwrap().data["nodes"][2]["parentSessionID"] = json!("docs");
        assert!(matches!(
            restored.key(&app, &Key::Char('x'), size),
            Outcome::None
        ));
        assert!(matches!(
            page.key(&app, &Key::Click { row, col }, size),
            Outcome::None
        ));
        assert!(matches!(
            page.key(&app, &Key::Char('x'), size),
            Outcome::None
        ));
        app.fresh = false;
        assert!(!team_text(&app, &page, size).contains("Stop"));
    }

    #[test]
    fn a_filter_click_selects_the_displayed_project_and_preserves_the_draft() {
        let mut app = live_team();
        app.draft.insert("keep my draft");
        let mut page = Page::open(false, Some("api".into()));
        let size = (80, 24);
        let click = |page: &mut Page, label: &str| {
            let text = team_text(&app, page, size);
            let (row, line) = text
                .lines()
                .enumerate()
                .filter(|(_, line)| line.contains(label))
                .min_by_key(|(row, _)| row.abs_diff(size.1 / 2))
                .unwrap_or_else(|| panic!("{text}"));
            let col = crate::terminal::cell_width(&line[..line.find(label).unwrap()]);
            assert!(matches!(
                page.key(&app, &Key::Click { row, col }, size),
                Outcome::None
            ));
        };
        click(&mut page, "All projects");
        click(&mut page, "Handbook");
        assert!(matches!(page.key(&app, &Key::Enter, size), Outcome::Open(id) if id == "docs"));
        click(&mut page, "All machines");
        click(&mut page, "This machine");
        assert!(team_text(&app, &page, size).contains("m This machine"));
        assert!(matches!(page.key(&app, &Key::Escape, size), Outcome::Close));
        assert_eq!(app.draft.text(), "keep my draft");
    }

    #[test]
    fn the_team_card_retains_counts_while_folding_commands_and_skips_other_families() {
        let mut app = live_team();
        let mut page = Page::open(false, Some("api".into()));
        let size = (140, 36);
        page.key(&app, &Key::Char(' '), size);
        let folded = team_text(&app, &page, size);
        assert!(
            folded.contains("▸ API worker")
                && folded.contains("1 active subagent")
                && folded.contains("2 shells"),
            "{folded}"
        );
        assert!(
            !folded.contains("Review the API handler")
                && !folded.contains("cargo test")
                && !folded.contains("watch --release")
        );
        page.key(&app, &Key::Char(' '), size);
        app.shells[1].info["status"] = json!("exited");
        let current = team_text(&app, &page, size);
        assert!(
            current.contains("1 shell")
                && !current.contains("1 shells")
                && current.contains("watch --release")
                && !current.contains("cargo test"),
            "{current}"
        );
        app.shell_coverage = crate::shell::Coverage::Partial;
        assert!(team_text(&app, &page, size).contains("1+ shells"));
    }

    #[test]
    fn project_choice_keeps_ancestors_and_escape_dismisses_only_the_menu() {
        let app = live_team();
        let mut page = Page::open(false, Some("api".into()));
        let size = (110, 34);
        page.key(&app, &Key::Char('f'), size);
        let menu = team_text(&app, &page, size);
        assert!(
            menu.contains("Checkout") && menu.contains("Handbook"),
            "{menu}"
        );
        page.key(&app, &Key::End, size);
        assert!(matches!(page.key(&app, &Key::Escape, size), Outcome::None));
        assert_eq!(page.selected_id(), Some("api"));
        page.key(&app, &Key::Char('f'), size);
        page.key(&app, &Key::End, size);
        page.key(&app, &Key::Enter, size);
        let filtered = team_text(&app, &page, size);
        assert!(
            filtered.contains("Release master")
                && filtered.contains("Docs writer")
                && !filtered.contains("API worker")
                && !filtered.contains("watch --release"),
            "{filtered}"
        );
        page.key(&app, &Key::Home, size);
        assert!(matches!(page.key(&app, &Key::Enter, size), Outcome::Open(id) if id == "docs"));
        page.key(&app, &Key::Char('f'), size);
        page.key(&app, &Key::Home, size);
        page.key(&app, &Key::Enter, size);
        assert!(team_text(&app, &page, size).contains("watch --release"));
        for narrow in [(24, 8), (36, 14), (59, 18), (80, 22)] {
            page.key(&app, &Key::End, narrow);
            let text = team_text(&app, &page, narrow);
            assert!(text.contains("Docs") && text.contains("esc back"), "{text}");
        }
    }

    #[test]
    fn a_long_running_command_wraps_without_cutting_its_end_or_moving_the_next_hit() {
        let mut app = app_with_board();
        app.shells = vec![crate::shell::Shell {
            id: "sh_one".into(),
            owner: "ses-master".into(),
            session: "Master".into(),
            label: "Master".into(),
            location: None,
            info: json!({"command":"cargo test --locked --package widget --features imagery --test workspace_navigation --no-fail-fast -- --exact verify-final-case","status":"running"}),
        }];
        for size in [(80, 24), (140, 42)] {
            let mut page = Page::open(false, None);
            let frame = render(&app, &page, size, 0);
            let shown = frame
                .lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                shown.contains("current Session") && shown.contains("verify-final-case"),
                "{shown}"
            );
            let row = frame
                .lines
                .iter()
                .position(|l| {
                    l.text.contains("Builder") && (l.text.contains("└─") || l.text.contains("├─"))
                })
                .unwrap();
            let (tail, command) = frame
                .lines
                .iter()
                .enumerate()
                .find(|(_, line)| line.text.contains("verify-final-case"))
                .unwrap();
            assert!(!command.text.contains("cargo test"));
            let end = crate::terminal::cell_width(
                &command.text[..command.text.find("verify-final-case").unwrap()],
            );
            let click = Key::Click {
                row: tail,
                col: end,
            };
            assert!(matches!(page.key(&app, &click, size), Outcome::None));
            assert!(matches!(page.key(&app, &click, size), Outcome::Output(id) if id == "sh_one"));
            let line = &frame.lines[row].text;
            let col = crate::terminal::cell_width(&line[..line.find("Builder").unwrap()]);
            page.key(&app, &Key::Click { row, col }, size);
            assert_eq!(page.selected_id(), Some("ses-worker"));
        }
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
            assert!(text(&page).contains("All machines"));
            page.key(&app, &Key::Char('m'), size);
            assert!(text(&page).contains("Only the connected runtime is known."));
            assert!(matches!(page.key(&app, &Key::Escape, size), Outcome::None));
            page.key(&app, &Key::Char('m'), size);
            page.key(&app, &Key::Down, size);
            page.key(&app, &Key::Enter, size);
            let filtered = text(&page);
            assert!(filtered.contains("m This machine"), "{filtered}");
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
    fn a_paused_subagent_keeps_its_own_office_lane_and_stays_active() {
        let mut app = live_team();
        let swarm = app.rail_swarm.as_mut().unwrap();
        swarm.event(&json!({"type":"session.task.updated","data":{"sessionID":"review","change":{"type":"paused"}}}));
        let rows = rail_rows(&swarm.data);
        let row = rows.iter().find(|r| r.id == "review").unwrap();
        assert_eq!(state_glyph(row, Some(1)), ("Ⅱ", WARNING));
        assert_eq!(state_glyph(row, None), state_glyph(row, Some(5)));
        for office in [false, true] {
            let page = Page::open(office, Some("review".into()));
            let text = team_text(&app, &page, (160, 48));
            assert!(text.contains("paused"), "{text}");
            if office {
                assert!(text.contains("1 paused"), "{text}");
            } else {
                assert!(text.contains("1 active subagent"), "{text}");
            }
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
