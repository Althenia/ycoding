use crate::style::Color;
use crate::{
    dialog::style,
    session::App,
    terminal::{self, Editor, Key, Line},
    wire::field,
};
use serde_json::Value;
use std::cell::RefCell;
use unicode_segmentation::UnicodeSegmentation;

const HINT: &str = "enter/↓ next · shift+enter/↑ previous · esc close";
const LABEL: Color = Color::Rgb {
    r: 154,
    g: 166,
    b: 190,
};
const SUBDUED: Color = Color::Rgb {
    r: 182,
    g: 192,
    b: 212,
};
const BACKGROUND: Color = Color::Rgb {
    r: 17,
    g: 22,
    b: 34,
};
pub(crate) const ACTIVE: Color = Color::Rgb {
    r: 130,
    g: 180,
    b: 255,
};

#[derive(Default)]
pub(crate) struct State {
    open: bool,
    page_failed: bool,
    query: Editor,
    active: Option<Match>,
    cache: RefCell<Option<SearchCache>>,
}

struct SearchCache {
    query: String,
    root: bool,
    messages: Vec<Value>,
    matches: Vec<Match>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Match {
    pub message: String,
    pub part: String,
    offset: usize,
}

pub(crate) fn open(app: &mut App) {
    app.find = State {
        open: true,
        ..State::default()
    };
}

pub(crate) fn engaged(app: &App) -> bool {
    app.find.open
}

pub(crate) fn page_cursor(app: &App) -> Option<&str> {
    (app.online && app.fresh && !app.paging && pending_pages(app) && !app.find.page_failed)
        .then_some(app.transcript.before.as_deref())
        .flatten()
}

fn pending_pages(app: &App) -> bool {
    engaged(app) && !app.find.query.text().trim().is_empty() && app.transcript.before.is_some()
}

pub(crate) fn paged(app: &mut App, loaded: bool) {
    if !engaged(app) || app.find.query.text().trim().is_empty() {
        return;
    }
    app.find.page_failed = !loaded;
    if loaded {
        let first = active(app);
        if first != app.find.active {
            if let Some(found) = &first {
                jump(app, found);
            }
            app.find.active = first;
        }
    }
}

pub(crate) fn key(app: &mut App, key: &Key) -> bool {
    match key {
        Key::Escape => app.find.open = false,
        Key::Enter | Key::Down => step(app, 1),
        Key::Newline | Key::Up => step(app, -1),
        Key::Char(_)
        | Key::Paste(_)
        | Key::Backspace
        | Key::Delete
        | Key::Left
        | Key::Right
        | Key::Home
        | Key::End
        | Key::Ctrl('u') => {
            let before = app.find.query.text().clone();
            let input = match key {
                Key::Paste(text) => Key::Paste(text.replace('\n', " ")),
                key => key.clone(),
            };
            app.find.query.edit(input);
            if app.find.query.text() != before {
                app.find.page_failed = false;
                let first = matches(app).into_iter().next();
                app.find.active = first.clone();
                if let Some(found) = first {
                    jump(app, &found);
                }
            }
        }
        _ => return false,
    }
    true
}

fn step(app: &mut App, direction: isize) {
    let found = matches(app);
    if found.is_empty() {
        return;
    }
    let count = found.len() as isize;
    let current = app
        .find
        .active
        .as_ref()
        .and_then(|active| found.iter().position(|item| item == active))
        .map_or(0, |at| at as isize);
    let next = found[((current + direction + count) % count) as usize].clone();
    jump(app, &next);
    app.find.active = Some(next);
}

fn jump(app: &mut App, found: &Match) {
    let user = app
        .transcript
        .messages
        .iter()
        .find(|message| field(message, "id") == Some(found.message.as_str()))
        .is_some_and(|message| message["type"] == "user");
    crate::browse::align(app, found.message.clone(), usize::from(user));
}

pub(crate) fn matches(app: &App) -> Vec<Match> {
    let query = app.find.query.text().trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let root = app.transcript.info["parentID"].is_null();
    let mut cache = app.find.cache.borrow_mut();
    if let Some(cached) = cache.as_ref()
        && cached.query == query
        && cached.root == root
        && cached.messages == app.transcript.messages
    {
        return cached.matches.clone();
    }
    let matches = app
        .transcript
        .messages
        .iter()
        .flat_map(|message| {
            let id = field(message, "id").unwrap_or_default().to_owned();
            entries(message, root)
                .into_iter()
                .flat_map(|(part, text)| {
                    let text = text.to_lowercase();
                    text.match_indices(&query)
                        .map(|(offset, _)| Match {
                            message: id.clone(),
                            part: part.clone(),
                            offset,
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    *cache = Some(SearchCache {
        query,
        root,
        messages: app.transcript.messages.clone(),
        matches: matches.clone(),
    });
    matches
}

fn entries(message: &Value, root: bool) -> Vec<(String, String)> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    match field(message, "type") {
        Some("user") => vec![("message".into(), text(&message["text"]))],
        Some("shell") => vec![(
            "message".into(),
            format!(
                "{} {}",
                text(&message["command"]),
                text(&message["output"]["output"])
            ),
        )],
        Some("assistant") => {
            let mut texts = 0;
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| match field(part, "type") {
                    Some("text") => {
                        texts += 1;
                        Some((format!("text:{}", texts - 1), text(&part["text"])))
                    }
                    Some("tool") if crate::message::tool_visible(part, root) => {
                        let input = &part["state"]["input"];
                        let summary = crate::message::primitive_summary(if input.is_string() {
                            &Value::Null
                        } else {
                            input
                        });
                        let name = text(&part["name"]);
                        let label = [name, summary]
                            .into_iter()
                            .filter(|item| !item.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        Some((text(&part["id"]), label))
                    }
                    _ => None,
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

pub(crate) fn active(app: &App) -> Option<Match> {
    let found = matches(app);
    app.find
        .active
        .as_ref()
        .filter(|active| found.contains(active))
        .cloned()
        .or_else(|| found.into_iter().next())
}

pub(crate) fn bar(app: &App, width: usize) -> Option<(Vec<Line>, usize)> {
    if !app.find.open {
        return None;
    }
    let found = matches(app);
    let count = if pending_pages(app) {
        if app.find.page_failed {
            "Search incomplete"
        } else {
            "Searching…"
        }
        .into()
    } else if !found.is_empty() {
        let at = app
            .find
            .active
            .as_ref()
            .and_then(|active| found.iter().position(|item| item == active))
            .unwrap_or(0);
        format!("{} of {}", at + 1, found.len())
    } else if !app.find.query.text().is_empty() {
        "No matches".into()
    } else {
        String::new()
    };
    let (text, fg) = if app.find.query.text().is_empty() {
        ("Find in active history".to_owned(), SUBDUED)
    } else {
        (terminal::safe(&app.find.query.text()), LABEL)
    };
    let hint = terminal::cell_width(HINT) as f64;
    let counted = terminal::cell_width(&count) as f64;
    let room = width.saturating_sub(9) as f64;
    let minimum = (terminal::cell_width(&text) + 1) as f64;
    let fixed = 4.0 + counted + hint;
    let (label, input, counted, hint) = if fixed + minimum <= room {
        (4.0, room - fixed, counted, hint)
    } else {
        let scale = 1.0 - (fixed + minimum - room).min(fixed) / fixed;
        (4.0 * scale, minimum, counted * scale, hint * scale)
    };
    let start = 3.0 + label + 1.0;
    let count_at = start + input + 1.0;
    let hint_at = count_at + counted + 1.0;
    let column = |value: f64| value.floor() as usize;
    let shown = terminal::trim_cells(&text, column(input));
    let rows = terminal::wrap(HINT, (hint.floor() as usize).max(1));
    let base = style(SUBDUED, BACKGROUND, false);
    let mut cells = vec![
        (3, "Find".to_owned(), style(LABEL, BACKGROUND, false)),
        (column(start), shown, style(fg, BACKGROUND, false)),
    ];
    if !count.is_empty() {
        cells.push((column(count_at), count, base));
    }
    let lines = rows
        .iter()
        .enumerate()
        .map(|(index, hint)| {
            let mut cells = if index == 0 {
                cells.clone()
            } else {
                Vec::new()
            };
            cells.push((column(hint_at), hint.clone(), base));
            painted(width, cells)
        })
        .collect::<Vec<_>>();
    let cursor = column(start) + app.find.query.cursor_cells().min(column(input));
    Some((lines, cursor))
}

fn painted(width: usize, cells: Vec<(usize, String, crate::style::ContentStyle)>) -> Line {
    let mut row = vec![(style(SUBDUED, BACKGROUND, false), " ".to_owned()); width];
    for (column, text, cell) in cells {
        let mut at = column;
        for grapheme in text.graphemes(true) {
            let size = terminal::cell_width(grapheme);
            if size == 0 || at + size > width {
                continue;
            }
            row[at] = (cell, grapheme.to_owned());
            for offset in 1..size {
                row[at + offset].1 = String::new();
            }
            at += size;
        }
    }
    let mut spans: Vec<(crate::style::ContentStyle, String)> = Vec::new();
    for (cell, text) in row {
        match spans.last_mut() {
            Some((last, value)) if *last == cell => value.push_str(&text),
            _ => spans.push((cell, text)),
        }
    }
    crate::chrome::line(spans, width, BACKGROUND)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::{check, sample};

    fn typed(app: &mut App, text: &str, size: (usize, usize)) {
        for letter in text.chars() {
            app.press(Key::Char(letter), size);
        }
    }

    #[test]
    fn find_bar_matches_the_bun_oracle() {
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            let mut app = sample();
            crate::browse::palette(&mut app, "Find in active history", size);
            assert!(engaged(&app));
            failures.extend(check("find", &app, size));
            typed(&mut app, "answer 2", size);
            failures.extend(check("find-query", &app, size));
        }
        let size = (110, 50);
        let mut app = sample();
        crate::browse::palette(&mut app, "Find in active history", size);
        typed(&mut app, "answer 2", size);
        app.press(Key::Enter, size);
        failures.extend(check("find-next", &app, size));
        let mut app = sample();
        crate::browse::palette(&mut app, "Find in active history", size);
        typed(&mut app, "answer 2", size);
        app.press(Key::Up, size);
        failures.extend(check("find-previous", &app, size));
        app.press(Key::Escape, size);
        assert!(!engaged(&app));
        let mut app = sample();
        crate::browse::palette(&mut app, "Find in active history", size);
        typed(&mut app, "zzqx", size);
        failures.extend(check("find-none", &app, size));
        let mut app = sample();
        crate::browse::palette(&mut app, "Find in active history", size);
        typed(&mut app, "answer 2", size);
        app.press(Key::Escape, size);
        failures.extend(check("find-close", &app, size));
        assert!(app.draft.text().is_empty());
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn find_pages_to_an_older_match_and_stops_on_selection_change() {
        let mut app = sample();
        let id = app.id.clone().unwrap();
        let page = |id: &str, message: &str, text: &str, before: Option<&str>| {
            let mut value = serde_json::json!({"sourceEpoch":"epoch","session":{"id":id},
                "watermark":{"aggregateID":id,"seq":1},"messages":[{"type":"user","id":message,"text":text}]});
            if let Some(before) = before {
                value["before"] = serde_json::json!(before);
            }
            value
        };
        app.transcript
            .latest(&id, "epoch", page(&id, "msg_head", "recent", Some("first")))
            .unwrap();
        assert_eq!(page_cursor(&app), None);
        open(&mut app);
        key(&mut app, &Key::Paste("hidden needle".into()));
        assert_eq!(page_cursor(&app), Some("first"));
        assert!(bar(&app, 110).unwrap().0[0].text.contains("Searching"));
        app.paging = true;
        assert_eq!(page_cursor(&app), None);
        app.paging = false;
        let loaded = app
            .transcript
            .older(
                &id,
                "epoch",
                "first",
                page(&id, "msg_middle", "middle", Some("second")),
            )
            .unwrap();
        paged(&mut app, loaded);
        assert_eq!(page_cursor(&app), Some("second"));
        assert!(matches(&app).is_empty());
        let loaded = app
            .transcript
            .older(
                &id,
                "epoch",
                "second",
                page(&id, "msg_match", "hidden needle", Some("third")),
            )
            .unwrap();
        paged(&mut app, loaded);
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "msg_match");
        assert_eq!(active(&app).unwrap().message, "msg_match");
        key(&mut app, &Key::Escape);
        assert_eq!(page_cursor(&app), None);
        open(&mut app);
        key(&mut app, &Key::Paste("hidden needle".into()));
        assert_eq!(page_cursor(&app), Some("third"));
        app.switch("ses_other".into());
        assert!(!engaged(&app));
        assert_eq!(page_cursor(&app), None);
        assert!(matches(&app).is_empty());
    }

    #[test]
    fn cached_matches_follow_message_and_visibility_changes() {
        let mut app = sample();
        app.transcript.messages = vec![serde_json::json!({
            "id": "m1", "type": "assistant", "content": [
                {"type":"text", "text":"needle"},
                {"type":"tool", "id":"hidden", "name":"subagent", "state":{"status":"running", "input":{"text":"needle"}}}
            ]
        })];
        open(&mut app);
        app.find.query.insert("needle");
        let before = matches(&app);
        assert_eq!(matches(&app), before);
        app.transcript.messages[0]["content"][0]["text"] = serde_json::json!("changed");
        assert!(!matches(&app).iter().any(|found| found.part == "text:0"));
        app.transcript
            .messages
            .push(serde_json::json!({"id":"m2", "type":"user", "text":"needle"}));
        assert!(matches(&app).iter().any(|found| found.message == "m2"));
    }

    #[test]
    fn matches_cover_user_text_tools_and_shell_output() {
        let mut app = sample();
        app.transcript.messages.push(serde_json::json!({
            "id": "msg_tools", "type": "assistant",
            "content": [
                {"type": "text", "text": ""},
                {"type": "text", "text": "needle"},
                {"type": "tool", "id": "prt_1", "name": "read", "state": {"status": "completed", "input": {"path": "needle.rs"}}},
            ],
        }));
        app.transcript.messages.push(serde_json::json!({
            "id": "msg_shell", "type": "shell", "command": "echo", "output": {"output": "Needle"},
        }));
        open(&mut app);
        app.find.query.insert("needle");
        let found = matches(&app)
            .into_iter()
            .map(|item| (item.message, item.part))
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            [
                ("msg_tools".to_owned(), "text:1".to_owned()),
                ("msg_tools".to_owned(), "prt_1".to_owned()),
                ("msg_shell".to_owned(), "message".to_owned()),
            ]
        );
    }
}
