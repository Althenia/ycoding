//! Project home layout: action buttons and the paired priorities and responsibilities panels.
use crate::style::Color;

pub(super) const WIDE: usize = 100;
const LEFT: &str = "Priorities & blocks";
const RIGHT: &str = "Responsibilities";

pub(super) type Line = (Option<usize>, String, Color);

#[derive(Clone, Copy)]
pub(super) struct Cell<'a> {
    pub(super) x: usize,
    pub(super) width: usize,
    pub(super) line: &'a Line,
}

fn section(lines: &[Line], title: &str) -> Option<(usize, usize)> {
    let start = lines.iter().position(|(id, text, _)| {
        id.is_none() && text.starts_with(title) && text[title.len()..].starts_with(" · ")
    })?;
    let end = lines[start + 1..]
        .iter()
        .position(|(id, _, _)| id.is_none())
        .map_or(lines.len(), |at| start + 1 + at);
    Some((start, end))
}

/// Rows of cells: one column below `WIDE`, otherwise priorities beside responsibilities.
pub(super) fn arrange(lines: &[Line], width: usize) -> Vec<Vec<Cell<'_>>> {
    let full = |line| {
        vec![Cell {
            x: 3,
            width: width - 6,
            line,
        }]
    };
    let pair = section(lines, LEFT).zip(section(lines, RIGHT));
    let Some(((left_start, left_end), (right_start, right_end))) = pair.filter(|_| width >= WIDE)
    else {
        return lines.iter().map(full).collect();
    };
    let half = (width - 6) / 2;
    let left = &lines[left_start..left_end];
    let right = &lines[right_start..right_end];
    let skipped = |index: usize| {
        (left_start..left_end).contains(&index) || (right_start..right_end).contains(&index)
    };
    let first = left_start.min(right_start);
    let mut rows = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index == first {
            for row in 0..left.len().max(right.len()) {
                let mut cells = Vec::new();
                if let Some(line) = left.get(row) {
                    cells.push(Cell {
                        x: 3,
                        width: half,
                        line,
                    });
                }
                if let Some(line) = right.get(row) {
                    cells.push(Cell {
                        x: 3 + half,
                        width: half,
                        line,
                    });
                }
                rows.push(cells);
            }
        }
        if !skipped(index) {
            rows.push(full(line));
        }
    }
    rows
}

pub(super) fn buttons(inbox: usize) -> String {
    format!("[ Open Master ]   [ Inbox {inbox} ]   [m] Members   [s] Settings")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::TEXT;

    fn line(id: Option<usize>, text: &str) -> Line {
        (id, text.to_owned(), TEXT)
    }

    #[test]
    fn wide_pages_pair_priorities_with_responsibilities_and_narrow_pages_stack_them() {
        let lines = [
            line(None, "Priorities & blocks · 1"),
            line(Some(1), "Voice check"),
            line(None, "Responsibilities · 1"),
            line(Some(2), "Atlas"),
            line(None, "Verified results · 0"),
        ];
        let wide = arrange(&lines, 120);
        assert_eq!(wide.len(), 3);
        assert_eq!(wide[1].len(), 2);
        assert_eq!(arrange(&lines, 80).len(), 5);
    }
}
