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
const HIDDEN: &str = "<hidden>";
const SCRUBBED_CHARS: usize = 4;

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

const MAX_FAILURES: usize = 8;
const MAX_INPUT_BYTES: usize = 8 * 1024;
const MAX_CALLS: usize = 512;

struct Failure {
    input: String,
    program: Option<String>,
    trigger: Trigger,
}

#[derive(Default)]
pub struct Detector {
    pending: Vec<Failure>,
    fixed: Option<Trigger>,
    rework: Option<Trigger>,
    last_path: Option<String>,
    unanswered: bool,
    calls: usize,
    gap: bool,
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

fn words(command: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    let mut start = None;
    let mut quote = None;
    let mut depth = 0_usize;
    let mut characters = command.char_indices();
    while let Some((at, character)) = characters.next() {
        if character == '\\' && quote != Some('\'') {
            if characters.next().is_some_and(|(_, next)| next != '\n') {
                start.get_or_insert(at);
            }
            continue;
        }
        if quote.is_some() {
            quote = quote.filter(|open| *open != character);
            continue;
        }
        let separates = depth == 0
            && (matches!(character, ';' | '&' | '|' | '\n' | ')')
                || character == '(' && start.is_none());
        if separates || depth == 0 && character.is_whitespace() {
            if let Some(from) = start.take() {
                words.push((from, &command[from..at]));
            }
            if separates {
                words.push((at, &command[at..=at]));
            }
            continue;
        }
        match character {
            '\'' | '"' | '`' => quote = Some(character),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        start.get_or_insert(at);
    }
    words.extend(start.map(|from| (from, &command[from..])));
    words
}

fn separator(word: &str) -> bool {
    matches!(word, ";" | "&" | "|" | "\n" | "(" | ")")
}

fn assignment(word: &str) -> Option<&str> {
    let (name, value) = word.split_once('=')?;
    let name = name.strip_suffix('+').unwrap_or(name);
    (name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name
            .chars()
            .all(|part| part.is_ascii_alphanumeric() || part == '_'))
    .then_some(value)
}

fn takes_argument(option: &str) -> bool {
    matches!(option, "-u" | "-C" | "--unset" | "--chdir")
}

fn environment(command: &str) -> Vec<(usize, &str)> {
    let mut values = Vec::new();
    let mut leading = true;
    let mut skip = false;
    for (at, word) in words(command) {
        if std::mem::take(&mut skip) {
            continue;
        }
        match assignment(word).filter(|_| leading) {
            Some("") => {}
            Some(value) => values.push((at + word.len() - value.len(), value)),
            None => {
                skip = leading && takes_argument(word);
                leading = separator(word)
                    || leading
                        && (word.starts_with('-')
                            || matches!(
                                word,
                                "env"
                                    | "export"
                                    | "sudo"
                                    | "time"
                                    | "then"
                                    | "do"
                                    | "else"
                                    | "{"
                                    | "!"
                            ));
            }
        }
    }
    values
}

fn without_values(command: &str) -> String {
    let mut shown = String::new();
    let mut copied = 0;
    for (at, value) in environment(command) {
        shown.push_str(&command[copied..at]);
        shown.push_str(HIDDEN);
        copied = at + value.len();
    }
    shown.push_str(&command[copied..]);
    shown
}

fn input_text(input: &JsonObject) -> String {
    let mut input = input.clone();
    if let Some(command) = field(&input, "command") {
        input.insert(
            "command".into(),
            JsonValue::String(without_values(&command).into()),
        );
    }
    excerpt(&stringify_json(&redact_value(&JsonValue::Object(input))))
}

fn field(input: &JsonObject, key: &str) -> Option<String> {
    match input.get(&key.into()) {
        Some(JsonValue::String(value)) => value.to_utf8().ok(),
        _ => None,
    }
}

pub(super) fn usable_path(path: &str) -> bool {
    !path.trim().is_empty()
        && path.len() <= EXCERPT_CHARS
        && !path.contains(['\\', ':', '\0', '\n', '\r'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && secretless(path)
}

fn denied(text: &str) -> bool {
    let text = text.to_lowercase();
    DENIALS.iter().any(|denial| text.contains(denial))
}

fn program(command: &str) -> Option<&str> {
    let mut words = words(command).into_iter().map(|(_, word)| word).peekable();
    let mut prefixed = false;
    while let Some(word) = words.next() {
        match word {
            "env" | "export"
                if words
                    .peek()
                    .is_some_and(|next| next.starts_with('-') || assignment(next).is_some()) =>
            {
                prefixed = true;
            }
            "cd" if words.clone().any(|next| next == "&") => {
                words.by_ref().find(|next| *next == "&");
            }
            _ if prefixed && takes_argument(word) => {
                words.next();
            }
            _ if prefixed && word.starts_with('-') => {}
            _ if separator(word) || assignment(word).is_some() => {}
            _ => return Some(word),
        }
    }
    None
}

impl Detector {
    pub fn push(&mut self, session: &session::Id, message: &Info) {
        if let Info::User(_) = message {
            self.pending.clear();
            self.last_path = None;
            return;
        }
        let Info::Assistant(assistant) = message else {
            return;
        };
        self.unanswered = assistant.error.is_some();
        if self.gap || self.fixed.is_some() {
            return;
        }
        let agent = assistant.agent.as_str().unwrap_or_default();
        for content in &assistant.content {
            let AssistantContent::Tool(tool) = content else {
                continue;
            };
            self.calls += 1;
            if self.calls > MAX_CALLS {
                self.gap = true;
                self.pending.clear();
                return;
            }
            let (input, completed) = match &tool.state {
                ToolState::Completed(state) => (
                    &state.input,
                    !matches!(state.structured.get(&"exit".into()), Some(JsonValue::Number(exit)) if *exit != 0.0)
                        && !matches!(
                            state.structured.get(&"timeout".into()),
                            Some(JsonValue::Bool(true))
                        ),
                ),
                ToolState::Error(state) if state.error.r#type.as_str() != Some(INTERRUPTED) => {
                    (&state.input, false)
                }
                _ => continue,
            };
            let Some(name) = tool
                .name
                .as_str()
                .filter(|name| !name.is_empty() && name.len() <= 128)
            else {
                continue;
            };
            if input.heap_bytes() > MAX_INPUT_BYTES {
                continue;
            }
            let path = field(input, "path").filter(|path| usable_path(path));
            if let Some(path) = &path {
                self.last_path = Some(path.clone());
            }
            if completed
                && name == "goal"
                && self.rework.is_none()
                && self.last_path.is_some()
                && field(input, "action").as_deref() == Some("rework")
                && field(input, "state").as_deref() == Some("opened")
                && let Some(reason) = field(input, "reason").filter(|text| !text.trim().is_empty())
            {
                self.rework = Some(Trigger {
                    path: self.last_path.clone(),
                    note: excerpt(&reason),
                    ..Trigger::new(Kind::Rework)
                });
            }
            let command = field(input, "command");
            let executable = command.as_deref().and_then(program);
            if path.is_none() && executable.is_none() {
                continue;
            }
            let key = crate::resources::memory::format::sha256(stringify_json(&JsonValue::Object(
                input.clone(),
            )));
            if completed {
                if let Some(at) = self.pending.iter().position(|prior| {
                    prior.trigger.tool.as_deref() == Some(name)
                        && prior.input != key
                        && prior.trigger.path == path
                        && prior.program.as_deref() == executable
                }) {
                    let prior = self.pending.remove(at);
                    self.fixed = Some(Trigger {
                        later_input: input_text(input),
                        ..prior.trigger
                    });
                    self.pending.clear();
                    return;
                }
                continue;
            }
            let Some(failure) =
                Event::from_tool(session, agent, tool).and_then(|event| event.failure)
            else {
                continue;
            };
            if denied(&failure.text)
                || denied(failure.error.as_str())
                || failure.text.contains(UNSTARTED)
            {
                self.pending.clear();
                self.last_path = None;
                continue;
            }
            let mut text = failure.text;
            let mut normalized = failure.error;
            if let Some(command) = &command {
                for (_, value) in environment(command) {
                    let value = value.trim_matches(['\'', '"']);
                    if !value.is_empty()
                        && (value.chars().count() >= SCRUBBED_CHARS || text.contains(value))
                    {
                        text = text.replace(value, HIDDEN);
                        if normalized.as_str().contains(value) {
                            let Some(error) = NormalizedError::of(&text) else {
                                return;
                            };
                            normalized = error;
                        }
                    }
                }
            }
            if !secretless(normalized.as_str()) {
                continue;
            }
            if self.pending.len() == MAX_FAILURES {
                self.pending.remove(0);
            }
            self.pending.push(Failure {
                input: key,
                program: executable.map(str::to_owned),
                trigger: Trigger {
                    tool: Some(name.to_owned()),
                    error: Some(normalized),
                    path,
                    error_text: excerpt(&text),
                    failed_input: input_text(input),
                    ..Trigger::new(Kind::FixedFailure)
                },
            });
        }
    }

    pub fn unanswered(&self) -> bool {
        self.unanswered
    }

    pub fn finish(self) -> Option<Trigger> {
        if self.gap || self.unanswered {
            return None;
        }
        self.fixed.or(self.rework)
    }
}

pub fn detect(session: &session::Id, messages: &[Info]) -> Option<Trigger> {
    let mut detector = Detector::default();
    for message in messages {
        detector.push(session, message);
    }
    detector.finish()
}
