use crate::{message::display, terminal, wire::field};
use serde_json::Value;
use std::collections::BTreeSet;

pub(crate) const BOARD_MIN_WIDTH: usize = 120;
pub(crate) const GUTTER: usize = 4;
pub(crate) const LANES: usize = 4;
pub(crate) const COLUMNS: usize = LANES + 1;
pub(crate) const LANE_MIN: usize = 24;
pub(crate) const SAVED_LANE_MIN: usize = 20;
pub(crate) const LANE_MAX: usize = 52;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Focus,
    Board,
    Timeline,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Folio,
    Prompt(String),
    Agent(String),
    Child(String, String),
    Diff(String),
    Shell(String),
    Gate(crate::decision::Identity),
    Saved(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Saved {
    Scenario(crate::answer::SavedScenario),
    Document(crate::files::FileRef),
    File {
        path: String,
        additions: u64,
        deletions: u64,
    },
}

impl Key {
    pub(crate) fn unit(&self) -> Option<&str> {
        match self {
            Self::Folio | Self::Gate(_) | Self::Saved(_) => None,
            Self::Prompt(unit)
            | Self::Agent(unit)
            | Self::Child(unit, _)
            | Self::Diff(unit)
            | Self::Shell(unit) => Some(unit),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    pub view: View,
    pub focus: Option<Key>,
    pub unit: Option<String>,
    pub pinned: bool,
    pub from_board: bool,
    pub composing: bool,
    pub parked: bool,
    pub event: Option<crate::river::Point>,
    pub top: Option<crate::river::Point>,
    pub card: Option<Box<crate::atelier::Intent>>,
    pub saved: Option<Box<Saved>>,
    pub collapsed: [bool; LANES],
    pub classic: bool,
    pub column: usize,
}

impl State {
    pub(crate) fn lane_collapsed(&self, lane: usize) -> bool {
        self.collapsed.get(lane).copied().unwrap_or(false)
    }

    pub(crate) fn toggle_lane(&mut self, lane: usize) -> bool {
        let Some(slot) = self.collapsed.get_mut(lane) else {
            return false;
        };
        *slot = !*slot;
        *slot
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub id: String,
    pub start: usize,
    pub end: usize,
    pub prompt: bool,
}

pub(crate) fn spans(messages: &[&Value]) -> Vec<Span> {
    let mut result: Vec<Span> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let id = field(message, "id").unwrap_or_default();
        if message["type"] == "user" || result.is_empty() {
            result.push(Span {
                id: id.into(),
                start: index,
                end: index + 1,
                prompt: message["type"] == "user",
            });
        } else if let Some(last) = result.last_mut() {
            last.end = index + 1;
        }
    }
    result.retain(|span| {
        let rows = &messages[span.start..span.end];
        span.prompt
            || rows.iter().any(|message| {
                message["type"] != "compaction"
                    && (!matches!(field(message, "type"), Some("system" | "synthetic"))
                        || !crate::message::internal(message))
            })
    });
    result
}

fn final_text(messages: &[&Value], span: &Span) -> Option<(usize, usize)> {
    (span.start..span.end).rev().find_map(|index| {
        let message = messages[index];
        (message["type"] == "assistant")
            .then(|| {
                message["content"].as_array().and_then(|parts| {
                    parts.iter().rposition(|part| {
                        part["type"] == "text"
                            && part["hidden"] != true
                            && !field(part, "text").unwrap_or_default().trim().is_empty()
                    })
                })
            })
            .flatten()
            .map(|part| (index, part))
    })
}

#[derive(Debug, PartialEq)]
pub(crate) struct Live {
    pub started: Option<u64>,
    pub steps: usize,
    pub current: String,
}

fn target(input: &Value) -> Option<String> {
    [
        "filePath",
        "path",
        "file_path",
        "command",
        "pattern",
        "query",
        "url",
    ]
    .into_iter()
    .find_map(|key| field(input, key).filter(|value| !value.trim().is_empty()))
    .map(|value| {
        let first = value.lines().next().unwrap_or_default();
        crate::message::worktree_summary(&terminal::safe(first))
    })
}

pub(crate) fn activity(part: &Value) -> String {
    match field(part, "type") {
        Some("reasoning") => "Thinking".into(),
        Some("text") => "Writing the answer".into(),
        Some("tool") => {
            if let Some(summary) = crate::video::summary(part) {
                return summary.lines().next().unwrap_or("Video").into();
            }
            if crate::attachment::image_tool(part) {
                if let Some(route) = crate::attachment::image_route(&part["state"]) {
                    return route.to_owned();
                }
                return crate::attachment::image_calls(part, "", "")
                    .find(|call| call.state["status"] == "running")
                    .map_or_else(
                        || {
                            if part["name"] == "execute" {
                                "Code Mode".into()
                            } else {
                                "Preparing image".into()
                            }
                        },
                        |call| call.label(),
                    );
            }
            let name = field(part, "name").unwrap_or("tool");
            let input = &part["state"]["input"];
            let verb = match display(name) {
                "read" => "Reading",
                "edit" | "patch" => "Editing",
                "write" => "Writing",
                "shell" => "Running",
                "grep" | "glob" | "websearch" => "Searching",
                "webfetch" => "Fetching",
                "subagent" => {
                    return format!(
                        "Delegating to {}",
                        terminal::safe(
                            field(input, "agent")
                                .or(field(input, "subagent_type"))
                                .unwrap_or("a subagent")
                        )
                    );
                }
                "question" => return "Waiting for your answer".into(),
                _ => return format!("Using {}", terminal::safe(name)),
            };
            match target(input) {
                Some(target) => format!("{verb} {target}"),
                None => verb.into(),
            }
        }
        _ => "Working".into(),
    }
}

pub(crate) fn live(messages: &[&Value]) -> Option<Live> {
    let start = messages
        .iter()
        .rposition(|message| message["type"] == "user")
        .unwrap_or(0);
    let unit = &messages[start..];
    let first = unit.first()?;
    let current = unit
        .iter()
        .rev()
        .filter(|message| message["type"] == "assistant")
        .find_map(|message| message["content"].as_array().and_then(|parts| parts.last()))
        .map_or_else(|| "Waiting for the model".to_owned(), activity);
    Some(Live {
        started: first["time"]["created"].as_u64(),
        steps: unit
            .iter()
            .filter(|message| message["type"] == "assistant")
            .count(),
        current,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Running,
    Waiting,
    Done,
    Failed,
    Interrupted,
    NoReply,
    Unsent,
}

impl Outcome {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::NoReply => "no reply",
            Self::Unsent => "waiting to send",
        }
    }

    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Running => "●",
            Self::Waiting => "!",
            Self::Done => "✓",
            Self::Failed => "✗",
            Self::Interrupted => "◌",
            Self::NoReply | Self::Unsent => "○",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Child {
    pub message: String,
    pub started: Option<u64>,
    pub ended: Option<u64>,
    pub session: String,
    pub agent: String,
    pub description: String,
    pub model: Option<String>,
    pub state: String,
    pub result: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FileChange {
    pub message: String,
    final_placement: bool,
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    pub hunk: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Step {
    pub message: String,
    pub name: String,
    pub target: Option<String>,
    pub status: String,
    pub duration: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShellRun {
    pub command: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Image {
    pub digest: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Unit {
    pub id: String,
    pub number: usize,
    pub title: Option<String>,
    pub files: Vec<String>,
    pub image: Option<Image>,
    pub outcome: Outcome,
    pub reason: Option<String>,
    pub steps: usize,
    pub tools: usize,
    pub started: Option<u64>,
    pub ended: Option<u64>,
    pub answer: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub activity: Option<String>,
    pub children: Vec<Child>,
    pub changes: Vec<FileChange>,
    pub shells: Vec<ShellRun>,
    pub outcomes: Vec<Step>,
    pub events: Vec<Event>,
}

impl Unit {
    pub(crate) fn event_change(&self, event: &Event) -> Option<&FileChange> {
        if event.kind != EventKind::Artifact || event.status != "completed" {
            return None;
        }
        self.changes
            .iter()
            .filter(|change| {
                change.path == event.label
                    && (change.message == event.message || change.final_placement)
            })
            .min_by_key(|change| change.message != event.message)
    }

    pub(crate) fn preview(&self) -> &str {
        self.reason
            .as_deref()
            .or(self.activity.as_deref())
            .or(self.answer.as_deref())
            .unwrap_or(self.outcome.word())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GateInput {
    pub id: crate::decision::Identity,
    pub session: String,
    pub kind: String,
    pub title: String,
    pub detail: Vec<(String, String)>,
    pub actions: Vec<String>,
}

pub(crate) struct Input<'a> {
    pub messages: &'a [Value],
    pub tasks: &'a [Value],
    pub changes: &'a [Value],
    pub gates: Vec<GateInput>,
    pub session: &'a str,
    pub running: bool,
    pub older: bool,
}

fn first_line(text: &str) -> Option<String> {
    if let Some(headline) = crate::answer::headline(text) {
        return headline.map(|line| terminal::safe(&line));
    }
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(terminal::safe)
}

fn model_label(model: &Value) -> Option<String> {
    field(model, "id").map(terminal::safe)
}

/// The first lines of a captured change's diff, starting at its first hunk header.
pub(crate) fn hunk(group: &Value) -> Vec<String> {
    group["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| field(file, "diff"))
        .flat_map(str::lines)
        .skip_while(|line| !line.starts_with("@@"))
        .take(5)
        .map(terminal::safe)
        .collect()
}

fn settle(error: Option<&Value>, active: bool, waiting: bool) -> Outcome {
    let interrupted = error.is_some_and(|error| {
        error["type"] == "aborted" || field(error, "message") == Some("Step interrupted")
    });
    if active && waiting {
        Outcome::Waiting
    } else if active {
        Outcome::Running
    } else if interrupted {
        Outcome::Interrupted
    } else if error.is_some_and(|error| !error.is_null()) {
        Outcome::Failed
    } else if error.is_none() {
        Outcome::NoReply
    } else {
        Outcome::Done
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventKind {
    Reply,
    Tool,
    Artifact,
    Subagent,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub message: String,
    pub call: Option<String>,
    pub part: usize,
    pub shell: Option<String>,
    pub kind: EventKind,
    pub label: String,
    pub status: String,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub child: Option<usize>,
}

pub(crate) fn tool_state(part: &Value) -> &str {
    let state = &part["state"];
    let details = &state["structured"];
    if state["error"]["type"] == "aborted" {
        return "cancelled";
    }
    if !state["error"].is_null() {
        return "error";
    }
    if field(part, "name").map(display) == Some("shell") {
        if details["timeout"] == true {
            return "timeout";
        }
        if details["memoryLimit"] == true {
            return "memory limit";
        }
        if details["exit"].as_f64().is_some_and(|exit| exit != 0.) {
            return "error";
        }
        if field(details, "shellID").is_some()
            && details["exit"].is_null()
            && state["status"] == "completed"
        {
            return "background";
        }
    }
    match field(state, "status") {
        Some("failed" | "lost") => "error",
        Some("completed")
            if state["content"].is_null()
                && state["output"].is_null()
                && state["structured"].is_null() =>
        {
            "unknown"
        }
        Some(status) => status,
        None => "unknown",
    }
}

fn interval(part: &Value) -> (Option<u64>, Option<u64>) {
    let time = &part["time"];
    let reported = &part["state"]["time"];
    let start = time["ran"]
        .as_u64()
        .or_else(|| time["start"].as_u64())
        .or_else(|| reported["start"].as_u64())
        .or_else(|| time["created"].as_u64());
    let end = time["completed"]
        .as_u64()
        .or_else(|| time["end"].as_u64())
        .or_else(|| reported["end"].as_u64());
    (
        start,
        end.filter(|end| start.is_none_or(|start| *end >= start)),
    )
}

fn event(message: &Value, ordinal: usize, part: &Value, children: &[Child]) -> Option<Event> {
    let id = field(message, "id")?;
    if part["hidden"] == true {
        return None;
    }
    let (start, end) = interval(part);
    match field(part, "type")? {
        "text" => Some(Event {
            message: id.into(),
            part: ordinal,
            call: None,
            shell: None,
            kind: EventKind::Reply,
            label: first_line(&crate::answer::prose(message, field(part, "text")?))?,
            status: if !message["error"].is_null() {
                "error"
            } else if end.is_some() || message["time"]["completed"].is_number() {
                "completed"
            } else {
                "unknown"
            }
            .into(),
            start: start
                .or(end)
                .or_else(|| message["time"]["completed"].as_u64()),
            end,
            child: None,
        }),
        "tool" => {
            let name = field(part, "name").unwrap_or("tool");
            let name = match display(name) {
                "generic" => name,
                kind => kind,
            };
            let state = &part["state"];
            let input = &state["input"];
            let child = (name == "subagent")
                .then(|| field(&state["structured"], "sessionID"))
                .flatten()
                .and_then(|session| children.iter().position(|child| child.session == session));
            let kind = match name {
                "subagent" if child.is_some() => EventKind::Subagent,
                "edit" | "write" | "patch" => EventKind::Artifact,
                _ => EventKind::Tool,
            };
            let label = match (kind, target(input)) {
                _ if crate::attachment::image_tool(part) || crate::video::tool(part) => {
                    crate::attachment::media_summary(part)
                        .unwrap_or_default()
                        .replace('\n', " · ")
                }
                (EventKind::Subagent, _) => child.map_or_else(String::new, |at| {
                    let child = &children[at];
                    if child.description.is_empty() {
                        child.agent.clone()
                    } else {
                        format!("{} · {}", child.agent, child.description)
                    }
                }),
                (EventKind::Artifact, Some(target)) => target,
                (_, Some(target)) if name == "shell" => target,
                (_, Some(target)) => format!("{name} {target}"),
                (_, None) => terminal::safe(name),
            };
            Some(Event {
                message: id.into(),
                part: ordinal,
                call: field(part, "id").map(str::to_owned),
                shell: field(&state["structured"], "shellID")
                    .filter(|_| name == "shell")
                    .map(str::to_owned),
                kind,
                label: terminal::safe(&label),
                status: terminal::safe(tool_state(part)),
                start,
                end,
                child,
            })
        }
        _ => None,
    }
}

pub(crate) fn task_active(state: &str) -> bool {
    matches!(
        state,
        "running"
            | "waiting"
            | "starting"
            | "queued"
            | "pending"
            | "active"
            | "streaming"
            | "busy"
            | "supervising"
            | "cancelling"
    )
}

pub(crate) fn units(input: &Input) -> Vec<Unit> {
    let messages = input.messages.iter().collect::<Vec<_>>();
    let spans = spans(&messages);
    let sent = spans
        .iter()
        .filter(|span| messages[span.start]["unsent"] != true)
        .count();
    let named_anywhere = spans
        .iter()
        .flat_map(|span| &messages[span.start..span.end])
        .filter(|message| message["type"] == "assistant")
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|part| {
            part["type"] == "tool" && display(field(part, "name").unwrap_or_default()) == "subagent"
        })
        .filter_map(|part| field(&part["state"]["structured"], "sessionID"))
        .collect::<BTreeSet<_>>();
    spans
        .iter()
        .enumerate()
        .map(|(position, span)| {
            let range = &messages[span.start..span.end];
            let started = range[0]["time"]["created"].as_u64();
            let until = spans
                .get(position + 1)
                .and_then(|next| messages[next.start]["time"]["created"].as_u64());
            let assistants = range
                .iter()
                .filter(|message| message["type"] == "assistant")
                .collect::<Vec<_>>();
            let last = assistants.last();
            let tools = assistants
                .iter()
                .flat_map(|message| {
                    message["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|part| part["type"] == "tool")
                        .map(move |part| (field(message, "id").unwrap_or_default(), part))
                })
                .collect::<Vec<_>>();
            let error = last.map(|message| &message["error"]);
            let active = input.running && position + 1 == sent;
            let reason = error
                .filter(|error| !error.is_null())
                .and_then(|error| field(error, "message"))
                .map(terminal::safe);
            let answer = final_text(&messages, span).and_then(|(message, part)| {
                field(&messages[message]["content"][part], "text").and_then(first_line)
            });
            let ids = range
                .iter()
                .filter_map(|message| field(message, "id"))
                .collect::<BTreeSet<_>>();
            let prompt = span.prompt.then(|| range[0]);
            let mut children: Vec<Child> = tools
                .iter()
                .filter(|(_, part)| display(field(part, "name").unwrap_or_default()) == "subagent")
                .filter_map(|(message, part)| {
                    let session = field(&part["state"]["structured"], "sessionID")?;
                    let task = input
                        .tasks
                        .iter()
                        .find(|task| field(task, "sessionID") == Some(session));
                    let tool_input = &part["state"]["input"];
                    let (start, end) = interval(part);
                    let state = task
                        .and_then(|task| field(task, "state"))
                        .unwrap_or_else(|| match tool_state(part) {
                            "error" => "failed",
                            "completed" if part["state"]["structured"]["background"] == true => {
                                "unknown"
                            }
                            other => other,
                        });
                    let started = task
                        .and_then(|task| task["time"]["created"].as_u64())
                        .or(start);
                    let ended = if task_active(state) {
                        None
                    } else {
                        task.map_or(end, |task| task["time"]["updated"].as_u64())
                    };
                    Some(Child {
                        message: (*message).into(),
                        started,
                        ended,
                        session: session.into(),
                        agent: task
                            .and_then(|task| field(task, "agent"))
                            .or(field(tool_input, "agent"))
                            .or(field(tool_input, "subagent_type"))
                            .map_or_else(|| "subagent".into(), terminal::safe),
                        description: task
                            .and_then(|task| field(task, "description"))
                            .or(field(tool_input, "description"))
                            .map(terminal::safe)
                            .unwrap_or_default(),
                        model: task.and_then(|task| model_label(&task["model"])),
                        state: terminal::safe(state),
                        result: (state == "completed" && part["state"]["status"] == "completed")
                            .then(|| crate::message::output_of(part))
                            .flatten()
                            .and_then(|text| first_line(&text)),
                    })
                })
                .collect();
            let tool_children_len = children.len();
            for task in input.tasks {
                let Some(session) = field(task, "sessionID") else {
                    continue;
                };
                if named_anywhere.contains(session)
                    || children.iter().any(|child| child.session == session)
                {
                    continue;
                }
                let state = field(task, "state").unwrap_or("unknown");
                let created = task["time"]["created"].as_u64();
                let updated = task["time"]["updated"].as_u64();
                let belongs = match started {
                    Some(unit_start) => created.is_some_and(|created| {
                        (created >= unit_start && until.is_none_or(|until| created < until))
                            || (position == 0
                                && created < unit_start
                                && (task_active(state)
                                    || updated.is_some_and(|updated| updated >= unit_start)))
                    }),
                    None => position == 0 && task_active(state),
                };
                if !belongs {
                    continue;
                }
                children.push(Child {
                    message: span.id.clone(),
                    started: created,
                    ended: (!task_active(state)).then_some(updated).flatten(),
                    session: session.into(),
                    agent: field(task, "agent").map_or_else(|| "subagent".into(), terminal::safe),
                    description: field(task, "description")
                        .map(terminal::safe)
                        .unwrap_or_default(),
                    model: model_label(&task["model"]),
                    state: state.into(),
                    result: None,
                });
            }
            let placement = last.and_then(|message| field(message, "id"));
            let changes = input
                .changes
                .iter()
                .filter_map(|group| {
                    let message = field(group, "placementMessageID")?;
                    if !ids.contains(message) {
                        return None;
                    }
                    Some(FileChange {
                        message: message.into(),
                        final_placement: placement == Some(message),
                        path: terminal::safe(field(group, "path")?),
                        additions: group["additions"].as_u64().unwrap_or(0),
                        deletions: group["deletions"].as_u64().unwrap_or(0),
                        hunk: hunk(group),
                    })
                })
                .collect();
            let shells = tools
                .iter()
                .filter(|(_, part)| display(field(part, "name").unwrap_or_default()) == "shell")
                .map(|(_, part)| ShellRun {
                    command: field(&part["state"]["input"], "command")
                        .and_then(first_line)
                        .unwrap_or_else(|| "shell".into()),
                    status: terminal::safe(tool_state(part)),
                })
                .collect();
            let outcomes = tools
                .iter()
                .filter_map(|(message, part)| {
                    let name = display(field(part, "name").unwrap_or_default());
                    matches!(name, "edit" | "write" | "patch" | "shell" | "question").then(|| {
                        let (start, end) = interval(part);
                        Step {
                            message: (*message).into(),
                            name: name.into(),
                            target: target(&part["state"]["input"]),
                            status: terminal::safe(tool_state(part)),
                            duration: end
                                .zip(start)
                                .and_then(|(end, start)| end.checked_sub(start)),
                        }
                    })
                })
                .collect();
            let mut events: Vec<Event> = children
                .iter()
                .enumerate()
                .skip(tool_children_len)
                .map(|(child_index, child)| Event {
                    message: span.id.clone(),
                    part: 0,
                    call: None,
                    shell: None,
                    kind: EventKind::Subagent,
                    label: if child.description.is_empty() {
                        child.agent.clone()
                    } else {
                        format!("{} · {}", child.agent, child.description)
                    },
                    status: child.state.clone(),
                    start: child.started,
                    end: child.ended,
                    child: Some(child_index),
                })
                .collect();
            events.extend(assistants.iter().flat_map(|message| {
                message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(ordinal, part)| event(message, ordinal, part, &children))
                    .collect::<Vec<_>>()
            }));
            events.sort_by_key(|row| row.start.unwrap_or(u64::MAX));
            let current = active
                .then(|| {
                    last.and_then(|message| message["content"].as_array())
                        .and_then(|parts| parts.last())
                        .map(activity)
                })
                .flatten();
            let waiting = input.gates.iter().any(|gate| {
                gate.session == input.session
                    || children.iter().any(|child| child.session == gate.session)
            });
            let outcome = if range[0]["unsent"] == true {
                Outcome::Unsent
            } else if !active
                && error.is_some_and(Value::is_null)
                && last.is_some_and(|message| {
                    message["time"]["completed"].is_null()
                        || message["finish"] == "error"
                        || answer.is_none()
                })
            {
                if last.is_some_and(|message| message["finish"] == "error")
                    || events.iter().any(|event| event.status == "error")
                {
                    Outcome::Failed
                } else {
                    Outcome::NoReply
                }
            } else {
                settle(error, active, waiting)
            };
            Unit {
                id: span.id.clone(),
                number: position + 1,
                title: prompt
                    .and_then(|message| field(message, "text"))
                    .and_then(first_line),
                files: prompt
                    .and_then(|message| message["files"].as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|file| field(file, "name").or(field(file, "filename")))
                    .map(terminal::safe)
                    .collect(),
                image: prompt
                    .and_then(|message| message["files"].as_array())
                    .into_iter()
                    .flatten()
                    .filter(|file| {
                        field(file, "mime").is_some_and(|mime| mime.starts_with("image/"))
                    })
                    .find_map(|file| {
                        let digest = field(&file["content"], "digest")?;
                        Some(Image {
                            digest: digest.into(),
                            name: terminal::safe(field(file, "name").unwrap_or(digest)),
                        })
                    }),
                outcome,
                reason,
                steps: assistants.len(),
                tools: tools.len(),
                started: range[0]["time"]["created"].as_u64(),
                ended: (!active)
                    .then(|| last.and_then(|message| message["time"]["completed"].as_u64()))
                    .flatten(),
                answer,
                agent: last.and_then(|message| field(message, "agent").map(terminal::safe)),
                model: last.and_then(|message| model_label(&message["model"])),
                activity: current,
                children,
                changes,
                shells,
                outcomes,
                events,
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Structure,
    Running,
    Pending,
    Settled,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gate {
    pub input: GateInput,
    pub raised_by: Key,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Column {
    pub unit: usize,
    pub sheets: Vec<Key>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wire {
    pub from: Key,
    pub to: Key,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Folio {
    pub first: usize,
    pub last: usize,
    pub tools: usize,
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Board {
    pub units: Vec<Unit>,
    pub gates: Vec<Gate>,
    pub columns: Vec<Column>,
    pub wires: Vec<Wire>,
    pub older: bool,
    pub saved: Vec<Saved>,
}

pub(crate) const GATE_BINDINGS: [(&str, &str); 3] = [
    ("Allow once", "gate_allow_once"),
    ("Allow for this Session", "gate_allow_session"),
    ("Deny", "gate_deny"),
];

/// The request's own typed actions that carry a gate key, in the request's order.
pub(crate) fn gate_keys(actions: &[String]) -> Vec<(&'static str, String)> {
    actions
        .iter()
        .filter_map(|action| {
            GATE_BINDINGS
                .iter()
                .find(|(label, _)| label == action)
                .map(|(_, binding)| (*binding, action.clone()))
        })
        .collect()
}

fn gates(input: &Input, units: &[Unit]) -> Vec<Gate> {
    let latest = units.iter().rfind(|unit| unit.outcome != Outcome::Unsent);
    input
        .gates
        .iter()
        .filter_map(|gate| {
            let raised_by = if gate.session == input.session {
                Key::Agent(latest?.id.clone())
            } else {
                let owner = units.iter().rev().find(|unit| {
                    unit.children
                        .iter()
                        .any(|child| child.session == gate.session)
                })?;
                Key::Child(owner.id.clone(), gate.session.clone())
            };
            Some(Gate {
                input: gate.clone(),
                raised_by,
            })
        })
        .collect()
}

pub(crate) fn timeline(input: Input) -> Board {
    #[cfg(test)]
    probe::built("timeline");
    let units = units(&input);
    Board {
        gates: gates(&input, &units),
        units,
        columns: Vec::new(),
        wires: Vec::new(),
        older: input.older,
        saved: Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod probe {
    use std::{cell::RefCell, collections::BTreeMap};

    thread_local! {
        static BUILT: RefCell<BTreeMap<&'static str, usize>> = const { RefCell::new(BTreeMap::new()) };
    }

    pub(crate) fn built(kind: &'static str) {
        BUILT.with(|built| *built.borrow_mut().entry(kind).or_default() += 1);
    }

    pub(crate) fn count(kind: &'static str) -> usize {
        BUILT.with(|built| built.borrow().get(kind).copied().unwrap_or(0))
    }

    pub(crate) fn reset() {
        BUILT.with(|built| built.borrow_mut().clear());
    }
}

pub(crate) fn board(input: Input) -> Board {
    #[cfg(test)]
    probe::built("board");
    let units = units(&input);
    let gates = gates(&input, &units);
    let mut wires = Vec::new();
    let columns = units
        .iter()
        .enumerate()
        .map(|(index, unit)| {
            let agent = Key::Agent(unit.id.clone());
            let mut sheets = vec![Key::Prompt(unit.id.clone()), agent.clone()];
            wires.push(Wire {
                from: Key::Prompt(unit.id.clone()),
                to: agent.clone(),
                tone: if unit.outcome == Outcome::Running {
                    Tone::Running
                } else {
                    Tone::Settled
                },
            });
            for child in &unit.children {
                let key = Key::Child(unit.id.clone(), child.session.clone());
                sheets.push(key.clone());
                wires.push(Wire {
                    from: agent.clone(),
                    to: key.clone(),
                    tone: match child.state.as_str() {
                        "completed" => Tone::Settled,
                        "running" => Tone::Running,
                        _ => Tone::Structure,
                    },
                });
            }
            let settled = if unit.outcome == Outcome::Running || unit.outcome == Outcome::Waiting {
                Tone::Structure
            } else {
                Tone::Settled
            };
            if !unit.changes.is_empty() {
                sheets.push(Key::Diff(unit.id.clone()));
                wires.push(Wire {
                    from: agent.clone(),
                    to: Key::Diff(unit.id.clone()),
                    tone: settled,
                });
            }
            if !unit.shells.is_empty() {
                sheets.push(Key::Shell(unit.id.clone()));
                wires.push(Wire {
                    from: agent.clone(),
                    to: Key::Shell(unit.id.clone()),
                    tone: if unit.shells.iter().any(|shell| shell.status == "running") {
                        Tone::Running
                    } else {
                        settled
                    },
                });
            }
            for gate in gates.iter().filter(|gate| {
                gate.raised_by == agent
                    || unit.children.iter().any(|child| {
                        gate.raised_by == Key::Child(unit.id.clone(), child.session.clone())
                    })
            }) {
                sheets.push(Key::Gate(gate.input.id.clone()));
                wires.push(Wire {
                    from: gate.raised_by.clone(),
                    to: Key::Gate(gate.input.id.clone()),
                    tone: Tone::Pending,
                });
            }
            Column {
                unit: index,
                sheets,
            }
        })
        .collect();
    Board {
        units,
        gates,
        columns,
        wires,
        older: input.older,
        saved: Vec::new(),
    }
}

/// Collapses the units before `start` into one folio.
pub(crate) fn folio(units: &[Unit]) -> Option<Folio> {
    let (first, last) = (units.first()?, units.last()?);
    Some(Folio {
        first: first.number,
        last: last.number,
        tools: units.iter().map(|unit| unit.tools).sum(),
        files: units
            .iter()
            .flat_map(|unit| &unit.changes)
            .map(|change| &change.path)
            .collect::<BTreeSet<_>>()
            .len(),
    })
}

impl Board {
    pub(crate) fn unit_index(&self, id: &str) -> Option<usize> {
        self.units.iter().position(|unit| unit.id == id)
    }

    pub(crate) fn gate(&self, id: &crate::decision::Identity) -> Option<&Gate> {
        self.gates.iter().find(|gate| &gate.input.id == id)
    }

    pub(crate) fn column_of(&self, key: &Key) -> Option<usize> {
        if let Key::Gate(id) = key {
            let raised = &self.gate(id)?.raised_by;
            return self.column_of(raised);
        }
        self.unit_index(key.unit()?)
    }

    /// The focused sheet, resolved against the current board: a missing or stale focus
    /// falls back to the active unit's agent sheet, or its pending gate.
    pub(crate) fn resolve(&self, focus: Option<&Key>) -> Option<Key> {
        if let Some(key) = focus
            && (*key == Key::Folio
                || matches!(key, Key::Saved(index) if *index < self.saved.len())
                || self
                    .columns
                    .iter()
                    .any(|column| column.sheets.contains(key)))
        {
            return Some(key.clone());
        }
        let column = self.columns.last()?;
        column
            .sheets
            .iter()
            .find(|key| matches!(key, Key::Gate(_)))
            .or_else(|| column.sheets.get(1))
            .cloned()
    }

    /// The unit the Board shows: the focused sheet's unit, the remembered unit while the folio
    /// is focused, otherwise the newest.
    pub(crate) fn viewed(&self, focus: Option<&Key>, remembered: Option<&str>) -> Option<usize> {
        let last = self.units.len().checked_sub(1)?;
        focus
            .and_then(|key| self.column_of(key))
            .or_else(|| {
                matches!(focus, Some(Key::Folio | Key::Saved(_)))
                    .then(|| remembered.and_then(|id| self.unit_index(id)))
                    .flatten()
            })
            .or(Some(last))
    }

    /// The viewed unit's sheets by role: the folio and prompt, the agents, the artifacts, the
    /// gates and the Session's saved items.
    pub(crate) fn lanes(&self, unit: usize) -> [Vec<Key>; COLUMNS] {
        let mut lanes: [Vec<Key>; COLUMNS] = Default::default();
        lanes[LANES] = (0..self.saved.len()).map(Key::Saved).collect();
        if unit > 0 || self.older {
            lanes[0].push(Key::Folio);
        }
        for key in self
            .columns
            .get(unit)
            .map_or(&[][..], |column| column.sheets.as_slice())
        {
            lanes[lane(key)].push(key.clone());
        }
        lanes
    }

    pub(crate) fn step_visible(
        &self,
        from: &Key,
        direction: Direction,
        viewed: usize,
        collapsed: &[bool; LANES],
    ) -> Option<Key> {
        let mut lanes = self.lanes(viewed);
        for (index, keys) in lanes.iter_mut().enumerate() {
            if collapsed.get(index).copied().unwrap_or(false) {
                keys.clear();
            }
        }
        let (at, row) = lanes
            .iter()
            .enumerate()
            .find_map(|(at, keys)| keys.iter().position(|key| key == from).map(|row| (at, row)))?;
        let sideways = if at == 0 { 0 } else { row };
        let enter = |lane: usize| {
            if lane == 0 {
                lanes[0].last().cloned()
            } else {
                lanes[lane]
                    .get(sideways.min(lanes[lane].len() - 1))
                    .cloned()
            }
        };
        let prompt = |unit: &Unit| Key::Prompt(unit.id.clone());
        match direction {
            Direction::Up => row.checked_sub(1).map(|row| lanes[at][row].clone()),
            Direction::Down => lanes[at].get(row + 1).cloned(),
            Direction::Left => match (0..at).rev().find(|lane| !lanes[*lane].is_empty()) {
                Some(lane) => enter(lane),
                None => viewed.checked_sub(1).map(|unit| prompt(&self.units[unit])),
            },
            Direction::Right => match (at + 1..COLUMNS).find(|lane| !lanes[*lane].is_empty()) {
                Some(lane) => enter(lane),
                None => self.units.get(viewed + 1).map(prompt),
            },
            Direction::Next | Direction::Previous => {
                let order = lanes.iter().flatten().collect::<Vec<_>>();
                let index = order.iter().position(|key| *key == from)?;
                if direction == Direction::Next {
                    order
                        .get(index + 1)
                        .map(|key| (*key).clone())
                        .or_else(|| self.units.get(viewed + 1).map(prompt))
                        .or_else(|| order.first().map(|key| (*key).clone()))
                } else {
                    index
                        .checked_sub(1)
                        .map(|index| order[index].clone())
                        .or_else(|| {
                            viewed.checked_sub(1).and_then(|unit| {
                                self.lanes(unit).into_iter().take(LANES).flatten().last()
                            })
                        })
                        .or_else(|| order.last().map(|key| (*key).clone()))
                }
            }
        }
    }
}

pub(crate) fn lane(key: &Key) -> usize {
    match key {
        Key::Folio | Key::Prompt(_) => 0,
        Key::Agent(_) | Key::Child(..) => 1,
        Key::Diff(_) | Key::Shell(_) => 2,
        Key::Gate(_) => 3,
        Key::Saved(_) => LANES,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Up,
    Down,
    Left,
    Right,
    Next,
    Previous,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(id: &str, text: &str, created: u64) -> Value {
        json!({"id": id, "type": "user", "text": text, "time": {"created": created}})
    }

    fn assistant(id: &str, parts: Value, error: Value) -> Value {
        json!({"id": id, "type": "assistant", "agent": "build", "model": {"providerID": "test", "id": "test-model"}, "content": parts, "error": error, "time": {"created": 1, "completed": 2}})
    }

    fn tool(id: &str, name: &str, status: &str, input: Value) -> Value {
        json!({"type": "tool", "id": id, "name": name, "state": {"status": status, "input": input, "content": [{"type": "text", "text": format!("{name} output")}]}})
    }

    fn input<'a>(messages: &'a [Value], changes: &'a [Value], running: bool) -> Input<'a> {
        Input {
            messages,
            tasks: &[],
            changes,
            gates: Vec::new(),
            session: "ses_root",
            running,
            older: false,
        }
    }

    fn session() -> Vec<Value> {
        vec![
            user("u1", "Explain the parser", 1_000),
            assistant(
                "a1",
                json!([
                    {"type": "reasoning", "text": "thinking about it"},
                    {"type": "text", "text": "Let me look."},
                    tool("t1", "read", "completed", json!({"filePath": "src/parse.rs"})),
                    tool("t2", "grep", "completed", json!({"pattern": "fn parse"})),
                ]),
                Value::Null,
            ),
            assistant(
                "a2",
                json!([{"type": "text", "text": "The parser is recursive descent.\nMore detail."}]),
                Value::Null,
            ),
            user("u2", "Fix the bug", 5_000),
            assistant(
                "a3",
                json!([
                    tool("t3", "edit", "completed", json!({"filePath": "src/parse.rs"})),
                    tool("t4", "subagent", "completed", json!({"agent": "explore", "description": "Check callers"})),
                    tool("t5", "bash", "completed", json!({"command": "cargo test\n--quiet"})),
                    tool("t6", "glob", "completed", json!({"pattern": "*.rs"})),
                    {"type": "text", "text": "Fixed."},
                ]),
                Value::Null,
            ),
        ]
    }

    #[test]
    fn hidden_session_state_is_never_a_turn() {
        let system = json!({"id": "s1", "type": "system", "text": "Authoritative current Session state (JSON):\n{}", "time": {"created": 1}});
        let reply = |id: &str, text: &str| {
            assistant(id, json!([{"type": "text", "text": text}]), Value::Null)
        };

        assert!(units(&input(std::slice::from_ref(&system), &[], false)).is_empty());

        let leading = [
            system.clone(),
            user("u1", "Real prompt", 2),
            reply("a1", "Real answer"),
        ];
        let turns = units(&input(&leading, &[], false));
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].title.as_deref(), Some("Real prompt"));

        let unloaded = [system, reply("a1", "Tail of an older turn")];
        let turns = units(&input(&unloaded, &[], false));
        assert_eq!(turns.len(), 1);
        assert_eq!(
            turns[0].title, None,
            "a real turn without its prompt keeps its label"
        );
    }

    #[test]
    fn units_group_prompt_spans_and_report_outcomes() {
        let mut messages = session();
        messages[4]["content"][1]["state"]["structured"] = json!({"sessionID": "ses_child"});
        let tasks = [
            json!({"sessionID": "ses_child", "agent": "explore", "model": {"id": "child-model"}, "state": "completed", "description": "Check callers"}),
        ];
        let changes = [
            json!({"placementMessageID": "a3", "path": "src/parse.rs", "additions": 4, "deletions": 1}),
        ];
        let mut source = input(&messages, &changes, false);
        source.tasks = &tasks;
        let units = units(&source);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].id, "u1");
        assert_eq!(units[0].title.as_deref(), Some("Explain the parser"));
        assert_eq!(units[0].steps, 2);
        assert_eq!(units[0].tools, 2);
        assert_eq!(
            units[0].answer.as_deref(),
            Some("The parser is recursive descent.")
        );
        assert_eq!(units[0].outcome, Outcome::Done);
        assert_eq!(units[1].children.len(), 1);
        assert_eq!(units[1].children[0].model.as_deref(), Some("child-model"));
        assert_eq!(
            units[1].children[0].result.as_deref(),
            Some("subagent output")
        );
        assert_eq!(units[1].changes[0].additions, 4);
        assert_eq!(units[1].shells[0].command, "cargo test");
    }

    #[test]
    fn a_resident_window_that_starts_mid_unit_keeps_its_messages() {
        let messages = session()[1..].to_vec();
        let units = units(&input(&messages, &[], false));
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].id, "a1");
        assert_eq!(units[0].title, None);
    }

    #[test]
    fn unit_outcomes_follow_durable_errors_and_execution() {
        let messages = vec![
            user("u1", "One", 1),
            assistant(
                "a1",
                json!([]),
                json!({"type": "aborted", "message": "Step interrupted"}),
            ),
            user("u2", "Two", 2),
            assistant(
                "a2",
                json!([]),
                json!({"type": "provider.internal", "message": "boom"}),
            ),
            user("u3", "Three", 3),
        ];
        let outcomes = |running| {
            units(&input(&messages, &[], running))
                .into_iter()
                .map(|unit| unit.outcome)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            outcomes(false),
            [Outcome::Interrupted, Outcome::Failed, Outcome::NoReply]
        );
        assert_eq!(
            outcomes(true),
            [Outcome::Interrupted, Outcome::Failed, Outcome::Running]
        );
        let failed = units(&input(&messages, &[], false));
        assert_eq!(failed[1].reason.as_deref(), Some("boom"));
    }

    #[test]
    fn columns_hold_sheets_by_role_and_wires_follow_real_relationships() {
        let mut messages = session();
        messages[4]["content"][1]["state"]["structured"] = json!({"sessionID": "ses_child"});
        let changes = [json!({"placementMessageID": "a3", "path": "src/parse.rs"})];
        let mut source = input(&messages, &changes, true);
        let root = crate::decision::Pending::parse(
            crate::decision::Kind::Permission,
            "ses_root",
            &json!({"id":"per_root","sessionID":"ses_root","action":"read"}),
        )
        .unwrap()
        .identity;
        let child = crate::decision::Pending::parse(crate::decision::Kind::Guardrail, "ses_root", &json!({"id":"grq_child","sessionID":"ses_child","rootSessionID":"ses_root","action":"shell"})).unwrap().identity;
        source.gates = vec![
            GateInput {
                id: root.clone(),
                session: "ses_root".into(),
                kind: "Permission".into(),
                title: "Permission request".into(),
                detail: Vec::new(),
                actions: vec!["Deny".into(), "Allow once".into()],
            },
            GateInput {
                id: child.clone(),
                session: "ses_child".into(),
                kind: "Guardrail".into(),
                title: "Guardrail review".into(),
                detail: Vec::new(),
                actions: vec![
                    "Deny".into(),
                    "Allow once".into(),
                    "Allow for this Session".into(),
                    "Show again".into(),
                ],
            },
        ];
        let board = board(source);
        assert_eq!(board.columns.len(), 2);
        assert_eq!(
            board.columns[0].sheets,
            [Key::Prompt("u1".into()), Key::Agent("u1".into())]
        );
        assert_eq!(
            board.columns[1].sheets,
            [
                Key::Prompt("u2".into()),
                Key::Agent("u2".into()),
                Key::Child("u2".into(), "ses_child".into()),
                Key::Diff("u2".into()),
                Key::Shell("u2".into()),
                Key::Gate(root.clone()),
                Key::Gate(child.clone()),
            ]
        );
        let lanes = board.lanes(1);
        assert_eq!(lanes[0], [Key::Folio, Key::Prompt("u2".into())]);
        assert_eq!(
            lanes[1],
            [
                Key::Agent("u2".into()),
                Key::Child("u2".into(), "ses_child".into())
            ]
        );
        assert_eq!(lanes[2], [Key::Diff("u2".into()), Key::Shell("u2".into())]);
        assert_eq!(
            lanes[3],
            [Key::Gate(root.clone()), Key::Gate(child.clone())]
        );
        assert_eq!(board.lanes(0)[0], [Key::Prompt("u1".into())]);
        let wire = |to: Key| {
            board
                .wires
                .iter()
                .find(|wire| wire.to == to)
                .cloned()
                .unwrap()
        };
        assert_eq!(
            wire(Key::Gate(child.clone())).from,
            Key::Child("u2".into(), "ses_child".into())
        );
        assert_eq!(wire(Key::Gate(child)).tone, Tone::Pending);
        assert_eq!(wire(Key::Gate(root)).from, Key::Agent("u2".into()));
        assert_eq!(wire(Key::Diff("u2".into())).tone, Tone::Structure);
        assert_eq!(wire(Key::Agent("u1".into())).tone, Tone::Settled);
        assert_eq!(board.units[1].outcome, Outcome::Waiting);
        assert!(board.wires.iter().all(|wire| {
            board
                .columns
                .iter()
                .any(|column| column.sheets.contains(&wire.to))
        }));
        assert_eq!(
            gate_keys(&board.gates[0].input.actions),
            [
                ("gate_deny", "Deny".into()),
                ("gate_allow_once", "Allow once".into())
            ]
        );
        assert_eq!(
            gate_keys(&board.gates[1].input.actions)
                .into_iter()
                .map(|(key, _)| key)
                .collect::<Vec<_>>(),
            ["gate_deny", "gate_allow_once", "gate_allow_session"]
        );
    }

    #[test]
    fn a_folio_collapses_every_older_unit() {
        let mut messages = Vec::new();
        for index in 0..6 {
            messages.push(user(&format!("u{index}"), "prompt", index));
            messages.push(assistant(
                &format!("a{index}"),
                json!([tool(&format!("t{index}"), "read", "completed", json!({}))]),
                Value::Null,
            ));
        }
        let changes = [
            json!({"placementMessageID": "a0", "path": "a.rs"}),
            json!({"placementMessageID": "a1", "path": "a.rs"}),
            json!({"placementMessageID": "a4", "path": "b.rs"}),
        ];
        let units = units(&input(&messages, &changes, false));
        let folio = folio(&units[..5]).unwrap();
        assert_eq!((folio.first, folio.last), (1, 5));
        assert_eq!((folio.tools, folio.files), (5, 2));
        assert!(super::folio(&units[..0]).is_none());
    }

    #[test]
    fn active_subagents_survive_compaction_when_launch_tool_is_outside_the_resident_window() {
        let messages = vec![json!({
            "id": "a_post",
            "type": "assistant",
            "agent": "architect",
            "model": {"id": "gpt-6.3-astra"},
            "time": {"created": 2_100},
            "content": [tool("t1", "shell", "completed", json!({"command": "cargo test"}))],
            "error": Value::Null,
        })];
        let tasks = [
            json!({"sessionID": "ses_r1", "agent": "zeus", "model": {"id": "neon"}, "state": "running", "description": "First worker", "time": {"created": 500, "updated": 600}}),
            json!({"sessionID": "ses_r2", "agent": "zeus", "model": {"id": "neon"}, "state": "running", "description": "Second worker", "time": {"created": 510, "updated": 610}}),
            json!({"sessionID": "ses_r3", "agent": "occam", "model": {"id": "hydrogen"}, "state": "waiting", "description": "Third worker", "time": {"created": 520, "updated": 620}}),
            json!({"sessionID": "ses_r4", "agent": "occam", "model": {"id": "hydrogen"}, "state": "starting", "description": "Fourth worker", "time": {"created": 530, "updated": 630}}),
            json!({"sessionID": "ses_done_after", "agent": "zeus", "model": {"id": "neon"}, "state": "completed", "description": "Finished post-compaction", "time": {"created": 540, "updated": 2_200}}),
            json!({"sessionID": "ses_old", "agent": "zeus", "model": {"id": "neon"}, "state": "completed", "description": "Finished before compaction", "time": {"created": 100, "updated": 200}}),
        ];
        let mut source = input(&messages, &[], true);
        source.tasks = &tasks;
        source.gates = vec![GateInput {
            id: crate::decision::Pending::parse(crate::decision::Kind::ChildQuestion, "ses_root", &json!({"sessionID":"ses_r3","parentID":"ses_root","question":{"id":"gate_1","text":"Which path?"}})).unwrap().identity,
            session: "ses_r3".into(),
            kind: "question".into(),
            title: "Subagent question".into(),
            detail: Vec::new(),
            actions: vec!["Reply".into()],
        }];
        let board = board(source);
        assert_eq!(board.units.len(), 1);
        let child_ids = board.units[0]
            .children
            .iter()
            .map(|child| child.session.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            child_ids,
            ["ses_r1", "ses_r2", "ses_r3", "ses_r4", "ses_done_after"]
        );
        let agents_lane = &board.lanes(0)[1];
        assert_eq!(agents_lane.len(), 6);
        assert_eq!(
            board.gates[0].raised_by,
            Key::Child("a_post".into(), "ses_r3".into())
        );
        let subagent_events = board.units[0]
            .events
            .iter()
            .filter(|event| event.kind == EventKind::Subagent)
            .count();
        assert_eq!(subagent_events, 5);
    }

    #[test]
    fn focus_moves_between_sheets_lanes_and_units() {
        let messages = session();
        let changes = [json!({"placementMessageID": "a3", "path": "src/parse.rs"})];
        let board = board(input(&messages, &changes, false));
        let agent = Key::Agent("u2".into());
        let prompt = Key::Prompt("u2".into());
        let open = [false; LANES];
        assert_eq!(board.resolve(None), Some(agent.clone()));
        assert_eq!(board.viewed(None, None), Some(1));
        assert_eq!(board.viewed(Some(&Key::Folio), Some("u1")), Some(0));
        assert_eq!(board.viewed(Some(&Key::Prompt("u1".into())), None), Some(0));
        assert_eq!(
            board.step_visible(&agent, Direction::Left, 1, &open),
            Some(prompt.clone())
        );
        assert_eq!(
            board.step_visible(&agent, Direction::Right, 1, &open),
            Some(Key::Diff("u2".into()))
        );
        assert_eq!(
            board.step_visible(&Key::Shell("u2".into()), Direction::Left, 1, &open),
            Some(agent.clone())
        );
        assert_eq!(board.step_visible(&agent, Direction::Down, 1, &open), None);
        assert_eq!(
            board.step_visible(&Key::Diff("u2".into()), Direction::Down, 1, &open),
            Some(Key::Shell("u2".into()))
        );
        assert_eq!(
            board.step_visible(&prompt, Direction::Up, 1, &open),
            Some(Key::Folio)
        );
        assert_eq!(
            board.step_visible(&Key::Folio, Direction::Down, 1, &open),
            Some(prompt.clone())
        );
        assert_eq!(
            board.step_visible(&Key::Folio, Direction::Right, 1, &open),
            Some(agent.clone())
        );
        assert_eq!(
            board.step_visible(&prompt, Direction::Left, 1, &open),
            Some(Key::Prompt("u1".into()))
        );
        assert_eq!(
            board.step_visible(&Key::Shell("u2".into()), Direction::Right, 1, &open),
            None
        );
        assert_eq!(
            board.step_visible(&Key::Agent("u1".into()), Direction::Right, 0, &open),
            Some(prompt)
        );
        assert_eq!(
            board.step_visible(&Key::Shell("u2".into()), Direction::Next, 1, &open),
            Some(Key::Folio)
        );
        assert_eq!(
            board.step_visible(&Key::Folio, Direction::Previous, 1, &open),
            Some(Key::Agent("u1".into()))
        );
        assert_eq!(board.resolve(Some(&Key::Agent("gone".into()))), Some(agent));
    }

    #[test]
    fn live_reports_the_current_step() {
        let messages = [
            user("u1", "Build it", 1_000),
            assistant(
                "a1",
                json!([
                    {"type": "reasoning", "text": "plan"},
                    tool("t1", "read", "error", json!({"filePath": "missing.rs"})),
                    {"type": "text", "text": "Interim note"},
                    tool("t2", "edit", "running", json!({"filePath": "apps/tui/src/sheet.rs"})),
                ]),
                Value::Null,
            ),
        ];
        let refs = messages.iter().collect::<Vec<_>>();
        assert_eq!(
            live(&refs),
            Some(Live {
                started: Some(1_000),
                steps: 1,
                current: "Editing apps/tui/src/sheet.rs".into(),
            })
        );
    }

    #[test]
    fn active_unit_waits_when_a_child_session_raises_a_gate() {
        let mut messages = session();
        messages[4]["content"][1]["state"]["structured"] = json!({"sessionID": "ses_child"});
        let tasks = [json!({
            "sessionID": "ses_child",
            "agent": "explore",
            "state": "waiting",
            "description": "Check callers"
        })];
        let child_gate = GateInput {
            id: crate::decision::Pending::parse(
                crate::decision::Kind::Permission,
                "ses_child",
                &json!({"id": "per_child", "sessionID": "ses_child", "action": "shell"}),
            )
            .unwrap()
            .identity,
            session: "ses_child".into(),
            kind: "Permission".into(),
            title: "Run check".into(),
            detail: Vec::new(),
            actions: vec!["Allow once".into(), "Deny".into()],
        };
        let waiting = units(&Input {
            messages: &messages,
            tasks: &tasks,
            changes: &[],
            gates: vec![child_gate],
            session: "ses_root",
            running: true,
            older: false,
        });
        assert_eq!(
            waiting.last().map(|unit| unit.outcome),
            Some(Outcome::Waiting)
        );

        let unrelated_gate = GateInput {
            id: crate::decision::Pending::parse(
                crate::decision::Kind::Permission,
                "ses_other",
                &json!({"id": "per_other", "sessionID": "ses_other", "action": "shell"}),
            )
            .unwrap()
            .identity,
            session: "ses_other".into(),
            kind: "Permission".into(),
            title: "Unrelated".into(),
            detail: Vec::new(),
            actions: vec!["Allow once".into()],
        };
        let running = units(&Input {
            messages: &messages,
            tasks: &tasks,
            changes: &[],
            gates: vec![unrelated_gate],
            session: "ses_root",
            running: true,
            older: false,
        });
        assert_eq!(
            running.last().map(|unit| unit.outcome),
            Some(Outcome::Running)
        );
    }

    #[test]
    fn board_lane_collapse_toggles_and_step_visible_skips_collapsed_lanes() {
        let mut state = State::default();
        assert!(!state.lane_collapsed(1));
        assert!(state.toggle_lane(1));
        assert!(state.lane_collapsed(1));
        assert!(!state.toggle_lane(1));
        assert!(!state.lane_collapsed(1));
        assert!(!state.toggle_lane(LANES));

        let messages = session();
        let tasks = [json!({
            "sessionID": "ses_child",
            "agent": "explore",
            "state": "running",
            "description": "Inspect callers"
        })];
        let mut source = input(&messages, &[], false);
        source.tasks = &tasks;
        let changes = [json!({
            "placementMessageID": "a3",
            "path": "apps/tui/src/sheet.rs",
            "additions": 2,
            "deletions": 1
        })];
        source.changes = &changes;
        let board = board(source);
        let prompt = Key::Prompt("u2".into());
        let diff = Key::Diff("u2".into());
        let mut collapsed = [false; LANES];
        collapsed[1] = true;
        assert_eq!(
            board.step_visible(&prompt, Direction::Right, 1, &collapsed),
            Some(diff.clone())
        );
        assert_eq!(
            board.step_visible(&diff, Direction::Left, 1, &collapsed),
            Some(prompt)
        );
    }
}
