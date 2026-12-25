use crate::session::autonomy::verification;
use std::{borrow::Cow, path::Path};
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
    Failed,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnswerPlan {
    pub format: Format,
    pub checks: Checks,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnswerAssessment {
    Accepted,
    InvalidJson,
    MissingFile(String),
    UnsupportedTestClaim(Checks),
}

const JSON_ONLY: &[&str] = &[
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
    "all checks pass",
    "tests are green",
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
        let original = user.text.to_utf8().ok()?;
        let request = original.to_lowercase();
        let calls = messages[start..]
            .iter()
            .filter_map(|message| match message {
                session_message::Info::Assistant(assistant) => Some(assistant),
                _ => None,
            })
            .flat_map(|assistant| &assistant.content)
            .flat_map(|part| verification::calls(&part.encode()))
            .collect::<Vec<_>>();
        Some(Self {
            format: if JSON_ONLY.iter().any(|phrase| request.contains(phrase)) {
                Format::Json
            } else {
                Format::Free
            },
            checks: checks(&calls),
            files: requested_files(&original)
                .into_iter()
                .filter(|file| !calls.iter().any(|call| wrote(call, file)))
                .collect(),
        })
    }

    pub fn assess(&self, answer: &str, exists: impl Fn(&str) -> bool) -> AnswerAssessment {
        if let Some(file) = self.files.iter().find(|file| !exists(file)) {
            return AnswerAssessment::MissingFile(file.clone());
        }
        if self.format == Format::Json && parse_json(answer.trim()).is_err() {
            return AnswerAssessment::InvalidJson;
        }
        let claimed = self.format == Format::Free
            && answer.lines().any(|line| {
                let line = line.trim_start().to_lowercase();
                !line.starts_with('>') && TEST_CLAIMS.iter().any(|claim| line.starts_with(claim))
            });
        match self.checks {
            Checks::Failed | Checks::Missing if claimed => {
                AnswerAssessment::UnsupportedTestClaim(self.checks)
            }
            _ => AnswerAssessment::Accepted,
        }
    }
}

pub fn correction(messages: &[session_message::Info], directory: &Path) -> Option<Correction> {
    let session_message::Info::Assistant(answer) = messages.last()? else {
        return None;
    };
    let text = answer
        .content
        .iter()
        .filter_map(|part| match part {
            session_message::AssistantContent::Text(part)
                if part.phase.as_ref().and_then(|phase| phase.as_str()) != Some("commentary") =>
            {
                part.text.to_utf8().ok()
            }
            _ => None,
        })
        .collect::<String>();
    AnswerPlan::new(messages)?
        .assess(&text, |file| directory.join(file).exists())
        .correction()
}

fn requested_files(request: &str) -> Vec<String> {
    let mut files = Vec::new();
    for sentence in request
        .split_inclusive(['\n', '?', '!'])
        .flat_map(|line| line.split(". "))
    {
        if sentence.ends_with('?') {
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
        if plain.iter().any(|word| NEGATIONS.contains(&word.as_str())) {
            continue;
        }
        for index in verb + 1..words.len() {
            let quoted = words[index].starts_with(['`', '"', '\'']);
            let file = words[index]
                .trim_matches(|character: char| "`\"'()[]<>,;:!".contains(character))
                .trim_end_matches('.');
            let previous = plain[index - 1].as_str();
            let cued = FILE_VERBS.contains(&previous) || FILE_CUES.contains(&previous);
            if (quoted || cued || file.contains('/'))
                && file_name(file)
                && !files.iter().any(|known| known == file)
            {
                files.push(file.to_owned());
            }
        }
    }
    files
}

fn file_name(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    !file.contains("://")
        && !file.starts_with('~')
        && !file.contains(['*', '{', '$', '\\'])
        && !name.eq_ignore_ascii_case("node.js")
        && !name.eq_ignore_ascii_case("next.js")
        && name.rsplit_once('.').is_some_and(|(stem, extension)| {
            !stem.is_empty() && FILE_EXTENSIONS.contains(&extension.to_lowercase().as_str())
        })
}

fn wrote(call: &JsonValue, file: &str) -> bool {
    let text = |key: &str| match verification::field(verification::field(call, "input")?, key)? {
        JsonValue::String(value) => value.to_utf8().ok(),
        _ => None,
    };
    let same = |path: &str| {
        let path = path.trim();
        path.strip_suffix(file.trim_start_matches("./"))
            .is_some_and(|before| before.is_empty() || before.ends_with('/'))
    };
    verification::change(call)
        && (text("path").is_some_and(|path| same(&path))
            || text("patchText").is_some_and(|patch| {
                patch.lines().any(|line| {
                    ["*** Add File: ", "*** Update File: ", "*** Move to: "]
                        .iter()
                        .any(|header| line.strip_prefix(header).is_some_and(same))
                })
            }))
}

fn checks(calls: &[JsonValue]) -> Checks {
    let Some(change) = calls.iter().rposition(verification::change) else {
        return Checks::NothingChanged;
    };
    match calls[change..]
        .iter()
        .rfind(|call| verification::local_shell(call))
    {
        Some(call) if verification::passed(call) => Checks::Passed,
        Some(_) => Checks::Failed,
        None => Checks::Missing,
    }
}

impl AnswerAssessment {
    pub fn correction(self) -> Option<Correction> {
        let text = match self {
            Self::Accepted => return None,
            Self::MissingFile(file) => {
                return Some(Correction {
                    text: format!(
                        "The user asked for the file `{file}`, but it does not exist in the Session folder and no file tool wrote it since that request. Create it now. If it is somewhere else or cannot be created, give the complete answer again and say so."
                    )
                    .into(),
                    tools: true,
                });
            }
            Self::InvalidJson => {
                "Your previous answer is not valid JSON, but the user asked for JSON only. Give the complete answer again as one valid JSON value, without code fences or any other text. Do not call tools."
            }
            Self::UnsupportedTestClaim(Checks::Failed) => {
                "Your previous answer says the tests pass, but the last command after your latest file change did not succeed. Give the complete corrected answer: name the failure and what is still open. Do not call tools."
            }
            Self::UnsupportedTestClaim(_) => {
                "Your previous answer says the tests pass, but nothing ran after your latest file change. Give the complete corrected answer and say that the change is untested. Do not call tools."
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
        let (edit, green, red) = (call("edit", 0), call("shell", 0), call("shell", 1));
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
    fn a_requested_file_must_exist_or_have_been_written_since_the_request() {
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
        assert!(!missing("Write the summary to report.md", write));
        assert!(missing("Write the summary to port.md", write));
    }
}
