mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

use super::{Worker, apply, checkpoint, cleanup, filename, schema};
use crate::analytics::{
    BATCH_SIZE, Cancellation, Change, Column, ColumnType, Delivery, DeliveryTable, Engine, Error,
    Intent, IntentTable, Operation, Query, REPORT_DEADLINE, ReportRows, Source, SourceRow,
    privacy_changed, record,
};
use crate::{
    Catalog, IndexDefinition, Metadata, Options, Snapshot, Store, TableDeclaration, TableSpec,
};
use duckdb::types::Value;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

struct Facts;
struct Consent;
static FAIL_ID: AtomicU64 = AtomicU64::new(0);
static UNREADABLE_ID: AtomicU64 = AtomicU64::new(0);
static SOURCE_ROWS: AtomicU64 = AtomicU64::new(0);
static SERIAL: Mutex<()> = Mutex::new(());
static PAGE_BARRIER: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>> =
    Mutex::new(None);
impl TableSpec for Facts {
    type Record = (u64, i64);
    const NAME: &'static str = "test_facts";
    const INDEXES: &'static [IndexDefinition] = &[];
    fn primary_key(row: &(u64, i64)) -> Vec<u8> {
        row.0.to_be_bytes().to_vec()
    }
    fn encode(row: &(u64, i64)) -> Result<Vec<u8>, crate::Error> {
        Ok([row.0.to_be_bytes(), row.1.to_be_bytes()].concat())
    }
    fn decode(bytes: &[u8]) -> Result<(u64, i64), crate::Error> {
        if bytes.len() != 16 {
            return Err(crate::Error::Rejected("fact codec"));
        }
        Ok((
            u64::from_be_bytes(bytes[..8].try_into().unwrap()),
            i64::from_be_bytes(bytes[8..].try_into().unwrap()),
        ))
    }
    fn index_key(_: &IndexDefinition, _: &(u64, i64)) -> Result<Option<Vec<u8>>, crate::Error> {
        Err(crate::Error::UnregisteredIndex)
    }
}
impl TableSpec for Consent {
    type Record = bool;
    const NAME: &'static str = "test_consent";
    const INDEXES: &'static [IndexDefinition] = &[];
    fn primary_key(_: &bool) -> Vec<u8> {
        Vec::new()
    }
    fn encode(allowed: &bool) -> Result<Vec<u8>, crate::Error> {
        Ok(vec![u8::from(*allowed)])
    }
    fn decode(bytes: &[u8]) -> Result<bool, crate::Error> {
        match bytes {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(crate::Error::Rejected("consent codec")),
        }
    }
    fn index_key(_: &IndexDefinition, _: &bool) -> Result<Option<Vec<u8>>, crate::Error> {
        Err(crate::Error::UnregisteredIndex)
    }
}
fn normalized(row: (u64, i64)) -> SourceRow {
    SourceRow {
        identity: row.0.to_be_bytes().to_vec(),
        scope: Vec::new(),
        values: vec![Value::BigInt(row.1)],
    }
}
fn load(snapshot: &Snapshot, identity: &[u8]) -> Result<Option<SourceRow>, crate::Error> {
    if identity == FAIL_ID.load(Ordering::Acquire).to_be_bytes() {
        return Err(crate::Error::QueueFull);
    }
    if identity == UNREADABLE_ID.load(Ordering::Acquire).to_be_bytes() {
        return Err(crate::Error::Rejected(
            "injected normalized-source decode failure",
        ));
    }
    let row = snapshot.get::<Facts>(identity)?.map(normalized);
    loaded(usize::from(row.is_some()));
    Ok(row)
}
static SOURCES: &[Source] = &[Source {
    name: "test_metrics",
    version: 1,
    columns: &[Column {
        name: "amount",
        kind: ColumnType::Integer,
    }],
    allowed: |snapshot, _| Ok(snapshot.get::<Consent>(&[])?.unwrap_or(false)),
    load,
    page: |snapshot, after, limit| {
        let barrier = PAGE_BARRIER.lock().unwrap().take();
        if let Some((reached, release)) = barrier {
            reached.send(()).unwrap();
            release
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
        }
        let rows = snapshot
            .scan::<Facts>(
                after.map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                limit,
            )?
            .into_iter()
            .map(normalized)
            .collect::<Vec<_>>();
        SOURCE_ROWS.fetch_add(rows.len() as u64, Ordering::Relaxed);
        loaded(rows.len());
        Ok(rows)
    },
}];
const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<Facts>(),
        TableDeclaration::of::<Consent>(),
        TableDeclaration::of::<DeliveryTable>(),
        TableDeclaration::of::<IntentTable>(),
    ],
);
struct Root(PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn metadata() -> Metadata {
    Metadata::new([83; 16], 1)
}
fn setup() -> (Root, Store, Worker) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = Root(std::env::temp_dir().join(format!(
        "ycoding-analytics-native-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let (store, worker) = store_at(&root.0);
    (root, store, worker)
}
const CASE_OPTIONS: Options = Options {
    cache_bytes: 1024 * 1024,
    queue_capacity: 256,
    max_snapshots: 8,
};
fn store_at(folder: &Path) -> (Store, Worker) {
    std::fs::create_dir(folder).unwrap();
    let store = Store::initialize(
        folder.join("canonical.redb"),
        CASE_OPTIONS,
        CATALOG,
        metadata(),
    )
    .unwrap();
    store
        .submit(|tx| {
            tx.put::<Consent>(&true)?;
            privacy_changed(tx, Vec::new(), false)
        })
        .unwrap()
        .wait()
        .unwrap();
    let worker = Worker {
        store: store.client(),
        root: folder.join("derived"),
        schema: schema(SOURCES),
        sources: SOURCES,
        connection: None,
        generation: None,
        progress: None,
        exhausted: None,
        staged: None,
        copied: None,
        compacted: None,
        storage_bytes: crate::analytics::STORAGE_BYTES,
        before_release: None,
        lease: None,
    };
    (store, worker)
}
fn put(store: &Store, id: u64, amount: i64) {
    store
        .submit(move |tx| {
            tx.put::<Facts>(&(id, amount))?;
            record(
                tx,
                Change {
                    source: "test_metrics",
                    identity: id.to_be_bytes().to_vec(),
                    delete: false,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}
fn queries() -> Vec<Query> {
    vec![
        Query {
            sql: "SELECT amount FROM test_metrics ORDER BY amount",
            parameters: Vec::new(),
            max_rows: BATCH_SIZE,
        },
        Query {
            sql: "SELECT count(*), sum(amount)::BIGINT FROM test_metrics",
            parameters: Vec::new(),
            max_rows: 1,
        },
    ]
}

fn update(
    worker: &mut Worker,
    store: &Store,
    intents: &[Intent],
    state: &Delivery,
) -> Result<(), Error> {
    apply(
        worker.connection.as_mut().unwrap(),
        &store.client(),
        intents,
        SOURCES,
        state,
        &worker.schema,
        (&Cancellation::default(), Instant::now() + REPORT_DEADLINE),
    )
}

#[test]
fn a_record_that_cannot_be_decoded_keeps_its_old_row_while_the_batch_and_checkpoint_move_on() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    put(&store, 1, 10);
    worker
        .rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
        .unwrap();
    put(&store, 1, 20);
    put(&store, 2, 30);
    let snapshot = store.snapshot().unwrap();
    let state = snapshot.get::<DeliveryTable>(&[]).unwrap().unwrap();
    let intents = snapshot
        .scan::<IntentTable>(Bound::Unbounded, Bound::Unbounded, BATCH_SIZE)
        .unwrap();
    UNREADABLE_ID.store(1, Ordering::Release);
    let applied = update(&mut worker, &store, &intents, &state);
    UNREADABLE_ID.store(0, Ordering::Release);
    applied.unwrap();
    let connection = worker.connection.as_ref().unwrap();
    assert_eq!(checkpoint(connection).unwrap().order, state.order);
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*), sum(amount)::BIGINT FROM test_metrics",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            )
            .unwrap(),
        (2, 40)
    );
}

#[test]
fn native_rows_and_checkpoint_rollback_together_then_lost_ack_reconciles_on_reopen() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    put(&store, 1, 10);
    worker
        .rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
        .unwrap();
    let prior = checkpoint(worker.connection.as_ref().unwrap())
        .unwrap()
        .order;
    put(&store, 1, 20);
    put(&store, 2, 30);
    let snapshot = store.snapshot().unwrap();
    let state = snapshot.get::<DeliveryTable>(&[]).unwrap().unwrap();
    let intents = snapshot
        .scan::<IntentTable>(Bound::Unbounded, Bound::Unbounded, BATCH_SIZE)
        .unwrap();
    FAIL_ID.store(2, Ordering::Release);
    let failed = update(&mut worker, &store, &intents, &state);
    FAIL_ID.store(0, Ordering::Release);
    assert!(matches!(failed, Err(Error::Store(crate::Error::QueueFull))));
    let connection = worker.connection.as_ref().unwrap();
    assert_eq!(checkpoint(connection).unwrap().order, prior);
    assert_eq!(
        connection
            .query_row("SELECT sum(amount)::BIGINT FROM test_metrics", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        10
    );
    update(&mut worker, &store, &intents, &state).unwrap();
    assert_eq!(
        checkpoint(worker.connection.as_ref().unwrap())
            .unwrap()
            .order,
        state.order
    );
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<DeliveryTable>(&[])
            .unwrap()
            .unwrap()
            .applied,
        prior
    );
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .scan::<IntentTable>(Bound::Unbounded, Bound::Unbounded, BATCH_SIZE)
            .unwrap(),
        intents
    );
    drop(snapshot);
    worker.connection.take();
    worker.generation = None;
    worker
        .synchronize(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
        .unwrap();
    let active = store
        .snapshot()
        .unwrap()
        .get::<DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    assert_eq!(active.applied, state.order);
    assert_eq!(active.intents, 0);
    assert_eq!(
        worker
            .connection
            .as_ref()
            .unwrap()
            .query_row(
                "SELECT count(*), sum(amount)::BIGINT FROM test_metrics",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            )
            .unwrap(),
        (2, 50)
    );
}

#[test]
fn maintenance_rebuilds_when_only_the_latest_delete_intent_is_missing() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (root, store, _worker) = setup();
    let engine = Engine::start(store.client(), root.0.join("derived"), SOURCES).unwrap();
    put(&store, 1, 10);
    engine.rebuild().unwrap();
    assert_eq!(
        engine.report(queries()).unwrap()[0],
        vec![vec![Value::BigInt(10)]]
    );
    put(&store, 2, 20);
    remove(&store, 1);
    let generation = store
        .submit(|tx| {
            let mut state = tx.get::<DeliveryTable>(&[])?.unwrap();
            let intents = tx.scan::<IntentTable>(Bound::Unbounded, Bound::Unbounded, BATCH_SIZE)?;
            assert_eq!(intents.len(), 2);
            let last = intents
                .iter()
                .find(|intent| intent.order == state.order)
                .unwrap();
            assert!(last.delete);
            assert!(tx.delete::<IntentTable>(&IntentTable::primary_key(last))?);
            state.intents -= 1;
            state.bytes -= last.entry_bytes()?;
            tx.put::<DeliveryTable>(&state)?;
            Ok(state.generation)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!((0..8).any(|_| engine.maintain().unwrap() == crate::analytics::Maintenance::Complete));
    let state = store
        .snapshot()
        .unwrap()
        .get::<DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    assert_eq!(state.applied, state.order);
    assert_eq!(state.intents, 0);
    assert_eq!(
        engine.report(queries()).unwrap()[0],
        vec![vec![Value::BigInt(20)]]
    );
    assert!(state.generation > generation);
    engine.shutdown().unwrap();
    store.shutdown().unwrap();
}

#[test]
fn shutdown_cancels_active_derivation_before_join_and_settles_queued_receipts() {
    use std::{sync::mpsc, time::Duration};
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (root, store, worker) = setup();
    drop(worker);
    let engine = Engine::start(store.client(), root.0.join("derived"), SOURCES).unwrap();
    let (started, reached) = mpsc::channel();
    let (release, barrier) = mpsc::channel();
    *PAGE_BARRIER.lock().unwrap() = Some((started, barrier));
    let (reply, active) = mpsc::sync_channel(1);
    let cancellation = Cancellation::default();
    engine
        .send(crate::analytics::Command {
            request: crate::analytics::Request::Operation(Operation::Rebuild, Some(reply)),
            cancellation: cancellation.clone(),
            deadline: Instant::now() + REPORT_DEADLINE,
        })
        .unwrap();
    reached.recv_timeout(Duration::from_secs(20)).unwrap();
    let (reply, queued) = mpsc::sync_channel(1);
    engine
        .send(crate::analytics::Command {
            request: crate::analytics::Request::Maintain(reply),
            cancellation: Cancellation::default(),
            deadline: Instant::now() + REPORT_DEADLINE,
        })
        .unwrap();
    let gate = std::thread::spawn(move || {
        let state = cancellation.0.state.lock().unwrap();
        let (state, _) = cancellation
            .0
            .changed
            .wait_timeout_while(state, Duration::from_secs(3), |state| !state.cancelled)
            .unwrap();
        let cancelled = state.cancelled;
        drop(state);
        release.send(()).unwrap();
        cancelled
    });
    engine.shutdown().unwrap();
    assert!(
        gate.join().unwrap(),
        "shutdown waited for an uncancelled worker"
    );
    assert!(matches!(active.try_recv(), Ok(Err(Error::Cancelled))));
    assert!(matches!(
        queued.try_recv(),
        Err(mpsc::TryRecvError::Disconnected) | Ok(Err(Error::Closed | Error::Cancelled))
    ));
    store.shutdown().unwrap();
}

#[test]
fn analytics_queue_deadline_and_cancellation_bounds_leave_canonical_work_available() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (root, store, worker) = setup();
    drop(worker);
    let engine =
        crate::analytics::Engine::start(store.client(), root.0.join("derived"), SOURCES).unwrap();
    let (started, reached) = std::sync::mpsc::channel();
    let (release, barrier) = std::sync::mpsc::channel();
    *PAGE_BARRIER.lock().unwrap() = Some((started, barrier));
    let (reply, first) = std::sync::mpsc::sync_channel(1);
    engine
        .send(crate::analytics::Command {
            request: crate::analytics::Request::Operation(Operation::Rebuild, Some(reply)),
            cancellation: Cancellation::default(),
            deadline: Instant::now() + REPORT_DEADLINE,
        })
        .unwrap();
    reached
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    let captured = store
        .snapshot()
        .unwrap()
        .get::<DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    for _ in 0..254 {
        engine
            .send(crate::analytics::Command {
                request: crate::analytics::Request::Operation(
                    Operation::Fence(captured.clone()),
                    None,
                ),
                cancellation: Cancellation::default(),
                deadline: Instant::now() + REPORT_DEADLINE,
            })
            .unwrap();
    }
    let mut receipts = Vec::new();
    let mut cancellations = Vec::new();
    for expired in [false, true] {
        let (reply, receipt) = std::sync::mpsc::sync_channel(1);
        let cancellation = Cancellation::default();
        engine
            .send(crate::analytics::Command {
                request: crate::analytics::Request::Maintain(reply),
                cancellation: cancellation.clone(),
                deadline: Instant::now() + REPORT_DEADLINE,
            })
            .unwrap();
        if expired {
            assert!(matches!(cancellation.deadline(), Error::Deadline));
        } else {
            cancellation.cancel();
        }
        receipts.push(receipt);
        cancellations.push(cancellation);
    }
    assert!(matches!(engine.rebuild(), Err(Error::Busy)));
    engine.notify().unwrap();
    put(&store, 1, 10);
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<Facts>(&1_u64.to_be_bytes())
            .unwrap(),
        Some((1, 10))
    );
    release.send(()).unwrap();
    first
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap()
        .unwrap();
    assert!(matches!(
        receipts[0]
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap(),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        receipts[1]
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap(),
        Err(Error::Deadline)
    ));
    {
        let state = cancellations[1].0.state.lock().unwrap();
        assert_eq!(state.phase, crate::analytics::Phase::Queue);
        assert_eq!(state.source, None);
        assert!(state.reported);
        assert!(state.finished);
    }
    assert_eq!(
        engine.report(queries()).unwrap()[0],
        vec![vec![Value::BigInt(10)]]
    );
    engine.shutdown().unwrap();
}

#[test]
fn advisory_wakes_coalesce_without_starving_maintenance_or_losing_committed_rows() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (root, store, worker) = setup();
    drop(worker);
    put(&store, 1, 10);
    let engine =
        crate::analytics::Engine::start(store.client(), root.0.join("derived"), SOURCES).unwrap();
    let (started, reached) = std::sync::mpsc::channel();
    let (release, barrier) = std::sync::mpsc::channel();
    *PAGE_BARRIER.lock().unwrap() = Some((started, barrier));
    let (reply, first) = std::sync::mpsc::sync_channel(1);
    engine
        .send(crate::analytics::Command {
            request: crate::analytics::Request::Operation(Operation::Rebuild, Some(reply)),
            cancellation: Cancellation::default(),
            deadline: Instant::now() + REPORT_DEADLINE,
        })
        .unwrap();
    reached
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    for _ in 0..1024 {
        engine.notify().unwrap();
    }
    put(&store, 2, 20);
    let (reply, receipt) = std::sync::mpsc::sync_channel(1);
    let admitted = engine.send(crate::analytics::Command {
        request: crate::analytics::Request::Maintain(reply),
        cancellation: Cancellation::default(),
        deadline: Instant::now() + REPORT_DEADLINE,
    });
    release.send(()).unwrap();
    first
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap()
        .unwrap();
    admitted.unwrap();
    assert_eq!(
        receipt
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap()
            .unwrap(),
        crate::analytics::Maintenance::Complete
    );
    assert_eq!(
        engine.report(queries()).unwrap()[0],
        vec![vec![Value::BigInt(10)], vec![Value::BigInt(20)]]
    );
    engine.shutdown().unwrap();
}

#[test]
fn native_configuration_locks_selected_bounds_and_rejects_one_past() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    worker
        .execute(
            Operation::Rebuild,
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    let connection = worker.connection.as_ref().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT block_size FROM pragma_database_size()", [], |row| {
                row.get::<_, u64>(0)
            })
            .unwrap(),
        32 * 1024
    );
    for (setting, selected, overflow) in [
        ("wal_autocheckpoint", "2.0 MiB", "2097153B"),
        ("threads", "1", "2"),
        ("memory_limit", "256.0 MiB", "268435457B"),
        ("max_temp_directory_size", "256.0 MiB", "268435457B"),
        ("max_expression_depth", "1000", "1001"),
    ] {
        let query = format!("SELECT current_setting('{setting}')::VARCHAR");
        assert_eq!(
            connection
                .query_row(&query, [], |row| row.get::<_, String>(0))
                .unwrap(),
            selected
        );
        let error = connection
            .execute_batch(&format!("SET {setting} = '{overflow}'"))
            .map_err(Error::from)
            .unwrap_err();
        assert!(matches!(error, Error::Duck(_)));
        assert!(
            error.to_string().contains("configuration") && error.to_string().contains("locked")
        );
        assert_eq!(
            connection
                .query_row(&query, [], |row| row.get::<_, String>(0))
                .unwrap(),
            selected
        );
    }
    put(&store, 1, 10);
    assert_eq!(
        worker
            .execute(
                Operation::Report(worker.read_state().unwrap(), queries()),
                &Cancellation::default(),
                Instant::now() + REPORT_DEADLINE
            )
            .unwrap()[0],
        vec![vec![Value::BigInt(10)]]
    );
}

#[test]
fn cleanup_preserves_active_checkpoint_and_recovery_wals() {
    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    std::fs::create_dir(&derived).unwrap();
    let active = "generation-53535353535353535353535353535353-1-2.duckdb";
    let obsolete = "generation-53535353535353535353535353535353-1-1.duckdb";
    for base in [active, obsolete] {
        for suffix in ["", ".wal", ".wal.checkpoint", ".wal.recovery"] {
            std::fs::write(derived.join(format!("{base}{suffix}")), b"fixture").unwrap();
        }
    }
    cleanup(&derived, Some(active)).unwrap();
    for suffix in ["", ".wal", ".wal.checkpoint", ".wal.recovery"] {
        assert!(derived.join(format!("{active}{suffix}")).is_file());
        assert!(!derived.join(format!("{obsolete}{suffix}")).exists());
    }
    let foreign = derived.join("generation-53535353535353535353535353535353-1-2.duckdb.wal.other");
    std::fs::write(&foreign, b"foreign").unwrap();
    assert!(matches!(
        cleanup(&derived, Some(active)),
        Err(Error::Configuration)
    ));
    assert_eq!(std::fs::read(foreign).unwrap(), b"foreign");
    for suffix in ["", ".wal", ".wal.checkpoint", ".wal.recovery"] {
        assert!(derived.join(format!("{active}{suffix}")).is_file());
    }
}

#[test]
fn a_usage_build_stops_once_the_engine_is_told_to_stop() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (root, store, _worker) = setup();
    let engine = Engine::start(store.client(), root.0.join("derived"), SOURCES).unwrap();
    engine.rebuild().unwrap();
    let snapshot = store.snapshot().unwrap();
    let fence = crate::analytics::UsageStageFence {
        delivery: crate::analytics::UsageStageFence::capture_delivery(&snapshot, &store.client())
            .unwrap()
            .unwrap(),
        source_versions: snapshot.versions(&[Facts::NAME]).unwrap(),
        epoch: std::sync::Arc::new(Mutex::new(0)),
        expected_epoch: 0,
        price_epochs: std::sync::Arc::new(Mutex::new(std::collections::BTreeMap::new())),
    };
    let build = engine.begin_usage(fence).unwrap();
    let page = crate::analytics::UsageStagePage::default;
    engine.append_usage(&build, page()).unwrap();
    engine.shutdown_signal().stop();
    assert!(engine.append_usage(&build, page()).is_err());
}

#[test]
fn storage_pressure_keeps_current_usage_publication_but_fences_stale_data() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (root, store, _worker) = setup();
    put(&store, 1, 10);
    let engine = Engine::start(store.client(), root.0.join("derived"), SOURCES).unwrap();
    engine.rebuild().unwrap();
    let snapshot = store.snapshot().unwrap();
    let versions = snapshot.versions(&[Facts::NAME, Consent::NAME]).unwrap();
    let epoch = std::sync::Arc::new(Mutex::new(0));
    let fence = crate::analytics::UsageStageFence {
        delivery: crate::analytics::UsageStageFence::capture_delivery(&snapshot, &store.client())
            .unwrap()
            .unwrap(),
        source_versions: versions,
        epoch: epoch.clone(),
        expected_epoch: 0,
        price_epochs: std::sync::Arc::new(Mutex::new(std::collections::BTreeMap::new())),
    };
    drop(snapshot);
    let build = engine.begin_usage(fence).unwrap();
    engine.publish_usage(build).unwrap();
    let revision = engine.prepared_revision().unwrap().unwrap();
    let make = |revision: ycoding_schema::LosslessString| crate::analytics::UsagePresentation {
        summary: None,
        reports: vec![],
        revision,
        as_of: ycoding_schema::schema::NonNegativeInt::new(1).unwrap(),
        price_refs: vec![],
    };
    let cached = make(revision.clone());
    assert!(
        engine
            .request_presentation("cached".into(), false, move || Ok(cached.clone()))
            .unwrap()
            .is_none()
    );
    engine.prepare_presentations().unwrap();
    engine.0.storage_exhausted.store(true, Ordering::Release);
    assert_eq!(engine.prepared_revision().unwrap(), Some(revision.clone()));
    assert!(engine.usage_data().unwrap().is_some());
    assert!(
        engine
            .request_presentation("cached".into(), false, || unreachable!())
            .unwrap()
            .is_some()
    );
    let fresh = make(revision.clone());
    assert!(
        engine
            .request_presentation("fresh".into(), false, move || Ok(fresh.clone()))
            .unwrap()
            .is_none()
    );
    engine.prepare_presentations().unwrap();
    assert!(
        engine
            .request_presentation("fresh".into(), false, || unreachable!())
            .unwrap()
            .is_some()
    );
    assert!(!engine.usage_outdated().unwrap());
    put(&store, 2, 20);
    assert!(engine.usage_outdated().unwrap());
    assert_eq!(engine.usage_data().unwrap().unwrap().revision, revision);
    *epoch.lock().unwrap() = 1;
    engine.fail_usage().unwrap();
    assert!(matches!(
        engine.usage_data(),
        Err(Error::StorageBudgetExceeded)
    ));
    assert_eq!(engine.prepared_revision().unwrap(), Some(revision.clone()));
    assert!(
        engine
            .request_presentation("cached".into(), false, || unreachable!())
            .unwrap()
            .is_some()
    );
    remove(&store, 1);
    assert!(matches!(
        engine.usage_data(),
        Err(Error::StorageBudgetExceeded)
    ));
    assert!(matches!(
        engine.prepared_revision(),
        Err(Error::StorageBudgetExceeded)
    ));
    assert!(matches!(
        engine.request_presentation("cached".into(), false, || unreachable!()),
        Err(Error::StorageBudgetExceeded)
    ));
    assert_eq!(
        engine.prepared_revision_latest().unwrap(),
        Some(revision.clone())
    );
    assert_eq!(
        engine
            .read_presentation("cached")
            .unwrap()
            .unwrap()
            .revision,
        revision
    );
    store
        .submit(|tx| {
            tx.put::<Consent>(&false)?;
            privacy_changed(tx, Vec::new(), true)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(matches!(
        engine.usage_data_latest(),
        Err(Error::StorageBudgetExceeded)
    ));
    assert!(matches!(
        engine.prepared_revision_latest(),
        Err(Error::StorageBudgetExceeded)
    ));
    assert!(matches!(
        engine.read_presentation("cached"),
        Err(Error::StorageBudgetExceeded)
    ));
    engine.shutdown().unwrap();
    store.shutdown().unwrap();
}

#[test]
fn native_storage_budget_blocks_wal_and_spill_with_a_shared_root() {
    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    std::fs::create_dir(&derived).unwrap();
    let limit = 1024 * 1024;
    let name = "generation-53535353535353535353535353535353-1-1.duckdb";
    let connection = super::numeric::open(&derived, Some(name), limit).unwrap();
    let snapshot = super::numeric::open(&derived, None, limit).unwrap();
    connection
        .execute_batch("CREATE TABLE facts(payload VARCHAR)")
        .unwrap();
    connection
        .execute_batch("INSERT INTO facts SELECT md5(i::VARCHAR) FROM range(20000) t(i)")
        .unwrap();
    let wal = derived.join(format!("{name}.wal"));
    assert!(wal.metadata().unwrap().len() > limit / 2);
    let failure = connection
        .execute_batch("INSERT INTO facts SELECT md5(i::VARCHAR) FROM range(20000, 40000) t(i)");
    assert!(matches!(
        failure.map_err(Error::from),
        Err(Error::StorageBudgetExceeded)
    ));
    let failure = snapshot.execute_batch("SELECT sum(length(s))::BIGINT FROM (SELECT repeat(md5(i::VARCHAR), 64) AS s FROM range(1500000) t(i) ORDER BY hash(s))");
    assert!(matches!(
        failure.map_err(Error::from),
        Err(Error::StorageBudgetExceeded)
    ));
    drop(snapshot);
    assert!(wal.metadata().unwrap().len() + derived.join(name).metadata().unwrap().len() <= limit);
    drop(connection);
    let connection = super::numeric::open(&derived, Some(name), 4 * limit).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM facts", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        20000
    );
}

#[test]
fn native_storage_budget_keeps_committed_wal_when_checkpoint_has_no_headroom() {
    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    std::fs::create_dir(&derived).unwrap();
    let limit = 4 * 1024 * 1024;
    let name = "generation-53535353535353535353535353535353-1-2.duckdb";
    let connection = super::numeric::open(&derived, Some(name), limit).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE facts AS SELECT md5(i::VARCHAR) AS payload FROM range(20000) t(i)",
        )
        .unwrap();
    let wal = derived.join(format!("{name}.wal"));
    let database = derived.join(name);
    let occupied = wal.metadata().unwrap().len() + database.metadata().unwrap().len();
    let previous = derived.join("generation-53535353535353535353535353535353-1-1.duckdb");
    std::fs::File::create(&previous)
        .unwrap()
        .set_len(limit - occupied)
        .unwrap();
    assert!(matches!(
        connection.execute_batch("CHECKPOINT").map_err(Error::from),
        Err(Error::StorageBudgetExceeded)
    ));
    assert!(
        database.metadata().unwrap().len()
            + wal.metadata().unwrap().len()
            + previous.metadata().unwrap().len()
            <= limit
    );
    drop(connection);
    std::fs::remove_file(previous).unwrap();
    let connection = super::numeric::open(&derived, Some(name), limit).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM facts", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        20000
    );
    connection.execute_batch("CHECKPOINT").unwrap();
}

#[test]
fn native_storage_budget_counts_a_rewritten_block_once() {
    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    std::fs::create_dir(&derived).unwrap();
    let name = "generation-53535353535353535353535353535353-1-3.duckdb";
    let database = derived.join(name);
    let fill = "CREATE TABLE facts AS SELECT md5(i::VARCHAR) AS payload FROM range(400000) t(i)";
    let connection = super::numeric::open(&derived, Some(name), 256 * 1024 * 1024).unwrap();
    connection.execute_batch(fill).unwrap();
    connection
        .execute_batch("CREATE TABLE kept AS SELECT i FROM range(1000) t(i); CHECKPOINT")
        .unwrap();
    connection
        .execute_batch("DROP TABLE facts; CHECKPOINT")
        .unwrap();
    drop(connection);
    let occupied = database.metadata().unwrap().len();
    assert!(occupied > 6 * 1024 * 1024, "{occupied}");
    let limit = occupied + 4 * 1024 * 1024;
    let connection = super::numeric::open(&derived, Some(name), limit).unwrap();
    connection
        .execute_batch(fill)
        .and_then(|()| connection.execute_batch("CHECKPOINT"))
        .unwrap_or_else(|error| {
            panic!(
                "{error}: {} of {limit} bytes on disk",
                database.metadata().unwrap().len()
            )
        });
    assert!(database.metadata().unwrap().len() <= limit);
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM facts", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        400000
    );
}

#[cfg(unix)]
#[test]
fn native_storage_budget_rejects_a_wal_allocation_before_the_write() {
    use std::os::unix::fs::MetadataExt;

    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    std::fs::create_dir(&derived).unwrap();
    let name = "generation-53535353535353535353535353535353-1-1.duckdb";
    drop(super::numeric::open(&derived, Some(name), 1024 * 1024).unwrap());
    let size = derived.join(name).metadata().unwrap();
    let limit = size.len().max(size.blocks() * 512) + 1024;
    let db = super::numeric::open(&derived, Some(name), limit).unwrap();
    assert!(matches!(
        db.execute_batch("CREATE TABLE extra(i BIGINT)")
            .map_err(Error::from),
        Err(Error::StorageBudgetExceeded)
    ));
    let wal = derived.join(format!("{name}.wal"));
    assert!(wal.metadata().map_or(true, |file| file.blocks() == 0));
}

const ABORT_CHILD: &str = "YCODING_ANALYTICS_ABORT_CHILD";
const ABORT_ROOT: &str = "YCODING_ANALYTICS_ABORT_ROOT";
const ABORT_CASE: &str =
    "analytics::worker::tests::a_duckdb_abort_stops_analytics_only_until_the_service_restarts";
static UNSCANNABLE_AFTER: Mutex<Option<(PathBuf, u64)>> = Mutex::new(None);

fn wal_bytes(derived: &Path) -> u64 {
    std::fs::read_dir(derived).map_or(0, |entries| {
        entries
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|kind| kind == "wal"))
            .filter_map(|entry| entry.metadata().ok())
            .map(|metadata| metadata.len())
            .sum()
    })
}

fn scan_directory(path: &Path) -> std::io::Result<()> {
    std::fs::read_dir(path)?.try_for_each(|entry| entry.map(drop))
}

fn prepare_scan(root: &Path) -> std::fs::File {
    use std::os::unix::fs::DirBuilderExt;

    let directory = root.join("unscannable");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    scan_directory(&directory).unwrap();
    std::fs::File::open(directory).unwrap()
}

fn break_the_scan_after(written: impl FnOnce(&Path, u64) -> bool) {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let Ok(mut armed) = UNSCANNABLE_AFTER.try_lock() else {
        return;
    };
    let Some((derived, before)) = armed.as_ref() else {
        return;
    };
    if !written(derived, *before) {
        return;
    }
    let locked = derived.join("unscannable");
    let prepared = derived.with_file_name("unscannable");
    *armed = None;
    let block = std::fs::rename(prepared, &locked)
        .and_then(|()| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)));
    if let Err(error) = block {
        let _ = writeln!(std::io::stderr(), "WAL scan fault setup: {error}");
    }
}

extern "C" fn break_the_scan_after_a_wal_write(_: u64, _: u64, _: u8) {
    break_the_scan_after(|derived, before| wal_bytes(derived) > before);
}

extern "C" fn break_the_scan_after_an_operations_write(_: u64, _: u64, _: u8) {
    if std::thread::current().name() != Some("ycoding-analytics-operations") {
        return;
    }
    break_the_scan_after(|derived, _| {
        std::fs::metadata(derived.join("operations.duckdb.wal")).is_ok_and(|file| file.len() > 0)
    });
}

fn restore_scan(derived: &Path, directory: std::fs::File) {
    use std::os::unix::fs::PermissionsExt;

    let locked = derived.join("unscannable");
    let blocked = scan_directory(&locked);
    directory
        .set_permissions(std::fs::Permissions::from_mode(0o700))
        .unwrap();
    scan_directory(&locked).unwrap();
    assert_eq!(
        locked.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        blocked.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

fn closed_cleanly(store: Store, root: &Path) {
    assert_eq!(store.client().active_snapshots(), 0);
    store.shutdown().unwrap();
    redb::Database::builder()
        .set_repair_callback(redb::RepairSession::abort)
        .open(root.join("canonical.redb"))
        .unwrap();
}

fn abort_store(root: &Path, create: bool) -> Store {
    let path = root.join("canonical.redb");
    if create {
        let store = Store::initialize(path, sustained_options(), CATALOG, metadata()).unwrap();
        store
            .submit(|tx| {
                tx.put::<Consent>(&true)?;
                privacy_changed(tx, Vec::new(), false)
            })
            .unwrap()
            .wait()
            .unwrap();
        store
    } else {
        Store::open(path, sustained_options(), CATALOG).unwrap()
    }
}

fn abort_child(case: &str, root: &Path) {
    let derived = root.join("derived");
    let totals = |count: i64, sum: i64| vec![vec![vec![Value::BigInt(count), Value::BigInt(sum)]]];
    if case == "reopen" {
        let store = abort_store(root, false);
        let engine = Engine::start(store.client(), &derived, SOURCES).unwrap();
        assert_eq!(
            engine.report(vec![queries().remove(1)]).unwrap(),
            totals(3, 60)
        );
        engine.shutdown().unwrap();
        store.shutdown().unwrap();
        return;
    }
    let store = abort_store(root, true);
    put(&store, 1, 10);
    if case == "operations" {
        let directory = prepare_scan(root);
        super::numeric::STORAGE_OBSERVER.set(Some(break_the_scan_after_an_operations_write));
        *UNSCANNABLE_AFTER.lock().unwrap() = Some((derived.clone(), 0));
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
            .create(&derived)
            .unwrap();
        let _ledger =
            super::numeric::open(&derived, None, crate::analytics::STORAGE_BYTES).unwrap();
        let engine =
            Engine::start_with_operations(store.client(), &derived, SOURCES, "test", "test")
                .unwrap();
        let armed = Instant::now();
        let _ = engine.rebuild();
        while crate::analytics::stopped_reason().is_none() {
            assert!(
                armed.elapsed() < std::time::Duration::from_secs(20),
                "the operations thread never aborted"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(UNSCANNABLE_AFTER.lock().unwrap().is_none());
        restore_scan(&derived, directory);
        std::fs::remove_dir(derived.join("unscannable")).unwrap();
        let closing = Instant::now();
        engine.shutdown().unwrap();
        assert!(closing.elapsed() < std::time::Duration::from_secs(10));
        closed_cleanly(store, root);
        return;
    }
    if case == "closing" {
        let engine =
            Engine::start_with_operations(store.client(), &derived, SOURCES, "test", "test")
                .unwrap();
        engine.rebuild().unwrap();
        let opened = Instant::now();
        while !derived.join("operations.duckdb.wal").exists() {
            assert!(opened.elapsed() < std::time::Duration::from_secs(20));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        crate::analytics::operations::ABORT_WHILE_CLOSING.store(true, Ordering::Release);
        let closing = Instant::now();
        engine.shutdown().unwrap();
        assert!(closing.elapsed() < std::time::Duration::from_secs(10));
        closed_cleanly(store, root);
        return;
    }
    super::numeric::STORAGE_OBSERVER.set(Some(break_the_scan_after_a_wal_write));
    if case == "elsewhere" {
        std::fs::create_dir(&derived).unwrap();
        let name = "generation-53535353535353535353535353535353-1-1.duckdb";
        let db = super::numeric::open(&derived, Some(name), 64 * 1024 * 1024).unwrap();
        db.execute_batch("CREATE TABLE seen(i BIGINT)").unwrap();
        *UNSCANNABLE_AFTER.lock().unwrap() = Some((derived.clone(), wal_bytes(&derived)));
        let unreached = db.execute_batch("INSERT INTO seen VALUES (1)");
        panic!("an abort outside analytics threads did not end the process: {unreached:?}");
    }
    let engine = Engine::start(store.client(), &derived, SOURCES).unwrap();
    engine.rebuild().unwrap();
    engine.report(queries()).unwrap();
    assert!(crate::analytics::stopped_reason().is_none());
    let directory = prepare_scan(root);
    *UNSCANNABLE_AFTER.lock().unwrap() = Some((derived.clone(), wal_bytes(&derived)));
    put(&store, 2, 20);
    let during = engine.report(queries());
    assert!(
        UNSCANNABLE_AFTER.lock().unwrap().is_none(),
        "the storage observer never saw the WAL grow: {during:?}"
    );
    assert!(
        matches!(during, Err(Error::Deadline | Error::Unavailable)),
        "{during:?}"
    );
    assert!(
        crate::analytics::stopped_reason()
            .is_some_and(|reason| reason.starts_with("Usage figures stopped at ")),
        "the failed scan did not abort DuckDB: {during:?}"
    );
    restore_scan(&derived, directory);
    std::fs::remove_dir(derived.join("unscannable")).unwrap();
    put(&store, 3, 30);
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<Facts>(&3_u64.to_be_bytes())
            .unwrap(),
        Some((3, 30))
    );
    let asked = Instant::now();
    assert!(matches!(engine.report(queries()), Err(Error::Unavailable)));
    assert!(asked.elapsed() < std::time::Duration::from_secs(1));
    let handle = store.client().analytics().unwrap();
    assert!(matches!(
        handle.usage_data_latest(),
        Err(Error::Unavailable)
    ));
    assert!(matches!(
        handle.read_presentation("any"),
        Err(Error::Unavailable)
    ));
    let (done, finished) = std::sync::mpsc::channel();
    let other = derived.clone();
    std::thread::spawn(move || {
        let name = "generation-53535353535353535353535353535353-9-9.duckdb";
        let written = super::numeric::open(&other, Some(name), crate::analytics::STORAGE_BYTES)
            .and_then(|db| Ok(db.execute_batch("CREATE TABLE later(i BIGINT)")?));
        done.send(written.is_ok()).unwrap();
    });
    assert_eq!(
        finished.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true),
        "another database on the same ledger could not write"
    );
    let closing = Instant::now();
    assert!(engine.shutdown().is_err());
    assert!(closing.elapsed() < std::time::Duration::from_secs(10));
    closed_cleanly(store, root);
}

#[test]
fn a_duckdb_abort_stops_analytics_only_until_the_service_restarts() {
    if let Ok(case) = std::env::var(ABORT_CHILD) {
        abort_child(&case, Path::new(&std::env::var_os(ABORT_ROOT).unwrap()));
        std::process::exit(0);
    }
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let run = |case: &str, root: &Root| {
        child_output::status(
            std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(ABORT_CASE)
                .arg("--nocapture")
                .env(ABORT_CHILD, case)
                .env(ABORT_ROOT, &root.0),
            None,
        )
        .unwrap()
    };
    let fresh = |name: &str| {
        let root = Root(std::env::temp_dir().join(format!(
            "ycoding-analytics-abort-{name}-{}",
            std::process::id()
        )));
        std::fs::create_dir(&root.0).unwrap();
        root
    };
    let contained = fresh("contained");
    let status = run("abort", &contained);
    assert!(
        status.success(),
        "the analytics abort ended the process: {status:?}"
    );
    let status = run("reopen", &contained);
    assert!(
        status.success(),
        "analytics did not come back after a restart: {status:?}"
    );
    let operations = fresh("operations");
    let status = run("operations", &operations);
    assert!(
        status.success(),
        "an operations thread abort was not contained: {status:?}"
    );
    let closing = fresh("closing");
    let status = run("closing", &closing);
    assert!(
        status.success(),
        "an abort while closing was not contained: {status:?}"
    );
    let elsewhere = fresh("elsewhere");
    let directory = prepare_scan(&elsewhere.0);
    let status = run("elsewhere", &elsewhere);
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(6)
    );
    restore_scan(&elsewhere.0.join("derived"), directory);
}

const SUSTAINED_LIMIT: u64 = 8 * 1024 * 1024;
const SUSTAINED_ROWS: u64 = 24 * 512;
const CRASH_ROOT: &str = "YCODING_ANALYTICS_CHECKPOINT_CRASH_ROOT";
const SUSTAINED_CASE: &str =
    "analytics::worker::tests::sustained_worker_ingest_reclaims_and_reopens_after_checkpoint_crash";
static PEAK_APPARENT: AtomicU64 = AtomicU64::new(0);
static PEAK_ALLOCATED: AtomicU64 = AtomicU64::new(0);
static SPILL_WRITTEN: AtomicBool = AtomicBool::new(false);
static CRASH_CHECKPOINT: AtomicBool = AtomicBool::new(false);
static CRASH_ARMED: AtomicBool = AtomicBool::new(false);

struct Watched {
    client: crate::Client,
    inserts: usize,
    snapshots_at_insert: usize,
    pending: usize,
    peak_pending: usize,
}

static WATCHED: Mutex<Option<Watched>> = Mutex::new(None);

fn loaded(rows: usize) {
    if let Some(watched) = WATCHED.lock().unwrap().as_mut() {
        watched.pending += rows;
        watched.peak_pending = watched.peak_pending.max(watched.pending);
    }
}

pub(super) fn inserting() {
    if let Some(watched) = WATCHED.lock().unwrap().as_mut() {
        watched.inserts += 1;
        watched.pending -= 1;
        watched.snapshots_at_insert = watched
            .snapshots_at_insert
            .max(watched.client.active_snapshots());
    }
}

#[test]
fn a_rebuild_or_an_update_inserts_bounded_batches_without_holding_a_snapshot() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    for id in 1..=300 {
        put(&store, id, 10);
    }
    let run = |worker: &mut Worker, rebuild: bool| {
        *WATCHED.lock().unwrap() = Some(Watched {
            client: store.client(),
            inserts: 0,
            snapshots_at_insert: 0,
            pending: 0,
            peak_pending: 0,
        });
        if rebuild {
            worker
                .rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
                .unwrap();
        } else {
            worker
                .synchronize(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
                .unwrap();
        }
        let watched = WATCHED.lock().unwrap().take().unwrap();
        (
            watched.inserts,
            watched.snapshots_at_insert,
            watched.peak_pending,
        )
    };
    let rebuilt = run(&mut worker, true);
    for id in 1..=300 {
        put(&store, id, 20);
    }
    let total = |worker: &Worker| {
        let connection = worker.connection.as_ref().unwrap();
        let sum = connection
            .query_row("SELECT sum(amount)::BIGINT FROM test_metrics", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        (sum, checkpoint(connection).unwrap().order)
    };
    let before = total(&worker);
    FAIL_ID.store(200, Ordering::Release);
    let failed = worker.synchronize(&Cancellation::default(), Instant::now() + REPORT_DEADLINE);
    FAIL_ID.store(0, Ordering::Release);
    assert!(failed.is_err());
    assert_eq!(total(&worker), before);
    let updated = run(&mut worker, false);
    assert_eq!(
        (rebuilt, updated),
        ((300, 0, BATCH_SIZE), (300, 0, BATCH_SIZE))
    );
    assert_eq!(total(&worker).0, 6000);
}

pub(super) fn arm_checkpoint_crash(armed: bool) {
    if CRASH_CHECKPOINT.load(Ordering::Acquire) {
        CRASH_ARMED.store(armed, Ordering::Release);
    }
}

extern "C" fn observe_sustained_storage(apparent: u64, allocated: u64, write: u8) {
    PEAK_APPARENT.fetch_max(apparent, Ordering::Relaxed);
    PEAK_ALLOCATED.fetch_max(allocated, Ordering::Relaxed);
    if write == 2 {
        SPILL_WRITTEN.store(true, Ordering::Relaxed);
    }
    if write == 1 && CRASH_ARMED.swap(false, Ordering::AcqRel) {
        use std::io::{Read, Write};

        let _ = writeln!(
            std::io::stdout(),
            "checkpoint-write {} {}",
            PEAK_APPARENT.load(Ordering::Relaxed),
            PEAK_ALLOCATED.load(Ordering::Relaxed)
        );
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().read_exact(&mut [0]);
        std::process::abort();
    }
}

fn sustained_options() -> Options {
    Options {
        cache_bytes: 1024 * 1024,
        queue_capacity: 256,
        max_snapshots: 8,
    }
}

fn sustained_engine(root: &Path, store: &Store) -> Engine {
    Engine::start_with_budget(
        store.client(),
        &root.join("derived"),
        SOURCES,
        SUSTAINED_LIMIT,
    )
    .unwrap()
}

fn sustained_totals(engine: &Engine) -> ReportRows {
    engine.report(vec![queries().remove(1)]).unwrap()
}

fn sustained_generation(root: &Path, store: &Store) -> PathBuf {
    let state = store
        .snapshot()
        .unwrap()
        .get::<DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    root.join("derived").join(super::filename(&state))
}

fn assert_sustained_facts(store: &Store) {
    let snapshot = store.snapshot().unwrap();
    let facts = snapshot
        .scan::<Facts>(
            Bound::Unbounded,
            Bound::Unbounded,
            SUSTAINED_ROWS as usize + 1,
        )
        .unwrap();
    assert_eq!(
        facts,
        (1..=SUSTAINED_ROWS)
            .map(|id| (id, id as i64))
            .collect::<Vec<_>>()
    );
}

#[test]
fn sustained_worker_ingest_reclaims_and_reopens_after_checkpoint_crash() {
    use std::io::BufRead;
    use std::process::{Command, Stdio};

    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    super::numeric::STORAGE_OBSERVER.set(Some(observe_sustained_storage));
    if let Some(root) = std::env::var_os(CRASH_ROOT) {
        let root = PathBuf::from(root);
        let store = Store::open(root.join("canonical.redb"), sustained_options(), CATALOG).unwrap();
        let engine = sustained_engine(&root, &store);
        CRASH_CHECKPOINT.store(true, Ordering::Release);
        engine.rebuild().unwrap();
        panic!("checkpoint completed without reaching a database write");
    }

    let home = std::env::var_os("YCODING_ANALYTICS_STORAGE_FIXTURE")
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let root = Root(home.join(format!("sustained-worker-{}", std::process::id())));
    std::fs::create_dir(&root.0).unwrap();
    let canonical = root.0.join("canonical.redb");
    let store = Store::initialize(&canonical, sustained_options(), CATALOG, metadata()).unwrap();
    store
        .submit(|tx| tx.put::<Consent>(&true))
        .unwrap()
        .wait()
        .unwrap();
    let engine = sustained_engine(&root.0, &store);
    engine.rebuild().unwrap();
    for batch in 0..24_u64 {
        store
            .submit(move |tx| {
                for id in batch * 512 + 1..=(batch + 1) * 512 {
                    tx.put::<Facts>(&(id, id as i64))?;
                    record(
                        tx,
                        Change {
                            source: "test_metrics",
                            identity: id.to_be_bytes().to_vec(),
                            delete: false,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(
            sustained_totals(&engine)[0][0][0],
            Value::BigInt(((batch + 1) * 512) as i64)
        );
    }
    let expected = vec![vec![vec![
        Value::BigInt(SUSTAINED_ROWS as i64),
        Value::BigInt((SUSTAINED_ROWS * (SUSTAINED_ROWS + 1) / 2) as i64),
    ]]];
    assert_eq!(sustained_totals(&engine), expected);
    let prior = sustained_generation(&root.0, &store);
    assert!(matches!(
        engine.report(vec![Query {
            sql: "SELECT sum(length(s))::BIGINT FROM (SELECT repeat(md5(i::VARCHAR), 64) AS s FROM range(1500000) t(i) ORDER BY hash(s))",
            parameters: vec![],
            max_rows: 1,
        }]),
        Err(Error::StorageBudgetExceeded)
    ));
    assert!(SPILL_WRITTEN.load(Ordering::Relaxed));
    assert!(prior.exists());
    assert_sustained_facts(&store);
    engine.shutdown().unwrap();
    store.shutdown().unwrap();

    let store = Store::open(&canonical, sustained_options(), CATALOG).unwrap();
    assert_sustained_facts(&store);
    let engine = sustained_engine(&root.0, &store);
    assert_eq!(sustained_totals(&engine), expected);
    engine.rebuild().unwrap();
    assert!(!prior.exists());
    assert_eq!(sustained_totals(&engine), expected);
    engine.shutdown().unwrap();
    store.shutdown().unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", SUSTAINED_CASE, "--nocapture"])
        .env(CRASH_ROOT, &root.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let child_out = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let marker = std::io::BufReader::new(child_out)
            .lines()
            .map_while(Result::ok)
            .find(|line| line.starts_with("checkpoint-write "));
        let _ = send.send(marker);
    });
    let observed = receive.recv_timeout(std::time::Duration::from_secs(20));
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    reader.join().unwrap();
    let marker = observed
        .unwrap()
        .expect("child did not reach a database-block write inside CHECKPOINT");
    let sizes = marker
        .split_whitespace()
        .skip(1)
        .map(|size| size.parse::<u64>().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(sizes.len(), 2);
    PEAK_APPARENT.fetch_max(sizes[0], Ordering::Relaxed);
    PEAK_ALLOCATED.fetch_max(sizes[1], Ordering::Relaxed);

    let store = Store::open(&canonical, sustained_options(), CATALOG).unwrap();
    assert_sustained_facts(&store);
    let interrupted = sustained_generation(&root.0, &store);
    assert!(interrupted.with_extension("duckdb.wal").is_file());
    let derived = root.0.join("derived");
    let before_reclaim = super::numeric::storage_footprint(&derived);
    let engine = sustained_engine(&root.0, &store);
    assert_eq!(sustained_totals(&engine), expected);
    assert!(!interrupted.exists());
    let after_reclaim = super::numeric::storage_footprint(&derived);
    let active = sustained_generation(&root.0, &store);
    let mut generations = std::fs::read_dir(&derived)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(".duckdb"))
        .collect::<Vec<_>>();
    generations.sort();
    assert!(generations.first() == Some(&active));
    assert!(generations[1..].iter().all(|path| {
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&*active.file_name().unwrap().to_string_lossy())
    }));
    assert!(after_reclaim.0 <= SUSTAINED_LIMIT && after_reclaim.1 <= SUSTAINED_LIMIT);
    engine.shutdown().unwrap();
    store.shutdown().unwrap();

    let store = Store::open(&canonical, sustained_options(), CATALOG).unwrap();
    assert_sustained_facts(&store);
    let engine = sustained_engine(&root.0, &store);
    assert_eq!(sustained_totals(&engine), expected);
    engine.shutdown().unwrap();
    store.shutdown().unwrap();

    let apparent = PEAK_APPARENT.load(Ordering::Relaxed);
    let allocated = PEAK_ALLOCATED.load(Ordering::Relaxed);
    eprintln!(
        "analytics storage budget={SUSTAINED_LIMIT} peak_apparent={apparent} peak_allocated={allocated} child_at_checkpoint={sizes:?} before_reclaim={before_reclaim:?} after_reclaim={after_reclaim:?}"
    );
    assert!(apparent <= SUSTAINED_LIMIT && allocated <= SUSTAINED_LIMIT);
    super::numeric::STORAGE_OBSERVER.set(None);
}

#[test]
fn analytics_root_lease_fences_other_owners() {
    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    let owner = super::lock_root(&derived).unwrap();
    assert!(matches!(super::lock_root(&derived), Err(Error::Busy)));
    drop(owner);
    assert!(super::lock_root(&derived).is_ok());
}

#[test]
fn native_storage_budget_serializes_growth_in_two_open_generations() {
    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    std::fs::create_dir(&derived).unwrap();
    let limit = 1024 * 1024;
    let barrier = std::sync::Barrier::new(2);
    let settled = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let write = |generation| {
            let name = format!("generation-53535353535353535353535353535353-1-{generation}.duckdb");
            let connection =
                super::numeric::open(&derived, Some(&name), limit).and_then(|connection| {
                    connection.execute_batch("CREATE TABLE facts(payload VARCHAR)")?;
                    Ok(connection)
                });
            barrier.wait();
            let result = connection.as_ref().ok().map(|connection| {
                connection
                    .execute_batch(
                        "INSERT INTO facts SELECT md5(i::VARCHAR) FROM range(20000) t(i)",
                    )
                    .map_err(Error::from)
            });
            settled.wait();
            result.unwrap_or_else(|| Err(connection.err().unwrap()))
        };
        let first = scope.spawn(move || write(1));
        let second = scope.spawn(move || write(2));
        let results = [first.join().unwrap(), second.join().unwrap()];
        assert!(
            results
                .iter()
                .all(|result| matches!(result, Ok(()) | Err(Error::StorageBudgetExceeded)))
        );
        assert!(
            results
                .iter()
                .any(|result| matches!(result, Err(Error::StorageBudgetExceeded)))
        );
    });
    let bytes: u64 = std::fs::read_dir(&derived)
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap())
        .filter(|item| item.is_file())
        .map(|item| item.len())
        .sum();
    assert!(bytes <= limit);
}

#[test]
fn reconstruction_discards_the_superseded_generation_and_an_interrupted_candidate() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    let limit = 4 * 1024 * 1024;
    worker.storage_bytes = limit;
    put(&store, 1, 42);
    let rebuild = |worker: &mut Worker| {
        worker.rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
    };
    let derived_bytes = |worker: &Worker| -> u64 {
        std::fs::read_dir(&worker.root)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap())
            .filter(|item| item.is_file())
            .map(|item| item.len())
            .sum()
    };
    let original = rebuild(&mut worker).unwrap();
    worker.connection.take();
    let superseded = worker.root.join(super::filename(&original));
    std::fs::OpenOptions::new()
        .write(true)
        .open(&superseded)
        .unwrap()
        .set_len(limit - 4096)
        .unwrap();
    put(&store, 2, 43);
    let replaced = rebuild(&mut worker).unwrap();
    assert!(replaced.valid && !replaced.rebuilding);
    assert!(replaced.generation > original.generation);
    assert!(!superseded.exists());
    assert!(derived_bytes(&worker) <= limit);
    let sum = |worker: &Worker| {
        worker
            .connection
            .as_ref()
            .unwrap()
            .query_row("SELECT sum(amount)::BIGINT FROM test_metrics", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(sum(&worker), 85);

    worker.connection.take();
    worker.storage_bytes = 1;
    put(&store, 3, 44);
    assert!(matches!(
        rebuild(&mut worker),
        Err(Error::StorageBudgetExceeded)
    ));
    let interrupted = worker.read_state().unwrap();
    assert!(interrupted.rebuilding);
    assert!(interrupted.generation > replaced.generation);
    let candidate = worker.root.join(super::filename(&interrupted));
    std::fs::write(&candidate, b"interrupted generation").unwrap();
    worker.storage_bytes = limit;
    remove(&store, 2);
    let rebuilt = rebuild(&mut worker).unwrap();
    assert!(rebuilt.valid && !rebuilt.rebuilding);
    assert!(rebuilt.generation > interrupted.generation);
    assert!(!candidate.exists());
    assert!(!worker.root.join(super::filename(&replaced)).exists());
    assert!(derived_bytes(&worker) <= limit);
    assert_eq!(sum(&worker), 86);
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<Facts>(&3_u64.to_be_bytes())
            .unwrap(),
        Some((3, 44))
    );
}

fn remove(store: &Store, id: u64) {
    store
        .submit(move |tx| {
            tx.delete::<Facts>(&id.to_be_bytes())?;
            record(
                tx,
                Change {
                    source: "test_metrics",
                    identity: id.to_be_bytes().to_vec(),
                    delete: true,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[test]
fn rows_deleted_while_a_rebuild_runs_do_not_restart_it_and_never_return() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    let rows = BATCH_SIZE as u64 * 3;
    for id in 1..=rows {
        put(&store, id, id as i64);
    }
    let deadline = || Instant::now() + REPORT_DEADLINE;
    assert!(
        worker
            .rebuild_slice(&Cancellation::default(), deadline(), Instant::now())
            .unwrap()
            .is_none()
    );
    let generation = worker.read_state().unwrap().generation;
    for id in [1, rows] {
        store
            .submit(move |tx| {
                tx.delete::<Facts>(&id.to_be_bytes())?;
                record(
                    tx,
                    Change {
                        source: "test_metrics",
                        identity: id.to_be_bytes().to_vec(),
                        delete: true,
                    },
                )?;
                crate::analytics::rows_deleted(tx)
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    assert!(worker.read_state().unwrap().valid);
    while worker
        .rebuild_slice(&Cancellation::default(), deadline(), Instant::now())
        .unwrap()
        .is_none()
    {}
    let state = worker.read_state().unwrap();
    assert_eq!(state.generation, generation);
    assert!(state.valid && !state.pending_purge() && state.owes_compaction());
    let report = worker
        .execute(
            Operation::Report(
                state,
                vec![Query {
                    sql: "SELECT count(*), min(amount), max(amount) FROM test_metrics",
                    parameters: Vec::new(),
                    max_rows: 1,
                }],
            ),
            &Cancellation::default(),
            deadline(),
        )
        .unwrap();
    let rows = rows as i64;
    assert_eq!(
        report,
        vec![vec![vec![
            Value::BigInt(rows - 2),
            Value::BigInt(2),
            Value::BigInt(rows - 1),
        ]]]
    );
}

#[test]
fn rows_deleted_from_a_ready_mirror_block_no_report_and_one_compaction_drops_their_file() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    for id in 1..=3 {
        put(&store, id, id as i64);
    }
    let deadline = || Instant::now() + REPORT_DEADLINE;
    let before = worker
        .rebuild(&Cancellation::default(), deadline())
        .unwrap();
    let old = worker.root.join(filename(&before));
    let delete = |id: u64| {
        store
            .submit(move |tx| {
                tx.delete::<Facts>(&id.to_be_bytes())?;
                record(
                    tx,
                    Change {
                        source: "test_metrics",
                        identity: id.to_be_bytes().to_vec(),
                        delete: true,
                    },
                )?;
                crate::analytics::rows_deleted(tx)
            })
            .unwrap()
            .wait()
            .unwrap();
    };
    delete(1);
    let owed = worker.read_state().unwrap();
    assert!(!owed.pending_purge() && owed.owes_compaction());
    let count = vec![Query {
        sql: "SELECT count(*) FROM test_metrics",
        parameters: Vec::new(),
        max_rows: 1,
    }];
    assert_eq!(
        worker
            .execute(
                Operation::Report(owed, count),
                &Cancellation::default(),
                deadline()
            )
            .unwrap(),
        vec![vec![vec![Value::BigInt(2)]]]
    );
    assert!(old.exists());
    let maintain = |worker: &mut Worker| {
        worker
            .maintain(
                &Cancellation::default(),
                Instant::now() + crate::analytics::MAINTENANCE_DEADLINE,
            )
            .unwrap()
    };
    while maintain(&mut worker) == crate::analytics::Maintenance::Pending {}
    let compacted = worker.read_state().unwrap();
    assert!(!compacted.owes_compaction() && !compacted.pending_purge());
    assert!(compacted.generation > before.generation);
    assert!(!old.exists());
    delete(2);
    assert_eq!(
        maintain(&mut worker),
        crate::analytics::Maintenance::Complete
    );
    let later = worker.read_state().unwrap();
    assert!(later.owes_compaction() && !later.pending_purge());
    assert_eq!(later.generation, compacted.generation);
    worker.compacted = None;
    while maintain(&mut worker) == crate::analytics::Maintenance::Pending {}
    let swept = worker.read_state().unwrap();
    assert!(!swept.owes_compaction() && swept.generation > later.generation);
}

#[test]
fn capacity_failed_reconstruction_restarts_only_after_a_change_that_can_shrink_it() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    for id in 1..=3 {
        put(&store, id, id as i64);
    }
    let rebuild = |worker: &mut Worker| {
        worker.rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
    };
    worker.storage_bytes = 1;
    assert!(matches!(
        rebuild(&mut worker),
        Err(Error::StorageBudgetExceeded)
    ));
    let failed = worker.read_state().unwrap();
    assert!(failed.rebuilding);
    let rows = SOURCE_ROWS.load(Ordering::Relaxed);
    put(&store, 4, 4);
    for _ in 0..3 {
        assert!(matches!(
            rebuild(&mut worker),
            Err(Error::StorageBudgetExceeded)
        ));
    }
    let parked = worker.read_state().unwrap();
    assert!(parked.rebuilding);
    assert_eq!(parked.generation, failed.generation);
    assert_eq!(SOURCE_ROWS.load(Ordering::Relaxed), rows);

    worker.storage_bytes = 4 * 1024 * 1024;
    remove(&store, 4);
    let rebuilt = rebuild(&mut worker).unwrap();
    assert!(rebuilt.valid && !rebuilt.rebuilding);
    assert!(rebuilt.generation > failed.generation);
    assert_eq!(
        worker
            .connection
            .as_ref()
            .unwrap()
            .query_row("SELECT sum(amount)::BIGINT FROM test_metrics", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        6
    );
}

#[test]
fn cleanup_removes_only_owned_non_kept_generations_and_never_foreign_entries() {
    let (root, _store, _worker) = setup();
    let derived = root.0.join("derived");
    std::fs::create_dir_all(derived.join("spill")).unwrap();
    std::fs::write(derived.join("spill/block"), "spill").unwrap();
    let kept = "generation-53535353535353535353535353535353-1-2.duckdb";
    for name in [
        kept,
        "generation-53535353535353535353535353535353-1-2.duckdb.wal",
        "generation-53535353535353535353535353535353-1-1.duckdb",
        "generation-53535353535353535353535353535353-1-1.duckdb.wal",
    ] {
        std::fs::write(derived.join(name), name).unwrap();
    }
    cleanup(&derived, Some(kept)).unwrap();
    let mut entries = std::fs::read_dir(&derived)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    entries.sort();
    assert_eq!(
        entries,
        [
            kept,
            "generation-53535353535353535353535353535353-1-2.duckdb.wal",
            "spill"
        ]
        .map(String::from)
    );
    assert_eq!(
        std::fs::read_to_string(derived.join("spill/block")).unwrap(),
        "spill"
    );

    std::fs::write(
        derived.join("generation-53535353535353535353535353535353-1-1.duckdb"),
        "stale",
    )
    .unwrap();
    std::fs::write(derived.join("foreign.log"), "foreign").unwrap();
    assert!(matches!(
        cleanup(&derived, Some(kept)),
        Err(Error::Configuration)
    ));
    assert_eq!(
        std::fs::read_to_string(derived.join("foreign.log")).unwrap(),
        "foreign"
    );
    for name in [
        kept,
        "generation-53535353535353535353535353535353-1-2.duckdb.wal",
        "generation-53535353535353535353535353535353-1-1.duckdb",
    ] {
        assert!(derived.join(name).is_file(), "{name}");
    }
}

#[test]
fn a_fence_releases_only_while_reports_are_admissible() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    put(&store, 1, 10);
    let fence = |worker: &mut Worker, captured: &Delivery| {
        worker.execute(
            Operation::Fence(captured.clone()),
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
    };
    let captured = worker.read_state().unwrap();
    assert_eq!(fence(&mut worker, &captured).unwrap(), ReportRows::new());
    put(&store, 2, 20);
    assert!(fence(&mut worker, &captured).is_ok());
    let foreign = worker.root.join("foreign-file");
    std::fs::write(&foreign, b"not an owned generation").unwrap();
    assert!(matches!(
        fence(&mut worker, &captured),
        Err(Error::Configuration)
    ));
    std::fs::remove_file(&foreign).unwrap();
    assert!(fence(&mut worker, &captured).is_ok());
    store
        .submit(|tx| {
            tx.put::<Consent>(&false)?;
            privacy_changed(tx, Vec::new(), true)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(matches!(fence(&mut worker, &captured), Err(Error::Privacy)));
}

#[test]
fn completed_read_rechecks_canonical_consent_before_releasing_rows() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    put(&store, 1, 10);
    let captured = worker
        .rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
        .unwrap();
    let client = store.client();
    worker.before_release = Some(Box::new(move || {
        client
            .submit(|tx| {
                tx.put::<Consent>(&false)?;
                privacy_changed(tx, Vec::new(), true)
            })
            .unwrap()
            .wait()
            .unwrap();
    }));
    let result = worker.execute(
        Operation::Report(captured, queries()),
        &Cancellation::default(),
        Instant::now() + REPORT_DEADLINE,
    );
    assert!(matches!(result, Err(Error::Privacy)));
    assert_eq!(
        store.snapshot().unwrap().get::<Consent>(&[]).unwrap(),
        Some(false)
    );
    assert!(worker.read_state().unwrap().pending_purge());
    while worker
        .maintain(
            &Cancellation::default(),
            Instant::now() + crate::analytics::MAINTENANCE_DEADLINE,
        )
        .unwrap()
        == crate::analytics::Maintenance::Pending
    {}
    assert!(!worker.read_state().unwrap().pending_purge());
}

#[test]
fn rows_totals_and_pagination_share_read_view_without_cross_request_snapshot_claim() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    put(&store, 1, 10);
    let captured = worker
        .rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
        .unwrap();
    let client = store.client();
    worker.before_release = Some(Box::new(move || {
        client
            .submit(|tx| {
                tx.put::<Facts>(&(1, 99))?;
                record(
                    tx,
                    Change {
                        source: "test_metrics",
                        identity: 1_u64.to_be_bytes().to_vec(),
                        delete: false,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }));
    let rows = worker
        .execute(
            Operation::Report(captured, queries()),
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    assert_eq!(
        rows,
        vec![
            vec![vec![Value::BigInt(10)]],
            vec![vec![Value::BigInt(1), Value::BigInt(10)]]
        ]
    );
    let captured = worker.read_state().unwrap();
    let rows = worker
        .execute(
            Operation::Report(captured, queries()),
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    assert_eq!(
        rows,
        vec![
            vec![vec![Value::BigInt(99)]],
            vec![vec![Value::BigInt(1), Value::BigInt(99)]]
        ]
    );
}

fn snapshot_queries() -> Vec<Query> {
    vec![Query {
        sql: "SELECT count(*), coalesce(sum(amount), 0)::BIGINT FROM report_test_metrics",
        parameters: Vec::new(),
        max_rows: 1,
    }]
}

#[test]
fn multiword_450_groups_eleven_aggregates() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, _store, mut worker) = setup();
    worker
        .execute(
            Operation::Rebuild,
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    let connection = worker.connection.as_ref().unwrap();
    let expressions = (1..=11)
        .map(|column| {
            format!(
                "decimal_sum(decimal_from_double(CASE WHEN term=0 THEN 9007199254740992::DOUBLE ELSE (g+{column})::DOUBLE END))"
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT g,{expressions} FROM range(450) groups(g) CROSS JOIN range(2) terms(term) GROUP BY g ORDER BY g"
    );
    let mut statement = connection.prepare(&sql).unwrap();
    let mut rows = statement.query([]).unwrap();
    let mut count = 0_i64;
    while let Some(row) = rows.next().unwrap() {
        assert_eq!(row.get::<_, i64>(0).unwrap(), count);
        for column in 1..=11 {
            let actual = row.get::<_, Vec<u8>>(column).unwrap();
            let expected = crate::Decimal::from_i64(9_007_199_254_740_992 + count + column as i64);
            assert_eq!(crate::Decimal::from_bytes(&actual).unwrap(), expected);
        }
        count += 1;
    }
    assert_eq!(count, 450);
}

#[test]
fn state_lifecycle_preserves_source_target_and_nulls() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, _store, mut worker) = setup();
    worker
        .execute(
            Operation::Rebuild,
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    crate::analytics::numeric::proof::lifecycle(worker.connection.as_ref().unwrap());
}

#[test]
fn buffer_manager_accounts_state_and_scratch() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, _store, mut worker) = setup();
    worker
        .execute(
            Operation::Rebuild,
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    let connection = worker.connection.as_ref().unwrap();
    crate::analytics::numeric::proof::accounting(connection);
    let cancellation = Cancellation::default();
    cancellation.attach(connection);
    let _deadline = super::DeadlineGuard::start(
        cancellation,
        Instant::now() + std::time::Duration::from_secs(120),
    )
    .unwrap();
    crate::analytics::numeric::proof::spill(connection);
}

#[test]
fn budget_rejection_keeps_old_state_and_releases_reservations() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, _store, mut worker) = setup();
    worker
        .execute(
            Operation::Rebuild,
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    crate::analytics::numeric::proof::budget(worker.connection.as_ref().unwrap());
}

#[test]
fn aggregate_errors_interrupt_and_shutdown_release_states() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let owner = std::thread::spawn(|| {
        let (_root, _store, mut worker) = setup();
        worker
            .execute(
                Operation::Rebuild,
                &Cancellation::default(),
                Instant::now() + REPORT_DEADLINE,
            )
            .unwrap();
        crate::analytics::numeric::proof::errors(worker.connection.as_ref().unwrap());
        drop(worker);
    });
    owner.join().unwrap();
}

#[test]
fn native_decimal_full_range_and_error_recovery() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, _store, mut worker) = setup();
    worker
        .execute(
            Operation::Rebuild,
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    let connection = worker.connection.as_ref().unwrap();
    let mut maximum = vec![2];
    maximum.extend((65_526_u64 ^ (1_u64 << 63)).to_be_bytes());
    maximum.extend(std::iter::repeat_n(10, 65_526));
    maximum.push(0);
    assert_eq!(maximum.len(), 65_536);
    let actual: Vec<u8> = connection
        .query_row(
            "SELECT decimal_sum(CAST(? AS ycoding_decimal))",
            [&maximum],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(actual, maximum);
    let mut negative = maximum.clone();
    negative[0] = 0;
    for byte in &mut negative[1..] {
        *byte ^= 255;
    }
    let zero: Vec<u8> = connection
        .query_row(
            "SELECT decimal_sum(amount) FROM (VALUES(CAST(? AS ycoding_decimal)),(CAST(? AS ycoding_decimal))) t(amount)",
            duckdb::params![&maximum,&negative],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(zero, vec![1]);
    assert!(connection
        .query_row::<Vec<u8>,_,_>(
            "SELECT decimal_sum(amount) FROM (VALUES(CAST(? AS ycoding_decimal)),(decimal_from_double(2))) t(amount)",
            [&maximum],
            |row| row.get(0),
        )
        .is_err());
    for malformed in [
        vec![],
        vec![3],
        vec![1, 0],
        vec![2, 128, 0, 0, 0, 0, 0, 0, 1, 1, 0],
    ] {
        assert!(
            connection
                .query_row::<Vec<u8>, _, _>(
                    "SELECT decimal_sum(CAST(? AS ycoding_decimal))",
                    [malformed],
                    |row| row.get(0),
                )
                .is_err()
        );
    }
    assert!(
        connection
            .query_row::<f64, _, _>(
                "SELECT sqlite_sum(value) FROM (VALUES(?),(?)) t(value)",
                [f64::MAX, f64::MAX],
                |row| row.get(0),
            )
            .is_err()
    );
    let recovered: f64 = connection
        .query_row("SELECT sqlite_sum(1.0::DOUBLE)", [], |row| row.get(0))
        .unwrap();
    assert_eq!(recovered, 1.0);
}

#[test]
fn native_decimal_query_shapes_preserve_signed_values_and_null_groups() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, _store, mut worker) = setup();
    worker
        .execute(
            Operation::Rebuild,
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        )
        .unwrap();
    let connection = worker.connection.as_ref().unwrap();
    let data = "(VALUES (0,0,NULL::DOUBLE),(0,1,NULL::DOUBLE),(1,0,9007199254740992::DOUBLE),(1,1,1::DOUBLE),(1,2,-9007199254740992::DOUBLE),(2,0,-4::DOUBLE),(2,1,1.5::DOUBLE),(3,0,0::DOUBLE)) t(g,ordinal,amount)";
    for aggregate in [
        "decimal_sum(decimal_from_double(amount))",
        "decimal_sum(decimal_from_double(amount) ORDER BY ordinal)",
        "decimal_sum(DISTINCT decimal_from_double(amount))",
    ] {
        let sql = format!("SELECT g,{aggregate} FROM {data} GROUP BY g ORDER BY g");
        let actual = connection
            .prepare(&sql)
            .unwrap()
            .query_map([], |row| row.get::<_, Option<Vec<u8>>>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let expected = [None, Some(1.0), Some(-2.5), Some(0.0)]
            .map(|value| value.map(|value| crate::Decimal::from_f64(value).unwrap()));
        assert_eq!(
            actual
                .iter()
                .map(|value| value
                    .as_ref()
                    .map(|bytes| crate::Decimal::from_bytes(bytes).unwrap()))
                .collect::<Vec<_>>(),
            expected
        );
    }
    let actual: Vec<u8> = connection
        .query_row(
            &format!("SELECT decimal_sum(decimal_from_double(amount)) FROM {data}"),
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        crate::Decimal::from_bytes(&actual).unwrap(),
        crate::Decimal::from_f64(-1.5).unwrap()
    );
    let window = connection
        .prepare(&format!(
            "SELECT decimal_sum(decimal_from_double(amount)) OVER(PARTITION BY g ORDER BY ordinal ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM {data} ORDER BY g,ordinal"
        ))
        .unwrap()
        .query_map([], |row| row.get::<_, Option<Vec<u8>>>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let expected = [
        None,
        None,
        Some(9_007_199_254_740_992_i64),
        Some(9_007_199_254_740_993),
        Some(1),
        Some(-4),
        None,
        Some(0),
    ];
    for (index, (actual, expected)) in window.iter().zip(expected).enumerate() {
        if index == 6 {
            assert_eq!(
                crate::Decimal::from_bytes(actual.as_ref().unwrap()).unwrap(),
                crate::Decimal::from_f64(-2.5).unwrap()
            );
        } else {
            assert_eq!(
                actual
                    .as_ref()
                    .map(|bytes| crate::Decimal::from_bytes(bytes).unwrap()),
                expected.map(crate::Decimal::from_i64)
            );
        }
    }
    assert_eq!(window.len(), expected.len());
}

#[test]
fn cancelled_snapshot_staging_is_not_cached_and_next_report_is_complete() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    put(&store, 1, 10);
    put(&store, 2, 20);
    let captured = worker.read_state().unwrap();
    let (started, reached) = std::sync::mpsc::channel();
    let (release, barrier) = std::sync::mpsc::channel();
    *PAGE_BARRIER.lock().unwrap() = Some((started, barrier));
    let cancellation = Cancellation::default();
    let snapshot = store.snapshot().unwrap();
    let canceller = {
        let cancellation = cancellation.clone();
        std::thread::spawn(move || {
            reached
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
            cancellation.cancel();
            release.send(()).unwrap();
        })
    };
    assert!(matches!(
        worker.snapshot_report(
            captured.clone(),
            snapshot,
            &["test_metrics"],
            snapshot_queries(),
            &cancellation,
            Instant::now() + REPORT_DEADLINE,
        ),
        Err(Error::Cancelled)
    ));
    canceller.join().unwrap();
    assert!(worker.staged.is_none());
    SOURCE_ROWS.store(0, Ordering::Relaxed);
    let snapshot = store.snapshot().unwrap();
    let captured = snapshot.get::<DeliveryTable>(&[]).unwrap().unwrap();
    assert_eq!(
        worker
            .snapshot_report(
                captured.clone(),
                snapshot,
                &["test_metrics"],
                snapshot_queries(),
                &Cancellation::default(),
                Instant::now() + REPORT_DEADLINE,
            )
            .unwrap(),
        vec![vec![vec![Value::BigInt(2), Value::BigInt(30)]]]
    );
    assert_eq!(SOURCE_ROWS.load(Ordering::Relaxed), 2);
    assert!(worker.staged.is_some());
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        worker
            .snapshot_report(
                captured.clone(),
                snapshot,
                &["test_metrics"],
                snapshot_queries(),
                &Cancellation::default(),
                Instant::now() + REPORT_DEADLINE,
            )
            .unwrap(),
        vec![vec![vec![Value::BigInt(2), Value::BigInt(30)]]]
    );
    assert_eq!(SOURCE_ROWS.load(Ordering::Relaxed), 2);
    store
        .submit(|tx| {
            tx.put::<Consent>(&false)?;
            privacy_changed(tx, Vec::new(), true)
        })
        .unwrap()
        .wait()
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    assert!(matches!(
        worker.snapshot_report(
            captured,
            snapshot,
            &["test_metrics"],
            snapshot_queries(),
            &Cancellation::default(),
            Instant::now() + REPORT_DEADLINE,
        ),
        Err(Error::Privacy)
    ));
    assert!(worker.staged.is_none());
}

#[test]
fn stage_accepts_signed_aligned_buckets_and_rejects_invalid_spans_or_alignment() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    worker
        .rebuild(&Cancellation::default(), Instant::now() + REPORT_DEADLINE)
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    let fence = crate::analytics::UsageStageFence {
        delivery: snapshot.get::<DeliveryTable>(&[]).unwrap().unwrap(),
        source_versions: snapshot.versions(&[Facts::NAME, Consent::NAME]).unwrap(),
        epoch: std::sync::Arc::new(Mutex::new(0)),
        expected_epoch: 0,
        price_epochs: std::sync::Arc::new(Mutex::new(std::collections::BTreeMap::new())),
    };
    for (family, span, bucket, accepted) in [
        ("backend", 1, i64::MIN, true),
        ("session", 1, i64::MAX, true),
        ("backend", 60_000, -60_000, true),
        ("session", 900_000, -900_000, true),
        ("backend", 1, 0, true),
        ("session", 60_000, 60_000, true),
        ("backend", 900_000, 900_000, true),
        ("backend", 60_000, -1, false),
        ("session", 900_000, -900_001, false),
        ("backend", 60_000, 1, false),
        ("session", 900_000, i64::MIN, false),
        ("backend", 0, 0, false),
        ("session", i64::MIN, i64::MIN, false),
        ("backend", 2, 0, false),
        ("unknown", 1, -1, false),
    ] {
        let mut stage = crate::analytics::usage::Stage::default();
        let build = stage.begin(fence.clone()).unwrap();
        let result = stage.append(
            build,
            crate::analytics::UsageStagePage {
                buckets: vec![(family.into(), span, "ses_synthetic".into(), bucket)],
                ..crate::analytics::UsageStagePage::default()
            },
        );
        assert_eq!(result.is_ok(), accepted, "{family}/{span}/{bucket}");
    }
}

#[test]
fn staged_snapshot_reads_exclude_admission_and_survive_delivery_only_writes() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (_root, store, mut worker) = setup();
    put(&store, 1, 10);
    put(&store, 2, 20);
    SOURCE_ROWS.store(0, Ordering::Relaxed);
    let snapshot = store.snapshot().unwrap();
    let captured = snapshot.get::<DeliveryTable>(&[]).unwrap().unwrap();
    assert_eq!(
        worker
            .snapshot_report(
                captured.clone(),
                snapshot,
                &["test_metrics"],
                snapshot_queries(),
                &Cancellation::default(),
                Instant::now() + REPORT_DEADLINE,
            )
            .unwrap(),
        vec![vec![vec![Value::BigInt(2), Value::BigInt(30)]]]
    );
    assert_eq!(SOURCE_ROWS.load(Ordering::Relaxed), 2);
    assert_eq!(
        worker.staged.as_ref().unwrap().reads,
        std::collections::BTreeSet::from(["test_consent", "test_facts"])
    );
    store
        .submit(move |tx| {
            let mut current = tx.get::<DeliveryTable>(&[])?.unwrap();
            current.generation += 1;
            current.applied = current.order;
            current.rebuilding = !current.rebuilding;
            tx.put::<DeliveryTable>(&current)
        })
        .unwrap()
        .wait()
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    let captured = snapshot.get::<DeliveryTable>(&[]).unwrap().unwrap();
    assert_eq!(
        worker
            .snapshot_report(
                captured.clone(),
                snapshot,
                &["test_metrics"],
                snapshot_queries(),
                &Cancellation::default(),
                Instant::now() + REPORT_DEADLINE,
            )
            .unwrap(),
        vec![vec![vec![Value::BigInt(2), Value::BigInt(30)]]]
    );
    assert_eq!(SOURCE_ROWS.load(Ordering::Relaxed), 2);
    store
        .submit(|tx| tx.put::<Consent>(&false))
        .unwrap()
        .wait()
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    let captured = snapshot.get::<DeliveryTable>(&[]).unwrap().unwrap();
    assert_eq!(
        worker
            .snapshot_report(
                captured,
                snapshot,
                &["test_metrics"],
                snapshot_queries(),
                &Cancellation::default(),
                Instant::now() + REPORT_DEADLINE,
            )
            .unwrap(),
        vec![vec![vec![Value::BigInt(0), Value::BigInt(0)]]]
    );
    assert_eq!(SOURCE_ROWS.load(Ordering::Relaxed), 4);
}

fn kept_case(name: &str) -> (PathBuf, Store) {
    let folder =
        std::env::temp_dir().join(format!("ycoding-shutdown-{name}-{}", std::process::id()));
    let (store, worker) = store_at(&folder);
    drop(worker);
    eprintln!("kept case folder: {}", folder.display());
    put(&store, 1, 10);
    put(&store, 2, 20);
    (folder, store)
}

fn purge_owed(store: &Store) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<DeliveryTable>(&[])
        .unwrap()
        .unwrap()
        .pending_purge()
}

fn park_a_purge(folder: &Path, store: &Store) -> (Engine, std::sync::mpsc::Sender<()>) {
    let engine = Engine::start(store.client(), folder.join("derived"), SOURCES).unwrap();
    engine.rebuild().unwrap();
    store
        .submit(|tx| privacy_changed(tx, b"removed".to_vec(), true))
        .unwrap()
        .wait()
        .unwrap();
    let (started, reached) = std::sync::mpsc::channel();
    let (release, barrier) = std::sync::mpsc::channel();
    *PAGE_BARRIER.lock().unwrap() = Some((started, barrier));
    let (reply, _receipt) = std::sync::mpsc::sync_channel(1);
    engine
        .send(crate::analytics::Command {
            request: crate::analytics::Request::Maintain(reply),
            cancellation: Cancellation::default(),
            deadline: Instant::now() + crate::analytics::MAINTENANCE_DEADLINE,
        })
        .unwrap();
    reached
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    (engine, release)
}

fn start_the_folder_again(folder: &Path, store: Store) -> (bool, bool, ReportRows) {
    store.shutdown().unwrap();
    let store = Store::open(folder.join("canonical.redb"), CASE_OPTIONS, CATALOG).unwrap();
    let still_owed = purge_owed(&store);
    let engine = Engine::start(store.client(), folder.join("derived"), SOURCES).unwrap();
    while engine.maintain().unwrap() == crate::analytics::Maintenance::Pending {}
    let rows = engine.report(queries()).unwrap();
    engine.shutdown().unwrap();
    let owed_after = purge_owed(&store);
    store.shutdown().unwrap();
    (still_owed, owed_after, rows)
}

fn every_row() -> ReportRows {
    vec![
        vec![vec![Value::BigInt(10)], vec![Value::BigInt(20)]],
        vec![vec![Value::BigInt(2), Value::BigInt(30)]],
    ]
}

#[test]
fn a_stop_during_a_purge_step_longer_than_two_seconds_succeeds_and_the_folder_finishes_the_purge() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (folder, store) = kept_case("busy-purge");
    let (engine, release) = park_a_purge(&folder, &store);
    let writer = engine.shutdown_signal();
    let step = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        release.send(()).unwrap();
    });
    let began = Instant::now();
    let status = engine.shutdown();
    let elapsed = began.elapsed();
    let writer_left = !writer.wait_retired(std::time::Duration::ZERO);
    step.join().unwrap();
    assert!(writer.wait_retired(std::time::Duration::from_secs(10)));
    let (still_owed, owed_after, rows) = start_the_folder_again(&folder, store);

    eprintln!("elapsed: {elapsed:?}");
    eprintln!("status: {status:?}");
    eprintln!("residual: writer left running {writer_left}");
    eprintln!("integrity: owed after stop {still_owed}, owed after restart {owed_after}");
    assert!(elapsed >= std::time::Duration::from_secs(2), "{elapsed:?}");
    assert!(elapsed < std::time::Duration::from_secs(60), "{elapsed:?}");
    assert!(status.is_ok(), "{status:?}");
    assert!(!writer_left);
    assert!(still_owed, "the unfinished purge was recorded as done");
    assert!(!owed_after);
    assert_eq!(rows, every_row());
}

#[test]
fn a_writer_that_does_not_return_fails_the_stop_and_the_folder_still_finishes_the_purge() {
    let _serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let (folder, store) = kept_case("hung-purge");
    let (engine, release) = park_a_purge(&folder, &store);
    let writer = engine.shutdown_signal();
    let began = Instant::now();
    let status = engine.shutdown_within(std::time::Duration::from_secs(2));
    let elapsed = began.elapsed();
    let fenced = matches!(
        Engine::start(store.client(), folder.join("derived"), SOURCES),
        Err(Error::Busy)
    );
    release.send(()).unwrap();
    let retired = writer.wait_retired(std::time::Duration::from_secs(10));
    let (still_owed, owed_after, rows) = start_the_folder_again(&folder, store);

    eprintln!("elapsed: {elapsed:?}");
    eprintln!("status: {status:?}");
    eprintln!("residual: fenced while running {fenced}, retired later {retired}");
    eprintln!("integrity: owed after stop {still_owed}, owed after restart {owed_after}");
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    assert!(matches!(status, Err(Error::Deadline)), "{status:?}");
    assert!(fenced, "a second writer was admitted beside the hung one");
    assert!(retired);
    assert!(still_owed, "the unfinished purge was recorded as done");
    assert!(!owed_after);
    assert_eq!(rows, every_row());
}
