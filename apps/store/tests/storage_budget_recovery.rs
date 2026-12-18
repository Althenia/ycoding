#![cfg(unix)]

use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, OpenOptions},
    hash::{Hash, Hasher},
    ops::Bound,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_store::{
    Catalog, Error, IndexDefinition, IndexOrder, IndexQuery, Metadata, Options, Store,
    TableDeclaration, TableSpec,
};

const CANONICAL_LIMIT: u64 = 64 * 1024 * 1024 * 1024;
const HEADROOM: u64 = 24 * 1024 * 1024;
const OVER_BOUND: u64 = 2 * 1024 * 1024;
const PAYLOAD: usize = 64 * 1024;
const KEPT_EVERY: u64 = 10;
const BALLAST: &str = "core.redb.tmp-sparse-budget-ballast";

struct Row;
impl TableSpec for Row {
    type Record = (u64, Vec<u8>);
    const NAME: &'static str = "budget_row";
    const INDEXES: &'static [IndexDefinition] = &[];
    fn primary_key(record: &Self::Record) -> Vec<u8> {
        record.0.to_be_bytes().to_vec()
    }
    fn encode(record: &Self::Record) -> Result<Vec<u8>, Error> {
        Ok([record.0.to_be_bytes().as_slice(), &record.1].concat())
    }
    fn decode(bytes: &[u8]) -> Result<Self::Record, Error> {
        Ok((
            u64::from_be_bytes(bytes[..8].try_into().unwrap()),
            bytes[8..].to_vec(),
        ))
    }
    fn index_key(_: &IndexDefinition, _: &Self::Record) -> Result<Option<Vec<u8>>, Error> {
        Ok(None)
    }
}
const CATALOG: Catalog = Catalog::new(1, &[TableDeclaration::of::<Row>()]);

struct IndexedRow;
impl TableSpec for IndexedRow {
    type Record = <Row as TableSpec>::Record;
    const NAME: &'static str = "indexed_budget_row";
    const INDEXES: &'static [IndexDefinition] = &[IndexDefinition::secondary("by_payload_size")];
    fn primary_key(record: &Self::Record) -> Vec<u8> {
        Row::primary_key(record)
    }
    fn encode(record: &Self::Record) -> Result<Vec<u8>, Error> {
        Row::encode(record)
    }
    fn decode(bytes: &[u8]) -> Result<Self::Record, Error> {
        Row::decode(bytes)
    }
    fn index_key(_: &IndexDefinition, record: &Self::Record) -> Result<Option<Vec<u8>>, Error> {
        Ok(Some((record.1.len() as u64).to_be_bytes().to_vec()))
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::var_os("YCODING_STORAGE_FIXTURE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = root.join(format!(
            "ycoding-storage-budget-recovery-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn database(&self) -> PathBuf {
        self.0.join("core.redb")
    }
    fn ballast(&self) -> PathBuf {
        self.0.join(BALLAST)
    }
    fn create(&self, catalog: Catalog) -> Store {
        Store::initialize(
            self.database(),
            Options::core(),
            catalog,
            Metadata::new([7; 16], 1),
        )
        .unwrap()
    }
    fn open(&self, catalog: Catalog) -> Store {
        Store::open(self.database(), Options::core(), catalog).unwrap()
    }
    fn database_bytes(&self) -> (u64, u64) {
        let metadata = fs::metadata(self.database()).unwrap();
        (metadata.len(), metadata.blocks() * 512)
    }
    fn used(&self) -> u64 {
        fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("core.redb"))
            .map(|entry| entry.metadata().unwrap().len())
            .sum()
    }
    fn side_bytes(&self) -> u64 {
        fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.starts_with("core.redb")
                    && name != "core.redb"
                    && name != BALLAST
                    && !name.ends_with(".storage-budget.lock")
            })
            .map(|entry| entry.metadata().unwrap().len())
            .sum()
    }
    fn set_ballast_to_used(&self, target: u64) {
        let ballast = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.ballast())
            .unwrap();
        let others = self.used() - ballast.metadata().unwrap().len();
        ballast
            .set_len(target.checked_sub(others).unwrap())
            .unwrap();
        assert!(
            ballast.metadata().unwrap().blocks() * 512 < 1024 * 1024,
            "fixture filesystem must support sparse files"
        );
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy, Debug)]
struct Step {
    name: &'static str,
    apparent: u64,
    allocated: u64,
    side_peak: u64,
    used: u64,
    rows: usize,
}

fn step(fixture: &Fixture, name: &'static str, rows: usize) -> Step {
    let (apparent, allocated) = fixture.database_bytes();
    Step {
        name,
        apparent,
        allocated,
        side_peak: fixture.side_bytes(),
        used: fixture.used(),
        rows,
    }
}

fn print(scenario: &str, steps: &[Step]) {
    eprintln!("storage budget recovery: {scenario}  (limit {CANONICAL_LIMIT} bytes)");
    eprintln!(
        "{:<22} {:>12} {:>12} {:>10} {:>14} {:>6}",
        "step", "apparent", "allocated", "side_peak", "budget_used", "rows"
    );
    for step in steps {
        eprintln!(
            "{:<22} {:>12} {:>12} {:>10} {:>14} {:>6}",
            step.name, step.apparent, step.allocated, step.side_peak, step.used, step.rows
        );
    }
}

fn payload(id: u64) -> Vec<u8> {
    (0..PAYLOAD)
        .map(|offset| (id.wrapping_mul(31).wrapping_add(offset as u64 * 7) % 251) as u8)
        .collect()
}

fn digest(client: &ycoding_store::Client) -> (usize, u64) {
    let rows = client
        .snapshot()
        .unwrap()
        .scan::<Row>(Bound::Unbounded, Bound::Unbounded, 100_000)
        .unwrap();
    let mut hasher = DefaultHasher::new();
    rows.hash(&mut hasher);
    (rows.len(), hasher.finish())
}

fn fill_to_exhaustion(client: &ycoding_store::Client) -> (u64, Error) {
    let mut next = 0_u64;
    loop {
        let first = next;
        let outcome = client
            .submit(move |tx| {
                for id in first..first + 8 {
                    tx.put::<Row>(&(id, payload(id)))?;
                }
                Ok(())
            })
            .unwrap()
            .wait();
        match outcome {
            Ok(()) => next += 8,
            Err(error) => return (next, error),
        }
        assert!(next < 100_000, "the fixture never reached the budget");
    }
}

fn delete_all_but_every_tenth(client: &ycoding_store::Client, rows: u64) {
    client
        .submit(move |tx| {
            for id in (0..rows).filter(|id| id % KEPT_EVERY != 0) {
                tx.delete::<Row>(&id.to_be_bytes())?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn refill_freed_pages(client: &ycoding_store::Client, first: u64, rows: u64) {
    for batch in (first..first + rows).step_by(8) {
        let end = (batch + 8).min(first + rows);
        client
            .submit(move |tx| {
                for id in batch..end {
                    tx.put::<Row>(&(id, payload(id)))?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }
}

fn assert_writes_admitted(client: &ycoding_store::Client, id: u64) {
    client
        .submit(move |tx| tx.put::<Row>(&(id, payload(id))))
        .unwrap()
        .wait()
        .unwrap();
    client
        .submit(move |tx| tx.delete::<Row>(&id.to_be_bytes()).map(|_| ()))
        .unwrap()
        .wait()
        .unwrap();
}

fn exhaust(fixture: &Fixture, store: Store) -> (Store, Vec<Step>, u64) {
    let created = step(fixture, "created", 0);
    fixture.set_ballast_to_used(CANONICAL_LIMIT - HEADROOM);
    let before = step(fixture, "before exhaustion", 0);
    let (rows, error) = fill_to_exhaustion(&store);
    eprintln!("exhaustion error: {error:?} / {error}");
    assert!(matches!(error, Error::StorageBudgetExceeded));
    assert!(store.is_fenced());
    assert!(matches!(store.submit(|_| Ok(())), Err(Error::WriterFenced)));
    store.shutdown().unwrap();
    assert!(fixture.used() <= CANONICAL_LIMIT);
    let store = fixture.open(CATALOG);
    assert!(!store.is_fenced());
    let exhausted = step(fixture, "at exhaustion", digest(&store).0);
    assert!(rows > 0);
    (store, vec![created, before, exhausted], rows)
}

#[test]
fn writes_at_the_bound_reuse_pages_freed_by_deletes() {
    let fixture = Fixture::new("at-bound");
    let store = fixture.create(CATALOG);
    let (store, mut steps, rows) = exhaust(&fixture, store);

    delete_all_but_every_tenth(&store, rows);
    let (kept, _) = digest(&store);
    assert_eq!(kept as u64, rows.div_ceil(KEPT_EVERY));
    let deleted = step(&fixture, "after deletes", kept);
    assert_eq!(
        deleted.apparent, steps[2].apparent,
        "redb keeps freed pages inside the file"
    );

    let refill = (rows - kept as u64) / 2;
    refill_freed_pages(&store, rows, refill);
    assert!(!store.is_fenced());
    let refilled = step(&fixture, "after refill", digest(&store).0);
    assert_eq!(refilled.rows, kept + refill as usize);
    assert_eq!(refilled.apparent, deleted.apparent);
    assert!(refilled.used <= CANONICAL_LIMIT);
    let content = digest(&store);

    store.shutdown().unwrap();
    let reopened = fixture.open(CATALOG);
    assert_eq!(digest(&reopened), content);
    let after_reopen = step(&fixture, "after reopen", content.0);
    steps.extend([deleted, refilled, after_reopen]);
    print("refill at the bound", &steps);
    reopened.shutdown().unwrap();
}

#[test]
fn writes_over_the_bound_are_refused_without_fencing_until_usage_drops() {
    let fixture = Fixture::new("over-bound");
    let store = fixture.create(CATALOG);
    let (store, mut steps, rows) = exhaust(&fixture, store);

    delete_all_but_every_tenth(&store, rows);
    let (kept, content) = digest(&store);
    let deleted = step(&fixture, "after deletes", kept);

    fixture.set_ballast_to_used(CANONICAL_LIMIT + OVER_BOUND);
    let over = step(&fixture, "over the bound", kept);
    assert!(over.used > CANONICAL_LIMIT);
    let rejected = store
        .submit(|tx| tx.put::<Row>(&(u64::MAX, payload(1))))
        .unwrap()
        .wait();
    eprintln!("ordinary write over the bound: {rejected:?}");
    assert!(matches!(rejected, Err(Error::StorageBudgetExceeded)));
    assert!(!store.is_fenced());
    assert_eq!(digest(&store), (kept, content));

    fixture.set_ballast_to_used(CANONICAL_LIMIT);
    let released = step(&fixture, "usage back at bound", kept);
    assert_writes_admitted(&store, rows + 1);
    assert_eq!(digest(&store), (kept, content));
    assert_eq!(fixture.database_bytes().0, deleted.apparent);

    store.shutdown().unwrap();
    let reopened = fixture.open(CATALOG);
    assert_eq!(digest(&reopened), (kept, content));
    steps.extend([
        deleted,
        over,
        released,
        step(&fixture, "after reopen", kept),
    ]);
    print("writes over the bound", &steps);
    reopened.shutdown().unwrap();
}

#[test]
fn held_snapshot_keeps_its_rows_and_writes_reuse_the_pages_after_release() {
    let fixture = Fixture::new("held-snapshot");
    let store = fixture.create(CATALOG);
    let (store, mut steps, rows) = exhaust(&fixture, store);
    let before_delete = digest(&store);
    let held = store.snapshot().unwrap();

    delete_all_but_every_tenth(&store, rows);
    let (kept, _) = digest(&store);
    let deleted = step(&fixture, "after deletes", kept);
    assert_eq!(
        held.scan::<Row>(Bound::Unbounded, Bound::Unbounded, 100_000)
            .unwrap()
            .len(),
        before_delete.0
    );
    drop(held);

    // Pages freed while a snapshot pinned them become allocatable only after
    // the next commit, so that first commit needs headroom of its own.
    fixture.set_ballast_to_used(CANONICAL_LIMIT - HEADROOM);
    let refill = (rows - kept as u64) / 2;
    assert!(refill > 1);
    refill_freed_pages(&store, rows, 1);
    let first = step(&fixture, "first commit after pin release", kept + 1);
    refill_freed_pages(&store, rows + 1, refill - 1);
    assert!(!store.is_fenced());
    let refilled = step(&fixture, "refill after pin release", digest(&store).0);
    assert_eq!(refilled.rows, kept + refill as usize);
    assert_eq!(refilled.apparent, first.apparent);
    assert!(refilled.used <= CANONICAL_LIMIT);
    steps.extend([deleted, refilled]);
    print("refill after a held snapshot", &steps);
    store.shutdown().unwrap();
}

fn assert_indexed_rows(client: &ycoding_store::Client, expected: &[(u64, Vec<u8>)]) {
    let snapshot = client.snapshot().unwrap();
    let limit = expected.len() + 1;
    let primary = snapshot
        .scan::<IndexedRow>(Bound::Unbounded, Bound::Unbounded, limit)
        .unwrap();
    assert!(
        primary.as_slice() == expected,
        "primary rows differ from fixture input"
    );

    let mut ordered: Vec<_> = expected.iter().collect();
    ordered.sort_unstable_by_key(|(id, payload)| (payload.len(), *id));
    let indexed = snapshot
        .index_range::<IndexedRow>(
            "by_payload_size",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: None,
                order: IndexOrder::Ascending,
                after: None,
                limit,
            },
        )
        .unwrap();
    assert!(
        indexed.iter().map(|entry| &entry.record).eq(ordered),
        "secondary index differs from fixture input"
    );
}

#[test]
fn mixed_size_indexed_churn_stays_within_the_canonical_budget() {
    const INDEXED: Catalog = Catalog::new(1, &[TableDeclaration::of::<IndexedRow>()]);
    const CYCLES: u64 = 16;
    const ROWS_PER_CYCLE: u64 = 128;
    const RETAINED: u64 = 8;
    const SIZES: [usize; 4] = [128, 4 * 1024, 24 * 1024, 96 * 1024];

    let row = |id: u64| (id, vec![(id % 251) as u8; SIZES[id as usize % SIZES.len()]]);
    let fixture = Fixture::new("indexed-churn");
    let store = fixture.create(INDEXED);
    fixture.set_ballast_to_used(CANONICAL_LIMIT - HEADROOM);
    let retained: Vec<_> = (0..RETAINED).map(row).collect();
    let seed = retained.clone();
    store
        .submit(move |tx| {
            for record in &seed {
                tx.put::<IndexedRow>(record)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    eprintln!(
        "indexed churn: {CYCLES} cycles of {ROWS_PER_CYCLE} rows, payloads {SIZES:?}, \
         {HEADROOM} bytes initial headroom under {CANONICAL_LIMIT}, {RETAINED} retained rows"
    );
    let measure = |cycle, name, rows| {
        let s = step(&fixture, name, rows);
        eprintln!(
            "cycle={cycle:2} {:<12} apparent={} allocated={} side={} family={} rows={}",
            s.name, s.apparent, s.allocated, s.side_peak, s.used, s.rows,
        );
        assert!(s.used <= CANONICAL_LIMIT, "family grew beyond the cap");
    };
    measure(0, "seeded", retained.len());
    let mut written_payload = 0;
    for cycle in 1..=CYCLES {
        let first = RETAINED + (cycle - 1) * ROWS_PER_CYCLE;
        let keys = first..first + ROWS_PER_CYCLE;
        let churn: Vec<_> = keys.clone().map(row).collect();
        written_payload += churn
            .iter()
            .map(|(_, bytes)| bytes.len() as u64)
            .sum::<u64>();
        for batch in churn.chunks(16) {
            let batch = batch.to_vec();
            store
                .submit(move |tx| {
                    for record in &batch {
                        tx.put::<IndexedRow>(record)?;
                    }
                    Ok(())
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        let mut filled = retained.clone();
        filled.extend(churn);
        assert_indexed_rows(&store, &filled);
        measure(cycle, "filled", filled.len());

        store
            .submit(move |tx| {
                for id in keys {
                    assert!(tx.delete::<IndexedRow>(&id.to_be_bytes())?);
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert_indexed_rows(&store, &retained);
        measure(cycle, "deleted", retained.len());
    }
    eprintln!("churn payload committed: {written_payload}");
    assert!(written_payload > HEADROOM);
    store.shutdown().unwrap();
    let reopened = fixture.open(INDEXED);
    assert_indexed_rows(&reopened, &retained);
    measure(CYCLES, "reopened", retained.len());
    reopened.shutdown().unwrap();
}

#[test]
fn deletion_writes_commit_when_storage_budget_exceeded() {
    let fixture = Fixture::new("delete-over-budget");
    let store = fixture.create(CATALOG);
    store
        .submit(|tx| {
            for id in 0..16_u64 {
                tx.put::<Row>(&(id, payload(id)))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    store
        .submit(|tx| {
            for id in 8..16_u64 {
                tx.delete::<Row>(&id.to_be_bytes())?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    fixture.set_ballast_to_used(CANONICAL_LIMIT + OVER_BOUND);
    let normal = store
        .submit(|tx| tx.put::<Row>(&(99, payload(99))))
        .unwrap()
        .wait();
    assert!(matches!(normal, Err(Error::StorageBudgetExceeded)));

    let deleted = store
        .submit_deletion(|tx| tx.delete::<Row>(&0_u64.to_be_bytes()))
        .unwrap()
        .wait()
        .expect("submit_deletion must commit even when storage budget is exceeded");
    assert!(deleted);
    let snap = store.control_snapshot().unwrap();
    assert!(snap.get::<Row>(&0_u64.to_be_bytes()).unwrap().is_none());
    drop(snap);
    store.shutdown().unwrap();
}
