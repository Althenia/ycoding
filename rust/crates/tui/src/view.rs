use crate::{
    chrome,
    launch::VERSION,
    session::{App, Modal},
    terminal::{self, Frame, Hit, Ink, Line},
    transcript::Anchor,
    wire::field,
};
use crossterm::style::Color;
use serde_json::Value;

const WINDOW: usize = 400;

struct TranscriptLine {
    anchor: Anchor,
    line: Line,
}

fn dimensions((width, height): (usize, usize)) -> (usize, usize, usize) {
    let inset = if width >= 12 { 3 } else { 0 };
    (width.saturating_sub(inset * 2).max(1), height, inset)
}

fn transcript(app: &App, width: usize) -> (usize, usize, Vec<TranscriptLine>) {
    let mut messages = app.transcript.messages.iter().collect::<Vec<_>>();
    for entry in &app.recall.entries {
        let created = entry["time"]["created"].as_u64().unwrap_or_default();
        let at = messages
            .iter()
            .position(|message| {
                message["time"]["created"]
                    .as_u64()
                    .is_some_and(|time| time > created)
            })
            .unwrap_or(messages.len());
        messages.insert(at, entry);
    }
    let anchor = app.transcript.anchor.as_ref().and_then(|anchor| {
        messages
            .iter()
            .position(|message| field(message, "id") == Some(&anchor.id))
    });
    let first = anchor.map_or(messages.len().saturating_sub(WINDOW), |index| {
        index.saturating_sub(WINDOW / 2)
    });
    let last = (first + WINDOW).min(messages.len());
    let root = app.transcript.info["parentID"].is_null();
    let closing = (!app.transcript.running)
        .then(|| {
            messages
                .iter()
                .rev()
                .find(|message| message["type"] == "assistant")
                .and_then(|message| field(message, "id"))
        })
        .flatten();
    let now = app.transcript.clock.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64)
    });
    let mut result = Vec::new();
    let history = if app.paging {
        Some("Loading older history…")
    } else if first > 0 {
        Some("Earlier loaded history available")
    } else if app.transcript.before.is_some() {
        Some("Load older history")
    } else if app.transcript.checkpoint || !app.transcript.loaded_older() {
        None
    } else {
        Some("Beginning of history")
    };
    if let Some(label) = history {
        result.push(TranscriptLine {
            anchor: Anchor {
                id: "history-status".into(),
                line: 0,
            },
            line: crate::message::history(label, width + 2),
        });
    }
    for &message in &messages[first..last] {
        let Some(id) = field(message, "id") else {
            continue;
        };
        let mut lines = message_lines(app, message, root, closing == Some(id), now, width);
        let groups = app
            .changes
            .iter()
            .filter(|g| field(g, "placementMessageID") == Some(id))
            .collect::<Vec<_>>();
        if !groups.is_empty() {
            let hit = Hit::Change {
                message: id.into(),
                path: None,
            };
            let expanded = app.expanded_changes.contains(&hit);
            let breakdown = ["created", "modified", "deleted"]
                .into_iter()
                .filter_map(|status| {
                    let n = groups.iter().filter(|g| g["status"] == status).count();
                    (n > 0).then(|| format!("{n} {status}"))
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let label = format!(
                "   {}  Captured changes {} {}",
                if expanded { "-" } else { "+" },
                groups.len(),
                if groups.len() == 1 { "file" } else { "files" }
            );
            lines.push(Line::new(spaced(&label, &breakdown, width), Ink::Subdued).action(hit));
            if expanded {
                for group in groups {
                    let Some(path) = field(group, "path") else {
                        continue;
                    };
                    let hit = Hit::Change {
                        message: id.into(),
                        path: Some(path.into()),
                    };
                    let expanded = app.expanded_changes.contains(&hit);
                    let counts = [("additions", "+"), ("deletions", "−")]
                        .into_iter()
                        .filter_map(|(k, sign)| {
                            group[k]
                                .as_u64()
                                .filter(|n| *n > 0)
                                .map(|n| format!("{sign}{n}"))
                        })
                        .collect::<Vec<_>>()
                        .join("   ");
                    let label = format!("     {}  {path}", if expanded { "-" } else { "+" });
                    lines.push(Line::new(spaced(&label, &counts, width), Ink::Normal).action(hit));
                    if expanded {
                        for file in group["files"].as_array().into_iter().flatten() {
                            for row in terminal::wrap(
                                field(file, "diff").unwrap_or("Diff unavailable"),
                                width.saturating_sub(6),
                            ) {
                                let ink = if row.starts_with('+') {
                                    Ink::Mint
                                } else if row.starts_with('-') {
                                    Ink::Error
                                } else {
                                    Ink::Subdued
                                };
                                lines.push(Line::new(format!("      {row}"), ink));
                            }
                        }
                    }
                }
            }
        }
        result.extend(
            lines
                .into_iter()
                .enumerate()
                .map(|(offset, line)| TranscriptLine {
                    anchor: Anchor {
                        id: id.into(),
                        line: offset,
                    },
                    line,
                }),
        );
    }
    if last == messages.len() {
        for pending in &app.transcript.pending {
            let Some(id) = field(pending, "id") else {
                continue;
            };
            if pending["type"] != "user"
                || app.transcript.find(id).is_some()
                || app.receipt.as_ref().is_some_and(|receipt| receipt.id == id)
            {
                continue;
            }
            let text = field(&pending["data"], "text").unwrap_or_default();
            let receipt = crate::message::receipt(app, pending);
            result.extend(
                crate::message::user(text, &receipt, root, width + 2)
                    .into_iter()
                    .enumerate()
                    .map(|(offset, line)| TranscriptLine {
                        anchor: Anchor {
                            id: id.into(),
                            line: offset,
                        },
                        line,
                    }),
            );
        }
        if let Some(receipt) = &app.receipt
            && app.transcript.find(&receipt.id).is_none()
        {
            let message = serde_json::json!({"id": receipt.id, "type": "user", "time": {}});
            let label = crate::message::receipt(app, &message);
            result.extend(
                crate::message::user(receipt.text(), &label, root, width + 2)
                    .into_iter()
                    .enumerate()
                    .map(|(offset, line)| TranscriptLine {
                        anchor: Anchor {
                            id: receipt.id.clone(),
                            line: offset,
                        },
                        line,
                    }),
            );
        }
    }
    if app
        .changes_status
        .starts_with("Captured changes unavailable")
        && last == messages.len()
    {
        for (line, text) in [app.changes_status.as_str(), "Retry captured changes"]
            .into_iter()
            .enumerate()
        {
            result.push(TranscriptLine {
                anchor: Anchor {
                    id: "capture-status".into(),
                    line,
                },
                line: Line::new(text, Ink::Warning).action(Hit::RetryChanges),
            });
        }
    }
    (first, last, result)
}

fn message_lines(
    app: &App,
    message: &Value,
    root: bool,
    closing: bool,
    now: u64,
    width: usize,
) -> Vec<Line> {
    let width = width + 2;
    match field(message, "type") {
        Some("recall") => {
            let hit = Hit::Toggle {
                message: field(message, "id").unwrap_or_default().into(),
                part: "recall".into(),
                target: "recall".into(),
            };
            let withheld = Hit::Toggle {
                message: field(message, "id").unwrap_or_default().into(),
                part: "recall-withheld".into(),
                target: "recall".into(),
            };
            crate::recall::lines(
                message,
                app.expanded_changes.contains(&hit),
                app.expanded_changes.contains(&withheld),
            )
        }
        Some("user") => crate::message::user(
            message["text"].as_str().unwrap_or_default(),
            &crate::message::receipt(app, message),
            root,
            width,
        ),
        Some("assistant") => crate::message::assistant(
            &crate::message::Assistant {
                app,
                root,
                closing,
                now,
                still: app.transcript.still || !app.settings.animations(),
            },
            message,
            width,
        ),
        _ => crate::message::other(
            &crate::message::Assistant {
                app,
                root,
                closing,
                now,
                still: app.transcript.still || !app.settings.animations(),
            },
            message,
            width,
        ),
    }
}

fn transcript_start(app: &App, lines: &[TranscriptLine], height: usize) -> usize {
    let tail = lines.len().saturating_sub(height);
    let anchor = app.transcript.anchor.as_ref();
    let aligned = anchor.is_some_and(|anchor| app.navigation.aligned.as_ref() == Some(&anchor.id));
    anchor
        .and_then(|anchor| {
            lines
                .iter()
                .position(|line| line.anchor == *anchor)
                .or_else(|| lines.iter().rposition(|line| line.anchor.id == anchor.id))
        })
        .map_or(tail, |position| {
            if aligned {
                position
            } else {
                position.min(tail)
            }
        })
}

fn transcript_width(app: &App, width: usize) -> usize {
    if app.settings.scrollbar() && app.id.is_some() {
        return width.saturating_sub(3).max(1);
    }
    width
}

fn scrollbar(lines: &mut [Line], width: usize, column: usize, total: usize, start: usize) {
    let height = lines.len();
    if height == 0 {
        return;
    }
    let track = height * 2;
    let range = total.saturating_sub(height);
    let size = if range == 0 {
        track
    } else {
        (track / (range + 1)).clamp(1, track)
    };
    let begin = if range == 0 {
        0
    } else {
        (start.min(range) as f64 / range as f64 * (track - size) as f64).round() as usize
    };
    let end = begin + size;
    let background = Color::Rgb {
        r: 37,
        g: 42,
        b: 51,
    };
    let thumb = Color::Rgb {
        r: 59,
        g: 66,
        b: 77,
    };
    for (row, line) in lines.iter_mut().enumerate() {
        let cell = (row * 2, row * 2 + 2);
        let covered = end.min(cell.1).saturating_sub(begin.max(cell.0));
        let glyph = match covered {
            0 => " ",
            1 if begin.max(cell.0) == cell.0 => "▀",
            1 => "▄",
            _ => "█",
        };
        paint(
            line,
            width,
            column,
            glyph,
            crate::dialog::style(thumb, background, false),
        );
    }
}

pub(crate) fn paint(
    line: &mut Line,
    width: usize,
    column: usize,
    glyph: &str,
    style: crossterm::style::ContentStyle,
) {
    let mut cells = terminal::cells(line, width);
    let Some(cell) = cells.get_mut(column) else {
        return;
    };
    *cell = (style, glyph.into());
    let mut spans: Vec<(crossterm::style::ContentStyle, String)> = Vec::new();
    for (style, text) in cells.into_iter().filter(|(_, text)| !text.is_empty()) {
        match spans.last_mut() {
            Some((last, value)) if *last == style => value.push_str(&text),
            _ => spans.push((style, text)),
        }
    }
    line.text = spans.iter().map(|(_, text)| text.as_str()).collect();
    line.spans = spans;
}

fn normal_body_height(app: &App, width: usize, height: usize) -> usize {
    if height >= 14 {
        let rows = app.draft.view(width, 6).0.len().max(1);
        let bottom_pad = (height / 16).clamp(1, 4) - 1;
        let picker = crate::composer::panel(app, width + 6, height, 0).len()
            + crate::find::rows(app, width + 6);
        return height.saturating_sub(10 + bottom_pad + rows + picker);
    }
    if height < 4 {
        return 0;
    }
    let max = ((height - 3) / 3).clamp(1, 5);
    let composer = app.draft.view(width.saturating_sub(2), max).0.len().max(1);
    height.saturating_sub(3 + composer)
}

fn spaced(left: &str, right: &str, width: usize) -> String {
    let right = terminal::trim_cells(right, width);
    let left = terminal::trim_cells(left, width.saturating_sub(terminal::cell_width(&right) + 1));
    let gap = width.saturating_sub(terminal::cell_width(&left) + terminal::cell_width(&right));
    format!("{left}{}{right}", " ".repeat(gap))
}

fn shell_frame(
    shell: &crate::shell::Shell,
    text: &str,
    notice: &str,
    back: usize,
    size: (usize, usize),
    now: u64,
) -> Frame {
    let (width, height, inset) = dimensions(size);
    let pad = " ".repeat(inset);
    let elapsed = crate::shell::elapsed(&shell.info, now);
    let pid = shell.info["pid"].as_u64().map(|pid| format!("pid {pid}"));
    let title = format!(
        "y. ycoding · {}{}",
        shell.label,
        pid.as_ref()
            .map_or(String::new(), |pid| format!(" · {pid}"))
    );
    let mut lines = vec![
        Line::new("", Ink::Normal),
        Line::new(
            spaced(&title, &format!("{} {elapsed}", shell.status()), width),
            Ink::Mint,
        ),
        Line::new("", Ink::Normal),
        Line::new(shell.command(), Ink::Primary),
    ];
    let metadata_height = if height >= 24 { 11 } else { 0 };
    let footer = height.saturating_sub(3);
    let metadata = footer.saturating_sub(metadata_height);
    lines.resize_with(7.min(metadata), || Line::new("", Ink::Normal));
    if !notice.is_empty() {
        lines.push(Line::new(notice, Ink::Warning));
    }
    let rows = terminal::wrap(
        if text.is_empty() {
            "No captured output"
        } else {
            text
        },
        width,
    );
    let room = metadata.saturating_sub(lines.len());
    let start = rows.len().saturating_sub(room).saturating_sub(back);
    lines.extend(
        rows.into_iter()
            .skip(start)
            .take(room)
            .map(|row| Line::new(row, Ink::Normal)),
    );
    lines.resize_with(metadata, || Line::new("", Ink::Normal));
    if metadata_height > 0 {
        lines.resize_with(metadata + 3, || Line::new("", Ink::Composer));
        let cols = if width >= 150 {
            [48, 47, 47]
        } else {
            [width / 4, width / 4, width / 4]
        };
        let cells = |parts: [&str; 4]| {
            let mut row = String::new();
            for (index, part) in parts.into_iter().enumerate() {
                let len = cols
                    .get(index)
                    .copied()
                    .unwrap_or(width.saturating_sub(cols.iter().sum()));
                let cell = terminal::trim_cells(part, len.saturating_sub(1));
                row.push_str(&cell);
                if index < 3 {
                    row.push_str(&" ".repeat(len.saturating_sub(terminal::cell_width(&cell))));
                }
            }
            row
        };
        lines.push(Line::new(
            cells(["Owner", "Status", "Started", "Capture"]),
            Ink::Composer,
        ));
        lines.push(Line::new("", Ink::Composer));
        lines.push(Line::new(
            cells([
                &shell.label,
                shell.status(),
                &format!("{elapsed} ago"),
                field(&shell.info, "file").unwrap_or_default(),
            ]),
            Ink::Composer,
        ));
        lines.resize_with(footer, || Line::new("", Ink::Composer));
    }
    lines.push(Line::new("", Ink::Normal));
    let left = [Some(shell.id.as_str()), pid.as_deref(), Some(&shell.label)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("  ");
    lines.push(Line::new(
        spaced(
            &left,
            if shell.status() == "running" {
                "⌃x k kill · Esc back"
            } else {
                "Esc back"
            },
            width,
        ),
        Ink::Subdued,
    ));
    lines.push(Line::new("", Ink::Normal));
    lines.truncate(height);
    for line in &mut lines {
        line.text = format!(
            "{pad}{}",
            terminal::trim_cells(&terminal::safe(&line.text), width)
        );
    }
    Frame {
        width: size.0,
        lines,
        cursor: None,
    }
}

pub(crate) fn shell_history(text: &str, size: (usize, usize)) -> usize {
    let (width, height, _) = dimensions(size);
    terminal::wrap(text, width)
        .len()
        .saturating_sub(height.saturating_sub(if height >= 24 { 21 } else { 10 }))
}

pub(crate) fn chat_rows(app: &App, size: (usize, usize)) -> usize {
    let (width, height, _) = dimensions(size);
    normal_body_height(app, width, height)
}

pub(crate) fn message_starts(app: &App, size: (usize, usize)) -> (Vec<(String, usize)>, usize) {
    let (width, height, _) = dimensions(size);
    let rows = normal_body_height(app, width, height).max(1);
    let (_, _, lines) = transcript(app, transcript_width(app, width));
    let start = transcript_start(app, &lines, rows);
    let mut starts: Vec<(String, usize)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !starts.iter().any(|(id, _)| *id == line.anchor.id) {
            starts.push((line.anchor.id.clone(), index));
        }
    }
    (starts, start)
}

pub(crate) fn scroll(app: &mut App, size: (usize, usize), back: bool, step: Option<usize>) -> bool {
    let (width, height, _) = dimensions(size);
    let rows = normal_body_height(app, width, height).max(1);
    let (first, last, lines) = transcript(app, transcript_width(app, width));
    let current = transcript_start(app, &lines, rows);
    crate::navigate::scrolled(app);
    let step = step.unwrap_or_else(|| rows.saturating_sub(1).max(1));
    let next = if back {
        current.saturating_sub(step)
    } else {
        current
            .saturating_add(step)
            .min(lines.len().saturating_sub(rows))
    };
    if !back && next >= lines.len().saturating_sub(rows) && last == app.transcript.messages.len() {
        app.transcript.anchor = None;
    } else {
        app.transcript.anchor = lines.get(next).map(|line| line.anchor.clone());
    }
    back && first == 0 && next <= 2
}

fn landing(lines: &mut Vec<Line>, width: usize, height: usize) {
    let mark = [
        "██        ██",
        "██        ██",
        "██▄▄▄   ▄▄██",
        "██▀▀▀   ▀▀██",
        "██        ██",
        "     ██     ",
    ];
    let mut hero = Vec::new();
    if height >= 12 && width >= 12 {
        hero.extend(mark.map(|row| Line::new(row, Ink::Mint)));
        hero.extend([Line::new("", Ink::Normal), Line::new("", Ink::Normal)]);
    }
    hero.push(Line::new("What should we build?", Ink::Normal));
    if height >= hero.len() + 3 {
        hero.extend([Line::new("", Ink::Normal), Line::new("", Ink::Normal)]);
        hero.extend(
            terminal::wrap(
                "Describe a goal, paste an error, or press ^p for commands.",
                width,
            )
            .into_iter()
            .map(|line| Line::new(line, Ink::Subdued)),
        );
    }
    let above = (height.saturating_sub(hero.len()) * 262 + 270) / 541;
    let hero_width = hero
        .iter()
        .map(|line| terminal::cell_width(&line.text))
        .max()
        .unwrap_or(0)
        .min(width);
    let hero_left = width.saturating_sub(hero_width).div_ceil(2);
    lines.resize_with(lines.len() + above, || Line::new("", Ink::Normal));
    for mut line in hero.into_iter().take(height) {
        let pad = hero_left + hero_width.saturating_sub(terminal::cell_width(&line.text)) / 2;
        line.text = format!("{}{text}", " ".repeat(pad), text = line.text);
        lines.push(line);
    }
}

pub(crate) fn landing_frame(
    app: &App,
    (width, height): (usize, usize),
    entries: &[crate::slash::Entry],
) -> Frame {
    let inset = if width >= 8 { 3 } else { 0 };
    let text_width = width.saturating_sub(inset * 2).max(1);
    let home = std::env::var("HOME").ok();
    let model = crate::target::model(app);
    let identity = chrome::Identity {
        version: VERSION,
        path: Some(app.location.directory.as_str()),
        home: home.as_deref(),
        branch: app.branch.as_deref(),
        agent: crate::target::agent(app).and_then(|agent| {
            let id = field(agent, "id")?;
            Some((
                field(agent, "name").map_or_else(|| chrome::titlecase(id), str::to_owned),
                chrome::agent_color(&app.agents, id),
            ))
        }),
        profile: model.as_ref().and_then(|model| field(model, "profile")),
        model: model
            .as_ref()
            .and_then(|model| chrome::model_label(model, &app.models, &[])),
        variant: model.as_ref().and_then(|model| field(model, "variant")),
        pending: Vec::new(),
        leader: app
            .leader
            .is_some_and(|when| when.elapsed() <= std::time::Duration::from_secs(2)),
    };
    let status = if app.danger && app.online {
        chrome::Status {
            label: terminal::safe(&app.notice),
            color: chrome::ERROR,
            spinner: None,
        }
    } else {
        session_status(app, width, 0)
    };
    let mut lines = chrome::header(&identity, &status, width);
    let bottom_pad = (height / 16).clamp(1, 4) - 1;
    let (draft, caret) = app.draft.view(
        text_width,
        height.saturating_sub(9 + bottom_pad).clamp(1, 5),
    );
    let rule = height.saturating_sub(5 + bottom_pad + draft.len());
    let room = rule.saturating_sub(lines.len());
    if app.slash.is_none() && matches!(app.modal, Modal::None) && !crate::actions::engaged(app) {
        landing(&mut lines, width, room);
    }
    lines.resize_with(rule, || Line::new("", Ink::Normal));
    lines.push(Line::new("─".repeat(width), Ink::Mint));
    lines.push(Line::new("", Ink::Normal));
    let first = lines.len();
    for text in draft {
        let (value, ink) = if app.draft.text.is_empty() {
            ("Message YCoding…", Ink::Subdued)
        } else {
            (text.as_str(), Ink::Normal)
        };
        lines.push(Line::new(format!("{}{value}", " ".repeat(inset)), ink));
    }
    lines.resize_with(height - 3, || Line::new("", Ink::Normal));
    for line in &mut lines {
        line.text = terminal::trim_cells(&line.text, width);
    }
    lines.extend(chrome::landing_footer(
        &app.home_autonomy,
        &[("⌃x shift+u", "usage"), ("⌃p", "commands")],
        width,
    ));
    if let Some(selected) = app.slash {
        overlay_slash(&mut lines, app, width, width, rule + 2, entries, selected);
    }
    Frame {
        width,
        lines,
        cursor: Some((
            (inset + caret.0).min(width - 1) as u16,
            (first + caret.1).min(height - 1) as u16,
        )),
    }
}

pub(crate) fn frame(app: &App, size: (usize, usize)) -> Frame {
    let palette = matches!(
        app.modal,
        Modal::Commands(_)
            | Modal::Agents(_)
            | Modal::Mcp(_)
            | Modal::Service(_)
            | Modal::Chrome(_)
            | Modal::Sessions(_)
            | Modal::ConfirmYolo(..)
    );
    let mut frame = frame_for(app, if palette { &Modal::None } else { &app.modal }, size);
    crate::history::overlay(app, &mut frame, size);
    crate::actions::overlay(app, &mut frame, size);
    crate::drafting::overlay(app, &mut frame, size);
    crate::navigate::overlay(app, &mut frame, size);
    crate::skills::overlay(app, &mut frame, size);
    match &app.modal {
        Modal::Commands(select) => {
            crate::dialog::overlay(&mut frame, commands_panel(app, select, size))
        }
        Modal::Agents(select) => {
            crate::dialog::overlay(&mut frame, agents_panel(app, select, size))
        }
        Modal::Mcp(state) => {
            crate::dialog::overlay(&mut frame, crate::mcp::panel(&app.mcp, state, size))
        }
        Modal::Service(dialog) => {
            crate::dialog::overlay(&mut frame, crate::services::panel(app, dialog, size))
        }
        Modal::Chrome(scroll) => {
            crate::dialog::overlay(&mut frame, crate::dialog::chrome_panel(*scroll, size))
        }
        Modal::Sessions(select) => {
            crate::dialog::overlay(&mut frame, crate::switcher::panel(app, select, size))
        }
        Modal::ConfirmYolo(_, _, confirm) => confirm.overlay(&mut frame, size),
        _ => {}
    }
    if crate::system::mode(app) == "light" {
        crate::theme::apply_light(&mut frame, crate::history::theme(app));
    } else {
        crate::theme::apply(&mut frame, crate::history::theme(app));
    }
    if let Some(selection) = &app.text_selection {
        selection.highlight(&mut frame);
    }
    frame
}

pub(crate) fn commands_panel(
    app: &App,
    select: &crate::dialog::Select,
    size: (usize, usize),
) -> crate::dialog::Panel {
    let (options, promoted, _) = crate::palette::options(app, size.0);
    let view = crate::dialog::View::new(&options, &select.filter.text, &promoted);
    crate::dialog::select_panel(
        "Commands",
        select,
        &options,
        &view,
        size,
        crate::dialog::Layout::Palette,
    )
}

pub(crate) fn agents_panel(
    app: &App,
    select: &crate::dialog::Select,
    size: (usize, usize),
) -> crate::dialog::Panel {
    let options = app.agent_options();
    let view = crate::dialog::View::new(&options, &select.filter.text, &[]);
    crate::dialog::select_panel(
        "Select agent",
        select,
        &options,
        &view,
        size,
        crate::dialog::Layout::Dialog,
    )
}

fn frame_for(app: &App, modal: &Modal, size: (usize, usize)) -> Frame {
    let now = crate::session::epoch_millis();
    match modal {
        Modal::Board(board) => return board.render(size),
        Modal::Projects(state) => {
            let home = std::env::var("HOME").unwrap_or_default();
            return state.render(size, now, &home, (now / 80) as usize);
        }
        Modal::Workspaces(state) => {
            let home = std::env::var("HOME").ok();
            return state.render(size, now, &app.location.directory, home.as_deref());
        }
        _ => {}
    }
    let (width, height, inset) = dimensions(size);
    let mut lines = Vec::new();
    let mut cursor = None;
    if height == 0 || size.0 == 0 {
        return Frame {
            width: size.0,
            lines,
            cursor,
        };
    }
    let title = field(&app.transcript.info, "title").unwrap_or(if app.id.is_some() {
        "Session"
    } else {
        "New Session"
    });
    let state = if !app.online {
        "Disconnected"
    } else if !app.fresh {
        "Synchronizing"
    } else if !app.decisions.is_empty() {
        "Waiting for action"
    } else if app.transcript.running {
        "Running"
    } else {
        "Ready"
    };
    if app.id.is_none() && matches!(modal, Modal::None) && height >= 10 && app.receipt.is_none() {
        let entries = if app.slash.is_some() {
            crate::slash::catalog(app)
        } else {
            Vec::new()
        };
        return landing_frame(app, (size.0, height), &entries);
    }
    if matches!(modal, Modal::None) && height >= 14 {
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| (elapsed.as_millis() / 160) as usize);
        let home = std::env::var("HOME").ok();
        return session_frame(
            app,
            size,
            VERSION,
            home.as_deref(),
            &[("⌃x ⇧u", "usage"), ("⌃p", "commands")],
            tick,
        );
    }
    let selected = app
        .preferred_models
        .get(&app.id)
        .unwrap_or(&app.transcript.info["model"]);
    let model = field(selected, "id");
    let profile = field(selected, "profile");
    let mut header = format!("YCoding {VERSION} · {state}");
    if let Some(model) = model {
        header.push_str(&format!(" · {model}"));
    }
    if let Some(profile) = profile {
        header.push_str(&format!(" · {profile}"));
    }
    lines.push(Line::new(header, Ink::Chrome));
    if height >= 2 {
        let status = if app.leader.is_some() {
            "Ctrl+X then: l Sessions · n New · q Pending · r Reviews · d Steer · ? Help".into()
        } else if app.paging {
            "Loading older messages".into()
        } else {
            format!("{title} · {}", app.notice)
        };
        lines.push(Line::new(
            status,
            if app.danger {
                Ink::Warning
            } else {
                Ink::Subdued
            },
        ));
    }
    let body = height.saturating_sub(lines.len() + 1);
    match modal {
        Modal::Usage(usage) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |elapsed| elapsed.as_millis() as f64);
            return usage.frame(size, now);
        }
        Modal::Context(scroll) => {
            let diagnostics = app.diagnostics.as_ref().unwrap_or(&Value::Null);
            let info = &app.transcript.info;
            let model = if diagnostics["model"].is_object() {
                &diagnostics["model"]
            } else {
                &info["model"]
            };
            let number = |value: &Value| -> String {
                let Some(value) = value.as_u64() else {
                    return "—".into();
                };
                let digits = value.to_string();
                let mut text = String::new();
                for (index, ch) in digits.chars().enumerate() {
                    if index > 0 && (digits.len() - index) % 3 == 0 {
                        text.push(',');
                    }
                    text.push(ch);
                }
                text
            };
            let text = |value: &Value| value.as_str().map_or("—".to_owned(), terminal::safe);
            let mut rows = vec![
                format!("Session                 {}", text(&info["title"])),
                format!(
                    "{}Messages                {}",
                    if app.transcript.before.is_some() {
                        "Loaded "
                    } else {
                        ""
                    },
                    app.transcript.messages.len()
                ),
                format!("Provider                {}", text(&model["providerID"])),
                format!(
                    "Model                   {}{}{}",
                    text(&model["id"]),
                    model["profile"]
                        .as_str()
                        .map_or(String::new(), |value| format!(
                            " ({})",
                            terminal::safe(value)
                        )),
                    model["variant"]
                        .as_str()
                        .map_or(String::new(), |value| format!("#{}", terminal::safe(value)))
                ),
                format!(
                    "Context limit           {}",
                    number(&diagnostics["context"]["limit"])
                ),
                format!(
                    "Total tokens            {}",
                    number(&diagnostics["context"]["total"])
                ),
                format!(
                    "Usage                   {}",
                    diagnostics["context"]["percent"]
                        .as_f64()
                        .map_or("—".into(), |n| format!("{n}%"))
                ),
            ];
            let tokens = if diagnostics["tokens"].is_object() {
                &diagnostics["tokens"]
            } else {
                &info["tokens"]
            };
            for (label, key, fallback) in [
                ("Input", "uncachedInput", "input"),
                ("Output", "output", "output"),
                ("Reasoning", "reasoning", "reasoning"),
                ("Cache read", "cacheRead", ""),
                ("Cache write", "cacheWrite", ""),
            ] {
                let value = if fallback.is_empty() && !diagnostics["tokens"].is_object() {
                    &tokens["cache"][if key == "cacheRead" { "read" } else { "write" }]
                } else if diagnostics["tokens"].is_object() {
                    &tokens[key]
                } else {
                    &tokens[fallback]
                };
                rows.push(format!("{label:23} {}", number(value)));
            }
            for kind in ["user", "assistant"] {
                let count = app
                    .transcript
                    .messages
                    .iter()
                    .filter(|message| message["type"] == kind)
                    .count();
                rows.push(format!(
                    "{}{kind} messages       {count}",
                    if app.transcript.before.is_some() {
                        "Loaded "
                    } else {
                        ""
                    }
                ));
            }
            let cost = app
                .usage
                .as_ref()
                .and_then(|value| value["cost"].as_f64())
                .or_else(|| info["cost"].as_f64());
            rows.push(format!(
                "Total cost              {}",
                cost.map_or("—".into(), |n| format!("${n:.2}"))
            ));
            for (label, key) in [
                ("Created (Unix ms)", "created"),
                ("Last activity (Unix ms)", "active"),
            ] {
                rows.push(format!("{label:23} {}", number(&info["time"][key])));
            }
            rows.push(String::new());
            rows.push("Context breakdown".into());
            let breakdown = &diagnostics["contextBreakdown"];
            if breakdown.is_object() {
                let categories = [
                    ("System", "system"),
                    ("Tools", "tools"),
                    ("User", "user"),
                    ("Assistant", "assistant"),
                    ("Reasoning", "reasoning"),
                    ("Tool calls", "toolCalls"),
                    ("Other", "other"),
                ];
                let total = categories
                    .iter()
                    .filter_map(|(_, key)| breakdown[*key].as_u64())
                    .fold(0_u64, u64::saturating_add);
                for (label, key) in categories {
                    let value = breakdown[key].as_u64();
                    let percent = value.map_or("—".into(), |value| {
                        format!(
                            "{:.1}%",
                            if total == 0 {
                                0.0
                            } else {
                                value as f64 * 100.0 / total as f64
                            }
                        )
                    });
                    rows.push(format!("{label:23} {}  {percent}", number(&breakdown[key])));
                }
                rows.push(format!(
                    "{:23} {}  {}",
                    "Total",
                    number(&Value::from(total)),
                    if total == 0 { "0.0%" } else { "100.0%" }
                ));
            } else {
                rows.push("The breakdown appears after this Session's next model step.".into());
            }
            let room = height.saturating_sub(3);
            let start = (*scroll).min(rows.len().saturating_sub(room));
            let mut lines = vec![
                Line::new("Context breakdown", Ink::Chrome),
                Line::new("", Ink::Normal),
            ];
            lines.extend(
                rows.into_iter()
                    .skip(start)
                    .take(room)
                    .map(|line| Line::new(terminal::trim_cells(&line, width), Ink::Normal)),
            );
            if height >= 3 {
                lines.resize_with(height - 1, || Line::new("", Ink::Normal));
                lines.push(Line::new("↑↓ scroll · Esc back", Ink::Subdued));
            }
            lines.truncate(height);
            return Frame {
                width,
                lines,
                cursor: None,
            };
        }
        Modal::None => {
            let composer_rows = ((height.saturating_sub(3)) / 3).clamp(1, 5).min(body);
            let (draft, caret) = app.draft.view(width.saturating_sub(2), composer_rows);
            let editor = app
                .editor_selection
                .as_ref()
                .filter(|_| app.settings.editor_context());
            let chat = body.saturating_sub(draft.len() + usize::from(editor.is_some()));
            let (_, _, all) = transcript(app, width);
            let start = transcript_start(app, &all, chat);
            if all.is_empty() && app.id.is_none() {
                landing(&mut lines, width, chat);
            } else if all.is_empty() && chat > 0 {
                let text = if app.fresh {
                    "No messages in this Session."
                } else {
                    "Loading Session"
                };
                lines.push(Line::new(text, Ink::Subdued));
            }
            lines.extend(
                all.into_iter()
                    .skip(start)
                    .take(chat)
                    .map(|entry| entry.line),
            );
            while lines.len()
                < height.saturating_sub(draft.len() + 1 + usize::from(editor.is_some()))
            {
                lines.push(Line::new("", Ink::Normal));
            }
            if let Some(editor) = editor {
                lines.push(Line::new(
                    format!(
                        "  Editor: {} · {}",
                        editor["filePath"].as_str().unwrap_or_default(),
                        if app.editor_sent { "sent" } else { "pending" }
                    ),
                    Ink::Subdued,
                ));
            }
            if composer_rows > 0 {
                let first = lines.len();
                for (index, text) in draft.into_iter().enumerate() {
                    lines.push(Line::new(
                        if index == 0 && app.id.is_none() && app.draft.text.is_empty() {
                            "> Message YCoding…".into()
                        } else {
                            format!("{}{text}", if index == 0 { "> " } else { "  " })
                        },
                        Ink::Composer,
                    ));
                }
                cursor = Some((
                    (inset + 2 + caret.0).min(size.0 - 1) as u16,
                    (first + caret.1).min(height - 1) as u16,
                ));
            }
        }
        Modal::Approval(selected) => {
            let rows = ["permissions", "guardrails", "answers"].map(|cat| {
                let state = app.approval();
                let mode = field(&state["effective"], cat)
                    .or_else(|| field(state, cat))
                    .unwrap_or("unknown");
                format!("{cat}   {mode}")
            });
            picker(
                &mut lines,
                "Autonomous",
                &rows,
                *selected,
                body,
                "Loading autonomy",
            );
        }
        Modal::Models {
            stage,
            filter,
            selected,
        } => {
            let rows = crate::model::options(
                &app.models,
                stage,
                &filter.text,
                app.actions.models.as_ref(),
                &app.providers,
            )
            .into_iter()
            .map(|(label, _)| label)
            .collect::<Vec<_>>();
            let title = match stage {
                crate::model::Stage::List => "Select model",
                crate::model::Stage::Profile(_) => "Select profile",
                crate::model::Stage::Variant(..) => "Select variant",
            };
            picker(
                &mut lines,
                &format!("{title}  {}", filter.text),
                &rows,
                *selected,
                body,
                "No matching models",
            );
        }
        Modal::Attachments(selected) => {
            let rows = crate::attachment::list(&app.transcript.messages)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>();
            picker(
                &mut lines,
                "Export attachment",
                &rows,
                *selected,
                body,
                "No Session attachments",
            );
        }
        Modal::AttachmentLoading(_) => lines.push(Line::new("Reading attachment…", Ink::Normal)),
        Modal::Terminals(selected) => {
            let rows = app
                .terminals
                .iter()
                .map(|t| {
                    format!(
                        "{} · {}",
                        field(t, "title").unwrap_or_default(),
                        field(t, "status").unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>();
            picker(
                &mut lines,
                "Terminals",
                &rows,
                *selected,
                body,
                "No Session terminals",
            );
        }
        Modal::Shells(selected) => {
            let rows = app
                .shells
                .iter()
                .map(|s| format!("{} · {} · {}", s.owner, s.command(), s.status()))
                .collect::<Vec<_>>();
            picker(
                &mut lines,
                "Shells",
                &rows,
                *selected,
                body,
                if app.shell_notice.is_empty() {
                    "No shell commands"
                } else {
                    &app.shell_notice
                },
            );
        }
        Modal::ShellOutput {
            shell, text, back, ..
        } => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            return shell_frame(shell, text, &app.shell_notice, *back, size, now);
        }
        Modal::Changes { selected, detail } => {
            if let Some(group) =
                detail.and_then(|offset| app.changes.get(*selected).map(|group| (group, offset)))
            {
                let (group, offset) = group;
                let mut diff = Vec::new();
                for file in group["files"].as_array().into_iter().flatten() {
                    let text = field(file, "diff").unwrap_or("Diff unavailable");
                    diff.extend(terminal::wrap(text, width));
                }
                lines.push(Line::new(
                    field(group, "path").unwrap_or("Captured changes"),
                    Ink::Primary,
                ));
                let room = body.saturating_sub(1);
                let first = offset.min(diff.len().saturating_sub(room));
                lines.extend(
                    diff.into_iter()
                        .skip(first)
                        .take(room)
                        .map(|row| Line::new(row, Ink::Normal)),
                );
            } else {
                let rows = app
                    .changes
                    .iter()
                    .map(|group| {
                        format!(
                            "{}  +{} -{}",
                            field(group, "path").unwrap_or("?"),
                            group["additions"],
                            group["deletions"]
                        )
                    })
                    .collect::<Vec<_>>();
                let title = if app.changes_status.is_empty() {
                    "Captured changes"
                } else {
                    &app.changes_status
                };
                picker(
                    &mut lines,
                    title,
                    &rows,
                    *selected,
                    body,
                    "No captured changes",
                );
            }
        }
        Modal::Commands(_)
        | Modal::Agents(_)
        | Modal::Mcp(_)
        | Modal::Service(_)
        | Modal::Chrome(_)
        | Modal::Projects(_)
        | Modal::Board(_)
        | Modal::Workspaces(_)
        | Modal::Sessions(_)
        | Modal::ConfirmYolo(..) => {}
        Modal::Decisions(selected) => {
            let rows = app
                .decisions
                .iter()
                .map(|item| item.title.clone())
                .collect::<Vec<_>>();
            picker(
                &mut lines,
                "Pending decisions",
                &rows,
                *selected,
                body,
                if app.fresh {
                    "No pending requests"
                } else {
                    "Waiting for current request state"
                },
            );
        }
        Modal::Pending(_) => {
            let rows = app
                .transcript
                .pending
                .iter()
                .map(|item| {
                    let state = field(item, "delivery").unwrap_or("pending");
                    let text = field(&item["data"], "text").unwrap_or("Non-user input");
                    format!("{state} · {text}")
                })
                .collect::<Vec<_>>();
            let selected = app.pending_target.as_deref().and_then(|id| {
                app.transcript
                    .pending
                    .iter()
                    .position(|item| field(item, "id") == Some(id))
            });
            picker(
                &mut lines,
                "Pending inputs",
                &rows,
                selected.unwrap_or(usize::MAX),
                body,
                "No pending inputs",
            );
        }
        Modal::Decision => {
            if let Some(editor) = &app.decision_draft {
                let limit = if height < 8 {
                    body.min(4)
                } else {
                    body.min(height * 65 / 100)
                };
                if limit > 0 {
                    lines.push(Line::new(editor.request.title.clone(), Ink::Warning));
                }
                let editing = if editor.request.input_hint.is_some() && editor.structured.is_none()
                {
                    ((limit.saturating_sub(3)) / 2)
                        .max(1)
                        .min(limit.saturating_sub(2))
                } else {
                    0
                };
                let action_rows = usize::from(limit >= 2);
                let detail_height = limit.saturating_sub(1 + action_rows + editing);
                let detail = editor.structured.as_ref().map_or_else(
                    || editor.request.detail.clone(),
                    |structured| structured.lines(),
                );
                let details = detail
                    .iter()
                    .flat_map(|line| terminal::wrap(line, width))
                    .collect::<Vec<_>>();
                let detail_first = editor
                    .scroll
                    .min(details.len().saturating_sub(detail_height));
                lines.extend(
                    details
                        .into_iter()
                        .skip(detail_first)
                        .take(detail_height)
                        .map(|text| Line::new(text, Ink::Subdued)),
                );
                if editing > 0 {
                    let (draft, caret) = editor.answer.view(width.saturating_sub(2), editing);
                    let first = lines.len();
                    for text in draft {
                        lines.push(Line::new(format!("> {text}"), Ink::Composer));
                    }
                    cursor = Some((
                        (inset + 2 + caret.0).min(size.0 - 1) as u16,
                        (first + caret.1).min(height - 1) as u16,
                    ));
                }
                if action_rows > 0 {
                    let action = editor
                        .selected
                        .and_then(|index| editor.request.actions.get(index))
                        .copied();
                    let description = if let Some(action) = action {
                        format!("▸ {action}  ·  Ctrl+G confirm")
                    } else {
                        editor.request.input_hint.map_or_else(
                            || "Tab to choose an action".into(),
                            |text| format!("{text} · Tab choose action"),
                        )
                    };
                    lines.push(Line::new(
                        description,
                        if action.is_some() {
                            Ink::Selected
                        } else {
                            Ink::Subdued
                        },
                    ));
                }
            }
        }
        Modal::Help => {
            let keys = &app.keymap;
            let interrupt = keys.display("session_interrupt");
            let rows = [
                vec![
                    ("enter".to_owned(), "send/steer"),
                    ("⌃q".to_owned(), "queue"),
                    ("⌃j".to_owned(), "new line"),
                ],
                vec![
                    (
                        [
                            keys.display("messages_page_up"),
                            keys.display("messages_page_down"),
                        ]
                        .into_iter()
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join(" / "),
                        "scroll",
                    ),
                    ("⌃r".to_owned(), "refresh"),
                ],
                vec![
                    (keys.display("session_list"), "Sessions"),
                    (keys.display("session_new"), "new Session"),
                ],
                vec![
                    (keys.led("⌃x r"), "decision requests"),
                    (keys.display("session_queued_prompts"), "pending inputs"),
                ],
                vec![
                    (keys.display("prompt_steer"), "steer"),
                    (
                        if interrupt.is_empty() {
                            interrupt
                        } else {
                            format!("{interrupt} then ⌃g")
                        },
                        "interrupt",
                    ),
                ],
                vec![
                    (keys.display("model_list"), "switch model"),
                    (keys.display("variant_cycle"), "cycle variant"),
                    (keys.display("command_list"), "commands"),
                ],
                vec![
                    (
                        crate::keymap::footer(app, crate::palette::Command::Exit, ""),
                        "quit",
                    ),
                    ("/discard-send".to_owned(), "restore unresolved text"),
                ],
            ];
            let rows = rows.into_iter().map(|row| {
                row.into_iter()
                    .filter(|(binding, _)| !binding.is_empty())
                    .map(|(binding, label)| format!("{binding} {label}"))
                    .collect::<Vec<_>>()
                    .join("  ·  ")
            });
            for line in std::iter::once("Keyboard shortcuts".to_owned())
                .chain(rows)
                .take(body)
            {
                lines.push(Line::new(line, Ink::Subdued));
            }
        }
    }
    if height >= 3 {
        lines.resize_with(height - 1, || Line::new("", Ink::Normal));
        let footer = match modal {
            Modal::None if width < 60 => {
                if app.fresh {
                    "Enter send · ^Q queue · ^X ? help"
                } else {
                    "Draft retained · ^R refresh · ^C quit"
                }
            }
            Modal::None => {
                if app.fresh {
                    "Enter send · Ctrl+Q queue · Ctrl+X ? shortcuts · Ctrl+C quit"
                } else {
                    "Draft retained · Ctrl+R refresh · Ctrl+C quit"
                }
            }
            Modal::Approval(_) => "↑↓ select · ←→ cycle · 1 all Manual · 2 all YOLO · 3 all Auto",
            Modal::Models { .. } => "Type to filter · ↑↓ select · Enter choose · Esc close",
            Modal::Terminals(_) => "↑↓ select · Enter inspect · r refresh · Esc back",
            Modal::Attachments(_) => "↑↓ select · Enter export · Esc back",
            Modal::AttachmentLoading(_) => "Esc cancel",
            Modal::Shells(_) => "↑↓ select · Enter view output · r retry · Esc back",
            Modal::ShellOutput { shell, .. } if shell.status() == "running" => {
                "↑↓ scroll · Ctrl+X k kill · r retry · Esc back"
            }
            Modal::ShellOutput { .. } => "↑↓ scroll · PgUp/PgDn page · r retry · Esc back",
            Modal::Changes { .. } => "↑↓ navigate · Enter view diff · Ctrl+R retry · Esc back",
            Modal::Commands(_)
            | Modal::Agents(_)
            | Modal::Mcp(_)
            | Modal::Service(_)
            | Modal::Chrome(_)
            | Modal::Projects(_)
            | Modal::Board(_)
            | Modal::Workspaces(_)
            | Modal::Usage(_)
            | Modal::Sessions(_)
            | Modal::ConfirmYolo(..) => "",
            Modal::Decisions(_) => "↑↓ select · Enter inspect · Ctrl+R refresh · Esc close",
            Modal::Decision => "Tab action · Ctrl+G confirm · PgUp/PgDn details · Esc back",
            Modal::Pending(_) => "↑↓ select · s steer · d withdraw · Esc close",
            Modal::Help => "Esc close · Ctrl+C quit",
            Modal::Context(_) => "↑↓ scroll · Esc back",
        };
        let history = if app.transcript.checkpoint {
            Some("History checkpoint")
        } else if normal_history_start(app) {
            Some("Beginning of history")
        } else {
            None
        };
        let footer = if width >= 84 && matches!(modal, Modal::None) {
            history.map_or_else(|| footer.into(), |state| format!("{footer} · {state}"))
        } else {
            footer.into()
        };
        lines.push(Line::new(footer, Ink::Subdued));
    }
    lines.truncate(height);
    for line in &mut lines {
        let text = terminal::trim_cells(&terminal::safe(&line.text), width);
        line.text = format!("{}{text}", " ".repeat(inset));
    }
    Frame {
        width: size.0,
        lines,
        cursor,
    }
}

fn normal_history_start(app: &App) -> bool {
    app.transcript.anchor.is_some() && app.transcript.before.is_none() && app.fresh
}

pub(crate) fn picker_start(selected: usize, count: usize, body: usize) -> usize {
    if selected >= count {
        0
    } else {
        selected.saturating_sub(body.saturating_sub(2))
    }
}

fn picker(
    lines: &mut Vec<Line>,
    title: &str,
    items: &[String],
    selected: usize,
    body: usize,
    empty: &str,
) {
    if body == 0 {
        return;
    }
    lines.push(Line::new(title, Ink::Primary));
    if body == 1 {
        return;
    }
    if items.is_empty() {
        lines.push(Line::new(empty, Ink::Subdued));
        return;
    }
    let first = picker_start(selected, items.len(), body);
    lines.extend(
        items
            .iter()
            .enumerate()
            .skip(first)
            .take(body - 1)
            .map(|(index, text)| {
                if index == selected {
                    Line::new(format!("▸ {text}"), Ink::Selected)
                } else {
                    Line::new(format!("  {text}"), Ink::Normal)
                }
            }),
    );
}

pub(crate) fn session_identity<'a>(
    app: &'a App,
    version: &'a str,
    home: Option<&'a str>,
) -> chrome::Identity<'a> {
    let info = &app.transcript.info;
    let model = app.preferred_models.get(&app.id).unwrap_or(&info["model"]);
    chrome::Identity {
        version,
        path: Some(app.location.directory.as_str()),
        home,
        branch: app.branch.as_deref(),
        agent: field(info, "agent").map(|agent| {
            (
                chrome::titlecase(agent),
                chrome::agent_color(&app.agents, agent),
            )
        }),
        profile: field(model, "profile"),
        model: chrome::model_label(model, &app.models, &app.providers),
        variant: field(model, "variant"),
        pending: pending_agent(app).into_iter().collect(),
        leader: app
            .leader
            .is_some_and(|when| when.elapsed() <= std::time::Duration::from_secs(2)),
    }
}

fn pending_agent(app: &App) -> Option<String> {
    let pending = app.preferred_agents.get(&app.id)?;
    let agent = app
        .agents
        .iter()
        .find(|agent| field(agent, "id") == Some(pending.as_str()));
    let name = agent
        .and_then(|agent| field(agent, "name"))
        .map_or_else(|| chrome::titlecase(pending), str::to_owned);
    let current = field(&app.transcript.info, "agent").map(chrome::titlecase);
    (current.map(|agent| agent.to_lowercase()) != Some(name.to_lowercase()))
        .then(|| format!("→ {name}"))
}

pub(crate) fn session_status(app: &App, width: usize, tick: usize) -> chrome::Status {
    use crossterm::style::Color;
    const SUBDUED: Color = Color::Rgb {
        r: 152,
        g: 162,
        b: 179,
    };
    const WARNING: Color = Color::Rgb {
        r: 240,
        g: 190,
        b: 98,
    };
    const SUCCESS: Color = Color::Rgb {
        r: 103,
        g: 215,
        b: 164,
    };
    if !app.online {
        let label = if app.notice == "Connecting" {
            "Connecting…"
        } else {
            "Reconnecting…"
        };
        return chrome::Status {
            label: label.into(),
            color: SUBDUED,
            spinner: None,
        };
    }
    let (label, color, spinner) = if !app.decisions.is_empty() {
        ("? awaiting input", WARNING, None)
    } else if app.transcript.running {
        let _ = width;
        let frame = if app.settings.animations() {
            ["..●", ".●.", "●.."][tick % 3]
        } else {
            "⋯"
        };
        ("cooking", SUCCESS, Some(frame))
    } else if app
        .transcript
        .messages
        .iter()
        .rev()
        .find(|message| message["type"] == "assistant")
        .and_then(|message| field(&message["error"], "type"))
        .is_some_and(|kind| kind.starts_with("provider."))
    {
        (
            "provider error",
            Color::Rgb {
                r: 239,
                g: 125,
                b: 132,
            },
            None,
        )
    } else {
        ("ready", SUBDUED, None)
    };
    let deferred = app.autonomy["effective"]["deferred"] == true;
    const ERROR: Color = Color::Rgb {
        r: 239,
        g: 125,
        b: 132,
    };
    let color = if chrome::automated(&app.autonomy) == Some(true) {
        ERROR
    } else {
        color
    };
    chrome::Status {
        label: if deferred {
            format!("deferred · {label}")
        } else {
            label.into()
        },
        color,
        spinner,
    }
}

pub(crate) fn rail_hit(
    app: &App,
    size: (usize, usize),
    row: usize,
    col: usize,
) -> Option<crate::rail::Section> {
    let placement = crate::rail::placement(app, size.0)?;
    let cols = crate::rail::columns(placement, size.0);
    if col < size.0 - cols || row < 3 {
        return None;
    }
    let rows = size.1.saturating_sub(6);
    let rail = crate::rail::render(app, cols, crate::rail::width(size.0), rows);
    rail.bands
        .into_iter()
        .find(|(band, _)| *band + 3 == row)
        .map(|(_, section)| section)
}

pub(crate) fn overlay_slash(
    lines: &mut [crate::terminal::Line],
    app: &App,
    width: usize,
    main: usize,
    rule: usize,
    entries: &[crate::slash::Entry],
    selected: usize,
) {
    let search = crate::slash::search(&app.draft.text, app.draft.cursor());
    let shown = crate::slash::matches(entries, search);
    let popup = crate::slash::popup(entries, &shown, selected, search, main, rule);
    for (offset, line) in popup.lines.into_iter().enumerate() {
        if let Some(base) = lines.get_mut(popup.top + offset) {
            *base = crate::slash::splice(base, width, line, main);
        }
    }
}

pub(crate) fn session_frame(
    app: &App,
    size: (usize, usize),
    version: &str,
    home: Option<&str>,
    hints: &[(&str, &str)],
    tick: usize,
) -> Frame {
    let (width, height) = size;
    let identity = session_identity(app, version, home);
    let status = session_status(app, width, tick);
    let mut lines = chrome::header(&identity, &status, width);
    let placement = crate::rail::placement(app, width);
    let rail_cols = placement.map_or(0, |placement| crate::rail::columns(placement, width));
    let main = if placement == Some(crate::rail::Placement::Docked) {
        width - rail_cols
    } else {
        width
    };
    let header_rows = lines.len();
    let text_width = main.saturating_sub(6).max(1);
    let (draft, caret) = app.draft.view(text_width, 6);
    let rows = draft.len().max(1);
    let bottom_pad = (height / 16).clamp(1, 4) - 1;
    let footer = chrome::footer(
        &chrome::FooterInput {
            branch: app.branch.as_deref(),
            subagents: app.subagents,
            shells: crate::composer::running(app),
            autonomy: &app.autonomy,
            hints,
        },
        width,
    );
    let footer_start = height.saturating_sub(footer.len());
    let mut picker = crate::composer::panel(app, main, height, crate::session::epoch_millis());
    let find = crate::find::bar(app, main);
    picker.extend(find.iter().flat_map(|(lines, _)| lines.iter().cloned()));
    let rule = height
        .saturating_sub(7 + bottom_pad + rows)
        .max(header_rows + picker.len())
        .min(footer_start.saturating_sub(1))
        .max(header_rows);
    let chat = rule.saturating_sub(header_rows + picker.len());
    let content_width = transcript_width(app, text_width);
    let (_, _, all) = transcript(app, content_width);
    let start = transcript_start(app, &all, chat);
    let total = all.len();
    for entry in all.into_iter().skip(start).take(chat) {
        let mut line = entry.line;
        if line.spans.is_empty() {
            line.text = format!(
                "   {}",
                terminal::trim_cells(&terminal::safe(&line.text), content_width)
            );
        }
        lines.push(line);
    }
    while lines.len() + picker.len() < rule {
        lines.push(chrome::empty(main));
    }
    if content_width < text_width {
        let end = (header_rows + chat).min(lines.len());
        scrollbar(
            &mut lines[header_rows..end],
            main,
            main.saturating_sub(3),
            total,
            start,
        );
    }
    let room = rule.saturating_sub(lines.len());
    lines.extend(picker.into_iter().take(room));
    lines.push(chrome::rule(main, chrome::rule_color(&app.autonomy)));
    if let Some(editor) = app
        .editor_selection
        .as_ref()
        .filter(|_| app.settings.editor_context())
    {
        lines.push(chrome::body(
            &format!(
                "Editor: {} · {}",
                editor["filePath"].as_str().unwrap_or_default(),
                if app.editor_sent { "sent" } else { "pending" }
            ),
            chrome::PLACEHOLDER,
            3,
            main,
        ));
    } else {
        lines.push(chrome::empty(main));
    }
    lines.push(chrome::empty(main));
    let first = lines.len();
    if app.draft.text.is_empty() {
        lines.push(chrome::body(
            "Message YCoding…",
            chrome::PLACEHOLDER,
            3,
            main,
        ));
    } else {
        for text in draft {
            lines.push(chrome::body(&text, chrome::DRAFT, 3, main));
        }
    }
    while lines.len() < footer_start {
        lines.push(chrome::empty(main));
    }
    lines.truncate(footer_start.max(header_rows));
    if let Some(placement) = placement {
        let rows = footer_start.saturating_sub(header_rows);
        let rail = crate::rail::render(app, rail_cols, crate::rail::width(width), rows);
        for (index, rail_line) in rail.lines.into_iter().enumerate() {
            let line = &mut lines[header_rows + index];
            *line = match placement {
                crate::rail::Placement::Docked => crate::rail::join(line.clone(), rail_line),
                crate::rail::Placement::Overlay => {
                    crate::rail::cover(line, width, rail_line, rail_cols)
                }
            };
        }
    }
    lines.extend(footer);
    lines.truncate(height);
    if let Some(selected) = app.slash {
        let entries = crate::slash::catalog(app);
        overlay_slash(&mut lines, app, width, main, rule, &entries, selected);
    }
    if let Some((bar, column)) = find {
        let row = rule.saturating_sub(bar.len()).min(height.saturating_sub(1));
        return Frame {
            width,
            lines,
            cursor: Some((column.min(width.saturating_sub(1)) as u16, row as u16)),
        };
    }
    Frame {
        width,
        lines,
        cursor: (first + caret.1 < footer_start).then(|| {
            (
                (3 + caret.0).min(width.saturating_sub(1)) as u16,
                (first + caret.1).min(height.saturating_sub(1)) as u16,
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{compare, encode, fixture};
    use serde_json::json;

    fn bun_home_catalog() -> Vec<crate::slash::Entry> {
        let aliases = fixture("palette-catalog-home.tsv")
            .lines()
            .filter_map(|line| {
                let mut names = line
                    .split('\t')
                    .nth(4)?
                    .split(' ')
                    .filter_map(|name| name.strip_prefix('/'));
                let first = names.next()?.to_owned();
                Some((first, names.map(str::to_owned).collect::<Vec<_>>()))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        fixture("home-slash-catalog.tsv")
            .lines()
            .map(|line| {
                let (name, description) = line.split_once('\t').unwrap();
                let name = name.trim_start_matches('/').to_owned();
                crate::slash::Entry {
                    aliases: aliases.get(&name).cloned().unwrap_or_default(),
                    name,
                    description: description.into(),
                    command: None,
                }
            })
            .collect()
    }

    #[test]
    fn home_slash_popup_cells_match_the_bun_oracle() {
        let entries = bun_home_catalog();
        assert_eq!(entries.len(), 32);
        let cases = [
            ("home-slash-all-110x50", (110, 50), "/", 0),
            ("home-slash-all-80x24", (80, 24), "/", 0),
            ("home-slash-all-140x40", (140, 40), "/", 0),
            ("home-slash-mo-110x50", (110, 50), "/mo", 0),
            ("home-slash-none-110x50", (110, 50), "/zzqx", 0),
            ("home-slash-down12-110x50", (110, 50), "/", 12),
        ];
        let mut failures = Vec::new();
        for (name, (width, height), text, selected) in cases {
            let mut app = App::new(
                ycoding_client::Location {
                    directory: "/tmp/ycoding/palette-keyboard".into(),
                    workspace_id: None,
                },
                crate::launch::Selection::Home,
            );
            app.draft.insert(text);
            app.slash = Some(selected);
            let frame = landing_frame(&app, (width, height), &entries);
            let rows = height - 6 - ((height / 16).clamp(1, 4) - 1);
            let expected = fixture(&format!("{name}.panel"));
            let expected = std::iter::once(format!("panel 0 3 {width} {rows}"))
                .chain(expected.lines().skip(7).take(rows * 2).map(str::to_owned))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            failures.extend(compare(
                name,
                &expected,
                &encode(&frame, (0, 3, width, rows)),
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn shell_output_matches_mock_rendered_bun_frames() {
        let shell = crate::shell::Shell {
            owner: "ses_shell_capture".into(),
            label: "Main chat".into(),
            id: "sh_0f21…".into(),
            location: ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            info: json!({"command":"bun test provider","status":"running","pid":48213,"file":"~/.ycoding/shell/sh_0f21.log","time":{"started":0}}),
        };
        let output = "$ bun test provider\n\n\nbun test v1.3.14\n\npackages/core/test/usage.test.ts:\n\n✓ records cache read counters   [2.11ms]\n\n✓ records cache write counters  [0.94ms]\n\n✗ returns 0 ratio when nothing read  [1.02ms]\n\n    expected: 0   received: undefined\n\n\n\n14 pass · 2 fail · 1 skip\n\n…streaming";
        for (width, now, want) in [
            (
                189,
                73000,
                crate::testing::fixture("shell-output-189x69.txt"),
            ),
            (
                220,
                73000,
                crate::testing::fixture("shell-output-220x69.txt"),
            ),
        ] {
            let frame = shell_frame(&shell, output, "", 0, (width, 69), now);
            let rows = frame
                .lines
                .iter()
                .map(|l| format!("|{}", l.text.trim_end()))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            assert_eq!(rows, want);
        }
    }

    #[test]
    fn hidden_assistant_parts_do_not_reserve_empty_rows() {
        let app = App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_a".into()),
        );
        assert!(message_lines(&app, &json!({"id":"msg_a","type":"assistant","content":[{"type":"tool","name":"subagent","state":{"status":"running"}}]}),true,false,0,20).is_empty());
        let lines = message_lines(
            &app,
            &json!({"id":"msg_a","type":"assistant","content":[{"type":"tool","name":"decision","state":{"status":"completed","content":"secret"}},{"type":"text","text":"Reply"}]}),
            true,
            false,
            0,
            70,
        );
        let text = lines
            .iter()
            .map(|line| line.text.trim())
            .filter(|text| !text.trim().is_empty() && !text.starts_with('─'))
            .collect::<Vec<_>>();
        assert_eq!(text.len(), 3);
        assert!(text[0].starts_with("ok     Decision · unknown provider · 0 questions"));
        assert!(text[0].ends_with("done"));
        assert_eq!(text[1..], ["YCODING", "Reply"]);
    }
}
