use super::{history::Entry, key, projector::record_error, store::Service};
use crate::skip;
use std::ops::Bound;
use ycoding_schema::{
    JsonObject, JsonPath, JsonValue, LosslessString, ObjectDecoder, instruction, session,
    session_message,
};
use ycoding_store::{
    Error, IndexCursor, IndexOrder, IndexQuery, KeyPart, Snapshot, Write,
    session::{
        Document, Event, EventTable, InstructionState, InstructionStateTable, MessageTable,
        Session, SessionTable, TranscriptEpochTable, TranscriptRowTable, transcript::NOTICE,
        transcript_row_key,
    },
    tuple_key,
};

pub(super) const EMPTY_FORK_EPOCH: i64 = -1;
const UPDATE: &str = "session.instructions.updated.2";
const EVENT_TYPE_INDEX: &str = "event_aggregate_type_seq_idx";
const RELEVANT: &[&str] = &[
    UPDATE,
    "session.compaction.ended.1",
    "session.compaction.ended.2",
    "session.moved.1",
    "session.revert.committed.1",
];

enum Reader<'a, 'b> {
    Snapshot(&'a Snapshot),
    Transaction(&'a mut Write<'b>),
}

struct EventBounds {
    prefix: Vec<u8>,
    lower: Bound<Vec<u8>>,
    upper: Bound<Vec<u8>>,
}

impl EventBounds {
    fn new(id: &session::Id, type_: &str, lower: Bound<i64>, upper: Bound<i64>) -> Self {
        let type_ = type_.into();
        let prefix = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::String(&type_)]);
        let bound = |seq| {
            tuple_key(&[
                KeyPart::String(id.as_lossless()),
                KeyPart::String(&type_),
                KeyPart::I64(seq),
            ])
        };
        Self {
            prefix,
            lower: lower.map(bound),
            upper: upper.map(bound),
        }
    }

    fn query<'a>(
        &'a self,
        order: IndexOrder,
        after: Option<&'a IndexCursor>,
        limit: usize,
    ) -> IndexQuery<'a> {
        IndexQuery {
            lower: self.lower.as_ref().map(Vec::as_slice),
            upper: self.upper.as_ref().map(Vec::as_slice),
            prefix: Some(&self.prefix),
            order,
            after,
            limit,
        }
    }

    fn has_event(&self, snapshot: &Snapshot) -> Result<bool, Error> {
        Ok(self.latest_sequence(snapshot)?.is_some())
    }

    fn latest_sequence(&self, snapshot: &Snapshot) -> Result<Option<i64>, Error> {
        let cursors = snapshot.index_cursors::<EventTable>(
            EVENT_TYPE_INDEX,
            self.query(IndexOrder::Descending, None, 1),
        )?;
        let Some(cursor) = cursors.first() else {
            return Ok(None);
        };
        let bytes = cursor
            .logical_key
            .strip_prefix(self.prefix.as_slice())
            .and_then(|key| key.strip_prefix(&[2]))
            .and_then(|seq| seq.try_into().ok())
            .ok_or(Error::Incompatible(
                "invalid instruction event sequence index",
            ))?;
        Ok(Some(i64::from_be_bytes(bytes) ^ i64::MIN))
    }
}

impl Reader<'_, '_> {
    fn session(&mut self, id: &session::Id) -> Result<Option<Session>, Error> {
        match self {
            Self::Snapshot(snapshot) => snapshot.get::<SessionTable>(&key(id.as_lossless())),
            Self::Transaction(tx) => tx.get::<SessionTable>(&key(id.as_lossless())),
        }
    }

    fn events(
        &mut self,
        id: &session::Id,
        type_: &str,
        lower: Bound<i64>,
        upper: Bound<i64>,
    ) -> Result<Vec<Event>, Error> {
        let bounds = EventBounds::new(id, type_, lower, upper);
        let mut after = None;
        let mut events = Vec::new();
        loop {
            let query = bounds.query(IndexOrder::Ascending, after.as_ref(), 128);
            let rows = match self {
                Self::Snapshot(snapshot) => {
                    snapshot.index_range::<EventTable>(EVENT_TYPE_INDEX, query)?
                }
                Self::Transaction(tx) => tx.index_range::<EventTable>(EVENT_TYPE_INDEX, query)?,
            };
            if rows.is_empty() {
                return Ok(events);
            }
            after = rows.last().map(|row| row.cursor.clone());
            events.extend(rows.into_iter().map(|row| row.record));
        }
    }

    fn copied_checkpoints(&mut self, id: &session::Id) -> Result<Vec<i64>, Error> {
        let type_ = LosslessString::from("synthetic");
        let prefix = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::String(&type_)]);
        let mut after = None;
        let mut checkpoints = Vec::new();
        loop {
            let query = IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            };
            let rows = match self {
                Self::Snapshot(snapshot) => snapshot.index_range_each::<MessageTable>(
                    "session_message_session_type_seq_idx",
                    query,
                )?,
                Self::Transaction(tx) => tx.index_range_each::<MessageTable>(
                    "session_message_session_type_seq_idx",
                    query,
                )?,
            };
            if rows.is_empty() {
                checkpoints.dedup();
                return Ok(checkpoints);
            }
            after = rows.last().map(|(cursor, _)| cursor.clone());
            for row in rows.into_iter().filter_map(|(_, row)| {
                row.inspect_err(|_| {
                    skip::report(
                        "instructions",
                        &id.as_lossless().to_utf8().unwrap_or_default(),
                        skip::UNREADABLE,
                    )
                })
                .ok()
            }) {
                if matches!(
                    super::read_json::field(&row.data, &["metadata", "compactionCheckpoint"]),
                    Some(JsonValue::Object(_))
                ) {
                    checkpoints.push(row.seq);
                }
            }
        }
    }
}

type Segment = (session::Id, Option<i64>);

fn lineage(
    reader: &mut Reader<'_, '_>,
    id: &session::Id,
    through: Option<i64>,
    visited: &mut Vec<session::Id>,
) -> Result<Vec<Segment>, Error> {
    if visited.contains(id) {
        return Err(Error::Rejected("cyclic Session instruction lineage"));
    }
    visited.push(id.clone());
    let row = reader.session(id)?;
    let mut segments = match row.and_then(|row| row.fork_session_id.zip(row.fork_seq)) {
        Some((parent, seq)) => lineage(
            reader,
            &session::Id::new(parent).map_err(record_error)?,
            Some(through.map_or(seq, |through| through.min(seq))),
            visited,
        )?,
        None => Vec::new(),
    };
    segments.push((id.clone(), through));
    Ok(segments)
}

fn upper_bound(through: Option<i64>, before: Option<i64>) -> Bound<i64> {
    match (through, before) {
        (Some(through), Some(before)) if through < before => Bound::Included(through),
        (_, Some(before)) => Bound::Excluded(before),
        (Some(through), None) => Bound::Included(through),
        (None, None) => Bound::Unbounded,
    }
}

fn events(
    reader: &mut Reader<'_, '_>,
    segments: &[Segment],
    types: &[&str],
    after: Option<i64>,
    lower: Bound<i64>,
    before: Option<i64>,
) -> Result<Vec<Event>, Error> {
    let lower = match (lower, after) {
        (Bound::Included(from), Some(after)) if from > after => Bound::Included(from),
        (Bound::Excluded(from), Some(after)) => Bound::Excluded(from.max(after)),
        (_, Some(after)) => Bound::Excluded(after),
        (lower, None) => lower,
    };
    let mut events = Vec::new();
    for (id, through) in segments {
        let upper = upper_bound(*through, before);
        let mut rows = Vec::new();
        for type_ in types {
            rows.extend(reader.events(id, type_, lower, upper)?);
        }
        rows.sort_by_key(|event| event.seq);
        events.extend(rows);
    }
    Ok(events)
}

fn delta(event: &Event) -> Result<instruction::Delta, Error> {
    let path = JsonPath::default();
    ObjectDecoder::new(&event.data, &path)
        .map_err(record_error)?
        .field("delta")
        .map_err(record_error)
}

fn fold(
    id: &session::Id,
    events: &[Event],
    checkpoints: &[i64],
    mut state: Option<InstructionState>,
) -> Result<Option<InstructionState>, Error> {
    let mut checkpoint = 0;
    let apply_checkpoint = |state: &mut Option<InstructionState>, seq: i64| {
        if let Some(state) = state {
            state.epoch_start = seq;
            state.through_seq = state.through_seq.max(seq);
            state.initial_values = state.current_values.clone();
        }
    };
    for event in events {
        while checkpoints
            .get(checkpoint)
            .is_some_and(|&seq| seq < event.seq)
        {
            apply_checkpoint(&mut state, checkpoints[checkpoint]);
            checkpoint += 1;
        }
        match event.type_.as_str() {
            Some("session.moved.1" | "session.revert.committed.1") => state = None,
            Some("session.compaction.ended.1" | "session.compaction.ended.2") => {
                if let Some(state) = &mut state {
                    state.epoch_start = event.seq;
                    state.through_seq = event.seq;
                    state.initial_values = state.current_values.clone();
                }
            }
            Some(UPDATE) => {
                let current = state
                    .as_ref()
                    .map(|state| state.current_values.domain())
                    .transpose()?
                    .unwrap_or_else(|| instruction::Values(JsonObject::new()));
                let current = Document::from_domain(&crate::instructions::apply_hash_delta(
                    &current,
                    &delta(event)?,
                ))?;
                match &mut state {
                    Some(state) => {
                        state.through_seq = event.seq;
                        state.current_values = current;
                    }
                    None => {
                        state = Some(InstructionState {
                            session_id: id.as_lossless().clone(),
                            epoch_start: event.seq,
                            through_seq: event.seq,
                            initial_values: current.clone(),
                            current_values: current,
                        })
                    }
                }
            }
            _ => {}
        }
    }
    for &seq in &checkpoints[checkpoint..] {
        apply_checkpoint(&mut state, seq);
    }
    Ok(state)
}

pub(super) fn prepared(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<Option<InstructionState>, Error> {
    const UNAVAILABLE: Error = Error::Domain {
        kind: "instruction_state_unavailable",
        message: "Prepared instruction state unavailable",
    };
    let primary = key(id.as_lossless());
    let epoch = snapshot.get::<TranscriptEpochTable>(&primary)?;
    let Some(state) = snapshot.get::<InstructionStateTable>(&primary)? else {
        let lower = match epoch.map(|row| row.start) {
            None => Bound::Unbounded,
            Some(EMPTY_FORK_EPOCH) => {
                let owner = snapshot.get::<SessionTable>(&primary)?.ok_or(UNAVAILABLE)?;
                if owner.fork_session_id.is_none() || owner.fork_seq.is_none() {
                    return Err(UNAVAILABLE);
                }
                Bound::Unbounded
            }
            Some(start) => {
                let latest = |kind| {
                    EventBounds::new(id, kind, Bound::Unbounded, Bound::Included(start))
                        .latest_sequence(snapshot)
                };
                match latest("session.moved.1")?.max(latest("session.revert.committed.1")?) {
                    Some(reset) => Bound::Excluded(reset),
                    None => {
                        let owner = snapshot.get::<SessionTable>(&primary)?.ok_or(UNAVAILABLE)?;
                        if owner.fork_session_id.is_some()
                            || owner.fork_seq.is_some()
                            || owner.fork_message_id.is_some()
                            || (latest("session.compaction.ended.2")? != Some(start)
                                && latest("session.compaction.ended.1")? != Some(start))
                        {
                            return Err(UNAVAILABLE);
                        }
                        Bound::Unbounded
                    }
                }
            }
        };
        if EventBounds::new(id, UPDATE, lower, Bound::Unbounded).has_event(snapshot)? {
            return Err(UNAVAILABLE);
        }
        return Ok(None);
    };
    if state.through_seq < state.epoch_start
        || epoch.is_some_and(|epoch| state.epoch_start < epoch.start)
    {
        return Err(UNAVAILABLE);
    }
    for type_ in RELEVANT {
        if EventBounds::new(
            id,
            type_,
            Bound::Excluded(state.through_seq),
            Bound::Unbounded,
        )
        .has_event(snapshot)?
        {
            return Err(UNAVAILABLE);
        }
    }
    if !snapshot
        .scan::<TranscriptRowTable>(
            Bound::Excluded(&transcript_row_key(
                id.as_lossless(),
                NOTICE,
                state.through_seq,
            )),
            Bound::Included(&transcript_row_key(id.as_lossless(), NOTICE, i64::MAX)),
            1,
        )?
        .is_empty()
    {
        return Err(UNAVAILABLE);
    }
    Ok(Some(state))
}

pub fn read(snapshot: &Snapshot, id: &session::Id) -> Result<Option<InstructionState>, Error> {
    let segments = lineage(&mut Reader::Snapshot(snapshot), id, None, &mut Vec::new())?;
    read_in(snapshot, id, &segments)
}

fn read_in(
    snapshot: &Snapshot,
    id: &session::Id,
    segments: &[Segment],
) -> Result<Option<InstructionState>, Error> {
    let mut reader = Reader::Snapshot(snapshot);
    let copied = (segments.len() > 1)
        .then(|| reader.copied_checkpoints(id))
        .transpose()?;
    if let Some(cached) = snapshot.get::<InstructionStateTable>(&key(id.as_lossless()))? {
        let mut stale = copied
            .as_ref()
            .and_then(|rows| rows.last())
            .is_some_and(|&seq| cached.epoch_start < seq);
        for (owner, through) in segments {
            for type_ in RELEVANT {
                stale |= EventBounds::new(
                    owner,
                    type_,
                    Bound::Excluded(cached.through_seq),
                    upper_bound(*through, None),
                )
                .has_event(snapshot)?;
            }
        }
        if !stale {
            return Ok(Some(cached));
        }
    }
    let checkpoints = match copied {
        Some(checkpoints) => checkpoints,
        None => reader.copied_checkpoints(id)?,
    };
    let rows = events(
        &mut reader,
        segments,
        RELEVANT,
        None,
        Bound::Unbounded,
        None,
    )?;
    fold(id, &rows, &checkpoints, None)
}

pub fn notices(
    snapshot: &Snapshot,
    id: &session::Id,
    lower: Bound<i64>,
    before: Option<i64>,
) -> Result<Vec<Entry>, Error> {
    let mut reader = Reader::Snapshot(snapshot);
    let segments = lineage(&mut reader, id, None, &mut Vec::new())?;
    let candidate = segments
        .iter()
        .rev()
        .map(|(owner, through)| {
            EventBounds::new(owner, UPDATE, lower, upper_bound(*through, before))
                .has_event(snapshot)
        })
        .find(|present| !matches!(present, Ok(false)))
        .transpose()?;
    if candidate.is_none() {
        return Ok(Vec::new());
    }
    let Some(state) = read_in(snapshot, id, &segments)? else {
        return Ok(Vec::new());
    };
    events(
        &mut reader,
        &segments,
        &[UPDATE],
        Some(state.epoch_start),
        lower,
        before,
    )?
    .into_iter()
    .map(|event| notice(&event))
    .collect::<Result<Vec<_>, Error>>()
    .map(|entries| entries.into_iter().flatten().collect())
}

pub(super) fn notice(event: &Event) -> Result<Option<Entry>, Error> {
    let delta = delta(event)?;
    if delta.0.is_empty() {
        return Ok(None);
    }
    Ok(Some(Entry {
        seq: event.seq,
        message: session_message::Info::System(session_message::System {
            id: session_message::Id::from_event(
                &ycoding_schema::event::Id::new(event.id.clone()).map_err(record_error)?,
            ),
            metadata: None,
            text: format!(
                "Instructions updated: {}",
                delta
                    .0
                    .iter()
                    .map(|(key, _)| String::from_utf16_lossy(&key.code_units().collect::<Vec<_>>()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
            .into(),
            time: session_message::BaseTime {
                created: ycoding_schema::schema::DateTimeUtcFromMillis::new(event.created as f64)
                    .map_err(record_error)?,
            },
        }),
    }))
}

pub(super) fn updates_in(
    tx: &mut Write<'_>,
    id: &session::Id,
    after: i64,
) -> Result<Vec<Event>, Error> {
    let mut reader = Reader::Transaction(tx);
    let segments = lineage(&mut reader, id, None, &mut Vec::new())?;
    events(
        &mut reader,
        &segments,
        &[UPDATE],
        Some(after),
        Bound::Unbounded,
        None,
    )
}

pub(crate) fn updates(
    snapshot: &Snapshot,
    id: &session::Id,
    after: i64,
) -> Result<Vec<Event>, Error> {
    let mut reader = Reader::Snapshot(snapshot);
    let segments = lineage(&mut reader, id, None, &mut Vec::new())?;
    events(
        &mut reader,
        &segments,
        &[UPDATE],
        Some(after),
        Bound::Unbounded,
        None,
    )
}

pub(crate) fn apply(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    let id = session::Id::new(event.aggregate_id.clone()).map_err(record_error)?;
    let primary = key(id.as_lossless());
    let state = match tx.get::<InstructionStateTable>(&primary)? {
        Some(state) if state.through_seq < event.seq => {
            fold(&id, std::slice::from_ref(event), &[], Some(state))?
        }
        None if tx
            .get::<ycoding_store::session::TranscriptEpochTable>(&primary)?
            .is_some() =>
        {
            fold(&id, std::slice::from_ref(event), &[], None)?
        }
        _ => current(tx, &id)?,
    };
    let Some(state) = state else {
        return Ok(());
    };
    if event.seq > state.epoch_start {
        super::transcript::notice(tx, event)?;
    }
    if tx
        .get::<ycoding_store::session::TranscriptEpochTable>(&primary)?
        .is_none_or(|old| old.start != state.epoch_start)
    {
        super::transcript::epoch(tx, id.as_lossless(), state.epoch_start)?;
    }
    InstructionStateTable::put(tx, &state)
}

pub(super) fn advance_epoch(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    let primary = key(&event.aggregate_id);
    if let Some(mut state) = tx.get::<InstructionStateTable>(&primary)? {
        state.epoch_start = event.seq;
        state.through_seq = event.seq;
        state.initial_values = state.current_values.clone();
        InstructionStateTable::put(tx, &state)?;
    } else if tx
        .get::<TranscriptEpochTable>(&primary)?
        .is_some_and(|epoch| epoch.start == EMPTY_FORK_EPOCH)
    {
        return Ok(());
    }
    super::transcript::epoch(tx, &event.aggregate_id, event.seq)
}

pub(crate) fn current(
    tx: &mut Write<'_>,
    id: &session::Id,
) -> Result<Option<InstructionState>, Error> {
    let mut reader = Reader::Transaction(tx);
    let checkpoints = reader.copied_checkpoints(id)?;
    let segments = lineage(&mut reader, id, None, &mut Vec::new())?;
    let rows = events(
        &mut reader,
        &segments,
        RELEVANT,
        None,
        Bound::Unbounded,
        None,
    )?;
    fold(id, &rows, &checkpoints, None)
}

impl Service {
    pub async fn rebuild_instruction_state(
        &self,
        id: &session::Id,
    ) -> Result<Option<InstructionState>, Error> {
        let id = id.clone();
        self.client
            .submit(move |tx| {
                let state = current(tx, &id)?;
                match &state {
                    Some(state) => InstructionStateTable::put(tx, state)?,
                    None => {
                        tx.delete::<InstructionStateTable>(&key(id.as_lossless()))?;
                    }
                }
                Ok(state)
            })?
            .await
    }
}
