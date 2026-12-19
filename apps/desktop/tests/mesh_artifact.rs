use std::{
    collections::{BTreeSet, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::{join, join_all};
use ycoding_desktop::{
    artifact::{
        ArtifactError, ArtifactErrorKind, ReadRequest, ReadResult, ResolveRequest, ResolvedArtifact,
    },
    mesh_artifact::{
        Budget, Cancel, Hub, MAX_BYTES, MAX_TRIANGLES, PROCESS_BUDGET, Parsed, Refusal,
        SESSION_BUDGET, Source, State, load, parse_stl,
    },
};

#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn resident() -> (u64, u64) {
    let mut info: libc::mach_task_basic_info = unsafe { std::mem::zeroed() };
    let mut count = (std::mem::size_of::<libc::mach_task_basic_info>()
        / std::mem::size_of::<libc::integer_t>())
        as libc::mach_msg_type_number_t;
    let status = unsafe {
        libc::task_info(
            libc::mach_task_self_,
            libc::MACH_TASK_BASIC_INFO,
            (&raw mut info).cast(),
            &mut count,
        )
    };
    assert_eq!(status, 0, "task_info failed");
    (info.resident_size, info.resident_size_max)
}

#[cfg(not(target_os = "macos"))]
fn resident() -> (u64, u64) {
    (0, 0)
}

fn physical(phase: &str) -> u64 {
    let (now, high) = resident();
    eprintln!("mesh-rss phase={phase} resident={now} high_water={high}");
    now
}

async fn pause(millis: u64) {
    let _ = compio::runtime::spawn(compio::time::sleep(Duration::from_millis(millis))).await;
}

#[derive(Default)]
struct Files {
    bytes: Mutex<HashMap<String, Vec<u8>>>,
    revision: Mutex<String>,
    resolves: Mutex<Vec<ResolveRequest>>,
    reads: Mutex<Vec<ReadRequest>>,
    claimed_size: Mutex<Option<u64>>,
    resolve_error: Mutex<Option<ArtifactError>>,
    read_revision: Mutex<Option<String>>,
    held: Option<Arc<AtomicBool>>,
}

impl Files {
    fn with(id: &str, bytes: Vec<u8>) -> Self {
        let files = Self::default();
        files.add(id, bytes);
        *files.revision.lock().unwrap() = "rev_1".into();
        files
    }

    fn held(self, gate: &Arc<AtomicBool>) -> Self {
        Self {
            held: Some(gate.clone()),
            ..self
        }
    }

    fn add(&self, id: &str, bytes: Vec<u8>) {
        self.bytes
            .lock()
            .unwrap()
            .insert(format!("mesh:{id}"), bytes);
    }

    fn reads(&self) -> usize {
        self.reads.lock().unwrap().len()
    }
}

impl Source for Files {
    async fn resolve(&self, request: &ResolveRequest) -> Result<ResolvedArtifact, ArtifactError> {
        self.resolves.lock().unwrap().push(request.clone());
        if let Some(error) = self.resolve_error.lock().unwrap().clone() {
            return Err(error);
        }
        let id = request.artifact_id.clone().unwrap_or_default();
        let size = (*self.claimed_size.lock().unwrap()).unwrap_or_else(|| {
            self.bytes
                .lock()
                .unwrap()
                .get(&id)
                .map_or(0, |bytes| bytes.len() as u64)
        });
        Ok(ResolvedArtifact {
            artifact_id: id,
            owner_session_id: request.session_id.clone(),
            run_id: None,
            display_name: "part.stl".into(),
            resolved_path: "meshes/part.stl".into(),
            kind: "file".into(),
            mime: "model/stl".into(),
            size,
            modified_ms: 1,
            revision: self.revision.lock().unwrap().clone(),
            status: "ready".into(),
            report_entry: None,
            entry_count: None,
            actions: Vec::new(),
        })
    }

    async fn read(&self, request: &ReadRequest) -> Result<ReadResult, ArtifactError> {
        self.reads.lock().unwrap().push(request.clone());
        while self
            .held
            .as_ref()
            .is_some_and(|gate| !gate.load(Ordering::SeqCst))
        {
            pause(1).await;
        }
        let id = request.artifact_id.clone().unwrap_or_default();
        let bytes = self
            .bytes
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .unwrap_or_default();
        let start = request.offset as usize;
        let end = (start + request.length as usize).min(bytes.len());
        Ok(ReadResult {
            data: bytes[start..end].to_vec(),
            size: bytes.len() as u64,
            revision: self
                .read_revision
                .lock()
                .unwrap()
                .clone()
                .or_else(|| Some(self.revision.lock().unwrap().clone())),
            mime: None,
        })
    }
}

fn binary(triangles: usize) -> Vec<u8> {
    let mut bytes = vec![0_u8; 80];
    bytes.extend_from_slice(&(triangles as u32).to_le_bytes());
    for index in 0..triangles {
        bytes.extend_from_slice(&[0_u8; 12]);
        for vertex in 0..9 {
            bytes.extend_from_slice(&((index * 9 + vertex) as f32).to_le_bytes());
        }
        bytes.extend_from_slice(&[0_u8; 2]);
    }
    bytes
}

const ASCII: &str = "solid part\n facet normal 0 0 1\n  outer loop\n   vertex 0 0 0\n   vertex 1 0 0\n   vertex 0 1 0\n  endloop\n endfacet\nendsolid part\n";
const FOUR_MIB_TRIANGLES: usize = 83_884;

async fn run(
    budget: &Arc<Budget>,
    source: &Files,
    session: &str,
    artifact: &str,
) -> Result<Parsed, Refusal> {
    load(budget, source, session, artifact, &Cancel::default())
        .await
        .map(|loaded| loaded.parsed)
}

fn settled(budget: &Budget) {
    assert_eq!(
        (budget.reserved_bytes(), budget.active(), budget.queued()),
        (0, 0, 0)
    );
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        pause(2).await;
    }
}

#[compio::test]
async fn a_load_asks_only_for_the_scoped_artifact_id_at_a_pinned_revision() {
    let budget = Arc::new(Budget::new());
    let source = Files::with("frame", binary(10_000));
    let parsed = run(&budget, &source, "ses_a", "frame").await.unwrap();
    assert_eq!(parsed.triangles(), 10_000);
    assert_eq!(parsed.revision, "rev_1");
    let resolves = source.resolves.lock().unwrap().clone();
    assert_eq!(
        resolves,
        [ResolveRequest {
            session_id: "ses_a".into(),
            path: None,
            artifact_id: Some("mesh:frame".into()),
            subpath: None
        }]
    );
    let reads = source.reads.lock().unwrap().clone();
    assert!(reads.len() > 1);
    let mut offset = 0;
    for read in &reads {
        assert_eq!(read.session_id, "ses_a");
        assert_eq!(read.artifact_id.as_deref(), Some("mesh:frame"));
        assert_eq!(read.expected_revision.as_deref(), Some("rev_1"));
        assert_eq!((read.path.as_str(), read.resource.clone()), ("frame", None));
        assert_eq!(read.offset, offset);
        offset += u64::from(read.length);
    }
    assert_eq!(offset, 84 + 10_000 * 50);
    settled(&budget);
    for bad in ["", "../etc/passwd", "a/b", "mesh:frame", &"x".repeat(129)] {
        assert_eq!(
            run(&budget, &source, "ses_a", bad).await,
            Err(Refusal::BadId),
            "{bad}"
        );
    }
    assert_eq!(source.resolves.lock().unwrap().len(), 1);
}

#[test]
fn binary_and_ascii_stl_decode_to_triangles_and_other_bytes_are_refused() {
    let ascii = parse_stl(ASCII.as_bytes()).unwrap();
    assert_eq!(
        ascii.positions,
        vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]
    );
    assert_eq!((ascii.min, ascii.max), ([0., 0., 0.], [1., 1., 0.]));
    let triangle = parse_stl(&binary(1)).unwrap();
    assert_eq!(triangle.positions[2], [6., 7., 8.]);
    for bad in [
        &b"not a mesh"[..],
        b"",
        b"solid empty\nendsolid empty\n",
        b"solid x\nvertex 0 0 nan\nvertex 1 1 1\nvertex 2 2 2\n",
    ] {
        assert_eq!(parse_stl(bad), Err(Refusal::Unreadable));
    }
    assert!(parse_stl(&binary(MAX_TRIANGLES)).is_ok());
    assert_eq!(
        parse_stl(&binary(MAX_TRIANGLES + 1)),
        Err(Refusal::TooManyTriangles)
    );
}

#[compio::test]
async fn a_mesh_over_the_byte_limit_is_refused_before_anything_is_reserved_or_read() {
    let budget = Arc::new(Budget::new());
    let source = Files::with("big", binary(10));
    *source.claimed_size.lock().unwrap() = Some(MAX_BYTES + 1);
    assert_eq!(
        run(&budget, &source, "ses_a", "big").await,
        Err(Refusal::TooLarge(MAX_BYTES + 1))
    );
    assert_eq!(source.reads(), 0);
    assert_eq!(budget.peak().reserved, 0);
    settled(&budget);
}

#[compio::test]
async fn a_refused_or_revised_artifact_reports_its_typed_reason_and_never_reads_on() {
    let budget = Arc::new(Budget::new());
    let denied = Files::with("frame", binary(10));
    *denied.resolve_error.lock().unwrap() = Some(ArtifactError::new(
        ArtifactErrorKind::Denied,
        "Artifact access denied.",
    ));
    assert_eq!(
        run(&budget, &denied, "ses_a", "frame").await,
        Err(Refusal::Artifact("Artifact access denied.".into()))
    );
    assert_eq!(denied.reads(), 0);
    let revised = Files::with("frame", binary(10_000));
    *revised.read_revision.lock().unwrap() = Some("rev_2".into());
    assert_eq!(
        run(&budget, &revised, "ses_a", "frame").await,
        Err(Refusal::RevisionChanged)
    );
    assert_eq!(revised.reads(), 1);
    settled(&budget);
    let hub = Hub::new(Arc::new(Budget::new()));
    let tickets = hub.wanted(1, "ses_a", &BTreeSet::from(["frame".to_string()]));
    assert_eq!(tickets.len(), 1);
    assert!(hub.complete(&denied, &tickets[0]).await);
    assert_eq!(
        hub.snapshot(1, "ses_a")["frame"],
        State::Failed("Artifact access denied.".into())
    );
    assert!(
        hub.wanted(1, "ses_a", &BTreeSet::from(["frame".to_string()]))
            .is_empty()
    );
}

#[compio::test]
async fn reservations_and_slots_are_released_on_success_failure_and_cancellation() {
    let budget = Arc::new(Budget::new());
    let source = Files::with("frame", binary(10_000));
    run(&budget, &source, "ses_a", "frame").await.unwrap();
    settled(&budget);
    *source.read_revision.lock().unwrap() = Some("rev_2".into());
    assert!(run(&budget, &source, "ses_a", "frame").await.is_err());
    settled(&budget);
    let gate = Arc::new(AtomicBool::new(false));
    let held = Files::with("frame", binary(10_000)).held(&gate);
    let cancel = Cancel::default();
    let work = load(&budget, &held, "ses_a", "frame", &cancel);
    let control = async {
        until("the read never started", || held.reads() > 0).await;
        assert!(budget.reserved_bytes() > 0 && budget.active() == 1);
        cancel.cancel();
        gate.store(true, Ordering::SeqCst);
    };
    let (result, ()) = join(work, control).await;
    assert!(matches!(result, Err(Refusal::Cancelled)));
    settled(&budget);
    assert!(budget.peak().active <= 1);
}

#[compio::test]
async fn seventeen_distinct_four_mib_reads_across_two_hubs_share_one_budget_and_settle() {
    let budget = Arc::new(Budget::new());
    let hubs = [Hub::new(budget.clone()), Hub::new(budget.clone())];
    assert!(Arc::ptr_eq(&Hub::default().budget, &Hub::default().budget));
    physical("start");
    let gate = Arc::new(AtomicBool::new(false));
    let files = Files::default().held(&gate);
    *files.revision.lock().unwrap() = "rev_1".into();
    let sample = binary(FOUR_MIB_TRIANGLES);
    assert!(sample.len() as u64 <= MAX_BYTES);
    let ids: Vec<String> = (0..17).map(|index| format!("part{index}")).collect();
    for id in &ids {
        files.add(id, sample.clone());
    }
    physical("fixture");
    let tickets: Vec<_> = (0..2)
        .flat_map(|side| {
            let wanted: BTreeSet<String> = ids.iter().skip(side).step_by(2).cloned().collect();
            hubs[side]
                .wanted(1, &format!("ses_{side}"), &wanted)
                .into_iter()
                .map(move |ticket| (side, ticket))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(tickets.len(), 17);
    let loads = join_all(
        tickets
            .iter()
            .map(|(side, ticket)| hubs[*side].complete(&files, ticket)),
    );
    let control = async {
        until("loads never stalled", || {
            files.reads() > 0 && budget.queued() >= 14
        })
        .await;
        assert!(budget.active() <= 2 && budget.reserved_bytes() <= SESSION_BUDGET);
        physical("stalled");
        gate.store(true, Ordering::SeqCst);
    };
    let (applied, ()) = join(loads, control).await;
    physical("loaded");
    assert!(applied.iter().all(|applied| *applied));
    let states: Vec<State> = hubs
        .iter()
        .enumerate()
        .flat_map(|(side, hub)| hub.snapshot(1, &format!("ses_{side}")).into_values())
        .collect();
    assert_eq!(states.len(), 17);
    assert!(states.iter().any(|state| matches!(state, State::Ready(_))));
    assert!(states.iter().all(|state| matches!(state, State::Ready(_))
        || *state == State::Failed(Refusal::MemoryFull.to_string())));
    let peak = budget.peak();
    eprintln!(
        "measured peak: reserved {} B, held {} B, active {}, process budget {PROCESS_BUDGET} B",
        peak.reserved, peak.held, peak.active
    );
    assert!(peak.active <= 2, "{peak:?}");
    assert!(
        peak.reserved <= 2 * 5 * sample.len() as u64 && peak.reserved <= SESSION_BUDGET,
        "{peak:?}"
    );
    assert!(peak.held <= PROCESS_BUDGET, "{peak:?}");
    assert!(budget.committed_bytes(None) <= PROCESS_BUDGET);
    let retained = |hub: &Hub, session: &str| {
        hub.snapshot(1, session)
            .values()
            .filter_map(|state| match state {
                State::Ready(parsed) => Some(parsed.retained_bytes()),
                _ => None,
            })
            .sum::<u64>()
    };
    assert_eq!(
        budget.committed_bytes(None),
        retained(&hubs[0], "ses_0") + retained(&hubs[1], "ses_1")
    );
    assert_eq!(budget.reserved_bytes(), 0);
    assert_eq!((budget.active(), budget.queued()), (0, 0));
    drop((applied, states, tickets, ids, sample, files, hubs));
    assert_eq!(budget.committed_bytes(None), 0);
    let disposed = Instant::now();
    physical("disposed");
    if std::env::var_os("YCODING_MESH_SETTLE").is_some() {
        for seconds in [1, 3] {
            let target = Duration::from_secs(seconds);
            while let Some(wait) = target.checked_sub(disposed.elapsed()) {
                if wait.is_zero() {
                    break;
                }
                pause(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX).max(1)).await;
            }
            physical(&format!("settled+{seconds}s"));
            eprintln!(
                "mesh-rss offset phase=settled+{seconds}s elapsed_ms={}",
                disposed.elapsed().as_millis()
            );
        }
    }
    if cfg!(target_os = "macos") {
        assert!(resident().1 > 0);
    }
}

#[compio::test]
async fn more_loads_than_the_queue_holds_are_refused_busy_while_others_wait() {
    let budget = Arc::new(Budget::new());
    let gate = Arc::new(AtomicBool::new(false));
    let files = Files::with("frame", binary(10)).held(&gate);
    let loads = join_all((0..35).map(|_| run(&budget, &files, "ses_a", "frame")));
    let control = async {
        until("queue never filled", || budget.queued() >= 32).await;
        pause(20).await;
        gate.store(true, Ordering::SeqCst);
    };
    let (outcomes, ()) = join(loads, control).await;
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Err(Refusal::Busy)))
            .count(),
        1
    );
    assert_eq!(
        outcomes.iter().filter(|outcome| outcome.is_ok()).count(),
        34
    );
    settled(&budget);
}

fn parts(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_string()).collect()
}

#[compio::test]
async fn leaving_a_to_b_and_back_cancels_the_stale_load_and_ignores_its_late_result() {
    let budget = Arc::new(Budget::new());
    let hub = Hub::new(budget.clone());
    let gate = Arc::new(AtomicBool::new(false));
    let files = Files::with("a", binary(3)).held(&gate);
    files.add("b", binary(3));
    let first = hub.wanted(1, "ses_a", &parts(&["a"]));
    assert!(hub.wanted(1, "ses_a", &parts(&["a"])).is_empty());
    let stale = first[0].cancel.clone();
    let late = hub.complete(&files, &first[0]);
    let control = async {
        until("the read never started", || files.reads() > 0).await;
        let second = hub.wanted(1, "ses_a", &parts(&["b"]));
        assert!(stale.is_cancelled());
        assert_eq!(hub.snapshot(1, "ses_a").keys().collect::<Vec<_>>(), ["b"]);
        let back = hub.wanted(1, "ses_a", &parts(&["a"]));
        assert!(second[0].cancel.is_cancelled());
        assert!(!back[0].cancel.is_cancelled());
        gate.store(true, Ordering::SeqCst);
        assert!(hub.complete(&files, &back[0]).await);
    };
    let (late, ()) = join(late, control).await;
    assert!(!late, "the first load's result is discarded");
    assert!(matches!(hub.snapshot(1, "ses_a")["a"], State::Ready(_)));
    assert_eq!(budget.committed_bytes(Some("ses_a")), 3 * 84);
    assert_eq!(budget.reserved_bytes(), 0);
    assert_eq!((budget.active(), budget.queued()), (0, 0));
}

#[compio::test]
async fn a_session_change_drops_every_held_mesh_and_its_commitment() {
    let budget = Arc::new(Budget::new());
    let hub = Hub::new(budget.clone());
    let files = Files::with("a", binary(5));
    files.add("b", binary(5));
    for (session, artifact) in [("ses_a", "a"), ("ses_b", "b")] {
        let tickets = hub.wanted(1, session, &parts(&[artifact]));
        assert!(hub.complete(&files, &tickets[0]).await);
    }
    assert!(budget.committed_bytes(None) > 0);
    assert!(hub.wanted(1, "ses_c", &BTreeSet::new()).is_empty());
    assert!(hub.snapshot(1, "ses_a").is_empty() && hub.snapshot(1, "ses_b").is_empty());
    settled(&budget);
    assert_eq!(budget.committed_bytes(None), 0);
}

#[compio::test]
async fn a_reconnect_never_exposes_old_geometry_and_drops_its_commitment_and_in_flight_loads() {
    let budget = Arc::new(Budget::new());
    let hub = Hub::new(budget.clone());
    let gate = Arc::new(AtomicBool::new(false));
    let files = Files::with("a", binary(10_000)).held(&gate);
    gate.store(true, Ordering::SeqCst);
    let tickets = hub.wanted(1, "ses_a", &parts(&["a"]));
    assert!(hub.complete(&files, &tickets[0]).await);
    let State::Ready(parsed) = hub.snapshot(1, "ses_a")["a"].clone() else {
        panic!("loaded on the first connection");
    };
    assert_eq!(parsed.revision, "rev_1");
    assert_eq!(budget.committed_bytes(None), parsed.retained_bytes());

    gate.store(false, Ordering::SeqCst);
    let again = hub.wanted(2, "ses_a", &parts(&["a"]));
    assert_eq!(again.len(), 1, "the new connection asks again");
    assert_eq!(
        budget.committed_bytes(None),
        0,
        "the old commitment is released"
    );
    assert!(
        hub.snapshot(1, "ses_a").is_empty(),
        "the old connection reads nothing"
    );
    assert_eq!(hub.snapshot(2, "ses_a")["a"], State::Loading);
    assert_eq!(hub.store.state(1, "ses_a", "a"), None);

    let reads = files.reads();
    let in_flight = hub.complete(&files, &again[0]);
    let control = async {
        until("the new read never started", || files.reads() > reads).await;
        assert!(budget.reserved_bytes() > 0);
        let third = hub.wanted(3, "ses_a", &parts(&["a"]));
        assert!(again[0].cancel.is_cancelled());
        assert_eq!(hub.snapshot(3, "ses_a")["a"], State::Loading);
        gate.store(true, Ordering::SeqCst);
        third
    };
    let (applied, third) = join(in_flight, control).await;
    assert!(!applied, "a load from a replaced connection is discarded");
    assert_eq!(budget.committed_bytes(None), 0);
    assert_eq!(budget.reserved_bytes(), 0);
    assert!(hub.complete(&files, &third[0]).await);
    assert!(matches!(hub.snapshot(3, "ses_a")["a"], State::Ready(_)));
    assert!(hub.snapshot(2, "ses_a").is_empty());
    hub.reset();
    assert!(hub.snapshot(3, "ses_a").is_empty());
    settled(&budget);
    assert_eq!(budget.committed_bytes(None), 0);
}

#[compio::test]
async fn the_decode_reservation_becomes_the_commitment_without_a_gap_or_a_double_count() {
    let budget = Arc::new(Budget::new());
    let hub = Hub::new(budget.clone());
    let files = Files::with("frame", binary(10_000));
    let ticket = hub.wanted(1, "ses_a", &parts(&["frame"])).remove(0);
    let loaded = load(&budget, &files, "ses_a", "frame", &ticket.cancel)
        .await
        .unwrap();
    let decode = budget.reserved_bytes();
    assert_eq!(
        decode,
        (84 + 10_000 * 50) * 5,
        "the reservation outlives load"
    );
    assert_eq!(budget.committed_bytes(None), 0);
    let retained = loaded.parsed.retained_bytes();
    assert_eq!(retained, 10_000 * 84);
    assert!(hub.store.finish(&budget, &ticket, Ok(loaded)));
    assert_eq!(budget.reserved_bytes(), 0);
    assert_eq!(budget.committed_bytes(None), retained);
    let peak = budget.peak();
    eprintln!(
        "measured peak: reserved {} B, held {} B",
        peak.reserved, peak.held
    );
    assert_eq!((peak.reserved, peak.held), (decode, decode));
    let cancelled = hub.wanted(1, "ses_a", &BTreeSet::new());
    assert!(cancelled.is_empty());
    assert_eq!(budget.committed_bytes(None), 0);
}

#[compio::test]
async fn a_result_finished_after_its_cancellation_is_discarded_with_its_reservation() {
    let budget = Arc::new(Budget::new());
    let hub = Hub::new(budget.clone());
    let files = Files::with("frame", binary(100));
    let ticket = hub.wanted(1, "ses_a", &parts(&["frame"])).remove(0);
    let loaded = load(&budget, &files, "ses_a", "frame", &ticket.cancel)
        .await
        .unwrap();
    ticket.cancel.cancel();
    assert!(!hub.store.finish(&budget, &ticket, Ok(loaded)));
    settled(&budget);
    assert_eq!(budget.committed_bytes(None), 0);
}

#[compio::test]
async fn dropping_one_hub_on_a_shared_budget_releases_only_its_own_commitments() {
    let budget = Arc::new(Budget::new());
    let first = Hub::new(budget.clone());
    let second = Hub::new(budget.clone());
    let files = Files::with("frame", binary(5));
    for hub in [&first, &second] {
        let tickets = hub.wanted(1, "ses_a", &parts(&["frame"]));
        assert!(hub.complete(&files, &tickets[0]).await);
    }
    assert_eq!(budget.committed_bytes(Some("ses_a")), 2 * 5 * 84);
    drop(first);
    assert_eq!(budget.committed_bytes(Some("ses_a")), 5 * 84);
    assert!(matches!(
        second.snapshot(1, "ses_a")["frame"],
        State::Ready(_)
    ));
    drop(second);
    assert_eq!(budget.committed_bytes(None), 0);
    settled(&budget);
}
