use super::{output, verification};
use ycoding_schema::{JsonValue, parse_json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Commit,
    Merge,
    Push,
    Publish,
    Deploy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Receipt {
    action: Action,
    target: Option<String>,
    confirmed: bool,
    readback: bool,
}

fn version(word: &str) -> Option<&str> {
    let word = word.trim_matches(['`', '*', '"', '\'', '.', ',', ')', '(']);
    let number = word.strip_prefix('v').unwrap_or(word);
    (number.starts_with(|c: char| c.is_ascii_digit()) && number.contains('.')).then_some(word)
}

fn published(message: &str, tag: &str) -> bool {
    let Ok(value) = parse_json(message.trim()) else {
        return false;
    };
    let Some(JsonValue::String(actual)) = verification::field(&value, "tagName") else {
        return false;
    };
    actual.as_str() == Some(tag)
        && verification::field(&value, "isDraft") == Some(&JsonValue::Bool(false))
}

pub(super) fn receipts(call: &JsonValue) -> impl Iterator<Item = Receipt> {
    verification::shell_commands(call).filter_map(move |cmd| {
        if cmd.contains(['$', '`', '\\', '<', '>']) {
            return None;
        }
        let mut words = verification::command_words(cmd);
        let program = words.next()?.rsplit('/').next()?;
        let args: Vec<_> = words.map(|w| w.trim_matches(['\'', '"'])).collect();
        let message = output(call).unwrap_or_default().trim();
        let mut confirmed = verification::passed(call) && !message.is_empty();
        let mut readback = false;
        let (action, target) = match (program, args.as_slice()) {
            ("git", ["commit", ..]) => (Action::Commit, None),
            ("git", ["merge", ..]) if !args.contains(&"--squash") => (Action::Merge, None),
            ("git", ["push", rest @ ..]) => {
                let dest = rest.iter().filter(|w| !w.starts_with('-')).nth(1).map(|r| {
                    let reference = r.rsplit(':').next().unwrap_or(r);
                    reference.strip_prefix("refs/heads/").unwrap_or(reference)
                });
                (Action::Push, dest)
            }
            ("gh", ["pr", "merge", ..]) => (Action::Merge, None),
            ("gh", ["release", "create", tag, ..]) if !tag.starts_with('-') => {
                (Action::Publish, Some(*tag))
            }
            (
                "gh",
                [
                    "release",
                    "view",
                    tag,
                    "--json",
                    "tagName,isDraft" | "isDraft,tagName",
                ],
            ) => {
                readback = true;
                confirmed &= published(message, tag);
                (Action::Publish, Some(*tag))
            }
            ("wrangler", ["deploy", ..]) | ("vercel", ["deploy", ..]) => (Action::Deploy, None),
            _ => return None,
        };
        if args.iter().any(|word| {
            matches!(
                word.split('=').next(),
                Some(
                    "--dry-run"
                        | "--help"
                        | "-h"
                        | "--version"
                        | "--auto"
                        | "--abort"
                        | "--quit"
                        | "--no-commit"
                        | "--delete"
                        | "-d"
                        | "--draft"
                        | "-D"
                        | "--disable-auto"
                )
            ) || word.starts_with(':')
                || (word.starts_with('-')
                    && !word.starts_with("--")
                    && word.contains('n')
                    && action != Action::Commit)
        }) {
            return None;
        }
        confirmed &= !message.lines().any(|line| {
            matches!(
                line.trim(),
                "Already up to date." | "Already up-to-date." | "Everything up-to-date"
            )
        });
        Some(Receipt {
            action,
            target: target.map(str::to_owned),
            confirmed,
            readback,
        })
    })
}

fn unverified(phrase: &str, receipts: &[Receipt]) -> bool {
    let mut tokens = phrase
        .split_whitespace()
        .map(|word| word.trim_matches(['.', '*', '`', ',']));
    let Some(first) = tokens.next() else {
        return false;
    };
    let first = first.to_ascii_lowercase();
    let rest: Vec<_> = tokens.collect();
    let has = |cues: &[&str]| {
        rest.iter()
            .any(|word| cues.iter().any(|cue| word.eq_ignore_ascii_case(cue)))
    };
    let tag = rest.iter().find_map(|word| version(word));
    let status = first == "release"
        && tag.is_some()
        && has(&["published", "released"])
        && has(&["is", "was", "been"]);
    if has(&[
        "unverified",
        "previously",
        "not",
        "never",
        "unknown",
        "unconfirmed",
        "example",
    ]) {
        return false;
    }
    let git = rest.is_empty()
        || has(&[
            "it",
            "them",
            "this",
            "work",
            "branch",
            "branches",
            "changes",
            "change",
            "changeset",
            "patch",
            "patches",
            "pr",
            "pull",
            "fix",
            "fixes",
            "commit",
            "commits",
            "code",
            "feature",
            "files",
            "into",
            "main",
            "head",
            "origin",
            "upstream",
        ])
        || rest
            .iter()
            .any(|word| word.starts_with('#') || word.contains('/'));
    let (action, target) = match first.as_str() {
        "committed" if git => (Action::Commit, None),
        "merged" if git => (Action::Merge, None),
        "pushed" if git => {
            let target = rest
                .windows(2)
                .find(|w| w[0].eq_ignore_ascii_case("to"))
                .map(|w| w[1]);
            (Action::Push, target)
        }
        "published" | "released"
            if tag.is_some()
                || rest.is_empty()
                || has(&["release", "version", "package", "build"]) =>
        {
            (Action::Publish, tag)
        }
        "release" if status => (Action::Publish, tag),
        "deployed" => (Action::Deploy, None),
        _ => return false,
    };
    for receipt in receipts
        .iter()
        .rev()
        .filter(|r| r.action == action && target.is_none_or(|t| r.target.as_deref() == Some(t)))
    {
        if !receipt.confirmed || status || !receipt.readback {
            return !receipt.confirmed;
        }
    }
    true
}

pub(super) fn unsupported(line: &str, receipts: &[Receipt]) -> bool {
    line.split(". ")
        .flat_map(|s| s.split([';', '!', ':']))
        .any(|sentence| {
            let sentence = sentence.trim_start_matches([' ', '\t', '*', '-', '#']);
            if sentence.starts_with(['`', '"', '\'']) || sentence.contains('?') {
                return false;
            }
            let first = sentence.split_whitespace().next().unwrap_or_default();
            let phrase = match first.trim_matches('*').to_ascii_lowercase().as_str() {
                "i" | "we" | "i've" | "we've" => {
                    let rest = sentence[first.len()..].trim_start();
                    rest.strip_prefix("have ").unwrap_or(rest)
                }
                "the" => sentence[first.len()..].trim_start(),
                _ => sentence,
            };
            let prefix = phrase
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_matches('*')
                .to_ascii_lowercase();
            matches!(
                prefix.as_str(),
                "built"
                    | "tested"
                    | "committed"
                    | "pushed"
                    | "merged"
                    | "deployed"
                    | "published"
                    | "released"
                    | "release"
            ) && phrase
                .split(" and ")
                .flat_map(|part| part.split(", "))
                .any(|part| unverified(part.strip_prefix("then ").unwrap_or(part), receipts))
        })
}
