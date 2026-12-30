use crate::{
    chrome::{BACKGROUND, LABEL, SUBDUED, line},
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
use ycoding_client::transcript::Place;

const PLACEHOLDER: &str = "in active history";
const HINTS: [&str; 3] = [
    "enter/↓ next · shift+enter/↑ previous · esc close",
    "↓ next · ↑ previous · esc close",
    "esc close",
];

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
    pub(crate) nth: usize,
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

pub(crate) fn query(app: &App) -> String {
    app.find.query.text().trim().to_owned()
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
        && !query(app).is_empty()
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
        text: query(app),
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
    if !engaged(app) || !app.find.seeking || query(app) != *text {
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
    if let Some(message) = field(page, "found")
        && visible_hit(app, page, message, forward, text)
    {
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

fn visible_hit(app: &App, page: &Value, message: &str, forward: bool, query: &str) -> bool {
    let Some(rows) = page["messages"].as_array() else {
        return true;
    };
    let Some(from) = rows
        .iter()
        .position(|row| field(row, "id") == Some(message))
    else {
        return false;
    };
    let root = app.transcript.info["parentID"].is_null();
    let query = query.to_lowercase();
    let visible = |row: &Value| {
        let mut found = false;
        entries(row, root, |_, text| {
            if !found {
                found = text.to_lowercase().contains(&query);
            }
        });
        found
    };
    if forward {
        rows[from..].iter().any(visible)
    } else {
        rows[..=from].iter().rev().any(visible)
    }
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
    if !engaged(app) || query(app).is_empty() {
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
            let before = app.find.query.text();
            let input = match key {
                Key::Paste(text) => {
                    Key::Paste(text.replace("\r\n", " ").replace(['\n', '\r'], " "))
                }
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
                } else if !query(app).is_empty() {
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
    if app.find.seeking || query(app).is_empty() {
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
    if app.find.query.is_empty() {
        return Rc::default();
    }
    let query = query(app).to_lowercase();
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
                        visit(
                            field(part, "id").unwrap_or_default().to_owned(),
                            &crate::message::tool_label(part),
                        );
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
    if !app.find.open || width == 0 {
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
    } else if !query(app).is_empty() {
        "No matches".into()
    } else {
        String::new()
    };
    let inset = if width >= 24 { 3 } else { 0 };
    let label = if width >= 6 { "Find " } else { "" };
    let start = inset + label.len();
    let room = width.saturating_sub(start + inset);
    let mut status = terminal::trim_cells(&count, room.saturating_sub(2));
    let remaining = room - terminal::cell_width(&status) - usize::from(!status.is_empty());
    let input = &app.find.query;
    let desired = PLACEHOLDER.len().max(terminal::cell_width(&input.text()));
    if let Some(hint) = HINTS
        .into_iter()
        .find(|hint| desired + 1 + terminal::cell_width(hint) <= remaining)
    {
        if !status.is_empty() {
            status.push(' ');
        }
        status.push_str(hint);
    }
    let field = room - terminal::cell_width(&status);
    let (value, cursor, color) = if input.is_empty() {
        (
            terminal::trim_cells(PLACEHOLDER, field.saturating_sub(1)),
            0,
            SUBDUED,
        )
    } else {
        let (rows, (col, _)) = input.view(field.saturating_sub(1), 1);
        (rows.into_iter().next().unwrap_or_default(), col, LABEL)
    };
    let gap = field.saturating_sub(terminal::cell_width(&value));
    let spans = vec![
        (
            style(LABEL, BACKGROUND, false),
            format!("{}{label}", " ".repeat(inset)),
        ),
        (style(color, BACKGROUND, false), value),
        (
            style(SUBDUED, BACKGROUND, false),
            format!("{}{status}", " ".repeat(gap)),
        ),
    ];
    let caret = start + cursor.min(field.saturating_sub(1));
    Some((vec![line(spans, width, BACKGROUND)], caret))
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
        assert_eq!(crate::view::frame(&app, size).cursor, Some((8, 42)));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn find_keeps_the_query_caret_and_status_above_the_draft() {
        let mut app = sample();
        let size = (80, 24);
        app.draft.insert("Unsent draft");
        app.press(Key::Escape, size);
        assert_eq!(crate::view::frame(&app, size).cursor, None);
        crate::browse::palette(&mut app, "Find in active history", size);
        let frame = crate::view::frame(&app, size);
        assert_eq!(frame.cursor, Some((10, 14)));
        assert!(frame.lines[14].text.contains("Find in active history"));
        assert!(frame.lines[14].text.contains("esc close"));
        let tail = frame.lines[4..14]
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>();
        app.press(Key::Paste(format!("start{}終", "界".repeat(80))), size);
        for (key, visible) in [(Key::Home, "start"), (Key::End, "終")] {
            app.press(key.clone(), size);
            let frame = crate::view::frame(&app, size);
            let (col, row) = frame.cursor.unwrap();
            assert_eq!(row, 14);
            let line = &frame.lines[14].text;
            let (field, _) = line.split_once("No matches").unwrap();
            assert!(
                field.starts_with("     Find ") && field.contains(visible),
                "{line}"
            );
            assert!(usize::from(col) < terminal::cell_width(field));
            assert_eq!(
                usize::from(col),
                if key == Key::Home {
                    10
                } else {
                    terminal::cell_width(field.trim_end())
                }
            );
            for (row, text) in frame.lines[4..14].iter().zip(&tail) {
                assert_eq!(&row.text, text);
            }
        }
        app.press(Key::Escape, size);
        assert_eq!(app.draft.text(), "Unsent draft");
        assert_eq!(crate::view::frame(&app, size).cursor, Some((20, 16)));
        assert!(!engaged(&app));
        assert!(!app.has_local_submissions());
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
        paged(&mut app, false);
        let stopped = crate::view::frame(&app, (80, 24));
        assert!(
            stopped.lines[14]
                .text
                .contains("Search stopped: older history could not be read")
        );
        assert_eq!(stopped.cursor, Some((23, 14)));
        assert_eq!(page_cursor(&app), None);
        app.press(Key::Backspace, (80, 24));
        app.press(Key::Char('e'), (80, 24));
        assert_eq!(page_cursor(&app), Some("first"));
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
    fn tool_display_find_matches_visible_titles_not_private_arguments() {
        let parts = serde_json::json!([
            {"type":"tool","name":"interaction","id":"mac","state":{"status":"running","input":{
                "operation":"request","selection":{"platform":"macos","bundleID":"org.test.Draw","targetID":"private-target"}}}},
            {"type":"tool","name":"interaction","id":"browser","state":{"status":"completed","input":{
                "operation":"perform","generation":"private-generation","revision":7742,
                "action":{"platform":"chrome","type":"fill","elementID":"private-id","text":"private-text"}},"output":"private-fallback"}},
            {"type":"tool","name":"execute","id":"nested","state":{"status":"completed","input":{"code":"private-script"},
                "structured":{"toolCalls":[{"tool":"interaction","status":"completed","input":{"operation":"run","script":{"mode":"script","source":"private-body"}}}]}}},
            {"type":"tool","name":"decision","id":"judgment","state":{"status":"completed","input":{
                "provider":"agent","request":{"questions":[{"name":"private-name"}]}},"content":[{"type":"text","text":"private-result"}]}},
            {"type":"tool","name":"inspect","id":"custom","state":{"status":"completed","input":{
                "token":"private-token","items":[{"text":"private-object"}],"scope":"public-scope"}}}
        ]);
        for (query, expected) in [
            ("private-", None),
            ("7742", None),
            ("org.test.Draw", Some("mac")),
            ("Chrome fill", Some("browser")),
            ("Run script", Some("nested")),
            ("1 question", Some("judgment")),
            ("items=1 item", Some("custom")),
            ("public-scope", Some("custom")),
        ] {
            let mut app = sample();
            app.transcript.messages =
                vec![serde_json::json!({"id":"msg_tools","type":"assistant","content":parts})];
            let size = (110, 50);
            open(&mut app);
            app.press(Key::Paste(query.into()), size);
            let grid = crate::testing::grid(&crate::view::frame(&app, size)).rows();
            let status = if expected.is_some() {
                "1 of 1"
            } else {
                "No matches"
            };
            assert!(
                grid.iter()
                    .any(|row| row.contains("Find ") && row.contains(status)),
                "{query}: {grid:?}"
            );
            assert_eq!(
                active(&app).map(|found| found.part),
                expected.map(str::to_owned),
                "{query}"
            );
            if expected.is_some() {
                assert!(
                    grid.iter()
                        .any(|row| row.contains(query) && !row.contains("Find ")),
                    "{query}: {grid:?}"
                );
            }
        }
    }

    #[test]
    fn tool_display_find_a_raw_only_service_hit_cannot_move_the_reader() {
        let mut app = sample();
        let id = app.id.clone().unwrap();
        app.epoch = "epoch".into();
        app.transcript.bounded = true;
        let snapshot = |message: Value| {
            serde_json::json!({"sourceEpoch":"epoch","session":{"id":id},
            "watermark":{"aggregateID":id,"seq":1},"messages":[message]})
        };
        let mut head = snapshot(
            serde_json::json!({"type":"user","id":"msg_head","text":"Keep this position"}),
        );
        head["before"] = "head".into();
        app.transcript.latest(&id, "epoch", head).unwrap();
        open(&mut app);
        key(&mut app, &Key::Paste("private-script".into()));
        let place = app.transcript.next_read().unwrap();
        let mut page = snapshot(
            serde_json::json!({"type":"assistant","id":"msg_private","content":[{
            "type":"tool","id":"call_1","name":"interaction","state":{"status":"completed",
            "input":{"operation":"run","script":{"mode":"script","source":"private-script"}}}}]}),
        );
        page["found"] = "msg_private".into();
        page["after"] = "newer".into();
        settled(&mut app, &id, &place, &page).unwrap();
        let screen = crate::testing::grid(&crate::view::frame(&app, (80, 24)))
            .rows()
            .join("\n");
        assert!(
            screen.contains("No matches") && screen.contains("Keep this position"),
            "{screen}"
        );
        assert!(!app.transcript.away());
        assert!(active(&app).is_none());
        assert!(app.transcript.next_read().is_none());
    }

    #[test]
    fn tool_display_find_a_public_hit_on_the_same_page_still_navigates() {
        let mut app = sample();
        let id = app.id.clone().unwrap();
        app.epoch = "epoch".into();
        app.transcript.bounded = true;
        let page = |messages: Value| {
            serde_json::json!({"sourceEpoch":"epoch","session":{"id":id},
            "watermark":{"aggregateID":id,"seq":1},"messages":messages})
        };
        let mut head = page(serde_json::json!([{"type":"user","id":"msg_head","text":"Current"}]));
        head["before"] = "head".into();
        app.transcript.latest(&id, "epoch", head).unwrap();
        open(&mut app);
        key(&mut app, &Key::Paste("visible title".into()));
        let place = app.transcript.next_read().unwrap();
        let mut results = page(serde_json::json!([
            {"type":"user","id":"msg_older","text":"First visible title"},
            {"type":"assistant","id":"msg_private","content":[{"type":"tool","id":"call_1","name":"interaction",
              "state":{"status":"completed","input":{"operation":"run","script":{"mode":"script","source":"visible title"}}}}]},
            {"type":"user","id":"msg_newer","text":"Second visible title"}
        ]));
        results["found"] = "msg_private".into();
        results["after"] = "newer".into();
        settled(&mut app, &id, &place, &results).unwrap();
        for (key, message, count) in [
            (None, "msg_older", "1 of 2+"),
            (Some(Key::Enter), "msg_newer", "2 of 2+"),
            (Some(Key::Up), "msg_older", "1 of 2+"),
        ] {
            if let Some(key) = key {
                app.press(key, (110, 50));
            }
            assert_eq!(active(&app).unwrap().message, message);
            assert_eq!(app.transcript.anchor.as_ref().unwrap().id, message);
            assert!(bar(&app, 110).unwrap().0[0].text.contains(count));
        }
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
