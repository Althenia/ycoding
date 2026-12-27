use crate::{
    resources::decision::{engine::DecisionEngine, workflows},
    session::image_analyzer,
};
use std::collections::BTreeMap;
use ycoding_schema::{session, session_message};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Inform,
    Check,
    Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Clear(Purpose),
    Mixed,
    Unmarked,
}

const POLITE: &[&str] = &["can", "could", "please", "will", "would", "you"];
const INFORM: &[&str] = &[
    "analyze",
    "compare",
    "describe",
    "explain",
    "how",
    "investigate",
    "research",
    "review",
    "status",
    "summarize",
    "what",
    "when",
    "where",
    "which",
    "who",
    "why",
];
const CHECK: &[&str] = &["check", "test", "verify"];
const CHANGE: &[&str] = &[
    "add",
    "build",
    "change",
    "create",
    "delete",
    "fix",
    "implement",
    "migrate",
    "move",
    "refactor",
    "remove",
    "rename",
    "replace",
    "update",
    "write",
];
const UNCHANGED: &[&str] = &[
    "change nothing",
    "do not change anything",
    "do not edit anything",
    "do not modify anything",
    "don't change anything",
    "don't edit anything",
    "don't modify anything",
    "without changing anything",
];
const MISSING_EVIDENCE: &str = "The analysis of the attached files does not show what the request asks for. Name the detail that is not visible and what would show it. Do not guess it.";
const ANALYSIS_CHARS: usize = 1_200;

impl Purpose {
    pub fn instruction(self) -> Option<&'static str> {
        match self {
            Self::Inform => Some(
                "The request above asks for information. Answer it from evidence and name what is missing. Leave files and other state unchanged unless the user asked for a change as well.",
            ),
            Self::Check => Some(
                "The request above asks for a check. Run it and report the observed result. Leave the code and the tests unchanged unless the user asked for a change as well.",
            ),
            Self::Change => None,
        }
    }

    fn named(value: &str) -> Option<Self> {
        match value {
            "information" => Some(Self::Inform),
            "check" => Some(Self::Check),
            "change" => Some(Self::Change),
            _ => None,
        }
    }
}

pub fn read(request: &str) -> Reading {
    let request = request.to_lowercase();
    if UNCHANGED.iter().any(|phrase| request.contains(phrase)) {
        return Reading::Clear(Purpose::Inform);
    }
    let words = request
        .split(|character: char| !character.is_alphanumeric() && character != '\'')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let polite = words
        .iter()
        .take_while(|word| POLITE.contains(word))
        .count();
    let Some(first) = words.get(polite) else {
        return Reading::Unmarked;
    };
    let asks = INFORM.contains(first) || polite == 0 && request.trim_end().ends_with('?');
    let checks = CHECK.contains(first);
    let changes = words.iter().any(|word| CHANGE.contains(word));
    match (asks, checks, changes) {
        (true, _, false) => Reading::Clear(Purpose::Inform),
        (false, true, false) => Reading::Clear(Purpose::Check),
        (false, false, true) => Reading::Clear(Purpose::Change),
        (false, false, false) => Reading::Unmarked,
        _ => Reading::Mixed,
    }
}

pub async fn instruction(
    messages: &[session_message::Info],
    session: &session::Id,
    engine: Option<&DecisionEngine>,
    analyses: Option<&BTreeMap<String, String>>,
) -> Option<String> {
    let start = messages
        .iter()
        .rposition(|message| matches!(message, session_message::Info::User(_)))?;
    if messages[start..]
        .iter()
        .any(|message| matches!(message, session_message::Info::Assistant(_)))
    {
        return None;
    }
    let session_message::Info::User(user) = &messages[start] else {
        return None;
    };
    let request = crate::session::shared_context::task_text(&user.text, user.metadata.as_ref())
        .to_utf8()
        .ok()?;
    let purpose = async {
        match read(&request) {
            Reading::Clear(purpose) => Some(purpose),
            Reading::Unmarked => None,
            Reading::Mixed => {
                Purpose::named(&workflows::classify_request(engine?, session, &request).await?)
            }
        }
    };
    let evidence = async {
        let seen = user
            .files
            .iter()
            .flatten()
            .filter_map(|file| analyses?.get(&file.content.digest.0.to_utf8().ok()?))
            .filter(|analysis| !image_analyzer::failed(analysis))
            .map(|analysis| analysis.chars().take(ANALYSIS_CHARS).collect())
            .collect::<Vec<String>>();
        if seen.is_empty() || request.trim().is_empty() {
            return None;
        }
        workflows::lacks_evidence(engine?, session, &request, &seen)
            .await
            .then_some(MISSING_EVIDENCE)
    };
    let (purpose, evidence) = futures_util::join!(purpose, evidence);
    let lines = purpose
        .and_then(Purpose::instruction)
        .into_iter()
        .chain(evidence)
        .collect::<Vec<_>>();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::{Purpose, Reading, read};

    #[test]
    fn plain_requests_are_read_without_a_model_and_mixed_ones_stay_open() {
        for (request, reading) in [
            (
                "Why does the login page reload?",
                Reading::Clear(Purpose::Inform),
            ),
            (
                "Explain how to fix it and don't change anything",
                Reading::Clear(Purpose::Inform),
            ),
            ("Verify the parser", Reading::Clear(Purpose::Check)),
            ("Rename the parser", Reading::Clear(Purpose::Change)),
            (
                "Fix it, but do not change the tests",
                Reading::Clear(Purpose::Change),
            ),
            ("Can you fix the login?", Reading::Clear(Purpose::Change)),
            ("What should I update here?", Reading::Mixed),
            ("Test the parser and fix what fails", Reading::Mixed),
            ("Go ahead with what you proposed", Reading::Unmarked),
            ("ok", Reading::Unmarked),
        ] {
            assert_eq!(read(request), reading, "{request}");
        }
    }
}
