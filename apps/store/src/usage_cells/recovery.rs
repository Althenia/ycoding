use super::*;
use crate::{Client, Snapshot, catalog::definition, upgrade::decimal};
use redb::{ReadTransaction, ReadableTable};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

const REBUILD: &str = "usage_cells.rebuild";
const COVERAGE: Error = Error::Incompatible("prepared Usage source coverage is unproven");
const VALIDATION_BATCH: usize = 2048;

type Listener = (Arc<()>, Box<dyn FnOnce() + Send>);

#[must_use]
pub struct ValidationSubscription {
    client: crate::WeakClient,
    id: Arc<()>,
}

impl Drop for ValidationSubscription {
    fn drop(&mut self) {
        if let Some(client) = self.client.upgrade() {
            let mut listeners = client
                .usage_validation()
                .listeners
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(index) = listeners
                .iter()
                .position(|(id, _)| Arc::ptr_eq(id, &self.id))
            {
                let removed = listeners.swap_remove(index);
                drop(listeners);
                drop(removed);
            }
        }
    }
}

pub fn on_validated(
    client: &Client,
    callback: impl FnOnce() + Send + 'static,
) -> ValidationSubscription {
    let guard = ValidationSubscription {
        client: client.downgrade(),
        id: Arc::new(()),
    };
    let validation = client.usage_validation();
    let mut listeners = validation
        .listeners
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if validation.complete() {
        drop(listeners);
        callback();
    } else {
        listeners.push((guard.id.clone(), Box::new(callback)));
    }
    guard
}

pub(super) enum Step {
    Pending,
    Replayed(analytics::facts::Consumed),
    Ready,
}

pub(crate) struct Validation {
    listeners: Mutex<Vec<Listener>>,
    complete: AtomicBool,
    progress: Mutex<Progress>,
    floor: Mutex<Coverage>,
}

#[derive(Default)]
struct Progress {
    table: usize,
    after: Vec<u8>,
    damaged: bool,
    replay_until: Option<i64>,
    coverage: Coverage,
}

#[derive(Default)]
struct Coverage {
    after: Vec<u8>,
    missing: std::collections::BTreeSet<(&'static str, Vec<u8>)>,
    fact_after: Vec<u8>,
}

impl Validation {
    pub(crate) fn new(complete: bool) -> Self {
        Self {
            complete: AtomicBool::new(complete),
            listeners: Mutex::default(),
            progress: Mutex::default(),
            floor: Mutex::default(),
        }
    }
    pub(crate) fn complete(&self) -> bool {
        self.complete.load(Ordering::Acquire)
    }

    pub(super) fn step(&self, client: &Client) -> Result<Step, Error> {
        if self.complete() {
            return self.check_floor(client);
        }
        let mut replayed = None;
        let mut cursor = self
            .progress
            .lock()
            .map_err(|_| Error::Rejected("Usage validation interrupted"))?;
        if self.complete() {
            drop(cursor);
            return self.check_floor(client);
        }
        {
            let snapshot = client.snapshot()?;
            let rebuilding = recovering(&snapshot)?;
            if !rebuilding && !cursor.inspect(&snapshot)? {
                return Ok(Step::Pending);
            }
            cursor.damaged |= coverage::foreign_projection(&snapshot.read)?;
            if cursor.damaged {
                if !rebuilding && !cursor.coverage.prove(&snapshot)? {
                    return Ok(Step::Pending);
                }
                drop(snapshot);
                client.submit_background(start)?.wait()?;
            } else if !rebuilding && !analytics::facts::behind_floor(&snapshot, CONSUMER)? {
                let position = position(&snapshot)?;
                let target = *cursor.replay_until.get_or_insert(position.high_water);
                if position.cursor < target {
                    drop(snapshot);
                    let consumed =
                        analytics::facts::consume(client, CONSUMER, BATCH, project_fact)?;
                    if consumed.position.cursor < target {
                        return Ok(Step::Replayed(consumed));
                    }
                    replayed = Some(consumed);
                }
            }
        }
        let listeners = {
            let mut listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
            self.complete.store(true, Ordering::Release);
            std::mem::take(&mut *listeners)
        };
        drop(cursor);
        for (_, callback) in listeners {
            callback();
        }
        match replayed {
            Some(consumed) => Ok(Step::Replayed(consumed)),
            None => self.check_floor(client),
        }
    }

    fn check_floor(&self, client: &Client) -> Result<Step, Error> {
        if !analytics::facts::behind_floor(&client.snapshot()?, CONSUMER)? {
            return Ok(Step::Ready);
        }
        let mut coverage = self
            .floor
            .lock()
            .map_err(|_| Error::Rejected("Usage validation interrupted"))?;
        let snapshot = client.snapshot()?;
        if !analytics::facts::behind_floor(&snapshot, CONSUMER)? {
            return Ok(Step::Ready);
        }
        if !recovering(&snapshot)? && !coverage.prove(&snapshot)? {
            return Ok(Step::Pending);
        }
        drop(snapshot);
        client
            .submit_background(|tx| {
                if analytics::facts::needs_rebuild(tx, CONSUMER)? {
                    start(tx)?;
                }
                Ok(())
            })?
            .wait()?;
        *coverage = Coverage::default();
        Ok(Step::Ready)
    }
}

impl Progress {
    fn inspect(&mut self, snapshot: &Snapshot) -> Result<bool, Error> {
        let mut remaining = VALIDATION_BATCH;
        while self.table < TABLES.len() && remaining > 0 {
            let name = TABLES[self.table].name;
            let table = snapshot.read.open_table(definition(name))?;
            let lower = if self.after.is_empty() {
                Bound::Unbounded
            } else {
                Bound::Excluded(self.after.as_slice())
            };
            let mut last = None;
            let mut damaged = false;
            let mut count = 0;
            for entry in table.range((lower, Bound::Unbounded))?.take(remaining) {
                let (key, value) = entry?;
                damaged |= decimal::repairable_row(name, key.value(), value.value())?;
                last = Some(key.value().to_vec());
                count += 1;
            }
            self.damaged |= damaged;
            remaining -= count;
            if remaining == 0 {
                self.after = last.ok_or(COVERAGE)?;
                return Ok(false);
            }
            self.table += 1;
            self.after.clear();
        }
        Ok(true)
    }
}

impl Coverage {
    fn prove(&mut self, snapshot: &Snapshot) -> Result<bool, Error> {
        if !self.missing.is_empty() {
            let facts = snapshot.scan::<analytics::facts::FactTable>(
                Bound::Excluded(&self.fact_after),
                Bound::Unbounded,
                BATCH,
            )?;
            for fact in &facts {
                if fact.change == analytics::facts::Change::Remove
                    && let Some(kind) = fact.kind.as_str()
                {
                    self.missing
                        .retain(|(table, key)| *table != kind || *key != fact.identity);
                }
            }
            if !self.missing.is_empty() {
                if facts.len() < BATCH {
                    return Err(COVERAGE);
                }
                self.fact_after =
                    analytics::facts::FactTable::primary_key(facts.last().ok_or(COVERAGE)?);
                return Ok(false);
            }
            self.fact_after.clear();
        }
        let table = snapshot.read.open_table(definition(LeafTable::NAME))?;
        let lower = if self.after.is_empty() {
            Bound::Unbounded
        } else {
            Bound::Excluded(self.after.as_slice())
        };
        let mut count = 0;
        let mut last = None;
        for entry in table.range((lower, Bound::Unbounded))?.take(BATCH) {
            let (key, value) = entry?;
            let leaf = LeafTable::decode(value.value())?;
            let key_bytes = key.value();
            if key_bytes != LeafTable::primary_key(&leaf)
                && key_bytes != legacy_v2_leaf_key(&leaf.family, &leaf.source_id, leaf.span)
            {
                return Err(COVERAGE);
            }
            if let Some(id) = missing_source(snapshot, &leaf)? {
                self.missing.insert(id);
            }
            last = Some(key_bytes.to_vec());
            count += 1;
        }
        if let Some(last) = last {
            self.after = last;
        }
        if !self.missing.is_empty() || count == BATCH {
            return Ok(false);
        }
        if self.after.is_empty() {
            for name in [CellTable::NAME, SampleTable::NAME, UnpricedTable::NAME] {
                if snapshot
                    .read
                    .open_table(definition(name))?
                    .first()?
                    .is_some()
                {
                    return Err(COVERAGE);
                }
            }
        }
        Ok(true)
    }
}

fn missing_source(
    snapshot: &Snapshot,
    leaf: &Leaf,
) -> Result<Option<(&'static str, Vec<u8>)>, Error> {
    let hex = leaf.source_id.as_str().ok_or(COVERAGE)?;
    let (pairs, tail) = hex.as_bytes().as_chunks::<2>();
    let bytes = pairs
        .iter()
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
                .ok_or(COVERAGE)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !tail.is_empty() || source_id(&bytes) != leaf.source_id {
        return Err(COVERAGE);
    }
    let (kind, present) = match leaf.family.as_str() {
        Some("session") => (
            resources::RequestTable::NAME,
            snapshot.get::<resources::RequestTable>(&bytes)?.is_some(),
        ),
        Some("backend") => (
            resources::UsageAnalyticsRequestTable::NAME,
            snapshot
                .get::<resources::UsageAnalyticsRequestTable>(&bytes)?
                .is_some(),
        ),
        _ => return Err(COVERAGE),
    };
    Ok((!present).then_some((kind, bytes)))
}

fn key() -> Vec<u8> {
    tuple_key(&[KeyPart::String(&REBUILD.into())])
}

pub(crate) fn recovering(snapshot: &Snapshot) -> Result<bool, Error> {
    rebuilding(&snapshot.read)
}

pub(crate) fn rebuilding(read: &ReadTransaction) -> Result<bool, Error> {
    let key = key();
    let table = read.open_table(definition(resources::SequenceTable::NAME))?;
    let Some(value) = table.get(key.as_slice())? else {
        return Ok(false);
    };
    let state = resources::SequenceTable::decode(value.value())?;
    if resources::SequenceTable::primary_key(&state) != key || !matches!(state.high_water, 1 | 2) {
        return Err(Error::Incompatible("invalid prepared Usage rebuild state"));
    }
    Ok(true)
}

fn stage(tx: &mut Write<'_>, value: i64) -> Result<(), Error> {
    tx.put::<resources::SequenceTable>(&resources::Sequence {
        name: REBUILD.into(),
        high_water: value,
    })
}

fn start(tx: &mut Write<'_>) -> Result<(), Error> {
    analytics::facts::start_rebuild(tx, CONSUMER)?;
    analytics::privacy_changed(tx, Vec::new(), false)?;
    stage(tx, 1)
}

pub(super) fn clearing(tx: &mut Write<'_>) -> Result<bool, Error> {
    if analytics::facts::needs_rebuild(tx, CONSUMER)? {
        return Ok(true);
    }
    match tx
        .get::<resources::SequenceTable>(&key())?
        .map(|s| s.high_water)
    {
        None | Some(2) => return Ok(false),
        Some(1) => (),
        _ => return Err(Error::Incompatible("unknown prepared Usage rebuild phase")),
    }
    let mut remaining = BATCH;
    for table in TABLES {
        remaining -= tx.clear_usage_batch(table.name, remaining)?;
        if remaining == 0 {
            return Ok(true);
        }
    }
    stage(tx, 2)?;
    Ok(false)
}

pub(super) fn finish(tx: &mut Write<'_>) -> Result<bool, Error> {
    if tx.get::<resources::SequenceTable>(&key())?.is_some() {
        if analytics::facts::consume_tx(tx, CONSUMER, BATCH, project_fact)?
            .position
            .behind()
            != 0
        {
            return Ok(false);
        }
        tx.delete::<resources::SequenceTable>(&key())?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Metadata, Options, Store, native};

    #[test]
    fn validation_inspect_scans_up_to_validation_batch_rows_per_snapshot() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([88; 16], 1),
        )
        .unwrap();
        let sample = Cell {
            family: "backend".into(),
            span: 1,
            bucket: 0,
            dimensions: Dimensions {
                session_id: "ses_validation".into(),
                project_id: "prj_validation".into(),
                directory: "/validation".into(),
                workspace_id: None,
                session_updated: 0,
                agent: "build".into(),
                source: "step".into(),
                model: session::Document::new(
                    ycoding_schema::parse_json(r#"{"providerID":"local","id":"synthetic"}"#)
                        .unwrap(),
                )
                .unwrap(),
                anchor_session_id: None,
                anchor_input_id: None,
                input_key: None,
                task_path: vec![],
            },
            counts: vec![0; COUNTS.len()],
            partial_cost_requests: 0,
            amounts: vec![Decimal::default(); AMOUNTS.len()],
            generation_rate: 0.0,
        };
        let total = VALIDATION_BATCH + 12;
        for chunk in (0..total).collect::<Vec<_>>().chunks(256) {
            let chunk = chunk.to_vec();
            let base = sample.clone();
            store
                .submit_background(move |tx| {
                    for index in chunk {
                        let mut cell = base.clone();
                        cell.bucket = index as i64;
                        tx.put::<CellTable>(&cell)?;
                    }
                    Ok(())
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        let snapshot = store.snapshot().unwrap();
        let mut progress = Progress::default();
        assert!(!progress.inspect(&snapshot).unwrap());
        assert!(!progress.damaged);
        assert!(progress.inspect(&snapshot).unwrap());
        assert!(!progress.damaged);
        drop(snapshot);
        store.shutdown().unwrap();
    }
}
