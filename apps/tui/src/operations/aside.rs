//! The selected task beside the list on wide terminals.

use super::{
    Data, ERROR, INFO, Kind, LABEL, Memory, Page, QUIET, Row, TEXT, directory_label, glyph, put,
    safe, state_word,
};
use crate::{
    chrome,
    projects::Canvas,
    terminal::{self, Key, cell_width},
};
use std::ops::Range;

pub(super) const FROM: usize = 120;

#[derive(Clone)]
pub(super) struct Hit {
    pub y: usize,
    pub cols: Range<usize>,
    pub target: (Kind, String),
    pub key: Key,
}

impl Page {
    pub(super) fn target(&self, row: &Row, y: usize, cols: Range<usize>, key: Key) {
        self.hits.borrow_mut().push(Hit {
            y,
            cols,
            target: (row.kind, row.id.clone()),
            key,
        });
    }
}

fn actions(
    canvas: &mut Canvas,
    page: &Page,
    data: &Data,
    row: &Row,
    (left, right, top): (usize, usize, usize),
) -> usize {
    let detail = page.detail.is_some();
    let mut controls = Vec::new();
    if detail {
        controls.push((
            if row.kind == Kind::Agent {
                "o Transcript"
            } else {
                "o Owner"
            },
            Key::Char('o'),
            INFO,
        ));
    }
    if !data.fixed(row) {
        if row.active() {
            controls.push(("x Stop", Key::Char('x'), ERROR));
            if detail && row.kind == Kind::Agent {
                controls.push(("s Steer", Key::Char('s'), INFO));
            }
        } else {
            controls.push(("r Restart", Key::Char('r'), INFO));
        }
        controls.push((
            "d Remove",
            Key::Char('d'),
            if row.active() { LABEL } else { ERROR },
        ));
    }
    if detail {
        controls.push(("End latest", Key::End, INFO));
    } else {
        controls.push(("enter Detail", Key::Enter, INFO));
    }
    let mut x = left;
    let mut y = top;
    for (label, key, color) in controls {
        let width = cell_width(label);
        if x + width > right {
            x = left;
            y += 1;
        }
        put(canvas, x, y, right, label, color, true);
        page.target(row, y, x..x + width, key);
        x += width + 2;
    }
    y + 1
}

fn output(
    canvas: &mut Canvas,
    page: &Page,
    row: &Row,
    source: Option<(usize, &Row)>,
    (x, right, y, bottom): (usize, usize, usize, usize),
) {
    if y + 1 >= bottom {
        return;
    }
    let mut notice = None;
    let mut tone = TEXT;
    let text = if let Some((index, shell)) = source {
        page.visible_output.set(Some(index));
        match page
            .tail
            .as_ref()
            .filter(|tail| tail.row.same_execution(shell))
        {
            Some(tail) => {
                if let Some(error) = &tail.error {
                    notice = Some(format!(
                        "Output could not be read: {} · g retry",
                        safe(error)
                    ));
                }
                if !tail.text.is_empty() {
                    tail.text.as_str()
                } else if let Some(error) = notice.as_deref() {
                    tone = ERROR;
                    error
                } else if !tail.reported {
                    "Loading output…"
                } else {
                    "No output"
                }
            }
            None => "Loading output…",
        }
    } else if row.progress.is_empty() {
        "No progress reported"
    } else {
        row.progress.as_str()
    };
    let error = notice.as_deref().filter(|_| tone != ERROR);
    let top = y + 1 + usize::from(error.is_some() && bottom > y + 2);
    let room = bottom.saturating_sub(top);
    let max_back = text.lines().count().saturating_sub(room);
    page.max_back.set(max_back);
    let back = page.back.min(max_back);
    put(canvas, x, y, right, "Output", INFO, true);
    if back > 0 {
        put(canvas, x + 9, y, right, "End latest", QUIET, false);
        if page.detail.is_some() {
            page.target(row, y, x + 9..x + 19, Key::End);
        }
    }
    if let Some(error) = error {
        if top > y + 1 {
            put(canvas, x, y + 1, right, error, ERROR, false);
        } else {
            put(
                canvas,
                x + 9,
                y,
                right,
                "Read failed · g retry",
                ERROR,
                false,
            );
        }
    }
    for at in top..bottom {
        canvas.band(x, at, right.saturating_sub(x), chrome::BAND);
    }
    for (offset, line) in text.lines().skip(max_back - back).take(room).enumerate() {
        put(
            canvas,
            x + 1,
            top + offset,
            right.saturating_sub(1),
            &safe(line),
            tone,
            false,
        );
    }
}

pub(super) fn draw(
    canvas: &mut Canvas,
    page: &Page,
    data: &Data,
    memory: &Memory,
    row: &Row,
    (left, right, bottom): (usize, usize, usize),
    now: u64,
) {
    let detail = page.detail.is_some();
    if left > 0 {
        for y in 0..bottom {
            canvas.band(
                left + 1,
                y,
                right.saturating_sub(left),
                crate::dialog::PANEL,
            );
            put(canvas, left, y, right, "│", chrome::SEPARATOR, false);
        }
    }
    let x = left + 2;
    let value_at = x + 11;
    let width = right.saturating_sub(value_at);
    let (symbol, ink) = glyph(row);
    let heading = match (row.kind, detail) {
        (Kind::Agent, true) => "Agent detail",
        (Kind::Shell, true) => "Shell detail",
        (Kind::Agent, false) => "Subagent",
        (Kind::Shell, false) => "Shell",
    };
    put(canvas, x, 0, right, heading, INFO, true);
    let mut y = 1;
    if row.kind == Kind::Agent {
        put(canvas, x, y, right, &safe(&row.agent), TEXT, true);
        y += 1;
    }
    let status = format!(
        "{symbol} {} · {}",
        safe(&state_word(row)),
        row.duration(now)
    );
    put(canvas, x, y, right, &status, ink, true);
    y = actions(canvas, page, data, row, (x, right, y + 1));
    if bottom >= 25 {
        y += 1;
    }
    let label = if row.kind == Kind::Agent {
        "Task"
    } else {
        "Command"
    };
    let title = terminal::wrap(&safe(&row.title), width);
    let title_rows = bottom.saturating_sub(y + 13).max(1);
    put(canvas, x, y, value_at, label, QUIET, false);
    for line in title.iter().take(title_rows) {
        put(canvas, value_at, y, right, line, TEXT, true);
        y += 1;
    }
    let location = row
        .workspace
        .as_deref()
        .filter(|id| !id.is_empty())
        .map_or_else(
            || {
                if row.directory.is_empty() {
                    "not reported".to_owned()
                } else {
                    format!("Folder · {}", safe(super::basename(&row.directory)))
                }
            },
            safe,
        );
    let mut fields = vec![
        ("Project", data.project(&row.project)),
        ("Owner", data.title(&row.owner)),
        ("Session", data.title(&row.root)),
    ];
    if detail {
        fields.push(("Parent", data.title(&row.owner)));
    }
    fields.push(("Machine", "This machine".to_owned()));
    fields.push(("Location", location));
    if detail {
        fields.push(("Worktree", directory_label(&row.directory, width)));
    }
    if !detail || row.cwd.as_deref().is_some_and(|cwd| cwd != row.directory) {
        fields.push((
            "Directory",
            directory_label(row.cwd.as_deref().unwrap_or(&row.directory), width),
        ));
    }
    fields.push(("Branch", data.branch(&row.directory)));
    if row.kind == Kind::Agent {
        fields.push(("Model", safe(&row.model)));
    }
    fields.push((
        "Execution",
        row.run.map_or_else(
            || safe(&row.id),
            |run| format!("Run {run} · {}", safe(&row.id)),
        ),
    ));
    fields.push((
        if row.kind == Kind::Shell && detail {
            "PID"
        } else {
            "Process"
        },
        row.pid
            .map_or_else(|| "not reported".to_owned(), |pid| pid.to_string()),
    ));
    for (label, value) in fields {
        if y + 2 >= bottom {
            break;
        }
        put(canvas, x, y, value_at, label, QUIET, false);
        if label == "Execution" && cell_width(&value) > width {
            for part in terminal::wrap(&value, width) {
                if y + 2 >= bottom {
                    break;
                }
                put(canvas, value_at, y, right, &part, TEXT, false);
                y += 1;
            }
        } else {
            put(canvas, value_at, y, right, &value, TEXT, false);
            y += 1;
        }
    }
    if row.kind == Kind::Shell {
        if detail {
            let selected = data
                .rows
                .iter()
                .enumerate()
                .find(|(_, shell)| std::ptr::eq(*shell, row));
            output(canvas, page, row, selected, (x, right, y, bottom));
        }
        return;
    }
    let linked =
        data.rows.iter().enumerate().filter(|(_, item)| {
            item.owner == row.id && item.root == row.root && !memory.hidden(item)
        });
    let preview = linked
        .clone()
        .filter(|(_, item)| item.kind == Kind::Shell)
        .max_by_key(|(_, item)| (item.active(), item.started));
    if let Some((index, shell)) = preview {
        if bottom >= y + 8 {
            y += 1;
        }
        if y + 2 < bottom {
            put(canvas, x, y, right, "Linked shells", INFO, true);
            y += 1;
        }
        let shells = std::iter::once(shell).chain(
            linked
                .clone()
                .filter(|(i, s)| *i != index && s.kind == Kind::Shell)
                .map(|(_, s)| s),
        );
        for shell in shells {
            let text = format!("{} · {}", safe(&state_word(shell)), safe(&shell.title));
            for line in terminal::wrap_words(&text, right.saturating_sub(x)) {
                if y + 2 >= bottom {
                    break;
                }
                put(canvas, x, y, right, &line, TEXT, false);
                y += 1;
            }
            if y + 2 >= bottom {
                break;
            }
        }
    }
    if detail {
        for (_, child) in linked.filter(|(_, item)| item.kind == Kind::Agent) {
            if y + 2 >= bottom {
                break;
            }
            put(canvas, x, y, value_at, "Agent", QUIET, false);
            put(
                canvas,
                value_at,
                y,
                right,
                &format!("{} · {}", safe(&child.title), safe(&state_word(child))),
                TEXT,
                false,
            );
            y += 1;
        }
        if preview.is_some() && !row.progress.is_empty() && y + 2 < bottom {
            put(canvas, x, y, value_at, "Progress", QUIET, false);
            put(
                canvas,
                value_at,
                y,
                right,
                &safe(&row.progress),
                TEXT,
                false,
            );
            y += 1;
        }
    }
    output(canvas, page, row, preview, (x, right, y, bottom));
}
