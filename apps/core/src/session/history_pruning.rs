mod settled;
use super::{history::Entry, key, model_history, store::Service};
use crate::resources::attachment_store;
use crate::skip;
pub use settled::{SETTLE_GRACE_MS, TERMINALS};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, session, session_message,
    session_pending, usage_anchor,
};
use ycoding_store::{
    Client, Error, IndexCursor, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    resources::{Migration, MigrationTable},
    session::{
        AdmissionReceiptTable, AttachmentRetirement, AttachmentRetirementTable, ContextState,
        ContextStateTable, Event, EventTable, Job, JobTable, ManifestTable, Message, MessageTable,
        Pending, PendingTable, PruneBatch, RevisionTable, SessionTable, prune_events,
        prune_messages,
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
    pub ended: i64,
    pub job: LosslessString,
    pub state: ContextState,
}

pub(crate) struct Floor {
    pub(crate) lower: Bound<i64>,
    pub(crate) checkpoint: Option<Checkpoint>,
}

/// The active valid local summary checkpoint of a Session whose manifest an ended compaction job carries.
pub fn checkpoint(snapshot: &Snapshot, id: &session::Id) -> Result<Option<Checkpoint>, Error> {
    let Some(state) = snapshot
        .get::<ContextStateTable>(&key(id.as_lossless()))?
        .filter(|state| {
            state.status.as_str() == Some("active") && state.covered_through_seq.is_some()
        })
    else {
        return Ok(None);
    };
    let Some(summary) = model_history::prepared_summary(snapshot, id, &state)? else {
        return Ok(None);
    };
    let Some((job, ended)) = ended_job(id, |after| {
        snapshot.index::<JobTable>(
            "session_compaction_job_manifest_idx",
            &key(&summary.digest),
            after,
            128,
        )
    })?
    else {
        return Ok(None);
    };
    Ok(Some(Checkpoint {
        through: summary.sequence,
        boundary_id: summary.boundary_id,
        manifest_digest: summary.digest,
        text: summary.text,
        activated: summary.activated,
        ended,
        job,
        state,
    }))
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

pub(crate) fn checkpoint_in(
    tx: &mut Write<'_>,
    id: &session::Id,
) -> Result<Option<Checkpoint>, Error> {
    let Some(state) = tx
        .get::<ContextStateTable>(&key(id.as_lossless()))?
        .filter(|state| {
            state.status.as_str() == Some("active") && state.covered_through_seq.is_some()
        })
    else {
        return Ok(None);
    };
    let blob = state
        .manifest_digest
        .as_ref()
        .map(|digest| tx.get::<ManifestTable>(&key(digest)))
        .transpose()?
        .flatten();
    let Some(summary) = model_history::prepared_summary_from(id, &state, blob.as_ref(), |id| {
        tx.get::<MessageTable>(&key(id))
    })?
    else {
        return Ok(None);
    };
    let ended = ended_job(id, |after| {
        tx.index::<JobTable>(
            "session_compaction_job_manifest_idx",
            &key(&summary.digest),
            after,
            128,
        )
    })?;
    Ok(ended.map(|(job, ended)| Checkpoint {
        through: summary.sequence,
        boundary_id: summary.boundary_id,
        manifest_digest: summary.digest,
        text: summary.text,
        activated: summary.activated,
        ended,
        job,
        state,
    }))
}

pub(crate) fn validate_target(
    id: &session::Id,
    message: Option<&Message>,
    load: impl FnOnce() -> Result<Option<Checkpoint>, Error>,
) -> Result<Option<Checkpoint>, Error> {
    if message.is_some_and(|message| message.session_id != *id.as_lossless()) {
        return Err(Error::Domain {
            kind: "message_not_found",
            message: "Message not found",
        });
    }
    let checkpoint = load()?;
    if checkpoint
        .as_ref()
        .is_some_and(|checkpoint| message.is_none_or(|message| message.seq <= checkpoint.through))
    {
        return Err(Error::Domain {
            kind: "history_pruned",
            message: "history through the compaction checkpoint was removed",
        });
    }
    if message.is_none() {
        return Err(Error::Domain {
            kind: "message_not_found",
            message: "Message not found",
        });
    }
    Ok(checkpoint)
}

/// First sequence of retained canonical history: past the completed legacy checkpoint and the qualifying summary checkpoint.
pub(crate) fn retained_floor(snapshot: &Snapshot, id: &session::Id) -> Result<Floor, Error> {
    let checkpoint = checkpoint(snapshot, id)?;
    let lower = match &checkpoint {
        Some(checkpoint) => Some(checkpoint.through.saturating_add(1)),
        None => super::history::latest_compaction(snapshot, id)?,
    }
    .map_or(Bound::Unbounded, Bound::Included);
    Ok(Floor { lower, checkpoint })
}

fn ended_job(
    id: &session::Id,
    mut page: impl FnMut(Option<&[u8]>) -> Result<Vec<Job>, Error>,
) -> Result<Option<(LosslessString, i64)>, Error> {
    let mut after = None;
    let mut ended = None;
    loop {
        let jobs = page(after.as_deref())?;
        let Some(last) = jobs.last() else { break };
        after = Some(JobTable::primary_key(last));
        for job in jobs.into_iter().filter(|job| {
            job.session_id == *id.as_lossless() && job.status.as_str() == Some("ended")
        }) {
            if let Some(time) = job.time_ended
                && ended.as_ref().is_none_or(|(_, previous)| time > *previous)
            {
                ended = Some((job.id, time));
            }
        }
    }
    Ok(ended)
}

fn ended_jobs(snapshot: &Snapshot, id: &session::Id) -> Result<Vec<(Job, i64)>, Error> {
    let status = LosslessString::from("ended");
    let prefix = tuple_key(&[
        KeyPart::String(&status),
        KeyPart::Null,
        KeyPart::String(id.as_lossless()),
    ]);
    let mut jobs = Vec::new();
    let mut after = None;
    loop {
        let rows = snapshot.index_range::<JobTable>(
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
        let Some(last) = rows.last() else {
            return Ok(jobs);
        };
        after = Some(last.cursor.clone());
        jobs.extend(rows.into_iter().filter_map(|row| {
            let ended = row.record.time_ended?;
            Some((row.record, ended))
        }));
    }
}

const DAY: i64 = 24 * 60 * 60 * 1000;
pub const ERROR_RETENTION: i64 = 7 * DAY;
const SESSION_PAGE: usize = 200;
const MESSAGE_BATCH: usize = 50;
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
const ERROR_EVENT_TYPES: [&str; 4] = [
    "session.step.failed.1",
    "session.tool.failed.1",
    "session.execution.failed.1",
    "session.compaction.failed.2",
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

struct Target {
    session: LosslessString,
    digest: LosslessString,
    through: i64,
    job: LosslessString,
    state: ContextState,
}

#[derive(Clone)]
struct EventPlan {
    floor: i64,
    error_floor: i64,
    latest: BTreeSet<i64>,
    messages: BTreeSet<LosslessString>,
    shells: BTreeSet<LosslessString>,
    admissions: BTreeMap<LosslessString, i64>,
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
                for result in [
                    self.prune_settled(&id, now, active.clone(), limit.clone())
                        .await,
                    self.prune_compacted(&id, now, active.clone()).await,
                ] {
                    match result {
                        Ok(pruned) => {
                            sweep.pruned.messages += pruned.messages;
                            sweep.pruned.events += pruned.events;
                        }
                        Err(error) => sweep.failures.push((id.clone(), error)),
                    }
                }
                crate::exec::yield_now().await;
            }
            let Some(next) = page.next else {
                return Ok(sweep);
            };
            after = Some(next);
        }
    }

    pub async fn prune_compacted<F>(
        &self,
        id: &session::Id,
        now: i64,
        active: F,
    ) -> Result<Pruned, Error>
    where
        F: Fn() -> Vec<session::Id> + Clone + Send + 'static,
    {
        let client = self.client.clone();
        let session_id = id.clone();
        let Some(checkpoint) = crate::exec::spawn_blocking(move || {
            let snapshot = client.snapshot()?;
            checkpoint(&snapshot, &session_id)
        })
        .await
        .map_err(|_| Error::WriterPanicked)??
        else {
            return Ok(Pruned::default());
        };
        let target = Arc::new(Target {
            session: id.as_lossless().clone(),
            digest: checkpoint.manifest_digest,
            through: checkpoint.through,
            job: checkpoint.job,
            state: checkpoint.state,
        });
        self.prepare_admission_receipts(&target, &active).await?;
        let mut backup_ready = false;
        let Some(messages) = self
            .batches(
                target.clone(),
                active.clone(),
                now,
                &mut backup_ready,
                |tx, target, after, retain| {
                    if after.is_none()
                        && tx
                            .get::<ycoding_store::session::TranscriptCheckpointTable>(&key(
                                &target.session,
                            ))?
                            .is_none()
                    {
                        let id = session::Id::new(target.session.clone())
                            .map_err(|_| Error::Incompatible("invalid checkpoint owner"))?;
                        super::transcript::checkpoint(tx, &id)?;
                    }
                    let candidates = RefCell::new(BTreeSet::new());
                    let batch = prune_messages(
                        tx,
                        &target.session,
                        target.through.saturating_add(1),
                        after,
                        MESSAGE_BATCH,
                        |message| {
                            let keep = retain(
                                message.type_.as_str() == Some("compaction")
                                    && matches!(
                                        field(&message.data, "jobID"),
                                        Some(JsonValue::String(_))
                                    ),
                            );
                            if !keep {
                                candidates.borrow_mut().extend(
                                    attachment_store::migration::managed_digests(&message.data),
                                );
                            }
                            keep
                        },
                    )?;
                    for digest in candidates.into_inner() {
                        AttachmentRetirementTable::put(
                            tx,
                            &AttachmentRetirement {
                                digest: digest.into(),
                            },
                        )?;
                    }
                    Ok(batch)
                },
            )
            .await?
        else {
            return Ok(Pruned::default());
        };
        let plan = {
            let client = self.client.clone();
            let session_id = id.clone();
            let target = target.clone();
            Arc::new(
                crate::exec::spawn_blocking(move || {
                    event_plan(&client.snapshot()?, &session_id, &target, now)
                })
                .await
                .map_err(|_| Error::WriterPanicked)??,
            )
        };
        let events = self
            .batches(
                target,
                active,
                now,
                &mut backup_ready,
                move |tx, target, after, retain| {
                    let mut plan = (*plan).clone();
                    kept_messages(tx, target, &mut plan)?;
                    let candidates = RefCell::new(BTreeSet::new());
                    let batch = prune_events(
                        tx,
                        &target.session,
                        plan.floor,
                        after,
                        EVENT_BATCH,
                        |event| {
                            let keep = retain(!deletable(event, &plan));
                            if !keep {
                                candidates.borrow_mut().extend(
                                    attachment_store::migration::managed_digests(&event.data),
                                );
                            }
                            keep
                        },
                    )?;
                    for digest in candidates.into_inner() {
                        AttachmentRetirementTable::put(
                            tx,
                            &AttachmentRetirement {
                                digest: digest.into(),
                            },
                        )?;
                    }
                    Ok(batch)
                },
            )
            .await?
            .unwrap_or_default();
        Ok(Pruned { messages, events })
    }

    async fn batches<F, S>(
        &self,
        target: Arc<Target>,
        active: F,
        now: i64,
        backup_ready: &mut bool,
        step: S,
    ) -> Result<Option<usize>, Error>
    where
        F: Fn() -> Vec<session::Id> + Clone + Send + 'static,
        S: Fn(
                &mut Write<'_>,
                &Target,
                Option<&IndexCursor>,
                &dyn Fn(bool) -> bool,
            ) -> Result<PruneBatch, Error>
            + Clone
            + Send
            + 'static,
    {
        let mut deleted = 0;
        let mut after = None;
        loop {
            let (target, active, step, cursor) =
                (target.clone(), active.clone(), step.clone(), after.clone());
            let ready = *backup_ready;
            let batch = self
                .client
                .submit_reclaim(move |tx| {
                    if !eligible(tx, &target, &active())? {
                        return Ok(None);
                    }
                    let found = Cell::new(false);
                    let batch = step(tx, &target, cursor.as_ref(), &|retain| {
                        if !ready && !retain {
                            found.set(true);
                        }
                        !ready || retain
                    })?;
                    Ok(Some((batch, found.get())))
                })?
                .await?;
            let Some((batch, needs_backup)) = batch else {
                return Ok(Some(deleted));
            };
            if needs_backup {
                if !self.prepare_history_pruning(now).await? {
                    return Ok(None);
                }
                *backup_ready = true;
                continue;
            }
            deleted += batch.deleted;
            let Some(next) = batch.next else {
                return Ok(Some(deleted));
            };
            after = Some(next);
            crate::exec::yield_now().await;
        }
    }

    async fn prepare_admission_receipts<F>(&self, target: &Target, active: &F) -> Result<(), Error>
    where
        F: Fn() -> Vec<session::Id> + Clone + Send + 'static,
    {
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
        let mut after = None;
        loop {
            let (target_session, target_digest, through, state, job, active, cursor) = (
                target.session.clone(),
                target.digest.clone(),
                target.through,
                target.state.clone(),
                target.job.clone(),
                active.clone(),
                after.clone(),
            );
            let page = self
                .client
                .submit_background(move |tx| {
                    let target = Target {
                        session: target_session,
                        digest: target_digest,
                        through,
                        state,
                        job,
                    };
                    if !eligible(tx, &target, &active())? {
                        return Ok(None);
                    }
                    Ok(Some(backfill_admission_page(
                        tx,
                        &target.session,
                        target.through,
                        cursor.as_ref(),
                    )?))
                })?
                .await?;
            let Some(Some(cursor)) = page else {
                return Ok(());
            };
            after = Some(cursor);
            crate::exec::yield_now().await;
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
                            backfill_admission_page(tx, &id, i64::MAX, start.as_ref())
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
    through: i64,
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
        if row.record.seq > through {
            break;
        }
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
    Ok(if rows.last().is_some_and(|row| row.record.seq > through) {
        None
    } else {
        rows.last().map(|row| row.cursor.clone())
    })
}

fn eligible(tx: &mut Write<'_>, target: &Target, active: &[session::Id]) -> Result<bool, Error> {
    if active.iter().any(|id| id.as_lossless() == &target.session)
        || super::execution::interrupted::open(tx, &target.session)?
    {
        return Ok(false);
    }
    let session_key = key(&target.session);
    if tx
        .get::<SessionTable>(&session_key)?
        .is_none_or(|session| session.revert.is_some())
    {
        return Ok(false);
    }
    if !tx
        .get::<ContextStateTable>(&session_key)?
        .is_some_and(|state| state == target.state)
    {
        return Ok(false);
    }
    let session =
        session::Id::new(target.session.clone()).map_err(|e| Error::Record(Box::new(e)))?;
    if !checkpoint_in(tx, &session)?.is_some_and(|checkpoint| {
        checkpoint.through == target.through && checkpoint.manifest_digest == target.digest
    }) {
        return Ok(false);
    }
    if !tx.get::<JobTable>(&key(&target.job))?.is_some_and(|job| {
        job.session_id == target.session
            && job.manifest_digest.as_ref() == Some(&target.digest)
            && job.status.as_str() == Some("ended")
            && job.time_ended.is_some()
    }) {
        return Ok(false);
    }
    for status in ["pending", "running"] {
        if compacting(tx, status, &target.session)? {
            return Ok(false);
        }
    }
    Ok(true)
}

trait ReadStore {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error>;
    fn index<T: TableSpec>(
        &mut self,
        index: &str,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error>;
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

    fn index<T: TableSpec>(
        &mut self,
        index: &str,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        Write::index::<T>(self, index, prefix, after, limit)
    }

    fn index_range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<ycoding_store::IndexEntry<T::Record>>, Error> {
        Write::index_range::<T>(self, index, query)
    }
}

impl ReadStore for Snapshot {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        Snapshot::get::<T>(self, key)
    }

    fn index<T: TableSpec>(
        &mut self,
        index: &str,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<T::Record>, Error> {
        Snapshot::index::<T>(self, index, prefix, after, limit)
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

fn event_plan(
    snapshot: &Snapshot,
    id: &session::Id,
    target: &Target,
    now: i64,
) -> Result<EventPlan, Error> {
    let activation = snapshot
        .get::<RevisionTable>(&tuple_key(&[
            KeyPart::String(id.as_lossless()),
            KeyPart::I64(target.state.revision),
        ]))?
        .and_then(|revision| revision.activation_sequence)
        .unwrap_or(target.through);
    let expired = ended_jobs(snapshot, id)?
        .into_iter()
        .filter(|(_, ended)| *ended <= now.saturating_sub(ERROR_RETENTION))
        .filter_map(|(job, _)| job.manifest_digest)
        .map(|digest| {
            Ok(snapshot
                .get::<ManifestTable>(&key(&digest))?
                .and_then(|blob| covered_seq(blob.content.value())))
        })
        .collect::<Result<Vec<_>, Error>>()?
        .into_iter()
        .flatten()
        .max();
    Ok(EventPlan {
        floor: activation,
        error_floor: target.through.min(expired.unwrap_or(0)),
        latest: latest_events(snapshot, &target.session)?,
        messages: BTreeSet::new(),
        shells: BTreeSet::new(),
        admissions: BTreeMap::new(),
    })
}

fn kept_messages(tx: &mut Write<'_>, target: &Target, plan: &mut EventPlan) -> Result<(), Error> {
    let mut after_receipt = None;
    loop {
        let rows = tx.index_range::<AdmissionReceiptTable>(
            "session_admission_receipt_session_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&key(&target.session)),
                order: IndexOrder::Ascending,
                after: after_receipt.as_ref(),
                limit: 128,
            },
        )?;
        let Some(last) = rows.last() else {
            break;
        };
        after_receipt = Some(last.cursor.clone());
        for row in rows {
            let receipt = row.record;
            if receipt.admitted_seq <= target.through
                && tx.get::<PendingTable>(&key(&receipt.id))?.is_none()
            {
                plan.admissions.insert(receipt.id, receipt.admitted_seq);
            }
        }
    }
    let prefix = key(&target.session);
    let upper = tuple_key(&[
        KeyPart::String(&target.session),
        KeyPart::I64(target.through.max(plan.floor)),
    ]);
    let mut after = None;
    loop {
        let rows = tx.index_range::<MessageTable>(
            "session_message_session_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Excluded(&upper),
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        let Some(last) = rows.last() else {
            break;
        };
        after = Some(last.cursor.clone());
        for row in rows {
            if row.record.type_.as_str() == Some("shell")
                && let Some(JsonValue::String(shell)) = field(&row.record.data, "shellID")
            {
                plan.shells.insert(shell.clone());
            }
            plan.messages.insert(row.record.id);
        }
    }
    Ok(())
}

fn latest_events(snapshot: &Snapshot, session: &LosslessString) -> Result<BTreeSet<i64>, Error> {
    let mut latest = BTreeSet::new();
    for type_ in LATEST_TYPES
        .iter()
        .filter(|type_| **type_ != CONTEXT_OBSERVED)
    {
        let prefix = tuple_key(&[KeyPart::String(session), KeyPart::String(&(*type_).into())]);
        latest.extend(
            snapshot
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
                .map(|row| row.record.seq),
        );
    }
    let prefix = tuple_key(&[
        KeyPart::String(session),
        KeyPart::String(&CONTEXT_OBSERVED.into()),
    ]);
    let mut sources = BTreeMap::new();
    let mut after = None;
    loop {
        let rows = snapshot.index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        let Some(last) = rows.last() else {
            latest.extend(sources.into_values());
            return Ok(latest);
        };
        after = Some(last.cursor.clone());
        for row in rows {
            let source = match field(&row.record.data, "source") {
                Some(JsonValue::String(source)) => Some(source.clone()),
                _ => None,
            };
            sources.insert(source, row.record.seq);
        }
    }
}

fn deletable(event: &Event, plan: &EventPlan) -> bool {
    let type_ = event.type_.as_str().unwrap_or_default();
    if type_ == "session.input.edited.1" && event.seq <= plan.floor {
        return matches!(field(&event.data, "inputID"), Some(JsonValue::String(id)) if plan.admissions.get(id).is_some_and(|seq| *seq < event.seq));
    }
    if type_ == "session.input.admitted.1" && event.seq <= plan.floor {
        return matches!(field(&event.data, "inputID"), Some(JsonValue::String(id)) if plan.admissions.get(id) == Some(&event.seq));
    }
    ((MESSAGE_EVENT_TYPES.contains(&type_) && event.seq < plan.floor)
        || (ERROR_EVENT_TYPES.contains(&type_) && event.seq < plan.error_floor))
        && !plan.latest.contains(&event.seq)
        && !references(event, plan)
}

fn references(event: &Event, plan: &EventPlan) -> bool {
    let names = |name: &str, set: &BTreeSet<LosslessString>| matches!(field(&event.data, name), Some(JsonValue::String(id)) if set.contains(id));
    let projected = event
        .id
        .as_str()
        .and_then(|id| id.get(4..))
        .is_some_and(|suffix| {
            plan.messages
                .contains(&LosslessString::from(format!("msg_{suffix}").as_str()))
        });
    let inputs = matches!(
        field(&event.data, "inputIDs"),
        Some(JsonValue::Array(inputs)) if inputs
            .iter()
            .any(|input| matches!(input, JsonValue::String(id) if plan.messages.contains(id)))
    );
    let shell = matches!(
        field(&event.data, "shell").and_then(|shell| field(shell, "id")),
        Some(JsonValue::String(id)) if plan.shells.contains(id)
    );
    names("assistantMessageID", &plan.messages)
        || names("activationMessageID", &plan.messages)
        || projected
        || inputs
        || shell
}

fn covered_seq(manifest: &JsonValue) -> Option<i64> {
    match field(manifest, "summary")
        .and_then(|summary| field(summary, "coveredThrough"))
        .and_then(|covered| field(covered, "seq"))
    {
        Some(JsonValue::Number(seq)) if *seq >= 0.0 && seq.fract() == 0.0 => Some(*seq as i64),
        _ => None,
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
