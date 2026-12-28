use super::{Goal, GoalFailure};
use crate::{
    job,
    session::{completion, family, review_fold},
};
use std::ops::Bound;
use ycoding_schema::{DomainEncode, JsonValue, LosslessString, session, session_message};
use ycoding_store::{Client, IndexOrder, session::Message};

pub fn required_checks(objective: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut plain = String::new();
    let mut rest = objective;
    while let Some(start) = rest.find('`') {
        plain.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('`').filter(|end| !after[..*end].contains('\n')) else {
            plain.push('`');
            rest = after;
            continue;
        };
        let command = normalize(&after[..end]);
        if command.contains(' ') || script(&command) {
            commands.push(command);
        }
        plain.push(' ');
        rest = &after[end + 1..];
    }
    plain.push_str(rest);
    let bytes = plain.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] == b'.' && (cursor == 0 || !path_byte(bytes[cursor - 1])) {
            let end = bytes[cursor..]
                .iter()
                .position(|byte| !path_byte(*byte))
                .map_or(bytes.len(), |length| cursor + length);
            let candidate = plain[cursor..end].trim_end_matches('.');
            if script(candidate) {
                commands.push(candidate.to_owned());
            }
            cursor = end.max(cursor + 1);
        } else {
            cursor += 1;
        }
    }
    let mut unique = Vec::new();
    for command in commands {
        if !unique.contains(&command) {
            unique.push(command);
        }
    }
    unique
}

fn path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'/' | b'-')
}
fn script(path: &str) -> bool {
    (path.starts_with("./") || path.starts_with("../"))
        && path.bytes().all(path_byte)
        && [".sh", ".bash", ".zsh", ".ps1", ".cmd", ".bat"]
            .iter()
            .any(|suffix| path.ends_with(suffix))
}
fn normalize(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&key.into()),
        _ => None,
    }
}
fn string<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match field(value, key)? {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}
fn content(value: &JsonValue) -> &[JsonValue] {
    match field(value, "content") {
        Some(JsonValue::Array(parts)) => parts,
        _ => &[],
    }
}
fn status(part: &JsonValue) -> Option<&str> {
    string(field(part, "state")?, "status")
}
fn settled_at(part: &JsonValue) -> Option<f64> {
    let time = field(part, "time")?;
    match field(time, "completed").or_else(|| field(time, "created")) {
        Some(JsonValue::Number(time)) => Some(*time),
        _ => None,
    }
}
fn work(part: &JsonValue) -> bool {
    string(part, "type") == Some("tool") && string(part, "name").is_some_and(|name| name != "goal")
}
fn unsettled(part: &JsonValue) -> bool {
    matches!(status(part), Some("streaming" | "running"))
}
pub(crate) fn calls(part: &JsonValue) -> Vec<JsonValue> {
    if string(part, "type") != Some("tool") {
        return Vec::new();
    }
    let Some(state) = field(part, "state") else {
        return Vec::new();
    };
    let executed = field(part, "executed") == Some(&JsonValue::Bool(true));
    if string(part, "name") == Some("execute") {
        return field(state, "structured")
            .and_then(|structured| field(structured, "toolCalls"))
            .and_then(|value| match value {
                JsonValue::Array(calls) => Some(
                    calls
                        .iter()
                        .cloned()
                        .map(|mut call| {
                            if executed && let JsonValue::Object(map) = &mut call {
                                map.insert("executed".into(), JsonValue::Bool(true));
                            }
                            call
                        })
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default();
    }
    let mut state = match state {
        JsonValue::Object(state) => state.clone(),
        _ => return Vec::new(),
    };
    if let Some(name) = field(part, "name") {
        state.insert("name".into(), name.clone());
    }
    if executed {
        state.insert("executed".into(), JsonValue::Bool(true));
    }
    vec![JsonValue::Object(state)]
}
pub(crate) fn local_shell(call: &JsonValue) -> bool {
    string(call, "name") == Some("shell") && field(call, "executed") != Some(&JsonValue::Bool(true))
}
pub(crate) fn change(call: &JsonValue) -> bool {
    string(call, "status") == Some("completed")
        && matches!(string(call, "name"), Some("edit" | "write" | "patch"))
}

fn rows(client: &Client, owner: &session::Id) -> Result<Vec<Message>, ycoding_store::Error> {
    let snapshot = client.snapshot()?;
    let family = family::members(
        &mut family::Reader::Snapshot(&snapshot),
        owner.as_lossless(),
    )?;
    let mut rows = Vec::new();
    for member in family {
        let mut after = None;
        loop {
            let page = ycoding_store::session::messages(
                &snapshot,
                &member,
                Bound::Unbounded,
                Bound::Unbounded,
                IndexOrder::Ascending,
                after.as_ref(),
                128,
            )?;
            if page.is_empty() {
                break;
            }
            after = page.last().map(|row| row.cursor.clone());
            rows.extend(page.into_iter().map(|row| row.record));
        }
    }
    Ok(rows)
}

pub(crate) struct Gate {
    pub refusal: Option<Refusal>,
    pub open_reviews: usize,
    pub fence: review_fold::Fence,
}

pub(crate) struct Refusal {
    pub reason: String,
    pub detail: String,
    pub charged: bool,
}

pub(crate) fn completion_gate(
    client: &Client,
    jobs: &job::Jobs,
    active: &[session::Id],
    owner: &session::Id,
    goal: &Goal,
) -> Result<Gate, ycoding_store::Error> {
    let snapshot = client.snapshot()?;
    let (open_reviews, fence) = review_fold::family_open(&snapshot, owner.as_lossless())?;
    let gate = |refusal| Gate {
        refusal,
        open_reviews,
        fence,
    };
    let charged = |(reason, detail)| {
        Some(Refusal {
            reason,
            detail,
            charged: true,
        })
    };
    if let Some(failure) = &goal.failure {
        return Ok(gate(charged(failure_rejection(failure))));
    }
    if let Some(open) = goal.rework_open.as_deref().filter(|open| !open.is_empty()) {
        return Ok(gate(charged((
            format!(
                "Goal cannot complete: open rework {} is unresolved.",
                open.iter()
                    .map(|item| readable(&item.unit))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "Resolve each unit with goal rework state resolved and evidence after its check passes."
                .into(),
        ))));
    }
    let objective = readable(goal.raw_text.as_ref().unwrap_or(&goal.text));
    if let Some(rejection) = check_rejection(client, owner, &objective)? {
        return Ok(gate(charged(rejection)));
    }
    if let Some(rejection) = change_rejection(client, owner)? {
        return Ok(gate(charged(rejection)));
    }
    let waiting = |reason: &str, detail: &str| {
        Some(Refusal {
            reason: reason.into(),
            detail: detail.into(),
            charged: false,
        })
    };
    if completion::running_work(&snapshot, jobs, owner, active)? {
        return Ok(gate(waiting(
            "Goal cannot complete while a subagent or background shell in this Session family is still running.",
            "Wait for it to finish or stop it.",
        )));
    }
    if open_reviews > 0 {
        return Ok(gate(waiting(
            "Goal cannot complete while family reviews remain open",
            "Answer or dismiss them in Review.",
        )));
    }
    Ok(gate(None))
}

fn readable(value: &LosslessString) -> String {
    String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>())
}

fn failure_rejection(failure: &GoalFailure) -> (String, String) {
    let unit = readable(&failure.unit);
    let clears = match unit.strip_prefix("tool/") {
        Some(tool) => format!("a successful {tool} call in this Session or a clean iteration"),
        None => "a successful model step in this Session or a clean iteration".into(),
    };
    (
        format!(
            "Goal cannot complete: failure {} (class {}, unit {}) stopped this Session's own iteration and is unresolved.",
            readable(&failure.fingerprint),
            readable(&failure.class),
            unit
        ),
        format!(
            "{} occurrence{}. It clears after {clears}.",
            failure.count,
            if failure.count == 1 { "" } else { "s" }
        ),
    )
}

fn check_rejection(
    client: &Client,
    owner: &session::Id,
    objective: &str,
) -> Result<Option<(String, String)>, ycoding_store::Error> {
    let checks = required_checks(objective);
    if checks.is_empty() {
        return Ok(None);
    }
    let calls = settled_calls(client, owner)?;
    let Some(last_change) = calls.iter().rposition(|(_, call)| change(call)) else {
        return Ok(None);
    };
    let mut unmet = Vec::new();
    for check in checks {
        let latest = calls.iter().rposition(|(_, call)| ran_check(call, &check));
        let state = match latest {
            None => Some("is unrun"),
            Some(index) if index < last_change => Some("is stale since the latest edit"),
            Some(index) if !passed(&calls[index].1) => Some("is failing"),
            Some(_) => None,
        };
        if let Some(state) = state {
            unmet.push((check, state));
        }
    }
    if unmet.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        format!(
            "Goal cannot complete: {}.",
            unmet
                .iter()
                .map(|(check, state)| format!("Required check {check} {state}"))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        format!(
            "Rerun {}. Only a passing run after the latest edit, in this Session or one of its descendant Sessions, clears it.",
            unmet
                .iter()
                .map(|(check, _)| check.as_str())
                .collect::<Vec<_>>()
                .join(" and ")
        ),
    )))
}

fn change_rejection(
    client: &Client,
    owner: &session::Id,
) -> Result<Option<(String, String)>, ycoding_store::Error> {
    let calls = settled_calls(client, owner)?;
    let Some(last_change) = calls.iter().rposition(|(_, call)| change(call)) else {
        return Ok(None);
    };
    if calls[last_change..]
        .iter()
        .any(|(_, call)| local_shell(call) && passed(call))
    {
        return Ok(None);
    }
    Ok(Some((
        "Goal cannot complete: the latest completed edit, write or patch in this Session or a descendant Session has no passing shell run after it.".into(),
        "Run the checks that verify the change. Only a shell run after the latest edit that exits 0 without a timeout or memory-limit stop clears it.".into(),
    )))
}

fn settled_calls(
    client: &Client,
    owner: &session::Id,
) -> Result<Vec<(f64, JsonValue)>, ycoding_store::Error> {
    let mut calls = rows(client, owner)?
        .into_iter()
        .filter(|row| row.type_.as_str() == Some("assistant"))
        .flat_map(|row| {
            content(&row.data)
                .iter()
                .flat_map(|part| {
                    calls(part)
                        .into_iter()
                        .map(|call| (settled_at(part).unwrap_or(row.time_created as f64), call))
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    calls.sort_by(|left, right| left.0.total_cmp(&right.0));
    Ok(calls)
}

pub(crate) fn ran_check(call: &JsonValue, check: &str) -> bool {
    local_shell(call)
        && matches!(string(call, "status"), Some("completed" | "error"))
        && field(call, "input")
            .and_then(|input| string(input, "command"))
            .is_some_and(|command| runs(command, check))
}

fn runs(command: &str, check: &str) -> bool {
    let command = command.trim();
    normalize(command) == check
        || segments(command)
            .iter()
            .any(|part| command_matches(part, check) && (!test_check(check) || test_check(part)))
}

fn segments(command: &str) -> Vec<&str> {
    let command = command.trim_end_matches(';').trim_end();
    let mut quote = None;
    let mut escaped = false;
    let mut start = 0;
    let mut commands = Vec::new();
    for (i, ch) in command.char_indices() {
        if i < start {
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(close) = quote {
            if close == ch {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"' | '`') {
            quote = Some(ch);
        } else if ch == '#' && (i == start || command[..i].ends_with(char::is_whitespace)) {
            if command[i..].contains('\n') {
                return Vec::new();
            }
            commands.push(&command[start..i]);
            return commands;
        } else if command[i..].starts_with("||") || command[i..].starts_with("<<") {
            return Vec::new();
        } else if command[i..].starts_with("&&") || matches!(ch, ';' | '\n' | '&' | '|') {
            let part = &command[start..i];
            if matches!(
                part.split_whitespace().next(),
                Some("exit" | "return" | "exec")
            ) {
                return Vec::new();
            }
            if command[i..].starts_with("&&") {
                commands.push(part);
                start = i + 2;
            } else {
                commands.clear();
                start = i + 1;
            }
        }
    }
    if quote.is_some() || escaped {
        return Vec::new();
    }
    commands.push(&command[start..]);
    commands
}

pub(crate) fn command_words(command: &str) -> impl Iterator<Item = &str> {
    let mut parts = command.split_whitespace().peekable();
    while parts.peek().is_some_and(|word| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    }) {
        parts.next();
    }
    parts
}

fn command_matches(command: &str, check: &str) -> bool {
    let mut parts = command_words(command);
    let Some(first) = parts.next() else {
        return false;
    };
    if script(check) {
        let path = if matches!(
            first.rsplit('/').next(),
            Some("sh" | "bash" | "zsh" | "pwsh" | "powershell" | "cmd")
        ) {
            parts
                .find(|word| !matches!(*word, "-e" | "-u" | "-eu" | "-x" | "--" | "-File" | "/c"))
                .unwrap_or_default()
        } else {
            first
        };
        let path = path.trim_matches(['\'', '"']);
        return path == check || check.strip_prefix("./") == Some(path);
    }
    let mut actual = std::iter::once(first).chain(parts);
    check
        .split_whitespace()
        .all(|word| actual.next() == Some(word))
}

pub(crate) fn shell_commands(call: &JsonValue) -> impl Iterator<Item = &str> {
    let command =
        if local_shell(call) && matches!(string(call, "status"), Some("completed" | "error")) {
            field(call, "input").and_then(|input| string(input, "command"))
        } else {
            None
        };
    command
        .into_iter()
        .flat_map(|cmd| segments(cmd.trim()))
        .map(str::trim)
}

pub(crate) fn test_commands(call: &JsonValue) -> Vec<&str> {
    shell_commands(call)
        .filter(|part| test_check(part))
        .collect()
}

fn test_check(part: &str) -> bool {
    let mut words = command_words(part);
    let Some(executable) = words.next() else {
        return false;
    };
    let name = executable.rsplit('/').next().unwrap_or(executable);
    let args = words.collect::<Vec<_>>();
    if args.iter().any(|arg| {
        matches!(
            *arg,
            "--no-run"
                | "--list"
                | "--list-tests"
                | "--collect-only"
                | "--co"
                | "--help"
                | "-h"
                | "--version"
                | "--dry-run"
                | "--skipTests"
                | "-DskipTests"
        )
    }) {
        return false;
    }
    match name {
        "cargo" => matches!(args.as_slice(), ["test" | "t", ..] | ["nextest", "run", ..]),
        "npm" | "pnpm" | "yarn" | "bun" => {
            matches!(args.as_slice(), ["test" | "t", ..] | ["run", "test", ..])
        }
        "go" | "deno" | "dotnet" | "mvn" | "gradle" | "gradlew" | "make" => {
            args.first() == Some(&"test")
        }
        "node" => args.first() == Some(&"--test"),
        "python" | "python3" | "py" => {
            matches!(args.as_slice(), ["-m", "pytest" | "unittest", ..])
        }
        "pytest" | "py.test" | "jest" | "vitest" | "ctest" | "rspec" => true,
        "npx" => matches!(
            args.as_slice(),
            ["jest" | "vitest", ..] | ["playwright", "test", ..]
        ),
        "sh" | "zsh" | "bash" | "pwsh" => args.first().is_some_and(|path| test_script(path)),
        _ => test_script(executable),
    }
}

fn test_script(command: &str) -> bool {
    script(command)
        && command.rsplit('/').next().is_some_and(|name| {
            matches!(
                name.split('.').next(),
                Some("test" | "tests" | "verify" | "check" | "run-tests")
            )
        })
}

pub(crate) fn passed(call: &JsonValue) -> bool {
    let Some(structured) = field(call, "structured") else {
        return false;
    };
    string(call, "status") == Some("completed")
        && field(structured, "exit") == Some(&JsonValue::Number(0.0))
        && field(structured, "timeout") != Some(&JsonValue::Bool(true))
        && field(structured, "memoryLimit") != Some(&JsonValue::Bool(true))
}

pub(crate) fn repeats_rejection(
    client: &Client,
    owner: &session::Id,
    reason: &str,
) -> Result<bool, ycoding_store::Error> {
    let rows = rows(client, owner)?;
    let parts = rows
        .iter()
        .filter(|row| row.session_id == *owner.as_lossless())
        .flat_map(|row| content(&row.data).iter().map(move |part| (row.seq, part)))
        .collect::<Vec<_>>();
    let Some((sequence, previous)) = parts.iter().rev().find(|(_, part)| {
        let action = field(part, "state").and_then(|state| field(state, "input"));
        string(part, "name") == Some("goal")
            && status(part) == Some("error")
            && action.is_some_and(|input| {
                string(input, "action") == Some("complete")
                    || (string(input, "action") == Some("update")
                        && string(input, "status") == Some("completed"))
            })
    }) else {
        return Ok(false);
    };
    if !field(previous, "state")
        .and_then(|state| field(state, "error"))
        .and_then(|error| string(error, "message"))
        .is_some_and(|message| message.lines().any(|line| line == reason))
    {
        return Ok(false);
    }
    let since = settled_at(previous).unwrap_or(0.0);
    let owner_work = rows.iter().any(|row| {
        row.session_id == *owner.as_lossless()
            && row.seq > *sequence
            && row.type_.as_str() == Some("shell")
    }) || parts
        .iter()
        .any(|(seq, part)| work(part) && (*seq >= *sequence || unsettled(part)));
    let descendant_work = rows
        .iter()
        .filter(|row| row.session_id != *owner.as_lossless())
        .any(|row| {
            row.time_created as f64 > since
                || (row.type_.as_str() == Some("assistant")
                    && !matches!(
                        field(&row.data, "time").and_then(|time| field(time, "completed")),
                        Some(JsonValue::Number(_))
                    ))
                || content(&row.data).iter().any(|part| {
                    work(part) && (unsettled(part) || settled_at(part).unwrap_or(0.0) > since)
                })
        });
    Ok(!owner_work && !descendant_work)
}

pub fn verification(messages: &[session_message::Info]) -> &'static str {
    let calls = messages
        .iter()
        .filter_map(|message| match message {
            session_message::Info::Assistant(assistant) => Some(assistant),
            _ => None,
        })
        .flat_map(|assistant| {
            assistant
                .content
                .iter()
                .flat_map(|part| calls(&part.encode()))
        })
        .filter(|call| string(call, "status") == Some("completed"))
        .collect::<Vec<_>>();
    let Some(last) = calls.iter().rposition(|call| {
        change(call)
            || (string(call, "name") == Some("goal")
                && field(call, "input").is_some_and(|input| {
                    string(input, "action") == Some("rework")
                        && string(input, "state") == Some("opened")
                }))
    }) else {
        return "Verification: no file changes recorded in recent history.";
    };
    if calls
        .iter()
        .rposition(local_shell)
        .is_some_and(|index| index > last)
    {
        "Verification: a check ran after the latest file change; confirm it passed before completion."
    } else {
        "Verification: files changed or rework opened after the latest check; the next step must run the checks that verify them."
    }
}

#[cfg(test)]
mod tests {
    use super::verification;
    use ycoding_schema::{DomainDecode, parse_json, session_message};

    fn assistant(parts: &str) -> session_message::Info {
        session_message::Info::decode(
            &parse_json(&format!(
                r#"{{"id":"msg_1","type":"assistant","time":{{"created":1}},"agent":"build","model":{{"providerID":"antigravity","id":"gemini-4-neon"}},"content":[{parts}]}}"#
            ))
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn provider_executed_shell_does_not_satisfy_goal_verification() {
        let edit = r#"{"type":"tool","id":"call_edit","name":"edit","time":{"created":1,"completed":2},"state":{"status":"completed","input":{},"structured":{},"content":[]}}"#;
        let provider_shell = r#"{"type":"tool","id":"call_shell_remote","name":"shell","executed":true,"time":{"created":3,"completed":4},"state":{"status":"completed","input":{"command":"cargo test"},"structured":{"exit":0},"content":[]}}"#;
        let local_shell = r#"{"type":"tool","id":"call_shell_local","name":"shell","time":{"created":5,"completed":6},"state":{"status":"completed","input":{"command":"cargo test"},"structured":{"exit":0},"content":[]}}"#;

        assert_eq!(
            verification(&[assistant(&format!("{edit},{provider_shell}"))]),
            "Verification: files changed or rework opened after the latest check; the next step must run the checks that verify them."
        );
        assert_eq!(
            verification(&[assistant(&format!("{edit},{provider_shell},{local_shell}"))]),
            "Verification: a check ran after the latest file change; confirm it passed before completion."
        );
    }
}
