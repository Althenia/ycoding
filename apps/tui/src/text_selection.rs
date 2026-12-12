use crate::style::Color;
use crate::terminal::{self, Frame};
use std::ops::Range;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Point {
    pub id: String,
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Anchors {
    pub anchor: Point,
    pub head: Point,
    pub size: (usize, usize),
}

pub(crate) struct Selection {
    frame: Frame,
    start: (usize, usize),
    end: (usize, usize),
    pub(crate) dragging: bool,
    pub(crate) dialog: bool,
    pub(crate) bounded: bool,
    pub(crate) chrome: bool,
    pub(crate) columns: Range<usize>,
    pub(crate) transcript: Option<Anchors>,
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
            bounded: false,
            chrome: false,
            columns,
            transcript: None,
        }
    }

    pub(crate) fn transcript(
        frame: Frame,
        (row, col): (usize, usize),
        columns: Range<usize>,
        point: Point,
        size: (usize, usize),
    ) -> Self {
        Self {
            transcript: Some(Anchors {
                anchor: point.clone(),
                head: point,
                size,
            }),
            ..Self::within(frame, row, col, false, columns)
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

    pub(crate) fn extend(&mut self, head: Point) {
        if let Some(anchors) = &mut self.transcript {
            anchors.head = head;
            self.dragging |= anchors.head != anchors.anchor;
        }
    }

    pub(crate) fn span(&mut self, anchor: Point, head: Point) {
        if let Some(anchors) = &mut self.transcript {
            anchors.anchor = anchor;
            anchors.head = head;
            self.dragging = true;
        }
    }

    pub(crate) fn refresh_frame(&mut self, frame: &Frame) {
        self.frame.clone_from(frame);
    }

    fn bounds(&self) -> ((usize, usize), (usize, usize)) {
        ordered(self.start, self.end)
    }

    pub(crate) fn text(&self) -> String {
        let (start, end) = self.bounds();
        extract_lines(
            &self.frame.lines,
            self.frame.width,
            (start, end),
            &self.columns,
            self.dialog && !self.bounded,
            self.chrome,
        )
    }

    pub(crate) fn highlight(&self, frame: &mut Frame) {
        if self.transcript.is_some() || frame.width != self.frame.width {
            return;
        }
        let (start, end) = self.bounds();
        self.highlight_rows(frame, start, end);
    }

    pub(crate) fn highlight_rows(
        &self,
        frame: &mut Frame,
        start: (usize, usize),
        end: (usize, usize),
    ) {
        if !self.dragging {
            return;
        }
        let (start, end) = ordered(start, end);
        for (row, line) in frame
            .lines
            .iter_mut()
            .enumerate()
            .filter(|(row, _)| *row >= start.0 && *row <= end.0)
        {
            let mut cells = terminal::cells(line, frame.width);
            let range = row_bounds(
                (start, end),
                &self.columns,
                (self.dialog && !self.bounded) || self.chrome,
                self.dialog && !self.bounded,
                row,
                line,
                &cells,
            );
            for (style, _) in cells.iter_mut().take(range.end).skip(range.start) {
                if self.chrome {
                    style.background_color = Some(crate::dialog::FOCUSED);
                    style.foreground_color = Some(crate::dialog::FOCUSED_TEXT);
                } else {
                    style.background_color = Some(Color::DarkGrey);
                }
            }
            line.text = cells.iter().map(|(_, text)| text.as_str()).collect();
            line.spans = cells;
        }
    }
}

fn ordered(a: (usize, usize), b: (usize, usize)) -> ((usize, usize), (usize, usize)) {
    if a <= b { (a, b) } else { (b, a) }
}

fn row_bounds(
    (start, end): ((usize, usize), (usize, usize)),
    columns: &Range<usize>,
    unrestricted: bool,
    dialog: bool,
    row: usize,
    line: &terminal::Line,
    cells: &[(crate::style::ContentStyle, String)],
) -> Range<usize> {
    let allowed = match (&line.selectable, unrestricted) {
        (terminal::SelectionArea::Text(range), false) => range.clone(),
        (terminal::SelectionArea::None, false) => return 0..0,
        _ => columns.clone(),
    };
    let floor = columns.start.max(allowed.start);
    let ceiling = columns.end.min(allowed.end).min(cells.len());
    let mut first = if row == start.0 {
        start.1
    } else {
        columns.start
    }
    .max(floor)
    .min(cells.len());
    let mut last = if row == end.0 {
        end.1.saturating_add(1)
    } else {
        columns.end
    }
    .min(ceiling);
    let blank = |cell: &(crate::style::ContentStyle, String)| {
        cell.1.chars().all(char::is_whitespace) && !cell.1.is_empty()
    };
    if !dialog {
        if unrestricted || !matches!(line.selectable, terminal::SelectionArea::Text(_)) {
            while first < last && blank(&cells[first]) {
                first += 1;
            }
        }
        while last > first && blank(&cells[last - 1]) {
            last -= 1;
        }
    }
    while first > floor && first < cells.len() && cells[first].1.is_empty() {
        first -= 1;
    }
    while last < ceiling && cells[last].1.is_empty() {
        last += 1;
    }
    first..last.max(first)
}

fn row_text(
    cells: &[(crate::style::ContentStyle, String)],
    range: Range<usize>,
    skill_dollars: &[usize],
) -> String {
    cells[range.clone()]
        .iter()
        .enumerate()
        .map(|(column, (_, text))| {
            if skill_dollars.contains(&(range.start + column)) {
                "$"
            } else {
                text.as_str()
            }
        })
        .collect()
}

pub(crate) fn extract_lines(
    lines: &[terminal::Line],
    width: usize,
    bounds: ((usize, usize), (usize, usize)),
    columns: &Range<usize>,
    dialog: bool,
    chrome: bool,
) -> String {
    let (start, end) = ordered(bounds.0, bounds.1);
    let unrestricted = dialog || chrome;
    let selected = lines
        .iter()
        .enumerate()
        .filter(|(row, _)| *row >= start.0 && *row <= end.0)
        .filter(|(_, line)| unrestricted || line.selectable != terminal::SelectionArea::None)
        .map(|(row, line)| {
            let cells = terminal::cells(line, width);
            let range = row_bounds(
                (start, end),
                columns,
                unrestricted,
                dialog,
                row,
                line,
                &cells,
            );
            (line, cells, range)
        })
        .collect::<Vec<_>>();
    let mut output = String::new();
    let mut written = false;
    let mut index = 0;
    while index < selected.len() {
        let (line, cells, range) = &selected[index];
        if !unrestricted
            && let terminal::CopyMeta::TableRow {
                table,
                markdown,
                rows,
                ..
            } = &line.copy
        {
            let group_end = selected[index..]
                .iter()
                .position(|(line, _, _)| {
                    !matches!(&line.copy, terminal::CopyMeta::TableRow { table: other, .. } if other == table)
                })
                .map_or(selected.len(), |offset| index + offset);
            let text = table_text(&selected[index..group_end], *rows, markdown);
            if written {
                output.push('\n');
            }
            output.push_str(&text);
            written = true;
            index = group_end;
            continue;
        }
        let text = if range.start < range.end {
            row_text(cells, range.clone(), &line.skill_dollars)
        } else {
            String::new()
        };
        if written {
            match line.copy {
                terminal::CopyMeta::SoftWrap { space } if !unrestricted => {
                    if space {
                        output.push(' ');
                    }
                }
                _ => output.push('\n'),
            }
        }
        output.push_str(text.trim_end());
        written = true;
        index += 1;
    }
    output
}

type Selected<'a> = (
    &'a terminal::Line,
    Vec<(crate::style::ContentStyle, String)>,
    Range<usize>,
);

fn table_text(group: &[Selected<'_>], rows: usize, markdown: &str) -> String {
    let mut logical: Vec<(usize, Vec<String>)> = Vec::new();
    let mut first_full = false;
    let mut last_full = false;
    for (line, cells, range) in group {
        let terminal::CopyMeta::TableRow {
            row, cells: spans, ..
        } = &line.copy
        else {
            continue;
        };
        if range.start >= range.end {
            continue;
        }
        if logical.is_empty() {
            first_full = *row == 0 && spans.first().is_some_and(|cell| range.start <= cell.start);
        }
        if logical.last().is_none_or(|(last, _)| last != row) {
            logical.push((*row, vec![String::new(); spans.len()]));
        }
        if *row + 1 == rows {
            last_full = spans.last().is_some_and(|cell| range.end >= cell.end);
        }
        let entry = &mut logical.last_mut().expect("logical row").1;
        for (column, cell) in spans.iter().enumerate() {
            let lo = range.start.max(cell.start).min(cells.len());
            let hi = range.end.min(cell.end).min(cells.len());
            if lo >= hi {
                continue;
            }
            let text = row_text(cells, lo..hi, &[]);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            if !entry[column].is_empty() {
                entry[column].push(' ');
            }
            entry[column].push_str(text);
        }
    }
    let covered = (0..rows).all(|row| logical.iter().any(|(seen, _)| *seen == row));
    if covered && first_full && last_full {
        return markdown.to_owned();
    }
    logical
        .into_iter()
        .map(|(_, cells)| {
            cells
                .into_iter()
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
                .join("\t")
        })
        .filter(|row| !row.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn word_class(text: &str) -> Option<bool> {
    if text.chars().all(char::is_whitespace) {
        return None;
    }
    Some(
        text.chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | ':' | '~')),
    )
}

pub(crate) fn word_bounds(
    line: &terminal::Line,
    width: usize,
    col: usize,
    columns: &Range<usize>,
) -> Option<Range<usize>> {
    let allowed = match &line.selectable {
        terminal::SelectionArea::Text(range) => range.clone(),
        terminal::SelectionArea::None => return None,
        terminal::SelectionArea::All => columns.clone(),
    };
    let cells = terminal::cells(line, width);
    let floor = columns.start.max(allowed.start);
    let ceiling = columns.end.min(allowed.end).min(cells.len());
    if col < floor || col >= ceiling {
        return None;
    }
    let mut target = col;
    while target > floor && cells[target].1.is_empty() {
        target -= 1;
    }
    let class = word_class(&cells[target].1)?;
    let mut start = target;
    while start > floor {
        let mut previous = start - 1;
        while previous > floor && cells[previous].1.is_empty() {
            previous -= 1;
        }
        if word_class(&cells[previous].1) != Some(class) {
            break;
        }
        start = previous;
    }
    let mut end = target + 1;
    loop {
        while end < ceiling && cells[end].1.is_empty() {
            end += 1;
        }
        if end >= ceiling || word_class(&cells[end].1) != Some(class) {
            break;
        }
        end += 1;
    }
    Some(start..end)
}

pub(crate) fn line_bounds(
    line: &terminal::Line,
    width: usize,
    columns: &Range<usize>,
) -> Option<Range<usize>> {
    let row = row_bounds(
        ((0, 0), (0, usize::MAX - 1)),
        columns,
        false,
        false,
        0,
        line,
        &terminal::cells(line, width),
    );
    (row.start < row.end).then_some(row)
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
        let spliced = crate::slash::splice(&line, 30, popup, 0..2);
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
            crate::slash::splice(&line, 12, popup, 0..2),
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
