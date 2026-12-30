use super::{AGENT, Generator};
use crate::session::{
    key,
    prompt_cache::sha256,
    removal::{self, Removal},
    run_coordinator::InterruptReason,
};
use std::collections::BTreeSet;
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, session, stringify_json};
use ycoding_store::{
    Error,
    resources::{get_kv, remove_kv, set_kv},
    session::{Document, SessionTable},
};

impl Generator {
    fn erasure_key(&self) -> LosslessString {
        let scope = ObjectEncoder::new()
            .field("location", &self.location)
            .field("project", &self.project)
            .finish();
        format!("meeting-erasure:{}", sha256(&stringify_json(&scope))).into()
    }

    pub(crate) async fn stage_erasure(&self, roots: Vec<String>) -> Result<(), Error> {
        if roots.is_empty() {
            return Ok(());
        }
        let marker = self.erasure_key();
        let ids = JsonValue::Array(
            roots
                .into_iter()
                .map(|id| JsonValue::String(id.into()))
                .collect(),
        );
        self.store
            .client
            .submit(move |tx| {
                if tx
                    .get::<ycoding_store::resources::KvTable>(&key(&marker))?
                    .is_some()
                {
                    return Err(Error::Rejected("Unfinished Meeting erasure"));
                }
                set_kv(
                    tx,
                    &marker,
                    &Document::new(ids)?,
                    chrono::Utc::now().timestamp_millis(),
                )
            })?
            .await
    }

    pub(crate) async fn staged_erasure(&self) -> Result<Vec<LosslessString>, Error> {
        let marker = self.erasure_key();
        let client = self.store.client.clone();
        crate::exec::spawn_read_blocking(move || {
            let Some(document) = get_kv(&client.snapshot()?, &marker)? else {
                return Ok(vec![]);
            };
            let JsonValue::Array(ids) = document.value() else {
                return Err(Error::Rejected("Invalid Meeting erasure record"));
            };
            ids.iter()
                .map(|id| match id {
                    JsonValue::String(id) => Ok(id.clone()),
                    _ => Err(Error::Rejected("Invalid Meeting erasure identity")),
                })
                .collect()
        })
        .await
        .map_err(|_| Error::Rejected("Meeting erasure lookup interrupted"))?
    }

    pub(crate) async fn finish_erasure(
        &self,
        roots: Vec<LosslessString>,
        retained: BTreeSet<LosslessString>,
    ) -> Result<(), Error> {
        for root in roots {
            if retained.contains(&root) {
                continue;
            }
            let id =
                session::Id::new(root.clone()).map_err(|error| Error::Record(Box::new(error)))?;
            let client = self.store.client.clone();
            let location = self.location.clone();
            let project = self.project.clone();
            let family = crate::exec::spawn_read_blocking(move || {
                let snapshot = client.control_snapshot()?;
                let mut family = Vec::new();
                for member in removal::family_in_snapshot(&snapshot, &root)? {
                    let Some(row) = snapshot.get::<SessionTable>(&key(&member))? else {
                        continue;
                    };
                    let info = crate::session::info::from_row(&row)?;
                    if info.agent.as_ref().and_then(|agent| agent.as_str()) != Some(AGENT)
                        || info.scope != session::Scope::Bound
                        || info.location != location
                        || info.project_id != project
                        || row.fork_session_id.is_some()
                    {
                        if member == root {
                            return Ok(Vec::new());
                        }
                        return Err(Error::Rejected(
                            "Private Meeting Session has unrelated work",
                        ));
                    }
                    family.push(info.id);
                }
                family.sort_unstable();
                Ok::<_, Error>(family)
            })
            .await
            .map_err(|_| Error::Rejected("Meeting Session lookup interrupted"))??;
            if family
                .iter()
                .any(|member| retained.contains(member.as_lossless()))
            {
                return Err(Error::Rejected("Meeting Session still in use"));
            }
            if !family.is_empty() {
                let reservations = family
                    .iter()
                    .map(|sid| self.coordinator.reserve_transition(sid))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| Error::Rejected("Unable to reserve Meeting Session"))?;
                for sid in &family {
                    let _ = self
                        .coordinator
                        .request_interrupt(sid, InterruptReason::User);
                }
                let mut guards = Vec::with_capacity(reservations.len());
                for reservation in reservations {
                    guards.push(reservation.await);
                }
                let covered = family.iter().map(|id| id.as_lossless().clone()).collect();
                match self.store.remove_covered(&id, None, Some(covered)).await? {
                    Removal::Committed(_) | Removal::Replayed | Removal::Missing => {}
                    Removal::Changed => {
                        return Err(Error::Rejected("Private Meeting Session family changed"));
                    }
                }
                for sid in &family {
                    self.coordinator.revoke_removed(sid);
                }
            }
            let mut registered = self
                .analysis
                .sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            registered.remove(&id);
            for member in family {
                registered.remove(&member);
            }
        }
        let marker = self.erasure_key();
        self.store
            .client
            .submit(move |tx| remove_kv(tx, &marker).map(|_| ()))?
            .await
    }
}
