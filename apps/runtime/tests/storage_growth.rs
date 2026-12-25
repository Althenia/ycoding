//! Repeatable native write/replay workload. All files belong to the test directory.
#[path = "../../core/tests/session_support/checkpoint.rs"]
mod checkpoint;
#[allow(dead_code)]
#[path = "support/launcher.rs"]
mod launcher;
mod support;

use redb::{ReadableDatabase, ReadableTableMetadata, TableDefinition, TableHandle};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    fs,
    io::Read,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use ycoding_core::{
    event_feed::{Data, Feed},
    session::store::Service,
    ycoding_schema::parse_json,
    ycoding_store::{
        Metadata, Options, Store, backup, native, project, resources, session, usage_cells,
        workspace_view,
    },
};

struct CountingAllocator;
static ALLOCATED: AtomicU64 = AtomicU64::new(0);
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

fn count(ptr: *mut u8, size: usize) -> *mut u8 {
    if !ptr.is_null() {
        ALLOCATED.fetch_add(size as u64, Ordering::Relaxed);
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
    ptr
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(unsafe { System.alloc(layout) }, layout.size())
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(unsafe { System.alloc_zeroed(layout) }, layout.size())
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(unsafe { System.realloc(ptr, layout, size) }, size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn files_below(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    let metadata = fs::symlink_metadata(path).unwrap();
    if metadata.is_file() {
        return metadata.len();
    }
    if metadata.is_dir() {
        return fs::read_dir(path)
            .unwrap()
            .map(|entry| files_below(&entry.unwrap().path()))
            .sum();
    }
    0
}

fn footprint(path: &Path, phase: &str) {
    let mut header = [0u8; 65];
    fs::File::open(path)
        .unwrap()
        .read_exact(&mut header)
        .unwrap();
    assert_eq!(header[64], 3, "this probe reads redb physical format 3");
    let field =
        |offset: usize| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap()) as u64;
    let data_pages = field(20) * field(24) + field(28);
    let size = fs::metadata(path).unwrap().len();
    let db = redb::Database::open(path).unwrap();
    let tx = db.begin_write().unwrap();
    let stats = tx.stats().unwrap();
    tx.abort().unwrap();
    let read = db.begin_read().unwrap();
    let mut tables = Vec::new();
    for def in read.list_tables().unwrap() {
        let table = read
            .open_table(TableDefinition::<&[u8], &[u8]>::new(def.name()))
            .unwrap();
        let bytes = table.stats().unwrap().stored_bytes();
        if bytes > 0 {
            tables.push((bytes, def.name().to_owned(), table.len().unwrap()));
        }
    }
    tables.sort_by(|a, b| b.cmp(a));
    let catalog = native::catalog(native::DatabaseKind::Core);
    let indexes: std::collections::BTreeSet<_> = catalog
        .tables()
        .iter()
        .flat_map(|table| table.indexes.iter().map(|index| index.name))
        .collect();
    let mut index_bytes = 0;
    let mut metadata_bytes = 0;
    let mut record_bytes = 0;
    for (bytes, name, _) in &tables {
        if indexes.contains(name.as_str()) {
            index_bytes += bytes;
        } else if name == "storage_metadata" {
            metadata_bytes += bytes;
        } else {
            record_bytes += bytes;
        }
    }
    let sidecars = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| {
            entry.path() != path
                && entry.path() != backup::path(path)
                && entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(path.file_name().unwrap().as_encoded_bytes())
        })
        .filter_map(|entry| {
            let meta = entry.metadata().unwrap();
            meta.is_file().then_some(meta.len())
        })
        .sum::<u64>();
    eprintln!(
        "{phase}: primary={size} record_bytes={record_bytes} index_bytes={index_bytes} catalog_bytes={metadata_bytes} other_sidecar_bytes={sidecars} user_bytes={} allocated_pages={} free_pages={} page_size={} backup={} largest_tables={:?}",
        tables.iter().map(|t| t.0).sum::<u64>(),
        stats.allocated_pages(),
        data_pages - stats.allocated_pages(),
        stats.page_size(),
        fs::metadata(backup::path(path)).map_or(0, |m| m.len()),
        &tables[..tables.len().min(8)]
    );
}

fn transcript(store: &Store, id: &str) -> Vec<session::Message> {
    use std::ops::Bound;
    session::messages(
        &store.snapshot().unwrap(),
        &id.into(),
        Bound::Unbounded,
        Bound::Unbounded,
        ycoding_core::ycoding_store::IndexOrder::Ascending,
        None,
        128,
    )
    .unwrap()
    .into_iter()
    .map(|entry| entry.record)
    .collect()
}

// Use actual projector, event feed, journal consumers and backup machinery.
// A reader retains the initial snapshot while the writers advance.
#[compio::test]
async fn repeated_streamed_turns_and_checkpoints() {
    for hold_snapshot in [false, true] {
        workload(hold_snapshot).await;
    }
}

async fn workload(hold_snapshot: bool) {
    eprintln!("hold_snapshot={hold_snapshot}");
    let dir = launcher::Directory::new();
    let path = dir.0.join("workload.redb");
    let catalog = native::catalog(native::DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([75; 16], 1)).unwrap();
    let sessions = [
        "ses_growth_root",
        "ses_growth_child_a",
        "ses_growth_child_b",
    ];
    store
        .submit(move |tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: "/synthetic-worktree".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            for id in sessions {
                let mut row = support::record(id);
                row.directory = "/synthetic-worktree".into();
                row.parent_id = (id != sessions[0]).then(|| sessions[0].into());
                session::SessionTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let client = store.client();
    let service = Service::new(client.clone());
    let dispatch_start = Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let start = dispatch_start.clone();
    let _observation = client.observe_projections(move |_, _, events, _| {
        if let Some(last) = events.last() {
            start
                .lock()
                .unwrap()
                .push_back((last.id.clone(), Instant::now()));
        }
        true
    });
    let feed = Feed::attach(&client);
    let dispatch_times = Arc::new(Mutex::new(Vec::new()));
    let samples = dispatch_times.clone();
    let pending = dispatch_start.clone();
    let monitor = Arc::new(std::sync::OnceLock::<ycoding_core::event_feed::Subscriber>::new());
    let reader = Arc::downgrade(&monitor);
    let subscriber = feed
        .subscribe_durable_only(ycoding_core::event_feed::Scope::Global, None, move || {
            let Some(reader) = reader.upgrade() else {
                return;
            };
            let Some(subscriber) = reader.get() else {
                return;
            };
            let mut pending = pending.lock().unwrap();
            while let Some(item) = subscriber.next().unwrap() {
                let ycoding_core::event_feed::Payload::Durable(event) = &item.payload else {
                    unreachable!()
                };
                if pending.front().is_some_and(|(id, _)| *id == event.id) {
                    let (_, at) = pending.pop_front().unwrap();
                    samples.lock().unwrap().push(at.elapsed().as_micros());
                }
            }
        })
        .unwrap();
    assert!(monitor.set(subscriber).is_ok());
    for id in sessions {
        checkpoint::session(&client, id);
    }
    let initial = fs::metadata(&path).unwrap().len();
    let reader = hold_snapshot.then(|| {
        feed.subscribe_durable_session(checkpoint::id(sessions[0]), || {})
            .unwrap()
            .1
    });
    let mut latency = vec![];
    let count_start = ALLOCATIONS.load(Ordering::Relaxed);
    let allocation_start = ALLOCATED.load(Ordering::Relaxed);
    for turn in 0..24 {
        let id = sessions[turn % 3];
        let now = 1_800_000_000_000 + turn as i64;
        checkpoint::user(&service, id, "Inspect the synthetic change", now).await;
        let response = format!("Turn {turn} {}", "synthetic diff line ".repeat(96));
        let before_deltas = fs::metadata(&path).unwrap().len();
        for chunk in response.as_bytes().chunks(24) {
            let delta = String::from_utf8(chunk.to_vec()).unwrap();
            let value = ycoding_core::ycoding_schema::ObjectEncoder::new()
                .field("sessionID", id)
                .field("assistantMessageID", "msg_stream")
                .field("ordinal", &0f64)
                .field("delta", delta.as_str())
                .finish();
            feed.emit(Data::decode("session.text.delta", &value).unwrap(), None)
                .unwrap();
        }
        assert_eq!(fs::metadata(&path).unwrap().len(), before_deltas);
        let start = Instant::now();
        let message =
            checkpoint::run(&service, id, &response, checkpoint::Outcome::Succeeded, now).await;
        latency.push(start.elapsed().as_micros());
        if turn == 12 {
            checkpoint::compaction(
                &client,
                &service,
                id,
                &message,
                checkpoint::Compaction::Ended,
                now,
            )
            .await;
        }
        client
            .submit(move |tx| {
            resources::LatencyTable::insert(tx, &resources::Latency{
                id: turn as i64 + 1,
                received_at: now,
                sample: session::Document::new(
                    parse_json(r#"{"kind":"long-task","at":"2026-10-11T00:00:00.000Z","durationMs":50}"#).unwrap())?,
            })?;
            support::usage::retained(
                tx,
                &resources::Request {
                    id: format!("prq_turn_{turn}").into(),
                    session_id: id.into(),
                    input_id: None,
                    assistant_message_id: None,
                    connection_identity_digest: None,
                    source: "step".into(),
                    agent: "build".into(),
                    model: session::Document::new(
                        parse_json(r#"{"providerID":"fixture","id":"local"}"#).unwrap(),
                    )?,
                    usage_anchor: None,
                    route_id: "test".into(),
                    prompt_cache_key: "abcd1234".into(),
                    system_digest: "system".into(),
                    tool_digest: "tools".into(),
                    request: (turn / sessions.len() + 1) as i64,
                    attempts: 1,
                    invalidation: "first-request".into(),
                    continuation: "full".into(),
                    usage_reported: Some(1),
                    cache_read_reported: None,
                    cache_write_reported: None,
                    timing: Some(session::Document::new(
                        parse_json(r#"{"generatedTokens":7,"generationDurationNs":1000000000}"#)
                            .unwrap(),
                    )?),
                    cost: Some(0.25),
                    tokens: session::Document::new(
                        parse_json(
                            r#"{"input":17,"output":7,"reasoning":0,"cache":{"read":0,"write":0}}"#,
                        )
                        .unwrap(),
                    )?,
                    time_created: now,
                    outcome: Some("completed".into()),
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
        if turn % 6 == 5 {
            let start = Instant::now();
            for consume in [usage_cells::consume, workspace_view::consume] {
                assert!(
                    (0..256).any(|_| consume(&client).unwrap().position.behind() == 0),
                    "consumer failed to catch up"
                );
            }
            eprintln!(
                "turns={} bytes={} projection_us={}",
                turn + 1,
                fs::metadata(&path).unwrap().len(),
                start.elapsed().as_micros()
            );
            let before_resume = fs::metadata(&path).unwrap().len();
            for session in sessions {
                let (_subscriber, recovery) = feed
                    .subscribe_durable_session(checkpoint::id(session), || {})
                    .unwrap();
                let rows = recovery.page(recovery.sequence - 8, 8).unwrap();
                assert_eq!(rows.len(), 8);
                assert_eq!(rows.last().unwrap().seq, recovery.sequence);
            }
            assert_eq!(fs::metadata(&path).unwrap().len(), before_resume);
            let start = Instant::now();
            let before_poll = fs::metadata(&path).unwrap().len();
            for _ in 0..8 {
                assert_eq!(usage_cells::consume(&client).unwrap().position.behind(), 0);
                assert_eq!(
                    workspace_view::consume(&client).unwrap().position.behind(),
                    0
                );
            }
            eprintln!(
                "caught_up_polls=16 elapsed_us={} bytes_before={} bytes_after={}",
                start.elapsed().as_micros(),
                before_poll,
                fs::metadata(&path).unwrap().len()
            );
        }
    }
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert!(dispatch_start.lock().unwrap().is_empty());
    drop(monitor);
    let allocation_count = ALLOCATIONS.load(Ordering::Relaxed) - count_start;
    let allocated = ALLOCATED.load(Ordering::Relaxed) - allocation_start;
    latency.sort_unstable();
    eprintln!(
        "initial={initial} heap_requested_bytes={allocated} allocations={allocation_count} turn_and_dispatch_p50_us={} p95_us={}",
        latency[12], latency[22]
    );
    {
        let mut times = dispatch_times.lock().unwrap();
        times.sort_unstable();
        eprintln!(
            "journal_batches={} commit_to_feed_wake_p50_us={} p95_us={}",
            times.len(),
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
    }
    drop(reader);
    assert_eq!(
        store.prepare_pruning(1, |_| Ok(u64::MAX)).unwrap(),
        backup::Status::Ready
    );
    let saved = fs::read(backup::path(&path)).unwrap();
    let history = transcript(&store, sessions[0]);
    assert!(history.len() >= 16);
    let expected = service.get(&checkpoint::id(sessions[0])).unwrap().unwrap();
    drop((service, feed, client));
    store.shutdown().unwrap();
    footprint(&path, "after turns");
    let store = Store::open(&path, Options::core(), catalog).unwrap();
    assert_eq!(
        Service::new(store.client())
            .get(&checkpoint::id(sessions[0]))
            .unwrap()
            .unwrap(),
        expected
    );
    store
        .submit(move |tx| session::delete(tx, &sessions[2].into()))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(transcript(&store, sessions[0]), history);
    store.shutdown().unwrap();
    footprint(&path, "after child deletion");
    let mut command = dir.command("test-v1", "latest");
    const PASSWORD: &str = "growth-fixture";
    command
        .env("YCODING_DB", &path)
        .env("YCODING_PASSWORD", PASSWORD);
    let mut runtime = launcher::Runtime::spawn(command, &["--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let url = launcher::string(&ready, "url");
    let address = url.strip_prefix("http://").unwrap().parse().unwrap();
    let mut client = support::Client::open(address, &[("authorization", support::basic(PASSWORD))])
        .await
        .unwrap();
    use prost::Message;
    use ycoding_protocol::v5;
    let listed: v5::SessionListResult = support::success(
        client
            .call(
                "session.list",
                support::machine(),
                v5::SessionListRequest {
                    query: Default::default(),
                }
                .encode_to_vec(),
            )
            .await,
    );
    let ids = listed
        .data
        .data
        .items
        .iter()
        .map(|row| support::units(&row.id))
        .collect::<Vec<_>>();
    assert!(ids.iter().any(|id| id == sessions[0]), "{ids:?}");
    assert!(!ids.iter().any(|id| id == sessions[2]), "{ids:?}");
    drop(client);
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    eprintln!(
        "after native restart: primary={} selected_analytics_dir_bytes={} backup={}",
        fs::metadata(&path).unwrap().len(),
        files_below(&dir.0.join("workload.redb.analytics")),
        saved.len()
    );
    assert_eq!(fs::read(backup::path(&path)).unwrap(), saved);
}
