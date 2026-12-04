use crate::{
    actions::{self, Form, Variant, failure, toast},
    chrome::{DESTRUCTIVE_TEXT, ERROR, WARNING},
    dialog::{
        self, FOCUSED, FOCUSED_TEXT, Layout, PANEL, Panel, SUBDUED, Select, SelectOption, TEXT,
        View, style,
    },
    session::{App, Modal},
    terminal::{self, Key, Line},
    wire::{self, field},
};
use crossterm::style::{Attribute, Color, ContentStyle};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::timeout;
use ycoding_client::{Client, Location, Scope};

const TITLE: &str = "Switch session";
const SLOT: Color = Color::Rgb {
    r: 103,
    g: 215,
    b: 164,
};
const PLAIN: Color = Color::Rgb {
    r: 255,
    g: 255,
    b: 255,
};
const HINTS: [(&str, &str); 4] = [
    ("session_archive", "archive/unarchive"),
    ("session_pin_toggle", "pin/unpin"),
    ("session_delete", "delete"),
    ("session_rename", "rename"),
];

const UNNAMED_DOT_TAIL: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DotThreadSummary {
    pub thread_id: String,
    pub kind: String,
    pub name: Option<String>,
    pub preview: Option<String>,
    pub status: Option<String>,
    pub updated_at: Option<u64>,
}

impl DotThreadSummary {
    pub(crate) fn display_title(&self) -> String {
        if let Some(name) = self
            .name
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            return name.trim().to_owned();
        }
        if self.kind == "root" {
            return "Dot root".into();
        }
        format!("Dot thread {}", short_thread_id(&self.thread_id))
    }

    pub(crate) fn badge(&self) -> &'static str {
        if self.kind == "root" {
            return "Dot · root";
        }
        if self.status.as_deref() == Some("active") {
            return "Dot · active";
        }
        "Dot"
    }

    pub(crate) fn description(&self, now: u64) -> String {
        let mut parts = vec![self.badge().to_owned()];
        if let Some(updated_at) = self.updated_at {
            let updated_ms = if updated_at < 100_000_000_000 {
                updated_at.saturating_mul(1000)
            } else {
                updated_at
            };
            parts.push(relative(updated_ms, now));
        }
        parts.join(" · ")
    }
}

fn short_thread_id(id: &str) -> String {
    let count = id.chars().count();
    if count <= 12 {
        return id.to_owned();
    }
    let prefix: String = id.chars().take(8).collect();
    format!("{prefix}…")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Chosen {
    Session(String),
    DotThread(DotThreadSummary),
}

enum Entry<'a> {
    Session(&'a Value, &'static str),
    DotThread(&'a DotThreadSummary),
}

#[derive(Default)]
pub(crate) struct State {
    placed: bool,
    deleting: Option<String>,
    archiving: Option<(String, String, bool)>,
    renaming: Option<String>,
    search: Option<(String, Result<Vec<Value>, String>)>,
    search_serial: u64,
    pinned: Vec<Value>,
    roots: Vec<Value>,
    waiting: BTreeSet<String>,
    running: BTreeSet<String>,
    pub dot_threads: Vec<DotThreadSummary>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    Archive(String),
    Unarchive(String),
    Pin(String),
    Unpin(String),
    Delete(String),
    Rename(String, String),
    Search { query: String, serial: u64 },
    Activity,
}

pub(crate) enum Outcome {
    Changed(Op, Result<(), String>),
    Searched {
        query: String,
        serial: u64,
        result: Result<Vec<Value>, String>,
    },
    Activity(Activity),
}

#[derive(Default)]
pub(crate) struct Activity {
    pub pinned: Option<Vec<Value>>,
    pub roots: Vec<Value>,
    pub waiting: Option<BTreeSet<String>>,
    pub running: Option<BTreeSet<String>>,
    pub dot_threads: Option<Vec<DotThreadSummary>>,
}

pub(crate) enum Next {
    None,
    Submit(usize),
    Op(Op),
}

pub(crate) fn open(app: &mut App) {
    app.modal = Modal::Sessions(Select::default());
    let dot_threads = std::mem::take(&mut app.switcher.dot_threads);
    app.switcher = State {
        search_serial: app.switcher.search_serial,
        dot_threads,
        ..State::default()
    };
    focus(app);
}

pub(crate) fn reload(app: &mut App, items: Vec<Value>) {
    let kept = selected(app);
    app.list = items;
    if let Some(id) = kept {
        place(app, |option| option == id.as_str());
        return;
    }
    focus(app);
}

fn focus(app: &mut App) {
    if app.switcher.placed || app.list.is_empty() {
        return;
    }
    app.switcher.placed = true;
    let current = app.id.clone();
    place(app, |id| Some(id) == current.as_deref());
}

fn place(app: &mut App, wanted: impl Fn(&str) -> bool) {
    let Modal::Sessions(select) = &app.modal else {
        return;
    };
    let at = entries(app, &select.filter.text())
        .iter()
        .position(|entry| match entry {
            Entry::Session(session, _) => field(session, "id").is_some_and(&wanted),
            Entry::DotThread(_) => false,
        })
        .unwrap_or_default();
    if let Modal::Sessions(select) = &mut app.modal {
        select.selected = at;
        select.offset = 0;
    }
}

fn selected(app: &App) -> Option<String> {
    let Modal::Sessions(select) = &app.modal else {
        return None;
    };
    if !app.switcher.placed {
        return None;
    }
    match chosen(app, &select.filter.text(), select.selected)? {
        Chosen::Session(id) => Some(id),
        Chosen::DotThread(_) => None,
    }
}

pub(crate) fn options(app: &App, filter: &str, now: u64) -> Vec<SelectOption> {
    entries(app, filter)
        .into_iter()
        .map(|entry| match entry {
            Entry::Session(session, category) => {
                let updated = relative(session["time"]["updated"].as_u64().unwrap_or(now), now);
                let id = field(session, "id");
                let deleting = id.is_some() && app.switcher.deleting.as_deref() == id;
                SelectOption {
                    title: if deleting {
                        format!("Press {} again to confirm", shortcut(app, "session_delete"))
                    } else {
                        title(session).to_owned()
                    },
                    description: Some(session_description(session, &updated)),
                    category: category.into(),
                    keywords: String::new(),
                    footer: field(&session["location"], "directory")
                        .filter(|directory| *directory != app.location.directory)
                        .map(|directory| {
                            let name = std::path::Path::new(directory)
                                .file_name()
                                .map_or_else(|| directory.into(), |name| name.to_string_lossy());
                            dialog::truncate(&name, 20)
                        })
                        .unwrap_or_default(),
                    status: false,
                    current: app.dot_thread.is_none() && id == app.id.as_deref(),
                }
            }
            Entry::DotThread(thread) => SelectOption {
                title: thread.display_title(),
                description: Some(thread.description(now)),
                category: "Dot threads".into(),
                keywords: String::new(),
                footer: String::new(),
                status: false,
                current: app
                    .dot_thread
                    .as_ref()
                    .is_some_and(|active| active.thread_id() == thread.thread_id),
            },
        })
        .collect()
}

pub(crate) fn chosen(app: &App, filter: &str, index: usize) -> Option<Chosen> {
    match entries(app, filter).get(index)? {
        Entry::Session(session, _) => field(session, "id").map(|id| Chosen::Session(id.to_owned())),
        Entry::DotThread(thread) => Some(Chosen::DotThread((*thread).clone())),
    }
}

pub(crate) fn parse_dot_threads(value: &Value) -> Vec<DotThreadSummary> {
    let root_id = field(&value["data"], "rootThreadID");
    let Some(items) = value["data"]["threads"].as_array() else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut threads = Vec::new();
    for item in items {
        let Some(thread_id) = field(item, "threadID") else {
            continue;
        };
        if !seen.insert(thread_id.to_owned()) {
            continue;
        }
        let kind = field(item, "kind")
            .unwrap_or(if root_id == Some(thread_id) {
                "root"
            } else {
                "task"
            })
            .to_owned();
        let name = field(item, "name")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let preview = field(item, "preview")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let status = field(item, "status").map(str::to_owned);
        let updated_at = item["updatedAt"].as_u64();
        threads.push(DotThreadSummary {
            thread_id: thread_id.to_owned(),
            kind,
            name,
            preview,
            status,
            updated_at,
        });
    }
    threads
}

fn dot_threads<'a>(app: &'a App, filter: &str) -> Vec<&'a DotThreadSummary> {
    let query = filter.trim().to_lowercase();
    let tier = |thread: &DotThreadSummary| -> u8 {
        if thread.kind == "root" {
            return 0;
        }
        let named = thread
            .name
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty());
        let active = thread.status.as_deref() == Some("active");
        match (named, active) {
            (true, true) => 1,
            (true, false) => 2,
            (false, true) => 3,
            (false, false) => 4,
        }
    };
    let mut items: Vec<_> = app
        .switcher
        .dot_threads
        .iter()
        .filter(|thread| {
            if query.is_empty() {
                return true;
            }
            thread.display_title().to_lowercase().contains(&query)
                || thread.thread_id.to_lowercase().contains(&query)
                || thread
                    .preview
                    .as_deref()
                    .is_some_and(|preview| preview.to_lowercase().contains(&query))
        })
        .collect();
    items.sort_by(|a, b| {
        tier(a)
            .cmp(&tier(b))
            .then_with(|| b.updated_at.unwrap_or(0).cmp(&a.updated_at.unwrap_or(0)))
            .then_with(|| a.thread_id.cmp(&b.thread_id))
    });
    if !query.is_empty() {
        return items;
    }
    let mut unnamed = 0usize;
    items.retain(|thread| {
        if tier(thread) < 4 {
            return true;
        }
        if unnamed < UNNAMED_DOT_TAIL {
            unnamed += 1;
            return true;
        }
        false
    });
    items
}

fn entries<'a>(app: &'a App, filter: &str) -> Vec<Entry<'a>> {
    let local = sessions(app, filter);
    let dots = dot_threads(app, filter);
    if dots.is_empty() {
        return local
            .into_iter()
            .map(|(session, category)| Entry::Session(session, category))
            .collect();
    }
    let split = local
        .iter()
        .position(|(_, category)| *category == "Recent")
        .unwrap_or(local.len());
    let mut out = Vec::with_capacity(local.len() + dots.len());
    out.extend(
        local[..split]
            .iter()
            .map(|(session, category)| Entry::Session(session, category)),
    );
    out.extend(dots.into_iter().map(Entry::DotThread));
    out.extend(
        local[split..]
            .iter()
            .map(|(session, category)| Entry::Session(session, category)),
    );
    out
}

fn sessions<'a>(app: &'a App, filter: &str) -> Vec<(&'a Value, &'static str)> {
    let query = filter.trim().to_lowercase();
    let matches = |session: &Value| title(session).to_lowercase().contains(&query);
    let searched = app
        .switcher
        .search
        .as_ref()
        .filter(|(text, _)| !filter.is_empty() && text == filter)
        .and_then(|(_, result)| result.as_ref().ok());
    let mut known = Vec::<&Value>::new();
    for session in app
        .list
        .iter()
        .chain(searched.into_iter().flatten())
        .chain(&app.switcher.pinned)
        .chain(&app.switcher.roots)
    {
        if field(session, "id").is_some()
            && session["parentID"].is_null()
            && session["origin"] != "dots-unattributed"
            && !known.iter().any(|item| item["id"] == session["id"])
        {
            known.push(session);
        }
    }
    let mut pinned = known
        .iter()
        .copied()
        .filter(|session| session["time"]["pinned"].is_number())
        .collect::<Vec<_>>();
    pinned.sort_by(|a, b| {
        let at = |session: &Value| session["time"]["pinned"].as_f64().unwrap_or_default();
        at(a)
            .total_cmp(&at(b))
            .then_with(|| field(a, "id").cmp(&field(b, "id")))
    });
    let mut active = known
        .iter()
        .copied()
        .filter(|session| !session["time"]["pinned"].is_number())
        .collect::<Vec<_>>();
    active.sort_by_key(|session| std::cmp::Reverse(session["time"]["updated"].as_u64()));
    let waiting = active
        .iter()
        .copied()
        .filter(|session| waiting(app, session))
        .collect::<Vec<_>>();
    let running = active
        .iter()
        .copied()
        .filter(|session| running(app, session))
        .collect::<Vec<_>>();
    let recent = searched.map_or_else(
        || app.list.iter().filter(|session| matches(session)).collect(),
        |found| found.iter().collect::<Vec<_>>(),
    );
    let mut shown = BTreeSet::new();
    [
        (pinned, "Pinned", true),
        (waiting, "Waiting for action", true),
        (running, "Running", true),
        (recent, "Recent", false),
    ]
    .into_iter()
    .flat_map(|(list, category, filtered)| {
        list.into_iter()
            .filter(move |session| !filtered || matches(session))
            .map(move |session| (session, category))
    })
    .filter(|(session, _)| {
        field(session, "id").is_some_and(|id| shown.insert(id.to_owned()))
            && session["parentID"].is_null()
            && session["origin"] != "dots-unattributed"
    })
    .collect()
}

fn waiting(app: &App, session: &Value) -> bool {
    session["time"]["archived"].is_null()
        && field(session, "id").is_some_and(|id| app.switcher.waiting.contains(id))
}

fn running(app: &App, session: &Value) -> bool {
    session["time"]["archived"].is_null()
        && field(session, "id").is_some_and(|id| app.switcher.running.contains(id))
}

pub(crate) fn view(options: &[SelectOption]) -> View {
    View::new(options, "", &[])
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    if app.switcher.archiving.is_some() {
        return confirm(app, key);
    }
    let Modal::Sessions(select) = &app.modal else {
        return Next::None;
    };
    let filter = select.filter.text().clone();
    let (target, dot_selected) = match entries(app, &filter).get(select.selected) {
        Some(Entry::Session(session, _)) => (Some((*session).clone()), false),
        Some(Entry::DotThread(_)) => (None, true),
        None => (None, false),
    };
    let deleting = app.switcher.deleting.take();
    let id = target
        .as_ref()
        .and_then(|session| field(session, "id"))
        .map(str::to_owned);
    let action = app.keymap.commands(false, &key).into_iter().find(|name| {
        matches!(
            *name,
            "session_archive" | "session_pin_toggle" | "session_delete" | "session_rename"
        )
    });
    if action.is_some() && dot_selected {
        toast(
            app,
            Variant::Info,
            None,
            "Cloud Dot threads cannot be archived, pinned, deleted, or renamed locally",
            4000,
        );
        return Next::None;
    }
    match (action, target, id) {
        (Some("session_delete"), Some(_), Some(id)) => {
            app.switcher.deleting = Some(id.clone());
            if deleting.as_ref() == Some(&id) {
                return Next::Op(Op::Delete(id));
            }
            Next::None
        }
        (Some("session_archive"), Some(session), Some(id)) => {
            if session["time"]["archived"].is_number() {
                return Next::Op(Op::Unarchive(id));
            }
            app.switcher.archiving = Some((id, title(&session).to_owned(), true));
            Next::None
        }
        (Some("session_pin_toggle"), Some(session), Some(id)) => {
            Next::Op(if session["time"]["pinned"].is_number() {
                Op::Unpin(id)
            } else {
                Op::Pin(id)
            })
        }
        (Some("session_rename"), Some(session), Some(id)) => {
            app.modal = Modal::None;
            actions::open(app, Form::Rename, title(&session));
            app.switcher.renaming = Some(id);
            Next::None
        }
        (Some(_), ..) => Next::None,
        (None, ..) => {
            let options = options(app, &filter, crate::session::epoch_millis());
            let view = view(&options);
            let viewport = dialog::viewport(Layout::Dialog, size, &view);
            let Modal::Sessions(select) = &mut app.modal else {
                return Next::None;
            };
            match select.bound_key(key, &app.keymap, &view, viewport) {
                dialog::Outcome::Close => {
                    app.modal = Modal::None;
                    Next::None
                }
                dialog::Outcome::Submit(index) => Next::Submit(index),
                dialog::Outcome::None if select.filter.text() != filter => {
                    if select.filter.text().is_empty() {
                        return Next::None;
                    }
                    let query = select.filter.text();
                    Next::Op(issue_search(&mut app.switcher, query))
                }
                dialog::Outcome::None => Next::None,
            }
        }
    }
}

fn confirm(app: &mut App, key: Key) -> Next {
    let Some((id, _, archive)) = app.switcher.archiving.as_mut() else {
        return Next::None;
    };
    match key {
        Key::Left => *archive = false,
        Key::Right => *archive = true,
        Key::Escape => app.switcher.archiving = None,
        Key::Enter => {
            let op = archive.then(|| Op::Archive(id.clone()));
            app.switcher.archiving = None;
            return op.map_or(Next::None, Next::Op);
        }
        _ => {}
    }
    Next::None
}

pub(crate) fn click(
    app: &mut App,
    size: (usize, usize),
    (row, col): (usize, usize),
) -> Option<Key> {
    if let Some((_, title, archive)) = &app.switcher.archiving {
        let panel = archive_panel(title, *archive, size);
        if !(panel.x..panel.x + panel.width).contains(&col) {
            return None;
        }
        let choice = row
            .checked_sub(panel.y + panel.lines.len().checked_sub(2)?)
            .filter(|at| *at < 2)?;
        if let Some((_, _, archive)) = app.switcher.archiving.as_mut() {
            *archive = choice == 1;
        }
        return Some(Key::Enter);
    }
    let Modal::Sessions(select) = &app.modal else {
        return None;
    };
    let index = hit(app, select, size, (row, col))?;
    if let Modal::Sessions(select) = &mut app.modal {
        select.selected = index;
    }
    Some(Key::Enter)
}

fn issue_search(state: &mut State, query: String) -> Op {
    state.search_serial = state.search_serial.wrapping_add(1);
    Op::Search {
        query,
        serial: state.search_serial,
    }
}

pub(crate) fn follow(app: &mut App) -> Vec<Op> {
    let mut ops = vec![Op::Activity];
    if let Modal::Sessions(select) = &app.modal
        && !select.filter.text().is_empty()
    {
        ops.push(issue_search(&mut app.switcher, select.filter.text()));
    }
    ops
}

pub(crate) fn renamed(app: &mut App, next: &crate::actions::Next) -> Option<Op> {
    if app.actions.prompt.is_none() {
        app.switcher.renaming = None;
        return None;
    }
    let crate::actions::Next::Act(crate::actions::Op::Rename(title)) = next else {
        return None;
    };
    let id = app.switcher.renaming.clone()?;
    Some(Op::Rename(id, title.clone()))
}

pub(crate) async fn perform(client: &Client, location: &Location, op: Op) -> Outcome {
    let change = |operation: &'static str, id: &str, payload: Option<Value>| {
        let mut request = json!({"params":{"sessionID":id}});
        if let Some(payload) = payload {
            request["payload"] = payload;
        }
        let call = client.call(operation, Scope::Session(id.into()), wire::encode(request));
        async move {
            timeout(Duration::from_secs(10), call)
                .await
                .map_err(|_| format!("{operation} may not have completed"))?
                .map(drop)
                .map_err(failure)
        }
    };
    let result = match &op {
        Op::Archive(id) => change("session.archive", id, None).await,
        Op::Unarchive(id) => change("session.unarchive", id, None).await,
        Op::Pin(id) => change("session.pin", id, None).await,
        Op::Unpin(id) => change("session.unpin", id, None).await,
        Op::Delete(id) => change("session.remove", id, None).await,
        Op::Rename(id, title) => change("session.rename", id, Some(json!({"title":title}))).await,
        Op::Search { query, serial } => {
            let found = crate::session::sessions(client, location, Some(query)).await;
            return Outcome::Searched {
                query: query.clone(),
                serial: *serial,
                result: found.map_err(|error| error.to_string()),
            };
        }
        Op::Activity => return Outcome::Activity(activity(client, location).await),
    };
    Outcome::Changed(op, result)
}

async fn activity(client: &Client, location: &Location) -> Activity {
    let (pinned, decisions, outstanding, dots) = tokio::join!(
        wire::read(
            client,
            "session.list",
            Scope::Machine,
            json!({"query":{"parentID":null,"background":"exclude","order":"pinned","limit":50}}),
        ),
        wire::read(client, "decision.list", Scope::Machine, json!({})),
        wire::read(
            client,
            "session.outstanding",
            Scope::Machine,
            json!({"query":{}})
        ),
        wire::read(
            client,
            "dots.threads",
            Scope::Location(location.clone()),
            json!({})
        ),
    );
    let ids = |value: &Value, key: &str| {
        value[key].as_array().map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
    };
    let decided = decisions.ok().and_then(|value| {
        value["data"].as_array().map(|items| {
            items
                .iter()
                .filter_map(|item| field(item, "sessionID").map(str::to_owned))
                .collect::<Vec<_>>()
        })
    });
    let outstanding = outstanding.ok();
    let queued = outstanding.as_ref().and_then(|value| ids(value, "waiting"));
    let busy = outstanding.as_ref().and_then(|value| ids(value, "running"));
    let mut roots = Vec::<Value>::new();
    let mut resolve = async |list: Option<Vec<String>>| {
        let list = list?;
        let mut found = BTreeSet::new();
        for id in list {
            if let Some(root) = root(client, &id, &roots).await {
                if let Some(at) = field(&root, "id") {
                    found.insert(at.to_owned());
                }
                if !roots.iter().any(|item| item["id"] == root["id"]) {
                    roots.push(root);
                }
            }
        }
        Some(found)
    };
    let waiting = match (decided, queued) {
        (None, None) => None,
        (decided, queued) => {
            resolve(Some(decided.into_iter().chain(queued).flatten().collect())).await
        }
    };
    let running = resolve(busy).await;
    Activity {
        pinned: pinned
            .ok()
            .and_then(|mut value| value["data"]["data"].as_array_mut().map(std::mem::take)),
        roots,
        waiting,
        running,
        dot_threads: Some(
            dots.ok()
                .map(|value| parse_dot_threads(&value))
                .unwrap_or_default(),
        ),
    }
}

async fn root(client: &Client, id: &str, known: &[Value]) -> Option<Value> {
    resolve_root(id, known, |current| async move {
        wire::read(
            client,
            "session.get",
            Scope::Session(current.clone()),
            json!({"params":{"sessionID":current}}),
        )
        .await
        .ok()
        .map(|mut response| response["data"].take())
    })
    .await
}

async fn resolve_root<F, Fut>(id: &str, known: &[Value], mut load: F) -> Option<Value>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Option<Value>>,
{
    let mut current = id.to_owned();
    for _ in 0..16 {
        if let Some(session) = known
            .iter()
            .find(|item| field(item, "id") == Some(current.as_str()))
        {
            if session["origin"] == "dots-unattributed" {
                return None;
            }
            return Some(session.clone());
        }
        let info = load(current).await?;
        if info["origin"] == "dots-unattributed" {
            return None;
        }
        let Some(parent) = field(&info, "parentID").map(str::to_owned) else {
            return Some(info);
        };
        current = parent;
    }
    None
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) -> bool {
    match outcome {
        Outcome::Searched {
            query,
            serial,
            result,
        } => {
            if serial != app.switcher.search_serial
                || !matches!(&app.modal, Modal::Sessions(select) if select.filter.text() == query)
            {
                return false;
            }
            app.switcher.search = Some((query, result));
            false
        }
        Outcome::Activity(activity) => {
            if let Some(pinned) = activity.pinned {
                app.switcher.pinned = pinned;
            }
            app.switcher.roots = activity.roots;
            if let Some(waiting) = activity.waiting {
                app.switcher.waiting = waiting;
            }
            if let Some(running) = activity.running {
                app.switcher.running = running;
            }
            if let Some(dot_threads) = activity.dot_threads {
                app.switcher.dot_threads = dot_threads;
            }
            false
        }
        Outcome::Changed(Op::Rename(id, _), Ok(())) => {
            if app.switcher.renaming.as_ref() == Some(&id) {
                app.switcher.renaming = None;
                app.actions.prompt = None;
            }
            true
        }
        Outcome::Changed(op, Ok(())) => {
            if matches!(&op, Op::Delete(id) if app.switcher.deleting.as_ref() == Some(id)) {
                app.switcher.deleting = None;
            }
            true
        }
        Outcome::Changed(op, Err(error)) => {
            let action = match op {
                Op::Archive(_) => "archive session",
                Op::Unarchive(_) => "unarchive session",
                Op::Pin(_) | Op::Unpin(_) => "update pin",
                Op::Delete(_) => {
                    app.switcher.deleting = None;
                    "delete session"
                }
                Op::Rename(..) => "rename session",
                Op::Search { .. } | Op::Activity => return false,
            };
            toast(
                app,
                Variant::Error,
                None,
                format!("Failed to {action}: {error}"),
                5000,
            );
            true
        }
    }
}

pub(crate) fn panel(app: &App, select: &Select, size: (usize, usize)) -> Panel {
    if let Some((_, title, archive)) = &app.switcher.archiving {
        return archive_panel(title, *archive, size);
    }
    let now = app
        .transcript
        .clock
        .unwrap_or_else(crate::session::epoch_millis);
    let options = options(app, &select.filter.text(), now);
    let view = view(&options);
    let mut panel = dialog::select_panel(TITLE, select, &options, &view, size, Layout::Dialog);
    let room = dialog::bounded_height(size.1, size.1);
    let width = panel.width;
    let blank = || dialog::row(width, Vec::new());
    if options.is_empty() {
        let (message, ink) = empty(app, &select.filter.text());
        panel.lines.truncate(dialog::LIST_TOP);
        panel.lines.extend([
            blank(),
            dialog::row(width, vec![(4, message.into(), style(ink, PANEL, false))]),
            blank(),
        ]);
    } else {
        decorate(app, select, &options, &view, &mut panel, size, now);
    }
    panel
        .lines
        .extend([hints(app, width, !options.is_empty()), blank(), blank()]);
    panel.lines.truncate(room);
    panel.centered(size)
}

fn empty(app: &App, filter: &str) -> (&'static str, Color) {
    if filter.is_empty() {
        return ("No sessions available", SUBDUED);
    }
    match &app.switcher.search {
        Some((query, Err(_))) if query == filter => (
            "Could not search sessions. Change the search to try again.",
            ERROR,
        ),
        Some((query, Ok(_))) if query == filter => ("No sessions found", SUBDUED),
        _ => ("Searching sessions…", SUBDUED),
    }
}

fn shortcut(app: &App, name: &str) -> String {
    app.keymap.display(name).replace('⌃', "ctrl+")
}

fn hints(app: &App, width: usize, enabled: bool) -> Line {
    let key = if enabled { TEXT } else { SUBDUED };
    let mut cells = Vec::new();
    let mut at = 6;
    let pin = app.keymap.display("session_pin_toggle");
    if !pin.is_empty() {
        let compact = format!("{pin} pin");
        at += crate::terminal::cell_width(&compact) + 2;
        cells.push((6, compact, style(PLAIN, PANEL, false)));
    }
    for (binding, title) in HINTS {
        let label = shortcut(app, binding);
        if label.is_empty() {
            continue;
        }
        let next = at + crate::terminal::cell_width(&label) + 1;
        cells.push((at, label, style(key, PANEL, false)));
        cells.push((next, title.into(), style(SUBDUED, PANEL, false)));
        at = next + title.len() + 2;
    }
    dialog::row(width, cells)
}

fn decorate(
    app: &App,
    select: &Select,
    options: &[SelectOption],
    view: &View,
    panel: &mut Panel,
    size: (usize, usize),
    now: u64,
) {
    let listed = entries(app, &select.filter.text());
    let slots = crate::navigate::slots(
        &listed
            .iter()
            .filter_map(|entry| match entry {
                Entry::Session(session, "Pinned") => Some((*session).clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
    );
    let mut rows = vec![None];
    for (at, category) in view.categories.iter().enumerate() {
        rows.extend(if at == 0 {
            [None; 2].as_slice()
        } else {
            [None; 3].as_slice()
        });
        rows.extend(
            view.order
                .iter()
                .copied()
                .filter(|index| options[*index].category == *category)
                .map(Some),
        );
    }
    let viewport = dialog::viewport(Layout::Dialog, size, view);
    for line in 0..viewport {
        let Some(Some(index)) = rows.get(select.offset + line).copied() else {
            continue;
        };
        let Some(target) = panel.lines.get_mut(dialog::LIST_TOP + line) else {
            continue;
        };
        let Some(entry) = listed.get(index) else {
            continue;
        };
        let active = index == select.selected;
        let width = panel.width;
        let gutter = match entry {
            Entry::DotThread(thread) => {
                if thread.status.as_deref() == Some("active") {
                    let frames = &crate::projects::SPINNER;
                    let glyph = if app.settings.animations() {
                        frames[(now / 80 % frames.len() as u64) as usize]
                    } else {
                        frames[0]
                    };
                    Some((glyph, if active { FOCUSED_TEXT } else { SUBDUED }))
                } else {
                    None
                }
            }
            Entry::Session(session, _) => {
                let id = field(session, "id").unwrap_or_default();
                if app.switcher.deleting.as_deref() == Some(id) {
                    paint(target, width, |_, cell| {
                        cell.0.background_color = Some(ERROR);
                        if cell.1.trim().is_empty() {
                            return;
                        }
                        cell.0.foreground_color = Some(DESTRUCTIVE_TEXT);
                        cell.0.attributes.set(Attribute::Bold);
                    });
                    continue;
                }
                if waiting(app, session) {
                    Some(("?", if active { FOCUSED_TEXT } else { WARNING }))
                } else if running(app, session) {
                    let frames = &crate::projects::SPINNER;
                    let glyph = if app.settings.animations() {
                        frames[(now / 80 % frames.len() as u64) as usize]
                    } else {
                        frames[0]
                    };
                    Some((glyph, if active { FOCUSED_TEXT } else { SUBDUED }))
                } else {
                    slots
                        .iter()
                        .position(|slot| slot == id)
                        .map(|slot| (["1", "2", "3", "4", "5", "6", "7", "8", "9"][slot], SLOT))
                }
            }
        };
        let Some((glyph, ink)) = gutter else {
            continue;
        };
        paint(target, width, |column, cell| {
            if column != 3 {
                return;
            }
            cell.1 = glyph.into();
            cell.0.foreground_color = Some(ink);
            cell.0.attributes = ContentStyle::default().attributes;
        });
    }
}

fn paint(line: &mut Line, width: usize, mut edit: impl FnMut(usize, &mut (ContentStyle, String))) {
    let mut cells = terminal::cells(line, width);
    for (column, cell) in cells.iter_mut().enumerate() {
        edit(column, cell);
    }
    let mut spans: Vec<(ContentStyle, String)> = Vec::new();
    for (style, text) in cells {
        match spans.last_mut() {
            Some((last, value)) if *last == style => value.push_str(&text),
            _ => spans.push((style, text)),
        }
    }
    line.text = spans.iter().map(|(_, text)| text.as_str()).collect();
    line.spans = spans;
}

fn archive_panel(title: &str, archive: bool, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::palette_geometry(size);
    let y = 0;
    let blank = || dialog::row(width, Vec::new());
    let mut lines = vec![
        blank(),
        blank(),
        dialog::row(
            width,
            vec![(3, "Archive session".into(), style(TEXT, PANEL, false))],
        ),
        blank(),
        blank(),
        blank(),
    ];
    let message = format!(
        "Archive “{title}”? This is reversible: you can unarchive the session later. Archiving does not automatically delete its history."
    );
    lines.extend(
        crate::projects::wrap(&message, width.saturating_sub(7))
            .into_iter()
            .map(|line| dialog::row(width, vec![(3, line, style(SUBDUED, PANEL, false))])),
    );
    lines.extend([blank(), blank()]);
    let capacity = dialog::bounded_height(size.1, size.1);
    lines.truncate(capacity.saturating_sub(2));
    for (label, focused) in [("Cancel", !archive), ("Archive", archive)] {
        let (fg, bg) = if focused {
            (FOCUSED_TEXT, FOCUSED)
        } else {
            (SUBDUED, PANEL)
        };
        let mut line = dialog::row(width, vec![(6, label.into(), style(fg, bg, false))]);
        if focused {
            for (span, _) in &mut line.spans {
                span.background_color = Some(FOCUSED);
            }
        }
        lines.push(line);
    }
    lines.truncate(capacity);
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
    .centered(size)
}

pub(crate) fn hit(
    app: &App,
    select: &Select,
    size: (usize, usize),
    (row, col): (usize, usize),
) -> Option<usize> {
    let options = options(app, &select.filter.text(), crate::session::epoch_millis());
    let view = view(&options);
    let panel = panel(app, select, size);
    let (x, y, width) = (panel.x, panel.y, panel.width);
    if !(x..x + width).contains(&col) || !(y..y + panel.lines.len()).contains(&row) {
        return None;
    }
    select.hit(
        &view,
        row - y,
        dialog::viewport(Layout::Dialog, size, &view),
    )
}

fn title(session: &Value) -> &str {
    field(session, "title").unwrap_or("Untitled Session")
}

fn session_description(session: &Value, updated: &str) -> String {
    let mut parts = Vec::new();
    if session["origin"] == "dots-executor" {
        parts.push("Dots");
    }
    if session["time"]["archived"].is_number() {
        parts.push("Archived");
    }
    if !updated.is_empty() {
        parts.push(updated);
    }
    parts.join(" · ")
}

fn relative(updated: u64, now: u64) -> String {
    let minutes = now.saturating_sub(updated) / 60_000;
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours} hr ago");
    }
    match hours / 24 {
        1 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_rows_animate_and_respect_disabled_animations() {
        let mut app = crate::browse::sample();
        app.list = vec![
            json!({"id":"first", "title":"First running", "time":{"updated":2}}),
            json!({"id":"second", "title":"Second running", "time":{"updated":1}}),
        ];
        app.switcher.running = ["first".into(), "second".into()].into_iter().collect();
        let select = Select::default();
        let render = |app: &mut App, now| {
            app.transcript.clock = Some(now);
            let panel = panel(app, &select, (100, 40));
            ["First running", "Second running"].map(|title| {
                let row = panel
                    .lines
                    .iter()
                    .find(|line| line.text.contains(title))
                    .unwrap();
                terminal::cells(row, panel.width)[3].clone()
            })
        };
        let first = render(&mut app, 0);
        let next = render(&mut app, 80);
        assert_ne!(first[0].1, next[0].1);
        assert_ne!(first[1].1, next[1].1);
        assert_eq!(first[0].0.foreground_color, Some(FOCUSED_TEXT));
        assert_eq!(first[1].0.foreground_color, Some(SUBDUED));
        app.apply_settings(crate::settings::Settings::with(json!({"animations":false})));
        let still = render(&mut app, 0);
        assert_eq!(still, render(&mut app, 80));
        assert!(!still[0].1.trim().is_empty());
        assert!(!still[1].1.trim().is_empty());
        assert_eq!(still[0].0.foreground_color, Some(FOCUSED_TEXT));
        assert_eq!(still[1].0.foreground_color, Some(SUBDUED));
    }

    #[test]
    fn dots_executor_sessions_appear_with_origin_badge_and_unattributed_stay_hidden() {
        let now = 10 * 3_600_000;
        let mut app = crate::browse::sample();
        app.location.directory = "/srv/repo".into();
        app.transcript.clock = Some(now);
        app.list = vec![
            json!({
                "id": "ses_dots_recent",
                "title": "Dots thread",
                "origin": "dots-executor",
                "location": {"directory": "/srv/other"},
                "time": {"updated": now - 120_000},
            }),
            json!({
                "id": "ses_dots_archived",
                "title": "Old dots thread",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 3_600_000, "archived": now - 1_800_000},
            }),
            json!({
                "id": "ses_unattributed_recent",
                "title": "Normal looking title",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
            json!({
                "id": "ses_plain_titled",
                "title": "Dots · unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 180_000},
            }),
        ];
        app.switcher.pinned = vec![
            json!({
                "id": "ses_unattributed_pin",
                "title": "Pinned unattributed",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"pinned": 5, "updated": now - 60_000},
            }),
            json!({
                "id": "ses_dots_pin",
                "title": "Pinned dots",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"pinned": 10, "updated": now - 60_000},
            }),
        ];
        app.switcher.roots = vec![
            json!({
                "id": "ses_dots_waiting",
                "title": "Waiting dots",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
            json!({
                "id": "ses_dots_running",
                "title": "Running dots",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
            json!({
                "id": "ses_unattributed_waiting",
                "title": "Waiting unattributed",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
                "time": {"updated": now - 60_000},
            }),
        ];
        app.switcher.waiting = ["ses_dots_waiting", "ses_unattributed_waiting"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        app.switcher.running = ["ses_dots_running"]
            .into_iter()
            .map(str::to_owned)
            .collect();

        let listed = sessions(&app, "");
        let ids: Vec<_> = listed
            .iter()
            .map(|(session, category)| (field(session, "id").unwrap(), *category))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("ses_dots_pin", "Pinned"),
                ("ses_dots_waiting", "Waiting for action"),
                ("ses_dots_running", "Running"),
                ("ses_dots_recent", "Recent"),
                ("ses_dots_archived", "Recent"),
                ("ses_plain_titled", "Recent"),
            ]
        );

        let opts = options(&app, "", now);
        let option = |title: &str| opts.iter().find(|opt| opt.title == title).unwrap();
        assert_eq!(
            option("Pinned dots").description.as_deref(),
            Some("Dots · 1 min ago")
        );
        assert_eq!(
            option("Waiting dots").description.as_deref(),
            Some("Dots · 1 min ago")
        );
        assert_eq!(
            option("Running dots").description.as_deref(),
            Some("Dots · 1 min ago")
        );
        assert_eq!(
            option("Dots thread").description.as_deref(),
            Some("Dots · 2 min ago")
        );
        assert_eq!(option("Dots thread").footer, "other");
        assert_eq!(
            option("Old dots thread").description.as_deref(),
            Some("Dots · Archived · 1 hr ago")
        );
        assert_eq!(
            option("Dots · unattributed").description.as_deref(),
            Some("3 min ago")
        );

        let rendered = panel(&app, &Select::default(), (110, 60));
        let row = |needle: &str| {
            rendered
                .lines
                .iter()
                .find(|line| line.text.contains(needle))
                .unwrap_or_else(|| panic!("missing row containing {needle:?}"))
        };
        assert_eq!(
            terminal::cells(row("Pinned dots"), rendered.width)[3].1,
            "1"
        );
        assert_eq!(
            terminal::cells(row("Waiting dots"), rendered.width)[3].1,
            "?"
        );
        let recent_row = row("Dots thread");
        assert!(recent_row.text.contains("Dots · 2 min ago"));
        assert!(recent_row.text.contains("other"));
        let plain_row = row("Dots · unattributed");
        assert!(plain_row.text.contains("3 min ago"));
        assert!(!plain_row.text.contains("Dots · 3 min ago"));
        let all_text: String = rendered
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        for hidden in [
            "Normal looking title",
            "Pinned unattributed",
            "Waiting unattributed",
        ] {
            assert!(!all_text.contains(hidden), "unexpected hidden row {hidden}");
        }

        app.switcher.search = Some((
            "dots".into(),
            Ok(vec![
                json!({
                    "id": "ses_dots_search",
                    "title": "Dots search match",
                    "origin": "dots-executor",
                    "location": {"directory": "/srv/repo"},
                    "time": {"updated": now - 60_000},
                }),
                json!({
                    "id": "ses_unattributed_search",
                    "title": "Dots unattributed search",
                    "origin": "dots-unattributed",
                    "location": {"directory": "/srv/repo"},
                    "time": {"updated": now - 60_000},
                }),
                json!({
                    "id": "ses_plain_titled",
                    "title": "Dots · unattributed",
                    "location": {"directory": "/srv/repo"},
                    "time": {"updated": now - 180_000},
                }),
            ]),
        ));
        let searched = options(&app, "dots", now);
        assert!(searched.iter().any(|opt| opt.title == "Dots search match"
            && opt.description.as_deref() == Some("Dots · 1 min ago")));
        assert!(searched.iter().any(|opt| opt.title == "Dots · unattributed"
            && opt.description.as_deref() == Some("3 min ago")));
        assert!(
            !searched
                .iter()
                .any(|opt| opt.title == "Dots unattributed search")
        );
    }

    #[test]
    fn root_resolution_keeps_dots_executor_and_excludes_dots_unattributed() {
        let store = std::collections::BTreeMap::from([
            (
                "ses_dots_root".to_owned(),
                json!({"id": "ses_dots_root", "title": "Dots thread", "origin": "dots-executor"}),
            ),
            (
                "ses_dots_child".to_owned(),
                json!({"id": "ses_dots_child", "parentID": "ses_dots_root"}),
            ),
            (
                "ses_unattributed_root".to_owned(),
                json!({"id": "ses_unattributed_root", "title": "Background", "origin": "dots-unattributed"}),
            ),
            (
                "ses_unattributed_child".to_owned(),
                json!({"id": "ses_unattributed_child", "parentID": "ses_unattributed_root"}),
            ),
            (
                "ses_plain_titled".to_owned(),
                json!({"id": "ses_plain_titled", "title": "Dots · unattributed"}),
            ),
        ]);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let load = |id: String| {
                let value = store.get(&id).cloned();
                async move { value }
            };
            let dots_root = resolve_root("ses_dots_root", &[], load).await;
            assert_eq!(
                dots_root.as_ref().and_then(|v| field(v, "id")),
                Some("ses_dots_root")
            );
            let dots_child = resolve_root("ses_dots_child", &[], load).await;
            assert_eq!(
                dots_child.as_ref().and_then(|v| field(v, "id")),
                Some("ses_dots_root")
            );
            assert_eq!(resolve_root("ses_unattributed_root", &[], load).await, None);
            assert_eq!(
                resolve_root("ses_unattributed_child", &[], load).await,
                None
            );
            let plain = resolve_root("ses_plain_titled", &[], load).await;
            assert_eq!(
                plain.as_ref().and_then(|v| field(v, "id")),
                Some("ses_plain_titled")
            );
        });
    }

    #[test]
    fn dot_threads_appear_sorted_with_badges_and_seconds_timestamps() {
        let now_secs = 1_796_400_620u64;
        let now_ms = now_secs * 1000;
        let payload = json!({
            "data": {
                "dotID": "dot_1",
                "rootThreadID": "thr_root",
                "threads": [
                    {
                        "threadID": "thr_unnamed_old",
                        "kind": "task",
                        "status": "idle",
                        "updatedAt": now_secs - 3600
                    },
                    {
                        "threadID": "thr_smoke",
                        "kind": "task",
                        "name": "Fresh V native smoke test",
                        "status": "active",
                        "updatedAt": now_secs - 120
                    },
                    {
                        "threadID": "thr_root",
                        "kind": "root",
                        "status": "idle",
                        "updatedAt": now_secs - 300
                    },
                    {
                        "threadID": "thr_renewal",
                        "kind": "task",
                        "name": "Renewal Notice report summary design",
                        "status": "idle",
                        "updatedAt": now_secs - 180
                    }
                ],
                "tasks": []
            }
        });
        let parsed = parse_dot_threads(&payload);
        assert_eq!(parsed.len(), 4);

        let mut app = crate::browse::sample();
        app.transcript.clock = Some(now_ms);
        app.list = vec![json!({
            "id": "ses_local",
            "title": "Local work",
            "time": {"updated": now_ms - 60_000}
        })];
        apply(
            &mut app,
            Outcome::Activity(Activity {
                dot_threads: Some(parsed),
                ..Default::default()
            }),
        );

        let opts = options(&app, "", now_ms);
        let dot_opts: Vec<_> = opts
            .iter()
            .filter(|opt| opt.category == "Dot threads")
            .collect();
        assert_eq!(dot_opts.len(), 4);
        assert_eq!(dot_opts[0].title, "Dot root");
        assert_eq!(
            dot_opts[0].description.as_deref(),
            Some("Dot · root · 5 min ago")
        );
        assert_eq!(dot_opts[1].title, "Fresh V native smoke test");
        assert_eq!(
            dot_opts[1].description.as_deref(),
            Some("Dot · active · 2 min ago")
        );
        assert_eq!(dot_opts[2].title, "Renewal Notice report summary design");
        assert_eq!(dot_opts[2].description.as_deref(), Some("Dot · 3 min ago"));
        assert!(dot_opts[3].title.starts_with("Dot thread "));
        assert_eq!(dot_opts[3].description.as_deref(), Some("Dot · 1 hr ago"));

        let chosen_smoke = chosen(&app, "", 1);
        assert!(matches!(
            chosen_smoke,
            Some(Chosen::DotThread(ref summary)) if summary.thread_id == "thr_smoke"
        ));

        let filtered = options(&app, "smoke", now_ms);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Fresh V native smoke test");
        assert_eq!(filtered[0].category, "Dot threads");

        apply(
            &mut app,
            Outcome::Activity(Activity {
                dot_threads: Some(Vec::new()),
                ..Default::default()
            }),
        );
        let after_unavailable = options(&app, "", now_ms);
        assert!(
            !after_unavailable
                .iter()
                .any(|opt| opt.category == "Dot threads")
        );
        assert!(
            after_unavailable
                .iter()
                .any(|opt| opt.title == "Local work")
        );
    }

    #[test]
    fn dot_thread_rows_guard_local_mutations_without_changing_local_state() {
        let now_ms = 1_796_400_620_000u64;
        let mut app = crate::browse::sample();
        app.transcript.clock = Some(now_ms);
        app.switcher.dot_threads = vec![DotThreadSummary {
            thread_id: "thr_smoke".into(),
            kind: "task".into(),
            name: Some("Fresh V native smoke test".into()),
            preview: None,
            status: Some("active".into()),
            updated_at: Some(1_796_400_500),
        }];
        open(&mut app);
        let size = (110, 40);
        for action_key in [
            Key::Ctrl('a'),
            Key::Ctrl('f'),
            Key::Ctrl('d'),
            Key::Ctrl('r'),
        ] {
            let next = key(&mut app, action_key, size);
            assert!(matches!(next, Next::None));
            assert!(app.switcher.deleting.is_none());
            assert!(app.switcher.archiving.is_none());
            assert!(app.switcher.renaming.is_none());
            assert!(matches!(app.modal, Modal::Sessions(_)));
        }
        assert!(app.actions.toast.is_some());
    }
}
