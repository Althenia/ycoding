use super::{ANSWER_BYTES, Variant, cap, isolate, read_receipts};
use crate::{
    exec, generation_activity,
    platform::{self, git, project_identity},
    resources::{agent, catalog, model},
    session::{
        lifecycle::Change,
        pending, projector, prompt_cache,
        refinement::{self, Arm, Limits, Mode, Stop, Task, digest, now, recovery::prepare_probe},
        runner::{Clock, WallClock},
        store::Service,
        usage_attribution::Attribution,
    },
    tools::{code_mode::Cancellation, policy::helper},
};
use std::{
    env, fs,
    ops::Bound::Unbounded,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
use ycoding_ai::{
    llm,
    route::{Executor, Handoff},
};
use ycoding_schema::{
    DomainEncode, ObjectEncoder, location, parse_json, permission, schema::AbsolutePath, session,
    session_delivery::Delivery, session_message, session_pending, stringify_json,
};
use ycoding_store::{
    Metadata, Options, Store, TableSpec, Versions, native,
    project::Project,
    resources::{KvTable, RequestTable, SequenceTable, UsageAnalyticsRequestTable},
    session::{EventTable, NewEvent, PendingTable, SessionTable},
};

const CHILD: &str = "YCODING_TEST_TRIAL_OWNER";
const EXIT_AT_BOUNDARY: i32 = 73;
const TITLE: &str = "Harness² local refinement";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Created,
    Reserved,
    Receipted,
    Finished,
    Renamed,
    Queued,
}

struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn task() -> Task {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    Task::prepare(root, Path::new("apps/core/Cargo.toml")).unwrap()
}

fn qualifying_history(task: &Task) -> refinement::Summary {
    let path = env::temp_dir().join(platform::identifier("history_").unwrap());
    fs::create_dir(&path).unwrap();
    let data = Directory(path);
    let limits = Limits {
        mode: Mode::Sequential,
        ..Limits::default()
    };
    let (_ticket, mut row) = task
        .admit(&data.0, limits, &Cancellation::default(), None, None)
        .unwrap();
    row.model_key = digest("test model");
    row.tool_key = digest("test tools");
    row.guidance.push(refinement::Guidance::Checklist);
    row.proposals.push(refinement::Proposal {
        version: 1,
        component: Arm::General,
        delta: refinement::Guidance::Checklist,
        hypothesis: "Check coverage".into(),
        predicted_benefit: "Fewer retries".into(),
        risk: "Longer input".into(),
        expires_ms: now() + 60_000,
        depth: 1,
        prior: false,
        supported: Some(true),
    });
    row.finished_ms = Some(now());
    row
}

fn fresh_pair(seed: &refinement::Summary, number: usize) -> refinement::Summary {
    let mut row = seed.clone();
    row.id = format!("htr_{number}");
    row.owner_key = Some(digest(&row.id));
    row.task_id = digest(&format!("task-{number}"));
    row.held_out_id = digest(&format!("holdout-{number}"));
    for arm in [
        Arm::Baseline,
        Arm::General,
        Arm::Composed,
        Arm::HeldOutBaseline,
        Arm::HeldOutComposed,
    ] {
        let control = matches!(arm, Arm::Baseline | Arm::HeldOutBaseline);
        row.probes.push(refinement::Probe {
            arm,
            guidance: if control {
                vec![]
            } else {
                row.guidance.clone()
            },
            verified: Some(true),
            receipt: Some(digest(&format!("{number}-{arm:?}"))),
            attempts: 1,
            tokens: Some(if control { 100 } else { 95 }),
            cost_microusd: Some(10),
            elapsed_ms: Some(1),
            stop: None,
        });
    }
    row.attempts = 5;
    row.tokens = Some(485);
    row.cost_microusd = Some(50);
    row
}

#[test]
fn qualifying_pairs_keep_the_incumbent_before_at_and_after_the_old_threshold() {
    use refinement::{Disposition, evidence::History};
    let seed = qualifying_history(&task());
    let mut history = History::default();
    for n in 1..=9 {
        let mut row = fresh_pair(&seed, n);
        history.record(&mut row).unwrap();
        let view: serde_json::Value = serde_json::from_str(&history.view().json()).unwrap();
        assert_eq!(view["revisions"][n - 1]["pairs"], n);
        assert_eq!(view["revisions"][n - 1]["qualified"], true);
        assert_eq!(
            row.decision,
            Some(if n < 8 {
                Disposition::InsufficientEvidence
            } else {
                Disposition::Retained
            }),
            "pair {n}"
        );
        assert!(row.incumbent_retained);
        assert_eq!(view.get("canary"), Some(&serde_json::Value::Null));
        assert_eq!(view.get("lastKnownGood"), Some(&serde_json::Value::Null));
        assert_eq!(view["improvementEstablished"], false);
        assert_eq!(view["reversals"], serde_json::json!([]));
        let before = history.view().json();
        let mut reused = fresh_pair(&seed, n);
        assert_eq!(history.record(&mut reused), Err(Stop::MissingReceipt));
        reused.held_out_fresh = false;
        history.record(&mut reused).unwrap();
        assert_eq!(reused.decision, Some(Disposition::ReusedHoldout));
        assert_eq!(history.view().json(), before);
    }
}

#[test]
fn historical_canaries_are_auditable_and_reversible_but_not_reusable() {
    use refinement::evidence::History;
    let mut task = task();
    let seed = qualifying_history(&task);
    let mut history = History::default();
    for n in 1..=8 {
        history.record(&mut fresh_pair(&seed, n)).unwrap();
    }
    task.primary.id = format!("0{}", &task.id()[1..]);
    let mut legacy = serde_json::to_value(history).unwrap();
    legacy["revisions"][7]["disposition"] = serde_json::json!("scoped_canary");
    let mut restored: History = serde_json::from_value(legacy).unwrap();
    let view = restored.view();
    let current = view.current.unwrap();
    let previous = view.previous.unwrap();
    assert!(restored.prior(&task, seed.limits).is_none());
    let before = restored.view().json();
    let mut stale = fresh_pair(&seed, 9);
    stale.prior_revision = Some(current.clone());
    stale.canary_revision = Some(current.clone());
    assert_eq!(restored.record(&mut stale), Err(Stop::Stale));
    assert_eq!(restored.view().json(), before);
    restored.rollback(&current).unwrap();
    assert_eq!(restored.view().current, Some(previous));
    assert_eq!(restored.rollback(&current), Err(Stop::Stale));
    let journal: serde_json::Value = serde_json::from_str(&restored.view().json()).unwrap();
    assert_eq!(journal["revisions"][7]["disposition"], "scoped_canary");
    assert_eq!(journal["reversals"].as_array().unwrap().len(), 1);
    assert_eq!(journal["reversals"][0]["automatic"], false);
}

fn resolved(task: &Task) -> helper::Resolved {
    let bundled = fs::read_to_string(
        task.root
            .join("apps/runtime/assets/models-dev.snapshot.json"),
    )
    .unwrap();
    let provider = catalog::models_dev::normalize(&parse_json(&bundled).unwrap())
        .unwrap()
        .into_iter()
        .find(|item| item.info.id.0.as_str() == Some("openai"))
        .unwrap();
    let selected = provider
        .models
        .iter()
        .find(|item| item.id.as_str() == Some("gpt-6-astra"))
        .unwrap();
    let info = catalog::project(selected, &provider.info);
    helper::Resolved {
        model: model::from_catalog_model(&info, None).unwrap(),
        selection: ycoding_schema::model::Ref {
            id: info.id.clone(),
            provider_id: info.provider_id.clone(),
            variant: None,
            profile: None,
        },
        info,
        account_identity: None,
    }
}

fn crash(data: &Path, id: &session::Id, at: Boundary) -> ! {
    let runtime = exec::build_runtime().unwrap();
    let task = task();
    let resolved = resolved(&task);
    let db = Store::initialize(
        data.join("trial.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new(platform::random().unwrap(), 1),
    )
    .unwrap();
    let store = Service::for_refinement(db.client());
    let repo = project_identity::resolve(&git::Service::new(1024 * 1024), &task.root).unwrap();
    let location = location::Ref {
        directory: AbsolutePath::new(repo.directory.to_str().unwrap()).unwrap(),
        workspace_id: None,
    };
    let project = Project {
        id: repo.id.into(),
        worktree: location.directory.as_lossless().clone(),
        vcs: repo.vcs.map(|vcs| vcs.kind.as_str().into()),
        name: None,
        icon_url: None,
        icon_url_override: None,
        icon_color: None,
        time_created: now(),
        time_updated: now(),
        time_initialized: None,
        sandboxes: Vec::new(),
        commands: None,
    };
    runtime
        .block_on(store.record_project(project.clone(), None))
        .unwrap();
    let mut agent = agent::empty(agent::DEFAULT_ID.into());
    agent.model = Some(resolved.selection.clone());
    agent.permissions = vec![permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("deny".into()),
    }];
    let create = |id: &session::Id| {
        let created = now();
        NewEvent {
            id: projector::random_event_id().unwrap().into_lossless(),
            aggregate_id: id.as_lossless().clone(),
            created,
            type_: "session.created.2".into(),
            data: ObjectEncoder::new()
                .field("sessionID", id)
                .field("projectID", &project.id)
                .field("scope", &session::Scope::Bound)
                .field("location", &location)
                .field("agent", &agent.id)
                .field("model", &resolved.selection)
                .field("permissionCeiling", &agent.permissions)
                .field("title", TITLE)
                .field("created", &(created as f64))
                .finish(),
        }
    };
    let neighbor = session::Id::new(platform::identifier("ses_").unwrap()).unwrap();
    runtime.block_on(store.create(create(&neighbor))).unwrap();
    let event = create(id);
    let guard = runtime
        .block_on(refinement::begin_owner(data, &store, &task, &event))
        .unwrap();
    let owner = runtime.block_on(store.create(event)).unwrap();
    assert!(super::owner(&store, id).unwrap() == owner);
    if at == Boundary::Created {
        process::exit(EXIT_AT_BOUNDARY);
    }
    let limits = Limits {
        mode: Mode::Sequential,
        ..Limits::default()
    };
    let cancel = Cancellation::default();
    let (ticket, mut row) = task
        .admit(data, limits, &cancel, Some(&guard), None)
        .unwrap();
    let ticket = Arc::new(ticket);
    assert_eq!(task.reserve(data, limits, &cancel).err(), Some(Stop::Busy));
    assert!(
        refinement::results(data, task.repository()).unwrap()[0]
            .finished_ms
            .is_none()
    );
    if at == Boundary::Finished {
        assert!(refinement::cancel(data, ticket.id()).unwrap());
        runtime.block_on(ticket.save(&mut row, true)).unwrap();
        assert_eq!(row.stop, Some(Stop::Cancelled));
        assert!(row.finished_ms.is_some() && !row.recovered);
        process::exit(EXIT_AT_BOUNDARY);
    }
    if at == Boundary::Renamed {
        assert!(
            runtime
                .block_on(store.change(id, Change::Rename("Review rebuild order".into())))
                .unwrap()
        );
        process::exit(EXIT_AT_BOUNDARY);
    }
    if at == Boundary::Queued {
        let event_id = projector::random_event_id().unwrap();
        runtime
            .block_on(store.admit(pending::Request {
                id: session_message::Id::from_event(&event_id),
                session_id: id.clone(),
                event_id,
                input: session_pending::Message::User(session_pending::UserMessage {
                    data: session_pending::UserData {
                        text: task.input().into(),
                        files: None,
                        agents: None,
                        metadata: None,
                    },
                    delivery: Delivery::Queue,
                }),
                created: now(),
            }))
            .unwrap();
        process::exit(EXIT_AT_BOUNDARY);
    }
    let variant = Variant::new(Arm::Baseline, &[]);
    let mut request = helper::request(
        &owner,
        &resolved,
        vec![variant.system(row.limits).unwrap().as_str().into()],
        vec![llm::Message::user(task.input())],
    );
    isolate(&mut request, &digest(&format!("{}:0:0", row.id)));
    let (tokens, cost) = cap(&mut request, &resolved).unwrap();
    assert!(tokens > 0 && tokens <= row.limits.max_tokens);
    assert!(cost > 0 && cost <= row.limits.max_cost_microusd);
    row.model_key = digest(&format!(
        "refinement/v2:{}:{}::{}",
        row.repository,
        resolved.model.route.id,
        stringify_json(&resolved.selection.encode())
    ));
    row.tool_key = prompt_cache::tool_digest(&request.tools);
    let (request_id, pending) = prepare_probe(
        variant.arm,
        &variant.guidance,
        &resolved,
        &request,
        tokens,
        cost,
    )
    .unwrap();
    runtime
        .block_on(ticket.reserve_batch(&mut row, vec![pending]))
        .unwrap();
    assert_eq!(row.in_flight, 1);
    assert_eq!((row.reserved_tokens, row.reserved_microusd), (tokens, cost));
    assert!(read_receipts(&store, id, 1).unwrap().is_empty());
    if at == Boundary::Reserved {
        process::exit(EXIT_AT_BOUNDARY);
    }
    assert!(refinement::cancel(data, ticket.id()).unwrap());
    cancel.cancel();
    let clock: Arc<dyn Clock> = Arc::new(WallClock);
    let generation = generation_activity::Service::new(clock.now(), clock.nanos());
    let handoff = Handoff::new(
        false,
        Some(Arc::new(|| panic!("cancelled probe reached dispatch"))),
    );
    let result = runtime
        .block_on(helper::stream_observed_with_id(
            &store,
            &Executor::default_http(),
            helper::StreamInput {
                generation: &generation,
                clock: &clock,
                session: &owner,
                resolved: &resolved,
                agent: &agent,
                source: "harness-probe",
                input_id: None,
                request,
                cancellation: &cancel,
                byte_limit: Some(ANSWER_BYTES),
                require_stop: true,
                attribution: Attribution::Unanchored,
            },
            false,
            handoff.clone(),
            Some(ticket.deadline),
            request_id.clone(),
        ))
        .unwrap();
    assert!(result.cancelled && !result.finished && result.tokens.is_none());
    assert_eq!(handoff.state().sends, 0);
    assert_eq!(generation.active(), 0);
    let receipts = read_receipts(&store, id, 2).unwrap();
    assert_eq!(receipts.len(), 1);
    assert!(&receipts[0].id == request_id.as_lossless());
    assert_eq!(
        store
            .log_selected(id, &["session.provider.request.recorded.3"], None, 2)
            .unwrap()
            .events
            .len(),
        1
    );
    process::exit(EXIT_AT_BOUNDARY);
}

fn journal(data: &Path) -> Option<Vec<u8>> {
    let path = data.join("refinement-v1/trials.json");
    path.try_exists().unwrap().then(|| fs::read(path).unwrap())
}

fn versions(store: &Service) -> Versions {
    store
        .client
        .snapshot()
        .unwrap()
        .versions(&[
            KvTable::NAME,
            SessionTable::NAME,
            EventTable::NAME,
            PendingTable::NAME,
            RequestTable::NAME,
            SequenceTable::NAME,
            UsageAnalyticsRequestTable::NAME,
        ])
        .unwrap()
}

fn contention(runtime: &compio::runtime::Runtime, data: &Path, store: &Service) {
    let before = versions(store);
    let charges = journal(data);
    for name in ["owner.lock", "control.lock"] {
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .open(data.join("refinement-v1").join(name))
            .unwrap();
        lock.try_lock().unwrap();
        let (release, held) = mpsc::channel();
        let guard = thread::spawn(move || {
            let prompt = held.recv_timeout(Duration::from_secs(3)).is_ok();
            drop(lock);
            prompt
        });
        let result = runtime.block_on(refinement::recover(data, &store.client));
        let released = release.send(()).is_ok();
        assert!(
            guard.join().unwrap() && released,
            "recovery waited for {name}"
        );
        assert_eq!(result, Err(Stop::Busy), "held {name}");
        assert!(
            store.client.versions_current(&before),
            "store changed under {name}"
        );
        assert!(journal(data) == charges, "reservation changed under {name}");
    }
}

fn inspect(data: &Path, task: &Task) -> Vec<refinement::Summary> {
    let before = journal(data);
    let rows = refinement::results(data, task.repository()).unwrap();
    let lineage = refinement::lineage(data, task.repository()).unwrap();
    assert!(lineage.current.is_none() && lineage.previous.is_none());
    assert!(journal(data) == before, "inspection rewrote the journal");
    for row in &rows {
        let json = row.json();
        assert!(!json.contains("ses_") && !json.contains("evt_") && !json.contains("prq_"));
        assert!(!json.contains(task.input()) && !json.contains(task.root.to_str().unwrap()));
        assert!(
            row.incumbent_retained && row.decision.is_none() && row.evidence_revision.is_none()
        );
    }
    rows
}

fn restart(at: Boundary, case: &str) {
    if let Ok(value) = env::var(CHILD) {
        let id = session::Id::new(value.clone()).unwrap();
        assert!(
            value
                .bytes()
                .all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
        );
        crash(&env::temp_dir().join(value), &id, at);
    }
    let value = platform::identifier("ses_").unwrap();
    let id = session::Id::new(value.clone()).unwrap();
    let path = env::temp_dir().join(&value);
    fs::create_dir(&path).unwrap();
    let data = Directory(path);
    let module = module_path!().split_once("::").unwrap().1;
    let status = Command::new(env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{case}"), "--test-threads=1"])
        .env(CHILD, value)
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(EXIT_AT_BOUNDARY),
        "did not reach the crash boundary"
    );
    let task = task();
    let runtime = exec::build_runtime().unwrap();
    let mut first = None;
    for pass in 0..2 {
        let db = Store::open(
            data.0.join("trial.redb"),
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap();
        let store = Service::for_refinement(db.client());
        let sessions = store
            .client
            .snapshot()
            .unwrap()
            .scan::<SessionTable>(Unbounded, Unbounded, 3)
            .unwrap();
        assert_eq!(sessions.len(), 2);
        let other = sessions
            .iter()
            .find(|row| row.id != *id.as_lossless())
            .unwrap();
        assert_eq!(other.title.as_str(), Some(TITLE));
        assert!(other.time_archived.is_none() && other.time_removed.is_none());
        let neighbor = session::Id::new(other.id.clone()).unwrap();
        let untouched = store.log(&neighbor, None, 3).unwrap();
        assert_eq!(untouched.events.len(), 1);
        let owner_log = store.log(&id, None, 8).unwrap();
        let pending = Service::pending_rows(&store.client.snapshot().unwrap(), &id).unwrap();
        assert_eq!(pending.len(), usize::from(at == Boundary::Queued));
        let receipts = read_receipts(&store, &id, 2).unwrap();
        assert_eq!(receipts.len(), usize::from(at == Boundary::Receipted));
        let initial = versions(&store);
        let before = inspect(&data.0, &task);
        assert_eq!(before.len(), usize::from(at != Boundary::Created));
        let bytes = journal(&data.0);
        assert!(store.client.versions_current(&initial));
        if pass == 0 && matches!(at, Boundary::Reserved | Boundary::Receipted) {
            contention(&runtime, &data.0, &store);
        }
        runtime
            .block_on(store.reconcile_interrupted(now()))
            .unwrap();
        let recovered = runtime.block_on(refinement::recover(&data.0, &store.client));
        if matches!(at, Boundary::Renamed | Boundary::Queued) {
            assert_eq!(recovered, Err(Stop::Scope));
            assert!(store.client.versions_current(&initial));
        } else {
            assert_eq!(recovered, Ok(pass == 0));
            if pass != 0 {
                assert!(
                    store.client.versions_current(&initial),
                    "second recovery wrote to the store"
                );
            }
        }
        let rows = inspect(&data.0, &task);
        assert_eq!(rows.len(), before.len());
        assert!(
            store.log(&neighbor, None, 3).unwrap() == untouched,
            "changed same-title neighbor"
        );
        assert!(
            Service::pending_rows(&store.client.snapshot().unwrap(), &id).unwrap() == pending,
            "modified new work"
        );
        assert!(
            read_receipts(&store, &id, 2).unwrap() == receipts,
            "replayed or replaced a request"
        );
        if let [row] = rows.as_slice() {
            assert!(row.id == before[0].id && row.finished_ms.is_some());
            assert_eq!(row.attempts, 0);
            if matches!(at, Boundary::Reserved | Boundary::Receipted) {
                assert!(row.reserved_tokens > 0 && row.reserved_microusd > 0);
                assert_eq!((row.tokens, row.cost_microusd), (None, None));
                assert!(row.recovered);
            }
            match at {
                Boundary::Receipted => {
                    let receipt = &receipts[0];
                    assert_eq!(receipt.source.as_str(), Some("harness-probe"));
                    assert_eq!(
                        receipt.outcome.as_ref().and_then(|s| s.as_str()),
                        Some("cancelled")
                    );
                    assert_eq!(
                        (receipt.attempts, receipt.usage_reported, receipt.cost),
                        (0, Some(0), None)
                    );
                    let measurement = receipt.measurement().unwrap();
                    assert_eq!(
                        (
                            measurement.version,
                            measurement.reported_attempts,
                            measurement.priced_attempts
                        ),
                        (2, 0, 0)
                    );
                    assert_eq!(row.stop, Some(Stop::Cancelled));
                    assert_eq!(
                        row.probes.len(),
                        1,
                        "committed cancellation receipt was not reconciled"
                    );
                    let probe = &row.probes[0];
                    assert_eq!(probe.receipt, Some(digest(receipt.id.as_str().unwrap())));
                    assert_eq!(
                        (probe.arm, probe.attempts, probe.stop),
                        (Arm::Baseline, 0, Some(Stop::Cancelled))
                    );
                    assert_eq!(
                        (probe.verified, probe.tokens, probe.cost_microusd),
                        (None, None, None)
                    );
                    assert_eq!(row.in_flight, 0);
                }
                Boundary::Reserved => {
                    assert_eq!(row.stop, Some(Stop::Interrupted));
                    assert_eq!(row.in_flight, 1);
                    assert_eq!(row.reserved_tokens, before[0].reserved_tokens);
                    assert_eq!(row.reserved_microusd, before[0].reserved_microusd);
                    assert!(
                        row.probes
                            .iter()
                            .all(|probe| probe.receipt.is_none() && probe.verified.is_none())
                    );
                }
                Boundary::Finished => {
                    assert_eq!(row.stop, Some(Stop::Cancelled));
                    assert!(!row.recovered && row.json() == before[0].json());
                }
                _ => {}
            }
        }
        let owner = store.get_cached(&id).unwrap().unwrap();
        let log = store.log(&id, None, 8).unwrap();
        if matches!(at, Boundary::Renamed | Boundary::Queued) {
            assert!(!owner.archived && owner.removed.is_none());
            assert!(
                log == owner_log && journal(&data.0) == bytes,
                "foreign activity was changed"
            );
        } else {
            assert!(
                owner.archived && owner.removed.is_some(),
                "crashed trial Session remains in the workspace"
            );
            assert_eq!(log.events.len(), 2 + receipts.len());
            assert_eq!(
                store
                    .log_selected(&id, &["session.archived.2"], None, 2)
                    .unwrap()
                    .events
                    .len(),
                1
            );
        }
        let state = (
            log,
            journal(&data.0),
            rows.iter()
                .map(refinement::Summary::json)
                .collect::<Vec<_>>(),
        );
        if pass == 0 {
            first = Some(state);
        } else {
            assert!(
                Some(state) == first,
                "second startup changed recovery evidence"
            );
        }
        db.shutdown().unwrap();
    }
}

macro_rules! crash_case {
    ($name:ident, $boundary:ident) => {
        #[test]
        fn $name() {
            restart(Boundary::$boundary, stringify!($name));
        }
    };
}

crash_case!(crash_after_creation_before_admission, Created);
crash_case!(crash_after_reservation_without_a_receipt, Reserved);
crash_case!(
    crash_after_cancelled_receipt_before_journal_settlement,
    Receipted
);
crash_case!(crash_after_final_save_before_cleanup, Finished);
crash_case!(preserve_renamed_owner, Renamed);
crash_case!(preserve_new_queued_input, Queued);
