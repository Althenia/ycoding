use super::{
    key,
    projector::{append, random_event_id},
    store::Service,
};
use std::{collections::BTreeSet, ops::Bound};
use ycoding_schema::{LosslessString, ObjectEncoder, session};
use ycoding_store::{
    Client, Error, IndexEntry, IndexOrder, IndexQuery, Snapshot, Write,
    session::{EventTable, NewEvent, Session, SessionTable},
};

const PAGE: usize = 128;
const PURGE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

pub enum Removal {
    Committed(Vec<session::Id>),
    Replayed,
    Missing,
    Changed,
}

fn receipt(command: &LosslessString) -> LosslessString {
    let input = ycoding_schema::JsonValue::String(command.clone());
    let digest = super::prompt_cache::sha256(&super::prompt_cache::canonical_json(&input));
    format!("evt_remove_{digest}").into()
}

impl Service {
    pub async fn remove(&self, id: &session::Id) -> Result<Vec<session::Id>, Error> {
        match self.remove_covered(id, None, None).await? {
            Removal::Committed(ids) => Ok(ids),
            Removal::Missing | Removal::Replayed => Ok(Vec::new()),
            _ => Err(Error::Rejected("unexpected removal disposition")),
        }
    }

    pub async fn remove_covered(
        &self,
        id: &session::Id,
        command: Option<&LosslessString>,
        covered: Option<BTreeSet<LosslessString>>,
    ) -> Result<Removal, Error> {
        let service = self.clone();
        let id = id.clone();
        let command = command.cloned();
        let priority = crate::exec::WritePriority::current();
        let (settle, settled) = futures_channel::oneshot::channel();
        crate::exec::spawn(crate::exec::with_write_priority(priority, async move {
            let result = service.commit_removal(&id, command.as_ref(), covered).await;
            let removed = match &result {
                Ok(Removal::Committed(ids)) => ids
                    .iter()
                    .map(|id| id.as_lossless().clone())
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            let _ = settle.send(result);
            if !removed.is_empty() {
                super::autonomy::release_removed(&service.client, &removed).await;
                finish(&service.client).await;
            }
        }))
        .detach();
        settled
            .await
            .map_err(|_| Error::Rejected("Session removal task failed"))?
    }

    async fn commit_removal(
        &self,
        id: &session::Id,
        command: Option<&LosslessString>,
        covered: Option<BTreeSet<LosslessString>>,
    ) -> Result<Removal, Error> {
        for member in family_in_snapshot(&self.client.snapshot()?, id.as_lossless())? {
            let member =
                session::Id::new(member).map_err(|error| Error::Record(Box::new(error)))?;
            self.forks_ready(&member).await?;
        }
        let id = id.as_lossless().clone();
        let receipt = command.map(receipt);
        let created = chrono::Utc::now().timestamp_millis();
        self.client
            .submit_deletion(move |tx| {
                if let Some(key_id) = &receipt
                    && let Some(event) = tx.get::<EventTable>(&key(key_id))?
                {
                    if event.aggregate_id != id || event.type_.as_str() != Some("session.deleted.2")
                    {
                        return Err(Error::Domain {
                            kind: "input_identity",
                            message: "deletion command has another owner",
                        });
                    }
                    return Ok(Removal::Replayed);
                }
                if tx.get::<SessionTable>(&key(&id))?.is_none() {
                    return Ok(if ycoding_store::session::deleted(tx, &id)? {
                        Removal::Replayed
                    } else {
                        Removal::Missing
                    });
                }
                let family = family(tx, &id)?;
                if covered.is_some_and(|covered| {
                    family.len() != covered.len()
                        || family.iter().any(|member| !covered.contains(member))
                }) {
                    return Ok(Removal::Changed);
                }
                delete_with_receipt(tx, &family, created, receipt)?;
                let ids = family
                    .into_iter()
                    .map(|member| {
                        session::Id::new(member).map_err(|error| Error::Record(Box::new(error)))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Removal::Committed(ids))
            })?
            .await
    }
}

pub(super) async fn finish(client: &Client) {
    match purge(client).await {
        Ok(()) | Err(Error::Closed | Error::WriterFenced) => {}
        Err(error) => {
            tracing::warn!(%error, "removing the rest of a deleted Session continues later");
        }
    }
}

pub(super) async fn purge(client: &Client) -> Result<(), Error> {
    loop {
        let purged = match client.submit_reclaim(ycoding_store::session::reclaim_next) {
            Ok(receipt) => receipt.await,
            Err(error) => Err(error),
        };
        match purged {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(Error::QueueFull | Error::SnapshotLimit) => {
                crate::exec::sleep(PURGE_RETRY).await;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn delete(
    tx: &mut Write<'_>,
    family: &[LosslessString],
    created: i64,
) -> Result<(), Error> {
    delete_with_receipt(tx, family, created, None)
}

fn delete_with_receipt(
    tx: &mut Write<'_>,
    family: &[LosslessString],
    created: i64,
    receipt: Option<LosslessString>,
) -> Result<(), Error> {
    for member in family {
        let id = match &receipt {
            Some(id) if family.last() == Some(member) => id.clone(),
            _ => random_event_id()?.as_lossless().clone(),
        };
        append(
            tx,
            &NewEvent {
                id,
                aggregate_id: member.clone(),
                created,
                type_: "session.deleted.2".into(),
                data: ObjectEncoder::new().field("sessionID", member).finish(),
            },
        )?;
    }
    Ok(())
}

pub(super) fn family(
    tx: &mut Write<'_>,
    id: &LosslessString,
) -> Result<Vec<LosslessString>, Error> {
    family_with(id, |query| {
        tx.index_range::<SessionTable>("session_parent_idx", query)
    })
}

pub fn family_in_snapshot(
    snapshot: &Snapshot,
    id: &LosslessString,
) -> Result<Vec<LosslessString>, Error> {
    family_with(id, |query| {
        snapshot.index_range::<SessionTable>("session_parent_idx", query)
    })
}

fn family_with(
    id: &LosslessString,
    mut query_index: impl FnMut(IndexQuery<'_>) -> Result<Vec<IndexEntry<Session>>, Error>,
) -> Result<Vec<LosslessString>, Error> {
    let mut ordered = vec![id.clone()];
    let mut seen = BTreeSet::from([id.clone()]);
    let mut cursor = 0;
    while cursor < ordered.len() {
        let prefix = key(&ordered[cursor]);
        let mut after = None;
        loop {
            let page = query_index(IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: PAGE,
            })?;
            if page.is_empty() {
                break;
            }
            after = page.last().map(|entry| entry.cursor.clone());
            for entry in page {
                if seen.insert(entry.record.id.clone()) {
                    ordered.push(entry.record.id);
                }
            }
        }
        cursor += 1;
    }
    ordered.reverse();
    Ok(ordered)
}
