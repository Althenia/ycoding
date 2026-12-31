use super::codec::{digest as valid_digest, key};
use super::{
    AttachmentRetirement, AttachmentRetirementTable, ContextStateTable, Document, Event,
    EventTable, ExclusionTable, FileChangeTable, InstructionEntryTable, InstructionStateTable,
    JobTable, ManifestTable, Message, MessageTable, Notification, NotificationTable, Pending,
    PendingTable, RevisionTable, Sequence, SequenceTable, SessionTable, Task, TaskTable,
    TodoStateTable, TodoTable,
};
use crate::project::remove_children;
use crate::resources::KvTable;
use crate::{
    Error, IndexCursor, IndexEntry, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    tuple_key,
};
use std::{collections::BTreeSet, ops::Bound};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, ObjectEncoder, prompt::ManagedAttachmentContent,
};

fn reject(tx: &mut Write<'_>, kind: &'static str, message: &'static str) -> Error {
    tx.reject(Error::Domain { kind, message })
}

#[derive(Clone, Debug)]
pub struct NewEvent {
    pub id: LosslessString,
    pub aggregate_id: LosslessString,
    pub created: i64,
    pub type_: LosslessString,
    pub data: JsonValue,
}
#[derive(Clone, Debug)]
pub struct Replay {
    pub seq: i64,
    pub owner_id: Option<LosslessString>,
    pub strict_owner: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Append {
    Appended(Event),
    Replayed(Event),
    Ignored,
}

pub fn append(
    tx: &mut Write<'_>,
    event: &NewEvent,
    replay: Option<&Replay>,
) -> Result<Append, Error> {
    let previous = tx.get::<SequenceTable>(&key(&event.aggregate_id))?;
    let latest = previous.as_ref().map_or(-1, |row| row.seq);
    let owner = previous.as_ref().and_then(|row| row.owner_id.as_ref());
    if let Some(replay) = replay {
        if replay.strict_owner
            && owner.is_some_and(|owner| !owner.is_empty())
            && owner != replay.owner_id.as_ref()
        {
            return Err(reject(
                tx,
                "replay_owner",
                "aggregate replay owner mismatch",
            ));
        }
        if replay.seq <= latest {
            let stored = tx
                .index::<EventTable>(
                    "event_aggregate_seq_idx",
                    &tuple_key(&[
                        KeyPart::String(&event.aggregate_id),
                        KeyPart::I64(replay.seq),
                    ]),
                    None,
                    1,
                )?
                .into_iter()
                .next();
            if let Some(stored) = stored.filter(|row| {
                row.id == event.id
                    && row.type_ == event.type_
                    && row.created == event.created
                    && equal_json(&row.data, &event.data)
            }) {
                if owner.is_none()
                    && replay
                        .owner_id
                        .as_ref()
                        .is_some_and(|owner| !owner.is_empty())
                {
                    SequenceTable::put(
                        tx,
                        &Sequence {
                            aggregate_id: event.aggregate_id.clone(),
                            seq: latest,
                            owner_id: replay.owner_id.clone(),
                        },
                    )?;
                }
                return Ok(Append::Replayed(stored));
            }
            return Err(reject(
                tx,
                "replay_diverged",
                "stored aggregate sequence differs from replay",
            ));
        }
        if owner.is_some_and(|owner| !owner.is_empty()) && owner != replay.owner_id.as_ref() {
            return Ok(Append::Ignored);
        }
    }
    if deleted(tx, &event.aggregate_id)? {
        return Err(reject(
            tx,
            "aggregate_deleted",
            "aggregate was deleted and accepts no new events",
        ));
    }
    let next = latest
        .checked_add(1)
        .ok_or_else(|| reject(tx, "sequence_overflow", "aggregate sequence exhausted"))?;
    if replay.is_some_and(|replay| replay.seq != next) {
        return Err(reject(
            tx,
            "sequence_mismatch",
            "replay must advance exactly one sequence",
        ));
    }
    if tx.get::<EventTable>(&key(&event.id))?.is_some() {
        return Err(reject(
            tx,
            "event_identity",
            "event identity already exists",
        ));
    }
    let stored = Event {
        id: event.id.clone(),
        aggregate_id: event.aggregate_id.clone(),
        seq: next,
        created: event.created,
        type_: event.type_.clone(),
        data: event.data.clone(),
    };
    SequenceTable::put(
        tx,
        &Sequence {
            aggregate_id: event.aggregate_id.clone(),
            seq: next,
            owner_id: owner.cloned().or_else(|| {
                replay
                    .and_then(|replay| replay.owner_id.clone())
                    .filter(|owner| previous.is_none() || !owner.is_empty())
            }),
        },
    )?;
    EventTable::insert(tx, &stored)?;
    if event.type_.as_str() == Some("session.deleted.2")
        && tx.registered::<crate::resources::KvTable>()
    {
        crate::resources::set_kv(
            tx,
            &deleted_key(&event.aggregate_id),
            &Document::new(JsonValue::Bool(true))?,
            event.created,
        )?;
    }
    tx.record_event(stored.clone());
    Ok(Append::Appended(stored))
}

pub fn deleted(tx: &mut Write<'_>, aggregate: &LosslessString) -> Result<bool, Error> {
    Ok(tx.registered::<crate::resources::KvTable>()
        && tx
            .get::<crate::resources::KvTable>(&key(&deleted_key(aggregate)))?
            .is_some())
}

fn deleted_key(session: &LosslessString) -> LosslessString {
    format!(
        "session-deleted:{}",
        ycoding_schema::stringify_json(&JsonValue::String(session.clone()))
    )
    .into()
}

pub fn reserve_sequence(
    tx: &mut Write<'_>,
    aggregate: &LosslessString,
    seq: i64,
) -> Result<(), Error> {
    let previous = tx.get::<SequenceTable>(&key(aggregate))?;
    SequenceTable::put(
        tx,
        &Sequence {
            aggregate_id: aggregate.clone(),
            seq: previous.as_ref().map_or(seq, |row| row.seq.max(seq)),
            owner_id: previous.and_then(|row| row.owner_id),
        },
    )
}

pub fn latest_sequence(snapshot: &Snapshot, aggregate: &LosslessString) -> Result<i64, Error> {
    Ok(snapshot
        .get::<SequenceTable>(&key(aggregate))?
        .map_or(-1, |row| row.seq))
}

pub fn claim_sequence(
    tx: &mut Write<'_>,
    aggregate: &LosslessString,
    owner: &LosslessString,
) -> Result<(), Error> {
    if let Some(mut row) = tx.get::<SequenceTable>(&key(aggregate))? {
        row.owner_id = Some(owner.clone());
        SequenceTable::put(tx, &row)?;
    }
    Ok(())
}

pub fn delete_aggregate(tx: &mut Write<'_>, aggregate: &LosslessString) -> Result<bool, Error> {
    let prefix = key(aggregate);
    if !purge_rows::<EventTable>(tx, EVENT_SEQUENCE_INDEX, &prefix, |row| Some(&row.data))? {
        leave_for_purge(tx, aggregate, |purge| purge.events = true)?;
        return Ok(true);
    }
    tx.delete::<SequenceTable>(&prefix)
}

const EVENT_SEQUENCE_INDEX: &str = "event_aggregate_seq_idx";
pub const PURGE: &str = "session-purge:";
const PURGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Purge {
    events: bool,
    values: BTreeSet<LosslessString>,
}

impl Purge {
    fn read(value: &JsonValue) -> Self {
        let JsonValue::Object(value) = value else {
            return Self::default();
        };
        Self {
            events: value.get(&"events".into()) == Some(&JsonValue::Bool(true)),
            values: match value.get(&"values".into()) {
                Some(JsonValue::Array(values)) => values
                    .iter()
                    .filter_map(|value| match value {
                        JsonValue::String(value) => Some(value.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => BTreeSet::new(),
            },
        }
    }

    fn write(self) -> JsonValue {
        let values = self.values.into_iter().map(JsonValue::String).collect();
        ObjectEncoder::new()
            .field("events", &JsonValue::Bool(self.events))
            .field("values", &JsonValue::Array(values))
            .finish()
    }
}

fn purge_key(session: &LosslessString) -> LosslessString {
    LosslessString::from_utf16(PURGE.encode_utf16().chain(session.code_units()).collect())
}

fn leave_for_purge(
    tx: &mut Write<'_>,
    session: &LosslessString,
    add: impl FnOnce(&mut Purge),
) -> Result<(), Error> {
    let name = purge_key(session);
    let mut purge = tx
        .get::<crate::resources::KvTable>(&key(&name))?
        .map_or_else(Purge::default, |row| Purge::read(row.value.value()));
    add(&mut purge);
    crate::resources::set_kv(tx, &name, &Document::new(purge.write())?, 0)
}

pub fn retire_values(
    tx: &mut Write<'_>,
    session: &LosslessString,
    prefixes: impl IntoIterator<Item = LosslessString>,
) -> Result<(), Error> {
    for prefix in prefixes {
        if !crate::resources::purge_kv_prefix(tx, &prefix)? {
            leave_for_purge(tx, session, |purge| {
                purge.values.insert(prefix);
            })?;
        }
    }
    Ok(())
}

pub fn retire_orphan(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    if tx.get::<SessionTable>(&key(session))?.is_some() {
        return Ok(false);
    }
    leave_for_purge(tx, session, |_| {})?;
    Ok(true)
}

fn purge_deleted(tx: &mut Write<'_>) -> Result<bool, Error> {
    let Some(row) = crate::resources::first_kv(tx, &PURGE.into())? else {
        return Ok(false);
    };
    let session =
        LosslessString::from_utf16(row.key.code_units().skip(PURGE.len()).collect::<Vec<_>>());
    let prefix = key(&session);
    if tx.get::<SessionTable>(&prefix)?.is_some() {
        crate::resources::remove_kv(tx, &row.key)?;
        return Ok(true);
    }
    if !purge_history(tx, &session)? {
        return Ok(true);
    }
    let purge = Purge::read(row.value.value());
    for values in &purge.values {
        if !crate::resources::purge_kv_prefix(tx, values)? {
            return Ok(true);
        }
    }
    if purge.events {
        if !purge_rows::<EventTable>(tx, EVENT_SEQUENCE_INDEX, &prefix, |row| Some(&row.data))? {
            return Ok(true);
        }
        tx.delete::<SequenceTable>(&prefix)?;
    }
    crate::resources::remove_kv(tx, &row.key)?;
    Ok(true)
}

fn purge_history(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    let prefix = key(session);
    Ok(purge_rows::<PendingTable>(
        tx,
        "session_pending_session_admitted_seq_idx",
        &prefix,
        |row| Some(&row.data),
    )? && purge_rows::<super::AdmissionReceiptTable>(
        tx,
        "session_admission_receipt_session_idx",
        &prefix,
        |_| None,
    )? && purge_rows::<TodoTable>(tx, "session_todo_session_idx", &prefix, |_| None)?
        && purge_primary::<FileChangeTable>(tx, &prefix, remove_row::<FileChangeTable>)?
        && purge_primary::<ExclusionTable>(tx, &prefix, |tx, row| {
            release_manifest(tx, &row.manifest_digest)?;
            remove_row::<ExclusionTable>(tx, row)
        })?
        && purge_jobs(tx, session)?
        && purge_primary::<RevisionTable>(tx, &prefix, |tx, row| {
            if let Some(digest) = &row.manifest_digest {
                release_manifest(tx, digest)?;
            }
            remove_row::<RevisionTable>(tx, row)
        })?
        && purge_primary::<InstructionEntryTable>(
            tx,
            &prefix,
            remove_row::<InstructionEntryTable>,
        )?
        && crate::resources::purge_session_rows(tx, &prefix)?
        && purge_videos(tx, session)?
        && crate::resources::purge_kv_prefix(tx, &voice_wake_prefix(session).into())?
        && super::captured::purge(tx, session)?
        && purge_rows::<MessageTable>(tx, MESSAGE_SEQUENCE_INDEX, &prefix, |row| Some(&row.data))?
        && (!tx.registered::<super::TranscriptRowTable>()
            || (purge_primary::<super::TranscriptRowTable>(
                tx,
                &prefix,
                remove_row::<super::TranscriptRowTable>,
            )? && purge_primary::<super::TranscriptBodyTable>(
                tx,
                &prefix,
                remove_row::<super::TranscriptBodyTable>,
            )?)))
}

fn purge_videos(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    let prefix = video_job_prefix(session);
    let key = prefix.as_str().into();
    while tx.has_room() {
        let Some(row) = crate::resources::first_kv(tx, &key)? else {
            return Ok(true);
        };
        if let Some(id) = row.key.as_str().and_then(|k| k.strip_prefix(&prefix))
            && id.strip_prefix("vid_").is_some_and(|suffix| {
                suffix.len() == 32
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
        {
            crate::resources::remove_kv(tx, &format!("video-active:{id}").into())?;
            crate::resources::set_kv(
                tx,
                &format!("video-retired:{id}").into(),
                &Document::new(JsonValue::String(id.into()))?,
                row.time_updated,
            )?;
        }
        crate::resources::remove_kv(tx, &row.key)?;
    }
    Ok(false)
}

fn purge_jobs(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    for status in ["ended", "failed"] {
        let settled = tuple_key(&[
            KeyPart::String(&status.into()),
            KeyPart::Null,
            KeyPart::String(session),
        ]);
        loop {
            if !tx.has_room() {
                return Ok(false);
            }
            let Some(job) = tx
                .index_range::<JobTable>(
                    "session_compaction_job_recovery_idx",
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&settled),
                        order: IndexOrder::Ascending,
                        after: None,
                        limit: 1,
                    },
                )?
                .pop()
            else {
                break;
            };
            if let Some(digest) = &job.record.manifest_digest {
                release_manifest(tx, digest)?;
            }
            remove_row::<JobTable>(tx, job.record)?;
        }
    }
    Ok(true)
}

/// Summaries whose owner is gone and that may be unused now.
pub const RELEASED: &str = "session-manifest-released:";
/// The check of released summaries that is under way.
pub const RELEASE_CHECK: &str = "session-manifest-check";
const RELEASE_CHECKED: usize = 512;

fn released_key(digest: &LosslessString) -> LosslessString {
    LosslessString::from_utf16(RELEASED.encode_utf16().chain(digest.code_units()).collect())
}

fn release_manifest(tx: &mut Write<'_>, digest: &LosslessString) -> Result<(), Error> {
    let name = released_key(digest);
    if !tx.registered::<KvTable>() || tx.get::<KvTable>(&key(&name))?.is_some() {
        return Ok(());
    }
    crate::resources::set_kv(tx, &name, &Document::new(JsonValue::Bool(true))?, 0)
}

/// Must run in every write that refers to a summary again, so that no earlier check removes it.
pub fn hold_manifest(tx: &mut Write<'_>, digest: &LosslessString) -> Result<(), Error> {
    if !tx.registered::<KvTable>() {
        return Ok(());
    }
    crate::resources::remove_kv(tx, &released_key(digest))?;
    let Some(row) = tx.get::<KvTable>(&key(&RELEASE_CHECK.into()))? else {
        return Ok(());
    };
    let mut check = ReleaseCheck::read(row.value.value());
    if check.digests.remove(digest) {
        check.write(tx)?;
    }
    Ok(())
}

#[derive(Default)]
struct ReleaseCheck {
    digests: BTreeSet<LosslessString>,
    states: bool,
    after: Option<Vec<u8>>,
}

impl ReleaseCheck {
    fn read(value: &JsonValue) -> Self {
        let JsonValue::Object(fields) = value else {
            return Self::default();
        };
        Self {
            digests: match fields.get(&"digests".into()) {
                Some(JsonValue::Array(digests)) => digests
                    .iter()
                    .filter_map(|digest| match digest {
                        JsonValue::String(digest) => Some(digest.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => BTreeSet::new(),
            },
            states: fields.get(&"states".into()) == Some(&JsonValue::Bool(true)),
            after: position(value, "after"),
        }
    }

    fn write(&self, tx: &mut Write<'_>) -> Result<(), Error> {
        let digests = self
            .digests
            .iter()
            .cloned()
            .map(JsonValue::String)
            .collect();
        let value = ObjectEncoder::new()
            .field("digests", &JsonValue::Array(digests))
            .field("states", &JsonValue::Bool(self.states))
            .optional("after", &self.after.as_deref().map(position_text))
            .finish();
        crate::resources::set_kv(tx, &RELEASE_CHECK.into(), &Document::new(value)?, 0)
    }

    /// Drops every digest a row of `T` still names. `false` when rows are left for the next write.
    fn pass<T: TableSpec>(
        &mut self,
        tx: &mut Write<'_>,
        named: impl Fn(&T::Record) -> Option<&LosslessString>,
    ) -> Result<bool, Error> {
        while tx.has_room() {
            let rows = tx.scan::<T>(
                self.after
                    .as_deref()
                    .map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                128,
            )?;
            let Some(last) = rows.last() else {
                self.after = None;
                return Ok(true);
            };
            self.after = Some(T::primary_key(last));
            for digest in rows.iter().filter_map(&named) {
                self.digests.remove(digest);
            }
        }
        Ok(false)
    }
}

/// Removes summaries nobody uses any more, one bounded part at a time.
fn purge_manifests(tx: &mut Write<'_>) -> Result<bool, Error> {
    let name = LosslessString::from(RELEASE_CHECK);
    let Some(row) = tx.get::<KvTable>(&key(&name))? else {
        let mut check = ReleaseCheck::default();
        while check.digests.len() < RELEASE_CHECKED && tx.has_room() {
            let Some(row) = crate::resources::first_kv(tx, &RELEASED.into())? else {
                break;
            };
            crate::resources::remove_kv(tx, &row.key)?;
            check.digests.insert(LosslessString::from_utf16(
                row.key.code_units().skip(RELEASED.len()).collect(),
            ));
        }
        if check.digests.is_empty() {
            return Ok(false);
        }
        check.write(tx)?;
        return Ok(true);
    };
    let mut check = ReleaseCheck::read(row.value.value());
    if !check.states {
        if !check.pass::<RevisionTable>(tx, |row| row.manifest_digest.as_ref())? {
            check.write(tx)?;
            return Ok(true);
        }
        check.states = true;
    }
    if !check.pass::<ContextStateTable>(tx, |row| row.manifest_digest.as_ref())? {
        check.write(tx)?;
        return Ok(true);
    }
    while let Some(digest) = check.digests.first().cloned() {
        if !tx.has_room() {
            check.after = Some(vec![u8::MAX]);
            check.write(tx)?;
            return Ok(true);
        }
        check.digests.remove(&digest);
        let named = key(&digest);
        if tx
            .index::<JobTable>("session_compaction_job_manifest_idx", &named, None, 1)?
            .is_empty()
            && tx
                .index::<ExclusionTable>("session_context_exclusion_manifest_idx", &named, None, 1)?
                .is_empty()
        {
            tx.delete::<ManifestTable>(&named)?;
        }
    }
    crate::resources::remove_kv(tx, &name)?;
    Ok(true)
}

/// Does one bounded part of the work that deletions and compactions left behind.
pub fn reclaim_next(tx: &mut Write<'_>) -> Result<bool, Error> {
    if !tx.registered::<KvTable>() {
        return Ok(false);
    }
    Ok(purge_deleted(tx)? || crate::resources::retire_covered(tx)? || purge_manifests(tx)?)
}

pub(crate) fn position_text(position: &[u8]) -> LosslessString {
    position
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .into()
}

pub(crate) fn position(value: &JsonValue, name: &str) -> Option<Vec<u8>> {
    let JsonValue::Object(value) = value else {
        return None;
    };
    let Some(JsonValue::String(text)) = value.get(&name.into()) else {
        return None;
    };
    let text = text.as_str()?.as_bytes();
    text.chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn remove_row<T: TableSpec>(tx: &mut Write<'_>, row: T::Record) -> Result<(), Error> {
    tx.delete::<T>(&T::primary_key(&row)).map(drop)
}

pub(crate) fn purge_primary<T: TableSpec>(
    tx: &mut Write<'_>,
    prefix: &[u8],
    remove: impl Fn(&mut Write<'_>, T::Record) -> Result<(), Error>,
) -> Result<bool, Error> {
    let upper = prefix_end(tx, prefix)?;
    while tx.has_room() {
        let Some(row) = tx
            .scan::<T>(Bound::Included(prefix), Bound::Excluded(&upper), 1)?
            .pop()
        else {
            return Ok(true);
        };
        remove(tx, row)?;
    }
    Ok(false)
}

fn forget_transcript(tx: &mut Write<'_>, prefix: &[u8]) -> Result<(), Error> {
    if !tx.registered::<super::TranscriptRowTable>() {
        return Ok(());
    }
    tx.delete::<super::TranscriptCheckpointTable>(prefix)?;
    tx.delete::<super::TranscriptEpochTable>(prefix)?;
    tx.delete::<super::TranscriptRetirementTable>(prefix)?;
    Ok(())
}

pub fn messages(
    snapshot: &Snapshot,
    session: &LosslessString,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
    after: Option<&IndexCursor>,
    limit: usize,
) -> Result<Vec<IndexEntry<Message>>, Error> {
    message_query(session, lower, upper, order, after, limit, |query| {
        snapshot.index_range::<MessageTable>(MESSAGE_SEQUENCE_INDEX, query)
    })
}

pub fn message_cursors(
    snapshot: &Snapshot,
    session: &LosslessString,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
    after: Option<&IndexCursor>,
    limit: usize,
) -> Result<Vec<IndexCursor>, Error> {
    message_query(session, lower, upper, order, after, limit, |query| {
        snapshot.index_cursors::<MessageTable>(MESSAGE_SEQUENCE_INDEX, query)
    })
}

const MESSAGE_SEQUENCE_INDEX: &str = "session_message_session_seq_idx";

fn message_query<T>(
    session: &LosslessString,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
    after: Option<&IndexCursor>,
    limit: usize,
    read: impl FnOnce(IndexQuery<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    let prefix = key(session);
    let lower = lower.map(|seq| tuple_key(&[KeyPart::String(session), KeyPart::I64(seq)]));
    let upper = upper.map(|seq| tuple_key(&[KeyPart::String(session), KeyPart::I64(seq)]));
    read(IndexQuery {
        lower: lower.as_ref().map(Vec::as_slice),
        upper: upper.as_ref().map(Vec::as_slice),
        prefix: Some(&prefix),
        order,
        after,
        limit,
    })
}

pub fn pending(
    snapshot: &Snapshot,
    session: &LosslessString,
    delivery: Option<&LosslessString>,
    after: Option<&IndexCursor>,
    limit: usize,
) -> Result<Vec<IndexEntry<Pending>>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(session),
        delivery.map_or(KeyPart::Null, KeyPart::String),
    ]);
    snapshot.index_range::<PendingTable>(
        "session_pending_session_delivery_seq_idx",
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Ascending,
            after,
            limit,
        },
    )
}

#[derive(Clone, Debug, PartialEq)]
pub enum Admission {
    Pending(Pending),
    Promoted(Message),
}

pub fn admit(tx: &mut Write<'_>, record: &Pending) -> Result<Admission, Error> {
    if let Some(existing) = tx.get::<PendingTable>(&key(&record.id))? {
        if existing.session_id != record.session_id || existing.type_ != record.type_ {
            return Err(reject(
                tx,
                "input_identity",
                "input identity belongs to another session or kind",
            ));
        }
        return Ok(Admission::Pending(existing));
    }
    if let Some(existing) = tx.get::<MessageTable>(&key(&record.id))? {
        if existing.session_id != record.session_id || existing.type_ != record.type_ {
            return Err(reject(
                tx,
                "input_identity",
                "input identity belongs to another session or kind",
            ));
        }
        return Ok(Admission::Promoted(existing));
    }
    PendingTable::insert(tx, record)?;
    Ok(Admission::Pending(record.clone()))
}

pub fn promote(tx: &mut Write<'_>, message: &Message) -> Result<Pending, Error> {
    let prefix = key(&message.session_id);
    let mut after = None;
    loop {
        let rows = tx.index_range::<PendingTable>(
            "session_pending_session_admitted_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if rows
            .iter()
            .any(|row| row.record.type_.as_str() == Some("compaction"))
        {
            return Err(reject(
                tx,
                "input_lifecycle",
                "compaction admission blocks message promotion",
            ));
        }
        if rows.is_empty() {
            break;
        }
        after = rows.last().map(|row| row.cursor.clone());
    }
    let stored = tx
        .get::<PendingTable>(&key(&message.id))?
        .ok_or_else(|| reject(tx, "input_lifecycle", "pending input is missing"))?;
    if stored.session_id != message.session_id
        || stored.type_ != message.type_
        || !matches!(stored.type_.as_str(), Some("user" | "synthetic"))
        || stored
            .delivery
            .as_ref()
            .is_none_or(LosslessString::is_empty)
    {
        return Err(reject(
            tx,
            "input_lifecycle",
            "pending input cannot promote to this message",
        ));
    }
    MessageTable::insert(tx, message)?;
    tx.delete::<PendingTable>(&key(&message.id))?;
    Ok(stored)
}

pub fn task_by_launch(
    snapshot: &Snapshot,
    parent: &LosslessString,
    assistant: &LosslessString,
    call: &LosslessString,
) -> Result<Option<Task>, Error> {
    Ok(snapshot
        .index::<TaskTable>(
            "session_task_launch_identity_idx",
            &tuple_key(&[
                KeyPart::String(parent),
                KeyPart::String(assistant),
                KeyPart::String(call),
            ]),
            None,
            1,
        )?
        .into_iter()
        .next())
}
pub fn notification_by_transition(
    snapshot: &Snapshot,
    task: &LosslessString,
    type_: &LosslessString,
    revision: i64,
) -> Result<Option<Notification>, Error> {
    Ok(snapshot
        .index::<NotificationTable>(
            "session_task_notification_transition_idx",
            &tuple_key(&[
                KeyPart::String(task),
                KeyPart::String(type_),
                KeyPart::I64(revision),
            ]),
            None,
            1,
        )?
        .into_iter()
        .next())
}

pub fn delete_task(tx: &mut Write<'_>, id: &LosslessString) -> Result<bool, Error> {
    remove_index_prefix::<NotificationTable>(
        tx,
        "session_task_notification_transition_idx",
        &key(id),
    )?;
    let removed = tx.delete::<TaskTable>(&key(id))?;
    if removed {
        crate::resources::source_changed(tx, "task", key(id), true)?;
    }
    Ok(removed)
}

fn voice_wake_prefix(session: &LosslessString) -> String {
    format!(
        "voice-wake:{}:",
        ycoding_schema::stringify_json(&JsonValue::String(session.clone()))
    )
}

pub fn video_job_prefix(session: &LosslessString) -> String {
    format!(
        "video-job:{}:",
        ycoding_schema::stringify_json(&JsonValue::String(session.clone()))
    )
}

pub fn voice_wake_key(session: &LosslessString, admitted_seq: i64) -> LosslessString {
    format!("{}{admitted_seq}", voice_wake_prefix(session)).into()
}

pub fn request_position_key(session: &LosslessString) -> LosslessString {
    format!(
        "provider-request-position:{}",
        ycoding_schema::stringify_json(&JsonValue::String(session.clone()))
    )
    .into()
}

pub fn delete(tx: &mut Write<'_>, id: &LosslessString) -> Result<bool, Error> {
    if tx.get::<SessionTable>(&key(id))?.is_none() {
        return Ok(false);
    }
    crate::coordination::remove_session(tx, id)?;
    delete_task(tx, id)?;
    crate::resources::remove_session_children(tx, id)?;
    crate::resources::remove_kv(tx, &request_position_key(id))?;
    let prefix = key(id);
    loop {
        let rows = tx.index_range::<TaskTable>(
            "session_task_parent_state_updated_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 128,
            },
        )?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            delete_task(tx, &row.record.session_id)?;
        }
    }
    if !purge_history(tx, id)? {
        leave_for_purge(tx, id, |_| {})?;
    }
    forget_transcript(tx, &prefix)?;
    tx.delete::<TodoStateTable>(&prefix)?;
    remove_index_prefix::<JobTable>(
        tx,
        "session_compaction_job_recovery_idx",
        &tuple_key(&[
            KeyPart::String(&"pending".into()),
            KeyPart::Null,
            KeyPart::String(id),
        ]),
    )?;
    super::delete_running(tx, id)?;
    tx.delete::<ContextStateTable>(&prefix)?;
    tx.delete::<InstructionStateTable>(&prefix)?;
    tx.delete::<SessionTable>(&key(id))
}

pub fn delete_revision(
    tx: &mut Write<'_>,
    session: &LosslessString,
    revision: i64,
) -> Result<bool, Error> {
    let mut current = revision;
    let mut deleted = false;
    loop {
        let primary = tuple_key(&[KeyPart::String(session), KeyPart::I64(current)]);
        if tx.get::<RevisionTable>(&primary)?.is_none() {
            return Ok(deleted);
        }
        remove_children::<JobTable>(tx, |row| {
            &row.session_id == session && row.base_context_revision == current
        })?;
        crate::resources::remove_revision_children(tx, session, current)?;
        remove_primary_prefix::<ExclusionTable>(tx, &primary)?;
        remove_children::<ContextStateTable>(tx, |row| {
            &row.session_id == session && row.revision == current
        })?;
        tx.delete::<RevisionTable>(&primary)?;
        deleted = true;
        let Some(next) = current.checked_add(1) else {
            return Ok(deleted);
        };
        if !tx
            .get::<RevisionTable>(&tuple_key(&[KeyPart::String(session), KeyPart::I64(next)]))?
            .is_some_and(|row| row.parent_revision == Some(current))
        {
            return Ok(deleted);
        }
        current = next;
    }
}

fn purge_rows<T: TableSpec>(
    tx: &mut Write<'_>,
    name: &str,
    prefix: &[u8],
    data_of: impl Fn(&T::Record) -> Option<&JsonValue>,
) -> Result<bool, Error> {
    let retire = tx.registered::<AttachmentRetirementTable>();
    let mut retired = BTreeSet::new();
    let mut bytes = 0;
    while tx.has_room() && bytes < PURGE_BYTES {
        let Some(row) = tx
            .index_range::<T>(
                name,
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(prefix),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .pop()
        else {
            return Ok(true);
        };
        if let Some(data) = data_of(&row.record) {
            bytes += ycoding_schema::stringify_json(data).len();
            if retire {
                retire_attachments(tx, data, &mut retired)?;
            }
        }
        tx.delete::<T>(&T::primary_key(&row.record))?;
    }
    Ok(false)
}

fn retire_attachments(
    tx: &mut Write<'_>,
    data: &JsonValue,
    retired: &mut BTreeSet<String>,
) -> Result<(), Error> {
    let mut digests = BTreeSet::new();
    collect_managed_digests(data, &mut digests);
    for digest in digests.difference(retired) {
        AttachmentRetirementTable::put(
            tx,
            &AttachmentRetirement {
                digest: digest.as_str().into(),
            },
        )?;
    }
    retired.append(&mut digests);
    Ok(())
}

fn collect_managed_digests(value: &JsonValue, digests: &mut BTreeSet<String>) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            JsonValue::Object(object) => {
                if let Some(content) = object.get(&"content".into())
                    && let Ok(content) = ManagedAttachmentContent::decode(content)
                    && valid_digest(&content.digest.0)
                    && let Some(digest) = content.digest.0.as_str()
                    && content.path.as_str()
                        == Some(format!("attachments/sha256/{}/{digest}", &digest[..2]).as_str())
                {
                    digests.insert(digest.to_owned());
                }
                pending.extend(object.iter().map(|(_, child)| child));
            }
            JsonValue::Array(values) => pending.extend(values.iter()),
            _ => {}
        }
    }
}

fn remove_index_prefix<T: TableSpec>(
    tx: &mut Write<'_>,
    name: &str,
    prefix: &[u8],
) -> Result<(), Error> {
    loop {
        let rows = tx.index_range::<T>(
            name,
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(prefix),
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

fn prefix_end(tx: &mut Write<'_>, prefix: &[u8]) -> Result<Vec<u8>, Error> {
    let mut upper = prefix.to_vec();
    loop {
        let byte = upper
            .pop()
            .ok_or_else(|| reject(tx, "key_prefix", "cascade requires a bounded tuple prefix"))?;
        if byte != u8::MAX {
            upper.push(byte + 1);
            return Ok(upper);
        }
    }
}

pub(crate) fn remove_primary_prefix<T: TableSpec>(
    tx: &mut Write<'_>,
    prefix: &[u8],
) -> Result<(), Error> {
    let upper = prefix_end(tx, prefix)?;
    loop {
        let rows = tx.scan::<T>(Bound::Included(prefix), Bound::Excluded(&upper), 128)?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            tx.delete::<T>(&T::primary_key(&row))?;
        }
    }
}

pub fn manifest_references(tx: &mut Write<'_>, digest: &LosslessString) -> Result<usize, Error> {
    fn count<T: TableSpec>(
        tx: &mut Write<'_>,
        matches: impl Fn(&T::Record) -> bool,
    ) -> Result<usize, Error> {
        let mut after: Option<Vec<u8>> = None;
        let mut count = 0;
        loop {
            let rows = tx.scan::<T>(
                after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                128,
            )?;
            if rows.is_empty() {
                return Ok(count);
            }
            after = rows.last().map(T::primary_key);
            count += rows.iter().filter(|row| matches(row)).count();
        }
    }
    fn count_index<T: TableSpec>(
        tx: &mut Write<'_>,
        name: &str,
        index_key: &[u8],
    ) -> Result<usize, Error> {
        let mut after: Option<Vec<u8>> = None;
        let mut count = 0;
        loop {
            let rows = tx.index::<T>(name, index_key, after.as_deref(), 128)?;
            if rows.is_empty() {
                return Ok(count);
            }
            after = rows.last().map(T::primary_key);
            count += rows.len();
        }
    }
    let manifest_key = key(digest);
    Ok(
        count_index::<JobTable>(tx, "session_compaction_job_manifest_idx", &manifest_key)?
            + count::<RevisionTable>(tx, |row| row.manifest_digest.as_ref() == Some(digest))?
            + count::<ContextStateTable>(tx, |row| row.manifest_digest.as_ref() == Some(digest))?
            + count_index::<ExclusionTable>(
                tx,
                "session_context_exclusion_manifest_idx",
                &manifest_key,
            )?,
    )
}

pub fn delete_manifest(tx: &mut Write<'_>, digest: &LosslessString) -> Result<bool, Error> {
    if manifest_references(tx, digest)? != 0 {
        return Err(reject(
            tx,
            "restrict",
            "compaction manifest is still referenced",
        ));
    }
    tx.delete::<ManifestTable>(&key(digest))
}

pub fn equal_json(left: &JsonValue, right: &JsonValue) -> bool {
    let mut pending = vec![(left, right)];
    while let Some((left, right)) = pending.pop() {
        match (left, right) {
            (JsonValue::Number(left), JsonValue::Number(right)) => {
                if left.to_bits() != right.to_bits() && !(left.is_nan() && right.is_nan()) {
                    return false;
                }
            }
            (JsonValue::Array(left), JsonValue::Array(right)) => {
                if left.len() != right.len() {
                    return false;
                }
                pending.extend(left.iter().zip(right));
            }
            (JsonValue::Object(left), JsonValue::Object(right)) => {
                if left.len() != right.len() {
                    return false;
                }
                for (key, value) in left.iter() {
                    let Some(other) = right.get(key) else {
                        return false;
                    };
                    pending.push((value, other));
                }
            }
            _ if left != right => return false,
            _ => {}
        }
    }
    true
}
