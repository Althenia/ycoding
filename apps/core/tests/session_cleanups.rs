mod cut_support;

use cut_support::Cut;
use std::{
    future::Future,
    ops::Bound,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};
use ycoding_core::{
    resources::{config::Roots, tool_output_store},
    session::{
        cleanups::{Cleanups, Error, Kind, Maintenance},
        retention::Settings,
        runner::Clock,
    },
};
use ycoding_schema::{LosslessString, parse_json, session};
use ycoding_store::{
    Client, KeyPart, Store, TableSpec, analytics, resources, session as tables, tuple_key,
};

#[path = "report_support/mod.rs"]
mod report_support;
#[path = "autonomy_support/mod.rs"]
mod support;

const DAY: i64 = 86_400_000;

fn settings() -> Arc<dyn Fn() -> Settings + Send + Sync> {
    Arc::new(|| Settings {
        days: 7,
        records_days: 30,
        usage_days: 30,
        latency_days: 30,
        incident_days: 30,
    })
}
const NOW: i64 = 100 * DAY;
const OLD: i64 = NOW - 30 * DAY - 1;
const BOUNDARY: i64 = NOW - 30 * DAY;

struct TestClock {
    now: AtomicI64,
    sleeping: maitake_sync::Semaphore,
    tick: see::sync::Sender<u64>,
}
impl Default for TestClock {
    fn default() -> Self {
        Self {
            now: AtomicI64::new(NOW),
            sleeping: maitake_sync::Semaphore::new(0),
            tick: see::sync::channel(0).0,
        }
    }
}
impl Clock for TestClock {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
    fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        assert_eq!(milliseconds, 3_600_000);
        let tick = self.tick.subscribe();
        self.sleeping.add_permits(1);
        Box::pin(async move { tick.changed().await.unwrap() })
    }
}

fn key(value: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(value)])
}
fn count<T: TableSpec>(client: &Client) -> usize {
    client
        .snapshot()
        .unwrap()
        .scan::<T>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap()
        .len()
}
fn store() -> Store {
    let store = Store::disposable(
        ycoding_store::Options::core(),
        ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
        ycoding_store::Metadata::new([7; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            ycoding_store::project::ProjectTable::insert(
                tx,
                &ycoding_store::project::Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 0,
                    time_updated: 0,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}
fn seed(store: &Store, id: &str, updated: i64) {
    let id = id.to_owned();
    store
        .submit(move |tx| {
            tables::SessionTable::put(
                tx,
                &tables::Session {
                    time_updated: updated,
                    ..support::record(&id)
                },
            )?;
            tables::SequenceTable::put(
                tx,
                &tables::Sequence {
                    aggregate_id: id.as_str().into(),
                    seq: 0,
                    owner_id: None,
                },
            )?;
            tables::EventTable::insert(
                tx,
                &tables::Event {
                    id: format!("evt_{id}").into(),
                    aggregate_id: id.as_str().into(),
                    seq: 0,
                    created: 0,
                    type_: "session.file_change.recorded.2".into(),
                    data: parse_json(
                        r#"{"change":{"path":"file","patch":"@@","additions":1,"deletions":0}}"#,
                    )
                    .unwrap(),
                },
            )?;
            tables::MessageTable::insert(
                tx,
                &tables::Message {
                    id: format!("msg_{id}").into(),
                    session_id: id.as_str().into(),
                    type_: "user".into(),
                    seq: 0,
                    time_created: 0,
                    time_updated: 0,
                    data: parse_json(r#"{"text":"canonical transcript"}"#).unwrap(),
                },
            )?;
            tables::FileChangeTable::insert(
                tx,
                &tables::FileChange {
                    session_id: id.as_str().into(),
                    path: "file".into(),
                    patch: "@@".into(),
                    additions: 1,
                    deletions: 0,
                    latest_seq: 0,
                },
            )?;
            tables::ManifestTable::put(
                tx,
                &tables::Manifest {
                    digest: "a".repeat(64).into(),
                    schema_version: 1,
                    content: tables::Document::new(parse_json("{}").unwrap())?,
                    input_tokens: 1,
                    retained_tokens: 0,
                    time_created: 0,
                },
            )?;
            tables::RevisionTable::insert(
                tx,
                &tables::Revision {
                    session_id: id.as_str().into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            tables::ExclusionTable::insert(
                tx,
                &tables::Exclusion {
                    session_id: id.as_str().into(),
                    context_revision: 0,
                    target_key: "b".repeat(64).into(),
                    target_kind: "message".into(),
                    target_selector: tables::Document::new(parse_json("{}").unwrap())?,
                    dependency_group: None,
                    reason: "exact_duplicate".into(),
                    manifest_digest: "a".repeat(64).into(),
                },
            )?;
            resources::RequestTable::insert(tx, &request(&id, "old", 1))?;
            resources::UsageTable::insert(
                tx,
                &resources::Usage {
                    session_id: id.as_str().into(),
                    model_key: "p:m".into(),
                    model: request(&id, "unused", 0).model,
                    logical: 1,
                    physical: 1,
                    helpers: 0,
                    continued: 0,
                    fallback: 0,
                    cost: Some(1.0),
                    input: 1,
                    output: 1,
                    reasoning: 0,
                    cache_read: 0,
                    cache_write: 0,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}
fn request(id: &str, suffix: &str, number: i64) -> resources::Request {
    resources::Request {
        id: format!("prq_{id}_{suffix}").into(),
        session_id: id.into(),
        input_id: None,
        assistant_message_id: None,
        connection_identity_digest: None,
        source: "step".into(),
        agent: "build".into(),
        model: tables::Document::new(parse_json(r#"{"providerID":"p","id":"m"}"#).unwrap())
            .unwrap(),
        route_id: "test".into(),
        prompt_cache_key: "key".into(),
        system_digest: "system".into(),
        tool_digest: "tools".into(),
        request: number,
        attempts: 1,
        invalidation: "first-request".into(),
        continuation: "full".into(),
        usage_reported: Some(1),
        cache_read_reported: None,
        cache_write_reported: None,
        timing: None,
        cost: Some(1.0),
        tokens: tables::Document::new(
            parse_json(r#"{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#)
                .unwrap(),
        )
        .unwrap(),
        time_created: OLD,
        usage_anchor: None,
        outcome: None,
    }
}

struct Fixture {
    root: std::path::PathBuf,
    outputs: Arc<tool_output_store::Store>,
    clock: Arc<TestClock>,
    active: Arc<Mutex<Vec<session::Id>>>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-cleanups-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let roots = Roots::development(&root).unwrap();
        Self {
            root,
            outputs: Arc::new(tool_output_store::Store::new(&roots)),
            clock: Arc::default(),
            active: Arc::default(),
        }
    }
    fn cleanup(&self, client: Client) -> Cleanups {
        let active = self.active.clone();
        Cleanups::new(
            client,
            self.outputs.clone(),
            self.clock.clone(),
            Arc::new(move || active.lock().unwrap().clone()),
            settings(),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.root.exists() {
            std::fs::remove_dir_all(&self.root).unwrap();
        }
    }
}

#[compio::test]
async fn strict_cutoff_active_exemption_exact_counts_and_durable_history() {
    let store = store();
    let fixture = Fixture::new();
    for (id, updated) in [
        ("ses_old", OLD),
        ("ses_boundary", BOUNDARY),
        ("ses_fresh", NOW),
        ("ses_active", OLD),
        ("ses_idle_flags", OLD),
    ] {
        seed(&store, id, updated);
    }
    store
        .submit(|tx| {
            let mut row = tx
                .get::<tables::SessionTable>(&key(&"ses_idle_flags".into()))?
                .unwrap();
            row.time_pinned = Some(OLD);
            row.time_suspended = Some(OLD);
            row.time_active = Some(NOW);
            row.autonomy = Some(
                parse_json(r#"{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","goal":{"status":"active"}}"#).unwrap(),
            );
            tables::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    fixture
        .active
        .lock()
        .unwrap()
        .push(session::Id::new("ses_active").unwrap());
    let reports = report_support::start(store.client());
    let cleanup = fixture.cleanup(store.client());
    let events = store
        .snapshot()
        .unwrap()
        .scan::<tables::EventTable>(Bound::Unbounded, Bound::Unbounded, 20)
        .unwrap();
    let messages = store
        .snapshot()
        .unwrap()
        .scan::<tables::MessageTable>(Bound::Unbounded, Bound::Unbounded, 20)
        .unwrap();
    assert_eq!(cleanup.context_exclusions().await.unwrap(), 2);
    assert_eq!(cleanup.file_changes().await.unwrap(), 2);
    assert_eq!(cleanup.usage().await.unwrap(), 2);
    assert_eq!(count::<tables::ExclusionTable>(&store), 3);
    assert_eq!(count::<tables::FileChangeTable>(&store), 3);
    assert_eq!(count::<resources::RequestTable>(&store), 3);
    assert_eq!(count::<resources::UsageTable>(&store), 3);
    assert_eq!(count::<tables::RevisionTable>(&store), 5);
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .scan::<tables::EventTable>(Bound::Unbounded, Bound::Unbounded, 20)
            .unwrap(),
        events
    );
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .scan::<tables::MessageTable>(Bound::Unbounded, Bound::Unbounded, 20)
            .unwrap(),
        messages
    );
    assert_eq!(cleanup.context_exclusions().await.unwrap(), 0);
    assert_eq!(cleanup.file_changes().await.unwrap(), 0);
    assert_eq!(cleanup.usage().await.unwrap(), 0);
    fixture.active.lock().unwrap().clear();
    assert_eq!(cleanup.context_exclusions().await.unwrap(), 1);
    assert_eq!(cleanup.file_changes().await.unwrap(), 1);
    assert_eq!(cleanup.usage().await.unwrap(), 1);
    drop(reports);
}

#[compio::test]
async fn batches_preserve_interleaved_writes() {
    let store = store();
    for index in 0..205 {
        seed(&store, &format!("ses_{index:03}"), OLD);
    }
    let fixture = Fixture::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let writer = store.client();
    let active = Arc::new(move || {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            writer
                .submit(|tx| {
                    let mut row = tx
                        .get::<tables::FileChangeTable>(&tuple_key(&[
                            KeyPart::String(&"ses_201".into()),
                            KeyPart::String(&"file".into()),
                        ]))?
                        .unwrap();
                    row.patch = "live write".into();
                    tables::FileChangeTable::put(tx, &row)?;
                    tables::FileChangeTable::insert(
                        tx,
                        &tables::FileChange {
                            path: "new".into(),
                            ..row
                        },
                    )?;
                    let mut session = tx
                        .get::<tables::SessionTable>(&key(&"ses_202".into()))?
                        .unwrap();
                    session.time_updated = NOW;
                    tables::SessionTable::put(tx, &session)
                })
                .unwrap()
                .wait()
                .unwrap();
            return vec![session::Id::new("ses_201").unwrap()];
        }
        Vec::new()
    });
    let cleanup = Cleanups::new(
        store.client(),
        fixture.outputs.clone(),
        fixture.clock.clone(),
        active,
        settings(),
    );
    assert_eq!(cleanup.file_changes().await.unwrap(), 203);
    assert_eq!(count::<tables::FileChangeTable>(&store), 3);
    assert_eq!(
        fixture
            .cleanup(store.client())
            .file_changes()
            .await
            .unwrap(),
        2
    );
    assert_eq!(count::<tables::FileChangeTable>(&store), 1);

    seed(&store, "ses_race", OLD);
    let batch_snapshot = store.snapshot().unwrap();
    store
        .submit(|tx| {
            let mut row = tx
                .get::<tables::FileChangeTable>(&tuple_key(&[
                    KeyPart::String(&"ses_race".into()),
                    KeyPart::String(&"file".into()),
                ]))?
                .unwrap();
            row.patch = "live write".into();
            tables::FileChangeTable::put(tx, &row)?;
            tables::FileChangeTable::insert(
                tx,
                &tables::FileChange {
                    path: "new".into(),
                    ..row
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let target = tables::CleanupSession {
        updated: OLD,
        id: "ses_race".into(),
    };
    let mut cursor = tables::CleanupCursor::default();
    let batch = store
        .submit(move |tx| {
            tables::cleanup_batch(
                tx,
                &batch_snapshot,
                &target,
                NOW - 30 * DAY,
                &[],
                tables::Projection::Files,
                &mut cursor,
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(batch.deleted.files, 0);
    assert_eq!(count::<tables::FileChangeTable>(&store), 3);
}

#[compio::test]
async fn absent_analytics_fences_deleted_usage_and_retries_purge_without_new_deletions() {
    let store = store();
    seed(&store, "ses_old", OLD);
    let fixture = Fixture::new();
    let cleanup = fixture.cleanup(store.client());
    assert!(matches!(
        cleanup.usage().await,
        Err(Error::Analytics(analytics::Error::Unavailable))
    ));
    assert_eq!(count::<resources::RequestTable>(&store), 0);
    assert_eq!(count::<resources::UsageTable>(&store), 0);
    let delivery = store
        .snapshot()
        .unwrap()
        .get::<analytics::DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    assert!(delivery.purge_all || !delivery.purges.is_empty());
    let reports = report_support::start(store.client());
    assert_eq!(cleanup.usage().await.unwrap(), 0);
    let delivery = store
        .snapshot()
        .unwrap()
        .get::<analytics::DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    assert!(!delivery.purge_all && delivery.purges.is_empty());
    let rows = store
        .analytics()
        .unwrap()
        .report(vec![analytics::Query {
            sql: "SELECT count(*) FROM session_provider_request",
            parameters: vec![],
            max_rows: 1,
        }])
        .unwrap();
    assert_eq!(rows[0][0][0], analytics::Value::BigInt(0));
    drop(reports);
}

#[compio::test]
async fn usage_batches_preserve_new_requests_and_updated_aggregates() {
    let store = store();
    for index in 0..204 {
        seed(&store, &format!("ses_{index:03}"), OLD);
    }
    let reports = report_support::start(store.client());
    let fixture = Fixture::new();
    let cleanup = Cleanups::new(
        store.client(),
        fixture.outputs.clone(),
        fixture.clock.clone(),
        Arc::new(|| vec![session::Id::new("ses_000").unwrap()]),
        settings(),
    );
    assert_eq!(cleanup.usage().await.unwrap(), 203);
    assert_eq!(count::<resources::RequestTable>(&store), 1);
    assert_eq!(count::<resources::UsageTable>(&store), 1);

    seed(&store, "ses_204", OLD);
    let batch_snapshot = store.snapshot().unwrap();
    store
        .submit(|tx| {
            resources::RequestTable::insert(tx, &request("ses_204", "live", 2))?;
            let primary = tuple_key(&[
                KeyPart::String(&"ses_204".into()),
                KeyPart::String(&"p:m".into()),
            ]);
            let mut usage = tx.get::<resources::UsageTable>(&primary)?.unwrap();
            usage.logical = 2;
            resources::UsageTable::put(tx, &usage)
        })
        .unwrap()
        .wait()
        .unwrap();
    let target = tables::CleanupSession {
        updated: OLD,
        id: "ses_204".into(),
    };
    let mut cursor = tables::CleanupCursor::default();
    let batch = store
        .submit(move |tx| {
            tables::cleanup_batch(
                tx,
                &batch_snapshot,
                &target,
                NOW - 30 * DAY,
                &["ses_000".into()],
                tables::Projection::Usage,
                &mut cursor,
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(batch.deleted.requests, 1);
    assert_eq!(batch.deleted.usage, 0);
    assert_eq!(count::<resources::RequestTable>(&store), 2);
    assert_eq!(count::<resources::UsageTable>(&store), 2);
    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .get::<resources::RequestTable>(&key(&"prq_ses_204_live".into()))
            .unwrap()
            .is_some()
    );
    assert_eq!(
        snapshot
            .get::<resources::UsageTable>(&tuple_key(&[
                KeyPart::String(&"ses_204".into()),
                KeyPart::String(&"p:m".into())
            ]))
            .unwrap()
            .unwrap()
            .logical,
        2
    );
    drop(snapshot);
    drop(reports);
}

#[compio::test]
async fn projections_release_snapshots_before_backup_and_between_batches() {
    struct ObservingClock {
        client: Client,
        calls: AtomicUsize,
        max_snapshots: AtomicUsize,
    }
    impl Clock for ObservingClock {
        fn now(&self) -> i64 {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.max_snapshots
                .fetch_max(self.client.active_snapshots(), Ordering::SeqCst);
            NOW
        }
        fn sleep(&self, _milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(std::future::pending())
        }
    }

    let store = store();
    for index in 0..3 {
        seed(&store, &format!("ses_snap_{index}"), OLD);
    }
    let client = store.client();
    let clock = Arc::new(ObservingClock {
        client: client.clone(),
        calls: AtomicUsize::new(0),
        max_snapshots: AtomicUsize::new(0),
    });
    let commit_count = Arc::new(AtomicUsize::new(0));
    let max_commit_snapshots = Arc::new(AtomicUsize::new(0));
    let _observation = {
        let observed = client.clone();
        let commit_count = commit_count.clone();
        let max_commit_snapshots = max_commit_snapshots.clone();
        client.observe_projections(move |_, _, _, _| {
            commit_count.fetch_add(1, Ordering::SeqCst);
            max_commit_snapshots.fetch_max(observed.active_snapshots(), Ordering::SeqCst);
            true
        })
    };
    let fixture = Fixture::new();
    let cleanup = Cleanups::new(
        client.clone(),
        fixture.outputs.clone(),
        clock.clone(),
        Arc::new(Vec::new),
        settings(),
    );
    assert_eq!(cleanup.file_changes().await.unwrap(), 3);
    assert!(clock.calls.load(Ordering::SeqCst) >= 2);
    assert_eq!(clock.max_snapshots.load(Ordering::SeqCst), 0);
    assert!(commit_count.load(Ordering::SeqCst) >= 3);
    assert_eq!(max_commit_snapshots.load(Ordering::SeqCst), 0);
    assert_eq!(client.active_snapshots(), 0);
}

fn stall_then_hold(page: usize, stall: u64, released: &AtomicBool) {
    match page {
        0 => std::thread::sleep(Duration::from_millis(stall)),
        1 => {
            let held = Instant::now();
            while !released.load(Ordering::SeqCst) && held.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        _ => {}
    }
}

async fn reaches(pages: &AtomicUsize, count: usize) {
    let waiting = Instant::now();
    while pages.load(Ordering::SeqCst) < count {
        assert!(
            waiting.elapsed() < Duration::from_secs(20),
            "the deferred purge did not continue right after startup"
        );
        ycoding_core::exec::sleep(Duration::from_millis(10)).await;
    }
}

fn purge_pending(store: &Store) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<analytics::DeliveryTable>(&[])
        .unwrap()
        .is_some_and(|delivery| delivery.purge_all || !delivery.purges.is_empty())
}

#[compio::test]
async fn close_during_a_long_purge_returns_promptly_and_leaves_it_pending() {
    static PAGES: AtomicUsize = AtomicUsize::new(0);
    static RELEASED: AtomicBool = AtomicBool::new(false);
    const SOURCES: &[analytics::Source] = &[analytics::Source {
        name: "cleanup_fixture",
        version: 1,
        columns: &[analytics::Column {
            name: "value",
            kind: analytics::ColumnType::Integer,
        }],
        allowed: |_, _| Ok(true),
        load: |_, _| Ok(None),
        page: |_, _, _| {
            stall_then_hold(PAGES.fetch_add(1, Ordering::SeqCst), 5_100, &RELEASED);
            Ok(Vec::new())
        },
    }];
    let store = store();
    seed(&store, "ses_long_purge", OLD);
    let reports = report_support::start_sources(store.client(), SOURCES, false);
    let fixture = Fixture::new();
    let mut owner = Maintenance::start(fixture.cleanup(store.client()))
        .await
        .unwrap();
    reaches(&PAGES, 2).await;
    let closing = Instant::now();
    owner.close().await.unwrap();
    let took = closing.elapsed();
    let pending = purge_pending(&store);
    RELEASED.store(true, Ordering::SeqCst);
    assert!(took < Duration::from_secs(3));
    assert!(pending);
    drop(reports);
    store.shutdown().unwrap();
}

#[compio::test]
async fn startup_hourly_single_owner_failures_and_close_drain() {
    static PAGES: AtomicUsize = AtomicUsize::new(0);
    static RELEASED: AtomicBool = AtomicBool::new(false);
    const SOURCES: &[analytics::Source] = &[analytics::Source {
        name: "cleanup_fixture",
        version: 1,
        columns: &[analytics::Column {
            name: "value",
            kind: analytics::ColumnType::Integer,
        }],
        allowed: |_, _| Ok(true),
        load: |_, _| Ok(None),
        page: |_, _, _| {
            stall_then_hold(PAGES.fetch_add(1, Ordering::SeqCst), 16_000, &RELEASED);
            Ok(Vec::new())
        },
    }];
    let store = store();
    seed(&store, "ses_startup", OLD);
    let reports = report_support::start_sources(store.client(), SOURCES, false);
    let fixture = Fixture::new();
    let sweeping = Arc::new(maitake_sync::Semaphore::new(0));
    let enabled = Arc::new(AtomicBool::new(false));
    let signal = sweeping.clone();
    let flag = enabled.clone();
    let cleanup = Cleanups::new(
        store.client(),
        fixture.outputs.clone(),
        fixture.clock.clone(),
        Arc::new(move || {
            if flag.load(Ordering::SeqCst) {
                signal.add_permits(1);
            }
            Vec::new()
        }),
        settings(),
    );
    let starting = Instant::now();
    let mut owner = Maintenance::start(cleanup).await.unwrap();
    assert!(starting.elapsed() < Duration::from_secs(13));
    assert_eq!(owner.startup().file_changes, 1);
    assert_eq!(owner.startup().context_exclusions, 1);
    assert!(matches!(
        owner.startup().failures.as_slice(),
        [(Kind::Usage, Error::Analytics(analytics::Error::Deadline))]
    ));
    assert_eq!(count::<resources::RequestTable>(&store), 0);
    assert!(matches!(
        store.analytics().unwrap().report(vec![analytics::Query {
            sql: "SELECT 1",
            parameters: Vec::new(),
            max_rows: 1,
        }]),
        Err(analytics::Error::Privacy)
    ));
    assert!(
        Maintenance::start(fixture.cleanup(store.client()))
            .await
            .is_err()
    );
    reaches(&PAGES, 2).await;
    RELEASED.store(true, Ordering::SeqCst);
    fixture
        .clock
        .sleeping
        .acquire(Kind::ALL.len())
        .await
        .unwrap()
        .forget();
    assert!(!purge_pending(&store));
    seed(&store, "ses_hourly", OLD);
    assert_eq!(count::<tables::FileChangeTable>(&store), 1);
    fixture.clock.tick.send_modify(|tick| *tick += 1);
    fixture
        .clock
        .sleeping
        .acquire(Kind::ALL.len())
        .await
        .unwrap()
        .forget();
    assert_eq!(count::<tables::FileChangeTable>(&store), 0);
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<analytics::DeliveryTable>(&[])
            .unwrap()
            .is_some_and(|delivery| {
                !delivery.purge_all && delivery.purges.iter().all(|scope| scope == b"deleted-rows")
            })
    );
    seed(&store, "ses_closing", OLD);
    let (entered, blocked) = std::sync::mpsc::sync_channel(1);
    let (release, released) = std::sync::mpsc::channel();
    let blocked_write = store
        .submit(move |_| {
            entered.send(()).unwrap();
            released.recv().unwrap();
            Ok(())
        })
        .unwrap();
    blocked.recv().unwrap();
    enabled.store(true, Ordering::SeqCst);
    fixture.clock.tick.send_modify(|tick| *tick += 1);
    sweeping.acquire(3).await.unwrap().forget();
    let mut closing = Box::pin(owner.close());
    std::future::poll_fn(|context| {
        assert!(closing.as_mut().poll(context).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    release.send(()).unwrap();
    blocked_write.await.unwrap();
    closing.await.unwrap();
    assert_eq!(count::<tables::FileChangeTable>(&store), 0);
    fixture.clock.tick.send_modify(|tick| *tick += 1);
    let mut next = Maintenance::start(fixture.cleanup(store.client()))
        .await
        .unwrap();
    next.close().await.unwrap();
    drop(reports);
    store.shutdown().unwrap();
}

#[compio::test]
async fn tool_output_preserves_held_paths_boundary_and_unmanaged_files() {
    let fixture = Fixture::new();
    let directory = fixture.root.join("data/ycoding/tool-output");
    std::fs::create_dir_all(&directory).unwrap();
    let cutoff =
        SystemTime::UNIX_EPOCH + Duration::from_millis(NOW as u64) - tool_output_store::RETENTION;
    for (name, modified) in [
        ("tool_old", cutoff - Duration::from_millis(1)),
        ("tool_boundary", cutoff),
        ("tool_held", cutoff - Duration::from_millis(1)),
        ("other", cutoff - Duration::from_millis(1)),
    ] {
        let file = std::fs::File::create(directory.join(name)).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
    }
    let held = fixture.outputs.hold(directory.join("tool_held"));
    let other = tool_output_store::Store::new(&Roots::development(&fixture.root).unwrap());
    other
        .cleanup(SystemTime::UNIX_EPOCH + Duration::from_millis(NOW as u64))
        .await
        .unwrap();
    assert!(!directory.join("tool_old").exists());
    assert!(directory.join("tool_boundary").exists());
    assert!(directory.join("tool_held").exists());
    assert!(directory.join("other").exists());
    drop(held);
    other
        .cleanup(SystemTime::UNIX_EPOCH + Duration::from_millis(NOW as u64))
        .await
        .unwrap();
    assert!(!directory.join("tool_held").exists());
}

#[compio::test]
async fn quota_samples_retention_prunes_expired_rows_and_purges_analytics() {
    let store = store();
    let reports = report_support::start_sources(
        store.client(),
        ycoding_store::analytics::reports::SOURCES,
        false,
    );
    let expired = resources::ProviderQuotaSample {
        account_key: "acct-hash".into(),
        provider_id: "openai".into(),
        window_id: "codex-primary".into(),
        source: "provider_internal_api".into(),
        observed_at: OLD,
        stability: "best_effort".into(),
        unit: "percent".into(),
        used: Some(25.0),
        limit: None,
        remaining: None,
        unlimited: None,
        reset_at: Some(OLD + 18_000_000),
        period_seconds: Some(18_000),
        group_name: None,
        label: "5-hour".into(),
    };
    let boundary = resources::ProviderQuotaSample {
        observed_at: BOUNDARY,
        used: Some(50.0),
        ..expired.clone()
    };
    store
        .submit(move |tx| {
            resources::ProviderQuotaSampleTable::put(tx, &expired)?;
            resources::ProviderQuotaSampleTable::put(tx, &boundary)
        })
        .unwrap()
        .wait()
        .unwrap();
    let fixture = Fixture::new();
    let cleanup = fixture.cleanup(store.client());
    let sweep = cleanup.sweep().await;
    assert_eq!(sweep.quota_samples, 1);
    assert!(sweep.failures.is_empty());
    assert_eq!(count::<resources::ProviderQuotaSampleTable>(&store), 1);
    let remaining = store
        .snapshot()
        .unwrap()
        .scan::<resources::ProviderQuotaSampleTable>(Bound::Unbounded, Bound::Unbounded, 10)
        .unwrap();
    assert_eq!(remaining[0].observed_at, BOUNDARY);
    drop(reports);
    store.shutdown().unwrap();
}

#[compio::test]
async fn a_session_record_that_cannot_be_read_fails_no_cleanup_and_keeps_its_rows() {
    let store = store();
    let fixture = Fixture::new();
    seed(&store, "ses_old", OLD);
    seed(&store, "ses_cut", OLD);
    store
        .submit(|tx| {
            let row = tx
                .get::<tables::SessionTable>(&key(&"ses_cut".into()))?
                .unwrap();
            tx.put::<Cut<tables::SessionTable>>(&row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let reports = report_support::start(store.client());
    let before = count::<tables::ExclusionTable>(&store);

    let sweep = fixture.cleanup(store.client()).sweep().await;

    assert!(sweep.failures.is_empty(), "{:?}", sweep.failures);
    assert_eq!(count::<tables::ExclusionTable>(&store), before - 1);
    assert_eq!(sweep.context_exclusions, 1);
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<tables::SessionTable>(&key(&"ses_cut".into()))
            .is_err()
    );
    drop(reports);
}
