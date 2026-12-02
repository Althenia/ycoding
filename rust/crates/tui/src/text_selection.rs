use crate::terminal::{self, Frame};
use crossterm::style::Color;

pub(crate) struct Selection {
    frame: Frame,
    start: (usize, usize),
    end: (usize, usize),
    pub(crate) dragging: bool,
    pub(crate) dialog: bool,
}

impl Selection {
    pub(crate) fn new(frame: Frame, row: usize, col: usize, dialog: bool) -> Self {
        Self {
            frame,
            start: (row, col),
            end: (row, col),
            dragging: false,
            dialog,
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

    pub(crate) fn text(&self) -> String {
        let (start, end) = self.bounds();
        self.frame
            .lines
            .iter()
            .enumerate()
            .filter(|(row, _)| *row >= start.0 && *row <= end.0)
            .map(|(row, line)| {
                let cells = terminal::cells(line, self.frame.width);
                let mut first = if row == start.0 {
                    start.1.min(cells.len())
                } else {
                    0
                };
                let mut last = if row == end.0 {
                    end.1.saturating_add(1).min(cells.len())
                } else {
                    cells.len()
                };
                while first > 0 && first < cells.len() && cells[first].1.is_empty() {
                    first -= 1;
                }
                while last < cells.len() && cells[last].1.is_empty() {
                    last += 1;
                }
                let text = if first < last {
                    cells[first..last]
                        .iter()
                        .map(|(_, text)| text.as_str())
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
            let mut first = if row == start.0 {
                start.1.min(cells.len())
            } else {
                0
            };
            let mut last = if row == end.0 {
                end.1.saturating_add(1).min(cells.len())
            } else {
                cells.len()
            };
            while first > 0 && first < cells.len() && cells[first].1.is_empty() {
                first -= 1;
            }
            while last < cells.len() && cells[last].1.is_empty() {
                last += 1;
            }
            for (style, _) in cells.iter_mut().take(last).skip(first) {
                style.background_color = Some(Color::DarkGrey);
                style.foreground_color = Some(Color::White);
            }
            line.spans = cells;
        }
    }
}
