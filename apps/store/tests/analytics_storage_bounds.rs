mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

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
fn decimal_ingress_preserves_exact_values_nulls_and_key_identity() {
    use std::sync::atomic::AtomicBool;
    use ycoding_store::Decimal;

    static DUPLICATE: AtomicBool = AtomicBool::new(false);
    static DECIMALS: &[Source] = &[Source {
        name: "bounded_decimals",
        version: 1,
        columns: &[Column {
            name: "amount",
            kind: ColumnType::Decimal,
        }],
        allowed: |_, _| Ok(true),
        load: |snapshot, id| Ok(snapshot.get::<Facts>(id)?.map(decimal_row)),
        page: |snapshot, after, limit| {
            let mut rows = snapshot
                .scan::<Facts>(
                    after.map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?
                .into_iter()
                .map(decimal_row)
                .collect::<Vec<_>>();
            if DUPLICATE.load(Ordering::Relaxed) && rows.len() > 1 {
                rows[1].identity = rows[0].identity.clone();
            }
            Ok(rows)
        },
    }];
    fn decimal_row(fact: (u64, i64)) -> SourceRow {
        let mut row = row(fact);
        row.values[0] = match fact.1 {
            i64::MIN => Value::Null,
            value => Value::Blob(Decimal::from_i64(value).to_bytes().unwrap()),
        };
        row
    }

    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let root = Fixture::new();
    let derived = root.0.join("derived");
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([53; 16], 1)).unwrap();
    let engine = Engine::start(store.client(), &derived, DECIMALS).unwrap();
    store
        .submit(|tx| {
            tx.put::<Facts>(&(1, 0))?;
            tx.put::<Facts>(&(2, i64::MIN))?;
            tx.put::<Facts>(&(3, -9_007_199_254_740_993))
        })
        .unwrap()
        .wait()
        .unwrap();
    engine.rebuild().unwrap();
    let mirror = "SELECT typeof(amount), amount FROM bounded_decimals ORDER BY source_id";
    let staged = "SELECT typeof(amount), amount FROM report_bounded_decimals ORDER BY source_id";
    let query = |sql| {
        vec![Query {
            sql,
            parameters: vec![],
            max_rows: 3,
        }]
    };
    let expected = |first| {
        vec![
            vec![Some(first), None, Some(-9_007_199_254_740_993)]
                .into_iter()
                .map(|amount| {
                    vec![
                        Value::Text("ycoding_decimal".into()),
                        amount.map_or(Value::Null, |value| {
                            Value::Blob(Decimal::from_i64(value).to_bytes().unwrap())
                        }),
                    ]
                })
                .collect::<Vec<_>>(),
        ]
    };
    assert_eq!(engine.report(query(mirror)).unwrap(), expected(0));
    DUPLICATE.store(true, Ordering::Relaxed);
    let failed = engine.report_snapshot(
        store.snapshot().unwrap(),
        &["bounded_decimals"],
        query(staged),
    );
    DUPLICATE.store(false, Ordering::Relaxed);
    assert!(matches!(failed, Err(analytics::Error::Configuration)));
    assert_eq!(
        engine
            .report_snapshot(
                store.snapshot().unwrap(),
                &["bounded_decimals"],
                query(staged),
            )
            .unwrap(),
        expected(0)
    );
    store
        .submit(|tx| {
            tx.put::<Facts>(&(1, 9_007_199_254_740_993))?;
            analytics::record(
                tx,
                analytics::Change {
                    source: "bounded_decimals",
                    identity: 1_u64.to_be_bytes().to_vec(),
                    delete: false,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        engine.report(query(mirror)).unwrap(),
        expected(9_007_199_254_740_993),
    );
    engine.shutdown().unwrap();
    let engine = Engine::start(store.client(), &derived, DECIMALS).unwrap();
    assert_eq!(
        engine.report(query(mirror)).unwrap(),
        expected(9_007_199_254_740_993),
    );
    engine.shutdown().unwrap();
    store.shutdown().unwrap();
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
fn maintenance_reclaims_spill_left_after_a_connection_closes() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let root = Fixture::new();
    let derived = root.0.join("derived");
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([53; 16], 1)).unwrap();
    store
        .submit(|tx| tx.put::<Facts>(&(1, 42)))
        .unwrap()
        .wait()
        .unwrap();
    let engine = Engine::start(store.client(), &derived, SOURCES).unwrap();
    engine.rebuild().unwrap();
    let spill = derived.join("spill/mirror/duckdb_temp_block-12.block");
    std::fs::create_dir_all(spill.parent().unwrap()).unwrap();
    std::fs::write(&spill, vec![0x11; 1024 * 1024]).unwrap();
    let before = std::fs::metadata(&spill).unwrap();
    engine.maintain().unwrap();
    assert_eq!(std::fs::metadata(&spill).unwrap().len(), before.len());

    let unknown = derived.join("unknown-file");
    std::fs::write(&unknown, b"unowned").unwrap();
    assert!(matches!(
        engine.maintain(),
        Err(analytics::Error::Configuration)
    ));
    assert_eq!(std::fs::read(&unknown).unwrap(), b"unowned");
    std::fs::remove_file(&unknown).unwrap();

    engine.maintain().unwrap();
    let remaining = std::fs::metadata(&spill).map_or(0, |meta| meta.len());
    assert_eq!(remaining, 0, "maintenance retained {remaining} spill bytes");
    assert!(!spill.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        eprintln!(
            "reclaimed_apparent={} reclaimed_allocated={}",
            before.len(),
            before.blocks() * 512
        );
    }
    assert_eq!(
        engine
            .report(vec![Query {
                sql: "SELECT amount FROM bounded_facts",
                parameters: vec![],
                max_rows: 1,
            }])
            .unwrap(),
        vec![vec![vec![Value::BigInt(42)]]],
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

#[cfg(unix)]
#[test]
fn analytics_write_with_exhausted_descriptors_returns_error_instead_of_aborting() {
    const CHILD_ENV: &str = "YCODING_EMFILE_CHILD";
    const TEST_NAME: &str =
        "analytics_write_with_exhausted_descriptors_returns_error_instead_of_aborting";
    if let Ok(root) = std::env::var(CHILD_ENV) {
        let root = PathBuf::from(root);
        let canonical = root.join("canonical.redb");
        let derived = root.join("derived");
        let options = || Options {
            cache_bytes: 1024 * 1024,
            queue_capacity: 256,
            max_snapshots: 8,
        };
        let store =
            Store::initialize(&canonical, options(), CATALOG, Metadata::new([53; 16], 1)).unwrap();
        store
            .submit(|tx| tx.put::<Facts>(&(1, 42)))
            .unwrap()
            .wait()
            .unwrap();
        let mut engine = Engine::start(store.client(), &derived, SOURCES).unwrap();
        engine.rebuild().unwrap();
        let query = || {
            vec![Query {
                sql: "SELECT amount FROM bounded_facts ORDER BY source_id",
                parameters: vec![],
                max_rows: 16,
            }]
        };
        for spare in 0..=2_usize {
            let id = 10_u64 + spare as u64;
            let amount = 100_i64 + spare as i64;
            store
                .submit(move |tx| {
                    tx.put::<Facts>(&(id, amount))?;
                    analytics::record(
                        tx,
                        analytics::Change {
                            source: "bounded_facts",
                            identity: id.to_be_bytes().to_vec(),
                            delete: false,
                        },
                    )?;
                    Ok(())
                })
                .unwrap()
                .wait()
                .unwrap();
            if spare == 2 {
                engine.shutdown().unwrap();
                engine = Engine::start(store.client(), &derived, SOURCES).unwrap();
            }
            let mut held = Vec::new();
            loop {
                match std::fs::File::open("/dev/null") {
                    Ok(file) => held.push(file),
                    Err(error) if error.raw_os_error() == Some(24) => break,
                    Err(error) => panic!("expected EMFILE while exhausting descriptors: {error}"),
                }
            }
            held.truncate(held.len().saturating_sub(spare));
            let result = engine.report(query());
            drop(held);
            assert!(
                result.is_err(),
                "spare={spare}: expected analytics write under EMFILE to return Err, got {result:?}"
            );
            let expected = std::iter::once(42_i64)
                .chain((0..=spare).map(|index| 100_i64 + index as i64))
                .map(|value| vec![Value::BigInt(value)])
                .collect::<Vec<_>>();
            assert_eq!(engine.report(query()).unwrap(), vec![expected]);
            assert_eq!(
                store
                    .snapshot()
                    .unwrap()
                    .get::<Facts>(&id.to_be_bytes())
                    .unwrap(),
                Some((id, amount))
            );
        }
        engine.shutdown().unwrap();
        store.shutdown().unwrap();
        return;
    }
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let root = Fixture::new();
    let status = child_output::status(
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("ulimit -n 256 && exec \"$@\"")
            .arg("_")
            .arg(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(TEST_NAME)
            .arg("--nocapture")
            .env(CHILD_ENV, &root.0),
        None,
    )
    .unwrap();
    assert!(
        status.success(),
        "child process aborted or failed under EMFILE: {status:?}"
    );
}
