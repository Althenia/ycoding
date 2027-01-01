use crate::session::prompt_cache::canonical_json;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectEncoder,
    schema::NonNegativeInt,
    session_orchestration::{State, Task, TeamView},
    stringify_json,
};
use ycoding_store::{Error, session};

pub const TEAM_VIEW_BYTES: usize = 32 * 1024;
pub const TEAM_OBSERVATION_BYTES: usize = 8 * 1024;
pub(in crate::session) const MAX_OBSERVED_TERMINAL_CHILDREN: usize = 8;
const OBSERVED_TERMINAL_DESCRIPTION_CHARS: usize = 120;
const PREFIX: &str = "Internal orchestration context (JSON). Use it to coordinate work. Do not surface subagent status unless explicitly requested; report a failure only when it blocks the requested outcome:\n";
const SHELL_GUIDANCE: &str = "Use the latest shell inventory, not historical launch records, to tell which commands are still active. Do not relaunch an active command to recover its result. Background completion is delivered to the owning Session; continue independent work.\n";
const OMITTED_GUIDANCE: &str =
    "Omitted terminal children are counted by state; subagent_control list returns them.\n";
const RESTART_RECOVERY_QUESTION_PREFIX: &str =
    "The service restarted while these tool calls were running:";
const RESTART_RECOVERY_QUESTION_CUE: &str =
    "Await a Continue or Stop decision through the review box.";

pub(crate) fn is_restart_recovery_question_text(text: &LosslessString) -> bool {
    text.as_str().is_some_and(|text| {
        text.starts_with(RESTART_RECOVERY_QUESTION_PREFIX)
            && text.contains(RESTART_RECOVERY_QUESTION_CUE)
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    pub view: JsonValue,
    pub text: String,
}

pub fn is_terminal(state: &State) -> bool {
    matches!(
        state,
        State::Cancelled | State::Completed | State::Failed | State::Lost
    )
}

fn state_name(state: &State) -> &'static str {
    match state {
        State::Starting => "starting",
        State::Running => "running",
        State::Waiting => "waiting",
        State::Paused => "paused",
        State::Supervising => "supervising",
        State::Cancelling => "cancelling",
        State::Cancelled => "cancelled",
        State::Completed => "completed",
        State::Failed => "failed",
        State::Lost => "lost",
    }
}

pub fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub fn task_from_row(row: &session::Task) -> Result<Task, Error> {
    let progress = row
        .progress
        .as_ref()
        .zip(row.progress_time)
        .map(|(text, time)| {
            ObjectEncoder::new()
                .field("text", text)
                .field("time", &(time as f64))
                .finish()
        });
    let question = row
        .question_id
        .as_ref()
        .zip(row.question.as_ref())
        .zip(row.question_time)
        .map(|((id, text), time)| {
            ObjectEncoder::new()
                .field("id", id)
                .field("text", text)
                .optional(
                    "data",
                    &row.question_data.as_ref().map(|data| data.value().clone()),
                )
                .field("time", &(time as f64))
                .optional(
                    "deferred",
                    &is_restart_recovery_question_text(text).then_some(true),
                )
                .finish()
        });
    Task::decode(
        &ObjectEncoder::new()
            .field("sessionID", &row.session_id)
            .field("parentID", &row.parent_id)
            .field("description", &row.description)
            .field("agent", &row.agent)
            .field("model", row.model.value())
            .field("background", &(row.background != 0))
            .field("state", &row.state)
            .optional("progress", &progress)
            .optional("question", &question)
            .field("revision", &(row.revision as f64))
            .field(
                "time",
                &ObjectEncoder::new()
                    .field("created", &(row.time_created as f64))
                    .field("updated", &(row.time_updated as f64))
                    .finish(),
            )
            .finish(),
    )
    .map_err(|error| Error::Record(Box::new(error)))
}

pub fn render_team_view(tasks: &[Task], max_bytes: usize) -> Result<Rendered, Error> {
    let mut sorted = tasks.to_vec();
    sorted.sort_by(|left, right| {
        is_terminal(&left.state)
            .cmp(&is_terminal(&right.state))
            .then_with(|| right.time.updated.get().cmp(&left.time.updated.get()))
            .then_with(|| {
                left.session_id
                    .as_lossless()
                    .to_utf8()
                    .ok()
                    .cmp(&right.session_id.as_lossless().to_utf8().ok())
            })
    });
    let fit = |children: Vec<Task>, omitted: usize| -> Result<(JsonValue, String), Error> {
        let view = TeamView {
            children,
            omitted: NonNegativeInt::new(omitted as i64)
                .map_err(|error| Error::Record(Box::new(error)))?,
        }
        .encode();
        let text = format!("{PREFIX}{}", stringify_json(&view));
        Ok((view, text))
    };
    let mut children = Vec::new();
    for task in &sorted {
        let mut candidate = children.clone();
        candidate.push(task.clone());
        let omitted = sorted.len() - candidate.len();
        if fit(candidate, omitted)?.1.len() > max_bytes {
            break;
        }
        children.push(task.clone());
    }
    let omitted = sorted.len() - children.len();
    let (view, text) = fit(children, omitted)?;
    Ok(Rendered { view, text })
}

pub fn render_team_observation(tasks: &[Task], max_bytes: usize) -> Rendered {
    render_team_observation_with_shells(tasks, max_bytes, None)
}

fn render_team_observation_with_shells(
    tasks: &[Task],
    max_bytes: usize,
    shell_jobs: Option<&JsonValue>,
) -> Rendered {
    render_observation(tasks, max_bytes, shell_jobs, false)
}

pub(in crate::session) fn render_observation(
    tasks: &[Task],
    max_bytes: usize,
    shell_jobs: Option<&JsonValue>,
    partial: bool,
) -> Rendered {
    let mut active = Vec::new();
    let mut terminal = Vec::new();
    for task in tasks {
        if is_terminal(&task.state) {
            terminal.push(observed_terminal(task));
        } else {
            active.push(observed(task));
        }
    }
    active.sort_by(|left, right| {
        right
            .has_question
            .cmp(&left.has_question)
            .then_with(|| left.id.cmp(&right.id))
    });
    terminal.sort_by(|left, right| {
        right
            .updated
            .cmp(&left.updated)
            .then_with(|| left.id.cmp(&right.id))
    });
    let omitted_by_state = |included: usize| -> std::collections::BTreeMap<&'static str, usize> {
        let mut counts = std::collections::BTreeMap::new();
        for task in active.iter().chain(terminal.iter()).skip(included) {
            *counts.entry(state_name(&task.state)).or_insert(0) += 1;
        }
        counts
    };
    let render = |children: &[&Observed], included: usize, shells: Option<&JsonValue>| {
        let counts = omitted_by_state(included);
        let omitted = active.len() + terminal.len() - included;
        let view = ObjectEncoder::new()
            .field(
                "children",
                &children
                    .iter()
                    .map(|task| task.json.clone())
                    .collect::<Vec<_>>(),
            )
            .field("omitted", &(omitted as f64));
        let view = if partial {
            view.field("omittedIsLowerBound", &true)
        } else {
            view
        };
        let view = if omitted > 0 {
            let mut by_state = ycoding_schema::JsonObject::new();
            for (state, count) in counts {
                by_state.insert(state.into(), JsonValue::Number(count as f64));
            }
            view.field("omittedByState", &JsonValue::Object(by_state))
        } else {
            view
        };
        let view = match shells {
            Some(shells) => view.field("activeShellJobs", shells),
            None => view,
        }
        .finish();
        let guidance = shells.map_or("", |_| SHELL_GUIDANCE);
        let omitted_guidance = if partial {
            "Only recent terminal children are sampled. Omitted counts are lower bounds; subagent_control list returns the full inventory.\n"
        } else if omitted > 0 {
            OMITTED_GUIDANCE
        } else {
            ""
        };
        let text = format!(
            "{PREFIX}{guidance}{omitted_guidance}{}",
            canonical_json(&view)
        );
        (view, text)
    };
    let minimal_shells = shell_jobs.map(|shells| match shell_jobs_len(shells) {
        Some(_) => trim_shell_jobs(shells, 0),
        None => shells.clone(),
    });
    let mut children = Vec::<&Observed>::new();
    for task in &active {
        let mut candidate = children.clone();
        candidate.push(task);
        if render(&candidate, candidate.len(), minimal_shells.as_ref())
            .1
            .len()
            > max_bytes
        {
            break;
        }
        children.push(task);
    }
    let fitted_shells = shell_jobs.map(|shells| {
        let Some(total_jobs) = shell_jobs_len(shells) else {
            return shells.clone();
        };
        let mut keep = total_jobs;
        loop {
            let candidate = trim_shell_jobs(shells, keep);
            if keep == 0 || render(&children, children.len(), Some(&candidate)).1.len() <= max_bytes
            {
                return candidate;
            }
            keep -= 1;
        }
    });
    if children.len() == active.len() {
        for task in terminal.iter().take(MAX_OBSERVED_TERMINAL_CHILDREN) {
            let mut candidate = children.clone();
            candidate.push(task);
            if render(&candidate, candidate.len(), fitted_shells.as_ref())
                .1
                .len()
                > max_bytes
            {
                break;
            }
            children.push(task);
        }
    }
    let included = children.len();
    let (view, text) = render(&children, included, fitted_shells.as_ref());
    Rendered { view, text }
}

fn shell_jobs_len(shells: &JsonValue) -> Option<usize> {
    let JsonValue::Object(fields) = shells else {
        return None;
    };
    let JsonValue::Array(jobs) = fields.get(&"jobs".into())? else {
        return None;
    };
    Some(jobs.len())
}

fn trim_shell_jobs(shells: &JsonValue, keep: usize) -> JsonValue {
    let JsonValue::Object(fields) = shells else {
        return shells.clone();
    };
    let Some(JsonValue::Array(jobs)) = fields.get(&"jobs".into()) else {
        return shells.clone();
    };
    let kept = jobs.iter().take(keep).cloned().collect::<Vec<_>>();
    let dropped = jobs.len() - kept.len();
    let mut next = fields.clone();
    let previous_omitted = next
        .get(&"omitted".into())
        .and_then(|value| match value {
            JsonValue::Number(value) if value.is_finite() && *value >= 0.0 => Some(*value),
            _ => None,
        })
        .unwrap_or(0.0);
    next.insert(
        "omitted".into(),
        JsonValue::Number(previous_omitted + dropped as f64),
    );
    next.insert("jobs".into(), JsonValue::Array(kept));
    JsonValue::Object(next)
}

struct Observed {
    id: String,
    updated: i64,
    state: State,
    has_question: bool,
    json: JsonValue,
}

fn observed_terminal(task: &Task) -> Observed {
    let encoded = task.encode();
    let JsonValue::Object(fields) = &encoded else {
        return Observed {
            id: String::new(),
            updated: task.time.updated.get(),
            state: task.state.clone(),
            has_question: false,
            json: encoded,
        };
    };
    let mut json = ycoding_schema::JsonObject::new();
    for key in ["sessionID", "agent", "model", "state"] {
        if let Some(value) = fields.get(&key.into()) {
            json.insert(key.into(), value.clone());
        }
    }
    let description = task
        .description
        .to_utf8()
        .unwrap_or_default()
        .chars()
        .take(OBSERVED_TERMINAL_DESCRIPTION_CHARS)
        .collect::<String>();
    json.insert("description".into(), JsonValue::String(description.into()));
    Observed {
        id: task.session_id.as_lossless().to_utf8().unwrap_or_default(),
        updated: task.time.updated.get(),
        state: task.state.clone(),
        has_question: false,
        json: JsonValue::Object(json),
    }
}

fn observed(task: &Task) -> Observed {
    let encoded = task.encode();
    let JsonValue::Object(fields) = &encoded else {
        return Observed {
            id: String::new(),
            updated: task.time.updated.get(),
            state: task.state.clone(),
            has_question: false,
            json: encoded,
        };
    };
    let mut json = ycoding_schema::JsonObject::new();
    for key in [
        "sessionID",
        "parentID",
        "description",
        "agent",
        "model",
        "background",
        "state",
    ] {
        if let Some(value) = fields.get(&key.into()) {
            json.insert(key.into(), value.clone());
        }
    }
    if let Some(progress) = &task.progress {
        json.insert(
            "progress".into(),
            ObjectEncoder::new().field("text", &progress.text).finish(),
        );
    }
    if let Some(question) = &task.question {
        json.insert(
            "question".into(),
            ObjectEncoder::new()
                .field("id", &question.id)
                .field("text", &question.text)
                .optional("data", &question.data)
                .optional("deferred", &question.deferred.filter(|deferred| *deferred))
                .finish(),
        );
    }
    Observed {
        id: task.session_id.as_lossless().to_utf8().unwrap_or_default(),
        updated: task.time.updated.get(),
        state: task.state.clone(),
        has_question: task.question.is_some(),
        json: JsonValue::Object(json),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{LosslessString, model, provider};
    use ycoding_store::session::Document;

    fn waiting_row(question: &str) -> session::Task {
        session::Task {
            session_id: "ses_child".into(),
            parent_id: "ses_root".into(),
            parent_assistant_message_id: None,
            tool_call_id: None,
            source: None,
            invocation_id: None,
            input_id: "msg_1".into(),
            description: "Worker".into(),
            agent: "build".into(),
            model: Document::<model::Ref>::from_domain(&model::Ref {
                provider_id: provider::Id(LosslessString::from("test")),
                id: LosslessString::from("model"),
                profile: None,
                variant: None,
            })
            .unwrap(),
            prompt_digest: "digest".into(),
            background: 1,
            delivery: "steer".into(),
            state: "waiting".into(),
            progress: None,
            progress_time: None,
            question_id: Some("qst_restart".into()),
            question: Some(question.into()),
            question_data: None,
            question_time: Some(5),
            attempt_started: 1,
            owner_pid: None,
            owner_started: None,
            revision: 3,
            time_created: 1,
            time_updated: 5,
            usage_anchor: None,
        }
    }

    #[test]
    fn task_from_row_marks_restart_recovery_question_deferred_even_without_review_fold() {
        let recovery_row = waiting_row(
            "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box.",
        );
        let recovery = task_from_row(&recovery_row).unwrap();
        assert_eq!(recovery.question.unwrap().deferred, Some(true));

        let ordinary_row = waiting_row("Which port should the local server listen on?");
        let ordinary = task_from_row(&ordinary_row).unwrap();
        assert_eq!(ordinary.question.unwrap().deferred, None);
    }

    #[test]
    fn present_indexed_preserves_restart_recovery_deferred_without_review_items() {
        let recovery_row = waiting_row(
            "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box.",
        );
        let mut recovery = task_from_row(&recovery_row).unwrap();
        crate::session::review_fold::present_indexed(std::iter::empty(), &mut recovery);
        assert_eq!(recovery.question.unwrap().deferred, Some(true));
    }

    #[test]
    fn automatic_team_view_observation_bounds_many_long_shell_jobs_within_8kib() {
        let long_cmd = "x".repeat(400);
        let jobs = (0..40)
            .map(|index| {
                format!(
                    r#"{{"sessionID":"ses_parent","shellID":"shl_{index:03}","backgrounded":true,"commandPreview":"{long_cmd}"}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let shells =
            ycoding_schema::parse_json(&format!(r#"{{"count":40,"omitted":0,"jobs":[{jobs}]}}"#))
                .unwrap();
        let active_task = task_from_row(&waiting_row("Still working?")).unwrap();
        let observed = render_team_observation_with_shells(
            &[active_task],
            TEAM_OBSERVATION_BYTES,
            Some(&shells),
        );
        assert!(
            observed.text.len() <= TEAM_OBSERVATION_BYTES,
            "observation length {} exceeded {}",
            observed.text.len(),
            TEAM_OBSERVATION_BYTES
        );
        let JsonValue::Object(fields) = &observed.view else {
            panic!("expected object");
        };
        let JsonValue::Object(shell_fields) = fields.get(&"activeShellJobs".into()).unwrap() else {
            panic!("expected activeShellJobs");
        };
        let JsonValue::Array(kept_jobs) = shell_fields.get(&"jobs".into()).unwrap() else {
            panic!("expected jobs array");
        };
        let JsonValue::Array(children) = fields.get(&"children".into()).unwrap() else {
            panic!("expected children array");
        };
        assert_eq!(children.len(), 1);
        let JsonValue::Object(child_fields) = &children[0] else {
            panic!("expected child object");
        };
        let JsonValue::Object(question_fields) = child_fields.get(&"question".into()).unwrap()
        else {
            panic!("expected question on waiting child");
        };
        assert_eq!(
            question_fields.get(&"text".into()),
            Some(&JsonValue::String("Still working?".into()))
        );
        assert_eq!(fields.get(&"omitted".into()), Some(&JsonValue::Number(0.0)));
        assert!(kept_jobs.len() < 40);
        assert_eq!(
            shell_fields.get(&"count".into()),
            Some(&JsonValue::Number(40.0))
        );
        assert_eq!(
            shell_fields.get(&"omitted".into()),
            Some(&JsonValue::Number((40 - kept_jobs.len()) as f64))
        );
    }
}
