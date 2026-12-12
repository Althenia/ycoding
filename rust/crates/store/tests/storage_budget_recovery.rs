#![cfg(unix)]

use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, OpenOptions},
    hash::{Hash, Hasher},
    ops::Bound,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::Duration,
};
use ycoding_store::{
    Catalog, Error, IndexDefinition, Metadata, Options, Store, TableDeclaration, TableSpec,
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
    fn create(&self) -> Store {
        Store::initialize(
            self.database(),
            Options::core(),
            CATALOG,
            Metadata::new([7; 16], 1),
        )
        .unwrap()
    }
    fn open(&self) -> Store {
        Store::open(self.database(), Options::core(), CATALOG).unwrap()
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

fn step(fixture: &Fixture, name: &'static str, side_peak: u64, rows: usize) -> Step {
    let (apparent, allocated) = fixture.database_bytes();
    Step {
        name,
        apparent,
        allocated,
        side_peak: side_peak.max(fixture.side_bytes()),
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

fn reclaim_sampling_side_files(fixture: &Fixture, client: &ycoding_store::Client) -> u64 {
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let sampler = scope.spawn(|| {
            let mut peak = 0;
            while !stop.load(Ordering::Acquire) {
                peak = peak.max(fixture.side_bytes());
                thread::sleep(Duration::from_micros(200));
            }
            peak
        });
        let outcome = client.reclaim().and_then(|receipt| receipt.wait());
        stop.store(true, Ordering::Release);
        let peak = sampler.join().unwrap();
        outcome.expect("reclaim must be admitted and succeed");
        peak
    })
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
    let created = step(fixture, "created", 0, 0);
    fixture.set_ballast_to_used(CANONICAL_LIMIT - HEADROOM);
    let before = step(fixture, "before exhaustion", 0, 0);
    let (rows, error) = fill_to_exhaustion(&store);
    eprintln!("exhaustion error: {error:?} / {error}");
    assert!(matches!(error, Error::StorageBudgetExceeded));
    assert!(store.is_fenced());
    assert!(matches!(store.submit(|_| Ok(())), Err(Error::WriterFenced)));
    store.shutdown().unwrap();
    assert!(fixture.used() <= CANONICAL_LIMIT);
    let store = fixture.open();
    assert!(!store.is_fenced());
    let exhausted = step(fixture, "at exhaustion", 0, digest(&store).0);
    assert!(rows > 0);
    (store, vec![created, before, exhausted], rows)
}

#[test]
fn reclaim_at_the_bound_frees_file_bytes_and_keeps_content() {
    let fixture = Fixture::new("at-bound");
    let store = fixture.create();
    let (store, mut steps, rows) = exhaust(&fixture, store);

    delete_all_but_every_tenth(&store, rows);
    let (kept, content) = digest(&store);
    assert_eq!(kept as u64, rows.div_ceil(KEPT_EVERY));
    let deleted = step(&fixture, "after deletes", 0, kept);
    assert_eq!(
        deleted.apparent, steps[2].apparent,
        "redb keeps freed pages inside the file"
    );

    let side_peak = reclaim_sampling_side_files(&fixture, &store);
    let reclaimed = step(&fixture, "after reclaim", side_peak, digest(&store).0);
    assert!(
        reclaimed.apparent < deleted.apparent / 2 && reclaimed.allocated < deleted.allocated / 2,
        "reclaim must release file bytes"
    );
    assert_eq!(digest(&store), (kept, content));
    assert_writes_admitted(&store, rows + 1);
    assert_eq!(digest(&store), (kept, content));

    store.shutdown().unwrap();
    let reopened = fixture.open();
    assert_eq!(digest(&reopened), (kept, content));
    let after_reopen = step(&fixture, "after reopen", side_peak, kept);
    steps.extend([deleted, reclaimed, after_reopen]);
    print("reclaim at the bound", &steps);
    reopened.shutdown().unwrap();
}

#[test]
fn reclaim_is_admitted_when_usage_is_over_the_bound() {
    let fixture = Fixture::new("over-bound");
    let store = fixture.create();
    let (store, mut steps, rows) = exhaust(&fixture, store);

    delete_all_but_every_tenth(&store, rows);
    let (kept, content) = digest(&store);
    let deleted = step(&fixture, "after deletes", 0, kept);

    fixture.set_ballast_to_used(CANONICAL_LIMIT + OVER_BOUND);
    let over = step(&fixture, "over the bound", 0, kept);
    assert!(over.used > CANONICAL_LIMIT);
    let rejected = store
        .submit(|tx| tx.put::<Row>(&(u64::MAX, payload(1))))
        .unwrap()
        .wait();
    eprintln!("ordinary write over the bound: {rejected:?}");
    assert!(matches!(rejected, Err(Error::StorageBudgetExceeded)));

    let side_peak = reclaim_sampling_side_files(&fixture, &store);
    let reclaimed = step(&fixture, "after reclaim", side_peak, digest(&store).0);
    assert!(reclaimed.apparent < deleted.apparent / 2);
    assert!(
        fixture.used() <= CANONICAL_LIMIT,
        "reclaim must restore headroom"
    );
    assert_eq!(digest(&store), (kept, content));
    assert_writes_admitted(&store, rows + 1);

    store.shutdown().unwrap();
    let reopened = fixture.open();
    assert_eq!(digest(&reopened), (kept, content));
    steps.extend([
        deleted,
        over,
        reclaimed,
        step(&fixture, "after reopen", side_peak, kept),
    ]);
    print("reclaim over the bound", &steps);
    reopened.shutdown().unwrap();
}

#[test]
fn held_snapshot_defers_compaction_to_a_later_reclaim_without_error() {
    let fixture = Fixture::new("held-snapshot");
    let store = fixture.create();
    let (store, mut steps, rows) = exhaust(&fixture, store);
    let before_delete = digest(&store);
    let held = store.snapshot().unwrap();

    delete_all_but_every_tenth(&store, rows);
    let (kept, content) = digest(&store);
    let deleted = step(&fixture, "after deletes", 0, kept);

    store.reclaim().unwrap().wait().unwrap();
    let held_pass = step(&fixture, "reclaim, snapshot held", 0, kept);
    assert_eq!(held_pass.apparent, deleted.apparent);
    assert_eq!(
        held.scan::<Row>(Bound::Unbounded, Bound::Unbounded, 100_000)
            .unwrap()
            .len(),
        before_delete.0
    );
    drop(held);

    store.reclaim().unwrap().wait().unwrap();
    let reclaimed = step(&fixture, "reclaim, snapshot gone", 0, kept);
    assert!(reclaimed.apparent < deleted.apparent / 2);
    assert_eq!(digest(&store), (kept, content));
    assert_writes_admitted(&store, rows + 1);
    steps.extend([deleted, held_pass, reclaimed]);
    print("reclaim with a held snapshot", &steps);
    store.shutdown().unwrap();
}
