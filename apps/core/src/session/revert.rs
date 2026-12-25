use super::{fork::Need, key, projector, store::Service};
use std::{collections::BTreeSet, fmt, ops::Bound};
use ycoding_schema::{
    DomainDecode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, file_diff,
    schema::RelativePath, session, session_message, session_revert, snapshot,
};
use ycoding_store::{
    Client, Error as StoreError, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    resources::{Kv, KvTable, first_kv, remove_kv, set_kv},
    session::{
        ContextStateTable, Document, Event, EventTable, InstructionStateTable, MessageTable,
        NewEvent, PendingTable, Session, SessionTable,
    },
    tuple_key,
};

pub type Plan = Vec<(RelativePath, snapshot::Id)>;

const TOO_LARGE_BEFORE: &str =
    "it existed before the turn but was too large to save (over 2 MiB), so it was kept";
const GONE_UNSAVED: &str =
    "it was too large to save (over 2 MiB) and is no longer there, so it cannot be brought back";
const IGNORE_CHANGED: &str =
    "the turn changed .gitignore, so it cannot be shown that the turn created it";
const CHANGED_AFTER: &str = "it was changed after the turn, so it was kept";
const CHANGED_AFTER_UNDO: &str = "it was changed after Undo, so it was kept";
const STILL_DIFFERS: &str = "it still differs after restoring";
const NOT_SAVED: &str = "no snapshot was saved when this turn ran";
const UNHELD: &str = "what is there now is not saved in a snapshot, so it was kept";

struct Step {
    start: Option<snapshot::Id>,
    end: Option<snapshot::Id>,
    files: Vec<RelativePath>,
    reported: Vec<String>,
    writes: bool,
    unavailable: Option<String>,
}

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
    Unrestorable {
        files: Vec<session_revert::Skipped>,
    },
    NoSnapshot {
        reason: String,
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
            Self::Unrestorable { files } => {
                formatter.write_str("Nothing was undone. Not restored: ")?;
                for (index, file) in files.iter().enumerate() {
                    if index > 0 {
                        formatter.write_str("; ")?;
                    }
                    write!(
                        formatter,
                        "{} ({})",
                        readable(&file.file),
                        readable(&file.reason)
                    )?;
                }
                Ok(())
            }
            Self::NoSnapshot { reason } => write!(
                formatter,
                "Undo is not available for this turn: {reason}. Nothing was changed."
            ),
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

    fn unavailable(&self) -> Option<String> {
        None
    }

    fn unsaved(&self, _tree: &snapshot::Id) -> Vec<RelativePath> {
        Vec::new()
    }

    fn seal(&self, snapshot: snapshot::Id) -> snapshot::Id {
        snapshot
    }

    fn left_out(&self, _snapshot: &snapshot::Id) -> Vec<RelativePath> {
        Vec::new()
    }

    fn absent(&self, _file: &RelativePath) -> bool {
        false
    }

    fn holds(&self, _tree: &snapshot::Id, _file: &RelativePath) -> bool {
        true
    }

    fn unheld(&self, _capture: &snapshot::Id, _files: &[RelativePath]) -> Vec<RelativePath> {
        Vec::new()
    }

    fn locate(&self, path: &str) -> String {
        path.to_owned()
    }

    fn omitted(&self, _path: &str) -> Option<&'static str> {
        None
    }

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
) -> Result<Option<session_revert::Revert>, Error> {
    let session = idle(service, runs, session_id)?;
    let report = clear(service, snapshots, &session, now).await?;
    runs.wake(session_id).map_err(Error::Wake)?;
    Ok(report)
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
    client: &Client,
    session_id: &session::Id,
    message_id: &session_message::Id,
) -> Result<Plan, Error> {
    Ok(planned(&history(client, session_id, message_id)?))
}

fn planned(steps: &[Step]) -> Plan {
    let mut files = Plan::new();
    for step in steps {
        let Some(start) = &step.start else {
            continue;
        };
        for file in &step.files {
            if !files.iter().any(|(existing, _)| existing == file) {
                files.push((file.clone(), start.clone()));
            }
        }
    }
    files
}

fn history(
    client: &Client,
    session_id: &session::Id,
    message_id: &session_message::Id,
) -> Result<Vec<Step>, Error> {
    let snapshot = client.snapshot()?;
    let boundary = snapshot
        .get::<MessageTable>(&key(message_id.as_lossless()))
        .map_err(|error| unreadable(error, message_id))?;
    let boundary = super::history_pruning::validate_target(session_id, boundary, || {
        super::history_pruning::pruned(&snapshot, session_id)
    })
    .map_err(|error| target_error(session_id, message_id, error))?
    .seq;
    drop(snapshot);
    let mut steps = Vec::new();
    let readable = super::history::read_each(
        client,
        session_id.as_lossless(),
        Bound::Included(boundary),
        Bound::Unbounded,
        |seq, message| {
            if seq > boundary
                && let session_message::Info::Assistant(message) = message
            {
                steps.push(step(*message));
            }
        },
    )?;
    if !readable {
        return Err(Error::NoSnapshot {
            reason:
                "a later message can't be read, and undoing would remove it (it is still stored)"
                    .into(),
        });
    }
    Ok(steps)
}

fn step(message: session_message::Assistant) -> Step {
    let mut reported = Vec::new();
    let mut writes = false;
    for content in &message.content {
        let session_message::AssistantContent::Tool(tool) = content else {
            continue;
        };
        let name = tool.name.as_str().unwrap_or_default();
        let edits = matches!(name, "edit" | "write" | "patch" | "apply_patch");
        writes |= edits || name == "shell";
        if !edits {
            continue;
        }
        let session_message::ToolState::Completed(state) = &tool.state else {
            continue;
        };
        let Some(JsonValue::Array(files)) = state.structured.get(&"files".into()) else {
            continue;
        };
        reported.extend(files.iter().filter_map(|file| match file {
            JsonValue::Object(file) => match file.get(&"file".into()) {
                Some(JsonValue::String(path)) => path.as_str().map(str::to_owned),
                _ => None,
            },
            _ => None,
        }));
    }
    let range = message.snapshot;
    Step {
        start: range.as_ref().and_then(|range| range.start.clone()),
        end: range.as_ref().and_then(|range| range.end.clone()),
        unavailable: range
            .as_ref()
            .and_then(|range| range.unavailable.as_ref())
            .map(readable),
        files: range.and_then(|range| range.files).unwrap_or_default(),
        reported,
        writes,
    }
}

fn unreadable(error: StoreError, message_id: &session_message::Id) -> Error {
    if error.stops_start() {
        return Error::Store(error);
    }
    Error::NoSnapshot {
        reason: format!(
            "message {} can't be read (it is still stored)",
            String::from_utf16_lossy(&message_id.as_lossless().code_units().collect::<Vec<_>>())
        ),
    }
}

fn readable(value: &LosslessString) -> String {
    String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>())
}

fn path_text(file: &RelativePath) -> String {
    readable(file.as_lossless())
}

fn skip(skipped: &mut Vec<session_revert::Skipped>, file: &str, reason: &str) {
    if !skipped.iter().any(|entry| readable(&entry.file) == file) {
        skipped.push(session_revert::Skipped {
            file: file.into(),
            reason: reason.into(),
        });
    }
}

fn changed_after(
    snapshots: &dyn Snapshots,
    steps: &[Step],
    file: &RelativePath,
    current: &snapshot::Id,
) -> Result<bool, SnapshotFailure> {
    let mut last: Option<&snapshot::Id> = None;
    let mut touched = false;
    for step in steps {
        if touched
            && let (Some(end), Some(start)) = (last, &step.start)
            && end != start
            && snapshots.files(end, start)?.contains(file)
        {
            return Ok(true);
        }
        touched |= step.files.contains(file);
        if touched && let Some(end) = &step.end {
            last = Some(end);
        }
    }
    Ok(match last {
        Some(end) if end != current => snapshots.files(end, current)?.contains(file),
        _ => false,
    })
}

fn gone_unsaved(snapshots: &dyn Snapshots, steps: &[Step]) -> Vec<RelativePath> {
    let mut gone = Vec::new();
    let mut created = Vec::new();
    for step in steps {
        let (Some(start), Some(end)) = (&step.start, &step.end) else {
            continue;
        };
        let before = snapshots.left_out(start);
        let kept = snapshots.left_out(end);
        created.extend(
            kept.iter()
                .filter(|file| !before.contains(file) && !snapshots.holds(start, file))
                .cloned(),
        );
        let remains = |file: &RelativePath| kept.contains(file) || step.files.contains(file);
        gone.retain(|file| !remains(file));
        gone.extend(
            before
                .into_iter()
                .filter(|file| !remains(file) && !created.contains(file)),
        );
    }
    gone.retain(|file| snapshots.absent(file));
    gone
}

fn nested(restored: &Plan) -> bool {
    let paths = restored
        .iter()
        .map(|(file, _)| path_text(file))
        .collect::<BTreeSet<_>>();
    paths.iter().any(|path| {
        path.match_indices('/')
            .any(|(end, _)| paths.contains(&path[..end]))
    })
}

fn restore_each(
    snapshots: &dyn Snapshots,
    restore: Plan,
    skipped: &mut Vec<session_revert::Skipped>,
) -> Result<Plan, SnapshotFailure> {
    let Err(failure) = snapshots.restore(&restore) else {
        return Ok(restore);
    };
    if restore.len() < 2 {
        return Err(failure);
    }
    let mut restored = Plan::new();
    for entry in restore {
        match snapshots.restore(std::slice::from_ref(&entry)) {
            Ok(()) => restored.push(entry),
            Err(cause) => skip(skipped, &path_text(&entry.0), &cause.message),
        }
    }
    if restored.is_empty() {
        return Err(failure);
    }
    Ok(restored)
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
    service.fork_ready(&session.id, Need::Whole).await?;
    if finishing(&service.client.snapshot()?, &session.id)? {
        return Err(Error::Store(UNFINISHED));
    }
    let steps = crate::exec::spawn_blocking({
        let (client, session, message) = (
            service.client.clone(),
            session.id.clone(),
            message_id.clone(),
        );
        move || history(&client, &session, &message)
    })
    .await
    .map_err(|_| {
        Error::Store(StoreError::Rejected(
            "checking the messages to undo stopped",
        ))
    })??;
    let next = planned(&steps);
    let before = snapshots.capture();
    let original = session
        .revert
        .as_ref()
        .and_then(|revert| revert.snapshot.clone())
        .or_else(|| before.clone());
    let previous = session
        .revert
        .iter()
        .flat_map(|revert| revert.files.iter().flatten())
        .map(|file| relative(&file.file))
        .collect::<Result<Vec<_>, _>>()?;
    let previous_after = if previous.is_empty() {
        None
    } else {
        undone_tree(service, &session.id)?
    };
    let mut skipped = Vec::new();
    let mut restore = Plan::new();
    if let Some(original) = &original {
        for file in &previous {
            if let (Some(after), Some(before)) = (&previous_after, &before)
                && snapshots.files(after, before)?.contains(file)
            {
                skip(&mut skipped, &path_text(file), CHANGED_AFTER_UNDO);
                continue;
            }
            set(&mut restore, file.clone(), original.clone());
        }
    }
    let mut chosen = Vec::new();
    if files {
        let ignore_changed = next
            .iter()
            .any(|(file, _)| path_text(file).ends_with(".gitignore"));
        for (file, tree) in &next {
            let name = path_text(file);
            if let Some(before) = &before {
                let changed = match &previous_after {
                    Some(after) if previous.contains(file) => {
                        snapshots.files(after, before)?.contains(file)
                    }
                    _ => changed_after(snapshots, &steps, file, before)?,
                };
                if changed {
                    skip(&mut skipped, &name, CHANGED_AFTER);
                    restore.retain(|(existing, _)| existing != file);
                    continue;
                }
            }
            if !snapshots.holds(tree, file) {
                if snapshots.unsaved(tree).contains(file) {
                    skip(&mut skipped, &name, TOO_LARGE_BEFORE);
                    continue;
                }
                if ignore_changed {
                    skip(&mut skipped, &name, IGNORE_CHANGED);
                    continue;
                }
            }
            chosen.push(file);
            set(&mut restore, file.clone(), tree.clone());
        }
    }
    if let Some(before) = &before {
        let paths = restore
            .iter()
            .map(|(file, _)| file.clone())
            .collect::<Vec<_>>();
        for file in snapshots.unheld(before, &paths) {
            skip(&mut skipped, &path_text(&file), UNHELD);
            restore.retain(|(existing, _)| existing != &file);
            chosen.retain(|existing| *existing != &file);
        }
    }
    if files {
        let planned_files = next
            .iter()
            .map(|(file, _)| path_text(file))
            .collect::<Vec<_>>();
        for step in &steps {
            for path in &step.reported {
                let name = snapshots.locate(path);
                if planned_files.contains(&name) {
                    continue;
                }
                if step.start.is_none() || step.end.is_none() {
                    let reason = step
                        .unavailable
                        .clone()
                        .or_else(|| snapshots.unavailable())
                        .unwrap_or_else(|| NOT_SAVED.into());
                    skip(&mut skipped, &name, &reason);
                } else if let Some(reason) = snapshots.omitted(path) {
                    skip(&mut skipped, &name, reason);
                }
            }
        }
        let nothing_to_restore = chosen.is_empty() && !skipped.is_empty();
        for file in gone_unsaved(snapshots, &steps) {
            skip(&mut skipped, &path_text(&file), GONE_UNSAVED);
        }
        if nothing_to_restore {
            return Err(Error::Unrestorable { files: skipped });
        }
        let unrecorded = steps
            .iter()
            .find(|step| step.writes && (step.start.is_none() || step.end.is_none()));
        if next.is_empty()
            && let Some(step) = unrecorded
        {
            return Err(Error::NoSnapshot {
                reason: step
                    .unavailable
                    .clone()
                    .or_else(|| snapshots.unavailable())
                    .unwrap_or_else(|| NOT_SAVED.into()),
            });
        }
    }
    let (restored, rollback) = if restore.is_empty() {
        (Plan::new(), Vec::new())
    } else {
        let before = before.ok_or_else(|| SnapshotFailure {
            operation: "capture",
            message: "Could not capture working files before staging the revert".into(),
        })?;
        let restored = restore_each(snapshots, restore, &mut skipped)?;
        let rollback = restored
            .iter()
            .map(|(path, _)| (path.clone(), before.clone()))
            .collect::<Plan>();
        (restored, rollback)
    };
    let original = if nested(&restored) {
        original.map(|snapshot| snapshots.seal(snapshot))
    } else {
        original
    };
    let result = async {
        let mut after = None;
        let diffs = match &original {
            Some(original) => {
                after = snapshots.capture();
                if after.is_none() && !restored.is_empty() {
                    return Err(Error::Snapshot(SnapshotFailure {
                        operation: "capture",
                        message: "Could not read the files back after restoring".into(),
                    }));
                }
                let current = after.clone().unwrap_or_else(|| original.clone());
                let mut differing = Vec::new();
                for (file, tree) in &restored {
                    if tree != &current && snapshots.files(tree, &current)?.contains(file) {
                        skip(&mut skipped, &path_text(file), STILL_DIFFERS);
                        differing.push(file);
                    }
                }
                let paths = next
                    .iter()
                    .map(|(file, _)| file)
                    .filter(|file| {
                        files
                            && restored.iter().any(|(restored, _)| restored == *file)
                            && !differing.contains(file)
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                snapshots.diff(original, &current, &paths)?
            }
            None => Vec::new(),
        };
        let revert = session_revert::Revert {
            message_id: message_id.clone(),
            snapshot: original,
            files: Some(diffs),
            skipped: (!skipped.is_empty()).then_some(skipped),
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
) -> Result<Option<session_revert::Revert>, Error> {
    let Some(revert) = &session.revert else {
        return Ok(None);
    };
    if finishing(&service.client.snapshot()?, &session.id)? {
        return Err(Error::Store(UNFINISHED));
    }
    let mut skipped = Vec::new();
    let mut redone = Vec::new();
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
        if !files.is_empty() {
            let restored = restore_each(snapshots, files, &mut skipped)?;
            let current = snapshots.capture().ok_or_else(|| SnapshotFailure {
                operation: "capture",
                message: "Could not read the files back after restoring".into(),
            })?;
            for (file, tree) in &restored {
                if tree != &current && snapshots.files(tree, &current)?.contains(file) {
                    skip(&mut skipped, &path_text(file), STILL_DIFFERS);
                } else {
                    redone.extend(
                        revert
                            .files
                            .iter()
                            .flatten()
                            .filter(|diff| readable(&diff.file) == path_text(file))
                            .cloned(),
                    );
                }
            }
        }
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
    Ok(Some(session_revert::Revert {
        message_id: revert.message_id.clone(),
        snapshot: revert.snapshot.clone(),
        files: Some(redone),
        skipped: (!skipped.is_empty()).then_some(skipped),
    }))
}

fn undone_tree(service: &Service, session_id: &session::Id) -> Result<Option<snapshot::Id>, Error> {
    Ok(service
        .client
        .snapshot()?
        .get::<KvTable>(&after_key(&after_name(session_id)))?
        .and_then(|row| match row.value.value() {
            JsonValue::String(tree) => snapshot::Id::new(tree.clone()).ok(),
            _ => None,
        }))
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
    let mut changed = match undone_tree(service, session_id)? {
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
    for path in snapshots.unheld(&current, &paths) {
        if !changed.contains(&path) {
            changed.push(path);
        }
    }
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
    service.fork_ready(&session.id, Need::Whole).await?;
    service.forks_ready(&session.id).await?;
    let mut finishing = finishing(&service.client.snapshot()?, &session.id)?;
    loop {
        let withdrawals = if finishing {
            None
        } else {
            let snapshot = service.client.snapshot()?;
            let boundary = snapshot.get::<MessageTable>(&key(revert.message_id.as_lossless()))?;
            let boundary = super::history_pruning::validate_target(&session.id, boundary, || {
                super::history_pruning::pruned(&snapshot, &session.id)
            })?;
            Some(super::review_fold::withdrawals(
                &snapshot,
                &session.id,
                boundary.seq,
                true,
                now,
            )?)
        };
        let id = session.id.clone();
        let staged = revert.clone();
        let finished = service
            .client
            .submit(move |tx| {
                match staged_in(tx, &id)? {
                    Some(current) if current == staged => {}
                    _ if finishing => return Ok(true),
                    _ => {
                        return Err(StoreError::Rejected(
                            "The staged revert changed before commit",
                        ));
                    }
                }
                let finished = finish_batch(tx, &id, &staged.message_id, now)?;
                if let Some(withdrawals) = withdrawals {
                    withdrawals.append(tx)?;
                }
                Ok(finished)
            })?
            .await?;
        if finished {
            return Ok(());
        }
        finishing = true;
    }
}

pub(super) const FINISHING: &str = "revert-finish:";
const FINISH_ROWS: usize = 500;
const FINISH_BYTES: usize = 4 * 1024 * 1024;

fn finishing_key(session: &LosslessString) -> LosslessString {
    LosslessString::from_utf16(
        FINISHING
            .encode_utf16()
            .chain(session.code_units())
            .collect(),
    )
}

fn finishing(snapshot: &Snapshot, session: &session::Id) -> Result<bool, StoreError> {
    Ok(snapshot
        .get::<KvTable>(&key(&finishing_key(session.as_lossless())))?
        .is_some())
}

const UNFINISHED: StoreError = StoreError::Domain {
    kind: "revert_finishing",
    message: "This undo is already being made permanent. Try again in a moment",
};

pub(super) fn reject_while_finishing(
    tx: &mut Write<'_>,
    session: &LosslessString,
) -> Result<(), StoreError> {
    match tx.get::<KvTable>(&key(&finishing_key(session)))? {
        Some(_) => Err(UNFINISHED),
        None => Ok(()),
    }
}

pub(super) fn forget(tx: &mut Write<'_>, session: &LosslessString) -> Result<(), StoreError> {
    remove_kv(tx, &finishing_key(session)).map(drop)
}

fn staged_in(
    tx: &mut Write<'_>,
    session: &session::Id,
) -> Result<Option<session_revert::Revert>, StoreError> {
    tx.get::<SessionTable>(&key(session.as_lossless()))?
        .and_then(|row| row.revert)
        .map(|revert| revert.domain())
        .transpose()
}

pub(super) fn resume(tx: &mut Write<'_>) -> Result<bool, StoreError> {
    let Some(row) = first_kv(tx, &FINISHING.into())? else {
        return Ok(false);
    };
    let session = session::Id::new(LosslessString::from_utf16(
        row.key.code_units().skip(FINISHING.len()).collect(),
    ))
    .map_err(projector::record_error)?;
    match staged_in(tx, &session)? {
        Some(staged) => {
            finish_batch(tx, &session, &staged.message_id, row.time_created)?;
        }
        None => forget(tx, session.as_lossless())?,
    }
    Ok(true)
}

fn finish_batch(
    tx: &mut Write<'_>,
    session: &session::Id,
    to: &session_message::Id,
    now: i64,
) -> Result<bool, StoreError> {
    super::fork::reject_while_copying(tx, session.as_lossless())?;
    let boundary = target_in(tx, session, to)?;
    let mut finishing = read_finishing(tx, session.as_lossless())?.unwrap_or_default();
    let mut budget = Budget {
        rows: FINISH_ROWS,
        bytes: FINISH_BYTES,
    };
    ycoding_store::session::source_changed(tx, session.as_lossless(), boundary.seq)?;
    let cleared = remove_batch::<MessageTable>(
        tx,
        "session_message_session_seq_idx",
        session.as_lossless(),
        Bound::Excluded(boundary.seq),
        &mut budget,
        |row| &row.data,
    )? && finishing.search(tx, session.as_lossless(), boundary.seq, &mut budget)?
        && remove_batch::<PendingTable>(
            tx,
            "session_pending_session_admitted_seq_idx",
            session.as_lossless(),
            Bound::Included(boundary.seq),
            &mut budget,
            |row| &row.data,
        )?;
    put_finishing(tx, session.as_lossless(), &finishing, now)?;
    if !cleared {
        return Ok(false);
    }
    projector::append(
        tx,
        &NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: session.as_lossless().clone(),
            created: now,
            type_: "session.revert.committed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", session)
                .field("to", to)
                .finish(),
        },
    )?;
    forget(tx, session.as_lossless())?;
    Ok(true)
}

struct Budget {
    rows: usize,
    bytes: usize,
}

impl Budget {
    fn is_spent(&self) -> bool {
        self.rows == 0 || self.bytes == 0
    }

    fn spend(&mut self, value: &JsonValue) {
        self.rows = self.rows.saturating_sub(1);
        self.bytes = self
            .bytes
            .saturating_sub(ycoding_schema::stringify_json(value).len());
    }
}

#[derive(Default)]
struct Finishing {
    searched: bool,
    after: Option<LosslessString>,
}

impl Finishing {
    fn search(
        &mut self,
        tx: &mut Write<'_>,
        session: &LosslessString,
        from: i64,
        budget: &mut Budget,
    ) -> Result<bool, StoreError> {
        while !self.searched {
            if budget.is_spent() {
                return Ok(false);
            }
            match super::recall::replay::remove_next(tx, session, self.after.as_ref(), from)? {
                Some((examined, value)) => {
                    self.after = Some(examined);
                    budget.spend(&value);
                }
                None => self.searched = true,
            }
        }
        Ok(true)
    }
}

fn read_finishing(
    tx: &mut Write<'_>,
    session: &LosslessString,
) -> Result<Option<Finishing>, StoreError> {
    let Some(row) = tx.get::<KvTable>(&key(&finishing_key(session)))? else {
        return Ok(None);
    };
    let path = JsonPath::default();
    let object = ObjectDecoder::new(row.value.value(), &path).map_err(projector::record_error)?;
    Ok(Some(Finishing {
        searched: object.field("searched").map_err(projector::record_error)?,
        after: object.optional("after").map_err(projector::record_error)?,
    }))
}

fn put_finishing(
    tx: &mut Write<'_>,
    session: &LosslessString,
    finishing: &Finishing,
    now: i64,
) -> Result<(), StoreError> {
    let value = ObjectEncoder::new()
        .field("searched", &finishing.searched)
        .optional("after", &finishing.after)
        .finish();
    set_kv(tx, &finishing_key(session), &Document::new(value)?, now)
}

fn remove_batch<T: TableSpec>(
    tx: &mut Write<'_>,
    index: &str,
    session: &LosslessString,
    from: Bound<i64>,
    budget: &mut Budget,
    data: impl Fn(&T::Record) -> &JsonValue,
) -> Result<bool, StoreError> {
    let prefix = key(session);
    let lower = from.map(|seq| tuple_key(&[KeyPart::String(session), KeyPart::I64(seq)]));
    while let Some(row) = tx
        .index_range::<T>(
            index,
            IndexQuery {
                lower: lower.as_ref().map(Vec::as_slice),
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
    {
        if budget.is_spent() {
            return Ok(false);
        }
        budget.spend(data(&row.record));
        tx.delete::<T>(&T::primary_key(&row.record))?;
    }
    Ok(true)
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
    event: &Event,
    to: &session_message::Id,
) -> Result<(), StoreError> {
    let session = &event.aggregate_id;
    let id = session::Id::new(session.clone()).map_err(projector::record_error)?;
    let boundary = target_in(tx, &id, to)?;
    super::fork::reject_while_copying(tx, session)?;
    let state = tx.get::<ContextStateTable>(&key(session))?;
    if let Some(state) = state.filter(|state| {
        state
            .covered_through_seq
            .is_some_and(|covered| covered >= boundary.seq)
    }) {
        let earlier = super::history_pruning::checkpoint_before(tx, &id, boundary.seq)?;
        super::history_pruning::adopt(
            tx,
            session,
            event,
            state.revision + 1,
            earlier
                .as_ref()
                .map(|checkpoint| (checkpoint, &checkpoint.boundary_id)),
        )?;
    }
    if !read_finishing(tx, session)?.is_some_and(|finishing| finishing.searched) {
        super::recall::replay::remove(tx, session, |sequence| sequence >= boundary.seq)?;
    }
    ycoding_store::session::source_changed(tx, session, boundary.seq)?;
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
    apply_cleared(&mut row, event.created);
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
    super::history_pruning::validate_target(session, boundary, || {
        super::history_pruning::pruned_in(tx, session)
    })
}

fn remove_from<T: TableSpec>(
    tx: &mut Write<'_>,
    index: &str,
    session: &LosslessString,
    from: i64,
) -> Result<(), StoreError> {
    let prefix = key(session);
    let lower = tuple_key(&[KeyPart::String(session), KeyPart::I64(from)]);
    while let Some(row) = tx
        .index_range::<T>(
            index,
            IndexQuery {
                lower: Bound::Included(&lower),
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
    {
        tx.delete::<T>(&T::primary_key(&row.record))?;
    }
    Ok(())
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
