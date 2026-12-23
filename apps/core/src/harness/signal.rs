use crate::{
    process::guardrails::redact_value,
    resources::recall::event::{Event, NormalizedError},
};
use ycoding_schema::{
    JsonObject, JsonValue, session,
    session_message::{AssistantContent, Info, ToolState},
    stringify_json,
};

pub const EXCERPT_CHARS: usize = 500;
const INTERRUPTED: &str = "interrupted";
const DENIALS: [&str; 4] = [
    "permission rejected",
    "permission denied:",
    "guardrail rejected",
    "rejected permission",
];
const UNSTARTED: &str = "was not started again";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    FixedFailure,
    Denial,
    Correction,
    Rework,
    FixedStep,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FixedFailure => "tool-failure-later-fixed",
            Self::Denial => "denial",
            Self::Correction => "user-correction",
            Self::Rework => "reopened-rework",
            Self::FixedStep => "failed-step-later-fixed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: Kind,
    pub tool: Option<String>,
    pub error: Option<NormalizedError>,
    pub path: Option<String>,
    pub error_text: String,
    pub failed_input: String,
    pub later_input: String,
    pub note: String,
}

impl Trigger {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            tool: None,
            error: None,
            path: None,
            error_text: String::new(),
            failed_input: String::new(),
            later_input: String::new(),
            note: String::new(),
        }
    }
}

struct Call {
    tool: String,
    input: JsonObject,
    failure: Option<(String, NormalizedError)>,
    path: Option<String>,
    settled: bool,
}

enum Item {
    User(String),
    Call(Box<Call>),
    Step(Option<String>),
}

fn excerpt(text: &str) -> String {
    let JsonValue::String(redacted) = redact_value(&JsonValue::String(text.into())) else {
        return String::new();
    };
    String::from_utf16_lossy(&redacted.code_units().collect::<Vec<_>>())
        .chars()
        .take(EXCERPT_CHARS)
        .collect()
}

pub(super) fn secretless(text: &str) -> bool {
    excerpt(text) == text
}

fn input_text(input: &JsonObject) -> String {
    excerpt(&stringify_json(&redact_value(&JsonValue::Object(
        input.clone(),
    ))))
}

fn field(input: &JsonObject, key: &str) -> Option<String> {
    match input.get(&key.into()) {
        Some(JsonValue::String(value)) => value.to_utf8().ok(),
        _ => None,
    }
}

fn items(session: &session::Id, messages: &[Info]) -> Vec<Item> {
    let mut items = Vec::new();
    for message in messages {
        match message {
            Info::User(user) => items.push(Item::User(user.text.to_utf8().unwrap_or_default())),
            Info::Assistant(assistant) => {
                let agent = assistant.agent.as_str().unwrap_or_default();
                for content in &assistant.content {
                    let AssistantContent::Tool(tool) = content else {
                        continue;
                    };
                    let (input, interrupted) = match &tool.state {
                        ToolState::Completed(state) => (&state.input, false),
                        ToolState::Error(state) => (
                            &state.input,
                            state.error.r#type.as_str() == Some(INTERRUPTED),
                        ),
                        ToolState::Streaming(_) | ToolState::Running(_) => continue,
                    };
                    let event = Event::from_tool(session, agent, tool);
                    let failure = event
                        .as_ref()
                        .and_then(|event| event.failure.as_ref())
                        .filter(|failure| !interrupted && !failure.text.contains(UNSTARTED))
                        .map(|failure| (failure.text.clone(), failure.error.clone()));
                    items.push(Item::Call(Box::new(Call {
                        tool: tool.name.to_utf8().unwrap_or_default(),
                        input: input.clone(),
                        path: event
                            .and_then(|event| event.paths.into_iter().next())
                            .or_else(|| field(input, "path")),
                        settled: !interrupted,
                        failure,
                    })));
                }
                let error = assistant
                    .error
                    .as_ref()
                    .filter(|error| error.r#type.as_str() != Some(INTERRUPTED))
                    .map(|error| error.message.to_utf8().unwrap_or_default());
                items.push(Item::Step(error));
            }
            _ => {}
        }
    }
    items
}

fn denied(text: &str) -> bool {
    let text = text.to_lowercase();
    DENIALS.iter().any(|denial| text.contains(denial))
}

fn program(command: &str) -> &str {
    let command = command
        .trim_start()
        .strip_prefix("cd ")
        .and_then(|rest| rest.split_once("&&"))
        .map_or(command, |(_, rest)| rest);
    command.split_whitespace().next().unwrap_or_default()
}

fn related(failed: &Call, later: &Call) -> bool {
    if failed.tool != later.tool || failed.input == later.input {
        return false;
    }
    if let (Some(failed), Some(later)) = (&failed.path, &later.path) {
        return std::path::Path::new(failed).file_name() == std::path::Path::new(later).file_name();
    }
    match (
        field(&failed.input, "command"),
        field(&later.input, "command"),
    ) {
        (Some(failed), Some(later)) => program(&failed) == program(&later),
        _ => true,
    }
}

fn failed_call(kind: Kind, call: &Call) -> Trigger {
    let (text, error) = call
        .failure
        .as_ref()
        .map(|(text, error)| (excerpt(text), Some(error.clone())))
        .unwrap_or_default();
    Trigger {
        tool: Some(call.tool.clone()),
        error,
        path: call.path.clone(),
        error_text: text,
        failed_input: input_text(&call.input),
        ..Trigger::new(kind)
    }
}

fn fixed_failure(items: &[Item]) -> Option<Trigger> {
    items.iter().enumerate().find_map(|(index, item)| {
        let Item::Call(failed) = item else {
            return None;
        };
        let (text, _) = failed.failure.as_ref()?;
        if denied(text) {
            return None;
        }
        let later = items[index + 1..].iter().find_map(|item| match item {
            Item::Call(later)
                if later.settled && later.failure.is_none() && related(failed, later) =>
            {
                Some(later)
            }
            _ => None,
        })?;
        Some(Trigger {
            later_input: input_text(&later.input),
            ..failed_call(Kind::FixedFailure, failed)
        })
    })
}

fn denial(items: &[Item]) -> Option<Trigger> {
    items.iter().find_map(|item| match item {
        Item::Call(call) if call.failure.as_ref().is_some_and(|(text, _)| denied(text)) => {
            Some(failed_call(Kind::Denial, call))
        }
        _ => None,
    })
}

fn correction(items: &[Item]) -> Option<Trigger> {
    let mut answered = false;
    let mut last: Option<&Call> = None;
    for item in items {
        match item {
            Item::Call(call) => {
                answered = true;
                last = Some(call);
            }
            Item::Step(_) => answered = true,
            Item::User(text) if answered => {
                return Some(Trigger {
                    path: last.and_then(|call| call.path.clone()),
                    failed_input: last.map_or_else(String::new, |call| input_text(&call.input)),
                    note: excerpt(text),
                    ..Trigger::new(Kind::Correction)
                });
            }
            Item::User(_) => {}
        }
    }
    None
}

fn rework(items: &[Item]) -> Option<Trigger> {
    let mut last_path = None;
    for item in items {
        let Item::Call(call) = item else {
            continue;
        };
        if call.tool == "goal"
            && call.failure.is_none()
            && field(&call.input, "action").as_deref() == Some("rework")
            && field(&call.input, "state").as_deref() == Some("opened")
        {
            return Some(Trigger {
                path: last_path,
                note: excerpt(&field(&call.input, "reason").unwrap_or_default()),
                ..Trigger::new(Kind::Rework)
            });
        }
        last_path = call.path.clone().or(last_path);
    }
    None
}

fn fixed_step(items: &[Item]) -> Option<Trigger> {
    let steps: Vec<_> = items
        .iter()
        .filter_map(|item| match item {
            Item::Step(error) => Some(error),
            _ => None,
        })
        .collect();
    let failed = steps.iter().position(|error| error.is_some())?;
    let error = steps[failed].as_ref()?;
    steps[failed + 1..]
        .iter()
        .any(|error| error.is_none())
        .then(|| Trigger {
            error: NormalizedError::of(error),
            error_text: excerpt(error),
            ..Trigger::new(Kind::FixedStep)
        })
}

pub fn detect(session: &session::Id, messages: &[Info]) -> Option<Trigger> {
    let items = items(session, messages);
    fixed_failure(&items)
        .or_else(|| denial(&items))
        .or_else(|| fixed_step(&items))
        .or_else(|| correction(&items))
        .or_else(|| rework(&items))
}
