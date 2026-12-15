use super::*;
use crate::session::{execution::interrupted, history};
use futures_util::FutureExt;

pub(super) enum WorkDelivery {
    Blocked,
    New,
    Pending,
    Promoted,
}

impl Runtime {
    pub(super) fn work_notice_id(
        &self,
        scope: &Scope,
        data: &str,
    ) -> Result<session_message::Id, Error> {
        self.notice_id(
            scope,
            &scope.master_session_id,
            Notice::Progress,
            &join(&[&"work".into(), &prompt_cache::sha256(data).into()]),
        )
    }

    pub(super) async fn wake_work(
        &self,
        scope: &Scope,
        summary: &str,
        data: &str,
    ) -> Result<bool, Error> {
        if !scope.active {
            return Ok(false);
        }
        let master = &scope.master_session_id;
        let id = self.work_notice_id(scope, data)?;
        let Some(transition) = self
            .0
            .execution
            .coordinator()
            .transition(master)
            .now_or_never()
        else {
            return Ok(false);
        };
        let _transition = transition?;
        match self.work_delivery(scope, &id).await? {
            WorkDelivery::Promoted => return Ok(true),
            WorkDelivery::Blocked | WorkDelivery::Pending => return Ok(false),
            WorkDelivery::New => {}
        }

        let metadata = ObjectEncoder::new()
            .field("source", NOTICE)
            .field("event", Notice::Progress.name())
            .field("title", "Project work")
            .field("excerpt", summary)
            .field("groupID", &scope.group_id)
            .field("inputOrigin", "runtime")
            .finish();
        let request = pending::Request {
            id: id.clone(),
            session_id: master.clone(),
            input: session_pending::Message::Synthetic(session_pending::SyntheticMessage {
                delivery: Delivery::Queue,
                data: session_pending::SyntheticData {
                    text: crate::coordination::instructions::work_notice(data).into(),
                    description: Some("Project work".into()),
                    metadata: Some(JsonObject::decode(&metadata)?),
                },
            }),
            event_id: random_event_id()?,
            created: chrono::Utc::now().timestamp_millis(),
        };
        autonomy::Service::new(self.client().clone())
            .admit(&self.0.sessions, request, None, autonomy::Origin::Runtime)
            .await
            .map_err(|error| match error {
                autonomy::Error::Store(error) => Error::Store(error),
                autonomy::Error::NotFound(_) => Error::refused("Project Master no longer exists"),
            })?;
        match self.work_delivery(scope, &id).await? {
            WorkDelivery::Promoted => Ok(true),
            WorkDelivery::Pending | WorkDelivery::Blocked => Ok(false),
            WorkDelivery::New => Err(Error::refused("Project work admission receipt missing")),
        }
    }

    async fn work_delivery(
        &self,
        scope: &Scope,
        id: &session_message::Id,
    ) -> Result<WorkDelivery, Error> {
        let _inbox = autonomy::inbox(self.client(), &scope.master_session_id).await;
        let runtime = self.clone();
        let scope = scope.clone();
        let id = id.clone();
        crate::exec::spawn_blocking(move || {
            let state = runtime.work_state(&scope, &id)?;
            if matches!(state, WorkDelivery::Pending) {
                runtime.0.execution.wake(&scope.master_session_id)?;
            }
            Ok(state)
        })
        .await
        .map_err(|_| Error::refused("Project work delivery unavailable"))?
    }

    pub(super) fn batch_receipt(
        &self,
        snapshot: &Snapshot,
        scope: &Scope,
        data: &str,
        master: Option<&str>,
    ) -> Result<(session::Id, WorkDelivery), Error> {
        let mut recipient = scope.clone();
        let lookup = |recipient: &Scope| {
            let id = self.work_notice_id(recipient, data)?;
            Self::work_receipt(snapshot, recipient, &id)
        };
        if let Some(master) = master {
            recipient.master_session_id = session::Id::new(master)?;
        }
        let delivery = lookup(&recipient)?;
        if master.is_some() || !matches!(delivery, WorkDelivery::New) {
            return Ok((recipient.master_session_id, delivery));
        }
        let mut history = IndexedEvents::new(
            snapshot,
            scope.group_id.as_lossless(),
            &[
                "coordination.group.changed.1",
                "coordination.group.created.2",
            ],
            IndexOrder::Descending,
            |_| None,
        );
        let mut checked = BTreeSet::from([scope.master_session_id.clone()]);
        for _ in 0..64 {
            let Some(entry) = history.next()? else { break };
            recipient.master_session_id = c::Snapshot::decode(&entry.data)?.master_session_id;
            if checked.insert(recipient.master_session_id.clone()) {
                let delivery = lookup(&recipient)?;
                if !matches!(delivery, WorkDelivery::New) {
                    return Ok((recipient.master_session_id, delivery));
                }
            }
            if entry.type_.as_str() == Some("coordination.group.created.2") {
                return Ok((scope.master_session_id.clone(), WorkDelivery::New));
            }
        }
        Ok((scope.master_session_id.clone(), WorkDelivery::Blocked))
    }

    fn work_receipt(
        snapshot: &Snapshot,
        scope: &Scope,
        id: &session_message::Id,
    ) -> Result<WorkDelivery, Error> {
        let owner = scope.master_session_id.as_lossless();
        let input = key(id.as_lossless());
        let receipt = snapshot.get::<AdmissionReceiptTable>(&input)?;
        let pending = snapshot.get::<PendingTable>(&input)?;
        if let Some(receipt) = &receipt {
            if receipt.session_id != *owner
                || receipt.type_.as_str() != Some("synthetic")
                || receipt.notice_group_id.as_ref() != Some(scope.group_id.as_lossless())
                || receipt.notice_member_session_id.is_some()
                || receipt.delivery.as_ref().and_then(LosslessString::as_str) != Some("queue")
            {
                return Err(pending::conflict().into());
            }
            let Some(pending) = &pending else {
                return Ok(WorkDelivery::Promoted);
            };
            if pending.session_id != *owner || pending.admitted_seq != receipt.admitted_seq {
                return Err(pending::conflict().into());
            }
            return Ok(WorkDelivery::Pending);
        }
        if pending.is_some() || snapshot.get::<MessageTable>(&input)?.is_some() {
            return Err(pending::conflict().into());
        }
        Ok(WorkDelivery::New)
    }

    fn work_state(&self, scope: &Scope, id: &session_message::Id) -> Result<WorkDelivery, Error> {
        let master = &scope.master_session_id;
        let owner = master.as_lossless();
        let snapshot = self.client().snapshot()?;
        let delivery = Self::work_receipt(&snapshot, scope, id)?;
        if matches!(delivery, WorkDelivery::Promoted) {
            return Ok(delivery);
        }
        let Some(row) = snapshot.get::<SessionTable>(&key(owner))? else {
            return Ok(WorkDelivery::Blocked);
        };
        let index = self.0.sessions.index_snapshot()?;
        if work::continuity::stopped(&row)
            || self.0.execution.is_active(master)
            || index.activity.live_waiting_roots.contains(owner)
            || index.status.lost_sessions.contains(owner)
            || (index.has_any_open_review_in_family(owner)
                && (!autonomy::State::read(row.autonomy.as_ref()).is_deferred()
                    || index.open_reviews_for_root_map(owner).is_some_and(|items| {
                        items.values().any(|item| item.blocks_deferred_work())
                    })))
            || index.status.active_goal_sessions.contains(owner)
            || !self
                .0
                .coordination
                .scope_of(master)?
                .is_some_and(|current| {
                    current.active
                        && current.group_id == scope.group_id
                        && current.master_session_id == *master
                })
            || store::Service::pending_rows(&snapshot, master)?
                .iter()
                .any(|row| row.id != *id.as_lossless())
            || interrupted::open_in_snapshot(&snapshot, owner)?.is_some()
            || interrupted::requires_repair(&snapshot, owner)?
            || matches!(history::latest(&snapshot, master, "user")?, Some(session_message::Info::User(user)) if user.time.consumed.is_none())
            || Self::uncertain_work(&snapshot, master)?
            || self.0.jobs.outstanding_sessions().contains(master)
            || self.0.jobs.list().iter().any(|job| {
                job.status == job::Status::Running
                    && job
                        .metadata
                        .as_ref()
                        .and_then(|metadata| metadata.get("sessionID"))
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|id| owner.as_str() == Some(id))
            })
        {
            return Ok(WorkDelivery::Blocked);
        }
        Ok(delivery)
    }

    pub(super) fn uncertain_work(snapshot: &Snapshot, member: &session::Id) -> Result<bool, Error> {
        let Some(session_message::Info::Assistant(assistant)) =
            history::latest(snapshot, member, "assistant")?
        else {
            return Ok(false);
        };
        let aborted = |error: &ycoding_schema::session_error::Error| {
            matches!(error.r#type.as_str(), Some("interrupted" | "aborted"))
        };
        Ok(assistant.time.completed.is_none()
            || assistant.error.as_ref().is_some_and(aborted)
            || assistant.content.iter().any(|part| {
                matches!(part, session_message::AssistantContent::Tool(tool) if match &tool.state {
                    session_message::ToolState::Streaming(_) | session_message::ToolState::Running(_) => true,
                    session_message::ToolState::Error(failed) => aborted(&failed.error),
                    session_message::ToolState::Completed(_) => false,
                })
            }))
    }
}
