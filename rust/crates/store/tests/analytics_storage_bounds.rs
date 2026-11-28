use duckdb::types::Value;
use std::ops::Bound;
use std::path::PathBuf;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use ycoding_store::analytics::{
    self, Column, ColumnType, DeliveryTable, Engine, IntentTable, Query, Source, SourceRow,
};
use ycoding_store::{
    Catalog, Error, IndexDefinition, Metadata, Options, Snapshot, Store, TableDeclaration,
    TableSpec,
};

struct Facts;
static SERIAL: Mutex<()> = Mutex::new(());
impl TableSpec for Facts {
    type Record = (u64, i64);
    const NAME: &'static str = "bounded_analytics_facts";
    const INDEXES: &'static [IndexDefinition] = &[];
    fn primary_key(row: &Self::Record) -> Vec<u8> {
        row.0.to_be_bytes().to_vec()
    }
    fn encode(row: &Self::Record) -> Result<Vec<u8>, Error> {
        Ok([row.0.to_be_bytes(), row.1.to_be_bytes()].concat())
    }
    fn decode(bytes: &[u8]) -> Result<Self::Record, Error> {
        if bytes.len() != 16 {
            return Err(Error::Rejected("invalid fact"));
        }
        Ok((
            u64::from_be_bytes(bytes[..8].try_into().unwrap()),
            i64::from_be_bytes(bytes[8..].try_into().unwrap()),
        ))
    }
    fn index_key(_: &IndexDefinition, _: &Self::Record) -> Result<Option<Vec<u8>>, Error> {
        Err(Error::UnregisteredIndex)
    }
}
fn row(fact: (u64, i64)) -> SourceRow {
    SourceRow {
        identity: fact.0.to_be_bytes().to_vec(),
        scope: Vec::new(),
        values: vec![Value::BigInt(fact.1)],
    }
}
fn page(snapshot: &Snapshot, after: Option<&[u8]>, limit: usize) -> Result<Vec<SourceRow>, Error> {
    Ok(snapshot
        .scan::<Facts>(
            after.map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            limit,
        )?
        .into_iter()
        .map(row)
        .collect())
}
static SOURCES: &[Source] = &[Source {
    name: "bounded_facts",
    version: 1,
    columns: &[Column {
        name: "amount",
        kind: ColumnType::Integer,
    }],
    allowed: |_, _| Ok(true),
    load: |snapshot, id| Ok(snapshot.get::<Facts>(id)?.map(row)),
    page,
}];
const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<Facts>(),
        TableDeclaration::of::<DeliveryTable>(),
        TableDeclaration::of::<IntentTable>(),
    ],
);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-analytics-storage-bounds-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn an_over_budget_active_generation_fences_analytics_on_reopen() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let root = Fixture::new();
    let options = || Options {
        cache_bytes: 1024 * 1024,
        queue_capacity: 256,
        max_snapshots: 8,
    };
    let canonical = root.0.join("canonical.redb");
    let derived = root.0.join("derived");
    let store =
        Store::initialize(&canonical, options(), CATALOG, Metadata::new([53; 16], 1)).unwrap();
    store
        .submit(|tx| tx.put::<Facts>(&(1, 42)))
        .unwrap()
        .wait()
        .unwrap();
    let engine = Engine::start(store.client(), &derived, SOURCES).unwrap();
    engine.rebuild().unwrap();
    engine.shutdown().unwrap();
    store.shutdown().unwrap();
    let active = std::fs::read_dir(&derived)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "duckdb"))
        .unwrap();
    let length = analytics::STORAGE_BYTES + 1;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&active)
        .unwrap()
        .set_len(length)
        .unwrap();
    let store = Store::open(canonical, options(), CATALOG).unwrap();
    let engine = Engine::start(store.client(), &derived, SOURCES).unwrap();
    let result = engine.report(vec![Query {
        sql: "SELECT amount FROM bounded_facts",
        parameters: vec![],
        max_rows: 1,
    }]);
    assert!(matches!(
        result,
        Err(analytics::Error::StorageBudgetExceeded)
    ));
    engine.fail_usage().unwrap();
    assert!(matches!(
        engine.usage_data(),
        Err(analytics::Error::StorageBudgetExceeded)
    ));
    assert_eq!(std::fs::metadata(active).unwrap().len(), length);
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<Facts>(&1_u64.to_be_bytes())
            .unwrap(),
        Some((1, 42))
    );
    engine.shutdown().unwrap();
    store.shutdown().unwrap();
}

#[test]
fn maintenance_reclaims_obsolete_generation_without_touching_canonical_history() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let root = Fixture::new();
    let store = Store::initialize(
        root.0.join("canonical.redb"),
        Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 256,
            max_snapshots: 8,
        },
        CATALOG,
        Metadata::new([53; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            tx.put::<Facts>(&(1, 42))?;
            analytics::record(
                tx,
                analytics::Change {
                    source: "bounded_facts",
                    identity: 1_u64.to_be_bytes().to_vec(),
                    delete: false,
                },
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let engine = Engine::start(store.client(), root.0.join("derived"), SOURCES).unwrap();
    engine.rebuild().unwrap();
    let stale = root
        .0
        .join("derived/generation-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-1-1.duckdb");
    let stale_wal = root
        .0
        .join("derived/generation-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-1-1.duckdb.wal");
    std::fs::write(&stale, b"obsolete derived generation").unwrap();
    std::fs::write(&stale_wal, b"obsolete derived wal").unwrap();
    engine.maintain().unwrap();
    assert!(
        !stale.exists(),
        "maintenance must reclaim an obsolete generation"
    );
    assert!(!stale_wal.exists(), "maintenance must reclaim its wal");
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<Facts>(&1_u64.to_be_bytes())
            .unwrap(),
        Some((1, 42))
    );
    assert_eq!(
        engine
            .report(vec![Query {
                sql: "SELECT amount FROM bounded_facts",
                parameters: vec![],
                max_rows: 1
            }])
            .unwrap(),
        vec![vec![vec![Value::BigInt(42)]]]
    );
    engine.shutdown().unwrap();
    store.shutdown().unwrap();
    let reopened = Store::open(
        root.0.join("canonical.redb"),
        Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 256,
            max_snapshots: 8,
        },
        CATALOG,
    )
    .unwrap();
    assert_eq!(
        reopened
            .snapshot()
            .unwrap()
            .get::<Facts>(&1_u64.to_be_bytes())
            .unwrap(),
        Some((1, 42))
    );
    let engine = Engine::start(reopened.client(), root.0.join("derived"), SOURCES).unwrap();
    assert_eq!(
        engine
            .report(vec![Query {
                sql: "SELECT amount FROM bounded_facts",
                parameters: vec![],
                max_rows: 1
            }])
            .unwrap(),
        vec![vec![vec![Value::BigInt(42)]]]
    );
    engine.shutdown().unwrap();
    reopened.shutdown().unwrap();
}
