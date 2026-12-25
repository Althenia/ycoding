use std::{
    collections::BTreeSet,
    future::Future,
    ops::Bound,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use ycoding_core::{
    generation_activity,
    resources::attachment_store::Store as AttachmentStore,
    session::{
        compaction::{self, Input, LiveState},
        compaction_execution,
        compaction_job::AdmitInput,
        compaction_policy::{Info, resolve},
        context_manifest::payload_digest,
        history::encode_cursor,
        prompt_cache::canonical_json,
        runner::Clock,
        store::Service,
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, parse_json, session, session_compaction, session_message,
};
use ycoding_store::{
    IndexOrder, Metadata, Options, Store,
    session::{
        ContextState, ContextStateTable, Job, Message, MessageTable, Revision, RevisionTable,
        SessionTable, reserve_sequence,
    },
};

#[path = "session_support/mod.rs"]
mod support;

const OWNER: &str = "ses_one";
const PAGE: usize = 100;
const DELTA: usize = 200;
const TAIL: usize = 20;
const COMPACTIONS: usize = 2;
const SAMPLES: usize = 1024;
const READ_PAUSE: std::time::Duration = std::time::Duration::from_millis(10);
const DAY: i64 = 24 * 60 * 60 * 1000;

struct StillClock;

impl Clock for StillClock {
    fn now(&self) -> i64 {
        10
    }
    fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            if milliseconds >= 10_000 {
                std::future::pending::<()>().await;
            }
            ycoding_core::exec::yield_now().await;
        })
    }
}

fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is required"))
}

fn owner() -> session::Id {
    session::Id::new(OWNER).unwrap()
}

fn id(owner: &str, seq: usize) -> String {
    match owner {
        OWNER => format!("msg_{seq:07}"),
        _ => format!("msg_{}_{seq:07}", owner.trim_start_matches("ses_")),
    }
}

fn noise(seq: usize, bytes: usize) -> String {
    use std::fmt::Write;
    let mut state = 0x9e37_79b9_7f4a_7c15u64 ^ (seq as u64).wrapping_mul(0x0100_0000_01b3);
    let mut text = format!("message {seq} ");
    while text.len() < bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        write!(&mut text, "{state:016x} ").unwrap();
    }
    text
}

fn size(seq: usize) -> usize {
    match seq % 20 {
        1 => 240,
        5 | 10 | 15 if seq % 200 == 10 => 48_000,
        5 | 10 | 15 => 4_000,
        _ => 700,
    }
}

fn message(owner: &str, base: usize, seq: usize, files: &str) -> Message {
    let time = format!(r#""time":{{"created":{seq},"completed":{seq}}}"#);
    let head = r#""agent":"build","model":{"providerID":"test","id":"model"},"finish":"stop""#;
    let (kind, data) = match seq % 20 {
        1 => (
            "user",
            format!(
                r#"{{"text":"{}","time":{{"created":{seq},"consumed":{seq}}}{files}}}"#,
                noise(seq, size(seq))
            ),
        ),
        5 | 10 | 15 => (
            "assistant",
            format!(
                r#"{{{head},"content":[{{"type":"tool","id":"call_{seq}","name":"read","time":{{"created":{seq},"completed":{seq}}},"state":{{"status":"completed","input":{{"path":"file-{seq}"}},"structured":{{}},"content":[{{"type":"text","text":"{}"}}],"result":"ok"}}}}],{time}}}"#,
                noise(seq, size(seq))
            ),
        ),
        _ => (
            "assistant",
            format!(
                r#"{{{head},"content":[{{"type":"text","text":"{}"}}],{time}}}"#,
                noise(seq, size(seq))
            ),
        ),
    };
    Message {
        id: id(owner, seq).into(),
        session_id: owner.into(),
        type_: kind.into(),
        seq: (base + seq) as i64,
        time_created: seq as i64,
        time_updated: seq as i64,
        data: parse_json(&data).unwrap(),
    }
}

async fn append(
    store: &Store,
    owner: &'static str,
    base: usize,
    from: usize,
    through: usize,
    images: Arc<Vec<String>>,
) {
    for start in (from..=through).step_by(250) {
        let end = through.min(start + 249);
        let images = images.clone();
        store
            .submit(move |tx| {
                reserve_sequence(tx, &owner.into(), (base + end) as i64)?;
                for seq in start..=end {
                    let files = match seq % 200 {
                        1 if !images.is_empty() => images[seq / 200 % images.len()].as_str(),
                        _ => "",
                    };
                    MessageTable::insert(tx, &message(owner, base, seq, files))?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
}

#[test]
fn peak_rss_reports_one_mib_in_native_units() {
    #[cfg(target_os = "macos")]
    let native = 1_048_576;
    #[cfg(not(target_os = "macos"))]
    let native = 1_024;
    assert_eq!(peak_rss_mib(native), 1.0);
}

fn peak_rss_mib(value: libc::c_long) -> f64 {
    #[cfg(target_os = "macos")]
    let units_per_mib = 1_048_576.0;
    #[cfg(not(target_os = "macos"))]
    let units_per_mib = 1_024.0;
    value as f64 / units_per_mib
}

fn usage() -> (f64, f64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let usage = unsafe { usage.assume_init() };
    let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1e6;
    (
        peak_rss_mib(usage.ru_maxrss),
        seconds(usage.ru_utime) + seconds(usage.ru_stime),
    )
}

fn resident() -> f64 {
    let output = std::process::Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse::<f64>()
        .unwrap()
        / 1024.0
}

fn report(rows: usize, metric: &str, mut values: Vec<f64>) {
    values.sort_by(f64::total_cmp);
    println!(
        "count_bench rows={rows} metric={metric} n={} p50_ms={:.3} p95_ms={:.3} max_ms={:.3}",
        values.len(),
        values[values.len() / 2],
        values[(values.len() * 95).div_ceil(100) - 1],
        values[values.len() - 1]
    );
}

fn value(rows: usize, metric: &str, value: impl std::fmt::Display) {
    println!("count_bench rows={rows} metric={metric} value={value}");
}

fn memory(rows: usize, stage: &str) {
    let (peak, cpu) = usage();
    println!(
        "count_bench rows={rows} metric=memory stage={stage} rss_mib={:.1} peak_mib={peak:.1} cpu_s={cpu:.2}",
        resident()
    );
}

async fn page(
    service: &Service,
    activity: &generation_activity::Service,
    before: Option<&str>,
) -> (f64, ycoding_core::session::history::SessionSnapshot) {
    let started = Instant::now();
    let page = service
        .snapshot_staged_async(&owner(), PAGE, before, activity)
        .await
        .unwrap();
    (started.elapsed().as_secs_f64() * 1000.0, page)
}

enum Entry {
    Written(usize, String, bool),
    Compaction(i64),
    Checkpoint,
    Unexpected(String),
}

fn entry(message: &session_message::Info) -> Entry {
    let name = message.id().as_lossless().to_utf8().unwrap_or_default();
    if let session_message::Info::Compaction(session_message::Compaction::Completed(done)) = message
    {
        return Entry::Compaction(done.revision.get());
    }
    if matches!(message, session_message::Info::Synthetic(_)) && name.starts_with("msg_compaction_")
    {
        return Entry::Checkpoint;
    }
    let Some(seq) = name
        .strip_prefix("msg_")
        .filter(|rest| rest.len() == 7)
        .and_then(|rest| rest.parse::<usize>().ok())
        .filter(|seq| *seq > 0)
    else {
        return Entry::Unexpected(name);
    };
    let value = message.encode();
    let whole = canonical_json(&value).contains(&noise(seq, size(seq)));
    Entry::Written(seq, payload_digest(&value), whole)
}

fn misplaced(entries: &[Entry], rows: usize) -> usize {
    let mut last = 0;
    let mut revision = 0;
    let mut wrong = 0;
    for (index, entry) in entries.iter().enumerate() {
        match entry {
            Entry::Written(seq, ..) => last = *seq,
            Entry::Checkpoint => wrong += usize::from(index != 0),
            Entry::Compaction(found) => {
                let after = match found {
                    1 => rows,
                    2 => rows + DELTA,
                    _ => usize::MAX,
                };
                wrong += usize::from(last != after || *found <= revision);
                revision = *found;
            }
            Entry::Unexpected(_) => {}
        }
    }
    wrong
}

async fn walk(service: &Service, activity: &generation_activity::Service) -> Vec<Entry> {
    let mut pages = Vec::new();
    let mut before: Option<String> = None;
    loop {
        let (_, page) = page(service, activity, before.as_deref()).await;
        pages.push(
            page.messages
                .iter()
                .map(|message| entry(message))
                .collect::<Vec<_>>(),
        );
        before = page.before;
        if before.is_none() {
            return pages.into_iter().rev().flatten().collect();
        }
    }
}

fn stored(store: &Store) -> usize {
    let snapshot = store.snapshot().unwrap();
    let mut after = None;
    let mut count = 0;
    loop {
        let rows = ycoding_store::session::messages(
            &snapshot,
            &OWNER.into(),
            Bound::Unbounded,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )
        .unwrap();
        let Some(last) = rows.last() else {
            return count;
        };
        after = Some(last.cursor.clone());
        count += rows
            .iter()
            .filter(|row| row.record.type_.as_str() != Some("compaction"))
            .count();
    }
}

async fn compact(service: &Service, through: usize, offset: usize, base: i64) -> (f64, Job) {
    let job = service
        .compaction_admit(
            AdmitInput {
                id: None,
                session: owner(),
                trigger: session_compaction::Trigger::Manual,
                requested_through_message: session_message::Id::new(id(OWNER, through)).unwrap(),
                requested_through_seq: (offset + through) as i64,
                base_context_revision: base,
                target_max_input_tokens: 80_000,
                config_digest: "c".repeat(64),
                pressure: None,
            },
            5,
        )
        .await
        .unwrap();
    let target =
        <session_compaction::Id as DomainDecode>::decode(&JsonValue::String(job.id.clone()))
            .unwrap();
    let policy = resolve(&[Info {
        keep_recent_messages: Some(TAIL as i64),
        ..Info::default()
    }]);
    let builder = |job: Job| -> compaction_execution::ManifestFuture<'_> {
        let policy = &policy;
        Box::pin(async move {
            compaction::manifest(Input {
                store: service,
                job: &job,
                policy,
                helper_input_tokens: None,
                rank: None,
                token_ratio: 1.0,
                overhead_tokens: 0,
                generate: None,
                live_state: Arc::new(|_: &session::Id| Ok(LiveState::default())),
            })
            .await
        })
    };
    let started = Instant::now();
    let settled = compaction_execution::run(service, &StillClock, &target, &builder)
        .await
        .unwrap();
    (started.elapsed().as_secs_f64() * 1000.0, settled)
}

struct Samples {
    kept: Vec<f64>,
    stride: usize,
    seen: usize,
    max: f64,
}

impl Samples {
    fn new() -> Self {
        Self {
            kept: Vec::with_capacity(SAMPLES),
            stride: 1,
            seen: 0,
            max: 0.0,
        }
    }

    fn add(&mut self, elapsed: f64) {
        if self.seen.is_multiple_of(self.stride) {
            if self.kept.len() == SAMPLES {
                let mut index = 0;
                self.kept.retain(|_| {
                    index += 1;
                    index % 2 == 1
                });
                self.stride *= 2;
            }
            if self.seen.is_multiple_of(self.stride) {
                self.kept.push(elapsed);
            }
        }
        self.seen += 1;
        self.max = self.max.max(elapsed);
    }

    fn report(mut self, rows: usize, metric: &str) {
        self.kept.sort_by(f64::total_cmp);
        println!(
            "count_bench rows={rows} metric={metric} n={} kept={} p50_ms={:.3} p95_ms={:.3} max_ms={:.3}",
            self.seen,
            self.kept.len(),
            self.kept[self.kept.len() / 2],
            self.kept[(self.kept.len() * 95).div_ceil(100) - 1],
            self.max
        );
    }
}

async fn compact_while_reading(
    rows: usize,
    label: &str,
    service: &Service,
    activity: &generation_activity::Service,
    through: usize,
    offset: usize,
    base: i64,
) {
    let done = AtomicBool::new(false);
    let mut reads = Samples::new();
    let ((elapsed, job), ()) = futures_util::future::join(
        async {
            let settled = compact(service, through, offset, base).await;
            done.store(true, Ordering::SeqCst);
            settled
        },
        async {
            loop {
                reads.add(page(service, activity, None).await.0);
                if done.load(Ordering::SeqCst) {
                    break;
                }
                ycoding_core::exec::sleep_local(READ_PAUSE).await;
            }
        },
    )
    .await;
    value(
        rows,
        &format!("{label}_status"),
        job.status.to_utf8().unwrap(),
    );
    value(rows, &format!("{label}_ms"), format!("{elapsed:.1}"));
    reads.report(rows, &format!("open_during_{label}"));
    memory(rows, label);
    assert_eq!(job.status.as_str(), Some("ended"), "{label} settled");
}

#[compio::test]
#[ignore = "manual message-count benchmark, phase seed"]
async fn message_count_seed() {
    let rows: usize = setting("YCODING_BENCH_ROWS").parse().unwrap();
    let path = PathBuf::from(setting("YCODING_BENCH_STORE"));
    assert!(!path.exists());
    let store = Store::initialize(
        &path,
        Options::core(),
        support::CATALOG,
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    store.submit(support::seed).unwrap().await.unwrap();
    store
        .submit(|tx| {
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: OWNER.into(),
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
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: OWNER.into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let started = Instant::now();
    append(&store, OWNER, 0, 1, rows, Arc::default()).await;
    value(
        rows,
        "seed_s",
        format!("{:.1}", started.elapsed().as_secs_f64()),
    );
    assert_eq!(stored(&store), rows);
    store.shutdown().unwrap();
}

#[compio::test]
#[ignore = "manual message-count benchmark, phase measure"]
async fn message_count_measure() {
    let rows: usize = setting("YCODING_BENCH_ROWS").parse().unwrap();
    let path = PathBuf::from(setting("YCODING_BENCH_STORE"));
    memory(rows, "start");
    let started = Instant::now();
    let store = Store::open(&path, Options::core(), support::CATALOG).unwrap();
    value(
        rows,
        "store_open_ms",
        format!("{:.3}", started.elapsed().as_secs_f64() * 1000.0),
    );
    let service = Service::new(store.client());
    let activity = generation_activity::Service::new(0, 0);
    let (cold, first) = page(&service, &activity, None).await;
    assert_eq!(first.messages.len(), PAGE);
    report(rows, "open_cold", vec![cold]);
    memory(rows, "open");
    let mut warm = Vec::new();
    for _ in 0..64 {
        warm.push(page(&service, &activity, None).await.0);
    }
    report(rows, "open_warm", warm);
    let mut oldest = Vec::new();
    for shift in 0..16usize {
        let cursor = encode_cursor(&owner(), (PAGE + 1 + shift) as i64);
        let (elapsed, page) = page(&service, &activity, Some(&cursor)).await;
        assert_eq!(page.messages.len(), PAGE);
        oldest.push(elapsed);
    }
    report(rows, "jump_to_oldest", oldest);
    let depth = 8.min(rows / PAGE - 1);
    for cycle in 1..=6 {
        let mut back = Vec::new();
        let mut forward = Vec::new();
        for step in (1..=depth).chain((1..=depth).rev()) {
            let cursor = encode_cursor(&owner(), (rows + 1 - step * PAGE) as i64);
            let elapsed = page(&service, &activity, Some(&cursor)).await.0;
            if back.len() < depth {
                back.push(elapsed);
            } else {
                forward.push(elapsed);
            }
        }
        if cycle == 1 || cycle == 6 {
            report(rows, &format!("core_anchor_older_cycle{cycle}"), back);
            report(rows, &format!("core_anchor_revisit_cycle{cycle}"), forward);
        }
        memory(rows, &format!("scroll_cycle{cycle}"));
    }
    compact_while_reading(rows, "compaction1", &service, &activity, rows - TAIL, 0, 0).await;
    let offset = ycoding_store::session::latest_sequence(&store.snapshot().unwrap(), &OWNER.into())
        .unwrap() as usize
        - rows;
    append(
        &store,
        OWNER,
        offset,
        rows + 1,
        rows + DELTA,
        Arc::default(),
    )
    .await;
    let base = store
        .snapshot()
        .unwrap()
        .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&OWNER.into()),
        ]))
        .unwrap()
        .unwrap()
        .revision;
    compact_while_reading(
        rows,
        "compaction2_fixed_delta",
        &service,
        &activity,
        rows + DELTA - TAIL,
        offset,
        base,
    )
    .await;
    value(rows, "written_messages", rows + DELTA);
    value(rows, "stored_before_cleanup", stored(&store));
    memory(rows, "end");
    drop(service);
    store.shutdown().unwrap();
}

#[compio::test]
#[ignore = "manual message-count benchmark, phase cleanup"]
async fn message_count_cleanup() {
    let rows: usize = setting("YCODING_BENCH_ROWS").parse().unwrap();
    let path = PathBuf::from(setting("YCODING_BENCH_STORE"));
    let store = Store::open(&path, Options::core(), support::CATALOG).unwrap();
    let service = Service::new(store.client());
    let started = Instant::now();
    let swept = service
        .prune_settled(&owner(), 30 * DAY, Vec::new, |_| {
            Ok(ycoding_core::resources::tool_output_store::MAX_BYTES)
        })
        .await;
    value(
        rows,
        "cleanup_ms",
        format!("{:.1}", started.elapsed().as_secs_f64() * 1000.0),
    );
    value(
        rows,
        "cleanup_result",
        format!("{swept:?}").replace(' ', "_"),
    );
    value(rows, "stored_after_cleanup", stored(&store));
    memory(rows, "cleanup");
    let metrics = store.client().storage_metrics().unwrap();
    value(rows, "physical_bytes", metrics.physical_bytes);
    value(rows, "logical_live_bytes", metrics.logical_live_bytes);
    drop(service);
    store.shutdown().unwrap();
    swept.expect("sweep settled");
}

#[compio::test]
#[ignore = "manual message-count benchmark, phase verify"]
async fn message_count_verify() {
    let rows: usize = setting("YCODING_BENCH_ROWS").parse().unwrap();
    let stage = setting("YCODING_BENCH_STAGE");
    let path = PathBuf::from(setting("YCODING_BENCH_STORE"));
    let store = Store::open(&path, Options::core(), support::CATALOG).unwrap();
    let service = Service::new(store.client());
    let activity = generation_activity::Service::new(0, 0);
    let entries = walk(&service, &activity).await;
    let written = if stage == "seeded" {
        rows
    } else {
        rows + DELTA
    };
    let found = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Written(seq, digest, whole) => Some((*seq, digest, *whole)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let distinct = found.iter().map(|(seq, ..)| *seq).collect::<BTreeSet<_>>();
    let missing = (1..=written)
        .filter(|seq| !distinct.contains(seq))
        .collect::<Vec<_>>();
    let foreign = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Unexpected(name) => Some(name.clone()),
            Entry::Written(seq, ..) if *seq > written => Some(id(OWNER, *seq)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let checkpoints = entries
        .iter()
        .filter(|entry| matches!(entry, Entry::Checkpoint))
        .count();
    let compactions = entries
        .iter()
        .filter(|entry| matches!(entry, Entry::Compaction(_)))
        .count();
    let faults = [
        ("duplicates", found.len() - distinct.len()),
        ("missing", missing.len()),
        ("unexpected", foreign.len()),
        (
            "out_of_order",
            found
                .windows(2)
                .filter(|pair| pair[0].0 >= pair[1].0)
                .count(),
        ),
        (
            "changed_digest",
            found
                .iter()
                .filter(|(seq, digest, _)| {
                    payload_digest(&message(OWNER, 0, *seq, "").info().unwrap().encode())
                        != **digest
                })
                .count(),
        ),
        (
            "source_text_not_whole",
            found.iter().filter(|(_, _, whole)| !whole).count(),
        ),
        ("system_misplaced", misplaced(&entries, rows)),
    ];
    for (metric, count) in [
        ("written", written),
        ("reached", found.len()),
        ("first_missing", missing.first().copied().unwrap_or(0)),
        ("last_missing", missing.last().copied().unwrap_or(0)),
        ("compactions", compactions),
        ("checkpoints", checkpoints),
    ]
    .into_iter()
    .chain(faults)
    {
        value(rows, &format!("{stage}_{metric}"), count);
    }
    for name in foreign.iter().take(8) {
        println!("unexpected entry {name}");
    }
    let expected = if stage == "seeded" { 0 } else { COMPACTIONS };
    drop(service);
    store.shutdown().unwrap();
    assert_eq!(
        (
            found.len(),
            faults.iter().map(|(_, count)| count).sum::<usize>(),
            compactions,
            checkpoints,
        ),
        (written, 0, expected, 0),
        "{stage} transcript identity"
    );
}

#[compio::test]
#[ignore = "manual message-count benchmark, fills a stopped service's own store"]
async fn message_count_client_seed() {
    let rows: usize = setting("YCODING_BENCH_ROWS").parse().unwrap();
    let data = PathBuf::from(setting("YCODING_BENCH_DATA"));
    let owner: &'static str = Box::leak(setting("YCODING_BENCH_SESSION").into_boxed_str());
    let attachments = AttachmentStore::new(data.clone()).unwrap();
    let mut pictures = std::fs::read_dir(setting("YCODING_BENCH_IMAGES"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    pictures.sort();
    let images = pictures
        .iter()
        .map(|picture| {
            let content = attachments
                .import(&std::fs::read(picture).unwrap())
                .unwrap();
            let name = picture.file_name().unwrap().to_str().unwrap();
            format!(
                r#","files":[{{"content":{},"mime":"image/png","name":"{name}"}}]"#,
                canonical_json(&content.encode())
            )
        })
        .collect::<Vec<_>>();
    assert!(!images.is_empty());
    let catalog = ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core);
    let store = Store::open(data.join("core.redb"), Options::core(), catalog).unwrap();
    let base = ycoding_store::session::latest_sequence(&store.snapshot().unwrap(), &owner.into())
        .unwrap()
        .max(0) as usize;
    append(&store, owner, base, 1, rows, Arc::new(images)).await;
    value(rows, "client_seed_base", base);
    store.shutdown().unwrap();
}

#[compio::test]
async fn sessions_in_one_store_keep_their_own_ordered_messages() {
    const OTHER: &str = "ses_three";
    let store = support::store();
    store
        .submit(|tx| {
            let mut other = tx
                .get::<SessionTable>(&ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&OWNER.into()),
                ]))?
                .unwrap();
            other.id = OTHER.into();
            SessionTable::insert(tx, &other)
        })
        .unwrap()
        .await
        .unwrap();
    append(&store, OWNER, 0, 1, 260, Arc::default()).await;
    append(&store, OTHER, 0, 1, 260, Arc::default()).await;
    let snapshot = store.snapshot().unwrap();
    for owner in [OWNER, OTHER] {
        let rows = ycoding_store::session::messages(
            &snapshot,
            &owner.into(),
            Bound::Unbounded,
            Bound::Unbounded,
            IndexOrder::Ascending,
            None,
            1_000,
        )
        .unwrap()
        .into_iter()
        .map(|row| row.record)
        .collect::<Vec<_>>();
        let expected = (1..=260)
            .map(|seq| message(owner, 0, seq, ""))
            .collect::<Vec<_>>();
        assert!(rows == expected, "{owner}");
    }
}
