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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComparisonRow {
    pub label: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SavedComparison {
    pub left: String,
    pub right: String,
    pub rows: Vec<ComparisonRow>,
}
const GUTTER: usize = 6;
const GAP: usize = 3;
const LANE: usize = 3;
pub(crate) const TOP_ROWS: usize = 5;
/// The widest a tool or artifact label runs, so a long command never takes over its row.
const LABEL_MAX: usize = 64;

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
        Outcome::Interrupted | Outcome::NoReply | Outcome::Unsent => ("╌", SUBDUED, false),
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
    Scenario,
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
    pub scenario: Option<crate::answer::SavedScenario>,
    gate: Option<usize>,
    event: Option<usize>,
}

fn finished(child: &Child) -> Option<u64> {
    match child.state.as_str() {
        "completed" | "failed" | "lost" | "cancelled" => child.ended,
        _ => None,
    }
}

fn failed(child: &Child) -> bool {
    matches!(child.state.as_str(), "failed" | "lost" | "cancelled")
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
        scenario: None,
        gate: None,
        event: None,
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
                format!("{} {}", child.agent, child.state)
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
        let mut lanes = (1..LANES)
            .filter(|lane| {
                open[*lane]
                    .and_then(|at| finished(&unit.children[at]))
                    .is_some_and(|end| now.is_none_or(|now| now >= end))
            })
            .collect::<Vec<_>>();
        lanes.sort_by_key(|lane| open[*lane].and_then(|at| finished(&unit.children[at])));
        lanes
    };
    for (index, event) in unit.events.iter().enumerate() {
        if event.start.is_some() {
            for lane in due(&open, event.start) {
                close(&mut out, &mut open, lane);
            }
        }
        if let Some(mut item) = event_row(unit, event, &mut open, row) {
            item.event = Some(index);
            out.push(item);
        }
    }
    for lane in due(&open, None) {
        close(&mut out, &mut open, lane);
    }
    for (index, (title, session)) in gates.iter().enumerate() {
        let lane = (1..LANES)
            .find(|lane| open[*lane].is_some_and(|at| unit.children[at].session == *session))
            .unwrap_or(0);
        out.push(Row {
            label: format!("needs you · {title}"),
            gate: Some(index),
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
        at: event.start,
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
        "paused" => crate::chrome::WARNING,
        _ => INFO,
    }
}

fn pill(status: &str) -> (&'static str, &'static str) {
    match status {
        "error" | "failed" | "lost" => ("✗", "failed"),
        "completed" => ("✓", "done"),
        "waiting" => ("!", "waiting"),
        "paused" => ("Ⅱ", "paused"),
        "cancelled" | "cancelling" => ("◌", "stopped"),
        state if crate::sheet::task_active(state) => ("●", "running"),
        "offline" => ("○", "offline"),
        "stale" => ("○", "stale"),
        _ => ("○", "unknown"),
    }
}

/// Every resident prompt unit's git-graph rows in order, and one item per row across all of
/// them: the Timeline's continuous chronology.
pub(crate) struct Chronology {
    pub rows: Vec<Vec<Row>>,
    pub items: Vec<(usize, usize)>,
}

pub(crate) fn chronology(board: &Board) -> Chronology {
    let rows = board
        .units
        .iter()
        .map(|unit| {
            let gates = board
                .gates
                .iter()
                .enumerate()
                .filter(|(_, gate)| gate.raised_by.unit() == Some(&unit.id))
                .collect::<Vec<_>>();
            let labels = gates
                .iter()
                .map(|(_, gate)| (gate.input.title.as_str(), gate.input.session.as_str()))
                .collect::<Vec<_>>();
            let mut result = rows(unit, &labels);
            for row in &mut result {
                if let Some(index) = row.gate {
                    row.gate = Some(gates[index].0);
                }
            }
            result
        })
        .collect::<Vec<_>>();
    let items = rows
        .iter()
        .enumerate()
        .flat_map(|(unit, rows)| (0..rows.len()).map(move |row| (unit, row)))
        .collect();
    Chronology { rows, items }
}

pub(crate) fn chronology_for(app: &App, board: &Board) -> Chronology {
    let mut chronology = chronology(board);
    for saved in app
        .saved_answers
        .scenarios(app.id.as_deref().unwrap_or_default())
    {
        let Some((unit, at)) = chronology.rows.iter().enumerate().find_map(|(unit, rows)| {
            rows.iter()
                .rposition(|row| row.message.as_deref() == Some(saved.message.as_str()))
                .map(|at| (unit, at))
        }) else {
            continue;
        };
        let mut row = chronology.rows[unit][at].clone();
        row.mark = Mark::Scenario;
        row.lane = 0;
        row.at = None;
        row.label = format!("◇ {} · revision {}", saved.label, saved.revision);
        row.status = None;
        row.took = None;
        row.child = None;
        row.gate = None;
        row.event = None;
        row.scenario = Some(saved);
        chronology.rows[unit].insert(at + 1, row);
    }
    chronology.items = chronology
        .rows
        .iter()
        .enumerate()
        .flat_map(|(unit, rows)| (0..rows.len()).map(move |row| (unit, row)))
        .collect();
    chronology
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Point {
    pub unit: String,
    mark: Mark,
    source: Option<Intent>,
    part: Option<usize>,
}

impl Point {
    pub(crate) fn for_event(unit: &Unit, event: &Event, mark: Mark) -> Self {
        Self {
            unit: unit.id.clone(),
            mark,
            source: Some(crate::sheet_view::pages::event_source(unit, event)),
            part: (event.call.is_none() && event.child.is_none()).then_some(event.part),
        }
    }
}

impl Chronology {
    pub(crate) fn locate(&self, board: &Board, key: &Point) -> Option<usize> {
        let unit = board.unit_index(&key.unit)?;
        self.items
            .iter()
            .enumerate()
            .find_map(|(index, &(at, row))| {
                (unit == at
                    && self.rows[at][row].mark == key.mark
                    && self.key(board, index) == *key)
                    .then_some(index)
            })
    }

    pub(crate) fn key(&self, board: &Board, item: usize) -> Point {
        let (unit, row) = self.items[item];
        let row = &self.rows[unit][row];
        let unit = &board.units[unit];
        if let Some(event) = row.event.and_then(|i| unit.events.get(i)) {
            return Point::for_event(unit, event, row.mark);
        }
        let source = if let Some(saved) = &row.scenario {
            Some(Intent::Scenario(saved.part, Box::new(saved.clone())))
        } else if let Some(gate) = row.gate.and_then(|index| board.gates.get(index)) {
            Some(Intent::Sheet(crate::sheet::Key::Gate(
                gate.input.id.clone(),
            )))
        } else if let Some(child) = row.child.and_then(|index| unit.children.get(index)) {
            Some(Intent::Switch(child.session.clone()))
        } else {
            row.message.clone().map(Intent::Event)
        };
        Point {
            unit: unit.id.clone(),
            mark: row.mark,
            source,
            part: None,
        }
    }

    pub(crate) fn cursor(&self, app: &App, board: &Board) -> Option<usize> {
        if let Some(key) = &app.sheets.event {
            return self.locate(board, key);
        }
        let unit = app.sheets.unit.as_deref().filter(|_| app.sheets.pinned)?;
        let at = board.unit_index(unit)?;
        self.items.iter().position(|&pos| pos == (at, 0))
    }

    pub(crate) fn target(&self, board: &Board, item: usize) -> Option<Intent> {
        let (at, row) = self.items[item];
        let unit = &board.units[at];
        if let Some(index) = self.rows[at][row].event {
            return Some(crate::sheet_view::pages::event_intent(
                unit,
                unit.events.get(index)?,
            ));
        }
        self.key(board, item).source
    }

    /// Rows per item: the event row plus a gap row when the height allows, and a `┄` rule row
    /// above every prompt after the first.
    pub(crate) fn heights(&self, rhythm: usize) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .map(|(at, (_, row))| rhythm + usize::from(*row == 0 && at > 0))
            .collect()
    }
}

/// Two rows per event (a gap row carries the lanes) when the body has room, else one.
pub(crate) fn rhythm(height: usize) -> usize {
    if height.saturating_sub(TOP_ROWS) >= 30 {
        2
    } else {
        1
    }
}

/// The first item shown in `space` rows: the newest end while following, else the previous top
/// moved just enough to keep the cursor in view, never leaving blank rows below the newest item.
pub(crate) fn window(
    heights: &[usize],
    space: usize,
    cursor: Option<usize>,
    hint: Option<usize>,
) -> usize {
    let mut bottom = heights.len();
    let mut used = 0;
    while bottom > 0 && used + heights[bottom - 1] <= space {
        bottom -= 1;
        used += heights[bottom];
    }
    let Some(cursor) = cursor else {
        return bottom;
    };
    let mut top = hint.unwrap_or(bottom).min(cursor);
    while top < cursor && heights[top..=cursor].iter().sum::<usize>() > space {
        top += 1;
    }
    top.min(bottom)
}

pub(crate) fn spacing(height: usize) -> usize {
    if height <= TOP_ROWS + 2 {
        1
    } else {
        (height.saturating_sub(TOP_ROWS) / 4).clamp(3, 7)
    }
}

pub(crate) fn page_count(height: usize) -> usize {
    let stride = spacing(height);
    let room = height.saturating_sub(TOP_ROWS);
    let rows = if stride >= 5 { 5 } else { stride.min(3) };
    (room.saturating_sub(rows) / stride + 1).max(1)
}

fn event_color(row: &Row) -> Color {
    use crate::chrome::{BAR, NOTE, TOOL, WARNING};
    match row.status.as_deref() {
        Some("failed" | "error" | "lost" | "timeout" | "memory limit") => ERROR,
        Some(
            "waiting" | "paused" | "offline" | "stale" | "unknown" | "cancelled" | "cancelling",
        ) => WARNING,
        _ => match row.mark {
            Mark::Prompt | Mark::Now => INFO,
            Mark::Fork | Mark::Merge | Mark::Scenario => NOTE,
            Mark::Artifact | Mark::Tool => TOOL,
            Mark::Reply => BAR,
            Mark::Cap => ERROR,
            Mark::Gate => WARNING,
        },
    }
}

fn measured(
    canvas: &mut Canvas,
    spots: &mut Vec<Hotspot>,
    board: &Board,
    chronology: &Chronology,
    unit: usize,
    width: usize,
) {
    let entries = &chronology.rows[unit];
    let measured = entries
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let start = row.at?;
            let span = row.took.filter(|duration| *duration > 0)?;
            Some((index, start, start.checked_add(span)?))
        })
        .collect::<Vec<_>>();
    let Some(start) = measured.iter().map(|(_, at, _)| *at).min() else {
        return;
    };
    let end = measured
        .iter()
        .map(|(_, _, end)| *end)
        .max()
        .unwrap_or(start);
    if end <= start || width == 0 {
        return;
    }
    let mut cells = vec![None; width];
    let cell =
        |at: u64| ((u128::from(at - start) * width as u128) / u128::from(end - start)) as usize;
    for (index, from, to) in measured {
        let left = cell(from);
        let right = cell(to).max(left + 1).min(width);
        cells[left..right].fill(Some(index));
    }
    let mut left = 0;
    while left < width {
        let mut right = left + 1;
        while right < width && cells[right] == cells[left] {
            right += 1;
        }
        let ink = cells[left].map_or(crate::chrome::BORDER, |index| event_color(&entries[index]));
        canvas.text(left, 3, right, &"━".repeat(right - left), ink, true);
        if let Some(row) = cells[left]
            && let Some(index) = chronology.items.iter().position(|&at| at == (unit, row))
        {
            spots.push(Hotspot {
                row: 3,
                cols: left..right,
                intent: Intent::Moment(Box::new(chronology.key(board, index))),
            });
        }
        left = right;
    }
}

pub(crate) fn timeline(
    app: &App,
    board: &Board,
    (width, height): (usize, usize),
) -> (Vec<terminal::Line>, Vec<Hotspot>) {
    use crate::chrome::{BORDER, SHEET};
    let mut canvas = Canvas::filled((width, height), BACKGROUND);
    let mut spots = Vec::new();
    let chronology = chronology_for(app, board);
    let count = chronology.items.len();
    if count == 0 {
        let text = if !app.online {
            "Offline · no events loaded"
        } else if !app.fresh {
            "Loading events…"
        } else {
            "No events yet"
        };
        canvas.text(0, 1, width, text, LABEL, false);
        if board.older && height > 3 && width >= 18 {
            canvas.text(0, 3, width, "Load older history", INFO, false);
            spots.push(Hotspot {
                row: 3,
                cols: 0..18,
                intent: Intent::Older,
            });
        }
        return (canvas.frame(None).lines, spots);
    }
    let cursor = chronology.cursor(app, board);
    let missing = cursor.is_none() && app.sheets.event.is_some();
    let at = cursor.unwrap_or(count - 1);
    let (unit_at, step) = chronology.items[at];
    let unit = &board.units[unit_at];
    let duration = elapsed(unit).unwrap_or_default();
    let end = width.saturating_sub(terminal::cell_width(&duration));
    let title = unit.title.as_deref().unwrap_or("Earlier prompt");
    canvas.text(
        0,
        1,
        end,
        &terminal::trim_cells(title, end.saturating_sub(2)),
        TEXT,
        true,
    );
    canvas.text(end, 1, width, &duration, SUBDUED, false);
    if height > 3 {
        measured(&mut canvas, &mut spots, board, &chronology, unit_at, width);
    }
    let inspecting = !missing && app.rail.inspector && height >= 9 && width >= 16;
    let split = if !inspecting {
        width
    } else if width >= 90 {
        width * 7 / 12
    } else {
        0
    };
    let stride = spacing(height);
    let shown = page_count(height);
    let first = at
        .saturating_sub(shown / 2)
        .min(count.saturating_sub(shown));
    let mut x = 0;
    if board.older && width >= 16 {
        let label = "‹ Older history";
        x = canvas.text(0, 0, width, label, INFO, false);
        spots.push(Hotspot {
            row: 0,
            cols: 0..x,
            intent: Intent::Older,
        });
        x += 2;
    }
    if missing {
        canvas.text(
            x,
            0,
            width,
            "Selected event is no longer loaded",
            crate::chrome::WARNING,
            false,
        );
    } else if count > shown {
        canvas.text(x, 0, width, &format!("{} / {count}", at + 1), LABEL, false);
    }
    let more = "More ›";
    if width >= 34 {
        canvas.text(width - 6, 0, width, more, SUBDUED, false);
        spots.push(Hotspot {
            row: 0,
            cols: width - 6..width,
            intent: Intent::Classic,
        });
    }
    for (offset, &(unit_index, position)) in
        chronology.items.iter().skip(first).take(shown).enumerate()
    {
        let index = first + offset;
        let top = TOP_ROWS + stride * offset;
        if top >= height || split == 0 {
            break;
        }
        let row = &chronology.rows[unit_index][position];
        let unit = &board.units[unit_index];
        let on = !missing && at == index && !app.sheets.composing && app.action_focus().is_none();
        let rows = (if stride >= 5 { 5 } else { 3.min(stride) }).min(height - top);
        let y = top + usize::from(rows > 1);
        let ink = event_color(row);
        let source = chronology.key(board, index);
        for line in top..top + rows {
            if on {
                canvas.band(0, line, split, SHEET);
            }
            if source.source.is_some() {
                spots.push(Hotspot {
                    row: line,
                    cols: 0..split,
                    intent: Intent::Moment(Box::new(source.clone())),
                });
            }
        }
        let title = match row.mark {
            Mark::Prompt => unit.title.as_deref().unwrap_or("Earlier prompt"),
            Mark::Now if row.label.is_empty() => unit.outcome.word(),
            _ => row.label.as_str(),
        };
        let narrow = split < 42;
        let root = if narrow { 0 } else { 12 };
        let label = if narrow { 2 } else { 19 };
        if !narrow {
            let time = row
                .at
                .or_else(|| (row.mark == Mark::Prompt).then_some(unit.started).flatten())
                .and_then(|ms| i64::try_from(ms).ok())
                .map(|ms| {
                    crate::fork::clock(
                        ms,
                        app.transcript
                            .zone
                            .unwrap_or_else(|| crate::fork::local_offset(ms)),
                    )
                });
            canvas.text(2, y, root, time.as_deref().unwrap_or("—"), LABEL, false);
            if index > 0 && rows > 1 {
                canvas.text(root, top, label, "│", BORDER, false);
            }
            if index + 1 < count && position + 1 < chronology.rows[unit_index].len() {
                for line in y + 1..(top + stride).min(height) {
                    canvas.text(root, line, label, "│", BORDER, false);
                }
            }
            for (lane, opened) in row.open.iter().enumerate().skip(1) {
                let col = root + 3 * lane;
                if col >= label - 1 {
                    break;
                }
                if opened.is_some() {
                    for line in top..(top + stride).min(height) {
                        canvas.text(col, line, label, "│", BORDER, false);
                    }
                }
            }
        }
        let branch = row.lane > 0 && root + 3 * row.lane + 1 < label;
        let node = if branch { root + 3 * row.lane } else { root };
        if branch && rows > 1 && matches!(row.mark, Mark::Fork | Mark::Merge | Mark::Cap) {
            let mark = if row.mark == Mark::Fork { '╮' } else { '╯' };
            canvas.text(
                root,
                top,
                label,
                &format!("├{}{mark}", "─".repeat(node - root - 1)),
                BORDER,
                false,
            );
            if row.mark == Mark::Fork {
                for line in y + 1..(top + stride).min(height) {
                    canvas.text(node, line, label, "│", BORDER, false);
                }
            }
        }
        canvas.text(
            node,
            y,
            label,
            if row.mark == Mark::Cap { "✕" } else { "◆" },
            ink,
            true,
        );
        let status = row.status.as_deref().unwrap_or_else(|| unit.outcome.word());
        let status = terminal::trim_cells(
            &terminal::safe(status),
            split.saturating_sub(label + 8).min(18),
        );
        let right = split.saturating_sub(if narrow { 1 } else { 2 });
        let badge = right.saturating_sub(terminal::cell_width(&status));
        canvas.text(badge, y, right, &status, ink, false);
        let room = badge.saturating_sub(label + 2);
        canvas.text(
            label,
            y,
            badge,
            &terminal::trim_cells(&terminal::safe(title), room),
            if on { TEXT } else { SUBDUED },
            on,
        );
        if rows >= 5 {
            let detail = if let Some(child) = row.child.and_then(|i| unit.children.get(i)) {
                Some(child.agent.clone())
            } else if let Some(request) = row.gate.and_then(|i| board.gates.get(i)) {
                Some(format!(
                    "{} · {}",
                    request.input.kind, request.input.session
                ))
            } else if let Some(ms) = row.took {
                Some(crate::message::duration(ms))
            } else if row.mark == Mark::Prompt {
                Some(crate::sheet_view::plural(unit.tools, "tool"))
            } else {
                unit.agent.clone()
            };
            if let Some(text) = detail {
                canvas.text(
                    label,
                    top + 3,
                    right,
                    &terminal::trim_cells(&terminal::safe(&text), right.saturating_sub(label)),
                    LABEL,
                    false,
                );
            }
        }
    }
    if inspecting {
        let comparison = chronology.rows[unit_at][step]
            .message
            .as_deref()
            .and_then(|id| crate::answer::compare_saved(app, id));
        inspector(
            &mut canvas,
            &mut spots,
            board,
            &chronology,
            at,
            (split, width, height),
            comparison.as_ref(),
        );
    }
    (canvas.frame(None).lines, spots)
}

pub(crate) struct Draw<'a> {
    pub app: &'a App,
    pub board: &'a Board,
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

/// The Timeline: the ribbon of prompt units, then one continuous chronology of every resident
/// unit's git-graph lanes in event order, each unit opened by a `┄` rule and its prompt
/// header, with a time gutter, the lanes three columns apart, the labels and the status column.
/// The view follows the newest event until the cursor moves, then scrolls just enough to keep the
/// cursor in view. Returns whether anything drawn is live, which tells the caller whether the
/// frame moves.
pub(crate) fn draw(canvas: &mut Canvas, spots: &mut Vec<Hotspot>, draw: Draw) -> bool {
    let Draw {
        app,
        board,
        size: (width, height),
        pulse,
        older,
    } = draw;
    let x = 2;
    let room = width.saturating_sub(4);
    let units = &board.units;
    if units.is_empty() {
        canvas.text(x, 0, width, "No prompts yet", SUBDUED, false);
        return false;
    }
    let chronology = chronology_for(app, board);
    let cursor = chronology.cursor(app, board);
    let selected = cursor.map_or(units.len() - 1, |at| chronology.items[at].0);
    let rhythm = rhythm(height);
    let space = height.saturating_sub(TOP_ROWS);
    let heights = chronology.heights(rhythm);
    let hint = app
        .sheets
        .top
        .as_ref()
        .and_then(|key| chronology.locate(board, key));
    let top = window(&heights, space, cursor, hint);
    let mut end = top;
    let mut used_rows = 0;
    while end < heights.len() && used_rows + heights[end] <= space {
        used_rows += heights[end];
        end += 1;
    }
    let segments = ribbon(units, selected, room);
    let live_on_screen = chronology.items[top..end]
        .iter()
        .any(|(unit, row)| live(&units[*unit]) || chronology.rows[*unit][*row].mark == Mark::Gate)
        || segments.iter().any(|segment| live(&units[segment.unit]));
    let pulse = if live_on_screen { pulse } else { Pulse::STILL };
    let info = crate::ink::token(app, INFO);
    let desk = crate::ink::token(app, BACKGROUND);
    let at = canvas.text(x, 0, width, "TIMELINE", TEXT, true);
    let heading = format!("· {}", crate::sheet_view::plural(units.len(), "unit"));
    canvas.text(at + 1, 0, width, &heading, LABEL, false);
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
                    crate::ink::mix(info, desk, 0.45),
                    info,
                    cell as f64 / segment.width.saturating_sub(1).max(1) as f64,
                )
            } else {
                ink
            };
            canvas.text(left + cell, 2, left + cell + 1, text, ink, bold);
            if here {
                canvas.text(
                    left + cell,
                    3,
                    left + cell + 1,
                    "▔",
                    crate::chrome::ACTIVE,
                    false,
                );
            }
        }
        for row in 1..=3 {
            spots.push(Hotspot {
                row,
                cols: left..left + segment.width,
                intent: Intent::Tick(item.id.clone()),
            });
        }
    }
    let inspecting = app.rail.inspector && height >= 9 && width >= 16;
    let split = if inspecting && width >= 90 {
        width * 7 / 12
    } else {
        width
    };
    if inspecting && split == width {
        let index = cursor.unwrap_or(chronology.items.len() - 1);
        let (at, step) = chronology.items[index];
        let comparison = chronology.rows[at][step]
            .message
            .as_deref()
            .and_then(|id| crate::answer::compare_saved(app, id));
        inspector(
            canvas,
            spots,
            board,
            &chronology,
            index,
            (0, width, height),
            comparison.as_ref(),
        );
        return live_on_screen;
    }
    if !inspecting {
        canvas.text(2, TOP_ROWS - 1, width, "▌ EVENT STREAM", TEXT, true);
    }
    let room = split.saturating_sub(4);
    let used = chronology.items[top..end]
        .iter()
        .map(|(unit, row)| &chronology.rows[*unit][*row])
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
    let mut y = TOP_ROWS;
    for (offset, (unit_at, row_at)) in chronology.items[top..end].iter().copied().enumerate() {
        let item = top + offset;
        let unit = &units[unit_at];
        let row = &chronology.rows[unit_at][row_at];
        let node = y + heights[item] - 1;
        y += heights[item];
        let inks = Inks {
            info,
            desk,
            hues: unit
                .children
                .iter()
                .map(|child| crate::ink::hue_of(app, &child.session))
                .collect(),
        };
        if row_at == 0 && item > 0 {
            canvas.text(x, node - 1, split, &"┄".repeat(room), SEPARATOR, false);
        } else if rhythm == 2 && row_at > 0 {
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
                    thread(&inks, child, done, node - 1, pulse)
                };
                canvas.text(graph + LANE * lane, node - 1, width, text, ink, false);
            }
        }
        if cursor == Some(item)
            || (split < width && cursor.is_none() && item + 1 == chronology.items.len())
        {
            canvas.band(x, node, room, RAISED);
            canvas.text(x - 1, node, width, "▌", crate::chrome::ACTIVE, false);
        }
        draw_row(
            canvas,
            unit,
            &inks,
            row,
            (graph, label, right, node, offset, rhythm),
            used,
            pulse,
        );
        if let Some(message) = &row.message {
            spots.push(Hotspot {
                row: node,
                cols: x..right,
                intent: Intent::Event(message.clone()),
            });
        }
    }
    if inspecting {
        let index = cursor.unwrap_or(chronology.items.len() - 1);
        let (at, step) = chronology.items[index];
        let comparison = chronology.rows[at][step]
            .message
            .as_deref()
            .and_then(|id| crate::answer::compare_saved(app, id));
        inspector(
            canvas,
            spots,
            board,
            &chronology,
            index,
            (split, width, height),
            comparison.as_ref(),
        );
    }
    live_on_screen
}

fn inspector(
    canvas: &mut Canvas,
    spots: &mut Vec<Hotspot>,
    board: &Board,
    chronology: &Chronology,
    index: usize,
    (split, width, height): (usize, usize, usize),
    comparison: Option<&SavedComparison>,
) {
    let units = &board.units;
    let (at, step) = chronology.items[index];
    let unit = &units[at];
    let event = &chronology.rows[at][step];
    let left = split + 2;
    let right = width - 2;
    let inner = right - left - 4;
    let heading = TOP_ROWS - 1;
    for row in heading..height {
        canvas.band(split, row, width - split, crate::chrome::BAND);
    }
    canvas.band(0, heading, width, crate::chrome::CHROME);
    if split > 0 {
        canvas.text(2, heading, split, "▌ EVENT STREAM", TEXT, true);
        let position = format!("{} / {}", index + 1, chronology.items.len());
        canvas.text(
            split - position.len() - 2,
            heading,
            split,
            &position,
            LABEL,
            false,
        );
    }
    spots.push(Hotspot {
        row: heading,
        cols: split..width,
        intent: Intent::Panel(crate::rail::Panel::Evidence),
    });
    canvas.text(width - 2, heading, width, "›", INFO, true);
    if split == 0 && right.saturating_sub(left) >= 28 {
        let back = "← Esc";
        let col = right.saturating_sub(terminal::cell_width(back) + 1);
        canvas.text(col, heading, right, back, SUBDUED, false);
    }
    canvas.text(
        left,
        heading,
        right,
        &format!("INSPECTOR   ·   [{:02}]", index + 1),
        TEXT,
        true,
    );
    let kind = match event.mark {
        Mark::Prompt => "PROMPT",
        Mark::Tool => "TOOL",
        Mark::Artifact => "ARTIFACT",
        Mark::Gate => "DECISION",
        Mark::Reply => "REPLY",
        Mark::Now => "LIVE",
        Mark::Scenario => "SCENARIO",
        Mark::Fork | Mark::Merge | Mark::Cap => "SUBAGENT",
    };
    let status = event
        .status
        .as_deref()
        .unwrap_or_else(|| unit.outcome.word());
    let ink = if event.mark == Mark::Gate {
        ERROR
    } else {
        INFO
    };
    let label = if event.mark == Mark::Prompt {
        unit.title
            .as_deref()
            .unwrap_or("Earlier prompt (history not loaded)")
    } else {
        &event.label
    };
    let actor = if let Some(child) = event.child.and_then(|at| unit.children.get(at)) {
        Some(match &child.model {
            Some(model) => format!("{} · {} · {model}", child.agent, child.session),
            None => format!("{} · {}", child.agent, child.session),
        })
    } else if let Some(gate) = event.gate.and_then(|at| board.gates.get(at)) {
        unit.children
            .iter()
            .find(|child| child.session == gate.input.session)
            .map(|child| format!("{} · {}", child.agent, gate.input.session))
            .or_else(|| (!gate.input.session.is_empty()).then(|| gate.input.session.clone()))
    } else {
        unit.agent.clone()
    };
    let mut y = heading + 2;
    let body = terminal::wrap(label, inner);
    let actor_rows = usize::from(actor.is_some());
    let rows = body
        .len()
        .min(5)
        .min(height.saturating_sub(y + 2 + actor_rows));
    for row in y..y + rows + 2 + actor_rows {
        canvas.band(left, row, right - left, dialog::PANEL);
    }
    canvas.text(
        left + 2,
        y,
        right,
        &format!("{kind}   ·   {status}"),
        ink,
        true,
    );
    y += 1;
    if let Some(actor) = &actor
        && y < height
    {
        canvas.text(
            left + 2,
            y,
            right,
            &terminal::trim_cells(&format!("ACTOR   ·   {actor}"), inner),
            LABEL,
            false,
        );
        y += 1;
    }
    for line in body.iter().take(rows) {
        canvas.text(left + 2, y, right, line, TEXT, false);
        y += 1;
    }
    if let Some(ms) = event.took {
        canvas.text(
            left + 2,
            y,
            right,
            &crate::message::duration(ms),
            LABEL,
            false,
        );
    }
    if event.message.is_some() {
        let cue = "↵ Open in Focus";
        let cue_width = terminal::cell_width(cue);
        let col = right.saturating_sub(cue_width + 1);
        if col > left + 16 {
            canvas.text(col, y, right, cue, INFO, false);
        }
    }
    if let Some(message) = &event.message {
        for row in heading + 2..=y {
            spots.push(Hotspot {
                row,
                cols: left..right,
                intent: Intent::Event(message.clone()),
            });
        }
    }
    y += 2;
    if let Some(gate) = event.gate.and_then(|at| board.gates.get(at)) {
        for (label, value) in &gate.input.detail {
            if y >= height {
                break;
            }
            canvas.band(left, y, right - left, dialog::PANEL);
            canvas.text(
                left + 2,
                y,
                right,
                &terminal::trim_cells(label, inner),
                LABEL,
                true,
            );
            y += 1;
            for line in terminal::wrap(value, inner)
                .into_iter()
                .take(height.saturating_sub(y))
            {
                canvas.band(left, y, right - left, dialog::PANEL);
                canvas.text(left + 2, y, right, &line, TEXT, false);
                y += 1;
            }
        }
    }
    if y + 1 < height
        && let Some(source) = event.event.and_then(|index| unit.events.get(index))
        && let Some(change) = unit.event_change(source)
    {
        canvas.band(left, y, right - left, dialog::PANEL);
        let counts = format!("+{} −{}", change.additions, change.deletions);
        let col = right
            .saturating_sub(terminal::cell_width(&counts) + 1)
            .max(left + 2);
        canvas.text(
            left + 2,
            y,
            col,
            &terminal::trim_cells(&change.path, col.saturating_sub(left + 3)),
            TEXT,
            true,
        );
        canvas.text(col, y, right, &counts, SUCCESS, false);
        for line in change.hunk.iter().take(height.saturating_sub(y + 1)) {
            y += 1;
            let (ink, bg) = match line.as_bytes().first() {
                Some(b'+') => (SUCCESS, crate::message::ADDED_GUTTER),
                Some(b'-') => (ERROR, crate::message::REMOVED_GUTTER),
                _ => (SUBDUED, dialog::PANEL),
            };
            canvas.band(left, y, right - left, bg);
            canvas.text(
                left + 1,
                y,
                right,
                &terminal::trim_cells(line, inner + 2),
                ink,
                false,
            );
        }
        y += 2;
    }
    if let Some(cmp) = comparison
        && y + 2 <= height
    {
        let inline = format!("COMPARE   ·   {} vs {}", cmp.left, cmp.right);
        let head_lines = if terminal::cell_width(&inline) <= inner || y + 2 == height {
            vec![terminal::trim_cells(&inline, inner)]
        } else {
            let pair = format!("{} vs {}", cmp.left, cmp.right);
            let mut lines = vec!["COMPARE".to_owned()];
            if terminal::cell_width(&pair) <= inner {
                lines.push(pair);
            } else {
                lines.extend(terminal::wrap(&cmp.left, inner));
                lines.extend(terminal::wrap(&format!("vs {}", cmp.right), inner));
            }
            lines
        };
        let reserve = usize::from(!cmp.rows.is_empty()).min(height.saturating_sub(y + 1));
        for (idx, line) in head_lines
            .into_iter()
            .take(height.saturating_sub(y + reserve))
            .enumerate()
        {
            canvas.band(left, y, right - left, dialog::PANEL);
            canvas.text(
                left + 2,
                y,
                right,
                &line,
                if idx == 0 { INFO } else { LABEL },
                idx == 0,
            );
            y += 1;
        }
        for row in cmp.rows.iter().take(height.saturating_sub(y)) {
            canvas.band(left, y, right - left, dialog::PANEL);
            let line = format!("{}: {} → {}", row.label, row.before, row.after);
            canvas.text(
                left + 2,
                y,
                right,
                &terminal::trim_cells(&line, inner),
                TEXT,
                false,
            );
            y += 1;
        }
    }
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
            node(canvas, "●", outcome_ink(unit.outcome), true);
            bold = true;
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
        Mark::Scenario => node(canvas, "◇", TEXT, false),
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
        Mark::Prompt => (
            [
                Some(format!("{} {}", unit.outcome.glyph(), unit.outcome.word())),
                elapsed(unit),
                Some(crate::sheet_view::plural(unit.steps, "step")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
            outcome_ink(unit.outcome),
        ),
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
        Mark::Prompt => {
            let title = unit
                .title
                .as_deref()
                .unwrap_or("Earlier prompt (history not loaded)");
            canvas.text(
                label,
                y,
                width,
                &terminal::trim_cells(title, text_room),
                ink,
                bold,
            );
        }
        Mark::Tool | Mark::Artifact => {
            canvas.text(
                label,
                y,
                width,
                &terminal::trim_cells(&row.label, text_room.min(LABEL_MAX)),
                ink,
                bold,
            );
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
    use crate::terminal::Key;
    use serde_json::{Value, json};

    #[test]
    fn a_paused_task_is_not_a_running_or_settled_event() {
        assert_eq!(pill("paused"), ("Ⅱ", "paused"));
        assert_eq!(glyph_ink("paused"), crate::chrome::WARNING);
        assert_eq!(pill("waiting"), ("!", "waiting"));
        assert_eq!(pill("running"), ("●", "running"));
    }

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
            part: 0,
            call: None,
            shell: None,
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

    #[test]
    fn inspector_and_enter_follow_the_selected_edit_to_its_prompt_change() {
        for exact in [false, true] {
            let mut app = edits();
            app.transcript.messages.extend([
                json!({"id":"u2","type":"user","text":"Another prompt"}),
                json!({"id":"a3","type":"assistant","content":[{"type":"text","text":"Done"}]}),
            ]);
            app.changes = vec![
                patch("a0", "src/page.ts", "stalePlacement"),
                patch("a2", "test/page.ts", "otherPath"),
                patch("a3", "src/page.ts", "otherPrompt"),
            ];
            for key in [
                Key::Function(5, false),
                Key::Home,
                Key::Down,
                Key::Down,
                Key::Function(7, false),
            ] {
                assert_eq!(app.probe(key, (209, 58)), "none");
            }
            let before = rendered(&app, (209, 58));
            assert!(before.contains("INSPECTOR   ·   [03]"), "{before}");
            assert!(!before.contains("+1 −1"), "{before}");
            app.changes.push(patch("a2", "src/page.ts", "byId.get(id)"));
            if exact {
                app.changes.push(patch("a1", "src/page.ts", "sourcePatch"));
            }
            let expected = if exact { "sourcePatch" } else { "byId.get(id)" };
            for size in [(209, 58), (42, 32)] {
                let inspector = rendered(&app, size);
                assert!(
                    inspector.contains("INSPECTOR   ·   [03]")
                        && inspector.contains("+1 −1")
                        && inspector.contains(expected),
                    "{inspector}"
                );
                assert!(
                    !inspector.contains("stalePlacement")
                        && !inspector.contains("otherPath")
                        && !inspector.contains("otherPrompt"),
                    "{inspector}"
                );
            }
            assert_eq!(app.probe(Key::Enter, (209, 58)), "none");
            let detail = rendered(&app, (209, 58));
            assert!(
                detail.contains("Captured changes")
                    && detail.contains("src/page.ts")
                    && detail.contains(expected),
                "{detail}"
            );
            assert_eq!(app.draft.text(), "keep me");
            assert!(!app.has_local_submissions());
        }
    }

    #[test]
    fn inspector_never_attributes_a_sibling_patch_to_a_read_or_an_unfinished_edit() {
        for (tool, status) in [
            ("read", "completed"),
            ("edit", "failed"),
            ("edit", "running"),
            ("edit", "cancelled"),
        ] {
            let mut app = edits();
            app.transcript.messages[2]["content"][0]["name"] = json!(tool);
            app.transcript.messages[2]["content"][0]["state"]["status"] = json!(status);
            app.changes = vec![
                patch("a1", "src/page.ts", "siblingPatch"),
                patch("a2", "src/page.ts", "groupedPatch"),
            ];
            for key in [
                Key::Function(5, false),
                Key::Home,
                Key::Down,
                Key::Function(7, false),
            ] {
                assert_eq!(app.probe(key, (209, 58)), "none");
            }
            let inspector = rendered(&app, (209, 58));
            assert!(
                inspector.contains("INSPECTOR   ·   [02]") && inspector.contains("src/page.ts"),
                "{inspector}"
            );
            assert!(
                !inspector.contains("siblingPatch") && !inspector.contains("groupedPatch"),
                "{inspector}"
            );
            assert_eq!(app.probe(Key::Enter, (209, 58)), "none");
            let detail = rendered(&app, (209, 58));
            assert!(
                detail.contains("first attempt")
                    && !detail.contains("siblingPatch")
                    && !detail.contains("groupedPatch"),
                "{detail}"
            );
        }
    }

    #[test]
    fn board_edits_keep_separate_selection_when_they_open_one_grouped_patch() {
        let mut app = edits();
        app.changes = vec![patch("a2", "src/page.ts", "byId.get(id)")];
        let size = (209, 58);
        for key in [Key::Function(4, false), Key::Home, Key::Down] {
            assert_eq!(app.probe(key, size), "none");
        }
        let board = rendered(&app, size);
        assert!(
            board.contains("▌ 02  /  PATCH") && !board.contains("Captured change"),
            "{board}"
        );
        assert_eq!(app.probe(Key::Enter, size), "none");
        let detail = rendered(&app, size);
        assert!(
            detail.contains("Captured changes") && detail.contains("byId.get(id)"),
            "{detail}"
        );
        assert_eq!(app.draft.text(), "keep me");
        assert!(!app.has_local_submissions());
    }

    fn edits() -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/sample/edits".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_edits".into()),
        );
        app.online = true;
        app.fresh = true;
        app.draft.insert("keep me");
        app.transcript.info = json!({"id":"ses_edits","title":"Reverse sorting"});
        app.transcript.messages = vec![
            json!({"id":"u1","type":"user","text":"Keep selection"}),
            json!({"id":"a0","type":"assistant","content":[]}),
            json!({"id":"a1","type":"assistant","content":[
                {"type":"tool","id":"first","name":"edit","time":{"ran":11,"completed":12},"state":{"status":"completed","input":{"filePath":"src/page.ts"},"content":[{"type":"text","text":"first attempt"}]}},
                {"type":"tool","id":"second","name":"edit","time":{"ran":13,"completed":14},"state":{"status":"completed","input":{"filePath":"src/page.ts"},"content":[{"type":"text","text":"second attempt"}]}}
            ]}),
            json!({"id":"a2","type":"assistant","time":{"completed":15},"content":[{"type":"text","text":"Selection kept"}]}),
        ];
        app
    }

    fn patch(message: &str, path: &str, after: &str) -> Value {
        json!({"placementMessageID":message,"path":path,"additions":1,"deletions":1,
            "files":[{"path":path,"diff":format!("@@ -1 +1 @@\n-rows[index]\n+{after}")}]})
    }

    fn rendered(app: &App, size: (usize, usize)) -> String {
        crate::testing::grid(&crate::view::frame(app, size))
            .rows()
            .join("\n")
    }

    #[test]
    fn narrow_inspector_shows_open_in_focus_cue_for_message_events() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/sample/timeline".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_river".into()),
        );
        app.rail.inspector = true;
        let mut item = unit(1, Outcome::Done, Some((1_000, 5_000)));
        item.title = Some("Fix overflow".into());
        item.events = vec![Event {
            message: "msg_a1".into(),
            part: 0,
            call: None,
            shell: None,
            kind: EventKind::Tool,
            label: "edit src/parse.rs".into(),
            status: "completed".into(),
            start: Some(2_000),
            end: Some(3_000),
            child: None,
        }];
        let board = Board {
            units: vec![item],
            gates: Vec::new(),
            columns: Vec::new(),
            wires: Vec::new(),
            older: false,
            saved: Vec::new(),
        };
        let mut canvas = Canvas::filled((80, 24), BACKGROUND);
        let mut spots = Vec::new();
        draw(
            &mut canvas,
            &mut spots,
            Draw {
                app: &app,
                board: &board,
                size: (80, 24),
                pulse: Pulse::STILL,
                older: false,
            },
        );
        let text = canvas
            .frame(None)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Open in Focus"), "{text}");
        assert!(
            spots
                .iter()
                .any(|spot| spot.intent == Intent::Event("msg_a1".into())),
            "expected Event hotspot for inspector card"
        );
    }

    #[test]
    fn inspector_renders_saved_state_comparison_when_present() {
        let mut item = unit(1, Outcome::Done, Some((1_000, 5_000)));
        item.title = Some("Tune pool size".into());
        item.events = vec![Event {
            message: "msg_a1".into(),
            part: 0,
            call: None,
            shell: None,
            kind: EventKind::Reply,
            label: "Interactive answer".into(),
            status: "completed".into(),
            start: Some(2_000),
            end: Some(3_000),
            child: None,
        }];
        let board = Board {
            units: vec![item],
            gates: Vec::new(),
            columns: Vec::new(),
            wires: Vec::new(),
            older: false,
            saved: Vec::new(),
        };
        let chronology = chronology(&board);
        let comparison = SavedComparison {
            left: "Scenario 1 · rev 1".into(),
            right: "Scenario 2 · rev 2".into(),
            rows: vec![ComparisonRow {
                label: "Latency".into(),
                before: "120 ms".into(),
                after: "45 ms".into(),
            }],
        };
        let mut canvas = Canvas::filled((100, 24), BACKGROUND);
        let mut spots = Vec::new();
        inspector(
            &mut canvas,
            &mut spots,
            &board,
            &chronology,
            1,
            (50, 100, 24),
            Some(&comparison),
        );
        let text = canvas
            .frame(None)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("COMPARE"), "{text}");
        assert!(text.contains("Scenario 1 · rev 1"), "{text}");
        assert!(text.contains("Scenario 2 · rev 2"), "{text}");
        assert!(text.contains("Latency"), "{text}");
        assert!(text.contains("120 ms → 45 ms"), "{text}");
    }

    #[test]
    fn narrow_inspector_preserves_child_actor_identity_and_return_cue() {
        let mut item = unit(1, Outcome::Done, Some((1_000, 5_000)));
        item.title = Some("Verify subagent merge".into());
        item.children = vec![Child {
            message: "msg_merge".into(),
            started: Some(1_500),
            ended: Some(4_000),
            session: "ses_child_9".into(),
            agent: "verifier".into(),
            description: "Run targeted checks".into(),
            model: Some("gemini-helium".into()),
            state: "completed".into(),
            result: Some("All green".into()),
        }];
        item.events = vec![event(EventKind::Subagent, 1_500, Some(0))];
        let board = Board {
            units: vec![item],
            gates: Vec::new(),
            columns: Vec::new(),
            wires: Vec::new(),
            older: false,
            saved: Vec::new(),
        };
        let chronology = chronology(&board);
        let merge_index = chronology
            .items
            .iter()
            .position(|(at, step)| chronology.rows[*at][*step].mark == Mark::Merge)
            .expect("expected merge row");
        let mut canvas = Canvas::filled((72, 24), BACKGROUND);
        let mut spots = Vec::new();
        inspector(
            &mut canvas,
            &mut spots,
            &board,
            &chronology,
            merge_index,
            (0, 72, 24),
            None,
        );
        let text = canvas
            .frame(None)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("← Esc"), "missing narrow return cue:\n{text}");
        assert!(text.contains("ACTOR"), "missing actor line:\n{text}");
        assert!(
            text.contains("verifier"),
            "missing child agent role:\n{text}"
        );
        assert!(
            text.contains("ses_child_9"),
            "missing child session id:\n{text}"
        );
        assert!(text.contains("Open in Focus"), "{text}");
        assert!(
            spots
                .iter()
                .any(|spot| spot.intent == Intent::Panel(crate::rail::Panel::Evidence)),
            "expected close/return panel hotspot"
        );
        assert!(
            spots
                .iter()
                .any(|spot| spot.intent == Intent::Event("msg_merge".into())),
            "expected Event hotspot for merge row"
        );
    }
}
