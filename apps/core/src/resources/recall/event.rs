use std::{future::Future, pin::Pin};
use ycoding_schema::{
    JsonValue,
    llm::ToolContent,
    session,
    session_message::{AssistantTool, ToolState},
};

pub const ERROR_CHARS: usize = 200;
pub const TEXT_CHARS: usize = 4_000;
pub const PER_EVENT: usize = 2;

const EXTENSIONS: [&str; 26] = [
    "c", "cpp", "css", "go", "h", "html", "java", "js", "json", "jsonc", "jsx", "kt", "lock", "md",
    "py", "rb", "rs", "sh", "sql", "swift", "toml", "ts", "tsx", "txt", "yaml", "yml",
];
const MARKERS: [&str; 12] = [
    "error",
    "fail",
    "panicked",
    "not found",
    "no such",
    "denied",
    "exception",
    "cannot",
    "unable",
    "timed out",
    "fatal",
    "refused",
];
const STATUS_PREFIXES: [&str; 6] = [
    "Command exited with code",
    "Command timed out before",
    "Command exceeded its memory",
    "Command was terminated",
    "Warnings:",
    "- Command argument references",
];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NormalizedError(String);

impl NormalizedError {
    pub fn of(text: &str) -> Option<Self> {
        let lines = || text.lines().map(str::trim).filter(|line| !line.is_empty());
        let own = |line: &&str| {
            !STATUS_PREFIXES
                .iter()
                .any(|prefix| line.starts_with(prefix))
        };
        let marked = |line: &&str| {
            let lower = line.to_lowercase();
            MARKERS.iter().any(|marker| lower.contains(marker))
        };
        let line = lines()
            .filter(own)
            .find(marked)
            .or_else(|| lines().rfind(own))
            .or_else(|| lines().next())?;
        Some(Self(normalize(line)))
    }

    pub fn from_stored(value: &str) -> Self {
        Self(value.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn word(character: char) -> bool {
    character.is_alphanumeric() || "_./\\:-+~@".contains(character)
}

fn normalize(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        let inside = word(first);
        let end = rest
            .find(|character| word(character) != inside)
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        if inside {
            let core = run.trim_end_matches(['.', ':', '-']);
            out.push_str(&classify(core));
            out.push_str(&run[core.len()..]);
        } else {
            out.push_str(run);
        }
        rest = tail;
    }
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(ERROR_CHARS)
        .collect()
}

fn classify(token: &str) -> String {
    if token.contains(['/', '\\']) {
        return "<path>".into();
    }
    let name = token
        .split(':')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(stem, extension)| !stem.is_empty() && EXTENSIONS.contains(&extension));
    if name {
        return "<path>".into();
    }
    token.split(':').map(segment).collect::<Vec<_>>().join(":")
}

fn segment(token: &str) -> String {
    if token
        .trim_start_matches(['-', '+', '~', '@', '.'])
        .starts_with(|character: char| character.is_ascii_digit())
    {
        return "<n>".into();
    }
    let digits = token.chars().filter(char::is_ascii_digit).count();
    let compact = token.chars().filter(|character| *character != '-');
    let hex = compact.clone().count() >= 8
        && compact
            .clone()
            .all(|character| character.is_ascii_hexdigit());
    let prefixed = token.contains('_') && token.len() >= 16 && digits >= 4;
    if digits > 0 && (hex || prefixed) {
        return "<id>".into();
    }
    token.into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    ToolFailure,
    FileRead,
    FileEdit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub text: String,
    pub error: NormalizedError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub session: session::Id,
    pub agent: String,
    pub call: String,
    pub tool: String,
    pub kind: Kind,
    pub paths: Vec<String>,
    pub failure: Option<Failure>,
}

impl Event {
    pub fn from_tool(session: &session::Id, agent: &str, tool: &AssistantTool) -> Option<Self> {
        let name = tool.name.to_utf8().ok()?;
        let (input, content, failed, message) = match &tool.state {
            ToolState::Completed(state) => (
                &state.input,
                &state.content,
                matches!(state.structured.get(&"exit".into()), Some(JsonValue::Number(exit)) if *exit != 0.0)
                    || matches!(
                        state.structured.get(&"timeout".into()),
                        Some(JsonValue::Bool(true))
                    ),
                None,
            ),
            ToolState::Error(state) => (
                &state.input,
                &state.content,
                true,
                state.error.message.to_utf8().ok(),
            ),
            ToolState::Streaming(_) | ToolState::Running(_) => return None,
        };
        let text = |key: &str| match input.get(&key.into()) {
            Some(JsonValue::String(value)) => value.to_utf8().ok(),
            _ => None,
        };
        let paths = match name.as_str() {
            "patch" => text("patchText")
                .unwrap_or_default()
                .lines()
                .filter_map(|line| {
                    ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
                        .iter()
                        .find_map(|header| line.strip_prefix(header))
                })
                .map(|path| path.trim().to_owned())
                .collect::<Vec<_>>(),
            _ => text("path").into_iter().collect(),
        };
        let failure = failed
            .then(|| {
                let text = message
                    .into_iter()
                    .chain(content.iter().filter_map(|part| match part {
                        ToolContent::Text(part) => part.text.to_utf8().ok(),
                        ToolContent::File(_) => None,
                    }))
                    .collect::<Vec<_>>()
                    .join("\n");
                let error = NormalizedError::of(&text)?;
                let skip = text.chars().count().saturating_sub(TEXT_CHARS);
                Some(Failure {
                    text: text.chars().skip(skip).collect(),
                    error,
                })
            })
            .flatten();
        let kind = match (&failure, name.as_str()) {
            (Some(_), _) => Kind::ToolFailure,
            (None, "read") if !paths.is_empty() => Kind::FileRead,
            (None, "edit" | "write" | "patch") if !paths.is_empty() => Kind::FileEdit,
            _ => return None,
        };
        Some(Self {
            session: session.clone(),
            agent: agent.to_owned(),
            call: tool.id.to_utf8().ok()?,
            tool: name,
            kind,
            paths,
            failure,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    ToolError,
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lesson {
    pub id: String,
    pub revision: String,
    pub title: String,
    pub text: String,
    pub tool: Option<String>,
    pub error: Option<NormalizedError>,
    pub path: Option<String>,
    pub withheld: bool,
}

impl Lesson {
    pub fn matches(&self, event: &Event) -> Option<Hit> {
        let same_path = self.path.as_deref().is_some_and(|path| event.touches(path));
        let reason = match &self.error {
            Some(error) => {
                let failed = event
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.error == *error);
                let tool = self.tool.as_deref() == Some(event.tool.as_str());
                (failed && tool).then_some(Reason::ToolError)?
            }
            None => same_path.then_some(Reason::Path)?,
        };
        Some(Hit { reason, same_path })
    }
}

impl Event {
    pub fn touches(&self, path: &str) -> bool {
        !path.is_empty()
            && !path.contains(['\\', ':', '\0'])
            && path
                .split('/')
                .all(|piece| !matches!(piece, "" | "." | ".."))
            && self.paths.iter().any(|touched| touched == path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub reason: Reason,
    pub same_path: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub id: String,
    pub revision: String,
    pub reason: Reason,
    pub withheld: bool,
}

#[derive(Clone, Copy)]
pub struct LessonScope<'a> {
    pub repository: &'a str,
    pub family: &'a session::Id,
    pub session: &'a session::Id,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assignment {
    pub id: String,
    pub revision: String,
    pub withheld: bool,
    pub trial: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Aborted,
    Superseded,
    Rejected,
    Dispatched,
    Ambiguous,
    Retried,
    Confirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Exclusion {
    Duplicate,
    OverBudget,
    Limit,
    Stale,
}

pub type LessonFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait Lessons: Send + Sync {
    fn eligible<'a>(&'a self, _: LessonScope<'a>, _: &'a Event) -> LessonFuture<'a, Vec<Lesson>> {
        Box::pin(std::future::ready(Vec::new()))
    }
    fn assign<'a>(
        &'a self,
        _: LessonScope<'a>,
        _: &'a Event,
        _: &'a [Delivery],
    ) -> LessonFuture<'a, Vec<Assignment>> {
        Box::pin(std::future::ready(Vec::new()))
    }
    fn restore<'a>(
        &'a self,
        _: LessonScope<'a>,
        _: &'a str,
        _: &'a str,
    ) -> LessonFuture<'a, Option<(Lesson, Assignment)>> {
        Box::pin(std::future::ready(None))
    }
    fn transition<'a>(
        &'a self,
        _: &'a [Assignment],
        _: &'a str,
        _: Transport,
    ) -> LessonFuture<'a, bool> {
        Box::pin(std::future::ready(false))
    }
    fn exclude<'a>(
        &'a self,
        _: LessonScope<'a>,
        _: &'a Event,
        _: Exclusion,
    ) -> LessonFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }
    fn candidates<'a>(&'a self, _: &'a Event) -> LessonFuture<'a, Vec<Lesson>> {
        Box::pin(std::future::ready(Vec::new()))
    }
    fn delivered<'a>(&'a self, _: &'a Event, _: &'a [Delivery]) -> LessonFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }
}
