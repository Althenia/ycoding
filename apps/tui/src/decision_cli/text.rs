use super::{command::Options, shell_command};
use serde_json::Value;

pub(super) fn line(value: &str) -> String {
    sanitize(value, false)
}
fn block(value: &str) -> String {
    sanitize(value, true)
}
fn sanitize(value: &str, multiline: bool) -> String {
    value
        .chars()
        .map(|c| {
            if matches!(c, '\0'..='\x1f' | '\x7f') && !(multiline && matches!(c, '\t' | '\n')) {
                ' '
            } else {
                c
            }
        })
        .collect()
}
fn field<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}
fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value[name]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}
fn join(values: &[Value]) -> String {
    values
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn decision(item: &Value) -> crate::decision_cli::Result<String> {
    let kind = super::native::string(item, "kind")?;
    let id = super::native::string(item, "id")?;
    let session = super::native::string(item, "sessionID")?;
    let title = line(super::native::string(item, "sessionTitle")?);
    let summary = line(super::native::string(item, "summary")?);
    Ok(format!(
        "{kind} {id} in \"{title}\" ({session}): {summary}\n{}",
        super::choices(item, true)?.trim_end()
    ))
}

fn decision_lines(value: &Value) -> Vec<String> {
    let mut lines: Vec<_> = list(value, "decisions")
        .iter()
        .filter_map(|item| decision(item).ok())
        .collect();
    lines.extend(list(value,"oversized").iter().map(|item| format!("{} {} in {} is too large to print here; run ycoding decision list --json for its decide commands.", item["kind"].as_str().unwrap_or_default(), item["id"].as_str().unwrap_or_default(), item["sessionID"].as_str().unwrap_or_default())));
    if let Some(omitted) = value["omitted"].as_u64() {
        lines.push(format!(
            "{omitted} more decisions omitted; run ycoding decision list."
        ));
    }
    lines
}

pub(super) fn watch(options: &Options, title: &str, value: &Value) -> String {
    let session = format!("Session \"{}\" ({})", line(title), options.id);
    let resume = shell_command(
        &list(value, "resume")
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>(),
    );
    let mut lines = Vec::new();
    match field(value, "outcome") {
        "family" => {
            lines.push(format!("Family work changed in {session}."));
            lines.extend(work(&value["work"], true));
            lines.push(format!("Resume: {resume}"));
        }
        "decision" => {
            lines.push(format!("Pending decision in {session}. A listed item can settle by its own mode or appear twice while it moves to the review box; each decide command rechecks it."));
            lines.extend(decision_lines(value));
            lines.push(format!("Resume after deciding: {resume}"));
        }
        "settled" => {
            let execution = &value["execution"];
            let status = field(execution, "status");
            let inputs = join(list(execution, "inputIDs"));
            lines.push(match status {
                "rejected" => format!("Input rejected in {session}."),
                "unknown" => format!("The execution that ran input {inputs} in {session} has ended, but its retained history no longer proves the result. Read message.list; do not treat it as succeeded."),
                _ => format!("Execution {status} in {session}."),
            });
            if status != "unknown" && !inputs.is_empty() {
                lines.push(format!("Inputs: {inputs}"));
            }
            for (key, label) in [
                ("startedAt", "Started"),
                ("settledAt", "Settled"),
                ("reason", "Reason"),
            ] {
                if let Some(value) = execution[key].as_str() {
                    lines.push(format!("{label}: {}", line(value)));
                }
            }
            if let Some(failure) = execution.get("error") {
                lines.push(format!(
                    "Error: {}: {}",
                    line(field(failure, "type")),
                    line(field(failure, "message"))
                ));
            }
            lines.extend(work(&value["work"], options.family));
            if let Some(response) = execution["response"].as_str() {
                lines.extend(["Response:".into(), block(response)]);
            }
            if execution["truncated"] == true {
                lines.push("[Response truncated to 4000 characters.]".into());
            }
            lines.push(format!("Watch the next transition: {resume}"));
        }
        _ => {
            let progress = &value["progress"];
            let mut since = progress["startedAt"]
                .as_str()
                .map(|value| format!(" since {value}"))
                .unwrap_or_default();
            if let Some(calls) = progress["toolCalls"].as_u64() {
                since.push_str(&format!("; {calls} tool calls"));
            }
            let mut state = match field(progress, "state") {
                "idle" => "idle".to_owned(),
                "running" => format!("running{since}"),
                _ if value["assessment"] == "unavailable" => format!(
                    "unconfirmed; the Session state could not be assessed before the deadline, so whether it is executing is unknown{}",
                    if progress.get("toolCalls").is_some() {
                        format!("; retained history shows an open execution{since}")
                    } else {
                        String::new()
                    }
                ),
                _ => format!(
                    "unconfirmed; retained history shows an open execution{since}, but the connected service does not report it active"
                ),
            };
            if let Some(input) = &options.input {
                state.push_str(&format!("; input {input} {}", field(progress, "input")));
            }
            lines.extend([
                format!(
                    "No pending decision or settlement in {session} within {}s.",
                    options.timeout.as_secs()
                ),
                format!("State: {state}"),
            ]);
            if let Some(latest) = progress["latest"].as_str() {
                lines.push(format!("Latest: {}", line(latest)));
            }
            lines.extend(work(&value["work"], options.family));
            lines.push(format!("Resume: {resume}"));
        }
    }
    lines.join("\n")
}

fn work(value: &Value, family: bool) -> Vec<String> {
    let tasks = list(value, "tasks");
    let children = &value["children"];
    let n = |name: &str| children[name].as_u64().unwrap_or_default();
    let waiting = n("waiting");
    let todos = &value["todos"];
    let open = todos["open"].as_u64().unwrap_or_default();
    let receipt = value.get("receipt");
    let current = receipt.is_some_and(|receipt| receipt["current"] == true);
    let state = match field(value,"state") {
        "needs-decision" => format!("Work needs a decision before it can continue.{}", if !family && (waiting > 0 || tasks.iter().any(|task| task.get("questionID").is_some() || task.get("recoveryItemID").is_some())) { " Add --family to list child Session decisions." } else { "" }),
        "running" => "Work running: the Session, a descendant task, or a family shell is running.".into(),
        "supervising" => "Work supervising: an idle owner retains attached Project members; no user decision is pending.".into(),
        "lost" => "Work lost: the service restarted while work was active and did not resume it. Resume or cancel it explicitly.".into(),
        "background" => "Work continues in the background without a decision.".into(),
        "unconfirmed" => "Work unconfirmed: retained history shows an open execution that the connected service does not report as active; it may run in another service process or have ended without a terminal event.".into(),
        "completed" => "Work completed: an accepted completion receipt is current.".into(),
        "incomplete" => format!("Work not finished: {}{}.", if receipt.is_some() { "the completion receipt was superseded" } else { "no accepted completion receipt" }, if open != 0 { format!("; {open} open todo{}", if open == 1 {""} else {"s"}) } else { String::new() }),
        "idle" => "Work idle: nothing is running and no settlement was observed.".into(),
        _ => return vec!["Work not assessed: the Session state could not be read before the deadline.".into()],
    };
    let mut lines = vec![state];
    if let Some(receipt) = receipt {
        lines.push(format!(
            "Receipt: {} (seq {}) accepted input {} with message {}.{}",
            field(receipt, "id"),
            receipt["seq"],
            field(receipt, "inputID"),
            field(receipt, "assistantMessageID"),
            if current {
                ""
            } else {
                " A later input or execution superseded it."
            }
        ));
    }
    let id = field(todos, "sessionID");
    if open != 0 {
        lines.push(format!("Open todos in {id} ({open}):"));
        let items = list(todos, "items");
        lines.extend(items.iter().map(|item| {
            format!(
                "  [{}] {}",
                field(item, "status"),
                line(field(item, "content"))
            )
        }));
        if open > items.len() as u64 {
            lines.push(format!("  {} more not listed; run ycoding api server.session.session.todo.list --param sessionID={id}",open-items.len() as u64));
        }
    }
    if n("total") > 0 {
        lines.push(format!(
            "Child tasks: {} of {} active.",
            n("active"),
            n("total")
        ));
    }
    for task in tasks {
        let mut text = format!(
            "  {} {} revision {} (parent {}): {}",
            field(task, "sessionID"),
            field(task, "state"),
            task["revision"],
            field(task, "parentID"),
            line(field(task, "description"))
        );
        for (field, label) in [
            ("questionID", "question"),
            ("recoveryItemID", "recovery review"),
        ] {
            if let Some(value) = task[field].as_str() {
                text.push_str(&format!("; {label} {value}"));
            }
        }
        lines.push(text);
    }
    let subagents = if family {
        format!(
            "ycoding api session.subagent.list --param parentID=<parent-session-id> for each parent Session in the family, starting with {id}, and follow cursor.next"
        )
    } else {
        format!("ycoding api session.subagent.list --param parentID={id} and follow cursor.next")
    };
    if let Some(omitted) = value["omittedTasks"].as_u64() {
        let hidden = waiting.saturating_sub(
            tasks
                .iter()
                .filter(|task| task["state"] == "waiting")
                .count() as u64,
        );
        lines.push(format!(
            "  {omitted} more active child task{} not listed{}; run {subagents}.",
            if omitted == 1 { "" } else { "s" },
            if hidden > 0 {
                format!(" ({hidden} waiting on a decision)")
            } else {
                String::new()
            }
        ));
    }
    if let Some(omitted) = value["omittedParents"].as_u64() {
        lines.push(format!(
            "  Child tasks of {omitted} more family Session{} not read; run {subagents}.",
            if omitted == 1 { " was" } else { "s were" }
        ));
    }
    for (key, label) in [("running", "Running"), ("lost", "Lost")] {
        let ids = join(list(value, key));
        if !ids.is_empty() {
            lines.push(format!("{label}: {ids}"));
        }
    }
    if let Some(pending) = value["pending"].as_u64().filter(|value| *value > 0) {
        lines.push(format!("Pending inputs: {pending}"));
    }
    lines.extend(decision_lines(value));
    lines
}
