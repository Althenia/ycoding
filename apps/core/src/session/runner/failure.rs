use crate::{
    resources::{
        decision::{engine::DecisionEngine, workflows},
        recall::event::{Event, Failure},
    },
    session::autonomy::verification,
};
use ycoding_schema::{
    DomainEncode, JsonValue, session,
    session_message::{self, AssistantContent, AssistantTool, ToolState},
};

const READ_ONLY: &[&str] = &[
    "glob",
    "grep",
    "lsp",
    "read",
    "skill",
    "webfetch",
    "websearch",
];
const UNSETTLED: &[&str] = &["effects are unknown", "effect is unknown", "timed out"];
const ASSERTIONS: &[&str] = &["assertion `", "assertion failed", "assertionerror"];
const FAILED_TESTS: &[&str] = &["test result: failed", "tests failed", "--- fail"];
const PREREQUISITES: &[&str] = &[
    "command not found",
    "no such file or directory",
    "cannot find module",
    "no module named",
    "is not installed",
    "linker `",
];
const INFRASTRUCTURE: &[&str] = &[
    "connection refused",
    "connection reset",
    "could not resolve host",
    "network is unreachable",
    "no space left on device",
    "address already in use",
];
const UNRECOGNIZED_BEFORE_HELP: usize = 3;
const EVIDENCE_CHARS: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    UnknownEffect,
    Repeated,
    Prerequisite,
    Infrastructure,
    Assertion,
    Defect,
}

impl Cause {
    pub fn instruction(self) -> &'static str {
        match self {
            Self::UnknownEffect => {
                "The last tool call ended without a clear result, so it may have taken effect fully, partly or not at all. Read the current state first. Repeat only what is verifiably missing, never the whole call blindly."
            }
            Self::Repeated => {
                "The same call has now failed the same way at least twice with no file change in between. Do not run it again unchanged. Find out why it fails and take a different approach, or say what blocks the work."
            }
            Self::Prerequisite => {
                "The last command failed because something it needs is missing. Check that prerequisite first and restore it from the project's own setup before changing code or running the command again."
            }
            Self::Infrastructure => {
                "The last command failed because of its environment, not because of the code. Check the service, network, port or disk it names before changing code or running it again."
            }
            Self::Assertion => {
                "A test assertion failed. Compare the expected and the actual value and trace the difference to its cause in the code. Do not weaken, skip or delete the test to make it pass."
            }
            Self::Defect => {
                "Several commands in a row failed, most likely because of a defect in the code. Read the first error and the code it points to before running another command."
            }
        }
    }

    fn named(value: &str) -> Option<Self> {
        match value {
            "missing_prerequisite" => Some(Self::Prerequisite),
            "environment" => Some(Self::Infrastructure),
            "test_assertion" => Some(Self::Assertion),
            "code_defect" => Some(Self::Defect),
            _ => None,
        }
    }
}

struct Failed<'a> {
    tool: &'a AssistantTool,
    failure: Failure,
}

pub enum Finding {
    Settled(Cause),
    Open(JsonValue),
}

pub async fn instruction(
    messages: &[session_message::Info],
    session: &session::Id,
    engine: Option<&DecisionEngine>,
) -> Option<&'static str> {
    let cause = match assess(messages, session)? {
        Finding::Settled(cause) => cause,
        Finding::Open(evidence) => {
            Cause::named(&workflows::classify_failure(engine?, session, evidence).await?)?
        }
    };
    Some(cause.instruction())
}

pub fn assess(messages: &[session_message::Info], session: &session::Id) -> Option<Finding> {
    let start = messages
        .iter()
        .rposition(|message| matches!(message, session_message::Info::User(_)))?;
    let steps = messages[start..]
        .iter()
        .filter_map(|message| match message {
            session_message::Info::Assistant(assistant) => Some(
                assistant
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        AssistantContent::Tool(tool) => Some(tool.as_ref()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .collect::<Vec<_>>();
    let failed = |tool: &&'_ AssistantTool| Event::from_tool(session, "", tool)?.failure;
    let current = steps
        .last()?
        .iter()
        .filter_map(|tool| {
            Some(Failed {
                tool,
                failure: failed(tool)?,
            })
        })
        .collect::<Vec<_>>();
    if current.is_empty() {
        return None;
    }
    if current.iter().any(unknown_effect) {
        return Some(Finding::Settled(Cause::UnknownEffect));
    }
    let calls = steps.iter().flatten().copied().collect::<Vec<_>>();
    let unchanged = calls
        .iter()
        .rposition(|tool| {
            let part = AssistantContent::Tool(Box::new((*tool).clone())).encode();
            verification::calls(&part).iter().any(verification::change)
        })
        .map_or(&calls[..], |change| &calls[change + 1..]);
    let repeats = |failed_call: &Failed| {
        unchanged
            .iter()
            .filter(|tool| {
                tool.name == failed_call.tool.name
                    && action(tool) == action(failed_call.tool)
                    && failed(tool).is_some_and(|other| other.error == failed_call.failure.error)
            })
            .count()
    };
    if current.iter().any(|call| repeats(call) > 1) {
        return Some(Finding::Settled(Cause::Repeated));
    }
    let shell = |tool: &AssistantTool| tool.name.as_str() == Some("shell");
    let commands = current
        .iter()
        .filter(|call| shell(call.tool))
        .collect::<Vec<_>>();
    if let Some(cause) = commands
        .iter()
        .find_map(|call| recognized(&call.failure.text))
    {
        return Some(Finding::Settled(cause));
    }
    commands.first()?;
    let streak = calls
        .iter()
        .rev()
        .filter(|tool| shell(tool))
        .map_while(failed)
        .collect::<Vec<_>>();
    (streak.len() >= UNRECOGNIZED_BEFORE_HELP).then(|| {
        Finding::Open(JsonValue::Array(
            streak
                .iter()
                .take(UNRECOGNIZED_BEFORE_HELP)
                .map(|failure| {
                    let text = failure.text.chars().take(EVIDENCE_CHARS);
                    JsonValue::String(text.collect::<String>().as_str().into())
                })
                .collect(),
        ))
    })
}

fn unknown_effect(call: &Failed) -> bool {
    if call
        .tool
        .name
        .as_str()
        .is_some_and(|name| READ_ONLY.contains(&name))
    {
        return false;
    }
    match &call.tool.state {
        ToolState::Completed(state) => {
            state.structured.get(&"timeout".into()) == Some(&JsonValue::Bool(true))
        }
        ToolState::Error(state) => state.error.message.to_utf8().is_ok_and(|message| {
            let message = message.to_lowercase();
            UNSETTLED.iter().any(|phrase| message.contains(phrase))
        }),
        _ => false,
    }
}

fn action(tool: &AssistantTool) -> Option<String> {
    let input = match &tool.state {
        ToolState::Completed(state) => &state.input,
        ToolState::Error(state) => &state.input,
        _ => return None,
    };
    match input.get(&"command".into()) {
        Some(JsonValue::String(command)) => Some(
            command
                .to_utf8()
                .ok()?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => Some(ycoding_schema::stringify_json(&JsonValue::Object(
            input.clone(),
        ))),
    }
}

fn recognized(text: &str) -> Option<Cause> {
    let text = text.to_lowercase();
    [
        (ASSERTIONS, Cause::Assertion),
        (PREREQUISITES, Cause::Prerequisite),
        (INFRASTRUCTURE, Cause::Infrastructure),
        (FAILED_TESTS, Cause::Assertion),
    ]
    .into_iter()
    .find(|(phrases, _)| phrases.iter().any(|phrase| text.contains(phrase)))
    .map(|(_, cause)| cause)
}
