use crate::{
    chrome::LABEL,
    projects::{Canvas, INFO, QUIET, TEXT},
    terminal::Key,
};

const CHOICES: [&str; 2] = ["All machines", "This machine"];
const LIMIT: &str = "Only the connected runtime is known.";

#[derive(Default)]
pub(crate) struct Menu {
    open: Option<usize>,
    chosen: usize,
}

impl Menu {
    pub(crate) fn key(&mut self, key: &Key) -> bool {
        let Some(at) = self.open else {
            if *key == Key::Char('m') {
                self.open = Some(self.chosen);
                return true;
            }
            return false;
        };
        match key {
            Key::Up | Key::Char('k') => self.open = Some(at.saturating_sub(1)),
            Key::Down | Key::Char('j') => self.open = Some((at + 1).min(CHOICES.len() - 1)),
            Key::Enter => {
                self.chosen = at;
                self.open = None;
            }
            Key::Escape | Key::Char('m') => self.open = None,
            _ => {}
        }
        true
    }

    pub(crate) fn draw(&self, canvas: &mut Canvas, row: usize, size: (usize, usize)) {
        let (width, height) = size;
        let right = width.saturating_sub(3);
        canvas.text(
            3,
            row,
            right,
            &format!("m Machine: {} · this project", CHOICES[self.chosen]),
            LABEL,
            false,
        );
        let Some(at) = self.open else { return };
        let wide = 46.min(width.saturating_sub(4));
        let x = (width - wide) / 2;
        let y = (height / 3).max(1);
        canvas.sheet((x, y, wide, 6), ("", TEXT));
        for line in y..y + 6 {
            canvas.text(x, line, x + wide, &" ".repeat(wide), TEXT, false);
        }
        canvas.text(x + 2, y, x + wide - 1, "Machine", TEXT, true);
        for (index, choice) in CHOICES.iter().enumerate() {
            let mark = if index == at { "▌" } else { " " };
            canvas.text(
                x + 2,
                y + 1 + index,
                x + wide - 1,
                &format!("{mark} {choice}"),
                if index == at { INFO } else { TEXT },
                index == at,
            );
        }
        canvas.text(x + 2, y + 3, x + wide - 1, LIMIT, QUIET, false);
        canvas.text(
            x + 2,
            y + 4,
            x + wide - 1,
            "↑↓ choose · enter apply · esc close",
            QUIET,
            false,
        );
    }
}
