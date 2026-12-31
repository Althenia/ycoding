use super::{
    identity::{Launch, notification_name},
    service::{Error, Service, launch_ids, now, synthetic},
};
use crate::{
    session::{key, review_fold},
    skip,
};
use std::collections::{BTreeMap, BTreeSet};
use ycoding_schema::{
    JsonValue, LosslessString, ObjectEncoder, session, session_message,
    session_orchestration::{Change, NotificationType},
};
use ycoding_store::session::{Notification, NotificationTable, Task, TaskTable};

enum Delivery {
    Admitted,
    Retry,
    Quarantined,
}

pub struct Notice {
    pub id: session_message::Id,
    pub session_id: session::Id,
    pub text: String,
    pub description: String,
    pub metadata: JsonValue,
    pub resume: bool,
}

impl Service {
    pub async fn dispatch_notifications(&self) -> Result<usize, Error> {
        let _outbox = self.lock(&"outbox".into()).await;
        self.drain_outbox(None).await
    }

    pub async fn dispatch_restart_losses(&self, parent_id: &session::Id) -> Result<usize, Error> {
        let _outbox = self.lock(&"outbox".into()).await;
        self.drain_outbox(Some(parent_id)).await
    }

    pub fn lost_sessions(&self) -> Result<BTreeSet<LosslessString>, ycoding_store::Error> {
        Ok(self
            .sessions
            .index_snapshot()?
            .status
            .losses_by_parent
            .keys()
            .cloned()
            .collect())
    }

    async fn drain_outbox(&self, restart_parent: Option<&session::Id>) -> Result<usize, Error> {
        let rows = self.undelivered(restart_parent)?;
        let mut delivered = 0;
        let mut blocked_tasks = BTreeSet::new();
        let mut first_error = None;
        for row in &rows {
            if blocked_tasks.contains(&row.task_session_id) {
                continue;
            }
            match self.deliver(row, restart_parent.is_none()).await {
                Ok(Delivery::Retry) => {
                    blocked_tasks.insert(row.task_session_id.clone());
                }
                Ok(outcome @ (Delivery::Admitted | Delivery::Quarantined)) => {
                    let delivered_at = matches!(outcome, Delivery::Admitted).then(now);
                    match self.settle_notice(&row.id, delivered_at).await {
                        Ok(()) => delivered += 1,
                        Err(error) => {
                            blocked_tasks.insert(row.task_session_id.clone());
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                }
                Err(error) => {
                    blocked_tasks.insert(row.task_session_id.clone());
                    if !error.stops_start() {
                        let task = row.task_session_id.to_utf8().unwrap_or_default();
                        skip::report("notification outbox", &task, skip::UNUSABLE);
                    }
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(delivered)
    }

    fn undelivered(
        &self,
        restart_parent: Option<&session::Id>,
    ) -> Result<Vec<Notification>, Error> {
        let index = self.sessions.index_snapshot()?;
        let status = &index.status;
        let ids = match restart_parent {
            Some(parent) => {
                let Some(losses) = status.losses_by_parent.get(parent.as_lossless()) else {
                    return Ok(Vec::new());
                };
                losses.iter().collect::<Vec<_>>()
            }
            None => status
                .undelivered_notifications
                .keys()
                .filter(|id| !status.lost_notifications.contains_key(*id))
                .collect(),
        };
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let snapshot = self.sessions.client.projection_snapshot()?;
        let mut rows = Vec::with_capacity(ids.len());
        for id in ids {
            let row = match snapshot.get::<NotificationTable>(&key(id)) {
                Ok(row) => row,
                Err(error) if error.stops_start() => return Err(error.into()),
                Err(_) => {
                    let id = id.to_utf8().unwrap_or_default();
                    skip::report("notification outbox", &id, skip::UNREADABLE);
                    continue;
                }
            };
            let Some(row) = row.filter(|row| row.delivered == 0) else {
                continue;
            };
            if !status
                .undelivered_notifications
                .get(id)
                .is_some_and(|notice| {
                    notice.parent_id == row.parent_id
                        && notice.task_session_id == row.task_session_id
                        && notice.revision == row.revision
                })
            {
                return Err(crate::session::index::recovering().into());
            }
            rows.push(row);
        }
        drop(snapshot);
        let mut earliest = BTreeMap::<LosslessString, i64>::new();
        for row in &rows {
            earliest
                .entry(row.task_session_id.clone())
                .and_modify(|time| *time = (*time).min(row.time_created))
                .or_insert(row.time_created);
        }
        rows.sort_by(|left, right| {
            earliest[&left.task_session_id]
                .cmp(&earliest[&right.task_session_id])
                .then_with(|| left.task_session_id.cmp(&right.task_session_id))
                .then_with(|| left.revision.cmp(&right.revision))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(rows)
    }

    async fn deliver(&self, row: &Notification, wake: bool) -> Result<Delivery, Error> {
        let snapshot = self.sessions.client.snapshot()?;
        let Some(task) = snapshot.get::<TaskTable>(&key(&row.task_session_id))? else {
            return Ok(Delivery::Retry);
        };
        drop(snapshot);
        if task.parent_id != row.parent_id {
            return Ok(Delivery::Retry);
        }
        let parent_id = super::service::session_id(&task.parent_id)?;
        if self.sessions.get(&parent_id)?.is_none() {
            return Ok(Delivery::Retry);
        }
        let (message_id, text, data) = notification_input(&task, row)?;
        let input = synthetic(text, "Subagent notification", data, "steer")?;
        let _guard = self.lock(parent_id.as_lossless()).await;
        let admitted = self.admit(&parent_id, &message_id, input, None).await;
        let held = match admitted {
            Ok(woken) => !woken,
            Err(Error::Conflict(_)) => return Ok(Delivery::Quarantined),
            Err(error) => return Err(error),
        };
        if wake && !held {
            match self.resume_for_notice(&parent_id, &message_id).await {
                Ok(()) => {}
                Err(Error::Execution(
                    crate::session::run_coordinator::Error::Closed
                    | crate::session::run_coordinator::Error::Overloaded
                    | crate::session::run_coordinator::Error::Interrupted(_),
                )) => {
                    return Ok(Delivery::Retry);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Delivery::Admitted)
    }

    pub async fn notice(&self, notice: Notice) -> Result<(), Error> {
        let input = synthetic(notice.text, &notice.description, notice.metadata, "steer")?;
        let _guard = self.lock(notice.session_id.as_lossless()).await;
        self.admit(&notice.session_id, &notice.id, input, None)
            .await?;
        if notice.resume {
            self.resume_for_notice(&notice.session_id, &notice.id)
                .await?;
        }
        Ok(())
    }

    pub async fn deliver_notice_with(
        &self,
        session_id: &session::Id,
        message_id: &session_message::Id,
        admit: impl std::future::Future<Output = std::io::Result<()>>,
        resume: bool,
    ) -> std::io::Result<()> {
        let _guard = self.lock(session_id.as_lossless()).await;
        admit.await?;
        if !resume {
            return Ok(());
        }
        self.resume_for_notice(session_id, message_id)
            .await
            .map_err(|error| {
                std::io::Error::new(
                    if matches!(error, Error::SessionNotFound(_) | Error::TaskNotFound(_)) {
                        std::io::ErrorKind::NotFound
                    } else {
                        std::io::ErrorKind::Other
                    },
                    error.to_string(),
                )
            })
    }

    async fn resume_for_notice(
        &self,
        parent_id: &session::Id,
        message_id: &ycoding_schema::session_message::Id,
    ) -> Result<(), Error> {
        let state = |snapshot: &ycoding_store::Snapshot| -> Result<Option<String>, Error> {
            Ok(snapshot
                .get::<TaskTable>(&key(parent_id.as_lossless()))?
                .map(|row| row.state.as_str().unwrap_or_default().to_owned()))
        };
        let initial = state(&self.sessions.client.snapshot()?)?;
        if initial
            .as_deref()
            .is_some_and(|state| !["running", "supervising", "completed"].contains(&state))
        {
            return Ok(());
        }
        if self.sessions.pending(message_id)?.is_none()
            || self
                .sessions
                .get(parent_id)?
                .is_some_and(|info| info.revert.is_some())
        {
            return Ok(());
        }
        let settled = |state: &Option<String>| {
            state
                .as_deref()
                .is_some_and(|state| ["completed", "supervising"].contains(&state))
        };
        if !settled(&initial) {
            self.execution.wake(parent_id).map_err(Error::Execution)?;
            if initial.is_none() {
                return Ok(());
            }
            if !settled(&state(&self.sessions.client.snapshot()?)?)
                || self.sessions.pending(message_id)?.is_none()
            {
                return Ok(());
            }
        }
        if review_fold::blocks_resume(&self.sessions.client.snapshot()?, parent_id)? {
            return Ok(());
        }
        if let Err(error) = self.publish(parent_id, Change::Started, None).await {
            if !matches!(
                &error,
                Error::Store(ycoding_store::Error::Rejected(
                    "Invalid task transition" | "Task does not exist"
                ))
            ) {
                return Err(error);
            }
            let parent = parent_id.as_lossless().clone();
            let current = self
                .sessions
                .client
                .submit(move |tx| {
                    Ok(tx
                        .get::<TaskTable>(&key(&parent))?
                        .and_then(|row| row.state.to_utf8().ok()))
                })?
                .await?;
            match current.as_deref() {
                Some("running") => {}
                Some("supervising" | "completed") => return Err(error),
                _ => return Ok(()),
            }
        }
        self.execution.wake(parent_id).map_err(Error::Execution)?;
        Ok(())
    }

    async fn settle_notice(
        &self,
        id: &LosslessString,
        delivered_at: Option<i64>,
    ) -> Result<(), Error> {
        let id = id.clone();
        self.sessions
            .client
            .submit(move |tx| {
                if let Some(mut row) = tx.get::<NotificationTable>(&key(&id))?
                    && row.delivered == 0
                {
                    row.delivered = 1;
                    row.time_delivered = delivered_at;
                    NotificationTable::put(tx, &row)?;
                }
                Ok(())
            })?
            .await?;
        Ok(())
    }
}

pub(super) fn notification_input(
    task: &Task,
    row: &Notification,
) -> Result<(session_message::Id, String, JsonValue), Error> {
    let kind = notification_type(row)?;
    let ids: Launch = launch_ids(task)?;
    let data = ObjectEncoder::new()
        .field("source", "subagent_notification")
        .field("childID", &row.task_session_id)
        .field("agent", &task.agent)
        .field("type", notification_name(&kind))
        .field("revision", &(row.revision as f64))
        .optional("excerpt", &row.excerpt)
        .finish();
    let text = format!(
        "Subagent notification:\n{}",
        ycoding_schema::stringify_json(&data)
    );
    Ok((ids.notification(row.revision, &kind), text, data))
}

fn notification_type(row: &Notification) -> Result<NotificationType, Error> {
    match row.type_.as_str() {
        Some("question") => Ok(NotificationType::Question),
        Some("completed") => Ok(NotificationType::Completed),
        Some("failed") => Ok(NotificationType::Failed),
        Some("cancelled") => Ok(NotificationType::Cancelled),
        Some("lost") => Ok(NotificationType::Lost),
        Some("resumed") => Ok(NotificationType::Resumed),
        Some("progress") => Ok(NotificationType::Progress),
        Some("handback") => Ok(NotificationType::Handback),
        _ => Err(Error::Store(ycoding_store::Error::Rejected(
            "Unknown task notification type",
        ))),
    }
}
