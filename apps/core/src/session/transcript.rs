use super::{history_pruning, instruction_state, key, projector::record_error};
use crate::exec::budgets::{AllocationLease, BudgetRegistry, CacheOwner};
use std::{
    collections::{BTreeMap, VecDeque},
    ops::{Bound, RangeBounds},
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonValue, LosslessString, ObjectEncoder, session, session_message,
    stringify_json,
};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    analytics::operations::{self, Metric, Outcome},
    session::{
        ContextStateTable, Event, JobTable, MessageTable, SessionTable, TranscriptBodyTable,
        TranscriptCheckpoint, TranscriptCheckpointTable, TranscriptEpoch, TranscriptEpochTable,
        TranscriptRebuildTable, TranscriptRetirement, TranscriptRetirementTable, TranscriptRow,
        TranscriptRowTable,
        transcript::{self as stored, CHECKPOINT, MESSAGE, NOTICE},
        transcript_row_key,
    },
    tuple_key,
};

const OWNER: CacheOwner = CacheOwner::HistoricalTranscriptWindows;
const CACHE_BYTES: usize = OWNER.budget().hard_bytes as usize;
const MAX_ENTRY_BYTES: usize = CACHE_BYTES / 4;
const CACHE_WINDOWS: usize = 128;
const RESTORE_MESSAGES: usize = 32;

#[derive(Default)]
pub(super) struct Cache {
    windows: Mutex<Windows>,
}

type WindowKey = (Vec<u8>, usize, Option<i64>);

#[derive(Default)]
struct Windows {
    entries: BTreeMap<WindowKey, CachedWindow>,
    clock: u64,
    bytes: usize,
    observed: u64,
}

struct CachedWindow {
    _lease: AllocationLease<'static>,
    page: Arc<Window>,
    stale: bool,
    used: u64,
    bytes: usize,
}

pub(super) struct WindowRead {
    pub(super) page: Arc<Window>,
    key: WindowKey,
    previous: Option<Arc<Window>>,
    fresh: bool,
}

#[derive(Clone)]
pub(super) struct Window {
    pub(super) rows: Vec<TranscriptRow>,
    pub(super) has_older: bool,
    pub(super) cursors: Vec<String>,
    pub(super) revisions: Vec<String>,
    messages: Option<Vec<Arc<session_message::Info>>>,
    checkpoint_job: Option<Vec<u8>>,
}

impl Window {
    fn load(
        snapshot: &Snapshot,
        id: &session::Id,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Self, Error> {
        let floor = Floor::read(snapshot, id)?;
        let mut rows = floor.rows(
            snapshot,
            Bound::Unbounded,
            before.map_or(Bound::Unbounded, Bound::Excluded),
            IndexOrder::Descending,
            limit + 1,
        )?;
        let has_older = rows.len() > limit;
        rows.truncate(limit);
        rows.reverse();
        let owner = super::history::owner(id);
        let cursors = rows
            .iter()
            .map(|row| super::history::encode_owner_cursor(&owner, row.seq))
            .collect();
        let revisions = rows
            .iter()
            .map(|row| {
                row.revision
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(Error::Incompatible("invalid prepared transcript revision"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            rows,
            has_older,
            cursors,
            revisions,
            messages: None,
            checkpoint_job: floor.checkpoint.map(|row| key(&row.job_id)),
        })
    }

    fn prepare(&mut self, snapshot: &Snapshot, previous: Option<&Self>) -> Result<(), Error> {
        self.messages = Some(
            self.rows
                .iter()
                .map(|row| {
                    if let Some(previous) = previous
                        && let Some(messages) = &previous.messages
                        && let Ok(index) =
                            previous.rows.binary_search_by_key(&row.seq, |row| row.seq)
                    {
                        let old = &previous.rows[index];
                        if (old.kind, &old.id, &old.revision) == (row.kind, &row.id, &row.revision)
                        {
                            return Ok(Arc::clone(&messages[index]));
                        }
                    }
                    decode(snapshot, row).map(Arc::new)
                })
                .collect::<Result<_, _>>()?,
        );
        Ok(())
    }

    pub(super) fn messages(&self) -> Vec<session_message::Info> {
        self.messages
            .as_ref()
            .expect("prepared window")
            .iter()
            .map(|message| (**message).clone())
            .collect()
    }

    fn bytes(&self) -> usize {
        512usize.saturating_add(
            self.rows
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    let descriptor = 1024usize
                        .saturating_add(row.id.len().saturating_mul(4))
                        .saturating_add(row.measured.as_ref().map_or(0, |model| {
                            stringify_json(model.value()).len().saturating_mul(4)
                        }));
                    let Some(messages) = &self.messages else {
                        return descriptor;
                    };
                    let factor = match messages[index].as_ref() {
                        session_message::Info::Synthetic(row) if row.metadata.is_none() => 2,
                        session_message::Info::System(row) if row.metadata.is_none() => 2,
                        _ => 6,
                    };
                    descriptor.saturating_add((row.bytes as usize).saturating_mul(factor))
                })
                .fold(0usize, usize::saturating_add),
        )
    }
}

impl Cache {
    pub(super) fn observe(&self, position: u64, tables: &[&str], keys: &[(&str, Vec<u8>)]) {
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        windows.observed = windows.observed.max(position);
        if windows.entries.is_empty() {
            return;
        }
        let before = windows.bytes;
        if tables.contains(&TranscriptRebuildTable::NAME) {
            windows.entries.clear();
            windows.bytes = 0;
        }
        for (table, key) in keys {
            let (owner, retire) = match *table {
                JobTable::NAME => {
                    for entry in windows.entries.values_mut() {
                        if entry.page.checkpoint_job.as_ref() == Some(key) {
                            entry.stale = true;
                        }
                    }
                    continue;
                }
                TranscriptRowTable::NAME => (
                    key.split_last_chunk::<{ 2 * (1 + size_of::<i64>()) }>()
                        .expect("transcript key includes kind and sequence")
                        .0,
                    false,
                ),
                TranscriptCheckpointTable::NAME
                | TranscriptEpochTable::NAME
                | ContextStateTable::NAME => (key.as_slice(), true),
                _ => continue,
            };
            let lower = (owner.to_vec(), 0, None);
            if retire {
                let obsolete = windows
                    .entries
                    .range(lower..)
                    .take_while(|((session, _, _), _)| session == owner)
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                for id in obsolete {
                    let entry = windows.entries.remove(&id).expect("resident window");
                    windows.bytes -= entry.bytes;
                }
            } else {
                for (_, entry) in windows
                    .entries
                    .range_mut(lower..)
                    .take_while(|((session, _, _), _)| session == owner)
                {
                    entry.stale = true;
                }
            }
        }
        if before != windows.bytes {
            operations::record(
                Metric::TranscriptResidentBytes,
                windows.bytes as u64,
                Outcome::Ok,
            );
        }
    }

    pub(super) fn window(
        &self,
        snapshot: &Snapshot,
        id: &session::Id,
        limit: usize,
        before: Option<i64>,
    ) -> Result<WindowRead, Error> {
        let key = (key(id.as_lossless()), limit, before);
        let (previous, fresh) = {
            let mut windows = self
                .windows
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let observed = windows.observed;
            windows.clock += 1;
            let used = windows.clock;
            windows
                .entries
                .get_mut(&key)
                .map_or((None, false), |entry| {
                    entry.used = used;
                    (
                        Some(Arc::clone(&entry.page)),
                        // The durable snapshot sees an entire write batch before all its observers run.
                        !entry.stale && Some(observed) == snapshot.projection_position(),
                    )
                })
        };
        operations::record(Metric::TranscriptCacheHit, u64::from(fresh), Outcome::Ok);
        if fresh {
            return Ok(WindowRead {
                page: previous.expect("resident window"),
                key,
                previous: None,
                fresh,
            });
        }
        Ok(WindowRead {
            page: Arc::new(Window::load(snapshot, id, limit, before)?),
            key,
            previous,
            fresh,
        })
    }

    pub(super) fn finish(
        &self,
        snapshot: &Snapshot,
        read: WindowRead,
        bodies: bool,
    ) -> Result<Arc<Window>, Error> {
        let WindowRead {
            mut page,
            key,
            previous,
            fresh,
        } = read;
        if bodies && page.messages.is_none() {
            Arc::make_mut(&mut page).prepare(snapshot, previous.as_deref())?;
        } else if fresh {
            return Ok(page);
        }
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if Some(windows.observed) != snapshot.projection_position()
            || windows.entries.get(&key).is_some_and(|entry| {
                !entry.stale && entry.page.messages.is_some() && page.messages.is_none()
            })
        {
            return Ok(page);
        }
        let bytes = page.bytes();
        if bytes > MAX_ENTRY_BYTES || bytes > CACHE_BYTES {
            return Ok(page);
        }
        if let Some(entry) = windows.entries.remove(&key) {
            windows.bytes -= entry.bytes;
        }
        while windows.bytes > CACHE_BYTES - bytes || windows.entries.len() == CACHE_WINDOWS {
            let id = windows
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .expect("nonempty window cache")
                .0
                .clone();
            let entry = windows.entries.remove(&id).expect("resident window");
            windows.bytes -= entry.bytes;
        }
        let Ok(lease) =
            BudgetRegistry::global().try_reserve(OWNER, bytes as u64, bytes as u64, false)
        else {
            return Ok(page);
        };
        windows.clock += 1;
        let used = windows.clock;
        windows.bytes += bytes;
        windows.entries.insert(
            key,
            CachedWindow {
                _lease: lease,
                page: Arc::clone(&page),
                stale: false,
                used,
                bytes,
            },
        );
        operations::record(
            Metric::TranscriptResidentBytes,
            windows.bytes as u64,
            Outcome::Ok,
        );
        Ok(page)
    }

    pub(super) fn trim_to(&self, max_bytes: usize) -> usize {
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let cap = max_bytes.min(CACHE_BYTES);
        let mut evicted = 0;
        while windows.bytes > cap && !windows.entries.is_empty() {
            let id = windows
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .expect("nonempty window cache")
                .0
                .clone();
            let entry = windows.entries.remove(&id).expect("resident window");
            windows.bytes -= entry.bytes;
            evicted += 1;
        }
        operations::record(
            Metric::TranscriptResidentBytes,
            windows.bytes as u64,
            Outcome::Ok,
        );
        BudgetRegistry::global().record_eviction(OWNER, evicted as u64);
        evicted
    }
}

fn decode(snapshot: &Snapshot, row: &TranscriptRow) -> Result<session_message::Info, Error> {
    let result: Result<session_message::Info, Error> = (|| {
        let body = snapshot
            .get::<TranscriptBodyTable>(&TranscriptRowTable::primary_key(row))?
            .and_then(|row| row.data)
            .ok_or(Error::Incompatible("prepared transcript body unavailable"))?;
        let message = session_message::Info::decode(&body).map_err(record_error)?;
        if message.id().as_lossless() != &row.id {
            return Err(Error::Incompatible(
                "prepared transcript body identity mismatch",
            ));
        }
        Ok(message)
    })();
    operations::record(
        Metric::TranscriptRowsDecoded,
        1,
        if result.is_ok() {
            Outcome::Ok
        } else {
            Outcome::Failed
        },
    );
    match result {
        Err(error) if !error.stops_start() => {
            let item = format!(
                "{}/{}",
                crate::skip::item(&key(&row.session_id)),
                crate::skip::item(&key(&row.id))
            );
            crate::skip::report(STAGE, &item, crate::skip::UNREADABLE);
            placeholder(snapshot, &row.session_id, &row.id)
        }
        result => result,
    }
}

fn placeholder(
    snapshot: &Snapshot,
    session: &LosslessString,
    id: &LosslessString,
) -> Result<session_message::Info, Error> {
    let session = snapshot
        .get::<SessionTable>(&key(session))
        .or_else(|error| {
            if error.stops_start() {
                Err(error)
            } else {
                Ok(None)
            }
        })?;
    let created = session.as_ref().map_or(0, |row| row.time_created) as f64;
    let name = String::from_utf16_lossy(&id.code_units().collect::<Vec<_>>());
    let unknown = || JsonValue::String("unknown".into());
    let model = session.and_then(|row| row.model).map_or_else(
        || {
            ObjectEncoder::new()
                .field("id", &LosslessString::from("unknown"))
                .field("providerID", &LosslessString::from("unknown"))
                .finish()
        },
        |model| model.value().clone(),
    );
    let time = ObjectEncoder::new()
        .field("created", &created)
        .field("completed", &created)
        .finish();
    let error = ObjectEncoder::new()
        .field("type", &LosslessString::from("unreadable"))
        .field(
            "message",
            &LosslessString::from(format!("Message {name} can't be read. It is still stored.")),
        )
        .finish();
    let mut message = JsonObject::new();
    message.insert("id".into(), JsonValue::String(id.clone()));
    message.insert("type".into(), JsonValue::String("assistant".into()));
    message.insert("agent".into(), unknown());
    message.insert("model".into(), model);
    message.insert("content".into(), JsonValue::Array(Vec::new()));
    message.insert("time".into(), time);
    message.insert("error".into(), error);
    session_message::Info::decode(&JsonValue::Object(message)).map_err(record_error)
}

pub(super) struct Floor {
    owner: LosslessString,
    checkpoint: Option<TranscriptCheckpoint>,
    legacy: Option<i64>,
    epoch: Option<i64>,
}

impl Floor {
    pub(super) fn read(snapshot: &Snapshot, id: &session::Id) -> Result<Self, Error> {
        if snapshot.get::<TranscriptRebuildTable>(&[])?.is_some() {
            return Err(Error::Domain {
                kind: "transcript_preparing",
                message: "The active transcript is being prepared after a store upgrade",
            });
        }
        let owner = id.as_lossless();
        let primary = key(owner);
        let checkpoint = snapshot.get::<TranscriptCheckpointTable>(&primary)?;
        let checkpoint = match checkpoint {
            Some(checkpoint) if valid_checkpoint(snapshot, &primary, &checkpoint)? => {
                Some(checkpoint)
            }
            Some(_) => {
                return Err(Error::Incompatible(
                    "prepared transcript checkpoint no longer matches its authority",
                ));
            }
            None => None,
        };
        let legacy = if checkpoint.is_none() {
            snapshot
                .index_range::<TranscriptRowTable>(
                    "session_transcript_legacy_floor_idx",
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&primary),
                        order: IndexOrder::Descending,
                        after: None,
                        limit: 1,
                    },
                )?
                .first()
                .map(|entry| entry.record.seq)
        } else {
            None
        };
        let epoch = snapshot
            .get::<TranscriptEpochTable>(&primary)?
            .map(|row| row.start);
        Ok(Self {
            owner: owner.clone(),
            checkpoint,
            legacy,
            epoch,
        })
    }

    pub(super) fn rows(
        &self,
        snapshot: &Snapshot,
        lower: Bound<i64>,
        upper: Bound<i64>,
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let floor = self.checkpoint.as_ref().map_or_else(
            || self.legacy.map_or(Bound::Unbounded, Bound::Included),
            |checkpoint| Bound::Excluded(checkpoint.seq),
        );
        let message_lower = max_lower(lower, floor);
        let messages = self.scan(snapshot, MESSAGE, message_lower, upper, order, limit)?;
        let notices = match self.epoch {
            Some(epoch) => self.scan(
                snapshot,
                NOTICE,
                max_lower(message_lower, Bound::Excluded(epoch)),
                upper,
                order,
                limit,
            )?,
            None => Vec::new(),
        };
        let checkpoint = self
            .checkpoint
            .as_ref()
            .filter(|checkpoint| contains(lower, upper, checkpoint.seq));
        let mut rows = Vec::with_capacity(limit);
        if order == IndexOrder::Ascending
            && let Some(checkpoint) = checkpoint
        {
            rows.push(self.checkpoint_row(snapshot, checkpoint)?);
        }
        let mut messages = messages.into_iter().peekable();
        let mut notices = notices.into_iter().peekable();
        while rows.len() < limit {
            let next = match (messages.peek(), notices.peek()) {
                (Some(message), Some(notice)) if message.seq == notice.seq => {
                    notices.next();
                    messages.next()
                }
                (Some(message), Some(notice))
                    if match order {
                        IndexOrder::Ascending => message.seq < notice.seq,
                        IndexOrder::Descending => message.seq > notice.seq,
                    } =>
                {
                    messages.next()
                }
                (_, Some(_)) => notices.next(),
                _ => messages.next(),
            };
            let Some(next) = next else {
                break;
            };
            rows.push(next);
        }
        if order == IndexOrder::Descending
            && rows.len() < limit
            && let Some(checkpoint) = checkpoint
        {
            rows.push(self.checkpoint_row(snapshot, checkpoint)?);
        }
        Ok(rows)
    }

    fn checkpoint_row(
        &self,
        snapshot: &Snapshot,
        checkpoint: &TranscriptCheckpoint,
    ) -> Result<TranscriptRow, Error> {
        let row = snapshot
            .get::<TranscriptRowTable>(&transcript_row_key(
                &self.owner,
                CHECKPOINT,
                checkpoint.seq,
            ))?
            .ok_or(Error::Incompatible(
                "prepared transcript checkpoint row unavailable",
            ))?;
        if row.revision != checkpoint.revision || row.id != checkpoint.id {
            return Err(Error::Incompatible(
                "prepared transcript checkpoint row mismatch",
            ));
        }
        Ok(row)
    }

    fn scan(
        &self,
        snapshot: &Snapshot,
        kind: i64,
        lower: Bound<i64>,
        upper: Bound<i64>,
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let lower = match lower {
            Bound::Excluded(seq) => seq.checked_add(1),
            Bound::Included(seq) => Some(seq),
            Bound::Unbounded => Some(i64::MIN),
        };
        let upper = match upper {
            Bound::Excluded(seq) => seq.checked_sub(1),
            Bound::Included(seq) => Some(seq),
            Bound::Unbounded => Some(i64::MAX),
        };
        let (Some(lower), Some(upper)) = (lower, upper) else {
            return Ok(Vec::new());
        };
        if lower > upper {
            return Ok(Vec::new());
        }
        let lower = transcript_row_key(&self.owner, kind, lower);
        let upper = transcript_row_key(&self.owner, kind, upper);
        match snapshot.scan_ordered::<TranscriptRowTable>(
            Bound::Included(&lower),
            Bound::Included(&upper),
            order,
            limit,
        ) {
            Err(error) if !error.stops_start() => {
                self.scan_damaged(snapshot, kind, &lower, &upper, order, limit)
            }
            rows => rows,
        }
    }

    fn scan_damaged(
        &self,
        snapshot: &Snapshot,
        kind: i64,
        lower: &[u8],
        upper: &[u8],
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let mut rows = VecDeque::new();
        let mut after: Option<Vec<u8>> = None;
        loop {
            let page = snapshot.scan_each::<TranscriptRowTable>(
                after
                    .as_deref()
                    .map_or(Bound::Included(lower), Bound::Excluded),
                Bound::Included(upper),
                128,
            )?;
            let Some((last, _)) = page.last() else { break };
            after = Some(last.clone());
            for (key, row) in page {
                let row = match row {
                    Ok(row) => Some(row),
                    Err(_) => {
                        crate::skip::report(
                            STAGE,
                            &crate::skip::item(&key),
                            crate::skip::UNREADABLE,
                        );
                        self.stand_in(snapshot, kind, &key)?
                    }
                };
                rows.extend(row);
                if rows.len() > limit {
                    match order {
                        IndexOrder::Ascending => {
                            rows.pop_back();
                        }
                        IndexOrder::Descending => {
                            rows.pop_front();
                        }
                    }
                }
            }
        }
        if order == IndexOrder::Descending {
            rows.make_contiguous().reverse();
        }
        Ok(rows.into())
    }

    fn stand_in(
        &self,
        snapshot: &Snapshot,
        kind: i64,
        row_key: &[u8],
    ) -> Result<Option<TranscriptRow>, Error> {
        let Some(seq) = row_key
            .last_chunk::<8>()
            .map(|bytes| i64::from_be_bytes(*bytes) ^ i64::MIN)
        else {
            return Ok(None);
        };
        if kind != MESSAGE {
            return Ok(None);
        }
        let exact = tuple_key(&[KeyPart::String(&self.owner), KeyPart::I64(seq)]);
        let cursor = snapshot
            .index_cursors::<MessageTable>(
                "session_message_session_seq_idx",
                IndexQuery {
                    lower: Bound::Included(&exact),
                    upper: Bound::Included(&exact),
                    prefix: None,
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .pop();
        Ok(cursor
            .and_then(|cursor| super::index::decode_string_key(&cursor.primary_key))
            .map(|id| TranscriptRow {
                session_id: self.owner.clone(),
                kind,
                seq,
                id,
                revision: "unreadable".into(),
                bytes: 0,
                legacy_floor: 0,
                completed: 1,
                measured: None,
            }))
    }
}

fn max_lower(left: Bound<i64>, right: Bound<i64>) -> Bound<i64> {
    let order = |bound| match bound {
        Bound::Unbounded => (i64::MIN, false),
        Bound::Included(seq) => (seq, false),
        Bound::Excluded(seq) => (seq, true),
    };
    if order(left) >= order(right) {
        left
    } else {
        right
    }
}

fn contains(lower: Bound<i64>, upper: Bound<i64>, seq: i64) -> bool {
    (lower, upper).contains(&seq)
}

fn valid_checkpoint(
    snapshot: &Snapshot,
    key: &[u8],
    checkpoint: &TranscriptCheckpoint,
) -> Result<bool, Error> {
    let state = snapshot.get::<ContextStateTable>(key)?;
    let job = snapshot.get::<JobTable>(&super::key(&checkpoint.job_id))?;
    if !state.is_some_and(|row| {
        row.status.as_str() == Some("active")
            && row.revision == checkpoint.context_revision
            && row.manifest_digest.as_ref() == Some(&checkpoint.manifest_digest)
            && row.time_activated == Some(checkpoint.activated)
    }) || !job.is_some_and(|row| {
        row.status.as_str() == Some("ended")
            && row.time_ended.is_some()
            && row.session_id == checkpoint.session_id
            && row.manifest_digest.as_ref() == Some(&checkpoint.manifest_digest)
    }) {
        return Ok(false);
    }
    Ok(snapshot
        .get::<TranscriptRowTable>(&transcript_row_key(
            &checkpoint.session_id,
            MESSAGE,
            checkpoint.seq,
        ))?
        .is_none_or(|row| {
            row.id == checkpoint.boundary_id && Some(row.revision) == checkpoint.boundary_revision
        }))
}

pub(super) fn visit(
    snapshot: &Snapshot,
    id: &session::Id,
    mut visit: impl FnMut(&session_message::Info) -> Result<(), Error>,
) -> Result<(), Error> {
    let floor = Floor::read(snapshot, id)?;
    let mut lower = Bound::Unbounded;
    loop {
        let rows = floor.rows(
            snapshot,
            lower,
            Bound::Unbounded,
            IndexOrder::Ascending,
            128,
        )?;
        for row in &rows {
            visit(&decode(snapshot, row)?)?;
        }
        if rows.len() < 128 {
            return Ok(());
        }
        lower = Bound::Excluded(rows.last().expect("full page").seq);
    }
}

pub(super) fn checkpoint(tx: &mut Write<'_>, id: &session::Id) -> Result<(), Error> {
    let owner = id.as_lossless();
    let primary = key(owner);
    let previous = tx.get::<TranscriptCheckpointTable>(&primary)?;
    let qualified = history_pruning::checkpoint_in(tx, id)?;
    if let Some(previous) = &previous {
        match &qualified {
            None => stored::restore_checkpoint(tx, previous)?,
            Some(next) if next.through < previous.seq => stored::restore_checkpoint(tx, previous)?,
            Some(next) if next.through > previous.seq => {
                stored::delete_display(tx, owner, CHECKPOINT, previous.seq)?
            }
            _ => {}
        }
    }
    let Some(qualified) = qualified else {
        return Ok(());
    };
    let boundary =
        tx.get::<TranscriptRowTable>(&transcript_row_key(owner, MESSAGE, qualified.through))?;
    let boundary_revision = boundary.map(|row| row.revision).or_else(|| {
        previous.and_then(|row| {
            (row.boundary_id == qualified.boundary_id)
                .then_some(row.boundary_revision)
                .flatten()
        })
    });
    let boundary_source = tx
        .get::<MessageTable>(&key(&qualified.boundary_id))?
        .as_ref()
        .map(stored::source_revision);
    let entry = history_pruning::checkpoint_message(&qualified)?;
    let row = stored::put_display(tx, owner, CHECKPOINT, qualified.through, &entry.message)?;
    TranscriptCheckpointTable::put(
        tx,
        &TranscriptCheckpoint {
            session_id: owner.clone(),
            seq: qualified.through,
            manifest_digest: qualified.manifest_digest,
            context_revision: qualified.state.revision,
            activated: qualified.activated,
            job_id: qualified.job,
            boundary_id: qualified.boundary_id,
            boundary_revision,
            boundary_source,
            id: row.id,
            revision: row.revision,
        },
    )?;
    TranscriptRetirementTable::put(
        tx,
        &TranscriptRetirement {
            session_id: owner.clone(),
            through: qualified.through,
        },
    )
}

pub(super) fn notice(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    if let Some(entry) = instruction_state::notice(event)? {
        stored::put_display(tx, &event.aggregate_id, NOTICE, entry.seq, &entry.message)?;
    }
    Ok(())
}

pub(super) fn epoch(tx: &mut Write<'_>, session: &LosslessString, seq: i64) -> Result<(), Error> {
    TranscriptEpochTable::put(
        tx,
        &TranscriptEpoch {
            session_id: session.clone(),
            start: seq,
        },
    )
}

pub(super) fn fork(
    tx: &mut Write<'_>,
    parent: &session::Id,
    through: i64,
    child: &session::Id,
    start: i64,
) -> Result<(), Error> {
    epoch(tx, child.as_lossless(), start)?;
    if start >= through {
        return Ok(());
    }
    let upper = transcript_row_key(parent.as_lossless(), NOTICE, through);
    let mut lower = Bound::Included(transcript_row_key(parent.as_lossless(), NOTICE, start));
    loop {
        let rows = tx.scan::<TranscriptRowTable>(
            lower.as_ref().map(Vec::as_slice),
            Bound::Included(&upper),
            128,
        )?;
        let Some(last) = rows.last() else {
            return Ok(());
        };
        lower = Bound::Excluded(TranscriptRowTable::primary_key(last));
        for mut row in rows {
            let mut body = tx
                .get::<TranscriptBodyTable>(&TranscriptRowTable::primary_key(&row))?
                .ok_or(Error::Incompatible("prepared transcript body unavailable"))?;
            row.session_id = child.as_lossless().clone();
            body.session_id = child.as_lossless().clone();
            stored::put(tx, &row, &body)?;
        }
    }
}

const STAGE: &str = "transcript";

async fn rebuild_around_damage(client: Client) -> Result<bool, Error> {
    let reader = client.clone();
    let damage = crate::exec::spawn_blocking(move || damage(&reader.snapshot()?))
        .await
        .map_err(|_| Error::Closed)??;
    if matches!(damage, Damage::None) {
        return Ok(false);
    }
    client
        .submit_background(move |tx| skip_damage(tx, damage))?
        .await?;
    Ok(true)
}

enum Damage {
    None,
    Messages {
        readable: Vec<Vec<u8>>,
        last: LosslessString,
        done: bool,
    },
    Session {
        id: LosslessString,
        unreadable: Vec<(i64, session_message::Info)>,
    },
}

fn damage(snapshot: &Snapshot) -> Result<Damage, Error> {
    let Some(rebuild) = snapshot.get::<TranscriptRebuildTable>(&[])? else {
        return Ok(Damage::None);
    };
    if rebuild.messages_done == 0 {
        let after = rebuild.message_after.as_ref().map(key);
        let page = snapshot.scan_each::<MessageTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            RESTORE_MESSAGES,
        )?;
        let Some((last, _)) = page.last() else {
            return Ok(Damage::None);
        };
        let Some(last) = super::index::decode_string_key(last) else {
            return Ok(Damage::None);
        };
        let done = page.len() < RESTORE_MESSAGES;
        let readable = page
            .into_iter()
            .filter_map(|(key, row)| {
                if row.is_err() {
                    crate::skip::report(STAGE, &crate::skip::item(&key), crate::skip::UNREADABLE);
                    return None;
                }
                Some(key)
            })
            .collect();
        return Ok(Damage::Messages {
            readable,
            last,
            done,
        });
    }
    let after = rebuild.session_after.as_ref().map(key);
    let Some((primary, _)) = snapshot
        .scan_each::<SessionTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            1,
        )?
        .pop()
    else {
        return Ok(Damage::None);
    };
    let Some(id) = super::index::decode_string_key(&primary) else {
        return Ok(Damage::None);
    };
    let prefix = key(&id);
    let mut unreadable = Vec::new();
    let mut after = None;
    loop {
        let page = snapshot.index_range_each::<MessageTable>(
            "session_message_session_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        let Some((last, _)) = page.last() else {
            return Ok(Damage::Session { id, unreadable });
        };
        after = Some(last.clone());
        for (cursor, row) in page {
            if row.is_ok() {
                continue;
            }
            let (Some(seq), Some(message)) = (
                cursor
                    .logical_key
                    .last_chunk::<8>()
                    .map(|bytes| i64::from_be_bytes(*bytes) ^ i64::MIN),
                super::index::decode_string_key(&cursor.primary_key),
            ) else {
                continue;
            };
            unreadable.push((seq, placeholder(snapshot, &id, &message)?));
        }
    }
}

fn skip_damage(tx: &mut Write<'_>, damage: Damage) -> Result<(), Error> {
    let Some(mut rebuild) = tx.get::<TranscriptRebuildTable>(&[])? else {
        return Ok(());
    };
    match damage {
        Damage::None => return Ok(()),
        Damage::Messages {
            readable,
            last,
            done,
        } => {
            for primary in readable {
                if let Some(row) = tx.get::<MessageTable>(&primary)? {
                    stored::prepare_existing_message(tx, &row)?;
                }
            }
            rebuild.message_after = Some(last);
            rebuild.messages_done = i64::from(done);
        }
        Damage::Session { id, unreadable } => {
            for (seq, message) in unreadable {
                stored::put_display(tx, &id, MESSAGE, seq, &message)?;
            }
            rebuild.session_after = Some(id);
        }
    }
    TranscriptRebuildTable::put(tx, &rebuild)
}

pub(super) async fn maintain(client: Client) -> Result<bool, Error> {
    if !client
        .catalog()
        .tables()
        .iter()
        .any(|table| table.name == TranscriptRebuildTable::NAME)
    {
        return Ok(false);
    }
    let damaged = client.clone();
    let prepared = client
        .submit_background(move |tx| {
            if tx.get::<TranscriptRebuildTable>(&[])?.is_some() {
                rebuild(tx)?;
                return Ok((true, None));
            }
            let Some(target) = tx
                .scan::<TranscriptRetirementTable>(Bound::Unbounded, Bound::Unbounded, 1)?
                .pop()
            else {
                return Ok((false, None));
            };
            let owner = &target.session_id;
            let mut remaining = RESTORE_MESSAGES;
            let mut retired_rows = 0_u64;
            let mut display_bytes = Some(0_u64);
            for kind in [MESSAGE, NOTICE] {
                let floor = transcript_row_key(owner, kind, i64::MIN);
                let through = transcript_row_key(owner, kind, target.through);
                let rows = tx.scan::<TranscriptRowTable>(
                    Bound::Included(&floor),
                    Bound::Included(&through),
                    remaining,
                )?;
                remaining -= rows.len();
                for row in rows {
                    stored::delete_display(tx, owner, kind, row.seq)?;
                    retired_rows += 1;
                    display_bytes = display_bytes.and_then(|sum| {
                        u64::try_from(row.bytes)
                            .ok()
                            .and_then(|bytes| sum.checked_add(bytes))
                    });
                }
                if remaining == 0 {
                    return Ok((true, Some((retired_rows, display_bytes))));
                }
            }
            tx.delete::<TranscriptRetirementTable>(&key(owner))?;
            Ok((
                true,
                (retired_rows > 0).then_some((retired_rows, display_bytes)),
            ))
        })?
        .await;
    let (changed, retired) = match prepared {
        Err(error) if !error.stops_start() => {
            return rebuild_around_damage(damaged).await;
        }
        prepared => prepared?,
    };
    if let Some((rows, bytes)) = retired {
        operations::record(Metric::TranscriptRetiredRows, rows, Outcome::Ok);
        if let Some(bytes) = bytes {
            operations::record(Metric::TranscriptRetiredDisplayBytes, bytes, Outcome::Ok);
        }
    }
    Ok(changed)
}

fn rebuild(tx: &mut Write<'_>) -> Result<(), Error> {
    let Some(mut rebuild) = tx.get::<TranscriptRebuildTable>(&[])? else {
        return Ok(());
    };
    if rebuild.messages_done == 0 {
        let after = rebuild.message_after.as_ref().map(key);
        let rows = tx.scan::<MessageTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            RESTORE_MESSAGES,
        )?;
        for row in &rows {
            stored::prepare_existing_message(tx, row)?;
        }
        rebuild.message_after = rows.last().map(|row| row.id.clone());
        rebuild.messages_done = i64::from(rows.len() < RESTORE_MESSAGES);
    } else {
        let after = rebuild.session_after.as_ref().map(key);
        let mut rows = tx.scan::<SessionTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            1,
        )?;
        let Some(row) = rows.pop() else {
            tx.delete::<TranscriptRebuildTable>(&[])?;
            return Ok(());
        };
        let id = session::Id::new(row.id.clone()).map_err(record_error)?;
        checkpoint(tx, &id)?;
        if let Some(state) = instruction_state::current(tx, &id)? {
            epoch(tx, &row.id, state.epoch_start)?;
            for event in instruction_state::updates_in(tx, &id, state.epoch_start)? {
                if let Some(entry) = instruction_state::notice(&event)? {
                    stored::put_display(tx, &row.id, NOTICE, entry.seq, &entry.message)?;
                }
            }
        }
        rebuild.session_after = Some(row.id);
    }
    TranscriptRebuildTable::put(tx, &rebuild)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_cache_charges_the_global_owner_and_releases_on_trim() {
        use crate::exec::budgets::{BudgetRegistry, CacheOwner};
        use ycoding_store::{Metadata, Options, Store, native};
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([74; 16], 1),
        )
        .unwrap();
        let snapshot = store.client().transcript_snapshot().unwrap();
        let cache = Cache::default();
        cache.observe(snapshot.projection_position().unwrap(), &[], &[]);
        let bytes = || {
            BudgetRegistry::global()
                .owner_usage(CacheOwner::HistoricalTranscriptWindows)
                .physical_bytes
        };
        let before = bytes();
        let window = Arc::new(Window {
            rows: vec![],
            has_older: false,
            cursors: vec![],
            revisions: vec![],
            messages: None,
            checkpoint_job: None,
        });
        let expected = window.bytes() as u64;
        cache
            .finish(
                &snapshot,
                WindowRead {
                    page: window,
                    key: (vec![1], 10, None),
                    previous: None,
                    fresh: false,
                },
                false,
            )
            .unwrap();
        assert_eq!(bytes(), before + expected);
        assert_eq!(cache.trim_to(0), 1);
        assert_eq!(bytes(), before);
    }

    #[test]
    fn transcript_cache_budget_stays_within_hard_32_mib_cap() {
        let cap = std::hint::black_box(CACHE_BYTES);
        assert!(
            cap <= 32 * 1024 * 1024,
            "historical transcript cache byte cap {} exceeds 32 MiB hard budget",
            CACHE_BYTES
        );
        assert!(MAX_ENTRY_BYTES <= cap / 4);
    }

    #[test]
    fn transcript_cache_trim_to_evicts_lru_windows_within_target() {
        let cache = Cache::default();
        let empty = Arc::new(Window {
            rows: Vec::new(),
            has_older: false,
            cursors: Vec::new(),
            revisions: Vec::new(),
            messages: None,
            checkpoint_job: None,
        });
        {
            let mut windows = cache.windows.lock().unwrap();
            for (idx, bytes) in [(1u64, 4096usize), (2, 4096), (3, 4096)] {
                windows.bytes += bytes;
                windows.entries.insert(
                    (vec![idx as u8], 10, None),
                    CachedWindow {
                        _lease: BudgetRegistry::global()
                            .try_reserve(OWNER, bytes as u64, bytes as u64, false)
                            .unwrap(),
                        page: Arc::clone(&empty),
                        stale: false,
                        used: idx,
                        bytes,
                    },
                );
            }
        }
        assert_eq!(cache.trim_to(5000), 2);
        let windows = cache.windows.lock().unwrap();
        assert_eq!(windows.entries.len(), 1);
        assert_eq!(windows.bytes, 4096);
        assert!(windows.entries.contains_key(&(vec![3u8], 10, None)));
    }
}
