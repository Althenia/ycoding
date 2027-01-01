use super::{Canvas, plural};
use crate::{
    atelier::{Hotspot, Intent},
    chrome::{
        ACTIVE, BACKGROUND, BORDER, CHROME, ERROR, INFO, LABEL, SELECTED, SUBDUED, SUCCESS, TEXT,
        WARNING,
    },
    palette::Command,
    session::App,
    sheet::{self, Board, Event, EventKind, Outcome, Saved, Unit},
    style::Color,
    terminal::{self, Line},
};

const LANES: [(&str, Color); 3] = [
    ("● Complete", SUCCESS),
    ("● Running", INFO),
    ("● Review", WARNING),
];

pub(crate) struct Card {
    pub intent: Intent,
    origin: Option<Intent>,
    kind: &'static str,
    name: String,
    state: String,
    detail: String,
    owner: String,
}

impl Card {
    pub(crate) fn identity(&self) -> &Intent {
        self.origin.as_ref().unwrap_or(&self.intent)
    }

    fn lane(&self) -> usize {
        match self.state.as_str() {
            "done" | "completed" => 0,
            "waiting" | "paused" | "cancelling" => 2,
            state if sheet::task_active(state) => 1,
            _ => 2,
        }
    }
}

pub(crate) fn selected(app: &App, board: &Board) -> Option<usize> {
    app.sheets
        .unit
        .as_deref()
        .filter(|_| app.sheets.pinned)
        .and_then(|id| board.unit_index(id))
        .or_else(|| board.units.len().checked_sub(1))
}

pub(crate) fn event_intent(unit: &Unit, event: &Event) -> Intent {
    if let Some(change) = unit.event_change(event) {
        return Intent::Change(change.message.clone(), change.path.clone());
    }
    event_source(unit, event)
}

pub(crate) fn event_source(unit: &Unit, event: &Event) -> Intent {
    if let Some(child) = event.child.and_then(|at| unit.children.get(at)) {
        return Intent::Switch(child.session.clone());
    }
    if let Some(shell) = &event.shell {
        return Intent::Shell(event.message.clone(), event.call.clone(), shell.clone());
    }
    if let Some(call) = &event.call {
        return Intent::Tool(event.message.clone(), call.clone());
    }
    Intent::Event(event.message.clone())
}

fn summary(unit: &Unit) -> Card {
    let reply = unit
        .events
        .iter()
        .rev()
        .find(|event| event.kind == EventKind::Reply);
    let intent = reply.map_or_else(
        || Intent::Event(unit.id.clone()),
        |event| event_intent(unit, event),
    );
    Card {
        intent,
        origin: None,
        kind: if reply.is_some() { "REPLY" } else { "PROMPT" },
        name: unit
            .answer
            .clone()
            .or_else(|| unit.title.clone())
            .unwrap_or_else(|| unit.outcome.word().into()),
        state: unit.outcome.word().to_owned(),
        detail: unit
            .reason
            .clone()
            .or_else(|| unit.activity.clone())
            .or_else(|| super::elapsed(unit))
            .unwrap_or_else(|| unit.outcome.word().into()),
        owner: unit.agent.clone().unwrap_or_default(),
    }
}

pub(crate) fn cards(app: &App, board: &Board) -> Vec<Card> {
    let Some(unit) = selected(app, board).and_then(|at| board.units.get(at)) else {
        return Vec::new();
    };
    let mut cards: Vec<Card> = Vec::new();
    for event in &unit.events {
        if event.kind == EventKind::Reply {
            continue;
        }
        let child = event.child.and_then(|at| unit.children.get(at));
        if child.is_some_and(|child| crate::switcher::suppressed(app, &child.session)) {
            continue;
        }
        let kind = match event.kind {
            EventKind::Artifact => "PATCH",
            EventKind::Subagent => "AGENT",
            _ if event.shell.is_some() => "SHELL",
            _ => "TOOL",
        };
        let state = child.map_or_else(|| event.status.clone(), |child| child.state.clone());
        let duration = event
            .end
            .zip(event.start)
            .and_then(|(end, start)| end.checked_sub(start))
            .map(crate::message::duration);
        let detail =
            duration.map_or_else(|| state.clone(), |duration| format!("{state} · {duration}"));
        let owner = child
            .map(|child| child.agent.clone())
            .or_else(|| unit.agent.clone())
            .unwrap_or_default();
        cards.push(Card {
            intent: event_intent(unit, event),
            origin: (event.kind == EventKind::Artifact).then(|| {
                Intent::Moment(Box::new(crate::river::Point::for_event(
                    unit,
                    event,
                    crate::river::Mark::Artifact,
                )))
            }),
            kind,
            name: event.label.clone(),
            state,
            detail,
            owner,
        });
    }
    for change in &unit.changes {
        let intent = Intent::Change(change.message.clone(), change.path.clone());
        if cards.iter().any(|card| card.intent == intent) {
            continue;
        }
        cards.push(Card {
            intent,
            origin: None,
            kind: "FILE",
            name: change.path.clone(),
            state: "review".into(),
            detail: "Captured change".into(),
            owner: unit.agent.clone().unwrap_or_default(),
        });
    }
    for gate in board
        .gates
        .iter()
        .filter(|gate| gate.raised_by.unit() == Some(unit.id.as_str()))
    {
        cards.push(Card {
            intent: Intent::Sheet(sheet::Key::Gate(gate.input.id.clone())),
            origin: None,
            kind: "GATE",
            name: gate.input.title.clone(),
            state: "waiting".into(),
            detail: gate.input.kind.clone(),
            owner: terminal::safe(&gate.input.session),
        });
    }
    if cards.is_empty()
        || unit.answer.is_some()
        || unit.reason.is_some()
        || matches!(
            unit.outcome,
            Outcome::Interrupted | Outcome::NoReply | Outcome::Failed | Outcome::Unsent
        )
    {
        cards.push(summary(unit));
    }
    cards
}

pub(crate) fn cursor(app: &App, cards: &[Card]) -> Option<usize> {
    if let Some(focus) = app.sheets.card.as_deref() {
        return cards.iter().position(|card| card.identity() == focus);
    }
    cards
        .iter()
        .position(|card| card.state == "waiting")
        .or_else(|| cards.iter().position(|card| card.lane() == 1))
        .or_else(|| cards.len().checked_sub(1))
}

struct Page {
    canvas: Canvas,
    spots: Vec<Hotspot>,
    width: usize,
    height: usize,
}

impl Page {
    fn put(&mut self, (x, y, limit): (usize, usize, usize), text: &str, ink: Color, bold: bool) {
        let end = limit.min(self.width);
        if x < end && y < self.height {
            self.canvas.text(
                x,
                y,
                end,
                &terminal::trim_cells(&terminal::safe(text), end - x),
                ink,
                bold,
            );
        }
    }

    fn link(
        &mut self,
        (x, y, limit): (usize, usize, usize),
        text: &str,
        ink: Color,
        intent: Intent,
    ) {
        let text = terminal::trim_cells(
            &terminal::safe(text),
            limit.min(self.width).saturating_sub(x),
        );
        let end = self.canvas.text(x, y, limit, &text, ink, false);
        if x < end {
            self.spots.push(Hotspot {
                row: y,
                cols: x..end,
                intent,
            });
        }
    }

    fn block(&mut self, (left, row, w, h): (usize, usize, usize, usize), on: bool, card: &Card) {
        for y in row..(row + h).min(self.height) {
            self.canvas.band(
                left,
                y,
                w,
                if on {
                    SELECTED
                } else if h > 2 {
                    CHROME
                } else {
                    BACKGROUND
                },
            );
            if on {
                self.canvas.text(left, y, left + w, "▌", ACTIVE, false);
            }
            if w != 0 {
                self.spots.push(Hotspot {
                    row: y,
                    cols: left..left + w,
                    intent: card.intent.clone(),
                });
            }
        }
    }
}

fn compact(page: &mut Page, cards: &[Card], selected: Option<usize>, top: usize) {
    let width = page.width;
    let room = page.height.saturating_sub(top);
    let rows = if room == 1 { 1 } else { (room + 1) / 3 };
    let first = selected
        .unwrap_or(0)
        .saturating_sub(rows / 2)
        .min(cards.len().saturating_sub(rows));
    for (index, card) in cards.iter().enumerate().skip(first).take(rows) {
        let y = top + (index - first) * 3;
        if y >= page.height {
            break;
        }
        let on = selected == Some(index);
        let ink = if card.state == "error" {
            ERROR
        } else {
            LANES[card.lane()].1
        };
        let name = terminal::trim_cells(&card.state, width * 39 / 100);
        let right = width.saturating_sub(4 + terminal::cell_width(&name));
        page.block((0, y, width, 2), on, card);
        page.put(
            (2, y, right.saturating_sub(3)),
            &card.name,
            if on { TEXT } else { SUBDUED },
            on,
        );
        page.put((right, y, width), &name, ink, false);
        page.put(
            (width.saturating_sub(2), y, width),
            "›",
            if on { ACTIVE } else { SUBDUED },
            false,
        );
        let detail = if card.owner.is_empty() {
            card.kind.into()
        } else {
            format!("{}  ·  {}", card.kind, card.owner)
        };
        page.put((2, y + 1, width.saturating_sub(2)), &detail, LABEL, false);
    }
}

fn lanes(page: &mut Page, cards: &[Card], selected: Option<usize>) {
    let width = (page.width - 4) / 3;
    let start = (page.width - (width * 3 + 4)) / 2;
    let height = ((page.height - 7) / 2).min(11);
    for (lane, (label, color)) in LANES.iter().copied().enumerate() {
        let x = start + lane * (width + 2);
        let end = x + width;
        let items = cards
            .iter()
            .enumerate()
            .filter(|(_, card)| card.lane() == lane)
            .collect::<Vec<_>>();
        let position = items.iter().position(|(index, _)| Some(*index) == selected);
        let first = position.unwrap_or(0).saturating_sub(1);
        let count = if items.len() > 2 {
            format!(
                "{}–{} / {}",
                first + 1,
                (first + 2).min(items.len()),
                items.len()
            )
        } else {
            items.len().to_string()
        };
        page.put((x, 4, end), label, color, true);
        page.put(
            (end - terminal::cell_width(&count), 4, end),
            &count,
            LABEL,
            false,
        );
        for (n, (index, card)) in items.into_iter().skip(first).take(2).enumerate() {
            let row = 6 + n * (height + 1);
            let on = selected == Some(index);
            let header = format!("{:02}  /  {}", index + 1, card.kind);
            let ink = if card.state == "error" { ERROR } else { color };
            page.block((x, row, width, height), on, card);
            page.put((x + 2, row + 1, end - 2), &header, ink, true);
            page.put((x + 2, row + 3, end - 2), &card.name, TEXT, true);
            if height >= 9 {
                page.put((x + 2, row + 5, end - 2), &card.detail, LABEL, false);
            }
            let footer = if height < 9 || card.owner.is_empty() {
                card.state.as_str()
            } else {
                card.owner.as_str()
            };
            page.put((x + 2, row + height - 2, end - 4), footer, ink, false);
            page.put((end - 3, row + height - 2, end), "↗", ink, false);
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
    let unit = selected(app, board).and_then(|at| board.units.get(at));
    let cards = cards(app, board);
    let selected =
        cursor(app, &cards).filter(|_| !app.sheets.composing && app.action_focus().is_none());
    let saved_open = app.sheets.column == 2;
    let working = app.sheets.column == 1;
    let roomy = width >= 84 && height >= 25;
    let mut end = width;
    let tab = if saved_open { "Work" } else { "Saved" };
    let tasks = if working { "Work" } else { "Running" };
    let links = [
        ("More ›", Intent::Classic),
        ("Sessions", Intent::Run(Command::Sessions)),
        (tab, Intent::Column(if saved_open { 0 } else { 2 })),
        (tasks, Intent::Column(usize::from(!working))),
    ];
    for (label, intent) in links {
        let len = terminal::cell_width(label);
        if len + 12 > end || height < 5 {
            break;
        }
        page.link((end - len, 0, end), label, SUBDUED, intent);
        end -= len + 3;
    }
    if working {
        let summary = crate::rail::side::live_summary(app, width);
        if summary.is_empty() {
            page.put((0, 2, width), "No running tasks reported", LABEL, false);
        } else {
            crate::live::draw_summary(
                &mut page.canvas,
                &mut page.spots,
                summary,
                (0, 2, width, height),
            );
        }
        return (page.canvas.frame(None).lines, page.spots);
    }
    if let Some(unit) = unit {
        let mut title_x = 0;
        if board.units.len() > 1 || board.older {
            let id = unit.number;
            let name = format!("{id} / {}", board.units.len());
            let previous = if id > 1 {
                board
                    .units
                    .get(id - 2)
                    .map(|unit| Intent::Unit(unit.id.clone()))
            } else if board.older {
                Some(Intent::Older)
            } else {
                None
            };
            if let Some(intent) = previous {
                page.link((0, 0, end), "‹", INFO, intent);
            }
            page.link((2, 0, end), &name, INFO, Intent::Event(unit.id.clone()));
            let next = 4 + name.len();
            if let Some(target) = board.units.get(id) {
                page.link((next, 0, end), "›", INFO, Intent::Unit(target.id.clone()));
            }
            title_x = next + 3;
        }
        if !saved_open {
            let heading = unit.title.as_deref().unwrap_or("Earlier prompt");
            let inline = !roomy
                && (height < 3 || terminal::cell_width(heading) <= end.saturating_sub(title_x));
            let (x, y, limit) = if inline {
                (title_x, 0, end)
            } else if roomy {
                let count = plural(cards.len(), "work item");
                let right = width.saturating_sub(terminal::cell_width(&count));
                page.put((right, 1, width), &count, LABEL, false);
                (0, 1, right.saturating_sub(2).min(80))
            } else {
                (0, 1, width.min(80))
            };
            let lines = super::words(heading, limit.saturating_sub(x));
            let shown = lines.len().min(if height >= 5 { 2 } else { 1 });
            for (i, line) in lines.iter().take(shown).enumerate() {
                let text = if i + 1 == shown && lines.len() > shown {
                    format!("{line}…")
                } else {
                    line.clone()
                };
                let text = terminal::trim_cells(&text, limit.saturating_sub(x));
                let right = page.canvas.text(x, y + i, limit, &text, LABEL, true);
                if x < right {
                    page.spots.push(Hotspot {
                        row: y + i,
                        cols: x..right,
                        intent: Intent::Unit(unit.id.clone()),
                    });
                }
            }
            if roomy {
                lanes(&mut page, &cards, selected);
            } else {
                compact(&mut page, &cards, selected, y + shown);
            }
        }
    } else if !saved_open {
        let note = if !app.online {
            "Offline · no work loaded"
        } else if !app.fresh {
            "Loading work…"
        } else {
            "No work in this Session yet"
        };
        page.put((0, 1, width), note, LABEL, false);
        if board.older {
            page.link((0, 3, width), "Load older history", INFO, Intent::Older);
        }
    }
    if saved_open {
        let left = if width >= 94 { width * 7 / 10 } else { 0 };
        if left > 0 {
            page.put((0, 2, left - 2), "SAVED", TEXT, true);
            if let Some(at) = saved_selection(app, board)
                && let Some(item) = board.saved.get(at)
            {
                let text = match item {
                    Saved::Document(file) => file.source().to_owned(),
                    Saved::Scenario(scenario) => {
                        format!("{}  ·  revision {}", scenario.block, scenario.revision)
                    }
                    Saved::File { path, .. } => path.clone(),
                };
                page.put((0, 4, left - 2), &text, SUBDUED, false);
            }
            for line in 1..height {
                page.canvas.text(left - 2, line, left, "│", BORDER, false);
            }
        }
        saved(&mut page, app, board, (left, 2, width));
    }
    (page.canvas.frame(None).lines, page.spots)
}

pub(crate) fn saved_selection(app: &App, board: &Board) -> Option<usize> {
    if app.sheets.column != 2 || board.saved.is_empty() {
        return None;
    }
    if let Some(target) = app.sheets.saved.as_deref() {
        return board.saved.iter().position(|item| item == target);
    }
    Some(match app.sheets.focus {
        Some(sheet::Key::Saved(index)) => index.min(board.saved.len() - 1),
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
    let heading = if x == 0 { "SAVED" } else { "SAVED ITEMS" };
    page.put((x, y.saturating_sub(1), limit), heading, LABEL, true);

    if board.saved.is_empty() && (y < last || !linked) {
        page.put((x, y, limit), "Nothing saved yet", SUBDUED, false);
        y += 2;
    }
    let room = page.height.saturating_sub(y);
    let total = board.saved.len();
    if total > 0 && room < 5 {
        if board
            .saved
            .iter()
            .all(|item| matches!(item, Saved::File { .. }))
        {
            page.link(
                (x, y, limit),
                &format!("Captured changes {}", plural(total, "file")),
                INFO,
                Intent::Run(Command::Diff),
            );
        } else if let Some(index) = saved_selection(app, board) {
            let item = &board.saved[index];
            let title = match item {
                Saved::Scenario(row) => format!("{} · revision {}", row.label, row.revision),
                Saved::Document(file) => file.name.clone(),
                Saved::File { path, .. } => path.clone(),
            };
            page.link((x, y, limit), &title, INFO, saved_intent(index, item));
        }
        if linked && room >= 3 {
            page.link(
                (x, y + 2, limit),
                "Files and artifacts ›",
                INFO,
                Intent::Run(Command::Files),
            );
        }
        return;
    }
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
