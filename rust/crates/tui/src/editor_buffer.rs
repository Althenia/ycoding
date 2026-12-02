use std::sync::Arc;
use tui_textarea::{AtomicRange, CursorMove, TextArea};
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

#[derive(Clone, Default)]
pub(crate) struct Buffer {
    pub area: Box<TextArea<'static>>,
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
        self.area.move_cursor(CursorMove::Jump(
            row.min(u16::MAX as usize) as u16,
            col.min(u16::MAX as usize) as u16,
        ));
        if row > u16::MAX as usize {
            self.area.move_cursor(CursorMove::Bottom);
        }
        if col > u16::MAX as usize {
            self.area.move_cursor(CursorMove::End);
        }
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
        ranges.sort_by_key(|range| (range.row, range.start_col));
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
}
