use super::{
    key,
    projector::{append, random_event_id},
    step_boundary::{Keyed, Registry},
    store::Service,
};
use std::{
    collections::BTreeSet,
    ops::Bound,
    sync::{Arc, OnceLock},
};
use ycoding_schema::{LosslessString, ObjectEncoder, session};
use ycoding_store::{
    Client, Error, IndexEntry, IndexOrder, IndexQuery, Snapshot, Write,
    session::{Event, EventTable, NewEvent, Session, SessionTable},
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

type CommandLock = Arc<maitake_sync::Mutex<()>>;

struct CommandGuard {
    _lock: maitake_sync::OwnedMutexGuard<(), maitake_sync::blocking::DefaultMutex>,
    _entry: Arc<Keyed<CommandLock>>,
}

#[derive(Clone)]
pub struct RemovalIntent {
    service: Service,
    id: session::Id,
    receipt: Option<LosslessString>,
    _guard: Option<Arc<CommandGuard>>,
}

fn check_receipt(event: &Event, target: &LosslessString) -> Result<(), Error> {
    if &event.aggregate_id != target || event.type_.as_str() != Some("session.deleted.2") {
        return Err(Error::Domain {
            kind: "input_identity",
            message: "deletion command has another owner",
        });
    }
    Ok(())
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
        match self.begin_removal(id, command).await? {
            Some(intent) => intent.commit(covered).await,
            None => Ok(Removal::Replayed),
        }
    }

    pub async fn begin_removal(
        &self,
        id: &session::Id,
        command: Option<&LosslessString>,
    ) -> Result<Option<RemovalIntent>, Error> {
        static COMMANDS: OnceLock<Registry<CommandLock>> = OnceLock::new();
        let receipt = command.map(receipt);
        let guard = if let Some(event_id) = &receipt {
            let identity = std::ptr::from_ref(self.client.metadata()).addr();
            let entry = Keyed::acquire(
                COMMANDS.get_or_init(Default::default),
                format!(
                    "{identity}:{}",
                    event_id.as_str().expect("generated deletion ID")
                )
                .into(),
                || Arc::new(maitake_sync::Mutex::new(())),
            );
            let lock = Arc::clone(&*entry).lock_owned().await;
            let client = self.client.clone();
            let event_key = key(event_id);
            let existing = crate::exec::spawn_blocking(move || {
                client.control_snapshot()?.get::<EventTable>(&event_key)
            })
            .await
            .map_err(|_| Error::Rejected("Session removal receipt read failed"))??;
            if let Some(event) = existing {
                check_receipt(&event, id.as_lossless())?;
                return Ok(None);
            }
            Some(Arc::new(CommandGuard {
                _lock: lock,
                _entry: entry,
            }))
        } else {
            None
        };
        Ok(Some(RemovalIntent {
            service: self.clone(),
            id: id.clone(),
            receipt,
            _guard: guard,
        }))
    }
}

impl RemovalIntent {
    pub async fn commit(
        &self,
        covered: Option<BTreeSet<LosslessString>>,
    ) -> Result<Removal, Error> {
        let intent = self.clone();
        let priority = crate::exec::WritePriority::current();
        let (settle, settled) = futures_channel::oneshot::channel();
        crate::exec::spawn(crate::exec::with_write_priority(priority, async move {
            let result = intent.commit_removal(covered).await;
            let client = intent.service.client.clone();
            drop(intent);
            let removed = match &result {
                Ok(Removal::Committed(ids)) => ids
                    .iter()
                    .map(|id| id.as_lossless().clone())
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            let _ = settle.send(result);
            if !removed.is_empty() {
                super::autonomy::release_removed(&client, &removed).await;
                finish(&client).await;
            }
        }))
        .detach();
        settled
            .await
            .map_err(|_| Error::Rejected("Session removal task failed"))?
    }

    async fn commit_removal(
        &self,
        covered: Option<BTreeSet<LosslessString>>,
    ) -> Result<Removal, Error> {
        let id = self.id.as_lossless().clone();
        let client = self.service.client.clone();
        let root = id.clone();
        let members = crate::exec::spawn_blocking(move || {
            family_in_snapshot(&client.control_snapshot()?, &root)
        })
        .await
        .map_err(|_| Error::Rejected("Session family read failed"))??;
        for member in members {
            let member =
                session::Id::new(member).map_err(|error| Error::Record(Box::new(error)))?;
            self.service.forks_ready(&member).await?;
        }
        let receipt = self.receipt.clone();
        let created = chrono::Utc::now().timestamp_millis();
        self.service
            .client
            .submit_deletion(move |tx| {
                if let Some(key_id) = &receipt
                    && let Some(event) = tx.get::<EventTable>(&key(key_id))?
                {
                    check_receipt(&event, &id)?;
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
