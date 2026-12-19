use super::{Fallible, GoalDecisions, Outcome, receipt::Record, trigger::Answered};
use crate::session::{key, review_fold};
use ycoding_schema::session;
use ycoding_store::session::{SessionTable, TaskTable};

impl GoalDecisions {
    pub(super) async fn resume(&self, owner: &session::Id, answered: &Answered) -> Fallible<()> {
        let Some(requirement) = self.try_capture(owner)? else {
            return Ok(());
        };
        let waiting = self.waiting_for(owner, answered, &requirement.goal_digest)?;
        let mut ready = false;
        for reference in &waiting {
            ready |= self
                .record_checked(Record {
                    owner,
                    requirement: &requirement,
                    reference,
                    outcome: Outcome::Resumed,
                    discriminator: "",
                    rationale: "A native settlement or answer resolved the request this receipt was waiting on.",
                    via: None,
                    reason: None,
                })
                .await?;
            // A process can stop after admitting the receipt and before waking the runner.
            // Only the outstanding durable question cursor can retry this exact pending input.
            if !ready
                && answered.fingerprint.is_some()
                && self.pending_resume(owner, reference, &requirement)?
            {
                ready = true;
            }
        }
        if ready && self.resumable(owner).await? {
            self.0
                .execution
                .wake(owner)
                .map_err(|_| ycoding_store::Error::Rejected("goal decision wake failed"))?;
        }
        Ok(())
    }

    pub(super) async fn resumable(&self, owner: &session::Id) -> Fallible<bool> {
        if self.0.execution.active().contains(owner) {
            return Ok(false);
        }
        let idle = match self.structurally_idle(owner) {
            Err(ycoding_store::Error::SnapshotLimit) => {
                self.0.sessions.pipeline.sync().await?;
                !self.0.execution.active().contains(owner) && self.structurally_idle(owner)?
            }
            result => result?,
        };
        if !idle {
            return Ok(false);
        }
        let Some(located) = (self.0.locate)(owner.clone()).await else {
            return Ok(true);
        };
        let Some(active) = located.shell_active.clone() else {
            return Ok(true);
        };
        let owner = owner.clone();
        let waiting = crate::exec::spawn_read_blocking(move || active(&owner))
            .await
            .map_err(|_| ycoding_store::Error::Rejected("goal shell wait check was interrupted"))?;
        Ok(!waiting)
    }

    fn structurally_idle(&self, owner: &session::Id) -> Fallible<bool> {
        let snapshot = self.0.client.snapshot()?;
        if snapshot
            .get::<TaskTable>(&key(owner.as_lossless()))?
            .is_some_and(|task| task.state.as_str() != Some("running"))
        {
            return Ok(false);
        }
        if review_fold::goal_wait(&snapshot, owner)?.is_some() {
            return Ok(false);
        }
        Ok(snapshot
            .get::<SessionTable>(&key(owner.as_lossless()))?
            .is_some_and(|session| session.revert.is_none()))
    }
}
