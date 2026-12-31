#[path = "session_flow_support/mod.rs"]
#[allow(dead_code)]
mod flow;

use flow::{
    REJECTED, Reply, Root, TEXT, admit, file_store, local, registry, server, server_replies,
    server_status,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    harness::{
        Engine, Event as Saved, Events, Ledger, Pending, Reflector, Trigger, engine::Reflection,
    },
    session::{
        run_coordinator::{Coordinator, Error as RunError, InterruptReason},
        runner::{Local, harness_hooks::Hooks},
        store::Service,
    },
};
use ycoding_schema::{DomainDecode, JsonPath, LosslessString, ObjectDecoder, session};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart,
    session::{Event, EventTable},
    tuple_key,
};

const SESSION: &str = "ses_one";
const BEFORE: &str = "session.harness.before.1";
const AFTER: &str = "session.harness.after.1";
const INPUT: &str = "Private fixture input, for the model only";

#[derive(Default)]
struct Harness {
    reflections: AtomicUsize,
}

impl Reflector for Harness {
    fn request(&self, _: &str, _: &Trigger) -> String {
        self.reflections.fetch_add(1, Ordering::SeqCst);
        String::new()
    }

    fn reflect<'a>(
        &'a self,
        _: &'a session::Id,
        _: &'a str,
        _: String,
    ) -> Pending<'a, Option<Reflection>> {
        Box::pin(async { Ok(None) })
    }
}

impl Events for Harness {
    fn emit(&self, _: Saved) {
        panic!("a run without a contrast saves no lesson")
    }
}

fn enabled(runner: Local, harness: Arc<Harness>, root: &Root) -> Local {
    assert!(runner.install_harness(Hooks::new(Engine::new(
        Arc::new(Ledger::new(root.0.join("harness"))),
        harness.clone(),
        harness,
    ))));
    runner
}

fn events(store: &Client) -> Vec<Event> {
    let prefix = tuple_key(&[KeyPart::String(&SESSION.into())]);
    store
        .snapshot()
        .unwrap()
        .index_range::<EventTable>(
            "event_aggregate_seq_idx",
            IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 100,
            },
        )
        .unwrap()
        .into_iter()
        .map(|event| event.record)
        .collect()
}

fn pairs(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|event| matches!(event.type_.as_str(), Some(BEFORE | AFTER)))
        .collect()
}

fn assert_pair(events: &[&Event], outcome: &str) -> String {
    assert_eq!(
        events
            .iter()
            .map(|event| event.type_.as_str().unwrap())
            .collect::<Vec<_>>(),
        [BEFORE, AFTER],
    );
    assert!(events[0].seq < events[1].seq);
    let path = JsonPath::default();
    let before = ObjectDecoder::new(&events[0].data, &path).unwrap();
    let after = ObjectDecoder::new(&events[1].data, &path).unwrap();
    let run = before
        .field::<LosslessString>("runID")
        .unwrap()
        .to_utf8()
        .unwrap();
    assert_eq!(
        after.field::<LosslessString>("runID").unwrap().as_str(),
        Some(run.as_str())
    );
    assert!(!run.is_empty() && run.len() <= 128 && !run.contains(SESSION) && !run.contains(INPUT));
    assert_eq!(
        after.field::<LosslessString>("outcome").unwrap().as_str(),
        Some(outcome)
    );
    for (event, fields) in [(events[0], 2), (events[1], 3)] {
        let data = ycoding_schema::JsonObject::decode(&event.data).unwrap();
        assert_eq!(data.len(), fields, "unexpected lifecycle fields: {data:?}");
        assert_eq!(
            ObjectDecoder::new(&event.data, &path)
                .unwrap()
                .field::<LosslessString>("sessionID")
                .unwrap()
                .as_str(),
            Some(SESSION)
        );
    }
    run
}

#[compio::test]
async fn harness_pairs_each_run_and_asks_nothing_without_a_contrast() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    let (endpoint, requests, server) = server(vec![TEXT, TEXT]).await;
    let harness = Arc::new(Harness::default());
    let runner = enabled(local(&store, &endpoint, registry()), harness.clone(), &root);
    let coordinator = Coordinator::new(Arc::new(runner));
    let id = session::Id::new(SESSION).unwrap();
    for name in ["first", "second"] {
        admit(&service, SESSION, name, INPUT, "steer").await;
        ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&id))
            .await
            .unwrap()
            .unwrap();
    }
    let journal = events(&store.client());
    let lifecycle = pairs(&journal);
    assert_eq!(
        lifecycle.len(),
        4,
        "expected a pair for each completed runner invocation"
    );
    let first = assert_pair(&lifecycle[..2], "succeeded");
    let second = assert_pair(&lifecycle[2..], "succeeded");
    assert_ne!(first, second);
    for pair in lifecycle.as_chunks::<2>().0 {
        let steps = journal
            .iter()
            .filter(|event| pair[0].seq < event.seq && event.seq < pair[1].seq)
            .collect::<Vec<_>>();
        assert!(
            steps
                .iter()
                .any(|event| event.type_.as_str() == Some("session.step.started.1"))
        );
        assert!(
            steps
                .iter()
                .any(|event| event.type_.as_str() == Some("session.step.ended.1"))
        );
    }
    assert_eq!(harness.reflections.load(Ordering::SeqCst), 0);
    server.await.unwrap();
    assert_eq!(std::iter::from_fn(|| requests.try_recv().ok()).count(), 2);
}

#[compio::test]
async fn interrupted_harness_run_keeps_its_after_event() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    admit(&service, SESSION, "interrupted", INPUT, "steer").await;
    let (release, held) = futures_channel::oneshot::channel();
    let (endpoint, requests, server) = server_replies(vec![Reply::Held(held, TEXT)]).await;
    let runner = enabled(
        local(&store, &endpoint, registry()),
        Arc::new(Harness::default()),
        &root,
    );
    let coordinator = Coordinator::new(Arc::new(runner));
    let id = session::Id::new(SESSION).unwrap();
    let (running, active_id) = (coordinator.clone(), id.clone());
    let task = ycoding_core::exec::spawn(async move { running.run(&active_id).await });
    ycoding_core::exec::timeout(Duration::from_secs(10), requests.recv())
        .await
        .unwrap()
        .unwrap();
    coordinator
        .interrupt(&id, InterruptReason::User)
        .await
        .unwrap();
    assert!(matches!(
        task.await.unwrap(),
        Err(RunError::Interrupted(InterruptReason::User))
    ));
    release.send(()).unwrap();
    server.await.unwrap();
    let journal = events(&store.client());
    let lifecycle = pairs(&journal);
    assert_pair(&lifecycle, "interrupted");
    assert!(journal.iter().any(
        |event| event.type_.as_str() == Some("session.step.failed.1")
            && event.seq < lifecycle[1].seq
    ));
    assert!(requests.try_recv().is_err());
}

#[compio::test]
async fn opted_out_runner_emits_no_harness_lifecycle_events() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    admit(&service, SESSION, "off", INPUT, "steer").await;
    let (endpoint, requests, server) = server(vec![TEXT]).await;
    let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint, registry())));
    let id = session::Id::new(SESSION).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&id))
        .await
        .unwrap()
        .unwrap();
    assert!(!events(&store.client()).iter().any(|event| {
        event
            .type_
            .as_str()
            .unwrap()
            .starts_with("session.harness.")
    }));
    server.await.unwrap();
    assert_eq!(std::iter::from_fn(|| requests.try_recv().ok()).count(), 1);
}

#[compio::test]
async fn failed_harness_run_records_a_bounded_failure() {
    let root = Root::new();
    let store = file_store(&root);
    let service = Service::new(store.client());
    admit(&service, SESSION, "failed", INPUT, "steer").await;
    let (endpoint, requests, server) = server_status(vec![(400, REJECTED)]).await;
    let runner = enabled(
        local(&store, &endpoint, registry()),
        Arc::new(Harness::default()),
        &root,
    );
    let coordinator = Coordinator::new(Arc::new(runner));
    let id = session::Id::new(SESSION).unwrap();
    assert!(
        ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&id))
            .await
            .unwrap()
            .is_err()
    );
    let journal = events(&store.client());
    assert_pair(&pairs(&journal), "failed");
    server.await.unwrap();
    assert_eq!(std::iter::from_fn(|| requests.try_recv().ok()).count(), 1);
}

mod local_refinement {
    use std::{fs, path::Path};
    use ycoding_core::{
        platform::{git, worktree},
        session::refinement::{Limits, Mode, Stop, Task, cancel, results},
        tools::code_mode::Cancellation,
    };

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
    }

    fn prepare(manifest: &str) -> Task {
        Task::prepare(root(), Path::new(manifest)).unwrap()
    }

    #[test]
    fn discovery_compares_disjoint_committed_tasks_and_reopens_without_replaying() {
        use ycoding_core::session::refinement::{discover, learning, revert_learning};
        let data = super::Root::new();
        let task = prepare("apps/core/Cargo.toml");
        let repo = task.repository();
        let read = || learning(&data.0, repo).unwrap();
        let first = [
            "docs/okf/harness.md",
            "docs/okf/product-direction.md",
            "docs/okf/provider-usage.md",
        ];
        let second = [
            "docs/okf/meeting-intelligence.md",
            "docs/okf/repository-resources.md",
            "docs/okf/repository-preference.md",
        ];
        let settings = Limits {
            mode: Mode::Adaptive,
            max_attempts: 12,
            ..Limits::default()
        };
        let cancel = Cancellation::default();
        let run = |cases, limits| discover(&task, &data.0, cases, limits, &cancel);
        assert!(read().cycles.is_empty());
        assert_eq!(run(first, Limits::default()).err(), Some(Stop::Disabled));
        assert_eq!(
            run(
                first,
                Limits {
                    max_attempts: 1,
                    ..settings
                }
            )
            .err(),
            Some(Stop::AttemptLimit)
        );
        assert_eq!(run([first[0]; 3], settings).err(), Some(Stop::UnsafeInput));
        assert_eq!(
            run([first[0], first[1], "../README.md"], settings).err(),
            Some(Stop::UnsafeInput)
        );
        assert_eq!(fs::read_dir(&data.0).unwrap().count(), 0);
        let a = run(first, settings).unwrap();
        assert_eq!(a.cycles.len(), 1);
        assert_eq!(a.json(), read().json());
        let prepared = &a.cycles[0];
        assert!(prepared.baseline.verified);
        assert!(prepared.baseline.calls > 1);
        assert_ne!(prepared.study, prepared.transfer);
        assert_ne!(prepared.transfer, prepared.evaluation);
        assert!(prepared.incumbent.composed.verified && prepared.incumbent.transfer.verified);
        assert!(prepared.incumbent.transfer.calls < prepared.transfer_control.calls);
        assert_eq!(
            prepared.incumbent.transfer.facts,
            prepared.transfer_control.facts
        );
        assert!(prepared.challenger.is_none());
        assert_eq!(run(first, settings).err(), Some(Stop::RepeatedOwner));
        assert_eq!(
            run([second[0], first[2], second[1]], settings).err(),
            Some(Stop::RepeatedOwner)
        );
        assert_eq!(read().json(), a.json());
        let b = run(second, settings).unwrap();
        assert_eq!(b.cycles.len(), 2);
        let next = &b.cycles[1];
        assert_eq!(next.parent.as_ref(), Some(&prepared.revision));
        assert_ne!(next.study, prepared.study);
        assert_eq!(next.incumbent.policy, prepared.retained_policy);
        let rival = next.challenger.as_ref().unwrap();
        assert_ne!(rival.policy, next.incumbent.policy);
        assert_ne!(rival.proposal, next.incumbent.proposal);
        assert!(rival.evaluation.verified && next.incumbent.evaluation.verified);
        assert_eq!(rival.evaluation.facts, next.evaluation_control.facts);
        assert!(next.incumbent.evaluation.facts > 0);
        assert_eq!(next.retained_policy, next.incumbent.policy);
        assert_eq!(next.choice, prepared.next);
        assert!(!b.improvement_established);
        assert_eq!(b.json(), read().json());
        let reservations = results(&data.0, repo).unwrap();
        for (cycle, slots) in [(prepared, 7), (next, 11)] {
            let charged = reservations
                .iter()
                .find(|row| row.id == cycle.attempt)
                .unwrap();
            let report = serde_json::to_value(charged).unwrap();
            assert_eq!(cycle.probes, slots);
            assert_eq!(
                report["sourceChecks"], slots,
                "charge local work independently from model dispatch"
            );
            assert_eq!(
                (charged.attempts, charged.tokens, charged.cost_microusd),
                (0, Some(0), Some(0))
            );
            assert!(charged.probes.is_empty());
        }
        let abstention = reservations
            .iter()
            .find(|row| row.stop == Some(Stop::RepeatedOwner))
            .unwrap();
        assert_eq!(serde_json::to_value(abstention).unwrap()["sourceChecks"], 0);
        assert!(
            learning(&data.0, &format!("repo_{}", "b".repeat(64)))
                .unwrap()
                .cycles
                .is_empty()
        );
        for raw in first
            .into_iter()
            .chain(second)
            .chain([task.revision(), repo, "repo:///"])
        {
            assert!(!b.json().contains(raw));
        }
        println!("local-discovery {}", b.json());
        assert_eq!(
            revert_learning(&data.0, repo, &prepared.revision, &next.revision).err(),
            Some(Stop::Stale)
        );
        let back = revert_learning(&data.0, repo, &next.revision, &prepared.revision).unwrap();
        assert_eq!(back.current, a.current);
        assert_eq!(back.cycles.len(), 2);
        assert_eq!(read().json(), back.json());
        assert_eq!(
            revert_learning(&data.0, repo, &next.revision, &prepared.revision).err(),
            Some(Stop::Stale)
        );
        assert_eq!(run(second, settings).err(), Some(Stop::RepeatedOwner));
        assert_eq!(read().json(), back.json());
    }

    #[test]
    fn pinned_workspace_has_independent_tasks_and_no_checkout_effects() {
        let git = git::Service::new(4096);
        let repo = git.discover(root()).unwrap().unwrap();
        let before = git.head(&repo).unwrap().unwrap();
        let lock = fs::read(root().join("Cargo.lock")).unwrap();
        let manifest = fs::read(root().join("apps/schema/Cargo.toml")).unwrap();
        let schema = prepare("apps/schema/Cargo.toml");
        let repeated = prepare("apps/schema/Cargo.toml");
        let core = prepare("apps/core/Cargo.toml");
        assert_eq!(
            schema.repository(),
            worktree::repository_key(&repo, "trial", root()).unwrap()
        );
        assert_eq!(schema.revision(), before);
        assert_eq!(schema.id(), repeated.id());
        assert_eq!(schema.input(), repeated.input());
        assert_ne!(schema.id(), core.id());
        assert_ne!(schema.input(), core.input());
        assert_ne!(schema.id(), schema.held_out_id());
        for private in [
            "ycoding-schema",
            "Cargo.lock",
            "apps/",
            &before,
            schema.held_out_id(),
        ] {
            assert!(!schema.input().contains(private));
        }
        assert_eq!(fs::read(root().join("Cargo.lock")).unwrap(), lock);
        assert_eq!(
            fs::read(root().join("apps/schema/Cargo.toml")).unwrap(),
            manifest
        );
        assert_eq!(git.head(&repo).unwrap().unwrap(), before);
    }

    #[test]
    fn objective_checks_the_real_rebuild_closure_and_earliest_parallel_waves() {
        let schema = prepare("apps/schema/Cargo.toml");
        let core = prepare("apps/core/Cargo.toml");
        let lock = fs::read_to_string(root().join("Cargo.lock")).unwrap();
        let mut names = lock
            .split("[[package]]")
            .skip(1)
            .filter(|record| !record.lines().any(|line| line.starts_with("source = ")))
            .map(|record| {
                record
                    .lines()
                    .find_map(|line| line.strip_prefix("name = "))
                    .unwrap()
                    .trim_matches('"')
            })
            .collect::<Vec<_>>();
        names.sort_unstable();
        let node = |name| names.binary_search(&name).unwrap();
        let mut waves = vec![
            vec![node("ycoding-schema")],
            vec![
                node("ycoding-ai"),
                node("ycoding-client"),
                node("ycoding-jsonc"),
                node("ycoding-store"),
            ],
            vec![
                node("ycoding-core"),
                node("ycoding-desktop"),
                node("ycoding-tui"),
            ],
            vec![node("ycoding-runtime")],
            vec![node("native-executor")],
        ];
        let solution = serde_json::to_string(&waves).unwrap();
        assert!(schema.verify(&solution));
        assert!(!core.verify(&solution));
        assert!(!schema.verify(schema.input()));
        assert!(!schema.verify(""));
        let client = waves[1].remove(1);
        assert!(!schema.verify(&serde_json::to_string(&waves).unwrap()));
        waves.insert(2, vec![client]);
        assert!(!schema.verify(&serde_json::to_string(&waves).unwrap()));
        waves[1].push(client);
        assert!(!schema.verify(&serde_json::to_string(&waves).unwrap()));
    }

    #[test]
    fn rejects_unscoped_or_nonrepeatable_inputs_without_writes() {
        let empty = super::Root::new();
        assert!(matches!(
            Task::prepare(&empty.0, Path::new("Cargo.toml")),
            Err(Stop::NotRepository)
        ));
        for input in [
            "",
            "../Cargo.toml",
            ".git/config",
            "apps/core/src/session/mod.rs",
            "apps/core/../../apps/schema/Cargo.toml",
        ] {
            assert!(matches!(
                Task::prepare(root(), Path::new(input)),
                Err(Stop::UnsafeInput)
            ));
        }
        assert!(matches!(
            Task::prepare(root(), &root().join("apps/core/Cargo.toml")),
            Err(Stop::UnsafeInput)
        ));
        assert!(matches!(
            Task::prepare(root(), Path::new("Cargo.toml")),
            Err(Stop::UnsupportedTask)
        ));
        assert_eq!(fs::read_dir(&empty.0).unwrap().count(), 0);
    }

    #[test]
    fn disabled_cancelled_and_over_budget_setup_reserves_nothing() {
        let task = prepare("apps/schema/Cargo.toml");
        let data = super::Root::new();
        let cancellation = Cancellation::default();
        let enabled = Limits {
            mode: Mode::Parallel,
            ..Limits::default()
        };
        for (limits, reason) in [
            (
                Limits {
                    mode: Mode::Disabled,
                    ..enabled
                },
                Stop::Disabled,
            ),
            (
                Limits {
                    max_tokens: 1,
                    ..enabled
                },
                Stop::TokenLimit,
            ),
            (
                Limits {
                    max_attempts: 1,
                    ..enabled
                },
                Stop::AttemptLimit,
            ),
            (
                Limits {
                    max_latency_ms: 0,
                    ..enabled
                },
                Stop::TimeLimit,
            ),
            (
                Limits {
                    max_concurrency: 0,
                    ..enabled
                },
                Stop::ConcurrencyLimit,
            ),
            (
                Limits {
                    max_cost_microusd: 0,
                    ..enabled
                },
                Stop::SpendLimit,
            ),
        ] {
            assert_eq!(
                task.reserve(&data.0, limits, &cancellation).err(),
                Some(reason)
            );
        }
        cancellation.cancel();
        assert_eq!(
            task.reserve(&data.0, enabled, &cancellation).err(),
            Some(Stop::Cancelled)
        );
        assert!(results(&data.0, task.repository()).unwrap().is_empty());
        assert_eq!(fs::read_dir(&data.0).unwrap().count(), 0);
    }

    #[test]
    fn reservation_is_exclusive_cancel_is_scoped_and_no_execution_is_inferred() {
        let task = prepare("apps/client/Cargo.toml");
        let data = super::Root::new();
        let cancellation = Cancellation::default();
        let limits = Limits {
            mode: Mode::Sequential,
            ..Limits::default()
        };
        let ticket = task.reserve(&data.0, limits, &cancellation).unwrap();
        let id = ticket.id().to_owned();
        assert_eq!(
            task.reserve(&data.0, limits, &cancellation).err(),
            Some(Stop::Busy)
        );
        assert!(cancel(&data.0, "../Cargo.lock").is_err());
        ticket.checkpoint().unwrap();
        assert!(cancel(&data.0, &id).unwrap());
        assert_eq!(ticket.checkpoint(), Err(Stop::Cancelled));
        drop(ticket);
        assert!(!cancel(&data.0, &id).unwrap());
        let rows = results(&data.0, task.repository()).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.id, id);
        assert_eq!(row.stop, Some(Stop::Cancelled));
        assert_eq!(row.attempts, 0);
        assert!(row.probes.is_empty());
        assert!(row.guidance.is_empty());
        assert!(row.finished_ms.is_some());
        assert!(
            fs::read_dir(&data.0)
                .unwrap()
                .all(|item| item.unwrap().file_name() != "repositories")
        );
        let next = task.reserve(&data.0, limits, &cancellation).unwrap();
        assert_ne!(next.id(), id);
        drop(next);
    }

    #[test]
    fn lineage_preflight_rejects_unrunnable_arms_before_an_owner_exists() {
        let task = prepare("apps/core/Cargo.toml");
        let data = super::Root::new();
        let parallel = Limits {
            mode: Mode::Parallel,
            ..Limits::default()
        };
        for (limits, reason) in [
            (
                Limits {
                    max_attempts: 5,
                    ..parallel
                },
                Stop::AttemptLimit,
            ),
            (
                Limits {
                    max_item_bytes: 1,
                    ..parallel
                },
                Stop::InvalidLimits,
            ),
        ] {
            assert_eq!(
                task.reserve(&data.0, limits, &Cancellation::default())
                    .err(),
                Some(reason)
            );
            assert_eq!(fs::read_dir(&data.0).unwrap().count(), 0);
        }
    }

    #[test]
    fn lineage_cancel_is_visible_before_owner_exit_and_cannot_leak_to_a_new_ticket() {
        let task = prepare("apps/schema/Cargo.toml");
        let data = super::Root::new();
        let reserve = || {
            task.reserve(
                &data.0,
                Limits {
                    mode: Mode::Sequential,
                    ..Limits::default()
                },
                &Cancellation::default(),
            )
            .unwrap()
        };
        let ticket = reserve();
        let id = ticket.id().to_owned();
        for _ in 0..2 {
            assert!(cancel(&data.0, &id).unwrap());
            let rows = results(&data.0, task.repository()).unwrap();
            assert_eq!(rows.len(), 1);
            let row = &rows[0];
            assert_eq!(row.id, id);
            assert_eq!(row.finished_ms, None);
            assert_eq!(row.stop, None);
            let value = serde_json::from_str::<serde_json::Value>(&row.json()).unwrap();
            assert_eq!(value["cancellationRequested"], true);
            assert_eq!(ticket.checkpoint(), Err(Stop::Cancelled));
        }
        drop(ticket);
        let observed = results(&data.0, task.repository()).unwrap();
        assert_eq!(observed[0].stop, Some(Stop::Cancelled));
        let next = reserve();
        assert!(!cancel(&data.0, &id).unwrap());
        next.checkpoint().unwrap();
        let rows = results(&data.0, task.repository()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, next.id());
        assert_eq!(rows[1].id, id);
        assert_eq!(rows[1].json(), observed[0].json());
        assert_eq!(rows[1].attempts, 0);
        assert!(rows[1].probes.is_empty());
        assert!(rows[1].incumbent_retained);
        assert!(rows[1].prior_revision.is_none());
    }

    #[test]
    fn lineage_inspection_does_not_recreate_a_missing_ownership_lease() {
        let task = prepare("apps/core/Cargo.toml");
        let data = super::Root::new();
        let ticket = task
            .reserve(
                &data.0,
                Limits {
                    mode: Mode::Sequential,
                    ..Limits::default()
                },
                &Cancellation::default(),
            )
            .unwrap();
        drop(ticket);
        let directory = data.0.join("refinement-v1");
        let owner = directory.join("owner.lock");
        let journal = directory.join("trials.json");
        let before = fs::read(&journal).unwrap();
        fs::remove_file(&owner).unwrap();
        for _ in 0..2 {
            let observed = results(&data.0, task.repository());
            assert!(!owner.exists());
            assert_eq!(observed.err(), Some(Stop::Storage));
            assert_eq!(fs::read(&journal).unwrap(), before);
        }
        let limits = Limits {
            mode: Mode::Sequential,
            ..Limits::default()
        };
        assert_eq!(
            task.reserve(&data.0, limits, &Cancellation::default())
                .err(),
            Some(Stop::Storage)
        );
        assert!(!owner.exists());
        assert_eq!(fs::read(&journal).unwrap(), before);
    }

    #[test]
    fn lineage_rejects_non_repository_scope_without_touching_storage() {
        let task = prepare("apps/schema/Cargo.toml");
        let data = super::Root::new();
        for bad in ["", "..", task.id(), task.revision(), task.input()] {
            assert_eq!(results(&data.0, bad).err(), Some(Stop::Scope));
        }
        assert_eq!(fs::read_dir(&data.0).unwrap().count(), 0);
    }

    #[test]
    fn lineage_concurrent_cancellation_releases_control_without_releasing_owner() {
        let task = prepare("apps/core/Cargo.toml");
        let data = super::Root::new();
        let reserve = || {
            task.reserve(
                &data.0,
                Limits {
                    mode: Mode::Sequential,
                    ..Limits::default()
                },
                &Cancellation::default(),
            )
        };
        let ticket = reserve().unwrap();
        let id = ticket.id().to_owned();
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let handles = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        cancel(&data.0, &id)
                    })
                })
                .collect::<Vec<_>>();
            for handle in handles {
                assert_eq!(handle.join().unwrap(), Ok(true));
            }
        });
        assert_eq!(ticket.checkpoint(), Err(Stop::Cancelled));
        assert_eq!(reserve().err(), Some(Stop::Busy));
        drop(ticket);
        assert_eq!(cancel(&data.0, &id), Ok(false));
        let next = reserve().unwrap();
        assert_ne!(next.id(), id);
        next.checkpoint().unwrap();
        let rows = results(&data.0, task.repository()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].stop, Some(Stop::Cancelled));
        assert!(rows[1].probes.is_empty());
    }

    #[test]
    fn lineage_matches_admission_and_keeps_empty_and_stopped_trials_out_of_guidance() {
        use ycoding_core::session::refinement::{lineage, load_prior, rollback};
        let task = prepare("apps/schema/Cargo.toml");
        let other = prepare("apps/client/Cargo.toml");
        let data = super::Root::new();
        let scope = task.repository();
        let limits = Limits {
            mode: Mode::Sequential,
            max_concurrency: 10,
            max_attempts: 5,
            ..Limits::default()
        };
        let resolved = task.limits(limits).unwrap();
        assert_eq!(resolved.max_concurrency, 1);
        assert_eq!(task.limits(resolved), Ok(resolved));
        assert_eq!(task.limits(Limits::default()), Err(Stop::Disabled));
        assert_eq!(
            load_prior(&data.0, &other, Limits::default()).err(),
            Some(Stop::Disabled)
        );
        let empty = lineage(&data.0, scope).unwrap();
        assert!(empty.current.is_none() && empty.previous.is_none());
        let status = serde_json::from_str::<serde_json::Value>(&empty.json()).unwrap();
        assert_eq!(status["improvementEstablished"], false);
        assert_eq!(status.get("canary"), Some(&serde_json::Value::Null));
        assert_eq!(status.get("lastKnownGood"), Some(&serde_json::Value::Null));
        assert_eq!(status["revisions"].as_array().unwrap().len(), 0);
        assert!(load_prior(&data.0, &other, limits).unwrap().is_none());
        assert_eq!(rollback(&data.0, scope, task.id()).err(), Some(Stop::Stale));
        assert_eq!(fs::read_dir(&data.0).unwrap().count(), 0);
        for cancel_owner in [false, true] {
            let ticket = task
                .reserve(&data.0, limits, &Cancellation::default())
                .unwrap();
            let id = ticket.id().to_owned();
            let running = results(&data.0, scope).unwrap();
            assert_eq!(running[0].id, id);
            assert_eq!(running[0].limits, resolved);
            let journal = data.0.join("refinement-v1/trials.json");
            let active = fs::read(&journal).unwrap();
            assert_eq!(rollback(&data.0, scope, task.id()).err(), Some(Stop::Busy));
            assert_eq!(fs::read(&journal).unwrap(), active);
            ticket.checkpoint().unwrap();
            assert!(load_prior(&data.0, &other, limits).unwrap().is_none());
            if cancel_owner {
                assert!(cancel(&data.0, &id).unwrap());
            }
            drop(ticket);
            let before = fs::read(&journal).unwrap();
            let rows = results(&data.0, scope).unwrap();
            let expected = if cancel_owner {
                Stop::Cancelled
            } else {
                Stop::Interrupted
            };
            assert_eq!(rows[0].stop, Some(expected));
            assert_eq!(rows[0].id, id);
            assert_eq!(rows[0].attempts, 0);
            assert_eq!(lineage(&data.0, scope).unwrap().json(), empty.json());
            assert!(load_prior(&data.0, &other, limits).unwrap().is_none());
            assert_eq!(rollback(&data.0, scope, task.id()).err(), Some(Stop::Stale));
            assert_eq!(fs::read(&journal).unwrap(), before);
        }
    }

    #[test]
    fn lineage_inspection_rejects_a_detached_journal_and_preserves_the_original() {
        use ycoding_core::session::refinement::{lineage, load_prior};
        let task = prepare("apps/schema/Cargo.toml");
        let limits = Limits {
            mode: Mode::Parallel,
            ..Limits::default()
        };
        let left = super::Root::new();
        let right = super::Root::new();
        for data in [&left, &right] {
            drop(
                task.reserve(&data.0, limits, &Cancellation::default())
                    .unwrap(),
            );
        }
        let journal = "refinement-v1/trials.json";
        let first = fs::read(left.0.join(journal)).unwrap();
        let second = fs::read(right.0.join(journal)).unwrap();
        assert_ne!(first, second);
        fs::write(right.0.join(journal), &first).unwrap();
        assert_eq!(
            results(&right.0, task.repository()).err(),
            Some(Stop::Storage)
        );
        assert_eq!(
            lineage(&right.0, task.repository()).err(),
            Some(Stop::Storage)
        );
        assert_eq!(
            load_prior(&right.0, &task, limits).err(),
            Some(Stop::Storage)
        );
        assert!(
            load_prior(
                &right.0,
                &task,
                Limits {
                    recall_limit: 0,
                    ..limits
                }
            )
            .unwrap()
            .is_none()
        );
        for data in [&left, &right] {
            assert_eq!(fs::read(data.0.join(journal)).unwrap(), first);
        }
        fs::write(right.0.join(journal), &second).unwrap();
        assert_eq!(results(&right.0, task.repository()).unwrap().len(), 1);
        assert!(
            lineage(&right.0, task.repository())
                .unwrap()
                .current
                .is_none()
        );
    }

    #[test]
    fn managed_pressure_blocks_reservation_and_checkpoint_before_first_sample() {
        use ycoding_core::{
            exec::{
                budgets::{BudgetRegistry, CacheOwner},
                governor::{Governor, PRESSURE_ELEVATED_PCT, PressureBand},
            },
            session::execution::Execution,
        };

        const CHILD: &str = "YCODING_TEST_REFINEMENT_PRESSURE";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("test result: ok. 1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let task = prepare("apps/schema/Cargo.toml");
        let data = super::Root::new();
        let cancellation = Cancellation::default();
        let limits = Limits {
            mode: Mode::Sequential,
            ..Limits::default()
        };
        let reserve = || task.reserve(&data.0, limits, &cancellation);
        let registry = BudgetRegistry::global();
        let capacity = registry.total_hard_bytes();
        let elevated = (capacity * u64::from(PRESSURE_ELEVATED_PCT)).div_ceil(100);
        assert!(elevated < capacity);
        let hold = |target: u64| {
            assert_eq!(registry.total_physical_bytes(), 0);
            let mut leases = Vec::new();
            for owner in CacheOwner::ALL {
                for _ in 0..3 {
                    let bytes = owner
                        .one_shot_bypass_bytes()
                        .min(target - registry.total_physical_bytes());
                    if bytes == 0 {
                        break;
                    }
                    leases.push(registry.try_reserve(owner, bytes, bytes, false).unwrap());
                }
            }
            assert_eq!(registry.total_physical_bytes(), target);
            leases
        };

        let pressure = hold(elevated);
        let initial = Governor::global().current();
        assert_eq!(initial.revision, 0);
        assert_eq!(initial.pressure, PressureBand::Normal);
        assert_eq!(reserve().err(), Some(Stop::Pressure));
        assert!(fs::read_dir(&data.0).unwrap().next().is_none());
        assert!(results(&data.0, task.repository()).unwrap().is_empty());
        assert!(Execution::global().is_none());
        drop(pressure);
        assert_eq!(registry.total_physical_bytes(), 0);

        let ticket = reserve().unwrap();
        ticket.checkpoint().unwrap();
        let journal = data.0.join("refinement-v1/trials.json");
        let before = fs::read(&journal).unwrap();
        let below = hold(elevated - 1);
        ticket.checkpoint().unwrap();
        let last = registry
            .try_reserve(CacheOwner::UsageAndReports, 1, 1, false)
            .unwrap();
        assert_eq!(registry.total_physical_bytes(), elevated);
        assert_eq!(ticket.checkpoint(), Err(Stop::Pressure));
        drop(last);
        assert_eq!(registry.total_physical_bytes(), elevated - 1);
        ticket.checkpoint().unwrap();
        drop(below);
        assert_eq!(registry.total_physical_bytes(), 0);
        assert!(fs::read(&journal).unwrap() == before);
        let rows = results(&data.0, task.repository()).unwrap();
        let [row] = rows.as_slice() else {
            panic!("expected only the admitted reservation")
        };
        assert_eq!(row.id, ticket.id());
        assert!(row.stop.is_none() && row.finished_ms.is_none());
        assert_eq!(row.attempts, 0);
        assert_eq!(row.in_flight, 0);
        assert!(row.probes.is_empty());
        assert!(Execution::global().is_none());
    }
}
