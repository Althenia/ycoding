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
    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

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
        canvas.opaque((x, y, wide, 6), crate::dialog::PANEL);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dialog::PANEL, projects::SELECTED, testing};

    #[test]
    fn machine_overlay_replaces_complete_cells() {
        let size = (64, 24);
        let mut canvas = Canvas::new(size);
        canvas.text(7, 13, 64, &format!("L界{}界R", "x".repeat(44)), INFO, true);
        canvas.band(7, 13, 50, SELECTED);
        let mut menu = Menu::default();
        assert!(menu.key(&Key::Char('m')));
        menu.draw(&mut canvas, 1, size);
        let grid = testing::grid(&canvas.frame(None));
        assert!(grid.rows()[8].contains("Machine"));
        let row = grid.row(13);
        assert_eq!(row[7].symbol(), "L");
        assert_eq!(row[56].symbol(), "R");
        assert_eq!(row[7].bg, testing::rgb(SELECTED));
        assert!(
            row[8..56]
                .iter()
                .all(|cell| cell.symbol() == " " && !cell.bold)
        );
        assert!(row[9..55].iter().all(|cell| cell.bg == testing::rgb(PANEL)));
        assert!(menu.key(&Key::Escape));
        assert!(!menu.key(&Key::Down));
    }
}
