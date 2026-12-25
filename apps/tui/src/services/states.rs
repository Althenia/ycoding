use crate::{
    actions::{Variant, toast},
    chrome::{BACKGROUND, BORDER, ERROR, LABEL, RAISED, SUCCESS, WARNING},
    dialog::{self, INFO, PANEL, Panel, SUBDUED, TEXT, row, style},
    session::App,
    style::{Color, ContentStyle},
    terminal::{self, Editor, Key, Line},
};
use std::io::Write as _;

const PAGES: [&str; 4] = [
    "Buttons & feedback",
    "Inputs & selectors",
    "Loading & recovery",
    "Overlays & sheets",
];
const IDLE: &str = "Select an action to see feedback.";
const ACTIONS: [&str; 6] = [
    "Continue",
    "Cancel",
    "Delete",
    "Open dialog",
    "Play cue",
    "Start work",
];
const UNDO: usize = 6;
const VIEWS: [&str; 4] = ["Auto", "Board", "Focus", "Timeline"];
const TABS: [&str; 3] = ["Board", "Focus", "Timeline"];
const STATES: [&str; 6] = ["Loading", "Empty", "Offline", "Stale", "Error", "Ready"];
const RETRY: usize = 6;
const OVERLAYS: [&str; 4] = ["Open dialog", "Bottom sheet", "⋯ Menu", "Show notice"];
const MENU: [&str; 3] = ["Rename", "Duplicate", "Archive"];
const CONFIRM: [&str; 2] = ["Confirm", "Cancel"];

pub(crate) type Cells = Vec<(usize, String, ContentStyle)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Dialog,
    Sheet,
    Menu,
}

impl Overlay {
    fn choices(self) -> &'static [&'static str] {
        match self {
            Self::Menu => &MENU,
            Self::Dialog | Self::Sheet => &CONFIRM,
        }
    }
}

#[derive(Default)]
pub(crate) struct Gallery {
    page: usize,
    focus: usize,
    feedback: Option<String>,
    working: bool,
    removed: bool,
    name: Editor,
    contact: Editor,
    seeded: bool,
    view: usize,
    manual: bool,
    tab: usize,
    volume: Option<usize>,
    state: usize,
    overlay: Option<(Overlay, usize)>,
}

impl Gallery {
    pub(crate) fn new() -> Self {
        let mut gallery = Self::default();
        gallery.contact.insert("person@");
        gallery.seeded = true;
        gallery
    }

    fn volume(&self) -> usize {
        self.volume.unwrap_or(50)
    }

    fn controls(&self) -> usize {
        match self.page {
            0 => ACTIONS.len() + usize::from(self.removed),
            1 => 6,
            2 => RETRY + 1,
            _ => OVERLAYS.len(),
        }
    }

    fn turn(&mut self, forward: bool) {
        let step = if forward { 1 } else { PAGES.len() - 1 };
        self.page = (self.page + step) % PAGES.len();
        self.focus = 0;
        self.overlay = None;
    }

    pub(crate) fn key(&mut self, app: &mut App, key: Key) -> bool {
        if let Some((overlay, choice)) = self.overlay {
            let count = overlay.choices().len();
            match key {
                Key::Escape => self.overlay = None,
                Key::Up | Key::Left | Key::BackTab => {
                    self.overlay = Some((overlay, (choice + count - 1) % count));
                }
                Key::Down | Key::Right | Key::Tab => {
                    self.overlay = Some((overlay, (choice + 1) % count));
                }
                Key::Enter => {
                    self.feedback = Some(format!("{} chosen", overlay.choices()[choice]));
                    self.overlay = None;
                }
                _ => {}
            }
            return true;
        }
        let count = self.controls();
        match key {
            Key::Escape => return false,
            Key::PageUp => self.turn(false),
            Key::PageDown => self.turn(true),
            Key::Up | Key::BackTab => self.focus = (self.focus + count - 1) % count,
            Key::Down | Key::Tab => self.focus = (self.focus + 1) % count,
            Key::Left => self.adjust(false),
            Key::Right => self.adjust(true),
            Key::Enter => self.activate(app),
            key if self.page == 1 && self.focus < 2 => {
                let input = if self.focus == 0 {
                    &mut self.name
                } else {
                    &mut self.contact
                };
                match key {
                    Key::Paste(text) => input.insert(text.trim()),
                    key => input.edit(key),
                }
            }
            Key::Char(' ') => self.activate(app),
            Key::Char('u') if self.removed => self.undo(),
            _ => {}
        }
        true
    }

    fn adjust(&mut self, forward: bool) {
        let step = |value: usize, len: usize| (value + if forward { 1 } else { len - 1 }) % len;
        match (self.page, self.focus) {
            (1, 2) => self.view = step(self.view, VIEWS.len()),
            (1, 4) => self.tab = step(self.tab, TABS.len()),
            (1, 5) => {
                let volume = self.volume();
                self.volume = Some(if forward {
                    (volume + 10).min(100)
                } else {
                    volume.saturating_sub(10)
                });
            }
            (1, 0 | 1) => {
                let input = if self.focus == 0 {
                    &mut self.name
                } else {
                    &mut self.contact
                };
                input.edit(if forward { Key::Right } else { Key::Left });
            }
            _ => {
                let count = self.controls();
                self.focus = step(self.focus.min(count - 1), count);
            }
        }
    }

    fn undo(&mut self) {
        self.removed = false;
        self.focus = 2;
        self.feedback = Some("Restored".into());
    }

    fn activate(&mut self, app: &mut App) {
        match self.page {
            0 => match self.focus {
                0 => self.feedback = Some("✓ Saved".into()),
                1 => self.feedback = Some("Cancelled · nothing changed".into()),
                2 => {
                    self.removed = true;
                    self.feedback = Some("Removed · u undo".into());
                }
                3 => self.overlay = Some((Overlay::Dialog, 0)),
                4 => {
                    let mut out = std::io::stdout();
                    let rang = out.write_all(b"\x07").and_then(|()| out.flush()).is_ok();
                    self.feedback = Some(
                        if rang {
                            "Cue sent to the terminal bell"
                        } else {
                            "The terminal bell is unavailable"
                        }
                        .into(),
                    );
                }
                5 => {
                    self.working = !self.working;
                    self.feedback = Some(
                        if self.working {
                            "⋯ Working · enter to finish"
                        } else {
                            "✓ Work finished"
                        }
                        .into(),
                    );
                }
                UNDO => self.undo(),
                _ => {}
            },
            1 => match self.focus {
                2 => self.view = (self.view + 1) % VIEWS.len(),
                3 => self.manual = !self.manual,
                4 => self.tab = (self.tab + 1) % TABS.len(),
                _ => self.focus = (self.focus + 1) % self.controls(),
            },
            2 => {
                if self.focus == RETRY {
                    self.state = 0;
                } else {
                    self.state = self.focus;
                }
            }
            _ => match self.focus {
                0 => self.overlay = Some((Overlay::Dialog, 0)),
                1 => self.overlay = Some((Overlay::Sheet, 0)),
                2 => self.overlay = Some((Overlay::Menu, 0)),
                _ => toast(
                    app,
                    Variant::Info,
                    Some("Notice"),
                    "This notice closes by itself",
                    4000,
                ),
            },
        }
    }

    pub(crate) fn panel(&self, size: (usize, usize)) -> Panel {
        let (_, _, width, height) = dialog::page_geometry(size);
        let mut lines = Vec::new();
        let cursor = match self.page {
            0 => {
                self.buttons_page(width, &mut lines);
                None
            }
            1 => self.inputs_page(width, height >= 32, &mut lines),
            2 => {
                self.loading_page(width, &mut lines);
                None
            }
            _ => {
                self.overlays_page(width, &mut lines);
                None
            }
        };
        if let Some((overlay, choice)) = self.overlay {
            overlay_box(overlay, choice, width, height, &mut lines);
        }
        page(
            size,
            "COMPONENT STATES",
            PAGES[self.page],
            "↑↓ focus · ←→ change · enter choose · pgup/pgdn page · esc close",
            lines,
            cursor,
        )
    }

    fn buttons_page(&self, width: usize, lines: &mut Vec<Line>) {
        let on = |index: usize| self.focus == index && self.overlay.is_none();
        let first = buttons(
            0,
            [
                (ACTIONS[0], on(0), BACKGROUND, SUCCESS),
                (ACTIONS[1], on(1), TEXT, RAISED),
                (ACTIONS[2], on(2), BACKGROUND, ERROR),
                ("Disabled", false, LABEL, PANEL),
            ],
        );
        let start = if self.working {
            "⋯ Working"
        } else {
            ACTIONS[5]
        };
        let second = buttons(
            0,
            [
                (ACTIONS[3], on(3), TEXT, RAISED),
                (ACTIONS[4], on(4), TEXT, RAISED),
                (start, on(5), TEXT, RAISED),
            ],
        );
        let mut body = vec![
            vec![(0, "Actions".into(), style(INFO, PANEL, true))],
            Vec::new(),
            first,
            second,
        ];
        if self.removed {
            body.push(vec![button(0, "Undo", on(UNDO), TEXT, RAISED)]);
        }
        lines.extend(card(width, 2, width.saturating_sub(4), body));
        lines.push(row(
            width,
            vec![(
                2,
                self.feedback.clone().unwrap_or_else(|| IDLE.into()),
                style(SUBDUED, PANEL, false),
            )],
        ));
    }

    fn inputs_page(
        &self,
        width: usize,
        tall: bool,
        lines: &mut Vec<Line>,
    ) -> Option<(usize, usize)> {
        let gap = |lines: &mut Vec<Line>| {
            if tall {
                lines.push(row(width, Vec::new()));
            }
        };
        let wide = width.saturating_sub(4);
        let mark = |index: usize| if self.focus == index { "› " } else { "  " };
        let label = |lines: &mut Vec<Line>, text: String| {
            lines.push(row(width, vec![(2, text, style(SUBDUED, PANEL, false))]));
        };
        let mut cursor = None;
        let contact = self.contact.text();
        let invalid = !contact.is_empty() && !valid_contact(&contact);
        for (index, name, value, placeholder) in [
            (0, "Workspace", self.name.text(), "Project name"),
            (1, "Contact", contact.clone(), "name@example.com"),
        ] {
            label(lines, format!("{}{name}", mark(index)));
            let shown = if value.is_empty() {
                (placeholder.to_owned(), style(LABEL, PANEL, false))
            } else {
                (value.clone(), style(TEXT, PANEL, false))
            };
            if self.focus == index {
                let column = 4 + terminal::cell_width(&value).min(wide.saturating_sub(5));
                cursor = Some((column, lines.len() + 1));
            }
            let ink = if index == 1 && invalid { ERROR } else { BORDER };
            lines.extend(boxed(
                width,
                2,
                wide,
                ink,
                vec![vec![(0, shown.0, shown.1)]],
            ));
            if index == 1 && invalid {
                lines.push(row(
                    width,
                    vec![(
                        4,
                        "Enter a full email address".into(),
                        style(ERROR, PANEL, false),
                    )],
                ));
            }
        }
        label(lines, "  Machine".into());
        lines.extend(boxed(
            width,
            2,
            wide,
            BORDER,
            vec![vec![(
                0,
                "Managed by this workspace".into(),
                style(LABEL, PANEL, false),
            )]],
        ));
        gap(lines);
        lines.push(row(
            width,
            vec![
                (2, format!("{}View", mark(2)), style(TEXT, PANEL, false)),
                (
                    wide.saturating_sub(12),
                    format!(" {} ▾ ", VIEWS[self.view]),
                    style(TEXT, RAISED, self.focus == 2),
                ),
            ],
        ));
        gap(lines);
        lines.push(row(
            width,
            vec![
                (
                    2,
                    format!("{}Save changes automatically", mark(3)),
                    style(TEXT, PANEL, false),
                ),
                (
                    wide.saturating_sub(5),
                    if self.manual { "[   ]" } else { "[ ✓ ]" }.into(),
                    style(SUCCESS, PANEL, self.focus == 3),
                ),
            ],
        ));
        gap(lines);
        let mut tabs: Cells = vec![(2, mark(4).trim_end().into(), style(TEXT, PANEL, false))];
        let mut column = 3;
        for (index, name) in TABS.iter().enumerate() {
            let text = format!(" {name} ");
            let next = column + terminal::cell_width(&text) + 1;
            let ink = if index == self.tab {
                style(INFO, RAISED, true)
            } else {
                style(SUBDUED, PANEL, false)
            };
            tabs.push((column, text, ink));
            column = next;
        }
        lines.push(row(width, tabs));
        gap(lines);
        label(lines, format!("{}Volume · {}%", mark(5), self.volume()));
        let track = wide.saturating_sub(4);
        let knob = self.volume() * track.saturating_sub(1) / 100;
        lines.push(row(
            width,
            vec![
                (4, "━".repeat(knob), style(SUCCESS, PANEL, false)),
                (4 + knob, "●".into(), style(SUCCESS, PANEL, true)),
                (
                    5 + knob,
                    "─".repeat(track.saturating_sub(knob + 1)),
                    style(BORDER, PANEL, false),
                ),
            ],
        ));
        cursor
    }

    fn loading_page(&self, width: usize, lines: &mut Vec<Line>) {
        let mut chips: Cells = Vec::new();
        let mut column = 2;
        for (index, name) in STATES.iter().enumerate() {
            let (fg, bg) = if index == self.state {
                (BACKGROUND, SUCCESS)
            } else {
                (TEXT, RAISED)
            };
            let cell = button(column, name, self.focus == index, fg, bg);
            column += terminal::cell_width(&cell.1) + 1;
            chips.push(cell);
        }
        lines.push(row(width, chips));
        lines.push(row(width, Vec::new()));
        let wide = width.saturating_sub(4);
        let room = wide.saturating_sub(4);
        let text = |value: &str, ink: Color| vec![(0, value.to_owned(), style(ink, PANEL, false))];
        let bar = |percent: usize| {
            vec![(
                0,
                "▄".repeat(room * percent / 100),
                style(RAISED, PANEL, false),
            )]
        };
        let known = "Last known: 3 sessions · 1 running";
        let mut body = match self.state {
            0 => vec![bar(40), bar(86), bar(74), bar(64)],
            1 => vec![
                text("Nothing here yet", TEXT),
                text("New items appear here.", SUBDUED),
            ],
            2 => vec![text("○ Offline", WARNING), text(known, SUBDUED)],
            3 => vec![
                text("Stale · refreshing has not finished", WARNING),
                text(known, SUBDUED),
            ],
            4 => vec![text("✗ Could not load", ERROR), text(known, SUBDUED)],
            _ => vec![
                text("✓ Ready", SUCCESS),
                text("3 sessions · 1 running", TEXT),
            ],
        };
        body.push(vec![button(
            0,
            "Retry",
            self.focus == RETRY,
            BACKGROUND,
            SUCCESS,
        )]);
        lines.extend(card(width, 2, wide, body));
    }

    fn overlays_page(&self, width: usize, lines: &mut Vec<Line>) {
        let row_of = buttons(
            0,
            OVERLAYS.iter().enumerate().map(|(index, label)| {
                (
                    *label,
                    self.focus == index && self.overlay.is_none(),
                    TEXT,
                    RAISED,
                )
            }),
        );
        lines.extend(card(
            width,
            2,
            width.saturating_sub(4),
            vec![
                vec![(0, "Overlay controls".into(), style(INFO, PANEL, true))],
                Vec::new(),
                row_of,
            ],
        ));
        if let Some(feedback) = &self.feedback {
            lines.push(row(
                width,
                vec![(2, feedback.clone(), style(SUBDUED, PANEL, false))],
            ));
        }
    }
}

/// The page frame shared by the component-state pages: eyebrow, title, the body from the fifth
/// row and a key hint on the last one. `cursor` is a column and a body row.
pub(crate) fn page(
    size: (usize, usize),
    eyebrow: &str,
    title: &str,
    hint: &str,
    body: Vec<Line>,
    cursor: Option<(usize, usize)>,
) -> Panel {
    const TOP: usize = 4;
    let (x, y, width, height) = dialog::page_geometry(size);
    let blank = || row(width, Vec::new());
    let mut lines = vec![
        blank(),
        row(
            width,
            vec![(2, eyebrow.to_owned(), style(LABEL, PANEL, false))],
        ),
        row(width, vec![(2, title.to_owned(), style(INFO, PANEL, true))]),
        blank(),
    ];
    lines.extend(body);
    while lines.len() + 1 < height {
        lines.push(blank());
    }
    lines.truncate(height.saturating_sub(1));
    lines.push(row(
        width,
        vec![(2, hint.to_owned(), style(SUBDUED, PANEL, false))],
    ));
    Panel {
        x,
        y,
        width,
        lines,
        cursor: cursor.map(|(column, line)| (x + column, y + TOP + line)),
    }
    .paged(size)
}

fn overlay_box(
    overlay: Overlay,
    choice: usize,
    width: usize,
    height: usize,
    lines: &mut Vec<Line>,
) {
    let (title, column) = match overlay {
        Overlay::Dialog => ("Confirm the action", width / 4),
        Overlay::Sheet => ("Bottom sheet", 2),
        Overlay::Menu => ("Menu", 2),
    };
    let wide = match overlay {
        Overlay::Dialog => width / 2,
        Overlay::Sheet => width.saturating_sub(4),
        Overlay::Menu => 24,
    }
    .max(20);
    let mut body = vec![vec![(0, title.to_owned(), style(TEXT, PANEL, true))]];
    let entries = overlay
        .choices()
        .iter()
        .enumerate()
        .map(|(index, label)| (*label, index == choice, TEXT, RAISED));
    if overlay == Overlay::Menu {
        body.extend(entries.map(|(label, focused, foreground, background)| {
            vec![button(0, label, focused, foreground, background)]
        }));
    } else {
        body.push(buttons(0, entries));
    }
    body.push(vec![(0, "esc closes".into(), style(LABEL, PANEL, false))]);
    let boxed = card(width, column, wide, body);
    if overlay == Overlay::Sheet {
        let top = height.saturating_sub(boxed.len() + 5);
        lines.resize_with(top.max(lines.len()), || row(width, Vec::new()));
    }
    lines.extend(boxed);
}

fn valid_contact(value: &str) -> bool {
    value
        .split_once('@')
        .is_some_and(|(name, host)| !name.is_empty() && host.contains('.'))
}

pub(crate) fn button(
    column: usize,
    label: &str,
    focused: bool,
    foreground: Color,
    background: Color,
) -> (usize, String, ContentStyle) {
    let text = if focused {
        format!("[{label}]")
    } else {
        format!(" {label} ")
    };
    (column, text, style(foreground, background, focused))
}

pub(crate) fn buttons<'a>(
    from: usize,
    entries: impl IntoIterator<Item = (&'a str, bool, Color, Color)>,
) -> Cells {
    let mut column = from;
    entries
        .into_iter()
        .map(|(label, focused, foreground, background)| {
            let cell = button(column, label, focused, foreground, background);
            column += terminal::cell_width(&cell.1) + 1;
            cell
        })
        .collect()
}

pub(crate) fn boxed(
    width: usize,
    column: usize,
    wide: usize,
    ink: Color,
    body: Vec<Cells>,
) -> Vec<Line> {
    let edge = style(ink, PANEL, false);
    let rule = "─".repeat(wide.saturating_sub(2));
    let mut lines = vec![row(width, vec![(column, format!("┌{rule}┐"), edge)])];
    for cells in body {
        let mut placed: Cells = vec![(column, "│".into(), edge)];
        placed.extend(
            cells
                .into_iter()
                .map(|(at, text, ink)| (column + 2 + at, text, ink)),
        );
        placed.push((column + wide.saturating_sub(1), "│".into(), edge));
        lines.push(row(width, placed));
    }
    lines.push(row(width, vec![(column, format!("└{rule}┘"), edge)]));
    lines
}

pub(crate) fn card(width: usize, column: usize, wide: usize, body: Vec<Cells>) -> Vec<Line> {
    boxed(width, column, wide, BORDER, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_client::Location;

    fn app() -> App {
        App::new(
            Location {
                directory: "/tmp/ycoding/states".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        )
    }

    fn shown(gallery: &Gallery) -> String {
        gallery
            .panel((110, 40))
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

    fn press(gallery: &mut Gallery, app: &mut App, keys: &[Key]) {
        for key in keys {
            assert!(gallery.key(app, key.clone()));
        }
    }

    #[test]
    fn delete_offers_undo_and_disabled_is_never_focused() {
        let (mut gallery, mut app) = (Gallery::new(), app());
        assert!(shown(&gallery).contains("Select an action to see feedback."));
        press(&mut gallery, &mut app, &[Key::Down, Key::Down, Key::Enter]);
        assert!(shown(&gallery).contains("Removed · u undo"));
        press(&mut gallery, &mut app, &[Key::Char('u')]);
        assert!(shown(&gallery).contains("Restored"));
    }

    #[test]
    fn an_incomplete_address_is_flagged_and_the_slider_moves() {
        let (mut gallery, mut app) = (Gallery::new(), app());
        press(&mut gallery, &mut app, &[Key::PageDown]);
        assert!(shown(&gallery).contains("Enter a full email address"));
        press(
            &mut gallery,
            &mut app,
            &[Key::Down, Key::Paste("example.com".into())],
        );
        assert!(!shown(&gallery).contains("Enter a full email address"));
        press(&mut gallery, &mut app, &[Key::Up, Key::Up, Key::Right]);
        assert!(shown(&gallery).contains("Volume · 60%"));
    }

    #[test]
    fn retry_keeps_the_last_known_values_until_it_is_chosen() {
        let (mut gallery, mut app) = (Gallery::new(), app());
        press(
            &mut gallery,
            &mut app,
            &[
                Key::PageDown,
                Key::PageDown,
                Key::Down,
                Key::Down,
                Key::Enter,
            ],
        );
        assert!(shown(&gallery).contains("Last known: 3 sessions"));
    }

    #[test]
    fn escape_closes_the_overlay_before_the_page() {
        let (mut gallery, mut app) = (Gallery::new(), app());
        press(
            &mut gallery,
            &mut app,
            &[Key::PageUp, Key::Down, Key::Enter],
        );
        assert!(shown(&gallery).contains("Bottom sheet"));
        press(&mut gallery, &mut app, &[Key::Escape]);
        assert!(!shown(&gallery).contains("esc closes"));
        assert!(!gallery.key(&mut app, Key::Escape));
    }

    #[test]
    fn a_tall_inputs_page_separates_its_rows_and_aligns_their_labels() {
        let gallery = Gallery::new();
        let mut lines = Vec::new();
        gallery.inputs_page(100, true, &mut lines);
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();
        let at = |needle: &str| {
            text.iter()
                .position(|line| line.contains(needle))
                .expect(needle)
        };
        let column = |needle: &str| text[at(needle)].find(needle);
        assert_eq!(at("Save changes") - at("View"), 2);
        assert_eq!(column("View"), column("Save changes"));
        assert_eq!(column("View"), column("Board"));
    }
}
