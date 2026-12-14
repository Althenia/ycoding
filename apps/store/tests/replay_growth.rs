use std::{
    fs,
    ops::Bound,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};
use ycoding_schema::JsonValue;
use ycoding_store::{
    Metadata, Options, Store, backup, native,
    session::{self, Append, EventTable, NewEvent, Replay},
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn retained_snapshot_during_reconnect_replay() {
    let root = std::env::temp_dir().join(format!("ycoding-replay-growth-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let path = fixture.0.join("core.redb");
    let catalog = native::catalog(native::DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([51; 16], 1)).unwrap();
    let events = (0..48)
        .map(|n| NewEvent {
            id: format!("evt_fixture_{n:03}").into(),
            aggregate_id: format!("ses_fixture_{}", n % 3).into(),
            type_: "session.text.ended.1".into(),
            data: JsonValue::String(
                format!("turn {n} {}", "synthetic streamed response ".repeat(96)).into(),
            ),
            created: n,
        })
        .collect::<Vec<_>>();
    let event_count = Arc::new(AtomicUsize::new(0));
    let observed = event_count.clone();
    let _observation = store.observe_events(move |batch| {
        observed.fetch_add(batch.len(), Ordering::Relaxed);
        true
    });
    let mut commit_times = Vec::new();
    for event in &events {
        let event = event.clone();
        let start = Instant::now();
        store
            .submit(move |tx| session::append(tx, &event, None))
            .unwrap()
            .wait()
            .unwrap();
        commit_times.push(start.elapsed().as_micros());
    }
    commit_times.sort_unstable();
    eprintln!(
        "fresh_commits={} p50_us={} p95_us={}",
        commit_times.len(),
        commit_times[commit_times.len() / 2],
        commit_times[commit_times.len() * 95 / 100]
    );
    assert_eq!(
        store.prepare_pruning(1, |_| Ok(u64::MAX)).unwrap(),
        backup::Status::Ready
    );
    let held = store.snapshot().unwrap();
    let before = fs::metadata(&path).unwrap().len();
    let initial_backup = fs::read(backup::path(&path)).unwrap();
    let started = Instant::now();
    let mut latencies = Vec::new();
    for wave in 1..=8 {
        for (n, event) in events.iter().enumerate() {
            let event = event.clone();
            let start = Instant::now();
            let reply = store
                .submit(move |tx| {
                    session::append(
                        tx,
                        &event,
                        Some(&Replay {
                            seq: (n / 3) as i64,
                            owner_id: None,
                            strict_owner: true,
                        }),
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
            assert!(matches!(reply, Append::Replayed(_)));
            latencies.push(start.elapsed().as_micros());
        }
        eprintln!(
            "replay wave={wave} file={} bytes",
            fs::metadata(&path).unwrap().len()
        );
    }
    let after = fs::metadata(&path).unwrap().len();
    latencies.sort_unstable();
    eprintln!(
        "replay operations={} before={before} after={after} backup={} elapsed_ms={} p50_us={} p95_us={}",
        latencies.len(),
        initial_backup.len(),
        started.elapsed().as_millis(),
        latencies[latencies.len() / 2],
        latencies[latencies.len() * 95 / 100]
    );
    assert!(store.drain_observers(std::time::Duration::from_secs(5)));
    assert_eq!(event_count.load(Ordering::Relaxed), events.len());
    let expected = held
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap();
    assert_eq!(expected.len(), events.len());
    drop(held);
    store.shutdown().unwrap();
    let reopened = Store::open(&path, Options::core(), catalog).unwrap();
    assert_eq!(
        reopened
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 100)
            .unwrap(),
        expected
    );
    assert_eq!(fs::read(backup::path(&path)).unwrap(), initial_backup);
    reopened.shutdown().unwrap();
    assert_eq!(
        after, before,
        "exact replay with an active reader grew the store"
    );
}

/// Isolate index maintenance from journal activity and no-op submissions.
/// All four native Message indexes keep the same membership on each edit.
#[test]
fn repeated_committed_edits_with_unchanged_message_indexes() {
    use ycoding_store::{
        Catalog, TableDeclaration,
        session::{Message, MessageTable},
    };
    let root = std::env::temp_dir().join(format!("ycoding-index-growth-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let path = fixture.0.join("messages.redb");
    const CATALOG: Catalog = Catalog::new(1, &[TableDeclaration::of::<MessageTable>()]);
    let store =
        Store::initialize(&path, Options::core(), CATALOG, Metadata::new([52; 16], 1)).unwrap();
    let message = |n: i64| Message {
        id: "msg_fixture".into(),
        session_id: "ses_fixture".into(),
        type_: "user".into(),
        seq: 0,
        time_created: 1,
        time_updated: n + 1,
        data: ycoding_schema::ObjectEncoder::new()
            .field("text", format!("edit {n}").as_str())
            .finish(),
    };
    store
        .submit(move |tx| tx.put::<MessageTable>(&message(0)))
        .unwrap()
        .wait()
        .unwrap();
    let held = store.snapshot().unwrap();
    let before = fs::metadata(&path).unwrap().len();
    let start = Instant::now();
    for edit in 1..=160 {
        store
            .submit(move |tx| tx.put::<MessageTable>(&message(edit)))
            .unwrap()
            .wait()
            .unwrap();
    }
    let after = fs::metadata(&path).unwrap().len();
    eprintln!(
        "stable indexes edits=160 before={before} after={after} elapsed_ms={}",
        start.elapsed().as_millis()
    );
    use ycoding_store::TableSpec;
    let key = MessageTable::primary_key(&message(0));
    assert_eq!(held.get::<MessageTable>(&key).unwrap(), Some(message(0)));
    drop(held);
    store.shutdown().unwrap();
    let store = Store::open(&path, Options::core(), CATALOG).unwrap();
    assert_eq!(
        store.snapshot().unwrap().get::<MessageTable>(&key).unwrap(),
        Some(message(160))
    );
    store.shutdown().unwrap();
}
