use crate::style::Color;
use crate::{
    chrome::ACTIVE,
    projects::{BORDER, Canvas, QUIET, SELECTED, SELECTED_TEXT, TEXT, Target, truncate},
    terminal::{Editor, Key},
};
use std::cell::Cell;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Heading,
    Info,
    Item,
}

#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub key: String,
    pub kind: Kind,
    pub label: String,
    pub value: Option<String>,
    pub detail: Option<String>,
    pub badge: Option<String>,
    pub disabled: bool,
    pub tone: Option<Color>,
    pub marker: Option<&'static str>,
    pub shortcut: Option<(&'static str, bool)>,
    pub edit: Option<String>,
}

impl Row {
    pub fn item(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            kind: Kind::Item,
            label: label.into(),
            value: None,
            detail: None,
            badge: None,
            disabled: false,
            tone: None,
            marker: None,
            shortcut: None,
            edit: None,
        }
    }

    pub fn info(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            kind: Kind::Info,
            ..Self::item(key, label)
        }
    }

    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    pub fn edit(mut self, initial: impl Into<String>) -> Self {
        self.edit = Some(initial.into());
        self.marker = Some("✎");
        self
    }

    pub fn shortcut(mut self, key: &'static str, available: bool) -> Self {
        self.shortcut = Some((key, available));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    fn text(&self) -> String {
        let prefix = match self.shortcut {
            Some((key, true)) => format!("[{key}] "),
            Some((key, false)) => format!("({key}) "),
            None => String::new(),
        };
        format!("{prefix}{}", self.label)
    }

    fn height(&self) -> usize {
        if self.kind == Kind::Heading || self.detail.is_some() {
            2
        } else {
            1
        }
    }
}

pub(crate) fn truncate_left(text: &str, width: usize) -> String {
    let parts = text.graphemes(true).collect::<Vec<_>>();
    if parts.len() <= width {
        return text.to_owned();
    }
    format!("…{}", parts[parts.len() + 1 - width.max(1)..].concat())
}

pub(crate) struct Editing {
    pub key: String,
    pub editor: Editor,
    initial: String,
}

pub(crate) enum Edit {
    None,
    Commit(String, String),
    Cancel(String, String, bool),
    Input(String, String),
}

#[derive(Default)]
pub(crate) struct Form {
    cursor_key: Option<String>,
    last_index: usize,
    pub editing: Option<Editing>,
    top: Cell<usize>,
    page_size: Cell<(usize, usize)>,
}

impl Form {
    pub fn selectable(rows: &[Row]) -> Vec<&Row> {
        rows.iter().filter(|row| row.kind == Kind::Item).collect()
    }

    pub fn cursor<'a>(&self, rows: &'a [Row]) -> Option<&'a Row> {
        let items = Self::selectable(rows);
        items
            .iter()
            .find(|row| Some(&row.key) == self.cursor_key.as_ref())
            .or_else(|| items.get(self.last_index.min(items.len().saturating_sub(1))))
            .copied()
    }

    pub fn at(&self) -> Option<&str> {
        self.cursor_key.as_deref()
    }

    pub fn cursor_key(&self, rows: &[Row]) -> Option<String> {
        self.cursor(rows).map(|row| row.key.clone())
    }

    pub fn move_to(&mut self, rows: &[Row], index: isize) {
        let items = Self::selectable(rows);
        if items.is_empty() {
            return;
        }
        let index = index.clamp(0, items.len() as isize - 1) as usize;
        self.cursor_key = Some(items[index].key.clone());
        self.last_index = index;
    }

    pub fn move_by(&mut self, rows: &[Row], delta: isize) {
        let items = Self::selectable(rows);
        let current = self
            .cursor(rows)
            .and_then(|row| items.iter().position(|item| item.key == row.key))
            .map_or(-1, |index| index as isize);
        self.move_to(rows, current + delta);
        if self.last_index as isize == current {
            self.top.set(self.top.get().saturating_add_signed(delta));
        }
    }

    pub fn focus(&mut self, rows: &[Row], key: &str) {
        if let Some(index) = Self::selectable(rows).iter().position(|row| row.key == key) {
            self.move_to(rows, index as isize);
        }
    }

    pub(crate) fn pick(&mut self, rows: &[Row], key: &str) -> bool {
        let Some(row) = rows.iter().find(|r| r.key == key && r.kind == Kind::Item) else {
            return false;
        };
        self.focus(rows, key);
        !row.disabled && row.shortcut.is_none_or(|(_, available)| available)
    }

    pub(crate) fn page(&mut self, rows: &[Row], up: bool) {
        let (height, visible) = self.page_size.get();
        let top = self.top.get();
        let step = visible.max(1) as isize;
        self.move_by(rows, if up { -step } else { step });
        self.top.set(if up {
            top.saturating_sub(height)
        } else {
            top.saturating_add(height)
        });
    }

    pub fn last(&mut self, rows: &[Row]) {
        let count = Self::selectable(rows).len() as isize;
        self.move_to(rows, count - 1);
    }

    pub fn start_edit(&mut self, rows: &[Row], key: &str) -> bool {
        let Some(initial) = rows
            .iter()
            .find(|row| row.key == key)
            .and_then(|row| row.edit.clone())
        else {
            return false;
        };
        self.focus(rows, key);
        let mut editor = Editor::default();
        editor.insert(&initial);
        self.editing = Some(Editing {
            key: key.to_owned(),
            editor,
            initial,
        });
        true
    }

    pub fn edit_key(&mut self, key: Key) -> Edit {
        let Some(editing) = &mut self.editing else {
            return Edit::None;
        };
        match key {
            Key::Enter => {
                let editing = self.editing.take().unwrap_or_else(|| unreachable!());
                Edit::Commit(editing.key, editing.editor.text())
            }
            Key::Escape => {
                let editing = self.editing.take().unwrap_or_else(|| unreachable!());
                let changed = editing.editor.text() != editing.initial;
                Edit::Cancel(editing.key, editing.initial, changed)
            }
            Key::Newline | Key::Up | Key::Down => Edit::None,
            key => {
                let before = editing.editor.text().clone();
                editing.editor.edit(key);
                if editing.editor.text().contains('\n') {
                    editing
                        .editor
                        .replace(&editing.editor.text().replace('\n', " "));
                }
                if editing.editor.text() == before {
                    Edit::None
                } else {
                    Edit::Input(editing.key.clone(), editing.editor.text().clone())
                }
            }
        }
    }

    pub fn render(
        &self,
        canvas: &mut Canvas,
        area: (usize, usize, usize, usize),
        rows: &[Row],
        style: Style,
    ) -> Option<(u16, u16)> {
        let (x, y, w, h) = area;
        if w == 0 || h == 0 {
            return None;
        }
        let total = rows.iter().map(Row::height).sum::<usize>();
        let cursor = self.cursor(rows).map(|row| row.key.clone());
        let mut top = self.top.get().min(total.saturating_sub(h));
        if let Some(key) = &cursor
            && let Some(index) = rows.iter().position(|row| &row.key == key)
        {
            let line = rows[..index].iter().map(Row::height).sum::<usize>();
            let bottom = line + rows[index].height().min(h);
            top = top.clamp(bottom.saturating_sub(h), line);
        }
        self.top.set(top);
        let viewport = canvas.viewport(area, total, top, style.active);
        let width = style.content.min(viewport);
        let mut visible = 0;
        let mut caret = None;
        let mut line = 0usize;
        for row in rows {
            let height = row.height();
            let start = line;
            line += height;
            if start + height <= top || start >= top + h {
                continue;
            }
            let selected = cursor.as_deref() == Some(row.key.as_str());
            let draw = |offset: usize| {
                (start + offset)
                    .checked_sub(top)
                    .filter(|at| *at < h)
                    .map(|at| y + at)
            };
            if row.kind == Kind::Heading {
                if let Some(at) = draw(1) {
                    canvas.text(x, at, x + viewport, &row.label, QUIET, true);
                }
                continue;
            }
            let unavailable = row.disabled || row.shortcut.is_some_and(|(_, available)| !available);
            let foreground = if selected && style.active {
                SELECTED_TEXT
            } else if unavailable {
                QUIET
            } else {
                TEXT
            };
            if selected {
                let fill = if style.active { SELECTED } else { BORDER };
                for offset in 0..height {
                    if let Some(at) = draw(offset) {
                        canvas.band(x, at, viewport, fill);
                    }
                }
            }
            let Some(at) = draw(0) else {
                continue;
            };
            let limit = x + viewport;
            if row.kind == Kind::Item {
                visible += 1;
            }
            let mut column_x = canvas.text(
                x,
                at,
                limit,
                if selected { "▸ " } else { "  " },
                if selected && style.active {
                    ACTIVE
                } else {
                    QUIET
                },
                false,
            );
            let column = style.label.min((width.saturating_sub(12)).max(8));
            let badge = row.badge.as_ref().map_or(0, |badge| badge.width() + 2);
            let label = if row.value.is_none() {
                truncate(&row.text(), width.saturating_sub(2 + badge))
            } else {
                let text = truncate(&row.text(), column);
                let pad = column.saturating_sub(text.width());
                format!("{text}{}", " ".repeat(pad))
            };
            let label_fg = if selected {
                foreground
            } else if row.kind == Kind::Info || unavailable {
                QUIET
            } else {
                TEXT
            };
            column_x = canvas.text(column_x, at, limit, &label, label_fg, selected);
            if style.active
                && row.kind == Kind::Item
                && (!unavailable || row.detail.is_some())
                && (row.shortcut.is_none() || label == row.text())
            {
                let end = (x + 2 + label.trim_end().width()).min(column_x);
                canvas.hit(at, x + 2..end, Target::Field(row.key.clone(), Key::Enter));
            }
            if let Some(badge) = &row.badge {
                let fg = if selected && style.active {
                    foreground
                } else {
                    QUIET
                };
                canvas.text(
                    limit.saturating_sub(badge.width()),
                    at,
                    limit,
                    badge,
                    fg,
                    false,
                );
            }
            match &self.editing {
                Some(editing) if editing.key == row.key => {
                    canvas.text(
                        column_x,
                        at,
                        limit,
                        &editing.editor.text(),
                        foreground,
                        false,
                    );
                    caret = Some((
                        (column_x + editing.editor.cursor_cells()).min(limit.saturating_sub(1))
                            as u16,
                        at as u16,
                    ));
                }
                _ => {
                    if let Some(value) = &row.value {
                        let room = width.saturating_sub(2 + column + 2).max(1);
                        let marker = row
                            .marker
                            .map(|marker| format!("{marker} "))
                            .unwrap_or_default();
                        let text = truncate(&format!("{marker}{value}"), room);
                        let fg = if selected && style.active {
                            foreground
                        } else {
                            row.tone.unwrap_or(TEXT)
                        };
                        let end = canvas.text(column_x, at, limit, &format!(" {text}"), fg, false);
                        if style.active && row.kind == Kind::Item && !unavailable {
                            canvas.hit(
                                at,
                                column_x + 1..end,
                                Target::Field(row.key.clone(), Key::Enter),
                            );
                            if row.key == "master" && value.starts_with("‹ ") {
                                let start = column_x + 1;
                                if text.starts_with('‹') {
                                    canvas.hit(
                                        at,
                                        start..start + 1,
                                        Target::Field(row.key.clone(), Key::Left),
                                    );
                                }
                                if let Some(prefix) = value.strip_suffix("› MASTER") {
                                    let arrow = start + prefix.width();
                                    if arrow < end && text.starts_with(prefix) {
                                        canvas.hit(
                                            at,
                                            arrow..arrow + 1,
                                            Target::Field(row.key.clone(), Key::Right),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let (Some(detail), Some(at)) = (&row.detail, draw(1)) {
                let fg = if selected && style.active {
                    foreground
                } else {
                    QUIET
                };
                let text = format!(
                    "  {}",
                    truncate_left(detail, width.saturating_sub(2).max(1))
                );
                let end = canvas.text(x, at, limit, &text, fg, false);
                if style.active && row.kind == Kind::Item {
                    canvas.hit(at, x + 2..end, Target::Field(row.key.clone(), Key::Enter));
                }
            }
        }
        self.page_size.set((h, visible));
        caret
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Style {
    pub active: bool,
    pub label: usize,
    pub content: usize,
}

pub(crate) fn scrollbar(
    canvas: &mut Canvas,
    (x, y, h): (usize, usize, usize),
    total: usize,
    top: usize,
) {
    let track = h * 2;
    let range = total.saturating_sub(h);
    let size = (track / (range + 1)).clamp(1, track);
    let start = if range == 0 {
        0
    } else {
        ((top as f64 / range as f64) * (track - size) as f64).round() as usize
    };
    let end = start + size;
    for cell in 0..h {
        let (from, to) = (cell * 2, cell * 2 + 2);
        let covered = end.min(to).saturating_sub(start.max(from));
        let glyph = match covered {
            0 => continue,
            1 if start.max(from) == from => "▀",
            1 => "▄",
            _ => "█",
        };
        canvas.text(x, y + cell, x + 1, glyph, BORDER, false);
    }
}

pub(crate) fn titlecase(text: &str) -> String {
    let mut out = String::new();
    let mut start = true;
    for ch in text.chars() {
        if start {
            out.extend(ch.to_uppercase());
        } else {
            out.push(ch);
        }
        start = ch.is_whitespace();
    }
    out
}
