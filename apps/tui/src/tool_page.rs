mod menus;
mod sessions;
mod turn;

pub(crate) use menus::current_tool;

use crate::{
    atelier,
    chrome::{self, BACKGROUND, INFO, LABEL, RAISED, SUBDUED, SUCCESS, TEXT},
    dialog::style,
    palette::Command,
    session::App,
    terminal::{self, Frame, Key, Line},
};
use std::{cell::Cell, cell::RefCell, ops::Range};

const PAD: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Attach,
    More,
    Location,
    Manage,
    Goal,
    Profile,
    ToolDetails,
    Recall,
    SideChats,
    VoiceMenu,
    MeetingMenu,
    Destination(&'static str),
}

#[derive(Default)]
pub(crate) struct Cursor {
    pub(crate) selected: usize,
    pub(crate) expanded: Option<usize>,
    pub(crate) target: Option<String>,
    pub(crate) writing: Option<String>,
    pub(crate) turn: crate::recall::Turn,
    scroll: Option<usize>,
}

pub(crate) struct Page {
    pub(crate) detail: Option<Box<crate::session::destinations::Detail>>,
    pub(crate) kind: Kind,
    pub(crate) cursor: Cursor,
    offset: Cell<usize>,
    hits: RefCell<Vec<(usize, Range<usize>, usize)>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Act {
    Run(Command),
    Copy(String),
    Tab(String),
    Shell(String, String),
    Source(String),
    Expand(usize),
    Turn(crate::recall::Turn),
    EditGoal,
    VoiceSettings,
    Switch(String),
    Side(Key),
    Focus(String),
    Type(String, Key),
    Send(String),
    Close,
}

impl Act {
    fn identity(&self) -> String {
        match self {
            Self::Switch(id) | Self::Focus(id) | Self::Send(id) | Self::Type(id, _) => id.clone(),
            Self::Copy(text) => crate::session::destinations::fingerprint(text.as_bytes()),
            _ => format!("{self:?}"),
        }
    }
}

enum Block {
    Head(String),
    Text(String),
    Soft(String),
    Gap,
    Item {
        title: String,
        detail: String,
        mark: bool,
        act: Act,
    },
    Buttons(Vec<(String, Act)>),
    Field {
        text: String,
        focused: bool,
        act: Act,
    },
}

fn item(title: impl Into<String>, detail: impl Into<String>, act: Act) -> Block {
    Block::Item {
        title: title.into(),
        detail: detail.into(),
        mark: false,
        act,
    }
}

fn buttons<const N: usize>(entries: [(&str, Act); N]) -> Block {
    Block::Buttons(
        entries
            .into_iter()
            .map(|(label, act)| (label.to_owned(), act))
            .collect(),
    )
}

fn safe(text: &str) -> String {
    terminal::safe(text).replace('\n', " ")
}

impl Page {
    pub(crate) fn open(kind: Kind) -> Self {
        Self {
            kind,
            detail: None,
            cursor: Cursor::default(),
            offset: Cell::new(0),
            hits: RefCell::default(),
        }
    }

    pub(crate) fn pin_latest_tool(&mut self, app: &App) {
        self.cursor.target = turn::latest_tool(app);
    }

    pub(crate) fn editing(&self) -> bool {
        self.cursor.writing.is_some()
            || self
                .detail
                .as_deref()
                .is_some_and(crate::session::destinations::Detail::editing)
    }

    pub(crate) fn popup(&self) -> bool {
        self.detail.is_none()
            && matches!(self.kind, Kind::More | Kind::VoiceMenu | Kind::MeetingMenu)
    }

    pub(crate) fn heading(&self) -> &'static str {
        if let Some(detail) = self.detail.as_deref() {
            return detail.title();
        }
        match self.kind {
            Kind::Destination(id) => crate::session::destinations::title(id),
            Kind::Attach => "Attach",
            Kind::More => "More tools",
            Kind::Location => "New chat location",
            Kind::Manage => "Manage session",
            Kind::Goal => "Session goal",
            Kind::Profile => "Profile & effort",
            Kind::ToolDetails => "Tool details",
            Kind::Recall => "Cue & Recall",
            Kind::SideChats => "Side chats",
            Kind::VoiceMenu => "Voice",
            Kind::MeetingMenu => "Meeting",
        }
    }

    fn blocks(&self, app: &App) -> Vec<Block> {
        match self.kind {
            Kind::Destination(_) | Kind::Attach | Kind::Location | Kind::Manage => Vec::new(),
            Kind::More => menus::more(app),
            Kind::Goal => turn::goal(app),
            Kind::Profile => turn::profile(app),
            Kind::ToolDetails => turn::tool_details(app, &self.cursor),
            Kind::Recall => turn::recall(app, &self.cursor),
            Kind::SideChats => sessions::side_chats(app, &self.cursor),
            Kind::VoiceMenu => menus::voice(app),
            Kind::MeetingMenu => menus::meeting(app),
        }
    }

    fn actions(&self, app: &App) -> Vec<Act> {
        self.blocks(app)
            .into_iter()
            .flat_map(|block| match block {
                Block::Item { act, .. } | Block::Field { act, .. } => vec![act],
                Block::Buttons(entries) => entries.into_iter().map(|(_, act)| act).collect(),
                _ => Vec::new(),
            })
            .collect()
    }

    pub(crate) fn key(&mut self, app: &App, key: &Key, size: (usize, usize)) -> Option<Act> {
        let actions = self.actions(app);
        let last = actions.len().saturating_sub(1);
        let selected = self.cursor.selected.min(last);
        if self.kind == Kind::SideChats {
            if let Some(chat) = self.cursor.writing.clone() {
                match key {
                    Key::Escape => self.cursor.writing = None,
                    Key::Enter => return Some(Act::Send(chat)),
                    Key::Char(_) | Key::Paste(_) | Key::Newline | Key::Backspace => {
                        return Some(Act::Type(chat, key.clone()));
                    }
                    Key::Click { .. } => {}
                    _ => return None,
                }
                if *key == Key::Escape {
                    return None;
                }
            }
            match key {
                Key::Char('n' | 'r') | Key::Ctrl('n') => return Some(Act::Side(key.clone())),
                Key::Char('m') => return Some(Act::Run(Command::Btw)),
                Key::Char('i') => {
                    return actions.into_iter().find(|act| matches!(act, Act::Focus(_)));
                }
                _ => {}
            }
        }
        let offset = self.offset.get();
        let view = if self.popup() {
            popup_rows(size.1).1.max(1)
        } else {
            atelier::page_body(size, 0).1.saturating_sub(1).max(1)
        };
        match key {
            Key::Up | Key::Wheel { up: true, .. } if selected == 0 => {
                self.cursor.scroll = Some(offset.saturating_sub(1));
            }
            Key::Down | Key::Wheel { up: false, .. } if selected == last => {
                self.cursor.scroll = Some(offset + 1);
            }
            Key::PageUp => self.cursor.scroll = Some(offset.saturating_sub(view)),
            Key::PageDown => self.cursor.scroll = Some(offset + view),
            Key::Click { .. } => {}
            _ => self.cursor.scroll = None,
        }
        match key {
            Key::Escape => return Some(Act::Close),
            Key::Up | Key::Left | Key::BackTab | Key::Wheel { up: true, .. } => {
                self.cursor.selected = selected.saturating_sub(1);
            }
            Key::Down | Key::Right | Key::Tab | Key::Wheel { up: false, .. } => {
                self.cursor.selected = (selected + 1).min(last);
            }
            Key::Home => {
                self.cursor.selected = 0;
                self.cursor.scroll = Some(0);
            }
            Key::End => {
                self.cursor.selected = last;
                self.cursor.scroll = Some(usize::MAX);
            }
            Key::Enter
                if self.popup() && !self.hits.borrow().iter().any(|(_, _, i)| *i == selected) =>
            {
                return None;
            }
            Key::Enter => return actions.into_iter().nth(selected),
            Key::Click { row, col } => {
                let line = if self.popup() {
                    Some(*row)
                } else {
                    atelier::page_row(*row, size, 0).map(|row| row + self.offset.get())
                };
                let hit = self
                    .hits
                    .borrow()
                    .iter()
                    .find(|(at, cols, _)| {
                        Some(*at) == line
                            && if self.popup() {
                                cols.contains(col)
                            } else {
                                atelier::page_col(*col, size).is_some_and(|x| cols.contains(&x))
                            }
                    })
                    .map(|(_, _, index)| *index);
                let index = hit?;
                self.cursor.selected = index;
                return actions.into_iter().nth(index);
            }
            _ => {}
        }
        if self.kind == Kind::SideChats
            && let Some(Act::Switch(id)) = actions.get(self.cursor.selected)
            && crate::composer::side_view(app)
                .chats
                .iter()
                .any(|(chat, _)| chat == id)
        {
            self.cursor.target = Some(id.clone());
        }
        None
    }

    fn layout(&self, app: &App, width: usize, pad: usize, bg: crate::style::Color) -> Laid {
        let blocks = self.blocks(app);
        let count = self.actions(app).len();
        let selected = self.cursor.selected.min(count.saturating_sub(1));
        let room = width.saturating_sub(pad * 2).max(1);
        let mut laid = Laid::default();
        let plain = |text: String, color, bold, bg| {
            chrome::line(
                vec![
                    (style(TEXT, bg, false), " ".repeat(pad)),
                    (style(color, bg, bold), terminal::trim_cells(&text, room)),
                ],
                width,
                bg,
            )
        };
        let mut index = 0;
        for block in blocks {
            match block {
                Block::Head(text) => laid.lines.push(plain(text, INFO, true, bg)),
                Block::Text(text) => {
                    for part in terminal::wrap(&text, room) {
                        laid.lines.push(plain(part, TEXT, false, bg));
                    }
                }
                Block::Soft(text) => {
                    for part in terminal::wrap(&text, room) {
                        laid.lines.push(plain(part, LABEL, false, bg));
                    }
                }
                Block::Gap => laid.lines.push(chrome::line(Vec::new(), width, bg)),
                Block::Item {
                    title,
                    detail,
                    mark,
                    ..
                } => {
                    let on = index == selected;
                    let row_bg = if on { RAISED } else { bg };
                    if on {
                        laid.selected = laid.lines.len();
                    }
                    let title = if mark { format!("{title} ✓") } else { title };
                    let color = if mark { SUCCESS } else { TEXT };
                    for (text, color) in [(title, color), (detail, LABEL)] {
                        if text.is_empty() {
                            continue;
                        }
                        let cols = if self.popup() {
                            pad..pad + terminal::cell_width(&terminal::trim_cells(&text, room))
                        } else {
                            0..width
                        };
                        laid.hits.push((laid.lines.len(), cols, index));
                        laid.lines.push(plain(text, color, on, row_bg));
                    }
                    index += 1;
                }
                Block::Field { text, focused, .. } => {
                    let on = focused || index == selected;
                    let mut parts = Vec::new();
                    if text.is_empty() && !focused {
                        parts.push(("Reply in this thread".to_owned(), LABEL));
                    } else {
                        let text =
                            terminal::safe_multiline(&text) + if focused { "▏" } else { "" };
                        for line in text.split('\n') {
                            parts.extend(
                                terminal::wrap(line, room)
                                    .into_iter()
                                    .map(|part| (part, TEXT)),
                            );
                        }
                    }
                    for (part, color) in parts {
                        if on {
                            laid.selected = laid.lines.len();
                        }
                        laid.hits.push((laid.lines.len(), 0..width, index));
                        laid.lines.push(plain(part, color, false, RAISED));
                    }
                    index += 1;
                }
                Block::Buttons(entries) => {
                    let mut spans = vec![(style(TEXT, bg, false), " ".repeat(pad))];
                    let mut column = pad;
                    for (label, _) in entries {
                        let label = format!(" {label} ");
                        let wide = terminal::cell_width(&label);
                        if column > pad && column + wide > width {
                            laid.lines
                                .push(chrome::line(std::mem::take(&mut spans), width, bg));
                            spans.push((style(TEXT, bg, false), " ".repeat(pad)));
                            column = pad;
                        }
                        let on = index == selected;
                        if on {
                            laid.selected = laid.lines.len();
                        }
                        let ink = if on {
                            style(BACKGROUND, SUCCESS, true)
                        } else {
                            style(SUBDUED, RAISED, false)
                        };
                        laid.hits
                            .push((laid.lines.len(), column..column + wide, index));
                        spans.push((ink, label));
                        spans.push((style(TEXT, bg, false), " ".into()));
                        column += wide + 1;
                        index += 1;
                    }
                    laid.lines.push(chrome::line(spans, width, bg));
                }
            }
        }
        laid
    }
}

#[derive(Default)]
struct Laid {
    lines: Vec<Line>,
    hits: Vec<(usize, Range<usize>, usize)>,
    selected: usize,
}

pub(crate) fn frame(app: &App, page: &Page, size: (usize, usize), tick: usize) -> Frame {
    let (width, height) = atelier::page_body(size, 0);
    if let Some(detail) = page.detail.as_deref() {
        return detail.frame(app, size, tick);
    }
    let mut laid = page.layout(app, width, PAD, BACKGROUND);
    laid.lines.insert(0, chrome::empty(width));
    let view = height.saturating_sub(1);
    let max = laid.lines.len().saturating_sub(view);
    let offset = page
        .cursor
        .scroll
        .unwrap_or_else(|| (laid.selected + 1).saturating_sub(view.saturating_mul(2) / 3))
        .min(max);
    page.offset.set(offset);
    *page.hits.borrow_mut() = laid
        .hits
        .into_iter()
        .map(|(line, cols, index)| (line + 1, cols, index))
        .collect();
    let mut lines: Vec<Line> = laid.lines.into_iter().skip(offset).take(view).collect();
    lines.resize_with(view, || chrome::empty(width));
    lines.push(hint_line(
        page,
        width,
        PAD,
        BACKGROUND,
        (offset, max - offset),
    ));
    let body = Frame {
        width,
        lines,
        cursor: None,
    };
    let frame = atelier::page_frame(app, size, page.heading(), tick, body, 0);
    let actions = page.actions(app);
    let (x, y, _, _) = atelier::page_geometry(size);
    let hits = page
        .hits
        .borrow()
        .iter()
        .filter_map(|(line, cols, index)| {
            let row = line.checked_sub(offset).filter(|r| *r < view)?;
            let action = actions.get(*index)?;
            let click = Key::Click {
                col: x + cols.start,
                row: y + row,
            };
            Some(atelier::Hotspot {
                row,
                cols: cols.clone(),
                intent: atelier::Intent::Item(
                    format!("{}:{index}:{}", page.heading(), action.identity()),
                    vec![click],
                ),
            })
        })
        .collect();
    atelier::page_hits(app, size, 0, hits);
    frame
}

fn hint_line(
    page: &Page,
    width: usize,
    pad: usize,
    bg: crate::style::Color,
    (above, below): (usize, usize),
) -> Line {
    let hint = page_hint(page.cursor.writing.is_some(), above, below);
    let hint = terminal::trim_cells(&hint, width.saturating_sub(pad * 2));
    chrome::line(
        vec![
            (style(TEXT, bg, false), " ".repeat(pad)),
            (style(SUBDUED, bg, false), hint),
        ],
        width,
        bg,
    )
}

pub(crate) fn page_hint(writing: bool, above: usize, below: usize) -> String {
    let mut hint = if writing {
        "esc leaves the box".to_owned()
    } else {
        "esc close".to_owned()
    };
    if above + below > 0 {
        let arrows = match (above > 0, below > 0) {
            (true, true) => "↑↓ more",
            (true, false) => "↑ more",
            _ => "↓ more",
        };
        hint.push_str(&format!(" · {arrows} · PgUp PgDn scroll"));
    }
    hint
}

fn popup_rows(rows: usize) -> (usize, usize) {
    let margin = usize::from(rows >= 4);
    (margin, rows - 2 * margin - usize::from(rows >= 2))
}

pub(crate) fn popup(app: &App, page: &Page, frame: &mut Frame) {
    let width = 34.min(frame.width);
    let pad = 2.min(width.saturating_sub(1) / 2);
    let laid = page.layout(app, width, pad, RAISED);
    let height = (laid.lines.len() + 3).min(frame.lines.len());
    let (margin, view) = popup_rows(height);
    let max = laid.lines.len().saturating_sub(view);
    let first = page
        .cursor
        .scroll
        .unwrap_or_else(|| (laid.selected + 1).saturating_sub(view))
        .min(max);
    page.offset.set(first);
    let top = frame.lines.len().saturating_sub(height + 6);
    let more = (page.kind == Kind::More)
        .then(|| {
            frame.lines.iter().rev().find_map(|line| {
                line.text
                    .find("  more")
                    .map(|at| terminal::cell_width(&line.text[..at]) + 2)
            })
        })
        .flatten();
    let left = if matches!(page.kind, Kind::VoiceMenu | Kind::MeetingMenu) {
        frame.width.saturating_sub(width + 1)
    } else if let Some(more) = more {
        more.saturating_sub(2)
            .min(frame.width.saturating_sub(width))
    } else {
        1.min(frame.width.saturating_sub(width))
    };
    let blank = chrome::line(Vec::new(), width, RAISED);
    let hint = hint_line(page, width, pad, RAISED, (first, max - first));
    for (at, target) in frame.lines[top..top + height].iter_mut().enumerate() {
        let line = if (margin..margin + view).contains(&at) {
            &laid.lines[first + at - margin]
        } else if at == margin + view {
            &hint
        } else {
            &blank
        };
        crate::dialog::cover_row(target, frame.width, left, line, width);
    }
    *page.hits.borrow_mut() = laid
        .hits
        .into_iter()
        .filter_map(|(line, cols, index)| {
            let row = line.checked_sub(first).filter(|at| *at < view)?;
            let cols = left + cols.start..left + cols.end.min(width);
            (!cols.is_empty()).then_some((top + margin + row, cols, index))
        })
        .collect();
    let actions = page.actions(app);
    *app.page_spots.borrow_mut() = page
        .hits
        .borrow()
        .iter()
        .filter_map(|(row, cols, index)| {
            let action = actions.get(*index)?;
            let click = Key::Click {
                row: *row,
                col: cols.start,
            };
            Some(atelier::Hotspot {
                row: *row,
                cols: cols.clone(),
                intent: atelier::Intent::Item(
                    format!("{}:{index}:{}", page.heading(), action.identity()),
                    vec![click],
                ),
            })
        })
        .collect();
    frame.cursor = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SIZE: (usize, usize) = (140, 42);

    fn app() -> App {
        App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        )
    }

    fn text(app: &App, page: &Page) -> String {
        frame(app, page, SIZE, 0)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn popup_replaces_complete_cells() {
        let app = app();
        let mut page = Page::open(Kind::More);
        let base = Line::new(format!("界{}界keep", "x".repeat(32)), terminal::Ink::Normal);
        let mut frame = Frame {
            width: 40,
            lines: vec![base; 24],
            cursor: Some((1, 5)),
        };
        popup(&app, &page, &mut frame);
        let grid = crate::testing::grid(&frame);
        assert!(grid.rows().iter().any(|row| row.contains("Sessions")));
        assert_eq!(grid.rows()[5], format!("{}keep", " ".repeat(36)));
        assert!(frame.cursor.is_none());
        assert!(
            grid.row(5)[1..35]
                .iter()
                .all(|cell| cell.bg == crate::testing::rgb(RAISED))
        );
        frame.lines.truncate(6);
        assert_eq!(page.key(&app, &Key::End, (40, 6)), None);
        popup(&app, &page, &mut frame);
        let rows = crate::testing::grid(&frame).rows();
        let row = rows
            .iter()
            .position(|line| line.contains("Artifacts"))
            .expect("selected action visible after resize");
        assert_eq!(
            page.key(&app, &Key::Click { row, col: 3 }, (40, 6)),
            Some(Act::Run(Command::Files))
        );
        assert!(page.hits.borrow().iter().all(|(y, _, _)| *y < 6));
    }

    #[test]
    fn recall_rows_give_plain_reasons_and_only_the_recall_page_lists_nothing_shown() {
        let mut app = app();
        app.transcript.messages = vec![json!({"id":"msg_run","type":"user","time":{"created":1}})];
        let cases = [
            (
                "c1",
                "tool_error",
                "shell",
                "tool-error",
                "tool error in shell",
                "reason tool error",
            ),
            (
                "c2",
                "path",
                "apps/store/writer.rs",
                "path",
                "file path apps/store/writer.rs",
                "reason file path",
            ),
        ];
        for (cue, kind, subject, reason, _, _) in cases {
            app.recall.event(&json!({"type":"session.cue.detected","id":format!("evt_{cue}"),"created":2,"data":{"cueID":cue,"kind":kind,"subject":subject}}));
            app.recall.event(&json!({"type":"session.recall.recorded","id":format!("rec_{cue}"),"created":3,"data":{"key":cue,"trigger":"cue","cueID":cue,"methods":["exact"],"outcome":"injected","items":[{"kind":"memory","id":"facts/writer","stage":"injected","method":"exact","reason":reason,"source":{"id":"facts/writer","revision":"r1"}}],"elapsedMs":3,"injectedTokens":12}}));
        }
        app.recall.event(&json!({"type":"session.recall.recorded","id":"rec_none","created":4,"data":{"key":"none","trigger":"prompt","methods":[],"outcome":"abstained","abstention":"below_threshold","items":[],"elapsedMs":2,"injectedTokens":0}}));
        let row = |id: &str| {
            let entry = app
                .recall
                .entries
                .iter()
                .find(|entry| entry["id"] == id)
                .unwrap();
            crate::recall::lines(entry, true, false, 120)
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        for (cue, _, _, _, title, reason) in cases {
            let drawn = row(&format!("rec_{cue}"));
            assert!(drawn.contains(title) && drawn.contains(reason), "{drawn}");
            assert!(
                !drawn.contains("tool_error") && !drawn.contains("tool-error"),
                "{drawn}"
            );
        }
        assert_eq!(row("rec_none"), "");
        assert_eq!(crate::recall::Sequence::new(&app).len(), 3);
        let page = text(&app, &Page::open(Kind::Recall));
        assert!(
            page.contains("Nothing shown: too little evidence"),
            "{page}"
        );
        assert!(page.contains("tool error in shell"), "{page}");
    }

    #[test]
    fn session_goal_page_without_a_goal_offers_to_set_one() {
        let mut app = app();
        app.autonomy = json!({});
        let mut page = Page::open(Kind::Goal);
        let shown = text(&app, &page);
        assert!(shown.contains("NO GOAL"), "{shown}");
        assert!(shown.contains("Set goal"), "{shown}");
        assert_eq!(page.key(&app, &Key::Enter, SIZE), Some(Act::EditGoal));
    }

    #[test]
    fn voice_and_meeting_menus_without_a_profile_say_what_is_missing_and_offer_settings() {
        let mut app = app();
        app.capabilities.loaded = true;
        app.capabilities.voice_setup_issue = Some("No voice profile is configured".into());
        app.capabilities.meeting_setup_issue = Some("No meeting profile is configured".into());
        for (kind, issue) in [
            (Kind::VoiceMenu, "No voice profile"),
            (Kind::MeetingMenu, "No meeting profile"),
        ] {
            let mut page = Page::open(kind);
            let mut base = Frame {
                width: SIZE.0,
                lines: vec![chrome::empty(SIZE.0); SIZE.1],
                cursor: None,
            };
            popup(&app, &page, &mut base);
            let shown = base
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(shown.contains(issue), "{shown}");
            assert_eq!(page.key(&app, &Key::Enter, SIZE), Some(Act::VoiceSettings));
        }
    }

    #[test]
    fn more_tools_menu_lists_every_tool_and_escape_closes_it() {
        let app = app();
        let mut page = Page::open(Kind::More);
        let mut base = Frame {
            width: SIZE.0,
            lines: vec![chrome::empty(SIZE.0); SIZE.1],
            cursor: None,
        };
        popup(&app, &page, &mut base);
        let shown = base
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for label in [
            "Sessions",
            "Projects",
            "Activity",
            "Running",
            "Review",
            "Changes",
            "Context",
            "Usage",
            "Settings",
            "Artifacts",
        ] {
            assert!(shown.contains(label), "{label} missing in {shown}");
        }
        assert_eq!(page.key(&app, &Key::Escape, SIZE), Some(Act::Close));
    }

    #[test]
    fn more_tools_opens_above_the_word_that_opened_it() {
        let app = app();
        let page = Page::open(Kind::More);
        let mut base = Frame {
            width: SIZE.0,
            lines: vec![chrome::empty(SIZE.0); SIZE.1],
            cursor: None,
        };
        let word = format!("{}  more", " ".repeat(40));
        base.lines[SIZE.1 - 3] = chrome::line(
            vec![(style(TEXT, BACKGROUND, false), word)],
            SIZE.0,
            BACKGROUND,
        );
        popup(&app, &page, &mut base);
        let (row, line) = base
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("Sessions"))
            .expect("menu");
        assert!(row > SIZE.1 / 4, "{row}");
        assert!(line.text.find("Sessions").is_some_and(|at| at >= 40));
    }
}
