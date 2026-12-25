mod settled;
use super::{
    context_manifest::{parse_manifest, payload_digest},
    history::Entry,
    key, model_history,
    store::Service,
};
use crate::resources::attachment_store;
use crate::skip;
pub use settled::{SETTLE_GRACE_MS, TERMINALS};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, schema::NonNegativeInt, session,
    session_message, session_pending, usage_anchor,
};
use ycoding_store::{
    Client, Error, IndexCursor, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    resources::{Migration, MigrationTable},
    session::{
        AdmissionReceiptTable, AttachmentRetirementTable, ContextState, ContextStateTable,
        Document, Event, EventTable, JobTable, Manifest, ManifestTable, Message, MessageTable,
        Pending, PendingTable, Revision, RevisionTable, SessionTable,
    },
    tuple_key,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Checkpoint {
    pub through: i64,
    pub(super) boundary_id: LosslessString,
    pub manifest_digest: LosslessString,
    pub text: LosslessString,
    pub activated: i64,
    pub state: ContextState,
}

pub(crate) struct ContextFloor {
    pub(crate) lower: Bound<i64>,
    pub(crate) checkpoint: Option<Checkpoint>,
}

pub fn checkpoint(snapshot: &Snapshot, id: &session::Id) -> Result<Option<Checkpoint>, Error> {
    let mut snapshot = snapshot;
    read_checkpoint(&mut snapshot, id)
}

pub(crate) fn checkpoint_in(
    tx: &mut Write<'_>,
    id: &session::Id,
) -> Result<Option<Checkpoint>, Error> {
    read_checkpoint(tx, id)
}

fn read_checkpoint<R: ReadStore + ?Sized>(
    store: &mut R,
    id: &session::Id,
) -> Result<Option<Checkpoint>, Error> {
    let Some(state) = store
        .get::<ContextStateTable>(&key(id.as_lossless()))?
        .filter(|state| {
            state.status.as_str() == Some("active") && state.covered_through_seq.is_some()
        })
    else {
        return Ok(None);
    };
    summary(store, id, state)
}

fn summary<R: ReadStore + ?Sized>(
    store: &mut R,
    id: &session::Id,
    state: ContextState,
) -> Result<Option<Checkpoint>, Error> {
    let blob = state
        .manifest_digest
        .as_ref()
        .map(|digest| store.get::<ManifestTable>(&key(digest)))
        .transpose()?
        .flatten();
    let summary = model_history::prepared_summary_from(id, &state, blob.as_ref(), |id| {
        store.get::<MessageTable>(&key(id))
    })?;
    Ok(summary.map(|summary| Checkpoint {
        through: summary.sequence,
        boundary_id: summary.boundary_id,
        manifest_digest: summary.digest,
        text: summary.text,
        activated: summary.activated,
        state,
    }))
}

pub(super) fn latest_revision(
    tx: &mut Write<'_>,
    session: &LosslessString,
) -> Result<Option<Revision>, Error> {
    let prefix = key(session);
    let first = tx
        .scan::<RevisionTable>(Bound::Included(&prefix), Bound::Unbounded, 1)?
        .pop()
        .filter(|revision| revision.session_id == *session);
    let Some(mut latest) = first else {
        return Ok(None);
    };
    let mut step = 1;
    while step > 0 {
        let next = tx.get::<RevisionTable>(&tuple_key(&[
            KeyPart::String(session),
            KeyPart::I64(latest.revision + step),
        ]))?;
        match next {
            Some(revision) => {
                latest = revision;
                step *= 2;
            }
            None if step == 1 => step = 0,
            None => step = (step / 4).max(1),
        }
    }
    Ok(Some(latest))
}

pub(super) fn checkpoint_before(
    tx: &mut Write<'_>,
    id: &session::Id,
    limit: i64,
) -> Result<Option<Checkpoint>, Error> {
    let session = id.as_lossless();
    let mut next = match tx.get::<ContextStateTable>(&key(session))? {
        Some(state) => tx.get::<RevisionTable>(&tuple_key(&[
            KeyPart::String(session),
            KeyPart::I64(state.revision),
        ]))?,
        None => latest_revision(tx, session)?,
    };
    let mut candidates = VecDeque::with_capacity(SUMMARY_CANDIDATES);
    for _ in 0..REVISION_WALK {
        let Some(revision) = next.take() else {
            break;
        };
        let Some(covered) = revision.covered_through_seq else {
            break;
        };
        let parent = revision.parent_revision;
        if candidates.len() == SUMMARY_CANDIDATES {
            candidates.pop_front();
        }
        candidates.push_back(revision);
        if covered < limit {
            break;
        }
        if let Some(parent) = parent {
            next = tx.get::<RevisionTable>(&tuple_key(&[
                KeyPart::String(session),
                KeyPart::I64(parent),
            ]))?;
        }
    }
    for revision in candidates {
        let found = summary(tx, id, revision_state(revision))?
            .filter(|checkpoint| checkpoint.through < limit);
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

pub(super) fn revision_state(revision: Revision) -> ContextState {
    ContextState {
        session_id: revision.session_id,
        status: "active".into(),
        revision: revision.revision,
        manifest_digest: revision.manifest_digest,
        covered_through_message_id: revision.covered_through_message_id,
        covered_through_seq: revision.covered_through_seq,
        time_activated: revision
            .activation_event_id
            .as_ref()
            .map(|_| revision.time_created),
        activated_event_id: revision.activation_event_id,
        error_code: None,
    }
}

pub(super) fn adopt(
    tx: &mut Write<'_>,
    owner: &LosslessString,
    event: &Event,
    revision: i64,
    checkpoint: Option<(&Checkpoint, &LosslessString)>,
) -> Result<(), Error> {
    let manifest = checkpoint
        .map(|(checkpoint, boundary)| {
            adopted_manifest(tx, checkpoint, boundary, revision, event.created)
        })
        .transpose()?
        .flatten();
    let covered = manifest
        .as_ref()
        .and(checkpoint)
        .map(|(checkpoint, boundary)| (boundary.clone(), checkpoint.through));
    let (message, through) = covered.unzip();
    let activation = manifest.as_ref().map(|_| event.id.clone());
    let revision = Revision {
        session_id: owner.clone(),
        revision,
        parent_revision: (revision > 0).then(|| revision - 1),
        manifest_digest: manifest,
        covered_through_message_id: message,
        covered_through_seq: through,
        activation_sequence: activation.as_ref().map(|_| event.seq),
        activation_event_id: activation,
        time_created: event.created,
    };
    RevisionTable::insert(tx, &revision)?;
    ContextStateTable::put(tx, &revision_state(revision))
}

fn adopted_manifest(
    tx: &mut Write<'_>,
    checkpoint: &Checkpoint,
    boundary: &LosslessString,
    revision: i64,
    now: i64,
) -> Result<Option<LosslessString>, Error> {
    let Some(mut manifest) = tx
        .get::<ManifestTable>(&key(&checkpoint.manifest_digest))?
        .and_then(|blob| parse_manifest(blob.content.value()).ok())
    else {
        return Ok(None);
    };
    let Some(summary) = &mut manifest.summary else {
        return Ok(None);
    };
    summary.covered_through.message_id =
        session_message::Id::new(boundary.clone()).map_err(super::projector::record_error)?;
    manifest.base_context_revision =
        NonNegativeInt::new((revision - 1).max(0)).map_err(super::projector::record_error)?;
    manifest.covered_through = summary.covered_through.clone();
    manifest.exclusions.clear();
    manifest.remote = None;
    let (input_tokens, retained_tokens) = (manifest.input_tokens, manifest.retained_tokens);
    let content = manifest.encode();
    let digest = LosslessString::from(payload_digest(&content));
    ycoding_store::session::hold_manifest(tx, &digest)?;
    if tx.get::<ManifestTable>(&key(&digest))?.is_none() {
        ManifestTable::insert(
            tx,
            &Manifest {
                digest: digest.clone(),
                schema_version: 1,
                content: Document::new(content)?,
                input_tokens,
                retained_tokens,
                time_created: now,
            },
        )?;
    }
    Ok(Some(digest))
}

pub fn checkpoint_message(checkpoint: &Checkpoint) -> Result<Entry, Error> {
    model_history::prepared_entry(
        checkpoint.through,
        checkpoint.text.clone(),
        checkpoint
            .manifest_digest
            .as_str()
            .ok_or(Error::Rejected("manifest digest is not ASCII"))?,
        checkpoint.activated,
    )
}

pub(crate) fn validate_target(
    id: &session::Id,
    message: Option<Message>,
    pruned: impl FnOnce() -> Result<bool, Error>,
) -> Result<Message, Error> {
    match message {
        Some(message) if message.session_id == *id.as_lossless() => Ok(message),
        None if pruned()? => Err(Error::Domain {
            kind: "history_pruned",
            message: "an earlier version removed the history before the compaction summary",
        }),
        _ => Err(Error::Domain {
            kind: "message_not_found",
            message: "Message not found",
        }),
    }
}

pub(crate) fn pruned(snapshot: &Snapshot, id: &session::Id) -> Result<bool, Error> {
    let mut snapshot = snapshot;
    boundary_gone(&mut snapshot, id)
}

pub(crate) fn pruned_in(tx: &mut Write<'_>, id: &session::Id) -> Result<bool, Error> {
    boundary_gone(tx, id)
}

fn boundary_gone<R: ReadStore + ?Sized>(store: &mut R, id: &session::Id) -> Result<bool, Error> {
    let Some(checkpoint) = read_checkpoint(store, id)? else {
        return Ok(false);
    };
    Ok(store
        .get::<MessageTable>(&key(&checkpoint.boundary_id))?
        .is_none())
}

pub(crate) fn context_floor(snapshot: &Snapshot, id: &session::Id) -> Result<ContextFloor, Error> {
    let checkpoint = checkpoint(snapshot, id)?;
    let lower = match &checkpoint {
        Some(checkpoint) => Some(checkpoint.through.saturating_add(1)),
        None => super::history::latest_compaction(snapshot, id)?,
    }
    .map_or(Bound::Unbounded, Bound::Included);
    Ok(ContextFloor { lower, checkpoint })
}

const DAY: i64 = 24 * 60 * 60 * 1000;
const SESSION_PAGE: usize = 200;
const REVISION_WALK: usize = 4096;
const SUMMARY_CANDIDATES: usize = 5;
const EVENT_BATCH: usize = 100;
const RETIREMENT_PAGE: usize = 256;
const RETIREMENT_DELETE_CHUNK: usize = 500;
const ADMISSION_MIGRATION: &str = "session-admission-receipts-v1";
const CONTEXT_OBSERVED: &str = "session.context.observed.1";
const LATEST_TYPES: [&str; 8] = [
    CONTEXT_OBSERVED,
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.interrupted.1",
    "session.execution.failed.1",
    "session.step.started.1",
    "session.step.ended.1",
    "session.step.failed.1",
];
const MESSAGE_EVENT_TYPES: [&str; 22] = [
    "session.synthetic.1",
    CONTEXT_OBSERVED,
    "session.skill.activated.1",
    "session.skill.deactivated.1",
    "session.shell.started.1",
    "session.shell.ended.1",
    "session.step.started.1",
    "session.step.ended.1",
    "session.text.started.1",
    "session.text.ended.1",
    "session.reasoning.started.1",
    "session.reasoning.ended.1",
    "session.tool.input.started.1",
    "session.tool.input.ended.1",
    "session.tool.called.1",
    "session.tool.progress.1",
    "session.tool.success.1",
    "session.retry.scheduled.1",
    "session.input.consumed.1",
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.interrupted.1",
];

#[cfg(unix)]
pub fn free_bytes(directory: &std::path::Path) -> Result<u64, Error> {
    use std::os::unix::ffi::OsStrExt;
    let directory = std::ffi::CString::new(directory.as_os_str().as_bytes())
        .map_err(|_| Error::Rejected("invalid backup directory"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(directory.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stats = unsafe { stats.assume_init() };
    Ok(u64::try_from(u128::from(stats.f_bavail) * u128::from(stats.f_frsize)).unwrap_or(u64::MAX))
}

#[cfg(windows)]
pub fn free_bytes(directory: &std::path::Path) -> Result<u64, Error> {
    use std::os::windows::ffi::OsStrExt;
    let directory = directory
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut available = 0;
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            directory.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(available)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    pub messages: usize,
    pub events: usize,
}

#[derive(Debug, Default)]
pub struct Sweep {
    pub pruned: Pruned,
    pub failures: Vec<(session::Id, Error)>,
}

impl Service {
    pub async fn prepare_history_pruning(&self, now: i64) -> Result<bool, Error> {
        let client = self.client.clone();
        let status = crate::exec::spawn_blocking(move || client.prepare_pruning(now, free_bytes))
            .await
            .map_err(|_| Error::WriterPanicked)??;
        match status {
            ycoding_store::backup::Status::Ready => Ok(true),
            ycoding_store::backup::Status::Blocked { notice } => {
                if let Some(reason) = notice {
                    tracing::warn!(%reason, "Session history pruning paused: verified backup unavailable");
                }
                Ok(false)
            }
        }
    }

    pub async fn prune_history<F, L>(&self, now: i64, active: F, limit: L) -> Result<Sweep, Error>
    where
        F: Fn() -> Vec<session::Id> + Clone + Send + 'static,
        L: Fn(&LosslessString) -> Result<usize, Error> + Clone + Send + 'static,
    {
        let mut sweep = Sweep::default();
        let mut after: Option<Vec<u8>> = None;
        loop {
            let client = self.client.clone();
            let cursor = after.clone();
            let page = crate::exec::spawn_blocking(move || {
                skip::page::<SessionTable>(
                    &client.snapshot()?,
                    cursor.as_deref(),
                    SESSION_PAGE,
                    "history pruning",
                )
            })
            .await
            .map_err(|_| Error::WriterPanicked)??;
            for row in page.records {
                let Ok(id) = session::Id::new(row.id.clone()) else {
                    let id = row.id.to_utf8().unwrap_or_default();
                    skip::report("history pruning", &id, skip::UNUSABLE);
                    continue;
                };
                match self
                    .prune_settled(&id, now, active.clone(), limit.clone())
                    .await
                {
                    Ok(pruned) => {
                        sweep.pruned.messages += pruned.messages;
                        sweep.pruned.events += pruned.events;
                    }
                    Err(error) => sweep.failures.push((id.clone(), error)),
                }
                crate::exec::yield_now().await;
            }
            let Some(next) = page.next else {
                return Ok(sweep);
            };
            after = Some(next);
        }
    }

    pub async fn sweep_retired_attachments(
        &self,
        attachments: &attachment_store::Store,
    ) -> Result<usize, attachment_store::Error> {
        sweep_retired_attachments(&self.client, attachments).await
    }

    pub async fn backfill_admissions(&self) -> Result<(), Error> {
        let client = self.client.clone();
        if crate::exec::spawn_blocking(move || {
            Ok::<_, Error>(
                client
                    .snapshot()?
                    .get::<MigrationTable>(&key(&ADMISSION_MIGRATION.into()))?
                    .is_some(),
            )
        })
        .await
        .map_err(|_| Error::WriterPanicked)??
        {
            return Ok(());
        }
        const STAGE: &str = "Session admission projection";
        let mut after = None;
        let mut skipped = 0;
        loop {
            let client = self.client.clone();
            let cursor = after.clone();
            let page = crate::exec::spawn_blocking(move || {
                skip::page::<SessionTable>(
                    &client.snapshot()?,
                    cursor.as_deref(),
                    SESSION_PAGE,
                    STAGE,
                )
            })
            .await
            .map_err(|_| Error::WriterPanicked)??;
            skipped += page.skipped;
            for session in page.records {
                let mut cursor = None;
                loop {
                    let id = session.id.clone();
                    let start = cursor.clone();
                    let next = self
                        .client
                        .submit_background(move |tx| {
                            backfill_admission_page(tx, &id, start.as_ref())
                        })?
                        .await;
                    let next = match next {
                        Ok(next) => next,
                        Err(error) if error.stops_start() => return Err(error),
                        Err(_) => {
                            let id = session.id.to_utf8().unwrap_or_default();
                            skip::report(STAGE, &id, skip::UNUSABLE);
                            skipped += 1;
                            None
                        }
                    };
                    let Some(next) = next else {
                        break;
                    };
                    cursor = Some(next);
                    crate::exec::yield_now().await;
                }
            }
            let Some(next) = page.next else {
                break;
            };
            after = Some(next);
        }
        if skipped > 0 {
            return Ok(());
        }
        self.client
            .submit_background(|tx| {
                if tx
                    .get::<MigrationTable>(&key(&ADMISSION_MIGRATION.into()))?
                    .is_none()
                {
                    MigrationTable::insert(
                        tx,
                        &Migration {
                            name: ADMISSION_MIGRATION.into(),
                            time_completed: i64::try_from(
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map_err(|_| Error::Rejected("clock precedes epoch"))?
                                    .as_millis(),
                            )
                            .unwrap_or(i64::MAX),
                        },
                    )?;
                }
                Ok(())
            })?
            .await?;
        Ok(())
    }
}

fn backfill_admission_page(
    tx: &mut Write<'_>,
    session: &LosslessString,
    cursor: Option<&IndexCursor>,
) -> Result<Option<IndexCursor>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(session),
        KeyPart::String(&"session.input.admitted.1".into()),
    ]);
    let rows = tx.index_range::<EventTable>(
        "event_aggregate_type_seq_idx",
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Ascending,
            after: cursor,
            limit: EVENT_BATCH,
        },
    )?;
    for row in &rows {
        let id = field(&row.record.data, "inputID")
            .ok_or(Error::Rejected("admitted input ID missing"))?;
        let id = session_message::Id::decode(id).map_err(super::projector::record_error)?;
        if tx
            .get::<AdmissionReceiptTable>(&key(id.as_lossless()))?
            .is_some()
        {
            continue;
        }
        let input =
            field(&row.record.data, "input").ok_or(Error::Rejected("admitted input missing"))?;
        let input =
            session_pending::Message::decode(input).map_err(super::projector::record_error)?;
        let (kind, data, delivery) = match input {
            session_pending::Message::User(user) => {
                ("user", user.data.encode(), user.delivery.encode())
            }
            session_pending::Message::Synthetic(synthetic) => (
                "synthetic",
                synthetic.data.encode(),
                synthetic.delivery.encode(),
            ),
        };
        let JsonValue::String(delivery) = delivery else {
            return Err(Error::Rejected("invalid admission delivery"));
        };
        let cause = field(&row.record.data, "causedBy")
            .map(usage_anchor::Ref::decode)
            .transpose()
            .map_err(super::projector::record_error)?;
        AdmissionReceiptTable::insert(
            tx,
            &super::pending::receipt(
                &Pending {
                    id: id.as_lossless().clone(),
                    session_id: session.clone(),
                    type_: kind.into(),
                    data,
                    delivery: Some(delivery),
                    admitted_seq: row.record.seq,
                    time_created: row.record.created,
                },
                cause,
            )?,
        )?;
    }
    Ok(rows.last().map(|row| row.cursor.clone()))
}

trait ReadStore {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error>;
    fn index_range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<ycoding_store::IndexEntry<T::Record>>, Error>;
}

impl ReadStore for Write<'_> {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        Write::get::<T>(self, key)
    }

    fn index_range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<ycoding_store::IndexEntry<T::Record>>, Error> {
        Write::index_range::<T>(self, index, query)
    }
}

impl ReadStore for &Snapshot {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        Snapshot::get::<T>(self, key)
    }

    fn index_range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<ycoding_store::IndexEntry<T::Record>>, Error> {
        Snapshot::index_range::<T>(self, index, query)
    }
}

fn compacting<R: ReadStore + ?Sized>(
    store: &mut R,
    status: &str,
    session: &LosslessString,
) -> Result<bool, Error> {
    let prefix = key(&LosslessString::from(status));
    let mut after = None;
    loop {
        let rows = store.index_range::<JobTable>(
            "session_compaction_job_recovery_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if rows.iter().any(|row| &row.record.session_id == session) {
            return Ok(true);
        }
        let Some(last) = rows.last() else {
            return Ok(false);
        };
        after = Some(last.cursor.clone());
    }
}

fn field<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&name.into()),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum LiveTable {
    Message,
    Event,
    Pending,
}

#[derive(Clone)]
struct LiveWitness {
    table: LiveTable,
    primary_key: Vec<u8>,
}

pub async fn sweep_retired_attachments(
    client: &Client,
    attachments: &attachment_store::Store,
) -> Result<usize, attachment_store::Error> {
    if client
        .snapshot()?
        .scan::<AttachmentRetirementTable>(Bound::Unbounded, Bound::Unbounded, 1)?
        .is_empty()
    {
        return Ok(0);
    }
    let scan_client = client.clone();
    let scan_attachments = attachments.clone();
    let (lease, unlinked, live, removed) =
        crate::exec::spawn_blocking(move || -> Result<_, attachment_store::Error> {
            let lease = scan_attachments.retirement_lease()?;
            let snapshot = scan_client.snapshot()?;
            let mut candidates = BTreeSet::new();
            let mut after: Option<Vec<u8>> = None;
            loop {
                let rows = snapshot.scan::<AttachmentRetirementTable>(
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    RETIREMENT_PAGE,
                )?;
                let Some(last) = rows.last() else {
                    break;
                };
                after = Some(AttachmentRetirementTable::primary_key(last));
                for row in rows {
                    if let Some(digest) = row.digest.as_str() {
                        candidates.insert(digest.to_owned());
                    }
                }
            }
            if candidates.is_empty() {
                return Ok((lease, Vec::new(), Vec::new(), 0));
            }
            let mut remaining = candidates;
            let mut live = Vec::new();
            scan_live_table::<MessageTable>(
                &snapshot,
                LiveTable::Message,
                &mut remaining,
                &mut live,
                |row| &row.data,
            )?;
            scan_live_table::<PendingTable>(
                &snapshot,
                LiveTable::Pending,
                &mut remaining,
                &mut live,
                |row| &row.data,
            )?;
            scan_live_table::<EventTable>(
                &snapshot,
                LiveTable::Event,
                &mut remaining,
                &mut live,
                |row| &row.data,
            )?;
            drop(snapshot);
            let mut unlinked = Vec::with_capacity(remaining.len());
            let mut removed = 0usize;
            for digest in remaining {
                match scan_attachments.remove_blob(&digest) {
                    Ok(deleted) => {
                        if deleted {
                            removed += 1;
                        }
                        unlinked.push(digest);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "deferred managed attachment removal failed");
                    }
                }
            }
            Ok((lease, unlinked, live, removed))
        })
        .await
        .map_err(|_| attachment_store::Error::Storage(Error::WriterPanicked))??;
    for chunk in unlinked.chunks(RETIREMENT_DELETE_CHUNK) {
        let chunk = chunk.to_vec();
        client
            .submit_reclaim(move |tx| {
                for digest in chunk {
                    tx.delete::<AttachmentRetirementTable>(&key(&digest.into()))?;
                }
                Ok(())
            })?
            .await?;
    }
    for chunk in live.chunks(RETIREMENT_DELETE_CHUNK) {
        let chunk = chunk.to_vec();
        client
            .submit_reclaim(move |tx| {
                for (digest, witness) in chunk {
                    if witness_still_references(tx, &witness, &digest)? {
                        tx.delete::<AttachmentRetirementTable>(&key(&digest.into()))?;
                    }
                }
                Ok(())
            })?
            .await?;
    }
    drop(lease);
    Ok(removed)
}

fn scan_live_table<T: TableSpec>(
    snapshot: &Snapshot,
    table: LiveTable,
    remaining: &mut BTreeSet<String>,
    live: &mut Vec<(String, LiveWitness)>,
    data_of: impl Fn(&T::Record) -> &JsonValue,
) -> Result<(), Error> {
    if remaining.is_empty() {
        return Ok(());
    }
    let mut after: Option<Vec<u8>> = None;
    loop {
        let rows = snapshot.scan::<T>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            RETIREMENT_PAGE,
        )?;
        let Some(last) = rows.last() else {
            return Ok(());
        };
        after = Some(T::primary_key(last));
        for row in rows {
            let digests = attachment_store::migration::managed_digests(data_of(&row));
            if digests.is_empty() {
                continue;
            }
            let mut primary_key = None;
            for digest in digests {
                if remaining.remove(&digest) {
                    let key = primary_key
                        .get_or_insert_with(|| T::primary_key(&row))
                        .clone();
                    live.push((
                        digest,
                        LiveWitness {
                            table,
                            primary_key: key,
                        },
                    ));
                    if remaining.is_empty() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn witness_still_references(
    tx: &mut Write<'_>,
    witness: &LiveWitness,
    digest: &str,
) -> Result<bool, Error> {
    let data = match witness.table {
        LiveTable::Message => tx
            .get::<MessageTable>(&witness.primary_key)?
            .map(|row| row.data),
        LiveTable::Event => tx
            .get::<EventTable>(&witness.primary_key)?
            .map(|row| row.data),
        LiveTable::Pending => tx
            .get::<PendingTable>(&witness.primary_key)?
            .map(|row| row.data),
    };
    Ok(data
        .is_some_and(|data| attachment_store::migration::managed_digests(&data).contains(digest)))
}
