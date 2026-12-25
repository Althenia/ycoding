//! The Composer states and Motion & typography example pages.
use super::states;
use crate::{
    chrome::{BACKGROUND, ERROR, INFO, LABEL, RAISED, SUCCESS, WARNING},
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, row, style},
    pages::PageId,
    services::Next,
    session::{
        App,
        examples::{self, STATES},
    },
    terminal::{Key, Line},
};

const PERCENTS: [usize; 2] = [31, 85];
const WAVE: [f32; 24] = [
    0.1, 0.3, 0.2, 0.4, 0.2, 0.6, 0.8, 0.3, 0.5, 0.2, 0.7, 0.4, 0.9, 1.0, 0.5, 0.6, 0.3, 0.2, 0.4,
    0.5, 0.7, 0.3, 0.2, 0.1,
];
const DEMO_ROWS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Composer,
    Motion,
}

pub(crate) struct Examples {
    kind: Kind,
    selected: usize,
    demo: Option<Box<App>>,
}

impl Examples {
    pub(crate) fn new(kind: Kind) -> Self {
        Self {
            kind,
            selected: 0,
            demo: (kind == Kind::Composer).then(|| Box::new(examples::composer(0))),
        }
    }

    pub(crate) fn key(&mut self, app: &mut App, key: Key) -> (bool, Next) {
        let count = match self.kind {
            Kind::Composer => STATES.len(),
            Kind::Motion => PERCENTS.len(),
        };
        let before = self.selected;
        match key {
            Key::Escape => return (false, Next::None),
            Key::Left | Key::BackTab => self.selected = (self.selected + count - 1) % count,
            Key::Right | Key::Tab => self.selected = (self.selected + 1) % count,
            Key::Enter if self.kind == Kind::Composer => return (false, Next::None),
            Key::Enter => {
                return (false, crate::controls::open_page(app, PageId::Appearance));
            }
            _ => {}
        }
        if self.kind == Kind::Composer && before != self.selected {
            self.demo = Some(Box::new(examples::composer(self.selected)));
        }
        (true, Next::None)
    }

    pub(crate) fn panel(&self, app: &App, size: (usize, usize)) -> Panel {
        let (_, _, width, height) = dialog::page_geometry(size);
        let (title, hint, body) = match self.kind {
            Kind::Composer => (
                "Composer states",
                "←→ state · enter open workspace · esc close",
                self.composer(width, height),
            ),
            Kind::Motion => (
                "Motion & typography",
                "←→ progress · enter motion preferences · esc close",
                self.motion(app, width),
            ),
        };
        states::page(size, "COMPONENT STATES · EXAMPLE", title, hint, body, None)
    }

    fn composer(&self, width: usize, height: usize) -> Vec<Line> {
        let chips = states::buttons(
            2,
            STATES.iter().enumerate().map(|(index, name)| {
                let (ink, paper) = if index == self.selected {
                    (BACKGROUND, SUCCESS)
                } else {
                    (TEXT, RAISED)
                };
                (*name, index == self.selected, ink, paper)
            }),
        );
        let mut lines = vec![row(width, chips), row(width, Vec::new())];
        if let Some(demo) = &self.demo {
            let rows = height.saturating_sub(8).clamp(4, DEMO_ROWS);
            let mut body = crate::view::frame(demo, (width, DEMO_ROWS)).lines;
            let chrome = crate::atelier::bar_rows(DEMO_ROWS);
            body.truncate(body.len().saturating_sub(chrome));
            let skip = body.len().saturating_sub(rows).max(chrome.min(body.len()));
            lines.extend(body.into_iter().skip(skip));
        }
        lines
    }

    fn motion(&self, app: &App, width: usize) -> Vec<Line> {
        let text = |value: String, ink, bold| row(width, vec![(2, value, style(ink, PANEL, bold))]);
        let swatches = [
            ("success", SUCCESS),
            ("info", INFO),
            ("warning", WARNING),
            ("error", ERROR),
        ];
        let mut blocks = Vec::new();
        let mut names = Vec::new();
        for (index, (name, ink)) in swatches.into_iter().enumerate() {
            let column = 2 + index * 10;
            blocks.push((column, "████████".to_owned(), style(ink, PANEL, false)));
            names.push((column, name.to_owned(), style(LABEL, PANEL, false)));
        }
        let still = !app.settings.animations();
        let spinner = crate::message::sending_spinner(crate::session::epoch_millis(), still);
        let track = width.saturating_sub(6);
        let percent = PERCENTS[self.selected.min(PERCENTS.len() - 1)];
        let filled = track * percent / 100;
        vec![
            row(width, blocks),
            row(width, names),
            row(width, Vec::new()),
            text("Heading".into(), TEXT, true),
            text(
                "Text stays clear as the workspace updates.".into(),
                TEXT,
                false,
            ),
            text("Quiet detail".into(), SUBDUED, false),
            text(
                if still {
                    format!("{spinner} Working · motion reduced")
                } else {
                    format!("{spinner} Working")
                },
                INFO,
                false,
            ),
            text(crate::voice::wave(&WAVE), SUCCESS, false),
            row(
                width,
                vec![
                    (2, "━".repeat(filled), style(SUCCESS, PANEL, false)),
                    (
                        2 + filled,
                        "─".repeat(track.saturating_sub(filled)),
                        style(LABEL, PANEL, false),
                    ),
                ],
            ),
            text(format!("{percent}%"), INFO, true),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal;
    use ycoding_client::Location;

    fn app() -> App {
        App::new(
            Location {
                directory: "/tmp/ycoding/examples".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        )
    }

    fn shown(page: &Examples, app: &App) -> String {
        page.panel(app, (110, 44))
            .lines
            .iter()
            .map(|line| {
                terminal::cells(line, 110)
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_composer_example_draws_no_header_or_status_bar_of_its_own() {
        let text = shown(&Examples::new(Kind::Composer), &app());
        assert!(text.contains("Message YCoding"), "{text}");
        for chrome in ["commands", "Sandboxed", "BOARD"] {
            assert!(!text.contains(chrome), "{chrome}:\n{text}");
        }
    }

    #[test]
    fn the_composer_example_leaves_out_the_session_header() {
        let text = shown(&Examples::new(Kind::Composer), &app());
        assert!(!text.contains("Loading session"), "{text}");
    }

    #[test]
    fn each_composer_state_shows_the_real_composer_and_receipt() {
        let mut app = app();
        let mut page = Examples::new(Kind::Composer);
        assert!(shown(&page, &app).contains("EXAMPLE"));
        for (state, expected) in [
            ("Attached", "notes.txt"),
            ("Steer", "Also check the tests"),
            ("Failed", "Not sent"),
            ("Sent", "Queued"),
        ] {
            assert!(page.key(&mut app, Key::Right).0);
            let text = shown(&page, &app);
            assert!(text.contains(expected), "{state}: {text}");
        }
    }

    #[test]
    fn motion_switches_progress_and_escape_closes() {
        let mut app = app();
        let mut page = Examples::new(Kind::Motion);
        assert!(shown(&page, &app).contains("31%"));
        page.key(&mut app, Key::Right);
        assert!(shown(&page, &app).contains("85%"));
        assert!(!page.key(&mut app, Key::Escape).0);
    }
}
