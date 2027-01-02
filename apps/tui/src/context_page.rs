use std::collections::{BTreeSet, VecDeque};

use serde_json::{Value, json};

use crate::chrome::{BACKGROUND, BORDER, LABEL, SUBDUED, TEXT, WARNING};
use crate::operations::active;
use crate::session::{App, context_estimate_prefix};
use crate::terminal::{self, Ink, Key, Line};

const CATEGORIES: [&str; 5] = [
    "Conversation",
    "Tool results",
    "Source files",
    "Memory",
    "Instructions",
];
const RING_COLS: usize = 17;
const RING_ROWS: usize = 7;
const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

#[derive(Debug, Default)]
pub(crate) struct Page {
    row: usize,
    open: BTreeSet<usize>,
    back: usize,
    scroll: usize,
    pub source: Option<Source>,
    walk: Option<Walk>,
    compactions: Option<Compactions>,
}

/// What the service recorded about one Session's compactions: the newest page, and the older one
/// being looked at. Older pages are read again when the reader returns to them.
#[derive(Debug)]
struct Compactions {
    session: String,
    newest: Listed,
    completed: u64,
    original: Option<String>,
    places: Vec<String>,
    page: Option<Listed>,
    asked: Option<Asked>,
    state: Reading,
}

/// One page, oldest first, and the place before it.
#[derive(Debug, Default)]
struct Listed {
    jobs: Vec<Value>,
    older: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Asked {
    Newest,
    Page { before: String, places: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    Newest,
    Older,
    Newer,
}

impl Compactions {
    fn new(session: String) -> Self {
        Self {
            session,
            newest: Listed::default(),
            completed: 0,
            original: None,
            places: Vec::new(),
            page: None,
            asked: Some(Asked::Newest),
            state: Reading::Busy,
        }
    }

    fn older(&self) -> Option<&String> {
        self.page.as_ref().unwrap_or(&self.newest).older.as_ref()
    }

    /// The place to read from, `Some(None)` for the newest page.
    fn step(&mut self, step: Step) -> Option<Option<String>> {
        if self.state == Reading::Busy {
            return None;
        }
        let asked = match step {
            Step::Newer if self.places.len() < 2 => {
                if self.page.take().is_some() {
                    self.places.clear();
                    self.asked = None;
                    self.state = Reading::Ready;
                }
                return None;
            }
            Step::Newer => {
                let places = self.places[..self.places.len() - 1].to_vec();
                Asked::Page {
                    before: places.last()?.clone(),
                    places,
                }
            }
            _ if self.state == Reading::Failed => self.asked.clone()?,
            Step::Newest => return None,
            Step::Older => {
                let before = self.older()?.clone();
                let mut places = self.places.clone();
                places.push(before.clone());
                Asked::Page { before, places }
            }
        };
        self.state = Reading::Busy;
        let before = match &asked {
            Asked::Newest => None,
            Asked::Page { before, .. } => Some(before.clone()),
        };
        self.asked = Some(asked);
        Some(before)
    }

    fn awaits(&self, before: Option<&str>) -> bool {
        self.state == Reading::Busy
            && match &self.asked {
                Some(Asked::Newest) => before.is_none(),
                Some(Asked::Page { before: asked, .. }) => before == Some(asked),
                None => false,
            }
    }

    /// Whether the place is gone and the newest page has to be read again.
    fn settle(&mut self, result: std::io::Result<Value>) -> bool {
        self.state = Reading::Failed;
        let mut data = match result {
            Ok(data) => data,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::InvalidInput
                    || self.asked == Some(Asked::Newest)
                {
                    return false;
                }
                self.places.clear();
                self.page = None;
                self.asked = Some(Asked::Newest);
                return true;
            }
        };
        let (Value::Array(jobs), Some(completed)) =
            (data["data"].take(), data["completedCount"].as_u64())
        else {
            return false;
        };
        let listed = Listed {
            jobs,
            older: data["older"].as_str().map(str::to_owned),
        };
        match self.asked.take() {
            Some(Asked::Page { places, .. }) => {
                self.places = places;
                self.page = Some(listed);
            }
            _ => {
                self.newest = listed;
                self.completed = completed;
                self.original = ycoding_client::wording::original_history(&data["original"]);
            }
        }
        self.state = Reading::Ready;
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    Busy,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    Older,
    Newer,
}

/// Pages of earlier turns kept at once.
const HELD: usize = 3;

/// Turns read for this page alone, from where the loaded ones end. The chat stays where it is.
#[derive(Debug)]
struct Walk {
    session: String,
    start: Vec<Value>,
    /// Where each page known so far ends, newest first.
    places: Vec<String>,
    /// The pages held, newest first, and the number of the first one.
    pages: VecDeque<Vec<Value>>,
    first: usize,
    asked: Option<(Side, usize)>,
    failed: Option<Side>,
}

/// The turns before one place, and where the ones before them end.
#[derive(Debug)]
pub(crate) struct Turns {
    pub rows: Vec<Value>,
    pub older: Option<String>,
}

impl Walk {
    fn next(&self, side: Side) -> Option<usize> {
        match side {
            Side::Older => Some(self.first + self.pages.len()).filter(|at| *at < self.places.len()),
            Side::Newer => self.first.checked_sub(1),
        }
    }

    fn step(&mut self, side: Side) -> Option<String> {
        if self.asked.is_some() {
            return None;
        }
        let at = self.next(side)?;
        self.asked = Some((side, at));
        self.failed = None;
        Some(self.places[at].clone())
    }

    /// The side the page was added to.
    fn settle(&mut self, place: &str, result: Result<Turns, String>) -> Option<Side> {
        let (side, at) = self.asked.filter(|(_, at)| self.places[*at] == place)?;
        self.asked = None;
        let Ok(turns) = result else {
            self.failed = Some(side);
            return None;
        };
        match side {
            Side::Older => {
                self.pages.push_back(turns.rows);
                if self.places.len() == at + 1 {
                    self.places.extend(turns.older);
                }
                if self.pages.len() > HELD {
                    self.pages.pop_front();
                    self.first += 1;
                }
            }
            Side::Newer => {
                self.pages.push_front(turns.rows);
                self.first = at;
                self.pages.truncate(HELD);
            }
        }
        Some(side)
    }

    fn rows(&self) -> Vec<&Value> {
        let start = if self.first == 0 {
            &self.start[..]
        } else {
            &[]
        };
        self.pages.iter().rev().flatten().chain(start).collect()
    }

    fn note(&self) -> Option<&'static str> {
        match (self.asked.map(|(side, _)| side), self.failed) {
            (Some(Side::Older), _) => Some("Reading earlier turns…"),
            (Some(Side::Newer), _) => Some("Reading newer turns…"),
            (_, Some(Side::Older)) => Some("Earlier turns could not be read · ← tries again"),
            (_, Some(Side::Newer)) => Some("Newer turns could not be read · → tries again"),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Source {
    pub session: String,
    name: String,
    running: bool,
    pub data: Option<Result<Box<Child>, String>>,
}

#[derive(Debug)]
pub(crate) struct Child {
    pub messages: Vec<Value>,
    pub before: Option<String>,
    pub diagnostics: Option<Value>,
}

struct Shown<'a> {
    session: &'a str,
    messages: Vec<&'a Value>,
    /// The newest rows when `messages` are earlier ones.
    live: Vec<&'a Value>,
    walking: bool,
    older: Option<&'a str>,
    newer: bool,
    diagnostics: Option<&'a Value>,
    compactions: Option<&'a Compactions>,
    child: Option<&'a Source>,
    notice: Option<String>,
}

fn subagents(app: &App) -> Vec<&Value> {
    app.composer
        .page
        .as_ref()
        .filter(|page| Some(page.parent.as_str()) == app.id.as_deref())
        .map_or_else(Vec::new, |page| {
            page.tasks
                .iter()
                .filter(|task| task["sessionID"].is_string())
                .collect()
        })
}

fn lost(app: &App, source: &Source) -> Option<&'static str> {
    app.composer
        .page
        .as_ref()
        .filter(|page| Some(page.parent.as_str()) == app.id.as_deref())?;
    let task = subagents(app)
        .into_iter()
        .find(|task| task["sessionID"] == source.session.as_str());
    match task {
        None => Some("is no longer available"),
        Some(task) if source.running && !task["state"].as_str().is_some_and(active) => {
            Some("ended")
        }
        Some(_) => None,
    }
}

fn shown<'a>(app: &'a App, page: &'a Page) -> Shown<'a> {
    let mut shown = resident(app, page);
    if let Some(walk) = page
        .walk
        .as_ref()
        .filter(|walk| walk.session == shown.session)
    {
        shown.live = std::mem::replace(&mut shown.messages, walk.rows());
        shown.older = walk
            .next(Side::Older)
            .and(walk.places.last())
            .map(String::as_str);
        shown.newer = walk.first > 0;
        shown.walking = true;
        if let Some(note) = walk.note() {
            shown.notice = Some(note.into());
        }
    }
    shown
}

fn resident<'a>(app: &'a App, page: &'a Page) -> Shown<'a> {
    let parent = |notice| Shown {
        session: app.id.as_deref().unwrap_or_default(),
        messages: app.transcript.recorded(),
        live: Vec::new(),
        walking: false,
        older: app.transcript.before_newest(),
        newer: false,
        diagnostics: app.diagnostics.as_ref(),
        compactions: page
            .compactions
            .as_ref()
            .filter(|list| Some(list.session.as_str()) == app.id.as_deref()),
        child: None,
        notice,
    };
    let Some(source) = &page.source else {
        return parent(None);
    };
    if let Some(reason) = lost(app, source) {
        return parent(Some(format!(
            "{} {reason} · showing the parent Session",
            source.name
        )));
    }
    let data = source.data.as_ref().and_then(|data| data.as_ref().ok());
    Shown {
        session: &source.session,
        messages: data.map_or_else(Vec::new, |data| data.messages.iter().collect()),
        live: Vec::new(),
        walking: false,
        older: data.and_then(|data| data.before.as_deref()),
        newer: false,
        diagnostics: data.and_then(|data| data.diagnostics.as_ref()),
        compactions: page
            .compactions
            .as_ref()
            .filter(|list| list.session == source.session),
        child: Some(source),
        notice: match &source.data {
            None => Some("Reading this subagent's context…".into()),
            Some(Err(error)) => Some(format!(
                "Could not read this subagent's context: {} · s next source",
                terminal::safe(error)
            )),
            Some(Ok(_)) => None,
        },
    }
}

struct Window {
    used: Option<u64>,
    estimated: &'static str,
    limit: Option<u64>,
    split: Option<[u64; 7]>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cache_hit: Option<f64>,
    cost: Option<f64>,
    message: Option<usize>,
}

struct Point {
    message: usize,
    compacted: Option<(Option<u64>, Option<u64>)>,
}

struct Category {
    total: Option<u64>,
    children: Vec<(&'static str, Option<u64>, bool)>,
}

impl Page {
    pub(crate) fn next_source(&mut self, app: &App) -> Option<String> {
        let tasks = subagents(app);
        let at = self
            .source
            .as_ref()
            .filter(|source| lost(app, source).is_none())
            .and_then(|source| {
                tasks
                    .iter()
                    .position(|task| task["sessionID"] == source.session.as_str())
            });
        self.back = 0;
        self.scroll = 0;
        self.walk = None;
        self.source = tasks.get(at.map_or(0, |at| at + 1)).and_then(|task| {
            let session = task["sessionID"].as_str()?;
            let agent = task["agent"].as_str().unwrap_or("Subagent");
            let name = match task["description"].as_str() {
                Some(description) => format!("{agent} · {description}"),
                None => agent.to_owned(),
            };
            Some(Source {
                session: session.to_owned(),
                name: terminal::safe(&name),
                running: task["state"].as_str().is_some_and(active),
                data: None,
            })
        });
        self.source.as_ref().map(|source| source.session.clone())
    }

    /// Starts reading the page the step leads to, unless it is already here.
    pub(crate) fn compactions(
        &mut self,
        app: &App,
        step: Step,
    ) -> Option<(String, Option<String>)> {
        let session = match &self.source {
            Some(source) if lost(app, source).is_none() => source.session.clone(),
            _ => app.id.clone()?,
        };
        match &mut self.compactions {
            Some(list) if list.session == session => {
                list.step(step).map(|before| (session, before))
            }
            list => {
                *list = Some(Compactions::new(session.clone()));
                Some((session, None))
            }
        }
    }

    pub(crate) fn listed(
        &mut self,
        session: &str,
        before: Option<&str>,
        result: std::io::Result<Value>,
    ) -> bool {
        self.compactions
            .as_mut()
            .filter(|list| list.session == session && list.awaits(before))
            .is_some_and(|list| list.settle(result))
    }

    /// Selects the turn beside the selected one, or names the Session and place to read it from.
    pub(crate) fn turn(&mut self, app: &App, side: Side) -> Option<(String, String)> {
        let shown = shown(app, self);
        let turns = points(&shown.messages).len();
        let session = shown.session.to_owned();
        match side {
            Side::Older if self.back + 1 < turns => {
                self.back += 1;
                return None;
            }
            Side::Older if !shown.walking => {
                let before = shown.older?.to_owned();
                let start = shown.messages.into_iter().filter(|message| needed(message));
                self.walk = Some(Walk {
                    session: session.clone(),
                    start: start.map(outline).collect(),
                    places: vec![before],
                    pages: VecDeque::new(),
                    first: 0,
                    asked: None,
                    failed: None,
                });
            }
            Side::Newer if self.back > 0 => {
                self.back -= 1;
                self.rejoin(app);
                return None;
            }
            Side::Newer if shown.walking && !shown.newer => {
                self.walk = None;
                self.back = points(&resident(app, self).messages)
                    .len()
                    .saturating_sub(1);
                return None;
            }
            _ => {}
        }
        let place = self.walk.as_mut()?.step(side)?;
        Some((session, place))
    }

    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.walk.as_ref().map_or(0, |walk| {
            walk.start.len() + walk.pages.iter().map(Vec::len).sum::<usize>()
        })
    }

    pub(crate) fn selected(&self, app: &App) -> Option<String> {
        let shown = shown(app, self);
        let points = points(&shown.messages);
        let at = points.len().checked_sub(self.back + 1)?;
        shown.messages[points[at].message]["id"]
            .as_str()
            .map(str::to_owned)
    }

    /// How many turns after the one with this ID are among `messages`.
    fn after(messages: &[&Value], id: Option<&str>) -> Option<usize> {
        let id = id?;
        points(messages)
            .iter()
            .rev()
            .position(|point| messages[point.message]["id"] == id)
    }

    /// Leaves the earlier turns once the selected one is among the newest rows.
    fn rejoin(&mut self, app: &App) {
        let selected = self.selected(app);
        if self.walk.is_some()
            && let Some(back) = Self::after(&resident(app, self).messages, selected.as_deref())
        {
            self.walk = None;
            self.back = back;
        }
    }

    pub(crate) fn read(
        &mut self,
        app: &App,
        session: &str,
        place: &str,
        result: Result<Turns, String>,
    ) {
        let selected = self.selected(app);
        let Some(side) = self
            .walk
            .as_mut()
            .filter(|walk| walk.session == session)
            .and_then(|walk| walk.settle(place, result))
        else {
            return;
        };
        let messages = shown(app, self).messages;
        let last = points(&messages).len().saturating_sub(1);
        let back = match (Self::after(&messages, selected.as_deref()), side) {
            (Some(back), Side::Older) => (back + 1).min(last),
            (Some(back), Side::Newer) => back.saturating_sub(1),
            (None, _) => 0,
        };
        self.back = back;
        self.rejoin(app);
    }

    pub(crate) fn key(&mut self, key: &Key, page: usize) -> bool {
        let last = CATEGORIES.len() - 1;
        match key {
            Key::Escape => return false,
            Key::Up if self.scroll > 0 => self.scroll -= 1,
            Key::Up => self.row = self.row.saturating_sub(1),
            Key::Down if self.row < last => self.row += 1,
            Key::Down => self.scroll += 1,
            Key::PageUp => self.scroll = self.scroll.saturating_sub(page),
            Key::PageDown => self.scroll += page,
            Key::Enter => {
                if !self.open.remove(&self.row) {
                    self.open.insert(self.row);
                }
                self.scroll = 0;
            }
            _ => {}
        }
        true
    }
}

/// Whether a message is a turn with its own place in the history.
pub(crate) fn turn(message: &Value) -> bool {
    message["type"] == "assistant" && (used(message).0.is_some() || message["finish"].is_string())
}

fn compacted(message: &Value) -> bool {
    message["type"] == "compaction" && message["status"] == "completed"
}

fn needed(message: &Value) -> bool {
    message["type"] == "assistant" || compacted(message)
}

/// Puts a page of messages before the turns `rows` holds. A page without a turn leaves its latest
/// compaction at most.
pub(crate) fn earlier(messages: &[Value], rows: &mut Vec<Value>) {
    let mut page = messages
        .iter()
        .filter(|message| needed(message))
        .map(outline)
        .collect::<Vec<_>>();
    if !page.iter().any(turn) {
        let latest = page.iter().rposition(compacted).filter(|_| rows.is_empty());
        page = latest.map(|at| page.swap_remove(at)).into_iter().collect();
    }
    page.append(rows);
    *rows = page;
}

fn points(messages: &[&Value]) -> Vec<Point> {
    let mut compacted = None;
    let mut result = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message["type"].as_str() {
            Some("compaction") if message["status"] == "completed" => {
                compacted = Some((
                    message["metrics"]["inputTokens"].as_u64(),
                    message["metrics"]["retainedTokens"].as_u64(),
                ));
            }
            _ if turn(message) => result.push(Point {
                message: index,
                compacted: compacted.take(),
            }),
            _ => {}
        }
    }
    if result
        .iter()
        .all(|point| used(messages[point.message]).0.is_none())
    {
        result.clear();
    }
    result
}

type Compacted = (usize, String, String);

/// Each turn's window as bars, and the latest compaction with its turn and sizes.
pub(crate) fn turn_bars(messages: &[&Value], width: usize) -> Option<(String, Option<Compacted>)> {
    let (mut values, mut compacted) = (Vec::new(), None);
    for message in messages {
        match message["type"].as_str() {
            Some("compaction") if message["status"] == "completed" => {
                compacted = Some((
                    values.len() + 1,
                    recorded(message["metrics"]["inputTokens"].as_u64()),
                    recorded(message["metrics"]["retainedTokens"].as_u64()),
                ));
            }
            _ if turn(message) => {
                values.push(used(message).0);
            }
            _ => {}
        }
    }
    let peak = values.iter().copied().flatten().max();
    if peak.is_none() && compacted.is_none() {
        return None;
    }
    let peak = peak.unwrap_or(1).max(1);
    let bars = values
        .iter()
        .skip(values.len().saturating_sub(width))
        .map(|value| {
            value.map_or('·', |value| {
                BARS[(value * 7).div_ceil(peak).min(7) as usize]
            })
        })
        .collect();
    Some((bars, compacted))
}

fn used(message: &Value) -> (Option<u64>, &'static str) {
    if let Some(value) = message["diagnostics"]["contextUsed"].as_u64() {
        return (Some(value), "");
    }
    let tokens = &message["tokens"];
    let parts = [
        &tokens["input"],
        &tokens["output"],
        &tokens["reasoning"],
        &tokens["cache"]["read"],
        &tokens["cache"]["write"],
    ];
    if parts.iter().all(|part| part.as_u64().is_none()) {
        return (None, "");
    }
    (
        Some(parts.iter().filter_map(|part| part.as_u64()).sum()),
        "~",
    )
}

fn split(value: &Value) -> Option<[u64; 7]> {
    value.is_object().then(|| {
        [
            "system",
            "tools",
            "user",
            "assistant",
            "reasoning",
            "toolCalls",
            "other",
        ]
        .map(|key| value[key].as_u64().unwrap_or(0))
    })
}

fn window(shown: &Shown, points: &[Point], back: usize) -> Window {
    let selected = points
        .len()
        .checked_sub(back + 1)
        .and_then(|at| points.get(at));
    let message = selected.map(|point| shown.messages[point.message]);
    if back == 0
        && !shown.walking
        && let Some(diagnostics) = shown.diagnostics
    {
        let reported = |key: &str, flag: &str| {
            (diagnostics["cache"][flag] == true)
                .then(|| diagnostics["tokens"][key].as_u64())
                .flatten()
        };
        return Window {
            used: diagnostics["context"]["total"].as_u64(),
            estimated: context_estimate_prefix(diagnostics),
            limit: diagnostics["context"]["limit"].as_u64(),
            split: split(&diagnostics["contextBreakdown"]),
            cache_read: reported("cacheRead", "readReported"),
            cache_write: reported("cacheWrite", "writeReported"),
            cache_hit: crate::rail::step_cache_ratio(diagnostics),
            cost: diagnostics["estimatedCost"].as_f64(),
            message: selected.map(|point| point.message),
        };
    }
    let Some(message) = message else {
        return Window {
            used: None,
            estimated: "",
            limit: None,
            split: None,
            cache_read: None,
            cache_write: None,
            cache_hit: None,
            cost: None,
            message: None,
        };
    };
    let (total, estimated) = used(message);
    let tokens = &message["tokens"];
    let reported = |key: &str, flag: &str| {
        tokens["cache"][key].as_u64().filter(|count| {
            message["diagnostics"]["providerCache"][flag]
                .as_bool()
                .unwrap_or(*count > 0)
        })
    };
    let cache_read = reported("read", "readReported");
    let cache_write = reported("write", "writeReported");
    let cache_hit = cache_read
        .zip(tokens["input"].as_u64())
        .and_then(|(read, input)| {
            let write = tokens["cache"]["write"].as_u64()?;
            let eligible = input.checked_add(read)?.checked_add(write)?;
            (eligible > 0).then_some(read as f64 / eligible as f64)
        });
    Window {
        used: total,
        estimated,
        limit: message["diagnostics"]["contextLimit"].as_u64(),
        split: split(&message["diagnostics"]["contextBreakdown"]),
        cache_read,
        cache_write,
        cache_hit,
        cost: message["cost"].as_f64(),
        message: selected.map(|point| point.message),
    }
}

/// What this page needs of a message of an earlier turn, without its text.
pub(crate) fn outline(message: &Value) -> Value {
    message
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| match name.as_str() {
            "id" | "type" | "time" | "status" | "metrics" | "tokens" | "diagnostics" | "finish"
            | "cost" | "jobID" | "code" | "created" | "trigger" => {
                Some((name.clone(), value.clone()))
            }
            "content" => {
                let tools = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "tool")
                    .map(|part| json!({"type": "tool", "name": part["name"], "size": size(part)}))
                    .collect();
                Some((name.clone(), tools))
            }
            _ => None,
        })
        .collect()
}

fn size(part: &Value) -> u64 {
    part["size"].as_u64().unwrap_or_else(|| {
        let text = part["state"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["text"].as_str())
            .map(str::len)
            .sum::<usize>();
        (part["state"]["input"].to_string().len() + text) as u64
    })
}

fn weights(messages: &[&Value], end: Option<usize>) -> [u64; 5] {
    let mut weights = [0_u64; 5];
    for message in messages.iter().take(end.unwrap_or(0)) {
        if message["type"] == "compaction" && message["status"] == "completed" {
            weights = [0; 5];
        }
        for part in message["content"].as_array().into_iter().flatten() {
            if part["type"] != "tool" {
                continue;
            }
            let group = match part["name"].as_str().unwrap_or_default() {
                "shell" | "bash" => 0,
                "grep" | "glob" | "websearch" | "codesearch" => 1,
                "read" => 3,
                "memory" | "memory_search" => 4,
                _ => 2,
            };
            weights[group] += size(part);
        }
    }
    weights
}

fn apportion(total: u64, weights: [u64; 5]) -> [u64; 5] {
    let sum = weights
        .iter()
        .map(|weight| u128::from(*weight))
        .sum::<u128>();
    let mut shares = [0_u64; 5];
    if sum == 0 {
        return shares;
    }
    let mut rest = [(0_u128, 0_usize); 5];
    for (index, weight) in weights.iter().enumerate() {
        let scaled = u128::from(total) * u128::from(*weight);
        shares[index] = (scaled / sum) as u64;
        rest[index] = (scaled % sum, index);
    }
    rest.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let left = total - shares.iter().sum::<u64>();
    for (_, index) in rest.iter().take(left as usize) {
        shares[*index] += 1;
    }
    shares
}

fn categories(messages: &[&Value], window: &Window) -> [Category; 5] {
    let Some([system, tools, user, assistant, reasoning, calls, other]) = window.split else {
        return CATEGORIES.map(|_| Category {
            total: None,
            children: Vec::new(),
        });
    };
    let [shell, search, rest, read, memory] = apportion(calls, weights(messages, window.message));
    let unattributed = calls - shell - search - rest - read - memory;
    let mut results = vec![
        ("Shell output", Some(shell), true),
        ("Search results", Some(search), true),
        ("Other tool results", Some(rest), true),
    ];
    if unattributed > 0 {
        results.push(("Not attributed to a tool", Some(unattributed), false));
    }
    [
        Category {
            total: Some(user + assistant + reasoning),
            children: vec![
                ("Your messages", Some(user), false),
                ("Replies", Some(assistant), false),
                ("Reasoning", Some(reasoning), false),
            ],
        },
        Category {
            total: Some(shell + search + rest + unattributed),
            children: results,
        },
        Category {
            total: Some(read + other),
            children: vec![
                ("Workspace files", Some(read), true),
                ("Attached files and media", Some(other), false),
            ],
        },
        Category {
            total: Some(memory),
            children: vec![
                ("Notes and saved knowledge", Some(memory), true),
                ("Retrieved references", None, false),
            ],
        },
        Category {
            total: Some(system + tools),
            children: vec![
                ("System prompt and rules", Some(system), false),
                ("Tool definitions", Some(tools), false),
                ("Goal", None, false),
            ],
        },
    ]
}

fn count(value: Option<u64>) -> String {
    let Some(value) = value else {
        return "—".into();
    };
    let digits = value.to_string();
    let mut text = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(ch);
    }
    text
}

fn recorded(value: Option<u64>) -> String {
    value.map_or_else(|| "not reported".into(), |value| count(Some(value)))
}

type Spans = Vec<(crate::style::Color, String)>;

fn styled(spans: Spans, width: usize) -> Line {
    let mut used = 0;
    let spans = spans
        .into_iter()
        .map(|(color, text)| {
            let text = terminal::trim_cells(&text, width.saturating_sub(used));
            used += terminal::cell_width(&text);
            (crate::dialog::style(color, BACKGROUND, false), text)
        })
        .collect();
    crate::chrome::line(spans, width, BACKGROUND)
}

fn ring(app: &App, messages: &[&Value], window: &Window, percent: Option<f64>) -> Vec<Spans> {
    let filled = percent.map_or(0.0, |value| value / 100.0);
    let shares = categories(messages, window).map(|category| category.total.unwrap_or(0));
    let sum = shares.iter().sum::<u64>();
    let color_at = |fraction: f64| {
        if fraction > filled {
            return BORDER;
        }
        let mut reached = 0.0;
        for (index, share) in shares.iter().enumerate() {
            reached += if sum == 0 {
                0.0
            } else {
                *share as f64 / sum as f64 * filled
            };
            if fraction <= reached {
                return crate::ink::hue(app, index);
            }
        }
        crate::ink::hue(app, 0)
    };
    let label = percent.map_or("—".to_owned(), |value| {
        format!("{}{value:.0}%", window.estimated)
    });
    let start = (RING_COLS - terminal::cell_width(&label)) / 2;
    (0..RING_ROWS)
        .map(|row| {
            let mut cells = Vec::with_capacity(RING_COLS);
            for col in 0..RING_COLS {
                let mut mask = 0_u8;
                let mut color = BORDER;
                for (dot, bit) in [[0x01_u8, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]]
                    .iter()
                    .enumerate()
                {
                    for (side, bit) in bit.iter().enumerate() {
                        let x = (col * 2 + side) as f64 - 16.5;
                        let y = (row * 4 + dot) as f64 - 13.5;
                        let radius = x.hypot(y);
                        let turn = x.atan2(-y) / std::f64::consts::TAU;
                        let fraction = turn.rem_euclid(1.0);
                        let tick = (8.0..9.2).contains(&radius)
                            && (fraction * 24.0 - (fraction * 24.0).round()).abs() < 0.12;
                        if (10.5..=14.0).contains(&radius) {
                            mask |= bit;
                            color = color_at(fraction);
                        } else if tick {
                            mask |= bit;
                            color = LABEL;
                        }
                    }
                }
                let cell = if mask == 0 {
                    ' '
                } else {
                    crate::wires::braille(mask)
                };
                cells.push((color, cell.to_string()));
            }
            if row == RING_ROWS / 2 {
                for (offset, ch) in label.chars().enumerate() {
                    cells[start + offset] = (TEXT, ch.to_string());
                }
            }
            cells
        })
        .collect()
}

fn history(app: &App, shown: &Shown, points: &[Point], back: usize, width: usize) -> Vec<Spans> {
    if points.is_empty() {
        return vec![
            vec![(LABEL, "Turn history".into())],
            vec![(SUBDUED, "No measured turn yet".into())],
            Vec::new(),
        ];
    }
    let selected = points.len() - 1 - back.min(points.len() - 1);
    let room = (width.saturating_sub(2) / 3).max(1);
    let first = selected
        .saturating_sub(room - 1)
        .min(points.len().saturating_sub(room));
    let messages = &shown.messages;
    let values = points
        .iter()
        .map(|point| used(messages[point.message]).0)
        .collect::<Vec<_>>();
    let peak = values.iter().copied().flatten().max().unwrap_or(1).max(1);
    let (mut bars, mut marks) = (Vec::new(), Vec::new());
    for (index, point) in points.iter().enumerate().skip(first).take(room) {
        let gap = if point.compacted.is_some() {
            "┊"
        } else {
            " "
        };
        bars.push((WARNING, gap.to_owned()));
        marks.push((WARNING, gap.to_owned()));
        let Some(value) = values[index] else {
            bars.push((LABEL, "··".to_owned()));
            marks.push((TEXT, if index == selected { "▲ " } else { "  " }.to_owned()));
            continue;
        };
        let level = (value * 7).div_ceil(peak).min(7) as usize;
        let tone = crate::ink::mix(
            crate::ink::hue(app, 0),
            crate::ink::hue(app, 3),
            level as f64 / 7.0,
        );
        bars.push((tone, BARS[level].to_string().repeat(2)));
        marks.push((TEXT, if index == selected { "▲ " } else { "  " }.to_owned()));
    }
    let point = &points[selected];
    let note = match point.compacted {
        Some((before, after)) => format!(
            "┊ compaction before this turn: {} → {} tokens",
            recorded(before),
            recorded(after)
        ),
        None => format!(
            "tokens in this turn's window: {}",
            recorded(values[selected])
        ),
    };
    let older = match (shown.older.is_some(), shown.newer) {
        (true, true) => " · older and newer turns not loaded",
        (true, false) => " · older turns not loaded",
        (false, true) => " · newer turns not loaded",
        (false, false) => "",
    };
    vec![
        vec![(
            LABEL,
            format!(
                "Turn history · turn {} of {}{older}",
                selected + 1,
                points.len()
            ),
        )],
        bars,
        marks,
        vec![(SUBDUED, note)],
    ]
}

/// The recorded compactions with what the chat learned since, oldest first, and how many finished.
fn recorded_jobs<'a>(shown: &Shown<'a>) -> (Vec<&'a Value>, u64) {
    let live = if shown.walking {
        &shown.live
    } else {
        &shown.messages
    }
    .iter()
    .copied()
    .filter(|message| message["type"] == "compaction");
    let done = |job: &Value| job["status"] == "completed";
    let settled = |job: &Value| done(job) || job["status"] == "failed";
    let Some(list) = shown
        .compactions
        .filter(|list| !list.newest.jobs.is_empty() || list.state == Reading::Ready)
    else {
        let jobs = live.collect::<Vec<_>>();
        let completed = jobs.iter().filter(|job| done(job)).count() as u64;
        return (jobs, completed);
    };
    let mut jobs = list.newest.jobs.iter().collect::<Vec<_>>();
    let mut completed = list.completed;
    let newest = list
        .newest
        .jobs
        .last()
        .and_then(|job| job["created"].as_f64());
    for job in live.filter(|job| job["jobID"].is_string()) {
        match jobs.iter().position(|held| held["jobID"] == job["jobID"]) {
            Some(at) if settled(job) && !settled(jobs[at]) => {
                completed += u64::from(done(job));
                jobs[at] = job;
            }
            Some(_) => {}
            None if job["time"]["created"].as_f64() >= newest => {
                completed += u64::from(done(job));
                jobs.push(job);
            }
            None => {}
        }
    }
    (jobs, completed)
}

fn compaction_rows(shown: &Shown, width: usize) -> Vec<Line> {
    let Some(list) = shown.compactions else {
        return Vec::new();
    };
    let (newest, completed) = recorded_jobs(shown);
    let (jobs, place) = match &list.page {
        Some(page) => (
            page.jobs.iter().collect(),
            format!(" · page {}", list.places.len() + 1),
        ),
        None => (newest, String::new()),
    };
    let mut rows = vec![
        styled(Vec::new(), width),
        styled(
            vec![(LABEL, format!("Compactions · {completed} completed{place}"))],
            width,
        ),
    ];
    if let Some(original) = &list.original {
        rows.extend(
            terminal::wrap(original, width.saturating_sub(2))
                .into_iter()
                .map(|line| styled(vec![(TEXT, format!("  {line}"))], width)),
        );
    }
    rows.extend(jobs.iter().rev().map(|job| {
        let trigger = job["trigger"].as_str().map_or("automatic", |trigger| {
            if trigger == "manual" {
                "requested"
            } else {
                "automatic"
            }
        });
        styled(
            vec![(TEXT, format!("  {trigger} · {}", outcome(job)))],
            width,
        )
    }));
    let note = match list.state {
        Reading::Busy => Some("  Reading compactions…"),
        Reading::Failed => Some("  Compactions could not be read · o tries again"),
        Reading::Ready => match (list.older().is_some(), list.page.is_some()) {
            (true, true) => Some("  o shows older ones · n newer ones"),
            (true, false) => Some("  o shows older ones"),
            (false, true) => Some("  n shows newer ones"),
            (false, false) => jobs.is_empty().then_some("  None yet"),
        },
    };
    rows.extend(note.map(|note| styled(vec![(SUBDUED, note.into())], width)));
    rows
}

fn outcome(job: &Value) -> String {
    let state = match job["status"].as_str() {
        Some("pending") => "waiting".to_owned(),
        Some("failed") => match job["code"].as_str() {
            Some(code) => format!("failed · {}", terminal::safe(code)),
            None => "failed".to_owned(),
        },
        Some(status) => terminal::safe(status),
        None => "not reported".to_owned(),
    };
    if job["status"] != "completed" {
        return state;
    }
    let before = job["metrics"]["inputTokens"].as_u64();
    let after = job["metrics"]["retainedTokens"].as_u64();
    let less = before.zip(after).filter(|(before, _)| *before > 0).map_or(
        String::new(),
        |(before, after)| {
            format!(
                " · {} fewer ({}% less)",
                recorded(Some(before.saturating_sub(after))),
                (before.saturating_sub(after) * 100 + before / 2) / before
            )
        },
    );
    format!(
        "{state} · {} → {} tokens{less}",
        recorded(before),
        recorded(after)
    )
}

fn compaction(shown: &Shown) -> String {
    let (jobs, completed) = recorded_jobs(shown);
    match jobs.last() {
        Some(latest) => format!("{} · {completed} completed", outcome(latest)),
        None if shown
            .compactions
            .is_none_or(|list| list.state != Reading::Ready)
            && shown.older.is_some() =>
        {
            "none in the loaded history".into()
        }
        None => "none yet".into(),
    }
}

pub(crate) const SIDE_FROM: usize = 120;
pub(crate) const SIDE_WIDTH: usize = 48;

pub(crate) fn side_rows(height: usize) -> usize {
    height.saturating_sub(crate::atelier::bar_rows(height) * 2)
}

pub(crate) fn lines(
    app: &App,
    page: &Page,
    details: Vec<String>,
    width: usize,
    height: usize,
) -> Vec<Line> {
    let shown = shown(app, page);
    let points = points(&shown.messages);
    let back = page.back.min(points.len().saturating_sub(1));
    let window = window(&shown, &points, back);
    let percent = window
        .used
        .zip(window.limit.filter(|limit| *limit > 0))
        .map(|(used, limit)| used as f64 * 100.0 / limit as f64);
    let split_total = window.split.map(|split| split.iter().sum::<u64>());
    let mark = window.estimated;
    let remaining = window
        .used
        .zip(window.limit)
        .map(|(used, limit)| limit.saturating_sub(used));
    let cache = window.cache_hit.map_or("not reported".to_owned(), |ratio| {
        format!("{}% of input", (ratio * 100.0).round())
    });
    let latest = back == 0 && !shown.walking;
    let count = |value: Option<u64>| {
        if !latest {
            recorded(value)
        } else {
            count(value)
        }
    };
    let counts = format!(
        "read {} · write {}",
        recorded(window.cache_read),
        recorded(window.cache_write)
    );
    let beside_ring = width.saturating_sub(RING_COLS + 2);
    let used = format!("Used       {mark}{}", count(window.used));
    let limit = format!("Limit      {}", count(window.limit));
    let remaining = format!("Remaining  {mark}{}", count(remaining));
    let step = if latest {
        "latest step".to_owned()
    } else if shown.walking {
        "an earlier step".to_owned()
    } else if back == 1 {
        "1 step back".to_owned()
    } else {
        format!("{back} steps back")
    };
    let step = format!("Window     {step}");
    let hit = format!("Cache hit  {cache}");
    let cost = format!(
        "Step cost  {}",
        window.cost.map_or_else(
            || if latest { "—" } else { "not reported" }.to_owned(),
            |cost| format!("~{}", crate::rail::money(cost))
        )
    );
    let cache = format!("Cache      {counts}");
    let cache_fits = terminal::cell_width(&cache) <= beside_ring;
    let history_rows = if points.is_empty() { 3 } else { 4 };
    let short = height.saturating_sub(3)
        < RING_ROWS + usize::from(!cache_fits) + history_rows + 2 + CATEGORIES.len();
    let mut below_split = Vec::new();
    let column = beside_ring / 2;
    let paired = short
        && cache_fits
        && [&used, &remaining, &hit, &limit, &step, &cost]
            .into_iter()
            .all(|fact| terminal::cell_width(fact) + 2 <= column);
    let facts = if paired {
        vec![
            format!("{used:<column$}{limit}"),
            format!("{remaining:<column$}{step}"),
            format!("{hit:<column$}{cost}"),
            cache,
        ]
    } else if short {
        below_split.extend([hit, cost].map(|text| styled(vec![(TEXT, text)], width)));
        vec![used, limit, remaining, step]
    } else {
        vec![
            used,
            limit,
            remaining,
            step,
            if cache_fits { cache } else { String::new() },
            hit,
            cost,
        ]
    };
    let history_width = if short { beside_ring } else { width };
    let mut history = history(app, &shown, &points, back, history_width).into_iter();
    let facts = facts.into_iter().map(|fact| vec![(TEXT, fact)]);
    let mut body = ring(app, &shown.messages, &window, percent)
        .into_iter()
        .zip(facts.chain(history.by_ref()))
        .map(|(mut dial, row)| {
            dial.push((TEXT, "  ".into()));
            dial.extend(row);
            styled(dial, width)
        })
        .collect::<Vec<_>>();
    if !cache_fits || (short && !paired) {
        let label = "Cache  ";
        let rows = if short { &mut below_split } else { &mut body };
        if terminal::cell_width(label) + terminal::cell_width(&counts) <= width {
            rows.push(styled(vec![(LABEL, label.into()), (TEXT, counts)], width));
        } else {
            rows.push(styled(vec![(LABEL, "Cache".into())], width));
            rows.extend(
                terminal::wrap_words(&counts, width)
                    .into_iter()
                    .map(|line| styled(vec![(TEXT, line)], width)),
            );
        }
    }
    body.extend(history.map(|row| styled(row, width)));
    let compaction = styled(
        vec![(LABEL, "Compaction  ".into()), (TEXT, compaction(&shown))],
        width,
    );
    if short {
        below_split.push(compaction);
    } else {
        body.push(compaction);
    }
    body.push(styled(
        vec![(
            LABEL,
            format!(
                "Request split · estimated ~{}{}",
                count(split_total),
                if split_total.is_none() {
                    " · no measured step"
                } else {
                    ""
                }
            ),
        )],
        width,
    ));
    let bar = width.saturating_sub(40).min(24);
    let mut selected_end = 0;
    for (index, category) in categories(&shown.messages, &window).into_iter().enumerate() {
        let open = page.open.contains(&index);
        let share = category
            .total
            .zip(split_total.filter(|total| *total > 0))
            .map(|(value, total)| value as f64 / total as f64);
        let filled = share.map_or(0, |share| (share * bar as f64).round() as usize);
        body.push(styled(
            vec![
                (
                    TEXT,
                    format!(
                        "{}{} {:<13}",
                        if page.row == index { "▌" } else { " " },
                        if open { "▾" } else { "▸" },
                        CATEGORIES[index]
                    ),
                ),
                (crate::ink::hue(app, index), "█".repeat(filled)),
                (BORDER, "░".repeat(bar - filled)),
                (
                    TEXT,
                    format!(
                        " {:>9}  {}",
                        count(category.total),
                        share.map_or("—".to_owned(), |share| format!("{:.1}%", share * 100.0))
                    ),
                ),
            ],
            width,
        ));
        if open {
            if category.children.is_empty() {
                body.push(styled(vec![(LABEL, "     Not measured".into())], width));
            }
            for (label, value, apportioned) in category.children {
                let value = match value {
                    Some(value) if apportioned => format!("~{}", count(Some(value))),
                    Some(value) => count(Some(value)),
                    None => "not measured separately".into(),
                };
                body.push(styled(
                    vec![(SUBDUED, format!("     {label:<28} {value}"))],
                    width,
                ));
            }
        }
        if page.row == index {
            selected_end = body.len();
        }
    }
    body.extend(below_split);
    body.push(styled(
        vec![(
            LABEL,
            "~ estimate · tool splits follow loaded tool output sizes".into(),
        )],
        width,
    ));
    body.extend(compaction_rows(&shown, width));
    body.push(styled(Vec::new(), width));
    let details = match shown.child {
        Some(source) => {
            let diagnostics = shown.diagnostics.unwrap_or(&Value::Null);
            let text = |value: &Value| value.as_str().map_or("—".to_owned(), terminal::safe);
            vec![
                format!("Subagent                {}", source.name),
                format!(
                    "Model                   {}",
                    text(&diagnostics["model"]["id"])
                ),
                format!(
                    "Context limit           {}",
                    count(diagnostics["context"]["limit"].as_u64())
                ),
                format!(
                    "Estimated total cost    {}",
                    diagnostics["estimatedCost"]
                        .as_f64()
                        .map_or("—".to_owned(), crate::rail::money)
                ),
            ]
        }
        None => details,
    };
    body.extend(
        details
            .into_iter()
            .map(|row| styled(vec![(TEXT, row)], width)),
    );
    let title = shown.child.map_or_else(
        || "Context breakdown".to_owned(),
        |source| format!("Context breakdown · {}", source.name),
    );
    let mut lines = vec![Line::new(terminal::trim_cells(&title, width), Ink::Chrome)];
    if !short || shown.notice.is_some() {
        lines.push(Line::new(
            terminal::trim_cells(shown.notice.as_deref().unwrap_or_default(), width),
            Ink::Subdued,
        ));
    }
    let room = height.saturating_sub(lines.len() + 1);
    let start = selected_end
        .saturating_sub(room)
        .saturating_add(page.scroll)
        .min(body.len().saturating_sub(room));
    lines.extend(body.into_iter().skip(start).take(room));
    if height >= 3 {
        lines.resize_with(height - 1, || Line::new("", Ink::Normal));
        lines.push(Line::new(
            if shown.compactions.is_some_and(|list| list.page.is_some()) {
                "↑↓ select · Enter expand · ←→ turn · s source · o older · n newer · Esc back"
            } else if shown
                .compactions
                .is_some_and(|list| list.older().is_some() || list.state == Reading::Failed)
            {
                "↑↓ select · Enter expand · ←→ turn · s source · o older · Esc back"
            } else {
                "↑↓ select · Enter expand · ←→ turn · s source · Esc back"
            },
            Ink::Subdued,
        ));
    }
    lines
}

#[cfg(test)]
mod history_tests {
    use super::{Compactions, Reading, Step};
    use serde_json::{Value, json};
    use std::io;

    #[test]
    fn paused_child_keeps_its_context_until_it_settles() {
        assert!(super::active("paused"));
        assert!(!super::active("completed"));
        assert!(!super::active("lost"));
    }

    const PAGE: usize = 100;

    fn read(total: usize, before: Option<&str>) -> io::Result<Value> {
        let end = before.map_or(total, |place| place.parse().unwrap());
        let start = end.saturating_sub(PAGE);
        let jobs = (start..end)
            .map(|at| json!({"jobID":format!("cmp_{at}"),"status":"completed","created":at}))
            .collect::<Vec<_>>();
        let mut data = json!({
            "data": jobs,
            "completedCount": total,
            "completedBefore": total - (end - start),
        });
        if start > 0 {
            data["older"] = json!(start.to_string());
        }
        Ok(data)
    }

    #[test]
    fn the_newest_page_says_what_the_whole_history_amounts_to() {
        let mut list = Compactions::new("ses_one".into());
        let mut data = read(250, None).unwrap();
        data["original"] = json!({"messages":1204,"estimatedTokens":2104000,
            "earliestMessageID":"msg_first","complete":false});
        assert!(!list.settle(Ok(data)));
        assert_eq!(
            list.original.as_deref(),
            Some(
                "Whole history: 1,204 messages, about 2,104,000 tokens (estimate). Earlier messages are no longer stored."
            )
        );
        list.settle(read(250, None));
        assert_eq!(list.original, None);
    }

    fn first(list: &Compactions) -> &str {
        let page = list.page.as_ref().unwrap_or(&list.newest);
        page.jobs[0]["jobID"].as_str().unwrap()
    }

    fn opened(total: usize) -> Compactions {
        let mut list = Compactions::new("ses_one".into());
        assert!(!list.settle(read(total, None)));
        list
    }

    #[test]
    fn an_outlined_message_keeps_its_share_of_the_window_without_its_text() {
        let message = json!({"id":"msg_1","type":"assistant","finish":"stop","tokens":{"input":9},
            "content":[{"type":"text","text":"Long answer"},
                {"type":"tool","name":"shell","state":{"input":{"command":"ls"},"content":[{"type":"text","text":"ok"}]}},
                {"type":"tool","name":"read","state":{"input":{"path":"a"},"content":[{"type":"text","text":"file text"}]}}]});
        let light = super::outline(&message);
        assert_eq!(
            super::weights(&[&light], Some(1)),
            super::weights(&[&message], Some(1))
        );
        assert_ne!(super::weights(&[&light], Some(1)), [0; 5]);
        assert_eq!(super::used(&light), super::used(&message));
        assert!(!light.to_string().contains("Long answer"));
        assert!(!light.to_string().contains("file text"));
    }

    #[test]
    fn every_one_of_2350_compactions_is_reached_and_the_way_back_holds_two_pages_at_most() {
        let mut list = opened(2_350);
        let mut seen = list.newest.jobs.len();
        let mut firsts = vec![first(&list).to_owned()];
        while let Some(before) = list.step(Step::Older) {
            assert!(list.awaits(before.as_deref()) && list.step(Step::Older).is_none());
            assert!(!list.settle(read(2_350, before.as_deref())));
            let page = list.page.as_ref().unwrap();
            assert!(page.jobs.len() <= PAGE && list.newest.jobs.len() == PAGE);
            seen += page.jobs.len();
            firsts.push(first(&list).to_owned());
        }
        assert_eq!((seen, first(&list)), (2_350, "cmp_0"));
        firsts.pop();
        while let Some(expected) = firsts.pop() {
            if let Some(before) = list.step(Step::Newer) {
                assert!(!list.settle(read(2_350, before.as_deref())));
            }
            assert_eq!(first(&list), expected);
        }
        assert!(list.page.is_none() && list.step(Step::Newer).is_none());
        assert_eq!(list.completed, 2_350);
    }

    #[test]
    fn a_failed_page_keeps_the_shown_one_and_is_asked_for_again() {
        let mut list = opened(250);
        assert_eq!(list.step(Step::Older), Some(Some("150".into())));
        assert!(!list.settle(Err(io::Error::other("busy"))));
        assert_eq!((list.state, first(&list)), (Reading::Failed, "cmp_150"));
        assert_eq!(list.step(Step::Older), Some(Some("150".into())));
        assert!(!list.settle(read(250, Some("150"))));
        assert_eq!((list.state, first(&list)), (Reading::Ready, "cmp_50"));
    }

    #[test]
    fn a_place_that_is_gone_starts_at_the_newest_page_even_when_that_read_fails_first() {
        let mut list = opened(250);
        let before = list.step(Step::Older).unwrap();
        assert!(!list.settle(read(250, before.as_deref())));
        list.step(Step::Older).unwrap();
        assert!(list.settle(Err(io::Error::from(io::ErrorKind::InvalidInput))));
        assert_eq!(list.step(Step::Newest), Some(None));
        assert!(!list.settle(Err(io::Error::other("busy"))));
        assert_eq!(list.state, Reading::Failed);
        assert_eq!(list.step(Step::Older), Some(None));
        assert!(list.awaits(None) && !list.settle(read(251, None)));
        assert_eq!((list.completed, first(&list)), (251, "cmp_151"));
        assert!(list.page.is_none());
    }

    #[test]
    fn the_latest_compaction_is_reported_with_its_turn_and_both_sizes() {
        let turn = |used: u64| json!({"type":"assistant","diagnostics":{"contextUsed":used}});
        let messages = [
            turn(100),
            turn(200),
            json!({"type":"compaction","status":"completed","metrics":{"inputTokens":200}}),
            turn(50),
        ];
        let (bars, compacted) = super::turn_bars(&messages.iter().collect::<Vec<_>>(), 32).unwrap();
        assert_eq!(bars.chars().count(), 3);
        let (number, before, after) = compacted.unwrap();
        assert_eq!(number, 3);
        assert_ne!(before, "not reported");
        assert_eq!(after, "not reported");
        assert!(super::turn_bars(&[], 32).is_none());
    }
}
