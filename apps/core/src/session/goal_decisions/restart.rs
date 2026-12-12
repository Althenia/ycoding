use super::{Fallible, GoalDecisions, PAGE, Started, family, locked_work};
use crate::session::{autonomy, key};
use std::{ops::Bound, sync::Arc};
use ycoding_schema::{JsonValue, session};
use ycoding_store::{
    IndexOrder, IndexQuery, KeyPart,
    session::{Event, EventTable, SessionTable},
    tuple_key,
};

const LIFECYCLE: [&str; 4] = [
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.failed.1",
    "session.execution.interrupted.1",
];

impl GoalDecisions {
    pub fn spawn_restart(&self, started: &Started, steer: Arc<dyn autonomy::Steer>) -> bool {
        let this = self.clone();
        locked_work(&started.work[1])
            .spawn(async move { this.recover_restart(steer.as_ref()).await })
    }

    pub async fn recover_restart(&self, steer: &dyn autonomy::Steer) {
        let owners = match self.goal_owners() {
            Ok(owners) => owners,
            Err(error) => {
                tracing::warn!(%error, "Goal restart recovery could not list goal owners");
                return;
            }
        };
        for (owner, _) in &owners {
            self.inspect(owner).await;
        }
        for (owner, _) in owners.iter().filter(|(_, root)| *root) {
            if let Err(error) = self.continue_root(owner, steer).await {
                tracing::warn!(%error, "Goal restart continuation failed");
            }
        }
    }

    fn goal_owners(&self) -> Fallible<Vec<(session::Id, bool)>> {
        let snapshot = self.0.client.snapshot()?;
        let mut owners = Vec::new();
        let mut after: Option<Vec<u8>> = None;
        loop {
            let rows = snapshot.scan::<SessionTable>(
                after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                PAGE,
            )?;
            let Some(last) = rows.last() else {
                return Ok(owners);
            };
            after = Some(key(&last.id));
            owners.extend(rows.iter().filter_map(|record| {
                let row = family::to_row(record)?;
                family::eligible(&row).then(|| (row.id, row.parent.is_none()))
            }));
            if rows.len() < PAGE {
                return Ok(owners);
            }
        }
    }

    async fn continue_root(
        &self,
        owner: &session::Id,
        steer: &dyn autonomy::Steer,
    ) -> Result<(), autonomy::ContinuationError> {
        let _guard = self.lock(owner).await;
        let Some(cause) = self.restart_cause(owner)? else {
            return Ok(());
        };
        if !self.resumable(owner).await? {
            return Ok(());
        }
        let admitted = autonomy::continue_after_restart(
            &self.0.autonomy,
            &self.0.sessions,
            steer,
            owner,
            &cause,
        )
        .await?;
        if admitted.is_some_and(|admitted| admitted.wake) {
            self.0
                .execution
                .wake(owner)
                .map_err(|_| ycoding_store::Error::Rejected("goal restart wake failed"))?;
        }
        Ok(())
    }

    fn restart_cause(&self, owner: &session::Id) -> Fallible<Option<String>> {
        let snapshot = self.0.client.snapshot()?;
        if let Some(event) = latest_lifecycle(&snapshot, owner)?
            && interrupted(&event)
        {
            return Ok(event.id.as_str().map(|id| format!("execution\0{id}")));
        }
        Ok(self
            .0
            .sessions
            .pending_list(owner)?
            .into_iter()
            .find(|pending| {
                !pending
                    .id
                    .as_str()
                    .is_some_and(|id| id.starts_with(super::RECEIPT_PREFIX))
                    && matches!(
                        pending
                            .delivery
                            .as_ref()
                            .and_then(|delivery| delivery.as_str()),
                        Some("steer" | "queue")
                    )
            })
            .and_then(|pending| pending.id.as_str().map(|id| format!("input\0{id}"))))
    }
}

fn interrupted(event: &Event) -> bool {
    let field = |path: &[&str]| {
        path.iter()
            .try_fold(&event.data, |value, name| match value {
                JsonValue::Object(fields) => fields.get(&(*name).into()),
                _ => None,
            })
            .and_then(|value| match value {
                JsonValue::String(text) => text.as_str(),
                _ => None,
            })
    };
    match event.type_.as_str() {
        Some("session.execution.interrupted.1") => field(&["reason"]) == Some("shutdown"),
        Some("session.execution.failed.1") => field(&["error", "type"]) == Some("interrupted"),
        _ => false,
    }
}

fn latest_lifecycle(
    snapshot: &ycoding_store::Snapshot,
    owner: &session::Id,
) -> Fallible<Option<Event>> {
    let mut latest: Option<Event> = None;
    for type_ in LIFECYCLE {
        let prefix = tuple_key(&[
            KeyPart::String(owner.as_lossless()),
            KeyPart::String(&type_.into()),
        ]);
        if let Some(row) = snapshot
            .index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 1,
                },
            )?
            .into_iter()
            .next()
            && latest
                .as_ref()
                .is_none_or(|event| event.seq < row.record.seq)
        {
            latest = Some(row.record);
        }
    }
    Ok(latest)
}
