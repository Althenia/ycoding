use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

fn ascii_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn cjk_word(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11ff
            | 0x3040..=0x30ff
            | 0x3130..=0x318f
            | 0x31f0..=0x31ff
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xa960..=0xa97f
            | 0xac00..=0xd7af
            | 0xd7b0..=0xd7ff
            | 0xf900..=0xfaff
            | 0xff66..=0xff9d
            | 0x20000..=0x2a6df
            | 0x2a700..=0x2ebef
            | 0x2ebf0..=0x2ee5d
            | 0x2f800..=0x2fa1f
    )
}

fn word_separator(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t'
            | '-'
            | '/'
            | '\\'
            | '.'
            | ','
            | ';'
            | ':'
            | '!'
            | '?'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
    ) || matches!(
        ch as u32,
        0x00a0 | 0x00ad | 0x1680 | 0x2000..=0x200b | 0x2010 | 0x202f | 0x205f
            | 0x3000..=0x3002 | 0xff01 | 0xff0c | 0xff1a | 0xff1f
    )
}

pub(crate) fn wrap_whitespace(grapheme: &str) -> bool {
    grapheme.chars().all(|ch| {
        matches!(ch, ' ' | '\t')
            || matches!(
                ch as u32,
                0x00a0 | 0x1680 | 0x2000..=0x200b | 0x202f | 0x205f | 0x3000
            )
    })
}

pub(crate) fn word_breaks(text: &str) -> impl Iterator<Item = (usize, usize, bool)> + '_ {
    let mut clusters = text.grapheme_indices(true).peekable();
    std::iter::from_fn(move || {
        loop {
            let (start, cluster) = clusters.next()?;
            let current = cluster.chars().next()?;
            let next = clusters
                .peek()
                .and_then(|(_, cluster)| cluster.chars().next());
            let transition = next.is_some_and(|next| {
                (ascii_word(current) && cjk_word(next)) || (cjk_word(current) && ascii_word(next))
            });
            if transition || cluster.chars().any(word_separator) {
                return Some((start, start + cluster.len(), transition));
            }
        }
    })
}

#[derive(Clone, PartialEq)]
pub(crate) struct Token {
    pub start: usize,
    pub end: usize,
    pub payload: String,
    pub file: Option<Arc<crate::clipboard::File>>,
    pub reference: Option<(String, String)>,
    pub completion: Option<crate::completion::Kind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AtomicRange {
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct TextArea {
    lines: Vec<String>,
    cursor: (usize, usize),
    selection: Option<(usize, usize)>,
    atomic: Vec<AtomicRange>,
}

impl Default for TextArea {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl TextArea {
    pub fn new(mut lines: Vec<String>) -> Self {
        if lines.is_empty() {
            lines.push(String::new());
        }
        Self {
            lines,
            cursor: (0, 0),
            selection: None,
            atomic: Vec::new(),
        }
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn cursor(&self) -> (usize, usize) {
        self.cursor
    }

    pub fn start_selection(&mut self) {
        self.selection = Some(self.cursor);
    }

    pub fn jump(&mut self, row: usize, col: usize) {
        let row = row.min(self.lines.len() - 1);
        let col = col.min(self.lines[row].chars().count());
        self.cursor = self.forward((row, col));
    }

    pub fn set_atomic_ranges(&mut self, mut ranges: Vec<AtomicRange>) {
        ranges.sort_by_key(|range| (range.row, range.start_col));
        for range in &ranges {
            assert!(
                range.start_col < range.end_col
                    && range.row < self.lines.len()
                    && range.end_col <= self.lines[range.row].chars().count(),
                "invalid atomic range: {range:?}"
            );
        }
        for pair in ranges.windows(2) {
            assert!(
                pair[0].row != pair[1].row || pair[0].end_col <= pair[1].start_col,
                "overlapping atomic ranges: {pair:?}"
            );
        }
        self.atomic = ranges;
        self.cursor = self.forward(self.cursor);
        if let Some(start) = self.selection {
            let start = self
                .inside(start)
                .map_or(start, |range| (range.row, range.start_col));
            self.selection = (start != self.cursor).then_some(start);
        }
    }

    pub fn clear_atomic_ranges(&mut self) {
        self.atomic.clear();
    }

    pub fn insert_str(&mut self, text: &str) {
        self.delete_selection();
        self.cursor = self.forward(self.cursor);
        let pieces: Vec<&str> = text
            .split('\n')
            .map(|piece| piece.strip_suffix('\r').unwrap_or(piece))
            .collect();
        let (row, col) = self.cursor;
        let at = self.offset(row, col);
        let [.., last] = pieces.as_slice() else {
            return;
        };
        if pieces.len() == 1 {
            if last.is_empty() {
                return;
            }
            self.lines[row].insert_str(at, last);
            self.cursor.1 += last.chars().count();
        } else {
            let tail = self.lines[row].split_off(at);
            self.lines[row].push_str(pieces[0]);
            let inserted = pieces[1..]
                .iter()
                .enumerate()
                .map(|(index, piece)| {
                    if index == pieces.len() - 2 {
                        format!("{piece}{tail}")
                    } else {
                        (*piece).to_owned()
                    }
                })
                .collect::<Vec<_>>();
            self.lines.splice(row + 1..row + 1, inserted);
            self.cursor = (row + pieces.len() - 1, last.chars().count());
        }
        self.atomic.clear();
    }

    pub fn delete_char(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        let (row, col) = self.cursor;
        if let Some(range) = self
            .atomic
            .iter()
            .copied()
            .find(|range| range.row == row && range.start_col < col && col <= range.end_col)
        {
            self.selection = None;
            self.delete_range((range.row, range.start_col), (range.row, range.end_col));
            return true;
        }
        if col == 0 {
            if row == 0 {
                return false;
            }
            let line = self.lines.remove(row);
            let previous = &mut self.lines[row - 1];
            self.cursor = (row - 1, previous.chars().count());
            previous.push_str(&line);
            self.atomic.clear();
            return true;
        }
        let line = &mut self.lines[row];
        let Some((offset, _)) = line.char_indices().nth(col - 1) else {
            return false;
        };
        line.remove(offset);
        self.cursor.1 -= 1;
        self.atomic.clear();
        true
    }

    fn inside(&self, (row, col): (usize, usize)) -> Option<AtomicRange> {
        self.atomic
            .iter()
            .copied()
            .find(|range| range.row == row && range.start_col < col && col < range.end_col)
    }

    fn forward(&self, cursor: (usize, usize)) -> (usize, usize) {
        self.inside(cursor)
            .map_or(cursor, |range| (range.row, range.end_col))
    }

    fn offset(&self, row: usize, col: usize) -> usize {
        let line = &self.lines[row];
        line.char_indices()
            .nth(col)
            .map_or(line.len(), |(at, _)| at)
    }

    fn delete_selection(&mut self) -> bool {
        let Some(anchor) = self.selection.take() else {
            return false;
        };
        let cursor = self.cursor;
        let anchor_key = (anchor.0, self.offset(anchor.0, anchor.1));
        let cursor_key = (cursor.0, self.offset(cursor.0, cursor.1));
        match anchor_key.cmp(&cursor_key) {
            std::cmp::Ordering::Less => self.delete_range(anchor, cursor),
            std::cmp::Ordering::Equal => return false,
            std::cmp::Ordering::Greater => self.delete_range(cursor, anchor),
        }
        true
    }

    fn delete_range(&mut self, start: (usize, usize), end: (usize, usize)) {
        let (mut start_col, mut end_col) = (start.1, end.1);
        let on = |row: usize| self.atomic.iter().filter(move |range| range.row == row);
        if start.0 == end.0 {
            for range in on(start.0) {
                if range.start_col < end_col && start_col < range.end_col {
                    start_col = start_col.min(range.start_col);
                    end_col = end_col.max(range.end_col);
                }
            }
        } else {
            for range in on(start.0) {
                if start_col < range.end_col {
                    start_col = start_col.min(range.start_col);
                }
            }
            for range in on(end.0) {
                if range.start_col < end_col {
                    end_col = end_col.max(range.end_col);
                }
            }
        }
        let start_at = self.offset(start.0, start_col);
        let end_at = self.offset(end.0, end_col);
        self.cursor = (start.0, start_col);
        if start.0 == end.0 {
            self.lines[start.0].drain(start_at..end_at);
        } else {
            self.lines[start.0].truncate(start_at);
            self.lines.drain(start.0 + 1..end.0);
            if start.0 + 1 < self.lines.len() {
                let last = self.lines.remove(start.0 + 1);
                self.lines[start.0].push_str(&last[end_at..]);
            }
        }
        self.atomic.clear();
    }
}

#[derive(Clone, Default)]
pub(crate) struct Buffer {
    pub area: Box<TextArea>,
    pub tokens: Vec<Token>,
}

impl Buffer {
    pub fn restore(&mut self, text: &str, cursor: usize, tokens: Vec<Token>) {
        *self.area = TextArea::new(text.split('\n').map(str::to_owned).collect());
        self.tokens = tokens;
        self.ranges();
        self.place(cursor);
    }

    pub fn visible(&self) -> String {
        self.area.lines().join("\n")
    }

    pub fn text(&self) -> String {
        let visible = self.visible();
        let mut result = String::new();
        let mut at = 0;
        for token in &self.tokens {
            result.push_str(&visible[at..token.start]);
            result.push_str(&token.payload);
            at = token.end;
        }
        result.push_str(&visible[at..]);
        result
    }

    pub fn visible_cursor(&self) -> usize {
        let (row, col) = self.area.cursor();
        let before: usize = self
            .area
            .lines()
            .iter()
            .take(row)
            .map(|line| line.len() + 1)
            .sum();
        let offset = self.area.lines()[row]
            .char_indices()
            .nth(col)
            .map_or(self.area.lines()[row].len(), |(offset, _)| offset);
        before + offset
    }

    pub fn cursor(&self) -> usize {
        let visible_offset = self.visible_cursor();
        let mut result = visible_offset;
        for token in self
            .tokens
            .iter()
            .filter(|token| token.end <= visible_offset)
        {
            result = result - (token.end - token.start) + token.payload.len();
        }
        result
    }

    pub fn step(&self, text: &str, cursor: usize, right: bool) -> usize {
        if right {
            self.tokens
                .iter()
                .find(|token| token.start == cursor)
                .map_or_else(
                    || cursor + text[cursor..].graphemes(true).next().map_or(0, str::len),
                    |token| token.end,
                )
        } else {
            self.tokens
                .iter()
                .find(|token| token.end == cursor)
                .map_or_else(
                    || {
                        text[..cursor]
                            .grapheme_indices(true)
                            .next_back()
                            .map_or(0, |(at, _)| at)
                    },
                    |token| token.start,
                )
        }
    }

    pub fn word_boundary(&self, text: &str, cursor: usize, forward: bool) -> usize {
        let line_start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
        let line_end = text[cursor..]
            .find('\n')
            .map_or(text.len(), |at| cursor + at);
        if forward {
            let token = self.tokens.iter().find(|token| token.start >= cursor);
            if let Some(token) = token.filter(|token| token.start == cursor) {
                return token.end;
            }
            let end = token.map_or(line_end, |token| token.start.min(line_end));
            // OpenTUI skips a separator under the cursor. Script transitions
            // may advance from the cluster under the cursor.
            return word_breaks(&text[line_start..end])
                .find(|&(start, _, transition)| {
                    start + line_start > cursor || (transition && start + line_start == cursor)
                })
                .map_or_else(
                    || {
                        if end < line_end {
                            end
                        } else {
                            (line_end + 1).min(text.len())
                        }
                    },
                    |(_, end, _)| line_start + end,
                );
        }
        let token = self.tokens.iter().rev().find(|token| token.end <= cursor);
        if let Some(token) = token.filter(|token| token.end == cursor) {
            return token.start;
        }
        let start = token.map_or(line_start, |token| token.end.max(line_start));
        word_breaks(&text[start..cursor])
            .filter(|&(_, end, _)| start + end < cursor)
            .last()
            .map_or_else(
                || {
                    if start > line_start {
                        start
                    } else {
                        line_start.saturating_sub(1)
                    }
                },
                |(_, end, _)| start + end,
            )
    }

    pub fn place(&mut self, visible_offset: usize) {
        let text = self.visible();
        let prefix = &text[..visible_offset];
        let row = prefix.bytes().filter(|byte| *byte == b'\n').count();
        let col = prefix
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count();
        self.area.jump(row, col);
    }

    pub fn ranges(&mut self) {
        let mut ranges = Vec::new();
        let mut base = 0;
        for (row, line) in self.area.lines().iter().enumerate() {
            for (offset, grapheme) in line.grapheme_indices(true) {
                let start = base + offset;
                if self
                    .tokens
                    .iter()
                    .any(|token| token.start <= start && start < token.end)
                {
                    continue;
                }
                let length = grapheme.chars().count();
                if length > 1 {
                    let col = line[..offset].chars().count();
                    ranges.push(AtomicRange {
                        row,
                        start_col: col,
                        end_col: col + length,
                    });
                }
            }
            for token in self
                .tokens
                .iter()
                .filter(|token| token.start >= base && token.end <= base + line.len())
            {
                let start_col = line[..token.start - base].chars().count();
                let end_col = line[..token.end - base].chars().count();
                ranges.push(AtomicRange {
                    row,
                    start_col,
                    end_col,
                });
            }
            base += line.len() + 1;
        }
        self.area.set_atomic_ranges(ranges);
    }

    pub fn replace(&mut self, start: usize, end: usize, value: &str) {
        let (mut start, mut end) = (start, end);
        if start < end {
            for token in &self.tokens {
                if start < token.end && end > token.start {
                    start = start.min(token.start);
                    end = end.max(token.end);
                }
            }
        }
        self.area.clear_atomic_ranges();
        self.place(start);
        if start != end {
            self.area.start_selection();
            self.place(end);
        }
        self.area.insert_str(value);
        self.tokens.retain_mut(|token| {
            if end <= token.start {
                token.start = token.start - (end - start) + value.len();
                token.end = token.end - (end - start) + value.len();
                true
            } else {
                start >= token.end
            }
        });
        self.ranges();
    }

    pub fn insert_token(&mut self, start: usize, label: &str, payload: &str) {
        self.replace(start, start, label);
        self.tokens.push(Token {
            start,
            end: start + label.len(),
            payload: payload.into(),
            file: None,
            reference: None,
            completion: None,
        });
        self.tokens.sort_by_key(|token| token.start);
        self.ranges();
    }

    pub fn backspace(&mut self) {
        let before = self.visible();
        let end = self.visible_cursor();
        if !self.area.delete_char() {
            return;
        }
        let after = self.visible();
        let start = end - (before.len() - after.len());
        self.tokens.retain_mut(|token| {
            if end <= token.start {
                token.start -= end - start;
                token.end -= end - start;
                true
            } else {
                start >= token.end
            }
        });
        self.ranges();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_multiline_tokens_expand_and_keep_offsets_after_edits() {
        let mut buffer = Buffer::default();
        buffer.replace(0, 0, "a界z");
        buffer.insert_token(1, "[Pasted ~3 lines]", "one\ntwo\nthree");
        assert_eq!(buffer.visible(), "a[Pasted ~3 lines]界z");
        assert_eq!(buffer.text(), "aone\ntwo\nthree界z");
        assert_eq!(buffer.cursor(), "aone\ntwo\nthree".len());
        buffer.replace(0, 1, "😀");
        assert_eq!(buffer.text(), "😀one\ntwo\nthree界z");
        buffer.replace("😀".len(), "😀[Pasted ~3 lines]".len(), "");
        assert_eq!(buffer.text(), "😀界z");
    }

    #[test]
    fn grapheme_and_token_ranges_are_indivisible() {
        let mut buffer = Buffer::default();
        buffer.replace(0, 0, "e\u{301}x");
        buffer.place("e\u{301}".len());
        buffer.backspace();
        assert_eq!(buffer.visible(), "x");
        buffer.insert_token(0, "[Pasted ~3 lines]", "a\nb\nc");
        buffer.place("[Pasted ~3 lines]".len());
        buffer.backspace();
        assert_eq!(buffer.visible(), "x");
        assert_eq!(buffer.text(), "x");
    }

    #[test]
    fn deleting_identical_text_before_a_token_preserves_its_payload() {
        let mut buffer = Buffer::default();
        buffer.replace(0, 0, "aa");
        buffer.insert_token(2, "[Pasted ~3 lines]", "a\nb\nc");
        buffer.place(1);
        buffer.backspace();
        assert_eq!(buffer.text(), "aa\nb\nc");
    }

    fn area(lines: &[&str]) -> TextArea {
        TextArea::new(lines.iter().map(|line| (*line).to_owned()).collect())
    }

    fn range(row: usize, start_col: usize, end_col: usize) -> AtomicRange {
        AtomicRange {
            row,
            start_col,
            end_col,
        }
    }

    #[test]
    fn jump_clamps_to_the_last_row_and_line_end() {
        let mut area = area(&["ab", "cdef"]);
        area.jump(9, 9);
        assert_eq!(area.cursor(), (1, 4));
        area.jump(0, 9);
        assert_eq!(area.cursor(), (0, 2));
        area.jump(1, 1);
        assert_eq!(area.cursor(), (1, 1));
    }

    #[test]
    fn jump_inside_an_atomic_range_lands_on_its_end() {
        let mut area = area(&["ab[tok]cd"]);
        area.set_atomic_ranges(vec![range(0, 2, 7)]);
        area.jump(0, 4);
        assert_eq!(area.cursor(), (0, 7));
        area.jump(0, 2);
        assert_eq!(area.cursor(), (0, 2));
        area.jump(0, 7);
        assert_eq!(area.cursor(), (0, 7));
    }

    #[test]
    fn setting_ranges_moves_the_cursor_forward_and_the_anchor_backward() {
        let mut area = area(&["ab[tok]cd"]);
        area.jump(0, 3);
        area.start_selection();
        area.jump(0, 5);
        area.set_atomic_ranges(vec![range(0, 2, 7)]);
        assert_eq!(area.cursor(), (0, 7));
        area.insert_str("X");
        assert_eq!(area.lines(), ["abXcd"]);
        assert_eq!(area.cursor(), (0, 3));
    }

    #[test]
    fn backspace_after_an_atomic_range_deletes_it_whole() {
        let mut area = area(&["ab[tok]cd"]);
        area.set_atomic_ranges(vec![range(0, 2, 7)]);
        area.jump(0, 7);
        assert!(area.delete_char());
        assert_eq!(area.lines(), ["abcd"]);
        assert_eq!(area.cursor(), (0, 2));
        assert!(area.delete_char());
        assert_eq!(area.lines(), ["acd"]);
        assert_eq!(area.cursor(), (0, 1));
    }

    #[test]
    fn backspace_joins_lines_and_stops_at_the_start() {
        let mut area = area(&["ab", "cd"]);
        area.jump(1, 0);
        assert!(area.delete_char());
        assert_eq!(area.lines(), ["abcd"]);
        assert_eq!(area.cursor(), (0, 2));
        area.jump(0, 0);
        assert!(!area.delete_char());
        assert_eq!(area.lines(), ["abcd"]);
    }

    #[test]
    fn multiline_insert_replaces_the_selection_and_keeps_the_tail() {
        let mut area = area(&["hello world!", "next"]);
        area.jump(0, 6);
        area.start_selection();
        area.jump(0, 11);
        area.insert_str("there\r\nmy\nfriend");
        assert_eq!(area.lines(), ["hello there", "my", "friend!", "next"]);
        assert_eq!(area.cursor(), (2, 6));
    }

    #[test]
    fn backward_selection_across_rows_is_replaced() {
        let mut area = area(&["one", "two", "three"]);
        area.jump(2, 2);
        area.start_selection();
        area.jump(0, 1);
        area.insert_str("X");
        assert_eq!(area.lines(), ["oXree"]);
        assert_eq!(area.cursor(), (0, 2));
    }

    #[test]
    fn empty_selection_inserts_at_the_cursor() {
        let mut area = area(&["ab"]);
        area.jump(0, 1);
        area.start_selection();
        area.insert_str("");
        assert_eq!(area.lines(), ["ab"]);
        area.insert_str("😀");
        assert_eq!(area.lines(), ["a😀b"]);
        assert_eq!(area.cursor(), (0, 2));
    }
}
