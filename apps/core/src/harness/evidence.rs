use super::{Outcome, Signal};
use crate::resources::memory::format::sha256;
use ycoding_schema::{
    JsonValue, session,
    session_message::{AssistantContent, Info, ToolState},
    stringify_json,
};

const SUMMARY_CHARS: usize = 2_000;
const INPUT_CHARS: usize = 120;
const ERROR_CHARS: usize = 160;
const LOOP_REPEATS: u32 = 3;
const IDENTITY_HEX: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Succeeded,
    Failed,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub tool: String,
    pub call: String,
    pub input: String,
    pub status: Status,
}

impl Call {
    fn reference(&self) -> String {
        format!("tool:{}:{}:{}", self.tool, self.call, self.status.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub calls: Vec<Call>,
    pub goal: Option<String>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub id: String,
    pub session: session::Id,
    pub step: u32,
    pub evidence: Vec<String>,
}

impl Observation {
    pub fn has_evidence(&self) -> bool {
        !self.evidence.is_empty()
    }

    pub fn references(&self) -> Vec<String> {
        [
            format!("observation:{}", self.id),
            format!(
                "session:{}",
                self.session.as_lossless().as_str().unwrap_or_default()
            ),
            format!("step:{}", self.step),
        ]
        .into_iter()
        .chain(self.evidence.iter().cloned())
        .collect()
    }
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn error_reference(message: &str) -> String {
    format!(
        "error:{}",
        normalized(message)
            .chars()
            .take(ERROR_CHARS)
            .collect::<String>()
    )
}

impl Evidence {
    pub fn from_messages<'a>(messages: impl IntoIterator<Item = &'a Info>) -> Self {
        let calls = messages
            .into_iter()
            .filter_map(|message| match message {
                Info::Assistant(assistant) => Some(assistant),
                _ => None,
            })
            .flat_map(|assistant| assistant.content.iter())
            .filter_map(|content| match content {
                AssistantContent::Tool(tool) => {
                    let (input, status) = match &tool.state {
                        ToolState::Completed(state) => (&state.input, Status::Succeeded),
                        ToolState::Error(state) => (&state.input, Status::Failed),
                        ToolState::Streaming(_) | ToolState::Running(_) => return None,
                    };
                    Some(Call {
                        tool: tool.name.as_str().unwrap_or_default().to_owned(),
                        call: tool.id.as_str().unwrap_or_default().to_owned(),
                        input: stringify_json(&JsonValue::Object(input.clone())),
                        status,
                    })
                }
                _ => None,
            })
            .collect();
        Self {
            calls,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty() && self.goal.is_none() && self.errors.is_empty()
    }

    pub fn references(&self) -> Vec<String> {
        self.calls
            .iter()
            .map(Call::reference)
            .chain(self.goal.iter().map(|goal| format!("goal:{goal}")))
            .chain(self.errors.iter().map(|error| error_reference(error)))
            .collect()
    }

    pub fn observation(&self, session: &session::Id, step: u32) -> Observation {
        let evidence = self.references();
        let digest = sha256(format!(
            "{}\n{step}\n{}",
            session.as_lossless().as_str().unwrap_or_default(),
            evidence.join("\n")
        ));
        Observation {
            id: format!("obs-{}", &digest[..IDENTITY_HEX]),
            session: session.clone(),
            step,
            evidence,
        }
    }

    pub fn signals(&self) -> Vec<(Signal, u32)> {
        let failed = self
            .calls
            .iter()
            .filter(|call| call.status == Status::Failed)
            .count() as u32;
        let mut repeats = 0;
        let mut loops = 0;
        let mut seen: Vec<(&str, String, u32)> = Vec::new();
        for call in &self.calls {
            let input = normalized(&call.input);
            match seen
                .iter_mut()
                .find(|(tool, text, _)| *tool == call.tool && *text == input)
            {
                Some((_, _, count)) => {
                    *count += 1;
                    repeats += 1;
                    if *count == LOOP_REPEATS {
                        loops += 1;
                    }
                }
                None => seen.push((call.tool.as_str(), input, 1)),
            }
        }
        [
            (Signal::ToolError, failed),
            (Signal::Retry, repeats),
            (Signal::Loop, loops),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect()
    }

    pub fn outcome(&self, ran: Result<(), String>) -> Outcome {
        if let Err(reason) = ran {
            return Outcome::Failed(reason);
        }
        if let Some(error) = self.errors.first() {
            return Outcome::Failed(error.clone());
        }
        match (self.goal.as_deref(), self.calls.last()) {
            (Some("exhausted"), _) => Outcome::Exhausted,
            (Some("completed"), _) => Outcome::Completed,
            (_, Some(call)) if call.status == Status::Failed => {
                Outcome::Failed(format!("{} failed", call.tool))
            }
            _ => Outcome::Completed,
        }
    }

    pub fn summary(&self) -> String {
        let calls = self.calls.iter().map(|call| {
            format!(
                "{} {}: {}",
                call.tool,
                call.status.as_str(),
                normalized(&call.input)
                    .chars()
                    .take(INPUT_CHARS)
                    .collect::<String>()
            )
        });
        let goal = self.goal.iter().map(|goal| format!("goal {goal}"));
        let errors = self.errors.iter().map(|error| format!("error: {error}"));
        calls
            .chain(goal)
            .chain(errors)
            .collect::<Vec<_>>()
            .join("\n")
            .chars()
            .take(SUMMARY_CHARS)
            .collect()
    }
}
