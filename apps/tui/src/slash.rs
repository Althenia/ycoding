use crate::style::{Color, ContentStyle};
use crate::{
    chrome::{LABEL, SELECTED, SUBDUED, SUCCESS, TEXT},
    dialog::style,
    palette::Command,
    terminal::{Ink, Line, safe, trim_cells},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const BORDER: Color = crate::chrome::BORDER;
const OFFSET: Color = crate::dialog::PANEL;
const FOOTER: &str = "↑↓ move Enter accept Tab complete Esc close";

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub name: String,
    pub description: String,
    pub aliases: Vec<String>,
    pub command: Option<Command>,
}

pub(crate) fn catalog(app: &crate::session::App) -> Vec<Entry> {
    let mut result = crate::palette::slash_entries(app)
        .into_iter()
        .map(|(command, title, names)| Entry {
            name: names[0].into(),
            description: title.into(),
            aliases: names[1..].iter().map(|alias| (*alias).to_owned()).collect(),
            command: Some(command),
        })
        .collect::<Vec<_>>();
    let mut names = std::collections::HashSet::with_capacity(app.commands.len());
    for command in &app.commands {
        let Some(name) = crate::wire::field(command, "name") else {
            continue;
        };
        names.insert(name);
        result.push(Entry {
            name: name.into(),
            description: crate::wire::field(command, "description")
                .unwrap_or_default()
                .into(),
            aliases: Vec::new(),
            command: None,
        });
    }
    for skill in &app.skill_catalog {
        let Some(name) = crate::wire::field(skill, "id") else {
            continue;
        };
        if skill["slash"] != true || names.contains(name) {
            continue;
        }
        result.push(Entry {
            name: name.into(),
            description: crate::wire::field(skill, "description")
                .unwrap_or_default()
                .into(),
            aliases: Vec::new(),
            command: None,
        });
    }
    result.sort_by(|left, right| left.name.cmp(&right.name));
    result
}

pub(crate) fn search(text: &str, cursor: usize) -> &str {
    text.get(1..cursor.max(1)).unwrap_or_default()
}

pub(crate) fn matches(entries: &[Entry], search: &str) -> Vec<usize> {
    if search.is_empty() {
        return (0..entries.len()).collect();
    }
    let displays = entries
        .iter()
        .map(|entry| format!("/{}", entry.name))
        .collect::<Vec<_>>();
    let aliases = entries
        .iter()
        .map(|entry| {
            entry
                .aliases
                .iter()
                .map(|alias| format!("/{alias}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>();
    let items = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            vec![
                displays[index].as_str(),
                entry.description.as_str(),
                aliases[index].as_str(),
            ]
        })
        .collect::<Vec<_>>();
    let prefix = format!("/{search}");
    let boosted = displays
        .iter()
        .map(|display| display.starts_with(&prefix))
        .collect::<Vec<_>>();
    crate::fuzzy::command_rank(search, &items, |index, _, combined| {
        if boosted[index] {
            combined * 2.0
        } else {
            combined
        }
    })
}

pub(crate) fn window(count: usize, selected: usize, rows: usize) -> usize {
    if rows == 0 || count == 0 {
        return 0;
    }
    let index = selected.min(count - 1);
    (index + 1)
        .saturating_sub(rows)
        .min(count.saturating_sub(rows))
}

pub(crate) fn rows(count: usize, anchor: usize) -> usize {
    10.min(count.max(1)).min(anchor.saturating_sub(6).max(1))
}

pub(crate) struct Popup {
    pub top: usize,
    pub lines: Vec<Line>,
}

pub(crate) fn completion_popup(
    entries: &[crate::completion::Entry],
    selected: usize,
    width: usize,
    anchor: usize,
    empty: &str,
) -> Popup {
    let height = 10.min(entries.len().max(1)).min(anchor.max(1));
    let top = anchor.saturating_sub(height);
    let start = window(entries.len(), selected, height);
    let mut lines = Vec::new();
    if entries.is_empty() {
        let mut row = Row::new(width, OFFSET);
        row.put(2, empty, SUBDUED, false, width.saturating_sub(1));
        lines.push(row.line());
    }
    for (index, entry) in entries.iter().enumerate().skip(start).take(height) {
        let active = index == selected;
        let mut row = Row::new(width, if active { SELECTED } else { OFFSET });
        let display = crate::terminal::safe(&entry.display);
        row.put(2, &display, TEXT, active, width.saturating_sub(1));
        let at = 3 + display.width();
        row.put(
            at,
            &crate::terminal::safe(&entry.description),
            SUBDUED,
            false,
            width.saturating_sub(1),
        );
        lines.push(row.line());
    }
    Popup { top, lines }
}

struct Row {
    cells: Vec<(ContentStyle, String)>,
}

impl Row {
    fn new(width: usize, fill: Color) -> Self {
        let mut cells = vec![(style(TEXT, OFFSET, false), " ".to_owned()); width];
        for cell in cells.iter_mut().take(width.saturating_sub(1)).skip(1) {
            cell.0 = style(TEXT, fill, false);
        }
        for index in [0, width.saturating_sub(1)] {
            if let Some(cell) = cells.get_mut(index) {
                let selected = index == 0 && fill == SELECTED;
                *cell = (
                    style(
                        if selected {
                            crate::chrome::ACTIVE
                        } else {
                            BORDER
                        },
                        OFFSET,
                        selected,
                    ),
                    "┃".into(),
                );
            }
        }
        Self { cells }
    }

    fn put(&mut self, mut col: usize, text: &str, fg: Color, bold: bool, end: usize) {
        for part in text.graphemes(true) {
            let width = part.width();
            if width == 0 {
                continue;
            }
            if col + width > end {
                break;
            }
            let bg = self.cells[col].0.background_color.unwrap_or(OFFSET);
            let cell = style(fg, bg, bold);
            self.cells[col] = (cell, part.to_owned());
            for index in 1..width {
                self.cells[col + index] = (cell, String::new());
            }
            col += width;
        }
    }

    fn line(self) -> Line {
        let mut spans: Vec<(ContentStyle, String)> = Vec::new();
        for (cell, text) in self.cells {
            match spans.last_mut() {
                Some((last, value)) if *last == cell => value.push_str(&text),
                _ => spans.push((cell, text)),
            }
        }
        let mut line = Line::new(
            spans
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<String>(),
            Ink::Normal,
        );
        line.spans = spans;
        line
    }
}

pub(crate) fn popup(
    entries: &[Entry],
    shown: &[usize],
    selected: usize,
    search: &str,
    width: usize,
    anchor: usize,
) -> Popup {
    let height = rows(shown.len(), anchor);
    let top = anchor.saturating_sub(height + 5);
    let end = width.saturating_sub(3);
    let mut lines = Vec::new();
    let mut header = Row::new(width, OFFSET);
    header.put(4, "/ COMMANDS", LABEL, false, end);
    let count = format!("{} of {}", shown.len(), entries.len());
    header.put(end.saturating_sub(count.width()), &count, LABEL, false, end);
    lines.push(header.line());
    lines.push(separator(width));
    if shown.is_empty() {
        let mut row = Row::new(width, OFFSET);
        row.put(
            2,
            "No matching commands",
            SUBDUED,
            false,
            width.saturating_sub(1),
        );
        lines.push(row.line());
    }
    let longest = entries
        .iter()
        .map(|entry| entry.name.width() + 1)
        .max()
        .unwrap_or(0);
    let room = end.saturating_sub(4);
    let column = (width / 4)
        .saturating_sub(5)
        .max(longest.min(room / 2))
        .min(room);
    let start = window(shown.len(), selected, height);
    let prefix = format!("/{}", search.to_lowercase());
    for (offset, index) in shown.iter().skip(start).take(height).enumerate() {
        let entry = &entries[*index];
        let active = start + offset == selected;
        let mut row = Row::new(width, if active { SELECTED } else { OFFSET });
        let display = trim_cells(&format!("/{}", safe(&entry.name)), column);
        let matched = if display.to_lowercase().starts_with(&prefix) {
            prefix.chars().count()
        } else {
            0
        };
        let accent = if active { crate::chrome::INFO } else { SUCCESS };
        let limit = (4 + column).min(end);
        let head = display.chars().take(matched).collect::<String>();
        let tail = display.chars().skip(matched).collect::<String>();
        row.put(4, &head, accent, true, limit);
        row.put(4 + head.width(), &tail, TEXT, active, limit);
        let description = trim_cells(
            &safe(entry.description.trim_start()),
            end.saturating_sub(limit + 1),
        );
        row.put(limit + 1, &description, SUBDUED, false, end);
        lines.push(row.line());
    }
    lines.push(separator(width));
    let mut footer = Row::new(width, OFFSET);
    footer.put(4, FOOTER, SUBDUED, false, end);
    lines.push(footer.line());
    Popup { top, lines }
}

fn separator(width: usize) -> Line {
    let mut row = Row::new(width, OFFSET);
    row.put(
        1,
        &"─".repeat(width.saturating_sub(2)),
        BORDER,
        false,
        width.saturating_sub(1),
    );
    row.line()
}

pub(crate) fn splice(base: &Line, width: usize, popup: Line, cols: std::ops::Range<usize>) -> Line {
    let mut shown = crate::dialog::replace_row(base, width, cols, &popup, None);
    shown.hit = None;
    shown.node = None;
    shown.copy = crate::terminal::CopyMeta::Normal;
    shown
}

pub(crate) fn hidden_text(text: &str) -> bool {
    let mut parts = text.split_whitespace();
    let first = parts.next();
    let second = parts.next();
    first.is_some()
        && second.is_some()
        && parts.next().is_none()
        && text.starts_with(|ch: char| !ch.is_whitespace())
        && text.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_edges_slash_clears_styled_crossings_and_only_the_obscured_link_range() {
        use crate::terminal::{self, Ink, LinkSpan};
        let mut parent = Line::new("a界123界b", Ink::Normal);
        let mut ancestor = crate::dialog::style(crate::chrome::ERROR, crate::chrome::BAND, true);
        ancestor.attributes.set(crate::style::Attribute::Reverse);
        parent.spans.push((ancestor, parent.text.clone()));
        parent.links.push(LinkSpan {
            cols: 0..9,
            url: "https://example.org/visible".into(),
        });
        let mut popup = Line::new(" 好  ", Ink::Normal);
        popup.spans = terminal::cells(&popup, 5);
        let shown = splice(&parent, 9, popup, 2..7);
        assert_eq!(shown.text, "a  好   b");
        let cells = terminal::cells(&shown, 9);
        let clean = crate::style::ContentStyle {
            background_color: ancestor.background_color,
            ..Default::default()
        };
        for x in [1, 7] {
            let mut col = 0;
            let raw = shown
                .spans
                .iter()
                .find(|(_, text)| {
                    col += terminal::cell_width(text);
                    col > x
                })
                .unwrap();
            assert_eq!(raw.0, clean);
            assert_eq!(cells[x].1, " ");
            assert_eq!(
                cells[x].0,
                crate::style::ContentStyle {
                    foreground_color: Some(crate::chrome::TEXT),
                    ..clean
                }
            );
        }
        for col in 0..9 {
            assert_eq!(
                shown.link_at(col),
                if col == 0 || col == 8 {
                    parent.link_at(col)
                } else {
                    None
                }
            );
        }
    }

    #[test]
    fn a_compact_command_keeps_its_name_selection_and_editor_edges() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_commands".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = serde_json::json!({"id":"ses_commands", "title":"Editor"});
        app.commands =
            vec![serde_json::json!({"name":"format-document", "description":"Format this file"})];
        app.draft.insert("/format-doc");
        app.slash = Some(0);
        for (size, left, right) in [((80, 24), 2, 77), ((140, 40), 32, 96)] {
            app.rail.open = size.0 == 140;
            let frame = crate::view::frame(&app, size);
            let grid = crate::testing::grid(&frame);
            let lines = grid.rows();
            let choice = lines
                .iter()
                .position(|line| line.contains("Format this file"))
                .unwrap_or_else(|| panic!("{size:?}: {}", lines.join("\n")));
            assert!(lines[choice].contains("/format-document "));
            let cells = grid.row(choice);
            assert_eq!(cells[left].symbol(), "┃");
            assert_eq!(cells[right].symbol(), "┃");
            assert_eq!(cells[left].fg, crate::testing::rgb(crate::chrome::ACTIVE));
            assert!(
                cells[left + 1..right]
                    .iter()
                    .all(|cell| cell.bg == crate::testing::rgb(crate::chrome::SELECTED))
            );
            assert!(lines[size.1 - 8].contains("❯  /format-doc"));
            assert_eq!(app.draft.text(), "/format-doc");
            if size.0 == 140 {
                assert!(lines.iter().any(|line| line.contains("Files & artifacts")));
                assert!(
                    lines
                        .iter()
                        .any(|line| line.contains("No changes reported"))
                );
            }
        }
    }

    #[test]
    fn window_keeps_the_selection_resident() {
        assert_eq!(window(42, 0, 10), 0);
        assert_eq!(window(42, 12, 10), 3);
        assert_eq!(window(42, 41, 10), 32);
        assert_eq!(window(3, 2, 10), 0);
    }

    #[test]
    fn two_token_commands_close_the_menu() {
        assert!(hidden_text("/cd src"));
        assert!(hidden_text("/cd src "));
        assert!(!hidden_text("/mo "));
        assert!(!hidden_text("/cd src more"));
    }

    #[test]
    fn v3_aliases_match_in_slash_menu() {
        let entries = vec![
            Entry {
                name: "swarm".into(),
                description: "Swarm".into(),
                aliases: vec!["team".into()],
                command: Some(Command::Swarm),
            },
            Entry {
                name: "status".into(),
                description: "View status".into(),
                aliases: vec!["monitor".into()],
                command: Some(Command::Status),
            },
            Entry {
                name: "debug".into(),
                description: "View debug info".into(),
                aliases: Vec::new(),
                command: Some(Command::Debug),
            },
            Entry {
                name: "shells".into(),
                description: "Shell output".into(),
                aliases: Vec::new(),
                command: Some(Command::Shells),
            },
            Entry {
                name: "context".into(),
                description: "Open context breakdown".into(),
                aliases: Vec::new(),
                command: Some(Command::Context),
            },
            Entry {
                name: "scrap".into(),
                description: "Open scrap screen".into(),
                aliases: Vec::new(),
                command: Some(Command::Scrap),
            },
            Entry {
                name: "commands".into(),
                description: "Commands".into(),
                aliases: Vec::new(),
                command: Some(Command::Commands),
            },
            Entry {
                name: "voice".into(),
                description: "Voice conversation".into(),
                aliases: Vec::new(),
                command: Some(Command::Voice),
            },
        ];
        assert!(
            matches(&entries, "team")
                .iter()
                .any(|&i| entries[i].name == "swarm")
        );
        assert!(
            matches(&entries, "monitor")
                .iter()
                .any(|&i| entries[i].name == "status")
        );
        assert!(
            !matches(&entries, "monitor")
                .iter()
                .any(|&i| entries[i].name == "debug")
        );
        for name in ["shells", "context", "scrap", "commands", "voice"] {
            assert_eq!(
                matches(&entries, name)
                    .first()
                    .map(|&i| entries[i].name.as_str()),
                Some(name)
            );
        }
    }
}
