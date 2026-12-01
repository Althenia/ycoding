use crate::{
    clipboard,
    editor_buffer::{Buffer, Token},
    terminal::{self, Key},
};
use std::{collections::VecDeque, ops::Range, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;

const EDIT_HISTORY_COUNT: usize = 50;
const EDIT_HISTORY_BYTES: usize = 32 * 1024 * 1024;

struct DraftSnapshot {
    text: String,
    cursor: usize,
    tokens: Vec<Token>,
    pasted: bool,
    bytes: usize,
}

#[derive(Default)]
struct EditHistory {
    undo: VecDeque<DraftSnapshot>,
    redo: VecDeque<DraftSnapshot>,
}

fn push_snapshot(stack: &mut VecDeque<DraftSnapshot>, snapshot: DraftSnapshot) {
    if snapshot.bytes > EDIT_HISTORY_BYTES {
        stack.clear();
        return;
    }
    let mut bytes = stack.iter().fold(snapshot.bytes, |total, entry| {
        total.saturating_add(entry.bytes)
    });
    while bytes > EDIT_HISTORY_BYTES || stack.len() >= EDIT_HISTORY_COUNT {
        if let Some(entry) = stack.pop_front() {
            bytes = bytes.saturating_sub(entry.bytes);
        }
    }
    stack.push_back(snapshot);
}

#[derive(Default)]
pub(crate) struct Editor {
    buffer: Buffer,
    pub pasted: bool,
    history: Option<EditHistory>,
    selection_anchor: Option<usize>,
    selection_column: Option<(usize, usize)>,
}

impl Clone for Editor {
    fn clone(&self) -> Self {
        Self {
            buffer: self.buffer.clone(),
            pasted: self.pasted,
            history: self.history.as_ref().map(|_| EditHistory::default()),
            selection_anchor: None,
            selection_column: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum DraftEdit {
    Forward,
    Backward,
    DeleteForward,
    BufferStart,
    BufferEnd,
    DeleteLine,
    Undo,
    Redo,
}

#[derive(Clone, Copy)]
pub(crate) enum SelectionEdge {
    LineStart,
    LineEnd,
    BufferStart,
    BufferEnd,
}

impl Editor {
    pub fn tracked() -> Self {
        Self {
            history: Some(EditHistory::default()),
            ..Self::default()
        }
    }

    pub fn reset_edit_history(&mut self) {
        self.clear_selection();
        if let Some(history) = &mut self.history {
            *history = EditHistory::default();
        }
    }

    fn snapshot(&self) -> DraftSnapshot {
        let text = self.buffer.visible();
        let bytes = self.buffer.tokens.iter().fold(text.len(), |sum, token| {
            sum.saturating_add(token.payload.len())
                .saturating_add(token.file.as_ref().map_or(0, |file| file.bytes.len()))
                .saturating_add(
                    token
                        .reference
                        .as_ref()
                        .map_or(0, |(uri, name)| uri.len() + name.len()),
                )
        });
        DraftSnapshot {
            text,
            cursor: self.buffer.visible_cursor(),
            tokens: self.buffer.tokens.clone(),
            pasted: self.pasted,
            bytes,
        }
    }

    fn before_edit(&self) -> Option<DraftSnapshot> {
        self.history.as_ref().map(|_| self.snapshot())
    }

    fn after_edit(&mut self, before: Option<DraftSnapshot>) {
        let Some(before) = before else { return };
        if before.text == self.buffer.visible()
            && before.tokens == self.buffer.tokens
            && before.pasted == self.pasted
        {
            return;
        }
        if let Some(history) = &mut self.history {
            history.redo.clear();
            push_snapshot(&mut history.undo, before);
        }
    }

    fn restore_edit(&mut self, undo: bool) {
        self.clear_selection();
        let Some(history) = self.history.as_mut() else {
            return;
        };
        let snapshot = if undo {
            history.undo.pop_back()
        } else {
            history.redo.pop_back()
        };
        let Some(snapshot) = snapshot else { return };
        let current = self.snapshot();
        if let Some(history) = &mut self.history {
            let target = if undo {
                &mut history.redo
            } else {
                &mut history.undo
            };
            push_snapshot(target, current);
        }
        self.buffer
            .restore(&snapshot.text, snapshot.cursor, snapshot.tokens);
        self.pasted = snapshot.pasted;
    }

    pub fn clear_selection(&mut self) -> bool {
        self.selection_column = None;
        self.selection_anchor.take().is_some()
    }

    pub fn select_horizontal(&mut self, right: bool) {
        let cursor = self.buffer.visible_cursor();
        let text = self.buffer.visible();
        self.extend_selection(cursor, self.buffer.step(&text, cursor, right));
    }

    pub fn select_word(&mut self, forward: bool) {
        let cursor = self.buffer.visible_cursor();
        let text = self.buffer.visible();
        self.extend_selection(cursor, self.buffer.word_boundary(&text, cursor, forward));
    }

    pub fn select_edge(&mut self, edge: SelectionEdge) {
        let cursor = self.buffer.visible_cursor();
        let text = self.buffer.visible();
        let target = match edge {
            SelectionEdge::LineStart => {
                let start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
                if start == cursor {
                    start.saturating_sub(1)
                } else {
                    start
                }
            }
            SelectionEdge::LineEnd => text[cursor..].find('\n').map_or(text.len(), |at| {
                // At logical end, Bun extends through the line break next.
                cursor + at.max(1)
            }),
            SelectionEdge::BufferStart => 0,
            SelectionEdge::BufferEnd => text.len(),
        };
        self.extend_selection(cursor, target);
    }

    pub fn select_visual_edge(&mut self, width: usize, end: bool) {
        let text = self.buffer.visible();
        let cursor = self.buffer.visible_cursor();
        let rows = visual_rows(&text, width.max(1));
        let row = rows[visual_row_at(&rows, cursor)];
        let target = if end {
            row.offset(&text, row.cells)
        } else {
            row.start
        };
        let target = self.snap_visual_target(target, !end);
        self.extend_selection(cursor, target);
    }

    pub fn select_vertical(&mut self, width: usize, down: bool) {
        let width = width.max(1);
        let text = self.buffer.visible();
        let cursor = self.buffer.visible_cursor();
        let rows = visual_rows(&text, width);
        let current = visual_row_at(&rows, cursor);
        let target = if down {
            rows.get(current + 1)
        } else {
            current.checked_sub(1).and_then(|index| rows.get(index))
        };
        let Some(target) = target else { return };
        let col = self
            .selection_column
            .filter(|&(wrap, _)| wrap == width)
            .map_or_else(
                || {
                    let row = rows[current];
                    terminal::cell_width(&terminal::safe_multiline(&text[row.start..cursor]))
                        .min(row.cells)
                },
                |(_, col)| col,
            );
        let offset = self.snap_visual_target(target.offset(&text, col), down);
        self.extend_selection(cursor, offset);
        self.selection_column = Some((width, col));
    }

    fn snap_visual_target(&self, target: usize, to_end: bool) -> usize {
        self.buffer
            .tokens
            .iter()
            .find(|token| token.start < target && target < token.end)
            .map_or(target, |token| if to_end { token.end } else { token.start })
    }

    fn extend_selection(&mut self, cursor: usize, target: usize) {
        self.selection_column = None;
        let anchor = self.selection_anchor.unwrap_or(cursor);
        self.selection_anchor = (target != anchor).then_some(anchor);
        self.buffer.place(target);
    }

    pub fn select_all(&mut self) {
        self.selection_column = None;
        let end = self.buffer.visible().len();
        self.selection_anchor = (end > 0).then_some(0);
        self.buffer.place(end);
    }

    fn selected_range(&self) -> Option<Range<usize>> {
        let anchor = self.selection_anchor?;
        let cursor = self.buffer.visible_cursor();
        let start = anchor.min(cursor);
        let last = anchor.max(cursor);
        let text = self.buffer.visible();
        // OpenTUI keyboard selection occupies both endpoint cells. The gap at
        // a logical line break has no occupied cell.
        let end = if text[last..].starts_with('\n') {
            last
        } else {
            self.buffer.step(&text, last, true)
        };
        (anchor != cursor && start < end).then_some(start..end)
    }

    pub fn take_selected_text(&mut self) -> Option<String> {
        let range = self.selected_range();
        self.clear_selection();
        let range = range?;
        let start = self.token_offset(range.start);
        let end = self.token_offset(range.end);
        self.text().get(start..end).map(str::to_owned)
    }

    fn collapse_selection(&mut self, right: bool) -> bool {
        let range = self.selected_range();
        self.clear_selection();
        if let Some(range) = range {
            self.buffer
                .place(if right { range.end } else { range.start });
            return true;
        }
        false
    }

    fn delete_selection(&mut self) -> bool {
        let range = self.selected_range();
        self.clear_selection();
        let Some(range) = range else { return false };
        let before = self.before_edit();
        self.buffer.replace(range.start, range.end, "");
        if self.buffer.visible().is_empty() {
            self.pasted = false;
        }
        self.after_edit(before);
        true
    }

    fn fits(&self, added: usize) -> bool {
        let removed = self.selected_range().map_or(0, |range| {
            self.token_offset(range.end) - self.token_offset(range.start)
        });
        self.text()
            .len()
            .saturating_sub(removed)
            .saturating_add(added)
            <= 65_536
    }

    pub fn selected_columns(
        &self,
        row: usize,
        width: usize,
        height: usize,
    ) -> Option<Range<usize>> {
        let selection = self.selected_range()?;
        let text = self.buffer.visible();
        let (_, caret_row) = visual_position(&text, self.buffer.visible_cursor(), width);
        let (start_col, start_row) = visual_position(&text, selection.start, width);
        let (end_col, end_row) = visual_position(&text, selection.end, width);
        let row = caret_row.saturating_sub(height.saturating_sub(1)) + row;
        if row < start_row || row > end_row {
            return None;
        }
        let start = if row == start_row { start_col } else { 0 };
        let end = if row == end_row { end_col } else { width };
        (start < end).then_some(start..end)
    }

    pub fn text(&self) -> String {
        self.buffer.text()
    }
    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    pub fn move_to_start(&mut self) {
        self.clear_selection();
        self.buffer.place(0);
    }

    pub fn replace(&mut self, text: &str) {
        self.clear();
        self.insert_text(text);
    }

    pub fn insert(&mut self, text: &str) {
        if text.is_empty() || !self.fits(text.len()) {
            return;
        }
        self.delete_selection();
        let before = self.before_edit();
        self.insert_text(text);
        self.after_edit(before);
    }

    fn insert_text(&mut self, text: &str) {
        if !text.is_empty() && self.text().len().saturating_add(text.len()) <= 65_536 {
            let at = self.buffer.visible_cursor();
            self.buffer.replace(at, at, text);
        }
    }

    pub fn paste(&mut self, text: String, compact: bool) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let normalized = terminal::safe_multiline(&normalized);
        let trimmed = normalized.trim();
        let lines = trimmed.matches('\n').count() + 1;
        if !self.fits(normalized.len()) {
            self.pasted = true;
            return;
        }
        if !normalized.is_empty() {
            self.delete_selection();
        }
        let before = self.before_edit();
        self.pasted = true;
        if compact && (lines >= 3 || trimmed.len() > 150) {
            let at = self.buffer.visible_cursor();
            self.buffer
                .insert_token(at, &format!("[Pasted ~{lines} lines]"), &normalized);
        } else {
            self.insert_text(&normalized);
        }
        self.after_edit(before);
    }

    pub(crate) fn attach(&mut self, files: Vec<clipboard::File>) {
        if !files.is_empty() {
            self.delete_selection();
        }
        let before = self.before_edit();
        for file in files {
            let kind = if file.mime == "application/pdf" {
                "PDF"
            } else if file.mime.contains("excel") || file.mime.contains("spreadsheet") {
                "Excel"
            } else {
                "Image"
            };
            let count = self
                .buffer
                .tokens
                .iter()
                .filter(|token| {
                    token.file.as_ref().is_some_and(|file| match kind {
                        "PDF" => file.mime == "application/pdf",
                        "Excel" => file.mime.contains("excel") || file.mime.contains("spreadsheet"),
                        _ => file.mime.starts_with("image/"),
                    })
                })
                .count()
                + 1;
            let label = format!("[{kind} {count}]");
            if self.text().len().saturating_add(label.len()) > 65_536 {
                continue;
            }
            let at = self.buffer.visible_cursor();
            self.buffer.insert_token(at, &label, &label);
            self.buffer
                .tokens
                .iter_mut()
                .find(|token| token.start == at)
                .unwrap()
                .file = Some(Arc::new(file));
            self.pasted = true;
            self.insert_text(" ");
        }
        self.after_edit(before);
    }

    pub(crate) fn attachments(&self) -> Vec<clipboard::File> {
        self.buffer
            .tokens
            .iter()
            .filter_map(|token| token.file.as_deref().cloned())
            .collect()
    }

    fn token_offset(&self, offset: usize) -> usize {
        self.buffer
            .tokens
            .iter()
            .filter(|token| token.end <= offset)
            .fold(offset, |at, token| {
                at - (token.end - token.start) + token.payload.len()
            })
    }

    pub(crate) fn attachment_mentions(&self) -> Vec<serde_json::Value> {
        let text = self.text();
        self.buffer.tokens.iter().filter(|token| token.file.is_some()).map(|token| {
            let start = self.token_offset(token.start);
            let end = start + token.payload.len();
            serde_json::json!({"start": text[..start].encode_utf16().count(), "end": text[..end].encode_utf16().count(), "text": token.payload})
        }).collect()
    }

    pub(crate) fn reference(&mut self, path: &str, directory: &str, start: u64, end: u64) {
        let Ok(mut uri) = url::Url::from_file_path(path) else {
            return;
        };
        uri.query_pairs_mut()
            .append_pair("start", &start.to_string());
        if end > start {
            uri.query_pairs_mut().append_pair("end", &end.to_string());
        }
        let display = std::path::Path::new(path)
            .strip_prefix(directory)
            .ok()
            .filter(|value| !value.as_os_str().is_empty())
            .and_then(|value| value.to_str())
            .unwrap_or(path);
        let name = format!(
            "{display}#{start}{}",
            if end > start {
                format!("-{end}")
            } else {
                String::new()
            }
        );
        let label = format!("@{name}");
        if self.text().len().saturating_add(label.len()) > 65_536 {
            return;
        }
        self.clear_selection();
        let before = self.before_edit();
        let at = self.buffer.visible_cursor();
        self.buffer.insert_token(at, &label, &label);
        self.buffer
            .tokens
            .iter_mut()
            .find(|token| token.start == at)
            .unwrap()
            .reference = Some((uri.to_string(), name));
        let cursor = self.buffer.visible_cursor();
        if !self.buffer.visible()[cursor..].starts_with(' ') {
            self.insert_text(" ");
        }
        self.after_edit(before);
    }

    pub(crate) fn references(&self) -> Vec<serde_json::Value> {
        let text = self.text();
        self.buffer.tokens.iter().filter_map(|token| token.reference.as_ref().map(|(uri, name)| {
            let start = self.token_offset(token.start);
            let end = start + token.payload.len();
            serde_json::json!({"uri":uri,"name":name,"mention":{"start":text[..start].encode_utf16().count(),"end":text[..end].encode_utf16().count(),"text":token.payload}})
        })).collect()
    }

    pub(crate) fn place_cursor(&mut self, row: usize, col: usize, width: usize, height: usize) {
        self.clear_selection();
        let width = width.max(1);
        let absolute = self.view(width, usize::MAX).1.1;
        let target = absolute.saturating_sub(height.saturating_sub(1)) + row;
        let text = self.buffer.visible();
        let mut candidates = vec![(0usize, 0usize, 0usize)];
        let (mut y, mut x) = (0usize, 0usize);
        for (offset, part) in text.grapheme_indices(true) {
            let end = offset + part.len();
            let start = self
                .buffer
                .tokens
                .iter()
                .find(|token| token.start <= offset && offset < token.end)
                .map_or(offset, |token| {
                    if (offset - token.start) * 2 < token.end - token.start {
                        token.start
                    } else {
                        token.end
                    }
                });
            let finish = self
                .buffer
                .tokens
                .iter()
                .find(|token| token.start < end && end <= token.end)
                .map_or(end, |token| {
                    if (end - token.start) * 2 < token.end - token.start {
                        token.start
                    } else {
                        token.end
                    }
                });
            if part == "\n" {
                candidates.push((y, x.min(width), start));
                y += 1;
                x = 0;
                candidates.push((y, x, finish));
                continue;
            }
            for visible in terminal::safe_multiline(part).graphemes(true) {
                let cells = terminal::cell_width(visible).min(width);
                if x + cells > width {
                    y += 1;
                    x = 0;
                }
                candidates.push((y, x, start));
                x += cells;
                candidates.push(if x == width {
                    (y + 1, 0, finish)
                } else {
                    (y, x, finish)
                });
            }
        }
        if let Some((_, _, at)) = candidates
            .into_iter()
            .filter(|(y, _, _)| *y == target)
            .min_by_key(|(_, x, _)| x.abs_diff(col))
        {
            self.buffer.place(at);
        }
    }

    pub fn cursor_cells(&self) -> usize {
        terminal::cell_width(&terminal::safe(&self.text()[..self.cursor()]))
    }
    pub fn clear(&mut self) {
        *self = if self.history.is_some() {
            Self::tracked()
        } else {
            Self::default()
        };
    }

    pub fn move_visual_edge(&mut self, width: usize, end: bool) {
        if self.collapse_selection(end) {
            return;
        }
        let width = width.max(1);
        let text = self.buffer.visible();
        let cursor = self.buffer.visible_cursor();
        let start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
        let finish = text[cursor..]
            .find('\n')
            .map_or(text.len(), |at| cursor + at);
        let before = terminal::wrap(&text[start..cursor], width);
        let mut row = before.len().saturating_sub(1);
        if before
            .last()
            .is_some_and(|line| terminal::cell_width(line) >= width)
        {
            row += 1;
        }
        let mut row_start = start;
        let mut cells = 0;
        let mut target = None;
        for (offset, grapheme) in text[start..finish].grapheme_indices(true) {
            let at = start + offset;
            let length = terminal::cell_width(&terminal::safe_multiline(grapheme));
            if length > width {
                if at > row_start {
                    if row == 0 {
                        target = Some((row_start, at));
                        break;
                    }
                    row -= 1;
                }
                let next = at + grapheme.len();
                if row == 0 {
                    target = Some((at, next));
                    break;
                }
                row -= 1;
                row_start = next;
                cells = 0;
            } else {
                if cells + length > width {
                    if row == 0 {
                        target = Some((row_start, at));
                        break;
                    }
                    row -= 1;
                    row_start = at;
                    cells = 0;
                }
                cells += length;
            }
        }
        let (first, last) = target.unwrap_or(if row == 0 {
            (row_start, finish)
        } else {
            (finish, finish)
        });
        let target = if end { last } else { first };
        let target = self
            .buffer
            .tokens
            .iter()
            .find(|token| token.start < target && target < token.end)
            .map_or(target, |token| if end { token.start } else { token.end });
        self.buffer.place(target);
    }

    pub fn edit_bound(&mut self, action: DraftEdit) {
        if matches!(action, DraftEdit::Undo | DraftEdit::Redo) {
            self.restore_edit(matches!(action, DraftEdit::Undo));
            return;
        }
        match action {
            DraftEdit::Forward | DraftEdit::BufferEnd if self.collapse_selection(true) => return,
            DraftEdit::Backward | DraftEdit::BufferStart if self.collapse_selection(false) => {
                return;
            }
            DraftEdit::DeleteForward if self.delete_selection() => return,
            DraftEdit::DeleteLine => {
                self.clear_selection();
            }
            _ => {}
        }
        let changes_text = matches!(action, DraftEdit::DeleteLine | DraftEdit::DeleteForward);
        let before = changes_text.then(|| self.before_edit()).flatten();
        let text = self.buffer.visible();
        match action {
            DraftEdit::BufferStart => self.buffer.place(0),
            DraftEdit::BufferEnd => self.buffer.place(text.len()),
            DraftEdit::DeleteLine => {
                let at = self.buffer.visible_cursor();
                let start = text[..at].rfind('\n').map_or(0, |at| at + 1);
                let (start, end) = match text[at..].find('\n') {
                    Some(next) => (start, at + next + 1),
                    None => (start.saturating_sub(1), text.len()),
                };
                if start < end {
                    self.buffer.replace(start, end, "");
                }
            }
            DraftEdit::Forward | DraftEdit::Backward | DraftEdit::DeleteForward => {
                self.edit_word(&text, action);
            }
            DraftEdit::Undo | DraftEdit::Redo => unreachable!(),
        }
        if changes_text && self.buffer.visible().is_empty() {
            self.pasted = false;
        }
        self.after_edit(before);
    }

    fn edit_word(&mut self, text: &str, action: DraftEdit) {
        let cursor = self.buffer.visible_cursor();
        let target =
            self.buffer
                .word_boundary(text, cursor, !matches!(action, DraftEdit::Backward));
        if matches!(action, DraftEdit::DeleteForward) {
            if target > cursor {
                self.buffer.replace(cursor, target, "");
            }
        } else {
            self.buffer.place(target);
        }
    }

    pub fn edit(&mut self, input: Key) {
        match input {
            Key::Left | Key::Home | Key::Ctrl('a' | 'b') if self.collapse_selection(false) => {
                return;
            }
            Key::Right | Key::End | Key::Ctrl('e' | 'f') if self.collapse_selection(true) => return,
            Key::Backspace | Key::Delete | Key::Ctrl('w') if self.delete_selection() => return,
            Key::Up | Key::Down | Key::Ctrl('u' | 'k') => {
                self.clear_selection();
            }
            _ => {}
        }
        let deletes = matches!(
            input,
            Key::Backspace | Key::Delete | Key::Ctrl('u' | 'k' | 'w')
        );
        let before = deletes.then(|| self.before_edit()).flatten();
        let text = self.buffer.visible();
        let cursor = self.buffer.visible_cursor();
        match input {
            Key::Char(ch) => {
                let mut bytes = [0; 4];
                self.insert(ch.encode_utf8(&mut bytes));
            }
            Key::Paste(text) => self.paste(text, false),
            Key::Newline => self.insert("\n"),
            Key::Left | Key::Ctrl('b') => self.buffer.place(self.buffer.step(&text, cursor, false)),
            Key::Right | Key::Ctrl('f') => self.buffer.place(self.buffer.step(&text, cursor, true)),
            Key::Ctrl('a') | Key::Home => self
                .buffer
                .place(text[..cursor].rfind('\n').map_or(0, |at| at + 1)),
            Key::Ctrl('e') | Key::End => self.buffer.place(
                text[cursor..]
                    .find('\n')
                    .map_or(text.len(), |at| cursor + at),
            ),
            Key::Up | Key::Down => {
                let start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
                let column = text[start..cursor].graphemes(true).count();
                let target = if input == Key::Up {
                    start
                        .checked_sub(1)
                        .map(|at| text[..at].rfind('\n').map_or(0, |at| at + 1))
                } else {
                    text[cursor..].find('\n').map(|at| cursor + at + 1)
                };
                if let Some(target) = target {
                    let line = text[target..].split('\n').next().unwrap_or_default();
                    self.buffer.place(
                        target
                            + line
                                .grapheme_indices(true)
                                .nth(column)
                                .map_or(line.len(), |(at, _)| at),
                    );
                }
            }
            Key::Backspace => self.buffer.backspace(),
            Key::Delete => self
                .buffer
                .replace(cursor, self.buffer.step(&text, cursor, true), ""),
            Key::Ctrl('u') => self.buffer.replace(
                text[..cursor].rfind('\n').map_or(0, |at| at + 1),
                cursor,
                "",
            ),
            Key::Ctrl('k') => self.buffer.replace(
                cursor,
                text[cursor..]
                    .find('\n')
                    .map_or(text.len(), |at| cursor + at),
                "",
            ),
            Key::Ctrl('w') => {
                let line = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
                let before = &text[line..cursor];
                let end = before.trim_end_matches(char::is_whitespace).len();
                let start = before[..end]
                    .char_indices()
                    .rev()
                    .find(|(_, ch)| ch.is_whitespace())
                    .map_or(0, |(at, ch)| at + ch.len_utf8());
                self.buffer.replace(line + start, cursor, "");
            }
            _ => {}
        }
        if self.text().is_empty() {
            self.pasted = false;
        }
        self.after_edit(before);
    }

    pub fn view(&self, width: usize, height: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let display = self.buffer.visible();
        let cursor = self.buffer.visible_cursor();
        let mut lines = terminal::wrap(&display, width);
        let (column, row) = visual_position(&display, cursor, width);
        if row >= lines.len() {
            lines.push(String::new());
        }
        let first = row.saturating_sub(height.saturating_sub(1));
        (
            lines.into_iter().skip(first).take(height).collect(),
            (column, row.saturating_sub(first)),
        )
    }
}

#[derive(Clone, Copy)]
struct VisualRow {
    start: usize,
    end: usize,
    cells: usize,
    soft_wrap: bool,
}

impl VisualRow {
    fn offset(self, text: &str, column: usize) -> usize {
        // At a soft wrap the insertion gap belongs to the next row. A cell
        // selection stays on this row instead, including wide graphemes.
        let max = self.cells.saturating_sub(usize::from(self.soft_wrap));
        let column = column.min(max);
        let mut cells = 0;
        for (offset, grapheme) in text[self.start..self.end].grapheme_indices(true) {
            let length = terminal::cell_width(&terminal::safe_multiline(grapheme)).min(self.cells);
            if cells + length > column {
                return self.start + offset;
            }
            cells += length;
        }
        self.end
    }
}

fn visual_row_at(rows: &[VisualRow], cursor: usize) -> usize {
    rows.partition_point(|row| row.start <= cursor)
        .saturating_sub(1)
}

fn visual_rows(text: &str, width: usize) -> Vec<VisualRow> {
    let mut rows = Vec::new();
    let mut line_start = 0;
    for line in text.split('\n') {
        let end = line_start + line.len();
        let mut start = line_start;
        let mut cells = 0;
        for (offset, grapheme) in line.grapheme_indices(true) {
            let at = line_start + offset;
            let length = terminal::cell_width(&terminal::safe_multiline(grapheme));
            if cells + length > width && start < at {
                rows.push(VisualRow {
                    start,
                    end: at,
                    cells,
                    soft_wrap: true,
                });
                start = at;
                cells = 0;
            }
            if length > width {
                let after = at + grapheme.len();
                rows.push(VisualRow {
                    start: at,
                    end: after,
                    cells: 1,
                    soft_wrap: after < end,
                });
                start = after;
            } else {
                cells += length;
            }
        }
        if start < end || line.is_empty() {
            rows.push(VisualRow {
                start,
                end,
                cells,
                soft_wrap: false,
            });
        }
        line_start = end + 1;
    }
    rows
}

fn visual_position(text: &str, cursor: usize, width: usize) -> (usize, usize) {
    let before = terminal::wrap(&text[..cursor], width);
    let row = before.len().saturating_sub(1);
    let column = before.last().map_or(0, |line| terminal::cell_width(line));
    if column >= width {
        (0, row + 1)
    } else {
        (column, row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_and_visual_selection_match_bun_rendered_row_targets() {
        let text = "ab雪cdxy\nZ\n12345678";
        let mut editor = Editor::tracked();
        editor.replace(text);
        editor.buffer.place(2);
        for (down, cursor, selected) in [
            (true, 8, "雪cdxy"),
            (true, 11, "雪cdxy\nZ"),
            (true, 14, "雪cdxy\nZ\n123"),
            (false, 11, "雪cdxy\nZ"),
            (false, 8, "雪cdxy"),
        ] {
            editor.select_vertical(5, down);
            assert_eq!(editor.cursor(), cursor);
            assert_eq!(&text[editor.selected_range().unwrap()], selected);
        }
        editor.select_vertical(5, false);
        assert_eq!(editor.cursor(), 2);
        assert!(editor.selected_range().is_none());
        editor.select_visual_edge(5, true);
        assert_eq!(editor.cursor(), 5);
        assert_eq!(&text[editor.selected_range().unwrap()], "雪c");
        editor.select_visual_edge(5, false);
        assert_eq!(editor.cursor(), 0);
        assert_eq!(&text[editor.selected_range().unwrap()], "ab雪");

        editor.replace("ab ");
        editor.attach(vec![clipboard::File {
            name: "staged.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        editor.insert("tail");
        editor.move_to_start();
        editor.select_vertical(5, true);
        editor.edit(Key::Backspace);
        assert!(editor.attachments().is_empty());
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.attachments()[0].bytes, [1, 2, 3]);
    }

    #[test]
    fn word_selection_reuses_bun_breaks_and_contracts_at_the_anchor() {
        let text = "abc---中文X\néclair café";
        let mut editor = Editor::tracked();
        editor.replace(text);
        editor.move_to_start();
        for (forward, expected) in [(true, "abc--"), (true, "abc---中"), (false, "abc---")] {
            editor.select_word(forward);
            assert_eq!(&text[editor.selected_range().unwrap()], expected);
        }
        editor.edit_bound(DraftEdit::Backward);
        assert_eq!(editor.cursor(), 0);
        assert!(editor.selected_range().is_none());

        editor.buffer.place("abc---中文".len());
        editor.select_word(false);
        assert_eq!(&text[editor.selected_range().unwrap()], "中文X");
        editor.select_word(true);
        assert!(editor.selected_range().is_none());

        editor.clear();
        editor.paste("one\ntwo\nthree".into(), true);
        editor.select_word(false);
        editor.edit(Key::Backspace);
        assert_eq!(editor.text(), "");
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.text(), "one\ntwo\nthree");
        assert!(editor.selected_range().is_none());
    }

    #[test]
    fn logical_and_buffer_selection_edges_match_bun_across_newlines() {
        let text = "abc\n雪xy\nend";
        let cases = [
            (4, SelectionEdge::LineStart, 3, "\n雪"),
            (7, SelectionEdge::LineStart, 4, "雪x"),
            (4, SelectionEdge::LineEnd, 9, "雪xy"),
            (9, SelectionEdge::LineEnd, 10, "\ne"),
            (4, SelectionEdge::BufferStart, 0, "abc\n雪"),
            (4, SelectionEdge::BufferEnd, 13, "雪xy\nend"),
        ];
        let mut editor = Editor::tracked();
        for (start, action, target, selected) in cases {
            editor.replace(text);
            editor.buffer.place(start);
            editor.select_edge(action);
            assert_eq!(editor.cursor(), target);
            assert_eq!(&text[editor.selected_range().unwrap()], selected);
        }
    }

    #[test]
    fn selecting_an_attachment_deletes_and_restores_the_whole_atom() {
        let mut editor = Editor::tracked();
        editor.replace("a ");
        editor.attach(vec![clipboard::File {
            name: "staged.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        editor.insert("tail");
        let marker = editor.attachment_mentions();
        editor.buffer.place("a ".len());
        editor.select_horizontal(false);
        assert_eq!(editor.selected_range(), Some(1.."a [Image 1]".len()));
        editor.edit(Key::Backspace);
        assert_eq!(editor.text(), "a tail");
        assert!(editor.attachments().is_empty());
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.text(), "a [Image 1] tail");
        assert_eq!(editor.attachment_mentions(), marker);
        assert!(editor.selected_range().is_none());
    }

    #[test]
    fn undo_redo_restores_atomic_markers_cursor_and_paste_state() {
        let mut editor = Editor::tracked();
        editor.replace("é ");
        editor.attach(vec![clipboard::File {
            name: "staged.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        let marker = editor.attachment_mentions();
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.text(), "é ");
        assert!(editor.attachments().is_empty());
        assert!(!editor.pasted);

        editor.edit_bound(DraftEdit::Redo);
        assert_eq!(editor.text(), "é [Image 1] ");
        assert_eq!(editor.attachment_mentions(), marker);
        assert_eq!(editor.attachments()[0].bytes, [1, 2, 3]);
        assert!(editor.pasted);

        editor.edit_bound(DraftEdit::DeleteLine);
        assert_eq!(editor.text(), "");
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.attachment_mentions(), marker);
        assert_eq!(editor.cursor(), "é [Image 1] ".len());
        editor.paste("one\ntwo\nthree".into(), true);
        assert!(editor.text().ends_with("one\ntwo\nthree"));
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.text(), "é [Image 1] ");
        editor.edit_bound(DraftEdit::Redo);
        editor.edit_bound(DraftEdit::Redo);
        assert!(editor.text().ends_with("one\ntwo\nthree"));

        editor.replace("replaced");
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.text(), "replaced");
        editor.edit(Key::Char('x'));
        editor.clear();
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn visual_edges_use_wrapped_logical_rows_and_never_split_a_token() {
        let mut editor = Editor::default();
        editor.insert("ab雪cd\ne\u{301}f");
        editor.buffer.place("ab".len());
        editor.move_visual_edge(5, true);
        assert_eq!(editor.cursor(), "ab雪c".len());
        editor.buffer.place("ab雪cd".len());
        editor.move_visual_edge(5, false);
        assert_eq!(editor.cursor(), "ab雪c".len());
        editor.edit_bound(DraftEdit::BufferEnd);
        editor.move_visual_edge(5, false);
        assert_eq!(editor.cursor(), "ab雪cd\n".len());

        editor.clear();
        editor.insert("hi ");
        editor.attach(vec![clipboard::File {
            name: "staged.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        editor.insert("tail");
        editor.move_to_start();
        editor.move_visual_edge(6, true);
        assert_eq!(editor.cursor(), 3);
        assert_eq!(editor.attachments().len(), 1);
    }

    #[test]
    fn bound_line_deletion_keeps_complete_graphemes_and_attachment_ranges() {
        let mut editor = Editor::default();
        editor.insert("e\u{301} 雪\n");
        editor.attach(vec![clipboard::File {
            name: "staged.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        editor.insert("\n👩‍💻");
        editor.edit_bound(DraftEdit::BufferEnd);
        editor.edit_bound(DraftEdit::DeleteLine);
        assert_eq!(editor.text(), "e\u{301} 雪\n[Image 1] ");
        assert_eq!(editor.cursor(), editor.text().len());
        assert_eq!(editor.attachment_mentions()[0]["text"], "[Image 1]");

        editor.edit_bound(DraftEdit::BufferStart);
        editor.edit_bound(DraftEdit::DeleteLine);
        assert_eq!(editor.text(), "[Image 1] ");
        assert_eq!(editor.cursor(), 0);
        assert_eq!(editor.attachment_mentions()[0]["start"], 0);
        editor.edit_bound(DraftEdit::DeleteLine);
        assert_eq!(editor.text(), "");
        assert!(editor.attachments().is_empty());
        assert!(!editor.pasted);
    }

    #[test]
    fn word_boundaries_match_bun_delimiters_scripts_and_newline_steps() {
        let mut editor = Editor::default();
        editor.insert("abc---中文X\néclair café");
        editor.buffer.place(0);
        for prefix in [
            "abc-",
            "abc---",
            "abc---中文",
            "abc---中文X\n",
            "abc---中文X\néclair ",
            "abc---中文X\néclair café",
        ] {
            editor.edit_bound(DraftEdit::Forward);
            assert_eq!(editor.cursor(), prefix.len());
        }
        for prefix in [
            "abc---中文X\néclair ",
            "abc---中文X",
            "abc---中文",
            "abc---",
        ] {
            editor.edit_bound(DraftEdit::Backward);
            assert_eq!(editor.cursor(), prefix.len());
        }
    }

    #[test]
    fn forward_word_deletion_preserves_opaque_tokens_and_graphemes() {
        let mut editor = Editor::default();
        editor.insert("e\u{301}🇩🇪👩‍💻 ");
        editor.paste("a\nb\nc".into(), true);
        editor.insert(" next");
        editor.buffer.place(0);
        editor.edit_bound(DraftEdit::DeleteForward);
        assert_eq!(editor.cursor(), 0);
        assert_eq!(editor.text(), "a\nb\nc next");
        editor.edit_bound(DraftEdit::Forward);
        assert_eq!(editor.cursor(), "a\nb\nc".len());
        editor.edit_bound(DraftEdit::Backward);
        assert_eq!(editor.cursor(), 0);
        editor.edit_bound(DraftEdit::DeleteForward);
        assert_eq!(editor.text(), " next");
    }

    #[test]
    fn word_delete_removes_compact_paste_as_one_unit() {
        let mut editor = Editor::default();
        editor.insert("before ");
        editor.paste("one\ntwo\nthree".into(), true);
        editor.edit(Key::Ctrl('w'));
        assert_eq!(editor.text(), "before ");
    }

    #[test]
    fn reference_offsets_follow_expanded_compact_paste() {
        let mut editor = Editor::default();
        editor.paste("😀\nsecond\nthird".into(), true);
        editor.reference("/repo/a.rs", "/repo", 1, 1);
        let text = editor.text();
        assert_eq!(editor.cursor(), text.len());
        let expected = "😀\nsecond\nthird".encode_utf16().count();
        assert_eq!(editor.references()[0]["mention"]["start"], expected);
    }
}
