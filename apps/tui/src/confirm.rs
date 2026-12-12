use crate::{
    dialog::{self, PANEL, Panel},
    project_form::titlecase,
    projects::{Canvas, ERROR, QUIET, SELECTED, SELECTED_TEXT, TEXT, truncate, wrap},
    terminal::{Frame, Key},
};

pub(crate) fn message_lines(message: &str, width: usize) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let words = message.split_whitespace().collect::<Vec<_>>();
    for (index, word) in words.iter().enumerate() {
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
        if word.ends_with(['.', '!', '?']) || index + 1 == words.len() {
            sentences.push(std::mem::take(&mut current));
        }
    }
    let mut lines = Vec::new();
    for sentence in sentences {
        let mut line = String::new();
        for word in sentence.split_whitespace() {
            if line.is_empty() {
                line = word.to_owned();
            } else if line.chars().count() + word.chars().count() + 1 > width {
                lines.push(std::mem::replace(&mut line, word.to_owned()));
            } else {
                line.push(' ');
                line.push_str(word);
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

fn place(frame: &mut Frame, canvas: Canvas, size: (usize, usize), width: usize) {
    let lines = canvas.frame(None).lines;
    dialog::overlay(
        frame,
        Panel {
            x: 0,
            y: 0,
            width,
            lines,
            cursor: None,
        }
        .centered(size),
    );
}

pub(crate) struct Confirm {
    pub title: String,
    pub message: String,
    pub label: String,
    pub confirm: bool,
    pub preserve: bool,
    pub(crate) scroll: usize,
}

impl Confirm {
    pub fn new(
        title: impl Into<String>,
        label: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            label: label.into(),
            confirm: true,
            preserve: false,
            scroll: 0,
        }
    }

    pub fn key(&mut self, key: &Key) -> Option<bool> {
        match key {
            Key::Enter => return Some(self.confirm),
            Key::Escape => return Some(false),
            Key::Up => self.confirm = false,
            Key::Down => self.confirm = true,
            Key::Left | Key::Right => self.confirm = !self.confirm,
            Key::PageUp => self.scroll = self.scroll.saturating_sub(1),
            Key::PageDown => self.scroll = (self.scroll + 1).min(self.message.chars().count()),
            _ => {}
        }
        None
    }

    pub fn overlay(&self, frame: &mut Frame, size: (usize, usize)) {
        dialog::overlay(frame, self.panel(size).0);
    }

    pub(crate) fn key_at(&mut self, key: &Key, size: (usize, usize)) -> Option<bool> {
        let (row, col) = match *key {
            Key::Click { row, col } | Key::Wheel { row, col, .. } => (row, col),
            _ => return self.key(key),
        };
        let (panel, heading, actions) = self.panel(size);
        let inside = (panel.x..panel.x + panel.width).contains(&col)
            && (panel.y..panel.y + panel.lines.len()).contains(&row);
        if let Key::Wheel { up, .. } = key {
            return if inside {
                self.key(if *up { &Key::PageUp } else { &Key::PageDown })
            } else {
                None
            };
        }
        let close = panel.x + panel.width.saturating_sub(6);
        if !inside || row == panel.y + heading && (close..close + 3).contains(&col) {
            return self.key(&Key::Escape);
        }
        if (panel.y + actions..panel.y + actions + 2).contains(&row) {
            self.confirm = row > panel.y + actions;
        }
        None
    }

    pub(crate) fn panel(&self, size: (usize, usize)) -> (Panel, usize, usize) {
        let panel = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
        let available = dialog::bounded_height(size.1, usize::MAX);
        let spacious = available >= 12;
        let top = if spacious { 2 } else { 0 };
        let content = top + if spacious { 2 } else { 1 };
        let step = if spacious { 2 } else { 1 };
        let lines = message_lines(&self.message, panel.saturating_sub(7).clamp(1, 52))
            .into_iter()
            .flat_map(|line| crate::terminal::wrap(&line, panel.saturating_sub(7)))
            .collect::<Vec<_>>();
        let room = available.saturating_sub(content + 3 + usize::from(spacious));
        let shown = lines.len().min(room.div_ceil(step));
        let start = self.scroll.min(lines.len().saturating_sub(shown));
        let detail = (shown * step).min(room);
        let height = (content + detail + 3 + usize::from(spacious)).min(available);
        let mut canvas = Canvas::filled((panel, height), PANEL);
        let right = panel.saturating_sub(3);
        let close = right.saturating_sub(3);
        let title = truncate(&self.title, close.saturating_sub(4));
        canvas.text(3, top, close, &title, TEXT, true);
        canvas.text(close, top, right, "esc", QUIET, false);
        for (index, line) in lines.iter().skip(start).take(shown).enumerate() {
            canvas.text(3, content + index * step, right, line, QUIET, false);
        }
        for (offset, (active, text)) in [
            (!self.confirm, "Cancel".to_owned()),
            (
                self.confirm,
                if self.preserve {
                    self.label.clone()
                } else {
                    titlecase(&self.label)
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let row = content + detail + offset;
            if active {
                canvas.band(0, row, panel, SELECTED);
            }
            canvas.text(
                6,
                row,
                right,
                &text,
                if active { SELECTED_TEXT } else { QUIET },
                false,
            );
        }
        canvas.text(
            6,
            content + detail + 2,
            right,
            if shown < lines.len() {
                "pgup/pgdn read · enter confirm · esc cancel"
            } else {
                "↑↓/←→ choose · enter confirm · esc cancel"
            },
            QUIET,
            false,
        );
        let panel = Panel {
            x: 0,
            y: 0,
            width: panel,
            lines: canvas.frame(None).lines,
            cursor: None,
        }
        .centered(size);
        (panel, top, content + detail)
    }
}

pub(crate) fn forget_overlay(
    frame: &mut Frame,
    size: (usize, usize),
    sessions: u64,
    directory: &str,
) {
    let panel = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let available = dialog::bounded_height(size.1, usize::MAX);
    let top = if available >= 10 { 2 } else { 0 };
    let content = top + if available >= 10 { 2 } else { 1 };
    let message = format!(
        "Permanently deletes {sessions} sessions in {directory} and forgets the directory. Files stay on disk."
    );
    let lines = if panel >= 8 {
        wrap(&message, panel.saturating_sub(6))
    } else {
        crate::terminal::wrap(&message, panel.saturating_sub(6))
    };
    let body = lines.len().min(available.saturating_sub(content + 2));
    let height = (content + body + 2).min(available);
    let mut canvas = Canvas::filled((panel, height), PANEL);
    let right = panel.saturating_sub(3);
    let close = right.saturating_sub(3);
    canvas.text(3, top, close, "Forget workspace directory?", TEXT, true);
    canvas.text(close, top, right, "esc", QUIET, false);
    for (index, line) in lines.iter().take(body).enumerate() {
        canvas.text(3, content + index, right, line, QUIET, false);
    }
    let row = content + body;
    let at = canvas.text(6, row, right, "enter confirm", ERROR, false);
    canvas.text(at + 3, row, right, "esc cancel", QUIET, false);
    place(frame, canvas, size, panel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_keeps_actions_and_message_scrolling_inside_the_backdrop() {
        let mut confirm = Confirm::new(
            "Confirm change",
            "Apply",
            "First detail. Second detail. Third detail. Fourth detail. Fifth detail. Sixth detail.",
        );
        let render = |confirm: &Confirm, size| {
            let mut frame = Canvas::new(size).frame(None);
            confirm.overlay(&mut frame, size);
            frame
        };
        for size in [(120, 34), (42, 9)] {
            let frame = render(&confirm, size);
            let header = frame
                .lines
                .iter()
                .position(|line| line.text.contains("Confirm change"))
                .unwrap();
            assert!(header > 0);
            let cells = crate::terminal::cells(&frame.lines[header], size.0);
            assert_ne!(cells[0].0.background_color, Some(PANEL));
            assert_ne!(cells[size.0 - 1].0.background_color, Some(PANEL));
            assert!(frame.lines.iter().any(|line| line.text.contains("Cancel")));
            assert!(frame.lines.iter().any(|line| line.text.contains("Apply")));
        }
        let size = (42, 9);
        assert!(
            render(&confirm, size)
                .lines
                .iter()
                .any(|line| line.text.contains("First detail"))
        );
        assert_eq!(confirm.key(&Key::PageDown), None);
        assert!(
            !render(&confirm, size)
                .lines
                .iter()
                .any(|line| line.text.contains("First detail"))
        );
        assert_eq!(confirm.key(&Key::Escape), Some(false));
        let (panel, heading, actions) = confirm.panel(size);
        assert_eq!(
            confirm.key_at(
                &Key::Click {
                    row: panel.y + actions,
                    col: panel.x + 6
                },
                size
            ),
            None
        );
        assert!(!confirm.confirm);
        assert_eq!(
            confirm.key_at(
                &Key::Click {
                    row: panel.y + heading,
                    col: panel.x + panel.width - 6
                },
                size
            ),
            Some(false)
        );
    }
}
