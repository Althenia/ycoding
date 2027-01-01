use super::{
    Error, Service,
    retirement::{Detail, current_run},
    service::{now, parent_message},
    task_from_row,
};
use crate::{
    exec,
    platform::shell::ledger,
    session::{
        execution::interrupted,
        key, pending, projector,
        retention::prefixed,
        review_fold, step_boundary, store,
        usage_attribution::{self, Attribution},
    },
};
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, ObjectEncoder, session, session_message,
    session_orchestration::{Change, State, Task},
    session_pending, usage_anchor,
};
use ycoding_store::{
    Error as StoreError, Write,
    session::{self as tables, NewEvent, PendingTable, SessionTable, TaskTable},
};

const CHANGED: &str = "The task or its run changed. Refresh before acting.";
const RETRY: &str = "Try again on the same assignment. Continue from saved progress. Check uncertain effects before taking further action; do not replay interrupted calls.";

pub(in crate::session) fn paused(
    sessions: &store::Service,
    id: &session::Id,
) -> Result<bool, StoreError> {
    Ok(sessions
        .index_snapshot()?
        .task(id.as_lossless())
        .is_some_and(|task| task.state == State::Paused))
}

pub enum LocalAction {
    Pause,
    Resume,
    Steer {
        message_id: session_message::Id,
        text: String,
    },
    Retry,
}

impl LocalAction {
    fn allowed(&self, state: &State) -> bool {
        matches!(
            (self, state),
            (Self::Pause | Self::Steer { .. }, State::Running)
                | (Self::Resume, State::Paused)
                | (Self::Retry, State::Cancelled | State::Failed)
        )
    }

    fn input(
        &self,
        parent: &session::Id,
        child: &session::Id,
    ) -> Result<Option<pending::Request>, Error> {
        let (message_id, text) = match self {
            Self::Pause | Self::Resume => return Ok(None),
            Self::Steer { message_id, text } => {
                if text.trim().is_empty() || text.encode_utf16().count() > 65_536 {
                    return Err(Error::InvalidRequest("Invalid steering text".into()));
                }
                (Some(message_id.clone()), text.as_str())
            }
            Self::Retry => (None, RETRY),
        };
        let event_id = projector::random_event_id()?;
        Ok(Some(pending::Request {
            id: message_id.unwrap_or_else(|| session_message::Id::from_event(&event_id)),
            session_id: child.clone(),
            input: parent_message(parent, child, text, "steer")?,
            event_id,
            created: now(),
        }))
    }
}

struct Command {
    action: LocalAction,
    expected: tables::Task,
    run: u64,
    local: bool,
    input: Option<pending::Request>,
    anchor: Option<usage_anchor::Ref>,
}

enum Dispatch {
    None,
    Wake,
    Resume,
}

fn conflict(reason: &'static str) -> StoreError {
    StoreError::Domain {
        kind: "task_control",
        message: reason,
    }
}

fn retained(session: &tables::Session) -> bool {
    session.scope.as_str() != Some("bound")
        || session.time_archived.is_some()
        || session.time_removed.is_some()
        || session.revert.is_some()
}

fn finished_step(tx: &mut Write<'_>, id: &LosslessString) -> Result<bool, StoreError> {
    let latest = interrupted::latest(
        tx,
        id,
        &[
            "session.lifecycle.recorded.1",
            "session.step.failed.1",
            "session.execution.failed.1",
            "session.execution.succeeded.1",
            "session.execution.interrupted.1",
        ],
    )?;
    Ok(latest.is_some_and(|event| {
        event.type_.as_str() != Some("session.lifecycle.recorded.1")
            || !matches!(event.data, JsonValue::Object(data) if matches!(
                data.get(&"decision".into()),
                Some(JsonValue::String(value)) if matches!(value.as_str(), Some("continue" | "recover"))
            ))
    }))
}

impl Command {
    fn commit(
        self,
        tx: &mut Write<'_>,
        sessions: &store::Service,
    ) -> Result<(Task, Detail, Dispatch), StoreError> {
        let id = &self.expected.session_id;
        let child_key = key(id);
        let task = tx
            .get::<TaskTable>(&child_key)?
            .ok_or_else(|| conflict(CHANGED))?;
        let child = tx
            .get::<SessionTable>(&child_key)?
            .ok_or_else(|| conflict(CHANGED))?;
        let parent = tx
            .get::<SessionTable>(&key(&self.expected.parent_id))?
            .ok_or_else(|| conflict(CHANGED))?;
        let (run, start) = current_run(tx, id)?;
        if task.parent_id != self.expected.parent_id
            || child.parent_id.as_ref() != Some(&task.parent_id)
            || task.revision != self.expected.revision
            || task.state != self.expected.state
            || task.owner_pid != self.expected.owner_pid
            || task.owner_started != self.expected.owner_started
            || run != self.run
        {
            return Err(tx.reject(conflict(CHANGED)));
        }
        let retry = matches!(self.action, LocalAction::Retry);
        if retained(&parent)
            || retained(&child)
            || parent.time_suspended.is_some()
            || (child.time_suspended.is_some() && !matches!(self.action, LocalAction::Resume))
            || task.question_id.is_some()
            || task.question.is_some()
            || (task.attempt_started != 0 && !matches!(self.action, LocalAction::Steer { .. }))
            || ((!self.local || retry) && interrupted::open(tx, id)?)
            || interrupted::requires_repair_in(tx, id)?
            || sessions
                .index_snapshot()?
                .reviews
                .retirement_blocked(id, review_fold::latest_in(tx, id)?)
        {
            return Err(tx.reject(conflict(
                "The task is held or unavailable. Review it before acting.",
            )));
        }

        let (change, dispatch) = match self.action {
            LocalAction::Pause => {
                if tx
                    .index_range::<PendingTable>(
                        "session_pending_session_admitted_seq_idx",
                        prefixed(&child_key, 1),
                    )?
                    .is_empty()
                    && finished_step(tx, id)?
                {
                    return Err(tx.reject(conflict(CHANGED)));
                }
                (Some(Change::Paused), Dispatch::None)
            }
            LocalAction::Resume => (Some(Change::Unpaused), Dispatch::Resume),
            LocalAction::Retry => {
                let pending = tx.index_range::<PendingTable>(
                    "session_pending_session_admitted_seq_idx",
                    prefixed(&child_key, 2),
                )?;
                match pending.as_slice() {
                    [] => {
                        if !self.admit(tx)? {
                            return Err(tx.reject(conflict(CHANGED)));
                        }
                    }
                    [one]
                        if one.record.id == task.input_id
                            && one.record.type_.as_str() == Some("user") => {}
                    _ => {
                        return Err(
                            tx.reject(conflict("Review pending inputs before retrying this task."))
                        );
                    }
                }
                (Some(Change::Started), Dispatch::Wake)
            }
            LocalAction::Steer { .. } => {
                let fresh = self.admit(tx)?;
                (
                    None,
                    if fresh {
                        Dispatch::Wake
                    } else {
                        Dispatch::None
                    },
                )
            }
        };
        let created = now();
        let row = if let Some(change) = change {
            projector::append(
                tx,
                &NewEvent {
                    id: projector::random_event_id()?.as_lossless().clone(),
                    aggregate_id: id.clone(),
                    type_: if retry {
                        "session.task.updated.1"
                    } else {
                        "session.task.updated.2"
                    }
                    .into(),
                    created,
                    data: ObjectEncoder::new()
                        .field("sessionID", id)
                        .field("change", &change)
                        .finish(),
                },
            )?;
            tx.get::<TaskTable>(&child_key)?
                .ok_or_else(|| conflict(CHANGED))?
        } else {
            task
        };
        let mut projected = task_from_row(&row)?;
        if let Some(model) = child.model {
            projected.model = model.domain()?;
        }
        projected.pinned_at = child
            .time_pinned
            .map(ycoding_schema::schema::NonNegativeInt::new)
            .transpose()
            .map_err(|error| StoreError::Record(Box::new(error)))?;
        let (run, start) = if retry {
            current_run(tx, id)?
        } else {
            (run, start)
        };
        let detail = Detail {
            run: Some(run),
            run_started_at: Some(start.unwrap_or(projected.time.created.get() as u64)),
            protected: None,
        };
        Ok((projected, detail, dispatch))
    }

    fn admit(&self, tx: &mut Write<'_>) -> Result<bool, StoreError> {
        let input = self
            .input
            .as_ref()
            .ok_or(StoreError::Rejected("Missing task input"))?;
        let (original, fresh) = pending::admit_in(tx, input, &self.anchor)?;
        if !fresh
            && !matches!(&input.input, session_pending::Message::Synthetic(sent)
            if original.data == sent.data.encode() && original.delivery.as_ref().and_then(LosslessString::as_str) == Some("steer"))
        {
            return Err(tx.reject(pending::conflict()));
        }
        Ok(fresh)
    }
}

impl Service {
    pub async fn control(
        &self,
        parent: &session::Id,
        child: &session::Id,
        expected_run: u64,
        expected_revision: u64,
        action: LocalAction,
    ) -> Result<(Task, Detail), Error> {
        let task = self.get(parent, child)?;
        if !action.allowed(&task.state) || task.revision.get() as u64 != expected_revision {
            return Err(Error::Conflict(CHANGED.into()));
        }
        let input = action.input(parent, child)?;
        let sessions = self.sessions.clone();
        let child_id = child.clone();
        let (expected, run) = exec::spawn_read_blocking(move || -> Result<_, StoreError> {
            let mut snapshot = sessions.client.control_snapshot()?;
            let row = snapshot.get::<TaskTable>(&key(child_id.as_lossless()))?;
            Ok((row, current_run(&mut snapshot, child_id.as_lossless())?.0))
        })
        .await
        .map_err(|_| StoreError::WriterPanicked)??;
        let expected = expected
            .filter(|row| {
                run == expected_run
                    && row.revision as u64 == expected_revision
                    && row.parent_id == *parent.as_lossless()
            })
            .ok_or_else(|| Error::Conflict(CHANGED.into()))?;
        let local = ledger::locally_owned(&expected);
        if !local
            && (!matches!(action, LocalAction::Resume | LocalAction::Retry)
                || !ledger::observe(ledger::owner_pids([&expected]))
                    .await
                    .is_ok_and(|snapshot| snapshot.task_owner(&expected) == ledger::Owner::Absent))
        {
            return Err(Error::Conflict(
                "The task is owned by another runtime.".into(),
            ));
        }
        let anchor = if input.is_some() {
            usage_attribution::dispatch(
                &self.sessions.client,
                parent.as_lossless(),
                &Attribution::Unset,
            )
            .await?
        } else {
            None
        };
        let boundary = if matches!(action, LocalAction::Pause | LocalAction::Resume) {
            let boundary = step_boundary::for_client(&self.sessions.client);
            let selection = boundary.selection(child);
            Some((boundary.boundary_guard(child).await, selection))
        } else {
            None
        };
        let guard = self.lock(child.as_lossless()).await;
        let command = Command {
            action,
            expected,
            run,
            local,
            input,
            anchor,
        };
        let service = self.clone();
        let child = child.clone();
        let priority = exec::WritePriority::current();
        let (send, receive) = futures_channel::oneshot::channel();
        exec::spawn(exec::with_write_priority(priority, async move {
            let result = service.settle_control(&child, command).await;
            drop((guard, boundary));
            let _ = send.send(result);
        }))
        .detach();
        receive.await.map_err(|_| StoreError::WriterPanicked)?
    }

    async fn settle_control(
        &self,
        child: &session::Id,
        command: Command,
    ) -> Result<(Task, Detail), Error> {
        let sessions = self.sessions.clone();
        let (task, detail, dispatch) = self
            .sessions
            .client
            .submit(move |tx| command.commit(tx, &sessions))?
            .await
            .map_err(|error| match error {
                StoreError::Domain {
                    kind: "task_control" | "input_identity" | "history_pruned",
                    message,
                } => Error::Conflict(message.into()),
                error => Error::Store(error),
            })?;
        match dispatch {
            Dispatch::None => {}
            Dispatch::Wake => self.execution.wake(child)?,
            Dispatch::Resume => self.execution.resume(child).await?,
        }
        Ok((task, detail))
    }
}
