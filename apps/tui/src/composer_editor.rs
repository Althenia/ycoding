use crate::{
    clipboard,
    editor_buffer::{Buffer, Token, word_breaks, wrap_whitespace},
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
    pasted_command: Option<String>,
    pasted_spans: Vec<Range<usize>>,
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
    pasted_command: Option<String>,
    pasted_spans: Vec<Range<usize>>,
    history: Option<EditHistory>,
    selection: Option<DraftSelection>,
    selection_column: Option<(usize, usize)>,
    pointer_window: Option<(usize, usize)>,
}

impl Clone for Editor {
    fn clone(&self) -> Self {
        Self {
            buffer: self.buffer.clone(),
            pasted: self.pasted,
            pasted_command: self.pasted_command.clone(),
            pasted_spans: self.pasted_spans.clone(),
            history: self.history.as_ref().map(|_| EditHistory::default()),
            selection: None,
            selection_column: None,
            pointer_window: self.pointer_window,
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

enum DraftSelection {
    Keyboard(usize),
    Pointer(Range<usize>),
}

pub(crate) struct PointerSelection {
    window: (usize, usize),
    text: String,
    rows: Vec<VisualRow>,
    anchor: Range<usize>,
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
            pasted_command: self.pasted_command.clone(),
            pasted_spans: self.pasted_spans.clone(),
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
            && before.pasted_command == self.pasted_command
            && before.pasted_spans == self.pasted_spans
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
        self.pasted_command = snapshot.pasted_command;
        self.pasted_spans = snapshot.pasted_spans;
    }

    pub fn clear_selection(&mut self) -> bool {
        self.selection_column = None;
        self.selection.take().is_some()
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
            .map_or_else(|| rows[current].column(&text, cursor), |(_, col)| col);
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
        let anchor = match &self.selection {
            Some(DraftSelection::Keyboard(anchor)) => *anchor,
            Some(DraftSelection::Pointer(range)) if range.start == cursor => range.end,
            Some(DraftSelection::Pointer(range)) => range.start,
            None => cursor,
        };
        self.selection = (target != anchor).then_some(DraftSelection::Keyboard(anchor));
        self.buffer.place(target);
    }

    pub fn select_all(&mut self) {
        self.selection_column = None;
        let end = self.buffer.visible().len();
        self.selection = (end > 0).then_some(DraftSelection::Keyboard(0));
        self.buffer.place(end);
    }

    fn selected_range(&self) -> Option<Range<usize>> {
        let anchor = match self.selection.as_ref()? {
            DraftSelection::Keyboard(anchor) => *anchor,
            DraftSelection::Pointer(range) => return Some(range.clone()),
        };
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
        self.replace_range(range.start, range.end, "", false);
        self.after_edit(before);
        true
    }

    fn expand_token_range(&self, mut start: usize, mut end: usize) -> (usize, usize) {
        if start < end {
            for token in &self.buffer.tokens {
                if start < token.end && end > token.start {
                    start = start.min(token.start);
                    end = end.max(token.end);
                }
            }
        }
        (start, end)
    }

    fn shift_pasted_spans(&mut self, start: usize, end: usize, inserted: usize, pasted: bool) {
        self.pointer_window = None;
        let removed = end.saturating_sub(start);
        let mut next = Vec::with_capacity(self.pasted_spans.len() + usize::from(pasted));
        for span in self.pasted_spans.drain(..) {
            if span.end <= start {
                next.push(span);
            } else if span.start >= end {
                next.push((span.start - removed + inserted)..(span.end - removed + inserted));
            } else {
                if span.start < start {
                    next.push(span.start..start);
                }
                if span.end > end {
                    next.push((start + inserted)..(span.end - removed + inserted));
                }
            }
        }
        if pasted && inserted > 0 {
            next.push(start..(start + inserted));
        }
        next.sort_by_key(|span| (span.start, span.end));
        for span in next {
            if let Some(last) = self.pasted_spans.last_mut()
                && span.start <= last.end
            {
                last.end = last.end.max(span.end);
            } else if span.start < span.end {
                self.pasted_spans.push(span);
            }
        }
        self.sync_pasted_state();
    }

    fn sync_pasted_state(&mut self) {
        self.pasted = !self.pasted_spans.is_empty()
            || self.buffer.tokens.iter().any(|token| token.file.is_some());
        if !self.pasted {
            self.pasted_command = None;
        }
    }

    fn replace_range(&mut self, start: usize, end: usize, value: &str, pasted: bool) {
        let (real_start, real_end) = self.expand_token_range(start, end);
        self.buffer.replace(start, end, value);
        self.shift_pasted_spans(real_start, real_end, value.len(), pasted);
    }

    fn insert_token_range(&mut self, start: usize, label: &str, payload: &str, pasted: bool) {
        self.buffer.insert_token(start, label, payload);
        self.shift_pasted_spans(start, start, label.len(), pasted);
    }

    fn backspace_range(&mut self) {
        let before = self.buffer.visible();
        let end = self.buffer.visible_cursor();
        self.buffer.backspace();
        let after = self.buffer.visible();
        if after.len() < before.len() {
            let start = end - (before.len() - after.len());
            self.shift_pasted_spans(start, end, 0, false);
        }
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

    fn first_row(&self, cursor: usize, width: usize, height: usize) -> usize {
        if let Some((columns, first)) = self.pointer_window
            && columns == width
            && (first..first + height).contains(&cursor)
        {
            return first;
        }
        cursor.saturating_sub(height.saturating_sub(1))
    }

    pub fn selected_columns(
        &self,
        row: usize,
        width: usize,
        height: usize,
    ) -> Option<Range<usize>> {
        let selection = self.selected_range()?;
        let text = self.buffer.visible();
        let rows = visual_rows(&text, width.max(1));
        let caret_row = visual_row_at(&rows, self.buffer.visible_cursor());
        let row = rows.get(self.first_row(caret_row, width, height) + row)?;
        let start = row.column(&text, selection.start);
        let end = row.column(&text, selection.end);
        (start < end).then_some(start..end)
    }

    pub(crate) fn clipboard_columns(
        &self,
        row: usize,
        width: usize,
        height: usize,
    ) -> Vec<Range<usize>> {
        let text = self.buffer.visible();
        let rows = visual_rows(&text, width.max(1));
        let caret_row = visual_row_at(&rows, self.buffer.visible_cursor());
        let Some(row) = rows.get(self.first_row(caret_row, width, height) + row) else {
            return Vec::new();
        };
        self.buffer
            .tokens
            .iter()
            .filter(|token| {
                token.file.is_some() || (token.reference.is_none() && token.completion.is_none())
            })
            .filter_map(|token| {
                let start = row.column(&text, token.start);
                let end = row.column(&text, token.end);
                (start < end).then_some(start..end)
            })
            .collect()
    }

    pub(crate) fn skill_columns(
        &self,
        row: usize,
        width: usize,
        height: usize,
        skills: &[serde_json::Value],
    ) -> Vec<(Range<usize>, bool)> {
        let text = self.buffer.visible();
        let rows = visual_rows(&text, width.max(1));
        let caret_row = visual_row_at(&rows, self.buffer.visible_cursor());
        let Some(row) = rows.get(self.first_row(caret_row, width, height) + row) else {
            return Vec::new();
        };
        let mut ranges = crate::completion::skill_ranges(&text, skills);
        ranges.extend(self.buffer.tokens.iter().filter_map(|token| {
            matches!(
                token.completion,
                Some(crate::completion::Kind::Skill { .. })
            )
            .then_some(token.start..token.end)
        }));
        ranges.sort_by_key(|range| (range.start, range.end));
        ranges.dedup();
        ranges
            .into_iter()
            .filter_map(|range| {
                let start = row.column(&text, range.start);
                let end = row.column(&text, range.end);
                (start < end).then_some((
                    start..end,
                    range.start >= row.start && range.start < row.end,
                ))
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.area.lines().len() == 1 && self.buffer.area.lines()[0].is_empty()
    }

    pub fn text(&self) -> String {
        self.buffer.text()
    }
    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    pub(crate) fn visible_cursor(&self) -> (String, usize) {
        (self.buffer.visible(), self.buffer.visible_cursor())
    }

    pub fn move_to_start(&mut self) {
        self.clear_selection();
        self.buffer.place(0);
    }

    pub(crate) fn append_instruction(&mut self, text: &str) -> bool {
        let visible = self.buffer.visible();
        let separator = if visible.is_empty() { "" } else { "\n" };
        let addition = format!("{separator}{text}");
        if self.text().len().saturating_add(addition.len()) > 65_536 {
            return false;
        }
        let before = self.before_edit();
        let cursor = self.buffer.visible_cursor();
        self.replace_range(visible.len(), visible.len(), &addition, false);
        if self.selection.is_some() || cursor != visible.len() {
            self.buffer.place(cursor);
        }
        self.after_edit(before);
        true
    }

    pub fn replace(&mut self, text: &str) {
        self.clear();
        self.replace_range(0, 0, text, false);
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
            self.replace_range(at, at, text, false);
        }
    }

    pub fn paste(&mut self, text: String, compact: bool) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let normalized = terminal::safe_multiline(&normalized);
        let trimmed = normalized.trim();
        let lines = trimmed.matches('\n').count() + 1;
        let before = self.before_edit();
        if !normalized.is_empty() {
            self.track_pasted_command();
            let command = self.pasted_command.clone();
            self.delete_selection();
            if compact && (lines >= 3 || trimmed.len() > 150) {
                let at = self.buffer.visible_cursor();
                self.insert_token_range(at, &format!("[Pasted ~{lines} lines]"), &normalized, true);
            } else {
                let at = self.buffer.visible_cursor();
                self.replace_range(at, at, &normalized, true);
            }
            self.pasted_command = command;
            self.sync_pasted_state();
        }
        self.after_edit(before);
    }

    fn track_pasted_command(&mut self) {
        let visible = self.buffer.visible();
        let prefix = visible.trim_start();
        let offset = visible.len() - prefix.len();
        let name = prefix.strip_prefix('/').and_then(|rest| {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            (end > 0).then_some(&rest[..end])
        });
        let boundary = name.map(|name| offset + 1 + name.len());
        let insertion = self
            .selected_range()
            .map_or(self.buffer.visible_cursor(), |range| range.start);
        if !self.pasted {
            self.pasted_command = name
                .filter(|_| boundary.is_some_and(|end| insertion >= end))
                .map(str::to_owned);
        } else if boundary.is_none_or(|end| insertion < end) {
            self.pasted_command = None;
        }
    }

    pub(crate) fn permits_command(&self, name: &str) -> bool {
        !self.pasted || self.pasted_command.as_deref() == Some(name)
    }

    pub(crate) fn attach(&mut self, files: Vec<clipboard::File>) {
        if files.is_empty() {
            return;
        }
        let before = self.before_edit();
        self.track_pasted_command();
        let command = self.pasted_command.clone();
        self.delete_selection();
        for file in files {
            let kind = if file.mime == "application/pdf" {
                "PDF"
            } else if file.mime.contains("excel") || file.mime.contains("spreadsheet") {
                "Excel"
            } else if file.mime.starts_with("image/") {
                "Image"
            } else {
                "File"
            };
            let count = self
                .buffer
                .tokens
                .iter()
                .filter(|token| {
                    token.file.as_ref().is_some_and(|file| match kind {
                        "PDF" => file.mime == "application/pdf",
                        "Excel" => file.mime.contains("excel") || file.mime.contains("spreadsheet"),
                        "Image" => file.mime.starts_with("image/"),
                        _ => true,
                    })
                })
                .count()
                + 1;
            let label = if kind == "File" {
                format!("[{}]", file.name)
            } else {
                format!("[{kind} {count}]")
            };
            let at = self.buffer.visible_cursor();
            self.insert_token_range(at, &label, &label, false);
            self.buffer
                .tokens
                .iter_mut()
                .find(|token| token.start == at)
                .unwrap()
                .file = Some(Arc::new(file));
            let at = self.buffer.visible_cursor();
            self.replace_range(at, at, " ", false);
        }
        self.pasted_command = command;
        self.sync_pasted_state();
        self.after_edit(before);
    }

    pub(crate) fn images(&self) -> Vec<Arc<clipboard::File>> {
        self.buffer
            .tokens
            .iter()
            .filter_map(|token| token.file.clone())
            .filter(|file| file.mime.starts_with("image/"))
            .collect()
    }

    pub(crate) fn remove_image(&mut self, index: usize) -> bool {
        let Some((start, end)) = self
            .buffer
            .tokens
            .iter()
            .filter(|token| {
                token
                    .file
                    .as_ref()
                    .is_some_and(|file| file.mime.starts_with("image/"))
            })
            .nth(index)
            .map(|token| (token.start, token.end))
        else {
            return false;
        };
        let before = self.before_edit();
        self.clear_selection();
        let text = self.buffer.visible();
        let end = if text[end..].starts_with(' ') {
            end + 1
        } else {
            end
        };
        self.replace_range(start, end, "", false);
        self.after_edit(before);
        true
    }

    pub(crate) fn has_attachments(&self) -> bool {
        self.buffer
            .tokens
            .iter()
            .any(|token| token.file.is_some() || token.reference.is_some())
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
        self.insert_token_range(at, &label, &label, false);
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
            let mut value = serde_json::json!({"uri":uri,"name":name,"mention":{"start":text[..start].encode_utf16().count(),"end":text[..end].encode_utf16().count(),"text":token.payload}});
            if let Some(crate::completion::Kind::File { description: Some(description), .. }) = token.completion.as_ref() {
                value["description"] = serde_json::json!(description);
            }
            value
        })).collect()
    }

    pub(crate) fn complete(&mut self, start: usize, kind: &crate::completion::Kind, drill: bool) {
        use crate::completion::Kind;
        let cursor = self.buffer.visible_cursor();
        let visible = self.buffer.visible();
        if start > cursor || !visible.is_char_boundary(start) {
            return;
        }
        let label = match kind {
            Kind::File {
                name,
                directory: true,
                ..
            } if drill => crate::completion::expand_directory(name),
            Kind::File { name, .. } => format!("@{name}"),
            Kind::Agent { id } => format!("@{id}"),
            Kind::Skill { id, .. } => format!("${id}"),
        };
        let space = !drill && !visible[cursor..].starts_with(' ');
        if self
            .text()
            .len()
            .saturating_sub(cursor - start)
            .saturating_add(label.len() + usize::from(space))
            > 65_536
        {
            return;
        }
        self.clear_selection();
        let before = self.before_edit();
        self.replace_range(start, cursor, "", false);
        if drill {
            self.replace_range(start, start, &label, false);
        } else {
            self.insert_token_range(start, &label, &label, false);
            if let Some(token) = self
                .buffer
                .tokens
                .iter_mut()
                .find(|token| token.start == start)
            {
                token.completion = Some(kind.clone());
                if let Kind::File { uri, name, .. } = kind {
                    token.reference = Some((uri.clone(), name.clone()));
                }
            }
            if space {
                self.insert_text(" ");
            }
        }
        self.after_edit(before);
    }

    pub(crate) fn completed_agents(&self) -> Vec<serde_json::Value> {
        let text = self.text();
        self.buffer.tokens.iter().filter_map(|token| {
            let crate::completion::Kind::Agent { id } = token.completion.as_ref()? else { return None };
            let start = self.token_offset(token.start);
            let end = start + token.payload.len();
            Some(serde_json::json!({"name":id,"mention":{"start":text[..start].encode_utf16().count(),"end":text[..end].encode_utf16().count(),"text":token.payload}}))
        }).collect()
    }

    pub(crate) fn completed_skills(&self) -> Vec<serde_json::Value> {
        self.buffer
            .tokens
            .iter()
            .filter_map(|token| {
                let crate::completion::Kind::Skill { id, name } = token.completion.as_ref()? else {
                    return None;
                };
                Some(serde_json::json!({"id":id,"name":name}))
            })
            .collect()
    }

    pub(crate) fn place_cursor(&mut self, row: usize, col: usize, width: usize, height: usize) {
        self.clear_selection();
        let text = self.buffer.visible();
        let rows = visual_rows(&text, width.max(1));
        let absolute = visual_row_at(&rows, self.buffer.visible_cursor());
        let target = self.first_row(absolute, width, height) + row;
        if let Some(row) = rows.get(target) {
            let at = row.offset(&text, col);
            let snapped = self
                .buffer
                .tokens
                .iter()
                .find(|token| token.start < at && at < token.end)
                .map_or(at, |token| {
                    if (at - token.start) * 2 < token.end - token.start {
                        token.start
                    } else {
                        token.end
                    }
                });
            self.buffer.place(snapped);
        }
    }

    pub(crate) fn capture_pointer(
        &self,
        row: usize,
        col: usize,
        width: usize,
        height: usize,
    ) -> Option<PointerSelection> {
        let text = self.buffer.visible();
        let rows = visual_rows(&text, width);
        let first = self.first_row(
            visual_row_at(&rows, self.buffer.visible_cursor()),
            width,
            height,
        );
        let rows = &rows[first..];
        let anchor = self.pointer_cell(&text, *rows.get(row)?, col);
        Some(PointerSelection {
            window: (width, first),
            text,
            rows: rows.iter().take(height).copied().collect(),
            anchor,
        })
    }

    pub(crate) fn select_pointer(
        &mut self,
        pointer: &PointerSelection,
        row: usize,
        col: usize,
        released: bool,
    ) {
        if self.buffer.visible() != pointer.text {
            return;
        }
        let Some(row) = pointer.rows.get(row) else {
            return;
        };
        let target = self.pointer_cell(&pointer.text, *row, col);
        let range = pointer.anchor.start.min(target.start)..pointer.anchor.end.max(target.end);
        self.selection_column = None;
        if released {
            self.pointer_window = Some(pointer.window);
            self.buffer.place(if target.start < pointer.anchor.start {
                range.start
            } else {
                range.end
            });
        }
        self.selection = (!range.is_empty()).then_some(DraftSelection::Pointer(range));
    }

    fn pointer_cell(&self, text: &str, row: VisualRow, col: usize) -> Range<usize> {
        let at = row.offset(text, col);
        let start = self.snap_visual_target(at, false);
        let end = if at == row.end {
            at
        } else {
            self.buffer.step(text, at, true)
        };
        start..self.snap_visual_target(end, true)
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
        let text = self.buffer.visible();
        let rows = visual_rows(&text, width.max(1));
        let row = rows[visual_row_at(&rows, self.buffer.visible_cursor())];
        let target = if end { row.end } else { row.start };
        let target = self
            .buffer
            .tokens
            .iter()
            .find(|token| token.start < target && target < token.end)
            .map_or(target, |token| if end { token.start } else { token.end });
        self.buffer.place(target);
    }

    pub(crate) fn move_history_vertical(&mut self, width: usize, down: bool) -> bool {
        let text = self.buffer.visible();
        let cursor = self.buffer.visible_cursor();
        if (down && cursor == text.len()) || (!down && cursor == 0) {
            return false;
        }
        let rows = visual_rows(&text, width.max(1));
        let current = visual_row_at(&rows, cursor);
        let target = if down {
            rows.get(current + 1)
        } else {
            current.checked_sub(1).and_then(|at| rows.get(at))
        };
        let offset = target.map_or(if down { text.len() } else { 0 }, |row| {
            row.offset(&text, rows[current].column(&text, cursor))
        });
        let offset = self.snap_visual_target(offset, down);
        self.clear_selection();
        self.buffer.place(offset);
        true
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
                    self.replace_range(start, end, "", false);
                }
            }
            DraftEdit::Forward | DraftEdit::Backward | DraftEdit::DeleteForward => {
                self.edit_word(&text, action);
            }
            DraftEdit::Undo | DraftEdit::Redo => unreachable!(),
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
                self.replace_range(cursor, target, "", false);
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
            Key::Backspace => self.backspace_range(),
            Key::Delete => {
                self.replace_range(cursor, self.buffer.step(&text, cursor, true), "", false)
            }
            Key::Ctrl('u') => self.replace_range(
                text[..cursor].rfind('\n').map_or(0, |at| at + 1),
                cursor,
                "",
                false,
            ),
            Key::Ctrl('k') => self.replace_range(
                cursor,
                text[cursor..]
                    .find('\n')
                    .map_or(text.len(), |at| cursor + at),
                "",
                false,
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
                self.replace_range(line + start, cursor, "", false);
            }
            _ => {}
        }
        self.after_edit(before);
    }

    pub fn view(&self, width: usize, height: usize) -> (Vec<String>, (usize, usize)) {
        let display = self.buffer.visible();
        let cursor = self.buffer.visible_cursor();
        let rows = visual_rows(&display, width.max(1));
        let row = visual_row_at(&rows, cursor);
        let column = rows[row].column(&display, cursor);
        let first = self.first_row(row, width, height);
        (
            rows[first..]
                .iter()
                .take(height)
                .map(|row| row.render(&display))
                .collect(),
            (column, row - first),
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
    fn column(self, text: &str, cursor: usize) -> usize {
        let cursor = cursor.clamp(self.start, self.end);
        terminal::cell_width(&terminal::safe_multiline(&text[self.start..cursor])).min(self.cells)
    }

    fn render(self, text: &str) -> String {
        let value = terminal::safe_multiline(&text[self.start..self.end]);
        if terminal::cell_width(&value) > self.cells {
            "…".into()
        } else {
            value
        }
    }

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
        let first_row = rows.len();
        let line_end = line_start + line.len();
        let mut row = VisualRow {
            start: line_start,
            end: line_start,
            cells: 0,
            soft_wrap: true,
        };
        let mut word_start = 0;
        let mut has_word = false;
        for (start, end, _) in
            word_breaks(line).chain(std::iter::once((line.len(), line.len(), false)))
        {
            let whitespace = start < end && wrap_whitespace(&line[start..end]);
            let word_end = if whitespace { start } else { end };
            if word_start < word_end {
                let word = &line[word_start..word_end];
                let cells = terminal::cell_width(&terminal::safe_multiline(word));
                let at = line_start + word_start;
                if row.start < row.end && row.cells + cells > width {
                    finish_visual_row(&mut rows, &mut row, at);
                }
                if cells <= width {
                    row.cells += cells;
                    row.end = line_start + word_end;
                } else {
                    for (offset, grapheme) in word.grapheme_indices(true) {
                        let at = at + offset;
                        let cells = terminal::cell_width(&terminal::safe_multiline(grapheme));
                        if row.start < row.end && row.cells + cells > width {
                            finish_visual_row(&mut rows, &mut row, at);
                        }
                        row.cells += if cells > width { 1 } else { cells };
                        row.end = at + grapheme.len();
                        if cells > width {
                            let next = row.end;
                            finish_visual_row(&mut rows, &mut row, next);
                        }
                    }
                }
                has_word = true;
            }
            if whitespace {
                let cells = terminal::cell_width(&terminal::safe_multiline(&line[start..end]));
                let next = line_start + end;
                if row.cells + cells > width {
                    finish_visual_row(&mut rows, &mut row, line_start + start);
                }
                if has_word && row.start == row.end {
                    row.start = next;
                    row.end = next;
                } else {
                    row.cells += cells.min(width);
                    row.end = next;
                }
            }
            word_start = end;
        }
        if row.start < row.end || first_row == rows.len() {
            rows.push(row);
        }
        rows.last_mut().unwrap().soft_wrap = false;
        line_start = line_end + 1;
    }
    rows
}

fn finish_visual_row(rows: &mut Vec<VisualRow>, row: &mut VisualRow, next: usize) {
    if row.start < row.end {
        rows.push(*row);
    }
    row.start = next;
    row.end = next;
    row.cells = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_an_image_attachment_drops_its_marker_and_keeps_the_rest() {
        let mut editor = Editor::tracked();
        editor.insert("look ");
        editor.attach(vec![
            clipboard::File {
                name: "one.png".into(),
                mime: "image/png",
                bytes: vec![1],
            },
            clipboard::File {
                name: "two.png".into(),
                mime: "image/png",
                bytes: vec![2],
            },
        ]);
        editor.insert("now");
        assert_eq!(editor.images().len(), 2);
        assert!(editor.remove_image(0));
        assert_eq!(editor.text(), "look [Image 2] now");
        assert_eq!(editor.images()[0].name, "two.png");
        assert!(!editor.remove_image(1));
        editor.edit_bound(DraftEdit::Undo);
        assert_eq!(editor.images().len(), 2);
    }

    #[test]
    fn large_paste_and_multiple_attachments_remain_in_draft() {
        let mut editor = Editor::default();
        let text = "x".repeat(70_000);
        editor.paste(text.clone(), true);
        assert!(editor.text() == text);
        let files = vec![
            clipboard::File {
                name: "a.pdf".into(),
                mime: "application/pdf",
                bytes: vec![1; 50_000],
            },
            clipboard::File {
                name: "b.pdf".into(),
                mime: "application/pdf",
                bytes: vec![2; 50_000],
            },
        ];
        editor.attach(files.clone());
        assert_eq!(editor.attachments(), files);
        assert!(editor.text().starts_with(&text));
        let mut restored = Editor::default();
        restored.replace(&text);
        assert!(restored.text() == text);
    }

    #[test]
    fn word_wrapped_rows_match_bun_and_share_selection_hit_testing() {
        for (text, width, expected) in [
            ("abc de  xyz", 5, vec!["abc ", "de  ", "xyz"]),
            ("abcde   xyz", 5, vec!["abcde", "xyz"]),
            ("  abcde xyz", 5, vec!["  ", "abcde", "xyz"]),
            ("ab雪cdxy", 5, vec!["ab雪", "cdxy"]),
            ("ab　cd", 5, vec!["ab　", "cd"]),
            ("ab-xyz", 5, vec!["ab-", "xyz"]),
            (
                "e\u{301}e\u{301} blue",
                5,
                vec!["e\u{301}e\u{301} ", "blue"],
            ),
            ("abcde   ", 5, vec!["abcde"]),
            ("abcde\nZ", 5, vec!["abcde", "Z"]),
        ] {
            let mut editor = Editor::tracked();
            editor.replace(text);
            assert_eq!(editor.view(width, 8).0, expected, "{text}");
        }

        let mut editor = Editor::tracked();
        editor.replace("abcde   xyz");
        editor.place_cursor(1, 1, 5, 8);
        assert_eq!(editor.cursor(), 9);
        editor.select_visual_edge(5, false);
        assert_eq!(editor.cursor(), 8);
        assert_eq!(editor.selected_columns(0, 5, 8), None);
        assert_eq!(editor.selected_columns(1, 5, 8), Some(0..2));

        editor.replace("ab ");
        editor.attach(vec![clipboard::File {
            name: "staged.png".into(),
            mime: "image/png",
            bytes: vec![1],
        }]);
        editor.insert("tail");
        assert_eq!(editor.view(5, 8).0, ["ab [", "Image", "1] ", "tail"]);
        editor.place_cursor(1, 0, 5, 8);
        assert_eq!(editor.cursor(), "ab ".len());
        editor.select_vertical(5, true);
        assert_eq!(editor.cursor(), "ab [Image 1]".len());
        for (row, columns) in [(0, 3..4), (1, 0..5), (2, 0..3)] {
            assert_eq!(editor.selected_columns(row, 5, 8), Some(columns));
        }
        assert_eq!(editor.attachments().len(), 1);
    }

    #[test]
    fn vertical_and_visual_selection_match_bun_rendered_row_targets() {
        let text = "ab雪cdxy\nZ\n12345678";
        let mut editor = Editor::tracked();
        editor.replace(text);
        editor.buffer.place(2);
        for (down, cursor, selected) in [
            (true, 7, "雪cdx"),
            (true, 11, "雪cdxy\nZ"),
            (true, 14, "雪cdxy\nZ\n123"),
            (false, 11, "雪cdxy\nZ"),
            (false, 7, "雪cdx"),
        ] {
            editor.select_vertical(5, down);
            assert_eq!(editor.cursor(), cursor);
            assert_eq!(&text[editor.selected_range().unwrap()], selected);
        }
        editor.select_vertical(5, false);
        assert_eq!(editor.cursor(), 2);
        assert!(editor.selected_range().is_none());
        editor.select_visual_edge(5, true);
        assert_eq!(editor.cursor(), 2);
        assert!(editor.selected_range().is_none());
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
    fn command_prefix_provenance_survives_undo_and_rejects_pasted_names() {
        let mut editor = Editor::tracked();
        editor.paste("/tools:review body".into(), false);
        assert!(!editor.permits_command("tools:review"));
        editor.clear();
        editor.insert("/tools:");
        editor.paste("review body".into(), false);
        assert!(!editor.permits_command("tools:review"));
        editor.clear();
        editor.insert("/tools:review ");
        editor.paste("first\n\nsecond".into(), true);
        assert!(editor.permits_command("tools:review"));
        editor.edit_bound(DraftEdit::Undo);
        editor.edit_bound(DraftEdit::Redo);
        assert!(editor.permits_command("tools:review"));
        editor.buffer.place(1);
        editor.paste("tools:".into(), false);
        assert!(!editor.permits_command("tools:review"));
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
        assert_eq!(editor.cursor(), "ab雪".len());
        editor.buffer.place("ab雪cd".len());
        editor.move_visual_edge(5, false);
        assert_eq!(editor.cursor(), "ab雪".len());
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
    fn pasted_flag_clears_when_pasted_content_is_edited_away() {
        let mut editor = Editor::tracked();
        editor.paste(String::new(), false);
        assert!(!editor.pasted);

        editor.clear();
        editor.insert("/");
        editor.paste("foo".into(), false);
        assert!(editor.pasted);
        for _ in 0..3 {
            editor.edit(Key::Backspace);
        }
        assert_eq!(editor.text(), "/");
        assert!(!editor.pasted);
        editor.insert("new");
        assert!(editor.permits_command("new"));

        editor.clear();
        editor.insert("/review ");
        editor.paste("body".into(), false);
        assert!(editor.permits_command("review"));
        editor.edit(Key::Ctrl('w'));
        assert_eq!(editor.text(), "/review ");
        assert!(!editor.pasted);
        editor.edit_bound(DraftEdit::Undo);
        assert!(editor.pasted);
        editor.edit_bound(DraftEdit::Redo);
        assert!(!editor.pasted);

        editor.clear();
        editor.insert("/new ");
        editor.attach(vec![clipboard::File {
            name: "shot.png".into(),
            mime: "image/png",
            bytes: vec![1],
        }]);
        assert!(editor.pasted);
        assert!(editor.remove_image(0));
        assert_eq!(editor.text(), "/new ");
        assert!(!editor.pasted);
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

    #[test]
    fn clipboard_columns_follow_wrapping_without_marking_reference_tokens() {
        let mut editor = Editor::tracked();
        editor.insert("ab ");
        editor.attach(vec![clipboard::File {
            name: "image.png".into(),
            mime: "image/png",
            bytes: vec![1],
        }]);
        editor.reference("/repo/a.rs", "/repo", 1, 1);
        editor.move_to_start();
        assert_eq!(editor.clipboard_columns(0, 5, 8), vec![3..4]);
        assert_eq!(editor.clipboard_columns(1, 5, 8), vec![0..5]);
        assert_eq!(editor.clipboard_columns(2, 5, 8), vec![0..2]);
        assert!(editor.clipboard_columns(3, 5, 8).is_empty());
    }

    #[test]
    fn skill_columns_track_a_token_split_across_visual_rows() {
        let mut editor = Editor::tracked();
        editor.insert("$longskill");
        let skills = [serde_json::json!({"id":"longskill","name":"Long skill"})];
        let (rows, caret) = editor.view(5, 8);
        assert_eq!(rows.concat(), "$longskill");
        assert_eq!(caret, (5, 1));
        assert_eq!(editor.skill_columns(0, 5, 8, &skills), vec![(0..5, true)]);
        assert_eq!(editor.skill_columns(1, 5, 8, &skills), vec![(0..5, false)]);
        assert_eq!(editor.text(), "$longskill");
    }

    #[test]
    fn history_keys_move_through_visual_rows_before_history_boundary() {
        let mut editor = Editor::tracked();
        editor.insert("abcdefghi");
        assert!(editor.move_history_vertical(5, false));
        assert_eq!(editor.cursor(), 4);
        assert!(editor.move_history_vertical(5, false));
        assert_eq!(editor.cursor(), 0);
        assert!(!editor.move_history_vertical(5, false));
        assert!(editor.move_history_vertical(5, true));
        assert_eq!(editor.cursor(), 5);
        assert!(editor.move_history_vertical(5, true));
        assert_eq!(editor.cursor(), 9);
        assert!(!editor.move_history_vertical(5, true));
    }
}
