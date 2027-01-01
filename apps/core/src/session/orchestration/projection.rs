use super::service::TERMINAL;
use crate::platform::shell::ledger;
use crate::session::{key, projector::record_error};
use std::ops::Bound;
use ycoding_schema::{
    DomainEncode, JsonPath, LosslessString, ObjectDecoder, domain, model, session_event,
    session_orchestration::{Answer, Change, NotificationType},
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Write,
    coordination::MemberTable,
    session::{Document, Event, Notification, NotificationTable, SessionTable, Task, TaskTable},
    tuple_key,
};

const ACTIVE: [&str; 5] = [
    "starting",
    "running",
    "waiting",
    "supervising",
    "cancelling",
];
const RESUMED_EXCERPT: &str =
    "The service restarted while this subagent was working; it resumed with one recovery step.";

pub(crate) fn run_key(child: &LosslessString) -> LosslessString {
    format!(
        "task-run:{}",
        ycoding_schema::stringify_json(&ycoding_schema::JsonValue::String(child.clone()))
    )
    .into()
}

pub(crate) fn run_number(value: Option<&ycoding_schema::JsonValue>) -> u64 {
    match value {
        Some(ycoding_schema::JsonValue::Number(run)) => *run as u64,
        _ => 1,
    }
}

fn raise_run(tx: &mut Write<'_>, child: &LosslessString, now: i64) -> Result<(), Error> {
    let name = run_key(child);
    let current = tx.get::<ycoding_store::resources::KvTable>(&key(&name))?;
    let next = run_number(current.as_ref().map(|row| row.value.value())) + 1;
    ycoding_store::resources::set_kv(
        tx,
        &name,
        &Document::new(ycoding_schema::JsonValue::Number(next as f64))?,
        now,
    )
}

pub fn end_task_goal(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    let terminal = tx
        .get::<TaskTable>(&key(&event.aggregate_id))?
        .is_some_and(|task| TERMINAL.contains(&task.state.as_str().unwrap_or_default()));
    if terminal {
        crate::session::autonomy::end_task_goal_in(tx, &event.aggregate_id, event.created)?;
    }
    Ok(())
}

pub fn apply(
    tx: &mut Write<'_>,
    event: &Event,
    decoded: &session_event::Event,
) -> Result<(), Error> {
    let data = decoded.data.encode();
    let path = JsonPath::default();
    let object = ObjectDecoder::new(&data, &path).map_err(record_error)?;
    let change: Change = object.field("change").map_err(record_error)?;
    if matches!(change, Change::Paused | Change::Unpaused)
        != (event.type_.as_str() == Some("session.task.updated.2"))
    {
        return Err(Error::Rejected("Invalid task change version"));
    }
    let owner = ledger::current_owner();
    if let Change::Launched {
        parent_id,
        source,
        invocation_id,
        input_id,
        description,
        agent,
        model,
        prompt_digest,
        background,
        delivery,
        usage_anchor,
    } = &change
    {
        TaskTable::insert(
            tx,
            &Task {
                session_id: event.aggregate_id.clone(),
                parent_id: parent_id.as_lossless().clone(),
                parent_assistant_message_id: source
                    .assistant()
                    .map(|source| source.message_id.as_lossless().clone()),
                tool_call_id: source.assistant().map(|source| source.call_id.clone()),
                source: Some(Document::from_domain(source)?),
                invocation_id: Some(invocation_id.clone()),
                input_id: input_id.as_lossless().clone(),
                description: description.clone(),
                agent: agent.clone(),
                model: Document::<model::Ref>::from_domain(model)?,
                prompt_digest: prompt_digest.clone(),
                background: i64::from(*background),
                delivery: delivery.as_str().into(),
                state: "starting".into(),
                progress: None,
                progress_time: None,
                question_id: None,
                question: None,
                question_data: None,
                question_time: None,
                attempt_started: 0,
                owner_pid: owner.map(|owner| i64::from(owner.pid)),
                owner_started: owner.map(|owner| owner.started.clone().into()),
                revision: 0,
                time_created: event.created,
                time_updated: event.created,
                usage_anchor: (**usage_anchor)
                    .as_ref()
                    .map(Document::from_domain)
                    .transpose()?,
            },
        )?;
        return bump_parent(tx, parent_id.as_lossless());
    }
    let mut row = tx
        .get::<TaskTable>(&key(&event.aggregate_id))?
        .ok_or(Error::Rejected("Task does not exist"))?;
    let state = row.state.as_str().unwrap_or_default().to_owned();
    let invalid = Error::Rejected("Invalid task transition");
    let revision = row.revision + 1;
    let mut notify = None;
    match change {
        Change::Launched { .. } => return Err(Error::Rejected("Task launch repeated")),
        Change::Started => {
            if TERMINAL.contains(&state.as_str()) {
                raise_run(tx, &event.aggregate_id, event.created)?;
            }
            if state != "starting" {
                if state != "supervising" && !TERMINAL.contains(&state.as_str()) {
                    return Err(invalid);
                }
                row.progress = None;
                row.progress_time = None;
                clear_question(&mut row);
                row.attempt_started = 0;
            }
            row.state = "running".into();
            row.owner_pid = owner.map(|owner| i64::from(owner.pid));
            row.owner_started = owner.map(|owner| owner.started.clone().into());
        }
        Change::Supervising => {
            if state != "completed" || !has_owned_members(tx, &event.aggregate_id)? {
                return Err(invalid);
            }
            row.state = "supervising".into();
            row.attempt_started = 0;
        }
        Change::Backgrounded => {
            if state != "running" || row.background != 0 {
                return Err(invalid);
            }
            row.background = 1;
        }
        Change::Progressed { progress } => {
            if state != "running" {
                return Err(invalid);
            }
            let text = progress.text;
            row.progress = Some(text.clone());
            row.progress_time = Some(progress.time.get());
            notify = hand_back(tx, &row, NotificationType::Progress, Some(text))?;
        }
        Change::QuestionAsked { question } => {
            if state != "running" || row.question_id.is_some() {
                return Err(invalid);
            }
            row.state = "waiting".into();
            row.question_id = Some(question.id.0);
            row.question = Some(question.text);
            row.question_data = question
                .data
                .as_ref()
                .map(Document::<domain::Json>::from_domain)
                .transpose()?;
            row.question_time = Some(question.time.get());
            notify = Some((NotificationType::Question, None));
        }
        Change::QuestionAnswered {
            answer: Answer { question_id, .. },
        }
        | Change::QuestionTimedOut { question_id } => {
            if state != "waiting" || row.question_id.as_ref() != Some(&question_id.0) {
                return Err(invalid);
            }
            row.state = "running".into();
            clear_question(&mut row);
            row.owner_pid = owner.map(|owner| i64::from(owner.pid));
            row.owner_started = owner.map(|owner| owner.started.clone().into());
        }
        Change::Resumed => {
            if state != "running" {
                return Err(invalid);
            }
            row.attempt_started = 0;
            row.owner_pid = owner.map(|owner| i64::from(owner.pid));
            row.owner_started = owner.map(|owner| owner.started.clone().into());
            notify = Some((NotificationType::Resumed, Some(RESUMED_EXCERPT.into())));
        }
        Change::Paused => {
            if state != "running" || row.attempt_started != 0 || row.question_id.is_some() {
                return Err(invalid);
            }
            row.state = "paused".into();
        }
        Change::Unpaused => {
            if state != "paused" || row.attempt_started != 0 || row.question_id.is_some() {
                return Err(invalid);
            }
            row.state = "running".into();
            row.owner_pid = owner.map(|owner| i64::from(owner.pid));
            row.owner_started = owner.map(|owner| owner.started.clone().into());
        }
        Change::CancelRequested => {
            if !["starting", "running", "waiting", "paused", "supervising"]
                .contains(&state.as_str())
            {
                return Err(invalid);
            }
            row.state = "cancelling".into();
        }
        Change::Cancelled => {
            if state != "cancelling" {
                return Err(invalid);
            }
            row.state = "cancelled".into();
            notify = Some((NotificationType::Cancelled, None));
        }
        Change::Completed { excerpt } => {
            if state != "running" && state != "supervising" {
                return Err(invalid);
            }
            if has_owned_members(tx, &event.aggregate_id)? {
                row.state = "supervising".into();
                row.attempt_started = 0;
                notify = hand_back(tx, &row, NotificationType::Handback, excerpt)?;
            } else {
                row.state = "completed".into();
                if detached(tx, &row)? {
                    notify = Some((NotificationType::Completed, excerpt));
                }
            }
        }
        Change::Failed { error, excerpt } => {
            if state != "running" && state != "supervising" {
                return Err(invalid);
            }
            row.state = "failed".into();
            if detached(tx, &row)? {
                notify = Some((NotificationType::Failed, excerpt.or(Some(error))));
            }
        }
        Change::Lost { excerpt } => {
            if !ACTIVE.contains(&state.as_str()) {
                return Err(invalid);
            }
            row.state = "lost".into();
            notify = Some((NotificationType::Lost, excerpt));
        }
    }
    row.revision = revision;
    row.time_updated = event.created;
    TaskTable::put(tx, &row)?;
    bump_parent(tx, &row.parent_id)?;
    if let Some((kind, excerpt)) = notify {
        let name = super::identity::notification_name(&kind);
        NotificationTable::insert(
            tx,
            &Notification {
                id: format!(
                    "ntf_{}_{revision}_{name}",
                    event.aggregate_id.as_str().unwrap_or_default()
                )
                .into(),
                task_session_id: row.session_id.clone(),
                parent_id: row.parent_id.clone(),
                type_: name.into(),
                revision,
                excerpt,
                delivered: 0,
                time_created: event.created,
                time_delivered: None,
            },
        )?;
    }
    Ok(())
}

pub fn mark_attempt(
    tx: &mut Write<'_>,
    session_id: &LosslessString,
    started: bool,
) -> Result<(), Error> {
    if let Some(mut row) = tx.get::<TaskTable>(&key(session_id))? {
        row.attempt_started = i64::from(started);
        TaskTable::put(tx, &row)?;
    }
    Ok(())
}

pub fn delete_session(tx: &mut Write<'_>, session_id: &LosslessString) -> Result<(), Error> {
    let parent = tx
        .get::<TaskTable>(&key(session_id))?
        .map(|row| row.parent_id);
    ycoding_store::session::delete(tx, session_id)?;
    if let Some(parent) = parent
        && tx.get::<SessionTable>(&key(&parent))?.is_some()
    {
        bump_parent(tx, &parent)?;
    }
    Ok(())
}

fn clear_question(row: &mut Task) {
    row.question_id = None;
    row.question = None;
    row.question_data = None;
    row.question_time = None;
}

fn detached(tx: &mut Write<'_>, row: &Task) -> Result<bool, Error> {
    if row.background != 0 {
        return Ok(true);
    }
    let prefix = tuple_key(&[
        KeyPart::String(&row.session_id),
        KeyPart::String(&"question".into()),
    ]);
    Ok(!tx
        .index_range::<NotificationTable>(
            "session_task_notification_transition_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 1,
            },
        )?
        .is_empty())
}

pub fn has_owned_members(tx: &mut Write<'_>, session_id: &LosslessString) -> Result<bool, Error> {
    let members = tx.index::<MemberTable>(
        "coordination_member_owner_idx",
        &tuple_key(&[KeyPart::String(session_id)]),
        None,
        128,
    )?;
    for member in members {
        if tx
            .get::<SessionTable>(&key(&member.session_id))?
            .is_some_and(|row| row.time_archived.is_none())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn hand_back(
    tx: &mut Write<'_>,
    row: &Task,
    kind: NotificationType,
    excerpt: Option<LosslessString>,
) -> Result<Option<(NotificationType, Option<LosslessString>)>, Error> {
    let Some(excerpt) = excerpt.filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if !detached(tx, row)? || !has_owned_members(tx, &row.session_id)? {
        return Ok(None);
    }
    let name = super::identity::notification_name(&kind);
    let prefix = tuple_key(&[
        KeyPart::String(&row.session_id),
        KeyPart::String(&name.into()),
    ]);
    let previous = tx
        .index_range::<NotificationTable>(
            "session_task_notification_transition_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .and_then(|entry| entry.record.excerpt);
    Ok((previous.as_ref() != Some(&excerpt)).then_some((kind, Some(excerpt))))
}

fn bump_parent(tx: &mut Write<'_>, parent_id: &LosslessString) -> Result<(), Error> {
    let mut parent = tx
        .get::<SessionTable>(&key(parent_id))?
        .ok_or(Error::Rejected("Task parent does not exist"))?;
    parent.orchestration_revision += 1;
    SessionTable::put(tx, &parent)
}
