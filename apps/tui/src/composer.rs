use crate::style::{Color, ContentStyle};
use crate::{
    chrome::{ACTIVE, ERROR, INFO, SELECTED, SUCCESS, TEXT, WARNING},
    dialog::{PANEL, SUBDUED, style},
    dock::{INSET, RIGHT},
    session::App,
    shell::{self, Coverage, Shell},
    terminal::{self, Editor, Key, Line},
    wire::{self, field},
};
use compio::time::timeout;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use ycoding_client::{Client, Scope};

const STATUS_WIDTH: usize = 16;
const AGENT_WIDTH: usize = 16;
const TITLE_MIN_WIDTH: usize = 8;
// `session.subagent.list` accepts at most 10 tasks per page.
const PAGE_LIMIT: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Projects,
    Subagents,
    Review,
    Shell,
    SideChats,
}

const TABS: [Tab; 5] = [
    Tab::Projects,
    Tab::Subagents,
    Tab::Review,
    Tab::Shell,
    Tab::SideChats,
];

fn project_state(app: &App) -> Option<&crate::projects::Projects> {
    let state = app.inline_projects.as_deref()?;
    (!side_chat(app)
        && state.current == app.id
        && state.project_ref()?.role(app.id.as_deref()?).is_some())
    .then_some(state)
}

fn tab_list(app: &App) -> &[Tab] {
    if project_state(app).is_some() {
        &TABS
    } else {
        &TABS[1..]
    }
}

pub(crate) fn project_identity(app: &App) -> Option<(String, Option<String>)> {
    let project = project_state(app)?.project_ref()?;
    let identity = match project.role(app.id.as_deref()?)? {
        crate::projects::ProjectRole::Master => format!("◇ Master of {}", project.name),
        crate::projects::ProjectRole::Supervisor => format!("↑ Supervisor in {}", project.name),
        crate::projects::ProjectRole::Member => format!("↑ Member of {}", project.name),
    };
    let target = (app.id.as_deref() != Some(project.master.session.as_str()))
        .then(|| project.master.session.clone());
    Some((terminal::safe(&identity), target))
}

pub(crate) fn project_member_step(app: &App, key: &Key) -> Option<String> {
    let project = project_state(app)?.project_ref()?;
    let current = app.id.as_deref()?;
    if project.role(current)? != crate::projects::ProjectRole::Member {
        return None;
    }
    if *key == Key::Up {
        return Some(project.master.session.clone());
    }
    let index = project
        .members
        .iter()
        .position(|member| member.session == current)?;
    let count = project.members.len();
    let step = match key {
        Key::Left => count - 1,
        Key::Right => 1,
        _ => return None,
    };
    Some(project.members[(index + step) % count].session.clone())
}

pub(crate) fn toggle_projects(app: &mut App) -> Next {
    if project_state(app).is_none() || blocked(app) {
        return Next::None;
    }
    if app.composer.tab == Some(Tab::Projects) {
        return close(app);
    }
    app.composer.tab = Some(Tab::Projects);
    Next::None
}

pub(crate) fn project_confirmation(app: &App) -> Option<&crate::confirm::Confirm> {
    (visible(app) == Some(Tab::Projects))
        .then(|| {
            project_state(app)?
                .confirm
                .as_ref()
                .map(|(confirm, _)| confirm)
        })
        .flatten()
}

#[derive(Default)]
pub(crate) struct State {
    pub tab: Option<Tab>,
    selected: Option<String>,
    review: Option<crate::decision::Identity>,
    pub page: Option<Page>,
    pub dirty: bool,
    loading: bool,
    cache_dirty: bool,
    cache_loading: bool,
    error: Option<(String, String)>,
    generation: u64,
    cache: BTreeMap<String, f64>,
    recovery: BTreeMap<String, Recovery>,
    locating: Option<String>,
    shell: Option<String>,
    side: Side,
    filter: u8,
    armed: Option<String>,
    steer: Option<(String, String, String)>,
    removed: Vec<(String, String)>,
    removed_shells: Vec<(String, crate::shell::Shell)>,
}

impl State {
    pub(crate) fn forget_tasks(&mut self) {
        self.refresh_tasks();
        self.page = None;
        self.selected = None;
        self.armed = None;
        self.shell = None;
        self.cache.clear();
        self.recovery.clear();
        self.removed.clear();
        self.removed_shells.clear();
    }

    pub(crate) fn refresh_tasks(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.dirty = true;
        self.loading = false;
        self.error = None;
        self.cache_dirty = true;
        self.cache_loading = false;
        self.locating = None;
    }
    pub(crate) fn tasks_ready(&self) -> bool {
        !self.dirty && !self.loading && self.error.is_none()
    }
    pub(crate) fn task_error(&self) -> Option<&str> {
        self.error.as_ref().map(|(_, message)| message.as_str())
    }
    pub(crate) fn forget_child(&mut self, id: &str) {
        if let Some(page) = &mut self.page {
            page.tasks
                .retain(|task| field(task, "sessionID") != Some(id));
        }
        self.cache.remove(id);
        self.recovery.remove(id);
        if self.selected.as_deref() == Some(id) {
            self.selected = None;
        }
        if self.armed.as_deref() == Some(id) {
            self.armed = None;
        }
        self.removed.retain(|(_, child)| child != id);
    }
    pub(crate) fn session_parents(&self) -> impl Iterator<Item = (&str, &str)> {
        self.page
            .iter()
            .flat_map(|page| &page.tasks)
            .filter_map(|task| Some((field(task, "sessionID")?, field(task, "parentID")?)))
            .chain(
                self.side
                    .chats
                    .iter()
                    .filter_map(|chat| Some((field(chat, "id")?, field(chat, "parentID")?))),
            )
    }
}

#[derive(Clone)]
pub(crate) struct Page {
    pub parent: String,
    pub tasks: Vec<Value>,
    pub summary: Value,
    older: Option<String>,
    newer: Option<String>,
    pub top: bool,
    offset: usize,
}

#[cfg(test)]
impl Page {
    pub(crate) fn listing(parent: &str, tasks: Vec<Value>) -> Self {
        Self {
            parent: parent.into(),
            tasks,
            summary: Value::Null,
            older: None,
            newer: None,
            top: true,
            offset: 0,
        }
    }
}

#[derive(Clone)]
enum Recovery {
    Sending,
    Sent,
    Failed(String),
}

#[derive(Clone, Default)]
pub(crate) struct Reply {
    pub(crate) text: String,
    pub(crate) sending: bool,
    pub(crate) error: Option<String>,
    id: Option<String>,
}

#[derive(Default)]
struct Side {
    replies: BTreeMap<String, Reply>,
    parent: Option<String>,
    chats: Vec<Value>,
    cursor: Option<String>,
    loading: bool,
    error: Option<String>,
    selected: Option<String>,
    generation: u64,
    viewing: Option<String>,
    thread: Thread,
    sent: Vec<(String, String, String)>,
}

#[derive(Default)]
struct Thread {
    chat: Option<String>,
    messages: Vec<Value>,
    loading: bool,
    loaded: bool,
    error: Option<String>,
    read_at: Option<Instant>,
    generation: u64,
}

const THREAD_MESSAGES: usize = 3;
const THREAD_MESSAGE_CHARS: usize = 160;
pub(crate) const THREAD_REFRESH: Duration = Duration::from_secs(2);

pub(crate) struct ThreadView {
    pub(crate) earlier: bool,
    pub(crate) messages: Vec<String>,
    pub(crate) loaded: bool,
    pub(crate) error: Option<String>,
}

fn said(message: &Value) -> Option<String> {
    let (speaker, text) = match field(message, "type")? {
        "user" => ("You · ", field(message, "text")?.to_owned()),
        "assistant" => (
            "",
            message["content"]
                .as_array()?
                .iter()
                .filter(|part| field(part, "type") == Some("text"))
                .filter_map(|part| field(part, "text"))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => return None,
    };
    let text = terminal::safe(text.trim()).replace('\n', " ");
    if text.is_empty() {
        return None;
    }
    let clipped = text.chars().take(THREAD_MESSAGE_CHARS).collect::<String>();
    let more = if clipped.len() < text.len() {
        "…"
    } else {
        ""
    };
    Some(format!("{speaker}{clipped}{more}"))
}

pub(crate) fn side_thread(app: &App, chat: &str) -> ThreadView {
    let side = &app.composer.side;
    let current = side.thread.chat.as_deref() == Some(chat);
    let messages = if current {
        side.thread.messages.as_slice()
    } else {
        &[]
    };
    let pending = side
        .sent
        .iter()
        .filter(|(owner, id, _)| {
            owner == chat
                && !messages
                    .iter()
                    .any(|message| field(message, "id") == Some(id.as_str()))
        })
        .map(|(_, id, text)| json!({"id":id,"type":"user","text":text}));
    let mut lines = messages
        .iter()
        .cloned()
        .chain(pending)
        .filter_map(|message| said(&message))
        .collect::<Vec<_>>();
    let earlier = lines.len() > THREAD_MESSAGES;
    lines.drain(..lines.len().saturating_sub(THREAD_MESSAGES));
    ThreadView {
        earlier,
        messages: lines,
        loaded: current && side.thread.loaded,
        error: side
            .thread
            .error
            .as_ref()
            .filter(|_| current)
            .map(|error| terminal::safe(error)),
    }
}

pub(crate) fn side_watch(app: &mut App, chat: &str) {
    app.composer.side.viewing = Some(chat.into());
}

fn thread_due(app: &mut App) -> Option<Op> {
    if app.composer.tab != Some(Tab::SideChats) {
        return None;
    }
    let chats = side_entries(app);
    let chat = app
        .composer
        .side
        .viewing
        .clone()
        .filter(|chat| chats.contains(chat))
        .or_else(|| chats.get(side_index(app, &chats)).cloned())?;
    let thread = &mut app.composer.side.thread;
    if thread.chat.as_ref() != Some(&chat) {
        *thread = Thread {
            chat: Some(chat.clone()),
            generation: thread.generation + 1,
            ..Thread::default()
        };
    } else if thread.loading
        || thread
            .read_at
            .is_some_and(|read| read.elapsed() < THREAD_REFRESH)
    {
        return None;
    }
    thread.loading = true;
    Some(Op::SideThread {
        chat,
        generation: thread.generation,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    Reply {
        chat: String,
        id: String,
        text: String,
    },
    Steer {
        parent: String,
        child: String,
        text: String,
    },
    Resume {
        parent: String,
        child: String,
    },
    Archive {
        parent: String,
        child: String,
        restore: bool,
    },
    ShellRecord {
        session: String,
        shell: String,
        restore: bool,
    },
    Tasks {
        parent: String,
        cursor: Option<String>,
        top: bool,
        generation: u64,
    },
    TaskCache {
        parent: String,
        ids: Vec<String>,
        generation: u64,
    },
    SideChats {
        parent: String,
        cursor: Option<String>,
        generation: u64,
    },
    SideThread {
        chat: String,
        generation: u64,
    },
    Pin {
        parent: String,
        child: String,
        pinned: bool,
    },
    Cancel {
        parent: String,
        child: String,
    },
    Recover {
        parent: String,
        child: String,
        item: String,
    },
}

pub(crate) enum Outcome {
    Tasks(
        String,
        bool,
        u64,
        Result<(Value, BTreeMap<String, f64>), String>,
    ),
    TaskCache(String, u64, BTreeMap<String, f64>),
    SideChats(u64, bool, Result<(Vec<Value>, Option<String>), String>),
    SideThread(u64, Result<Vec<Value>, String>),
    Mutated(Op, Result<(), String>),
}

#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    None,
    Switch(String),
    Op(Op),
    Draft(crate::drafting::Op),
    Shells,
    Output(String),
    Answer(ChildTarget),
    Review(crate::decision::Identity),
    DeleteReview(crate::decision::Identity),
    RefreshReviews,
    ProjectWrite(Box<crate::projects::Write>),
    DeleteMember(String),
    ProjectSettings,
    SideChats,
}

pub(crate) fn rail_task_page(app: &mut App, older: bool) -> Option<Op> {
    if app.composer.loading {
        return None;
    }
    let page = app.composer.page.as_ref()?;
    if app.id.as_deref() != Some(&page.parent) {
        return None;
    }
    let cursor = if older { &page.older } else { &page.newer };
    let op = Op::Tasks {
        parent: page.parent.clone(),
        cursor: Some(cursor.clone()?),
        top: false,
        generation: app.composer.generation,
    };
    app.composer.loading = true;
    Some(op)
}

pub(crate) const ANSWER: &str = "composer.subagent.answer";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct ChildTarget {
    pub parent: String,
    pub child: String,
    pub question: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ChildQuestion {
    pub target: ChildTarget,
    pub agent: String,
    pub text: String,
}

struct Entry<'a> {
    task: &'a Value,
    id: &'a str,
    state: &'a str,
    pinned: bool,
    question: Option<&'a str>,
    recovery: Option<&'a str>,
}

impl Entry<'_> {
    fn status(&self) -> &str {
        if self.recovery.is_some() {
            "stopped"
        } else if self.state == "waiting" {
            "? awaiting"
        } else {
            self.state
        }
    }
}

pub(crate) fn blocked(app: &App) -> bool {
    app.decisions.iter().any(|item| item.blocks_prompt())
}

pub(crate) fn visible(app: &App) -> Option<Tab> {
    app.composer
        .tab
        .filter(|tab| app.id.is_some() && tab_list(app).contains(tab))
}

pub(crate) fn review_count(app: &App) -> usize {
    app.decisions.iter().filter(|item| item.is_review()).count()
}

pub(crate) fn open_reviews(app: &mut App) -> Next {
    if app.id.is_some() && !blocked(app) {
        app.composer.tab = Some(Tab::Review);
    }
    Next::None
}

pub(crate) fn review_click(app: &mut App, item: &str, owner: &str) -> Next {
    if visible(app) != Some(Tab::Review) || !app.fresh {
        return Next::None;
    }
    let Some(request) = app
        .decisions
        .iter()
        .find(|request| request.review_key() == Some((item, owner)))
    else {
        return Next::None;
    };
    app.composer.review = Some(request.identity.clone());
    Next::Review(request.identity.clone())
}

fn review_index(app: &App, rows: &[&crate::decision::Pending]) -> usize {
    rows.iter()
        .position(|row| app.composer.review.as_ref() == Some(&row.identity))
        .unwrap_or(0)
}

fn review_key(app: &mut App, key: &Key) -> Option<Next> {
    if *key == Key::Char('r') {
        return Some(Next::RefreshReviews);
    }
    let rows: Vec<_> = app.decisions.iter().filter(|row| row.is_review()).collect();
    let index = review_index(app, &rows);
    match key {
        Key::Delete => Some(if app.can_review() {
            rows.get(index).map_or(Next::None, |request| {
                Next::DeleteReview(request.identity.clone())
            })
        } else {
            Next::None
        }),
        Key::Up | Key::Down => {
            let selected = if *key == Key::Up {
                index.saturating_sub(1)
            } else {
                (index + 1).min(rows.len().saturating_sub(1))
            };
            app.composer.review = rows.get(selected).map(|row| row.identity.clone());
            Some(Next::None)
        }
        Key::Enter => {
            if app.fresh
                && let Some(request) = rows.get(index)
            {
                app.composer.review = Some(request.identity.clone());
                return Some(Next::Review(request.identity.clone()));
            }
            Some(Next::None)
        }
        _ => None,
    }
}

pub(crate) fn parent(app: &App) -> Option<String> {
    field(app.session_info(), "parentID")
        .map(str::to_owned)
        .or_else(|| app.id.clone())
}

fn side_chat(app: &App) -> bool {
    field(app.session_info(), "agent") == Some("btw")
}

pub(crate) fn worker(app: &App) -> bool {
    field(app.session_info(), "parentID").is_some() && !side_chat(app)
}

pub(crate) fn worker_question(app: &App) -> Option<ChildQuestion> {
    if !worker(app) {
        return None;
    }
    child_question(
        app,
        field(app.session_info(), "parentID")?,
        app.id.as_deref()?,
    )
}

pub(crate) fn child_question(app: &App, parent: &str, child: &str) -> Option<ChildQuestion> {
    let page = app
        .composer
        .page
        .as_ref()
        .filter(|page| page.parent == parent)?;
    let task = page.tasks.iter().find(|task| {
        field(task, "sessionID") == Some(child)
            && field(task, "parentID") == Some(parent)
            && task["state"] == "waiting"
    })?;
    let question = &task["question"];
    let text = field(question, "text")?;
    if question["deferred"] == true
        || !task["stoppedRecovery"].is_null()
        || crate::decision::is_restart_recovery_question_text(text)
        || app.decisions.iter().any(|request| {
            request.is_review()
                && request.category() == "recovery"
                && request.identity.owner_session() == Some(child)
        })
    {
        return None;
    }
    Some(ChildQuestion {
        target: ChildTarget {
            parent: parent.to_owned(),
            child: child.to_owned(),
            question: field(question, "id")?.to_owned(),
        },
        agent: field(task, "agent")?.to_owned(),
        text: text.to_owned(),
    })
}

pub(crate) fn picker_answer(app: &App) -> Option<Next> {
    if visible(app) != Some(Tab::Subagents) || app.child_answer_blocked() {
        return None;
    }
    let entries = entries(app);
    let question = selected(app, &entries)
        .and_then(|entry| child_question(app, app.id.as_deref()?, entry.id))
        .filter(|question| !app.child_answer_done(&question.target));
    Some(question.map_or(Next::None, |question| Next::Answer(question.target)))
}

pub(crate) fn picker_task(app: &App, id: &str) -> Option<Next> {
    if visible(app) != Some(Tab::Subagents) {
        return None;
    }
    entries(app)
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| Next::Switch(entry.id.to_owned()))
}

pub(crate) fn siblings(app: &App, width: usize) -> Option<String> {
    if !worker(app) {
        return None;
    }
    let page = app.composer.page.as_ref()?;
    if page.parent != field(app.session_info(), "parentID")? || page.tasks.is_empty() {
        return None;
    }
    let current = app.id.as_deref()?;
    let index = page
        .tasks
        .iter()
        .position(|task| field(task, "sessionID") == Some(current))?;
    let labels = page
        .tasks
        .iter()
        .enumerate()
        .map(|(i, task)| {
            let waiting = task["state"] == "waiting"
                && task["question"]["deferred"] != true
                && task["stoppedRecovery"].is_null()
                && field(&task["question"], "text")
                    .is_some_and(|text| !crate::decision::is_restart_recovery_question_text(text));
            let marker = if i == index && waiting {
                "▸?"
            } else if i == index {
                "▸"
            } else if waiting {
                "?"
            } else {
                "◦"
            };
            let label = field(task, "agent")
                .or_else(|| field(task, "sessionID"))
                .unwrap_or_default();
            format!("{marker} {}", terminal::safe(label))
        })
        .collect::<Vec<_>>();
    let position = page.offset + index + 1;
    let count = page.summary["total"].as_u64().map_or_else(
        || position.to_string(),
        |total| format!("{position} of {total}"),
    );
    let label_width = terminal::cell_width(&labels[index]);
    let wide = format!("{count}  ·  ↑ parent  ← prev  → next");
    let compact = format!("{count} · ↑ ← →");
    let right = [wide, compact, "↑ ← →".to_owned(), count]
        .into_iter()
        .find(|hint| terminal::cell_width(hint) + label_width.min(10) < width)
        .unwrap_or_else(|| terminal::trim_cells("↑ ← →", width));
    let available = width.saturating_sub(terminal::cell_width(&right));
    let limit = available.saturating_sub(1);
    let mut first = index;
    let mut last = index + 1;
    let mut used = terminal::cell_width(&labels[index]);
    while first > 0 || last < labels.len() {
        let left = first
            .checked_sub(1)
            .map(|i| terminal::cell_width(&labels[i]) + 3);
        let right = (last < labels.len()).then(|| terminal::cell_width(&labels[last]) + 3);
        if left.is_some_and(|size| used + size <= limit) {
            first -= 1;
            used += left.unwrap();
        } else if right.is_some_and(|size| used + size <= limit) {
            used += right.unwrap();
            last += 1;
        } else {
            break;
        }
    }
    let labels = terminal::trim_cells(&labels[first..last].join("   "), limit);
    Some(format!(
        "{labels}{}{right}",
        " ".repeat(available.saturating_sub(terminal::cell_width(&labels)))
    ))
}

pub(crate) fn worker_speed(app: &App) -> Option<String> {
    if !worker(app) {
        return None;
    }
    let diagnostics = app.diagnostics.as_ref()?;
    crate::rail::speed(
        &diagnostics["generationSpeed"],
        &app.transcript.info["model"],
    )
    .map(|(label, _)| label)
}

pub(crate) fn economics(app: &App, width: usize) -> Vec<Line> {
    if !worker(app) || worker_question(app).is_some() {
        return Vec::new();
    }
    let mut values = Vec::new();
    if let Some(diagnostics) = &app.diagnostics {
        let context = &diagnostics["context"];
        if let (Some(total), Some(limit)) = (context["total"].as_u64(), context["limit"].as_u64()) {
            let percent = context["percent"]
                .as_f64()
                .map(|value| format!(" · {value}%"))
                .unwrap_or_default();
            values.push((
                "Context".to_owned(),
                format!("{} / {}{percent}", count(total), count(limit)),
            ));
        }
        if let Some(speed) = worker_speed(app) {
            values.push(("Speed".to_owned(), speed));
        }
        if let Some(hit) = crate::rail::cache_hit(app) {
            values.push(("Step hit".to_owned(), format!("{hit}%")));
        }
    }
    for (label, flag, key) in [
        ("Step read", "readReported", "cacheRead"),
        ("Step write", "writeReported", "cacheWrite"),
    ] {
        let tokens = app
            .diagnostics
            .as_ref()
            .and_then(|value| crate::rail::step_cache_count(value, flag, key));
        values.push((
            label.to_owned(),
            tokens.map_or_else(|| "not reported".to_owned(), |n| count(n.round() as u64)),
        ));
    }
    if let Some(summary) = app.usage_summary()
        && let Some(cost) = crate::usage::session_cost(summary)
    {
        values.push((
            if summary["scope"] == "session" {
                "Session est. cost"
            } else {
                "Est. cost"
            }
            .to_owned(),
            cost,
        ));
    }
    let width = width.max(1);
    let mut groups: Vec<Vec<(String, String, usize)>> = Vec::new();
    for (label, value) in values {
        let column = terminal::cell_width(&label)
            .max(terminal::cell_width(&value))
            .min(width);
        let occupied = groups.last().map_or(0, |group| {
            group.iter().map(|(_, _, size)| size).sum::<usize>() + 3 * group.len()
        });
        if groups.is_empty() || occupied + column > width {
            groups.push(Vec::new());
        }
        groups.last_mut().unwrap().push((label, value, column));
    }
    if groups.len() > 1 && groups.last().is_some_and(|group| group.len() == 1) {
        let previous = groups.len() - 2;
        if groups[previous].len() > 2 {
            let candidate = groups[previous].last().unwrap().2;
            if candidate + 3 + groups[previous + 1][0].2 <= width {
                let item = groups[previous].pop().unwrap();
                groups[previous + 1].insert(0, item);
            }
        }
    }
    let mut rows = vec![Line::new("SUBAGENT ECONOMICS", terminal::Ink::Primary)];
    for chunk in groups {
        let gaps = chunk.len().saturating_sub(1);
        let free = width.saturating_sub(chunk.iter().map(|(_, _, size)| size).sum());
        let render = |labels: bool| {
            let mut row = String::new();
            for (index, (label, value, size)) in chunk.iter().enumerate() {
                let text = terminal::trim_cells(if labels { label } else { value }, *size);
                row.push_str(&text);
                if index < gaps {
                    let padding = size.saturating_sub(terminal::cell_width(&text));
                    row.push_str(
                        &" ".repeat(padding + free / gaps + usize::from(index < free % gaps)),
                    );
                }
            }
            row
        };
        let labels = render(true);
        let data = render(false);
        rows.push(Line::new(labels, terminal::Ink::Subdued));
        rows.push(Line::new(data, terminal::Ink::Normal));
    }
    rows
}

fn count(value: u64) -> String {
    let (divisor, suffix) = if value >= 1_000_000_000 {
        (1_000_000_000, "B")
    } else if value >= 1_000_000 {
        (1_000_000, "M")
    } else if value >= 1_000 {
        (1_000, "k")
    } else {
        return value.to_string();
    };
    let scaled = value as f64 / divisor as f64;
    let text = format!("{scaled:.1}");
    format!(
        "{}{suffix}",
        text.trim_end_matches('0').trim_end_matches('.')
    )
}

pub(crate) fn toggle(app: &mut App) -> Next {
    if app.id.is_none() || side_chat(app) {
        return Next::None;
    }
    if app.composer.tab.is_some()
        || blocked(app)
        || (field(&app.transcript.info, "parentID").is_some() && project_state(app).is_none())
    {
        app.composer.tab = None;
        return Next::None;
    }
    app.composer.tab = Some(Tab::Subagents);
    app.composer.selected = None;
    Next::None
}

fn close(app: &mut App) -> Next {
    let tab = app.composer.tab.take();
    app.composer.selected = None;
    match field(&app.transcript.info, "parentID") {
        Some(parent) if tab == Some(Tab::Subagents) => Next::Switch(parent.to_owned()),
        _ => Next::None,
    }
}

pub(crate) fn prompt_moves(draft: &mut Editor, key: &Key) -> bool {
    let text = draft.text();
    let (before, after) = text.split_at(draft.cursor());
    match key {
        Key::Up if !before.is_empty() => {
            draft.edit(if before.contains('\n') {
                Key::Up
            } else {
                Key::Home
            });
            true
        }
        Key::Down if !after.is_empty() => {
            draft.edit(if after.contains('\n') {
                Key::Down
            } else {
                Key::End
            });
            true
        }
        _ => false,
    }
}

pub(crate) fn leader(app: &mut App, key: &Key) -> Option<Next> {
    if *key == Key::Up && side_chat(app) {
        return field(&app.transcript.info, "parentID").map(|id| Next::Switch(id.to_owned()));
    }
    let tab = visible(app)?;
    match key {
        Key::Down => Some(close(app)),
        Key::Char('k') if tab == Tab::Subagents => {
            let entries = entries(app);
            let entry = selected(app, &entries)?;
            if !cancellable(entry.state) {
                return Some(Next::None);
            }
            let op = Op::Cancel {
                parent: parent(app)?,
                child: entry.id.to_owned(),
            };
            app.composer.selected = entries.first().map(|entry| entry.id.to_owned());
            Some(Next::Op(op))
        }
        Key::Char('k') if tab == Tab::Shell => {
            let shells = shell_order(&app.shells);
            let shell = shells
                .get(shell_index(app, &shells))
                .filter(|shell| shell.status() == "running");
            Some(match (shell, app.id.clone()) {
                (Some(shell), Some(view)) => Next::Draft(crate::drafting::kill(view, shell)),
                _ => Next::None,
            })
        }
        Key::Char('k') => Some(Next::None),
        _ => None,
    }
}

pub(crate) fn key(app: &mut App, key: &Key) -> Option<Next> {
    if app.composer.tab.is_some() && visible(app).is_none() {
        app.composer.tab = None;
        return None;
    }
    let tab = visible(app)?;
    if tab == Tab::Subagents && app.composer.steer.is_some() {
        return Some(steer_key(app, key));
    }
    if !matches!(key, Key::Char('x')) {
        app.composer.armed = None;
    }
    if tab == Tab::Projects {
        let editing = app.inline_projects.as_ref().is_some_and(|state| {
            state.confirm.is_some()
                || state.pane.as_ref().is_some_and(|pane| {
                    pane.mode != crate::project_members::Mode::Members
                        || pane.form.editing.is_some()
                })
        });
        if editing || !matches!(key, Key::Left | Key::Right | Key::Escape) {
            return Some(project_key(app, key));
        }
    }
    if tab != Tab::Review && matches!(key, Key::Up | Key::Down) && prompt_moves(&mut app.draft, key)
    {
        return Some(Next::None);
    }
    match key {
        Key::Escape => return Some(close(app)),
        Key::Left | Key::Right => {
            let tabs = tab_list(app);
            let index = tabs.iter().position(|item| *item == tab).unwrap_or(0);
            let step = if *key == Key::Left { tabs.len() - 1 } else { 1 };
            let next = tabs[(index + step) % tabs.len()];
            app.composer.tab = Some(next);
            app.composer.selected = None;
            return Some(if next == Tab::Shell {
                Next::Shells
            } else if next == Tab::SideChats {
                Next::SideChats
            } else {
                Next::None
            });
        }
        _ => {}
    }
    if matches!(tab, Tab::Subagents | Tab::Shell)
        && !app.draft.text().is_empty()
        && matches!(key, Key::Char('f' | 'r' | 's' | 'u' | 'x'))
    {
        return None;
    }
    match tab {
        Tab::Projects => Some(project_key(app, key)),
        Tab::Subagents => subagent_key(app, key),
        Tab::Review => review_key(app, key),
        Tab::Shell => shell_key(app, key),
        Tab::SideChats => side_key(app, key),
    }
}

fn project_key(app: &mut App, key: &Key) -> Next {
    let Some(state) = &mut app.inline_projects else {
        return Next::None;
    };
    if *key == Key::Char('s')
        && state.confirm.is_none()
        && state
            .pane
            .as_ref()
            .is_some_and(|pane| pane.mode == crate::project_members::Mode::Members)
    {
        app.composer.tab = None;
        return Next::ProjectSettings;
    }
    match state.key(key) {
        crate::projects::Outcome::Open(id) => {
            app.composer.tab = None;
            Next::Switch(id)
        }
        crate::projects::Outcome::Write(write) => Next::ProjectWrite(Box::new(write)),
        crate::projects::Outcome::DeleteSession(id) => Next::DeleteMember(id),
        _ => Next::None,
    }
}

fn steer_key(app: &mut App, key: &Key) -> Next {
    let Some((_, _, draft)) = app.composer.steer.as_mut() else {
        return Next::None;
    };
    match key {
        Key::Char(value) => draft.push(*value),
        Key::Paste(value) => draft.push_str(value),
        Key::Backspace => {
            draft.pop();
        }
        Key::Escape => app.composer.steer = None,
        Key::Enter if !draft.trim().is_empty() => {
            if let Some((parent, child, text)) = app.composer.steer.take() {
                return Next::Op(Op::Steer {
                    parent,
                    child,
                    text,
                });
            }
        }
        _ => {}
    }
    Next::None
}

pub(crate) fn archived_shells(app: &App) -> impl Iterator<Item = &Shell> {
    app.composer
        .removed_shells
        .iter()
        .rev()
        .filter(|(session, _)| Some(session) == app.id.as_ref())
        .map(|(_, shell)| shell)
}

pub(crate) fn shell_undo(app: &App) -> Option<&Shell> {
    archived_shells(app).next()
}

fn record_key(app: &mut App, parent: String, child: &str) -> Next {
    if app.composer.armed.as_deref() != Some(child) {
        app.composer.armed = Some(child.to_owned());
        return Next::None;
    }
    app.composer.armed = None;
    Next::Op(Op::Archive {
        parent,
        child: child.to_owned(),
        restore: false,
    })
}

fn subagent_key(app: &mut App, key: &Key) -> Option<Next> {
    let entries = entries(app);
    let index = selected_index(app, &entries);
    let entry = entries.get(index);
    let id = |at: usize| entries.get(at).map(|entry| entry.id.to_owned());
    let parent = parent(app)?;
    let page = app
        .composer
        .page
        .as_ref()
        .filter(|page| page.parent == parent);
    let next = match key {
        Key::Char('r')
            if app
                .composer
                .error
                .as_ref()
                .is_some_and(|(owner, _)| owner == &parent) =>
        {
            app.composer.error = None;
            app.composer.dirty = true;
            Next::None
        }
        Key::Char('f') => {
            app.composer.filter = (app.composer.filter + 1) % 3;
            Next::None
        }
        Key::Char('u') => app
            .composer
            .removed
            .iter()
            .rev()
            .find(|(owner, _)| owner == &parent)
            .cloned()
            .map_or(Next::None, |(parent, child)| {
                Next::Op(Op::Archive {
                    parent,
                    child,
                    restore: true,
                })
            }),
        Key::Char('s') => {
            if let Some(entry) = entry.filter(|entry| active(entry.state)) {
                let child = entry.id.to_owned();
                app.composer.steer = Some((parent.clone(), child, String::new()));
            }
            Next::None
        }
        Key::Char('r') => match entry.filter(|entry| !active(entry.state)) {
            Some(entry) => Next::Op(Op::Resume {
                parent: parent.clone(),
                child: entry.id.to_owned(),
            }),
            None => Next::None,
        },
        Key::Char('x') => match entry
            .filter(|entry| !active(entry.state))
            .map(|entry| entry.id.to_owned())
        {
            Some(child) => record_key(app, parent.clone(), &child),
            None => Next::None,
        },
        Key::Up if index == 0 => return Some(close(app)),
        Key::Up => {
            app.composer.selected = id(index - 1);
            Next::None
        }
        Key::Down if !entries.is_empty() => {
            app.composer.selected = id((index + 1) % entries.len());
            Next::None
        }
        Key::Enter => entry.map_or(Next::None, |entry| Next::Switch(entry.id.to_owned())),
        _ if app
            .keymap
            .commands(false, key)
            .contains(&"session_task_pin_toggle") =>
        {
            entry.map_or(Next::None, |entry| {
                Next::Op(Op::Pin {
                    parent: parent.clone(),
                    child: entry.id.to_owned(),
                    pinned: !entry.pinned,
                })
            })
        }
        Key::Char('C') => match entry.and_then(|entry| entry.recovery.map(|item| (entry, item))) {
            Some((entry, item)) if !app.composer.recovery.contains_key(item) => {
                let op = Op::Recover {
                    parent: parent.clone(),
                    child: entry.id.to_owned(),
                    item: item.to_owned(),
                };
                app.composer
                    .recovery
                    .insert(item.to_owned(), Recovery::Sending);
                Next::Op(op)
            }
            _ => Next::None,
        },
        Key::Ctrl('n') => page
            .and_then(|page| page.older.clone())
            .map_or(Next::None, |cursor| {
                Next::Op(Op::Tasks {
                    parent: parent.clone(),
                    cursor: Some(cursor),
                    top: false,
                    generation: app.composer.generation,
                })
            }),
        Key::Ctrl('p') => page
            .and_then(|page| page.newer.clone())
            .map_or(Next::None, |cursor| {
                Next::Op(Op::Tasks {
                    parent: parent.clone(),
                    cursor: Some(cursor),
                    top: false,
                    generation: app.composer.generation,
                })
            }),
        Key::Char('c') => match entry {
            Some(entry) => {
                let child = entry.id.to_owned();
                let ids = entries.iter().map(|entry| entry.id.to_owned()).collect();
                Next::Draft(crate::drafting::open_cost(app, parent, child, ids))
            }
            None => Next::None,
        },
        Key::Down => Next::None,
        _ => return None,
    };
    Some(next)
}

fn shell_key(app: &mut App, key: &Key) -> Option<Next> {
    let shells = shell_order(&app.shells);
    let index = shell_index(app, &shells);
    let session = app.id.clone();
    let next = match key {
        Key::Char('x') => {
            let stopped = shells
                .get(index)
                .filter(|shell| shell.status() != "running")
                .map(|shell| shell.id.clone());
            match (stopped, session) {
                (Some(shell), Some(session))
                    if app.composer.armed.as_deref() == Some(shell.as_str()) =>
                {
                    app.composer.armed = None;
                    Next::Op(Op::ShellRecord {
                        session,
                        shell,
                        restore: false,
                    })
                }
                (Some(shell), _) => {
                    app.composer.armed = Some(shell);
                    Next::None
                }
                _ => Next::None,
            }
        }
        Key::Char('u') => match (shell_undo(app), session) {
            (Some(shell), Some(session)) => Next::Op(Op::ShellRecord {
                session,
                shell: shell.id.clone(),
                restore: true,
            }),
            _ => Next::None,
        },
        Key::Char('r') if shells.is_empty() && app.shell_list_error.is_some() => Next::Shells,
        Key::Up if index == 0 => return Some(close(app)),
        Key::Up => {
            app.composer.shell = Some(shells[index - 1].id.clone());
            Next::None
        }
        Key::Down if !shells.is_empty() => {
            app.composer.shell = Some(shells[(index + 1) % shells.len()].id.clone());
            Next::None
        }
        Key::Enter => shells
            .get(index)
            .map_or(Next::None, |shell| Next::Output(shell.id.clone())),
        Key::Down => Next::None,
        _ => return None,
    };
    Some(next)
}

pub(crate) fn side_key(app: &mut App, key: &Key) -> Option<Next> {
    let parent = parent(app)?;
    let chats = side_entries(app);
    let index = side_index(app, &chats);
    let side = &mut app.composer.side;
    let next = match key {
        Key::Up if index == 0 => return Some(close(app)),
        Key::Up => {
            side.selected = Some(chats[index - 1].clone());
            Next::None
        }
        Key::Down if !chats.is_empty() => {
            side.selected = Some(chats[(index + 1) % chats.len()].clone());
            Next::None
        }
        Key::Enter => chats
            .get(index)
            .map_or(Next::None, |id| Next::Switch(id.clone())),
        Key::Ctrl('n') => match side.cursor.clone() {
            Some(cursor) if !side.loading => {
                side.loading = true;
                side.generation += 1;
                Next::Op(Op::SideChats {
                    parent,
                    cursor: Some(cursor),
                    generation: side.generation,
                })
            }
            _ => Next::None,
        },
        Key::Char('r') if side.error.is_some() => {
            side.parent = None;
            Next::None
        }
        Key::Char('n') => {
            crate::drafting::new_side_chat(app, parent).map_or(Next::None, Next::Draft)
        }
        Key::Down | Key::Char('r') => Next::None,
        _ => return None,
    };
    Some(next)
}

pub(crate) fn output(app: &App, id: &str) -> Option<Shell> {
    app.shells.iter().find(|shell| shell.id == id).cloned()
}

pub(crate) fn warm_family(state: &State, target: &str) -> Option<(Page, BTreeMap<String, f64>)> {
    let page = state.page.as_ref()?;
    let same_family = page.parent == target
        || page
            .tasks
            .iter()
            .any(|task| field(task, "sessionID") == Some(target));
    same_family.then(|| (page.clone(), state.cache.clone()))
}

pub(crate) fn seed_warm(state: &mut State, page: Page, cache: BTreeMap<String, f64>) {
    state.page = Some(page);
    state.cache.extend(cache);
    state.cache_dirty = true;
}

pub(crate) fn invalidate(app: &mut App) {
    let state = &mut app.composer;
    state.refresh_tasks();
    for reply in state.side.replies.values_mut() {
        if reply.sending {
            reply.sending = false;
            reply.error = Some("Send may not have completed".into());
        }
    }
    state.side.thread.loading = false;
    state.side.thread.read_at = None;
    state.side.thread.generation += 1;
    if state.side.loading {
        state.side.parent = None;
        state.side.loading = false;
        state.side.generation += 1;
    }
}

pub(crate) fn cache_due(app: &mut App) -> Option<Op> {
    if !app.fresh {
        return None;
    }
    let parent = parent(app)?;
    let state = &mut app.composer;
    if state.tab != Some(Tab::Subagents)
        || state.loading
        || state.cache_loading
        || !state.cache_dirty
    {
        return None;
    }
    let page = state.page.as_ref().filter(|page| page.parent == parent)?;
    let ids = page
        .tasks
        .iter()
        .filter_map(|task| field(task, "sessionID").map(str::to_owned))
        .collect::<Vec<_>>();
    state.cache_dirty = false;
    if ids.is_empty() {
        return None;
    }
    state.cache_loading = true;
    Some(Op::TaskCache {
        parent,
        ids,
        generation: state.generation,
    })
}

pub(crate) fn due(app: &mut App) -> Option<Op> {
    if !app.fresh {
        return None;
    }
    let parent = parent(app)?;
    let is_worker = worker(app);
    let state = &mut app.composer;
    let stale = state.page.as_ref().is_none_or(|page| page.parent != parent);
    let showing = state.tab == Some(Tab::Subagents) || is_worker;
    let failed = state
        .error
        .as_ref()
        .is_some_and(|(owner, _)| owner == &parent);
    if !state.loading && !failed && (state.dirty || state.locating.is_some() || (showing && stale))
    {
        state.loading = true;
        state.dirty = false;
        let cursor = state.locating.take();
        return Some(Op::Tasks {
            parent,
            top: cursor.is_none(),
            cursor,
            generation: state.generation,
        });
    }
    if state.tab == Some(Tab::SideChats) && state.side.parent.as_deref() != Some(&parent) {
        state.side.parent = Some(parent.clone());
        state.side.loading = true;
        state.side.error = None;
        state.side.generation += 1;
        return Some(Op::SideChats {
            parent,
            cursor: None,
            generation: state.side.generation,
        });
    }
    thread_due(app)
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) {
    match outcome {
        Outcome::Tasks(_, _, generation, _) if generation != app.composer.generation => {}
        Outcome::Tasks(parent, top, _, result) => {
            app.composer.loading = false;
            if app.composer.dirty || Some(&parent) != self::parent(app).as_ref() {
                return;
            }
            let (mut page, cache) = match result {
                Ok(value) => {
                    app.composer.error = None;
                    value
                }
                Err(error) => {
                    app.composer.error = Some((parent, error));
                    return;
                }
            };
            let tasks = page["data"]
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default();
            let newer = field(&page["cursor"], "previous").map(str::to_owned);
            app.composer.cache.extend(cache);
            app.composer.cache_dirty = true;
            let previous = app.composer.page.as_ref();
            let offset = if top {
                0
            } else {
                previous.map_or(0, |page| page.offset + page.tasks.len())
            };
            let requested = if top {
                None
            } else {
                previous.and_then(|page| page.older.as_ref()).cloned()
            };
            let locating = worker(app)
                && !tasks
                    .iter()
                    .any(|task| field(task, "sessionID") == app.id.as_deref());
            app.composer.page = Some(Page {
                parent: parent.clone(),
                tasks: tasks
                    .into_iter()
                    .take(PAGE_LIMIT)
                    .filter(|row| {
                        field(row, "sessionID").is_none_or(|id| !crate::switcher::deleted(app, id))
                    })
                    .collect(),
                summary: page["summary"].take(),
                older: field(&page["cursor"], "next").map(str::to_owned),
                top: top || newer.is_none(),
                newer,
                offset,
            });
            app.composer.locating = if locating {
                app.composer
                    .page
                    .as_ref()
                    .and_then(|page| page.older.clone())
                    .filter(|next| Some(next) != requested.as_ref())
            } else {
                None
            };
            app.reconcile_task_controls();
            app.reconcile_child_answers();
            app.refresh_child_answer();
            if app.id.as_deref() == Some(parent.as_str()) {
                app.subagents = active_agents(app);
            }
        }
        Outcome::TaskCache(_, generation, _) if generation != app.composer.generation => {}
        Outcome::TaskCache(parent, _, cache) => {
            app.composer.cache_loading = false;
            if Some(&parent) == self::parent(app).as_ref() {
                app.composer.cache = cache;
            }
        }
        Outcome::SideChats(generation, reset, result) => {
            let side = &mut app.composer.side;
            if generation != side.generation {
                return;
            }
            side.loading = false;
            match result {
                Ok((chats, cursor)) => {
                    side.error = None;
                    if reset {
                        side.chats.clear();
                    }
                    for chat in chats {
                        let id = field(&chat, "id");
                        side.chats.retain(|item| field(item, "id") != id);
                        side.chats.push(chat);
                    }
                    side.cursor = cursor;
                }
                Err(error) => {
                    side.error = Some(error.clone());
                    crate::actions::toast(
                        app,
                        crate::actions::Variant::Error,
                        Some("Failed to load side chats"),
                        error,
                        5000,
                    );
                }
            }
        }
        Outcome::SideThread(generation, result) => {
            let thread = &mut app.composer.side.thread;
            if generation != thread.generation {
                return;
            }
            thread.loading = false;
            thread.read_at = Some(Instant::now());
            match result {
                Ok(messages) => {
                    thread.error = None;
                    thread.loaded = true;
                    let chat = thread.chat.clone();
                    app.composer.side.sent.retain(|(owner, id, _)| {
                        Some(owner) != chat.as_ref()
                            || !messages
                                .iter()
                                .any(|message| field(message, "id") == Some(id.as_str()))
                    });
                    app.composer.side.thread.messages = messages;
                }
                Err(error) => thread.error = Some(error),
            }
        }
        Outcome::Mutated(op, result) => {
            if let Op::Reply { chat, id, .. } = &op {
                match &result {
                    Ok(()) => {
                        app.composer.side.replies.remove(chat);
                        app.composer.side.thread.read_at = None;
                    }
                    Err(error) => {
                        app.composer.side.sent.retain(|(_, sent, _)| sent != id);
                        if let Some(reply) = app.composer.side.replies.get_mut(chat) {
                            reply.sending = false;
                            reply.error = Some(error.clone());
                        }
                    }
                }
            }
            if let (Op::Recover { item, .. }, recovery) = (&op, &result) {
                app.composer.recovery.insert(
                    item.clone(),
                    match recovery {
                        Ok(()) => Recovery::Sent,
                        Err(error) => Recovery::Failed(error.clone()),
                    },
                );
            }
            if result.is_ok() {
                record_settled(app, &op);
            }
            match result {
                Ok(()) => app.composer.dirty = true,
                Err(error)
                    if matches!(
                        op,
                        Op::Pin { .. }
                            | Op::Steer { .. }
                            | Op::Resume { .. }
                            | Op::Archive { .. }
                            | Op::ShellRecord { .. }
                    ) =>
                {
                    crate::actions::toast(app, crate::actions::Variant::Error, None, error, 5000)
                }
                Err(_) => {}
            }
        }
    }
}

fn record_settled(app: &mut App, op: &Op) {
    match op {
        Op::Archive {
            parent,
            child,
            restore,
        } => {
            app.composer.removed.retain(|(_, removed)| removed != child);
            if !restore {
                app.composer.removed.push((parent.clone(), child.clone()));
            }
        }
        Op::ShellRecord {
            session,
            shell,
            restore,
        } => {
            if *restore {
                let at = app
                    .composer
                    .removed_shells
                    .iter()
                    .position(|(_, removed)| &removed.id == shell);
                if let Some(at) = at {
                    let (_, removed) = app.composer.removed_shells.remove(at);
                    app.shells.push(removed);
                }
            } else if let Some(at) = app.shells.iter().position(|item| &item.id == shell) {
                let removed = app.shells.remove(at);
                app.composer.removed_shells.push((session.clone(), removed));
            }
        }
        _ => {}
    }
}

pub(crate) fn tasks_request(parent: &str, cursor: Option<&str>) -> Value {
    let mut query = json!({"limit":PAGE_LIMIT});
    if let Some(cursor) = cursor {
        query["cursor"] = json!(cursor);
    }
    json!({"params":{"parentID":parent},"query":query})
}

pub(crate) async fn perform(client: &Client, op: Op) -> Outcome {
    match op {
        Op::Reply {
            ref chat,
            ref id,
            ref text,
        } => {
            let result = mutate(
                client,
                "session.prompt",
                chat,
                json!({"params":{"sessionID":chat},
                    "payload":{"id":id,"text":text,"delivery":"steer"}}),
            )
            .await;
            Outcome::Mutated(op, result)
        }
        Op::Tasks {
            ref parent,
            ref cursor,
            top,
            generation,
        } => {
            let result = wire::read(
                client,
                "session.subagent.list",
                Scope::Session(parent.clone()),
                tasks_request(parent, cursor.as_deref()),
            )
            .await
            .map_err(|error| error.to_string());
            let result = match result {
                Ok(mut value) => Ok((value["data"].take(), BTreeMap::new())),
                Err(error) => Err(error),
            };
            Outcome::Tasks(parent.clone(), top, generation, result)
        }
        Op::TaskCache {
            ref parent,
            ref ids,
            generation,
        } => Outcome::TaskCache(parent.clone(), generation, cache_ids(client, ids).await),
        Op::SideChats {
            ref parent,
            ref cursor,
            generation,
        } => {
            let mut query = json!({"parentID":parent,"limit":50,"order":"desc"});
            if let Some(cursor) = cursor {
                query["cursor"] = json!(cursor);
            }
            let result = wire::read(
                client,
                "session.list",
                Scope::Machine,
                json!({"query":query}),
            )
            .await
            .map_err(|error| error.to_string())
            .map(|mut value| {
                let page = &mut value["data"];
                (
                    page["data"]
                        .as_array_mut()
                        .map(std::mem::take)
                        .unwrap_or_default(),
                    field(&page["cursor"], "next").map(str::to_owned),
                )
            });
            Outcome::SideChats(generation, cursor.is_none(), result)
        }
        Op::SideThread {
            ref chat,
            generation,
        } => {
            let result = wire::read(
                client,
                "session.snapshot",
                Scope::Session(chat.clone()),
                json!({"params":{"sessionID":chat},"query":{"limit":20}}),
            )
            .await
            .map_err(|error| error.to_string())
            .map(|mut value| {
                value["data"]["messages"]
                    .as_array_mut()
                    .map(std::mem::take)
                    .unwrap_or_default()
            });
            Outcome::SideThread(generation, result)
        }
        Op::Steer {
            ref parent,
            ref child,
            ref text,
        } => {
            let result = match crate::session::new_id("msg") {
                Ok(message) => {
                    mutate(
                        client,
                        "session.subagent.message",
                        parent,
                        json!({"params":{"parentID":parent,"childID":child},
                            "payload":{"messageID":message,"text":text,"delivery":"steer"}}),
                    )
                    .await
                }
                Err(error) => Err(error.to_string()),
            };
            Outcome::Mutated(op, result)
        }
        Op::Resume {
            ref parent,
            ref child,
        } => {
            let result = mutate(
                client,
                "session.subagent.resume",
                parent,
                json!({"params":{"parentID":parent,"childID":child}}),
            )
            .await;
            Outcome::Mutated(op, result)
        }
        Op::Archive {
            ref child, restore, ..
        } => {
            let (operation, request) = if restore {
                ("session.unarchive", json!({"params":{"sessionID":child}}))
            } else {
                (
                    "session.archive",
                    json!({"params":{"sessionID":child},"payload":{"removed":true}}),
                )
            };
            let result = mutate(client, operation, child, request).await;
            Outcome::Mutated(op, result)
        }
        Op::ShellRecord {
            ref session,
            ref shell,
            restore,
        } => {
            let action = if restore { "restore" } else { "remove" };
            let result = mutate(
                client,
                "session.team.shell.control",
                session,
                json!({"payload":{"shellID":shell,"action":action}}),
            )
            .await;
            Outcome::Mutated(op, result)
        }
        Op::Pin {
            ref child, pinned, ..
        } => {
            let operation = if pinned {
                "session.pin"
            } else {
                "session.unpin"
            };
            let result = mutate(
                client,
                operation,
                child,
                json!({"params":{"sessionID":child}}),
            )
            .await;
            Outcome::Mutated(op, result)
        }
        Op::Cancel {
            ref parent,
            ref child,
        } => {
            let result = mutate(
                client,
                "session.subagent.cancel",
                parent,
                json!({"params":{"parentID":parent,"childID":child}}),
            )
            .await;
            Outcome::Mutated(op, result)
        }
        Op::Recover {
            ref child,
            ref item,
            ..
        } => {
            let result = mutate(
                client,
                "session.review.decide",
                child,
                json!({"params":{"sessionID":child,"itemID":item},"payload":{"decision":{"kind":"recovery","choice":"continue"}}}),
            )
            .await;
            Outcome::Mutated(op, result)
        }
    }
}

async fn cache_ids(client: &Client, ids: &[String]) -> BTreeMap<String, f64> {
    let reads = ids.iter().map(|id| {
        wire::read(
            client,
            "session.diagnostics",
            Scope::Session(id.clone()),
            json!({"params":{"sessionID":id}}),
        )
    });
    ids.iter()
        .zip(futures_util::future::join_all(reads).await)
        .filter_map(|(id, result)| {
            let ratio = crate::rail::step_cache_ratio(&result.ok()?["data"])?;
            Some((id.clone(), ratio))
        })
        .collect()
}

async fn mutate(
    client: &Client,
    operation: &'static str,
    session: &str,
    request: Value,
) -> Result<(), String> {
    timeout(
        Duration::from_secs(10),
        client.call(
            operation,
            Scope::Session(session.into()),
            wire::encode(request),
        ),
    )
    .await
    .map_err(|_| format!("Request {operation} may not have completed"))?
    .map_err(crate::actions::failure)
    .map(drop)
}

fn order(state: &str) -> u8 {
    match state {
        "waiting" => 0,
        "starting" | "running" => 1,
        "cancelling" | "supervising" => 2,
        "completed" => 3,
        "cancelled" => 4,
        "failed" => 5,
        _ => 6,
    }
}

fn active(state: &str) -> bool {
    crate::operations::active(state)
}

fn cancellable(state: &str) -> bool {
    active(state) && state != "cancelling"
}

fn entries(app: &App) -> Vec<Entry<'_>> {
    let parent = parent(app);
    let Some(page) = app
        .composer
        .page
        .as_ref()
        .filter(|page| Some(&page.parent) == parent.as_ref())
    else {
        return Vec::new();
    };
    let mut entries = page
        .tasks
        .iter()
        .filter_map(|task| {
            Some(Entry {
                task,
                id: field(task, "sessionID")?,
                state: field(task, "state").unwrap_or("lost"),
                pinned: task["pinnedAt"].is_number(),
                question: field(&task["question"], "text"),
                recovery: field(&task["stoppedRecovery"], "itemID"),
            })
        })
        .collect::<Vec<_>>();
    let number = |entry: &Entry, key: &str| entry.task[key].as_f64().unwrap_or(0.0);
    let created = |entry: &Entry| entry.task["time"]["created"].as_f64().unwrap_or(0.0);
    match app.composer.filter {
        1 => entries.retain(|entry| active(entry.state)),
        2 => entries.retain(|entry| !active(entry.state)),
        _ => {}
    }
    entries.sort_by(|a, b| {
        if a.pinned || b.pinned {
            return b
                .pinned
                .cmp(&a.pinned)
                .then(number(a, "pinnedAt").total_cmp(&number(b, "pinnedAt")))
                .then(a.id.cmp(b.id));
        }
        order(a.state)
            .cmp(&order(b.state))
            .then(created(b).total_cmp(&created(a)))
            .then(a.id.cmp(b.id))
    });
    entries
}

fn selected_index(app: &App, entries: &[Entry]) -> usize {
    let find = |id: Option<&str>| entries.iter().position(|entry| Some(entry.id) == id);
    find(app.composer.selected.as_deref())
        .or_else(|| find(app.id.as_deref()))
        .unwrap_or(0)
}

fn selected<'a>(app: &App, entries: &'a [Entry<'a>]) -> Option<&'a Entry<'a>> {
    entries.get(selected_index(app, entries))
}

fn shell_index(app: &App, shells: &[&Shell]) -> usize {
    app.composer
        .shell
        .as_ref()
        .and_then(|id| shells.iter().position(|shell| &shell.id == id))
        .unwrap_or(0)
}

fn side_index(app: &App, chats: &[String]) -> usize {
    let find = |id: Option<&String>| chats.iter().position(|chat| Some(chat) == id);
    find(app.composer.side.selected.as_ref())
        .or_else(|| find(app.id.as_ref()))
        .unwrap_or(0)
}

fn side_entries(app: &App) -> Vec<String> {
    let parent = parent(app);
    let mut chats = app
        .composer
        .side
        .chats
        .iter()
        .filter(|chat| {
            field(chat, "parentID") == parent.as_deref() && field(chat, "agent") == Some("btw")
        })
        .collect::<Vec<_>>();
    chats.sort_by(|a, b| {
        let created = |chat: &Value| chat["time"]["created"].as_f64().unwrap_or(0.0);
        created(a)
            .total_cmp(&created(b))
            .then(field(a, "id").cmp(&field(b, "id")))
    });
    chats
        .into_iter()
        .filter_map(|chat| field(chat, "id").map(str::to_owned))
        .collect()
}

fn shell_order(shells: &[Shell]) -> Vec<&Shell> {
    let started = |shell: &Shell| shell.info["time"]["started"].as_f64().unwrap_or(0.0);
    let settled = |shell: &Shell| {
        shell.info["time"]["completed"]
            .as_f64()
            .unwrap_or_else(|| started(shell))
    };
    let mut running = shells
        .iter()
        .filter(|shell| shell.status() == "running")
        .collect::<Vec<_>>();
    let mut archived = shells
        .iter()
        .filter(|shell| shell.status() != "running")
        .collect::<Vec<_>>();
    running.sort_by(|a, b| started(b).total_cmp(&started(a)).then(a.id.cmp(&b.id)));
    archived.sort_by(|a, b| settled(b).total_cmp(&settled(a)).then(a.id.cmp(&b.id)));
    running.extend(archived);
    running
}

type Spans = Vec<(ContentStyle, String)>;

fn text(value: impl Into<String>, fg: Color) -> (ContentStyle, String) {
    (style(fg, PANEL, false), value.into())
}

fn bold(value: impl Into<String>, fg: Color) -> (ContentStyle, String) {
    (style(fg, PANEL, true), value.into())
}

fn gap(width: usize) -> (ContentStyle, String) {
    text(" ".repeat(width), TEXT)
}

const SUMMARY_MIN_WIDTH: usize = 16;
const OWNER_WIDTH: usize = 20;

#[derive(Default)]
pub(crate) struct Row {
    pub mark: Option<(Color, Color)>,
    pub spans: Spans,
    pub hit: Option<terminal::Hit>,
}

impl From<Spans> for Row {
    fn from(spans: Spans) -> Self {
        Self {
            spans,
            ..Self::default()
        }
    }
}

impl Row {
    fn line(self, width: usize) -> Line {
        let mut spans = match self.mark {
            Some((fg, bg)) => vec![
                (style(fg, bg, false), "▌".into()),
                (style(fg, bg, true), "▸ ".into()),
            ],
            None => vec![gap(INSET)],
        };
        spans.extend(self.spans);
        if let Some((_, bg)) = self.mark {
            let mut remaining = width.saturating_sub(RIGHT);
            for (ink, text) in &mut spans {
                ink.background_color = Some(bg);
                remaining = remaining.saturating_sub(terminal::cell_width(text));
            }
            spans.push((style(TEXT, bg, false), " ".repeat(remaining)));
        }
        let line = crate::chrome::line(spans, width, PANEL);
        match self.hit {
            Some(hit) => line.action(hit),
            None => line,
        }
    }
}

struct Dock {
    body: Vec<Row>,
    focus: usize,
    note: Row,
    hints: Row,
    caret: Option<(u16, u16)>,
}

pub(crate) fn column(value: &str, cells: usize) -> String {
    let value = terminal::trim_cells(value, cells);
    let used = terminal::cell_width(&value);
    value + &" ".repeat(cells.saturating_sub(used))
}

pub(crate) fn panel(
    app: &App,
    width: usize,
    room: usize,
    now: u64,
) -> (Vec<Line>, Option<(u16, u16)>) {
    let Some(tab) = visible(app).filter(|_| room > 0 && width > 0) else {
        return (Vec::new(), None);
    };
    let layout = crate::dock::layout(room);
    let inner = width.saturating_sub(INSET + RIGHT);
    let tasks = if tab == Tab::Subagents {
        entries(app)
    } else {
        Vec::new()
    };
    let preview = selected(app, &tasks).filter(|_| layout.body.len() >= 4 && inner >= 16);
    const MIN_ROSTER: usize = 69;
    const MIN_PREVIEW: usize = 32;
    let split = preview.is_some()
        && width >= INSET + MIN_ROSTER + 1 + MIN_PREVIEW
        && layout.body.len() >= 5;
    let list_width = if split {
        (inner * 2 / 3).max(MIN_ROSTER)
    } else {
        inner
    };
    let stacked = if preview.is_some() && !split {
        (layout.body.len() / 3).clamp(2, 4)
    } else {
        0
    };
    let viewport = layout.body.len() - stacked;
    let dock = match tab {
        Tab::Projects => projects(app, inner, viewport, now),
        Tab::Subagents => Some(subagents(app, &tasks, list_width, now)),
        Tab::Review => Some(reviews(app, inner)),
        Tab::Shell => Some(shells(app, inner, now)),
        Tab::SideChats => None,
    };
    let Some(dock) = dock else {
        return (Vec::new(), None);
    };
    let offset = dock
        .focus
        .saturating_sub(viewport / 2)
        .min(dock.body.len().saturating_sub(viewport));
    let caret = dock.caret.and_then(|(column, row)| {
        let row = usize::from(row)
            .checked_sub(offset)
            .filter(|row| *row < viewport)?;
        Some((column + INSET as u16, (layout.body.start + row) as u16))
    });
    let mut lines = vec![Row::default().line(width); layout.height];
    if layout.body.start > 0 {
        lines[layout.tabs] = Row::from(tabs(app, tab)).line(width);
    }
    if layout.note >= layout.body.end {
        lines[layout.note] = dock.note.line(width);
    }
    if layout.hints >= layout.body.end {
        lines[layout.hints] = dock.hints.line(width);
    }
    for (line, row) in lines[layout.body.clone()]
        .iter_mut()
        .take(viewport)
        .zip(dock.body.into_iter().skip(offset))
    {
        *line = row.line(list_width + INSET + RIGHT);
    }
    if let Some(entry) = preview {
        let left = if split { INSET + list_width + 1 } else { 0 };
        let start = if split {
            layout.body.start
        } else {
            layout.body.end - stacked
        };
        let area = &mut lines[start..layout.body.end];
        let pane = child_preview(app, entry, width - left, area.len(), now);
        for (line, preview) in area.iter_mut().zip(pane) {
            *line = if split {
                let roster = std::mem::replace(line, Line::new("", terminal::Ink::Normal));
                crate::rail::join(roster, preview, left)
            } else {
                preview
            };
        }
    }
    (lines, caret)
}

fn child_preview(app: &App, entry: &Entry, width: usize, height: usize, now: u64) -> Vec<Line> {
    let mut canvas = crate::projects::Canvas::filled((width, height), crate::chrome::BAND);
    let right = width - RIGHT;
    let left = if height >= 5 { 2 } else { INSET };
    let cells = right - left;
    let safe = |text: &str| terminal::trim_cells(&terminal::safe(text), cells);
    let agent = field(entry.task, "agent").unwrap_or("subagent");
    let title = field(entry.task, "description").unwrap_or(entry.id);
    canvas.band(0, 0, width, crate::chrome::CHROME);
    canvas.text(
        left,
        0,
        right,
        &safe(&format!(
            "OUTPUT PREVIEW   ·   {}",
            if height == 2 { title } else { agent }
        )),
        INFO,
        true,
    );
    if height >= 3 {
        canvas.text(left, 1, right, &safe(title), TEXT, true);
    }
    if height >= 4 {
        let status = terminal::safe(entry.status());
        let meta = metadata(
            app,
            entry,
            cells.saturating_sub(terminal::cell_width(&status) + 3),
            now,
        );
        canvas.text(
            left,
            2,
            right,
            &safe(&format!("{status}   {meta}")),
            SUBDUED,
            false,
        );
    }
    let result = app
        .transcript
        .messages
        .iter()
        .rev()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .find(|part| {
            part["type"] == "tool"
                && crate::message::display(field(part, "name").unwrap_or_default()) == "subagent"
                && part["state"]["status"] == "completed"
                && field(&part["state"]["structured"], "sessionID") == Some(entry.id)
        })
        .and_then(crate::message::output_of);
    let (body, ink) = if let Some(question) = entry.question {
        (question, WARNING)
    } else if let Some(result) = result.as_deref().filter(|v| !v.trim().is_empty()) {
        (result, TEXT)
    } else {
        ("No output reported", SUBDUED)
    };
    let start = (height - 1).min(4);
    for (row, text) in body
        .lines()
        .take(height)
        .flat_map(|line| terminal::wrap(&terminal::safe(line), cells))
        .take(height - start)
        .enumerate()
    {
        canvas.text(left, row + start, right, &text, ink, false);
    }
    canvas.frame(None).lines
}

fn projects(app: &App, width: usize, rows: usize, now: u64) -> Option<Dock> {
    let state = project_state(app)?;
    let (project, pane) = state.project_ref().zip(state.pane.as_ref())?;
    let view = crate::project_members::View {
        project,
        choices: &state.choices,
        current: app.id.as_deref(),
        busy: state.busy.is_some(),
    };
    let clock = state.at(now);
    if pane.mode != crate::project_members::Mode::Members {
        let frame = pane.render_form(&view, width, rows, clock);
        return Some(Dock {
            body: frame
                .lines
                .into_iter()
                .map(|line| Row::from(line.spans))
                .collect(),
            focus: 0,
            note: Row::default(),
            hints: Row::default(),
            caret: frame.cursor,
        });
    }
    let (body, focus) = pane.roster(&view, width, clock);
    let [note, hints] = project_footer(pane, &view, width);
    Some(Dock {
        body,
        focus,
        note,
        hints,
        caret: None,
    })
}

fn project_footer(
    pane: &crate::project_members::Pane,
    view: &crate::project_members::View,
    width: usize,
) -> [Row; 2] {
    if view.busy {
        return [Row::default(), vec![text("Saving…", SUBDUED)].into()];
    }
    if let Some(error) = &pane.failure {
        return [
            Row::default(),
            vec![text(terminal::safe(error), SUBDUED)].into(),
        ];
    }
    let mut hints = vec![("Enter", "open"), ("↑↓", "move")];
    hints.extend(pane.inline_actions(view));
    hints.push(("Esc", "close"));
    for optional in ["↑↓", "Enter", "Esc"] {
        if hints_width(&hints) <= width {
            break;
        }
        hints.retain(|(key, _)| *key != optional);
    }
    let split = (1..=hints.len())
        .rev()
        .find(|at| hints_width(&hints[..*at]) <= width)
        .unwrap_or(1);
    let row = |hints: &[(&str, &'static str)]| {
        if hints.is_empty() {
            return Row::default();
        }
        Row {
            spans: hint_row(spaced(hints.to_vec())),
            hit: Some(terminal::Hit::Toggle {
                target: "project-member-actions".into(),
                message: String::new(),
                part: String::new(),
            }),
            ..Row::default()
        }
    };
    if split == hints.len() {
        return [Row::default(), row(&hints)];
    }
    [row(&hints[..split]), row(&hints[split..])]
}

fn hints_width(hints: &[(&str, &str)]) -> usize {
    hints
        .iter()
        .map(|(key, action)| terminal::cell_width(key) + 1 + terminal::cell_width(action))
        .sum::<usize>()
        + 3 * hints.len().saturating_sub(1)
}

fn spaced<'a>(hints: Vec<(&'a str, &'static str)>) -> Hints<'a> {
    let last = hints.len().saturating_sub(1);
    hints
        .into_iter()
        .enumerate()
        .map(|(index, (key, action))| (key, action, if index == last { 0 } else { 3 }))
        .collect()
}

fn hint_row(hints: Hints) -> Spans {
    hints
        .into_iter()
        .flat_map(|(key, action, after)| {
            [bold(key, TEXT), gap(1), text(action, SUBDUED), gap(after)]
        })
        .collect()
}

fn reviews(app: &App, width: usize) -> Dock {
    let rows: Vec<_> = app.decisions.iter().filter(|row| row.is_review()).collect();
    let selected = review_index(app, &rows);
    let mut body = Vec::new();
    let mut note = Row::default();
    if !app.fresh {
        let notice = if app.notice.is_empty() || !app.danger {
            "Refreshing reviews..."
        } else {
            &app.notice
        };
        let row = Row::from(vec![text(terminal::safe(notice), WARNING)]);
        if rows.is_empty() {
            body.push(row);
        } else {
            note = row;
        }
    } else if rows.is_empty() {
        body.push(Row::from(vec![text("No deferred reviews", SUBDUED)]));
    }
    let lead = body.len();
    let previews = rows
        .iter()
        .map(|request| {
            let (owner, summary) = request.review_preview();
            (
                terminal::safe(&request.title),
                terminal::safe(owner),
                terminal::safe(summary)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
        .collect::<Vec<_>>();
    let title_cells = previews
        .iter()
        .map(|preview| terminal::cell_width(&preview.0))
        .max()
        .unwrap_or(0)
        .min(width / 3);
    let owner_cells = previews
        .iter()
        .map(|preview| terminal::cell_width(&preview.1))
        .max()
        .unwrap_or(0)
        .min(OWNER_WIDTH);
    let show_owner = width >= title_cells + owner_cells + 4 + SUMMARY_MIN_WIDTH;
    let summary_cells =
        width.saturating_sub(title_cells + 2 + if show_owner { owner_cells + 2 } else { 0 });
    for (index, (request, (title, owner, summary))) in rows.iter().zip(previews).enumerate() {
        let active = index == selected;
        let mut spans = vec![
            bold(
                column(&title, title_cells),
                if active { SUCCESS } else { TEXT },
            ),
            gap(2),
        ];
        if show_owner {
            spans.extend([text(column(&owner, owner_cells), SUBDUED), gap(2)]);
        }
        spans.push(text(terminal::trim_cells(&summary, summary_cells), TEXT));
        body.push(Row {
            mark: active.then_some((ACTIVE, SELECTED)),
            spans,
            hit: request
                .review_key()
                .filter(|_| app.fresh)
                .map(|(item, owner)| terminal::Hit::Toggle {
                    target: "review-item".into(),
                    message: item.into(),
                    part: owner.into(),
                }),
        });
    }
    let mut hints = if rows.is_empty() {
        vec![("r", "refresh"), ("Esc", "close")]
    } else {
        vec![
            ("Enter", "inspect"),
            ("↑↓", "move"),
            ("del", "delete"),
            ("r", "refresh"),
            ("Esc", "close"),
        ]
    };
    for key in ["↑↓", "r", "del", "Enter"] {
        if hints_width(&hints).saturating_sub(hints.len().saturating_sub(1)) <= width {
            break;
        }
        hints.retain(|(hint, _)| *hint != key);
    }
    let compact = hints_width(&hints) > width;
    let mut hints = spaced(hints);
    if compact {
        for (_, _, after) in &mut hints {
            *after = (*after).min(2);
        }
    }
    Dock {
        body,
        focus: lead + selected,
        note,
        hints: hint_row(hints).into(),
        caret: None,
    }
}

pub(crate) fn active_agents(app: &App) -> usize {
    app.composer
        .page
        .as_ref()
        .filter(|page| Some(&page.parent) == app.id.as_ref())
        .map_or(app.subagents, Page::active_count)
}

impl Page {
    pub(crate) fn has_page(&self, older: bool) -> bool {
        if older {
            self.older.is_some()
        } else {
            self.newer.is_some()
        }
    }
    pub(crate) fn active_count(&self) -> usize {
        let shown = self
            .tasks
            .iter()
            .filter(|task| field(task, "state").is_some_and(active))
            .count();
        if self.top
            && self.older.is_none()
            && self.newer.is_none()
            && self.summary["total"]
                .as_u64()
                .is_none_or(|n| n == self.tasks.len() as u64)
        {
            return shown;
        }
        self.summary["active"]
            .as_u64()
            .map_or(shown, |count| count as usize)
    }
}

pub(crate) fn running(app: &App) -> usize {
    app.shells
        .iter()
        .filter(|shell| shell.status() == "running")
        .count()
}

pub(crate) fn shell_count_reported(app: &App) -> bool {
    app.shell_coverage != Coverage::Unread || running(app) > 0 || app.shell_list_error.is_some()
}

pub(crate) fn running_label(app: &App) -> String {
    match (app.shell_coverage, running(app)) {
        (Coverage::Partial | Coverage::Unread, 0) => "not reported".into(),
        (Coverage::Partial, count) => format!("{count}+"),
        (Coverage::History | Coverage::Complete | Coverage::Unread, count) => count.to_string(),
    }
}

pub(crate) fn active_label(app: &App, subagents: usize) -> String {
    match (app.shell_coverage, subagents + running(app)) {
        (Coverage::Partial | Coverage::Unread, 0) => "not reported".into(),
        (Coverage::Partial, count) => format!("{count}+"),
        (Coverage::History | Coverage::Complete | Coverage::Unread, count) => count.to_string(),
    }
}

fn tabs(app: &App, tab: Tab) -> Spans {
    let mut spans = Vec::new();
    for (index, item) in tab_list(app).iter().enumerate() {
        if index > 0 {
            spans.push(gap(4));
        }
        let label = match item {
            Tab::Projects => "Projects",
            Tab::Subagents => "Subagents",
            Tab::Review => "Review",
            Tab::Shell => "Shell",
            Tab::SideChats => "Side chats",
        };
        spans.push(if *item == tab {
            bold(label, ACTIVE)
        } else {
            text(label, SUBDUED)
        });
        match item {
            Tab::Subagents => {
                spans.push(gap(2));
                spans.push(text(app.subagents.to_string(), WARNING));
            }
            Tab::Review => {
                spans.push(gap(2));
                spans.push(text(review_count(app).to_string(), WARNING));
            }
            Tab::Shell => {
                if shell_count_reported(app) {
                    spans.push(gap(1));
                    spans.push(text(running_label(app), INFO));
                }
            }
            Tab::Projects | Tab::SideChats => {}
        }
    }
    spans
}

type Hints<'a> = Vec<(&'a str, &'static str, usize)>;

fn subagents(app: &App, entries: &[Entry], width: usize, now: u64) -> Dock {
    let answer = app.keymap.display(ANSWER);
    let pin = app.keymap.display("session_task_pin_toggle");
    let parent = parent(app);
    let page = app
        .composer
        .page
        .as_ref()
        .filter(|page| Some(&page.parent) == parent.as_ref());
    let (older, newer) = page.map_or((false, false), |page| {
        (page.older.is_some(), page.newer.is_some())
    });
    let index = selected_index(app, entries);
    let mut rows = Vec::new();
    let mut focus = 0;
    let mut task_rows = Vec::new();
    if let Some((_, error)) = app
        .composer
        .error
        .as_ref()
        .filter(|(owner, _)| Some(owner) == parent.as_ref())
    {
        rows.push(vec![text(
            format!(
                "r Retry · Unable to load subagents: {}",
                terminal::safe(error)
            ),
            ERROR,
        )]);
    } else if app.composer.loading && page.is_none() {
        rows.push(vec![text("Loading subagents…", SUBDUED)]);
    } else if entries.is_empty() {
        rows.push(vec![text(
            if older || newer {
                "No subagents on this page"
            } else {
                "No subagents"
            },
            SUBDUED,
        )]);
    }
    let sections = [
        (
            "PINNED",
            entries.iter().filter(|e| e.pinned).collect::<Vec<_>>(),
        ),
        (
            "ACTIVE",
            entries
                .iter()
                .filter(|e| !e.pinned && active(e.state))
                .collect(),
        ),
        (
            "INACTIVE",
            entries
                .iter()
                .filter(|e| !e.pinned && !active(e.state))
                .collect(),
        ),
    ];
    for (label, items) in sections.iter().filter(|(_, items)| !items.is_empty()) {
        rows.push(vec![bold(*label, SUBDUED)]);
        for entry in items {
            let chosen = entries.get(index).is_some_and(|item| item.id == entry.id);
            if chosen {
                focus = rows.len();
            }
            task_rows.push((rows.len(), entry.id.to_owned()));
            rows.push(subagent_row(app, entry, chosen, width, now));
            if let Some(item) = entry.recovery {
                let state = app.composer.recovery.get(item);
                let note = match state {
                    Some(Recovery::Sending) => "Continuing…".to_owned(),
                    Some(Recovery::Sent) => "Continue requested".to_owned(),
                    Some(Recovery::Failed(error)) => {
                        format!("Continue unresolved · {}", terminal::safe(error))
                    }
                    None => "Stopped after restart · ⇧c continue".to_owned(),
                };
                let color = if matches!(state, Some(Recovery::Failed(_))) {
                    ERROR
                } else {
                    SUBDUED
                };
                rows.push(vec![
                    gap(STATUS_WIDTH),
                    text(
                        terminal::trim_cells(&note, width.saturating_sub(STATUS_WIDTH)),
                        color,
                    ),
                ]);
            }
            if let Some(question) = entry.question {
                rows.push(vec![
                    gap(STATUS_WIDTH),
                    text(
                        clip(
                            &format!("? {}", terminal::safe(question)),
                            width.saturating_sub(STATUS_WIDTH),
                        ),
                        WARNING,
                    ),
                ]);
            }
        }
    }
    if older || newer {
        rows.push(Vec::new());
        let mut pager = Vec::new();
        if newer {
            pager.push(text("newer", TEXT));
        }
        if older {
            if newer {
                pager.push(gap(3));
            }
            let more = page.filter(|page| page.top).map_or_else(
                || "older".to_owned(),
                |page| {
                    let total = page.summary["total"].as_u64().unwrap_or(0) as usize;
                    format!("+{} more", total.saturating_sub(page.tasks.len()))
                },
            );
            pager.push(text(more, TEXT));
        }
        rows.push(pager);
    }
    let cancel = app.keymap.led("⌃x k");
    let mut hints = Vec::new();
    if let Some(entry) = entries.get(index) {
        hints.push(("Enter", "attach", 3));
        hints.push(("↑↓", "move", 3));
        if cancellable(entry.state) && !cancel.is_empty() {
            hints.push((cancel.as_str(), "cancel", 4));
        }
        if !pin.is_empty() {
            hints.push((pin.as_str(), if entry.pinned { "unpin" } else { "pin" }, 3));
        }
        if !answer.is_empty() && matches!(picker_answer(app), Some(Next::Answer(_))) {
            hints.insert(1, (answer.as_str(), "answer", 3));
        }
        if entry.recovery.is_some() {
            hints.push(("⇧c", "continue", 3));
        }
    }
    if older {
        hints.push(("⌃n", "older", 3));
    }
    if newer {
        hints.push(("⌃p", "newer", 3));
    }
    hints.push(("Esc", "close", 0));
    let mut actions: Vec<(&str, &str)> = Vec::new();
    if let Some(entry) = entries.get(index) {
        if active(entry.state) {
            actions.push(("s", "steer"));
        } else {
            actions.push(("r", "restart"));
            actions.push((
                "x",
                if app.composer.armed.as_deref() == Some(entry.id) {
                    "again removes · history kept"
                } else {
                    "remove"
                },
            ));
        }
    }
    if app
        .composer
        .removed
        .iter()
        .any(|(owner, _)| Some(owner) == parent.as_ref())
    {
        actions.push(("u", "undo remove"));
    }
    if !entries.is_empty() || app.composer.filter != 0 {
        actions.push((
            "f",
            ["all states", "running only", "stopped only"][usize::from(app.composer.filter % 3)],
        ));
    }
    let note = match &app.composer.steer {
        Some((_, _, draft)) => Row::from(vec![
            text("Steer: ", INFO),
            text(terminal::safe(draft), TEXT),
            text("▏  Enter send · Esc cancel", SUBDUED),
        ]),
        None if actions.is_empty() => Row::from(vec![text(
            "c inclusive task cost details · totals include descendants",
            SUBDUED,
        )]),
        None => {
            actions.push(("c", "task cost"));
            Row::from(hint_row(spaced(actions)))
        }
    };
    let mut tasks = task_rows.into_iter().collect::<BTreeMap<_, _>>();
    let body = rows
        .into_iter()
        .enumerate()
        .map(|(at, spans)| Row {
            mark: (at == focus && tasks.contains_key(&at)).then_some((ACTIVE, SELECTED)),
            hit: tasks.remove(&at).map(|id| terminal::Hit::SubagentTask {
                id,
                right: INSET + width,
            }),
            spans,
        })
        .collect();
    Dock {
        body,
        focus,
        note,
        hints: hint_row(hints).into(),
        caret: None,
    }
}

fn clip(value: &str, width: usize) -> String {
    let mut used = 0;
    value
        .chars()
        .take_while(|ch| {
            used += terminal::cell_width(ch.encode_utf8(&mut [0; 4]));
            used <= width
        })
        .collect()
}

fn subagent_row(app: &App, entry: &Entry, chosen: bool, width: usize, now: u64) -> Spans {
    let status = terminal::safe(entry.status());
    let status_color = if entry.question.is_some() || entry.recovery.is_some() {
        WARNING
    } else if entry.state == "running" {
        SUCCESS
    } else if entry.state == "cancelled" {
        ERROR
    } else {
        SUBDUED
    };
    let current = app.id.as_deref() == Some(entry.id);
    let agent = terminal::trim_cells(
        &terminal::safe(field(entry.task, "agent").unwrap_or_default()),
        AGENT_WIDTH,
    );
    let available = width.saturating_sub(STATUS_WIDTH + terminal::cell_width(&agent));
    let title = terminal::safe(&format!(
        "· {}",
        field(entry.task, "description").unwrap_or(entry.id)
    ));
    let reserve = if app.composer.cache.contains_key(entry.id) {
        TITLE_MIN_WIDTH
    } else {
        terminal::cell_width(&title).clamp(TITLE_MIN_WIDTH, 16)
    };
    let metadata = metadata(app, entry, available.saturating_sub(reserve + 4), now);
    let room = available.saturating_sub(terminal::cell_width(&metadata));
    let title = terminal::trim_cells(&title, room.saturating_sub(4));
    let agent_color = if chosen || current { INFO } else { TEXT };
    let mut spans = vec![
        text(clip(&status, STATUS_WIDTH), status_color),
        gap(STATUS_WIDTH.saturating_sub(terminal::cell_width(&status))),
        (style(agent_color, PANEL, chosen), agent),
        gap(2),
    ];
    let used = terminal::cell_width(&title);
    spans.push(text(title, SUBDUED));
    spans.push(gap(room.saturating_sub(2 + used)));
    spans.push(text(metadata, SUBDUED));
    spans
}

fn metadata(app: &App, entry: &Entry, budget: usize, now: u64) -> String {
    let model = &entry.task["model"];
    let model = field(model, "providerID")
        .zip(field(model, "id"))
        .map(|(provider, id)| {
            if provider == "grok" {
                let name = crate::chrome::model_label(model, &app.models, &app.providers)
                    .unwrap_or_default();
                return terminal::safe(&match field(model, "variant") {
                    Some(variant) => format!("{name} · {variant}"),
                    None => name,
                });
            }
            let variant = field(model, "variant").map_or_else(String::new, |v| format!("#{v}"));
            terminal::safe(&format!("{provider}/{id}{variant}"))
        });
    let cache = app.composer.cache.get(entry.id).map_or_else(
        || "—".to_owned(),
        |ratio| format!("{}% step hit", (ratio * 100.0).round() as i64),
    );
    let elapsed = crate::team::task_elapsed(entry.task, now).map(duration);
    let status =
        (entry.state == "running" && entry.recovery.is_none()).then(|| "attached".to_owned());
    let fields = [model, status, Some(cache), elapsed]
        .into_iter()
        .flatten()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    for count in (2..=fields.len()).rev() {
        let value = fields[..count].join(" · ");
        if terminal::cell_width(&value) <= budget {
            return value;
        }
    }
    fields
        .first()
        .map_or_else(String::new, |first| terminal::trim_cells(first, budget))
}

pub(crate) fn duration(millis: u64) -> String {
    match millis {
        0..1_000 => format!("{millis}ms"),
        1_000..60_000 => format!("{}s", millis / 1_000),
        60_000..3_600_000 => format!("{}m{:02}s", millis / 60_000, millis % 60_000 / 1_000),
        3_600_000..86_400_000 => {
            format!("{}h {}m", millis / 3_600_000, millis % 3_600_000 / 60_000)
        }
        _ => format!(
            "{}d {}h",
            millis / 86_400_000,
            millis % 86_400_000 / 3_600_000
        ),
    }
}

fn shells(app: &App, width: usize, now: u64) -> Dock {
    let shells = shell_order(&app.shells);
    if shells.is_empty() {
        let note = Row::from(hint_row(spaced(if shell_undo(app).is_some() {
            vec![("u", "undo remove")]
        } else {
            Vec::new()
        })));
        let (message, hints) = match &app.shell_list_error {
            Some(error) => (
                text(terminal::safe(error), ERROR),
                vec![("r", "retry"), ("Esc", "close")],
            ),
            None => (
                text(
                    match app.shell_coverage {
                        Coverage::Complete => "No shell commands",
                        Coverage::Partial | Coverage::History | Coverage::Unread => {
                            "Shell commands not reported"
                        }
                    },
                    SUBDUED,
                ),
                vec![("Esc", "close")],
            ),
        };
        return Dock {
            body: vec![Row::from(vec![message])],
            focus: 0,
            note,
            hints: hint_row(spaced(hints)).into(),
            caret: None,
        };
    }
    let chosen = shell_index(app, &shells);
    let mut rows = Vec::new();
    let mut focus = 0;
    let mut heading = None;
    for (index, shell) in shells.iter().enumerate() {
        let label = if shell.status() == "running" {
            "Running"
        } else {
            "Archived"
        };
        if heading != Some(label) {
            if heading.is_some() {
                rows.push(Vec::new());
            }
            rows.push(vec![bold(label, INFO)]);
            heading = Some(label);
        }
        if index == chosen {
            focus = rows.len();
        }
        rows.push(shell_row(shell, index == chosen, width, now));
    }
    let kill = app.keymap.led("⌃x k");
    let mut hints = vec![("Enter", "view output", 3), ("↑↓", "move", 4)];
    if shells[chosen].status() == "running" && !kill.is_empty() {
        hints.push((kill.as_str(), "kill", 3));
    }
    hints.push(("Esc", "close", 0));
    let mut actions: Vec<(&str, &str)> = Vec::new();
    if shells[chosen].status() != "running" {
        actions.push((
            "x",
            if app.composer.armed.as_deref() == Some(shells[chosen].id.as_str()) {
                "again removes · output kept"
            } else {
                "remove"
            },
        ));
    }
    if shell_undo(app).is_some() {
        actions.push(("u", "undo remove"));
    }
    let note = Row::from(hint_row(spaced(actions)));
    Dock {
        body: rows
            .into_iter()
            .enumerate()
            .map(|(index, spans)| Row {
                mark: (index == focus).then_some((ACTIVE, SELECTED)),
                spans,
                hit: None,
            })
            .collect(),
        focus,
        note,
        hints: hint_row(hints).into(),
        caret: None,
    }
}

fn shell_row(shell: &Shell, chosen: bool, width: usize, now: u64) -> Spans {
    let owner_width = (width / 4).clamp(12, 32);
    let elapsed = shell::elapsed(&shell.info, now);
    let status = shell.state();
    let status_color = shell.tone();
    let command = shell
        .command()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let command_room = width
        .saturating_sub(STATUS_WIDTH + owner_width + elapsed.len() + 2)
        .min(72);
    let command = terminal::trim_cells(&terminal::safe(&command), command_room);
    let owner = terminal::trim_cells(
        &terminal::safe(&shell.label.split_whitespace().collect::<Vec<_>>().join(" ")),
        owner_width.saturating_sub(2),
    );
    let command_box = width.saturating_sub(STATUS_WIDTH + owner_width + elapsed.len());
    vec![
        text(terminal::trim_cells(&status, STATUS_WIDTH), status_color),
        gap(STATUS_WIDTH.saturating_sub(terminal::cell_width(&status).min(STATUS_WIDTH))),
        (style(TEXT, PANEL, chosen), command.clone()),
        gap(command_box.saturating_sub(terminal::cell_width(&command))),
        text(owner.clone(), SUBDUED),
        gap(owner_width.saturating_sub(terminal::cell_width(&owner))),
        text(elapsed, SUBDUED),
    ]
}

pub(crate) struct SideView {
    pub(crate) parent: Option<(String, String)>,
    pub(crate) chats: Vec<(String, String)>,
    pub(crate) creating: bool,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) more: bool,
    pub(crate) current: Option<String>,
}

pub(crate) fn reply(app: &App, chat: &str) -> Reply {
    app.composer
        .side
        .replies
        .get(chat)
        .cloned()
        .unwrap_or_default()
}

pub(crate) fn reply_edit(app: &mut App, chat: &str, key: &Key) {
    let reply = app.composer.side.replies.entry(chat.into()).or_default();
    if reply.sending {
        return;
    }
    match key {
        Key::Char(value) => reply.text.push(*value),
        Key::Paste(value) => reply.text.push_str(value),
        Key::Newline => reply.text.push('\n'),
        Key::Backspace => {
            reply.text.pop();
        }
        _ => return,
    }
    reply.id = None;
}

pub(crate) fn reply_send(app: &mut App, chat: &str) -> Next {
    let Some(reply) = app.composer.side.replies.get_mut(chat) else {
        return Next::None;
    };
    if reply.sending || reply.text.trim().is_empty() {
        return Next::None;
    }
    let id = match reply.id.clone() {
        Some(id) => id,
        None => match crate::session::new_id("msg") {
            Ok(id) => id,
            Err(error) => {
                reply.error = Some(error.to_string());
                return Next::None;
            }
        },
    };
    reply.id = Some(id.clone());
    reply.sending = true;
    reply.error = None;
    let text = reply.text.clone();
    let sent = &mut app.composer.side.sent;
    sent.retain(|(_, other, _)| other != &id);
    sent.push((chat.into(), id.clone(), text.clone()));
    Next::Op(Op::Reply {
        chat: chat.into(),
        id,
        text,
    })
}

fn readable(title: &str) -> String {
    if crate::system::default_title(title) {
        "Untitled Session".to_owned()
    } else {
        terminal::safe(title)
    }
}

pub(crate) fn side_view(app: &App) -> SideView {
    let side = &app.composer.side;
    let title = |id: &str| {
        side.chats
            .iter()
            .find(|chat| field(chat, "id") == Some(id))
            .and_then(|chat| field(chat, "title"))
            .map(readable)
            .unwrap_or_default()
    };
    SideView {
        parent: parent(app).map(|id| {
            let name = if app.id.as_deref() == Some(&id) {
                field(app.session_info(), "title").map(readable)
            } else {
                None
            };
            (id, name.unwrap_or_else(|| "Parent conversation".into()))
        }),
        chats: side_entries(app)
            .into_iter()
            .map(|id| {
                let name = title(&id);
                (id, name)
            })
            .collect(),
        creating: app.drafting.creating,
        loading: side.loading,
        error: side.error.as_ref().map(|error| terminal::safe(error)),
        more: side.cursor.is_some(),
        current: {
            let chats = side_entries(app);
            chats.get(side_index(app, &chats)).cloned()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        testing::{self, encode, rgb},
        view,
    };
    use ycoding_client::Location;

    const SIZE: (usize, usize) = (110, 50);

    #[test]
    fn subagent_pages_stay_within_the_protocol_limit() {
        // The client rejects an out-of-range limit before sending, which left every
        // Session unsynchronized when pending decisions asked for 100 tasks.
        let proto = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../protocol/ycoding/v5/session.proto"
        ))
        .unwrap();
        let limit = proto
            .split("message SessionSubagentListQuery {")
            .nth(1)
            .and_then(|query| query.lines().find(|line| line.contains(" limit = ")))
            .unwrap();
        let bound = |key: &str| {
            limit
                .split(&format!("{key}: \""))
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap()
        };
        let request = tasks_request("ses_parent", Some("cursor_next"));
        let page = request["query"]["limit"].as_u64().unwrap() as usize;
        assert!(
            (bound("integer_min")..=bound("integer_max")).contains(&page),
            "{page} is outside {limit}"
        );
        assert_eq!(
            request,
            json!({"params":{"parentID":"ses_parent"},"query":{"limit":page,"cursor":"cursor_next"}})
        );
        assert_eq!(
            tasks_request("ses_parent", None)["query"],
            json!({"limit":page})
        );
    }

    #[test]
    fn worker_loads_parent_task_page_with_picker_closed() {
        let mut app = app();
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"worker"});
        app.composer.dirty = false;
        assert!(matches!(due(&mut app), Some(Op::Tasks { parent, .. }) if parent == "ses_parent"));
    }

    #[test]
    fn worker_finds_its_task_on_an_older_page() {
        let mut app = app();
        app.transcript.info =
            json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker"});
        assert!(matches!(due(&mut app), Some(Op::Tasks { .. })));
        apply(
            &mut app,
            Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((
                    json!({"data":[{"sessionID":"other","agent":"other","state":"running"}],"summary":{"total":2},"cursor":{"next":"older"}}),
                    BTreeMap::new(),
                )),
            ),
        );
        assert!(
            matches!(due(&mut app), Some(Op::Tasks { cursor: Some(cursor), .. }) if cursor == "older")
        );
        apply(
            &mut app,
            Outcome::Tasks(
                "ses_parent".into(),
                false,
                0,
                Ok((
                    json!({"data":[{"sessionID":"ses_palette_keyboard","agent":"worker","state":"running"}],"summary":{"total":2},"cursor":{}}),
                    BTreeMap::new(),
                )),
            ),
        );
        assert!(siblings(&app, 100).unwrap().contains("2 of 2"));
    }

    #[test]
    fn worker_view_shows_sibling_switcher() {
        let mut app = app();
        app.transcript.info =
            json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker"});
        apply(
            &mut app,
            Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((
                    json!({"data":[
            {"sessionID":"ses_palette_keyboard","agent":"worker","state":"running"},
            {"sessionID":"ses_other","agent":"review","state":"waiting","question":{"id":"q","text":"Need input"}}
        ],"summary":{"total":2},"cursor":{}}),
                    BTreeMap::new(),
                )),
            ),
        );
        let frame = view::frame(&app, SIZE);
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("worker")
                && text.contains("? review")
                && text.contains("1 of 2")
                && text.contains("↑ parent"),
            "{text}"
        );
    }

    #[test]
    fn worker_switcher_preserves_sibling_order_and_marks_current() {
        let mut app = app();
        app.transcript.info =
            json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker"});
        apply(
            &mut app,
            Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((
                    json!({"data":[
            {"sessionID":"first","agent":"first","state":"running"},
            {"sessionID":"second","agent":"second","state":"running"},
            {"sessionID":"ses_palette_keyboard","agent":"worker","state":"running"},
            {"sessionID":"fourth","agent":"fourth","state":"running"}
        ],"summary":{"total":4},"cursor":{}}),
                    BTreeMap::new(),
                )),
            ),
        );
        let row = siblings(&app, 120).unwrap();
        let first = row.find("first").unwrap();
        let second = row.find("second").unwrap();
        let current = row.find("worker").unwrap();
        let fourth = row.find("fourth").unwrap();
        assert!(
            first < second && second < current && current < fourth,
            "{row}"
        );
        assert!(row.contains("▸ worker"), "{row}");
        assert!(row.contains("3 of 4"));
        let narrow = siblings(&app, 20).unwrap();
        for key in ['↑', '←', '→'] {
            assert!(narrow.contains(key), "{narrow}");
        }
        let rendered = view::frame(&app, (120, 40));
        let row_index = rendered
            .lines
            .iter()
            .position(|line| line.text.contains("▸ worker"))
            .unwrap();
        assert_eq!(row_index, crate::atelier::session_header_rows(&app, 40) + 1);
        let buffer = &crate::testing::draw(&rendered, true);
        let chat = 29..116;
        assert!(buffer.rows()[1].contains("YCoding"));
        for y in [row_index - 1, row_index + 1] {
            let cells = terminal::cells(&rendered.lines[y], 120);
            assert!(cells[chat.clone()].iter().all(|(_, text)| text == " "));
            assert!(
                buffer.row(y)[chat.clone()]
                    .iter()
                    .all(|cell| cell.symbol() == " ")
            );
        }
        let line = rendered
            .lines
            .iter()
            .find(|line| line.text.contains("▸ worker"))
            .unwrap();
        let cells = terminal::cells(line, 120);
        assert_eq!(cells[chat.start + 3].1, "◦");
        assert!(line.text.contains("↑ parent"));
    }

    #[test]
    fn child_economics_spreads_aligned_columns() {
        let mut app = app();
        app.transcript.info = json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","cost":1.25});
        app.usage = Some(json!({"cost":1.25}));
        app.diagnostics = Some(
            json!({"context":{"total":500000,"limit":1000000},"cache":{"hitRatio":0.5,"readReported":true,"writeReported":true},"tokens":{"cacheRead":60,"cacheWrite":10}}),
        );
        let rows = economics(&app, 120);
        let labels = &rows[1].text;
        let values = &rows[2].text;
        let context = labels.find("Context").unwrap();
        let cache = labels.find("Step hit").unwrap();
        assert_eq!(context, values.find("500k / 1M").unwrap());
        assert_eq!(cache, values.find("50%").unwrap());
        let spent = labels.find("Est. cost").unwrap();
        assert_eq!(spent, values.find("$1.25").unwrap());
        assert!(cache > 14 && spent + "Est. cost".len() == 120, "{labels:?}");
    }

    #[test]
    fn worker_question_replaces_read_only_economics() {
        let mut app = app();
        app.transcript.info = json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","cost":1.25});
        apply(
            &mut app,
            Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((
                    json!({"data":[{"sessionID":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","state":"waiting","question":{"id":"q","text":"Which file?"}}],"summary":{"total":1},"cursor":{}}),
                    BTreeMap::new(),
                )),
            ),
        );
        assert!(economics(&app, 80).is_empty());
        let frame = view::frame(&app, (80, 24));
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Which file?"))
        );
        assert!(
            frame
                .lines
                .iter()
                .all(|line| !line.text.contains("SUBAGENT ECONOMICS"))
        );
        for size in [(40, 18), (40, 24)] {
            let frame = view::frame(&app, size);
            let text = frame
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("Which file?") && text.contains("Enter answer"),
                "{size:?}\n{text}"
            );
            if size.1 == 18 {
                assert!(!text.contains("↑ parent"));
            }
        }
    }

    #[test]
    fn compact_worker_switcher_keeps_identity_and_navigation_visible() {
        let mut app = app();
        app.transcript.info =
            json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker"});
        apply(
            &mut app,
            Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((
                    json!({"data":[
                    {"sessionID":"ses_palette_keyboard","agent":"worker","state":"running"},
                    {"sessionID":"ses_other","agent":"review","state":"waiting","question":{"id":"q","text":"Need input"}}
                ],"summary":{"total":2},"cursor":{}}),
                    BTreeMap::new(),
                )),
            ),
        );
        let size = (32, 24);
        let frame = view::frame(&app, size);
        let buffer = &crate::testing::draw(&frame, true);
        let switcher = (0..24)
            .map(|y| {
                (0..32)
                    .map(|x| buffer.cell((x, y)).unwrap().symbol())
                    .collect::<String>()
            })
            .find(|row| row.contains("1 of 2"))
            .unwrap();
        assert!(switcher.contains("▸ worker"), "{switcher}");
        for key in ['↑', '←', '→'] {
            assert!(switcher.contains(key), "{switcher}");
        }
        app.draft.insert("parent draft");
        assert!(matches!(
            app.navigate_key(Key::Right, size),
            Some(crate::navigate::Op::Sibling { parent, current, forward: true })
                if parent == "ses_parent" && current == "ses_palette_keyboard"
        ));
        assert_eq!(app.draft.text(), "parent draft");
    }

    #[test]
    fn child_economics_shows_last_step_cache_and_preserves_missing_counts() {
        let mut app = app();
        app.transcript.info = json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","cost":1.25});
        app.usage = Some(
            json!({"scope":"session","cost":1.25,"tokens":{"cache":{"read":145000.0,"write":32000.0}}}),
        );
        app.diagnostics = Some(
            json!({"context":{"total":500000,"limit":1500000,"percent":33},"cache":{"readReported":true,"writeReported":false},"tokens":{"cacheRead":12500,"cacheWrite":0}}),
        );
        let text = economics(&app, 189)
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for value in ["Step read", "Step write", "12.5k", "not reported"] {
            assert!(text.contains(value), "missing {value}: {text}");
        }
        assert!(!text.contains("145k") && !text.contains("32k"), "{text}");
    }

    #[test]
    fn child_economics_compacts_large_token_counts() {
        let mut app = app();
        app.transcript.info = json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","cost":1.25});
        app.usage = Some(
            json!({"scope":"session","cost":1.25,"cacheReadReported":true,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":12500,"write":999}}}),
        );
        app.diagnostics = Some(
            json!({"context":{"total":500000,"limit":1500000,"percent":33},"cache":{"readReported":true,"writeReported":true},"tokens":{"cacheRead":40,"cacheWrite":2}}),
        );
        let text = economics(&app, 189)
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for value in ["500k / 1.5M", "40", "2", "$1.25"] {
            assert!(text.contains(value), "missing {value}: {text}");
        }
    }

    #[test]
    fn child_economics_uses_its_own_live_or_settled_speed_and_fits_narrow_width() {
        let mut app = app();
        let model = json!({"providerID":"openai","id":"child-model","profile":"work"});
        app.transcript.info = json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","cost":1.25,"model":model});
        app.diagnostics = Some(json!({"generationSpeed":{
            "latest":{"model":model,"tokensPerSecond":100,"estimated":true},
            "live":{"phase":"streaming","sample":{"tokensPerSecond":42,"estimated":true}}
        }}));
        assert_eq!(worker_speed(&app).as_deref(), Some("≈ 42 tok/s"));
        for width in [32, 48, 80, 189] {
            let lines = economics(&app, width);
            assert!(lines.iter().any(|line| line.text.contains("Speed")));
            assert!(lines.iter().any(|line| line.text.contains("≈ 42 tok/s")));
            assert!(
                lines
                    .iter()
                    .all(|line| terminal::cell_width(&line.text) <= width)
            );
        }
        let copies = |width| {
            view::frame(&app, (width, 45))
                .lines
                .iter()
                .filter(|line| line.text.contains("≈ 42 tok/s"))
                .count()
        };
        assert_eq!(copies(80), 1);
        assert_eq!(copies(200), 2);
        let diagnostics = app.diagnostics.as_mut().unwrap();
        diagnostics["generationSpeed"]["live"] = json!({"phase":"streaming"});
        assert_eq!(worker_speed(&app).as_deref(), Some("≈ 100 tok/s"));
        app.transcript.info["model"]["id"] = json!("other");
        assert!(worker_speed(&app).is_none());
        assert!(
            economics(&app, 48)
                .iter()
                .all(|line| !line.text.contains("Speed"))
        );
    }

    #[test]
    fn worker_view_displays_reported_economics() {
        let mut app = app();
        app.transcript.info = json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","cost":1.25});
        app.usage = Some(
            json!({"scope":"session","cost":1.25,"cacheReadReported":true,"tokens":{"input":20,"output":5,"reasoning":0,"cache":{"read":60,"write":20}}}),
        );
        app.diagnostics = Some(
            json!({"context":{"total":120,"limit":1000,"percent":12},"cache":{"hitRatio":0.5,"readReported":true,"writeReported":true},"tokens":{"cacheRead":987654,"cacheWrite":10}}),
        );
        let text = view::frame(&app, SIZE)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "SUBAGENT ECONOMICS",
            "Context",
            "120 / 1k",
            "Step hit",
            "50%",
            "Step read",
            "987.7k",
            "Step write",
            "10",
            "Session est. cost",
            "$1.25",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        assert!(
            !text.contains("Session reads") && !text.contains("Session writes"),
            "{text}"
        );
    }

    #[test]
    fn dock_times_use_the_current_run_and_freeze_held_work() {
        let mut child = task("ses_clock", "running", 1_000);
        child["run"] = json!(2);
        child["runStartedAt"] = json!(42_000);
        child["time"]["updated"] = json!(60_000);
        for (state, start, duration) in [
            ("running", Some(42_000), "33s"),
            ("paused", Some(42_000), "18s"),
            ("waiting", Some(42_000), "18s"),
            ("completed", Some(42_000), "18s"),
            ("running", None, "—"),
        ] {
            child["state"] = json!(state);
            child["runStartedAt"] = json!(start);
            let app = subagents_app(json!([child]));
            let entries = entries(&app);
            let information = metadata(&app, &entries[0], 100, 75_000);
            assert_eq!(
                information.rsplit(" · ").next(),
                Some(duration),
                "{state}: {information}"
            );
        }
    }

    #[test]
    fn short_titles_remain_roster_targets_beside_the_same_preview() {
        let app = subagents_app(json!([task("ses_child", "running", 10)]));
        for size in [(109, 46), SIZE, ROOMY] {
            let frame = view::frame(&app, size);
            let grid = testing::grid(&frame);
            let lines = grid.rows();
            let row = row_of(&lines, "▸ running");
            let (left, right) = lines[row]
                .split_once("Task ses_child")
                .expect("roster title");
            assert!(right.contains("Task ses_child"), "{size:?}: {}", lines[row]);
            let Some(terminal::Hit::SubagentTask { id, right }) = &frame.lines[row].hit else {
                panic!("missing task")
            };
            assert_eq!(id, "ses_child");
            assert!(terminal::cell_width(left) + terminal::cell_width("Task ses_child") <= *right);
        }
    }

    #[test]
    fn subagent_picker_key_and_mouse_request_child_navigation() {
        for mouse in [false, true] {
            let mut app = app();
            app.react(Key::Down, SIZE);
            settle(&mut app, json!([task("ses_child", "running", 1)]));
            app.draft.insert("parent draft");
            let key = if mouse {
                let frame = view::frame(&app, SIZE);
                let (row, col) = frame
                    .lines
                    .iter()
                    .enumerate()
                    .find_map(|(row, line)| {
                        let at = line.text.find("Task ses_child")?;
                        Some((row, terminal::cell_width(&line.text[..at])))
                    })
                    .unwrap();
                assert_eq!(
                    app.react(Key::MouseDown { row, col }, SIZE),
                    Some(Next::None)
                );
                Key::Click { row, col }
            } else {
                Key::Enter
            };
            assert_eq!(app.react(key, SIZE), Some(Next::Switch("ses_child".into())));
            assert_eq!(app.draft.text(), "parent draft");
        }
    }

    #[test]
    fn picker_answer_keeps_the_parent_route_and_draft() {
        let mut app = app();
        app.react(Key::Down, SIZE);
        let mut waiting = task("ses_child", "waiting", 2);
        waiting["question"] = json!({"id":"q_child","text":"Which file should I use?"});
        settle(&mut app, json!([waiting]));
        app.draft.insert("ordinary parent draft");
        assert_eq!(
            app.react(Key::Enter, SIZE),
            Some(Next::Switch("ses_child".into()))
        );
        assert!(!matches!(
            app.react(Key::Char('r'), SIZE),
            Some(Next::Switch(_))
        ));
        let open = text(&app, SIZE).join("\n");
        assert!(open.contains("Which file should I use?"));
        assert!(open.contains("Enter answer"));
        app.react(Key::Paste("/new literal answer".into()), SIZE);
        assert!(text(&app, SIZE).join("\n").contains("/new literal answer"));
        app.react(Key::Escape, SIZE);
        assert!(
            text(&app, SIZE)
                .join("\n")
                .contains("ordinary parent draft")
        );
        assert_eq!(app.draft.text(), "ordinary parent draft");
    }

    #[test]
    fn team_review_tab_lists_only_deferred_requests() {
        let mut app = app();
        app.decisions = [
            crate::decision::Pending::parse(
                crate::decision::Kind::Review,
                "ses_palette_keyboard",
                &json!({"itemID":"rvw_report","sessionID":"ses_team_child","rootSessionID":"ses_palette_keyboard","sessionTitle":"Build agent","kind":"guardrail","reason":"defer_entry","payload":{"type":"guardrail","action":"Write report"}}),
            ).unwrap(),
            crate::decision::Pending::parse(
                crate::decision::Kind::Question,
                "ses_palette_keyboard",
                &json!({"id":"qst_live","sessionID":"ses_palette_keyboard","questions":[{"header":"Live question","question":"This stays out of Review"}]}),
            ).unwrap(),
        ].into();
        assert_eq!(toggle(&mut app), Next::None);
        assert_eq!(key(&mut app, &Key::Right), Some(Next::None));
        let screen = text(&app, SIZE).join("\n");
        for value in ["Review  1", "Build agent", "Write report"] {
            assert!(screen.contains(value), "missing {value:?}: {screen}");
        }
        assert!(!screen.contains("This stays out of Review"), "{screen}");
    }

    #[test]
    fn failed_subagent_list_is_visible_and_retryable() {
        let mut app = app();
        app.composer.tab = Some(Tab::Subagents);
        let Some(Op::Tasks {
            parent,
            top,
            generation,
            ..
        }) = due(&mut app)
        else {
            panic!("expected task read")
        };
        assert!(text(&app, SIZE).join("\n").contains("Loading subagents"));
        apply(
            &mut app,
            Outcome::Tasks(parent, top, generation, Err("offline".into())),
        );
        let rendered = text(&app, SIZE).join("\n");
        assert!(rendered.contains("offline"), "{rendered}");
        assert!(rendered.contains("Retry"), "{rendered}");
        assert_eq!(due(&mut app), None);
        assert!(matches!(key(&mut app, &Key::Char('r')), Some(Next::None)));
        let Some(Op::Tasks {
            parent,
            top,
            generation,
            ..
        }) = due(&mut app)
        else {
            panic!("expected retry")
        };
        apply(
            &mut app,
            Outcome::Tasks(
                parent,
                top,
                generation,
                Ok((
                    json!({"data":[task("ses_child","waiting",1)],"summary":{},"cursor":{}}),
                    BTreeMap::new(),
                )),
            ),
        );
        let rendered = text(&app, SIZE).join("\n");
        assert!(rendered.contains("Task ses_child"));
        assert!(!rendered.contains("offline"));
    }

    #[test]
    fn side_chat_requests_parent_navigation_with_a_draft() {
        let mut app = app();
        app.transcript.info =
            json!({"id":"ses_btw","parentID":"ses_parent","agent":"btw","title":"Side chat"});
        app.draft.insert("side chat draft");
        assert_eq!(app.react(Key::Ctrl('x'), SIZE), Some(Next::None));
        assert_eq!(
            app.react(Key::Up, SIZE),
            Some(Next::Switch("ses_parent".into()))
        );
        assert_eq!(app.draft.text(), "side chat draft");
    }

    fn app() -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_palette_keyboard".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Palette keyboard",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
            "cost": 0,
        });
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.shell_coverage = Coverage::Complete;
        app.autonomy = json!({
            "mode": "normal",
            "permissions": "manual",
            "guardrails": "manual",
            "answers": "manual",
            "effective": {
                "permissions": "manual",
                "guardrails": "manual",
                "answers": "manual",
                "inherited": {},
                "deferred": false,
                "guardrailsEnabled": true,
            },
        });
        app
    }

    fn render(app: &App, size: (usize, usize)) -> String {
        let frame = view::session_frame(app, size, "local", None, 0);
        encode(&frame, (0, 0, size.0, size.1))
    }

    fn text(app: &App, size: (usize, usize)) -> Vec<String> {
        render(app, size)
            .lines()
            .filter_map(|line| line.strip_prefix('|'))
            .map(str::to_owned)
            .collect()
    }

    fn settle(app: &mut App, tasks: Value) {
        let op = due(app);
        let Some(Op::Tasks {
            parent,
            top,
            generation,
            ..
        }) = op
        else {
            panic!("expected a subagent page read, got {op:?}");
        };
        let list = tasks.as_array().cloned().unwrap_or_default();
        let count = |test: &dyn Fn(&Value) -> bool| list.iter().filter(|task| test(task)).count();
        let page = json!({
            "data": tasks,
            "summary": {
                "total": list.len(),
                "active": count(&|task| active(task["state"].as_str().unwrap_or_default())),
                "running": count(&|task| task["state"] == "running"),
                "waiting": count(&|task| task["question"]["text"].is_string()),
            },
            "cursor": {},
        });
        apply(
            app,
            Outcome::Tasks(parent, top, generation, Ok((page, BTreeMap::new()))),
        );
    }

    fn task(id: &str, state: &str, created: u64) -> Value {
        json!({
            "sessionID": id,
            "parentID": "ses_palette_keyboard",
            "description": format!("Task {id}"),
            "agent": "explore",
            "model": {"providerID": "test", "id": "test-model"},
            "background": true,
            "state": state,
            "revision": 1,
            "time": {"created": created, "updated": created + 1_000},
        })
    }

    #[test]
    fn subagent_picker_matches_the_bun_oracle() {
        let mut failures = Vec::new();
        let check = |name: &str, app: &App, size: (usize, usize)| {
            let name = format!("actions-{name}-{}x{}", size.0, size.1);
            crate::testing::shell::check(&name, &render(app, size))
        };
        for size in [(110, 50), (80, 24)] {
            let mut app = app();
            assert_eq!(app.react(Key::Down, size), Some(Next::None));
            settle(&mut app, json!([]));
            failures.extend(check("subagents", &app, size));
        }
        let mut app = app();
        app.react(Key::Down, SIZE);
        settle(&mut app, json!([]));
        assert_eq!(app.react(Key::Right, SIZE), Some(Next::None));
        assert_eq!(app.react(Key::Right, SIZE), Some(Next::Shells));
        failures.extend(check("subagents-right", &app, SIZE));
        assert_eq!(app.react(Key::Right, SIZE), Some(Next::None));
        assert!(matches!(app.modal, crate::session::Modal::Tool(_)));
        let Some(Op::SideChats {
            generation, cursor, ..
        }) = due(&mut app)
        else {
            panic!("expected a side chat read");
        };
        assert_eq!(cursor, None);
        assert!(
            side_page(&app)
                .iter()
                .any(|line| line.contains("Loading side chats…"))
        );
        apply(
            &mut app,
            Outcome::SideChats(generation, true, Ok((Vec::new(), None))),
        );
        let page = view::frame(&app, SIZE);
        assert!(
            page.lines
                .iter()
                .any(|line| line.text.contains("No side chats"))
        );
        let name = "actions-subagents-right2-110x50";
        failures.extend(crate::testing::shell::check(
            name,
            &encode(&page, (0, 0, SIZE.0, SIZE.1)),
        ));
        let mut app = self::app();
        app.react(Key::Ctrl('x'), SIZE);
        assert_eq!(app.react(Key::Down, SIZE), Some(Next::None));
        settle(&mut app, json!([]));
        failures.extend(check("subagents-leader", &app, SIZE));
        app.react(Key::Ctrl('x'), SIZE);
        app.react(Key::Down, SIZE);
        assert!(app.composer.tab.is_none());
        let mut app = self::app();
        app.react(Key::Down, SIZE);
        settle(&mut app, json!([]));
        assert_eq!(app.react(Key::Escape, SIZE), Some(Next::None));
        failures.extend(check("subagents-closed", &app, SIZE));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn a_stopped_subagent_filters_restarts_and_removes_only_after_a_second_press() {
        let mut app = app();
        app.react(Key::Down, SIZE);
        settle(
            &mut app,
            json!([task("ses_a", "completed", 5), task("ses_b", "running", 3)]),
        );
        assert_eq!(app.react(Key::Char('f'), SIZE), Some(Next::None));
        let running = text(&app, SIZE).join("\n");
        assert!(
            running.contains("· Task ses_b") && !running.contains("· Task ses_a"),
            "{running}"
        );
        assert!(running.contains("running only"), "{running}");
        assert_eq!(running.matches("· Task ses_b").count(), 1, "{running}");
        assert_eq!(app.react(Key::Char('f'), SIZE), Some(Next::None));
        let lines = text(&app, SIZE).join("\n");
        assert!(
            lines.contains("· Task ses_a") && !lines.contains("· Task ses_b"),
            "{lines}"
        );
        assert!(lines.contains("stopped only"));
        let parent = String::from("ses_palette_keyboard");
        assert_eq!(
            app.react(Key::Char('r'), SIZE),
            Some(Next::Op(Op::Resume {
                parent: parent.clone(),
                child: "ses_a".into(),
            }))
        );
        assert_eq!(app.react(Key::Char('x'), SIZE), Some(Next::None));
        assert!(
            text(&app, SIZE)
                .join("\n")
                .contains("again removes · history kept")
        );
        let remove = Op::Archive {
            parent: parent.clone(),
            child: "ses_a".into(),
            restore: false,
        };
        assert_eq!(
            app.react(Key::Char('x'), SIZE),
            Some(Next::Op(remove.clone()))
        );
        apply(&mut app, Outcome::Mutated(remove, Ok(())));
        assert_eq!(
            app.react(Key::Char('u'), SIZE),
            Some(Next::Op(Op::Archive {
                parent,
                child: "ses_a".into(),
                restore: true,
            }))
        );
    }

    #[test]
    fn a_running_subagent_is_steered_with_the_typed_text() {
        let mut app = app();
        app.react(Key::Down, SIZE);
        settle(&mut app, json!([task("ses_b", "running", 3)]));
        for key in "sgo".chars() {
            app.react(Key::Char(key), SIZE);
        }
        assert!(text(&app, SIZE).join("\n").contains("Steer: go"));
        assert_eq!(
            app.react(Key::Enter, SIZE),
            Some(Next::Op(Op::Steer {
                parent: "ses_palette_keyboard".into(),
                child: "ses_b".into(),
                text: "go".into(),
            }))
        );
    }

    #[test]
    fn a_stopped_shell_is_removed_and_restored_and_a_running_one_is_not() {
        let mut app = app();
        let location = app.location.clone();
        let shell = |id: &str, status: &str, started: u64| Shell {
            id: id.into(),
            owner: "ses_palette_keyboard".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            location: Some(location.clone()),
            info: json!({"id": id, "command": format!("echo {id}"), "status": status, "time": {"started": started, "completed": started + 2_000}}),
        };
        app.shells = vec![shell("sh_a", "exited", 1_000)];
        app.composer.tab = Some(Tab::Shell);
        assert_eq!(app.react(Key::Char('x'), SIZE), Some(Next::None));
        let remove = Op::ShellRecord {
            session: "ses_palette_keyboard".into(),
            shell: "sh_a".into(),
            restore: false,
        };
        assert_eq!(
            app.react(Key::Char('x'), SIZE),
            Some(Next::Op(remove.clone()))
        );
        apply(&mut app, Outcome::Mutated(remove, Ok(())));
        assert!(app.shells.is_empty());
        assert!(text(&app, SIZE).join("\n").contains("undo remove"));
        let restore = Op::ShellRecord {
            session: "ses_palette_keyboard".into(),
            shell: "sh_a".into(),
            restore: true,
        };
        assert_eq!(
            app.react(Key::Char('u'), SIZE),
            Some(Next::Op(restore.clone()))
        );
        apply(&mut app, Outcome::Mutated(restore, Ok(())));
        assert_eq!(app.shells.len(), 1);
        app.shells = vec![shell("sh_b", "running", 2_000)];
        assert_eq!(app.react(Key::Char('x'), SIZE), Some(Next::None));
        assert_eq!(app.react(Key::Char('x'), SIZE), Some(Next::None));
    }

    #[test]
    fn a_failed_or_killed_command_in_the_shell_tab_does_not_look_like_success() {
        let mut app = app();
        app.react(Key::Down, SIZE);
        let shell = |id: &str, status: &str, exit: Option<i64>| Shell {
            id: id.into(),
            owner: "ses_palette_keyboard".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            location: None,
            info: json!({"id": id, "command": format!("echo {id}"), "status": status, "exit": exit, "time": {"started": 1_000, "completed": 3_000}}),
        };
        app.composer.tab = Some(Tab::Shell);
        for (status, exit, word, color) in [
            ("exited", Some(0), "exited 0", SUCCESS),
            ("exited", Some(1), "exited 1", ERROR),
            ("killed", None, "killed ", ERROR),
        ] {
            app.shells = vec![shell("sh_a", status, exit)];
            let found = shells(&app, SIZE.0, 3_000)
                .body
                .iter()
                .flat_map(|row| row.spans.iter())
                .find(|(_, value)| value.starts_with(status))
                .map(|(style, value)| (style.foreground_color, format!("{value} ")))
                .unwrap();
            assert_eq!(found.0, Some(color), "{status} {exit:?}");
            assert!(found.1.starts_with(word), "{}", found.1);
        }
    }

    #[test]
    fn subagents_sort_into_sections_and_attach_pin_and_cancel() {
        let mut app = app();
        app.react(Key::Down, SIZE);
        let mut pinned = task("ses_d", "completed", 1);
        pinned["pinnedAt"] = json!(10);
        let mut waiting = task("ses_c", "waiting", 2);
        waiting["question"] = json!({"id": "q_1", "text": "Which file?"});
        settle(
            &mut app,
            json!([
                task("ses_a", "completed", 5),
                task("ses_b", "running", 3),
                waiting,
                pinned
            ]),
        );
        assert_eq!(app.subagents, 2);
        let lines = dock(&app, SIZE);
        let row = |needle: &str| {
            lines
                .iter()
                .position(|line| line.contains(needle))
                .unwrap_or_else(|| panic!("{needle} missing from\n{}", lines.join("\n")))
        };
        assert!(lines[row("Side chats")].contains("Subagents  2"));
        assert!(row("PINNED") < row("· Task ses_d"));
        assert!(row("· Task ses_d") < row("ACTIVE"));
        assert!(row("ACTIVE") < row("? awaiting      explore  · Task ses_c"));
        assert!(row("· Task ses_c") < row("? Which file?"));
        assert!(row("? Which file?") < row("running         explore  · Task ses_b"));
        assert!(row("· Task ses_b") < row("INACTIVE"));
        assert!(row("INACTIVE") < row("completed       explore  · Task ses_a"));
        assert!(lines[row("· Task ses_b")].contains("test/test-model · attached · —"));
        assert!(
            lines[row("Enter attach")]
                .starts_with("   Enter attach   ↑↓ move   p unpin   Esc close")
        );
        assert_eq!(
            app.react(Key::Enter, SIZE),
            Some(Next::Switch("ses_d".into()))
        );
        app.react(Key::Down, SIZE);
        assert_eq!(app.react(Key::Char('r'), SIZE), Some(Next::None));
        assert!(app.inline_child_answer());
        assert_eq!(app.id.as_deref(), Some("ses_palette_keyboard"));
        assert_eq!(app.react(Key::Escape, SIZE), Some(Next::None));
        assert!(!app.inline_child_answer());
        app.react(Key::Down, SIZE);
        app.react(Key::Down, SIZE);
        assert_eq!(
            app.react(Key::Char('p'), SIZE),
            Some(Next::Op(Op::Pin {
                parent: "ses_palette_keyboard".into(),
                child: "ses_c".into(),
                pinned: true,
            }))
        );
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "session_task_pin_toggle": "t",
        }})));
        assert_eq!(app.react(Key::Char('p'), SIZE), Some(Next::None));
        app.draft.clear();
        assert_eq!(
            app.react(Key::Char('t'), SIZE),
            Some(Next::Op(Op::Pin {
                parent: "ses_palette_keyboard".into(),
                child: "ses_c".into(),
                pinned: true,
            }))
        );
        assert!(text(&app, SIZE).iter().any(|line| line.contains("t pin")));
        app.react(Key::Ctrl('x'), SIZE);
        assert_eq!(
            app.react(Key::Char('k'), SIZE),
            Some(Next::Op(Op::Cancel {
                parent: "ses_palette_keyboard".into(),
                child: "ses_c".into(),
            }))
        );
        for _ in 0..6 {
            assert_eq!(app.react(Key::Down, SIZE), Some(Next::None));
        }
        assert_eq!(
            app.react(Key::Enter, SIZE),
            Some(Next::Switch("ses_b".into()))
        );
        app.react(Key::Up, SIZE);
        app.react(Key::Up, SIZE);
        assert_eq!(app.react(Key::Up, SIZE), Some(Next::None));
        assert!(app.composer.tab.is_none());
        assert_eq!(app.react(Key::Ctrl('x'), SIZE), Some(Next::None));
        assert_eq!(app.react(Key::Char('/'), SIZE), Some(Next::None));
        assert!(matches!(app.modal, crate::session::Modal::Commands(_)));
    }

    #[test]
    fn task_updates_and_mutations_reload_the_page() {
        let mut app = app();
        app.react(Key::Down, SIZE);
        settle(&mut app, json!([task("ses_a", "running", 1)]));
        assert_eq!(due(&mut app), None);
        let pin = Op::Pin {
            parent: "ses_palette_keyboard".into(),
            child: "ses_a".into(),
            pinned: true,
        };
        apply(
            &mut app,
            Outcome::Mutated(pin.clone(), Err("Pin rejected".into())),
        );
        assert_eq!(due(&mut app), None);
        assert_eq!(
            app.actions
                .toast
                .as_ref()
                .map(|toast| toast.message.as_str()),
            Some("Pin rejected")
        );
        apply(&mut app, Outcome::Mutated(pin, Ok(())));
        assert!(matches!(due(&mut app), Some(Op::Tasks { top: true, .. })));
    }

    #[test]
    fn stopped_recovery_continues_once() {
        let mut app = app();
        app.react(Key::Down, SIZE);
        let mut stopped = task("ses_a", "running", 1);
        stopped["stoppedRecovery"] = json!({"itemID": "rev_1"});
        settle(&mut app, json!([stopped]));
        let lines = dock(&app, SIZE);
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("▌▸ stopped         explore"))
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("running") || line.contains("attached"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Stopped after restart · ⇧c continue"))
        );
        let op = app.react(Key::Char('C'), SIZE);
        assert_eq!(
            op,
            Some(Next::Op(Op::Recover {
                parent: "ses_palette_keyboard".into(),
                child: "ses_a".into(),
                item: "rev_1".into(),
            }))
        );
        assert_eq!(app.react(Key::Char('C'), SIZE), Some(Next::None));
        assert!(
            text(&app, SIZE)
                .iter()
                .any(|line| line.contains("Continuing…"))
        );
        let Some(Next::Op(op)) = op else {
            unreachable!()
        };
        apply(
            &mut app,
            Outcome::Mutated(op, Err("Recovery closed".into())),
        );
        assert!(
            text(&app, SIZE)
                .iter()
                .any(|line| line.contains("Continue unresolved · Recovery closed"))
        );
    }

    #[test]
    fn down_moves_through_the_draft_before_opening() {
        let mut app = app();
        app.draft.insert("one\ntwo");
        app.react(Key::Up, SIZE);
        app.react(Key::Down, SIZE);
        assert!(app.composer.tab.is_none());
        app.react(Key::Up, SIZE);
        app.react(Key::Home, SIZE);
        app.react(Key::Down, SIZE);
        app.react(Key::Down, SIZE);
        assert!(app.composer.tab.is_none());
        assert_eq!(app.draft.cursor(), app.draft.text().len());
        app.react(Key::Down, SIZE);
        assert_eq!(app.composer.tab, Some(Tab::Subagents));
        app.react(Key::Char('x'), SIZE);
        assert_eq!(app.draft.text(), "one\ntwox");
        assert_eq!(app.composer.tab, Some(Tab::Subagents));
    }

    #[test]
    fn child_sessions_do_not_open_and_escape_returns_to_the_parent() {
        let mut app = app();
        app.transcript.info["parentID"] = json!("ses_parent");
        app.react(Key::Down, SIZE);
        assert!(app.composer.tab.is_none());
        app.composer.tab = Some(Tab::Subagents);
        assert!(matches!(due(&mut app), Some(Op::Tasks { parent, .. }) if parent == "ses_parent"));
        assert_eq!(
            app.react(Key::Escape, SIZE),
            Some(Next::Switch("ses_parent".into()))
        );
        app.composer.tab = Some(Tab::Shell);
        assert_eq!(app.react(Key::Escape, SIZE), Some(Next::None));
        assert!(app.composer.tab.is_none());
        let mut app = self::app();
        app.transcript.info["agent"] = json!("btw");
        app.react(Key::Down, SIZE);
        assert!(app.composer.tab.is_none());
    }

    #[test]
    fn side_chats_list_btw_children_in_creation_order() {
        let mut app = app();
        app.composer.tab = Some(Tab::SideChats);
        let Some(Op::SideChats { generation, .. }) = due(&mut app) else {
            panic!("expected a side chat read");
        };
        let chat = |id: &str, agent: &str, created: u64| json!({"id": id, "parentID": "ses_palette_keyboard", "agent": agent, "title": format!("Chat {id}"), "time": {"created": created}});
        apply(
            &mut app,
            Outcome::SideChats(
                generation,
                true,
                Ok((
                    vec![
                        chat("ses_y", "btw", 2),
                        chat("ses_x", "btw", 1),
                        chat("ses_z", "explore", 0),
                    ],
                    Some("next".into()),
                )),
            ),
        );
        let lines = side_page(&app);
        let at = |needle: &str| lines.iter().position(|line| line.contains(needle)).unwrap();
        assert!(at("Chat ses_x") < at("Chat ses_y"));
        assert!(at("Chat ses_y") < at("More side chats"));
        assert!(!lines.iter().any(|line| line.contains("ses_z")));
        app.react(Key::Down, SIZE);
        assert_eq!(
            app.react(Key::Enter, SIZE),
            Some(Next::Switch("ses_y".into()))
        );
        assert!(matches!(
            app.react(Key::Ctrl('n'), SIZE),
            Some(Next::Op(Op::SideChats { cursor: Some(cursor), .. })) if cursor == "next"
        ));
        app.react(Key::Up, SIZE);
        app.react(Key::Up, SIZE);
        assert!(app.composer.tab.is_none());
        app.composer.tab = Some(Tab::SideChats);
        let generation = app.composer.side.generation;
        apply(
            &mut app,
            Outcome::SideChats(generation, true, Err("offline".into())),
        );
        assert!(
            side_page(&app)
                .iter()
                .any(|line| line.contains("Unable to load side chats: offline"))
        );
        assert_eq!(app.react(Key::Char('r'), SIZE), Some(Next::None));
        assert!(matches!(
            due(&mut app),
            Some(Op::SideChats { cursor: None, .. })
        ));
    }

    #[test]
    fn recovered_side_chat_page_clears_only_the_current_list_failure() {
        let mut app = side_app(Vec::new());
        app.composer.side.cursor = Some("older".into());
        let older = |app: &mut App| {
            let Some(Next::Op(Op::SideChats { generation, .. })) = app.react(Key::Ctrl('n'), SIZE)
            else {
                panic!("expected a request for older side chats");
            };
            generation
        };
        let failed = older(&mut app);
        apply(
            &mut app,
            Outcome::SideChats(failed, false, Err("session.list timed out".into())),
        );
        let warning = |app: &App| {
            side_page(app)
                .iter()
                .any(|line| line.contains("Unable to load side chats: session.list timed out"))
        };
        assert!(warning(&app));
        let retry = older(&mut app);
        let page = |generation| Outcome::SideChats(generation, false, Ok((Vec::new(), None)));
        apply(&mut app, page(failed));
        assert!(warning(&app));
        apply(&mut app, page(retry));
        assert!(!warning(&app));
    }

    #[test]
    fn a_side_chat_read_dropped_with_its_connection_is_requested_again() {
        let mut app = app();
        app.composer.tab = Some(Tab::SideChats);
        let Some(Op::SideChats { generation, .. }) = due(&mut app) else {
            panic!("expected a side chat read");
        };
        assert_eq!(due(&mut app), None);
        invalidate(&mut app);
        assert!(matches!(due(&mut app), Some(Op::Tasks { .. })));
        let Some(Op::SideChats {
            cursor: None,
            generation: retried,
            ..
        }) = due(&mut app)
        else {
            panic!("expected the side chat read to be requested again");
        };
        assert_ne!(retried, generation);
        apply(
            &mut app,
            Outcome::SideChats(generation, true, Ok((Vec::new(), None))),
        );
        assert!(app.composer.side.loading);
    }

    #[test]
    fn shell_tab_groups_running_then_archived_and_opens_output() {
        let mut app = app();
        let location = app.location.clone();
        let shell = |id: &str, status: &str, started: u64| Shell {
            id: id.into(),
            owner: "ses_palette_keyboard".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            location: Some(location.clone()),
            info: json!({"id": id, "command": format!("echo {id}"), "status": status, "time": {"started": started, "completed": started + 2_000}}),
        };
        app.shells = vec![
            shell("sh_a", "exited", 1_000),
            shell("sh_b", "running", 2_000),
        ];
        app.composer.tab = Some(Tab::Shell);
        let lines = dock(&app, SIZE);
        let running = lines.iter().position(|line| line == "   Running").unwrap();
        assert!(lines[running + 1].starts_with("▌▸ running         echo sh_b"));
        assert_eq!(lines[running + 2], "");
        assert_eq!(lines[running + 3], "   Archived");
        assert!(lines[running + 4].starts_with("   exited          echo sh_a"));
        assert!(lines[running + 4].contains("Main chat"));
        assert!(lines[row_of(&lines, "Side chats")].contains("Shell 1"));
        assert!(lines.iter().any(|line| {
            line.starts_with("   Enter view output   ↑↓ move    ⌃x k kill   Esc close")
        }));
        let grid = testing::grid(&view::session_frame(&app, SIZE, "local", None, 0));
        let (x, y, width, _) = dock_area(&grid);
        let selected = &grid.row(y + running + 1)[x..x + width - 4];
        assert!(
            selected
                .iter()
                .all(|cell| cell.bg == rgb(crate::chrome::SELECTED))
        );
        assert_eq!(selected[0].fg, rgb(ACTIVE));
        assert_eq!(selected[1].fg, rgb(ACTIVE));
        assert!(selected[1].bold);
        assert_eq!(selected[3].fg, rgb(SUCCESS));
        assert_eq!(selected[19].fg, rgb(TEXT));
        assert!(selected[19].bold);
        app.react(Key::Down, SIZE);
        assert_eq!(
            app.react(Key::Enter, SIZE),
            Some(Next::Output("sh_a".into()))
        );
    }

    fn row_of(lines: &[String], needle: &str) -> usize {
        lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} missing from\n{}", lines.join("\n")))
    }

    #[test]
    fn rail_lists_the_session_subagents_and_expands_for_questions() {
        let rail = |app: &App| -> Vec<String> {
            crate::rail::render(app, 50, 50.0, 60)
                .lines
                .into_iter()
                .map(|line| line.text.trim_end().to_owned())
                .collect()
        };
        let mut app = app();
        app.composer.dirty = true;
        settle(&mut app, json!([task("ses_b", "completed", 1)]));
        let lines = rail(&app);
        let header = row_of(&lines, "SUBAGENTS");
        assert!(lines[header].starts_with("│  +  SUBAGENTS"));
        assert!(lines[header].ends_with("0/1 running"));
        assert!(!lines.iter().any(|line| line.contains("Task ses_b")));
        app.rail.toggle_section(crate::rail::Section::Subagents);
        assert!(
            rail(&app)[header + 3..]
                .iter()
                .any(|line| line.contains("◦ Task ses_b") && line.ends_with("1s"))
        );
        app.rail.toggle_section(crate::rail::Section::Subagents);
        let mut pinned = task("ses_d", "completed", 1);
        pinned["pinnedAt"] = json!(10);
        let mut waiting = task("ses_c", "waiting", 2);
        waiting["question"] = json!({"id": "q_1", "text": "Which file?"});
        app.composer.dirty = true;
        settle(
            &mut app,
            json!([task("ses_b", "running", 3), waiting, pinned]),
        );
        let lines = rail(&app);
        let header = row_of(&lines, "SUBAGENTS");
        assert!(lines[header].starts_with("│  −  SUBAGENTS"));
        assert!(lines[header].ends_with("1/3 running · 1 waiting"));
        let body = &lines[header + 2..];
        assert_eq!(body[0].trim_end(), "│");
        assert!(body[1].starts_with("│  Pinned") && body[1].ends_with("1"));
        assert!(body[2].contains("◦ Task ses_d"));
        assert!(body[3].contains("◦ Task ses_b"));
        assert!(body[4].contains("? Task ses_c") && body[4].ends_with("Which file?"));
        let mut other = app;
        other.transcript.info["parentID"] = json!("ses_root");
        other.id = Some("ses_other".into());
        assert!(!rail(&other).iter().any(|line| line.contains("SUBAGENTS")));
    }

    const WIDE: (usize, usize) = (160, 50);
    const ROOMY: (usize, usize) = (144, 46);
    const NARROW: (usize, usize) = (80, 24);
    const SLIM: (usize, usize) = (60, 30);

    fn dock_area(grid: &testing::Grid) -> (usize, usize, usize, usize) {
        let editor = grid.height - 4 - 5;
        let left = grid
            .row(editor + 1)
            .iter()
            .position(|cell| cell.symbol() == "❯")
            .unwrap()
            - 3;
        assert_eq!(grid.row(editor)[left].symbol(), "▌");
        let width = grid.row(editor)[left..]
            .iter()
            .take_while(|cell| cell.bg == rgb(PANEL))
            .count();
        let height = (0..editor)
            .rev()
            .take_while(|&y| {
                [
                    rgb(PANEL),
                    rgb(SELECTED),
                    rgb(crate::chrome::CHROME),
                    rgb(crate::chrome::BAND),
                ]
                .contains(&grid.row(y)[left].bg)
            })
            .count();
        assert!(
            height > 0,
            "no dock above the composer:\n{}",
            grid.rows().join("\n")
        );
        (left, editor - height, width, height)
    }

    fn dock(app: &App, size: (usize, usize)) -> Vec<String> {
        let frame = view::session_frame(app, size, "local", None, 0);
        let grid = testing::grid(&frame);
        let (x, y, width, height) = dock_area(&grid);
        (y..y + height)
            .map(|row| {
                grid.row(row)[x..x + width]
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn columns(line: &str) -> Vec<(usize, usize)> {
        let cells = line.replace(['▌', '▸'], " ").chars().collect::<Vec<_>>();
        let mut found: Vec<(usize, usize)> = Vec::new();
        let mut blanks = 2;
        for (at, cell) in cells.iter().enumerate() {
            if *cell == ' ' {
                blanks += 1;
                continue;
            }
            match found.last_mut() {
                Some(last) if blanks < 2 => last.1 = at + 1,
                _ => found.push((at, at + 1)),
            }
            blanks = 0;
        }
        found
    }

    fn minutes_ago(minutes: u64) -> u64 {
        epoch() - minutes * 60_000 - 30_000
    }

    fn epoch() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    }

    fn project_app() -> App {
        let mut app = app();
        let member = |id: &str, title: &str, state: &str, directory: &str, minutes: u64| {
            json!({
                "sessionID": id, "title": title, "state": state,
                "location": {"directory": directory}, "lastActivity": minutes_ago(minutes),
            })
        };
        let project = crate::projects::Project::parse(&json!({
            "id": "project_dock", "name": "Dock", "active": true, "revision": 1, "settings": {},
            "master": member("ses_palette_keyboard", "Ping check", "running", "/Users/dev/Workspace", 3),
            "members": [
                member(
                    "ses_long",
                    "Switch Antigravity and YCoding providers from ACP to direct calls and verify every route",
                    "running",
                    "/Users/dev/Workspace/Project/ycoding/apps/tui/src/deeply/nested/checkout",
                    125,
                ),
                member("ses_idle", "Idle ping check", "idle", "/Users/dev/Workspace/Project/ycoding", 35),
                member("ses_wait", "Answer the release checklist question", "waiting", "/srv/release", 12),
                member("ses_fail", "Rebuild analytics cells", "failed", "/Users/dev/.local/share/ycoding-bug", 48),
            ],
        }))
        .unwrap();
        let mut state =
            crate::projects::Projects::new(Some("ses_palette_keyboard".into()), epoch());
        state.apply(
            Ok(crate::projects::Snapshot {
                projects: vec![project],
                global: None,
                roots: Vec::new(),
                recipients: Default::default(),
                adopted: false,
            }),
            epoch(),
        );
        state.open_members(crate::project_members::Mode::Members);
        app.inline_projects = Some(Box::new(state));
        app.composer.tab = Some(Tab::Projects);
        app
    }

    fn review_app() -> App {
        let mut app = app();
        let review = |id: &str, owner: &str, payload: Value| {
            crate::decision::Pending::parse(
                crate::decision::Kind::Review,
                "ses_palette_keyboard",
                &json!({"itemID": id, "sessionID": format!("ses_{id}"), "rootSessionID": "ses_palette_keyboard",
                    "sessionTitle": owner, "kind": payload["type"], "reason": "defer_entry", "payload": payload}),
            )
            .unwrap()
        };
        app.decisions = [
            review(
                "rvw_guard",
                "Build agent",
                json!({"type": "guardrail", "action": "Write report"}),
            ),
            review(
                "rvw_read",
                "Release checklist coordinator session",
                json!({"type": "permission", "action": "Read the deployment manifest for every environment", "resources": ["fixture"]}),
            ),
            review(
                "rvw_ask",
                "Docs",
                json!({"type": "question", "text": "Which branch should ship?"}),
            ),
        ]
        .into();
        app.composer.tab = Some(Tab::Review);
        app
    }

    #[test]
    fn review_delete_targets_selected_fresh_item_only() {
        let mut app = review_app();
        app.fresh = true;
        let expected = app.decisions[1].identity.clone();
        assert_eq!(review_key(&mut app, &Key::Down), Some(Next::None));
        assert_eq!(
            review_key(&mut app, &Key::Delete),
            Some(Next::DeleteReview(expected))
        );
        app.fresh = false;
        assert_eq!(review_key(&mut app, &Key::Delete), Some(Next::None));
    }

    fn shell_app() -> App {
        let mut app = app();
        let location = app.location.clone();
        let shell = |id: &str, status: &str, started: u64| Shell {
            id: id.into(),
            owner: "ses_palette_keyboard".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            location: Some(location.clone()),
            info: json!({"id": id, "command": format!("echo {id}"), "status": status, "time": {"started": started, "completed": started + 2_000}}),
        };
        app.shells = vec![
            shell("sh_a", "exited", 1_000),
            shell("sh_b", "running", 2_000),
        ];
        app.composer.tab = Some(Tab::Shell);
        app
    }

    fn side_page(app: &App) -> Vec<String> {
        let page = crate::tool_page::Page::open(crate::tool_page::Kind::SideChats);
        crate::tool_page::frame(app, &page, (140, 42), 0)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect()
    }

    fn side_app(chats: Vec<Value>) -> App {
        let mut app = app();
        app.composer.tab = Some(Tab::SideChats);
        let Some(Op::SideChats { generation, .. }) = due(&mut app) else {
            panic!("expected a side chat read");
        };
        apply(
            &mut app,
            Outcome::SideChats(generation, true, Ok((chats, None))),
        );
        app
    }

    fn subagents_app(tasks: Value) -> App {
        let mut app = app();
        app.react(Key::Down, SIZE);
        settle(&mut app, tasks);
        app
    }

    fn side_chat_record() -> Value {
        json!({"id":"ses_side","parentID":"ses_palette_keyboard","agent":"btw","title":"Voice quality","time":{"created":1}})
    }

    fn open_thread(app: &mut App, messages: Value) {
        let Some(Op::SideThread { chat, generation }) = due(app) else {
            panic!("expected a side chat message read");
        };
        assert_eq!(chat, "ses_side");
        apply(
            app,
            Outcome::SideThread(generation, Ok(messages.as_array().unwrap().clone())),
        );
    }

    fn said(id: &str, text: &str) -> Value {
        json!({"id":id,"type":"user","text":text})
    }

    fn answered(id: &str, text: &str) -> Value {
        json!({"id":id,"type":"assistant","content":[{"type":"text","text":text}]})
    }

    fn row(page: &[String], needle: &str) -> usize {
        page.iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle} is not on the page:\n{}", page.join("\n")))
    }

    #[test]
    fn side_chat_page_shows_the_latest_messages_above_the_box() {
        let mut app = side_app(vec![side_chat_record()]);
        open_thread(
            &mut app,
            json!([
                said("msg_1", "oldest question"),
                answered("msg_2", "oldest answer"),
                said("msg_3", "Can we compare both providers?"),
                answered("msg_4", "Yes, side by side."),
                {"id":"msg_5","type":"synthetic","text":"parent context slice"},
                said("msg_6", "Start with latency."),
            ]),
        );
        let page = side_page(&app);
        let asked = row(&page, "You · Can we compare both providers?");
        let replied = row(&page, "Yes, side by side.");
        let latest = row(&page, "You · Start with latency.");
        assert!(row(&page, "earlier messages") < asked);
        assert!(asked < replied && replied < latest && latest < row(&page, "Reply in this thread"));
        let screen = page.join("\n");
        assert!(
            !screen.contains("oldest question") && !screen.contains("oldest answer"),
            "{screen}"
        );
        assert!(!screen.contains("parent context slice"), "{screen}");
    }

    #[test]
    fn a_side_chat_without_a_title_reads_as_untitled_session() {
        let mut record = side_chat_record();
        record["title"] = json!("New session - 2026-12-26T00:36:25.441Z");
        let mut app = side_app(vec![record]);
        open_thread(&mut app, json!([]));
        let page = side_page(&app).join("\n");
        assert!(page.contains("Untitled Session"), "{page}");
        assert!(!page.contains("New session - "), "{page}");
    }

    #[test]
    fn side_chat_page_says_when_the_chat_has_no_messages() {
        let mut app = side_app(vec![side_chat_record()]);
        assert!(side_page(&app).join("\n").contains("Loading messages"));
        open_thread(&mut app, json!([]));
        let page = side_page(&app);
        assert!(row(&page, "No messages yet") < row(&page, "Reply in this thread"));
    }

    #[test]
    fn side_chat_page_clips_a_long_message() {
        let mut app = side_app(vec![side_chat_record()]);
        open_thread(&mut app, json!([answered("msg_1", &"word ".repeat(2_000))]));
        let page = side_page(&app);
        let wrapped = page.iter().filter(|line| line.contains("word")).count();
        assert!((1..=3).contains(&wrapped), "{wrapped}");
        assert!(page.join("\n").contains('…'));
        row(&page, "Reply in this thread");
    }

    #[test]
    fn side_chat_page_shows_a_sent_message_at_once_and_drops_a_refused_one() {
        let mut app = side_app(vec![side_chat_record()]);
        open_thread(&mut app, json!([]));
        reply_edit(&mut app, "ses_side", &Key::Paste("hello side".into()));
        let Next::Op(op) = reply_send(&mut app, "ses_side") else {
            panic!("expected a send");
        };
        row(&side_page(&app), "You · hello side");
        apply(&mut app, Outcome::Mutated(op, Err("offline".into())));
        let screen = side_page(&app).join("\n");
        assert!(!screen.contains("You · hello side"), "{screen}");
        assert!(screen.contains("Not sent: offline"), "{screen}");
        assert!(screen.contains("hello side"), "{screen}");
    }

    #[test]
    fn signal_structure_child_inspector() {
        let mut app = subagents_app(json!([
            task("ses_a", "completed", 1),
            task("ses_b", "running", 2)
        ]));
        app.draft.insert("parent draft");
        for size in [ROOMY, WIDE, NARROW, ROOMY] {
            let pane = |app: &App| {
                let lines = dock(app, size);
                let top = row_of(&lines, "OUTPUT PREVIEW");
                let at = lines[top].find("OUTPUT PREVIEW").unwrap();
                let left = terminal::cell_width(&lines[top][..at]);
                assert_eq!(left > 3, size == ROOMY, "{size:?}: {}", lines[top]);
                lines[top..]
                    .iter()
                    .take_while(|line| !line.contains("Enter attach"))
                    .map(|line| line.chars().skip(left).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let before = pane(&app);
            assert!(
                before.contains("OUTPUT PREVIEW") && before.contains("Task ses_b"),
                "{before}"
            );
            assert!(
                before.contains("No output reported") && !before.contains("Task ses_a"),
                "{before}"
            );
            assert_eq!(app.react(Key::Down, size), Some(Next::None));
            let after = pane(&app);
            assert!(
                after.contains("Task ses_a") && !after.contains("Task ses_b"),
                "{after}"
            );
            assert_eq!(app.react(Key::Down, size), Some(Next::None));
            assert_eq!(app.draft.text(), "parent draft");
        }
    }

    #[test]
    fn child_preview_keeps_the_selected_roster_row_across_the_split_threshold() {
        let mut app = subagents_app(json!([
            task("ses_a", "completed", 1),
            task("ses_b", "running", 2)
        ]));
        assert_eq!(app.react(Key::Down, SIZE), Some(Next::None));
        app.draft.insert("parent draft");
        for (cols, width, preview_col, roster_end) in
            [(108, 104, 5, 102), (109, 105, 77, 74), (108, 104, 5, 102)]
        {
            let frame = view::frame(&app, (cols, 46));
            let grid = testing::grid(&frame);
            assert_eq!(dock_area(&grid), (2, 11, width, 26));
            let lines = grid.rows();
            let row = row_of(&lines, "· Task ses_a");
            assert_eq!(grid.row(row)[3].symbol(), "▸");
            assert_eq!(
                frame.lines[row].hit,
                Some(terminal::Hit::SubagentTask {
                    id: "ses_a".into(),
                    right: roster_end
                })
            );
            let preview = row_of(&lines, "OUTPUT PREVIEW");
            let (before, _) = lines[preview].split_once("OUTPUT PREVIEW").unwrap();
            assert_eq!(terminal::cell_width(before), preview_col, "{cols} columns");
            assert!(lines[preview + 1].contains("Task ses_a"));
            assert_eq!(app.draft.text(), "parent draft");
        }
    }

    #[test]
    fn signal_child_output_only_routes_the_left_roster() {
        let mut app = subagents_app(json!([
            task("ses_a", "completed", 1),
            task("ses_b", "running", 2)
        ]));
        app.transcript.messages = vec![
            json!({"type":"assistant","id":"a","content":[{"type":"tool","name":"subagent","state":{"status":"completed","structured":{"sessionID":"ses_a"},"content":[{"type":"text","text":"Reference output"}]}}]}),
        ];
        let tap = |app: &mut App, size, row, col| {
            assert_eq!(
                app.react(Key::MouseDown { row, col }, size),
                Some(Next::None)
            );
            app.react(Key::Click { row, col }, size)
        };
        for size in [ROOMY, NARROW] {
            let grid = testing::grid(&view::frame(&app, size));
            let lines = grid.rows();
            let row = row_of(&lines, "· Task ses_a");
            let preview = row_of(&lines, "OUTPUT PREVIEW");
            let col = |row: usize, label: &str| {
                terminal::cell_width(&lines[row][..lines[row].find(label).unwrap()])
            };
            let preview_col = col(preview, "OUTPUT PREVIEW");
            let task_col = col(row, "Task ses_a");
            assert!(!lines.iter().any(|line| line.contains("Reference output")));
            if size == ROOMY {
                assert!(preview_col > task_col);
                assert_eq!(tap(&mut app, size, row, preview_col), Some(Next::None));
                assert_eq!(tap(&mut app, size, row, 115), Some(Next::None));
            }
            assert_eq!(tap(&mut app, size, preview, preview_col), Some(Next::None));
            assert_eq!(app.react(Key::Down, size), Some(Next::None));
            let shown = testing::grid(&view::frame(&app, size)).rows();
            let output = row_of(&shown, "Reference output");
            assert_eq!(tap(&mut app, size, output, preview_col), Some(Next::None));
            assert_eq!(
                tap(&mut app, size, row, task_col),
                Some(Next::Switch("ses_a".into()))
            );
            assert_eq!(app.react(Key::Up, size), Some(Next::None));
        }
    }

    fn dock_states() -> Vec<(&'static str, App)> {
        let mut member = project_app();
        member.react(Key::Down, SIZE);
        member.react(Key::Down, SIZE);
        let mut empty_shell = app();
        empty_shell.composer.tab = Some(Tab::Shell);
        let mut empty_review = app();
        empty_review.composer.tab = Some(Tab::Review);
        vec![
            ("subagents-empty", subagents_app(json!([]))),
            (
                "subagents-populated",
                subagents_app(json!([
                    task("ses_a", "completed", 5),
                    task("ses_b", "running", 3)
                ])),
            ),
            ("review-empty", empty_review),
            ("review-populated", review_app()),
            ("shell-empty", empty_shell),
            ("shell-populated", shell_app()),
            ("projects-master-selected", project_app()),
            ("projects-member-selected", member),
        ]
    }

    #[test]
    fn every_dock_tab_shares_the_subagents_layout() {
        for (size, x, width, height, strip, body) in [
            (ROOMY, 33, 105, 26, 3, 7),
            (WIDE, 36, 83, 26, 3, 7),
            (NARROW, 2, 76, 11, 0, 2),
        ] {
            for (name, app) in dock_states() {
                let grid = testing::grid(&view::session_frame(&app, size, "local", None, 0));
                if size == ROOMY {
                    assert_eq!(view::track(&app, size), 32..140);
                    assert_eq!(view::transcript_columns(&app, size), 35..137);
                }
                assert_eq!(
                    dock_area(&grid),
                    (x, size.1 - 9 - height, width, height),
                    "{name} at {size:?}"
                );
                let lines = dock(&app, size);
                let screen = lines.join("\n");
                let gutter = |line: &str| {
                    let line = line.replace(['▌', '▸'], " ");
                    line.starts_with("   ") && !line.starts_with("    ")
                };
                assert_eq!(lines.len(), height, "{name} height at {size:?}\n{screen}");
                assert!(
                    lines[..strip].iter().all(|line| line.trim().is_empty()),
                    "{name} top padding at {size:?}\n{screen}"
                );
                assert!(
                    gutter(&lines[strip]) && lines[strip].contains("Side chats"),
                    "{name} strip gutter at {size:?}\n{screen}"
                );
                assert!(
                    lines[strip + 1..body]
                        .iter()
                        .all(|line| line.trim().is_empty()),
                    "{name} strip-to-body spacing at {size:?}\n{screen}"
                );
                assert!(
                    gutter(&lines[body]),
                    "{name} body gutter at {size:?}\n{screen}"
                );
                assert!(
                    gutter(&lines[height - 2]) && lines[height - 2].contains("Esc close"),
                    "{name} bottom hint row at {size:?}\n{screen}"
                );
                assert!(
                    lines[height - 1].trim().is_empty()
                        && (size == NARROW || lines[height - 3].trim().is_empty()),
                    "{name} hint row spacing at {size:?}\n{screen}"
                );
                assert!(
                    lines
                        .iter()
                        .filter(|line| !line.trim().is_empty())
                        .all(|line| {
                            let start = if name == "subagents-populated" && size == ROOMY {
                                let preview = 75;
                                gutter(line)
                                    || line.starts_with(&" ".repeat(preview))
                                        && !line.starts_with(&" ".repeat(preview + 1))
                            } else {
                                gutter(line)
                            };
                            start && terminal::cell_width(line) <= width - 4
                        }),
                    "{name} rows leave the gutter at {size:?}\n{screen}"
                );
            }
        }
    }

    #[test]
    fn project_roster_keeps_columns_aligned_for_every_member_state() {
        for (size, wide) in [(WIDE, true), (NARROW, true), (SLIM, false)] {
            for down in [0, 2] {
                let mut app = project_app();
                for _ in 0..down {
                    app.react(Key::Down, size);
                }
                let lines = dock(&app, size);
                let screen = lines.join("\n");
                let header = row_of(&lines, "MEMBERS 4 + MASTER");
                assert_eq!(columns(&lines[header])[0].0, 3, "{size:?}\n{screen}");
                let rows = [
                    "Ping check",
                    "Switch Antigravity",
                    "Idle ping check",
                    "Answer the release",
                    "Rebuild analytics cells",
                ]
                .map(|title| columns(&lines[row_of(&lines, title)]));
                let count = if wide { 5 } else { 3 };
                for (index, row) in rows.iter().enumerate() {
                    assert_eq!(row.len(), count, "row {index} at {size:?}\n{screen}");
                    assert_eq!(row[0].0, 3, "row {index} title at {size:?}\n{screen}");
                }
                for column in 1..count {
                    let edge = |row: &Vec<(usize, usize)>| {
                        if wide && column == 2 {
                            row[column].1
                        } else {
                            row[column].0
                        }
                    };
                    assert!(
                        rows.iter().all(|row| edge(row) == edge(&rows[0])),
                        "column {column} misaligned at {size:?}\n{screen}"
                    );
                }
                let long = &lines[row_of(&lines, "Switch Antigravity")];
                assert!(long.contains("… "), "{size:?}\n{screen}");
                if wide {
                    assert!(long.contains("  …"), "{size:?}\n{screen}");
                }
                let selected = lines
                    .iter()
                    .filter(|line| line.contains('▸'))
                    .collect::<Vec<_>>();
                assert_eq!(selected.len(), 1, "{size:?}\n{screen}");
                assert_eq!(selected[0].chars().position(|cell| cell == '▸'), Some(1));
                assert!(selected[0].contains(if down == 0 {
                    "Ping check"
                } else {
                    "Idle ping check"
                }));
                assert!(
                    lines
                        .iter()
                        .all(|line| !line.contains('[') && !line.contains('(')),
                    "{size:?}\n{screen}"
                );
            }
        }
    }

    #[test]
    fn project_hints_use_the_dock_key_style_and_stay_clickable() {
        let mut app = project_app();
        let lines = dock(&app, WIDE);
        assert_eq!(
            lines[lines.len() - 2],
            "   Enter open   ↑↓ move   a add   n new session   s settings   Esc close"
        );
        app.react(Key::Down, WIDE);
        let lines = dock(&app, ROOMY);
        assert_eq!(
            lines[lines.len() - 2],
            "   Enter open   ↑↓ move   a add   n new session   x remove   D delete   s settings   Esc close"
        );
        for size in [WIDE, NARROW] {
            let lines = dock(&app, size);
            assert_eq!(
                lines[lines.len() - 2],
                "   a add   n new session   x remove   D delete   s settings   Esc close"
            );
        }
        let screen = text(&app, WIDE);
        let row = row_of(&screen, "x remove");
        let offset = screen[row].find("x remove").unwrap();
        let col = terminal::cell_width(&screen[row][..offset]);
        let grid = testing::grid(&view::frame(&app, WIDE));
        assert!(grid.row(row)[col].bold);
        assert!(!grid.row(row)[col + 2].bold);
        assert_eq!(
            app.react(Key::MouseDown { row, col }, WIDE),
            Some(Next::None)
        );
        assert_eq!(app.react(Key::Click { row, col }, WIDE), Some(Next::None));
        assert!(project_confirmation(&app).is_some());
    }

    #[test]
    fn review_rows_share_columns_and_mark_the_selection_in_the_gutter() {
        for (size, count, footer) in [
            (
                WIDE,
                3,
                "   Enter inspect   ↑↓ move   del delete   r refresh   Esc close",
            ),
            (
                NARROW,
                3,
                "   Enter inspect   ↑↓ move   del delete   r refresh   Esc close",
            ),
            (
                SLIM,
                2,
                "   Enter inspect  del delete  r refresh  Esc close",
            ),
        ] {
            let app = review_app();
            let lines = dock(&app, size);
            let screen = lines.join("\n");
            let rows = ["Guardrail review", "Permission req", "Question"]
                .map(|title| columns(&lines[row_of(&lines, title)]));
            for column in 0..count {
                assert!(
                    rows.iter()
                        .all(|row| row.len() == count && row[column].0 == rows[0][column].0),
                    "column {column} misaligned at {size:?}\n{screen}"
                );
            }
            assert_eq!(rows[0][0].0, 3, "{size:?}\n{screen}");
            let selected = &lines[row_of(&lines, "Guardrail review")];
            assert_eq!(selected.chars().position(|cell| cell == '▸'), Some(1));
            assert_eq!(lines[lines.len() - 2], footer);
        }
    }

    #[test]
    fn review_refresh_keeps_populated_rows_in_place_without_shifting() {
        let mut app = review_app();
        let fresh_lines = dock(&app, WIDE);
        let fresh_row = row_of(&fresh_lines, "Guardrail review");

        app.fresh = false;
        let refreshing_lines = dock(&app, WIDE);
        let refreshing_row = row_of(&refreshing_lines, "Guardrail review");
        assert_eq!(refreshing_row, fresh_row);
        assert!(
            refreshing_lines
                .iter()
                .skip(refreshing_row + 1)
                .any(|line| line.contains("Refreshing reviews..."))
        );

        app.decisions.clear();
        let empty_lines = dock(&app, WIDE);
        assert!(
            empty_lines
                .iter()
                .any(|line| line.contains("Refreshing reviews..."))
        );
    }

    #[test]
    fn durations_follow_the_bun_locale() {
        assert_eq!(duration(999), "999ms");
        assert_eq!(duration(61_000), "1m01s");
        assert_eq!(duration(3_660_000), "1h 1m");
        assert_eq!(duration(90_000_000), "1d 1h");
    }

    #[test]
    fn tasks_outcome_and_cache_due_decouple_diagnostics_from_subagent_list() {
        let mut app = app();
        invalidate(&mut app);
        let Some(Op::Tasks {
            parent,
            top,
            generation,
            ..
        }) = due(&mut app)
        else {
            panic!("expected background task list read");
        };
        assert_eq!(cache_due(&mut app), None);
        apply(
            &mut app,
            Outcome::Tasks(
                parent.clone(),
                top,
                generation,
                Ok((
                    json!({
                        "data": [task("ses_child_1", "running", 1)],
                        "summary": {"total": 1, "active": 1},
                        "cursor": {},
                    }),
                    BTreeMap::new(),
                )),
            ),
        );
        assert_eq!(cache_due(&mut app), None);

        app.composer.tab = Some(Tab::Subagents);
        assert_eq!(due(&mut app), None);
        let Some(Op::TaskCache {
            parent: cache_parent,
            ids,
            generation: cache_gen,
        }) = cache_due(&mut app)
        else {
            panic!("expected task cache read once subagents tab is open");
        };
        assert_eq!(cache_parent, parent);
        assert_eq!(ids, vec!["ses_child_1".to_owned()]);
        assert_eq!(cache_gen, generation);
        assert_eq!(cache_due(&mut app), None);

        apply(
            &mut app,
            Outcome::TaskCache(
                cache_parent,
                cache_gen,
                BTreeMap::from([("ses_child_1".into(), 0.75)]),
            ),
        );
        let rendered = dock(&app, WIDE);
        let row = &rendered[row_of(&rendered, "▸ running")];
        assert!(
            row.ends_with("test/test-model · attached · 75% step hit"),
            "{row}"
        );
        assert_eq!(terminal::cell_width(row), 83 - 4);
    }

    #[test]
    fn cache_accounting_worker_rejects_an_unreported_or_out_of_range_step_hit() {
        let mut app = app();
        app.transcript.info =
            json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker"});
        for (reported, ratio, expected) in
            [(true, 0.0, true), (false, 0.0, false), (true, 1.2, false)]
        {
            app.diagnostics = Some(json!({"context":{"total":750,"limit":1000},
                "cache":{"readReported":reported,"writeReported":true,"hitRatio":ratio},
                "tokens":{"cacheRead":0,"cacheWrite":24}}));
            let shown = text(&app, WIDE).join("\n");
            assert_eq!(shown.contains("Step hit"), expected, "{shown}");
            assert!(
                shown.contains("Step write") && shown.contains("24"),
                "{shown}"
            );
        }
    }

    #[compio::test]
    async fn cache_accounting_subagent_refresh_removes_a_previous_hit_when_evidence_disappears() {
        let (client, mut peer) = crate::testing::peer().await;
        let mut app = subagents_app(json!([task("ses_child_1", "running", 1)]));
        for (reported, ratio, expected) in [
            (true, Some(0.75), Some("75% step hit")),
            (false, None, None),
            (true, Some(0.0), Some("0% step hit")),
            (false, Some(0.0), None),
        ] {
            let mut data = json!({"model":{"providerID":"test","id":"test-model"},
                "context":{"total":300,"limit":1000},
                "tokens":{"uncachedInput":100,"output":200,"reasoning":0,"cacheRead":0,"cacheWrite":0},
                "cache":{"eligible":100,"mechanism":"provider-reported","readReported":reported,"writeReported":false}});
            if let Some(ratio) = ratio {
                data["cache"]["hitRatio"] = json!(ratio);
                if ratio > 0.0 {
                    data["tokens"]["uncachedInput"] = json!(25);
                    data["tokens"]["cacheRead"] = json!(75);
                }
            }
            let read = cache_due(&mut app).expect("refresh reads current diagnostics");
            let (outcome, (name, payload)) =
                futures_util::join!(perform(&client, read), peer.answer(json!({"data":data})));
            assert_eq!(name, "session.diagnostics");
            assert_eq!(payload, json!({"params":{"sessionID":"ses_child_1"}}));
            apply(&mut app, outcome);
            let shown = dock(&app, WIDE).join("\n");
            assert!(shown.contains("Task ses_child_1"), "{shown}");
            match expected {
                Some(hit) => assert!(shown.contains(hit), "{shown}"),
                None => assert!(!shown.contains("% step hit"), "{shown}"),
            }
            invalidate(&mut app);
            settle(&mut app, json!([task("ses_child_1", "running", 1)]));
        }
        let _ = client.shutdown().await;
    }

    #[compio::test]
    async fn perform_tasks_returns_without_calling_session_diagnostics() {
        let (client, mut peer) = crate::testing::peer().await;
        let (outcome, (seen, _)) = futures_util::join!(
            perform(
                &client,
                Op::Tasks {
                    parent: "ses_parent".into(),
                    cursor: None,
                    top: true,
                    generation: 3,
                },
            ),
            peer.answer(json!({
                "data": {
                    "data": [{
                        "sessionID": "ses_child_1",
                        "parentID": "ses_parent",
                        "description": "Inspect code",
                        "agent": "explore",
                        "model": {"providerID": "test", "id": "m1"},
                        "background": true,
                        "state": "running",
                        "revision": 1,
                        "time": {"created": 1, "updated": 1}
                    }],
                    "summary": {"total": 1, "active": 1, "running": 1, "waiting": 0},
                    "cursor": {},
                }
            }))
        );
        assert_eq!(seen, "session.subagent.list");
        match outcome {
            Outcome::Tasks(parent, top, generation, Ok((page, cache))) => {
                assert_eq!(parent, "ses_parent");
                assert!(top);
                assert_eq!(generation, 3);
                assert_eq!(page["data"].as_array().map(Vec::len), Some(1));
                assert!(cache.is_empty());
            }
            _ => panic!("expected successful Tasks outcome"),
        }
        let _ = client.shutdown().await;
    }
}
