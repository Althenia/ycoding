//! The Atelier Canvas model: one resident prompt unit composed into role lanes.
//!
//! Everything here is derived from the reported transcript, Team children, captured changes
//! and pending request of the selected Session. Nothing is stored and no value is invented:
//! a lane or sheet exists only when the Session reported what it shows.

use serde_json::Value;
use ycoding_client::atelier::{
    Segment,
    eval::{self, State},
    spec::{self, Control, Spec, ViewBody},
};

use crate::{
    captured_origin::CapturedOrigins,
    ui::{Message, MessagePart, TeamChild},
};

pub const SUBAGENTS: usize = 4;
pub const FILES: usize = 3;
pub const SHELLS: usize = 2;
pub const DIFF_LINES: usize = 8;
pub const WIDE_MIN: f32 = 1280.;
pub const MEDIUM_MIN: f32 = 768.;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum View {
    #[default]
    Canvas,
    Focus,
    Timeline,
}

impl View {
    pub const ALL: [Self; 3] = [Self::Canvas, Self::Focus, Self::Timeline];

    pub fn label(self) -> &'static str {
        match self {
            Self::Canvas => "Board",
            Self::Focus => "Focus",
            Self::Timeline => "Timeline",
        }
    }

    pub fn next(self, step: isize) -> Self {
        let index = Self::ALL.iter().position(|view| *view == self).unwrap_or(0) as isize;
        Self::ALL[(index + step).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Running,
    Done,
    Failed,
    Interrupted,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub digest: String,
    pub bytes: u64,
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        matches!(
            self.mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Shell {
    pub message: String,
    pub part: String,
    pub title: String,
    pub command_preview: Option<String>,
    pub summary: Option<String>,
    pub status: String,
    pub started: Option<u64>,
}

impl Shell {
    pub fn key(&self) -> String {
        attempt_key(&self.message, &self.part)
    }
}

pub(crate) fn attempt_key(message: &str, part: &str) -> String {
    format!("shell:{message}:{part}")
}

pub(crate) fn attempt_message(key: &str) -> Option<&str> {
    key.strip_prefix("shell:")?
        .split_once(':')
        .map(|(message, _)| message)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Pin {
    pub reference: std::sync::Arc<ycoding_client::atelier::Evidence>,
    pub part: String,
    pub status: String,
}

impl Pin {
    pub fn resolve(&self, state: &crate::ui::State) -> Option<ycoding_client::atelier::Evidence> {
        let revision = state.connection.revision()?;
        let chat = &state.chat;
        let pages = chat.transcript_pages.as_ref();
        let session = &self.reference.session_id;
        if chat.selected_session.as_ref() != Some(session)
            || &chat.session.as_ref()?.id != session
            || chat.transcript_refresh_error.is_some()
            || pages.is_some_and(|p| {
                p.revision != revision
                    || p.generation != state.connection.generation
                    || &p.page.session != session
            })
        {
            return None;
        }
        let messages = crate::view::visible(&chat.transcript, Some(revision))?;
        let key = attempt_key(&self.reference.message_id, &self.part);
        let actual = Attempt::find(messages, &key)?.reference(state)?;
        (actual == *self.reference).then_some(actual)
    }
}

pub(crate) struct Attempt<'a> {
    pub message: &'a Message,
    pub part: &'a MessagePart,
    pub id: &'a str,
    pub title: String,
    pub status: &'a str,
    pub summary: Option<String>,
    pub shell: bool,
}

impl<'a> Attempt<'a> {
    fn new(message: &'a Message, part: &'a MessagePart) -> Option<Self> {
        let MessagePart::Tool {
            id,
            name,
            status,
            input,
            time,
            structured,
            error,
            executed,
            ..
        } = part
        else {
            return None;
        };
        let (status, outcome) = tool_outcome(name, status, structured.as_deref(), error.is_some());
        let shell = matches!(name.as_str(), "shell" | "bash");
        let title = if shell {
            tool_field(input, "commandPreview")
                .or_else(|| tool_field(input, "description"))
                .unwrap_or_else(|| "Shell".into())
        } else {
            crate::view::format_tool_name(part.image_outcome().unwrap_or(name), *executed).0
        };
        let summary = [outcome, crate::view::format_tool_duration(*time)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        Some(Self {
            message,
            part,
            id,
            title,
            status,
            shell,
            summary: (!summary.is_empty()).then_some(summary),
        })
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn key(&self) -> String {
        attempt_key(&self.message.id, self.id)
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn all(messages: &'a [Message]) -> impl DoubleEndedIterator<Item = Self> {
        messages.iter().flat_map(|message| {
            message
                .parts
                .iter()
                .filter_map(move |part| Self::new(message, part))
        })
    }

    pub fn find(messages: &'a [Message], key: &str) -> Option<Self> {
        let mut matching = messages.iter().filter(|message| key.strip_prefix("shell:").and_then(|s| s.strip_prefix(&message.id)).is_some_and(|suffix| suffix.starts_with(':')))
            .flat_map(|message| message.parts.iter().filter_map(move |part| {
                if matches!(part, MessagePart::Tool { id, .. } if attempt_key(&message.id, id) == key) { Self::new(message, part) } else { None }
            }));
        let first = matching.next()?;
        matching.next().is_none().then_some(first)
    }

    pub fn component(&self) -> ycoding_client::atelier::Component {
        let MessagePart::Tool {
            name,
            input,
            content,
            structured,
            result,
            error,
            ..
        } = self.part
        else {
            unreachable!()
        };
        let output = content
            .first()
            .or(result.as_ref())
            .or_else(|| error.as_ref().map(|err| &err.message))
            .map_or("", String::as_str);
        let mut component = ycoding_client::atelier::tool_component(
            self.part.image_outcome().unwrap_or(name),
            input,
            structured.as_deref(),
            output,
        );
        component.text = crate::view::safe_text(&component.text);
        component
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn previous_success(
        &self,
        messages: &'a [Message],
        state: &crate::ui::State,
    ) -> Option<Self> {
        let pages = state.chat.transcript_pages.as_ref()?;
        if !self.shell
            || Some(pages.revision) != state.connection.revision()
            || pages.generation != state.connection.generation
            || state.chat.selected_session.as_ref() != Some(&pages.page.session)
            || state.chat.transcript_refresh_error.is_some()
        {
            return None;
        }
        let mut selected = None;
        for message in pages.page.messages.iter().rev() {
            let Some(parts) = message["content"].as_array() else {
                continue;
            };
            for part in parts.iter().rev() {
                if part["type"] != "tool"
                    || !matches!(part["name"].as_str(), Some("shell" | "bash"))
                {
                    continue;
                }
                let status = &part["state"];
                let input = &status["input"];
                let Some(command) = input["command"].as_str().filter(|s| !s.trim().is_empty())
                else {
                    continue;
                };
                let identity = (command, &input["workdir"]);
                if message["id"] == self.message.id && part["id"] == self.id {
                    selected = Some(identity);
                    continue;
                }
                let result = &status["structured"];
                if selected == Some(identity)
                    && status["status"] == "completed"
                    && status["error"].is_null()
                    && result["exit"].as_f64() == Some(0.)
                    && result["timeout"] != true
                    && result["memoryLimit"] != true
                {
                    let prior = Self::find(
                        messages,
                        &attempt_key(message["id"].as_str()?, part["id"].as_str()?),
                    )?;
                    return (prior.status == "completed" && prior.shell).then_some(prior);
                }
            }
        }
        None
    }

    fn reference(&self, state: &crate::ui::State) -> Option<ycoding_client::atelier::Evidence> {
        let session = state.chat.selected_session.as_deref()?;
        let MessagePart::Tool {
            name,
            status,
            input,
            content,
            structured,
            result,
            error,
            time,
            executed,
            ..
        } = self.part
        else {
            return None;
        };
        if !matches!(self.status, "completed" | "failed" | "error") || self.id.is_empty() {
            return None;
        }
        let component = self.component();
        let revision = if let Some(history) = &state.chat.transcript_pages {
            let page = &history.page;
            let message = page
                .messages
                .iter()
                .find(|message| message["id"] == self.message.id)?;
            let mut parts = message["content"]
                .as_array()?
                .iter()
                .filter(|p| p["type"] == "tool" && p["id"] == self.id);
            let part = parts.next()?;
            if parts.next().is_some() || part["name"] != *name || part["state"]["status"] != *status
            {
                return None;
            }
            let bytes = serde_json::to_vec(&(
                page.origin.as_ref().map(url::Url::as_str),
                &page.epoch,
                part,
            ))
            .ok()?;
            Some(ycoding_protocol::transcript::segment_revision(&bytes))
        } else {
            None
        };
        let source = serde_json::to_string(&(
            revision,
            name,
            status,
            input,
            content,
            structured,
            result,
            error.as_ref().map(|err| (&err.kind, &err.message)),
            time.created,
            time.ran,
            time.completed,
            executed,
        ))
        .ok()?;
        if source.len() > 1024 * 1024 {
            return None;
        }
        Some(ycoding_client::atelier::Evidence {
            session_id: session.into(),
            message_id: self.message.id.clone(),
            event_id: format!("tool:{}", self.id),
            label: format!(
                "{} · {}",
                crate::view::safe_text(&component.title),
                self.status
            ),
            excerpt: component.text,
            source,
        })
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn pin(&self, state: &crate::ui::State) -> Option<Pin> {
        let pin = Pin {
            reference: std::sync::Arc::new(self.reference(state)?),
            part: self.id.into(),
            status: self.status.into(),
        };
        pin.resolve(state).map(|_| pin)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Recorded {
    Shell(usize),
    Tool {
        key: String,
        title: String,
        status: String,
        started: Option<u64>,
        duration: Option<String>,
    },
    Reply {
        ordinal: usize,
        title: String,
        status: Status,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Step {
    pub message: usize,
    pub shortened: bool,
    pub agent: Option<String>,
    pub completed: Option<u64>,
    pub parts: Vec<Recorded>,
    pub failure: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unit {
    pub id: String,
    pub prompt: Option<String>,
    pub attachments: Vec<Attachment>,
    pub status: Status,
    pub steps: usize,
    pub tools: usize,
    pub agent: Option<String>,
    pub answer: Option<String>,
    pub source: String,
    pub blocks: Vec<AnswerBlock>,
    pub tool_children: Vec<String>,
    pub shells: Vec<Shell>,
    pub(crate) recorded: Vec<Step>,
    pub message_ids: Vec<String>,
    pub started: u64,
    pub ended: Option<u64>,
}

pub(crate) fn text_run_start(parts: &[MessagePart], ordinal: usize) -> usize {
    let kind = |part: &MessagePart| match part {
        MessagePart::Tool { .. } => 0,
        MessagePart::Reasoning(_) => 1,
        MessagePart::Video(_) => 4,
        _ => 2,
    };
    let mut start = ordinal;
    let mut last = None;
    for (index, part) in parts.iter().enumerate().take(ordinal + 1) {
        let visible = match part {
            MessagePart::Text(text) | MessagePart::Reply { text, .. } => !text.trim().is_empty(),
            MessagePart::Reasoning(part) => !part.text.trim().is_empty(),
            MessagePart::GeneratedImage(_) => false,
            _ => true,
        };
        if visible && last != Some(kind(part)) {
            start = index;
            last = Some(kind(part));
        }
    }
    start
}

fn tool_field(input: &str, field: &str) -> Option<String> {
    serde_json::from_str::<Value>(input)
        .ok()?
        .get(field)?
        .as_str()
        .map(str::to_owned)
}

pub(crate) fn child_session(structured: Option<&str>) -> Option<String> {
    let value = serde_json::from_str::<Value>(structured?).ok()?;
    value
        .get("sessionID")
        .or_else(|| value.pointer("/metadata/sessionID"))?
        .as_str()
        .map(str::to_owned)
}

pub(crate) fn tool_outcome<'a>(
    name: &str,
    status: &'a str,
    structured: Option<&str>,
    has_error: bool,
) -> (&'a str, Option<String>) {
    let status = if has_error { "failed" } else { status };
    if !matches!(name, "shell" | "bash") {
        return (status, None);
    }
    let Some(result) = structured.and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
        return (status, None);
    };
    if result["timeout"] == true {
        return ("failed", Some("Timed out".into()));
    }
    if result["memoryLimit"] == true {
        return ("failed", Some("Memory limit".into()));
    }
    let Some(code) = result["exit"].as_f64().filter(|n| n.fract() == 0.) else {
        return (status, None);
    };
    (
        if code == 0. { status } else { "failed" },
        Some(format!("exit {code}")),
    )
}

fn finish(mut unit: Unit, running: bool, latest: bool) -> Unit {
    unit.status = if running && latest {
        Status::Running
    } else if unit.steps == 0 && unit.prompt.is_some() {
        Status::Interrupted
    } else if unit.status == Status::Failed {
        Status::Failed
    } else {
        Status::Done
    };
    unit
}

/// Groups the resident messages into prompt units. A unit opens at a user prompt and runs
/// through the replies before the next one; replies with no resident prompt open a unit of
/// their own with no prompt text.
pub fn units(messages: &[Message], running: bool) -> Vec<Unit> {
    let mut units: Vec<Unit> = Vec::new();
    for message in messages {
        if message.from_user {
            let attachments = message
                .parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Attachment {
                        name,
                        mime,
                        digest,
                        bytes,
                    } => Some(Attachment {
                        name: name.clone(),
                        mime: mime.clone(),
                        digest: digest.clone(),
                        bytes: *bytes,
                    }),
                    _ => None,
                })
                .collect::<Vec<_>>();
            if message.text.trim().is_empty() && attachments.is_empty() {
                continue;
            }
            units.push(Unit {
                id: message.id.clone(),
                prompt: Some(message.text.clone()).filter(|text| !text.trim().is_empty()),
                attachments,
                status: Status::Done,
                steps: 0,
                tools: 0,
                agent: None,
                answer: None,
                source: String::new(),
                blocks: Vec::new(),
                tool_children: Vec::new(),
                shells: Vec::new(),
                recorded: Vec::new(),
                message_ids: vec![message.id.clone()],
                started: message.created,
                ended: None,
            });
            continue;
        }
        if units.is_empty() {
            units.push(Unit {
                id: message.id.clone(),
                prompt: None,
                attachments: Vec::new(),
                status: Status::Done,
                steps: 0,
                tools: 0,
                agent: None,
                answer: None,
                source: String::new(),
                blocks: Vec::new(),
                tool_children: Vec::new(),
                shells: Vec::new(),
                recorded: Vec::new(),
                message_ids: Vec::new(),
                started: message.created,
                ended: None,
            });
        }
        let unit = units.last_mut().expect("a unit opens before its replies");
        unit.message_ids.push(message.id.clone());
        unit.steps += 1;
        unit.agent = Some(message.author.clone()).filter(|author| !author.trim().is_empty());
        let mut step = Step {
            message: unit.message_ids.len() - 1,
            shortened: message.shortened(),
            agent: unit.agent.clone(),
            completed: None,
            parts: Vec::new(),
            failure: None,
        };
        let mut has_text = false;
        for (ordinal, part) in message.parts.iter().enumerate() {
            match part {
                MessagePart::Text(text) | MessagePart::Reply { text, .. }
                    if !text.trim().is_empty() =>
                {
                    has_text = true;
                    let failed = if let MessagePart::Reply {
                        completed, failed, ..
                    } = part
                    {
                        step.completed = *completed;
                        *failed
                    } else {
                        step.completed = (!message.streaming).then_some(message.created);
                        false
                    };
                    unit.record_reply(
                        &mut step,
                        message,
                        (ordinal, text_run_start(&message.parts, ordinal)),
                        text,
                        failed,
                    );
                }
                MessagePart::Tool {
                    id,
                    name,
                    status,
                    input,
                    structured,
                    error,
                    time,
                    executed,
                    ..
                } => {
                    unit.tools += 1;
                    let (status, outcome) =
                        tool_outcome(name, status, structured.as_deref(), error.is_some());
                    if unit.answer.is_none() && matches!(status, "failed" | "error") {
                        unit.status = Status::Failed;
                    }
                    if matches!(name.as_str(), "subagent" | "task")
                        && let Some(child) = child_session(structured.as_deref())
                    {
                        if !unit.tool_children.contains(&child) {
                            unit.tool_children.push(child);
                        }
                        continue;
                    }
                    match name.as_str() {
                        "shell" | "bash" => {
                            let duration = crate::view::format_tool_duration(*time);
                            let summary = [outcome, duration]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" · ");
                            step.parts.push(Recorded::Shell(unit.shells.len()));
                            unit.shells.push(Shell {
                                message: message.id.clone(),
                                part: id.clone(),
                                title: tool_field(input, "description")
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or_else(|| {
                                        format!("Command {:02}", unit.shells.len() + 1)
                                    }),
                                command_preview: tool_field(input, "commandPreview"),
                                summary: (!summary.is_empty()).then_some(summary),
                                status: status.into(),
                                started: time.created.or(time.ran),
                            });
                        }
                        _ => step.parts.push(Recorded::Tool {
                            key: format!("tool:{}:{id}", message.id),
                            title: match name.as_str() {
                                "edit" => "Edit file".into(),
                                "write" => "Write file".into(),
                                "patch" | "apply_patch" => "Apply patch".into(),
                                "read" => "Read file".into(),
                                _ => crate::view::safe_text(
                                    &crate::view::format_tool_name(
                                        part.image_outcome().unwrap_or(name),
                                        *executed,
                                    )
                                    .0,
                                ),
                            },
                            status: status.into(),
                            started: time.created.or(time.ran),
                            duration: crate::view::format_tool_duration(*time),
                        }),
                    }
                }
                MessagePart::Video(card) => {
                    unit.tools += 1;
                    step.parts.push(Recorded::Tool {
                        key: format!("tool:{}:{}:{}", message.id, card.tool, card.index),
                        title: format!("Video · {}", card.job.stage.label()),
                        status: card.job.stage.as_str().into(),
                        started: card.time.created.or(card.time.ran),
                        duration: crate::view::format_tool_duration(card.time),
                    });
                }
                MessagePart::Failure { message, completed } => {
                    step.completed = *completed;
                    step.failure = Some(message.clone());
                    unit.status = Status::Failed;
                    let title = crate::timeline::first_line(message, 72);
                    if let Some(Recorded::Reply { title: last, .. }) = step.parts.last_mut() {
                        *last = title;
                    } else {
                        step.parts.push(Recorded::Reply {
                            ordinal,
                            title,
                            status: Status::Failed,
                        });
                    }
                    if !has_text {
                        unit.answer = None;
                    }
                }
                _ => {}
            }
        }
        if !has_text && !message.text.trim().is_empty() {
            step.completed = (!message.streaming).then_some(message.created);
            unit.record_reply(
                &mut step,
                message,
                (message.parts.len(), message.parts.len()),
                &message.text,
                false,
            );
        }
        if step.shortened && !has_text && message.text.trim().is_empty() && step.failure.is_none() {
            unit.answer = None;
            step.parts.push(Recorded::Reply {
                ordinal: message.parts.len(),
                title: "Read the whole message in Focus.".into(),
                status: if message.streaming {
                    Status::Running
                } else {
                    unit.status
                },
            });
        }
        unit.ended = step.completed.or(Some(message.created));
        unit.recorded.push(step);
    }
    let last = units.len().saturating_sub(1);
    units
        .into_iter()
        .enumerate()
        .map(|(index, unit)| finish(unit, running, index == last))
        .collect()
}

impl Unit {
    pub(crate) fn failure(&self) -> Option<&str> {
        self.recorded.last()?.failure.as_deref()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn preview_notice(&self) -> Option<&'static str> {
        self.recorded
            .last()?
            .shortened
            .then_some("Shortened reply. Read the whole message in Focus.")
    }

    fn record_reply(
        &mut self,
        step: &mut Step,
        message: &Message,
        (ordinal, part): (usize, usize),
        text: &str,
        failed: bool,
    ) {
        let text = if step.shortened {
            message.display_text(text).into_owned()
        } else {
            self.source.push_str(text);
            self.source.push_str("\n\n");
            self.read_answer(&message.id, part, text)
        };
        self.status = if failed {
            Status::Failed
        } else if message.streaming {
            Status::Running
        } else {
            Status::Done
        };
        step.parts.push(Recorded::Reply {
            ordinal,
            title: crate::timeline::first_line(&text, 72),
            status: self.status,
        });
        self.answer = Some(text);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnswerBlock {
    pub message: String,
    pub part: u64,
    pub block: String,
    pub title: String,
    pub scenario: String,
}

pub fn result_summary(spec: &Spec, values: &State) -> String {
    let evaluation = eval::evaluate(spec, values);
    let items = spec
        .views
        .iter()
        .find_map(|view| match &view.body {
            ViewBody::Values { items } => Some(items.clone()),
            _ => None,
        })
        .unwrap_or_else(|| spec.inputs.iter().map(|input| input.id.clone()).collect());
    items
        .iter()
        .filter_map(|id| eval::display(spec, values, &evaluation, id))
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn scenario_position(spec: &Spec, values: &State, input: &str, scenarios: &[String]) -> String {
    let names: Vec<&str> = scenarios
        .iter()
        .map(|id| {
            spec.scenarios
                .iter()
                .find(|scenario| &scenario.id == id)
                .map_or(id.as_str(), |scenario| scenario.label.as_str())
        })
        .collect();
    let current = match values.get(input) {
        Some(spec::Value::Number(value)) => *value,
        _ => 0.,
    };
    if eval::set(spec, values, input, spec::Value::Number(current))
        .is_ok_and(|blended| &blended != values)
    {
        return "Manual settings".into();
    }
    let lower = (current.floor() as usize).min(names.len().saturating_sub(1));
    let fraction = current - current.floor();
    if fraction < 0.005 {
        return format!("{} preset", names.get(lower).copied().unwrap_or_default());
    }
    format!(
        "{:.0} % {} + {:.0} % {}",
        (1. - fraction) * 100.,
        names.get(lower).copied().unwrap_or_default(),
        fraction * 100.,
        names.get(lower + 1).copied().unwrap_or_default()
    )
}

pub fn scenario_line(spec: &Spec, values: &State) -> String {
    let choices = spec.inputs.iter().filter_map(|input| match &input.control {
        Control::Scenario { scenarios, .. } => {
            Some(scenario_position(spec, values, &input.id, scenarios))
        }
        Control::Segmented { options, .. } => {
            let Some(spec::Value::Number(value)) = values.get(&input.id) else {
                return None;
            };
            options
                .iter()
                .find(|option| option.value == *value)
                .map(|option| format!("{} {}", input.label, option.label))
        }
        _ => None,
    });
    std::iter::once(result_summary(spec, values))
        .chain(choices)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Unit {
    fn read_answer(&mut self, message: &str, part: usize, text: &str) -> String {
        if !text.contains("```ycoding-ui") {
            return text.to_owned();
        }
        let compiled = ycoding_client::atelier::compile(text);
        let mut readable = String::new();
        for segment in &compiled.segments {
            match segment {
                Segment::Text(prose) => readable.push_str(prose),
                Segment::Block(id) => {
                    let Some(block) = compiled.block(id) else {
                        continue;
                    };
                    readable.push_str(&format!("▸ {}\n", block.spec.title));
                    self.blocks.retain(|known| {
                        known.message != message || known.block != *id || known.part != part as u64
                    });
                    self.blocks.push(AnswerBlock {
                        message: message.to_owned(),
                        part: part as u64,
                        block: id.clone(),
                        title: block.spec.title.clone(),
                        scenario: scenario_line(&block.spec, &eval::defaults(&block.spec)),
                    });
                }
                Segment::Legacy(index) => {
                    if let Some(item) = compiled.legacy.get(*index) {
                        readable.push_str(&format!("▸ {}\n", item.title));
                    }
                }
                Segment::Issue(_) | Segment::Pending => {}
            }
        }
        readable
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gate {
    pub key: String,
    pub kind: &'static str,
    pub title: String,
    pub owner: String,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Lane {
    Prompt,
    Agents,
    Artifacts,
    Gate,
}

impl Lane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Prompt => "Prompt",
            Self::Agents => "Agents",
            Self::Artifacts => "Artifacts",
            Self::Gate => "Gate",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffKind {
    Added,
    Removed,
    Context,
    Hunk,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffFile {
    pub message: String,
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Sheet {
    Prompt,
    Agent,
    Subagent(Box<TeamChild>),
    More(usize),
    Diff {
        files: Vec<DiffFile>,
        hidden: usize,
        additions: u64,
        deletions: u64,
        excerpt: Vec<DiffLine>,
    },
    Shells {
        shells: Vec<Shell>,
        hidden: usize,
    },
    Gate(Gate),
    Live(Box<LiveSheet>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Placed {
    pub id: String,
    pub lane: Lane,
    pub sheet: Sheet,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tone {
    Structure,
    Pending,
    Settled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Canvas {
    pub index: Option<usize>,
    pub total: usize,
    pub latest: bool,
    pub unit: Option<Unit>,
    pub lanes: Vec<(Lane, Vec<Placed>)>,
    pub links: Vec<Link>,
    pub older_history: bool,
}

pub struct Input<'a> {
    pub session: Option<&'a str>,
    pub units: &'a [Unit],
    pub children: &'a [TeamChild],
    pub origins: Option<&'a CapturedOrigins>,
    pub gates: Vec<Gate>,
    pub older_history: bool,
    pub picked: Option<usize>,
    pub live: Option<LiveSheet>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveSheet {
    pub anchor: Option<String>,
    pub title: String,
    pub state: String,
    pub step: Option<String>,
    pub outcome: Option<String>,
    pub decisions: u64,
}

pub fn clamp_unit(total: usize, picked: Option<usize>) -> Option<usize> {
    match (total, picked) {
        (0, _) => None,
        (total, None) => Some(total - 1),
        (total, Some(index)) => Some(index.min(total - 1)),
    }
}

pub(crate) fn count_patch(patch: &str) -> (u64, u64) {
    patch.lines().fold((0, 0), |(added, removed), line| {
        if line.starts_with("+++") || line.starts_with("---") {
            (added, removed)
        } else if line.starts_with('+') {
            (added + 1, removed)
        } else if line.starts_with('-') {
            (added, removed + 1)
        } else {
            (added, removed)
        }
    })
}

pub(crate) fn excerpt(patch: &str) -> Vec<DiffLine> {
    patch
        .lines()
        .filter(|line| {
            !(line.starts_with("diff ")
                || line.starts_with("index ")
                || line.starts_with("+++")
                || line.starts_with("---"))
        })
        .take(DIFF_LINES)
        .map(|line| DiffLine {
            kind: if line.starts_with("@@") {
                DiffKind::Hunk
            } else if line.starts_with('+') {
                DiffKind::Added
            } else if line.starts_with('-') {
                DiffKind::Removed
            } else {
                DiffKind::Context
            },
            text: line.to_owned(),
        })
        .collect()
}

fn diff_sheet(unit: &Unit, origins: Option<&CapturedOrigins>) -> Option<Placed> {
    let groups = origins?
        .groups
        .iter()
        .filter(|group| unit.message_ids.contains(&group.message))
        .collect::<Vec<_>>();
    if groups.is_empty() {
        return None;
    }
    let mut files: Vec<DiffFile> = Vec::new();
    let mut shown = Vec::new();
    for group in &groups {
        if group.files.is_empty() {
            files.push(DiffFile {
                message: group.message.clone(),
                path: group.path.clone(),
                additions: group.additions,
                deletions: group.deletions,
            });
            continue;
        }
        for file in &group.files {
            let (additions, deletions) = file.patch.as_deref().map_or((0, 0), count_patch);
            files.push(DiffFile {
                message: group.message.clone(),
                path: file.path.clone(),
                additions,
                deletions,
            });
            if let Some(patch) = &file.patch {
                shown.push(patch.as_str());
            }
        }
    }
    let additions = files.iter().map(|file| file.additions).sum();
    let deletions = files.iter().map(|file| file.deletions).sum();
    let hidden = files.len().saturating_sub(FILES);
    files.truncate(FILES);
    Some(Placed {
        id: format!("diff:{}", unit.id),
        lane: Lane::Artifacts,
        sheet: Sheet::Diff {
            files,
            hidden,
            additions,
            deletions,
            excerpt: shown.first().map_or_else(Vec::new, |patch| excerpt(patch)),
        },
    })
}

fn child_active(status: &str) -> bool {
    matches!(
        status,
        "running"
            | "waiting"
            | "starting"
            | "streaming"
            | "active"
            | "busy"
            | "pending"
            | "queued"
            | "supervising"
            | "cancelling"
    )
}

/// The Team children that belong to a unit: those its Subagent tool calls name, plus those
/// created inside its reported time window that no other unit names, plus pre-window children
/// still active or settled at or after the first resident unit started.
fn unit_children<'a>(input: &Input<'a>, index: usize) -> Vec<&'a TeamChild> {
    let unit = &input.units[index];
    let named_elsewhere =
        |child: &TeamChild| {
            input.units.iter().enumerate().any(|(other, unit)| {
                other != index && unit.tool_children.contains(&child.session_id)
            })
        };
    let until = input
        .units
        .get(index + 1)
        .map_or(u64::MAX, |next| next.started);
    input
        .children
        .iter()
        .filter(|child| {
            unit.tool_children.contains(&child.session_id)
                || (!named_elsewhere(child)
                    && child.created.is_some_and(|created| {
                        (created >= unit.started && created < until)
                            || (index == 0
                                && created < unit.started
                                && (child_active(&child.status)
                                    || child
                                        .updated
                                        .is_some_and(|updated| updated >= unit.started)))
                    }))
        })
        .collect()
}

/// The Board: every resident unit composed into its own lanes, oldest first, and the
/// chronological links that join each prompt to the next one. Pending gates sit only on the
/// newest unit, as in [`canvas`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Board {
    pub groups: Vec<Canvas>,
    pub sequence: Vec<(String, String)>,
    pub older_history: bool,
}

pub fn board(input: &Input<'_>) -> Board {
    let groups = (0..input.units.len())
        .map(|position| compose(input, Some(position)))
        .collect::<Vec<_>>();
    let sequence = input
        .units
        .windows(2)
        .map(|pair| {
            (
                format!("prompt:{}", pair[0].id),
                format!("prompt:{}", pair[1].id),
            )
        })
        .collect();
    Board {
        groups,
        sequence,
        older_history: input.older_history,
    }
}

/// Composes the displayed unit into lanes: the prompt, the root agent with its subagents,
/// the artifacts it produced and the decision the unit waits on.
pub fn canvas(input: &Input<'_>) -> Canvas {
    compose(input, clamp_unit(input.units.len(), input.picked))
}

fn compose(input: &Input<'_>, index: Option<usize>) -> Canvas {
    let total = input.units.len();
    let Some(position) = index else {
        return Canvas {
            index,
            total,
            latest: true,
            unit: None,
            lanes: Vec::new(),
            links: Vec::new(),
            older_history: input.older_history,
        };
    };
    let unit = input.units[position].clone();
    let latest = position + 1 == total;
    let prompt = Placed {
        id: format!("prompt:{}", unit.id),
        lane: Lane::Prompt,
        sheet: Sheet::Prompt,
    };
    let settled = unit.status == Status::Done;
    let mut links = Vec::new();
    let agent = (unit.steps > 0 || unit.status == Status::Running).then(|| Placed {
        id: format!("agent:{}", unit.id),
        lane: Lane::Agents,
        sheet: Sheet::Agent,
    });
    let source = agent.as_ref().unwrap_or(&prompt).id.clone();
    if let Some(agent) = &agent {
        links.push(Link {
            from: prompt.id.clone(),
            to: agent.id.clone(),
            tone: if settled {
                Tone::Settled
            } else {
                Tone::Structure
            },
        });
    }
    let mut agents: Vec<Placed> = agent.into_iter().collect();
    let children = unit_children(input, position);
    for child in children.iter().take(SUBAGENTS) {
        let sheet = Placed {
            id: format!("subagent:{}", child.session_id),
            lane: Lane::Agents,
            sheet: Sheet::Subagent(Box::new((*child).clone())),
        };
        links.push(Link {
            from: source.clone(),
            to: sheet.id.clone(),
            tone: if child.status == "completed" {
                Tone::Settled
            } else {
                Tone::Structure
            },
        });
        agents.push(sheet);
    }
    if children.len() > SUBAGENTS {
        agents.push(Placed {
            id: format!("more:{}", unit.id),
            lane: Lane::Agents,
            sheet: Sheet::More(children.len() - SUBAGENTS),
        });
    }
    let mut artifacts = Vec::new();
    artifacts.extend(diff_sheet(&unit, input.origins));
    if !unit.shells.is_empty() {
        let hidden = unit.shells.len().saturating_sub(SHELLS);
        artifacts.push(Placed {
            id: format!("shell:{}", unit.id),
            lane: Lane::Artifacts,
            sheet: Sheet::Shells {
                hidden,
                shells: unit.shells[hidden..].to_vec(),
            },
        });
    }
    if let Some(live) = input.live.as_ref().filter(|live| {
        let anchored = live.anchor.as_ref().filter(|anchor| {
            input
                .units
                .iter()
                .any(|unit| unit.message_ids.contains(anchor))
        });
        anchored.map_or(latest, |anchor| unit.message_ids.contains(anchor))
    }) {
        artifacts.push(Placed {
            id: format!("live:{}", unit.id),
            lane: Lane::Artifacts,
            sheet: Sheet::Live(Box::new(live.clone())),
        });
    }
    for sheet in &artifacts {
        links.push(Link {
            from: source.clone(),
            to: sheet.id.clone(),
            tone: if settled {
                Tone::Settled
            } else {
                Tone::Structure
            },
        });
    }
    let gates = input
        .gates
        .iter()
        .filter(|_| latest)
        .map(|gate| Placed {
            id: format!("gate:{}", gate.key),
            lane: Lane::Gate,
            sheet: Sheet::Gate(gate.clone()),
        })
        .collect::<Vec<_>>();
    for gate in &gates {
        let Sheet::Gate(raised) = &gate.sheet else {
            continue;
        };
        let raiser = agents
            .iter()
            .find(|sheet| matches!(&sheet.sheet, Sheet::Subagent(child) if child.session_id == raised.owner))
            .map_or_else(|| source.clone(), |sheet| sheet.id.clone());
        links.push(Link {
            from: gate.id.clone(),
            to: raiser,
            tone: Tone::Pending,
        });
    }
    let lanes = [
        (Lane::Prompt, vec![prompt]),
        (Lane::Agents, agents),
        (Lane::Artifacts, artifacts),
        (Lane::Gate, gates),
    ]
    .into_iter()
    .filter(|(_, sheets)| !sheets.is_empty())
    .collect();
    Canvas {
        index,
        total,
        latest,
        unit: Some(unit),
        lanes,
        links,
        older_history: input.older_history,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Columns {
    One,
    Two,
    Four,
}

pub fn columns(width: f32) -> Columns {
    if width >= WIDE_MIN {
        Columns::Four
    } else if width >= MEDIUM_MIN {
        Columns::Two
    } else {
        Columns::One
    }
}

impl Columns {
    /// Wires join lanes that sit side by side; reflowed layouts draw none.
    pub fn wired(self) -> bool {
        self == Self::Four
    }

    /// The lanes grouped into rows: one row when wide, pairs when medium with the gate on its
    /// own full-width row, one lane per row when narrow.
    pub fn rows(self, canvas: &Canvas) -> Vec<Vec<Lane>> {
        let lanes = canvas
            .lanes
            .iter()
            .map(|(lane, _)| *lane)
            .collect::<Vec<_>>();
        match self {
            Self::Four => vec![lanes],
            Self::One => lanes.into_iter().map(|lane| vec![lane]).collect(),
            Self::Two => {
                let (gate, rest): (Vec<_>, Vec<_>) =
                    lanes.into_iter().partition(|lane| *lane == Lane::Gate);
                rest.chunks(2)
                    .map(<[Lane]>::to_vec)
                    .chain(gate.into_iter().map(|lane| vec![lane]))
                    .collect()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Keyboard travel between sheets: left and right change lane keeping the row when it
/// exists; up and down move inside a lane.
pub fn neighbor(canvas: &Canvas, id: &str, direction: Direction) -> Option<String> {
    let lane = canvas
        .lanes
        .iter()
        .position(|(_, sheets)| sheets.iter().any(|sheet| sheet.id == id))?;
    let row = canvas.lanes[lane]
        .1
        .iter()
        .position(|sheet| sheet.id == id)?;
    match direction {
        Direction::Up => canvas.lanes[lane]
            .1
            .get(row.checked_sub(1)?)
            .map(|s| s.id.clone()),
        Direction::Down => canvas.lanes[lane].1.get(row + 1).map(|s| s.id.clone()),
        Direction::Left | Direction::Right => {
            let next = if direction == Direction::Left {
                lane.checked_sub(1)?
            } else {
                lane + 1
            };
            let sheets = &canvas.lanes.get(next)?.1;
            Some(sheets[row.min(sheets.len() - 1)].id.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{captured_origin, ui::DeliveryStatus};

    fn message(id: &str, from_user: bool, text: &str, created: u64) -> Message {
        Message {
            id: id.into(),
            created,
            streaming: false,
            author: if from_user { "You" } else { "Agent" }.into(),
            text: text.into(),
            from_user,
            delivery: DeliveryStatus::Sent,
            parts: Vec::new(),
            rating: None,
        }
    }

    fn tool(name: &str, status: &str, input: &str, structured: Option<&str>) -> MessagePart {
        MessagePart::Tool {
            id: "call".into(),
            name: name.into(),
            status: status.into(),
            input: input.into(),
            content: Vec::new(),
            executed: Some(true),
            time: Default::default(),
            structured: structured.map(str::to_owned),
            result: None,
            error: None,
        }
    }

    fn child(id: &str, created: Option<u64>, status: &str) -> TeamChild {
        TeamChild {
            session_id: id.into(),
            title: format!("Child {id}"),
            status: status.into(),
            created,
            ..Default::default()
        }
    }

    fn input<'a>(units: &'a [Unit], children: &'a [TeamChild]) -> Input<'a> {
        Input {
            session: Some("ses_x"),
            units,
            children,
            origins: None,
            gates: Vec::new(),
            older_history: false,
            picked: None,
            live: None,
        }
    }

    fn session() -> Vec<Message> {
        let mut reply = message("a1", false, "Fixed the parser", 11);
        reply.parts = vec![
            tool(
                "subagent",
                "completed",
                "{}",
                Some(r#"{"sessionID":"ses_child"}"#),
            ),
            tool("shell", "completed", r#"{"description":"Run tests"}"#, None),
        ];
        vec![
            message("u1", true, "Fix the parser", 10),
            reply,
            message("u2", true, "Now run the suite", 20),
            message("a2", false, "Suite is green", 21),
        ]
    }

    #[test]
    fn the_live_task_sits_once_on_its_own_prompt_and_otherwise_on_the_latest() {
        let units = units(&session(), false);
        let live = |anchor: Option<&str>| LiveSheet {
            anchor: anchor.map(str::to_owned),
            title: "Mac window · Work with me".into(),
            state: "Active".into(),
            step: Some("highlight".into()),
            outcome: None,
            decisions: 1,
        };
        let placed = |anchor| {
            let board = board(&Input {
                live: Some(live(anchor)),
                ..input(&units, &[])
            });
            board
                .groups
                .iter()
                .map(|group| {
                    group
                        .lanes
                        .iter()
                        .flat_map(|(_, sheets)| sheets)
                        .filter(|placed| matches!(placed.sheet, Sheet::Live(_)))
                        .map(|placed| {
                            assert!(group.links.iter().any(|link| link.to == placed.id));
                            placed.id.clone()
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(placed(Some("u1")), [vec!["live:u1".to_owned()], vec![]]);
        assert_eq!(
            placed(Some("msg_gone")),
            [vec![], vec!["live:u2".to_owned()]]
        );
        assert_eq!(placed(None), [vec![], vec!["live:u2".to_owned()]]);
        assert!(
            board(&input(&units, &[]))
                .groups
                .iter()
                .all(|group| group.lanes.iter().all(|(_, sheets)| sheets
                    .iter()
                    .all(|placed| !matches!(placed.sheet, Sheet::Live(_)))))
        );
    }

    #[test]
    fn units_open_at_each_prompt_and_read_reported_children_and_shells() {
        let units = units(&session(), false);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].prompt.as_deref(), Some("Fix the parser"));
        assert_eq!(units[0].tool_children, ["ses_child"]);
        assert_eq!(
            units[0].shells,
            [Shell {
                message: "a1".into(),
                part: "call".into(),
                title: "Run tests".into(),
                command_preview: None,
                summary: None,
                status: "completed".into(),
                started: None
            }]
        );
        assert_eq!(units[0].message_ids, ["u1", "a1"]);
        assert_eq!(units[1].answer.as_deref(), Some("Suite is green"));
        assert!(units.iter().all(|unit| unit.status == Status::Done));
    }

    #[test]
    fn the_newest_unit_of_a_running_session_runs_and_an_unanswered_prompt_is_interrupted() {
        let mut messages = session();
        messages.push(message("u3", true, "And the docs", 30));
        let units = units(&messages, true);
        assert_eq!(units[2].status, Status::Running);
        assert_eq!(units[1].status, Status::Done);
        let idle = super::units(&messages, false);
        assert_eq!(idle[2].status, Status::Interrupted);
    }

    #[test]
    fn interactive_answers_read_as_prose_with_addressable_blocks() {
        let answer = format!(
            "Heat moves up.\n{}",
            include_str!("../../schema/tests/fixtures/ui-v2/cooler.md")
        );
        let units = units(
            &[
                message("u1", true, "Explain", 10),
                message("a1", false, &answer, 11),
            ],
            false,
        );
        let shown = units[0].answer.as_deref().unwrap();
        assert!(
            !shown.contains("ycoding-ui") && !shown.contains("\"op\""),
            "{shown}"
        );
        assert!(shown.starts_with("Heat moves up."));
        assert!(shown.contains("▸ Tower cooler under load"));
        assert_eq!(
            units[0].blocks,
            [AnswerBlock {
                message: "a1".into(),
                part: 0,
                block: "cooler".into(),
                title: "Tower cooler under load".into(),
                scenario: "60.5 °C · 60 W · 60 % · 60 s · Build preset".into(),
            }]
        );
        let titles: Vec<_> = units[0]
            .recorded
            .iter()
            .flat_map(|step| &step.parts)
            .filter_map(|part| match part {
                Recorded::Reply { title, .. } => Some(title.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(titles, ["Heat moves up."]);
    }

    #[test]
    fn replies_with_no_resident_prompt_open_a_unit_without_inventing_prompt_text() {
        let units = units(&[message("a0", false, "Earlier answer", 5)], false);
        assert_eq!(units[0].prompt, None);
        assert_eq!(units[0].answer.as_deref(), Some("Earlier answer"));
    }

    #[test]
    fn a_failed_tool_marks_the_unit_failed() {
        let mut reply = message("a1", false, "", 11);
        reply.parts = vec![tool("edit", "failed", "{}", None)];
        let units = units(&[message("u1", true, "Edit", 10), reply], false);
        assert_eq!(units[0].status, Status::Failed);
    }

    #[test]
    fn prompt_attachments_are_kept_and_images_are_recognized() {
        let mut prompt = message("u1", true, "Look", 1);
        prompt.parts = vec![
            MessagePart::Attachment {
                name: "shot.png".into(),
                mime: "image/png".into(),
                digest: "sha256:a".into(),
                bytes: 4,
            },
            MessagePart::Attachment {
                name: "notes.pdf".into(),
                mime: "application/pdf".into(),
                digest: "sha256:b".into(),
                bytes: 4,
            },
        ];
        let units = units(&[prompt], false);
        assert_eq!(
            units[0]
                .attachments
                .iter()
                .map(Attachment::is_image)
                .collect::<Vec<_>>(),
            [true, false]
        );
    }

    #[test]
    fn the_canvas_composes_role_lanes_in_order_with_real_links() {
        let units = units(&session(), false);
        let children = [child("ses_child", None, "completed")];
        let origins = CapturedOrigins {
            owner: crate::companion::Owner {
                revision: 1,
                generation: 1,
                session: "ses_x".into(),
            },
            groups: vec![captured_origin::Group {
                message: "a1".into(),
                path: "src/a.rs".into(),
                status: "modified".into(),
                additions: 1,
                deletions: 1,
                files: vec![captured_origin::File {
                    path: "src/a.rs".into(),
                    patch: Some("diff --git a b\n--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new".into()),
                }],
            }],
            partial: false,
        };
        let gate = Gate {
            key: "req".into(),
            kind: "Permission",
            title: "Permission".into(),
            owner: "ses_child".into(),
        };
        let canvas = canvas(&Input {
            origins: Some(&origins),
            gates: vec![gate],
            picked: Some(0),
            ..input(&units, &children)
        });
        // The gate belongs to the newest unit only.
        assert_eq!(
            canvas
                .lanes
                .iter()
                .map(|(lane, _)| *lane)
                .collect::<Vec<_>>(),
            [Lane::Prompt, Lane::Agents, Lane::Artifacts]
        );
        let latest = super::canvas(&Input {
            gates: vec![Gate {
                key: "req".into(),
                kind: "Permission",
                title: "Permission".into(),
                owner: "ses_child".into(),
            }],
            ..input(&units, &children)
        });
        assert_eq!(latest.lanes.last().map(|(lane, _)| *lane), Some(Lane::Gate));
        let Some((_, artifacts)) = canvas.lanes.get(2) else {
            panic!("artifacts lane")
        };
        let Sheet::Diff {
            files,
            additions,
            deletions,
            excerpt,
            ..
        } = &artifacts[0].sheet
        else {
            panic!("diff sheet first")
        };
        assert_eq!((files.len(), *additions, *deletions), (1, 1, 1));
        assert_eq!(excerpt[0].kind, DiffKind::Hunk);
        assert!(matches!(artifacts[1].sheet, Sheet::Shells { .. }));
        assert_eq!(
            canvas
                .links
                .iter()
                .map(|link| (link.from.as_str(), link.to.as_str(), link.tone))
                .collect::<Vec<_>>(),
            [
                ("prompt:u1", "agent:u1", Tone::Settled),
                ("agent:u1", "subagent:ses_child", Tone::Settled),
                ("agent:u1", "diff:u1", Tone::Settled),
                ("agent:u1", "shell:u1", Tone::Settled),
            ]
        );
        let unattached = latest.links.last().unwrap();
        assert_eq!(
            (unattached.from.as_str(), unattached.to.as_str()),
            ("gate:req", "agent:u2")
        );
        let from_root = super::canvas(&Input {
            gates: vec![Gate {
                key: "req".into(),
                kind: "Permission",
                title: "Permission".into(),
                owner: "ses_x".into(),
            }],
            ..input(&units, &children)
        });
        let raised = from_root.links.last().unwrap();
        assert_eq!(
            (raised.from.as_str(), raised.to.as_str(), raised.tone),
            ("gate:req", "agent:u2", Tone::Pending)
        );
        let from_child = super::canvas(&Input {
            gates: vec![Gate {
                key: "req".into(),
                kind: "Permission",
                title: "Permission".into(),
                owner: "ses_child".into(),
            }],
            units: &units[..1],
            ..input(&units, &children)
        });
        let link = from_child.links.last().unwrap();
        assert_eq!(
            (link.from.as_str(), link.to.as_str()),
            ("gate:req", "subagent:ses_child")
        );
    }

    #[test]
    fn every_pending_decision_of_the_turn_gets_a_gate_wired_to_its_raiser() {
        let units = units(&session(), false);
        let children = [child("ses_child", Some(15), "running")];
        let gate = |key: &str, kind, owner: &str| Gate {
            key: key.into(),
            kind,
            title: format!("{kind} {key}"),
            owner: owner.into(),
        };
        let mut gates = vec![
            gate("perm", "Permission", "ses_x"),
            gate("guard", "Guardrail", "ses_x"),
            gate("ask", "Subagent question", "ses_child"),
        ];
        let pending = |gates: Vec<Gate>| {
            let canvas = canvas(&Input {
                gates,
                units: &units[..1],
                ..input(&units, &children)
            });
            let lane = canvas
                .lanes
                .iter()
                .find(|(lane, _)| *lane == Lane::Gate)
                .map(|(_, sheets)| {
                    sheets
                        .iter()
                        .map(|sheet| sheet.id.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let wires = canvas
                .links
                .iter()
                .filter(|link| link.tone == Tone::Pending)
                .map(|link| (link.from.clone(), link.to.clone()))
                .collect::<Vec<_>>();
            (lane, wires)
        };
        let (lane, wires) = pending(gates.clone());
        assert_eq!(lane, ["gate:perm", "gate:guard", "gate:ask"]);
        assert_eq!(
            wires,
            [
                ("gate:perm".to_owned(), "agent:u1".to_owned()),
                ("gate:guard".to_owned(), "agent:u1".to_owned()),
                ("gate:ask".to_owned(), "subagent:ses_child".to_owned()),
            ]
        );
        gates.remove(1);
        let (lane, wires) = pending(gates);
        assert_eq!(lane, ["gate:perm", "gate:ask"]);
        assert_eq!(wires.len(), 2);
        assert!(!wires.iter().any(|(from, _)| from == "gate:guard"));
        assert!(pending(Vec::new()).1.is_empty());
    }

    #[test]
    fn children_without_a_tool_call_attach_by_their_reported_creation_time_only() {
        let units = units(&session(), false);
        let children = [
            child("inside", Some(15), "running"),
            child("later", Some(25), "running"),
            child("unreported", None, "running"),
        ];
        let first = canvas(&Input {
            picked: Some(0),
            ..input(&units, &children)
        });
        let ids = |canvas: &Canvas| {
            canvas
                .lanes
                .iter()
                .flat_map(|(_, sheets)| sheets.iter())
                .filter_map(|sheet| match &sheet.sheet {
                    Sheet::Subagent(child) => Some(child.session_id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&first), ["inside"]);
        assert_eq!(ids(&canvas(&input(&units, &children))), ["later"]);
    }

    #[test]
    fn subagents_are_capped_and_counted() {
        let units = units(
            &[message("u1", true, "Go", 1), message("a1", false, "Ok", 2)],
            false,
        );
        let children = (0..SUBAGENTS + 2)
            .map(|index| child(&format!("c{index}"), Some(3), "running"))
            .collect::<Vec<_>>();
        let canvas = canvas(&input(&units, &children));
        let agents = &canvas.lanes[1].1;
        assert_eq!(
            agents
                .iter()
                .filter(|sheet| matches!(sheet.sheet, Sheet::Subagent(_)))
                .count(),
            SUBAGENTS
        );
        assert!(matches!(agents.last().unwrap().sheet, Sheet::More(2)));
    }

    #[test]
    fn the_focus_unit_follows_the_newest_and_clamps_a_stale_pick() {
        let units = units(&session(), false);
        let at = |picked| {
            canvas(&Input {
                picked,
                ..input(&units, &[])
            })
        };
        assert_eq!(at(None).index, Some(1));
        assert_eq!(at(Some(9)).index, Some(1));
        assert_eq!(at(Some(0)).index, Some(0));
        assert_eq!(clamp_unit(0, Some(2)), None);
        let paged = canvas(&Input {
            older_history: true,
            ..input(&units, &[])
        });
        assert!(paged.older_history);
    }

    #[test]
    fn the_board_lays_every_resident_prompt_in_order_with_chronology_and_one_gate_set() {
        let mut messages = session();
        messages.extend([
            message("u3", true, "Ship it", 30),
            message("a3", false, "Waiting on approval", 31),
        ]);
        let units = units(&messages, true);
        let gates = vec![Gate {
            key: "perm".into(),
            kind: "Permission",
            title: "Run the bundle".into(),
            owner: "ses_x".into(),
        }];
        let laid = board(&Input {
            gates,
            picked: Some(0),
            ..input(&units, &[child("ses_child", Some(12), "completed")])
        });
        assert_eq!(
            laid.groups
                .iter()
                .map(|group| group.unit.as_ref().map(|unit| unit.id.clone()))
                .collect::<Vec<_>>(),
            units
                .iter()
                .map(|unit| Some(unit.id.clone()))
                .collect::<Vec<_>>(),
            "every resident unit, oldest first, whatever unit Focus picked"
        );
        let prompt = |index: usize| format!("prompt:{}", units[index].id);
        assert_eq!(
            laid.sequence,
            [(prompt(0), prompt(1)), (prompt(1), prompt(2))]
        );
        assert!(
            laid.groups
                .iter()
                .flat_map(|group| &group.links)
                .all(|link| !(link.from.starts_with("prompt:") && link.to.starts_with("prompt:"))),
            "chronology is not mixed into dependency wires"
        );
        let gate_groups = laid
            .groups
            .iter()
            .map(|group| {
                group
                    .lanes
                    .iter()
                    .filter(|(lane, _)| *lane == Lane::Gate)
                    .map(|(_, sheets)| sheets.len())
                    .sum::<usize>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            gate_groups,
            [0, 0, 1],
            "a gate appears once, on the newest prompt"
        );
        let mut ids = laid
            .groups
            .iter()
            .flat_map(|group| group.lanes.iter().flat_map(|(_, sheets)| sheets))
            .map(|sheet| sheet.id.clone())
            .collect::<Vec<_>>();
        let count = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count, "sheet ids are unique across the board");
        let older = board(&Input {
            older_history: true,
            ..input(&units, &[])
        });
        assert!(older.older_history);
        assert_eq!(older.groups.len(), units.len());
        assert!(board(&input(&[], &[])).groups.is_empty());
    }

    #[test]
    fn columns_reflow_by_width_and_only_the_wide_layout_draws_wires() {
        let units = units(&session(), false);
        let canvas = canvas(&Input {
            gates: vec![Gate {
                key: "k".into(),
                kind: "Permission",
                title: "Permission".into(),
                owner: String::new(),
            }],
            ..input(&units, &[child("ses_child", None, "running")])
        });
        assert_eq!(columns(1440.), Columns::Four);
        assert_eq!(columns(1024.), Columns::Two);
        assert_eq!(columns(700.), Columns::One);
        assert!(Columns::Four.wired() && !Columns::Two.wired() && !Columns::One.wired());
        assert_eq!(Columns::Four.rows(&canvas).len(), 1);
        assert_eq!(
            Columns::Two.rows(&canvas),
            [vec![Lane::Prompt, Lane::Agents], vec![Lane::Gate]]
        );
        assert_eq!(Columns::One.rows(&canvas).len(), canvas.lanes.len());
    }

    #[test]
    fn arrow_travel_changes_lane_keeping_the_row_and_moves_inside_a_lane() {
        let units = units(&session(), false);
        let children = [
            child("a", Some(30), "running"),
            child("b", Some(31), "running"),
        ];
        let canvas = canvas(&input(&units, &children));
        assert_eq!(
            neighbor(&canvas, "prompt:u2", Direction::Right).as_deref(),
            Some("agent:u2")
        );
        assert_eq!(
            neighbor(&canvas, "agent:u2", Direction::Down).as_deref(),
            Some("subagent:a")
        );
        assert_eq!(
            neighbor(&canvas, "subagent:b", Direction::Left).as_deref(),
            Some("prompt:u2")
        );
        assert_eq!(neighbor(&canvas, "prompt:u2", Direction::Left), None);
        assert_eq!(neighbor(&canvas, "prompt:u2", Direction::Up), None);
    }

    #[test]
    fn pre_compaction_active_and_settled_subagents_remain_in_agents_lane() {
        let units = units(&[message("a_post", false, "Continuing", 2_000)], true);
        let mut done_after = child("done_after", Some(500), "completed");
        done_after.updated = Some(2_200);
        let mut old_done = child("old_done", Some(100), "completed");
        old_done.updated = Some(200);
        let children = [
            child("r1", Some(400), "running"),
            child("r2", Some(410), "waiting"),
            done_after,
            old_done,
        ];
        let canvas = canvas(&input(&units, &children));
        let ids = canvas
            .lanes
            .iter()
            .flat_map(|(_, sheets)| sheets.iter())
            .filter_map(|sheet| match &sheet.sheet {
                Sheet::Subagent(child) => Some(child.session_id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, ["r1", "r2", "done_after"]);
    }

    #[test]
    fn view_switch_cycles_through_the_three_views() {
        assert_eq!(View::Canvas.next(1), View::Focus);
        assert_eq!(View::Canvas.next(-1), View::Timeline);
        assert_eq!(View::Timeline.next(1), View::Canvas);
        assert_eq!(View::ALL.map(View::label), ["Board", "Focus", "Timeline"]);
    }

    #[test]
    fn a_block_part_index_matches_the_focus_text_run_it_renders_in() {
        use crate::ui::{MessagePart, ReasoningPart};
        let cooler = include_str!("../../schema/tests/fixtures/ui-v2/cooler.md");
        let mut reply = message("a1", false, "", 11);
        reply.parts = vec![
            MessagePart::Reasoning(ReasoningPart::from("thinking")),
            MessagePart::Text("First.".into()),
            MessagePart::Text(cooler.into()),
        ];
        let units = units(&[message("u1", true, "Explain", 10), reply.clone()], false);
        let part = units[0].blocks[0].part;
        let focus = crate::view::transcript_blocks(&reply, Default::default());
        let index = focus
            .iter()
            .find_map(|block| match block {
                crate::view::TranscriptBlock::Text { index, .. } => Some(*index),
                _ => None,
            })
            .unwrap();
        assert_eq!(part as usize, index);
        assert_eq!(
            index, 1,
            "zero-based index of the first part in the text run"
        );
    }
}
