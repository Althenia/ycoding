use crate::terminal::{self, Frame};
use crossterm::style::Color;
use std::ops::Range;

pub(crate) struct Selection {
    frame: Frame,
    start: (usize, usize),
    end: (usize, usize),
    pub(crate) dragging: bool,
    pub(crate) dialog: bool,
    pub(crate) chrome: bool,
    columns: Range<usize>,
}

impl Selection {
    pub(crate) fn new(frame: Frame, row: usize, col: usize, dialog: bool) -> Self {
        let columns = 0..frame.width;
        Self::within(frame, row, col, dialog, columns)
    }

    pub(crate) fn within(
        frame: Frame,
        row: usize,
        col: usize,
        dialog: bool,
        columns: Range<usize>,
    ) -> Self {
        Self {
            frame,
            start: (row, col),
            end: (row, col),
            dragging: false,
            dialog,
            chrome: false,
            columns,
        }
    }

    pub(crate) fn chrome(frame: Frame, row: usize, col: usize, columns: Range<usize>) -> Self {
        Self {
            chrome: true,
            ..Self::within(frame, row, col, false, columns)
        }
    }

    pub(crate) fn update(&mut self, row: usize, col: usize) {
        self.end = (row, col);
        self.dragging |= self.end != self.start;
    }

    pub(crate) fn refresh_frame(&mut self, frame: &Frame) {
        self.frame.clone_from(frame);
    }

    fn bounds(&self) -> ((usize, usize), (usize, usize)) {
        if self.start <= self.end {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }

    fn row_bounds(
        &self,
        row: usize,
        line: &terminal::Line,
        cells: &[(crossterm::style::ContentStyle, String)],
    ) -> Range<usize> {
        let allowed = match (&line.selectable, self.dialog || self.chrome) {
            (terminal::SelectionArea::Text(range), false) => range.clone(),
            (terminal::SelectionArea::None, false) => return 0..0,
            _ => self.columns.clone(),
        };
        let (start, end) = self.bounds();
        let mut first = if row == start.0 {
            start.1
        } else {
            self.columns.start
        }
        .max(self.columns.start.max(allowed.start))
        .min(cells.len());
        let mut last = if row == end.0 {
            end.1.saturating_add(1)
        } else {
            self.columns.end
        }
        .min(self.columns.end.min(allowed.end))
        .min(cells.len());
        if !self.dialog {
            while first < last
                && cells[first].1.chars().all(char::is_whitespace)
                && !cells[first].1.is_empty()
            {
                first += 1;
            }
            while last > first
                && cells[last - 1].1.chars().all(char::is_whitespace)
                && !cells[last - 1].1.is_empty()
            {
                last -= 1;
            }
        }
        while first > self.columns.start.max(allowed.start)
            && first < cells.len()
            && cells[first].1.is_empty()
        {
            first -= 1;
        }
        while last < self.columns.end.min(allowed.end).min(cells.len()) && cells[last].1.is_empty()
        {
            last += 1;
        }
        first..last.max(first)
    }

    pub(crate) fn text(&self) -> String {
        let (start, end) = self.bounds();
        self.frame
            .lines
            .iter()
            .enumerate()
            .filter(|(row, _)| *row >= start.0 && *row <= end.0)
            .filter(|(_, line)| {
                self.dialog || self.chrome || line.selectable != terminal::SelectionArea::None
            })
            .map(|(row, line)| {
                let cells = terminal::cells(line, self.frame.width);
                let range = self.row_bounds(row, line, &cells);
                let (first, last) = (range.start, range.end);
                let text = if first < last {
                    cells[first..last]
                        .iter()
                        .enumerate()
                        .map(|(column, (_, text))| {
                            if line.skill_dollars.contains(&(first + column)) {
                                "$"
                            } else {
                                text.as_str()
                            }
                        })
                        .collect::<String>()
                } else {
                    String::new()
                };
                text.trim_end().to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn highlight(&self, frame: &mut Frame) {
        if !self.dragging || frame.width != self.frame.width {
            return;
        }
        let (start, end) = self.bounds();
        for (row, line) in frame
            .lines
            .iter_mut()
            .enumerate()
            .filter(|(row, _)| *row >= start.0 && *row <= end.0)
        {
            let mut cells = terminal::cells(line, frame.width);
            let range = self.row_bounds(row, line, &cells);
            for (style, _) in cells.iter_mut().take(range.end).skip(range.start) {
                if self.chrome {
                    style.background_color = Some(crate::dialog::FOCUSED);
                    style.foreground_color = Some(crate::dialog::FOCUSED_TEXT);
                    style.underline_color = None;
                } else {
                    style.background_color = Some(Color::DarkGrey);
                    style.foreground_color = Some(Color::White);
                }
            }
            line.spans = cells;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Ink, Line};

    #[test]
    fn selection_stays_in_content_and_copies_visible_glyphs() {
        let frame = Frame {
            width: 22,
            lines: vec![
                Line::new("   first line  RAIL", Ink::Normal),
                Line::new("   wide 界 e\u{301}   RAIL", Ink::Normal),
                Line::new("   last row    RAIL", Ink::Normal),
            ],
            cursor: None,
        };
        let mut selection = Selection::within(frame.clone(), 0, 3, false, 3..15);
        selection.update(2, 30);
        assert_eq!(selection.text(), "first line\nwide 界 e\u{301}\nlast row");
        let mut painted = frame.clone();
        selection.highlight(&mut painted);
        for line in &painted.lines {
            let cells = terminal::cells(line, painted.width);
            assert_ne!(cells[0].0.background_color, Some(Color::DarkGrey));
            assert_ne!(cells[15].0.background_color, Some(Color::DarkGrey));
        }
        assert_eq!(
            terminal::cells(&painted.lines[1], painted.width)[8]
                .0
                .background_color,
            Some(Color::DarkGrey)
        );
    }

    #[test]
    fn selection_preserves_other_visual_text_when_skill_is_substituted() {
        let mut line = Line::new("different underlying text", Ink::Normal);
        line.spans = vec![(Default::default(), "visible $skill".into())];
        terminal::highlight_skills(&mut line, vec![(8..14, true)], 0, 30);
        let frame = Frame {
            width: 30,
            lines: vec![line],
            cursor: None,
        };
        let mut selection = Selection::new(frame, 0, 0, false);
        selection.update(0, 13);
        assert_eq!(selection.text(), "visible $skill");
    }

    #[test]
    fn overlays_preserve_visible_skill_copy_mapping() {
        let mut line = Line::new("  $skill trailing", Ink::Normal);
        terminal::highlight_skills(&mut line, vec![(2..8, true)], 0, 30);
        let mut right = Line::new("       ", Ink::Normal);
        right.spans = terminal::cells(&right, 7);
        let covered = crate::rail::cover(&line, 30, right, 7);
        let mut popup = Line::new("  ", Ink::Normal);
        popup.spans = terminal::cells(&popup, 2);
        let spliced = crate::slash::splice(&line, 30, popup, 2);
        for line in [covered, spliced] {
            let frame = Frame {
                width: 30,
                lines: vec![line],
                cursor: None,
            };
            let mut selected = Selection::new(frame, 0, 2, false);
            selected.update(0, 7);
            assert_eq!(selected.text(), "$skill");
        }
    }

    #[test]
    fn overlay_keeps_text_bounds_and_dialog_selection_remains_unrestricted() {
        let mut line = Line::new("│ hello │", Ink::Normal);
        line.selectable = terminal::SelectionArea::Text(2..7);
        let mut popup = Line::new("  ", Ink::Normal);
        popup.spans = terminal::cells(&popup, 2);
        let mut rail = Line::new("   ", Ink::Normal);
        rail.spans = terminal::cells(&rail, 3);
        for line in [
            crate::slash::splice(&line, 12, popup, 2),
            crate::rail::cover(&line, 12, rail, 3),
        ] {
            let frame = Frame {
                width: 12,
                lines: vec![line],
                cursor: None,
            };
            let mut selected = Selection::new(frame, 0, 0, false);
            selected.update(0, 11);
            assert_eq!(selected.text(), "hello");
        }
        let mut line = Line::new("│ hello │", Ink::Normal);
        line.selectable = terminal::SelectionArea::Text(2..7);
        let frame = Frame {
            width: 12,
            lines: vec![line],
            cursor: None,
        };
        let mut dialog = Selection::new(frame, 0, 0, true);
        dialog.update(0, 8);
        assert_eq!(dialog.text(), "│ hello │");
    }

    #[test]
    fn structural_rows_are_skipped_but_empty_text_rows_are_copied() {
        let mut border = Line::new("╭────╮", Ink::Normal);
        border.selectable = terminal::SelectionArea::None;
        let mut first = Line::new("│ one │", Ink::Normal);
        first.selectable = terminal::SelectionArea::Text(2..5);
        let mut empty = Line::new("│     │", Ink::Normal);
        empty.selectable = terminal::SelectionArea::Text(2..2);
        let mut last = Line::new("│ two │", Ink::Normal);
        last.selectable = terminal::SelectionArea::Text(2..5);
        let frame = Frame {
            width: 8,
            lines: vec![border.clone(), first, empty, last, border],
            cursor: None,
        };
        let mut selected = Selection::new(frame, 0, 0, false);
        selected.update(4, 7);
        assert_eq!(selected.text(), "one\n\ntwo");
    }
}
