use crate::{
    atelier::{Hotspot, Intent},
    chrome::{BACKGROUND, ERROR, INFO, LABEL, RAISED, SEPARATOR, SUBDUED, SUCCESS, TEXT},
    dialog::{self, style},
    projects::Canvas,
    session::App,
    sheet::{Board, Child, Event, EventKind, Outcome, Unit},
    sheet_view::{Pulse, elapsed, outcome_ink},
    style::Color,
    terminal,
};

pub(crate) const MIN_SEGMENT: usize = 4;
pub(crate) const MAX_LIVE_SEGMENT: usize = 24;
pub(crate) const LANES: usize = 4;
const GUTTER: usize = 6;
const GAP: usize = 3;
const LANE: usize = 3;
const TOP_ROWS: usize = 6;
/// The most events of the previous unit the Timeline shows above the selected one.
const PREVIOUS_MAX: usize = 6;

pub(crate) fn live(unit: &Unit) -> bool {
    matches!(unit.outcome, Outcome::Running | Outcome::Waiting)
}

fn muted(color: Color) -> Color {
    dialog::dim_by(style(color, color, false), 55)
        .foreground_color
        .unwrap_or(color)
}

fn weight(unit: &Unit) -> Option<u64> {
    if live(unit) {
        return None;
    }
    let span = unit.ended?.checked_sub(unit.started?)?;
    Some((span / 1000).max(1))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Segment {
    pub unit: usize,
    pub start: usize,
    pub width: usize,
}

/// One segment per prompt unit around the selected one. A segment is as wide as its duration
/// when that is known and as wide as a typical unit otherwise, never narrower than
/// `MIN_SEGMENT` so every unit stays clickable, and a running or waiting segment never wider
/// than `MAX_LIVE_SEGMENT`.
pub(crate) fn ribbon(units: &[Unit], selected: usize, room: usize) -> Vec<Segment> {
    let count = units.len();
    let fit = ((room + 1) / (MIN_SEGMENT + 1)).min(count);
    if fit == 0 {
        return Vec::new();
    }
    let first = selected.saturating_sub(fit / 2).min(count - fit);
    let window = &units[first..first + fit];
    let mut known = window.iter().filter_map(weight).collect::<Vec<_>>();
    known.sort_unstable();
    let typical = known.get(known.len() / 2).copied().unwrap_or(1);
    let weights = window
        .iter()
        .map(|unit| weight(unit).unwrap_or(typical))
        .collect::<Vec<_>>();
    let avail = room - (fit - 1);
    let mut widths: Vec<Option<usize>> = vec![None; fit];
    let shares = loop {
        let fixed = widths.iter().flatten().sum::<usize>();
        let free = avail.saturating_sub(fixed);
        let total = widths
            .iter()
            .zip(&weights)
            .filter(|(width, _)| width.is_none())
            .map(|(_, weight)| *weight)
            .sum::<u64>();
        if total == 0 {
            break Vec::new();
        }
        let share = |at: usize| (free as u64 * weights[at] / total) as usize;
        let clamped = (0..fit).find_map(|at| {
            if widths[at].is_some() {
                return None;
            }
            let width = share(at);
            if width < MIN_SEGMENT {
                Some((at, MIN_SEGMENT))
            } else if live(&window[at]) && width > MAX_LIVE_SEGMENT {
                Some((at, MAX_LIVE_SEGMENT))
            } else {
                None
            }
        });
        match clamped {
            Some((at, width)) => widths[at] = Some(width),
            None => break (0..fit).map(share).collect(),
        }
    };
    let mut leftover = avail
        .saturating_sub(widths.iter().flatten().sum::<usize>())
        .saturating_sub(
            shares
                .iter()
                .zip(&widths)
                .filter(|(_, width)| width.is_none())
                .map(|(share, _)| *share)
                .sum(),
        );
    let mut start = 0;
    (0..fit)
        .map(|at| {
            let mut width = widths[at].unwrap_or_else(|| shares[at]);
            if widths[at].is_none() && leftover > 0 && !live(&window[at]) {
                width += 1;
                leftover -= 1;
            }
            let segment = Segment {
                unit: first + at,
                start,
                width,
            };
            start += width + 1;
            segment
        })
        .collect()
}

fn segment_cell(
    outcome: Outcome,
    at: usize,
    width: usize,
    pulse: Pulse,
) -> (&'static str, Color, bool) {
    let last = at + 1 == width;
    match outcome {
        Outcome::Done => ("━", muted(SUCCESS), false),
        Outcome::Running if last => ("▌", INFO, true),
        Outcome::Running if flows(at, pulse) => ("╌", INFO, false),
        Outcome::Running => ("━", INFO, false),
        Outcome::Waiting if last => ("◆", pulse.ink(), true),
        Outcome::Waiting => ("━", pulse.ink(), false),
        Outcome::Failed => ("━", ERROR, false),
        Outcome::Interrupted | Outcome::NoReply => ("╌", SUBDUED, false),
    }
}

fn flows(at: usize, pulse: Pulse) -> bool {
    pulse.motion() && (at + 3 - pulse.step() % 3) % 3 == 2
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Prompt,
    Tool,
    Artifact,
    Reply,
    Gate,
    Fork,
    Merge,
    Cap,
    Now,
}

impl Mark {
    /// The node a settled event shows on the root thread.
    fn glyph(self) -> &'static str {
        match self {
            Self::Prompt => "●",
            Self::Tool => "◦",
            Self::Artifact => "▪",
            Self::Reply => "○",
            Self::Gate => "◆",
            Self::Fork | Self::Merge => "├",
            Self::Cap => "✕",
            Self::Now => "╎",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub mark: Mark,
    pub lane: usize,
    pub open: [Option<usize>; LANES],
    pub at: Option<u64>,
    pub label: String,
    pub status: Option<String>,
    pub took: Option<u64>,
    pub message: Option<String>,
    pub child: Option<usize>,
}

fn finished(child: &Child) -> Option<u64> {
    match child.state.as_str() {
        "completed" | "failed" | "lost" | "cancelled" => Some(child.ended.unwrap_or(0)),
        _ => None,
    }
}

fn failed(child: &Child) -> bool {
    matches!(child.state.as_str(), "failed" | "lost")
}

fn child_label(child: &Child) -> String {
    if child.description.is_empty() {
        child.agent.clone()
    } else {
        format!("{} · {}", child.agent, child.description)
    }
}

/// The git-graph rows of one unit in event order. The root thread is lane 0; a subagent forks
/// onto the first free lane, runs beside the root events that overlap it, and merges back
/// (`├─╯`) when it finishes, or ends in a `✕` when it failed. A running subagent stays open to
/// the end of the unit. Pending gates sit on the lane of the Session that raised them.
pub(crate) fn rows(unit: &Unit, gates: &[(&str, &str)]) -> Vec<Row> {
    let mut open: [Option<usize>; LANES] = [None; LANES];
    let row = |mark, lane, open: &[Option<usize>; LANES]| Row {
        mark,
        lane,
        open: *open,
        at: None,
        label: String::new(),
        status: None,
        took: None,
        message: None,
        child: None,
    };
    let mut out = vec![Row {
        label: "prompt".into(),
        message: Some(unit.id.clone()),
        ..row(Mark::Prompt, 0, &open)
    }];
    let close = |out: &mut Vec<Row>, open: &mut [Option<usize>; LANES], lane: usize| {
        let Some(at) = open[lane].take() else {
            return;
        };
        let child = &unit.children[at];
        let broke = failed(child);
        out.push(Row {
            at: child.ended,
            label: if broke {
                format!("{} failed", child.agent)
            } else {
                child.result.clone().unwrap_or_else(|| "returned".into())
            },
            status: Some(child.state.clone()),
            message: Some(child.message.clone()),
            child: Some(at),
            ..row(if broke { Mark::Cap } else { Mark::Merge }, lane, open)
        });
    };
    let due = |open: &[Option<usize>; LANES], now: Option<u64>| {
        (1..LANES)
            .filter(|lane| {
                open[*lane]
                    .and_then(|at| finished(&unit.children[at]))
                    .is_some_and(|end| now.is_none_or(|now| now >= end))
            })
            .collect::<Vec<_>>()
    };
    for event in &unit.events {
        if event.start.is_some() {
            for lane in due(&open, event.start) {
                close(&mut out, &mut open, lane);
            }
        }
        out.extend(event_row(unit, event, &mut open, row));
    }
    for lane in due(&open, None) {
        close(&mut out, &mut open, lane);
    }
    for (title, session) in gates {
        let lane = (1..LANES)
            .find(|lane| open[*lane].is_some_and(|at| unit.children[at].session == *session))
            .unwrap_or(0);
        out.push(Row {
            label: format!("needs you · {title}"),
            status: Some("waiting".into()),
            message: Some(
                unit.events
                    .last()
                    .map_or_else(|| unit.id.clone(), |event| event.message.clone()),
            ),
            ..row(Mark::Gate, lane, &open)
        });
    }
    if live(unit) && out.last().is_none_or(|last| last.mark != Mark::Gate) {
        out.push(Row {
            label: unit.activity.clone().unwrap_or_default(),
            ..row(Mark::Now, 0, &open)
        });
    }
    out
}

fn event_row(
    unit: &Unit,
    event: &Event,
    open: &mut [Option<usize>; LANES],
    row: impl Fn(Mark, usize, &[Option<usize>; LANES]) -> Row,
) -> Option<Row> {
    let mut made = Row {
        at: event.start.filter(|_| event.kind != EventKind::Reply),
        label: event.label.clone(),
        status: Some(event.status.clone()),
        took: event
            .end
            .zip(event.start)
            .and_then(|(end, start)| end.checked_sub(start)),
        message: Some(event.message.clone()),
        ..row(Mark::Tool, 0, open)
    };
    made.mark = match event.kind {
        EventKind::Reply => Mark::Reply,
        EventKind::Artifact => Mark::Artifact,
        EventKind::Tool => Mark::Tool,
        EventKind::Subagent => {
            let lane = (1..LANES).find(|lane| open[*lane].is_none());
            let (Some(at), Some(lane)) = (event.child, lane) else {
                return Some(made);
            };
            made.lane = lane;
            made.child = Some(at);
            made.label = child_label(&unit.children[at]);
            made.status = Some(unit.children[at].state.clone());
            made.took = None;
            open[lane] = Some(at);
            return Some(Row {
                mark: Mark::Fork,
                open: {
                    let mut before = *open;
                    before[lane] = None;
                    before
                },
                ..made
            });
        }
    };
    Some(made)
}

fn relative(unit: &Unit, at: Option<u64>) -> String {
    let Some(ms) = at
        .zip(unit.started)
        .and_then(|(at, start)| at.checked_sub(start))
    else {
        return String::new();
    };
    let seconds = ms / 1000;
    format!("+{}:{:02}", seconds / 60, seconds % 60)
}

fn glyph_ink(status: &str) -> Color {
    match status {
        "error" | "failed" | "lost" => ERROR,
        "completed" => SUCCESS,
        "waiting" => ERROR,
        _ => INFO,
    }
}

fn pill(status: &str) -> (&'static str, &'static str) {
    match status {
        "error" | "failed" | "lost" => ("✗", "failed"),
        "completed" => ("✓", "done"),
        "waiting" => ("!", "waiting"),
        "cancelled" | "cancelling" => ("◌", "stopped"),
        _ => ("●", "running"),
    }
}

pub(crate) struct Draw<'a> {
    pub app: &'a App,
    pub board: &'a Board,
    pub selected: usize,
    pub size: (usize, usize),
    pub pulse: Pulse,
    pub older: bool,
}

/// Colours resolved for the active theme, so blends and hues stay true in daylight.
struct Inks {
    info: Color,
    desk: Color,
    hues: Vec<Color>,
}

impl Inks {
    fn faded(&self, color: Color) -> Color {
        crate::ink::mix(color, self.desk, 0.45)
    }
}

/// The lanes that continue through the gap between two event rows: every child open on the
/// lower row, and the lane a merge or cap on the lower row closes.
fn through(below: &Row) -> Vec<usize> {
    (1..LANES)
        .filter(|lane| {
            below.open[*lane].is_some()
                || (*lane == below.lane && matches!(below.mark, Mark::Merge | Mark::Cap))
        })
        .collect()
}

fn thread(
    inks: &Inks,
    child: usize,
    finished_lane: bool,
    at: usize,
    pulse: Pulse,
) -> (&'static str, Color) {
    let hue = inks.hues[child];
    if finished_lane {
        return ("│", inks.faded(hue));
    }
    (
        "╎",
        if flows(at, pulse) {
            inks.faded(hue)
        } else {
            hue
        },
    )
}

/// The Timeline: the ribbon of prompt units, a blank row, then the selected unit as git-graph
/// lanes with a time gutter, the lanes three columns apart, the labels and the status column,
/// each 3 columns apart. Events take two rows each when the height allows, one when it is tight.
/// Returns whether anything drawn is live, which tells the caller whether the frame moves.
pub(crate) fn draw(canvas: &mut Canvas, spots: &mut Vec<Hotspot>, draw: Draw) -> bool {
    let Draw {
        app,
        board,
        selected,
        size: (width, height),
        pulse,
        older,
    } = draw;
    let x = 2;
    let room = width.saturating_sub(4);
    let units = &board.units;
    let Some(unit) = units.get(selected) else {
        canvas.text(x, 0, width, "No prompts yet", SUBDUED, false);
        return false;
    };
    let inks = Inks {
        info: crate::ink::token(app, INFO),
        desk: crate::ink::token(app, BACKGROUND),
        hues: unit
            .children
            .iter()
            .map(|child| crate::ink::hue_of(app, &child.session))
            .collect(),
    };
    let segments = ribbon(units, selected, room);
    let newest = board.units.last().is_some_and(|last| last.id == unit.id);
    let gates = board
        .gates
        .iter()
        .filter(|_| newest)
        .map(|gate| (gate.input.title.as_str(), gate.input.session.as_str()))
        .collect::<Vec<_>>();
    let live_on_screen = live(unit)
        || !gates.is_empty()
        || segments.iter().any(|segment| live(&units[segment.unit]));
    let pulse = if live_on_screen { pulse } else { Pulse::STILL };
    let at = canvas.text(x, 0, width, "TIMELINE", TEXT, true);
    canvas.text(
        at + 1,
        0,
        width,
        &format!("· {}", crate::sheet_view::plural(units.len(), "unit")),
        LABEL,
        false,
    );
    if older {
        let text = "‹ Older history · move before unit 1 to load it";
        let start = (x + room).saturating_sub(terminal::cell_width(text));
        canvas.text(start, 0, width, text, INFO, false);
        spots.push(Hotspot {
            row: 0,
            cols: start..x + room,
            intent: Intent::Older,
        });
    }
    for segment in &segments {
        let item = &units[segment.unit];
        let here = segment.unit == selected;
        let left = x + segment.start;
        let ordinal = item.number.to_string();
        let cells = terminal::cell_width(&ordinal);
        canvas.text(
            left + segment.width.saturating_sub(cells) / 2,
            1,
            left + segment.width,
            &ordinal,
            if here { TEXT } else { LABEL },
            here,
        );
        for cell in 0..segment.width {
            let (text, ink, bold) = segment_cell(item.outcome, cell, segment.width, pulse);
            let ink = if item.outcome == Outcome::Running {
                crate::ink::mix(
                    inks.faded(inks.info),
                    inks.info,
                    cell as f64 / segment.width.saturating_sub(1).max(1) as f64,
                )
            } else {
                ink
            };
            canvas.text(left + cell, 2, left + cell + 1, text, ink, bold);
            if here {
                canvas.text(left + cell, 3, left + cell + 1, "▔", INFO, false);
            }
        }
        if item.compacted && segment.start + segment.width < room {
            canvas.text(left + segment.width, 2, width, "┊", SEPARATOR, false);
        }
        for row in 1..=3 {
            spots.push(Hotspot {
                row,
                cols: left..left + segment.width,
                intent: Intent::Tick(item.id.clone()),
            });
        }
    }
    let title = unit
        .title
        .as_deref()
        .unwrap_or("Earlier prompt (history not loaded)");
    let facts = [
        Some(format!("{} {}", unit.outcome.glyph(), unit.outcome.word())),
        elapsed(unit),
        Some(crate::sheet_view::plural(unit.steps, "step")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let facts_width = terminal::cell_width(&facts);
    canvas.text(
        x,
        4,
        width,
        &terminal::trim_cells(&format!("▌ {title}"), room.saturating_sub(facts_width + 3)),
        TEXT,
        true,
    );
    canvas.text(
        (x + room).saturating_sub(facts_width),
        4,
        width,
        &facts,
        outcome_ink(unit.outcome),
        false,
    );
    let all = rows(unit, &gates);
    let space = height.saturating_sub(TOP_ROWS + 1);
    if space < 3 {
        return live_on_screen;
    }
    let rhythm = if all.len() * 2 <= space + 1 { 2 } else { 1 };
    let capacity = space.div_ceil(rhythm);
    let (skip, tail) = if all.len() > capacity {
        let hidden = all.len() - (capacity - 1);
        if live(unit) {
            (hidden, Some(hidden))
        } else {
            (0, None)
        }
    } else {
        (0, None)
    };
    let shown = &all[skip..(skip + capacity.min(all.len())).min(all.len())];
    let more =
        (all.len() > capacity).then(|| all.len() - shown.len() + usize::from(tail.is_none()));
    let used = all
        .iter()
        .flat_map(|row| {
            row.open
                .iter()
                .enumerate()
                .filter(|(_, child)| child.is_some())
                .map(|(lane, _)| lane + 1)
                .chain(std::iter::once(row.lane + 1))
        })
        .max()
        .unwrap_or(1);
    let graph = x + GUTTER + GAP;
    let label = graph + LANE * (used - 1) + 1 + GAP;
    let right = x + room;
    let mut top = TOP_ROWS;
    let spare = space.saturating_sub((shown.len() + usize::from(more.is_some())) * rhythm);
    let previous = selected
        .checked_sub(1)
        .filter(|_| more.is_none())
        .map(|at| &units[at]);
    if let Some(previous) = previous {
        let earlier = rows(previous, &[]);
        let count = (spare / rhythm)
            .saturating_sub(1)
            .min(earlier.len())
            .min(PREVIOUS_MAX);
        if count >= 2 {
            let title = previous
                .title
                .as_deref()
                .unwrap_or("Earlier prompt (history not loaded)");
            canvas.text(graph, top, width, "┆", SEPARATOR, false);
            canvas.text(
                label,
                top,
                width,
                &terminal::trim_cells(
                    &format!("{:02} · {title}", previous.number),
                    right.saturating_sub(label),
                ),
                LABEL,
                false,
            );
            for (index, row) in earlier[earlier.len() - count..].iter().enumerate() {
                let y = top + (index + 1) * rhythm;
                for gap in y + 1 - rhythm..y {
                    canvas.text(graph, gap, width, "│", SEPARATOR, false);
                }
                canvas.text(graph, y, width, row.mark.glyph(), SEPARATOR, false);
                canvas.text(
                    label,
                    y,
                    width,
                    &terminal::trim_cells(&row.label, right.saturating_sub(label)),
                    LABEL,
                    false,
                );
                if let Some(message) = &row.message {
                    spots.push(Hotspot {
                        row: y,
                        cols: x..right,
                        intent: Intent::Event(message.clone()),
                    });
                }
            }
            top += (count + 1) * rhythm;
            for gap in top + 1 - rhythm..top {
                canvas.text(graph, gap, width, "┆", SEPARATOR, false);
            }
        }
    }
    if let (Some(count), Some(_)) = (more, tail) {
        canvas.text(
            graph,
            top,
            width,
            &format!("┆ {count} earlier steps"),
            LABEL,
            false,
        );
        top += rhythm;
    }
    for (index, row) in shown.iter().enumerate() {
        let y = top + index * rhythm;
        if y >= height {
            break;
        }
        if rhythm == 2 && index > 0 {
            for lane in std::iter::once(0).chain(through(row)) {
                let (text, ink) = if lane == 0 {
                    if row.mark == Mark::Now {
                        ("╎", inks.info)
                    } else {
                        ("│", SEPARATOR)
                    }
                } else {
                    let child = row.open[lane].or(row.child).unwrap_or(0);
                    let closing = matches!(row.mark, Mark::Merge) && row.lane == lane;
                    let done = closing || finished(&unit.children[child]).is_some();
                    thread(&inks, child, done, y - 1, pulse)
                };
                canvas.text(graph + LANE * lane, y - 1, width, text, ink, false);
            }
        }
        draw_row(
            canvas,
            unit,
            &inks,
            row,
            (graph, label, right, y, index, rhythm),
            used,
            pulse,
        );
        if let Some(message) = &row.message {
            spots.push(Hotspot {
                row: y,
                cols: x..right,
                intent: Intent::Event(message.clone()),
            });
        }
    }
    if tail.is_none()
        && let Some(count) = more
    {
        let y = (top + shown.len() * rhythm).min(height - 1);
        canvas.text(
            graph,
            y,
            width,
            &format!("┆ {count} more steps"),
            LABEL,
            false,
        );
    }
    live_on_screen
}

fn draw_row(
    canvas: &mut Canvas,
    unit: &Unit,
    inks: &Inks,
    row: &Row,
    (graph, label, right, y, index, rhythm): (usize, usize, usize, usize, usize, usize),
    used: usize,
    pulse: Pulse,
) {
    let width = right + 2;
    let time = relative(unit, row.at);
    canvas.text(
        graph.saturating_sub(GUTTER + GAP),
        y,
        width,
        &format!("{time:>6}"),
        LABEL,
        false,
    );
    let at = |lane: usize| graph + LANE * lane;
    for lane in 0..used {
        let (text, ink) = if lane == 0 && row.mark == Mark::Now {
            (
                "╎",
                if flows(index, pulse) {
                    inks.faded(inks.info)
                } else {
                    inks.info
                },
            )
        } else if lane == 0 {
            ("│", SEPARATOR)
        } else if let Some(child) = row.open[lane] {
            thread(
                inks,
                child,
                finished(&unit.children[child]).is_some(),
                index,
                pulse,
            )
        } else {
            continue;
        };
        canvas.text(at(lane), y, width, text, ink, false);
    }
    let status = row.status.as_deref().unwrap_or("completed");
    let node = |canvas: &mut Canvas, text: &str, ink: Color, bold: bool| {
        canvas.text(at(row.lane), y, width, text, ink, bold);
    };
    let mut ink = TEXT;
    let mut bold = false;
    match row.mark {
        Mark::Prompt => {
            node(canvas, "●", INFO, true);
            ink = LABEL;
        }
        Mark::Tool => {
            node(
                canvas,
                "◦",
                if status == "completed" {
                    LABEL
                } else {
                    glyph_ink(status)
                },
                status != "completed",
            );
            ink = SUBDUED;
        }
        Mark::Artifact => node(canvas, "▪", TEXT, false),
        Mark::Reply => node(canvas, "○", TEXT, false),
        Mark::Gate => {
            node(canvas, "◆", pulse.ink(), true);
            ink = pulse.ink();
            bold = true;
        }
        Mark::Fork | Mark::Merge => {
            let (end, child) = (if row.mark == Mark::Fork { "╮" } else { "╯" }, row.child);
            let tone = child.map_or(inks.info, |child| inks.hues[child]);
            let tone = if row.mark == Mark::Merge {
                inks.faded(tone)
            } else {
                tone
            };
            canvas.text(at(0), y, width, "├", tone, false);
            for (lane, open) in row.open.iter().enumerate().take(row.lane).skip(1) {
                canvas.text(at(lane) - 2, y, width, "──", tone, false);
                canvas.text(
                    at(lane),
                    y,
                    width,
                    if open.is_some() { "┼" } else { "─" },
                    tone,
                    false,
                );
            }
            canvas.text(at(row.lane) - 2, y, width, "──", tone, false);
            canvas.text(at(row.lane), y, width, end, tone, row.mark == Mark::Fork);
            ink = if row.mark == Mark::Fork {
                TEXT
            } else {
                SUBDUED
            };
        }
        Mark::Cap => {
            node(canvas, "✕", ERROR, true);
            ink = ERROR;
            bold = true;
        }
        Mark::Now => {
            ink = INFO;
        }
    }
    let room = right.saturating_sub(label);
    let (pill_text, pill_ink) = match row.mark {
        Mark::Tool | Mark::Artifact | Mark::Fork | Mark::Merge | Mark::Gate => {
            let (glyph, word) = pill(status);
            let took = row.took.map_or_else(String::new, |ms| {
                format!("{}   ", crate::message::duration(ms))
            });
            (
                format!("{took}{glyph} {word}"),
                match (row.mark, status) {
                    (Mark::Gate, _) => pulse.ink(),
                    (_, "completed") => LABEL,
                    _ => glyph_ink(status),
                },
            )
        }
        _ => (String::new(), LABEL),
    };
    let pill_width = terminal::cell_width(&pill_text);
    let text_room = if room > pill_width + 12 {
        room - pill_width - GAP
    } else {
        room
    };
    match row.mark {
        Mark::Reply => {
            let lanes = (1..used)
                .filter(|lane| row.open[*lane].is_some())
                .map(at)
                .collect::<Vec<_>>();
            for col in at(row.lane) + 1..label {
                if !lanes.contains(&col) {
                    canvas.text(col, y, width, "─", SEPARATOR, false);
                }
            }
            let text = terminal::trim_cells(&row.label, text_room.saturating_sub(4));
            let cells = terminal::cell_width(&text) + 4;
            canvas.band(label, y, cells, RAISED);
            canvas.text(label + 2, y, width, &text, TEXT, false);
            if rhythm == 2 {
                let run = cells.saturating_sub(2);
                let top = format!("▗{}▖", "▄".repeat(run));
                let base = format!("▝{}▘", "▀".repeat(run));
                canvas.text(label, y - 1, width, &top, RAISED, false);
                canvas.text(label, y + 1, width, &base, RAISED, false);
            }
        }
        Mark::Now => {
            let at = canvas.text(label, y, width, "now", INFO, true);
            if !row.label.is_empty() {
                canvas.text(
                    at + 2,
                    y,
                    width,
                    &terminal::trim_cells(&format!("· {}", row.label), text_room),
                    SUBDUED,
                    false,
                );
            }
        }
        _ => {
            canvas.text(
                label,
                y,
                width,
                &terminal::trim_cells(&row.label, text_room),
                ink,
                bold,
            );
        }
    }
    if room > pill_width + 12 && !pill_text.is_empty() {
        canvas.text(right - pill_width, y, width, &pill_text, pill_ink, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(number: usize, outcome: Outcome, span: Option<(u64, u64)>) -> Unit {
        Unit {
            id: format!("u{number}"),
            number,
            title: None,
            files: Vec::new(),
            image: None,
            outcome,
            reason: None,
            steps: 1,
            tools: 0,
            started: span.map(|(start, _)| start),
            ended: span.map(|(_, end)| end),
            answer: None,
            agent: None,
            model: None,
            activity: None,
            children: Vec::new(),
            changes: Vec::new(),
            shells: Vec::new(),
            outcomes: Vec::new(),
            events: Vec::new(),
            compacted: false,
        }
    }

    #[test]
    fn the_ribbon_caps_a_waiting_segment_and_keeps_every_unit_clickable() {
        let units = vec![
            unit(1, Outcome::Done, Some((0, 60_000))),
            unit(2, Outcome::Done, Some((0, 1_000))),
            unit(3, Outcome::Waiting, None),
        ];
        let wide = ribbon(&units, 2, 190);
        assert_eq!(wide.len(), 3);
        assert!(
            wide[2].width <= MAX_LIVE_SEGMENT && wide[2].width >= MIN_SEGMENT,
            "{wide:?}"
        );
        assert!(wide[1].width >= MIN_SEGMENT, "{wide:?}");
        assert!(
            wide[0].width > wide[1].width,
            "duration sets width: {wide:?}"
        );
        assert!(
            wide.iter()
                .map(|segment| segment.start + segment.width)
                .max()
                <= Some(190),
            "{wide:?}"
        );

        let many = (1..=60)
            .map(|number| unit(number, Outcome::Done, Some((0, 5_000))))
            .collect::<Vec<_>>();
        let narrow = ribbon(&many, 59, 60);
        assert!(narrow.iter().any(|segment| segment.unit == 59));
        assert!(narrow.iter().all(|segment| segment.width >= MIN_SEGMENT));
        assert!(
            narrow
                .iter()
                .map(|segment| segment.start + segment.width)
                .max()
                <= Some(60),
            "{narrow:?}"
        );
    }

    fn child(session: &str, state: &str, ended: Option<u64>) -> Child {
        Child {
            message: "a1".into(),
            started: Some(0),
            ended,
            session: session.into(),
            agent: "explore".into(),
            description: String::new(),
            model: None,
            state: state.into(),
            result: None,
        }
    }

    fn event(kind: EventKind, start: u64, child: Option<usize>) -> Event {
        Event {
            message: "a1".into(),
            kind,
            label: "step".into(),
            status: "completed".into(),
            start: Some(start),
            end: None,
            child,
        }
    }

    #[test]
    fn lanes_fork_run_in_parallel_merge_back_and_end_failed_lanes_in_a_cap() {
        let mut item = unit(1, Outcome::Running, None);
        item.children = vec![
            child("done", "completed", Some(9_000)),
            child("broke", "failed", Some(12_000)),
            child("live", "running", None),
        ];
        item.events = vec![
            event(EventKind::Tool, 1_000, None),
            event(EventKind::Subagent, 2_000, Some(0)),
            event(EventKind::Subagent, 3_000, Some(1)),
            event(EventKind::Tool, 4_000, None),
            event(EventKind::Tool, 10_000, None),
            event(EventKind::Tool, 13_000, None),
            event(EventKind::Subagent, 14_000, Some(2)),
        ];
        let shape = rows(&item, &[])
            .iter()
            .map(|row| (row.mark, row.lane))
            .collect::<Vec<_>>();
        assert_eq!(
            shape,
            vec![
                (Mark::Prompt, 0),
                (Mark::Tool, 0),
                (Mark::Fork, 1),
                (Mark::Fork, 2),
                (Mark::Tool, 0),
                (Mark::Merge, 1),
                (Mark::Tool, 0),
                (Mark::Cap, 2),
                (Mark::Tool, 0),
                (Mark::Fork, 1),
                (Mark::Now, 0),
            ]
        );
        let all = rows(&item, &[]);
        assert_eq!(
            all[4].open,
            [None, Some(0), Some(1), None],
            "both lanes run"
        );
        assert_eq!(
            all[6].open,
            [None, None, Some(1), None],
            "the merged lane is closed"
        );
        assert_eq!(
            all[10].open,
            [None, Some(2), None, None],
            "the running lane stays open"
        );
    }

    #[test]
    fn a_gate_sits_on_the_lane_of_the_session_that_raised_it() {
        let mut item = unit(1, Outcome::Waiting, None);
        item.children = vec![child("kid", "running", None)];
        item.events = vec![event(EventKind::Subagent, 1_000, Some(0))];
        let all = rows(&item, &[("Run rm", "kid"), ("Edit", "elsewhere")]);
        let gates = all
            .iter()
            .filter(|row| row.mark == Mark::Gate)
            .map(|row| row.lane)
            .collect::<Vec<_>>();
        assert_eq!(gates, vec![1, 0]);
        assert!(
            all.last().is_some_and(|row| row.mark == Mark::Gate),
            "no now row after a gate"
        );
    }
}
