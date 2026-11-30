use crate::{
    dialog::{self, PANEL, Panel},
    project_form::titlecase,
    projects::{Canvas, ERROR, FOCUSED, FOCUSED_TEXT, QUIET, TEXT, truncate, wrap},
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

fn geometry((width, height): (usize, usize)) -> (usize, usize, usize) {
    let panel = width.min(dialog::PANEL_WIDTH);
    ((width - panel) / 2, (height + 2) / 4, panel)
}

fn place(frame: &mut Frame, canvas: Canvas, x: usize, y: usize, width: usize) {
    let lines = canvas.frame(None).lines;
    dialog::overlay(
        frame,
        Panel {
            x,
            y,
            width,
            lines,
            cursor: None,
        },
    );
}

pub(crate) struct Confirm {
    pub title: String,
    pub message: String,
    pub label: String,
    pub confirm: bool,
    pub preserve: bool,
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
        }
    }

    pub fn key(&mut self, key: &Key) -> Option<bool> {
        match key {
            Key::Enter => return Some(self.confirm),
            Key::Escape => return Some(false),
            Key::Up => self.confirm = false,
            Key::Down => self.confirm = true,
            Key::Left | Key::Right => self.confirm = !self.confirm,
            _ => {}
        }
        None
    }

    pub fn overlay(&self, frame: &mut Frame, size: (usize, usize)) {
        let (x, y, panel) = geometry(size);
        let lines = message_lines(&self.message, 52);
        let title = truncate(&self.title, panel.saturating_sub(14).max(1));
        let detail = (lines.len() * 2)
            .max(1)
            .min(size.1.saturating_sub(size.1.div_ceil(4) + 8).max(1));
        let height = 9 + detail;
        let mut canvas = Canvas::filled((panel, height), PANEL);
        canvas.text(3, 2, panel, &title, TEXT, true);
        canvas.text(panel.saturating_sub(7), 2, panel, "esc", QUIET, false);
        for (index, line) in lines.iter().enumerate() {
            if index * 2 < detail {
                canvas.text(
                    3,
                    4 + index * 2,
                    panel.saturating_sub(4),
                    line,
                    QUIET,
                    false,
                );
            }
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
            let row = 4 + detail + offset;
            if active {
                canvas.band(0, row, panel, FOCUSED);
            }
            canvas.text(
                6,
                row,
                panel,
                &text,
                if active { FOCUSED_TEXT } else { QUIET },
                false,
            );
        }
        canvas.text(
            6,
            7 + detail,
            panel,
            "↑↓/←→ choose · enter confirm · esc cancel",
            QUIET,
            false,
        );
        place(frame, canvas, x, y, panel);
    }
}

pub(crate) fn forget_overlay(
    frame: &mut Frame,
    size: (usize, usize),
    sessions: u64,
    directory: &str,
) {
    let (x, y, panel) = geometry(size);
    let message = format!(
        "Permanently deletes {sessions} sessions in {directory} and forgets the directory. Files stay on disk."
    );
    let lines = wrap(&message, panel.saturating_sub(6));
    let height = 7 + lines.len();
    let mut canvas = Canvas::filled((panel, height), PANEL);
    canvas.text(3, 2, panel, "Forget workspace directory?", TEXT, true);
    canvas.text(panel.saturating_sub(6), 2, panel, "esc", QUIET, false);
    for (index, line) in lines.iter().enumerate() {
        canvas.text(3, 4 + index, panel.saturating_sub(3), line, QUIET, false);
    }
    let row = 5 + lines.len();
    let at = canvas.text(3, row, panel, "enter confirm", ERROR, false);
    canvas.text(at + 3, row, panel, "esc cancel", QUIET, false);
    place(frame, canvas, x, y, panel);
}
