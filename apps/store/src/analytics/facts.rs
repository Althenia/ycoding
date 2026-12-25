use crate::{
    Client, Error, IndexDefinition, KeyPart, Snapshot, TableSpec, Write, model_incident, project,
    resources::{self, Sequence, SequenceTable},
    session,
    session::codec::Field,
    tuple_key,
};
use std::ops::Bound;
use ycoding_schema::LosslessString;

pub const EVENT: &str = "usage.fact";
const WITHDRAWN: &str = "usage.withdrawn";
const MAX_IDENTITY_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Put,
    Remove,
    Purge,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fact {
    pub sequence: i64,
    pub kind: LosslessString,
    pub identity: Vec<u8>,
    pub change: Change,
}

pub struct FactTable;

#[derive(Default)]
pub struct Backfill {
    pub(crate) source: i64,
    pub(crate) after: Vec<u8>,
    pub(crate) workspace_anchor: Option<i64>,
}

pub struct BackfillTable;

impl TableSpec for BackfillTable {
    type Record = Backfill;
    const NAME: &'static str = "usage_fact_backfill";
    const INDEXES: &'static [IndexDefinition] = &[];

    fn primary_key(row: &Backfill) -> Vec<u8> {
        if row.workspace_anchor.is_some() {
            return crate::workspace_view::CONSUMER.as_bytes().to_vec();
        }
        Vec::new()
    }

    fn encode(cursor: &Backfill) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        if let Some(anchor) = cursor.workspace_anchor {
            (-1_i64).encode(&mut bytes)?;
            anchor.encode(&mut bytes)?;
        }
        cursor.source.encode(&mut bytes)?;
        bytes.extend_from_slice(&cursor.after);
        Ok(bytes)
    }

    fn decode(mut bytes: &[u8]) -> Result<Backfill, Error> {
        let source = i64::decode(&mut bytes)?;
        let (source, workspace_anchor) = if source == -1 {
            let anchor = i64::decode(&mut bytes)?;
            let phase = i64::decode(&mut bytes)?;
            if anchor < 0 || !(0..=4).contains(&phase) {
                return Err(Error::Incompatible("invalid workspace rebuild state"));
            }
            (phase, Some(anchor))
        } else {
            (source, None)
        };
        if source < 0 || bytes.len() > MAX_IDENTITY_BYTES {
            return Err(Error::Incompatible("invalid usage fact backfill cursor"));
        }
        Ok(Backfill {
            source,
            after: bytes.to_vec(),
            workspace_anchor,
        })
    }

    fn index_key(_: &IndexDefinition, _: &Backfill) -> Result<Option<Vec<u8>>, Error> {
        Err(Error::UnregisteredIndex)
    }
}

macro_rules! sources {
    ($($index:literal => $table:ty),+ $(,)?) => {
        pub(crate) fn source_changed(
            tx: &mut Write<'_>,
            kind: &'static str,
            identity: &[u8],
            removed: bool,
        ) -> Result<(), Error> {
            if tx.registered::<FactTable>()
                && (matches!(kind, $(<$table>::NAME)|+)
                    || (!removed && kind == session::EventTable::NAME))
            {
                let change = if removed { Change::Remove } else { Change::Put };
                append(tx, kind, identity.to_vec(), change)?;
            }
            Ok(())
        }

        fn backfill_batch(tx: &mut Write<'_>) -> Result<super::Maintenance, Error> {
            use super::Maintenance::{Complete, Pending};

            let Some(mut cursor) = tx.get::<BackfillTable>(&[])? else {
                return Ok(Complete);
            };
            let count = match cursor.source {
                $($index => seed_source::<$table>(tx, &mut cursor)?,)+
                _ => {
                    tx.delete::<BackfillTable>(&[])?;
                    return Ok(Complete);
                }
            };
            if count < super::BATCH_SIZE {
                cursor.source += 1;
                cursor.after.clear();
            }
            tx.put::<BackfillTable>(&cursor)?;
            Ok(Pending)
        }
    };
}

sources!(
    0 => resources::UsageAnalyticsRequestTable,
    1 => resources::RequestTable,
    2 => resources::UsageTable,
    3 => session::SessionTable,
    4 => session::TaskTable,
    5 => project::ProjectTable,
    6 => model_incident::IncidentTable,
    7 => project::DirectoryTable,
);

fn seed_source<T: TableSpec>(tx: &mut Write<'_>, cursor: &mut Backfill) -> Result<usize, Error> {
    let after = if cursor.after.is_empty() {
        Bound::Unbounded
    } else {
        Bound::Excluded(cursor.after.as_slice())
    };
    let rows = tx.scan_each::<T>(after, Bound::Unbounded, super::BATCH_SIZE)?;
    let count = rows.len();
    for (key, _) in rows {
        cursor.after = key;
        append(tx, T::NAME, cursor.after.clone(), Change::Put)?;
    }
    Ok(count)
}

pub fn backfilling(snapshot: &Snapshot) -> Result<bool, Error> {
    Ok(snapshot.get::<BackfillTable>(&[])?.is_some())
}

pub fn seed_batch(store: &Client) -> Result<super::Maintenance, Error> {
    if !backfilling(&store.snapshot()?)? {
        return Ok(super::Maintenance::Complete);
    }
    store.submit_background(backfill_batch)?.wait()
}

impl TableSpec for FactTable {
    type Record = Fact;
    const NAME: &'static str = "usage_fact";
    const INDEXES: &'static [IndexDefinition] = &[];

    fn primary_key(record: &Fact) -> Vec<u8> {
        key(record.sequence)
    }

    fn encode(record: &Fact) -> Result<Vec<u8>, Error> {
        validate(record)?;
        let mut bytes = vec![match record.change {
            Change::Put => 1,
            Change::Remove => 2,
            Change::Purge => 3,
        }];
        record.sequence.encode(&mut bytes)?;
        record.kind.encode(&mut bytes)?;
        bytes.extend_from_slice(&record.identity);
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Fact, Error> {
        let (tag, mut fields) = bytes
            .split_first()
            .ok_or(Error::Incompatible("missing usage fact tag"))?;
        let change = match tag {
            1 => Change::Put,
            2 => Change::Remove,
            3 => Change::Purge,
            _ => return Err(Error::Incompatible("unknown usage fact change")),
        };
        let record = Fact {
            sequence: i64::decode(&mut fields)?,
            kind: LosslessString::decode(&mut fields)?,
            identity: fields.to_vec(),
            change,
        };
        validate(&record)?;
        Ok(record)
    }

    fn index_key(_: &IndexDefinition, _: &Fact) -> Result<Option<Vec<u8>>, Error> {
        Err(Error::UnregisteredIndex)
    }
}

fn key(sequence: i64) -> Vec<u8> {
    tuple_key(&[KeyPart::I64(sequence)])
}

fn validate(fact: &Fact) -> Result<(), Error> {
    let valid_kind = fact.kind.as_str().is_some_and(|kind| {
        kind.len() <= 64
            && kind.split('.').all(|part| {
                !part.is_empty()
                    && part.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                    })
            })
    });
    if fact.sequence <= 0 || !valid_kind || fact.identity.len() > MAX_IDENTITY_BYTES {
        return Err(Error::Incompatible("invalid usage fact"));
    }
    Ok(())
}

pub fn append(
    tx: &mut Write<'_>,
    kind: &str,
    identity: Vec<u8>,
    change: Change,
) -> Result<i64, Error> {
    let result = (|| {
        let name = LosslessString::from(EVENT);
        let sequence = tx
            .get::<SequenceTable>(&tuple_key(&[KeyPart::String(&name)]))?
            .map_or(0, |row| row.high_water)
            .checked_add(1)
            .ok_or(Error::Rejected("usage fact sequence exhausted"))?;
        if tx.get::<FactTable>(&key(sequence))?.is_some() {
            return Err(Error::Incompatible("usage fact sequence already exists"));
        }
        tx.put::<FactTable>(&Fact {
            sequence,
            kind: kind.into(),
            identity,
            change,
        })?;
        SequenceTable::put(
            tx,
            &Sequence {
                name,
                high_water: sequence,
            },
        )?;
        Ok(sequence)
    })();
    result.map_err(|error| tx.reject(error))
}

pub fn page(snapshot: &Snapshot, cursor: i64, limit: usize) -> Result<Vec<Fact>, Error> {
    snapshot.scan::<FactTable>(Bound::Excluded(&key(cursor)), Bound::Unbounded, limit)
}

pub struct Cursor {
    name: LosslessString,
    sequence: i64,
}

pub struct CursorTable;

impl TableSpec for CursorTable {
    type Record = Cursor;
    const NAME: &'static str = "consumer_cursor";
    const INDEXES: &'static [IndexDefinition] = &[];

    fn primary_key(record: &Cursor) -> Vec<u8> {
        tuple_key(&[KeyPart::String(&record.name)])
    }

    fn encode(record: &Cursor) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        record.name.encode(&mut bytes)?;
        record.sequence.encode(&mut bytes)?;
        Ok(bytes)
    }

    fn decode(mut bytes: &[u8]) -> Result<Cursor, Error> {
        let record = Cursor {
            name: LosslessString::decode(&mut bytes)?,
            sequence: i64::decode(&mut bytes)?,
        };
        if record.sequence < 0 || !bytes.is_empty() {
            return Err(Error::Incompatible("invalid consumer cursor"));
        }
        Ok(record)
    }

    fn index_key(_: &IndexDefinition, _: &Cursor) -> Result<Option<Vec<u8>>, Error> {
        Err(Error::UnregisteredIndex)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub cursor: i64,
    pub high_water: i64,
}

impl Position {
    pub fn behind(&self) -> i64 {
        self.high_water - self.cursor
    }
}

fn cursor_key(name: &str) -> Vec<u8> {
    tuple_key(&[KeyPart::String(&LosslessString::from(name))])
}

fn high_water_key() -> Vec<u8> {
    tuple_key(&[KeyPart::String(&LosslessString::from(EVENT))])
}

pub(super) fn withdraw(tx: &mut Write<'_>) -> Result<(), Error> {
    let count = tx
        .get::<SequenceTable>(&withdrawal_key())?
        .map_or(0, |row| row.high_water)
        .checked_add(1)
        .ok_or(Error::Rejected("usage withdrawal count exhausted"))?;
    SequenceTable::put(
        tx,
        &Sequence {
            name: LosslessString::from(WITHDRAWN),
            high_water: count,
        },
    )
}

pub(super) fn withdrawn(snapshot: &Snapshot) -> Result<u64, Error> {
    Ok(snapshot
        .get::<SequenceTable>(&withdrawal_key())?
        .map_or(0, |row| row.high_water.unsigned_abs()))
}

fn withdrawal_key() -> Vec<u8> {
    tuple_key(&[KeyPart::String(&LosslessString::from(WITHDRAWN))])
}

pub fn position(snapshot: &Snapshot, name: &str) -> Result<Position, Error> {
    Ok(Position {
        cursor: snapshot
            .get::<CursorTable>(&cursor_key(name))?
            .map_or(0, |row| row.sequence),
        high_water: snapshot
            .get::<SequenceTable>(&high_water_key())?
            .map_or(0, |row| row.high_water),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Consumed {
    pub position: Position,
    pub changed: bool,
}

const RETIRED: &str = "usage_fact.retired";

fn cursor(tx: &mut Write<'_>, name: &str) -> Result<i64, Error> {
    Ok(tx
        .get::<CursorTable>(&cursor_key(name))?
        .map_or(0, |row| row.sequence))
}

pub(crate) fn advance(tx: &mut Write<'_>, name: &str, sequence: i64) -> Result<(), Error> {
    tx.put::<CursorTable>(&Cursor {
        name: name.into(),
        sequence,
    })
}

pub(crate) fn high_water(tx: &mut Write<'_>) -> Result<i64, Error> {
    Ok(tx
        .get::<SequenceTable>(&high_water_key())?
        .map_or(0, |row| row.high_water))
}

pub fn retained_floor(snapshot: &Snapshot) -> Result<i64, Error> {
    Ok(snapshot
        .get::<CursorTable>(&cursor_key(RETIRED))?
        .map_or(0, |row| row.sequence))
}

pub fn behind_floor(snapshot: &Snapshot, name: &str) -> Result<bool, Error> {
    Ok(snapshot
        .get::<CursorTable>(&cursor_key(name))?
        .map_or(0, |row| row.sequence)
        < retained_floor(snapshot)?)
}

pub fn needs_rebuild(tx: &mut Write<'_>, name: &str) -> Result<bool, Error> {
    Ok(cursor(tx, name)? < cursor(tx, RETIRED)?)
}

pub fn start_rebuild(tx: &mut Write<'_>, name: &str) -> Result<(), Error> {
    let anchor = high_water(tx)?;
    advance(tx, name, anchor)
}

pub fn consume(
    client: &Client,
    name: &'static str,
    batch: usize,
    apply: fn(&mut Write<'_>, &Fact) -> Result<bool, Error>,
) -> Result<Consumed, Error> {
    client
        .submit_background(move |tx| consume_tx(tx, name, batch, apply))?
        .wait()
}

pub(crate) fn consume_tx(
    tx: &mut Write<'_>,
    name: &str,
    batch: usize,
    apply: fn(&mut Write<'_>, &Fact) -> Result<bool, Error>,
) -> Result<Consumed, Error> {
    let start = cursor(tx, name)?;
    let high_water = high_water(tx)?;
    if start < cursor(tx, RETIRED)? {
        return Err(Error::Rejected(
            "usage fact consumer requires source rebuild",
        ));
    }
    let facts = tx.scan::<FactTable>(Bound::Excluded(&key(start)), Bound::Unbounded, batch)?;
    let mut sequence = start;
    let mut changed = false;
    for fact in &facts {
        if sequence.checked_add(1) != Some(fact.sequence) {
            return Err(Error::Incompatible("usage fact journal gap"));
        }
        changed |= apply(tx, fact)?;
        sequence = fact.sequence;
    }
    if sequence > high_water || (facts.len() < batch && sequence != high_water) {
        return Err(Error::Incompatible(
            "usage fact journal high water mismatch",
        ));
    }
    if sequence != start {
        advance(tx, name, sequence)?;
    }
    Ok(Consumed {
        position: Position {
            cursor: sequence,
            high_water,
        },
        changed,
    })
}

pub fn ensure_consumer(client: &Client, name: &'static str) -> Result<Position, Error> {
    if name == RETIRED {
        return Err(Error::Rejected("reserved consumer cursor name"));
    }
    {
        let snapshot = client.snapshot()?;
        if let Some(row) = snapshot.get::<CursorTable>(&cursor_key(name))? {
            return Ok(Position {
                cursor: row.sequence,
                high_water: snapshot
                    .get::<SequenceTable>(&high_water_key())?
                    .map_or(0, |row| row.high_water),
            });
        }
    }
    client
        .submit_background(move |tx| {
            let current = match tx.get::<CursorTable>(&cursor_key(name))? {
                Some(row) => row.sequence,
                None => {
                    let floor = cursor(tx, RETIRED)?;
                    advance(tx, name, floor)?;
                    floor
                }
            };
            Ok(Position {
                cursor: current,
                high_water: high_water(tx)?,
            })
        })?
        .wait()
}

pub fn advance_consumer_tx(tx: &mut Write<'_>, name: &str, sequence: i64) -> Result<(), Error> {
    if name == RETIRED {
        return Err(tx.reject(Error::Rejected("reserved consumer cursor name")));
    }
    if sequence < 0 || sequence > high_water(tx)? {
        return Err(tx.reject(Error::Rejected("invalid consumer cursor sequence")));
    }
    let current = cursor(tx, name)?;
    if sequence > current {
        advance(tx, name, sequence)?;
    }
    Ok(())
}

pub fn advance_consumer(client: &Client, name: &'static str, sequence: i64) -> Result<(), Error> {
    if name == RETIRED {
        return Err(Error::Rejected("reserved consumer cursor name"));
    }
    if sequence < 0 {
        return Err(Error::Rejected("invalid consumer cursor sequence"));
    }
    let position = position(&client.snapshot()?, name)?;
    if sequence > position.high_water {
        return Err(Error::Rejected("invalid consumer cursor sequence"));
    }
    if position.cursor >= sequence {
        return Ok(());
    }
    client
        .submit_background(move |tx| advance_consumer_tx(tx, name, sequence))?
        .wait()
}

#[derive(Clone, Debug, PartialEq)]
pub struct EventBatch {
    pub events: Vec<(i64, session::Event)>,
    pub position: Position,
    pub last_sequence: i64,
    pub behind_floor: bool,
}

pub fn read_event_batch(
    snapshot: &Snapshot,
    name: &str,
    batch: usize,
) -> Result<EventBatch, Error> {
    let position = position(snapshot, name)?;
    let floor = retained_floor(snapshot)?;
    let behind_floor = position.cursor < floor;
    let mut last_sequence = position.cursor.max(floor);
    if last_sequence > position.high_water {
        return Err(Error::Incompatible("usage fact cursor exceeds high water"));
    }
    let facts = page(snapshot, last_sequence, batch)?;
    let exhausted = facts.len() < batch;
    let mut events = Vec::new();
    for fact in facts {
        if last_sequence.checked_add(1) != Some(fact.sequence)
            || fact.sequence > position.high_water
        {
            return Err(Error::Incompatible("usage fact journal gap"));
        }
        last_sequence = fact.sequence;
        if fact.change == Change::Put && fact.kind.as_str() == Some(session::EventTable::NAME) {
            match snapshot.get::<session::EventTable>(&fact.identity) {
                Ok(Some(event)) => events.push((fact.sequence, event)),
                Ok(None) => {}
                Err(error) if error.stops_start() => return Err(error),
                Err(_) => tracing::warn!(
                    stage = "usage fact events",
                    sequence = fact.sequence,
                    reason = "a stored record cannot be read",
                    "stored item skipped; it is kept unchanged"
                ),
            }
        }
    }
    if exhausted && last_sequence != position.high_water {
        return Err(Error::Incompatible(
            "usage fact journal high water mismatch",
        ));
    }
    Ok(EventBatch {
        events,
        position,
        last_sequence,
        behind_floor,
    })
}

fn covered_snapshot(snapshot: &Snapshot) -> Result<i64, Error> {
    use crate::{usage_cells, workspace_view};
    let mut covered = position(snapshot, usage_cells::CONSUMER)?
        .cursor
        .min(position(snapshot, workspace_view::CONSUMER)?.cursor);
    let mut after: Option<Vec<u8>> = None;
    loop {
        let lower = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
        let rows = snapshot.scan::<CursorTable>(lower, Bound::Unbounded, 64)?;
        let count = rows.len();
        for row in &rows {
            if row.name.as_str() != Some(RETIRED) {
                covered = covered.min(row.sequence);
            }
        }
        if count < 64 {
            break;
        }
        after = rows.last().map(CursorTable::primary_key);
    }
    Ok(covered)
}

fn covered_tx(tx: &mut Write<'_>) -> Result<i64, Error> {
    use crate::{usage_cells, workspace_view};
    let mut covered = cursor(tx, usage_cells::CONSUMER)?.min(cursor(tx, workspace_view::CONSUMER)?);
    let mut after: Option<Vec<u8>> = None;
    loop {
        let lower = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
        let rows = tx.scan::<CursorTable>(lower, Bound::Unbounded, 64)?;
        let count = rows.len();
        for row in &rows {
            if row.name.as_str() != Some(RETIRED) {
                covered = covered.min(row.sequence);
            }
        }
        if count < 64 {
            break;
        }
        after = rows.last().map(CursorTable::primary_key);
    }
    Ok(covered)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Retirement {
    Idle,
    Retired(usize),
    Blocked { notice: Option<String> },
}

pub const HELD_LAG_LIMIT: i64 = 65_536;

fn bounded(covered: i64, held: Option<i64>, high: i64) -> i64 {
    held.map_or(covered, |held| {
        covered.min(held.max(high.saturating_sub(HELD_LAG_LIMIT)))
    })
}

pub fn retire_batch(
    client: &Client,
    now: i64,
    held: Option<i64>,
    free: impl FnOnce(&std::path::Path) -> Result<u64, Error>,
) -> Result<Retirement, Error> {
    const BATCH: usize = 100;
    {
        let snapshot = client.snapshot()?;
        let high = snapshot
            .get::<SequenceTable>(&high_water_key())?
            .map_or(0, |row| row.high_water);
        let covered = bounded(covered_snapshot(&snapshot)?, held, high);
        if covered <= retained_floor(&snapshot)? || backfilling(&snapshot)? {
            return Ok(Retirement::Idle);
        }
    }
    if let crate::backup::Status::Blocked { notice } = client.prepare_pruning(now, free)? {
        return Ok(Retirement::Blocked { notice });
    }
    client
        .submit_reclaim(move |tx| {
            let high = high_water(tx)?;
            let covered = bounded(covered_tx(tx)?, held, high);
            let floor = cursor(tx, RETIRED)?;
            if floor > high || covered > high {
                return Err(Error::Incompatible(
                    "usage fact retirement exceeds high water",
                ));
            }
            if covered <= floor || tx.get::<BackfillTable>(&[])?.is_some() {
                return Ok(Retirement::Idle);
            }
            let through = covered.min(floor.saturating_add(BATCH as i64));
            let rows = tx.scan::<FactTable>(
                Bound::Excluded(&key(floor)),
                Bound::Included(&key(through)),
                BATCH,
            )?;
            if rows.len() as i64 != through - floor {
                return Err(Error::Incompatible("usage fact retirement gap"));
            }
            for fact in &rows {
                tx.delete::<FactTable>(&key(fact.sequence))?;
            }
            advance(tx, RETIRED, through)?;
            Ok(Retirement::Retired(rows.len()))
        })?
        .wait()
}

pub fn rewind(tx: &mut Write<'_>, name: &str) -> Result<(), Error> {
    tx.delete::<CursorTable>(&cursor_key(name))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Metadata, Options, Store, native};

    #[test]
    fn a_reader_that_stands_still_holds_retirement_only_up_to_the_lag_limit() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([61; 16], 1),
        )
        .unwrap();
        let total = HELD_LAG_LIMIT + 4;
        let mut appended = 0;
        while appended < total {
            let batch = (total - appended).min(2_048);
            store
                .submit(move |tx| {
                    for _ in 0..batch {
                        append(tx, "analytics.purge", Vec::new(), Change::Purge)?;
                    }
                    Ok::<_, Error>(())
                })
                .unwrap()
                .wait()
                .unwrap();
            appended += batch;
        }
        store
            .submit(move |tx| {
                advance(tx, crate::usage_cells::CONSUMER, total)?;
                advance(tx, crate::workspace_view::CONSUMER, total)
            })
            .unwrap()
            .wait()
            .unwrap();
        let retire = || retire_batch(&store, 1, Some(0), |_| Ok(u64::MAX)).unwrap();
        assert_eq!(retire(), Retirement::Retired(4));
        assert_eq!(retire(), Retirement::Idle);
        assert_eq!(retained_floor(&store.snapshot().unwrap()).unwrap(), 4);
        store.shutdown().unwrap();
    }
}
