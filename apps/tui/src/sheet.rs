use crate::{
    message::display,
    terminal::{self, Hit},
    wire::field,
};
use serde_json::Value;
use std::collections::BTreeSet;

pub(crate) const BOARD_MIN_WIDTH: usize = 120;
pub(crate) const GUTTER: usize = 4;
pub(crate) const LANES: usize = 4;
pub(crate) const LANE_MIN: usize = 24;
pub(crate) const LANE_MAX: usize = 52;
pub(crate) const DETAILS: &str = "details";

const OUTCOME_TOOLS: [&str; 6] = ["shell", "patch", "write", "edit", "subagent", "question"];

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
}

impl Key {
    pub(crate) fn unit(&self) -> Option<&str> {
        match self {
            Self::Folio | Self::Gate(_) => None,
            Self::Prompt(unit)
            | Self::Agent(unit)
            | Self::Child(unit, _)
            | Self::Diff(unit)
            | Self::Shell(unit) => Some(unit),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct State {
    pub view: View,
    pub focus: Option<Key>,
    pub unit: Option<String>,
    pub pinned: bool,
    pub from_board: bool,
    pub composing: bool,
    pub event: Option<(String, usize)>,
    pub top: Option<(String, usize)>,
    pub details: bool,
    pub chosen: bool,
}

impl State {
    pub(crate) fn adapt(&mut self, width: usize) {
        if !self.chosen {
            self.view = if width >= BOARD_MIN_WIDTH {
                View::Board
            } else {
                View::Focus
            };
            self.chosen = true;
        }
    }
}

pub(crate) fn details_hit(unit: &str) -> Hit {
    Hit::Toggle {
        message: unit.into(),
        part: DETAILS.into(),
        target: DETAILS.into(),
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
    result
}

pub(crate) fn outcome_tool(part: &Value) -> bool {
    part["state"]["status"] == "error"
        || OUTCOME_TOOLS.contains(&display(field(part, "name").unwrap_or_default()))
}

fn settled(part: &Value) -> bool {
    matches!(
        field(&part["state"], "status").unwrap_or("completed"),
        "completed" | "error"
    )
}

fn process_message(message: &Value) -> bool {
    matches!(field(message, "type"), Some("recall" | "skill"))
}

fn final_text(messages: &[&Value], span: &Span) -> Option<(usize, usize)> {
    (span.start..span.end).rev().find_map(|index| {
        let message = messages[index];
        (message["type"] == "assistant")
            .then(|| {
                message["content"].as_array().and_then(|parts| {
                    parts.iter().rposition(|part| {
                        part["type"] == "text"
                            && !field(part, "text").unwrap_or_default().trim().is_empty()
                    })
                })
            })
            .flatten()
            .map(|part| (index, part))
    })
}

#[derive(Debug, PartialEq)]
pub(crate) enum Shown {
    Whole,
    Filtered(Value),
    Hidden,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Disclosure {
    pub unit: String,
    pub after: usize,
    pub expanded: bool,
    pub steps: usize,
    pub hidden: usize,
}

/// What the newest unit is doing while it runs: when it started, its steps, its current
/// activity and the time of its newest event.
#[derive(Debug, PartialEq)]
pub(crate) struct Live {
    pub started: Option<u64>,
    pub steps: usize,
    pub current: String,
    pub latest: Option<u64>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Plan {
    pub shown: Vec<Shown>,
    pub disclosures: Vec<Disclosure>,
}

/// Splits resident messages into outcomes and process per prompt unit, using only durable
/// message types, part types and tool kinds.
pub(crate) fn plan(
    messages: &[&Value],
    expanded: &BTreeSet<Hit>,
    all: bool,
    running: bool,
) -> Plan {
    let mut plan = Plan {
        shown: messages.iter().map(|_| Shown::Whole).collect(),
        ..Plan::default()
    };
    let spans = spans(messages);
    let closing = (!running)
        .then(|| {
            messages
                .iter()
                .rposition(|message| message["type"] == "assistant")
        })
        .flatten();
    for (position, span) in spans.iter().enumerate() {
        let active = running && position + 1 == spans.len();
        let open = all || expanded.contains(&details_hit(&span.id));
        let answer = final_text(messages, span);
        let steps = (span.start..span.end)
            .filter(|index| messages[*index]["type"] == "assistant")
            .count();
        let mut hidden = 0;
        for index in span.start..span.end {
            let message = messages[index];
            if process_message(message) {
                hidden += 1;
                if !open {
                    plan.shown[index] = Shown::Hidden;
                }
                continue;
            }
            if message["type"] != "assistant" {
                continue;
            }
            let parts = message["content"].as_array().map_or(&[][..], Vec::as_slice);
            let keep = |at: usize, part: &Value| match field(part, "type") {
                Some("text") => answer == Some((index, at)),
                Some("reasoning") => false,
                Some("tool") => outcome_tool(part) && (!active || settled(part) || delegated(part)),
                _ => true,
            };
            let mut filtered = false;
            for (at, part) in parts.iter().enumerate() {
                if keep(at, part) {
                    continue;
                }
                filtered = true;
                let visible = match field(part, "type") {
                    Some("text" | "reasoning") => {
                        !field(part, "text").unwrap_or_default().trim().is_empty()
                    }
                    Some("tool") => crate::message::tool_visible(part, true),
                    _ => true,
                };
                hidden += usize::from(visible);
            }
            if open || !filtered {
                continue;
            }
            let kept: Vec<_> = parts
                .iter()
                .enumerate()
                .filter(|(at, part)| keep(*at, part))
                .map(|(_, part)| part.clone())
                .collect();
            plan.shown[index] =
                if kept.is_empty() && message["error"].is_null() && closing != Some(index) {
                    Shown::Hidden
                } else {
                    let mut filtered = serde_json::Map::new();
                    if let Some(object) = message.as_object() {
                        filtered.extend(
                            object
                                .iter()
                                .filter(|(key, _)| key.as_str() != "content")
                                .map(|(key, value)| (key.clone(), value.clone())),
                        );
                    }
                    filtered.insert("content".into(), Value::Array(kept));
                    Shown::Filtered(Value::Object(filtered))
                };
        }
        if hidden > 0 {
            plan.disclosures.push(Disclosure {
                unit: span.id.clone(),
                after: span.start,
                expanded: open,
                steps,
                hidden,
            });
        }
    }
    plan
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

/// A subagent call whose child Session already exists: it stays on the thread while it runs.
fn delegated(part: &Value) -> bool {
    display(field(part, "name").unwrap_or_default()) == "subagent"
        && field(&part["state"]["structured"], "sessionID").is_some()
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
    let latest = unit
        .iter()
        .flat_map(|message| {
            let parts = message["content"].as_array().map_or(&[][..], Vec::as_slice);
            std::iter::once(message["time"]["created"].as_u64()).chain(parts.iter().flat_map(
                |part| {
                    [
                        part["state"]["time"]["start"].as_u64(),
                        part["state"]["time"]["end"].as_u64(),
                    ]
                },
            ))
        })
        .flatten()
        .max();
    Some(Live {
        started: first["time"]["created"].as_u64(),
        steps: unit
            .iter()
            .filter(|message| message["type"] == "assistant")
            .count(),
        current,
        latest,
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
        }
    }

    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Running => "●",
            Self::Waiting => "!",
            Self::Done => "✓",
            Self::Failed => "✗",
            Self::Interrupted => "◌",
            Self::NoReply => "○",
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
    pub compacted: bool,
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
    pub kind: EventKind,
    pub label: String,
    pub status: String,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub child: Option<usize>,
}

fn event(message: &str, created: Option<u64>, part: &Value, children: &[Child]) -> Option<Event> {
    match field(part, "type")? {
        "text" => Some(Event {
            message: message.into(),
            kind: EventKind::Reply,
            label: first_line(field(part, "text")?)?,
            status: "completed".into(),
            start: part["time"]["start"].as_u64().or(created),
            end: None,
            child: None,
        }),
        "tool"
            if field(part, "name").map(display) == Some("subagent")
                || crate::message::tool_visible(part, true) =>
        {
            let name = display(field(part, "name").unwrap_or_default());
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
                (_, None) => name.into(),
            };
            let time = &state["time"];
            Some(Event {
                message: message.into(),
                kind,
                label,
                status: field(state, "status").unwrap_or("completed").into(),
                start: time["start"].as_u64().or(created),
                end: time["end"].as_u64(),
                child,
            })
        }
        _ => None,
    }
}

fn task_active(state: &str) -> bool {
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
    let count = spans.len();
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
            let active = input.running && position + 1 == count;
            let waiting = input.gates.iter().any(|gate| gate.session == input.session);
            let outcome = settle(error, active, waiting);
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
                    let time = &part["state"]["time"];
                    Some(Child {
                        message: (*message).into(),
                        started: time["start"].as_u64(),
                        ended: time["end"].as_u64(),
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
                        state: task.and_then(|task| field(task, "state")).map_or_else(
                            || match field(&part["state"], "status") {
                                Some("completed") => "completed".into(),
                                Some("error") => "failed".into(),
                                _ => "running".into(),
                            },
                            str::to_owned,
                        ),
                        result: (part["state"]["status"] == "completed")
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
                let state = field(task, "state").unwrap_or("running");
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
            let changes = input
                .changes
                .iter()
                .filter(|group| {
                    field(group, "placementMessageID").is_some_and(|id| ids.contains(id))
                })
                .filter_map(|group| {
                    Some(FileChange {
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
                    status: field(&part["state"], "status")
                        .unwrap_or("completed")
                        .into(),
                })
                .collect();
            let outcomes = tools
                .iter()
                .filter_map(|(message, part)| {
                    let name = display(field(part, "name").unwrap_or_default());
                    matches!(name, "edit" | "write" | "patch" | "shell" | "question").then(|| {
                        let time = &part["state"]["time"];
                        Step {
                            message: (*message).into(),
                            name: name.into(),
                            target: target(&part["state"]["input"]),
                            status: field(&part["state"], "status")
                                .unwrap_or("completed")
                                .into(),
                            duration: time["end"]
                                .as_u64()
                                .zip(time["start"].as_u64())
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
                    kind: EventKind::Subagent,
                    label: if child.description.is_empty() {
                        child.agent.clone()
                    } else {
                        format!("{} · {}", child.agent, child.description)
                    },
                    status: child.state.clone(),
                    start: child.started.or(started),
                    end: child.ended,
                    child: Some(child_index),
                })
                .collect();
            events.extend(assistants.iter().flat_map(|message| {
                let id = field(message, "id").unwrap_or_default();
                let created = message["time"]["created"].as_u64();
                message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| event(id, created, part, &children))
                    .collect::<Vec<_>>()
            }));
            let current = active
                .then(|| {
                    last.and_then(|message| message["content"].as_array())
                        .and_then(|parts| parts.last())
                        .map(activity)
                })
                .flatten();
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
                compacted: range.iter().any(|message| {
                    message["type"] == "compaction" && message["status"] == "completed"
                }),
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
    pub compacted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Board {
    pub units: Vec<Unit>,
    pub gates: Vec<Gate>,
    pub columns: Vec<Column>,
    pub wires: Vec<Wire>,
    pub older: bool,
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

pub(crate) fn timeline(input: Input) -> Board {
    #[cfg(test)]
    probe::built("timeline");
    let units = units(&input);
    let latest = units.last().map(|unit| Key::Agent(unit.id.clone()));
    Board {
        gates: input
            .gates
            .iter()
            .filter_map(|gate| {
                Some(Gate {
                    input: gate.clone(),
                    raised_by: latest.clone()?,
                })
            })
            .collect(),
        units,
        columns: Vec::new(),
        wires: Vec::new(),
        older: input.older,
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
    let latest = units.last().map(|unit| unit.id.clone());
    let gates = input
        .gates
        .iter()
        .filter_map(|gate| {
            let raised_by = units
                .iter()
                .find_map(|unit| {
                    unit.children
                        .iter()
                        .any(|child| child.session == gate.session)
                        .then(|| Key::Child(unit.id.clone(), gate.session.clone()))
                })
                .or_else(|| latest.clone().map(Key::Agent))?;
            Some(Gate {
                input: gate.clone(),
                raised_by,
            })
        })
        .collect::<Vec<_>>();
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
    }
}

/// Collapses the units before `start` into folio runs split at compaction checkpoints.
pub(crate) fn folios(units: &[Unit]) -> Vec<Folio> {
    let mut result: Vec<Folio> = Vec::new();
    let mut files = BTreeSet::new();
    for unit in units {
        let folio = match result.last_mut() {
            Some(folio) if !folio.compacted => folio,
            _ => {
                files.clear();
                result.push(Folio {
                    first: unit.number,
                    last: unit.number,
                    tools: 0,
                    files: 0,
                    compacted: false,
                });
                result.last_mut().expect("pushed")
            }
        };
        folio.last = unit.number;
        folio.tools += unit.tools;
        files.extend(unit.changes.iter().map(|change| change.path.clone()));
        folio.files = files.len();
        folio.compacted = unit.compacted;
    }
    result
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
                (focus == Some(&Key::Folio))
                    .then(|| remembered.and_then(|id| self.unit_index(id)))
                    .flatten()
            })
            .or(Some(last))
    }

    /// The viewed unit's sheets by role: the folio and prompt, the agents, the artifacts and
    /// the gates.
    pub(crate) fn lanes(&self, unit: usize) -> [Vec<Key>; LANES] {
        let mut lanes: [Vec<Key>; LANES] = Default::default();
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

    /// Moves focus sheet-to-sheet inside the viewed unit. Sideways moves skip empty lanes and
    /// keep the row; leaving the first or last lane enters the neighbouring unit's prompt.
    pub(crate) fn step(&self, from: &Key, direction: Direction, viewed: usize) -> Option<Key> {
        let lanes = self.lanes(viewed);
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
            Direction::Right => match (at + 1..LANES).find(|lane| !lanes[*lane].is_empty()) {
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
                            viewed
                                .checked_sub(1)
                                .and_then(|unit| self.lanes(unit).into_iter().flatten().last())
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
    fn folios_collapse_older_runs_and_split_at_compaction() {
        let mut messages = Vec::new();
        for index in 0..6 {
            messages.push(user(&format!("u{index}"), "prompt", index));
            messages.push(assistant(
                &format!("a{index}"),
                json!([tool(&format!("t{index}"), "read", "completed", json!({}))]),
                Value::Null,
            ));
            if index == 2 {
                messages.push(json!({"id": "c", "type": "compaction", "status": "completed"}));
            }
        }
        let changes = [
            json!({"placementMessageID": "a0", "path": "a.rs"}),
            json!({"placementMessageID": "a1", "path": "a.rs"}),
            json!({"placementMessageID": "a4", "path": "b.rs"}),
        ];
        let units = units(&input(&messages, &changes, false));
        let folios = folios(&units[..5]);
        assert_eq!(folios.len(), 2);
        assert_eq!((folios[0].first, folios[0].last), (1, 3));
        assert_eq!((folios[0].tools, folios[0].files), (3, 1));
        assert!(folios[0].compacted);
        assert_eq!((folios[1].first, folios[1].last), (4, 5));
        assert_eq!(folios[1].files, 1);
    }

    #[test]
    fn active_subagents_survive_compaction_when_launch_tool_is_outside_the_resident_window() {
        let messages = vec![
            json!({"id": "cmp1", "type": "compaction", "status": "completed", "time": {"created": 2_000, "completed": 2_010}}),
            json!({
                "id": "a_post",
                "type": "assistant",
                "agent": "architect",
                "model": {"id": "gpt-6.3-astra"},
                "time": {"created": 2_100},
                "content": [tool("t1", "shell", "completed", json!({"command": "cargo test"}))],
                "error": Value::Null,
            }),
        ];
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
            Key::Child("cmp1".into(), "ses_r3".into())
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
        assert_eq!(board.resolve(None), Some(agent.clone()));
        assert_eq!(board.viewed(None, None), Some(1));
        assert_eq!(board.viewed(Some(&Key::Folio), Some("u1")), Some(0));
        assert_eq!(board.viewed(Some(&Key::Prompt("u1".into())), None), Some(0));
        assert_eq!(board.step(&agent, Direction::Left, 1), Some(prompt.clone()));
        assert_eq!(
            board.step(&agent, Direction::Right, 1),
            Some(Key::Diff("u2".into()))
        );
        assert_eq!(
            board.step(&Key::Shell("u2".into()), Direction::Left, 1),
            Some(agent.clone())
        );
        assert_eq!(board.step(&agent, Direction::Down, 1), None);
        assert_eq!(
            board.step(&Key::Diff("u2".into()), Direction::Down, 1),
            Some(Key::Shell("u2".into()))
        );
        assert_eq!(board.step(&prompt, Direction::Up, 1), Some(Key::Folio));
        assert_eq!(
            board.step(&Key::Folio, Direction::Down, 1),
            Some(prompt.clone())
        );
        assert_eq!(
            board.step(&Key::Folio, Direction::Right, 1),
            Some(agent.clone())
        );
        assert_eq!(
            board.step(&prompt, Direction::Left, 1),
            Some(Key::Prompt("u1".into()))
        );
        assert_eq!(
            board.step(&Key::Shell("u2".into()), Direction::Right, 1),
            None
        );
        assert_eq!(
            board.step(&Key::Agent("u1".into()), Direction::Right, 0),
            Some(prompt)
        );
        assert_eq!(
            board.step(&Key::Shell("u2".into()), Direction::Next, 1),
            Some(Key::Folio)
        );
        assert_eq!(
            board.step(&Key::Folio, Direction::Previous, 1),
            Some(Key::Agent("u1".into()))
        );
        assert_eq!(board.resolve(Some(&Key::Agent("gone".into()))), Some(agent));
    }

    #[test]
    fn output_plan_hides_process_until_details_open() {
        let messages = session();
        let refs = messages.iter().collect::<Vec<_>>();
        let plan = plan(&refs, &BTreeSet::new(), false, false);
        assert_eq!(plan.shown[0], Shown::Whole);
        assert_eq!(plan.shown[1], Shown::Hidden);
        assert_eq!(plan.shown[2], Shown::Whole);
        let Shown::Filtered(fix) = &plan.shown[4] else {
            panic!("{:?}", plan.shown[4]);
        };
        let names = fix["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| {
                field(part, "name")
                    .or(field(part, "text"))
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(names, ["edit", "subagent", "bash", "Fixed."]);
        assert_eq!(
            plan.disclosures,
            [
                Disclosure {
                    unit: "u1".into(),
                    after: 0,
                    expanded: false,
                    steps: 2,
                    hidden: 4,
                },
                Disclosure {
                    unit: "u2".into(),
                    after: 3,
                    expanded: false,
                    steps: 1,
                    hidden: 1,
                },
            ]
        );

        let expanded = BTreeSet::from([details_hit("u1")]);
        let open = super::plan(&refs, &expanded, false, false);
        assert_eq!(open.shown[1], Shown::Whole);
        assert!(open.disclosures[0].expanded);
        let all = super::plan(&refs, &BTreeSet::new(), true, false);
        assert!(all.shown.iter().all(|shown| *shown == Shown::Whole));
    }

    #[test]
    fn output_plan_keeps_errors_and_live_reports_the_current_step() {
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
        let plan = plan(&refs, &BTreeSet::new(), false, true);
        let Shown::Filtered(kept) = &plan.shown[1] else {
            panic!("{:?}", plan.shown[1]);
        };
        let kept = kept["content"].as_array().unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(field(&kept[0], "name"), Some("read"));
        assert_eq!(field(&kept[1], "text"), Some("Interim note"));
        assert_eq!(
            live(&refs),
            Some(Live {
                started: Some(1_000),
                steps: 1,
                current: "Editing apps/tui/src/sheet.rs".into(),
                latest: Some(1_000),
            })
        );
    }
}
