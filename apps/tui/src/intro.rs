use crate::{
    chrome::{ERROR, INFO, SEPARATOR, SUBDUED, SUCCESS},
    dialog::{self, PANEL, style},
    projects::Canvas,
    session::App,
    sheet_view::{DOWN, LEFT, Pulse, RIGHT, UP, junction},
    style::Color,
};
use std::collections::BTreeMap;

pub(crate) const MIN_SIZE: (usize, usize) = (100, 30);
pub(crate) const ZONE_MIN: usize = 9;
pub(crate) const ZONE_MAX: usize = 14;
/// The sequence is over at this point, and the final frame holds.
pub(crate) const END: u64 = 5_600;
/// After the sequence the gate keeps breathing for this long, then the landing rests.
pub(crate) const HOLD: u64 = 12_000;
const STAGES: [(u64, f64); 3] = [(0, 0.55), (1_700, 0.8), (3_300, 1.0)];

#[derive(Debug, Default)]
pub(crate) struct Intro {
    pub started: Option<u64>,
    pub stopped: bool,
}

impl Intro {
    pub(crate) fn begin(&mut self, now: u64) {
        self.started.get_or_insert(now);
    }

    pub(crate) fn stop(&mut self) {
        self.stopped = true;
    }
}

/// The hour of day at `ms` since the epoch in a zone `offset` seconds from UTC.
pub(crate) fn hour_at(ms: i64, offset: i64) -> u64 {
    ((ms.div_euclid(1000) + offset).rem_euclid(86_400) / 3600) as u64
}

pub(crate) fn greeting(hour: u64) -> &'static str {
    match hour {
        5..=11 => "Good morning.",
        12..=16 => "Good afternoon.",
        17..=21 => "Good evening.",
        _ => "Good night.",
    }
}

/// The landing carries the intro only on a terminal of at least 100x30 with animations on.
pub(crate) fn eligible(app: &App, (width, height): (usize, usize)) -> bool {
    app.id.is_none() && app.settings.animations() && width >= MIN_SIZE.0 && height >= MIN_SIZE.1
}

/// Rows of the empty landing space the intro takes, or none when there is too little room.
pub(crate) fn zone(app: &App, size: (usize, usize), free: usize) -> Option<usize> {
    (eligible(app, size) && free >= ZONE_MIN).then_some(free.min(ZONE_MAX))
}

fn elapsed(app: &App) -> Option<u64> {
    app.home_intro
        .started
        .map(|started| app.presentation_time().saturating_sub(started))
}

/// True while the intro or the gate's breathing after it changes the frame, so an idle landing
/// asks for no more frames.
pub(crate) fn moving(app: &App, size: (usize, usize)) -> bool {
    eligible(app, size)
        && !app.home_intro.stopped
        && elapsed(app).is_some_and(|time| time < END + HOLD)
}

fn muted(color: Color) -> Color {
    dialog::dim_by(style(color, color, false), 55)
        .foreground_color
        .unwrap_or(color)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Prompt,
    Agent,
    Child,
    Diff,
    Shell,
    Gate,
}

struct Part {
    kind: Kind,
    column: usize,
    row: Option<bool>,
    appears: u64,
}

const PARTS: [Part; 7] = [
    Part {
        kind: Kind::Prompt,
        column: 0,
        row: None,
        appears: 250,
    },
    Part {
        kind: Kind::Agent,
        column: 1,
        row: None,
        appears: 1_000,
    },
    Part {
        kind: Kind::Child,
        column: 2,
        row: Some(false),
        appears: 1_800,
    },
    Part {
        kind: Kind::Child,
        column: 2,
        row: Some(true),
        appears: 2_000,
    },
    Part {
        kind: Kind::Diff,
        column: 3,
        row: Some(false),
        appears: 2_800,
    },
    Part {
        kind: Kind::Shell,
        column: 3,
        row: Some(true),
        appears: 3_000,
    },
    Part {
        kind: Kind::Gate,
        column: 4,
        row: None,
        appears: 4_200,
    },
];

/// Wires between parts by index: from, to, and the time window the wire draws in.
const WIRES: [(usize, usize, u64, u64); 6] = [
    (0, 1, 650, 1_000),
    (1, 2, 1_700, 2_200),
    (1, 3, 1_800, 2_300),
    (2, 4, 2_700, 3_000),
    (3, 5, 2_800, 3_100),
    (5, 6, 3_800, 4_500),
];

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

fn stage(time: u64) -> f64 {
    STAGES
        .iter()
        .rev()
        .find(|(from, _)| time >= *from)
        .map_or(1.0, |(_, scale)| *scale)
}

/// Below this width the canvas stacks its stages top to bottom beside the landing block.
const TALL: usize = 60;

fn tall(width: usize, height: usize, scale: f64) -> Vec<Rect> {
    let sheet = 3;
    let gap = (height.saturating_sub(5 * sheet) / 4).clamp(1, 3);
    let y0 = height.saturating_sub(5 * sheet + 4 * gap) / 2;
    let w = (width.saturating_sub(3) / 2).clamp(9, 18);
    let (cx, cy) = (width as f64 / 2.0, height as f64 / 2.0);
    PARTS
        .iter()
        .map(|part| {
            let x = match part.row {
                None => width.saturating_sub(w) / 2,
                Some(false) => (width / 2).saturating_sub(w + 1),
                Some(true) => width / 2 + 1,
            };
            let y = y0 + part.column * (sheet + gap);
            let wide = ((w as f64 * scale).round() as usize).max(9);
            let mid = (x as f64 + w as f64 / 2.0 - cx) * scale + cx;
            let line = (y as f64 + sheet as f64 / 2.0 - cy) * scale + cy;
            Rect {
                x: (mid - wide as f64 / 2.0).round().max(0.0) as usize,
                y: (line - sheet as f64 / 2.0).round().max(0.0) as usize,
                w: wide,
                h: sheet,
            }
        })
        .collect()
}

fn rects(width: usize, height: usize, scale: f64) -> Vec<Rect> {
    if width < TALL {
        return tall(width, height, scale);
    }
    let gap = 5;
    let column = (width.saturating_sub(4 * gap) / 5).clamp(10, 20);
    let span = 5 * column + 4 * gap;
    let x0 = width.saturating_sub(span) / 2;
    let sheet = (height.saturating_sub(1) / 2).clamp(3, 5);
    let pair = 2 * sheet + 1;
    let top = height.saturating_sub(pair) / 2;
    let middle = height.saturating_sub(sheet) / 2;
    let (cx, cy) = (width as f64 / 2.0, height as f64 / 2.0);
    PARTS
        .iter()
        .map(|part| {
            let x = x0 + part.column * (column + gap);
            let y = match part.row {
                None => middle,
                Some(false) => top,
                Some(true) => top + sheet + 1,
            };
            let w = ((column as f64 * scale).round() as usize).max(9);
            let h = ((sheet as f64 * scale).round() as usize).max(3);
            let mid = (x as f64 + column as f64 / 2.0 - cx) * scale + cx;
            let line = (y as f64 + sheet as f64 / 2.0 - cy) * scale + cy;
            Rect {
                x: (mid - w as f64 / 2.0).round().max(0.0) as usize,
                y: (line - h as f64 / 2.0).round().max(0.0) as usize,
                w,
                h,
            }
        })
        .collect()
}

fn progress(time: u64, from: u64, to: u64) -> f64 {
    if time <= from {
        0.0
    } else if time >= to {
        1.0
    } else {
        (time - from) as f64 / (to - from) as f64
    }
}

fn route(from: Rect, to: Rect) -> Vec<(usize, usize)> {
    let (x0, y0) = (from.x + from.w, from.y + from.h / 2);
    let (x1, y1) = (to.x.saturating_sub(1), to.y + to.h / 2);
    if x1 <= x0 {
        return Vec::new();
    }
    let xm = x0 + (x1 - x0) / 2;
    let mut cells: Vec<(usize, usize)> = (x0..xm).map(|x| (x, y0)).collect();
    let (low, high) = (y0.min(y1), y0.max(y1));
    let vertical = (low..=high).collect::<Vec<_>>();
    if y1 >= y0 {
        cells.extend(vertical.iter().map(|y| (xm, *y)));
    } else {
        cells.extend(vertical.iter().rev().map(|y| (xm, *y)));
    }
    cells.extend((xm + 1..=x1).map(|x| (x, y1)));
    cells
}

fn route_down(from: Rect, to: Rect) -> Vec<(usize, usize)> {
    let (x0, y0) = (from.x + from.w / 2, from.y + from.h);
    let (x1, y1) = (to.x + to.w / 2, to.y.saturating_sub(1));
    if y1 < y0 {
        return Vec::new();
    }
    let ym = y0 + (y1 - y0) / 2;
    let mut cells: Vec<(usize, usize)> = (y0..ym).map(|y| (x0, y)).collect();
    if x1 >= x0 {
        cells.extend((x0..=x1).map(|x| (x, ym)));
    } else {
        cells.extend((x1..=x0).rev().map(|x| (x, ym)));
    }
    cells.extend((ym + 1..=y1).map(|y| (x1, y)));
    cells
}

fn mask(from: (usize, usize), to: (usize, usize)) -> u8 {
    match (to.0.cmp(&from.0), to.1.cmp(&from.1)) {
        (std::cmp::Ordering::Greater, _) => RIGHT,
        (std::cmp::Ordering::Less, _) => LEFT,
        (_, std::cmp::Ordering::Greater) => DOWN,
        _ => UP,
    }
}

fn bar(canvas: &mut Canvas, (x, y): (usize, usize), room: usize, share: f64, ink: Color) -> usize {
    let cells = ((room as f64 * share).round() as usize).min(room);
    if cells == 0 {
        return x;
    }
    canvas.text(x, y, x + cells, &"━".repeat(cells), ink, false)
}

type Skeleton = (Option<(&'static str, Color)>, f64, Color);

fn sheet(
    canvas: &mut Canvas,
    (ox, oy): (usize, usize),
    rect: Rect,
    kind: Kind,
    age: u64,
    pulse: Pulse,
) {
    let Rect { x, y, w, h } = rect;
    let (x, y) = (ox + x, oy + y);
    let gate = kind == Kind::Gate;
    for row in 0..h {
        canvas.text(x, y + row, x + w, &" ".repeat(w), SUBDUED, false);
        canvas.band(x, y + row, w, PANEL);
        canvas.text(
            x,
            y + row,
            x + 1,
            "▌",
            if gate { pulse.ink() } else { SEPARATOR },
            false,
        );
    }
    let fill = (age as f64 / 600.0).min(1.0);
    let inner = w.saturating_sub(4);
    let left = x + 2;
    let bar_ink = muted(SUBDUED);
    let rows = h - 2;
    let lines: Vec<Skeleton> = match kind {
        Kind::Prompt => vec![
            (None, 0.45, SUBDUED),
            (None, 0.9, bar_ink),
            (None, 0.6, bar_ink),
        ],
        Kind::Agent => vec![
            (None, 0.55, SUBDUED),
            (None, 0.85, bar_ink),
            (None, 0.7, bar_ink),
            (None, 0.45, bar_ink),
        ],
        Kind::Child => vec![
            (None, 0.6, SUBDUED),
            (None, 0.75, bar_ink),
            (None, 0.5, bar_ink),
        ],
        Kind::Diff => vec![
            (Some(("+", SUCCESS)), 0.65, SUCCESS),
            (Some(("−", ERROR)), 0.5, ERROR),
            (Some(("+", SUCCESS)), 0.4, SUCCESS),
        ],
        Kind::Shell => vec![(Some(("$", SUBDUED)), 0.55, bar_ink)],
        Kind::Gate => vec![
            (Some(("◆", pulse.ink())), 0.55, pulse.ink()),
            (None, 0.8, bar_ink),
            (None, 0.5, bar_ink),
        ],
    };
    for (row, (mark, share, ink)) in lines.iter().take(rows).enumerate() {
        let y = y + 1 + row;
        let mut at = left;
        if let Some((glyph, glyph_ink)) = mark {
            at = canvas.text(at, y, x + w, &format!("{glyph} "), *glyph_ink, true);
        }
        let room = inner.saturating_sub(at - left);
        let end = bar(canvas, (at, y), room, share * fill, *ink);
        if kind == Kind::Shell && fill >= 1.0 {
            canvas.text(end + 1, y, x + w - 1, "✓", SUCCESS, true);
        }
    }
    if gate && rows > lines.len() && fill >= 1.0 {
        let y = y + rows;
        let at = canvas.text(left, y, x + w - 1, "[━━] ", pulse.ink(), false);
        canvas.text(at, y, x + w - 1, "[━━]", muted(SUBDUED), false);
    }
}

/// How many skeleton sheets have appeared by `time` milliseconds into the sequence.
pub(crate) fn sheets_at(time: u64) -> usize {
    PARTS.iter().filter(|part| time >= part.appears).count()
}

/// The living canvas: skeleton sheets appear, wires draw cell by cell, a fork splits, a gate
/// breathes, and the camera steps from a small layout to the full one. Illustrative only: no
/// names, numbers or text of any Session. Draws into `canvas` at `origin` inside a `width` by
/// `height` zone.
pub(crate) fn draw(
    canvas: &mut Canvas,
    app: &App,
    origin: (usize, usize),
    (width, height): (usize, usize),
    breathing: bool,
) {
    let time = match (app.home_intro.stopped, elapsed(app)) {
        (true, _) => END,
        (false, Some(time)) => crate::ink::sample(time).min(END),
        (false, None) => 0,
    };
    let pulse = if breathing && time >= PARTS[6].appears {
        Pulse::of(app)
    } else {
        Pulse::STILL
    };
    let layout = rects(width, height, stage(time));
    let (enter, leave) = if width < TALL {
        (UP, DOWN)
    } else {
        (LEFT, RIGHT)
    };
    let mut cells: BTreeMap<(usize, usize), (u8, Color, bool)> = BTreeMap::new();
    for (from, to, begin, finish) in WIRES {
        if time < begin {
            continue;
        }
        let path = if width < TALL {
            route_down(layout[from], layout[to])
        } else {
            route(layout[from], layout[to])
        };
        let reach = (path.len() as f64 * progress(time, begin, finish)).ceil() as usize;
        let pending = to == 6;
        let settled = time >= END;
        for (at, cell) in path.iter().enumerate().take(reach) {
            let mut bits = 0;
            bits |= if at == 0 {
                enter
            } else {
                mask(*cell, path[at - 1])
            };
            if let Some(next) = path.get(at + 1) {
                bits |= mask(*cell, *next);
            } else {
                bits |= leave;
            }
            let head = at + 1 == reach && reach < path.len();
            let ink = if pending {
                pulse.ink()
            } else if head {
                INFO
            } else if settled {
                SEPARATOR
            } else {
                muted(INFO)
            };
            let entry = cells.entry(*cell).or_insert((0, ink, head));
            entry.0 |= bits;
            entry.2 |= head;
            if pending || head {
                entry.1 = ink;
            }
        }
    }
    for ((x, y), (bits, ink, head)) in cells {
        let glyph = if bits == LEFT | RIGHT {
            "─"
        } else if bits & UP != 0 || bits & DOWN != 0 {
            junction(bits)
        } else {
            "─"
        };
        canvas.text(origin.0 + x, origin.1 + y, canvas.width(), glyph, ink, head);
    }
    for (index, part) in PARTS.iter().enumerate().take(sheets_at(time)) {
        sheet(
            canvas,
            origin,
            layout[index],
            part.kind,
            time - part.appears,
            pulse,
        );
    }
}
