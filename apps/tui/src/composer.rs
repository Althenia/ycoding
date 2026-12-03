use crate::{
    chrome::{CHROME, ERROR, INFO, SUCCESS, TEXT, WARNING},
    dialog::{PANEL, SUBDUED, style},
    session::App,
    shell::{self, Shell},
    terminal::{self, Editor, Key, Line},
    wire::{self, field},
};
use crossterm::style::{Color, ContentStyle};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::timeout;
use ycoding_client::{Client, Scope};

const STATUS_WIDTH: usize = 16;
const AGENT_WIDTH: usize = 16;
const TITLE_MIN_WIDTH: usize = 8;
const ROW_INSET: usize = 1;
// `session.subagent.list` accepts at most 10 tasks per page.
const PAGE_LIMIT: usize = 10;
const INSET: usize = 3;
const RIGHT: usize = 4;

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
    error: Option<(String, String)>,
    generation: u64,
    cache: BTreeMap<String, f64>,
    recovery: BTreeMap<String, Recovery>,
    locating: Option<String>,
    shell: Option<String>,
    side: Side,
}

pub(crate) struct Page {
    pub parent: String,
    pub tasks: Vec<Value>,
    pub summary: Value,
    older: Option<String>,
    newer: Option<String>,
    pub top: bool,
    offset: usize,
}

#[derive(Clone)]
enum Recovery {
    Sending,
    Sent,
    Failed(String),
}

#[derive(Default)]
struct Side {
    parent: Option<String>,
    chats: Vec<Value>,
    cursor: Option<String>,
    loading: bool,
    error: Option<String>,
    selected: Option<String>,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    Tasks {
        parent: String,
        cursor: Option<String>,
        top: bool,
        generation: u64,
    },
    SideChats {
        parent: String,
        cursor: Option<String>,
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
    SideChats(u64, bool, Result<(Vec<Value>, Option<String>), String>),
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
    RefreshReviews,
    ProjectWrite(Box<crate::projects::Write>),
    ProjectSettings,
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

pub(crate) fn blocked(app: &App) -> bool {
    app.decisions.iter().any(|item| item.blocks_prompt())
}

pub(crate) fn visible(app: &App) -> Option<Tab> {
    app.composer
        .tab
        .filter(|tab| app.id.is_some() && !blocked(app) && tab_list(app).contains(tab))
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

fn parent(app: &App) -> Option<String> {
    field(&app.transcript.info, "parentID")
        .map(str::to_owned)
        .or_else(|| app.id.clone())
}

fn side_chat(app: &App) -> bool {
    field(&app.transcript.info, "agent") == Some("btw")
}

pub(crate) fn worker(app: &App) -> bool {
    field(&app.transcript.info, "parentID").is_some() && !side_chat(app)
}

pub(crate) fn worker_question(app: &App) -> Option<ChildQuestion> {
    if !worker(app) {
        return None;
    }
    child_question(
        app,
        field(&app.transcript.info, "parentID")?,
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
    if question["deferred"] == true {
        return None;
    }
    Some(ChildQuestion {
        target: ChildTarget {
            parent: parent.to_owned(),
            child: child.to_owned(),
            question: field(question, "id")?.to_owned(),
        },
        agent: field(task, "agent")?.to_owned(),
        text: field(question, "text")?.to_owned(),
    })
}

pub(crate) fn parent_question(app: &App) -> Option<ChildQuestion> {
    let parent = app.id.as_deref()?;
    let entries = entries(app);
    std::iter::once(selected(app, &entries))
        .flatten()
        .chain(entries.iter())
        .find_map(|entry| child_question(app, parent, entry.id))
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
    if page.parent != field(&app.transcript.info, "parentID")? || page.tasks.is_empty() {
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
            let waiting = task["state"] == "waiting" && field(&task["question"], "text").is_some();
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
                "Context",
                format!("{} / {}{percent}", count(total), count(limit)),
            ));
        }
        if let Some(speed) = worker_speed(app) {
            values.push(("Speed", speed));
        }
        if let Some(hit) = diagnostics["cache"]["hitRatio"]
            .as_f64()
            .filter(|value| value.is_finite())
        {
            values.push(("Cache hit", format!("{:.0}%", hit * 100.0)));
        }
        for (label, reported, key) in [
            ("Reads", "readReported", "cacheRead"),
            ("Writes", "writeReported", "cacheWrite"),
        ] {
            if diagnostics["cache"][reported] == true
                && let Some(value) = diagnostics["tokens"][key].as_u64()
            {
                values.push((label, count(value)));
            }
        }
    }
    if let Some(cost) = app
        .usage_summary()
        .and_then(|summary| summary["cost"].as_f64())
    {
        values.push(("Est. cost", format!("${cost:.2}")));
    }
    if values.is_empty() {
        return Vec::new();
    }
    let width = width.max(1);
    let mut groups: Vec<Vec<(&str, String, usize)>> = Vec::new();
    for (label, value) in values {
        let column = terminal::cell_width(label)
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
            } else {
                Next::None
            });
        }
        _ => {}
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
        _ => Next::None,
    }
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
    let next = match key {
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

fn side_key(app: &mut App, key: &Key) -> Option<Next> {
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

pub(crate) fn invalidate(app: &mut App) {
    let state = &mut app.composer;
    state.generation += 1;
    state.loading = false;
    state.dirty = true;
    state.error = None;
    state.locating = None;
    if state.side.loading {
        state.side.parent = None;
        state.side.loading = false;
        state.side.generation += 1;
    }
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
    None
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) {
    match outcome {
        Outcome::Tasks(_, _, generation, _) if generation != app.composer.generation => {}
        Outcome::Tasks(parent, top, _, result) => {
            app.composer.loading = false;
            if Some(&parent) != self::parent(app).as_ref() {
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
                tasks: tasks.into_iter().take(PAGE_LIMIT).collect(),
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
            app.refresh_child_answer();
            if app.id.as_deref() == Some(parent.as_str()) {
                app.subagents = app
                    .composer
                    .page
                    .as_ref()
                    .and_then(|page| page.summary["active"].as_u64())
                    .unwrap_or(0) as usize;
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
        Outcome::Mutated(op, result) => {
            if let (Op::Recover { item, .. }, recovery) = (&op, &result) {
                app.composer.recovery.insert(
                    item.clone(),
                    match recovery {
                        Ok(()) => Recovery::Sent,
                        Err(error) => Recovery::Failed(error.clone()),
                    },
                );
            }
            match result {
                Ok(()) => app.composer.dirty = true,
                Err(error) if matches!(op, Op::Pin { .. }) => {
                    crate::actions::toast(app, crate::actions::Variant::Error, None, error, 5000)
                }
                Err(_) => {}
            }
        }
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
                Ok(mut value) => {
                    let page = value["data"].take();
                    let cache = cache(client, &page).await;
                    Ok((page, cache))
                }
                Err(error) => Err(error),
            };
            Outcome::Tasks(parent.clone(), top, generation, result)
        }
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

async fn cache(client: &Client, page: &Value) -> BTreeMap<String, f64> {
    let ids = page["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|task| field(task, "sessionID"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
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
            let ratio = result.ok()?["data"]["cache"]["hitRatio"].as_f64()?;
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
    matches!(
        state,
        "starting" | "running" | "waiting" | "cancelling" | "supervising"
    )
}

fn cancellable(state: &str) -> bool {
    matches!(state, "starting" | "running" | "waiting" | "supervising")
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

fn on(spans: Spans, bg: Color) -> Spans {
    spans
        .into_iter()
        .map(|(mut style, text)| {
            style.background_color = Some(bg);
            (style, text)
        })
        .collect()
}

fn fill(mut spans: Spans, width: usize, bg: Color) -> Spans {
    let used = spans
        .iter()
        .map(|(_, text)| terminal::cell_width(text))
        .sum::<usize>();
    spans.push((
        style(TEXT, bg, false),
        " ".repeat(width.saturating_sub(used)),
    ));
    spans
}

pub(crate) fn panel(
    app: &App,
    width: usize,
    height: usize,
    now: u64,
) -> (Vec<Line>, Option<(u16, u16)>) {
    let Some(tab) = visible(app) else {
        return (Vec::new(), None);
    };
    if tab == Tab::Projects {
        let Some(state) = project_state(app) else {
            return (Vec::new(), None);
        };
        let Some((project, pane)) = state.project_ref().zip(state.pane.as_ref()) else {
            return (Vec::new(), None);
        };
        let view = crate::project_members::View {
            project,
            choices: &state.choices,
            current: app.id.as_deref(),
            busy: state.busy.is_some(),
        };
        let available = height.saturating_sub(15).clamp(3, 16);
        let requested = if pane.mode == crate::project_members::Mode::Members {
            project.members.len() + 3
        } else {
            available
        };
        let mut lines = vec![crate::chrome::line(tabs(app, tab), width, PANEL)];
        let frame = pane.render_inline(&view, width, available.min(requested), state.at(now));
        lines.extend(frame.lines);
        return (lines, frame.cursor.map(|(column, row)| (column, row + 1)));
    }
    let inner = width.saturating_sub(INSET + RIGHT);
    let viewport = height.saturating_sub(16).clamp(1, 16);
    let top = if height <= 24 { 1 } else { 2 };
    if tab == Tab::Review {
        return (review_panel(app, width, viewport), None);
    }
    let mut rows: Vec<Spans> = vec![Vec::new(); 3];
    let mut tasks = BTreeMap::new();
    rows.push(tabs(app, tab));
    rows.push(Vec::new());
    let answer = app.keymap.display(ANSWER);
    let pin = app.keymap.display("session_task_pin_toggle");
    let hints = match tab {
        Tab::Projects => unreachable!("project panel returned above"),
        Tab::Review => unreachable!("review panel returned above"),
        Tab::Subagents => {
            let (body, hints, task_rows) = subagents(app, inner, now, &answer, &pin);
            let offset = scroll_offset(body.0.len(), body.1, viewport, top);
            for (row, id) in task_rows {
                if let Some(row) = (row + top)
                    .checked_sub(offset)
                    .filter(|row| *row < viewport)
                {
                    tasks.insert(rows.len() + row, id);
                }
            }
            rows.extend(scrolled(body, viewport, top));
            rows.push(Vec::new());
            rows.push(vec![text(
                "c inclusive task cost details · totals include descendants",
                SUBDUED,
            )]);
            hints
        }
        Tab::Shell => {
            let (body, hints) = shells(app, inner, now);
            rows.extend(scrolled(body, viewport, top));
            hints
        }
        Tab::SideChats => {
            rows.extend(vec![Vec::new(); 2]);
            rows.extend(side_chats(app, inner));
            vec![
                ("Enter", "open", 3),
                ("↑↓", "move", 3),
                ("n", "new side chat", 3),
                ("Esc", "close", 0),
            ]
        }
    };
    rows.push(Vec::new());
    if !hints.is_empty() {
        rows.push(
            hints
                .into_iter()
                .flat_map(|(label, shortcut, after)| {
                    [
                        bold(label, TEXT),
                        gap(1),
                        text(shortcut, SUBDUED),
                        gap(after),
                    ]
                })
                .collect(),
        );
    }
    rows.push(Vec::new());
    let lines = rows
        .into_iter()
        .enumerate()
        .map(|(index, spans)| {
            let mut line = vec![gap(INSET)];
            line.extend(spans);
            let line = crate::chrome::line(line, width, PANEL);
            if let Some(id) = tasks.remove(&index) {
                line.action(terminal::Hit::Toggle {
                    target: "subagent-task".into(),
                    message: id,
                    part: String::new(),
                })
            } else {
                line
            }
        })
        .collect();
    (lines, None)
}

fn review_panel(app: &App, width: usize, viewport: usize) -> Vec<Line> {
    let line = |mut spans: Spans| {
        spans.insert(0, gap(INSET));
        crate::chrome::line(spans, width, PANEL)
    };
    let mut lines = vec![line(tabs(app, Tab::Review))];
    let rows: Vec<_> = app.decisions.iter().filter(|row| row.is_review()).collect();
    let selected = review_index(app, &rows);
    if !app.fresh {
        let notice = if app.notice.is_empty() || !app.danger {
            "Refreshing reviews..."
        } else {
            &app.notice
        };
        lines.push(line(vec![text(terminal::safe(notice), WARNING)]));
    } else if rows.is_empty() {
        lines.push(line(vec![text("No deferred reviews", SUBDUED)]));
    }
    for (index, request) in rows
        .iter()
        .enumerate()
        .skip(scroll_offset(rows.len(), selected, viewport, 0))
        .take(viewport)
    {
        let active = index == selected;
        let (owner, summary) = request.review_preview();
        let summary = terminal::safe(summary)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let max_title = width.saturating_sub(INSET + 7) / 3;
        let title = terminal::trim_cells(&terminal::safe(&request.title), max_title);
        let owner = terminal::trim_cells(&terminal::safe(owner), max_title.min(20));
        let mut spans = vec![
            bold(if active { "> " } else { "  " }, SUCCESS),
            bold(title, if active { SUCCESS } else { TEXT }),
        ];
        spans.extend([gap(2), text(owner, SUBDUED), gap(2), text(summary, TEXT)]);
        let row = line(spans);
        lines.push(match request.review_key().filter(|_| app.fresh) {
            Some((item, owner)) => row.action(terminal::Hit::Toggle {
                target: "review-item".into(),
                message: item.into(),
                part: owner.into(),
            }),
            None => row,
        });
    }
    lines.push(line(vec![text(
        "Up/Down select  Enter inspect  r refresh  Esc close",
        SUBDUED,
    )]));
    lines
}

fn scrolled((body, focus): (Vec<Spans>, usize), viewport: usize, top: usize) -> Vec<Spans> {
    let offset = scroll_offset(body.len(), focus, viewport, top);
    let mut content = vec![Vec::new(); top];
    content.extend(body);
    let mut shown = content
        .into_iter()
        .skip(offset)
        .take(viewport)
        .collect::<Vec<_>>();
    shown.resize(viewport, Vec::new());
    shown
}

fn scroll_offset(rows: usize, focus: usize, viewport: usize, top: usize) -> usize {
    (top + focus)
        .saturating_sub(viewport / 2)
        .min((top + rows).saturating_sub(viewport))
}

pub(crate) fn running(app: &App) -> usize {
    app.shells
        .iter()
        .filter(|shell| shell.status() == "running")
        .count()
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
            bold(label, SUCCESS)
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
                spans.push(gap(1));
                spans.push(text(running(app).to_string(), INFO));
            }
            Tab::Projects | Tab::SideChats => {}
        }
    }
    spans
}

type Hints<'a> = Vec<(&'a str, &'static str, usize)>;
type TaskRows = Vec<(usize, String)>;

fn subagents<'a>(
    app: &App,
    width: usize,
    now: u64,
    answer: &'a str,
    pin: &'a str,
) -> ((Vec<Spans>, usize), Hints<'a>, TaskRows) {
    let entries = entries(app);
    let parent = parent(app);
    let page = app
        .composer
        .page
        .as_ref()
        .filter(|page| Some(&page.parent) == parent.as_ref());
    let (older, newer) = page.map_or((false, false), |page| {
        (page.older.is_some(), page.newer.is_some())
    });
    let index = selected_index(app, &entries);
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
    let mut hints = Vec::new();
    if let Some(entry) = entries.get(index) {
        hints.push(("Enter", "attach", 3));
        hints.push(("↑↓", "move", 3));
        if cancellable(entry.state) {
            hints.push(("⌃x k", "cancel", 4));
        }
        if !pin.is_empty() {
            hints.push((pin, if entry.pinned { "unpin" } else { "pin" }, 3));
        }
        if !answer.is_empty() && matches!(picker_answer(app), Some(Next::Answer(_))) {
            hints.insert(1, (answer, "answer", 3));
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
    if !entries.is_empty() || older || newer {
        hints.push(("Esc", "close", 0));
    }
    ((rows, focus), hints, task_rows)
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
    let status = if entry.recovery.is_some() {
        "stopped"
    } else {
        match entry.state {
            "waiting" => "? awaiting",
            state => state,
        }
    };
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
    let agent = terminal::trim_cells(field(entry.task, "agent").unwrap_or_default(), AGENT_WIDTH);
    let metadata = metadata(app, entry, width, now);
    let room = width
        .saturating_sub(ROW_INSET + STATUS_WIDTH)
        .saturating_sub(terminal::cell_width(&agent) + terminal::cell_width(&metadata));
    let title = format!("· {}", field(entry.task, "description").unwrap_or_default());
    let title = terminal::trim_cells(&terminal::safe(&title), room.saturating_sub(4));
    let agent_color = if chosen || current { INFO } else { TEXT };
    let mut spans = vec![
        text(clip(status, STATUS_WIDTH), status_color),
        gap(STATUS_WIDTH.saturating_sub(terminal::cell_width(status))),
        (style(agent_color, PANEL, chosen), agent),
        gap(2),
    ];
    let used = terminal::cell_width(&title);
    spans.push(text(title, SUBDUED));
    spans.push(gap(room.saturating_sub(2 + used)));
    spans.push(text(metadata, SUBDUED));
    fill(spans, width, PANEL)
}

fn metadata(app: &App, entry: &Entry, width: usize, now: u64) -> String {
    let budget = width.saturating_sub(ROW_INSET + STATUS_WIDTH + AGENT_WIDTH + TITLE_MIN_WIDTH + 4);
    let model = &entry.task["model"];
    let model = field(model, "providerID")
        .zip(field(model, "id"))
        .map(|(provider, id)| {
            let variant = field(model, "variant").map_or_else(String::new, |v| format!("#{v}"));
            format!("{provider}/{id}{variant}")
        });
    let cache = app.composer.cache.get(entry.id).map_or_else(
        || "—".to_owned(),
        |ratio| format!("{}% hit", (ratio * 100.0).round() as i64),
    );
    let created = entry.task["time"]["created"].as_u64();
    let end = if active(entry.state) {
        now
    } else {
        entry.task["time"]["updated"].as_u64().unwrap_or(now)
    };
    let elapsed = created.map(|created| duration(end.saturating_sub(created)));
    let status = (entry.state == "running").then(|| "attached".to_owned());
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

fn shells(app: &App, width: usize, now: u64) -> ((Vec<Spans>, usize), Hints<'_>) {
    let shells = shell_order(&app.shells);
    if shells.is_empty() {
        return (
            (vec![vec![text(" No shell commands", SUBDUED)]], 0),
            Vec::new(),
        );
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
    let mut hints = vec![("Enter", "view output", 3), ("↑↓", "move", 4)];
    if shells[chosen].status() == "running" {
        hints.push(("⌃x k", "kill", 3));
    }
    hints.push(("Esc", "close", 0));
    ((rows, focus), hints)
}

fn shell_row(shell: &Shell, chosen: bool, width: usize, now: u64) -> Spans {
    let owner_width = (width / 4).clamp(12, 32);
    let elapsed = shell::elapsed(&shell.info, now);
    let status = shell.status();
    let status_color = match status {
        "running" | "exited" => SUCCESS,
        "timeout" => WARNING,
        _ => ERROR,
    };
    let (status_color, command_color, detail_color) = if chosen {
        (CHROME, CHROME, CHROME)
    } else {
        (status_color, TEXT, SUBDUED)
    };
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
    let spans = vec![
        text(terminal::trim_cells(status, STATUS_WIDTH), status_color),
        gap(STATUS_WIDTH.saturating_sub(terminal::cell_width(status).min(STATUS_WIDTH))),
        (style(command_color, PANEL, chosen), command.clone()),
        gap(command_box.saturating_sub(terminal::cell_width(&command))),
        text(owner.clone(), detail_color),
        gap(owner_width.saturating_sub(terminal::cell_width(&owner))),
        text(elapsed, detail_color),
    ];
    let bg = if chosen { INFO } else { PANEL };
    on(fill(spans, width, bg), bg)
}

fn side_chats(app: &App, width: usize) -> Vec<Spans> {
    let side = &app.composer.side;
    let chats = side_entries(app);
    let mut rows = vec![vec![text(
        if app.drafting.creating {
            " Opening side chat…"
        } else {
            "+ New side chat"
        },
        TEXT,
    )]];
    if let Some(error) = &side.error {
        rows.push(vec![
            text(
                format!(" Unable to load side chats: {}", terminal::safe(error)),
                ERROR,
            ),
            gap(1),
            text("Retry", TEXT),
        ]);
    }
    if side.loading && chats.is_empty() {
        rows.push(vec![text(" Loading side chats…", SUBDUED)]);
    }
    if !side.loading && side.error.is_none() && chats.is_empty() {
        rows.push(vec![text(" No side chats", SUBDUED)]);
    }
    let index = side_index(app, &chats);
    for (at, id) in chats.iter().enumerate() {
        let chosen = at == index;
        let title = side
            .chats
            .iter()
            .find(|chat| field(chat, "id") == Some(id))
            .and_then(|chat| field(chat, "title"))
            .unwrap_or_default();
        let label = format!(
            "{}{}",
            if chosen { "> " } else { "  " },
            terminal::safe(title)
        );
        let color = if chosen || app.id.as_ref() == Some(id) {
            INFO
        } else {
            TEXT
        };
        rows.push(vec![text(
            terminal::trim_cells(&label, width.saturating_sub(1)),
            color,
        )]);
    }
    if side.cursor.is_some() {
        rows.push(vec![text(
            if side.loading {
                " Loading older side chats…"
            } else {
                " + More side chats"
            },
            TEXT,
        )]);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        testing::{compare, encode, fixture},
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
        assert_eq!(row_index, 4);
        assert!(rendered.lines[row_index - 1].text.trim().is_empty());
        assert!(rendered.lines[row_index + 1].text.trim().is_empty());
        let mut display =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        display
            .draw(|target| terminal::render_screen(target, &rendered, true))
            .unwrap();
        let buffer = display.backend().buffer();
        for y in [row_index - 1, row_index + 1] {
            assert!((0..120).all(|x| buffer.cell((x, y as u16)).unwrap().symbol() == " "));
        }
        let line = rendered
            .lines
            .iter()
            .find(|line| line.text.contains("▸ worker"))
            .unwrap();
        let cells = terminal::cells(line, 120);
        assert_eq!(cells[3].1, "◦");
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
        let cache = labels.find("Cache hit").unwrap();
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
        let mut display =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(32, 24)).unwrap();
        display
            .draw(|target| terminal::render_screen(target, &frame, true))
            .unwrap();
        let buffer = display.backend().buffer();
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
    fn child_economics_compacts_large_token_counts() {
        let mut app = app();
        app.transcript.info = json!({"id":"ses_palette_keyboard","parentID":"ses_parent","agent":"worker","cost":1.25});
        app.usage = Some(json!({"cost":1.25}));
        app.diagnostics = Some(
            json!({"context":{"total":500000,"limit":1500000,"percent":33},"cache":{"readReported":true,"writeReported":true},"tokens":{"cacheRead":12500,"cacheWrite":999}}),
        );
        let text = economics(&app, 189)
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for value in ["500k / 1.5M", "12.5k", "999", "$1.25"] {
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
        app.usage = Some(json!({"cost":1.25}));
        app.diagnostics = Some(
            json!({"context":{"total":120,"limit":1000,"percent":12},"cache":{"hitRatio":0.5,"readReported":true,"writeReported":true},"tokens":{"cacheRead":60,"cacheWrite":10}}),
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
            "Cache hit",
            "50%",
            "Reads",
            "60",
            "Writes",
            "10",
            "Est. cost",
            "$1.25",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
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
                    .find_map(|(row, line)| line.text.find("Task ses_child").map(|col| (row, col)))
                    .unwrap();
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
                &json!({"itemID":"rvw_report","sessionID":"ses_team_child","rootSessionID":"ses_palette_keyboard","sessionTitle":"Build agent","kind":"guardrail","reason":"defer_entry","payload":{"type":"guardrail","action":"Write report","hardReview":true}}),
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
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
        let frame = view::session_frame(app, size, "local", None, &hints, 0);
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
            compare(
                &name,
                &fixture(&format!("{name}.panel")),
                &render(app, size),
            )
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
        let Some(Op::SideChats {
            generation, cursor, ..
        }) = due(&mut app)
        else {
            panic!("expected a side chat read");
        };
        assert_eq!(cursor, None);
        assert!(
            side_chats(&app, 100)
                .iter()
                .any(|row| row.iter().any(|(_, text)| text == " Loading side chats…"))
        );
        apply(
            &mut app,
            Outcome::SideChats(generation, true, Ok((Vec::new(), None))),
        );
        failures.extend(check("subagents-right2", &app, SIZE));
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
        let lines = text(&app, SIZE);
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
        assert_eq!(app.react(Key::Ctrl('p'), SIZE), Some(Next::None));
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
        let lines = text(&app, SIZE);
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("   stopped         explore"))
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
        let lines = text(&app, SIZE);
        let first = lines
            .iter()
            .position(|line| line == "   > Chat ses_x")
            .unwrap();
        assert_eq!(lines[first + 1], "     Chat ses_y");
        assert_eq!(lines[first + 2], "    + More side chats");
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
            text(&app, SIZE)
                .iter()
                .any(|line| line.contains(" Unable to load side chats: offline Retry"))
        );
        assert_eq!(app.react(Key::Char('r'), SIZE), Some(Next::None));
        assert!(matches!(
            due(&mut app),
            Some(Op::SideChats { cursor: None, .. })
        ));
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
            label: "Main chat".into(),
            location: location.clone(),
            info: json!({"id": id, "command": format!("echo {id}"), "status": status, "time": {"started": started, "completed": started + 2_000}}),
        };
        app.shells = vec![
            shell("sh_a", "exited", 1_000),
            shell("sh_b", "running", 2_000),
        ];
        app.composer.tab = Some(Tab::Shell);
        let lines = text(&app, SIZE);
        let running = lines.iter().position(|line| line == "   Running").unwrap();
        assert!(lines[running + 1].starts_with("   running         echo sh_b"));
        assert_eq!(lines[running + 2], "");
        assert_eq!(lines[running + 3], "   Archived");
        assert!(lines[running + 4].starts_with("   exited          echo sh_a"));
        assert!(lines[running + 4].contains("Main chat"));
        assert!(lines[row_of(&lines, "Side chats")].contains("Shell 1"));
        assert!(lines.iter().any(|line| {
            line.starts_with("   Enter view output   ↑↓ move    ⌃x k kill   Esc close")
        }));
        let styles = render(&app, SIZE)
            .lines()
            .nth(2 * (running + 1) + 2)
            .unwrap()
            .to_owned();
        assert!(styles.contains("0f1115/79b8ff"), "{styles}");
        app.react(Key::Down, SIZE);
        assert_eq!(
            app.react(Key::Enter, SIZE),
            Some(Next::Output("sh_a".into()))
        );
    }

    fn row_of(lines: &[String], needle: &str) -> usize {
        lines.iter().position(|line| line.contains(needle)).unwrap()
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

    #[test]
    fn durations_follow_the_bun_locale() {
        assert_eq!(duration(999), "999ms");
        assert_eq!(duration(61_000), "1m01s");
        assert_eq!(duration(3_660_000), "1h 1m");
        assert_eq!(duration(90_000_000), "1d 1h");
    }
}
