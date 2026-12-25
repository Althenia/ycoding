use crate::style::Color;
use crate::{
    dialog::style,
    session::App,
    terminal::{self, Editor, Key, Line},
    transcript::Placed,
    wire::field,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashMap,
    hash::{DefaultHasher, Hash as _, Hasher as _},
    io,
    rc::Rc,
};
use unicode_segmentation::UnicodeSegmentation;
use ycoding_client::transcript::Place;

const HINT: &str = "enter/↓ next · shift+enter/↑ previous · esc close";
const LABEL: Color = crate::chrome::LABEL;
const SUBDUED: Color = crate::chrome::SUBDUED;
const BACKGROUND: Color = crate::chrome::BACKGROUND;
pub(crate) const ACTIVE: Color = crate::chrome::INFO;

#[derive(Default)]
pub(crate) struct State {
    open: bool,
    page_failed: bool,
    seeking: bool,
    wrapped: bool,
    query: Editor,
    active: Option<Match>,
    cache: RefCell<Option<SearchCache>>,
}

struct SearchCache {
    query: String,
    root: bool,
    messages: u64,
    matches: Rc<Matches>,
}

/// Every match in the loaded rows, counted per part because one part can hold millions.
#[derive(Debug, Default)]
pub(crate) struct Matches(Vec<Hits>);

#[derive(Debug)]
struct Hits {
    message: String,
    part: String,
    before: usize,
    count: usize,
}

impl Matches {
    fn add(&mut self, message: &str, part: String, count: usize) {
        if count > 0 {
            self.0.push(Hits {
                message: message.to_owned(),
                part,
                before: self.len(),
                count,
            });
        }
    }

    fn len(&self) -> usize {
        self.0.last().map_or(0, |hits| hits.before + hits.count)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, index: usize) -> Option<Match> {
        let at = self
            .0
            .partition_point(|hits| hits.before + hits.count <= index);
        self.0.get(at).map(|hits| hits.nth(index - hits.before))
    }

    fn position(&self, found: &Match) -> Option<usize> {
        self.0
            .iter()
            .find(|hits| hits.message == found.message && hits.part == found.part)
            .filter(|hits| found.nth < hits.count)
            .map(|hits| hits.before + found.nth)
    }
}

impl Hits {
    fn nth(&self, nth: usize) -> Match {
        Match {
            message: self.message.clone(),
            part: self.part.clone(),
            nth,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Match {
    pub message: String,
    pub part: String,
    nth: usize,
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
    (app.online
        && app.fresh
        && !app.paging
        && !app.transcript.bounded
        && pending_pages(app)
        && !app.find.page_failed)
        .then_some(app.transcript.before.as_deref())
        .flatten()
}

fn pending_pages(app: &App) -> bool {
    engaged(app)
        && !app.find.query.text().trim().is_empty()
        && if app.transcript.bounded {
            app.find.seeking || app.find.page_failed
        } else {
            app.transcript.before.is_some()
        }
}

fn seek(app: &mut App, from: Place, wrapped: bool) {
    app.find.seeking = true;
    app.find.page_failed = false;
    app.find.wrapped = wrapped;
    app.transcript.want(Place::Search {
        text: app.find.query.text().trim().to_owned(),
        from: Box::new(from),
    });
}

/// Asks the service for the nearest match outside the loaded rows, if there can be one.
fn seek_beyond(app: &mut App, forward: bool) -> bool {
    let transcript = &app.transcript;
    if !transcript.bounded {
        return false;
    }
    let (from, wrapped) = if forward {
        match (&transcript.after, &transcript.before) {
            (Some(after), _) => (Place::After(after.clone()), false),
            (None, Some(_)) => (Place::Oldest, true),
            (None, None) => return false,
        }
    } else {
        match &transcript.before {
            Some(before) => (Place::Before(before.clone()), !transcript.away()),
            None if transcript.away() => (Place::Newest, true),
            None => return false,
        }
    };
    seek(app, from, wrapped);
    true
}

pub(crate) fn settled(app: &mut App, session: &str, place: &Place, page: &Value) -> io::Result<()> {
    let Place::Search { text, .. } = place else {
        return Ok(());
    };
    if !engaged(app) || !app.find.seeking || app.find.query.text().trim() != text {
        return Ok(());
    }
    let forward = place.forward();
    let cursor = field(page, if forward { "after" } else { "before" }).map(|cursor| {
        if forward {
            Place::After(cursor.to_owned())
        } else {
            Place::Before(cursor.to_owned())
        }
    });
    if let Some(message) = field(page, "found") {
        let epoch = app.epoch.clone();
        if app.transcript.place(session, &epoch, place, page)? == Placed::Again {
            return Ok(());
        }
        if let Some(found) = nearest(app, message, forward) {
            app.find.seeking = false;
            jump(app, &found);
            app.find.active = Some(found);
            return Ok(());
        }
    }
    let wrapped = app.find.wrapped;
    match cursor {
        Some(from) => seek(app, from, wrapped),
        None if !wrapped => seek(
            app,
            if forward {
                Place::Oldest
            } else {
                Place::Newest
            },
            true,
        ),
        None => {
            app.find.seeking = false;
            app.transcript.cancel_jump();
        }
    }
    Ok(())
}

pub(crate) fn failed(app: &mut App, place: &Place) {
    if matches!(place, Place::Search { .. }) {
        app.find.seeking = false;
        app.find.page_failed = true;
    }
}

/// The match in `message`, or the next one the search passes in the loaded rows.
fn nearest(app: &App, message: &str, forward: bool) -> Option<Match> {
    let places: HashMap<_, _> = app
        .transcript
        .messages
        .iter()
        .enumerate()
        .filter_map(|(at, row)| Some((field(row, "id")?, at)))
        .collect();
    let from = *places.get(message)?;
    let found = matches(app);
    let mut hits = found
        .0
        .iter()
        .filter_map(|hits| Some((*places.get(hits.message.as_str())?, hits)));
    if forward {
        hits.find(|(at, _)| *at >= from)
            .map(|(_, hits)| hits.nth(0))
    } else {
        hits.rfind(|(at, _)| *at <= from)
            .map(|(_, hits)| hits.nth(hits.count - 1))
    }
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
        Key::Escape => {
            app.find.open = false;
            app.find.seeking = false;
            app.transcript.cancel_jump();
        }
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
                app.find.seeking = false;
                app.transcript.cancel_jump();
                let first = matches(app).get(0);
                app.find.active = first.clone();
                if let Some(found) = first {
                    jump(app, &found);
                } else if !app.find.query.text().trim().is_empty() {
                    seek_beyond(app, false);
                }
            }
        }
        _ => return false,
    }
    true
}

fn step(app: &mut App, direction: isize) {
    let found = matches(app);
    if app.find.seeking || app.find.query.text().trim().is_empty() {
        return;
    }
    if found.is_empty() {
        seek_beyond(app, direction > 0);
        return;
    }
    let count = found.len() as isize;
    let current = app
        .find
        .active
        .as_ref()
        .and_then(|active| found.position(active))
        .map_or(0, |at| at as isize);
    if !(0..count).contains(&(current + direction)) && seek_beyond(app, direction > 0) {
        return;
    }
    let Some(next) = found.get(((current + direction + count) % count) as usize) else {
        return;
    };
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
    crate::navigate::jumped(app);
    crate::browse::align(app, found.message.clone(), usize::from(user));
}

pub(crate) fn matches(app: &App) -> Rc<Matches> {
    let query = app.find.query.text().trim().to_lowercase();
    if query.is_empty() {
        return Rc::default();
    }
    let root = app.transcript.info["parentID"].is_null();
    let mut hasher = DefaultHasher::new();
    app.transcript.messages.hash(&mut hasher);
    let messages = hasher.finish();
    let mut cache = app.find.cache.borrow_mut();
    if let Some(cached) = cache.as_ref()
        && cached.query == query
        && cached.root == root
        && cached.messages == messages
    {
        return cached.matches.clone();
    }
    let mut matches = Matches::default();
    for message in &app.transcript.messages {
        let id = field(message, "id").unwrap_or_default();
        entries(message, root, |part, text| {
            matches.add(id, part, text.to_lowercase().matches(&query).count());
        });
    }
    let matches = Rc::new(matches);
    *cache = Some(SearchCache {
        query,
        root,
        messages,
        matches: matches.clone(),
    });
    matches
}

/// Visits the parts of a message a person can see, one text at a time.
fn entries(message: &Value, root: bool, mut visit: impl FnMut(String, &str)) {
    let text = |value: &'_ Value| value.as_str().unwrap_or_default().to_owned();
    match field(message, "type") {
        Some("user") => visit(
            "message".into(),
            message["text"].as_str().unwrap_or_default(),
        ),
        Some("shell") => visit(
            "message".into(),
            &format!(
                "{} {}",
                message["command"].as_str().unwrap_or_default(),
                message["output"]["output"].as_str().unwrap_or_default()
            ),
        ),
        Some("assistant") => {
            let mut texts = 0;
            for part in message["content"].as_array().into_iter().flatten() {
                match field(part, "type") {
                    Some("text") => {
                        visit(
                            format!("text:{texts}"),
                            part["text"].as_str().unwrap_or_default(),
                        );
                        texts += 1;
                    }
                    Some("tool") if crate::message::tool_visible(part, root) => {
                        let input = &part["state"]["input"];
                        let summary = crate::message::primitive_summary(if input.is_string() {
                            &Value::Null
                        } else {
                            input
                        });
                        let label = [text(&part["name"]), summary]
                            .into_iter()
                            .filter(|item| !item.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        visit(text(&part["id"]), &label);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn active(app: &App) -> Option<Match> {
    let found = matches(app);
    app.find
        .active
        .as_ref()
        .filter(|active| found.position(active).is_some())
        .cloned()
        .or_else(|| found.get(0))
}

pub(crate) fn bar(app: &App, width: usize) -> Option<(Vec<Line>, usize)> {
    if !app.find.open {
        return None;
    }
    let found = matches(app);
    let count = if pending_pages(app) {
        if app.find.page_failed {
            "Search stopped: older history could not be read"
        } else {
            "Searching…"
        }
        .into()
    } else if !found.is_empty() {
        let at = app
            .find
            .active
            .as_ref()
            .and_then(|active| found.position(active))
            .unwrap_or(0);
        let more =
            app.transcript.bounded && (app.transcript.before.is_some() || app.transcript.away());
        format!(
            "{} of {}{}",
            at + 1,
            found.len(),
            if more { "+" } else { "" }
        )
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
    fn find_asks_the_service_for_matches_outside_the_loaded_rows() {
        let mut app = sample();
        let id = app.id.clone().unwrap();
        app.epoch = "epoch".into();
        app.transcript.bounded = true;
        let page = |message: Option<(&str, &str)>, extra: Value| {
            let mut value = serde_json::json!({"sourceEpoch":"epoch","session":{"id":id},
                "watermark":{"aggregateID":id,"seq":1},"messages":message.map(|(id, text)|
                    serde_json::json!({"type":"user","id":id,"text":text})).into_iter().collect::<Vec<_>>()});
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            value
        };
        app.transcript
            .latest(
                &id,
                "epoch",
                page(
                    Some(("msg_head", "recent")),
                    serde_json::json!({"before":"head"}),
                ),
            )
            .unwrap();
        let search = |from: Place| Place::Search {
            text: "hidden needle".into(),
            from: Box::new(from),
        };
        open(&mut app);
        key(&mut app, &Key::Paste("hidden needle".into()));
        assert_eq!(page_cursor(&app), None, "no page by page walk");
        let first = app.transcript.next_read().unwrap();
        assert_eq!(first, search(Place::Before("head".into())));
        assert!(bar(&app, 110).unwrap().0[0].text.contains("Searching"));
        settled(
            &mut app,
            &id,
            &first,
            &page(None, serde_json::json!({"before":"far"})),
        )
        .unwrap();
        let second = app.transcript.next_read().unwrap();
        assert_eq!(second, search(Place::Before("far".into())));
        let hit = page(
            Some(("msg_match", "a hidden needle")),
            serde_json::json!({"found":"msg_match","before":"older","after":"newer"}),
        );
        settled(&mut app, &id, &second, &hit).unwrap();
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "msg_match");
        assert!(app.transcript.away());
        assert!(bar(&app, 110).unwrap().0[0].text.contains("1 of 1+"));
        key(&mut app, &Key::Up);
        let third = app.transcript.next_read().unwrap();
        assert_eq!(third, search(Place::Before("older".into())));
        settled(&mut app, &id, &third, &page(None, serde_json::json!({}))).unwrap();
        let wrapped = app.transcript.next_read().unwrap();
        assert_eq!(wrapped, search(Place::Newest));
        settled(&mut app, &id, &wrapped, &page(None, serde_json::json!({}))).unwrap();
        assert!(!bar(&app, 110).unwrap().0[0].text.contains("Searching"));
        assert_eq!(app.transcript.anchor.as_ref().unwrap().id, "msg_match");
        key(&mut app, &Key::Up);
        let late = app.transcript.next_read().unwrap();
        key(&mut app, &Key::Escape);
        settled(&mut app, &id, &late, &hit).unwrap();
        assert!(!engaged(&app) && app.transcript.next_read() != Some(late));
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
        assert!(Rc::ptr_eq(&matches(&app), &before));
        app.transcript.messages[0]["content"][0]["text"] = serde_json::json!("changed");
        assert!(!matches(&app).0.iter().any(|found| found.part == "text:0"));
        app.transcript
            .messages
            .push(serde_json::json!({"id":"m2", "type":"user", "text":"needle"}));
        assert!(matches(&app).0.iter().any(|found| found.message == "m2"));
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
            .0
            .iter()
            .map(|item| (item.message.clone(), item.part.clone()))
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

    #[test]
    fn millions_of_matches_in_one_message_take_one_entry_and_stay_reachable() {
        let mut app = sample();
        app.transcript.messages = vec![
            serde_json::json!({"id":"m1", "type":"user", "text":"x".repeat(2 << 20)}),
            serde_json::json!({"id":"m2", "type":"user", "text":"ax"}),
        ];
        open(&mut app);
        app.find.query.insert("x");
        let found = matches(&app);
        assert_eq!((found.0.len(), found.len()), (2, (2 << 20) + 1));
        let last = found.get((2 << 20) - 1).unwrap();
        assert_eq!((last.message.as_str(), last.nth), ("m1", (2 << 20) - 1));
        assert_eq!(found.position(&last), Some((2 << 20) - 1));
        assert_eq!(found.get(2 << 20).unwrap().message, "m2");
        assert_eq!(found.get((2 << 20) + 1), None);
        app.find.active = Some(last);
        key(&mut app, &Key::Down);
        assert_eq!(active(&app).unwrap().message, "m2");
        assert_eq!(nearest(&app, "m1", false).unwrap().nth, (2 << 20) - 1);
    }
}
