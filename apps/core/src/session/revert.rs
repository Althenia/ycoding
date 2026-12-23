use super::{key, projector, store::Service};
use std::{fmt, ops::Bound};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, ObjectEncoder, file_diff, schema::RelativePath,
    session, session_message, session_revert, snapshot,
};
use ycoding_store::{
    Error as StoreError, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    resources::{Kv, KvTable},
    session::{
        Document, EventTable, InstructionStateTable, MessageTable, NewEvent, PendingTable, Session,
        SessionTable,
    },
    tuple_key,
};

pub type Plan = Vec<(RelativePath, snapshot::Id)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotFailure {
    pub operation: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub enum Error {
    MessageNotFound {
        session_id: session::Id,
        message_id: session_message::Id,
    },
    HistoryPruned {
        session_id: session::Id,
        message_id: session_message::Id,
    },
    SessionNotFound {
        session_id: session::Id,
    },
    Busy {
        session_id: session::Id,
    },
    Changed {
        files: Vec<String>,
    },
    Wake(String),
    Snapshot(SnapshotFailure),
    Store(StoreError),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MessageNotFound { .. } => {
                formatter.write_str("Revert boundary message not found")
            }
            Self::HistoryPruned {
                session_id,
                message_id,
            } => write!(
                formatter,
                "Message {} is not in the retained history of session {}; history through the compaction checkpoint was removed",
                String::from_utf16_lossy(
                    &message_id.as_lossless().code_units().collect::<Vec<_>>()
                ),
                String::from_utf16_lossy(
                    &session_id.as_lossless().code_units().collect::<Vec<_>>()
                )
            ),
            Self::SessionNotFound { .. } => formatter.write_str("Session not found"),
            Self::Busy { session_id } => {
                write!(formatter, "Session {session_id:?} is busy")
            }
            Self::Changed { files } => {
                let named = files.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                write!(
                    formatter,
                    "Redo would overwrite later edits, so nothing was restored. Changed since Undo: {named}"
                )?;
                match files.len().saturating_sub(5) {
                    0 => Ok(()),
                    more => write!(formatter, " and {more} more"),
                }
            }
            Self::Wake(message) => write!(formatter, "Session wake failed: {message}"),
            Self::Snapshot(failure) => {
                write!(
                    formatter,
                    "Snapshot {} failed: {}",
                    failure.operation, failure.message
                )
            }
            Self::Store(error) => write!(formatter, "{error:?}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<SnapshotFailure> for Error {
    fn from(failure: SnapshotFailure) -> Self {
        Self::Snapshot(failure)
    }
}

pub trait Snapshots {
    fn capture(&self) -> Option<snapshot::Id>;

    fn files(
        &self,
        from: &snapshot::Id,
        to: &snapshot::Id,
    ) -> Result<Vec<RelativePath>, SnapshotFailure>;

    fn restore(&self, files: &[(RelativePath, snapshot::Id)]) -> Result<(), SnapshotFailure>;

    fn diff(
        &self,
        from: &snapshot::Id,
        to: &snapshot::Id,
        paths: &[RelativePath],
    ) -> Result<Vec<file_diff::Info>, SnapshotFailure>;
}

pub trait Runs {
    fn active(&self) -> Vec<session::Id>;

    fn wake(&self, id: &session::Id) -> Result<(), String>;
}

impl Runs for super::execution::Execution {
    fn active(&self) -> Vec<session::Id> {
        super::execution::Execution::active(self)
    }

    fn wake(&self, id: &session::Id) -> Result<(), String> {
        super::execution::Execution::wake(self, id).map_err(|error| error.to_string())
    }
}

pub async fn stage_idle(
    service: &Service,
    runs: &dyn Runs,
    snapshots: &dyn Snapshots,
    session_id: &session::Id,
    message_id: &session_message::Id,
    files: bool,
    now: i64,
) -> Result<session_revert::Revert, Error> {
    let session = idle(service, runs, session_id)?;
    stage(service, snapshots, &session, message_id, files, now).await
}

pub async fn clear_idle(
    service: &Service,
    runs: &dyn Runs,
    snapshots: &dyn Snapshots,
    session_id: &session::Id,
    now: i64,
) -> Result<(), Error> {
    let session = idle(service, runs, session_id)?;
    clear(service, snapshots, &session, now).await?;
    runs.wake(session_id).map_err(Error::Wake)
}

pub async fn commit_idle(
    service: &Service,
    runs: &dyn Runs,
    session_id: &session::Id,
    now: i64,
) -> Result<(), Error> {
    let session = idle(service, runs, session_id)?;
    let Some(revert) = &session.revert else {
        return Ok(());
    };
    commit(service, &session, now)
        .await
        .map_err(|error| target_error(session_id, &revert.message_id, error))
}

pub fn committed_after(
    snapshot: &Snapshot,
    session_id: &session::Id,
    seq: i64,
) -> Result<bool, StoreError> {
    let (prefix, lower) = committed_bounds(session_id, seq);
    Ok(!snapshot
        .index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            committed_query(&prefix, &lower),
        )?
        .is_empty())
}

pub(crate) fn committed_after_in(
    tx: &mut Write<'_>,
    session_id: &session::Id,
    seq: i64,
) -> Result<bool, StoreError> {
    let (prefix, lower) = committed_bounds(session_id, seq);
    Ok(!tx
        .index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            committed_query(&prefix, &lower),
        )?
        .is_empty())
}

fn committed_bounds(session_id: &session::Id, seq: i64) -> (Vec<u8>, Vec<u8>) {
    let committed = LosslessString::from("session.revert.committed.1");
    (
        tuple_key(&[
            KeyPart::String(session_id.as_lossless()),
            KeyPart::String(&committed),
        ]),
        tuple_key(&[
            KeyPart::String(session_id.as_lossless()),
            KeyPart::String(&committed),
            KeyPart::I64(seq),
        ]),
    )
}

fn committed_query<'a>(prefix: &'a [u8], lower: &'a [u8]) -> IndexQuery<'a> {
    IndexQuery {
        lower: Bound::Excluded(lower),
        upper: Bound::Unbounded,
        prefix: Some(prefix),
        order: IndexOrder::Descending,
        after: None,
        limit: 1,
    }
}

fn idle(
    service: &Service,
    runs: &dyn Runs,
    session_id: &session::Id,
) -> Result<session::Info, Error> {
    let session = service
        .get(session_id)?
        .ok_or_else(|| Error::SessionNotFound {
            session_id: session_id.clone(),
        })?;
    if runs.active().contains(session_id) {
        return Err(Error::Busy {
            session_id: session_id.clone(),
        });
    }
    Ok(session)
}

pub fn plan(
    snapshot: &Snapshot,
    session_id: &session::Id,
    message_id: &session_message::Id,
) -> Result<Plan, Error> {
    let boundary = snapshot.get::<MessageTable>(&key(message_id.as_lossless()))?;
    super::history_pruning::validate_target(session_id, boundary.as_ref(), || {
        super::history_pruning::checkpoint(snapshot, session_id)
    })
    .map_err(|error| target_error(session_id, message_id, error))?;
    let boundary = boundary.expect("validated boundary");
    let assistant = LosslessString::from("assistant");
    let prefix = tuple_key(&[
        KeyPart::String(session_id.as_lossless()),
        KeyPart::String(&assistant),
    ]);
    let lower = tuple_key(&[
        KeyPart::String(session_id.as_lossless()),
        KeyPart::String(&assistant),
        KeyPart::I64(boundary.seq),
    ]);
    let mut files = Plan::new();
    let mut after = None;
    loop {
        let rows = snapshot.index_range::<MessageTable>(
            "session_message_session_type_seq_idx",
            IndexQuery {
                lower: Bound::Excluded(&lower),
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if rows.is_empty() {
            return Ok(files);
        }
        after = rows.last().map(|row| row.cursor.clone());
        for row in &rows {
            let session_message::Info::Assistant(message) = row.record.info()? else {
                continue;
            };
            let Some(range) = message.snapshot else {
                continue;
            };
            let Some(start) = range.start else {
                continue;
            };
            for file in range.files.into_iter().flatten() {
                if !files.iter().any(|(existing, _)| existing == &file) {
                    files.push((file, start.clone()));
                }
            }
        }
    }
}

fn target_error(
    session_id: &session::Id,
    message_id: &session_message::Id,
    error: StoreError,
) -> Error {
    match error {
        StoreError::Domain {
            kind: "history_pruned",
            ..
        } => Error::HistoryPruned {
            session_id: session_id.clone(),
            message_id: message_id.clone(),
        },
        StoreError::Domain {
            kind: "message_not_found",
            ..
        } => Error::MessageNotFound {
            session_id: session_id.clone(),
            message_id: message_id.clone(),
        },
        error => Error::Store(error),
    }
}

pub async fn stage(
    service: &Service,
    snapshots: &dyn Snapshots,
    session: &session::Info,
    message_id: &session_message::Id,
    files: bool,
    now: i64,
) -> Result<session_revert::Revert, Error> {
    let next = plan(&service.client.snapshot()?, &session.id, message_id)?;
    let before = snapshots.capture();
    let original = session
        .revert
        .as_ref()
        .and_then(|revert| revert.snapshot.clone())
        .or_else(|| before.clone());
    let mut restore = Plan::new();
    if let Some(original) = &original {
        for file in session
            .revert
            .iter()
            .flat_map(|revert| revert.files.iter().flatten())
        {
            set(&mut restore, relative(&file.file)?, original.clone());
        }
    }
    if files {
        for (file, tree) in &next {
            set(&mut restore, file.clone(), tree.clone());
        }
    }
    let rollback = if restore.is_empty() {
        Vec::new()
    } else {
        let before = before.ok_or_else(|| SnapshotFailure {
            operation: "capture",
            message: "Could not capture working files before staging the revert".into(),
        })?;
        snapshots.restore(&restore)?;
        restore
            .into_iter()
            .map(|(path, _)| (path, before.clone()))
            .collect::<Plan>()
    };
    let paths = if files {
        next.into_iter().map(|(file, _)| file).collect()
    } else {
        Vec::new()
    };
    let result = async {
        let mut after = None;
        let diffs = match &original {
            Some(original) => {
                after = snapshots.capture();
                let current = after.clone().unwrap_or_else(|| original.clone());
                snapshots.diff(original, &current, &paths)?
            }
            None => Vec::new(),
        };
        let revert = session_revert::Revert {
            message_id: message_id.clone(),
            snapshot: original,
            files: Some(diffs),
        };
        let id = session.id.clone();
        let target = message_id.clone();
        let event = NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: id.as_lossless().clone(),
            created: now,
            type_: "session.revert.staged.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", &id)
                .field("revert", &revert)
                .finish(),
        };
        let name = after_name(&id);
        let after = after
            .map(|tree| Document::new(JsonValue::String(tree.as_lossless().clone())))
            .transpose()?;
        service
            .client
            .submit(move |tx| {
                target_in(tx, &id, &target)?;
                match after {
                    Some(value) => KvTable::put(
                        tx,
                        &Kv {
                            key: name,
                            value,
                            time_created: now,
                            time_updated: now,
                        },
                    )?,
                    None => {
                        tx.delete::<KvTable>(&after_key(&name))?;
                    }
                }
                projector::append(tx, &event).map(drop)
            })?
            .await
            .map_err(|error| target_error(&session.id, message_id, error))?;
        Ok(revert)
    }
    .await;
    if result.is_err() && !rollback.is_empty() {
        snapshots.restore(&rollback)?;
    }
    result
}

pub async fn clear(
    service: &Service,
    snapshots: &dyn Snapshots,
    session: &session::Info,
    now: i64,
) -> Result<(), Error> {
    let Some(revert) = &session.revert else {
        return Ok(());
    };
    if let Some(original) = &revert.snapshot {
        let files = revert
            .files
            .iter()
            .flatten()
            .map(|file| Ok((relative(&file.file)?, original.clone())))
            .collect::<Result<Plan, StoreError>>()?;
        let changed =
            changed_since_undo(service, snapshots, &session.id, revert, original, &files)?;
        if !changed.is_empty() {
            return Err(Error::Changed { files: changed });
        }
        snapshots.restore(&files)?;
    }
    publish(
        service,
        &session.id,
        now,
        "session.revert.cleared.1",
        ObjectEncoder::new()
            .field("sessionID", &session.id)
            .finish(),
    )
    .await?;
    Ok(())
}

fn changed_since_undo(
    service: &Service,
    snapshots: &dyn Snapshots,
    session_id: &session::Id,
    revert: &session_revert::Revert,
    original: &snapshot::Id,
    files: &Plan,
) -> Result<Vec<String>, Error> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let paths = files
        .iter()
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    let current = snapshots.capture().ok_or_else(|| SnapshotFailure {
        operation: "capture",
        message: "Could not check the working files before Redo".into(),
    })?;
    let after = service
        .client
        .snapshot()?
        .get::<KvTable>(&after_key(&after_name(session_id)))?
        .and_then(|row| match row.value.value() {
            JsonValue::String(tree) => snapshot::Id::new(tree.clone()).ok(),
            _ => None,
        });
    let changed = match after {
        Some(after) => snapshots
            .files(&after, &current)?
            .into_iter()
            .filter(|path| paths.contains(path))
            .collect::<Vec<_>>(),
        None => snapshots
            .diff(original, &current, &paths)?
            .into_iter()
            .filter(|diff| !revert.files.iter().flatten().any(|staged| staged == diff))
            .map(|diff| relative(&diff.file))
            .collect::<Result<Vec<_>, StoreError>>()?,
    };
    Ok(changed
        .iter()
        .map(|path| String::from_utf16_lossy(&path.as_lossless().code_units().collect::<Vec<_>>()))
        .collect())
}

fn after_name(session_id: &session::Id) -> LosslessString {
    format!(
        "session_revert_after/{}",
        session_id.as_lossless().to_utf8().unwrap_or_default()
    )
    .into()
}

fn after_key(name: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(name)])
}

pub async fn commit(
    service: &Service,
    session: &session::Info,
    now: i64,
) -> Result<(), StoreError> {
    let Some(revert) = &session.revert else {
        return Ok(());
    };
    let snapshot = service.client.snapshot()?;
    let boundary = snapshot.get::<MessageTable>(&key(revert.message_id.as_lossless()))?;
    super::history_pruning::validate_target(&session.id, boundary.as_ref(), || {
        super::history_pruning::checkpoint(&snapshot, &session.id)
    })?;
    let boundary = boundary.expect("validated boundary");
    let withdrawals =
        super::review_fold::withdrawals(&snapshot, &session.id, boundary.seq, true, now)?;
    drop(snapshot);
    let event = NewEvent {
        id: projector::random_event_id()?.as_lossless().clone(),
        aggregate_id: session.id.as_lossless().clone(),
        created: now,
        type_: "session.revert.committed.1".into(),
        data: ObjectEncoder::new()
            .field("sessionID", &session.id)
            .field("to", &revert.message_id)
            .finish(),
    };
    let staged = revert.clone();
    service
        .client
        .submit(move |tx| {
            let current = tx
                .get::<SessionTable>(&key(&event.aggregate_id))?
                .and_then(|row| row.revert)
                .map(|revert| revert.domain())
                .transpose()?;
            if current.as_ref() != Some(&staged) {
                return Err(StoreError::Rejected(
                    "The staged revert changed before commit",
                ));
            }
            projector::append(tx, &event)?;
            withdrawals.append(tx)?;
            Ok(())
        })?
        .await
}

pub(crate) fn apply_staged(
    row: &mut Session,
    revert: &session_revert::Revert,
    created: i64,
) -> Result<(), StoreError> {
    row.revert = Some(ycoding_store::session::Document::from_domain(revert)?);
    row.time_updated = created;
    Ok(())
}

pub(crate) fn apply_cleared(row: &mut Session, created: i64) {
    row.revert = None;
    row.time_updated = created;
}

pub(crate) fn apply_committed(
    tx: &mut Write<'_>,
    session: &LosslessString,
    to: &session_message::Id,
    created: i64,
) -> Result<(), StoreError> {
    let id = session::Id::new(session.clone()).map_err(projector::record_error)?;
    let boundary = target_in(tx, &id, to)?;
    super::recall::replay::remove(tx, session, |sequence| sequence >= boundary.seq)?;
    remove_from::<MessageTable>(tx, "session_message_session_seq_idx", session, boundary.seq)?;
    remove_from::<PendingTable>(
        tx,
        "session_pending_session_admitted_seq_idx",
        session,
        boundary.seq,
    )?;
    let mut row = tx
        .get::<SessionTable>(&key(session))?
        .ok_or(StoreError::Rejected("Session not found"))?;
    apply_cleared(&mut row, created);
    SessionTable::put(tx, &row)?;
    tx.delete::<InstructionStateTable>(&key(session))?;
    Ok(())
}

fn target_in(
    tx: &mut Write<'_>,
    session: &session::Id,
    to: &session_message::Id,
) -> Result<ycoding_store::session::Message, StoreError> {
    let boundary = tx.get::<MessageTable>(&key(to.as_lossless()))?;
    super::history_pruning::validate_target(session, boundary.as_ref(), || {
        super::history_pruning::checkpoint_in(tx, session)
    })?;
    Ok(boundary.expect("validated boundary"))
}

fn remove_from<T: TableSpec>(
    tx: &mut Write<'_>,
    index: &str,
    session: &LosslessString,
    from: i64,
) -> Result<(), StoreError> {
    let prefix = key(session);
    let lower = tuple_key(&[KeyPart::String(session), KeyPart::I64(from)]);
    loop {
        let rows = tx.index_range::<T>(
            index,
            IndexQuery {
                lower: Bound::Included(&lower),
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 128,
            },
        )?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            tx.delete::<T>(&T::primary_key(&row.record))?;
        }
    }
}

fn set(files: &mut Plan, file: RelativePath, tree: snapshot::Id) {
    match files.iter_mut().find(|(existing, _)| existing == &file) {
        Some(entry) => entry.1 = tree,
        None => files.push((file, tree)),
    }
}

fn relative(file: &LosslessString) -> Result<RelativePath, StoreError> {
    RelativePath::decode(&JsonValue::String(file.clone()))
        .map_err(|error| StoreError::Record(Box::new(error)))
}

async fn publish(
    service: &Service,
    session: &session::Id,
    now: i64,
    type_: &str,
    data: JsonValue,
) -> Result<(), StoreError> {
    service
        .publish(NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: session.as_lossless().clone(),
            created: now,
            type_: type_.into(),
            data,
        })
        .await?;
    Ok(())
}
