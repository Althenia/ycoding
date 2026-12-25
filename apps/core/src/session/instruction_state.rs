use super::{history::Entry, key, projector::record_error, store::Service};
use crate::skip;
use std::{collections::VecDeque, ops::Bound};
use ycoding_schema::{
    JsonObject, JsonPath, JsonValue, LosslessString, ObjectDecoder, instruction, session,
    session_message,
};
use ycoding_store::{
    Error, IndexCursor, IndexOrder, IndexQuery, KeyPart, Snapshot, Write,
    session::{
        Document, Event, EventTable, InstructionState, InstructionStateTable, MessageTable,
        RevisionTable, Session, SessionTable, TranscriptEpochTable, TranscriptRowTable,
        transcript::NOTICE, transcript_row_key,
    },
    tuple_key,
};

pub(super) const EMPTY_FORK_EPOCH: i64 = -1;
const WRITE_ROWS: usize = 1024;
const PAGE: usize = 128;
const STATE_ATTEMPTS: usize = 3;
const LONG_HISTORY: Error = Error::Domain {
    kind: "instruction_history_long",
    message: "The instruction history is prepared in the background",
};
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

type Updates = Vec<(IndexCursor, Result<Event, Error>)>;

impl Reader<'_, '_> {
    fn session(&mut self, id: &session::Id) -> Result<Option<Session>, Error> {
        match self {
            Self::Snapshot(snapshot) => snapshot.get::<SessionTable>(&key(id.as_lossless())),
            Self::Transaction(tx) => Ok(tx
                .get_each::<SessionTable>(&key(id.as_lossless()))?
                .and_then(Result::ok)),
        }
    }

    fn updates(
        &mut self,
        bounds: &EventBounds,
        after: Option<&IndexCursor>,
    ) -> Result<Updates, Error> {
        let query = bounds.query(IndexOrder::Ascending, after, PAGE);
        match self {
            Self::Snapshot(snapshot) => {
                snapshot.index_range_each::<EventTable>(EVENT_TYPE_INDEX, query)
            }
            Self::Transaction(tx) => tx.index_range_each::<EventTable>(EVENT_TYPE_INDEX, query),
        }
    }

    fn copied_checkpoints(
        &mut self,
        id: &session::Id,
        budget: &mut usize,
    ) -> Result<Vec<i64>, Error> {
        let first = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::I64(0)]);
        let inherited = match self {
            Self::Snapshot(snapshot) => snapshot.get::<RevisionTable>(&first)?,
            Self::Transaction(tx) => tx.get::<RevisionTable>(&first)?,
        };
        let type_ = LosslessString::from("synthetic");
        let prefix = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::String(&type_)]);
        let mut after = None;
        let mut checkpoints = inherited
            .and_then(|revision| revision.covered_through_seq)
            .into_iter()
            .collect::<Vec<_>>();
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
                checkpoints.sort_unstable();
                checkpoints.dedup();
                return Ok(checkpoints);
            }
            *budget = budget.checked_sub(rows.len()).ok_or(LONG_HISTORY)?;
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

fn readable((cursor, row): (IndexCursor, Result<Event, Error>)) -> Option<Event> {
    row.inspect_err(|_| {
        skip::report(
            "instructions",
            &skip::item(&cursor.primary_key),
            skip::UNREADABLE,
        )
    })
    .ok()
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

#[allow(clippy::too_many_arguments)]
fn each_event(
    reader: &mut Reader<'_, '_>,
    segments: &[Segment],
    types: &[&str],
    after: Option<i64>,
    lower: Bound<i64>,
    before: Option<i64>,
    budget: &mut usize,
    mut visit: impl FnMut(Event) -> Result<(), Error>,
) -> Result<(), Error> {
    let lower = match (lower, after) {
        (Bound::Included(from), Some(after)) if from > after => Bound::Included(from),
        (Bound::Excluded(from), Some(after)) => Bound::Excluded(from.max(after)),
        (_, Some(after)) => Bound::Excluded(after),
        (lower, None) => lower,
    };
    for (id, through) in segments {
        let upper = upper_bound(*through, before);
        let mut streams = types
            .iter()
            .map(|type_| Stream::new(EventBounds::new(id, type_, lower, upper)))
            .collect::<Vec<_>>();
        loop {
            let mut next = None;
            for (index, stream) in streams.iter_mut().enumerate() {
                if let Some(seq) = stream.head(reader, budget)?
                    && next.is_none_or(|(first, _)| seq < first)
                {
                    next = Some((seq, index));
                }
            }
            let Some(event) = next.and_then(|(_, index)| streams[index].rows.pop_front()) else {
                break;
            };
            visit(event)?;
        }
    }
    Ok(())
}

struct Stream {
    bounds: EventBounds,
    after: Option<IndexCursor>,
    rows: VecDeque<Event>,
    ended: bool,
}

impl Stream {
    fn new(bounds: EventBounds) -> Self {
        Self {
            bounds,
            after: None,
            rows: VecDeque::new(),
            ended: false,
        }
    }

    fn head(
        &mut self,
        reader: &mut Reader<'_, '_>,
        budget: &mut usize,
    ) -> Result<Option<i64>, Error> {
        while self.rows.is_empty() && !self.ended {
            let rows = reader.updates(&self.bounds, self.after.as_ref())?;
            *budget = budget.checked_sub(rows.len()).ok_or(LONG_HISTORY)?;
            match rows.last() {
                Some((cursor, _)) => self.after = Some(cursor.clone()),
                None => self.ended = true,
            }
            self.rows.extend(rows.into_iter().filter_map(readable));
        }
        Ok(self.rows.front().map(|event| event.seq))
    }
}

fn events(
    reader: &mut Reader<'_, '_>,
    segments: &[Segment],
    after: Option<i64>,
    lower: Bound<i64>,
    before: Option<i64>,
) -> Result<Vec<Event>, Error> {
    let mut events = Vec::new();
    each_event(
        reader,
        segments,
        &[UPDATE],
        after,
        lower,
        before,
        &mut { usize::MAX },
        |event| {
            events.push(event);
            Ok(())
        },
    )?;
    Ok(events)
}

pub(super) fn readable_delta(event: &Event) -> Option<instruction::Delta> {
    delta(event)
        .inspect_err(|_| {
            skip::report(
                "instructions",
                &event.id.to_utf8().unwrap_or_default(),
                skip::UNREADABLE,
            )
        })
        .ok()
}

fn delta(event: &Event) -> Result<instruction::Delta, Error> {
    let path = JsonPath::default();
    ObjectDecoder::new(&event.data, &path)
        .map_err(record_error)?
        .field("delta")
        .map_err(record_error)
}

struct Folding<'a> {
    id: &'a session::Id,
    checkpoints: &'a [i64],
    state: Option<Instructions>,
}

struct Instructions {
    epoch_start: i64,
    through_seq: i64,
    initial: instruction::Values,
    current: instruction::Values,
}

impl Instructions {
    fn start_epoch(&mut self, seq: i64) {
        self.epoch_start = seq;
        self.through_seq = self.through_seq.max(seq);
        self.initial = self.current.clone();
    }
}

impl<'a> Folding<'a> {
    fn new(
        id: &'a session::Id,
        checkpoints: &'a [i64],
        state: Option<InstructionState>,
    ) -> Result<Self, Error> {
        let state = state
            .map(|state| {
                Ok::<_, Error>(Instructions {
                    epoch_start: state.epoch_start,
                    through_seq: state.through_seq,
                    initial: state.initial_values.domain()?,
                    current: state.current_values.domain()?,
                })
            })
            .transpose()?;
        Ok(Self {
            id,
            checkpoints,
            state,
        })
    }

    fn checkpoints_before(&mut self, seq: i64) {
        while let [checkpoint, rest @ ..] = self.checkpoints
            && *checkpoint < seq
        {
            if let Some(state) = &mut self.state {
                state.start_epoch(*checkpoint);
            }
            self.checkpoints = rest;
        }
    }

    fn event(&mut self, event: &Event) {
        self.checkpoints_before(event.seq);
        match event.type_.as_str() {
            Some("session.moved.1" | "session.revert.committed.1") => self.state = None,
            Some("session.compaction.ended.1" | "session.compaction.ended.2") => {
                if let Some(state) = &mut self.state {
                    state.start_epoch(event.seq);
                }
            }
            Some(UPDATE) => {
                let delta =
                    readable_delta(event).unwrap_or_else(|| instruction::Delta(JsonObject::new()));
                match &mut self.state {
                    Some(state) => {
                        state.through_seq = event.seq;
                        state.current =
                            crate::instructions::apply_hash_delta(&state.current, &delta);
                    }
                    None => {
                        let current = crate::instructions::apply_hash_delta(
                            &instruction::Values(JsonObject::new()),
                            &delta,
                        );
                        self.state = Some(Instructions {
                            epoch_start: event.seq,
                            through_seq: event.seq,
                            initial: current.clone(),
                            current,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Result<Option<InstructionState>, Error> {
        self.checkpoints_before(i64::MAX);
        self.state
            .map(|state| {
                Ok(InstructionState {
                    session_id: self.id.as_lossless().clone(),
                    epoch_start: state.epoch_start,
                    through_seq: state.through_seq,
                    initial_values: Document::from_domain(&state.initial)?,
                    current_values: Document::from_domain(&state.current)?,
                })
            })
            .transpose()
    }
}

fn fold(
    id: &session::Id,
    event: &Event,
    state: Option<InstructionState>,
) -> Result<Option<InstructionState>, Error> {
    let mut folding = Folding::new(id, &[], state)?;
    folding.event(event);
    folding.finish()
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
        .then(|| reader.copied_checkpoints(id, &mut { usize::MAX }))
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
    fold_history(&mut reader, id, segments, &mut { usize::MAX })
}

fn fold_history(
    reader: &mut Reader<'_, '_>,
    id: &session::Id,
    segments: &[Segment],
    budget: &mut usize,
) -> Result<Option<InstructionState>, Error> {
    let checkpoints = match segments.len() {
        1 => Vec::new(),
        _ => reader.copied_checkpoints(id, budget)?,
    };
    let mut folding = Folding::new(id, &checkpoints, None)?;
    each_event(
        reader,
        segments,
        RELEVANT,
        None,
        Bound::Unbounded,
        None,
        budget,
        |event| {
            folding.event(&event);
            Ok(())
        },
    )?;
    folding.finish()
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
        Some(state.epoch_start),
        lower,
        before,
    )?
    .iter()
    .filter_map(|event| notice(event).transpose())
    .collect()
}

pub(super) fn notice(event: &Event) -> Result<Option<Entry>, Error> {
    let Some(delta) = readable_delta(event).filter(|delta| !delta.0.is_empty()) else {
        return Ok(None);
    };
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

fn edge(
    tx: &mut Write<'_>,
    id: &session::Id,
    type_: &str,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
) -> Result<Option<i64>, Error> {
    let bounds = EventBounds::new(id, type_, lower, upper);
    Ok(tx
        .index_range_each::<EventTable>(EVENT_TYPE_INDEX, bounds.query(order, None, 1))?
        .pop()
        .and_then(|(cursor, _)| super::transcript::sequence(&cursor.logical_key)))
}

pub(super) fn first_displayed(tx: &mut Write<'_>, id: &session::Id) -> Result<Option<i64>, Error> {
    let segments = lineage(&mut Reader::Transaction(tx), id, None, &mut Vec::new())?;
    let mut from = (0, Bound::Unbounded);
    for (position, (owner, through)) in segments.iter().enumerate().rev() {
        let mut reset = None;
        for type_ in ["session.moved.1", "session.revert.committed.1"] {
            reset = reset.max(edge(
                tx,
                owner,
                type_,
                Bound::Unbounded,
                upper_bound(*through, None),
                IndexOrder::Descending,
            )?);
        }
        if let Some(reset) = reset {
            from = (position, Bound::Excluded(reset));
            break;
        }
    }
    let (position, mut lower) = from;
    for (owner, through) in &segments[position..] {
        let upper = upper_bound(*through, None);
        if let Some(seq) = edge(tx, owner, UPDATE, lower, upper, IndexOrder::Ascending)? {
            return Ok(Some(seq));
        }
        lower = Bound::Unbounded;
    }
    Ok(None)
}

pub(super) fn updates_after(
    tx: &mut Write<'_>,
    id: &session::Id,
    after: i64,
    limit: usize,
) -> Result<(Vec<Event>, Option<i64>), Error> {
    let segments = lineage(&mut Reader::Transaction(tx), id, None, &mut Vec::new())?;
    let mut updates = Vec::new();
    let mut examined = 0;
    for (owner, through) in segments {
        let bounds = EventBounds::new(
            &owner,
            UPDATE,
            Bound::Excluded(after),
            upper_bound(through, None),
        );
        let rows = tx.index_range_each::<EventTable>(
            EVENT_TYPE_INDEX,
            bounds.query(IndexOrder::Ascending, None, limit - examined),
        )?;
        examined += rows.len();
        let last = rows
            .last()
            .and_then(|(cursor, _)| super::transcript::sequence(&cursor.logical_key));
        updates.extend(rows.into_iter().filter_map(readable));
        if examined == limit {
            return Ok((updates, last));
        }
    }
    Ok((updates, None))
}

pub(crate) fn updates(
    snapshot: &Snapshot,
    id: &session::Id,
    after: i64,
) -> Result<Vec<Event>, Error> {
    let mut reader = Reader::Snapshot(snapshot);
    let segments = lineage(&mut reader, id, None, &mut Vec::new())?;
    events(&mut reader, &segments, Some(after), Bound::Unbounded, None)
}

pub(crate) fn apply(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    let id = session::Id::new(event.aggregate_id.clone()).map_err(record_error)?;
    if event.type_.as_str() == Some(UPDATE) {
        delta(event)?;
    }
    let primary = key(id.as_lossless());
    let state = match tx.get::<InstructionStateTable>(&primary)? {
        Some(state) if state.through_seq < event.seq => fold(&id, event, Some(state))?,
        None if tx
            .get::<ycoding_store::session::TranscriptEpochTable>(&primary)?
            .is_some() =>
        {
            fold(&id, event, None)?
        }
        _ => match current(tx, &id) {
            Err(error) if is_long(&error) => {
                tx.delete::<InstructionStateTable>(&primary)?;
                return super::transcript::later_notices(tx, &id, event.seq - 1);
            }
            state => state?,
        },
    };
    let Some(state) = state else {
        return Ok(());
    };
    if event.seq > state.epoch_start {
        super::transcript::notice(tx, event)?;
    }
    if tx
        .get::<ycoding_store::session::TranscriptEpochTable>(&primary)?
        .is_none_or(|_| event.seq == state.epoch_start)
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
    }
    Ok(())
}

pub(super) fn current(
    tx: &mut Write<'_>,
    id: &session::Id,
) -> Result<Option<InstructionState>, Error> {
    let mut reader = Reader::Transaction(tx);
    let segments = lineage(&mut reader, id, None, &mut Vec::new())?;
    fold_history(&mut reader, id, &segments, &mut { WRITE_ROWS })
}

pub(super) fn stored_or_current(
    tx: &mut Write<'_>,
    id: &session::Id,
) -> Result<Option<InstructionState>, Error> {
    if let Some(stored) = tx.get::<InstructionStateTable>(&key(id.as_lossless()))?
        && !has_newer(tx, id, stored.through_seq)?
    {
        return Ok(Some(stored));
    }
    current(tx, id)
}

fn has_newer(tx: &mut Write<'_>, id: &session::Id, through: i64) -> Result<bool, Error> {
    for type_ in RELEVANT {
        let newer = Bound::Excluded(through);
        if edge(
            tx,
            id,
            type_,
            newer,
            Bound::Unbounded,
            IndexOrder::Ascending,
        )?
        .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn is_long(error: &Error) -> bool {
    matches!(
        error,
        Error::Domain {
            kind: "instruction_history_long",
            ..
        }
    )
}

pub(super) struct Folded {
    state: Option<InstructionState>,
    through: i64,
}

pub(super) fn fold_snapshot(snapshot: &Snapshot, id: &session::Id) -> Result<Folded, Error> {
    let through = snapshot
        .get::<ycoding_store::session::SequenceTable>(&key(id.as_lossless()))?
        .map_or(-1, |row| row.seq);
    let mut reader = Reader::Snapshot(snapshot);
    let segments = lineage(&mut reader, id, None, &mut Vec::new())?;
    Ok(Folded {
        state: fold_history(&mut reader, id, &segments, &mut { usize::MAX })?,
        through,
    })
}

pub(super) fn store_folded(
    tx: &mut Write<'_>,
    id: &session::Id,
    folded: Folded,
) -> Result<bool, Error> {
    if has_newer(tx, id, folded.through)? {
        return Ok(false);
    }
    match &folded.state {
        Some(state) => InstructionStateTable::put(tx, state)?,
        None => drop(tx.delete::<InstructionStateTable>(&key(id.as_lossless()))?),
    }
    Ok(true)
}

impl Service {
    pub async fn rebuild_instruction_state(
        &self,
        id: &session::Id,
    ) -> Result<Option<InstructionState>, Error> {
        for _ in 0..STATE_ATTEMPTS {
            let (client, session) = (self.client.clone(), id.clone());
            let folded =
                crate::exec::spawn_blocking(move || fold_snapshot(&client.snapshot()?, &session))
                    .await
                    .map_err(|_| Error::Closed)??;
            let (state, session) = (folded.state.clone(), id.clone());
            if self
                .client
                .submit(move |tx| store_folded(tx, &session, folded))?
                .await?
            {
                return Ok(state);
            }
        }
        Err(LONG_HISTORY)
    }
}
