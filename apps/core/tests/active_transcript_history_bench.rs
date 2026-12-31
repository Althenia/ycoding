use futures_util::future::{Either, select};
use ring::digest;
use serde_json::json;
use std::{
    collections::VecDeque,
    io::Write,
    ops::Bound,
    path::PathBuf,
    pin::pin,
    sync::{Arc, OnceLock, Weak},
    time::{Duration, Instant},
};
use ycoding_ai::llm;
use ycoding_core::{
    event_feed::{Data, Feed, Payload, Scope, Subscriber, ephemeral::Fragment},
    exec::{
        self,
        budgets::{BudgetRegistry, CacheOwner, EventLane, MIB},
        governor::Governor,
        lifecycle::Registry,
    },
    generation_activity,
    observability::memory::Scalar,
    resources::{attachment_store, tool_output_store},
    session::{
        compaction::{self, Input, LiveState},
        compaction_execution, compaction_gate,
        compaction_job::{AdmitInput, Lease, Target},
        compaction_policy::{self, Resolved},
        context_manifest::payload_digest,
        context_pressure,
        generation_meter::{Meter, Outcome},
        history::{self, Earlier, Position, SessionSnapshot},
        history_pruning, live_state,
        pending::{Promotion, Request},
        read_pipeline::ReadPipeline,
        readable,
        runner::{Clock, WallClock},
        step_boundary,
        store::Service,
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonObject, JsonValue, event, model, parse_json, provider_request,
    schema::NonNegativeInt, session, session_compaction, session_delivery::Delivery,
    session_message, session_pending, stringify_json,
};
use ycoding_store::{
    Client, IndexOrder, Metadata, ObserverCounts, Options, ReadStatement, ReadUsage, Store,
    TableSpec, backup, native,
    session::{self as tables, MessageTable, TranscriptBodyTable, TranscriptRowTable},
};

#[path = "session_support/checkpoint.rs"]
mod checkpoint;
#[path = "session_support/mod.rs"]
mod support;

const LONG: &str = "ses_one";
const SHORT: &str = "ses_two";
const PROMPT: &str = "Check the retained paragraph.";
const REMOVED: &str = "Unconsumed marker for explicit removal.";
const PAGE: usize = 100;
const DELTA: usize = 200;
const TAIL: usize = 20;
const INPUT_CAP: i64 = 200_000;
const CACHE: CacheOwner = CacheOwner::HistoricalTranscriptWindows;
const CACHE_PAGES: usize = 128;
const VIEW_PAGES: usize = 3;
const CYCLES: usize = 6;
const WARMUP: usize = 4;
const SAMPLES: usize = 32;

fn rows() -> usize {
    let count = std::env::var("YCODING_BENCH_ROWS")
        .unwrap()
        .parse()
        .unwrap();
    assert!(matches!(count, 1_000 | 10_000 | 100_000));
    count
}

fn directory() -> PathBuf {
    let path = PathBuf::from(std::env::var_os("YCODING_BENCH_DATA").unwrap());
    let root = std::env::temp_dir().canonicalize().unwrap();
    assert_eq!(path.parent().unwrap().canonicalize().unwrap(), root);
    assert_eq!(path.file_name().unwrap(), "history");
    assert!(!path.is_symlink());
    path
}

fn identity() -> Metadata {
    Metadata::new(*b"yc-history-bench", rows() as u64)
}

fn open() -> Store {
    let path = directory().join("core.redb");
    assert!(path.is_file() && !path.is_symlink());
    let store = Store::open(
        path,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap();
    assert_eq!(store.metadata(), &identity());
    store
}

fn report(record: serde_json::Value) {
    println!("history_bench {record}");
}

fn close(store: Store) {
    let client = store.client();
    store.shutdown().unwrap();
    assert_eq!(client.active_snapshots(), 0);
    assert_eq!(client.observer_counts(), ObserverCounts::default());
    assert_eq!(cached_bytes(), 0);
    memory("after_shutdown", 0);
    let resources = Registry::global()
        .snapshot_all()
        .into_iter()
        .filter_map(|(class, counts)| {
            assert_eq!(
                counts.cleanup_failures,
                0,
                "{} cleanup failed",
                class.as_str()
            );
            (counts.created > 0).then(|| json!({
                "class":class.as_str(), "peak":counts.peak, "created":counts.created,
                "released":counts.released, "active":counts.active, "bytes":counts.retained_bytes,
            }))
        })
        .collect::<Vec<_>>();
    report(
        json!({"metric":"closed","snapshots":client.active_snapshots(),"cache_bytes":cached_bytes(),
        "observers":0,"retiring_projections":ReadPipeline::retiring_jobs(),"resources":resources}),
    );
}

fn distribution(name: &str, cycle: usize, samples: Vec<u64>) {
    let n = samples.len();
    assert!(n > 0);
    let mut ordered = samples.clone();
    ordered.sort_unstable();
    report(
        json!({"metric":name,"cycle":cycle,"n":n,"p50_ns":ordered[n.div_ceil(2)-1],
        "p95_ns":ordered[(95*n).div_ceil(100)-1],"max_ns":ordered[n-1],"samples_ns":samples}),
    );
}

fn ns(started: Instant) -> u64 {
    started.elapsed().as_nanos().try_into().unwrap()
}

fn cached_bytes() -> u64 {
    let registry = BudgetRegistry::global();
    let bytes = registry.owner_usage(CACHE).physical_bytes;
    assert!(bytes <= CACHE.budget().hard_bytes);
    assert!(registry.total_physical_bytes() <= registry.total_hard_bytes());
    bytes
}

#[cfg(target_os = "macos")]
fn disk_io() -> Option<[u64; 2]> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    let status = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            libc::RUSAGE_INFO_V4,
            usage.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return None;
    }
    let usage = unsafe { usage.assume_init() };
    Some([usage.ri_diskio_bytesread, usage.ri_diskio_byteswritten])
}

#[cfg(target_os = "linux")]
fn disk_io() -> Option<[u64; 2]> {
    let counters = std::fs::read_to_string("/proc/self/io").ok()?;
    let bytes = |key: &str| {
        counters
            .lines()
            .find_map(|s| s.strip_prefix(key))?
            .trim()
            .parse()
            .ok()
    };
    Some([bytes("read_bytes:")?, bytes("write_bytes:")?])
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn disk_io() -> Option<[u64; 2]> {
    None
}

fn memory(stage: &str, cycle: usize) {
    let sample = Scalar::sample();
    let registry = BudgetRegistry::global();
    let policy = Governor::global().current();
    report(json!({"metric":"memory","stage":stage,"cycle":cycle,
        "rss_bytes":sample.rss_bytes,"peak_rss_bytes":sample.peak_rss_bytes,
        "governor_mode":format!("{:?}",policy.mode),"pressure":format!("{:?}",policy.pressure),
        "optional_cpu_permits":Governor::global().active_optional_cpu_permits(),
        "footprint_bytes":sample.footprint_bytes,"managed_bytes":registry.total_physical_bytes(),
        "disk_read_write_bytes":disk_io(),
        "cache_bytes":cached_bytes(),"explicit_evictions":registry.owner_usage(CACHE).evictions}));
}

fn reads(name: &str, before: &ReadUsage, statement: &ReadStatement) -> usize {
    let after = statement.usage();
    let count = |table: &str| {
        after.tables.get(table).copied().unwrap_or_default()
            - before.tables.get(table).copied().unwrap_or_default()
    };
    let bodies = count(TranscriptBodyTable::NAME);
    let messages = count(MessageTable::NAME);
    report(
        json!({"metric":name,"row_work":after.work-before.work,"rows_read":after.rows-before.rows,
        "descriptors":count(TranscriptRowTable::NAME),"bodies":bodies,"canonical_messages":messages}),
    );
    bodies + messages
}

fn png() -> Vec<u8> {
    let pixels = (0..128u32 * 128)
        .flat_map(|i| [i as u8, (i / 128) as u8, i.wrapping_mul(67) as u8, 255])
        .collect();
    photon_rs::PhotonImage::new(pixels, 128, 128).get_bytes()
}

#[test]
#[ignore = "manual: create the stopped native store for message_count_client_seed"]
fn history_initialize() {
    let root = directory();
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("images")).unwrap();
    std::fs::write(root.join("images/fixture.png"), png()).unwrap();
    let store = Store::initialize(
        root.join("core.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        identity(),
    )
    .unwrap();
    store.submit(support::seed).unwrap().wait().unwrap();
    for owner in [LONG, SHORT] {
        checkpoint::session(&store, owner);
    }
    close(store);
}

struct View {
    service: Service,
    pipeline: Arc<ReadPipeline>,
    activity: generation_activity::Service,
    statement: ReadStatement,
}

impl View {
    fn new(client: &Client) -> Self {
        let statement = client.read_statement(usize::MAX);
        let service = Service::new(statement.client().clone());
        let pipeline = ReadPipeline::for_client(statement.client());
        Self {
            service,
            pipeline,
            activity: generation_activity::Service::new(0, 0),
            statement,
        }
    }

    async fn page(&self, owner: &str, position: Position) -> (u64, SessionSnapshot) {
        let id = checkpoint::id(owner);
        let started = Instant::now();
        let (page, _) = self
            .service
            .snapshot_conditional_async(&id, PAGE, position, &self.activity, None)
            .await
            .unwrap();
        let elapsed = ns(started);
        assert_eq!(page.session.id, id);
        assert!((1..=PAGE).contains(&page.messages.len()));
        assert_eq!(page.messages.len(), page.revisions.len());
        assert_eq!(page.messages.len(), page.cursors.len());
        cached_bytes();
        (elapsed, page)
    }
}

fn message_number(message: &session_message::Info, owner: &str) -> usize {
    let prefix = if owner == LONG { "msg_" } else { "msg_two_" };
    let name = message.id().as_lossless().as_str().unwrap();
    let digits = name.strip_prefix(prefix).expect("wrong Session");
    assert_eq!(digits.len(), 7);
    digits.parse().unwrap()
}

fn check_page(page: &SessionSnapshot, owner: &str, first: usize) {
    for (i, row) in page.messages.iter().enumerate() {
        assert_eq!(message_number(row, owner), first + i);
    }
}

fn payload_bytes(page: &SessionSnapshot) -> usize {
    page.messages
        .iter()
        .map(|row| stringify_json(&row.encode()).len())
        .sum()
}

#[test]
#[ignore = "manual: one process-cold open followed by warmed opens and Session switches"]
fn history_open() {
    let count = rows();
    memory("before_open", 0);
    let clock = Instant::now();
    let store = open();
    let store_ns = ns(clock);
    let runtime = compio::runtime::Runtime::new().unwrap();
    let start = Instant::now();
    let view = View::new(&store);
    let service_ns = ns(start);
    runtime.block_on(async {
        let before = view.statement.usage();
        let (elapsed, cold) = view.page(LONG, Position::Newest).await;
        let end_to_end = ns(clock);
        report(json!({"metric":"store_open","ns":store_ns}));
        report(json!({"metric":"service_start","ns":service_ns}));
        report(
            json!({"metric":"service_start_reads","row_work":before.work,"rows_read":before.rows}),
        );
        let fetched = reads("cold_reads", &before, &view.statement);
        assert_eq!(fetched, PAGE);
        assert_eq!(
            view.statement.usage().tables.get(MessageTable::NAME),
            before.tables.get(MessageTable::NAME)
        );
        assert_eq!(cold.messages.len(), PAGE);
        check_page(&cold, LONG, count - PAGE + 1);
        assert!(cold.after.is_none() && cold.before.is_some());
        report(
            json!({"metric":"cold_open","ns":elapsed,"including_store_ns":end_to_end,
            "payload_bytes":payload_bytes(&cold)}),
        );
        memory("cold", 0);
        view.pipeline.sync().await.unwrap();
        drop(cold);
        for _ in 0..WARMUP {
            view.page(LONG, Position::Newest).await;
        }
        let before = view.statement.usage();
        let mut warm = Vec::new();
        let mut prior = None;
        let mut reused = 0;
        for _ in 0..SAMPLES {
            let (elapsed, page) = view.page(LONG, Position::Newest).await;
            warm.push(elapsed);
            check_page(&page, LONG, count - PAGE + 1);
            let first = Arc::downgrade(&page.messages[0]);
            if prior.as_ref().is_some_and(|old| first.ptr_eq(old)) {
                reused += 1;
            }
            prior = Some(first);
        }
        assert_eq!(reads("warm_reads", &before, &view.statement), 0);
        assert_eq!(reused, SAMPLES - 1);
        distribution("warm_open", 0, warm);
        report(
            json!({"metric":"cache_reuse","warmup":WARMUP,"hits":reused,"comparisons":SAMPLES-1}),
        );
        let mut switches = Vec::new();
        for _ in 0..SAMPLES {
            for (owner, end) in [(SHORT, DELTA), (LONG, count)] {
                let (elapsed, page) = view.page(owner, Position::Newest).await;
                assert_eq!(page.messages.len(), PAGE);
                check_page(&page, owner, end - PAGE + 1);
                switches.push(elapsed);
            }
        }
        distribution("switch", 0, switches);
        memory("steady", 0);
        assert!((1..=CACHE_PAGES).contains(&view.pipeline.trim_transcript_cache(0)));
        assert!(prior.unwrap().upgrade().is_none());
        assert_eq!(cached_bytes(), 0);
    });
    drop(view);
    close(store);
}

#[derive(Default)]
struct Pages {
    first: Vec<Weak<session_message::Info>>,
    hits: usize,
    released: usize,
    peak: usize,
}

impl Pages {
    fn retire(&mut self) {
        let before = self.first.len();
        self.first.retain(|row| row.strong_count() > 0);
        self.released += before - self.first.len();
    }

    fn observe(&mut self, page: &SessionSnapshot) {
        self.retire();
        let row = Arc::downgrade(&page.messages[0]);
        if self.first.iter().any(|old| old.ptr_eq(&row)) {
            self.hits += 1;
        } else {
            self.first.push(row);
            self.peak = self.peak.max(self.first.len());
        }
        assert!(self.first.len() <= CACHE_PAGES + VIEW_PAGES);
    }
}

async fn scroll(view: &View, count: usize, cycle: usize, probes: &mut Pages) {
    let mut window = VecDeque::new();
    let mut peak = 0;
    let mut payload_peak = 0;
    let mut peak_cache = 0;
    let mut payload_total = 0;
    let mut position = Position::Newest;
    let mut next = count;
    let mut older = Vec::new();
    let mut newer = Vec::new();
    let (hits, released) = (probes.hits, probes.released);
    let before = view.statement.usage();
    loop {
        if window.len() == VIEW_PAGES {
            window.pop_front();
        }
        let forward = matches!(position, Position::After(_));
        let initial = matches!(position, Position::Newest);
        let (elapsed, page) = view.page(LONG, position).await;
        let n = page.messages.len();
        probes.observe(&page);
        if forward {
            newer.push(elapsed);
            check_page(&page, LONG, next + 1);
            next += n;
        } else {
            if !initial {
                older.push(elapsed);
            }
            check_page(&page, LONG, next + 1 - n);
            next -= n;
        }
        let payload = payload_bytes(&page);
        payload_total += payload;
        peak_cache = peak_cache.max(cached_bytes());
        assert!(payload <= 8 * MIB as usize);
        window.push_back((page, payload));
        let resident: usize = window.iter().map(|(page, _)| page.messages.len()).sum();
        let bytes: usize = window.iter().map(|(_, bytes)| bytes).sum();
        peak = peak.max(resident);
        payload_peak = payload_peak.max(bytes);
        assert!(resident <= VIEW_PAGES * PAGE && bytes <= VIEW_PAGES * 8 * MIB as usize);
        let page = &window.back().unwrap().0;
        if forward {
            let Some(cursor) = &page.after else {
                assert_eq!(next, count);
                break;
            };
            position = Position::After(cursor.clone());
        } else if let Some(cursor) = &page.before {
            position = Position::Before(cursor.clone());
        } else {
            assert_eq!(next, 0);
            next = n;
            position = Position::After(page.after.clone().expect("oldest has a successor"));
        }
    }
    let reads_total = older.len() + newer.len() + 1;
    assert!(older.len() + 1 >= count.div_ceil(PAGE) && newer.len() + 1 >= count.div_ceil(PAGE));
    let pages = window.len();
    drop(window);
    probes.retire();
    assert!(probes.first.len() <= CACHE_PAGES);
    if count > PAGE * CACHE_PAGES {
        assert!(
            probes.released > released,
            "no release during a full traversal"
        );
    }
    distribution("before", cycle, older);
    distribution("after", cycle, newer);
    reads("cycle_reads", &before, &view.statement);
    report(json!({"metric":"window","cycle":cycle,"peak_messages":peak,
        "peak_payload_bytes":payload_peak,"returned_payload_bytes":payload_total,
        "peak_cache_bytes":peak_cache,"pages":pages,"page_reads":reads_total,
        "first_row_reuses":probes.hits-hits,"first_rows_released":probes.released-released,
        "peak_live_first_rows":probes.peak,"cached_first_rows":probes.first.len()}));
}

#[test]
#[ignore = "manual: six full cursor round trips, idle sampling, eviction and reference release"]
fn history_scroll() {
    memory("before_scroll", 0);
    let store = open();
    let view = View::new(&store);
    let count = rows();
    let budget = CACHE.budget();
    assert!(
        budget.idle_bytes <= 8 * MIB
            && budget.active_bytes <= 20 * MIB
            && budget.hard_bytes <= 32 * MIB
    );
    let runtime = compio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        view.pipeline.sync().await.unwrap();
        let (_, warmup) = view.page(LONG, Position::Newest).await;
        let mut probes = Pages::default();
        probes.observe(&warmup);
        drop(warmup);
        for cycle in 1..=CYCLES {
            scroll(&view, count, cycle, &mut probes).await;
            memory("cycle", cycle);
        }
        let active = view
            .pipeline
            .trim_transcript_cache(budget.active_bytes as usize);
        assert!(cached_bytes() <= budget.active_bytes);
        memory("active_trim", 0);
        exec::sleep_local(Duration::from_secs(60)).await;
        memory("idle_60s_before_trim", 0);
        let idle = view
            .pipeline
            .trim_transcript_cache(budget.idle_bytes as usize);
        assert!(cached_bytes() <= budget.idle_bytes);
        memory("idle_trim", 0);
        let released = view.pipeline.trim_transcript_cache(0);
        assert!((1..=CACHE_PAGES).contains(&(active + idle + released)));
        assert_eq!(cached_bytes(), 0);
        probes.retire();
        assert!(probes.first.is_empty());
        report(
            json!({"metric":"trim","active":active,"idle":idle,"released":released,
            "first_rows_released":probes.released,"remaining_first_rows":probes.first.len()}),
        );
        memory("released", 0);
    });
    drop(view);
    close(store);
}

#[test]
fn history_windows_are_session_scoped_bounded_and_released() {
    let store = support::store();
    let view = View::new(&store);
    compio::runtime::Runtime::new().unwrap().block_on(async {
        let other = checkpoint::id(SHORT);
        let empty = view
            .service
            .snapshot_staged_async(&other, PAGE, None, &view.activity)
            .await
            .unwrap();
        assert!(empty.messages.is_empty() && empty.after.is_none() && empty.before.is_none());
        checkpoint::user(&view.service, LONG, "Owned", 1).await;
        view.pipeline.sync().await.unwrap();
        let (_, page) = view.page(LONG, Position::Newest).await;
        let cursor = page.cursors[0].clone();
        for position in [Position::Before(cursor.clone()), Position::After(cursor)] {
            assert!(matches!(
                view.service
                    .snapshot_conditional_async(&other, PAGE, position, &view.activity, None)
                    .await,
                Err(ycoding_store::Error::Domain {
                    kind: "invalid_cursor",
                    ..
                })
            ));
        }
        assert_eq!(view.page(LONG, Position::Newest).await.1, page);
        let reference = Arc::downgrade(&page.messages[0]);
        drop(page);
        assert!(cached_bytes() > 0);
        view.pipeline.trim_transcript_cache(0);
        assert!(reference.upgrade().is_none());

        let count = CACHE_PAGES + 1;
        store
            .submit(move |tx| {
                tables::reserve_sequence(tx, &SHORT.into(), count as i64)?;
                let data = parse_json(r#"{"text":"History window","time":{"created":1}}"#).unwrap();
                for seq in 1..=count {
                    MessageTable::insert(
                        tx,
                        &tables::Message {
                            id: format!("msg_two_{seq:07}").into(),
                            session_id: SHORT.into(),
                            type_: "synthetic".into(),
                            seq: seq as i64,
                            time_created: 1,
                            time_updated: 1,
                            data: data.clone(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        view.pipeline.sync().await.unwrap();
        let mut probes = Pages::default();
        let mut position = Position::Oldest;
        for seq in 1..=count {
            let (page, _) = view
                .service
                .snapshot_conditional_async(&other, 1, position, &view.activity, None)
                .await
                .unwrap();
            assert_eq!(page.messages.len(), 1);
            check_page(&page, SHORT, seq);
            probes.observe(&page);
            assert!(cached_bytes() <= 32 * MIB);
            if seq == count {
                assert!(page.after.is_none());
                break;
            }
            position = Position::After(page.after.unwrap());
        }
        probes.retire();
        assert!(probes.released > 0 && probes.first.len() <= CACHE_PAGES);
        assert!((1..=CACHE_PAGES).contains(&view.pipeline.trim_transcript_cache(0)));
        probes.retire();
        assert_eq!(probes.released, count);
        assert!(probes.first.is_empty());
    });
    drop(view);
    close(store);
}

#[test]
#[ignore = "manual: append the same 200 mixed rows outside the fixed-delta measurement"]
fn history_delta() {
    let store = open();
    let snapshot = store.snapshot().unwrap();
    let checkpoint = history_pruning::checkpoint(&snapshot, &checkpoint::id(LONG))
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint.state.revision, 1);
    let base = tables::latest_sequence(&snapshot, &LONG.into()).unwrap();
    let delta = tables::messages(
        &snapshot,
        &SHORT.into(),
        Bound::Unbounded,
        Bound::Unbounded,
        IndexOrder::Ascending,
        None,
        DELTA + 1,
    )
    .unwrap();
    assert_eq!(delta.len(), DELTA);
    drop(snapshot);
    store
        .submit(move |tx| {
            tables::reserve_sequence(tx, &LONG.into(), base + DELTA as i64)?;
            for entry in delta {
                let mut row = entry.record;
                row.id = format!("msg_delta_{:07}", row.seq).into();
                row.session_id = LONG.into();
                if row.type_.as_str() == Some("user") {
                    let JsonValue::Object(data) = &mut row.data else {
                        panic!("expected a user message")
                    };
                    data.insert(
                        "text".into(),
                        JsonValue::String(format!("Delta {} {}", row.seq, "d".repeat(232)).into()),
                    );
                } else if let JsonValue::Object(data) = &mut row.data
                    && let Some(JsonValue::Array(parts)) = data.get_mut(&"content".into())
                    && let Some(JsonValue::Object(part)) = parts.first_mut()
                    && let Some(call) = part.get_mut(&"id".into())
                {
                    *call = JsonValue::String(format!("call_delta_{}", row.seq).into());
                }
                row.seq += base;
                MessageTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    close(store);
}

fn admission(owner: &str, message: &str, through: i64, revision: i64) -> AdmitInput {
    AdmitInput {
        id: None,
        session: checkpoint::id(owner),
        trigger: session_compaction::Trigger::Automatic,
        requested_through_message: checkpoint::message_id(message),
        requested_through_seq: through,
        base_context_revision: revision,
        target_max_input_tokens: compaction_gate::target_input_tokens(INPUT_CAP),
        config_digest: compaction_policy::admission_digest(&policy()),
        pressure: None,
    }
}

fn policy() -> Resolved {
    Resolved {
        keep_recent_messages: TAIL as i64,
        ..Resolved::default()
    }
}

fn request(owner: &str, suffix: &str, text: &str) -> Request {
    let mut metadata = JsonObject::new();
    metadata.insert("inputOrigin".into(), JsonValue::String("direct".into()));
    Request {
        id: checkpoint::message_id(&format!("msg_{owner}_{suffix}")),
        session_id: checkpoint::id(owner),
        input: session_pending::Message::User(session_pending::UserMessage {
            data: session_pending::UserData {
                text: text.into(),
                metadata: Some(metadata),
                files: None,
                agents: None,
            },
            delivery: Delivery::Steer,
        }),
        event_id: event::Id::new(format!("evt_{owner}_{suffix}")).unwrap(),
        created: WallClock.now(),
    }
}

async fn promote(service: &Service, request: &Request) -> u64 {
    let started = Instant::now();
    service.admit(request.clone()).await.unwrap();
    assert_eq!(
        service
            .promote_input(
                &request.session_id,
                request.id.as_lossless(),
                WallClock.now()
            )
            .await
            .unwrap(),
        Promotion::Promoted
    );
    ns(started)
}

struct Stream {
    owner: &'static str,
    assistant: session_message::Id,
    meter: Meter,
    subscription: Option<Subscriber>,
    text: String,
    submitted: Instant,
}

fn select_foreground(client: Client, expected: &session_message::Id) {
    let statement = client.read_statement(usize::MAX);
    let service = Service::new(statement.client().clone());
    let before = statement.usage();
    let started = Instant::now();
    let selected = service.model_history(&checkpoint::id(LONG)).unwrap();
    let elapsed = ns(started);
    let fetched = reads("foreground_selection_reads", &before, &statement);
    assert!(
        (TAIL + DELTA..=2 * (TAIL + DELTA + 1)).contains(&fetched),
        "foreground accessed {fetched} message rows"
    );
    let mut messages = selected
        .iter()
        .map(|entry| &entry.message)
        .filter(|message| !matches!(message, session_message::Info::Compaction(_)));
    let Some(session_message::Info::Synthetic(summary)) = messages.next() else {
        panic!("missing the active checkpoint during a later draft")
    };
    assert!(
        summary
            .id
            .as_lossless()
            .as_str()
            .unwrap()
            .starts_with("msg_compaction_")
    );
    for n in rows() - TAIL + 1..=rows() {
        assert_eq!(message_number(messages.next().unwrap(), LONG), n);
    }
    for n in 1..=DELTA {
        assert_eq!(
            messages.next().unwrap().id(),
            &checkpoint::message_id(&format!("msg_delta_{n:07}"))
        );
    }
    assert_eq!(messages.next().unwrap().id(), expected);
    assert!(messages.next().is_none());
    let estimated = selected
        .iter()
        .map(|entry| context_pressure::estimate_json(&entry.message.encode()))
        .sum::<i64>();
    assert!(estimated < INPUT_CAP);
    report(
        json!({"metric":"foreground_selection","ns":elapsed,"entries":selected.len(),
        "stored_json_tokens_estimate":estimated,"input_cap":INPUT_CAP,"before_publication":true}),
    );
}

impl Stream {
    async fn start(view: &View, owner: &'static str, at: Instant, client: Client) -> Self {
        let prompt = request(owner, "prompt", PROMPT);
        let submitted = Instant::now();
        let elapsed = promote(&view.service, &prompt).await;
        report(json!({"metric":"admit_promote","session":owner,"ns":elapsed}));
        if owner == LONG {
            let expected = prompt.id.clone();
            exec::spawn_blocking(move || select_foreground(client, &expected))
                .await
                .unwrap();
        }
        let now = WallClock.now();
        checkpoint::publish(&view.service, owner, "session.execution.started.1", now, "").await;
        checkpoint::publish(
            &view.service,
            owner,
            "session.input.consumed.1",
            now,
            &format!(r#", "inputIDs":["msg_{owner}_prompt"]"#),
        )
        .await;
        let assistant = checkpoint::message_id(&format!("msg_{owner}_reply"));
        let field = format!(r#", "assistantMessageID":"msg_{owner}_reply""#);
        let model = r#"{"providerID":"local","id":"history"}"#;
        checkpoint::publish(
            &view.service,
            owner,
            "session.step.started.1",
            now,
            &format!(r#"{field},"agent":"build","model":{model}"#),
        )
        .await;
        checkpoint::publish(
            &view.service,
            owner,
            "session.text.started.1",
            now,
            &format!(r#"{field},"ordinal":0"#),
        )
        .await;
        let mut meter = view.activity.start(
            prompt.session_id,
            provider_request::Id::new(format!("prq_{owner}")).unwrap(),
            1,
            model::Ref::decode(&parse_json(model).unwrap()).unwrap(),
            Arc::new(move || ns(at)),
        );
        meter.waiting(ns(at));
        Self {
            owner,
            assistant,
            meter,
            subscription: None,
            text: String::new(),
            submitted,
        }
    }

    fn subscribe(&mut self, feed: &Feed, after: Option<u64>) {
        self.subscription = Some(
            feed.subscribe(Scope::Session(checkpoint::id(self.owner)), after, || {})
                .unwrap(),
        );
    }

    fn send(&mut self, feed: &Feed, at: Instant, index: usize) -> u64 {
        let text = format!("{}:{index:03} ", self.owner);
        let delta = llm::Event::TextDelta(llm::DeltaEvent {
            id: "text".into(),
            text: text.as_str().into(),
            provider_metadata: None,
        });
        let event = Data::SessionTextDelta(Box::new(Fragment {
            session_id: checkpoint::id(self.owner),
            assistant_message_id: self.assistant.clone(),
            ordinal: NonNegativeInt::new(0).unwrap(),
            delta: text.as_str().into(),
        }));
        let reconnect = index % 8 == 7;
        let position = feed.watermark();
        if reconnect {
            self.subscription.take();
        }
        let started = Instant::now();
        assert!(self.meter.observe(&delta, ns(at)).is_some());
        feed.emit(event, None).unwrap();
        if reconnect {
            self.subscribe(feed, Some(position));
        }
        let subscriber = self.subscription.as_ref().unwrap();
        let item = subscriber.next().unwrap().expect("missing delta");
        let elapsed = ns(started);
        let Payload::Ephemeral(item) = &item.payload else {
            panic!("expected a live event")
        };
        let Data::SessionTextDelta(fragment) = &item.data else {
            panic!("expected text")
        };
        assert_eq!(fragment.session_id, checkpoint::id(self.owner));
        assert_eq!(fragment.assistant_message_id, self.assistant);
        assert_eq!(fragment.delta.as_str(), Some(text.as_str()));
        assert_eq!(
            item.metadata
                .as_ref()
                .unwrap()
                .get(&"ycoding.offset".into()),
            Some(&JsonValue::Number(self.text.encode_utf16().count() as f64))
        );
        assert!(subscriber.next().unwrap().is_none());
        self.text.push_str(&text);
        if index == 0 {
            report(
                json!({"metric":"admission_to_synthetic_first_delta","session":self.owner,
                "ns":ns(self.submitted)}),
            );
        }
        if reconnect {
            let replies = feed.replies(&checkpoint::id(self.owner));
            assert_eq!(replies.len(), 1);
            let Some(JsonValue::Object(parts)) =
                replies[self.assistant.as_lossless()].get(&"text".into())
            else {
                panic!("fragment replay lost the in-flight reply")
            };
            assert_eq!(
                parts.get(&"0".into()),
                Some(&JsonValue::String(self.text.as_str().into()))
            );
        }
        elapsed
    }

    async fn finish(mut self, service: &Service, at: Instant) {
        self.subscription.take();
        let owner = self.owner;
        report(json!({"metric":"synthetic_output","session":owner,
            "streamed_bytes":self.text.len(),"estimated_tokens":self.meter.output_tokens()}));
        let now = WallClock.now();
        let field = format!(r#", "assistantMessageID":"msg_{owner}_reply""#);
        checkpoint::publish(
            service,
            owner,
            "session.text.ended.1",
            now,
            &format!(r#"{field},"ordinal":0,"text":"{}""#, self.text),
        )
        .await;
        if owner == SHORT {
            let cancel = Instant::now();
            assert!(self.meter.settle(Outcome::Cancelled, ns(at)));
            checkpoint::publish(
                service,
                owner,
                "session.step.failed.1",
                now,
                &format!(r#"{field},"error":{{"type":"aborted","message":"Cancelled"}}"#),
            )
            .await;
            checkpoint::publish(
                service,
                owner,
                "session.execution.interrupted.1",
                now,
                r#", "reason":"user""#,
            )
            .await;
            report(json!({"metric":"synthetic_cancel","ns":ns(cancel)}));
        } else {
            assert!(self.meter.settle(Outcome::Completed, ns(at)));
            checkpoint::publish(service, owner, "session.step.ended.1", now,
                &format!(r#"{field},"finish":"stop","cost":0,"costReported":false,"tokens":{{"input":8,"output":{},"reasoning":0,"cache":{{"read":0,"write":0}}}}"#, self.meter.output_tokens())).await;
            checkpoint::publish(service, owner, "session.execution.succeeded.1", now, "").await;
        }
    }
}

async fn overlap(view: &View, client: Client, boundary: i64) {
    let id = checkpoint::id(LONG);
    let queue = view.service.compaction_pending(&id).await.unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].status.as_str(), Some("running"));
    let duplicate = view
        .service
        .compaction_admit(
            admission(LONG, &format!("msg_delta_{DELTA:07}"), boundary, 1),
            WallClock.now(),
        )
        .await
        .unwrap();
    assert_eq!(queue[0].id, duplicate.id);
    let steps = step_boundary::for_client(&client);
    let feed = {
        let client = client.clone();
        exec::spawn_blocking(move || Feed::attach(&client))
            .await
            .unwrap()
    };
    let at = Instant::now();
    let foreground = steps.step_guard(&id).await;
    report(json!({"metric":"step_guard","ns":ns(at),"before_publication":true}));
    let mut streams = [
        Stream::start(view, LONG, at, client.clone()).await,
        Stream::start(view, SHORT, at, client).await,
    ];
    assert_eq!(view.activity.active(), streams.len());
    let feed = drain(feed).await;
    let baseline = feed.subscribers();
    for stream in &mut streams {
        stream.subscribe(&feed, None);
    }
    let mut live = Vec::new();
    let mut reconnect = Vec::new();
    let mut snapshots = Vec::new();
    let mut peak_items = 0;
    let mut peak_bytes = 0;
    for index in 0..SAMPLES {
        for stream in &mut streams {
            let elapsed = stream.send(&feed, at, index);
            if index % 8 == 7 {
                reconnect.push(elapsed)
            } else {
                live.push(elapsed)
            }
        }
        assert_eq!(feed.subscribers(), baseline + streams.len());
        let lane = BudgetRegistry::global().lane_usage(EventLane::LiveDeltas);
        assert!(lane.logical_bytes <= EventLane::LiveDeltas.budget().max_bytes);
        assert_eq!((lane.rejected, lane.coalesced), (0, 0));
        peak_items = peak_items.max(lane.items);
        peak_bytes = peak_bytes.max(lane.physical_bytes);
        let (elapsed, page) = view.page(LONG, Position::Newest).await;
        assert_eq!(page.messages.last().unwrap().id(), &streams[0].assistant);
        assert!(
            page.generation_speed
                .is_some_and(|speed| speed.live.is_some())
        );
        snapshots.push(elapsed);
    }
    for stream in streams {
        stream.finish(&view.service, at).await;
    }
    let feed = drain(feed).await;
    for owner in [LONG, SHORT] {
        assert!(feed.replies(&checkpoint::id(owner)).is_empty());
    }
    assert_eq!(view.activity.active(), 0);
    assert_eq!(feed.subscribers(), baseline);
    assert!(peak_items > 0 && peak_bytes > 0);
    assert_eq!(view.service.compaction_pending(&id).await.unwrap().len(), 1);
    drop(foreground);
    distribution("synthetic_live_feed", 0, live);
    distribution("synthetic_reconnect_replay", 0, reconnect);
    distribution("open_during_generation", 0, snapshots);
    report(
        json!({"metric":"overlap","streams":2,"cancelled_streams":1,"pending_jobs":1,
        "live_lane_peak_items":peak_items,"live_lane_peak_bytes":peak_bytes,
        "elapsed_ns":ns(at),"subscriptions_released":true,"meter_tokens":"synthetic","provider_calls":0}),
    );
}

async fn drain(feed: Feed) -> Feed {
    exec::spawn_blocking(move || {
        assert!(feed.drain_notifications(Duration::from_secs(10)));
        feed
    })
    .await
    .unwrap()
}

#[test]
#[ignore = "manual: separate initial and fixed-delta local compaction processes"]
fn history_compact() {
    let store = open();
    let revision = match std::env::var("YCODING_BENCH_STAGE").unwrap().as_str() {
        "initial" => 0,
        "incremental" => 1,
        other => panic!("unexpected compaction stage {other}"),
    };
    let name = if revision == 0 {
        format!("msg_{:07}", rows())
    } else {
        format!("msg_delta_{DELTA:07}")
    };
    let boundary = checkpoint::seq(&store, &name);
    let view = View::new(&store);
    let statement = store.read_statement(usize::MAX);
    let service = Service::new(statement.client().clone());
    let id = checkpoint::id(LONG);
    let fence = compaction::fence(&service, &id, Arc::new(|_| None)).unwrap();
    let publication = OnceLock::new();
    let (started, running) = async_channel::bounded(1);
    let (release, released) = async_channel::bounded(1);
    let runtime = compio::runtime::Runtime::new().unwrap();
    memory("before_compaction", 0);
    runtime.block_on(async {
        let before = statement.usage();
        let start = Instant::now();
        let job = service.compaction_admit(admission(LONG, &name, boundary, revision), WallClock.now()).await.unwrap();
        let target = compaction_execution::job_id(&job.id).unwrap();
        let builder = |job: tables::Job| -> compaction_execution::ManifestFuture<'_> {
            let client = statement.client().clone();
            let (service, publication) = (&service, &publication);
            let (started, released, fence) = (&started, &released, fence.clone());
            Box::pin(async move {
                let live_state = Arc::new(move |id: &session::Id| {
                    let snapshot = client.snapshot().map_err(|_| session_compaction::FailureCode::MigrationFailed)?;
                    let state = live_state::capture(&snapshot, id).map_err(|_| session_compaction::FailureCode::MigrationFailed)?;
                    Ok(LiveState { required_texts: Vec::new(), protected_state: live_state::database_protected_state(&state.sources) })
                });
                let policy = policy();
                let draft_start = Instant::now();
                started.try_send(()).unwrap();
                let draft = compaction::draft(Input {
                    store: service, job: &job, policy: &policy, helper_input_tokens: None,
                    token_ratio: 1.0, overhead_tokens: 0, generate: None, rank: None, live_state,
                }).await?;
                draft.finish().await?;
                draft.unload();
                let draft_ns = ns(draft_start);
                let barrier = Instant::now();
                released.recv().await.unwrap();
                let held_ns = ns(barrier);
                let basis = draft.current(service).await?.ok_or(session_compaction::FailureCode::Superseded)?;
                let manifest = draft.finish().await?;
                assert!(manifest.retained_tokens < manifest.input_tokens);
                assert!(manifest.retained_tokens <= compaction_gate::target_input_tokens(INPUT_CAP));
                assert!(publication.set(compaction_execution::Publication { basis, fence }).is_ok(), "duplicate publication");
                report(json!({"metric":"local_draft","draft_ns":draft_ns,"publication_barrier_ns":held_ns,
                    "input_tokens_estimate":manifest.input_tokens,"retained_tokens_estimate":manifest.retained_tokens,
                    "helper_calls":0,"summary_bytes":manifest.summary.as_ref().unwrap().text.as_str().unwrap().len()}));
                Ok(manifest)
            })
        };
        let foreground = async {
            running.recv().await.unwrap();
            if revision == 1 {
                let (_, oldest) = view.page(LONG, Position::Oldest).await;
                check_page(&oldest, LONG, 1);
                overlap(&view, store.client(), boundary).await;
                let (_, current) = view.page(LONG, Position::Oldest).await;
                assert_eq!(oldest.messages, current.messages);
                assert_eq!(oldest.revisions, current.revisions);
            }
            release.try_send(()).unwrap();
        };
        let current = || publication.get().cloned();
        let worker = compaction_execution::run_checked(&service, &WallClock, &target, &builder, &current);
        let settled = exec::timeout_local(Duration::from_secs(600), async {
            match select(pin!(foreground), pin!(worker)).await {
                Either::Left(((), worker)) => worker.await,
                Either::Right((result, _)) => panic!("job settled before foreground release: {result:?}"),
            }
        }).await.expect("compaction or foreground progress blocked");
        let elapsed = ns(start);
        let result = settled.unwrap();
        assert_eq!(result.status.as_str(), Some("ended"), "{:?}", result.error_code);
        assert_eq!(result.attempts, 1);
        assert!(result.lease_owner.is_none());
        let read = reads("compaction_reads", &before, &statement);
        assert!(read > 0);
        if revision == 1 {
            assert!(read <= 4 * (TAIL + DELTA + 1), "fixed delta accessed {read} message rows");
        }
        assert!(service.compaction_pending(&id).await.unwrap().is_empty());
        report(json!({"metric":"compaction","revision":revision+1,"wall_ns":elapsed,
            "queue_ms":result.time_started.unwrap() - result.time_created,
            "attempts":result.attempts,"foreground_before_activation":revision==1}));
    });
    let state = history_pruning::checkpoint(&store.snapshot().unwrap(), &id)
        .unwrap()
        .unwrap();
    assert_eq!(state.state.revision, revision + 1);
    assert_eq!(state.through, boundary - TAIL as i64);
    let history = service.compaction_history(&id).unwrap();
    assert_eq!(history.completed_count.get(), revision + 1);
    assert_eq!(history.data.len(), (revision + 1) as usize);
    assert_eq!(
        history.data.last().unwrap().status,
        session_compaction::HistoryStatus::Completed
    );
    memory("after_compaction", 0);
    view.pipeline.trim_transcript_cache(0);
    drop((view, service, statement));
    close(store);
}

#[test]
#[ignore = "manual: delete one direct prompt and interrupt one leased job in the neighbor"]
fn history_interrupt() {
    let store = open();
    let service = Service::new(store.client());
    let request = request(SHORT, "removed", REMOVED);
    let name = format!("msg_two_{DELTA:07}");
    let seq = checkpoint::seq(&store, &name);
    compio::runtime::Runtime::new().unwrap().block_on(async {
        promote(&service, &request).await;
        service
            .delete_message(&request.session_id, &request.id, WallClock.now())
            .await
            .unwrap();
        let job = service
            .compaction_admit(admission(SHORT, &name, seq, 0), WallClock.now())
            .await
            .unwrap();
        let id = compaction_execution::job_id(&job.id).unwrap();
        let now = WallClock.now();
        let claimed = service
            .compaction_claim(
                Target::Job(id),
                Lease {
                    owner: "interrupted".into(),
                    now,
                    expires_at: now + 30_000,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.status.as_str(), Some("running"));
    });
    assert!(service.message(&request.id).unwrap().is_none());
    drop(service);
    close(store);
}

fn count_retained(client: &Client, owner: &str, logical: &mut u64, keys: &mut u64) -> usize {
    let mut count = 0;
    let mut after = None;
    loop {
        let page = tables::messages(
            &client.snapshot().unwrap(),
            &owner.into(),
            Bound::Unbounded,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )
        .unwrap();
        let Some(last) = page.last() else {
            return count;
        };
        after = Some(last.cursor.clone());
        for entry in page {
            *logical += MessageTable::logical_size(&entry.record).unwrap() as u64;
            *keys += MessageTable::primary_key(&entry.record).len() as u64;
            count += usize::from(entry.record.type_.as_str() != Some("compaction"));
        }
    }
}

fn counts(client: &Client, stage: &str, expected: [usize; 2]) {
    let (mut logical, mut keys) = (0, 0);
    let retained =
        [LONG, SHORT].map(|owner| count_retained(client, owner, &mut logical, &mut keys));
    let storage = client.storage_metrics().unwrap();
    let stored = storage.table_bytes[MessageTable::NAME]
        .checked_sub(keys)
        .unwrap();
    assert!((1..=logical).contains(&stored));
    report(
        json!({"metric":"retained","stage":stage,"long":retained[0],"short":retained[1],
        "physical_bytes":storage.physical_bytes,"live_bytes":storage.logical_live_bytes,
        "message_logical_record_bytes":logical,"message_stored_record_bytes":stored,
        "message_key_bytes":keys,"message_compression_saved_bytes":logical-stored,
        "index_bytes":storage.index_bytes,"message_table_bytes":storage.table_bytes.get(MessageTable::NAME),
        "reclaimable_bytes":storage.estimated_reclaimable_bytes}),
    );
    assert_eq!(retained, expected);
}

#[test]
#[ignore = "manual: recover once and prove a backup-backed settled sweep did real work"]
fn history_cleanup() {
    let store = open();
    let service = Service::new(store.client());
    let expected = [rows() + DELTA + 2, DELTA + 2];
    let now = WallClock.now() + 30 * 86_400_000;
    let runtime = compio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let started = Instant::now();
        assert_eq!(
            service.cancel_interrupted_compactions(now).await.unwrap(),
            1
        );
        report(json!({"metric":"cancel_interrupted","ns":ns(started),"cancelled":1}));
        assert_eq!(
            service.cancel_interrupted_compactions(now).await.unwrap(),
            0
        );
        for owner in [LONG, SHORT] {
            assert!(
                service
                    .compaction_pending(&checkpoint::id(owner))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    });
    counts(&store, "before_cleanup", expected);
    let path = directory().join("core.redb");
    assert!(!backup::marker(&path).exists());
    let free = history_pruning::free_bytes(&directory()).unwrap();
    assert!(
        free >= path.metadata().unwrap().len() + 1024 * MIB,
        "insufficient room for backup"
    );
    let started = Instant::now();
    let sweep = runtime
        .block_on(service.prune_history(now, Vec::new, |_| Ok(tool_output_store::MAX_BYTES)))
        .unwrap();
    report(
        json!({"metric":"settled_cleanup","ns":ns(started),"pruned_events":sweep.pruned.events,
        "pruned_messages":sweep.pruned.messages,"failures":sweep.failures.len()}),
    );
    assert!(sweep.failures.is_empty(), "{:?}", sweep.failures);
    assert!(sweep.pruned.events > 0, "no eligible execution was cleaned");
    assert_eq!(sweep.pruned.messages, 0);
    assert!(backup::marker(&path).is_file() && backup::path(&path).is_file());
    let backup_bytes = backup::path(&path).metadata().unwrap().len();
    assert!(backup_bytes > 0);
    report(json!({"metric":"backup","bytes":backup_bytes}));
    counts(&store, "after_cleanup", expected);
    drop(service);
    close(store);
}

fn finish_digest(context: digest::Context) -> String {
    context
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn match_digest(owner: &str, section: &str, stage: &str, first: &str, hash: &str) {
    let reference = directory().join(format!("{owner}.{section}.digest"));
    if stage == first {
        std::fs::File::create_new(reference)
            .unwrap()
            .write_all(hash.as_bytes())
            .unwrap();
    } else {
        assert_eq!(
            std::fs::read_to_string(reference).unwrap(),
            hash,
            "{stage} changed {owner} {section}"
        );
    }
}

fn fingerprint(service: &Service, owner: &str, initial: usize, written: usize, stage: &str) {
    let mut seed = digest::Context::new(&digest::SHA256);
    let mut inputs = digest::Context::new(&digest::SHA256);
    let mut additional = digest::Context::new(&digest::SHA256);
    let mut index = 0usize;
    let mut bytes = 0;
    let mut images = 0;
    service
        .visit_transcript(&checkpoint::id(owner), |message| {
            if matches!(message, session_message::Info::Compaction(_)) {
                return Ok(());
            }
            index += 1;
            let encoded = message.encode();
            bytes += stringify_json(&encoded).len();
            let hash = payload_digest(&encoded);
            if index <= initial {
                assert_eq!(message_number(message, owner), index);
                if (index - 1).is_multiple_of(DELTA) {
                    let session_message::Info::User(user) = message else {
                        panic!("missing image owner")
                    };
                    let files = user.files.as_ref().unwrap();
                    assert_eq!(files.len(), 1);
                    assert_eq!(files[0].mime.as_str(), Some("image/png"));
                    images += 1;
                }
                seed.update(hash.as_bytes());
            } else {
                let delta = if owner == LONG { DELTA } else { 0 };
                let suffix = index - initial;
                let expected = if suffix <= delta {
                    inputs.update(hash.as_bytes());
                    format!("msg_delta_{suffix:07}")
                } else if suffix == delta + 1 {
                    let session_message::Info::User(user) = message else {
                        panic!("missing promoted input")
                    };
                    assert_eq!(user.text.as_str(), Some(PROMPT));
                    assert!(user.time.consumed.is_some());
                    format!("msg_{owner}_prompt")
                } else {
                    assert_eq!(suffix, delta + 2);
                    let session_message::Info::Assistant(reply) = message else {
                        panic!("missing settled reply")
                    };
                    assert_eq!(reply.error.is_some(), owner == SHORT);
                    let [session_message::AssistantContent::Text(part)] = reply.content.as_slice()
                    else {
                        panic!("unexpected reply parts")
                    };
                    let expected = (0..SAMPLES)
                        .map(|n| format!("{owner}:{n:03} "))
                        .collect::<String>();
                    assert_eq!(part.text.as_str(), Some(expected.as_str()));
                    format!("msg_{owner}_reply")
                };
                assert_eq!(message.id().as_lossless().as_str(), Some(expected.as_str()));
                additional.update(hash.as_bytes());
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(index, written);
    assert_eq!(images, initial / DELTA);
    let original = finish_digest(seed);
    let delta = finish_digest(inputs);
    let extra = finish_digest(additional);
    match_digest(owner, "prefix", stage, "seeded", &original);
    if owner == LONG && written >= initial + DELTA {
        match_digest(owner, "delta", stage, "delta", &delta);
    }
    if matches!(stage, "compacted" | "cleaned") {
        match_digest(owner, "suffix", stage, "compacted", &extra);
    }
    report(
        json!({"metric":"export","session":owner,"rows":index,"payload_bytes":bytes,
        "seed_digest":original,"delta_digest":delta,"extra_digest":extra,"image_rows":images}),
    );
}

async fn verify_navigation(
    view: &View,
    early: &session_message::Info,
    revision: &str,
    tool_text: &str,
) {
    let owner = checkpoint::id(LONG);
    let (_, old) = view.page(LONG, Position::Oldest).await;
    assert_eq!(old.messages[0].as_ref(), early);
    assert_eq!(old.revisions[0], revision);
    let cursor = old.after.clone().unwrap();
    let oldest = Arc::downgrade(&old.messages[0]);
    drop(old);
    view.pipeline.trim_transcript_cache(0);
    assert!(oldest.upgrade().is_none());
    let (_, next) = view.page(LONG, Position::After(cursor)).await;
    check_page(&next, LONG, PAGE + 1);
    let (_, back) = view
        .page(LONG, Position::Before(next.before.unwrap()))
        .await;
    check_page(&back, LONG, 1);
    assert_eq!(history::cursor(&owner, &back.cursors[0]).unwrap(), 1);
    let (_, around) = view.page(LONG, Position::Around(early.id().clone())).await;
    assert_eq!(around.messages[0].as_ref(), early);
    let session_message::Info::User(user) = early else {
        panic!("expected the first user message")
    };
    let text = user.text.as_str().unwrap();
    assert!(text.starts_with("message 1 "));
    let mut position = Position::Newest;
    let mut slices = 0;
    let mut upper = i64::MAX;
    let start = Instant::now();
    loop {
        let (page, found) = view
            .service
            .search_snapshot_async(&owner, PAGE, text, position, &view.activity)
            .await
            .unwrap();
        slices += 1;
        if let Some(found) = found {
            assert_eq!(found, *early.id());
            assert_eq!(page.messages[0].as_ref(), early);
            assert_eq!(page.revisions[0], revision);
            break;
        }
        assert!(page.messages.is_empty());
        let cursor = page.before.expect("first retained user was not searchable");
        let next = history::cursor(&owner, &cursor).unwrap();
        assert!(next < upper);
        upper = next;
        position = Position::Before(cursor);
    }
    report(json!({"metric":"search_first","slices":slices,"ns":ns(start)}));
    let piece = view
        .service
        .earlier_async(&owner, None, Earlier::At(early.id().clone(), 0))
        .await
        .unwrap()
        .piece
        .unwrap();
    assert_eq!(piece.part.text, text);
    assert!(piece.part.next().is_none());
    let tool = checkpoint::message_id("msg_0000010");
    let mut offset = 0;
    let mut parts = 0;
    loop {
        let piece = view
            .service
            .earlier_async(&owner, None, Earlier::At(tool.clone(), offset))
            .await
            .unwrap()
            .piece
            .unwrap();
        assert_eq!(piece.message, tool);
        let part = piece.part;
        assert_eq!(part.total, tool_text.len() as u64);
        assert_eq!(part.offset(), offset);
        let end = offset + part.text.len() as u64;
        assert!(end > offset && part.text.len() <= 8 * 1024);
        assert_eq!(part.text, tool_text[offset as usize..end as usize]);
        parts += 1;
        if let Some(next) = part.next() {
            assert_eq!(next, end);
            offset = next;
        } else {
            assert_eq!(end, part.total);
            break;
        }
    }
    assert!(parts > 1);
    report(json!({"metric":"tool_retrieval","bytes":tool_text.len(),"parts":parts}));
}

async fn verify_removal(view: &View) {
    let owner = checkpoint::id(SHORT);
    let removed = checkpoint::message_id("msg_ses_two_removed");
    let (page, found) = view
        .service
        .search_snapshot_async(&owner, PAGE, REMOVED, Position::Newest, &view.activity)
        .await
        .unwrap();
    assert!(found.is_none() && page.messages.is_empty() && page.before.is_none());
    assert!(matches!(
        view.service
            .earlier_async(&owner, None, Earlier::At(removed, 0))
            .await,
        Err(ycoding_store::Error::Domain {
            kind: "not_found",
            ..
        })
    ));
}

#[test]
#[ignore = "manual: reopen, count actual rows, verify navigation, export and retained media"]
fn history_verify() {
    let store = open();
    let count = rows();
    let stage = std::env::var("YCODING_BENCH_STAGE").unwrap();
    let (revision, delta, live) = match stage.as_str() {
        "seeded" => (0, 0, 0),
        "initial" => (1, 0, 0),
        "delta" => (1, DELTA, 0),
        "compacted" | "cleaned" => (2, DELTA, 2),
        other => panic!("unknown verification stage {other}"),
    };
    let expected = [count + delta + live, DELTA + live];
    counts(&store, &stage, expected);
    let view = View::new(&store);
    for ((owner, initial), written) in [(LONG, count), (SHORT, DELTA)].into_iter().zip(expected) {
        fingerprint(&view.service, owner, initial, written, &stage);
        let original = view
            .service
            .original_history(&checkpoint::id(owner))
            .unwrap()
            .unwrap();
        assert!(original.complete);
        assert_eq!(original.messages, written as u64);
        let first = if owner == LONG {
            "msg_0000001"
        } else {
            "msg_two_0000001"
        };
        assert_eq!(original.earliest, Some((first.into(), 1)));
    }
    let long = checkpoint::id(LONG);
    let short = checkpoint::id(SHORT);
    let first = checkpoint::message_id("msg_0000001");
    let (early, revision_token) = view
        .service
        .read_message(&long, &first, |row, revision| {
            Ok((row.into_info()?, revision))
        })
        .unwrap()
        .unwrap();
    assert!(
        view.service
            .read_message(&short, &first, |row, _| row.into_info())
            .unwrap()
            .is_none()
    );
    let session_message::Info::User(user) = &early else {
        panic!("missing user")
    };
    let file = &user.files.as_ref().unwrap()[0];
    let attachment = tables::attachment::find(
        &store.snapshot().unwrap(),
        long.as_lossless(),
        &file.content.digest.0,
    )
    .unwrap()
    .unwrap();
    assert_eq!(&attachment, file);
    let bytes = attachment_store::Store::new(directory())
        .unwrap()
        .read(&file.content)
        .unwrap();
    assert_eq!(bytes, png());
    let big = checkpoint::message_id("msg_0000010");
    let tool = view
        .service
        .read_message(&long, &big, |row, _| row.into_info())
        .unwrap()
        .unwrap();
    let mut copied = readable::Part::new(0, 64 * 1024);
    readable::read(&tool, &mut copied);
    assert!(
        copied.text.contains("message 10 ")
            && copied.text.len() >= 48_000
            && copied.next().is_none()
    );
    let completed = view.service.compaction_history(&long).unwrap();
    assert_eq!(completed.completed_count.get(), revision);
    assert_eq!(completed.data.len(), revision as usize);
    if stage == "cleaned" {
        assert!(
            view.service
                .message(&checkpoint::message_id("msg_ses_two_removed"))
                .unwrap()
                .is_none()
        );
        let other = view.service.compaction_history(&short).unwrap();
        assert_eq!(other.completed_count.get(), 0);
        assert_eq!(other.data.len(), 1);
        assert_eq!(
            other.data[0].code,
            Some(session_compaction::FailureCode::Cancelled)
        );
    }
    compio::runtime::Runtime::new().unwrap().block_on(async {
        verify_navigation(&view, &early, &revision_token, &copied.text).await;
        if stage == "cleaned" {
            verify_removal(&view).await;
        }
    });
    view.pipeline.trim_transcript_cache(0);
    drop(view);
    close(store);
}
