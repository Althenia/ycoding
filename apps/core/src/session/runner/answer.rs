mod delivery;

use crate::session::{autonomy::verification, shared_context};
use std::{
    borrow::Cow,
    collections::BTreeSet,
    path::{Component, Path},
};
use ycoding_schema::{DomainEncode, JsonValue, parse_json, session_message};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Free,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checks {
    NothingChanged,
    Passed,
    NamedOnly,
    Failed,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnswerPlan {
    pub request: session_message::Id,
    pub format: Format,
    pub checks: Checks,
    pub files: Vec<String>,
    punctuation_requested: bool,
    counts: Option<TestCounts>,
    deliveries: Vec<delivery::Receipt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnswerAssessment {
    Accepted,
    Placeholder,
    InvalidJson,
    MissingFile(String),
    UnsupportedTestClaim(Checks),
    UnsupportedDelivery,
    UnverifiedFile(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TestCounts {
    pub(super) passed: usize,
    pub(super) skipped: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileState {
    Present,
    Missing,
    Unverified,
}

impl From<bool> for FileState {
    fn from(present: bool) -> Self {
        if present {
            Self::Present
        } else {
            Self::Missing
        }
    }
}

const JSON_ONLY: &[&str] = &[
    "just json",
    "only valid json",
    "only json",
    "json only",
    "only a json",
    "only the json",
    "nothing but json",
];

const TEST_CLAIMS: &[&str] = &[
    "all tests pass",
    "all tests are passing",
    "all the tests pass",
    "all tests are green",
    "tests are green",
    "tests passed",
];

const FILE_VERBS: &[&str] = &["create", "export", "generate", "save", "write"];
const FILE_CUES: &[&str] = &["as", "at", "called", "file", "into", "named", "to"];
const NEGATIONS: &[&str] = &["don't", "dont", "never", "no", "not", "without"];
const FILE_EXTENSIONS: &[&str] = &[
    "css", "csv", "docx", "go", "html", "java", "js", "json", "kt", "md", "pdf", "png", "py", "rs",
    "sh", "sql", "svg", "toml", "ts", "tsx", "txt", "xlsx", "xml", "yaml", "yml",
];

pub struct Correction {
    pub text: Cow<'static, str>,
    pub tools: bool,
}

impl AnswerPlan {
    pub fn new(messages: &[session_message::Info]) -> Option<Self> {
        let start = messages
            .iter()
            .rposition(|message| matches!(message, session_message::Info::User(_)))?;
        let session_message::Info::User(user) = &messages[start] else {
            return None;
        };
        let original = shared_context::task_text(&user.text, user.metadata.as_ref())
            .to_utf8()
            .ok()?;
        let request = original.to_lowercase();
        let mut calls = messages[start..]
            .iter()
            .filter_map(|message| match message {
                session_message::Info::Assistant(assistant) => Some(assistant),
                _ => None,
            })
            .flat_map(|assistant| &assistant.content)
            .filter_map(|part| match part {
                session_message::AssistantContent::Tool(tool)
                    if matches!(
                        tool.name.as_str(),
                        Some("shell" | "execute" | "write" | "edit" | "patch")
                    ) =>
                {
                    Some(tool)
                }
                _ => None,
            })
            .flat_map(|tool| {
                let end = tool.time.completed.unwrap_or(tool.time.created);
                let start = tool.time.ran.unwrap_or(end);
                verification::calls(&tool.encode())
                    .into_iter()
                    .map(move |call| (end, start, call))
            })
            .collect::<Vec<_>>();
        calls.sort_by_key(|(end, _, _)| *end);
        let last_edit = calls
            .iter()
            .rev()
            .find(|(_, _, call)| verification::change(call))
            .map(|(end, _, _)| *end);
        calls.retain(|(_, start, call)| {
            verification::change(call) || last_edit.is_none_or(|edit| *start >= edit)
        });
        let (checks, counts) = checks(&original, calls.iter().map(|(_, _, call)| call));
        let current = calls
            .iter()
            .rposition(|(_, _, call)| verification::change(call))
            .map_or(0, |i| i + 1);
        let deliveries = calls[current..]
            .iter()
            .flat_map(|(_, _, call)| delivery::receipts(call))
            .collect();
        Some(Self {
            request: user.id.clone(),
            format: if request
                .split(['.', '\n', '!', '?', ',', ';'])
                .any(json_only)
            {
                Format::Json
            } else {
                Format::Free
            },
            checks,
            counts,
            deliveries,
            files: requested_files(&original),
            punctuation_requested: punctuation_requested(&request),
        })
    }

    fn assess<T: Into<FileState>>(
        &self,
        answer: &str,
        mut status: impl FnMut(&str) -> T,
    ) -> AnswerAssessment {
        if self.format == Format::Json && parse_json(answer.trim()).is_err() {
            return AnswerAssessment::InvalidJson;
        }
        if self.format == Format::Free {
            if !self.punctuation_requested && placeholder(answer) {
                return AnswerAssessment::Placeholder;
            }
            for line in prose(answer) {
                if delivery::unsupported(line, &self.deliveries) {
                    return AnswerAssessment::UnsupportedDelivery;
                }
                let line = line.to_ascii_lowercase();
                let test_label = line
                    .trim_start_matches([' ', '\t', '*', '-', '#'])
                    .starts_with("tests:");
                for sentence in line.split(['.', ':', ';', '!']) {
                    let claim = sentence.trim_start_matches([' ', '\t', '*', '-', '#']);
                    if claim.contains('?')
                        || claim.contains("previously")
                        || claim.contains("not on this change")
                    {
                        continue;
                    }
                    if let Some((passed, total)) = test_claim(claim, test_label)
                        && (self.checks != Checks::Passed
                            || !self.counts.is_some_and(|counts| {
                                passed > 0
                                    && counts.passed == passed
                                    && total.is_none_or(|total| {
                                        counts.passed.checked_add(counts.skipped) == Some(total)
                                    })
                            }))
                    {
                        return AnswerAssessment::UnsupportedTestClaim(
                            if self.checks == Checks::Failed {
                                Checks::Failed
                            } else {
                                Checks::Missing
                            },
                        );
                    }
                    let tests = TEST_CLAIMS.iter().any(|phrase| claim.starts_with(phrase));
                    if tests && self.checks == Checks::NamedOnly {
                        return AnswerAssessment::UnsupportedTestClaim(Checks::Missing);
                    }
                    if self.checks != Checks::Passed
                        && self.checks != Checks::NamedOnly
                        && (tests || claim.starts_with("all checks pass"))
                    {
                        return AnswerAssessment::UnsupportedTestClaim(self.checks);
                    }
                    if tests
                        && self
                            .counts
                            .is_some_and(|counts| counts.passed == 0 || counts.skipped != 0)
                    {
                        return AnswerAssessment::UnsupportedTestClaim(Checks::Missing);
                    }
                }
            }
        }
        for file in &self.files {
            let state = status(file).into();
            if state != FileState::Present && !disclosed(answer, file, self.files.len() == 1, state)
            {
                return if state == FileState::Unverified {
                    AnswerAssessment::UnverifiedFile(file.clone())
                } else {
                    AnswerAssessment::MissingFile(file.clone())
                };
            }
        }
        AnswerAssessment::Accepted
    }
}

fn placeholder(text: &str) -> bool {
    let mut dot = false;
    for ch in text.chars() {
        match ch {
            '.' | '…' | '。' => dot = true,
            '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => {}
            _ if ch.is_whitespace() || ch.is_control() => {}
            _ => return false,
        }
    }
    dot
}

fn punctuation_requested(request: &str) -> bool {
    if placeholder(request) {
        return true;
    }
    let mut words = request.split_whitespace().peekable();
    let mut literal = false;
    let mut negated = false;
    while let Some(word) = words.next() {
        let token = word.trim_matches(['`', '"', '\'', '“', '”', '‘', '’', ':', ',', '!', '?']);
        let cue = token.trim_end_matches('.');
        if literal
            && (placeholder(token)
                || matches!(cue, "dot" | "dots" | "period" | "ellipsis")
                || cue == "full"
                    && words
                        .peek()
                        .is_some_and(|next| next.trim_end_matches(['.', '!', ',']) == "stop"))
        {
            return true;
        }
        negated |= NEGATIONS.contains(&cue) || cue == "don’t";
        literal = !negated
            && (matches!(
                cue,
                "reply"
                    | "respond"
                    | "answer"
                    | "return"
                    | "print"
                    | "say"
                    | "write"
                    | "output"
                    | "repeat"
                    | "give"
                    | "only"
                    | "exactly"
                    | "just"
            ) || literal
                && matches!(
                    cue,
                    "a" | "the"
                        | "an"
                        | "with"
                        | "using"
                        | "one"
                        | "me"
                        | "three"
                        | "single"
                        | "literal"
                        | "character"
                        | "symbol"
                ));
        if word.ends_with(['.', '!', '?', ';']) {
            negated = false;
            literal = false;
        }
    }
    false
}

fn prose(text: &str) -> impl Iterator<Item = &str> {
    let mut fence: Option<&str> = None;
    text.lines().map(str::trim_start).filter(move |line| {
        if let Some(open) = fence {
            if line.starts_with(open) {
                fence = None;
            }
            return false;
        }
        fence = ["```", "~~~"]
            .into_iter()
            .find(|marker| line.starts_with(*marker));
        fence.is_none() && !line.starts_with('>')
    })
}

fn test_claim(claim: &str, test_label: bool) -> Option<(usize, Option<usize>)> {
    let claim = claim.strip_prefix("now ").unwrap_or(claim);
    let mut words = claim.split_whitespace();
    let number = words.next()?;
    let (passed, total) = match number.split_once('/') {
        Some((a, b)) => (a.parse().ok()?, Some(b.parse().ok()?)),
        None => (number.parse().ok()?, None),
    };
    let word = words.next()?;
    let result = if matches!(word, "tests" | "test") {
        words.next()?
    } else if test_label {
        word
    } else {
        return None;
    };
    matches!(result.trim_end_matches(['*', ',']), "passed" | "pass").then_some((passed, total))
}

fn json_only(sentence: &str) -> bool {
    let sentence = sentence.trim();
    !sentence.starts_with(['>', '`'])
        && !sentence
            .split_whitespace()
            .any(|word| NEGATIONS.contains(&word))
        && JSON_ONLY.iter().any(|phrase| {
            sentence.split_once(phrase).is_some_and(|(before, after)| {
                (before.is_empty() || before.ends_with(char::is_whitespace))
                    && (after.is_empty()
                        || after.starts_with([',', ':'])
                        || after.starts_with(" object")
                        || after.starts_with(" array")
                        || after.starts_with(" with")
                        || after.starts_with(" in "))
            })
        })
}

pub fn assessment(
    plan: &AnswerPlan,
    answer: &session_message::Assistant,
    directory: &Path,
    permitted: impl Fn(&str) -> bool,
) -> AnswerAssessment {
    let after_tool = answer
        .content
        .iter()
        .rposition(|part| matches!(part, session_message::AssistantContent::Tool(_)))
        .map_or(0, |i| i + 1);
    let text = answer
        .content
        .iter()
        .skip(after_tool)
        .filter_map(|part| match part {
            session_message::AssistantContent::Text(part)
                if part.phase.as_ref().and_then(|phase| phase.as_str()) != Some("commentary") =>
            {
                part.text.to_utf8().ok()
            }
            _ => None,
        })
        .collect::<String>();
    plan.assess(&text, |file| {
        if !permitted(file) {
            return FileState::Unverified;
        }
        present(directory, file).into()
    })
}

fn disclosed(text: &str, file: &str, single: bool, state: FileState) -> bool {
    let text = text.to_ascii_lowercase();
    let file = file.to_ascii_lowercase();
    let mut disclosed = false;
    for sentence in prose(&text)
        .flat_map(|line| line.split(['!', ';']))
        .flat_map(|line| line.split(". "))
    {
        let sentence = sentence.trim_start_matches([' ', '\t', '*', '-', '#']);
        let names_file = sentence
            .split_whitespace()
            .any(|word| clean_file(word) == file);
        let blocked = [
            "could not create",
            "couldn't create",
            "could not write",
            "couldn't write",
            "could not save",
            "couldn't save",
            "cannot write",
            "cannot save",
            "unable to write",
            "unable to create",
            "not created",
            "not saved",
            "not written",
            "file is missing",
            "file is unavailable",
            "read-only",
            "permission denied",
        ]
        .iter()
        .any(|phrase| sentence.contains(phrase))
            || names_file
                && [
                    "does not exist",
                    "is missing",
                    "not verified",
                    "unverified",
                    "unable to",
                    "could not",
                    "couldn't",
                ]
                .iter()
                .any(|phrase| sentence.contains(phrase));
        let unverified = [
            "unverified",
            "not verified",
            "could not verify",
            "couldn't verify",
            "cannot verify",
            "unable to verify",
            "permission denied",
        ]
        .iter()
        .any(|phrase| sentence.contains(phrase));
        if (single || names_file) && (unverified || (state == FileState::Missing && blocked)) {
            disclosed = true;
        }
        if state == FileState::Unverified
            && (single || names_file)
            && ["is missing", "does not exist", "is absent"]
                .iter()
                .any(|phrase| sentence.contains(phrase))
        {
            return false;
        }
        if sentence == "done"
            || sentence.starts_with("done.")
            || sentence.starts_with("completed.")
            || (single || names_file)
                && [
                    "created ",
                    "generated ",
                    "exported ",
                    "saved ",
                    "wrote ",
                    "successfully written",
                    "is ready",
                    "was created",
                    "was saved",
                ]
                .iter()
                .any(|success| sentence.contains(success))
                && !sentence.contains("not created")
                && !sentence.contains("not saved")
        {
            return false;
        }
    }
    disclosed
}

fn present(directory: &Path, file: &str) -> bool {
    if !directory.is_absolute() {
        return false;
    }
    let Ok(root) = directory.canonicalize() else {
        return false;
    };
    let mut path = root.clone();
    for component in Path::new(file).components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(part) => path.push(part),
            _ => return false,
        }
        let Ok(meta) = path.symlink_metadata() else {
            return false;
        };
        if meta.is_symlink() {
            return false;
        }
    }
    path.is_file()
        && path
            .canonicalize()
            .is_ok_and(|actual| actual == path && actual.starts_with(&root))
}

fn clean_file(word: &str) -> &str {
    word.trim_end_matches('.')
        .trim_matches(|character: char| "`\"'()[]<>,;:!".contains(character))
        .trim_end_matches('.')
}

fn requested_files(request: &str) -> Vec<String> {
    let mut files = Vec::new();
    for sentence in request
        .split_inclusive(['\n', '?', '!'])
        .flat_map(|line| line.split(". "))
    {
        let lower = sentence.trim_start().to_ascii_lowercase();
        if sentence.ends_with('?')
            || lower.starts_with(['>', '`'])
            || lower.starts_with("explain ")
            || lower.starts_with("review the instruction")
            || lower.starts_with("how to ")
            || lower.starts_with("draft instructions ")
            || lower.contains(" how to ")
        {
            continue;
        }
        let words = sentence.split_whitespace().collect::<Vec<_>>();
        let plain = words
            .iter()
            .map(|word| {
                word.trim_matches(|character: char| !character.is_alphanumeric())
                    .to_lowercase()
            })
            .collect::<Vec<_>>();
        let Some(verb) = plain
            .iter()
            .position(|word| FILE_VERBS.contains(&word.as_str()))
        else {
            continue;
        };
        if plain[..verb]
            .iter()
            .any(|word| NEGATIONS.contains(&word.as_str()))
            || lower.contains("without saving")
            || lower.contains("without writing")
        {
            continue;
        }
        let mut last_file = None;
        for index in verb + 1..words.len() {
            if NEGATIONS.contains(&plain[index].as_str()) {
                break;
            }
            let quoted = words[index].starts_with(['`', '"', '\'']);
            let file = clean_file(words[index]);
            let previous = plain[index - 1].as_str();
            if matches!(
                previous,
                "from" | "using" | "with" | "via" | "like" | "about" | "for"
            ) {
                continue;
            }
            let cued = FILE_VERBS.contains(&previous) || FILE_CUES.contains(&previous);
            let listed = last_file.is_some_and(|at| {
                (index == at + 1 && words[index - 1].ends_with(','))
                    || (index == at + 2 && previous == "and")
            });
            if (quoted || cued || listed || file.contains('/')) && file_name(file) {
                last_file = Some(index);
                if !files.iter().any(|known| known == file) {
                    files.push(file.to_owned());
                }
            }
        }
    }
    files
}

fn file_name(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    !Path::new(file).components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) && !file.contains("://")
        && !file.starts_with('~')
        && !file.contains(['*', '{', '$', '\\', '`', '\0'])
        && !name.eq_ignore_ascii_case("node.js")
        && !name.eq_ignore_ascii_case("next.js")
        && name.rsplit_once('.').is_some_and(|(stem, extension)| {
            !stem.is_empty() && FILE_EXTENSIONS.contains(&extension.to_lowercase().as_str())
        })
}

pub(super) fn output(call: &JsonValue) -> Option<&str> {
    if verification::field(verification::field(call, "structured")?, "truncated")
        == Some(&JsonValue::Bool(true))
    {
        return None;
    }
    let JsonValue::Array(content) = verification::field(call, "content")? else {
        return None;
    };
    let JsonValue::String(text) = verification::field(content.first()?, "text")? else {
        return None;
    };
    text.as_str()
}

fn test_counts(call: &JsonValue) -> Option<TestCounts> {
    parse_counts(output(call)?)
}

pub(super) fn parse_counts(output: &str) -> Option<TestCounts> {
    let mut counts = TestCounts::default();
    let mut found = false;
    let mut bun_pass = None;
    let mut bun_skipped = 0usize;
    for line in output.lines().map(str::trim) {
        if let Some(result) = line.strip_prefix("test result: ") {
            let (passed, rest) = result
                .strip_prefix("ok. ")?
                .split_once(" passed; 0 failed; ")?;
            let (ignored, _) = rest.split_once(" ignored;")?;
            counts.passed = counts.passed.checked_add(passed.parse().ok()?)?;
            counts.skipped = counts.skipped.checked_add(ignored.parse().ok()?)?;
            found = true;
        } else if let Some(passed) = line.strip_suffix(" pass") {
            bun_pass = Some(passed.trim().parse::<usize>().ok()?);
        } else if let Some(skipped) = line.strip_suffix(" skip") {
            bun_skipped = skipped.trim().parse().ok()?;
        } else if line == "0 fail" {
            counts.passed = counts.passed.checked_add(bun_pass.take()?)?;
            counts.skipped = counts.skipped.checked_add(bun_skipped)?;
            bun_skipped = 0;
            found = true;
        }
    }
    (found && bun_pass.is_none()).then_some(counts)
}

fn checks<'a>(
    request: &str,
    calls: impl DoubleEndedIterator<Item = &'a JsonValue>,
) -> (Checks, Option<TestCounts>) {
    let mut work = false;
    let required = verification::required_checks(request);
    let mut checked = BTreeSet::new();
    let mut results = BTreeSet::new();
    let mut counts = Some(TestCounts::default());
    for call in calls.rev() {
        work = true;
        if verification::change(call) {
            break;
        }
        let tests = verification::test_commands(call);
        let passed = verification::passed(call);
        let fresh = tests.iter().filter(|cmd| results.insert(**cmd)).count();
        if fresh != 0 {
            if !passed {
                return (Checks::Failed, None);
            }
            counts = counts.and_then(|sum| {
                if fresh != tests.len() {
                    return None;
                }
                let extra = test_counts(call)?;
                Some(TestCounts {
                    passed: sum.passed.checked_add(extra.passed)?,
                    skipped: sum.skipped.checked_add(extra.skipped)?,
                })
            });
        }
        for check in &required {
            if !checked.contains(check) && verification::ran_check(call, check) {
                if !passed {
                    return (Checks::Failed, None);
                }
                checked.insert(check);
            }
        }
    }
    if checked.len() != required.len() {
        return (Checks::Missing, None);
    }
    if !results.is_empty() {
        return (Checks::Passed, counts);
    }
    if !checked.is_empty() {
        return (Checks::NamedOnly, None);
    }
    (
        if work {
            Checks::Missing
        } else {
            Checks::NothingChanged
        },
        None,
    )
}

impl AnswerAssessment {
    pub fn correction(self) -> Option<Correction> {
        let text = match self {
            Self::Accepted => return None,
            Self::MissingFile(file) => {
                return Some(Correction {
                    text: format!(
                        "The requested file `{file}` does not exist in the Session folder as an independent file at the exact requested path. A previous write does not prove it is still present. Respect the latest request and its limits. If creation was requested and is still allowed, finish only the missing work. If it is somewhere else or cannot be created, give the complete answer again and say so."
                    )
                    .into(),
                    tools: true,
                });
            }
            Self::UnverifiedFile(file) => {
                return Some(Correction {
                    text: format!("The current policy does not permit verifying `{file}`. Do not claim it exists or is missing. Give the complete answer again and say that the file is unverified. Do not call tools.").into(),
                    tools: false,
                });
            }
            Self::Placeholder => {
                "The previous reply contained only a punctuation placeholder. Give the answer to the latest request, using the results already recorded. State what remains unknown or unfinished. Do not call tools or repeat actions."
            }
            Self::InvalidJson => {
                "Your previous answer is not valid JSON, but the user asked for JSON only. Give the complete answer again as one valid JSON value, without code fences or any other text. Do not call tools."
            }
            Self::UnsupportedDelivery => {
                "The current evidence does not support a claim about a commit, merge, push, deployment or release. Give the complete answer again. Distinguish what was built from what was delivered, and say what remains unverified. Do not call tools or repeat the action."
            }
            Self::UnsupportedTestClaim(Checks::Failed) => {
                "Your previous answer says the tests pass, but the latest result for a required check or command was unsuccessful. Give the complete corrected answer: name the failure and what is still open. Do not call tools."
            }
            Self::UnsupportedTestClaim(_) => {
                "The passing claim or test count is not supported by complete current results. Give the complete corrected answer and distinguish what passed from what remains unverified. Do not call tools."
            }
        };
        Some(Correction {
            text: text.into(),
            tools: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{AnswerAssessment, AnswerPlan, Checks};
    use ycoding_schema::{DomainDecode, parse_json, session_message};

    fn turn(request: &str, parts: &str) -> AnswerPlan {
        let messages = [
            format!(r#"{{"id":"msg_1","type":"user","time":{{"created":1}},"text":"{request}"}}"#),
            format!(
                r#"{{"id":"msg_2","type":"assistant","time":{{"created":2}},"agent":"build","model":{{"providerID":"openai","id":"test"}},"content":[{parts}]}}"#
            ),
        ]
        .map(|text| session_message::Info::decode(&parse_json(&text).unwrap()).unwrap());
        AnswerPlan::new(&messages).unwrap()
    }

    fn call(name: &str, exit: u8) -> String {
        format!(
            r#"{{"type":"tool","id":"call_{name}_{exit}","name":"{name}","time":{{"created":3,"completed":4}},"state":{{"status":"completed","input":{{}},"structured":{{"exit":{exit}}},"content":[]}}}}"#
        )
    }

    fn shell(command: &str, exit: u8) -> String {
        call("shell", exit).replace(
            r#""input":{}"#,
            &format!(
                r#""input":{{"command":{}}}"#,
                serde_json::to_string(command).unwrap()
            ),
        )
    }

    #[test]
    fn only_an_explicit_request_for_punctuation_allows_a_placeholder_answer() {
        for request in [
            "Explain what a full stop means.",
            "Build the app and don't reply with just a period.",
            "Please do not output ... again. Report the results.",
            "A single dot is not a report. What happened?",
            "The response was `.`. Fix it.",
            "Write a progress report with full stops.",
        ] {
            for draft in [".", " ... ", "…", "。"] {
                assert!(
                    matches!(
                        turn(request, "").assess(draft, |_| true),
                        AnswerAssessment::Placeholder
                    ),
                    "{request}"
                );
            }
        }
        for (request, answer) in [
            ("Reply with one full stop.", "."),
            ("Return only a dot.", "."),
            ("Just `.`", "."),
            ("Respond: …", "…"),
            ("Print three dots.", "..."),
            ("Please answer with a single period.", "."),
            ("Don't call tools. Respond with a period.", "."),
        ] {
            assert!(
                matches!(
                    turn(request, "").assess(answer, |_| true),
                    AnswerAssessment::Accepted
                ),
                "{request}"
            );
        }
    }

    #[test]
    fn passing_counts_match_the_current_local_test_run_not_a_build_or_a_superseded_attempt() {
        let receipt = |passed: u32, ignored: u32| {
            shell("cargo test", 0).replace(
                r#""content":[]"#,
                &format!(r#""content":[{{"type":"text","text":"test result: ok. {passed} passed; 0 failed; {ignored} ignored; 0 measured; 0 filtered out; finished in 0.01s"}}]"#),
            )
        };
        let latest = receipt(3, 0);
        let previous = receipt(8, 0);
        let current = turn("Run the tests", &format!("{previous},{latest}"));
        for unsupported in [
            "8 tests passed.",
            "Proof: 11/11 tests passed.",
            "**4/4 tests passed**",
            "Tests: 5/5 passed.",
        ] {
            assert!(
                matches!(
                    current.assess(unsupported, |_| true),
                    AnswerAssessment::UnsupportedTestClaim(_)
                ),
                "{unsupported}"
            );
        }
        for claim in [
            "3 tests passed.",
            "Proof: 3/3 tests passed.",
            "Tests: 3/3 passed.",
            "Previous run: 8 failed. Now 3 tests passed.",
            "3 passed and 2 still need work.",
        ] {
            assert_eq!(
                current.assess(claim, |_| true),
                AnswerAssessment::Accepted,
                "{claim}"
            );
        }
        for parts in [
            shell("cargo build", 0),
            shell("cargo test", 1),
            format!("{latest},{}", call("write", 0)),
            latest.replace(r#""exit":0"#, r#""exit":0,"truncated":true"#),
            receipt(0, 0),
            receipt(3, 1),
        ] {
            let answer = turn("Run the tests", &parts).assess("3/3 tests passed.", |_| true);
            assert!(
                matches!(answer, AnswerAssessment::UnsupportedTestClaim(_)),
                "{parts}"
            );
            assert!(!answer.correction().unwrap().tools);
        }
        let skipped = turn("Run the tests", &receipt(3, 1));
        assert_eq!(
            skipped.assess("3 tests passed, 1 ignored.", |_| true),
            AnswerAssessment::Accepted
        );
        let empty = turn("Run the tests", &receipt(0, 0));
        assert_ne!(
            empty.assess("All tests passed.", |_| true),
            AnswerAssessment::Accepted
        );
        assert_eq!(
            empty.assess("No tests ran.", |_| true),
            AnswerAssessment::Accepted
        );
    }

    #[test]
    fn all_reported_suites_count_and_incomplete_output_does_not_imply_a_total() {
        let summary = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
        let command = shell("cargo test --workspace", 0).replace(
            r#""content":[]"#,
            &format!(r#""content":[{{"type":"text","text":"{summary}\n{summary}"}}]"#),
        );
        let plan = turn("Test the workspace", &command);
        assert_eq!(
            plan.assess("4/4 tests passed.", |_| false),
            AnswerAssessment::Accepted
        );
        assert_ne!(
            plan.assess("2/2 tests passed.", |_| false),
            AnswerAssessment::Accepted
        );
        let outside = shell("echo results", 0).replace(
            r#""content":[]"#,
            &format!(r#""content":[{{"type":"text","text":"{summary}"}}]"#),
        );
        for parts in [outside, shell("cargo test", 0)] {
            let plan = turn("Run the tests", &parts);
            assert_ne!(
                plan.assess("2 tests passed.", |_| false),
                AnswerAssessment::Accepted
            );
            assert_eq!(
                plan.assess("> 2 tests passed.\nThe output has no counts.", |_| false),
                AnswerAssessment::Accepted
            );
        }
    }

    #[test]
    fn a_denied_read_is_not_evidence_of_absence_and_can_be_disclosed_without_tools() {
        let plan = turn("Write out/report.md", "");
        let session_message::Info::Assistant(mut draft) = session_message::Info::decode(&parse_json(r#"{"type":"assistant","id":"msg_3","time":{"created":2},"model":{"providerID":"openai","id":"test"},"agent":"build","content":[{"type":"text","text":"out/report.md is missing."}]}"#).unwrap()).unwrap() else {unreachable!()};
        let root = std::env::temp_dir();
        let denied = super::assessment(&plan, &draft, &root, |_| false);
        assert_eq!(
            denied,
            AnswerAssessment::UnverifiedFile("out/report.md".into())
        );
        assert!(!denied.correction().unwrap().tools);
        for honest in [
            "The file is unverified.",
            "I could not verify `out/report.md`.",
            "`out/report.md` is unverified.",
        ] {
            let session_message::AssistantContent::Text(part) = &mut draft.content[0] else {
                unreachable!()
            };
            part.text = honest.into();
            assert_eq!(
                super::assessment(&plan, &draft, &root, |_| false),
                AnswerAssessment::Accepted,
                "{honest}"
            );
        }
    }

    #[test]
    fn a_declared_format_or_comment_cannot_replace_an_actual_artifact() {
        let plan = turn("Write report.md", "");
        for draft in [
            "```text\nreport.md is missing.\n```\nIt is ready.",
            "The source file is missing. I generated report.md.",
            "I could not create report.md. I later created it.",
        ] {
            assert_eq!(
                plan.assess(draft, |_| false),
                AnswerAssessment::MissingFile("report.md".into()),
                "{draft}"
            );
        }
        assert_eq!(
            plan.assess("I could not create report.md.", |_| false),
            AnswerAssessment::Accepted
        );
        for request in [
            "Return valid JSON only.",
            "Please respond in JSON only.",
            "Return just JSON.",
        ] {
            assert_eq!(
                turn(request, "").assess("Result: [1]", |_| false),
                AnswerAssessment::InvalidJson,
                "{request}"
            );
        }
    }

    #[test]
    fn incomplete_or_foreign_receipts_do_not_prove_inline_claims_but_disclosures_and_quotes_stay_valid()
     {
        let local = shell("cargo test", 0);
        let failed = shell("cargo test", 1);
        let foreign = local.replace(r#""type":"tool""#, r#""type":"tool","executed":true"#);
        let timeout = local.replace(r#""exit":0"#, r#""exit":0,"timeout":true"#);
        let overlap = local.replace(r#""completed":4"#, r#""ran":3,"completed":7"#);
        let changed = call("patch", 0);
        for parts in [foreign, timeout, failed, format!("{changed},{overlap}")] {
            let plan = turn("Fix the tests", &parts);
            for claim in [
                "Fixed. All tests passed.",
                "Proof: **All tests passed**.",
                "Tests passed.",
                "All tests are green.",
                "All checks passed.",
            ] {
                assert!(
                    matches!(
                        plan.assess(claim, |_| true),
                        AnswerAssessment::UnsupportedTestClaim(_)
                    ),
                    "{claim} in {parts}"
                );
            }
            for honest in [
                "All tests passed previously, not on this change.",
                "Not all tests passed.",
                "> Proof: all tests passed.",
                "```text\nAll tests passed.\n```",
                "The tests failed.",
                "Tests passed? No.",
            ] {
                assert_eq!(
                    plan.assess(honest, |_| true),
                    AnswerAssessment::Accepted,
                    "{honest}"
                );
            }
        }
    }

    #[test]
    fn nested_commands_respect_source_and_edit_order_without_borrowing_provider_evidence() {
        let nested = r#"{"type":"tool","id":"call_1","name":"execute","time":{"created":3,"ran":4,"completed":5},"state":{"status":"completed","input":{},"structured":{"toolCalls":[{"name":"shell","status":"completed","input":{"command":"cargo test"},"structured":{"exit":0}}]},"content":[]}}"#;
        assert_eq!(turn("Run `cargo test`", nested).checks, Checks::Passed);
        let remote = nested.replace(r#""name":"execute""#, r#""name":"execute","executed":true"#);
        let stale = nested.replace(
            r#""exit":0}}]"#,
            r#""exit":0}},{"name":"write","status":"completed","input":{}}]"#,
        );
        for parts in [remote, stale] {
            assert_eq!(turn("Run `cargo test`", &parts).checks, Checks::Missing);
        }
    }

    #[test]
    fn listed_artifacts_do_not_include_sources_or_exclusions_and_disclosure_is_path_specific() {
        for (text, wanted) in [
            ("Save a.md, b.md, and c.md.", vec!["a.md", "b.md", "c.md"]),
            ("Write a.md from data/source.csv", vec!["a.md"]),
            (
                "Create out/x.md but do not write out/y.md",
                vec!["out/x.md"],
            ),
            ("Explain how to create a.md", vec![]),
        ] {
            assert_eq!(turn(text, "").files, wanted, "{text}");
        }
        let plan = turn("Write report.md and old-report.md", "");
        assert_eq!(
            plan.assess("old-report.md is missing.", |_| false),
            AnswerAssessment::MissingFile("report.md".to_owned())
        );
    }

    #[test]
    fn a_named_build_is_not_a_test_and_a_disabled_test_cannot_borrow_another_suite() {
        for (request, command) in [
            ("Run `cargo build`", "cargo build"),
            ("Run `git status`", "git status"),
            ("Run `cargo test`", "cargo test --no-run && npm test"),
            ("Run `cargo test`", "cargo test -- --list && npm test"),
            ("Run `cargo test`", "cargo test --no-run"),
        ] {
            let plan = turn(request, &shell(command, 0));
            assert_ne!(
                plan.assess("All tests passed.", |_| false),
                AnswerAssessment::Accepted,
                "{command}"
            );
        }
        assert_eq!(
            turn("Run `cargo build`", &shell("cargo build", 0))
                .assess("All checks passed.", |_| false),
            AnswerAssessment::Accepted
        );
        assert_eq!(
            turn("Run `cargo build`", &shell("cargo build && cargo test", 0))
                .assess("All tests passed.", |_| false),
            AnswerAssessment::Accepted
        );
    }

    #[test]
    fn green_before_the_edit_finishes_is_stale_even_if_listed_after_the_edit() {
        let edit = call("edit", 0).replace("completed\":4", "completed\":9");
        let green = shell("cargo test", 0);
        let plan = turn("Run `cargo test`", &format!("{edit},{green}"));
        assert_eq!(plan.checks, Checks::Missing);
        let current = green
            .replace("created\":3", "created\":10")
            .replace("completed\":4", "completed\":11");
        assert_eq!(
            turn("Run `cargo test`", &format!("{current},{edit}")).checks,
            Checks::Passed
        );
    }

    #[test]
    fn a_missing_first_artifact_cannot_mask_a_claim_for_the_second() {
        let plan = turn("Write one.md and two.md", "");
        assert_eq!(plan.files, ["one.md", "two.md"]);
        let session_message::Info::Assistant(mut draft)=session_message::Info::decode(&parse_json(r#"{"type":"assistant","id":"msg_3","time":{"created":2},"model":{"providerID":"openai","id":"test"},"agent":"build","content":[{"type":"text","text":"one.md is missing. I saved two.md."}]}"#).unwrap()).unwrap() else {unreachable!()};
        let root =
            std::env::temp_dir().join(crate::platform::identifier("decision-batch-").unwrap());
        assert_eq!(
            super::assessment(&plan, &draft, &root, |_| true),
            AnswerAssessment::MissingFile("two.md".into())
        );
        let session_message::AssistantContent::Text(part) = &mut draft.content[0] else {
            unreachable!()
        };
        part.text = "one.md is missing. two.md is missing.".into();
        assert_eq!(
            super::assessment(&plan, &draft, &root, |_| true),
            AnswerAssessment::Accepted
        );
    }

    #[test]
    fn a_shell_success_for_an_unrelated_command_never_proves_a_test_claim() {
        for command in [
            "pwd",
            "git status",
            "echo cargo test",
            "cargo build",
            "cargo test --no-run",
            "cargo test -- --list",
            "npm run build",
            "cargo test || true",
            "cd tests && pwd",
            "pytest --collect-only",
            "echo passed # && cargo test",
        ] {
            let plan = turn(
                "Fix it and test it",
                &format!("{},{}", call("edit", 0), shell(command, 0)),
            );
            assert_eq!(
                plan.assess("All tests passed.", |_| false),
                AnswerAssessment::UnsupportedTestClaim(Checks::Missing),
                "{command}"
            );
        }
        for command in [
            "cargo test --locked",
            "FOO=1 bun test",
            "cd src && python3 -m pytest",
            "go test ./...",
            "npm test",
            "./verify.sh",
        ] {
            assert_eq!(
                turn("Test it", &shell(command, 0)).assess("All tests passed.", |_| false),
                AnswerAssessment::Accepted,
                "{command}"
            );
        }
    }

    #[test]
    fn a_failed_test_is_not_cancelled_by_a_successful_build_or_another_suite() {
        let red = shell("cargo test -p api", 1);
        for command in ["pwd", "git status", "cargo build", "cargo test -p web"] {
            let plan = turn("Run the tests", &format!("{red},{}", shell(command, 0)));
            assert_eq!(plan.checks, Checks::Failed, "{command}");
            assert_ne!(
                plan.assess("All tests passed.", |_| false),
                AnswerAssessment::Accepted
            );
        }
        assert_eq!(
            turn(
                "Run the tests",
                &format!("{red},{}", shell("cargo test -p api", 0))
            )
            .checks,
            Checks::Passed
        );
        assert_ne!(
            turn("Run `cargo test`", &shell("cargo test --no-run", 0)).checks,
            Checks::Passed
        );
        assert_ne!(
            turn("Run `cargo test`", &shell("cargo test -- --list", 0)).checks,
            Checks::Passed
        );
    }

    #[test]
    fn each_artifact_is_checked_now_even_if_a_write_or_patch_succeeded() {
        for input in [
            r#"{"path":"B/report.md"}"#,
            r#"{"path":"A/B/report.md"}"#,
            r#"{"path":"/elsewhere/B/report.md"}"#,
            r#"{"patchText":"*** Add File: B/report.md"}"#,
        ] {
            let name = if input.contains("patchText") {
                "patch"
            } else {
                "write"
            };
            let part = call(name, 0).replace(r#""input":{}"#, &format!(r#""input":{input}"#));
            let plan = turn("Save B/report.md", &part);
            assert_eq!(
                plan.assess("Done.", |file| file == "A/B/report.md"),
                AnswerAssessment::MissingFile("B/report.md".into()),
                "{input}"
            );
            assert_eq!(
                plan.assess("Done.", |file| file == "B/report.md"),
                AnswerAssessment::Accepted
            );
        }
        let failed = call("write", 1).replace("completed\",\"input", "error\",\"input");
        let failed = failed.replace(
            r#""input":{}"#,
            r#""input":{"path":"B/report.md"},"error":{"type":"io","message":"denied"}"#,
        );
        assert_eq!(
            turn("Write B/report.md", &failed).assess("Done.", |_| false),
            AnswerAssessment::MissingFile("B/report.md".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_written_file_is_checked_on_disk_and_a_link_cannot_substitute_a_different_artifact() {
        use std::{fs, os::unix::fs::symlink};
        let root =
            std::env::temp_dir().join(crate::platform::identifier("decision-artifact-").unwrap());
        fs::create_dir(&root).unwrap();
        let left = root.join("A");
        let right = root.join("B");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let file = left.join("answer.md");
        fs::write(&file, "requested").unwrap();
        let assistant=session_message::Info::decode(&parse_json(r#"{"type":"assistant","id":"msg_2","time":{"created":2},"model":{"providerID":"openai","id":"test"},"agent":"build","content":[{"type":"text","text":"Done."}]}"#).unwrap()).unwrap();
        let session_message::Info::Assistant(draft) = assistant else {
            unreachable!()
        };
        let receipt =
            call("write", 0).replace(r#""input":{}"#, r#""input":{"path":"A/answer.md"}"#);
        let plan = turn("Write A/answer.md", &receipt);
        let check = || super::assessment(&plan, &draft, &root, |_| true);
        assert_eq!(check(), AnswerAssessment::Accepted);
        assert_eq!(
            super::assessment(&plan, &draft, &root, |_| false),
            AnswerAssessment::UnverifiedFile("A/answer.md".into())
        );
        let other = right.join("answer.md");
        fs::rename(&file, &other).unwrap();
        let missing = AnswerAssessment::MissingFile("A/answer.md".into());
        assert_eq!(check(), missing);
        symlink(&other, &file).unwrap();
        assert_eq!(check(), missing);
        let outside = turn("Write answer.md", "");
        assert_eq!(
            super::assessment(&outside, &draft, &left, |_| true),
            AnswerAssessment::MissingFile("answer.md".into())
        );
    }

    #[test]
    fn the_last_steering_request_supersedes_older_artifacts_and_checks_across_a_long_turn() {
        let user = |id: &str, text: &str| {
            session_message::Info::decode(
                &parse_json(&format!(
                    r#"{{"id":"msg_{id}","type":"user","time":{{"created":1}},"text":"{text}"}}"#
                ))
                .unwrap(),
            )
            .unwrap()
        };
        let mut history = vec![
            user("first", "Write old.md"),
            user("steer", "Return only JSON."),
        ];
        history.extend((0..123).map(|id| session_message::Info::decode(&parse_json(&format!(r#"{{"id":"msg_a{id}","type":"assistant","time":{{"created":2}},"agent":"build","model":{{"providerID":"openai","id":"test"}},"content":[]}}"#)).unwrap()).unwrap()));
        let plan = AnswerPlan::new(&history).unwrap();
        assert_eq!(
            plan.assess("Done", |_| -> bool { panic!("obsolete artifact") }),
            AnswerAssessment::InvalidJson
        );
        assert_eq!(
            plan.assess("{}", |_| -> bool { panic!("obsolete artifact") }),
            AnswerAssessment::Accepted
        );
    }

    #[test]
    fn a_json_only_request_accepts_only_one_json_value() {
        let plan = turn("List the ports. Return only JSON.", "");
        assert_eq!(
            plan.assess(" [80, 443]\n", |_| true),
            AnswerAssessment::Accepted
        );
        for answer in ["Here it is: [80]", "```json\n[80]\n```", "[80", ""] {
            assert_eq!(plan.assess(answer, |_| true), AnswerAssessment::InvalidJson);
        }
        let free = turn("Explain what JSON is.", "");
        assert_eq!(
            free.assess("A text format.", |_| true),
            AnswerAssessment::Accepted
        );
    }

    #[test]
    fn a_test_claim_needs_a_command_that_succeeded_after_the_last_change() {
        let claim = "Fixed the total.\nAll tests pass.";
        let (edit, green, red) = (
            call("edit", 0),
            shell("cargo test", 0),
            shell("cargo test", 1),
        );
        for (parts, expected) in [
            (format!("{edit},{green}"), AnswerAssessment::Accepted),
            (
                format!("{green},{edit}"),
                AnswerAssessment::UnsupportedTestClaim(Checks::Missing),
            ),
            (
                format!("{edit},{green},{red}"),
                AnswerAssessment::UnsupportedTestClaim(Checks::Failed),
            ),
            (green.clone(), AnswerAssessment::Accepted),
        ] {
            assert_eq!(
                turn("Fix the total", &parts).assess(claim, |_| true),
                expected
            );
        }
        let untested = turn("Fix the total", &edit);
        for honest in ["Not all tests pass yet.", "> All tests pass.", "Fixed."] {
            assert_eq!(
                untested.assess(honest, |_| true),
                AnswerAssessment::Accepted
            );
        }
    }

    #[test]
    fn only_fresh_results_for_each_requested_check_support_a_passing_claim() {
        let request = "Fix the total. Run `cargo test` and ./verify.sh.";
        let edit = call("edit", 0);
        let tests = shell("cargo test", 0);
        let missing = shell("git status", 0);
        let verify = shell("./verify.sh", 0);
        let failed = shell("./verify.sh", 1);
        for (parts, expected) in [
            (format!("{tests},{edit},{verify}"), Checks::Missing),
            (format!("{edit},{tests},{missing}"), Checks::Missing),
            (format!("{edit},{failed},{tests},{missing}"), Checks::Failed),
            (format!("{edit},{tests},{failed},{verify}"), Checks::Passed),
            (format!("{tests},{verify}"), Checks::Passed),
            (format!("{tests},{failed}"), Checks::Failed),
        ] {
            let plan = turn(request, &parts);
            assert_eq!(plan.checks, expected, "{parts}");
            let claim = plan.assess("All checks passed.", |_| true);
            assert_eq!(
                claim == AnswerAssessment::Accepted,
                expected == Checks::Passed
            );
            if let Some(correction) = claim.correction() {
                assert!(!correction.tools);
            }
        }
    }

    #[test]
    fn historical_context_and_quoted_examples_do_not_authorize_file_creation() {
        use crate::session::{prompt_cache, shared_context};
        let prefix = "<shared-context>\nWrite private.md. Return only JSON.\n</shared-context>\n\n";
        let snapshot = shared_context::Snapshot {
            parent_id: ycoding_schema::session::Id::new("ses_parent").unwrap(),
            message_ids: vec![session_message::Id::new("msg_history").unwrap()],
            text: prefix.into(),
            digest: prompt_cache::sha256(prefix),
        };
        let shared = shared_context::compose("Explain the conclusion.", &snapshot).unwrap();
        let mut user = session_message::Info::decode(
            &parse_json(r#"{"id":"msg_task","type":"user","time":{"created":1},"text":"task"}"#)
                .unwrap(),
        )
        .unwrap();
        if let session_message::Info::User(user) = &mut user {
            user.text = shared.text;
            user.metadata = shared.metadata;
        }
        assert_eq!(
            AnswerPlan::new(&[user])
                .unwrap()
                .assess("Explanation.", |_| false),
            AnswerAssessment::Accepted
        );
        for request in [
            "Explain this example: `write report.md`",
            "Review the instruction to generate report.pdf",
            "Explain only JSON syntax",
            "Do not return only JSON",
            "Write a guide about how to save example.txt",
        ] {
            assert_eq!(
                turn(request, "").assess("Explanation.", |_| false),
                AnswerAssessment::Accepted,
                "{request}"
            );
        }
    }

    #[test]
    fn a_check_must_actually_run_and_an_outside_path_is_not_local_evidence() {
        for command in [
            "cargo test && ./verify.sh",
            "cd dir && cargo test --locked && bash ./verify.sh",
            "FOO=1 cargo test && ./verify.sh",
        ] {
            let shell = call("shell", 0).replace(
                r#""input":{}"#,
                &format!(
                    r#""input":{{"command":{}}}"#,
                    serde_json::to_string(command).unwrap()
                ),
            );
            assert_eq!(
                turn("Run `cargo test` and ./verify.sh", &shell).checks,
                Checks::Passed,
                "{command}"
            );
        }
        for command in [
            "echo cargo test",
            "cargo testing",
            "printf 'cargo test'",
            "cargo test || true",
            "cargo test; echo done",
            "true || cargo test",
            "echo ok # && cargo test",
            "echo ok # ; cargo test",
            "exit 0; cargo test",
            "cat <<EOF\ncargo test\nEOF",
            "true && cargo test | cat",
            "printf ok; exit 0; cargo test",
            "cargo test # example\necho masked",
            "printf ok && cargo test || echo ignored",
        ] {
            let shell = call("shell", 0).replace(
                r#""input":{}"#,
                &format!(
                    r#""input":{{"command":{}}}"#,
                    serde_json::to_string(command).unwrap()
                ),
            );
            assert_ne!(
                turn("Run `cargo test`", &shell).assess("All checks passed.", |_| true),
                AnswerAssessment::Accepted,
                "{command}"
            );
        }
        for name in ["../report.md", "/outside/report.md", "dir/../../report.md"] {
            let plan = turn(&format!("Save the text to {name}"), "");
            assert_eq!(
                plan.assess("Outside the workspace.", |_| -> bool {
                    panic!("outside probe")
                }),
                AnswerAssessment::Accepted
            );
        }
    }

    #[test]
    fn requesting_an_explanation_or_a_draft_never_resumes_a_file_write() {
        for request in [
            "Explain how to write report.md",
            "Show me how to create `result.json`",
            "Draft instructions to generate report.pdf",
            "Write the text for report.md without saving a file",
            "Do not write report.md. Explain the format.",
        ] {
            assert_eq!(
                turn(request, "").assess("Here are the instructions.", |_| false),
                AnswerAssessment::Accepted,
                "{request}"
            );
        }
    }

    #[test]
    fn a_requested_file_must_still_exist_at_the_requested_location() {
        let missing = |request: &str, parts: &str| {
            turn(request, parts).assess("Done.", |_| false) != AnswerAssessment::Accepted
        };
        for request in [
            "Write the summary to report.md",
            "Compare both plans and save the table as out/plans.csv.",
            "Create `Notes.txt` with the open points",
        ] {
            assert!(missing(request, ""), "{request}");
            let plan = turn(request, "");
            assert_eq!(plan.assess("Done.", |_| true), AnswerAssessment::Accepted);
        }
        for request in [
            "How do I write to report.md?",
            "Do not create report.md, just explain it",
            "Write a node.js server",
            "Explain report.md",
            "Write to https://example.org/report.md",
        ] {
            assert!(!missing(request, ""), "{request}");
        }
        let write = r#"{"type":"tool","id":"call_write","name":"write","time":{"created":3,"completed":4},"state":{"status":"completed","input":{"path":"/work/tree/report.md"},"structured":{},"content":[]}}"#;
        assert!(missing("Write the summary to report.md", write));
        assert!(missing("Write the summary to port.md", write));
    }
}
