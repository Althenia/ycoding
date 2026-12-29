pub(crate) mod pages;

use crate::style::Color;
use crate::wires;
use crate::{
    atelier::{Hotspot, Intent, key_label},
    chrome::{
        self, BACKGROUND, BAND, BORDER, CHROME, ERROR, INFO, SEPARATOR, SHADOW, SUBDUED, SUCCESS,
        TEXT, WARNING,
    },
    dialog::{self, style},
    graphics::{Picture, Slice},
    projects::Canvas,
    session::{App, SendState},
    sheet::{self, Board, Key, Outcome, Tone, View},
    terminal::{self, Line},
};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap};

const PANEL: Color = dialog::PANEL;
pub(crate) const PHOTO_ROWS: usize = 6;
const PHOTO_MIN_HEIGHT: usize = 30;
const SAGE_SOFT: Color = crate::message::ADDED_GUTTER;
const TERRACOTTA_SOFT: Color = crate::message::REMOVED_GUTTER;

pub(crate) fn model(app: &App) -> Board {
    let gates = app
        .decisions_by_arrival()
        .into_iter()
        .map(|request| sheet::GateInput {
            id: request.identity.clone(),
            session: request
                .identity
                .child_session()
                .or(request.identity.owner_session())
                .unwrap_or_default()
                .into(),
            kind: request.kind_label().into(),
            title: terminal::safe(&request.title),
            detail: request
                .detail
                .iter()
                .map(|(label, value)| ((*label).into(), terminal::safe_multiline(value)))
                .collect(),
            actions: if app.gate_ready(request) {
                request
                    .actions
                    .iter()
                    .map(|action| (*action).into())
                    .collect()
            } else {
                Vec::new()
            },
        })
        .collect();
    let tasks = app
        .composer
        .page
        .as_ref()
        .filter(|page| Some(&page.parent) == app.id.as_ref())
        .map_or(&[][..], |page| page.tasks.as_slice());
    let messages = with_unsent(app);
    let input = sheet::Input {
        messages: &messages,
        tasks,
        changes: &app.changes,
        gates,
        session: app.id.as_deref().unwrap_or_default(),
        running: app.transcript.running && !app.transcript.away(),
        older: app.transcript.before.is_some(),
    };
    let mut board = match app.sheets.view {
        View::Timeline => sheet::timeline(input),
        _ => {
            let mut board = sheet::board(input);
            board.saved = saved(app, &board);
            board
        }
    };
    for unit in &mut board.units {
        for event in &mut unit.events {
            if let Some(id) = event.shell.as_deref()
                && let Some(shell) = app
                    .shells
                    .iter()
                    .find(|shell| shell.id == id && app.id.as_ref() == Some(&shell.owner))
            {
                event.status = match (shell.status(), shell.info["exit"].as_i64()) {
                    ("exited", Some(0)) => "completed",
                    ("exited", Some(_)) => "error",
                    ("exited", None) => "unknown",
                    (status, _) => status,
                }
                .to_owned();
                event.end = shell.info["time"]["completed"].as_u64();
            }
        }
        if !app.online || !app.fresh {
            let state = if app.online { "stale" } else { "offline" };
            for value in unit
                .events
                .iter_mut()
                .map(|event| &mut event.status)
                .chain(unit.children.iter_mut().map(|child| &mut child.state))
                .chain(unit.shells.iter_mut().map(|shell| &mut shell.status))
                .chain(unit.outcomes.iter_mut().map(|step| &mut step.status))
            {
                if sheet::task_active(value) {
                    *value = state.into();
                }
            }
        }
    }
    board
}

fn with_unsent(app: &App) -> Cow<'_, [Value]> {
    let unsent = app
        .local_submissions()
        .filter(|submission| {
            submission.is_sending()
                && submission.state != SendState::Rejected
                && app.transcript.find(&submission.id).is_none()
                && app.transcript.pending(&submission.id).is_none()
        })
        .map(|submission| {
            json!({"id": submission.id, "type": "user", "text": submission.text(),
                "unsent": true, "time": {}})
        })
        .collect::<Vec<_>>();
    if unsent.is_empty() || app.transcript.away() {
        return Cow::Borrowed(&app.transcript.messages);
    }
    Cow::Owned([app.transcript.messages.clone(), unsent].concat())
}

fn saved(app: &App, board: &Board) -> Vec<sheet::Saved> {
    let mut items = app
        .saved_answers
        .scenarios(app.id.as_deref().unwrap_or_default())
        .into_iter()
        .map(sheet::Saved::Scenario)
        .collect::<Vec<_>>();
    if items.is_empty() && app.sheets.classic {
        return items;
    }
    if app.sheets.view == View::Board && !app.sheets.classic && app.id.is_some() {
        items.extend(
            crate::files::documents(app)
                .into_iter()
                .map(sheet::Saved::Document),
        );
    }
    let files = board
        .units
        .iter()
        .flat_map(|unit| &unit.changes)
        .map(|change| (&change.path, (change.additions, change.deletions)))
        .collect::<BTreeMap<_, _>>();
    items.extend(
        files
            .into_iter()
            .map(|(path, (additions, deletions))| sheet::Saved::File {
                path: path.clone(),
                additions,
                deletions,
            }),
    );
    items
}

/// The focused sheet: the newest unit's gate or agent sheet while following, otherwise the
/// sheet the user moved to.
pub(crate) fn focus(app: &App, board: &Board) -> Option<Key> {
    if app.sheets.view == View::Timeline {
        let newest = board.units.len().checked_sub(1);
        return app
            .sheets
            .focus
            .as_ref()
            .filter(|key| app.sheets.pinned || board.column_of(key) == newest)
            .and_then(Key::unit)
            .and_then(|id| board.unit_index(id))
            .or(newest)
            .map(|index| Key::Prompt(board.units[index].id.clone()));
    }
    let newest = board.columns.len().checked_sub(1);
    board.resolve(app.sheets.focus.as_ref().filter(|key| {
        app.sheets.pinned || matches!(key, Key::Saved(_)) || board.column_of(key) == newest
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub unit: usize,
    pub stack: bool,
}

pub(crate) fn geometry(
    board: &Board,
    focus: Option<&Key>,
    remembered: Option<&str>,
    width: usize,
) -> Geometry {
    Geometry {
        unit: board.viewed(focus, remembered).unwrap_or(0),
        stack: width < sheet::BOARD_MIN_WIDTH,
    }
}

pub(crate) fn outcome_ink(outcome: Outcome) -> Color {
    match outcome {
        Outcome::Running => INFO,
        Outcome::Waiting | Outcome::Failed => ERROR,
        Outcome::Done => SUCCESS,
        Outcome::Interrupted | Outcome::NoReply | Outcome::Unsent => SUBDUED,
    }
}

fn state_ink(state: &str) -> Color {
    match state {
        "completed" => SUCCESS,
        "failed" | "lost" => ERROR,
        "waiting" => WARNING,
        "cancelled" | "cancelling" => SUBDUED,
        _ => INFO,
    }
}

fn tone_ink(tone: Tone) -> Color {
    match tone {
        Tone::Structure | Tone::Running => INFO,
        Tone::Pending => ERROR,
        Tone::Settled => SUCCESS,
    }
}

type Span = (String, Color, bool);
/// A plain keyed token on a sheet row: its text, ink, whether it is the selected one and its
/// pointer target. Never a filled chip.
type Chip = (String, Color, bool, Option<Intent>);

struct Row {
    spans: Vec<Span>,
    fill: Option<Color>,
    chips: Vec<Chip>,
    act: Option<Intent>,
}

impl Row {
    fn text(text: impl Into<String>, ink: Color) -> Self {
        Self {
            spans: vec![(text.into(), ink, false)],
            fill: None,
            chips: Vec::new(),
            act: None,
        }
    }

    fn filled(mut self, fill: Color) -> Self {
        self.fill = Some(fill);
        self
    }
}

struct Footer {
    text: String,
    ink: Color,
    right: Option<(String, Color)>,
}

struct Photo {
    picture: Picture,
    label: String,
    rows: usize,
}

struct Body {
    title: String,
    title_ink: Color,
    right: Option<(String, Color)>,
    rows: Vec<Row>,
    photo: Option<Photo>,
    footer: Option<Footer>,
    working: bool,
    gate: bool,
    stacked: bool,
}

impl Body {
    fn height(&self) -> usize {
        self.rows.len()
            + self.photo.as_ref().map_or(0, |photo| photo.rows)
            + 1
            + usize::from(!self.gate)
            + usize::from(self.footer.is_some())
            + usize::from(self.stacked)
    }
}

fn footer(text: impl Into<String>, ink: Color, right: Option<(String, Color)>) -> Option<Footer> {
    Some(Footer {
        text: text.into(),
        ink,
        right,
    })
}

fn words(text: &str, width: usize) -> Vec<String> {
    terminal::safe_multiline(text)
        .split('\n')
        .flat_map(|line| crate::projects::wrap(line, width.max(2)))
        .collect()
}

fn wrapped(text: &str, width: usize, limit: usize, ink: Color, bold: bool) -> Vec<Row> {
    let mut lines = words(text, width);
    if lines.len() > limit {
        lines.truncate(limit);
        if let Some(last) = lines.last_mut() {
            *last = terminal::trim_cells(&format!("{last}…"), width);
        }
    }
    lines
        .into_iter()
        .map(|line| Row {
            spans: vec![(line, ink, bold)],
            fill: None,
            chips: Vec::new(),
            act: None,
        })
        .collect()
}

/// Packs chips into rows of at most `width` cells, one space apart.
fn chip_rows(chips: Vec<Chip>, width: usize) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut used = width;
    for (text, fg, selected, act) in chips {
        let text = terminal::trim_cells(&text, width);
        let cells = terminal::cell_width(&text);
        if used + 1 + cells > width {
            rows.push(Row {
                spans: Vec::new(),
                fill: None,
                chips: Vec::new(),
                act: None,
            });
            used = 0;
        } else {
            used += 1;
        }
        used += cells;
        if let Some(row) = rows.last_mut() {
            row.chips.push((text, fg, selected, act));
        }
    }
    rows
}

/// A recessed row with a leading mark, a label and a right-aligned value.
fn well_row(mark: (&str, Color), label: &str, value: Option<String>, width: usize) -> Row {
    let value = value.unwrap_or_default();
    let room = width.saturating_sub(terminal::cell_width(&value) + 3);
    Row {
        spans: vec![
            (mark.0.into(), mark.1, false),
            (
                format!(" {:<room$} ", terminal::trim_cells(label, room)),
                TEXT,
                false,
            ),
            (value, SUBDUED, false),
        ],
        fill: Some(BAND),
        chips: Vec::new(),
        act: None,
    }
}

fn status_mark(status: &str) -> (&'static str, Color) {
    match status {
        "completed" => ("✓", SUCCESS),
        "error" => ("✗", ERROR),
        _ => ("●", INFO),
    }
}

pub(crate) fn elapsed(unit: &sheet::Unit) -> Option<String> {
    Some(crate::message::duration(
        unit.ended?.checked_sub(unit.started?)?,
    ))
}

fn elapsed_live(unit: &sheet::Unit, now: u64) -> Option<String> {
    if unit.outcome == Outcome::Running {
        return unit
            .started
            .filter(|started| now >= *started)
            .map(|started| crate::message::duration(now - started));
    }
    elapsed(unit)
}

pub(crate) fn plural(count: usize, word: &str) -> String {
    noun(&count.to_string(), word)
}

pub(crate) fn noun(count: &str, word: &str) -> String {
    format!("{count} {word}{}", if count == "1" { "" } else { "s" })
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn gate_rows(
    app: &App,
    id: &crate::decision::Identity,
    actions: &[String],
    width: usize,
) -> Vec<Row> {
    let selected = app
        .decision_draft
        .as_ref()
        .filter(|draft| &draft.request.identity == id)
        .and_then(|draft| {
            draft
                .selected
                .and_then(|index| draft.request.actions.get(index).copied())
        });
    sheet::gate_keys(actions)
        .into_iter()
        .filter_map(|(binding, label)| {
            let key = key_label(app, binding)?;
            let name = match label.as_str() {
                "Allow for this Session" => "This Session",
                other => other,
            };
            let bold = selected == Some(label.as_str());
            let lead = if bold { "▌ " } else { "" };
            let ink = if label == "Deny" {
                ERROR
            } else if bold {
                chrome::ACTIVE
            } else {
                TEXT
            };
            let text = format!("{lead}[{key}] {name}");
            let complete = terminal::cell_width(&text) <= width;
            Some(Row {
                spans: vec![(
                    terminal::trim_cells(if complete { &text } else { name }, width),
                    ink,
                    bold,
                )],
                fill: None,
                chips: Vec::new(),
                act: complete.then(|| Intent::Gate(id.to_owned(), label)),
            })
        })
        .collect()
}

fn body(
    app: &App,
    board: &Board,
    key: &Key,
    (width, photo): (usize, usize),
    start: usize,
) -> Option<Body> {
    let unit = key
        .unit()
        .and_then(|id| board.unit_index(id))
        .map(|index| &board.units[index]);
    let now = app
        .transcript
        .clock
        .unwrap_or_else(|| app.presentation_time());
    let well = width.saturating_sub(2);
    let plain = |title: String, rows: Vec<Row>, right: Option<(String, Color)>| Body {
        title,
        title_ink: TEXT,
        right,
        rows,
        photo: None,
        footer: None,
        working: false,
        gate: false,
        stacked: false,
    };
    Some(match key {
        Key::Saved(index) => {
            let open = key_label(app, "board_open");
            let (title, mut rows, right, action) = match board.saved.get(*index)? {
                sheet::Saved::Scenario(row) => (
                    "SCENARIO".to_owned(),
                    wrapped(
                        &format!("{} · revision {}", row.label, row.revision),
                        width,
                        2,
                        TEXT,
                        true,
                    ),
                    None,
                    "explore",
                ),
                sheet::Saved::Document(file) => (
                    "DOCUMENT".to_owned(),
                    wrapped(&terminal::safe(&file.name), width, 2, TEXT, true),
                    None,
                    "open",
                ),
                sheet::Saved::File {
                    path,
                    additions,
                    deletions,
                } => (
                    format!("CHANGED · {}", basename(path)),
                    wrapped(path, width, 2, TEXT, false),
                    Some((format!("+{additions}/−{deletions}"), SUCCESS)),
                    "read",
                ),
            };
            if let Some(open) = open {
                rows.push(Row::text(
                    terminal::trim_cells(&format!("{open} to {action}"), width),
                    SUBDUED,
                ));
            }
            plain(title, rows, right)
        }
        Key::Folio => {
            let mut rows = Vec::new();
            if let Some(folio) = sheet::folio(&board.units[..start.min(board.units.len())]) {
                let span = if folio.first == folio.last {
                    format!("Unit {}", folio.first)
                } else {
                    format!("Units {}–{}", folio.first, folio.last)
                };
                rows.push(Row::text(
                    terminal::trim_cells(
                        &format!(
                            "{span} · {} · {}",
                            plural(folio.tools, "tool"),
                            plural(folio.files, "file")
                        ),
                        width,
                    ),
                    TEXT,
                ));
            }
            if rows.is_empty() {
                rows.push(Row::text("Earlier units are not loaded", SUBDUED));
            }
            Body {
                stacked: true,
                footer: match (key_label(app, "board_open"), board.older) {
                    (Some(key), true) => {
                        footer(format!("Older history · {key} to load"), INFO, None)
                    }
                    (Some(key), false) => {
                        footer(format!("{key} opens the first unit"), SUBDUED, None)
                    }
                    (None, true) => footer("Older history is not loaded", INFO, None),
                    (None, false) => None,
                },
                ..plain(
                    "FOLIO".into(),
                    rows,
                    Some((plural(start.min(board.units.len()), "unit"), SUBDUED)),
                )
            }
        }
        Key::Prompt(_) => {
            let unit = unit?;
            let mut rows = wrapped(
                unit.title
                    .as_deref()
                    .unwrap_or("Earlier prompt (history not loaded)"),
                width,
                3,
                if unit.title.is_some() { TEXT } else { SUBDUED },
                unit.title.is_some(),
            );
            rows.extend(chip_rows(
                unit.files
                    .iter()
                    .map(|file| (format!("@{file} "), INFO, false, None))
                    .collect(),
                width,
            ));
            Body {
                photo: unit
                    .image
                    .as_ref()
                    .filter(|_| photo > 0 && width >= 8)
                    .map(|image| Photo {
                        picture: Picture::Attachment(image.digest.clone()),
                        label: image.name.clone(),
                        rows: photo,
                    }),
                footer: footer(
                    format!(
                        "{} · {}",
                        plural(unit.steps, "step"),
                        plural(unit.tools, "tool")
                    ),
                    SUBDUED,
                    elapsed_live(unit, now).map(|time| (time, SUBDUED)),
                ),
                ..plain(
                    "PROMPT".into(),
                    rows,
                    Some((
                        format!("{} {}", unit.outcome.glyph(), unit.outcome.word()),
                        outcome_ink(unit.outcome),
                    )),
                )
            }
        }
        Key::Agent(_) => {
            let unit = unit?;
            let mut rows = Vec::new();
            if unit.outcome == Outcome::Failed {
                rows.extend(wrapped(
                    &format!("✗ {}", unit.reason.as_deref().unwrap_or("failed")),
                    width,
                    2,
                    ERROR,
                    false,
                ));
            }
            if let Some(answer) = &unit.answer {
                rows.extend(wrapped(answer, width, 3, TEXT, false));
            }
            let shown = unit.outcomes.len().min(3);
            if unit.outcomes.len() > shown {
                rows.push(
                    Row::text(format!("+{} earlier", unit.outcomes.len() - shown), SUBDUED)
                        .filled(BAND),
                );
            }
            for step in &unit.outcomes[unit.outcomes.len() - shown..] {
                let label = match &step.target {
                    Some(target) if step.name == "shell" => target.clone(),
                    Some(target) => format!("{} {}", step.name, basename(target)),
                    None => step.name.clone(),
                };
                rows.push(well_row(
                    status_mark(&step.status),
                    &label,
                    step.duration.map(crate::message::duration),
                    well,
                ));
            }
            if rows.is_empty() {
                rows.push(Row::text("No outcome reported yet", SUBDUED));
            }
            let mut summary = Vec::new();
            if !unit.changes.is_empty() {
                summary.push(format!("{} changed", plural(unit.changes.len(), "file")));
            }
            if !unit.children.is_empty() {
                summary.push(plural(unit.children.len(), "subagent"));
            }
            let footer = match unit.outcome {
                Outcome::Running => footer(
                    format!(
                        "● {}",
                        unit.activity.as_deref().unwrap_or("Waiting for the model")
                    ),
                    INFO,
                    elapsed_live(unit, now).map(|time| (time, SUBDUED)),
                ),
                Outcome::Waiting => footer("◆ waiting for your decision", ERROR, None),
                Outcome::Interrupted => footer("◌ interrupted", SUBDUED, None),
                Outcome::NoReply => footer("○ no reply", SUBDUED, None),
                Outcome::Unsent => footer("○ waiting to send", SUBDUED, None),
                _ if summary.is_empty() => footer(
                    "no file changes",
                    SUBDUED,
                    elapsed(unit).map(|time| (time, SUBDUED)),
                ),
                _ => footer(
                    summary.join(" · "),
                    SUBDUED,
                    elapsed(unit).map(|time| (time, SUBDUED)),
                ),
            };
            Body {
                title_ink: INFO,
                working: unit.outcome == Outcome::Running,
                footer,
                ..plain(
                    format!(
                        "{} · {}",
                        unit.model.as_deref().unwrap_or("agent").to_uppercase(),
                        unit.outcome.word()
                    ),
                    rows,
                    unit.agent.clone().map(|agent| (agent, SUBDUED)),
                )
            }
        }
        Key::Child(_, session) => {
            let child = unit?
                .children
                .iter()
                .find(|child| &child.session == session)?;
            let mut rows = wrapped(&child.description, width, 2, TEXT, false);
            if let Some(result) = &child.result {
                for line in words(&format!("→ {result}"), well).into_iter().take(2) {
                    rows.push(Row::text(line, TEXT).filled(BAND));
                }
            }
            Body {
                working: child.state == "running",
                footer: footer(
                    format!("agent {} · {}", child.agent, child.session),
                    SUBDUED,
                    None,
                ),
                ..plain(
                    format!(
                        "{} · subagent",
                        child
                            .model
                            .as_deref()
                            .unwrap_or(&child.agent)
                            .to_uppercase()
                    ),
                    rows,
                    Some((child.state.clone(), state_ink(&child.state))),
                )
            }
        }
        Key::Diff(_) => {
            let unit = unit?;
            let first = unit.changes.first()?;
            let added = unit
                .changes
                .iter()
                .map(|change| change.additions)
                .sum::<u64>();
            let removed = unit
                .changes
                .iter()
                .map(|change| change.deletions)
                .sum::<u64>();
            let mut rows = first
                .hunk
                .iter()
                .map(|line| {
                    let (ink, fill) = match line.chars().next() {
                        Some('+') => (SUCCESS, SAGE_SOFT),
                        Some('-') => (ERROR, TERRACOTTA_SOFT),
                        Some('@') => (SUBDUED, BAND),
                        _ => (TEXT, BAND),
                    };
                    Row::text(terminal::trim_cells(line, well), ink).filled(fill)
                })
                .collect::<Vec<_>>();
            let others = if rows.is_empty() { 0 } else { 1 };
            for change in unit.changes.iter().skip(others).take(3) {
                let counts = format!(" +{} −{}", change.additions, change.deletions);
                let room = width.saturating_sub(terminal::cell_width(&counts));
                rows.push(Row {
                    spans: vec![
                        (
                            format!("{:<room$}", chrome::truncate_file_path(&change.path, room)),
                            TEXT,
                            false,
                        ),
                        (format!(" +{}", change.additions), SUCCESS, false),
                        (format!(" −{}", change.deletions), ERROR, false),
                    ],
                    fill: None,
                    chips: Vec::new(),
                    act: None,
                });
            }
            Body {
                footer: footer(
                    match key_label(app, "board_open") {
                        Some(key) => format!(
                            "{} changed · {key} to read",
                            plural(unit.changes.len(), "file")
                        ),
                        None => format!("{} changed", plural(unit.changes.len(), "file")),
                    },
                    SUBDUED,
                    None,
                ),
                ..plain(
                    format!("DIFF · {}", basename(&first.path)),
                    rows,
                    Some((format!("+{added}/−{removed}"), SUCCESS)),
                )
            }
        }
        Key::Shell(_) => {
            let unit = unit?;
            let mut rows = Vec::new();
            if unit.shells.len() > 3 {
                rows.push(
                    Row::text(format!("+{} earlier", unit.shells.len() - 3), SUBDUED).filled(BAND),
                );
            }
            for shell in unit.shells.iter().rev().take(3).rev() {
                rows.push(well_row(
                    status_mark(&shell.status),
                    &shell.command,
                    None,
                    well,
                ));
            }
            let failed = unit
                .shells
                .iter()
                .filter(|shell| shell.status == "error")
                .count();
            let done = unit
                .shells
                .iter()
                .filter(|shell| shell.status == "completed")
                .count();
            Body {
                footer: footer(
                    format!("{done} ok · {failed} failed"),
                    if failed > 0 { ERROR } else { SUBDUED },
                    None,
                ),
                ..plain(
                    "SHELL".into(),
                    rows,
                    Some((plural(unit.shells.len(), "run"), SUBDUED)),
                )
            }
        }
        Key::Gate(id) => {
            let gate = board.gate(id)?;
            let input = &gate.input;
            let mut details = input.detail.iter().take(3).peekable();
            let mut title = input.title.clone();
            if let Some((label, value)) = details.peek().copied()
                && label == "Operation"
                && !value.contains('\n')
                && terminal::cell_width(&title) + 3 + terminal::cell_width(value) <= width
            {
                title.push_str(" · ");
                title.push_str(value);
                details.next();
            }
            let mut rows = wrapped(&title, width, 2, TEXT, true);
            for (label, value) in details {
                if matches!(label.as_str(), "Command" | "Resources") {
                    for line in terminal::wrap(value, well).into_iter().take(2) {
                        rows.push(Row::text(line, TEXT).filled(CHROME));
                    }
                } else {
                    rows.extend(wrapped(
                        &format!("{label} {value}"),
                        width,
                        2,
                        SUBDUED,
                        false,
                    ));
                }
            }
            let owner = match &gate.raised_by {
                Key::Child(unit, session) => board
                    .unit_index(unit)
                    .and_then(|index| {
                        board.units[index]
                            .children
                            .iter()
                            .find(|child| &child.session == session)
                    })
                    .map_or_else(
                        || format!("subagent {}", terminal::safe(session)),
                        |child| format!("subagent {} · {}", child.agent, terminal::safe(session)),
                    ),
                _ => "raised by the agent".to_owned(),
            };
            rows.extend(wrapped(&owner, width, 2, SUBDUED, false));
            let keyed = sheet::gate_keys(&input.actions);
            rows.extend(gate_rows(app, id, &input.actions, width));
            let other = input
                .actions
                .iter()
                .filter(|action| !keyed.iter().any(|(_, label)| label == *action))
                .cloned()
                .collect::<Vec<_>>();
            let review = key_label(app, "board_open")
                .map_or_else(String::new, |key| format!("{key} to review"));
            let other = other.join(" · ");
            let text = if other.is_empty() {
                review
            } else if review.is_empty() {
                other
            } else if terminal::cell_width(&other) + 3 + terminal::cell_width(&review) <= width + 1
            {
                format!("{other} · {review}")
            } else {
                rows.extend(wrapped(&other, width, 2, SUBDUED, false));
                review
            };
            Body {
                title: "◆ APPROVAL GATE".into(),
                title_ink: ERROR,
                right: None,
                rows,
                photo: None,
                footer: footer(text, SUBDUED, None),
                working: false,
                gate: true,
                stacked: false,
            }
        }
    })
}

/// The Board's minimap sheet: every resident unit, the viewed one bracketed, and the viewed
/// unit's sheets.
fn minimap(board: &Board, unit: usize, focus: Option<&Key>, pinned: bool, width: usize) -> Body {
    let mut tokens: Vec<Chip> = Vec::new();
    if board.older {
        tokens.push(("‹older›".into(), SEPARATOR, false, Some(Intent::Older)));
    }
    for (index, item) in board.units.iter().enumerate() {
        let text = format!("{}{}", item.number, item.outcome.glyph());
        tokens.push(if index == unit {
            (
                format!("[{text}]"),
                INFO,
                true,
                Some(Intent::Unit(item.id.clone())),
            )
        } else {
            (
                format!(" {text} "),
                outcome_ink(item.outcome),
                false,
                Some(Intent::Unit(item.id.clone())),
            )
        });
    }
    let mut rows = chip_rows(tokens, width);
    if rows.len() > 4 {
        let at = rows
            .iter()
            .position(|row| row.chips.iter().any(|(_, _, selected, _)| *selected))
            .unwrap_or(rows.len() - 1);
        let first = at.saturating_sub(2).min(rows.len() - 4);
        rows = rows.drain(first..first + 4).collect();
    }
    if let Some(column) = board.columns.iter().find(|column| column.unit == unit) {
        if rows.len() == 1 {
            rows.push(Row::text("", TEXT));
        }
        let sheets = column
            .sheets
            .iter()
            .map(|key| {
                let label = match key {
                    Key::Folio => "FOLIO".to_owned(),
                    Key::Prompt(_) => format!("P{}", board.units[unit].number),
                    Key::Agent(_) => "AGENT".into(),
                    Key::Child(..) => "SUB".into(),
                    Key::Diff(_) => "DIFF".into(),
                    Key::Shell(_) => "SHELL".into(),
                    Key::Gate(_) => "◆".into(),
                    Key::Saved(_) => "SAVED".into(),
                };
                let act = Some(Intent::Sheet(key.clone()));
                if Some(key) == focus {
                    (format!("[{label}]"), INFO, true, act)
                } else if matches!(key, Key::Gate(_)) {
                    (format!(" {label} "), ERROR, false, act)
                } else {
                    (format!(" {label} "), SUBDUED, false, act)
                }
            })
            .collect();
        rows.extend(chip_rows(sheets, width));
    }
    let shown = board.units.get(unit).map_or_else(
        || "no units yet".to_owned(),
        |item| format!("unit {} of {}", item.number, board.units.len()),
    );
    Body {
        title: "MINIMAP".into(),
        title_ink: TEXT,
        right: Some((plural(board.units.len(), "unit"), SUBDUED)),
        rows,
        photo: None,
        footer: footer(
            shown,
            SUBDUED,
            Some(if pinned {
                ("pinned".into(), WARNING)
            } else {
                ("following".into(), SUCCESS)
            }),
        ),
        working: false,
        gate: false,
        stacked: false,
    }
}

struct Placed {
    key: Option<Key>,
    top: usize,
    height: usize,
}

struct Look {
    focused: bool,
    act: Option<Intent>,
    phase: usize,
    pulse: Pulse,
}

#[derive(Clone, Copy)]
pub(crate) struct Pulse {
    step: usize,
    time: u64,
    motion: bool,
    braille: bool,
}

impl Pulse {
    pub(crate) const STILL: Self = Self {
        step: 0,
        time: 0,
        motion: false,
        braille: false,
    };

    pub(crate) fn of(app: &App) -> Self {
        let time = crate::ink::sample(app.presentation_time());
        Self {
            step: crate::ink::step(time),
            time,
            motion: app.online
                && app.settings.animations()
                && !app.transcript.still
                && !app.terminal_hidden(),
            braille: app.settings.braille_wires(),
        }
    }

    pub(crate) fn motion(self) -> bool {
        self.motion
    }

    pub(crate) fn step(self) -> usize {
        self.step
    }

    fn dim(self) -> bool {
        self.motion && self.time % crate::ink::BREATHE_MS >= crate::ink::BREATHE_MS / 2
    }

    fn fade(self, color: Color, alpha: u16) -> Color {
        if self.dim() {
            dialog::dim_by(style(color, color, false), alpha)
                .foreground_color
                .unwrap_or(color)
        } else {
            color
        }
    }

    pub(crate) fn ink(self) -> Color {
        self.fade(ERROR, 70)
    }

    fn halo(self) -> Color {
        self.fade(TERRACOTTA_SOFT, 150)
    }

    fn march(self, horizontal: bool, at: usize) -> &'static str {
        let step = if self.motion { self.step } else { 0 };
        if (at + 3 - step % 3) % 3 == 2 {
            " "
        } else if horizontal {
            "╌"
        } else {
            "╎"
        }
    }
}

fn breathe(text: &str, phase: usize) -> String {
    if phase % 2 == 1 {
        text.replacen('●', "○", 1)
    } else {
        text.to_owned()
    }
}

fn draw_body(
    canvas: &mut Canvas,
    spots: &mut Vec<Hotspot>,
    (x, y, width): (usize, isize, usize),
    clip: std::ops::Range<usize>,
    body: &Body,
    look: Look,
) {
    let Look {
        focused,
        act,
        phase,
        pulse,
    } = look;
    let bar = if body.gate {
        Some(pulse.ink())
    } else if body.working {
        Some(INFO)
    } else {
        body.right
            .as_ref()
            .map(|(_, ink)| *ink)
            .filter(|ink| [INFO, SUCCESS, ERROR, WARNING].contains(ink))
            .or(focused.then_some(chrome::ACTIVE))
    };
    #[cfg(test)]
    painted::with(|record| record.sheets.push((x, y, width, body.height())));
    let end = x + width;
    if let Some(act) = &act {
        for offset in 0..body.height() as isize - isize::from(body.stacked) {
            if offset > 0
                && body
                    .rows
                    .get(offset as usize - 1)
                    .is_some_and(|row| row.act.is_some())
            {
                continue;
            }
            if let Ok(row) = usize::try_from(y + isize::from(body.stacked) + offset)
                && clip.contains(&row)
            {
                spots.push(Hotspot {
                    row,
                    cols: x..end,
                    intent: act.clone(),
                });
            }
        }
    }
    let row = |canvas: &mut Canvas, at: isize, paint: &dyn Fn(&mut Canvas, usize)| {
        if let Ok(at) = usize::try_from(at)
            && clip.contains(&at)
        {
            paint(canvas, at);
        }
    };
    if body.stacked {
        row(canvas, y, &|canvas, at| {
            canvas.text(
                x + 2,
                at,
                end - 2,
                &"▄".repeat(width.saturating_sub(4)),
                BORDER,
                false,
            );
        });
    }
    let top = y + isize::from(body.stacked);
    let height = (body.height() - usize::from(body.stacked)) as isize;
    let fill = if focused { chrome::RAISED } else { PANEL };
    for offset in 0..height {
        row(canvas, top + offset, &|canvas, at| {
            canvas.band(x, at, width, fill);
            canvas.text(x, at, end, &" ".repeat(width), TEXT, false);
        });
    }
    let title = format!("{}{}", if focused { "▸ " } else { "" }, body.title);
    let right = body
        .right
        .as_ref()
        .filter(|(text, _)| terminal::cell_width(&title) + terminal::cell_width(text) + 8 <= width);
    let title = terminal::trim_cells(
        &title,
        width.saturating_sub(6 + right.map_or(0, |(text, _)| terminal::cell_width(text) + 3)),
    );
    let highlight = (body.working && pulse.motion).then(|| {
        let step = pulse.step as isize % (height - 1);
        top + step + isize::from(step > 0)
    });
    let accent = |canvas: &mut Canvas, at: usize| {
        if let Some(ink) = bar {
            let lit = highlight == Some(at as isize);
            canvas.text(x, at, end, "▌", if lit { TEXT } else { ink }, lit);
        }
    };
    row(canvas, top, &|canvas, at| {
        if body.gate {
            canvas.band(x + 1, at, width.saturating_sub(1), pulse.halo());
        }
        accent(canvas, at);
        canvas.text(x + 2, at, end, &format!(" {title} "), body.title_ink, true);
        if let Some((text, ink)) = right {
            let text = breathe(text, phase);
            let start = end.saturating_sub(terminal::cell_width(&text) + 3);
            canvas.text(start, at, end, &text, *ink, false);
        }
    });
    let edges = |canvas: &mut Canvas, at: usize| accent(canvas, at);
    for (index, item) in body.rows.iter().enumerate() {
        if let Some(act) = &item.act
            && let Ok(at) = usize::try_from(top + 1 + index as isize)
            && clip.contains(&at)
        {
            let cells = item
                .spans
                .iter()
                .map(|(text, ..)| terminal::cell_width(text))
                .sum::<usize>();
            let right = (x + 2 + cells).min(end.saturating_sub(2));
            if x + 2 < right {
                spots.push(Hotspot {
                    row: at,
                    cols: x + 2..right,
                    intent: act.clone(),
                });
            }
        }
        row(canvas, top + 1 + index as isize, &|canvas, at| {
            edges(canvas, at);
            let mut cursor = x + 2;
            let mut limit = end - 2;
            if let Some(fill) = item.fill {
                canvas.band(x + 2, at, width.saturating_sub(4), fill);
                cursor = x + 3;
                limit = end - 3;
            }
            for (text, ink, bold) in &item.spans {
                let text = if *ink == INFO {
                    breathe(text, phase)
                } else {
                    text.clone()
                };
                cursor = canvas.text(cursor, at, limit, &text, *ink, *bold);
            }
            for (text, fg, selected, _) in &item.chips {
                cursor = canvas.text(cursor, at, limit, text, *fg, *selected) + 1;
            }
        });
        if !item.chips.is_empty()
            && let Ok(at) = usize::try_from(top + 1 + index as isize)
            && clip.contains(&at)
        {
            let (mut cursor, limit) = if item.fill.is_some() {
                (x + 3, end - 3)
            } else {
                (x + 2, end - 2)
            };
            for (text, _, _) in &item.spans {
                cursor = (cursor + terminal::cell_width(text)).min(limit);
            }
            for (text, _, _, act) in &item.chips {
                let cells = terminal::cell_width(text).min(limit.saturating_sub(cursor));
                if let Some(act) = act {
                    spots.push(Hotspot {
                        row: at,
                        cols: cursor..cursor + cells,
                        intent: act.clone(),
                    });
                }
                cursor += cells + 1;
            }
        }
    }
    if let Some(photo) = &body.photo {
        let first = top + 1 + body.rows.len() as isize;
        let background = crate::message::rgb_of(fill);
        for slice in Slice::rows(
            photo.picture.clone(),
            &photo.label,
            (x + 2) as u16,
            width.saturating_sub(4) as u16,
            photo.rows as u16,
            background,
        ) {
            row(canvas, first + slice.row as isize, &|canvas, at| {
                edges(canvas, at);
                canvas.image(at, slice.clone());
            });
        }
    }
    if let Some(footer) = &body.footer {
        let bottom = top + height - 1 - isize::from(!body.gate);
        row(canvas, bottom, &|canvas, at| {
            edges(canvas, at);
            let right = footer
                .right
                .as_ref()
                .map(|(text, ink)| (terminal::trim_cells(text, width / 2), *ink));
            let room = end
                .saturating_sub(if body.gate { 0 } else { 3 })
                .saturating_sub(
                    right
                        .as_ref()
                        .map_or(0, |(text, _)| terminal::cell_width(text) + 1),
                );
            let at_text = canvas.text(
                x + if body.gate { 1 } else { 2 },
                at,
                room,
                "└ ",
                SEPARATOR,
                false,
            );
            let text = terminal::trim_cells(&footer.text, room.saturating_sub(at_text));
            canvas.text(at_text, at, room, &text, footer.ink, false);
            if let Some((text, ink)) = right {
                canvas.text(
                    end.saturating_sub(terminal::cell_width(&text) + 2),
                    at,
                    end - 2,
                    &text,
                    ink,
                    false,
                );
            }
        });
    }
    row(canvas, top + height - 1, &|canvas, at| accent(canvas, at));
    for offset in 1..height {
        row(canvas, top + offset, &|canvas, at| {
            canvas.text(end, at, end + 1, "▌", SHADOW, false);
        });
    }
    row(canvas, top + height, &|canvas, at| {
        canvas.text(
            x + 1,
            at,
            end,
            &"▀".repeat(width.saturating_sub(1)),
            SHADOW,
            false,
        );
        canvas.text(end, at, end + 1, "▘", SHADOW, false);
    });
}

#[cfg(test)]
pub(crate) mod painted {
    use std::cell::RefCell;

    pub(crate) type Cell = (usize, isize);

    #[derive(Default)]
    pub(crate) struct Record {
        pub sheets: Vec<(usize, isize, usize, usize)>,
        pub wires: Vec<Cell>,
        pub paths: Vec<Vec<Cell>>,
        pub ends: Vec<Cell>,
        pub marching: Vec<crate::sheet::Key>,
    }

    thread_local! {
        static RECORD: RefCell<Record> = RefCell::new(Record::default());
    }

    pub(crate) fn reset() {
        RECORD.with(|record| *record.borrow_mut() = Record::default());
    }

    pub(crate) fn take() -> Record {
        RECORD.with(|record| std::mem::take(&mut *record.borrow_mut()))
    }

    pub(crate) fn with(change: impl FnOnce(&mut Record)) {
        RECORD.with(|record| change(&mut record.borrow_mut()));
    }
}

pub(crate) const UP: u8 = 1;
pub(crate) const DOWN: u8 = 2;
pub(crate) const LEFT: u8 = 4;
pub(crate) const RIGHT: u8 = 8;

pub(crate) fn junction(mask: u8) -> &'static str {
    match mask {
        m if m == UP | DOWN => "│",
        m if m == LEFT | RIGHT || m == LEFT || m == RIGHT => "─",
        m if m == DOWN | RIGHT => "╭",
        m if m == UP | RIGHT => "╰",
        m if m == DOWN | LEFT => "╮",
        m if m == UP | LEFT => "╯",
        m if m == UP | DOWN | RIGHT => "├",
        m if m == UP | DOWN | LEFT => "┤",
        m if m == LEFT | RIGHT | DOWN => "┬",
        m if m == LEFT | RIGHT | UP => "┴",
        m if m == UP | DOWN | LEFT | RIGHT => "┼",
        _ => "│",
    }
}

struct Stack {
    placed: Vec<Placed>,
    bodies: Vec<Body>,
}

impl Stack {
    fn new(items: Vec<(Option<Key>, Body)>) -> Self {
        let mut placed = Vec::new();
        let mut bodies = Vec::new();
        let mut top = 0;
        for (key, body) in items {
            let height = body.height();
            placed.push(Placed { key, top, height });
            bodies.push(body);
            top += height + 1;
        }
        Self { placed, bodies }
    }

    fn of(
        app: &App,
        board: &Board,
        keys: &[Key],
        (inner, photo): (usize, usize),
        start: usize,
    ) -> Vec<(Option<Key>, Body)> {
        keys.iter()
            .filter_map(|key| {
                body(app, board, key, (inner, photo), start).map(|body| (Some(key.clone()), body))
            })
            .collect()
    }

    fn height(&self) -> usize {
        self.placed.last().map_or(0, |item| item.top + item.height)
    }

    fn placed_of(&self, key: Option<&Key>) -> Option<(usize, usize)> {
        self.placed
            .iter()
            .find(|item| item.key.is_some() && item.key.as_ref() == key)
            .map(|item| (item.top, item.height))
    }

    fn bottom_of(&self, key: Option<&Key>) -> Option<usize> {
        self.placed_of(key).map(|(top, height)| top + height)
    }

    fn row_of(&self, key: &Key) -> Option<usize> {
        self.placed
            .iter()
            .find(|item| item.key.as_ref() == Some(key))
            .map(|item| item.top + 1)
    }

    fn draw(
        &self,
        canvas: &mut Canvas,
        spots: &mut Vec<Hotspot>,
        (x, y, width): (usize, isize, usize),
        clip: &std::ops::Range<usize>,
        (focus, phase, pulse): (Option<&Key>, usize, Pulse),
    ) {
        for (item, body) in self.placed.iter().zip(&self.bodies) {
            draw_body(
                canvas,
                spots,
                (x, y + item.top as isize, width),
                clip.clone(),
                body,
                Look {
                    focused: item.key.is_some() && item.key.as_ref() == focus,
                    act: item.key.clone().map(Intent::Sheet),
                    phase,
                    pulse,
                },
            );
        }
    }
}

type Wires = BTreeMap<(usize, isize), (u8, Tone)>;
type Cell = (usize, isize);

fn mark(cells: &mut Wires, cell: Cell, mask: u8, tone: Tone) {
    let entry = cells.entry(cell).or_insert((0, tone));
    entry.0 |= mask;
    let rank = |tone: Tone| match tone {
        Tone::Settled => 0,
        Tone::Structure => 1,
        Tone::Running => 2,
        Tone::Pending => 3,
    };
    if rank(tone) > rank(entry.1) {
        entry.1 = tone;
    }
}

#[derive(Default)]
struct Routes {
    cells: Wires,
    lit: BTreeMap<Cell, usize>,
}

impl Routes {
    fn path(&mut self, path: &[(Cell, u8)], tone: Tone) {
        for (index, (cell, mask)) in path.iter().enumerate() {
            mark(&mut self.cells, *cell, *mask, tone);
            if matches!(tone, Tone::Pending | Tone::Running) {
                self.lit.entry(*cell).or_insert(index);
            }
        }
    }

    fn paint(
        &self,
        canvas: &mut Canvas,
        clip: &std::ops::Range<usize>,
        (pulse, motion): (Pulse, Pulse),
    ) {
        for ((col, row), (mask, tone)) in &self.cells {
            let Ok(at) = usize::try_from(*row) else {
                continue;
            };
            if !clip.contains(&at) {
                continue;
            }
            let lit = self.lit.get(&(*col, *row)).copied().unwrap_or(0);
            let (glyph, ink, bold) = match (junction(*mask), tone) {
                ("─", Tone::Pending) => (pulse.march(true, lit), pulse.ink(), true),
                ("│", Tone::Pending) => (pulse.march(false, lit), pulse.ink(), true),
                (glyph, Tone::Pending) => (glyph, pulse.ink(), true),
                ("─", Tone::Running) if motion.motion => (motion.march(true, lit), INFO, true),
                ("│", Tone::Running) if motion.motion => (motion.march(false, lit), INFO, true),
                (glyph, Tone::Running) => (glyph, INFO, true),
                (glyph, tone) => (glyph, tone_ink(*tone), false),
            };
            canvas.text(*col, at, col + 1, glyph, ink, bold);
        }
    }
}

fn wire_end(canvas: &mut Canvas, (col, row): Cell, glyph: &str, tone: Tone, pulse: Pulse) {
    let pending = tone == Tone::Pending;
    canvas.text(
        col,
        row as usize,
        col + 1,
        glyph,
        if pending { pulse.ink() } else { tone_ink(tone) },
        matches!(tone, Tone::Pending | Tone::Running),
    );
}

/// Joins sheets of neighbouring lanes through the 4-cell gutter between them: out of the
/// source's right edge, one vertical run, into the target's left edge under an arrowhead. A
/// wire that skips lanes runs along the free row above (else below) every sheet instead.
fn lane_wires(
    canvas: &mut Canvas,
    board: &Board,
    stacks: &[Stack],
    (x0, lane_width, y): (usize, usize, isize),
    clip: &std::ops::Range<usize>,
    (pulse, motion): (Pulse, Pulse),
) {
    let lane_x = |lane: usize| x0 + lane * (lane_width + sheet::GUTTER);
    let locate = |key: &Key| {
        stacks
            .iter()
            .enumerate()
            .find_map(|(lane, stack)| stack.row_of(key).map(|row| (lane, y + row as isize)))
    };
    let above = y - 1;
    let below = y + stacks.iter().map(Stack::height).max().unwrap_or(0) as isize;
    let channel = [above, below]
        .into_iter()
        .find(|row| usize::try_from(*row).is_ok_and(|row| clip.contains(&row)));
    let rects = stacks
        .iter()
        .enumerate()
        .flat_map(|(lane, stack)| {
            stack.placed.iter().map(move |item| {
                (
                    lane_x(lane),
                    y + item.top as isize,
                    lane_width,
                    item.height as isize,
                )
            })
        })
        .collect::<Vec<_>>();
    let mut routes = Routes::default();
    let mut curves: Vec<(wires::Curve, u64)> = Vec::new();
    let mut ends: Vec<(Cell, bool, Tone)> = Vec::new();
    for wire in &board.wires {
        let (Some((from_lane, from)), Some((to_lane, to))) = (locate(&wire.from), locate(&wire.to))
        else {
            continue;
        };
        if to_lane <= from_lane {
            continue;
        }
        let gutter = lane_x(from_lane) + lane_width;
        if wire.tone == Tone::Pending {
            let (start, edge) = ((gutter, from), lane_x(to_lane));
            let end = (edge - 2, to);
            let seed = wires::seed(&format!("{:?}", wire.to));
            curves.push((wires::sweep(start, end, seed, clip.start), seed));
            ends.push(((gutter - 1, from), false, wire.tone));
            ends.push(((edge, to), matches!(wire.to, Key::Gate(..)), wire.tone));
            ends.push(((edge - 1, to), false, wire.tone));
            continue;
        }
        let target = lane_x(to_lane - 1) + lane_width + 1;
        let mut path: Vec<(Cell, u8)> = vec![((gutter, from), LEFT | RIGHT)];
        if to_lane == from_lane + 1 {
            let bend = gutter + 1;
            let (leave, arrive) = match to.cmp(&from) {
                std::cmp::Ordering::Greater => (DOWN | LEFT, UP | RIGHT),
                std::cmp::Ordering::Less => (UP | LEFT, DOWN | RIGHT),
                std::cmp::Ordering::Equal => (LEFT | RIGHT, LEFT | RIGHT),
            };
            path.push(((bend, from), leave));
            let run: Vec<isize> = if to >= from {
                (from + 1..to).collect()
            } else {
                (to + 1..from).rev().collect()
            };
            path.extend(run.into_iter().map(|row| ((bend, row), UP | DOWN)));
            path.push(((bend, to), arrive));
            path.push(((bend + 1, to), LEFT | RIGHT));
        } else {
            let Some(row) = channel else {
                continue;
            };
            let bend = gutter + 2;
            let up = row < from;
            path.push(((gutter + 1, from), LEFT | RIGHT));
            path.push(((bend, from), LEFT | if up { UP } else { DOWN }));
            let run: Vec<isize> = if up {
                (row + 1..from).rev().collect()
            } else {
                (from + 1..row).collect()
            };
            path.extend(run.into_iter().map(|at| ((bend, at), UP | DOWN)));
            path.push(((bend, row), RIGHT | if up { DOWN } else { UP }));
            path.extend((bend + 1..target).map(|col| ((col, row), LEFT | RIGHT)));
            let down = to > row;
            path.push(((target, row), LEFT | if down { DOWN } else { UP }));
            let run: Vec<isize> = if down {
                (row + 1..to).collect()
            } else {
                (to + 1..row).rev().collect()
            };
            path.extend(run.into_iter().map(|at| ((target, at), UP | DOWN)));
            path.push(((target, to), RIGHT | if down { UP } else { DOWN }));
            path.push(((target + 1, to), LEFT | RIGHT));
        }
        routes.path(&path, wire.tone);
        #[cfg(test)]
        if wire.tone == Tone::Running && motion.motion {
            painted::with(|record| record.marching.push(wire.to.clone()));
        }
        ends.push(((lane_x(from_lane) + lane_width - 1, from), true, wire.tone));
        ends.push((
            (lane_x(to_lane), to),
            matches!(wire.to, Key::Gate(..)),
            wire.tone,
        ));
        ends.push(((target + 2, to), false, wire.tone));
    }
    #[cfg(test)]
    painted::with(|record| {
        record.wires.extend(routes.cells.keys().copied());
        record.ends.extend(ends.iter().map(|end| end.0));
    });
    routes.paint(canvas, clip, (pulse, motion));
    for (curve, seed) in &curves {
        paint_curve(canvas, curve, *seed, &rects, clip, pulse);
    }
    for (index, (cell, heavy, tone)) in ends.into_iter().enumerate() {
        let Ok(row) = usize::try_from(cell.1) else {
            continue;
        };
        if !clip.contains(&row) {
            continue;
        }
        let glyph = match (index % 3, heavy) {
            (0, _) => "├",
            (1, true) => "┨",
            (1, false) => "┤",
            _ => "▶",
        };
        wire_end(canvas, cell, glyph, tone, pulse);
    }
}

type Rect = (usize, isize, usize, isize);

fn rect_of(rects: &[Rect], (col, row): Cell) -> Option<Rect> {
    rects.iter().copied().find(|&(x, top, width, height)| {
        (x..x + width).contains(&col) && (top..top + height).contains(&row)
    })
}

/// Draws one pending wire behind the sheets: no cell inside a sheet's rect, border included, is
/// drawn, so the wire stops at a sheet's outer edge and resumes past it.
fn paint_curve(
    canvas: &mut Canvas,
    curve: &wires::Curve,
    seed: u64,
    rects: &[Rect],
    clip: &std::ops::Range<usize>,
    pulse: Pulse,
) {
    let cells = curve.cells();
    let visible = |(col, row): Cell| {
        usize::try_from(row)
            .ok()
            .filter(|row| clip.contains(row))
            .map(|row| (col, row))
    };
    #[cfg(test)]
    painted::with(|record| {
        record.wires.extend(
            cells
                .iter()
                .copied()
                .filter(|cell| rect_of(rects, *cell).is_none()),
        );
        record.paths.push(cells.clone());
    });
    let step = if pulse.motion { pulse.step } else { 0 };
    if pulse.braille {
        let shift = (seed % wires::PERIOD as u64) as f64 + step as f64 * wires::SPEED;
        for (cell, mask) in curve.dots(shift) {
            if rect_of(rects, cell).is_some() {
                continue;
            }
            if let Some((col, row)) = visible(cell) {
                canvas.text(
                    col,
                    row,
                    col + 1,
                    &wires::braille(mask).to_string(),
                    pulse.ink(),
                    true,
                );
            }
        }
        return;
    }
    let offset = (seed % 3) as usize;
    let direction = |from: Cell, to: Cell| match (to.0 as isize - from.0 as isize, to.1 - from.1) {
        (1, _) => RIGHT,
        (-1, _) => LEFT,
        (_, 1) => DOWN,
        _ => UP,
    };
    for (index, cell) in cells.iter().enumerate() {
        if rect_of(rects, *cell).is_some() {
            continue;
        }
        let before = index
            .checked_sub(1)
            .map_or((cell.0.wrapping_sub(1), cell.1), |before| cells[before]);
        let after = cells
            .get(index + 1)
            .copied()
            .unwrap_or((cell.0 + 1, cell.1));
        let mask = direction(*cell, before) | direction(*cell, after);
        let glyph = match junction(mask) {
            "─" if (index + offset + 3 - step % 3) % 3 == 2 => " ",
            "─" => "╌",
            "│" if (index + offset + 3 - step % 3) % 3 == 2 => " ",
            "│" => "╎",
            corner => corner,
        };
        if let Some((col, row)) = visible(*cell) {
            canvas.text(col, row, col + 1, glyph, pulse.ink(), true);
        }
    }
}

/// The narrow stack: one column of the viewed unit's sheets with its wires in the left gutter.
fn stack_wires(
    canvas: &mut Canvas,
    board: &Board,
    stack: &Stack,
    (x, y): (usize, isize),
    clip: &std::ops::Range<usize>,
    (pulse, motion): (Pulse, Pulse),
) {
    let mut routes = Routes::default();
    let mut ends = Vec::new();
    for wire in &board.wires {
        let (Some(from), Some(to)) = (stack.row_of(&wire.from), stack.row_of(&wire.to)) else {
            continue;
        };
        let (from, to) = (y + from as isize, y + to as isize);
        let lane = x + if matches!(wire.from, Key::Child(..)) {
            2
        } else {
            1
        };
        let mut path: Vec<(Cell, u8)> = vec![((lane, from), DOWN | RIGHT)];
        path.extend((lane + 1..x + sheet::GUTTER).map(|column| ((column, from), LEFT | RIGHT)));
        path.extend((from + 1..to).map(|row| ((lane, row), UP | DOWN)));
        path.push(((lane, to), UP | RIGHT));
        path.extend((lane + 1..x + sheet::GUTTER).map(|column| ((column, to), LEFT | RIGHT)));
        routes.path(&path, wire.tone);
        #[cfg(test)]
        if wire.tone == Tone::Running && motion.motion {
            painted::with(|record| record.marching.push(wire.to.clone()));
        }
        ends.push((from, wire.tone));
        ends.push((to, wire.tone));
    }
    routes.paint(canvas, clip, (pulse, motion));
    for (row, tone) in ends {
        if let Ok(row) = usize::try_from(row)
            && clip.contains(&row)
        {
            wire_end(canvas, (x + sheet::GUTTER, row as isize), "┤", tone, pulse);
        }
    }
}

fn ribbon(board: &Board, unit: usize, width: usize) -> Vec<(Span, Option<Intent>)> {
    let mut spans: Vec<(Span, Option<Intent>)> = vec![((" MINIMAP ".into(), SUBDUED, true), None)];
    let count = board.units.len();
    let room = width.saturating_sub(16) / 2;
    let visible_end = (unit + 1).max(room.min(count)).min(count);
    let first = visible_end.saturating_sub(room);
    if board.older {
        spans.push((("‹older› ".into(), SEPARATOR, false), Some(Intent::Older)));
    }
    if first > 0 {
        spans.push(((format!("‹1–{first}› "), SEPARATOR, false), None));
    }
    for (index, item) in board.units.iter().enumerate().take(visible_end).skip(first) {
        let glyph = item.outcome.glyph();
        let act = Some(Intent::Unit(item.id.clone()));
        if index == unit {
            spans.push(((format!("[{glyph}]"), outcome_ink(item.outcome), true), act));
        } else {
            spans.push(((format!(" {glyph}"), outcome_ink(item.outcome), false), act));
        }
    }
    if count == 0 {
        spans.push((("No prompts yet".into(), SUBDUED, false), None));
    }
    spans
}

fn put_spans(
    canvas: &mut Canvas,
    spots: &mut Vec<Hotspot>,
    (x, y, width): (usize, usize, usize),
    spans: &[(Span, Option<Intent>)],
) {
    let mut cursor = x;
    for ((text, ink, bold), act) in spans {
        let start = cursor;
        cursor = canvas.text(cursor, y, width, text, *ink, *bold);
        if let Some(act) = act {
            spots.push(Hotspot {
                row: y,
                cols: start..cursor.max(start + 1),
                intent: act.clone(),
            });
        }
    }
}

/// The desk: a faint dot grid under every sheet.
pub(crate) fn desk(canvas: &mut Canvas, width: usize, height: usize) {
    for y in (1..height).step_by(2) {
        for x in (3..width.saturating_sub(1)).step_by(4) {
            canvas.text(x, y, x + 1, "·", BORDER, false);
        }
    }
}

fn pending_on_screen(board: &Board, unit: usize) -> bool {
    board
        .columns
        .get(unit)
        .is_some_and(|column| column.sheets.iter().any(|key| matches!(key, Key::Gate(_))))
}

/// The Board or Timeline region between the top bar and the composer sheet, with the hotspots
/// of everything drawn in it. Only the active view is built.
pub(crate) fn region(
    app: &App,
    width: usize,
    height: usize,
    tick: usize,
) -> (Vec<Line>, Vec<Hotspot>) {
    if height == 0 {
        return (Vec::new(), Vec::new());
    }
    let board = model(app);
    if !app.sheets.classic && app.sheets.view == View::Board {
        return pages::region(app, &board, width, height);
    }
    let focus = focus(app, &board);
    let mut canvas = Canvas::filled((width, height), BACKGROUND);
    let mut spots = Vec::new();
    if app.sheets.view != View::Timeline {
        desk(&mut canvas, width, height);
    }
    if app.sheets.view == View::Timeline {
        if !app.sheets.classic {
            return crate::river::timeline(app, &board, (width, height));
        }
        crate::river::draw(
            &mut canvas,
            &mut spots,
            crate::river::Draw {
                app,
                board: &board,
                size: (width, height),
                pulse: Pulse::of(app),
                older: board.older,
            },
        );
        return (canvas.frame(None).lines, spots);
    }
    let geometry = geometry(&board, focus.as_ref(), app.sheets.unit.as_deref(), width);
    let unit = geometry.unit;
    let motion = Pulse::of(app);
    let phase = if motion.motion
        && board
            .units
            .last()
            .is_some_and(|last| matches!(last.outcome, Outcome::Running | Outcome::Waiting))
    {
        tick / 2
    } else {
        0
    };
    let pulse = if pending_on_screen(&board, unit) {
        motion
    } else {
        Pulse::STILL
    };
    let shown = if app.sheets.composing {
        None
    } else {
        focus.as_ref()
    };
    let top = if height >= 4 { 2 } else { 1 };
    let rows = height.saturating_sub(top);
    let clip = top..top + rows;
    if geometry.stack {
        put_spans(
            &mut canvas,
            &mut spots,
            (1, 0, width),
            &ribbon(&board, unit, width),
        );
    }
    if geometry.stack
        && height >= 4
        && let Some(item) = board.units.get(unit)
    {
        canvas.band(1, 1, width.saturating_sub(2), PANEL);
        let child = match focus.as_ref() {
            Some(Key::Child(_, session)) => {
                item.children.iter().find(|child| &child.session == session)
            }
            _ => None,
        };
        let (state, state_color) = match child {
            Some(child) => (child.state.to_ascii_uppercase(), state_ink(&child.state)),
            None => (
                item.outcome.word().to_ascii_uppercase(),
                outcome_ink(item.outcome),
            ),
        };
        let right = width.saturating_sub(state.len() + 3);
        canvas.text(2, 1, width, "▌", chrome::ACTIVE, true);
        let base_title = item
            .title
            .as_deref()
            .unwrap_or("Earlier prompt (history not loaded)");
        let title = match child {
            Some(child) => format!("← {} · {base_title}", child.agent),
            None => base_title.to_owned(),
        };
        canvas.text(
            4,
            1,
            right,
            &terminal::trim_cells(&title, right.saturating_sub(5)),
            TEXT,
            true,
        );
        if right > 5 {
            canvas.text(right, 1, width, &state, state_color, true);
        }
        spots.push(Hotspot {
            row: 1,
            cols: 1..width.saturating_sub(1),
            intent: Intent::Sheet(Key::Prompt(item.id.clone())),
        });
    }
    if board.units.is_empty() && !board.older {
        let hint = key_label(app, "view_focus")
            .map_or_else(String::new, |key| format!(" · {key} opens the Focus Sheet"));
        canvas.text(
            4,
            top + 1,
            width,
            &format!("No prompts yet{hint}"),
            SUBDUED,
            false,
        );
        return (canvas.frame(None).lines, spots);
    }
    let photo = if rows >= PHOTO_MIN_HEIGHT {
        PHOTO_ROWS
    } else {
        0
    };
    if geometry.stack {
        let area = width.saturating_sub(2);
        let keys = board
            .columns
            .get(unit)
            .map_or_else(Vec::new, |column| column.sheets.clone())
            .into_iter()
            .chain((0..board.saved.len()).map(Key::Saved))
            .collect::<Vec<_>>();
        let stack = Stack::new(Stack::of(
            app,
            &board,
            &keys,
            (area.saturating_sub(sheet::GUTTER + 4), photo),
            unit,
        ));
        let offset = match stack.placed_of(focus.as_ref()) {
            Some((item_top, item_height))
                if item_height > rows && !matches!(focus.as_ref(), Some(Key::Gate(_))) =>
            {
                item_top
            }
            Some((item_top, item_height)) => (item_top + item_height).saturating_sub(rows),
            None => 0,
        } as isize;
        let y = top as isize - offset;
        stack.draw(
            &mut canvas,
            &mut spots,
            (1 + sheet::GUTTER, y, area.saturating_sub(sheet::GUTTER)),
            &clip,
            (shown, phase, motion),
        );
        stack_wires(&mut canvas, &board, &stack, (1, y), &clip, (pulse, motion));
        return (canvas.frame(None).lines, spots);
    }
    let (count, narrowest) = if board.saved.is_empty() {
        (sheet::LANES, sheet::LANE_MIN)
    } else {
        (sheet::COLUMNS, sheet::SAVED_LANE_MIN)
    };
    let lane_width = (width.saturating_sub(4 + (count - 1) * sheet::GUTTER) / count)
        .clamp(narrowest, sheet::LANE_MAX);
    let span = count * lane_width + (count - 1) * sheet::GUTTER;
    let x0 = width.saturating_sub(span) / 2;
    let inner = lane_width.saturating_sub(4);
    let lanes = board.lanes(unit);
    let stacks = lanes
        .iter()
        .take(count)
        .enumerate()
        .map(|(lane, keys)| {
            if app.sheets.lane_collapsed(lane) {
                return Stack::new(Vec::new());
            }
            let mut items = Stack::of(
                app,
                &board,
                keys,
                (inner, if lane == 0 { photo } else { 0 }),
                unit,
            );
            if lane == sheet::LANES - 1 {
                items.push((
                    None,
                    minimap(&board, unit, focus.as_ref(), app.sheets.pinned, inner),
                ));
            }
            Stack::new(items)
        })
        .collect::<Vec<_>>();
    let focused = stacks
        .iter()
        .find_map(|stack| stack.bottom_of(focus.as_ref()))
        .unwrap_or(0);
    let y = top as isize - focused.saturating_sub(rows) as isize;
    let item = board.units.get(unit);
    let (artifact_label, artifact_count) = match item {
        Some(item) if !item.changes.is_empty() => ("03 DIFF", plural(item.changes.len(), "file")),
        _ => (
            "03 ARTIFACTS",
            plural(item.map_or(0, |item| item.shells.len()), "run"),
        ),
    };
    let summaries = [
        item.map_or_else(String::new, |item| {
            format!("{} / {}", item.number, board.units.len())
        }),
        plural(lanes[1].len(), "agent"),
        artifact_count,
        format!("{} pending", lanes[3].len()),
        plural(lanes[sheet::LANES].len(), "item"),
    ];
    for (lane, stack) in stacks.iter().enumerate() {
        let x = x0 + lane * (lane_width + sheet::GUTTER);
        let collapsed = app.sheets.lane_collapsed(lane);
        let base_caption = [
            "01 PROMPT",
            "02 AGENTS",
            artifact_label,
            "04 GATE",
            "05 SAVED",
        ][lane];
        let caption = if collapsed {
            format!("▸ {base_caption}")
        } else {
            base_caption.to_owned()
        };
        let ink = if lane == 3 && !lanes[lane].is_empty() {
            ERROR
        } else if collapsed {
            SUBDUED
        } else if shown.is_some_and(|key| sheet::lane(key) == lane) {
            INFO
        } else {
            TEXT
        };
        canvas.text(
            x,
            top - 1,
            x + lane_width,
            &" ".repeat(lane_width),
            TEXT,
            false,
        );
        let end = canvas.text(x, top - 1, x + lane_width, &caption, ink, true);
        let summary =
            terminal::trim_cells(&summaries[lane], (x + lane_width).saturating_sub(end + 1));
        canvas.text(
            x + lane_width - terminal::cell_width(&summary),
            top - 1,
            x + lane_width,
            &summary,
            if lane == 3 && !lanes[lane].is_empty() {
                ERROR
            } else {
                SUBDUED
            },
            false,
        );
        if lane < sheet::LANES {
            spots.push(Hotspot {
                row: top - 1,
                cols: x..x + lane_width,
                intent: Intent::Lane(lane),
            });
        }
        if collapsed {
            if rows > 0 {
                canvas.text(
                    x,
                    top,
                    x + lane_width,
                    &terminal::trim_cells(&format!("{} hidden", summaries[lane]), lane_width),
                    if lane == 3 && !lanes[lane].is_empty() {
                        ERROR
                    } else {
                        SUBDUED
                    },
                    false,
                );
            }
            continue;
        }
        stack.draw(
            &mut canvas,
            &mut spots,
            (x, y, lane_width),
            &clip,
            (shown, phase, motion),
        );
    }
    lane_wires(
        &mut canvas,
        &board,
        &stacks,
        (x0, lane_width, y),
        &clip,
        (pulse, motion),
    );
    (canvas.frame(None).lines, spots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn server_shaped(compacted: bool, next_turn: bool) -> App {
        let mut messages = Vec::new();
        if compacted {
            messages.push(json!({"id": "s1", "type": "synthetic", "description": "Compaction checkpoint", "metadata": {"compactionCheckpoint": {}}, "time": {"created": 2}}));
            messages.push(json!({"id": "c1", "type": "compaction", "jobID": "cmp_1", "trigger": "manual", "status": "completed", "boundary": {"messageID": "a2"}, "time": {"created": 3}}));
            messages.push(json!({"id": "y1", "type": "system", "text": "Authoritative current Session state (JSON):\n{}", "time": {"created": 3}}));
        }
        if next_turn {
            messages.push(
                json!({"id": "u3", "type": "user", "text": "third-turn", "time": {"created": 4}}),
            );
            messages.push(json!({"id": "a3", "type": "assistant", "content": [{"type": "text", "text": "answer"}], "time": {"created": 5, "completed": 6}}));
        }
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/sample/atelier".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_root".into()),
        );
        app.transcript
            .latest(
                "ses_root",
                "epoch",
                json!({"sourceEpoch": "epoch", "session": {"id": "ses_root"}, "messages": messages,
                    "watermark": {"aggregateID": "ses_root", "seq": 1}}),
            )
            .unwrap();
        app
    }

    fn screen(app: &App) -> String {
        let (lines, _) = region(app, 140, 42, 0);
        lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_compacted_chat_never_reads_as_a_turn_or_a_missing_reply() {
        for next_turn in [false, true] {
            for (view, classic) in [
                (View::Board, false),
                (View::Board, true),
                (View::Timeline, false),
                (View::Timeline, true),
            ] {
                let mut app = server_shaped(true, next_turn);
                app.sheets.view = view;
                app.sheets.classic = classic;
                let shown = screen(&app);
                let mut plain = server_shaped(false, next_turn);
                plain.sheets.view = view;
                plain.sheets.classic = classic;
                assert_eq!(shown, screen(&plain));
                assert_eq!(shown.contains("third-turn"), next_turn, "{shown}");
                for unwanted in ["ompact", "Earlier prompt", "no reply", "No answer yet"] {
                    assert!(!shown.contains(unwanted), "{unwanted}: {shown}");
                }
            }
        }
    }

    #[test]
    fn narrow_child_focus_preserves_actor_identity_focus_and_return_hotspot() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/sample/atelier".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_root".into()),
        );
        app.transcript.messages = vec![
            json!({
                "id": "u1",
                "type": "user",
                "text": "Fix narrow actor view",
                "time": { "created": 1_000 },
            }),
            json!({
                "id": "a1",
                "type": "assistant",
                "agent": "zeus",
                "model": { "providerID": "antigravity", "id": "gemini-helium" },
                "time": { "created": 1_200 },
                "content": [{
                    "type": "tool",
                    "id": "sub1",
                    "name": "subagent",
                    "state": {
                        "status": "running",
                        "input": { "agent": "builder", "description": "Patch renderer" },
                        "structured": { "sessionID": "ses_worker_42" },
                        "time": { "start": 1_500 }
                    }
                }]
            }),
        ];
        app.sheets.classic = true;
        app.sheets.view = View::Board;
        app.sheets.focus = Some(Key::Child("u1".into(), "ses_worker_42".into()));
        app.sheets.pinned = true;

        for (online, fresh, expected) in [
            (false, false, "OFFLINE"),
            (true, false, "STALE"),
            (true, true, "RUNNING"),
        ] {
            app.online = online;
            app.fresh = fresh;
            let (lines, spots) = region(&app, 72, 24, 0);
            let text = lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let banner = &lines[1].text;
            assert!(
                banner.contains("← builder"),
                "banner missing return cue and actor:\n{banner}"
            );
            assert!(
                banner.contains(expected),
                "banner missing actor state:\n{banner}"
            );
            assert!(
                spots
                    .iter()
                    .any(|spot| spot.row == 1
                        && spot.intent == Intent::Sheet(Key::Prompt("u1".into()))),
                "banner must keep parent prompt return hotspot"
            );
            assert!(
                text.contains("▸ "),
                "focused child sheet missing monochrome focus marker:\n{text}"
            );
            assert!(
                text.contains("agent builder"),
                "child sheet missing actor role:\n{text}"
            );
            assert!(
                text.contains("ses_worker_42"),
                "child sheet missing unique actor session id:\n{text}"
            );
        }
    }
}
