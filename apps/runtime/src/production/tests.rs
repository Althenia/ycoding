use super::*;
mod configured_failure;
mod plugin_preparation;
mod sweep;
mod wiring;
use futures_channel::oneshot;
use std::{
    collections::BTreeMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering},
};
use ycoding_core::{
    process::guardrails::Input,
    resources::{memory::Scope, model::Error},
    session::{helper_generation::Generate, revert::Snapshots, usage_read::PricingRef},
    tools::{
        context::Context,
        policy::{Effect, helper::Role, questions::Admission},
    },
    ycoding_schema::{DomainDecode, DomainEncode, form, parse_json, question, session},
    ycoding_store::{
        Metadata, Options, Store, project,
        resources::{Request, RequestTable, Secret},
        session::{Document, Revision, RevisionTable, SessionTable},
    },
};

#[path = "../../tests/support/catalog.rs"]
#[allow(dead_code)]
mod catalog_fixture;

const MODELS: &str = r#"{"openai":{"id":"openai","name":"OpenAI","api":"http://127.0.0.1:1","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai","models":{"gpt-runtime":{"id":"gpt-runtime","name":"Runtime","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192},"cost":{"input":2,"output":3}},"gpt-helper":{"id":"gpt-helper","name":"Helper","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":false,"limit":{"context":64000,"output":4096},"cost":{"input":1,"output":2}}}}}"#;

static FIXTURE: AtomicU64 = AtomicU64::new(0);

#[test]
fn retired_generation_stops_watching_and_evicted_generation_does_not_reload() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let old = f.services(&locations);
    let composed = old.production.as_ref().unwrap();
    let generation = composed.generation;
    let stopped = composed.watch_stop.subscribe();
    assert!(!*stopped.borrow());
    assert!(locations.reload_generation(&old.info, generation).unwrap());
    assert!(*stopped.borrow());
    let current = f.services(&locations);
    let current_generation = current.production.as_ref().unwrap().generation;
    locations
        .evict(current.info.directory.as_lossless(), None)
        .unwrap();
    assert!(
        !locations
            .reload_generation(&current.info, current_generation)
            .unwrap()
    );
}

#[test]
fn a_location_whose_directory_is_gone_is_not_rebuilt_and_fails_no_reload() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let first = f.services(&locations);
    let composed = first.production.as_ref().unwrap();
    let generation = composed.generation;
    let stopped = composed.watch_stop.subscribe();
    std::fs::remove_dir_all(f.directory()).unwrap();
    assert!(
        !locations
            .reload_generation(&first.info, generation)
            .unwrap()
    );
    locations.reload_current().unwrap();
    assert!(!*stopped.borrow());
    locations.close().unwrap();
}

#[compio::test]
async fn watch_loop_exits_when_already_stopped() {
    let f = fixture("{}", "{}");
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let notified = notify.clone();
    let connections = f
        .feed
        .subscribe_types(
            ycoding_core::event_feed::Scope::Global,
            &["integration.connection.updated"],
            move || notified.wake(),
        )
        .unwrap();
    let (_stop, stopped) = watch::channel(true);
    let (_models, models) = watch::channel(0);
    let (_wellknown, wellknown) = watch::channel(0);
    let (_sender, updates) = async_channel::unbounded();
    ycoding_core::exec::timeout(
        Duration::from_millis(100),
        run_watch_loop(
            stopped,
            None,
            models,
            wellknown,
            f.feed.clone(),
            connections,
            notify,
            updates,
            true,
            |_| async { panic!("stopped watcher must not reload") },
        ),
    )
    .await
    .expect("already stopped watcher should exit");
}

#[compio::test]
async fn failed_watch_reload_backs_off_and_stop_interrupts_delay() {
    let f = fixture("{}", "{}");
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let notified = notify.clone();
    let connections = f
        .feed
        .subscribe_types(
            ycoding_core::event_feed::Scope::Global,
            &["integration.connection.updated"],
            move || notified.wake(),
        )
        .unwrap();
    let (stop, stopped) = watch::channel(false);
    let (_models, models) = watch::channel(0);
    let (_wellknown, wellknown) = watch::channel(0);
    let (sender, updates) = async_channel::unbounded();
    let (reloads, observed) = async_channel::unbounded();
    let task = ycoding_core::exec::spawn_local(run_watch_loop(
        stopped,
        None,
        models,
        wellknown,
        f.feed.clone(),
        connections,
        notify,
        updates,
        true,
        move |cause: crate::locations::ReloadCause| {
            let reloads = reloads.clone();
            async move {
                reloads.send((cause.name, cause.file)).await.unwrap();
                false
            }
        },
    ));
    let changed = crate::locations::ReloadCause {
        name: "file_changed",
        file: Some(PathBuf::from("ycoding.json")),
    };
    sender.send(changed.clone()).await.unwrap();
    assert_eq!(
        ycoding_core::exec::timeout(Duration::from_secs(2), observed.recv())
            .await
            .unwrap()
            .unwrap(),
        ("file_changed", Some(PathBuf::from("ycoding.json")))
    );
    sender.send(changed).await.unwrap();
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(200), observed.recv())
            .await
            .is_err()
    );
    let _ = stop.send_replace(true);
    ycoding_core::exec::timeout(Duration::from_millis(500), task)
        .await
        .unwrap()
        .unwrap();
}
// The analytics engine is a process-wide singleton; tests that start it take turns.
static ANALYTICS_ENGINE: maitake_sync::Mutex<()> = maitake_sync::Mutex::new(());

#[test]
fn orderly_worker_stack_reopens_fixed_store_64_times_in_one_process() {
    use crate::liveness::{Bounds, Deadline, Supervisor};
    use ycoding_core::{
        exec::{CorePool, ReadPool},
        ycoding_store::{analytics::operations, native, usage_cells},
    };
    let sample = |stage: &str, cycle: i32| {
        let memory = ycoding_core::observability::memory::Scalar::sample();
        let fds = std::fs::read_dir(if cfg!(target_os = "linux") {
            "/proc/self/fd"
        } else {
            "/dev/fd"
        })
        .ok()
        .map(Iterator::count);
        #[cfg(target_os = "macos")]
        let threads = {
            let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
            let size = size_of::<libc::proc_taskinfo>() as i32;
            let read = unsafe {
                libc::proc_pidinfo(
                    std::process::id() as i32,
                    libc::PROC_PIDTASKINFO,
                    0,
                    info.as_mut_ptr().cast(),
                    size,
                )
            };
            (read == size).then(|| unsafe { info.assume_init() }.pti_threadnum as usize)
        };
        #[cfg(not(target_os = "macos"))]
        let threads = std::fs::read_dir("/proc/self/task")
            .ok()
            .map(Iterator::count);
        eprintln!(
            "stage={stage} cycle={cycle} fds={fds:?} threads={threads:?} rss={:?} footprint={:?} peak_rss={:?}",
            memory.rss_bytes, memory.footprint_bytes, memory.peak_rss_bytes
        );
    };
    let runtime = compio::runtime::Runtime::new().unwrap();
    let _engine = runtime.block_on(ANALYTICS_ENGINE.lock());
    let root = std::env::temp_dir().join(format!(
        "orderly-workers-{}-{}",
        std::process::id(),
        crate::ids::now_millis()
    ));
    std::fs::create_dir(&root).unwrap();
    let file = root.join("core.redb");
    let catalog = native::catalog(native::DatabaseKind::Core);
    let seed =
        Store::initialize(&file, Options::core(), catalog, Metadata::new([31; 16], 1)).unwrap();
    seed.submit(|tx| {
        let session = catalog_fixture::record("ses_fixed");
        project::ProjectTable::insert(
            tx,
            &project::Project {
                id: session.project_id.clone(),
                worktree: session.directory.clone(),
                vcs: None,
                name: None,
                icon_url: None,
                icon_url_override: None,
                icon_color: None,
                time_created: session.time_created,
                time_updated: session.time_updated,
                time_initialized: None,
                sandboxes: vec![],
                commands: None,
            },
        )?;
        SessionTable::insert(tx, &session)
    })
    .unwrap()
    .wait()
    .unwrap();
    seed.shutdown().unwrap();
    let mut peak_close = Duration::ZERO;
    sample("baseline", 0);
    for cycle in 1..=64 {
        let store = Store::open(&file, Options::core(), catalog).unwrap();
        let weak = store.downgrade();
        let core = CorePool::new(2).unwrap();
        let reads = ReadPool::new(2).unwrap();
        let read = reads.clone();
        let supervisor = Supervisor::start(
            Some(core.clone()),
            Bounds::production(),
            Deadline::new(
                Duration::from_secs(60),
                Arc::new(|| panic!("shutdown overrun")),
            ),
            || panic!("unexpected stall"),
        )
        .unwrap();
        let (validated, ready) = std::sync::mpsc::channel();
        let validation = usage_cells::on_validated(&store, move || validated.send(()).unwrap());
        let mut consumers = view_consumers::ViewConsumers::start(store.client(), None);
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(validation);
        let composition = composition::Composition::start_reports_for_version(
            store.client(),
            root.join("analytics"),
            None,
            Some("1.0".into()),
        )
        .unwrap();
        let joined = owner::ProductionOwner::scope(&runtime, |owner| {
            let context = runtime
                .block_on(owner.production_context().unwrap())
                .unwrap();
            let client = store.client();
            let task = core.spawn_on_core(0, async move {
                read.run_responsive(Duration::from_secs(2), async move {
                    ycoding_core::exec::spawn_read_blocking(move || {
                        Service::new(client)
                            .get(&session::Id::new("ses_fixed").unwrap())
                            .unwrap()
                            .is_some()
                    })
                    .await
                    .unwrap()
                })
                .await
                .unwrap()
            });
            assert!(runtime.block_on(task).unwrap());
            runtime
                .block_on(ycoding_core::exec::timeout(
                    Duration::from_secs(10),
                    async {
                        while !operations::recording() || store.analytics().is_err() {
                            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                        }
                    },
                ))
                .expect("operational analytics did not start");
            assert_eq!(composition.run(async { Ok(cycle) }).unwrap(), cycle);
            if cycle == 1 || cycle % 8 == 0 {
                sample("active", cycle);
            }
            let started = Instant::now();
            let wake = composition.wake();
            let resource = context.retain(
                context.production_retirement(),
                Box::pin(async move {
                    let result = composition.stop_reports().await;
                    owner::Report::runtime(result.and(composition.close()))
                }),
            );
            runtime.block_on(resource.close()).result().unwrap();
            assert!(
                wake.analytics_retired(),
                "cycle {cycle} did not retire the writer"
            );
            started
        });
        let started = joined.body.unwrap();
        joined.cleanup.result().unwrap();
        assert!(consumers.stop());
        drop(consumers);
        drop(supervisor);
        assert!(!operations::recording());
        assert!(store.analytics().is_err());
        assert!(store.drain_observers(Duration::from_secs(2)));
        assert_eq!(store.active_snapshots(), 0);
        store.shutdown().unwrap();
        reads.shutdown();
        core.shutdown();
        let stats = core.diagnostics();
        assert_eq!(stats.active_tasks, 0);
        assert_eq!(stats.queue_depths, [0, 0]);
        assert!(
            weak.upgrade().is_none(),
            "cycle {cycle} retained a store client"
        );
        peak_close = peak_close.max(started.elapsed());
        if cycle == 1 || cycle % 8 == 0 {
            sample("released", cycle);
        }
    }
    eprintln!(
        "pid={} orderly_cycles=64 writer_retirements=64 active_tasks=0 queued=0 snapshots=0 retained_clients=0 max_close={peak_close:?}",
        std::process::id()
    );
    runtime.block_on(ycoding_core::exec::sleep_local(Duration::from_secs(6)));
    sample("settled", 64);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(not(feature = "subscription-media"))]
#[compio::test]
async fn default_session_excludes_subscription_media_from_direct_and_nested_tools() {
    let fixture = fixture_with("{}", "{}", BTreeMap::new(), false);
    let locations = fixture.locations();
    let services = fixture.services(&locations);
    let tools = &services.production.as_ref().unwrap().tools;
    let available = tools.available(&[]);
    let materialized = tools.materialize(&[]);
    let names: Vec<_> = materialized
        .definitions
        .iter()
        .map(|definition| definition.name.as_str().unwrap())
        .collect();
    for control in ["interaction", "read"] {
        assert!(available.contains(control));
        assert!(names.contains(&control));
    }
    for excluded in ["image_gen", "video_gen", "generate_image", "generate_video"] {
        assert!(
            !available.contains(excluded),
            "unexpected registry entry {excluded}"
        );
        assert!(
            !names.contains(&excluded),
            "unexpected direct entry {excluded}"
        );
    }
    locations.close().unwrap();
}

#[compio::test]
async fn harness_lessons_use_one_directory_per_repository() {
    use std::fs;
    use ycoding_core::platform::worktree;

    struct DataDir(PathBuf);
    impl Drop for DataDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let root = std::env::temp_dir().join(format!(
        "ycoding-production-harness-{}-{}",
        std::process::id(),
        FIXTURE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    let root = DataDir(root);
    let data = root.0.join("custom-data");
    let state = root.0.join("custom-state");
    let roots = config::Roots::runtime(
        &root.0.join("home"),
        &root.0,
        &BTreeMap::from([
            ("XDG_DATA_HOME".into(), data.to_str().unwrap().into()),
            ("XDG_STATE_HOME".into(), state.to_str().unwrap().into()),
        ]),
    )
    .unwrap();
    let repository = |checkout: &str, git_dir: &str, common_dir: &str| {
        let repository = git::Repository {
            worktree: root.0.join(checkout),
            git_directory: root.0.join(git_dir),
            common_directory: root.0.join(common_dir),
        };
        fs::create_dir_all(&repository.worktree).unwrap();
        fs::create_dir_all(&repository.git_directory).unwrap();
        repository
    };
    let primary = repository("one", "one/.git", "one/.git");
    let linked = repository("linked", "one/.git/worktrees/linked", "linked/../one/.git");
    let other = repository("two", "two/.git", "two/.git");
    let destination = worktree::managed_destination(&roots.data, &primary, "probe").unwrap();
    let key = destination.parent().unwrap().file_name().unwrap();
    let directory = harness_directory(&roots, Some(&primary)).unwrap().unwrap();
    assert_eq!(
        directory,
        data.join("ycoding/repositories").join(key).join("harness")
    );
    assert_eq!(
        harness_directory(&roots, Some(&linked)).unwrap().unwrap(),
        directory
    );
    assert_ne!(
        harness_directory(&roots, Some(&other)).unwrap().unwrap(),
        directory
    );
    assert!(harness_directory(&roots, None).unwrap().is_none());
}

#[compio::test]
async fn repository_resource_layers_keep_configured_and_noncolliding_resources() {
    let fixture = fixture(r#"{"harness":{"enabled":false}}"#, "{}");
    let roots = &fixture.factory.options.roots;
    let directory = roots.home.join("project");
    let git_directory = directory.join(".git");
    std::fs::create_dir_all(&git_directory).unwrap();
    let repository = git::Repository {
        worktree: directory.clone(),
        git_directory: git_directory.clone(),
        common_directory: git_directory,
    };
    let repository_resources = repository_resource_path(roots, Some(&repository))
        .unwrap()
        .unwrap();
    std::fs::create_dir_all(repository_resources.join("prompts")).unwrap();
    for name in ["main.md", "child.md"] {
        std::fs::remove_file(roots.config.join("prompts").join(name)).unwrap();
    }
    for (root, name, text) in [
        (&roots.config, "project.md", "Configured project guidance"),
        (
            &repository_resources,
            "project.md",
            "Repository project guidance",
        ),
        (&repository_resources, "main.md", "Repository main guidance"),
        (
            &repository_resources,
            "child.md",
            "Repository child guidance",
        ),
    ] {
        std::fs::write(root.join("prompts").join(name), text).unwrap();
    }
    std::fs::write(
        roots.config.join("agents").join("decision.md"),
        "Configured decision guidance",
    )
    .unwrap();
    for (root, names) in [
        (&repository_resources, ["shared", "repo-only"]),
        (&roots.config, ["shared", "config-only"]),
    ] {
        std::fs::create_dir_all(root.join("agents")).unwrap();
        for name in names {
            let skill = root.join("skills").join(name);
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {name}\n---\n{name}\n"),
            )
            .unwrap();
            std::fs::write(
                root.join("agents").join(format!("{name}.md")),
                format!("Resource from {}", root.display()),
            )
            .unwrap();
        }
    }
    let disk = config::Configuration::load(config::LoadOptions {
        directory: directory.clone(),
        roots: roots.clone(),
        project: true,
        file: None,
        content: None,
        env: BTreeMap::new(),
    })
    .unwrap();
    let stage = ConfigurationStage {
        disk: Arc::new(disk),
        directory,
        home: roots.home.clone(),
        references: reference::Service::from_infos(vec![]),
        repository_resources: Some(repository_resources.clone()),
    };
    let skills = stage
        .skills(&skill::Service::new(&roots.cache))
        .unwrap()
        .list()
        .await
        .unwrap();
    assert_eq!(skills.len(), 3);
    let agents = stage
        .agents(&agent::Service::new(
            fixture
                .factory
                .builtin_agents_at(Some(&repository_resources))
                .unwrap(),
        ))
        .unwrap();
    for name in ["god", "occam"] {
        assert!(
            agents.get(&name.into()).is_some(),
            "missing built-in {name}"
        );
    }
    let prompt = |name: &str| {
        agents
            .get(&name.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .as_str()
            .unwrap()
    };
    for name in ["god", "occam"] {
        assert!(prompt(name).starts_with("Configured project guidance\n\n"));
        assert!(!prompt(name).contains("Repository project guidance"));
    }
    assert!(prompt("god").ends_with("Repository main guidance"));
    assert!(prompt("occam").ends_with("Repository child guidance"));
    assert_eq!(prompt("decision"), "Configured decision guidance");
    for (name, root) in [
        ("shared", &roots.config),
        ("repo-only", &repository_resources),
        ("config-only", &roots.config),
    ] {
        let winner = skills.iter().find(|skill| skill.id == name.into()).unwrap();
        assert_eq!(
            winner.location.as_lossless().as_str(),
            root.join("skills").join(name).join("SKILL.md").to_str()
        );
        let winner = agents.get(&name.into()).unwrap();
        assert!(
            winner
                .system
                .as_ref()
                .and_then(|system| system.as_str())
                .unwrap()
                .contains(&format!("Resource from {}", root.display()))
        );
    }
    assert!(!roots.state.join("harness").exists());
}

#[test]
fn native_markdown_guardrails_evaluate_with_adaptation_off() {
    use ycoding_core::{process::guardrails::classify, tools::policy::Effect};

    let fixture = fixture(r#"{"harness":{"enabled":false}}"#, "{}");
    let roots = &fixture.factory.options.roots;
    let directory = roots.home.join("project");
    let target = |file: &str| directory.join(file).to_string_lossy().into_owned();
    for (id, decision, file) in [
        ("fixture-allow", "allow", "allowed.txt"),
        ("fixture-deny", "deny", "protected.txt"),
    ] {
        std::fs::write(
            roots.config.join("guardrails").join(format!("{id}.md")),
            format!(
                "---\nid: {id}\nenabled: true\ndecision: {decision}\nactions: [write]\nresources: [\"{}\"]\nreason: Scoped rule\npriority: 5\n---\nExplanatory text\n",
                target(file)
            ),
        )
        .unwrap();
    }
    let disk = config::Configuration::load(config::LoadOptions {
        directory: directory.clone(),
        roots: roots.clone(),
        project: true,
        file: None,
        content: None,
        env: BTreeMap::new(),
    })
    .unwrap();
    let layers = tools::guardrails(&disk)();
    let classify_file = |name| classify("write", &[target(name).as_str().into()], &layers);
    assert_eq!(classify_file("allowed.txt").effect, Effect::Allow);
    assert_eq!(
        classify_file("allowed.txt").rule_ids,
        ["fixture-allow".into()]
    );
    assert_eq!(classify_file("protected.txt").effect, Effect::Deny);
    assert_eq!(
        classify_file("protected.txt").rule_ids,
        ["fixture-deny".into()]
    );
    assert!(classify_file("unmatched.txt").rule_ids.is_empty());
}

#[test]
fn location_policy_events_publish_once_with_the_owned_location() {
    let f = fixture("{}", "{}");
    let (_, services) = f
        .locations()
        .session(&session::Id::new("ses_one").unwrap())
        .unwrap();
    let subscriber = f
        .feed
        .subscribe(ycoding_core::event_feed::Scope::Global, None, || {})
        .unwrap();
    services.forms.create(form::Info::decode(&parse_json(r#"{"id":"frm_location_once","sessionID":"global","title":"Choose","fields":[{"key":"name","type":"string","required":true}]}"#).unwrap()).unwrap()).unwrap();
    let items = std::iter::from_fn(|| subscriber.next().unwrap()).collect::<Vec<_>>();
    assert_eq!(items.len(), 1, "one policy event must publish exactly once");
    let ycoding_core::event_feed::Payload::Ephemeral(event) = &items[0].payload else {
        panic!("ephemeral form event expected")
    };
    assert!(matches!(
        event.data,
        ycoding_core::event_feed::Data::FormCreated(_)
    ));
    assert_eq!(
        event.location.as_ref().unwrap().directory,
        services.info.directory
    );
    assert!(event.session.is_none());
}

struct FixtureStore(Option<Store>);

impl FixtureStore {
    fn shutdown(&mut self) -> Result<(), ycoding_core::ycoding_store::Error> {
        self.0
            .take()
            .expect("fixture store already shut down")
            .shutdown()
    }
}

impl std::ops::Deref for FixtureStore {
    type Target = Store;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("fixture store already shut down")
    }
}

pub(crate) struct Fixture {
    store: FixtureStore,
    roots: config::Roots,
    factory: Arc<Factory>,
    feed: Feed,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let factory = self.factory.clone();
            let _ = std::thread::spawn(move || {
                if let Some(locations) = factory
                    .locations
                    .get()
                    .and_then(crate::locations::WeakLocations::upgrade)
                {
                    let _ = locations.close();
                }
                let _ = factory.globals.composition.close();
            })
            .join();
        }
    }
}

pub(crate) fn fixture(global: &str, project_configuration: &str) -> Fixture {
    fixture_with(
        global,
        project_configuration,
        BTreeMap::from([("OPENAI_API_KEY".into(), "environment-key".into())]),
        false,
    )
}

pub(super) fn fixture_with(
    global: &str,
    project_configuration: &str,
    env: BTreeMap<String, String>,
    reports: bool,
) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "composition-cases-{}-{}-{}",
        std::process::id(),
        FIXTURE.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(roots.config.join("ycoding.json"), global).unwrap();
    std::fs::write(directory.join("ycoding.json"), project_configuration).unwrap();
    let store = Store::initialize(
        root.join("store.redb"),
        Options::core(),
        ycoding_core::ycoding_store::native::catalog(
            ycoding_core::ycoding_store::native::DatabaseKind::Core,
        ),
        Metadata::new([3; 16], 1),
    )
    .unwrap();
    let placement = directory.to_str().unwrap().to_owned();
    store
        .submit(move |tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: placement.clone().into(),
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
            let mut row = catalog_fixture::record("ses_one");
            row.directory = placement.into();
            row.time_updated = crate::ids::now_millis();
            SessionTable::insert(tx, &row)?;
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: row.id,
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: row.time_created,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let client = store.client();
    let feed = Feed::attach(&client);
    let publisher = feed.clone();
    let options = config::LoadOptions {
        directory: directory.clone(),
        roots: roots.clone(),
        project: true,
        file: None,
        content: None,
        env: env.clone(),
    };
    let credentials = credential::Service::new(client.clone());
    let git = Arc::new(git::Service::new(16 * 1024 * 1024));
    let globals = globals::Globals::start(
        client.clone(),
        &Production {
            analytics: roots.data.join("analytics"),
            configuration: options,
            catalog: models_dev::Options {
                source: "https://models.dev".into(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: Some(parse_json(MODELS).unwrap()),
                fetch: false,
                user_agent: "ycoding-test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
        credentials.clone(),
        feed.clone(),
        git.clone(),
        if reports {
            composition::Composition::start_reports(
                client.clone(),
                roots.data.join("analytics"),
                None,
            )
        } else {
            composition::Composition::start()
        }
        .unwrap(),
        globals::Globals::claude_accounts(&roots.data).unwrap(),
    )
    .unwrap();
    let factory_options = config::LoadOptions {
        directory,
        roots: roots.clone(),
        project: true,
        file: None,
        content: None,
        env,
    };
    Fixture {
        factory: Arc::new(Factory {
            antigravity: Default::default(),
            parent_plugins: None,
            catalog_refresh: false,
            settings: retention_settings(&factory_options).unwrap(),
            options: factory_options,
            client: client.clone(),
            events: feed.clone(),
            credentials,
            executor: Arc::new(Executor::default_http()),
            git,
            publisher: Arc::new(move |event| {
                publisher.publish(crate::services::ephemeral(&event)?);
                Ok(())
            }),
            steer: None,
            ripgrep: "rg".into(),
            globals,
            locations: Default::default(),
            orchestration: Default::default(),
            generations: Default::default(),
            switches: Default::default(),
        }),
        store: FixtureStore(Some(store)),
        roots,
        feed,
    }
}

impl Fixture {
    pub(crate) fn install_orchestration(&self, execution: &'static execution::Execution) {
        assert!(
            self.factory
                .orchestration
                .set(orchestration::Service::new(
                    Service::new(self.store.client()),
                    Arc::new(crate::services::LocalExecution(execution)),
                ))
                .is_ok(),
            "test orchestration was already installed"
        );
    }

    pub(crate) fn configuration_reader(
        &self,
        locations: Locations,
    ) -> crate::services::ConfigurationResolver {
        let factory = self.factory.clone();
        Arc::new(move |location| {
            if let Some(configuration) = locations
                .current_sets()
                .iter()
                .find(|set| {
                    set.info.directory == location.directory
                        && set.info.workspace_id == location.workspace_id
                })
                .and_then(|set| set.production.as_ref())
                .map(|production| production.configuration.clone())
            {
                return Ok(configuration);
            }
            factory
                .read_configuration(location.directory.as_lossless())
                .map_err(|error| format!("Test Location configuration unavailable: {error:?}"))
        })
    }

    pub(crate) fn client(&self) -> ycoding_core::ycoding_store::Client {
        self.store.client()
    }

    fn directory(&self) -> PathBuf {
        self.factory.options.directory.clone()
    }
    fn untitle(&self, session: &'static str) {
        self.store
            .client()
            .submit(move |tx| {
                let key = ycoding_core::ycoding_store::tuple_key(&[
                    ycoding_core::ycoding_store::KeyPart::String(&session.into()),
                ]);
                let mut row = tx.get::<SessionTable>(&key)?.unwrap();
                row.title = "".into();
                SessionTable::put(tx, &row)
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    pub(crate) fn sessions(&self) -> Service {
        Service::new(self.store.client())
    }
    pub(crate) fn locations(&self) -> Locations {
        let mut global = self.factory.options.clone();
        global.directory = self.roots.config.clone();
        global.project = false;
        let configuration = config::Configuration::load(global).unwrap();
        let locations = Locations::new(
            self.store.client(),
            self.sessions(),
            self.factory.configuration(&configuration).unwrap(),
            self.feed.clone(),
            autonomy::Service::new(self.store.client()),
            crate::session_review::service(self.sessions()).0,
        )
        .with_factory(self.factory.clone());
        let _ = self.factory.locations.set(locations.downgrade());
        let _ = self.factory.globals.locations.set(locations.downgrade());
        locations
    }
    pub(crate) fn root_location(
        &self,
        locations: &Locations,
    ) -> (session::Info, Arc<LocationServices>) {
        locations
            .session(&session::Id::new("ses_one").unwrap())
            .unwrap()
    }
    pub(crate) fn services(&self, locations: &Locations) -> Arc<LocationServices> {
        self.root_location(locations).1
    }
    fn model(&self, services: &LocationServices, value: &str) -> model::Resolved {
        let composed = services.production.as_ref().unwrap();
        composed
            .models
            .resolve(
                &ycoding_core::ycoding_schema::model::Ref::decode(&parse_json(value).unwrap())
                    .unwrap(),
                &composed.credentials.all().unwrap(),
                None,
            )
            .unwrap()
    }
}

#[test]
fn configuration_precedence_and_project_disable_feed_the_agent_catalog() {
    let mut f = fixture(
        r#"{"agents":{"god":{"description":"global-json"}}}"#,
        r#"{"agents":{"god":{"description":"project-json"}}}"#,
    );
    std::fs::write(
        f.roots.config.join("ycoding.jsonc"),
        r#"{// comment
"agents":{"god":{"description":"global-jsonc"}},}"#,
    )
    .unwrap();
    std::fs::write(
        f.directory().join("ycoding.jsonc"),
        r#"{"agents":{"god":{"description":"project-jsonc"}}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(f.directory().join(".ycoding")).unwrap();
    std::fs::write(
        f.directory().join(".ycoding/ycoding.json"),
        r#"{"agents":{"god":{"description":"project-directory"}}}"#,
    )
    .unwrap();
    let explicit = f.roots.config.join("explicit.json");
    std::fs::write(
        &explicit,
        r#"{"agents":{"god":{"description":"explicit-file"}}}"#,
    )
    .unwrap();
    Arc::get_mut(&mut f.factory).unwrap().options.file = Some(explicit);
    let description = |f: &Fixture| {
        let prepared = f
            .factory
            .prepare(&f.directory().to_str().unwrap().into())
            .unwrap();
        prepared
            .configuration
            .agents
            .get(&"god".into())
            .unwrap()
            .description
            .clone()
            .unwrap()
    };
    assert_eq!(description(&f).as_str(), Some("project-directory"));
    Arc::get_mut(&mut f.factory).unwrap().options.content =
        Some(r#"{"agents":{"god":{"description":"inline-content"}}}"#.into());
    assert_eq!(description(&f).as_str(), Some("inline-content"));
    let options = &mut Arc::get_mut(&mut f.factory).unwrap().options;
    options.project = false;
    options.content = None;
    assert_eq!(description(&f).as_str(), Some("explicit-file"));
    Arc::get_mut(&mut f.factory).unwrap().options.file = None;
    assert_eq!(description(&f).as_str(), Some("global-jsonc"));
}

#[test]
fn markdown_agents_defaults_requests_models_and_permissions_are_loaded() {
    let f = fixture(
        r#"{"default_agent":"review","permissions":[{"action":"read","resource":"*","effect":"allow"}]}"#,
        r#"{"agents":{"review":{"model":{"providerID":"openai","model":"gpt-helper"},"request":{"headers":{"X-Agent":"review"},"body":{"top_p":0.7}},"permissions":[{"action":"edit","resource":"*","effect":"deny"}]}}}"#,
    );
    std::fs::create_dir_all(f.directory().join(".ycoding/agents")).unwrap();
    std::fs::write(
        f.directory().join(".ycoding/agents/review.md"),
        "---\ndescription: Markdown review\nmode: primary\n---\nReview the current evidence.",
    )
    .unwrap();
    let locations = f.locations();
    let services = f.services(&locations);
    let agents = services.agents.snapshot();
    let agent = agents.default().unwrap();
    assert_eq!(agent.id.as_str(), Some("review"));
    assert_eq!(
        agent.description.as_ref().unwrap().as_str(),
        Some("Markdown review")
    );
    assert!(
        agent
            .system
            .as_ref()
            .unwrap()
            .as_str()
            .unwrap()
            .contains("Review the current evidence")
    );
    assert_eq!(
        agent.model.as_ref().unwrap().id.as_str(),
        Some("gpt-helper")
    );
    assert!(agent.request.settings.0.is_empty());
    assert_eq!(
        agent.request.headers.get(&"X-Agent".into()),
        Some(&JsonValue::String("review".into()))
    );
    assert_eq!(
        agent.request.body.0.get(&"top_p".into()),
        Some(&JsonValue::Number(0.7))
    );
    assert_eq!(
        services
            .permissions
            .evaluate_effective(
                &session::Id::new("ses_one").unwrap(),
                Some(&agent.id),
                &"edit".into(),
                &"asset".into()
            )
            .unwrap(),
        Effect::Deny
    );
    for id in ["god", "prediction", "prompt"] {
        assert!(services.agents.snapshot().get(&id.into()).is_some());
    }
    assert!(
        services
            .agents
            .snapshot()
            .get(&"prediction".into())
            .unwrap()
            .hidden
    );
    assert!(
        services
            .agents
            .snapshot()
            .get(&"prompt".into())
            .unwrap()
            .hidden
    );
}

#[compio::test]
async fn initial_catalog_wait_is_shared_and_bounded_when_discovery_stalls() {
    let discovery = InitialCatalog::new();
    let wait = || discovery.wait(Duration::from_secs(5));
    assert!(wait().now_or_never().is_none());
    discovery.wait(Duration::ZERO).await;
    assert!(wait().now_or_never().is_some());
}

#[compio::test]
async fn empty_or_failed_initial_catalog_reload_releases_all_list_readers() {
    let f = fixture("{}", "{}");
    for success in [false, true] {
        let discovery = Arc::new(InitialCatalog::new());
        let notify = Arc::new(maitake_sync::WaitQueue::new());
        let connections = f
            .feed
            .subscribe_types(
                ycoding_core::event_feed::Scope::Global,
                &["integration.connection.updated"],
                || {},
            )
            .unwrap();
        let (stop, stopped) = watch::channel(false);
        let (_models, models) = watch::channel(0);
        let (_wellknown, wellknown) = watch::channel(0);
        let (_sender, updates) = async_channel::unbounded();
        let (send, reloads) = async_channel::unbounded();
        let task = ycoding_core::exec::spawn_local(run_watch_loop(
            stopped,
            Some(discovery.clone()),
            models,
            wellknown,
            f.feed.clone(),
            connections,
            notify,
            updates,
            true,
            move |cause| {
                send.try_send(cause.name).unwrap();
                std::future::ready(success)
            },
        ));
        discovery.wake();
        let wait = || discovery.wait(Duration::from_secs(5));
        ycoding_core::exec::timeout(Duration::from_secs(2), async {
            futures_util::join!(wait(), wait());
        })
        .await
        .unwrap();
        assert!(wait().now_or_never().is_some());
        let _ = stop.send_replace(true);
        task.await.unwrap();
        assert_eq!(reloads.try_recv().unwrap(), "catalog_discovery");
        assert!(reloads.is_empty());
    }
}

#[compio::test]
async fn grok_only_locations_schedule_account_discovery_unless_denied() {
    let f = fixture("{}", "{}");
    let directory = f.directory().to_str().unwrap().into();
    let prepare = || f.factory.prepare_initial(&directory).unwrap();
    assert!(!prepare().pending_catalog_discovery);
    f.factory
        .credentials
        .create(
            "cred_grok".into(),
            "grok".into(),
            Some("Work".into()),
            Secret::new(parse_json(r#"{"type":"oauth","methodID":"subscription","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000}"#).unwrap()).unwrap(),
            1,
        )
        .await
        .unwrap();
    let prepared = prepare();
    let mut denied = (*prepared.models.catalog()).clone();
    denied.set_denied(ycoding_schema::provider::Id("grok".into()), true);
    assert!(
        !needs_remote_catalog_discovery(&denied, &prepared.disk, &f.factory.credentials).unwrap()
    );
    assert!(prepared.pending_catalog_discovery);
}

#[test]
fn local_catalog_load_does_not_wait_for_optional_remote_discovery() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let remote = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        accepted_tx.send(()).unwrap();
        let _ = release_rx.recv();
        let body = r#"{"object":"list","data":[{"id":"discovered-model"}]}"#;
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
    });
    let configuration = r#"{"providers":{"offline-discovery":{"package":"@ycoding-ai/ai/providers/openai-compatible","catalog":{"source":"openai-models"},"settings":{"baseURL":"ENDPOINT","apiKey":"fixture-key"},"models":{"configured-model":{}}}}}"#
        .replace("ENDPOINT", &endpoint);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let load = std::thread::spawn(move || {
        let f = fixture(&configuration, "{}");
        let (wake_tx, wake_rx) = std::sync::mpsc::channel();
        let subscriber = f
            .feed
            .subscribe(ycoding_core::event_feed::Scope::Global, None, move || {
                let _ = wake_tx.send(());
            })
            .unwrap();
        let locations = f.locations();
        let services = f.services(&locations);
        let initial_generation = services.production.as_ref().unwrap().generation;
        let found = f
            .model(
                &services,
                r#"{"providerID":"offline-discovery","id":"configured-model"}"#,
            )
            .info
            .model_id
            == "configured-model".into();
        ready_tx.send(found).unwrap();
        drop(services);
        loop {
            wake_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let mut updated = false;
            while let Some(item) = subscriber.next().unwrap() {
                if matches!(item.payload, ycoding_core::event_feed::Payload::Ephemeral(ref event) if matches!(event.data, ycoding_core::event_feed::Data::CatalogUpdated(_)))
                {
                    updated = true;
                }
            }
            if updated
                && f.services(&locations)
                    .production
                    .as_ref()
                    .unwrap()
                    .generation
                    != initial_generation
            {
                break;
            }
        }
        let services = f.services(&locations);
        let discovered = f.model(
            &services,
            r#"{"providerID":"offline-discovery","id":"discovered-model"}"#,
        );
        assert_eq!(discovered.info.model_id, "discovered-model".into());
        drop(services);
        locations.close().unwrap();
    });
    accepted_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let ready = ready_rx.recv_timeout(Duration::from_secs(2));
    release_tx.send(()).unwrap();
    remote.join().unwrap();
    load.join().unwrap();
    assert_eq!(ready, Ok(true));
}

#[test]
fn unreachable_openai_model_discovery_keeps_the_location_and_its_configured_models() {
    let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", unused.local_addr().unwrap());
    drop(unused);
    let f = fixture(
        &r#"{"providers":{"offline-discovery":{"package":"@ycoding-ai/ai/providers/openai-compatible","catalog":{"source":"openai-models"},"settings":{"baseURL":"ENDPOINT","apiKey":"fixture-key"},"models":{"configured-model":{}}}}}"#
            .replace("ENDPOINT", &endpoint),
        "{}",
    );
    let locations = f.locations();
    let services = f.services(&locations);
    let resolved = f.model(
        &services,
        r#"{"providerID":"offline-discovery","id":"configured-model"}"#,
    );
    assert_eq!(resolved.info.model_id, "configured-model".into());
    drop(services);
    locations.close().unwrap();
}

#[test]
fn configured_catalog_variant_costs_and_explicit_key_override_environment() {
    let f = fixture(
        r#"{"model":{"providerID":"openai","model":"gpt-runtime"},"providers":{"openai":{"settings":{"apiKey":"explicit-key","baseURL":"http://127.0.0.1:1"},"headers":{"X-Provider":"base"},"models":{"gpt-runtime":{"cost":{"input":7,"output":9},"variants":[{"id":"careful","settings":{"temperature":0.1},"headers":{"X-Variant":"selected"},"body":{"top_p":0.6}}]}}}}}"#,
        "{}",
    );
    let locations = f.locations();
    let services = f.services(&locations);
    let resolved = f.model(
        &services,
        r#"{"providerID":"openai","id":"gpt-runtime","variant":"careful"}"#,
    );
    assert_eq!(resolved.info.cost[0].input.get(), 7.0);
    assert_eq!(resolved.info.cost[0].output.get(), 9.0);
    assert_eq!(
        resolved
            .info
            .settings
            .as_ref()
            .unwrap()
            .0
            .get(&"apiKey".into()),
        Some(&JsonValue::String("explicit-key".into()))
    );
    assert_eq!(
        resolved
            .info
            .settings
            .as_ref()
            .unwrap()
            .0
            .get(&"temperature".into()),
        Some(&JsonValue::Number(0.1))
    );
    assert_eq!(
        resolved
            .info
            .headers
            .as_ref()
            .unwrap()
            .get(&"X-Provider".into()),
        Some(&JsonValue::String("base".into()))
    );
    assert_eq!(
        resolved
            .info
            .headers
            .as_ref()
            .unwrap()
            .get(&"X-Variant".into()),
        Some(&JsonValue::String("selected".into()))
    );
    let route = model::from_catalog_model(&resolved.info, None).unwrap();
    assert_eq!(route.id.as_str(), Some("gpt-runtime"));
    assert_eq!(
        services
            .production
            .as_ref()
            .unwrap()
            .models
            .catalog()
            .configured_default()
            .unwrap()
            .id
            .as_str(),
        Some("gpt-runtime")
    );
}

#[test]
fn historical_antigravity_pricing_uses_the_exact_acp_catalog_without_exposing_oauth() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let services = f.services(&locations);
    let models = &services.production.as_ref().unwrap().models;
    let mut catalog = (*models.catalog()).clone();
    catalog
        .configure(&[parse_json(
            r#"{"providers":{
        "google":{"models":{"gemini-4-neon":{"cost":{"input":3,"output":15}}}},
        "antigravity":{"models":{"gemini-4-carbon":{"cost":{"input":1,"output":2}}}},
        "openai":{"models":{"gemini-4-hydrogen":{"cost":{"input":77,"output":99}}}}
    }}"#,
        )
        .unwrap()])
        .unwrap();
    models.replace(catalog).unwrap();
    let price = |provider: &str, model: &str| {
        locations
            .pricing(&PricingRef {
                directory: f.directory().to_str().unwrap().into(),
                workspace_id: None,
                provider: provider.into(),
                model: model.into(),
                profile: None,
            })
            .unwrap()
    };
    for provider in ["antigravity", "agy"] {
        let neon = price(provider, "gemini-4-neon").expect("exact Google price");
        assert!(neon.router.is_empty());
        assert_eq!(neon.provider[0].input.get(), 3.0);
        assert_eq!(neon.provider[0].output.get(), 15.0);
        assert_eq!(
            price(provider, "gemini-4-carbon").unwrap().provider[0]
                .input
                .get(),
            1.0
        );
        assert!(price(provider, "gemini-4-hydrogen").is_none());
        assert!(price(provider, "gemini-4-neon-other").is_none());
    }
    let mut catalog = (*models.catalog()).clone();
    assert!(
        catalog
            .get(
                &ycoding_schema::provider::Id("antigravity".into()),
                &"gemini-4-neon".into(),
                None,
                &[]
            )
            .is_none()
    );
    catalog.configure(&[parse_json(r#"{"providers":{"antigravity":{"route":"oauth","models":{"gemini-4-neon":{"cost":{"input":0,"output":0}}}}}}"#).unwrap()]).unwrap();
    models.replace(catalog).unwrap();
    assert_eq!(
        price("antigravity", "gemini-4-neon").unwrap().provider[0]
            .input
            .get(),
        0.0
    );
}

#[compio::test]
async fn credentials_are_shared_profiles_are_strict_and_pricing_stays_unreported_when_unknown() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let services = f.services(&locations);
    let resolved = f.model(&services, r#"{"providerID":"openai","id":"gpt-runtime"}"#);
    assert_eq!(
        resolved
            .info
            .settings
            .as_ref()
            .unwrap()
            .0
            .get(&"apiKey".into()),
        Some(&JsonValue::String("environment-key".into()))
    );
    let credential = f
        .factory
        .credentials
        .create(
            "credential-work".into(),
            "openai".into(),
            Some("Work".into()),
            Secret::new(
                ycoding_core::ycoding_schema::credential::Value::Key(
                    ycoding_core::ycoding_schema::credential::Key {
                        key: "profile-key".into(),
                        metadata: None,
                    },
                )
                .encode(),
            )
            .unwrap(),
            crate::ids::now_millis(),
        )
        .await
        .unwrap();
    assert_eq!(
        services
            .production
            .as_ref()
            .unwrap()
            .credentials
            .get(credential.id())
            .unwrap()
            .unwrap()
            .label()
            .as_str(),
        Some("Work")
    );
    let reference = PricingRef {
        directory: f.directory().to_str().unwrap().into(),
        workspace_id: None,
        provider: "openai".into(),
        model: "gpt-runtime".into(),
        profile: Some("Work".into()),
    };
    assert_eq!(
        locations.pricing(&reference).unwrap().unwrap().provider[0]
            .input
            .get(),
        2.0
    );
    for (provider, model, profile) in [
        ("missing", "gpt-runtime", None),
        ("openai", "missing", None),
        ("openai", "gpt-runtime", Some("Missing")),
    ] {
        assert!(
            locations
                .pricing(&PricingRef {
                    directory: reference.directory.clone(),
                    workspace_id: None,
                    provider: provider.into(),
                    model: model.into(),
                    profile: profile.map(Into::into)
                })
                .unwrap()
                .is_none()
        );
    }
    let composed = services.production.as_ref().unwrap();
    let missing = ycoding_core::ycoding_schema::model::Ref::decode(
        &parse_json(r#"{"providerID":"openai","id":"gpt-runtime","profile":"Missing"}"#).unwrap(),
    )
    .unwrap();
    assert_eq!(
        composed
            .models
            .resolve(&missing, &composed.credentials.all().unwrap(), None)
            .unwrap_err(),
        Error::ProfileUnavailable
    );
    f.factory
        .credentials
        .remove(credential.id().clone(), crate::ids::now_millis())
        .await
        .unwrap();
    assert!(locations.pricing(&reference).unwrap().is_none());
    assert!(
        locations
            .pricing(&PricingRef {
                directory: f.directory().join("unknown").to_str().unwrap().into(),
                ..reference
            })
            .unwrap()
            .is_none()
    );
}

#[test]
fn canonical_workspace_keys_and_concurrent_acquisition_share_only_their_own_sets() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let directory: LosslessString = f.directory().to_str().unwrap().into();
    let first = f.services(&locations);
    let canonical = locations
        .location(
            &format!("{}/child/..", f.directory().display()).into(),
            None,
        )
        .unwrap();
    assert!(Arc::ptr_eq(
        &first.production.as_ref().unwrap().tools,
        &canonical.production.as_ref().unwrap().tools
    ));
    let workspace = locations
        .location(&directory, Some(&"wrk_alternate".into()))
        .unwrap();
    assert_eq!(
        workspace
            .info
            .workspace_id
            .as_ref()
            .unwrap()
            .as_lossless()
            .as_str(),
        Some("wrk_alternate")
    );
    assert!(!Arc::ptr_eq(
        &first.production.as_ref().unwrap().tools,
        &workspace.production.as_ref().unwrap().tools
    ));
    std::thread::scope(|scope| {
        let handles = (0..4)
            .map(|_| scope.spawn(|| locations.location(&directory, None).unwrap()))
            .collect::<Vec<_>>();
        for handle in handles {
            let acquired = handle.join().unwrap();
            assert!(Arc::ptr_eq(
                &first.production.as_ref().unwrap().tools,
                &acquired.production.as_ref().unwrap().tools
            ));
        }
    });
}

#[test]
fn a_running_background_command_keeps_its_location_until_it_ends() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let lease = f.services(&locations);
    let platform = &lease.production.as_ref().unwrap().platform;
    let shell = platform.shell.clone();
    let config = platform.config.clone();
    drop(lease);
    compio::runtime::Runtime::new().unwrap().block_on(async {
        let input = ycoding_core::ycoding_schema::shell::CreateInput::decode(
            &parse_json(r#"{"command":"exec sleep 30","timeout":60000}"#).unwrap(),
        )
        .unwrap();
        let mut prepared = shell
            .prepare_with_execution(
                input,
                &config,
                ycoding_core::session::autonomy::ExecutionMode::FullAccess,
            )
            .unwrap();
        let id = shell.create(&mut prepared).await.unwrap().id;
        assert_eq!(
            sweep_two_hours_later(&locations).await,
            0,
            "a Location with a running command must not be evicted"
        );
        assert_eq!(shell.list().len(), 1);
        shell.remove(&id).await.unwrap();
        assert_eq!(sweep_two_hours_later(&locations).await, 1);
    });
    locations.close().unwrap();
}

#[compio::test]
async fn replaced_copies_are_released_while_their_folder_keeps_a_command_running() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let lease = f.services(&locations);
    let info = lease.info.clone();
    let platform = &lease.production.as_ref().unwrap().platform;
    let shell = platform.shell.clone();
    let config = platform.config.clone();
    let mut replaced = vec![Arc::downgrade(platform)];
    drop(lease);
    let mut prepared = shell
        .prepare_with_execution(
            ycoding_core::ycoding_schema::shell::CreateInput::decode(
                &parse_json(r#"{"command":"exec sleep 30","timeout":60000}"#).unwrap(),
            )
            .unwrap(),
            &config,
            ycoding_core::session::autonomy::ExecutionMode::FullAccess,
        )
        .unwrap();
    let id = shell.create(&mut prepared).await.unwrap().id;
    for _ in 0..3 {
        locations.reload(&info).unwrap();
        let current = f.services(&locations);
        replaced.push(Arc::downgrade(
            &current.production.as_ref().unwrap().platform,
        ));
    }
    let current = replaced.pop().unwrap();
    assert_eq!(sweep_two_hours_later(&locations).await, 0);
    assert_eq!(
        replaced
            .iter()
            .filter(|platform| platform.upgrade().is_some())
            .count(),
        0,
        "replaced copies must be released while the command runs"
    );
    assert!(current.upgrade().is_some());
    assert_eq!(shell.list().len(), 1, "the command must keep running");
    shell.remove(&id).await.unwrap();
    locations.close().unwrap();
}

#[compio::test]
async fn a_command_keeps_working_after_the_copy_that_started_it_is_released() {
    if !isolated_startup("a_command_keeps_working_after_the_copy_that_started_it_is_released") {
        return;
    }
    let f = fixture("{}", "{}");
    let locations = f.locations();
    execution::Execution::install(
        f.sessions(),
        Arc::new(locations.clone()),
        ycoding_core::job::Jobs::new(),
        None,
    )
    .unwrap();
    let subscriber = f
        .feed
        .subscribe(ycoding_core::event_feed::Scope::Global, None, || {})
        .unwrap();
    let old = f.services(&locations);
    let info = old.info.clone();
    let composed = old.production.as_ref().unwrap();
    let released = Arc::downgrade(&composed.platform);
    let shell = composed.platform.shell.clone();
    let tools = composed
        .tools
        .materialize(&old.agents.snapshot().default().unwrap().permissions);
    for (call, command) in [
        (
            "call_waiting",
            r#"{"command":"printf READY; until [ -e gate ]; do sleep 0.05; done; printf 'after-%s' release","background":true}"#,
        ),
        (
            "call_stopped",
            r#"{"command":"exec sleep 30","background":true}"#,
        ),
    ] {
        let started = tools
            .invoke(
                "shell",
                parse_json(command).unwrap(),
                Context::new("ses_one", "god", "msg_composed", call).unwrap(),
            )
            .await
            .unwrap();
        assert!(started.error.is_none(), "{:?}", started.error);
    }
    drop(tools);
    drop(old);
    locations.reload(&info).unwrap();
    assert_eq!(sweep_two_hours_later(&locations).await, 0);
    assert!(released.upgrade().is_none());
    let current = f.services(&locations);
    let current = &current.production.as_ref().unwrap().platform.shell;
    let listed = current.list();
    assert_eq!(listed.len(), 2, "the new copy lists both commands");
    let of = |part: &str| {
        listed
            .iter()
            .find(|info| info.command.to_utf8().unwrap().contains(part))
            .unwrap()
            .id
            .clone()
    };
    let waiting = of("gate");
    ycoding_core::exec::timeout(Duration::from_secs(10), async {
        while !current
            .output(&waiting, 0, 4096)
            .await
            .unwrap()
            .output
            .contains("READY")
        {
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the running command's output stays readable");
    let stopped = of("sleep 30");
    current.remove(&stopped).await.unwrap();
    assert_eq!(shell.list().len(), 1);
    std::fs::write(f.directory().join("gate"), "").unwrap();
    let notice = ycoding_core::exec::timeout(Duration::from_secs(10), async {
        loop {
            while let Some(item) = subscriber.next().unwrap() {
                if let ycoding_core::event_feed::Payload::Durable(event) = &item.payload {
                    let data = ycoding_core::ycoding_schema::stringify_json(&event.data);
                    if data.contains("after-release") {
                        return data;
                    }
                }
            }
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the end notice reaches the Session");
    assert!(notice.contains("completed"), "{notice}");
    ycoding_core::exec::spawn_blocking(move || locations.close())
        .await
        .unwrap()
        .unwrap();
}

#[compio::test]
async fn an_evicted_folder_keeps_one_copy_for_its_running_command() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let lease = f.services(&locations);
    let info = lease.info.clone();
    let platform = &lease.production.as_ref().unwrap().platform;
    let shell = platform.shell.clone();
    let config = platform.config.clone();
    let first = Arc::downgrade(platform);
    drop(lease);
    let mut prepared = shell
        .prepare_with_execution(
            ycoding_core::ycoding_schema::shell::CreateInput::decode(
                &parse_json(r#"{"command":"exec sleep 30","timeout":60000}"#).unwrap(),
            )
            .unwrap(),
            &config,
            ycoding_core::session::autonomy::ExecutionMode::FullAccess,
        )
        .unwrap();
    let id = shell.create(&mut prepared).await.unwrap().id;
    locations.reload(&info).unwrap();
    let second = Arc::downgrade(&f.services(&locations).production.as_ref().unwrap().platform);
    locations.evict(info.directory.as_lossless(), None).unwrap();
    sweep_two_hours_later(&locations).await;
    assert!(first.upgrade().is_none());
    assert!(second.upgrade().is_some());
    assert_eq!(shell.list().len(), 1, "the command must keep running");
    shell.remove(&id).await.unwrap();
    sweep_two_hours_later(&locations).await;
    assert!(second.upgrade().is_none());
    locations.close().unwrap();
}

#[test]
fn a_git_file_in_a_configuration_folder_reloads_nothing() {
    let f = fixture("{}", "{}");
    let roots = &f.factory.options.roots;
    let git = roots.config.join(".git");
    std::fs::create_dir_all(git.join("refs/remotes/origin")).unwrap();
    std::fs::create_dir_all(git.join("objects")).unwrap();
    let locations = f.locations();
    let services = f.services(&locations);
    let generation = services.production.as_ref().unwrap().generation;
    drop(services);
    for file in [
        "FETCH_HEAD",
        "refs/remotes/origin/HEAD.lock",
        "objects/maintenance.lock",
    ] {
        std::fs::write(git.join(file), "synthetic").unwrap();
    }
    std::fs::remove_file(git.join("objects/maintenance.lock")).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        f.services(&locations)
            .production
            .as_ref()
            .unwrap()
            .generation,
        generation,
        "git bookkeeping must not reload the Location"
    );
    std::fs::write(
        roots.config.join("ycoding.json"),
        r#"{"agents":{"god":{"description":"changed"}}}"#,
    )
    .unwrap();
    let current = next_generation(&f, &locations, generation);
    assert_eq!(description(&current).as_deref(), Some("changed"));
    drop(current);
    locations.close().unwrap();
}

async fn sweep_two_hours_later(locations: &Locations) -> usize {
    let locations = locations.clone();
    ycoding_core::exec::spawn_blocking(move || {
        locations.evict_idle_with_policy(
            Instant::now() + Duration::from_secs(7200),
            ycoding_core::exec::governor::RetirementPolicy::NORMAL,
        )
    })
    .await
    .unwrap()
    .unwrap()
}

#[test]
fn a_running_terminal_keeps_its_location_until_it_is_closed() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let lease = f.services(&locations);
    let platform = &lease.production.as_ref().unwrap().platform;
    let pty = platform.pty.clone();
    let config = platform.config.clone();
    drop(lease);
    compio::runtime::Runtime::new().unwrap().block_on(async {
        let input = ycoding_core::ycoding_schema::pty::CreateInput::decode(
            &parse_json(&format!(
                r#"{{"sessionID":"ses_one","command":"/bin/sh","args":["-c","read x; printf 'PTY:%s' \"$x\""],"cwd":"{}","maxRuntimeSeconds":60}}"#,
                f.directory().display()
            ))
            .unwrap(),
        )
        .unwrap();
        let terminal = pty.create(input, Some(&config)).await.unwrap().id;
        let owner = session::Id::new("ses_one").unwrap();
        assert_eq!(
            sweep_two_hours_later(&locations).await,
            0,
            "a Location with a running terminal must not be evicted"
        );
        assert_eq!(
            pty.get(&terminal, &owner).unwrap().status,
            ycoding_core::ycoding_schema::pty::Status::Running
        );
        pty.remove(&terminal, &owner).await.unwrap();
        assert_eq!(sweep_two_hours_later(&locations).await, 1);
    });
    locations.close().unwrap();
}

#[test]
fn eviction_pins_leases_resets_the_deadline_and_reloads_configuration() {
    let normal = ycoding_core::exec::governor::RetirementPolicy::NORMAL;
    let f = fixture("{}", r#"{"agents":{"god":{"description":"first"}}}"#);
    let locations = f.locations();
    let lease = f.services(&locations);
    let cloned = lease.clone();
    let tools = lease.production.as_ref().unwrap().tools.clone();
    drop(lease);
    assert_eq!(
        locations
            .evict_idle_with_policy(Instant::now() + Duration::from_secs(7200), normal)
            .unwrap(),
        0
    );
    drop(cloned);
    let released = Instant::now();
    assert_eq!(
        locations
            .evict_idle_with_policy(released + Duration::from_secs(119), normal)
            .unwrap(),
        0
    );
    let reacquired = f.services(&locations);
    assert_eq!(
        reacquired
            .agents
            .snapshot()
            .get(&"god".into())
            .unwrap()
            .description
            .as_ref()
            .unwrap()
            .as_str(),
        Some("first")
    );
    assert_eq!(
        locations
            .evict_idle_with_policy(released + Duration::from_secs(7200), normal)
            .unwrap(),
        0
    );
    let busy_platform = reacquired.production.as_ref().unwrap().platform.clone();
    drop(reacquired);
    assert_eq!(
        locations
            .evict_idle_with_policy(Instant::now() + Duration::from_secs(121), normal)
            .unwrap(),
        0,
        "busy heavy-Location owner must survive past 120s"
    );
    drop(busy_platform);
    assert_eq!(
        locations
            .evict_idle_with_policy(Instant::now() + Duration::from_secs(121), normal)
            .unwrap(),
        1,
        "idle heavy Location must retire after 120s"
    );
    std::fs::write(
        f.directory().join("ycoding.json"),
        r#"{"agents":{"god":{"description":"reloaded"}}}"#,
    )
    .unwrap();
    let fresh = f.services(&locations);
    assert_eq!(
        fresh
            .agents
            .snapshot()
            .get(&"god".into())
            .unwrap()
            .description
            .as_ref()
            .unwrap()
            .as_str(),
        Some("reloaded")
    );
    assert!(!Arc::ptr_eq(
        &tools,
        &fresh.production.as_ref().unwrap().tools
    ));
    drop(fresh);
    drop(tools);
    locations.close().unwrap();
}

#[test]
fn failed_builds_do_not_poison_cache_and_invalid_or_unknown_locations_fail_explicitly() {
    let mut f = fixture("{}", "{}");
    Arc::get_mut(&mut f.factory).unwrap().options.file = Some(f.roots.config.join("extra.json"));
    std::fs::write(f.roots.config.join("extra.json"), "{}").unwrap();
    let locations = f.locations();
    std::fs::rename(
        f.roots.config.join("extra.json"),
        f.roots.config.join("extra.saved"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        f.roots.config.join("extra.json"),
        f.roots.config.join("extra.json"),
    )
    .unwrap();
    assert!(matches!(
        locations.session(&session::Id::new("ses_one").unwrap()),
        Err(Failure::Unavailable(_))
    ));
    std::fs::rename(
        f.roots.config.join("extra.json"),
        f.roots.config.join("extra.unreadable"),
    )
    .unwrap();
    std::fs::rename(
        f.roots.config.join("extra.saved"),
        f.roots.config.join("extra.json"),
    )
    .unwrap();
    assert!(f.services(&locations).production.is_some());
    assert!(matches!(
        locations.location(&"relative".into(), None),
        Err(Failure::Invalid(_))
    ));
    assert!(matches!(
        locations.location(&LosslessString::from_utf16(vec![0xd800]), None),
        Err(Failure::Invalid(_))
    ));
    assert!(matches!(
        locations.location(
            &f.directory().join("unknown").to_str().unwrap().into(),
            None
        ),
        Err(Failure::Unavailable(_))
    ));
    assert!(matches!(
        locations.session(&session::Id::new("ses_unknown").unwrap()),
        Err(Failure::SessionNotFound(_))
    ));
}

#[test]
fn rejected_documents_surface_diagnostics_and_declared_packages_load_without_execution() {
    for document in [
        "{not-json}",
        r#"{"agents":{"god":{"request":{"settings":{"temperature":0.2}}}}}"#,
    ] {
        let f = fixture(document, "{}");
        let services = f.services(&f.locations());
        assert!(
            !services
                .production
                .as_ref()
                .unwrap()
                .configuration
                .diagnostics
                .is_empty()
        );
        assert!(services.agents.snapshot().get(&"god".into()).is_some());
    }
    let control = extension_journal();
    let f = fixture("{}", &extension_configuration(&control, "[]"));
    let locations = f.locations();
    let services = f.services(&locations);
    assert_eq!(started(&control).len(), 1);
    drop(services);
    locations.close().unwrap();
    let journal = extension_journal();
    let f = fixture(
        r#"{"providers":{"openai":{"package":"file:untrusted.ts"}},"agents":{"neighbor":{"description":"loads beside the declared package"}}}"#,
        &extension_configuration(&journal, "[]"),
    );
    let executed = f.roots.config.join("untrusted-executed");
    std::fs::write(
        f.roots.config.join("untrusted.ts"),
        format!(
            "import {{ writeFileSync }} from \"node:fs\"\nwriteFileSync({:?}, \"executed\")\n",
            executed.display().to_string()
        ),
    )
    .unwrap();
    let locations = f.locations();
    let services = f.services(&locations);
    let composed = services.production.as_ref().unwrap();
    assert!(!executed.exists());
    assert_eq!(started(&journal).len(), 1);
    assert!(
        composed
            .plugins
            .iter()
            .any(|plugin| plugin.id.as_str() == Some("trusted"))
    );
    assert!(
        composed.extension_diagnostics.is_empty(),
        "{:?}",
        composed.extension_diagnostics
    );
    assert!(
        composed.configuration.diagnostics.iter().all(|diagnostic| {
            diagnostic.fail_closed != Some(true)
                && diagnostic
                    .json_path
                    .as_ref()
                    .is_none_or(|path| !path.to_utf8().unwrap().contains("providers.openai"))
        }),
        "{:?}",
        composed.configuration.diagnostics
    );
    let openai = composed
        .models
        .catalog()
        .provider(&ycoding_core::ycoding_schema::provider::Id("openai".into()))
        .map(|provider| provider.package.to_utf8().unwrap());
    assert_eq!(openai.as_deref(), Some("file:untrusted.ts"));
    assert!(services.agents.snapshot().get(&"neighbor".into()).is_some());
    assert!(services.agents.snapshot().get(&"god".into()).is_some());
    drop(services);
    locations.close().unwrap();
    assert!(!executed.exists());
    assert_eq!(started(&journal).len(), 1);
}

#[compio::test]
async fn native_memory_guardrail_limits_forms_questions_and_saved_permissions_are_composed() {
    let f = fixture(
        r#"{"guardrails":{"enabled":false,"max_concurrent_shells":2,"max_concurrent_subagents":3,"max_pending_reviews":4,"shell_wait_seconds":5},"memory":{"enabled":false,"max_concept_bytes":128,"max_bundle_bytes":1024,"max_concepts":8}}"#,
        "{}",
    );
    let prepared = f
        .factory
        .prepare(&f.directory().to_str().unwrap().into())
        .unwrap();
    assert!(!prepared.configuration.guardrails.enabled);
    assert_eq!(prepared.configuration.guardrails.limits.shells, 2);
    assert_eq!(prepared.configuration.guardrails.limits.subagents, 3);
    assert_eq!(prepared.configuration.guardrails.limits.reviews, 4);
    assert_eq!(
        prepared.configuration.guardrails.limits.shell_wait,
        Duration::from_secs(5)
    );
    let services = f.services(&f.locations());
    let memory = services
        .production
        .as_ref()
        .unwrap()
        .memory
        .status(Scope::Knowledge)
        .unwrap();
    assert!(!memory.enabled);
    assert_eq!(memory.limits.max_concept_bytes, 128);
    assert_eq!(memory.limits.max_bundle_bytes, 1024);
    assert_eq!(memory.limits.max_concepts, 8);
    assert_eq!(
        services
            .production
            .as_ref()
            .unwrap()
            .memory
            .read(Scope::Knowledge, "missing")
            .unwrap_err(),
        memory::Error::Disabled
    );
    let form = form::Info::decode(&parse_json(r#"{"id":"frm_composed","sessionID":"ses_one","title":"Choose","fields":[{"key":"name","type":"string","required":true}]}"#).unwrap()).unwrap();
    let wait = services.forms.ask(form.clone()).unwrap();
    services
        .forms
        .reply(
            &form.id,
            form::Answer::decode(&parse_json(r#"{"name":"fixture"}"#).unwrap()).unwrap(),
        )
        .unwrap();
    assert!(matches!(wait.await.unwrap(), form::State::Answered(_)));
    let request = question::Request {
        id: question::Id::decode(&JsonValue::String("que_composed".into())).unwrap(),
        session_id: session::Id::new("ses_one").unwrap(),
        questions: vec![question::Info {
            question: "Which?".into(),
            header: "Pick".into(),
            options: vec![question::Option {
                label: "One".into(),
                description: "first".into(),
            }],
            multiple: None,
            custom: None,
        }],
        tool: None,
    };
    let Admission::Pending(wait) = services.questions.ask(request.clone()).unwrap() else {
        panic!("normal Session must wait for an answer")
    };
    services
        .questions
        .reply(&request.id, vec![vec!["One".into()]])
        .unwrap();
    assert_eq!(
        wait.await.unwrap().unwrap(),
        vec![vec![LosslessString::from("One")]]
    );
    services
        .saved
        .add(&services.info.project.id, &"read".into(), &["asset".into()])
        .unwrap();
    assert_eq!(
        services
            .saved
            .list(Some(&services.info.project.id))
            .unwrap()[0]
            .resource
            .as_str(),
        Some("asset")
    );
}

#[test]
fn custom_guardrails_deny_and_unreadable_rules_stay_fail_closed() {
    let f = fixture("{}", "{}");
    std::fs::create_dir_all(f.roots.config.join("guardrails")).unwrap();
    let rule = f.roots.config.join("guardrails/write.md");
    std::fs::write(&rule, "---\nid: configured-write\ndecision: deny\nactions: [write]\nresources: ['*']\nreason: fixture restriction\n---\nRestricted writes.").unwrap();
    let services = f.services(&f.locations());
    assert!(
        services
            .guardrails
            .assert(Input {
                session_id: session::Id::new("ses_one").unwrap(),
                action: "write".into(),
                resources: vec![f.directory().join("asset").to_str().unwrap().into()],
                metadata: None,
                skip_review: false,
                holder: None,
                source: None,
            })
            .is_err()
    );
    std::fs::write(
        &rule,
        "---\nid: broken\ndecision: not-a-decision\n---\nInvalid.",
    )
    .unwrap();
    let prepared = f
        .factory
        .prepare(&f.directory().to_str().unwrap().into())
        .unwrap();
    let layers = (prepared.configuration.guardrails.custom)();
    assert!(layers.iter().any(|layer| !layer.invalid_files.is_empty()));
}

#[compio::test]
async fn filesystem_tools_share_location_paths_policy_and_synthetic_instruction_history() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let services = f.services(&locations);
    std::fs::create_dir_all(f.directory().join("nested")).unwrap();
    std::fs::write(
        f.directory().join("nested/AGENTS.md"),
        "Nested instructions.",
    )
    .unwrap();
    let tools = services
        .production
        .as_ref()
        .unwrap()
        .tools
        .materialize(&services.agents.snapshot().default().unwrap().permissions);
    let evaluation = services
        .guardrails
        .evaluate(&Input {
            session_id: session::Id::new("ses_one").unwrap(),
            action: "file_mutation".into(),
            resources: vec![
                std::fs::canonicalize(f.directory())
                    .unwrap()
                    .join("nested/asset.txt")
                    .to_str()
                    .unwrap()
                    .into(),
            ],
            metadata: Some(match parse_json(r#"{"operation":"write"}"#).unwrap() {
                JsonValue::Object(metadata) => metadata,
                _ => unreachable!(),
            }),
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    assert_eq!(
        evaluation.effect,
        Effect::Allow,
        "contained filesystem mutations must not request outside-repository review"
    );
    let context = |call| Context::new("ses_one", "god", "msg_composed", call).unwrap();
    let written = tools
        .invoke(
            "write",
            parse_json(r#"{"path":"nested/asset.txt","content":"first value"}"#).unwrap(),
            context("call_write"),
        )
        .await
        .unwrap();
    assert!(written.error.is_none(), "{:?}", written.error);
    let edited = tools
        .invoke(
            "edit",
            parse_json(r#"{"path":"nested/asset.txt","oldString":"first","newString":"second"}"#)
                .unwrap(),
            context("call_edit"),
        )
        .await
        .unwrap();
    assert!(edited.error.is_none());
    let patched = tools.invoke("patch", parse_json(r#"{"patchText":"*** Begin Patch\n*** Update File: nested/asset.txt\n@@\n-second value\n+patched value\n*** End Patch"}"#).unwrap(), context("call_patch")).await.unwrap();
    assert!(patched.error.is_none());
    let read = tools
        .invoke(
            "read",
            parse_json(r#"{"path":"nested/asset.txt"}"#).unwrap(),
            context("call_read"),
        )
        .await
        .unwrap();
    assert!(read.error.is_none());
    assert_eq!(
        std::fs::read_to_string(f.directory().join("nested/asset.txt"))
            .unwrap()
            .trim(),
        "patched value"
    );
    let messages = f
        .sessions()
        .context(&session::Id::new("ses_one").unwrap())
        .unwrap();
    let [ycoding_core::ycoding_schema::session_message::Info::Synthetic(message)] =
        messages.as_slice()
    else {
        panic!("one durable synthetic instruction message expected")
    };
    assert_eq!(
        message
            .description
            .as_ref()
            .and_then(|description| description.as_str()),
        Some("Loaded nested/AGENTS.md")
    );
    assert!(
        message
            .text
            .as_str()
            .unwrap()
            .contains("Nested instructions.")
    );
    let glob = tools
        .invoke(
            "glob",
            parse_json(r#"{"pattern":"nested/*.txt"}"#).unwrap(),
            context("call_glob"),
        )
        .await
        .unwrap();
    assert!(glob.error.is_none());
    assert!(
        ycoding_core::ycoding_schema::stringify_json(&glob.output.unwrap().structured)
            .contains("nested/asset.txt")
    );
    let grep = tools
        .invoke(
            "grep",
            parse_json(r#"{"pattern":"patched","path":"nested","include":"*.txt"}"#).unwrap(),
            context("call_grep"),
        )
        .await
        .unwrap();
    assert!(grep.error.is_none());
    assert!(
        ycoding_core::ycoding_schema::stringify_json(&grep.output.unwrap().structured)
            .contains("patched value")
    );
    let memory = tools
        .invoke(
            "memory",
            parse_json(r#"{"action":"status","scope":"knowledge"}"#).unwrap(),
            context("call_memory"),
        )
        .await
        .unwrap();
    assert!(memory.error.is_none());
}

#[compio::test]
async fn configured_tool_output_limits_use_managed_location_output_storage() {
    let f = fixture(r#"{"tool_output":{"max_bytes":128,"max_lines":10}}"#, "{}");
    std::fs::write(
        f.directory().join("large.txt"),
        "fixture text\n".repeat(200),
    )
    .unwrap();
    let services = f.services(&f.locations());
    let tools = services
        .production
        .as_ref()
        .unwrap()
        .tools
        .materialize(&services.agents.snapshot().default().unwrap().permissions);
    let result = tools
        .invoke(
            "read",
            parse_json(r#"{"path":"large.txt"}"#).unwrap(),
            Context::new("ses_one", "god", "msg_large", "call_large").unwrap(),
        )
        .await
        .unwrap();
    assert!(result.error.is_none());
    assert_eq!(result.output_paths.len(), 1);
    assert!(result.output_paths[0].starts_with(f.roots.data.join("tool-output")));
    assert!(
        std::fs::read_to_string(&result.output_paths[0])
            .unwrap()
            .contains("fixture text")
    );
}

#[compio::test]
async fn configured_tool_denials_prevent_filesystem_and_network_effects() {
    let f = fixture(
        "{}",
        r#"{"agents":{"god":{"permissions":[{"action":"edit","resource":"*","effect":"deny"},{"action":"webfetch","resource":"*","effect":"deny"},{"action":"websearch","resource":"*","effect":"deny"}]}}}"#,
    );
    let services = f.services(&f.locations());
    let tools = services
        .production
        .as_ref()
        .unwrap()
        .tools
        .materialize(&services.agents.snapshot().default().unwrap().permissions);
    for (name, input) in [
        (
            "write",
            r#"{"path":"must-not-exist","content":"prohibited"}"#,
        ),
        ("webfetch", r#"{"url":"http://127.0.0.1:1"}"#),
        ("websearch", r#"{"query":"must not request"}"#),
    ] {
        let result = tools
            .invoke(
                name,
                parse_json(input).unwrap(),
                Context::new("ses_one", "god", "msg_denied", name).unwrap(),
            )
            .await
            .unwrap();
        assert!(
            result.error.is_some(),
            "{name} must be unavailable under deny"
        );
    }
    assert!(!f.directory().join("must-not-exist").exists());
}

#[compio::test]
async fn snapshot_configuration_controls_real_git_capture() {
    let f = fixture("{}", r#"{"snapshots":false}"#);
    f.factory
        .git
        .create_repository(&f.directory(), &f.directory().join(".git"), None)
        .unwrap();
    std::fs::write(f.directory().join("asset.txt"), "snapshot content").unwrap();
    let locations = f.locations();
    let (info, services) = locations
        .session(&session::Id::new("ses_one").unwrap())
        .unwrap();
    assert!(services.snapshots(&info).capture().is_none());
    drop(services);
    locations
        .evict_idle(Instant::now() + Duration::from_secs(3601))
        .unwrap();
    std::fs::write(f.directory().join("ycoding.json"), r#"{"snapshots":true}"#).unwrap();
    let services = f.services(&locations);
    assert!(services.snapshots(&info).capture().is_some());
    let tools = services
        .production
        .as_ref()
        .unwrap()
        .tools
        .materialize(&services.agents.snapshot().default().unwrap().permissions);
    let result = tools
        .invoke(
            "worktree",
            parse_json(r#"{"action":"list"}"#).unwrap(),
            Context::new("ses_one", "god", "msg_worktree", "call_worktree").unwrap(),
        )
        .await
        .unwrap();
    assert!(result.error.is_none());
    assert!(
        ycoding_core::ycoding_schema::stringify_json(&result.output.unwrap().structured)
            .contains(f.directory().to_str().unwrap())
    );
}

#[test]
fn helpers_resolve_configured_models_and_explicitly_reject_missing_agents_or_models() {
    let f = fixture(
        r#"{"efficiency":{"helper_models":{"prompt":{"providerID":"openai","model":"gpt-helper"}}}}"#,
        "{}",
    );
    let locations = f.locations();
    let (info, services) = locations
        .session(&session::Id::new("ses_one").unwrap())
        .unwrap();
    let composed = services.production.as_ref().unwrap();
    assert!(composed.runner.resolves(
        &info,
        Role::Prompt,
        services.agents.snapshot().get(&"prompt".into()).unwrap()
    ));
    assert!(services.prediction.is_some() && services.prompts.is_some());
    assert!(composed.steer.is_none());
    let missing = fixture(
        r#"{"efficiency":{"helper_models":{"prompt":{"providerID":"openai","model":"missing"}}}}"#,
        r#"{"agents":{"prediction":{"disabled":true}}}"#,
    );
    let (_, services) = missing
        .locations()
        .session(&session::Id::new("ses_one").unwrap())
        .unwrap();
    assert!(
        services
            .agents
            .snapshot()
            .get(&"prediction".into())
            .is_none()
    );
    let info = missing
        .sessions()
        .get(&session::Id::new("ses_one").unwrap())
        .unwrap()
        .unwrap();
    assert!(!services.production.as_ref().unwrap().runner.resolves(
        &info,
        Role::Prompt,
        services.agents.snapshot().get(&"prompt".into()).unwrap()
    ));
}

#[test]
fn helper_model_priority_keeps_explicit_unavailable_selections_closed() {
    for (role, agent, selected, expected) in [
        (
            r#"{"providerID":"openai","model":"missing"}"#,
            r#"{"providerID":"openai","model":"gpt-runtime"}"#,
            None,
            true,
        ),
        (
            r#"{"providerID":"openai","model":"gpt-helper"}"#,
            "null",
            Some("missing"),
            true,
        ),
        (r#""session""#, "null", Some("missing"), false),
        (r#""session""#, "null", None, true),
    ] {
        let global = format!(
            r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"efficiency":{{"helper_models":{{"prompt":{role}}}}}}}"#
        );
        let project = if agent == "null" {
            "{}".into()
        } else {
            format!(r#"{{"agents":{{"prompt":{{"model":{agent}}}}}}}"#)
        };
        let f = fixture(&global, &project);
        let locations = f.locations();
        let (mut info, services) = locations
            .session(&session::Id::new("ses_one").unwrap())
            .unwrap();
        info.model = selected.map(|id| {
            ycoding_core::ycoding_schema::model::Ref::decode(
                &parse_json(&format!(r#"{{"providerID":"openai","id":"{id}"}}"#)).unwrap(),
            )
            .unwrap()
        });
        assert_eq!(
            services.production.as_ref().unwrap().runner.resolves(
                &info,
                Role::Prompt,
                services.agents.snapshot().get(&"prompt".into()).unwrap()
            ),
            expected,
            "role={role}; agent={agent}; session={selected:?}"
        );
    }
}

#[cfg(unix)]
#[compio::test]
async fn unclaimed_model_packages_fail_without_launching_the_frontend() {
    use std::os::unix::fs::PermissionsExt;

    let mut f = fixture(
        r#"{"providers":{"fixture-language":{"package":"fixture-language","models":{"main":{"limit":{"context":10000,"output":1000}}}}}}"#,
        r#"{"plugins":["./language.mjs"]}"#,
    );
    let frontend = f.roots.data.join("plugin-frontend");
    let started = f.roots.data.join("frontend-started");
    std::fs::write(
        &frontend,
        format!("#!/bin/sh\nprintf started > '{}'\n", started.display()),
    )
    .unwrap();
    std::fs::set_permissions(&frontend, std::fs::Permissions::from_mode(0o755)).unwrap();
    Arc::get_mut(&mut f.factory).unwrap().options.env.insert(
        crate::launch::FRONTEND_EXECUTABLE_KEY.into(),
        frontend.to_str().unwrap().into(),
    );
    std::fs::write(
        f.directory().join("language.mjs"),
        "throw new Error('legacy module loaded')\n",
    )
    .unwrap();
    let locations = f.locations();
    let services = f.services(&locations);
    let composed = services.production.as_ref().unwrap();
    let selection = ycoding_core::ycoding_schema::model::Ref::decode(
        &parse_json(r#"{"providerID":"fixture-language","id":"main"}"#).unwrap(),
    )
    .unwrap();
    let resolved = composed
        .session_generate
        .models
        .resolve_optional(None, &selection)
        .await;
    assert!(resolved.is_err());
    assert!(composed.extension_diagnostics.is_empty());
    assert!(!started.exists());
    locations.close().unwrap();
}

#[test]
fn bootstrap_rejects_invalid_roots_and_unavailable_catalog_without_installing_execution() {
    const CHILD: &str = "YCODING_BOOTSTRAP_EXECUTION_ISOLATION_TEST_PROCESS";
    if std::env::var_os(CHILD).is_none() {
        let thread = std::thread::current();
        let name = thread
            .name()
            .unwrap()
            .trim_start_matches("ycoding_runtime::");
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let runtime = compio::runtime::Runtime::new().unwrap();
    let _engine = runtime.block_on(ANALYTICS_ENGINE.lock());
    let f = fixture("{}", "{}");
    let joined = owner::ProductionOwner::scope(&runtime, |owner| {
        runtime.block_on(async {
            let production = |configuration: config::LoadOptions, bundled: Option<JsonValue>| Production {
                analytics: configuration.roots.data.join("analytics"),
                configuration,
                catalog: models_dev::Options {
                    source: "invalid-source".into(),
                    cache: f.roots.cache.join("catalog.json"),
                    file: None,
                    bundled,
                    fetch: false,
                    user_agent: "test".into(),
                },
                steer: None,
                ripgrep: "rg".into(),
                meeting: false,
            };
            let mut configuration = f.factory.options.clone();
            configuration.roots.data = PathBuf::from("/outside-development-root");
            assert!(matches!(
                Core::production(&owner, f.store.client(), production(configuration, None)).await,
                Err(Failure::Unavailable(_))
            ));
            assert!(matches!(
                Core::production(
                    &owner,
                    f.store.client(),
                    production(f.factory.options.clone(), Some(JsonValue::Bool(false)))
                )
                .await,
                Err(Failure::Unavailable(_))
            ));
            for _ in 0..2 {
                let failed = Core::production(
                    &owner,
                    f.store.client(),
                    production(f.factory.options.clone(), Some(JsonValue::Bool(false))),
                )
                .await;
                assert!(
                    matches!(&failed, Err(Failure::Unavailable(message)) if message == "model catalog unavailable"),
                    "a failure after the globals started must release the process-wide analytics owner and keep its own error: {:?}",
                    failed.err()
                );
            }
            let global = f.roots.config.join("ycoding.json");
            std::fs::remove_file(&global).unwrap();
            std::os::unix::fs::symlink(&global, &global).unwrap();
            let configuration = f.factory.options.clone();
            for _ in 0..2 {
                let failed = Core::production(
                    &owner,
                    f.store.client(),
                    Production {
                        catalog: models_dev::Options {
                            source: "https://models.dev".into(),
                            cache: f.roots.cache.join("catalog.json"),
                            file: None,
                            bundled: Some(parse_json(MODELS).unwrap()),
                            fetch: false,
                            user_agent: "test".into(),
                        },
                        ..production(configuration.clone(), None)
                    },
                )
                .await;
                assert!(
                    matches!(&failed, Err(Failure::ServiceUnavailable { service, message }) if *service == GLOBAL_CONFIGURATION && message.starts_with("a configuration file or referenced file could not be read")),
                    "a settings file that cannot be read must keep its own error on every attempt: {:?}",
                    failed.err()
                );
            }
            assert!(execution::Execution::global().is_none());
        })
    });
    joined.body.unwrap();
    joined.cleanup.result().unwrap();
}

#[compio::test]
async fn dashboard_publication_signals_when_a_custom_report_becomes_readable() {
    let _engine = ANALYTICS_ENGINE.lock().await;
    let f = fixture_with("{}", "{}", BTreeMap::new(), true);
    let globals = &f.factory.globals;
    let accounting = ycoding_core::exec::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(Some(value)) = globals.usage_views.read_prepared(&[]) {
                break value;
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("accounting must publish");
    let handle = f.store.analytics().unwrap();
    let prepare = handle.clone();
    ycoding_core::exec::timeout(
        Duration::from_secs(15),
        ycoding_core::exec::spawn_blocking(move || prepare.prepare_presentations()),
    )
    .await
    .expect("standard Usage presentations must finish warming")
    .expect("standard Usage warmup worker must finish")
    .expect("standard Usage warmup must succeed");
    let mut publications = globals.composition.usage_published().subscribe();
    let key = "custom-held-usage";
    handle
        .presentation(key.into(), false, move || {
            Ok(ycoding_core::ycoding_store::analytics::UsagePresentation {
                summary: None,
                reports: vec![],
                revision: accounting.revision.clone(),
                as_of: accounting.as_of,
                price_refs: vec![],
            })
        })
        .unwrap();
    let delivered = ycoding_core::exec::timeout(Duration::from_secs(15), async {
        loop {
            publications.changed().await.unwrap();
            publications.mark_unchanged();
            if handle.read_presentation(key).unwrap().is_some() {
                break;
            }
        }
    })
    .await;
    assert!(handle.read_presentation(key).unwrap().is_some());
    let failed = "failed-custom-usage";
    publications.mark_unchanged();
    handle
        .presentation(failed.into(), false, || {
            Err(ycoding_core::ycoding_store::Error::Rejected(
                "synthetic report failure",
            ))
        })
        .unwrap();
    let failure_notice = ycoding_core::exec::timeout(Duration::from_secs(2), async {
        loop {
            publications.changed().await.unwrap();
            publications.mark_unchanged();
            if matches!(
                handle.read_presentation(failed),
                Err(ycoding_core::ycoding_store::analytics::Error::Preparation)
            ) {
                break;
            }
        }
    })
    .await;
    assert!(matches!(
        handle.read_presentation(failed),
        Err(ycoding_core::ycoding_store::analytics::Error::Preparation)
    ));
    globals.close().await.unwrap();
    globals.composition.close().unwrap();
    delivered.expect("ready custom Usage report never signaled readers");
    failure_notice.expect("failed custom Usage report never signaled readers");
}

#[compio::test]
async fn requested_location_quota_publishes_while_a_usage_report_is_held() {
    let _engine = ANALYTICS_ENGINE.lock().await;
    use ycoding_core::ycoding_store::{Error as StoreError, analytics::Query};

    let f = fixture_with("{}", "{}", BTreeMap::new(), true);
    let locations = f.locations();
    let services = f.services(&locations);
    let globals = &f.factory.globals;
    let handle = ycoding_core::exec::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(handle) = f.store.analytics() {
                break handle;
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("analytics owner must start");
    handle
        .report(vec![Query {
            sql: "SELECT count(*) FROM usage_analytics_request",
            parameters: Vec::new(),
            max_rows: 1,
        }])
        .unwrap();
    let accounting = ycoding_core::exec::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(value) = globals.usage_views.read_prepared(&[]).unwrap() {
                break value;
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("accounting must publish");
    let (enter, entered) = oneshot::channel();
    let enter = std::sync::Mutex::new(Some(enter));
    let (release, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    assert!(
        handle
            .presentation("held-report".into(), false, move || {
                if let Some(enter) = enter.lock().unwrap().take() {
                    enter.send(()).ok();
                }
                held.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(15))
                    .map_err(|_| StoreError::Rejected("held report was not released"))?;
                Err(StoreError::Rejected("held report finished"))
            })
            .unwrap()
            .is_none()
    );
    ycoding_core::exec::timeout(Duration::from_secs(15), entered)
        .await
        .expect("report producer must start")
        .unwrap();
    let reference = ycoding_schema::location::Ref {
        directory: services.info.directory.clone(),
        workspace_id: services.info.workspace_id.clone(),
    };
    let generation = services.production.as_ref().unwrap().generation;
    let prepared = ycoding_core::exec::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(quota) = globals
                .claude
                .quota
                .prepared(&reference, generation)
                .unwrap()
                .filter(|quota| quota.accounting_revision.is_some())
            {
                break quota;
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    release.send(()).unwrap();
    assert_eq!(
        prepared
            .expect("Location quota must publish while the report is held")
            .accounting_revision,
        Some(accounting.revision),
    );
    globals.close().await.unwrap();
    globals.composition.close().unwrap();
}

#[compio::test]
async fn analytics_outage_does_not_block_startup_admission_or_canonical_reads() {
    let _engine = ANALYTICS_ENGINE.lock().await;
    let root = std::env::temp_dir().join(format!(
        "composition-analytics-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let directory = root.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(roots.config.join("ycoding.json"), "{}").unwrap();
    std::fs::write(directory.join("ycoding.json"), "{}").unwrap();
    let store = Store::initialize(
        root.join("store.redb"),
        Options::core(),
        ycoding_core::ycoding_store::native::catalog(
            ycoding_core::ycoding_store::native::DatabaseKind::Core,
        ),
        Metadata::new([3; 16], 1),
    )
    .unwrap();
    let placement = directory.to_str().unwrap().to_owned();
    store
        .submit(move |tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: placement.clone().into(),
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
            let mut row = catalog_fixture::record("ses_one");
            row.directory = placement.into();
            row.time_updated = crate::ids::now_millis();
            SessionTable::insert(tx, &row)?;
            RequestTable::insert(
                tx,
                &Request {
                    id: "req_one".into(),
                    session_id: "ses_one".into(),
                    input_id: None,
                    assistant_message_id: None,
                    connection_identity_digest: None,
                    source: "step".into(),
                    agent: "god".into(),
                    model: Document::from_domain(
                        &ycoding_core::ycoding_schema::model::Ref {
                            provider_id: ycoding_core::ycoding_schema::provider::Id(
                                "openai".into(),
                            ),
                            id: "gpt-runtime".into(),
                            profile: None,
                            variant: None,
                        },
                    )
                    .unwrap(),
                    route_id: "compatible".into(),
                    prompt_cache_key: "namespace_fixture".into(),
                    system_digest: "system".into(),
                    tool_digest: "tools".into(),
                    request: 1,
                    attempts: 1,
                    invalidation: "first-request".into(),
                    continuation: "full".into(),
                    usage_reported: Some(1),
                    cache_read_reported: None,
                    cache_write_reported: None,
                    timing: None,
                    cost: Some(0.75),
                    tokens: Document::new(
                        parse_json(
                            r#"{"input":100,"output":10,"reasoning":0,"cache":{"read":0,"write":0}}"#,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                    time_created: row.time_updated,
                    usage_anchor: None,
                    outcome: None,
                },
            )?;
            ycoding_core::ycoding_store::resources::UsageAnalyticsRequestTable::insert(
                tx,
                &ycoding_core::ycoding_store::resources::UsageAnalyticsRequest {
                    id: "req_one".into(),
                    session_id: "ses_one".into(),
                    project_id: row.project_id.clone(),
                    directory: row.directory.clone(),
                    workspace_id: row.workspace_id.clone(),
                    session_updated: row.time_updated,
                    agent: "god".into(),
                    source: "step".into(),
                    model: Document::from_domain(&ycoding_core::ycoding_schema::model::Ref {
                        provider_id: ycoding_core::ycoding_schema::provider::Id("openai".into()),
                        id: "gpt-runtime".into(),
                        profile: None,
                        variant: None,
                    })
                    .unwrap(),
                    usage_anchor: None,
                    task_path: Document::new(parse_json("[]").unwrap()).unwrap(),
                    request: 1,
                    attempts: 1,
                    continuation: "full".into(),
                    invalidation: "first-request".into(),
                    prompt_cache_key: "namespac".into(),
                    usage_reported: Some(1),
                    cache_read_reported: None,
                    cache_write_reported: None,
                    tokens: Document::new(
                        parse_json(
                            r#"{"input":100,"output":10,"reasoning":0,"cache":{"read":0,"write":0}}"#,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                    cost: Some(0.75),
                    timing: None,
                    time_created: row.time_updated,
                    outcome: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let client = store.client();
    let sessions = Service::new(client.clone());
    let start = |client: Client| {
        let credentials = credential::Service::new(client.clone());
        let production = Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory: directory.clone(),
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: BTreeMap::from([("OPENAI_API_KEY".into(), "environment-key".into())]),
            },
            catalog: models_dev::Options {
                source: "https://models.dev".into(),
                cache: roots.cache.join("models.json"),
                file: None,
                bundled: Some(parse_json(MODELS).unwrap()),
                fetch: false,
                user_agent: "ycoding-test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        };
        let globals = composition::Composition::start_reports(
            client.clone(),
            production.analytics.clone(),
            None,
        )
        .and_then(|composition| {
            globals::Globals::start(
                client.clone(),
                &production,
                credentials.clone(),
                Feed::attach(&client),
                Arc::new(git::Service::new(16 * 1024 * 1024)),
                composition,
                globals::Globals::claude_accounts(&production.configuration.roots.data)?,
            )
        });
        (globals, credentials)
    };
    let report = |sessions: &Service| {
        let input = ycoding_core::ycoding_schema::provider_request::ReportInput::decode(
            &parse_json(r#"{"group":"session"}"#).unwrap(),
        )
        .unwrap();
        sessions.request_usage(None, None, Some(&input))?;
        sessions.usage_report_all(&input)
    };
    let (healthy, credentials) = start(client.clone());
    let healthy = healthy.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        match report(&sessions) {
            Ok(report) => {
                assert_eq!(report.total.logical.get(), 1);
                break;
            }
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => panic!("healthy rebuild must complete: {error:?}"),
        }
    }
    assert_eq!(sessions.usage_all().unwrap().logical.get(), 1);
    client
        .analytics()
        .unwrap()
        .report(vec![ycoding_core::ycoding_store::analytics::Query {
            sql: "SELECT count(*) FROM usage_analytics_request",
            parameters: Vec::new(),
            max_rows: 1,
        }])
        .unwrap();
    healthy.close().await.unwrap();
    healthy.composition.close().unwrap();
    credentials.shutdown().await.unwrap();

    let analytics = roots.data.join("analytics");
    let derived = std::fs::read_dir(&analytics)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "duckdb")
        })
        .collect::<Vec<_>>();
    assert!(
        !derived.is_empty(),
        "healthy start must build the derived DB"
    );
    // A non-owned entry makes the private derived-DB directory unusable: every
    // rebuild/report attempt fails until an operator removes it.
    std::fs::write(analytics.join("foreign-file"), b"not an owned generation").unwrap();
    let expired = Document::from_domain(
        &ycoding_core::ycoding_schema::telemetry::Sample::decode(
            &parse_json(
                r#"{"kind":"client","at":"2026-10-04T12:00:00.000Z","surface":"tui","metric":"stream.delay","durationMs":75}"#,
            )
            .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let received_at = crate::ids::now_millis() - 40 * 86_400_000;
    store
        .submit(move |tx| {
            ycoding_core::ycoding_store::resources::LatencyTable::insert(
                tx,
                &ycoding_core::ycoding_store::resources::Latency {
                    id: 1,
                    received_at,
                    sample: expired,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();

    let (restarted, credentials) = start(client.clone());
    let restarted = restarted.expect("analytics outage must not fail production startup");
    let session_id = session::Id::new("ses_one").unwrap();
    assert!(
        sessions.get(&session_id).unwrap().is_some(),
        "canonical Session read must work during the analytics outage"
    );
    assert!(
        sessions.usage_all().is_err(),
        "usage summary must expose the analytics outage"
    );
    let event = ycoding_core::ycoding_schema::event::Id::new("evt_analytics_outage").unwrap();
    sessions
        .admit_input(ycoding_core::session::pending::Request {
            id: ycoding_core::ycoding_schema::session_message::Id::from_event(&event),
            session_id: session_id.clone(),
            input: ycoding_core::ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","delivery":"steer","data":{"text":"Keep working"}}"#)
                    .unwrap(),
            )
            .unwrap(),
            event_id: event,
            created: crate::ids::now_millis(),
        })
        .await
        .unwrap();
    assert!(
        sessions.pending_list(&session_id).unwrap().len() == 1,
        "Session admission must commit during the analytics outage"
    );
    assert!(
        report(&sessions).is_err(),
        "report reads must expose the analytics outage explicitly, not serve data"
    );

    let options = config::LoadOptions {
        directory: directory.clone(),
        roots: roots.clone(),
        project: true,
        file: None,
        content: None,
        env: BTreeMap::from([("OPENAI_API_KEY".into(), "environment-key".into())]),
    };
    let feed = Feed::attach(&client);
    let publisher = feed.clone();
    let factory = Arc::new(Factory {
        antigravity: Default::default(),
        parent_plugins: None,
        catalog_refresh: false,
        settings: retention_settings(&options).unwrap(),
        options,
        client: client.clone(),
        events: feed,
        credentials: credentials.clone(),
        executor: Arc::new(Executor::default_http()),
        git: Arc::new(git::Service::new(16 * 1024 * 1024)),
        publisher: Arc::new(move |event| {
            publisher.publish(crate::services::ephemeral(&event)?);
            Ok(())
        }),
        steer: None,
        ripgrep: "rg".into(),
        globals: restarted.clone(),
        locations: Default::default(),
        orchestration: Default::default(),
        generations: Default::default(),
        switches: Default::default(),
    });
    let maintenance = Maintenance::new(&factory);
    maintenance
        .housekeeping(&factory)
        .await
        .expect("an analytics outage must not fail telemetry startup");
    maintenance
        .cleanups(&factory, Default::default())
        .await
        .expect("an analytics outage must not fail cleanup startup");
    maintenance.stop().await.unwrap();
    assert!(
        client
            .snapshot()
            .unwrap()
            .scan::<ycoding_core::ycoding_store::resources::LatencyTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                10,
            )
            .unwrap()
            .is_empty(),
        "the expired latency sample is removed canonically during the outage"
    );
    assert!(
        client
            .snapshot()
            .unwrap()
            .get::<ycoding_core::ycoding_store::analytics::DeliveryTable>(&[])
            .unwrap()
            .is_some_and(|state| state.purge_all || !state.purges.is_empty()),
        "the derived purge intent stays durable while the engine is unavailable"
    );
    assert!(
        sessions.get(&session_id).unwrap().is_some(),
        "canonical reads stay available after telemetry startup"
    );

    std::fs::remove_dir_all(&analytics).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let recovered = loop {
        match report(&sessions) {
            Ok(report) => break report,
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => panic!("rebuild must complete after the fault clears: {error:?}"),
        }
    };
    assert_eq!(recovered.row_count.get(), 1);
    assert_eq!(recovered.total.logical.get(), 1);
    assert_eq!(recovered.rows.len(), 1);
    assert_eq!(recovered.rows[0].key.as_str(), Some("ses_one"));
    assert_eq!(
        report(&sessions).unwrap(),
        recovered,
        "recovered reports must be stable"
    );
    restarted.close().await.unwrap();
    restarted.composition.close().unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

struct Sleep {
    milliseconds: u64,
    release: oneshot::Sender<()>,
}
struct Clock {
    now: AtomicI64,
    sleeps: async_channel::Sender<Sleep>,
}
impl runner::Clock for Clock {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
    fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let (release, wait) = oneshot::channel();
        self.sleeps
            .try_send(Sleep {
                milliseconds,
                release,
            })
            .unwrap();
        Box::pin(async move {
            wait.await.unwrap();
        })
    }
}
async fn next_sleep(receiver: &async_channel::Receiver<Sleep>) -> Sleep {
    ycoding_core::exec::timeout(Duration::from_secs(10), receiver.recv())
        .await
        .unwrap()
        .unwrap()
}

fn assert_maintenance_interval(milliseconds: u64) {
    assert!(
        matches!(milliseconds, 1_000 | 60_000),
        "unexpected maintenance timer interval: {milliseconds} ms"
    );
}

async fn hourly(receiver: &async_channel::Receiver<Sleep>, held: &mut Vec<Sleep>) -> Sleep {
    loop {
        let sleep = next_sleep(receiver).await;
        if sleep.milliseconds == 3_600_000 {
            return sleep;
        }
        assert_maintenance_interval(sleep.milliseconds);
        held.push(sleep);
    }
}

#[compio::test]
async fn retention_runs_at_boot_waits_an_hour_after_settlement_reloads_global_and_respects_active_families()
 {
    let f = fixture(
        r#"{"session_retention":{"days":2}}"#,
        r#"{"session_retention":{"days":999}}"#,
    );
    let now = crate::ids::now_millis();
    f.store
        .submit(move |tx| {
            for id in [
                "ses_idle",
                "ses_active",
                "ses_pinned",
                "ses_suspended",
                "ses_goal",
            ] {
                let mut row = catalog_fixture::record(id);
                row.directory = tx
                    .get::<project::ProjectTable>(&ycoding_core::ycoding_store::tuple_key(&[
                        ycoding_core::ycoding_store::KeyPart::String(&"prj_one".into()),
                    ]))?
                    .unwrap()
                    .worktree;
                row.time_updated = now - 3 * 86_400_000;
                if id == "ses_pinned" {
                    row.time_pinned = Some(now);
                }
                if id == "ses_suspended" {
                    row.time_suspended = Some(now);
                }
                if id == "ses_goal" {
                    row.autonomy = Some(
                        autonomy::State {
                            goal: Some(autonomy::Goal::new("fixture", None, None)),
                            ..Default::default()
                        }
                        .encode(),
                    );
                }
                SessionTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let (sleeps, receiver) = async_channel::unbounded();
    let clock = Arc::new(Clock {
        now: AtomicI64::new(now),
        sleeps,
    });
    let active = Arc::new(Mutex::new(vec![session::Id::new("ses_active").unwrap()]));
    let runtime_active = active.clone();
    let maintenance = Maintenance::new(&f.factory);
    maintenance
        .spawn(
            f.sessions(),
            f.locations(),
            f.factory.clone(),
            clock.clone(),
            Arc::new(move || runtime_active.lock().unwrap().clone()),
        )
        .unwrap();
    let mut held = Vec::new();
    let first = hourly(&receiver, &mut held).await;
    assert!(
        f.sessions()
            .get(&session::Id::new("ses_idle").unwrap())
            .unwrap()
            .is_none()
    );
    for id in ["ses_active", "ses_pinned", "ses_suspended", "ses_goal"] {
        assert!(
            f.sessions()
                .get(&session::Id::new(id).unwrap())
                .unwrap()
                .is_some()
        );
    }
    active.lock().unwrap().clear();
    std::fs::write(
        f.roots.config.join("ycoding.json"),
        r#"{"session_retention":{"days":1}}"#,
    )
    .unwrap();
    assert!(
        f.sessions()
            .get(&session::Id::new("ses_active").unwrap())
            .unwrap()
            .is_some(),
        "changing config or active status must not cause an early sweep"
    );
    clock.now.store(now + 3_600_000, Ordering::SeqCst);
    first.release.send(()).unwrap();
    let second = hourly(&receiver, &mut held).await;
    assert!(
        f.sessions()
            .get(&session::Id::new("ses_active").unwrap())
            .unwrap()
            .is_none()
    );
    assert_eq!(second.milliseconds, 3_600_000);
    while !held.iter().any(|sleep| sleep.milliseconds == 60_000) {
        let sleep = next_sleep(&receiver).await;
        assert_maintenance_interval(sleep.milliseconds);
        held.push(sleep);
    }
    assert!(held.iter().any(|sleep| sleep.milliseconds == 60_000));
    release(
        &maintenance.globals,
        &maintenance.credentials,
        None,
        None,
        Some(&maintenance),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(maintenance.task.lock().unwrap().is_none());
}

#[test]
fn retention_settings_survive_a_failed_reload_and_recover_on_the_next_valid_load() {
    let f = fixture("{}", "{}");
    let source = f.roots.config.join("extra.json");
    let mut options = f.factory.options.clone();
    options.file = Some(source.clone());
    std::fs::write(
        &source,
        r#"{"analytics_retention":{"latency_days":90,"usage_days":45}}"#,
    )
    .unwrap();
    let settings = retention_settings(&options).unwrap().reload;
    assert_eq!(
        (
            settings().latency_days,
            settings().usage_days,
            settings().records_days
        ),
        (90, 45, 7)
    );
    std::fs::write(&source, r#"{"shell":"{file:missing}"}"#).unwrap();
    assert_eq!(
        (
            settings().latency_days,
            settings().usage_days,
            settings().records_days
        ),
        (90, 45, 7),
        "a failed reload must keep the last loaded settings"
    );
    std::fs::write(&source, r#"{"analytics_retention":{"latency_days":5}}"#).unwrap();
    assert_eq!(
        (settings().latency_days, settings().usage_days),
        (5, 30),
        "a valid reload replaces them and keeps per-key defaults"
    );
}

#[test]
fn accounting_reads_serve_the_last_loaded_retention_without_reloading_configuration() {
    let f = fixture("{}", "{}");
    let source = f.roots.config.join("extra.json");
    let mut options = f.factory.options.clone();
    options.file = Some(source.clone());
    std::fs::write(&source, r#"{"session_retention":{"records_days":11}}"#).unwrap();
    let settings = retention_settings(&options).unwrap();
    let reads = settings.current.clone();
    assert_eq!(reads().records_days, 11);
    std::fs::write(&source, r#"{"session_retention":{"records_days":3}}"#).unwrap();
    assert_eq!(
        reads().records_days,
        11,
        "an accounting read must not reload the global configuration"
    );
    assert_eq!((settings.reload)().records_days, 3);
    assert_eq!(
        reads().records_days,
        3,
        "the next maintenance reload publishes the new settings to reads"
    );
}

#[test]
fn retention_settings_prune_nothing_while_the_first_load_leaves_a_file_out() {
    let f = fixture("{}", "{}");
    let source = f.roots.config.join("extra.json");
    std::fs::write(&source, r#"{"shell":"{file:missing}"}"#).unwrap();
    let mut options = f.factory.options.clone();
    options.file = Some(source.clone());
    let settings = retention_settings(&options).unwrap();
    let days = |settings: retention::Settings| {
        [
            settings.days,
            settings.records_days,
            settings.usage_days,
            settings.latency_days,
            settings.incident_days,
        ]
    };
    assert_eq!(days((settings.current)()), [36_500; 5]);
    assert_eq!(days((settings.reload)()), [36_500; 5]);
    std::fs::write(&source, r#"{"session_retention":{"records_days":11}}"#).unwrap();
    assert_eq!((settings.reload)().records_days, 11);
    assert_eq!((settings.current)().records_days, 11);
}

#[compio::test]
async fn telemetry_housekeeping_prunes_expired_latency_samples_at_start_and_joins_on_stop() {
    let _engine = ANALYTICS_ENGINE.lock().await;
    use ycoding_core::{
        ycoding_schema::telemetry,
        ycoding_store::resources::{Latency, LatencyTable},
    };
    let mut f = fixture(r#"{"analytics_retention":{"latency_days":1}}"#, "{}");
    let client = f.store.client();
    let credentials = credential::Service::new(client.clone());
    let globals = globals::Globals::start(
        client.clone(),
        &Production {
            analytics: f.roots.data.join("analytics"),
            configuration: f.factory.options.clone(),
            catalog: models_dev::Options {
                source: "https://models.dev".into(),
                cache: f.roots.cache.join("models.json"),
                file: None,
                bundled: Some(parse_json(MODELS).unwrap()),
                fetch: false,
                user_agent: "ycoding-test".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
        credentials.clone(),
        f.feed.clone(),
        Arc::new(git::Service::new(16 * 1024 * 1024)),
        composition::Composition::start_reports(
            client.clone(),
            f.roots.data.join("analytics"),
            None,
        )
        .unwrap(),
        globals::Globals::claude_accounts(&f.roots.data).unwrap(),
    )
    .unwrap();
    Arc::get_mut(&mut f.factory).unwrap().globals = globals.clone();
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        while client.analytics().is_err() {
            ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the derived analytics owner never started");
    let now = crate::ids::now_millis();
    let sample = Document::from_domain(
        &telemetry::Sample::decode(
            &parse_json(
                r#"{"kind":"client","at":"2026-10-04T12:00:00.000Z","surface":"tui","metric":"stream.delay","durationMs":75}"#,
            )
            .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let (expired, fresh) = (sample.clone(), sample);
    f.store
        .submit(move |tx| {
            LatencyTable::insert(
                tx,
                &Latency {
                    id: 1,
                    received_at: now - 2 * 86_400_000,
                    sample: expired,
                },
            )?;
            LatencyTable::insert(
                tx,
                &Latency {
                    id: 2,
                    received_at: now - 3_600_000,
                    sample: fresh,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let remaining = || {
        f.store
            .client()
            .snapshot()
            .unwrap()
            .scan::<LatencyTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 10)
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(remaining(), vec![1, 2]);
    let maintenance = Maintenance::new(&f.factory);
    let started = maintenance.housekeeping(&f.factory).await;
    let (pruned, tracked) = (remaining(), maintenance.telemetry.lock().unwrap().is_some());
    let stopped = maintenance.stop().await;
    let released = maintenance.telemetry.lock().unwrap().is_none();
    globals.composition.close().unwrap();
    credentials.shutdown().await.unwrap();
    started.unwrap();
    assert_eq!(
        pruned,
        vec![2],
        "the initial prune must finish before startup returns"
    );
    assert!(tracked);
    stopped.unwrap();
    assert!(released);
    assert_eq!(remaining(), vec![2]);
}

#[compio::test]
async fn cleanup_startup_on_a_closed_canonical_store_fails_and_installs_no_owner() {
    let mut f = fixture("{}", "{}");
    let factory = f.factory.clone();
    f.store.shutdown().unwrap();
    let maintenance = Maintenance::new(&factory);
    assert!(matches!(
        maintenance.cleanups(&factory, Default::default()).await,
        Err(Failure::Unavailable(_))
    ));
    assert!(maintenance.cleanups.lock().unwrap().is_none());
}

#[compio::test]
async fn telemetry_housekeeping_initial_prune_failure_fails_startup_without_a_task() {
    let mut f = fixture("{}", "{}");
    let factory = f.factory.clone();
    f.store.shutdown().unwrap();
    let maintenance = Maintenance::new(&factory);
    assert!(matches!(
        maintenance.housekeeping(&factory).await,
        Err(Failure::ServiceUnavailable {
            service: TELEMETRY_PRUNING,
            message,
        }) if message == "storage closed"
    ));
    assert!(maintenance.telemetry.lock().unwrap().is_none());
}

#[compio::test]
async fn retention_configuration_failure_preserves_data_and_recovers_on_the_next_hour() {
    let mut f = fixture(r#"{"session_retention":{"days":2}}"#, "{}");
    let source = f.roots.config.join("extra.json");
    std::fs::write(&source, "{}").unwrap();
    Arc::get_mut(&mut f.factory).unwrap().options.file = Some(source.clone());
    let locations = f.locations();
    let now = crate::ids::now_millis();
    f.store
        .submit(move |tx| {
            let mut row = catalog_fixture::record("ses_idle");
            row.time_updated = now - 3 * 86_400_000;
            SessionTable::insert(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    std::fs::rename(&source, source.with_extension("saved")).unwrap();
    std::fs::create_dir(&source).unwrap();
    let (sleeps, receiver) = async_channel::unbounded();
    let clock = Arc::new(Clock {
        now: AtomicI64::new(now),
        sleeps,
    });
    let maintenance = Maintenance::new(&f.factory);
    maintenance
        .spawn(
            f.sessions(),
            locations,
            f.factory.clone(),
            clock,
            Arc::new(Vec::new),
        )
        .unwrap();
    let mut held = Vec::new();
    let first = hourly(&receiver, &mut held).await;
    assert!(
        f.sessions()
            .get(&session::Id::new("ses_idle").unwrap())
            .unwrap()
            .is_some()
    );
    std::fs::rename(&source, source.with_extension("unreadable")).unwrap();
    std::fs::rename(source.with_extension("saved"), &source).unwrap();
    first.release.send(()).unwrap();
    let _second = hourly(&receiver, &mut held).await;
    assert!(
        f.sessions()
            .get(&session::Id::new("ses_idle").unwrap())
            .unwrap()
            .is_none()
    );
    release(
        &maintenance.globals,
        &maintenance.credentials,
        None,
        None,
        Some(&maintenance),
        None,
        None,
    )
    .await
    .unwrap();
}

fn extension_configuration(journal: &std::path::Path, permissions: &str) -> String {
    format!(
        r#"{{"permissions":{permissions},"extensions":[{{"identity":"trusted","executable":"/usr/bin/python3","args":["{child}","lifecycle","{journal}"],"grants":[{{"family":"tools","namespace":"trusted","tools":["echo"],"action":"extension.echo","resources":["demo"]}}]}}]}}"#,
        child = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../core/tests/extension_child.py"
        ),
        journal = journal.display()
    )
}

fn extension_journal() -> PathBuf {
    std::env::temp_dir().join(format!(
        "composition-extension-{}-{}",
        std::process::id(),
        FIXTURE.fetch_add(1, Ordering::Relaxed)
    ))
}

fn started(journal: &std::path::Path) -> Vec<u32> {
    std::fs::read_to_string(journal)
        .unwrap_or_default()
        .lines()
        .map(|line| parse_json(line).unwrap())
        .filter_map(|entry| match entry {
            JsonValue::Object(entry)
                if entry.get(&"event".into()) == Some(&JsonValue::String("start".into())) =>
            {
                match entry.get(&"pid".into()) {
                    Some(JsonValue::Number(pid)) => Some(*pid as u32),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

fn alive(pid: u32) -> bool {
    ycoding_core::platform::process::is_alive(pid).unwrap()
}

#[test]
fn configured_extensions_launch_by_trust_and_fail_closed_on_configured_deny_or_ask() {
    for (permissions, reason) in [
        ("[]", None),
        (
            r#"[{"action":"extension.launch","resource":"*","effect":"deny"}]"#,
            Some("authority rejected"),
        ),
        (
            r#"[{"action":"extension.*","resource":"*","effect":"ask"}]"#,
            Some("requires approval, which no Session can give"),
        ),
    ] {
        let journal = extension_journal();
        let f = fixture("{}", &extension_configuration(&journal, permissions));
        let locations = f.locations();
        let services = f.services(&locations);
        let composed = services.production.as_ref().unwrap();
        let launched = reason.is_none();
        assert_eq!(
            composed
                .plugins
                .iter()
                .any(|plugin| plugin.id.as_str() == Some("trusted")),
            launched,
            "{permissions}"
        );
        assert_eq!(
            composed
                .tools
                .materialize(&services.agents.snapshot().default().unwrap().permissions)
                .definitions
                .iter()
                .any(|tool| tool.name.as_str() == Some("trusted_echo")),
            launched
        );
        match reason {
            Some(reason) => assert!(
                composed.extension_diagnostics.iter().any(|diagnostic| {
                    diagnostic.fail_closed == Some(true)
                        && diagnostic.message.to_utf8().unwrap().contains("trusted")
                        && diagnostic.message.to_utf8().unwrap().contains(reason)
                }),
                "{:?}",
                composed.extension_diagnostics
            ),
            None => assert!(composed.extension_diagnostics.is_empty()),
        }
        assert_eq!(started(&journal).len(), usize::from(launched));
        drop(services);
        locations.close().unwrap();
        assert!(started(&journal).into_iter().all(|pid| !alive(pid)));
        let _ = std::fs::remove_file(&journal);
    }
}

#[test]
fn location_reload_and_close_reap_extension_processes() {
    let journal = extension_journal();
    let f = fixture("{}", &extension_configuration(&journal, "[]"));
    let locations = f.locations();
    let services = f.services(&locations);
    let info = services.info.clone();
    let first = started(&journal);
    assert_eq!(first.len(), 1);
    assert!(alive(first[0]));
    drop(services);
    locations.reload(&info).unwrap();
    locations.evict_idle(Instant::now()).unwrap();
    let both = started(&journal);
    assert_eq!(both.len(), 2, "reload starts a fresh generation");
    assert!(
        !alive(both[0]),
        "the replaced generation's process must be reaped"
    );
    assert!(alive(both[1]));
    locations.close().unwrap();
    assert!(!alive(both[1]), "Location close must reap the process");
    let _ = std::fs::remove_file(&journal);
}

#[test]
fn idle_skill_tool_generation_is_not_in_use_and_is_released_after_replacement() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let services = f.services(&locations);
    let composed = services.production.as_ref().unwrap();
    assert!(
        composed
            .tools
            .materialize(&[])
            .definitions
            .iter()
            .any(|tool| tool.name.as_str() == Some("skill"))
    );
    assert!(!composed.in_use());
    let mcp = Arc::downgrade(&composed.mcp);
    let info = services.info.clone();
    drop(services);
    locations.reload(&info).unwrap();
    locations.evict_idle(Instant::now()).unwrap();
    assert!(mcp.upgrade().is_some());
    assert!(!f.services(&locations).production.as_ref().unwrap().in_use());
    locations.close().unwrap();
    assert!(mcp.upgrade().is_none());
}

#[test]
fn external_mcp_holder_keeps_one_location_generation_until_released() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let services = f.services(&locations);
    let composed = services.production.as_ref().unwrap();
    let holder = composed.mcp.clone();
    assert!(composed.in_use());
    drop(holder);
    assert!(!composed.in_use());
    let holder = composed.mcp.clone();
    let mcp = Arc::downgrade(&holder);
    let info = services.info.clone();
    drop(services);
    locations.reload(&info).unwrap();
    locations.evict_idle(Instant::now()).unwrap();
    assert!(mcp.upgrade().is_some());
    drop(holder);
    locations.evict_idle(Instant::now()).unwrap();
    assert!(mcp.upgrade().is_some());
    locations.close().unwrap();
    assert!(mcp.upgrade().is_none());
}

#[test]
fn lazy_meeting_attachment_does_not_pin_mcp_holder_or_block_location_eviction() {
    let normal = ycoding_core::exec::governor::RetirementPolicy::NORMAL;
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let services = f.services(&locations);
    let composed = services.production.as_ref().unwrap();
    assert!(composed.meeting.is_some());
    assert!(!composed.in_use());
    let holder = composed.mcp.clone();
    assert!(composed.in_use());
    drop(holder);
    assert!(!composed.in_use());
    let mcp = Arc::downgrade(&composed.mcp);
    drop(services);
    assert_eq!(
        locations
            .evict_idle_with_policy(Instant::now() + Duration::from_secs(121), normal)
            .unwrap(),
        1
    );
    assert!(mcp.upgrade().is_none());
    locations.close().unwrap();
}

#[test]
fn panicking_with_unclosed_locations_unwinds_without_aborting() {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let f = fixture("{}", "{}");
        let locations = f.locations();
        let _services = f.services(&locations);
        panic!("synthetic unwind");
    }));
    assert!(outcome.is_err());
}

#[test]
fn configured_mcp_tools_register_through_the_location_watcher() {
    let state = extension_journal();
    std::fs::write(
        &state,
        format!(
            r#"{{"capabilities":{{"tools":{{"listChanged":true}}}},"responses":{{"tools/list":{{"":{{"tools":[{{"name":"lookup","description":"Lookup","inputSchema":{{"type":"object","properties":{{}}}}}}]}}}}}},"calls":{{}},"log":"{}.log"}}"#,
            state.display()
        ),
    )
    .unwrap();
    let f = fixture(
        "{}",
        &format!(
            r#"{{"mcp":{{"servers":{{"table":{{"type":"local","codemode":false,"command":["python3","{}","{}"]}}}}}}}}"#,
            concat!(env!("CARGO_MANIFEST_DIR"), "/../core/tests/mcp_table.py"),
            state.display()
        ),
    );
    let locations = f.locations();
    let services = f.services(&locations);
    let composed = services.production.as_ref().unwrap();
    let agents = services.agents.snapshot();
    let permissions = &agents.default().unwrap().permissions;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !composed
        .tools
        .materialize(permissions)
        .definitions
        .iter()
        .any(|tool| tool.name.as_str() == Some("table_lookup"))
    {
        assert!(
            Instant::now() < deadline,
            "the MCP watcher never registered the tool"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(services);
    locations.close().unwrap();
    let _ = std::fs::remove_file(&state);
    let _ = std::fs::remove_file(state.with_extension("log"));
}

#[compio::test]
async fn durable_session_deletion_releases_the_shared_browser_admission() {
    let f = fixture("{}", "{}");
    let id = ycoding_core::ycoding_schema::session_id::SessionId::new("ses_one").unwrap();
    f.factory.globals.browser.start(&id).await.unwrap();
    assert_eq!(
        f.factory.globals.admission.current("ses_one"),
        Some(ycoding_core::platform::browser::admission::Mode::Selected)
    );
    f.sessions()
        .remove(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        while f.factory.globals.admission.current("ses_one").is_some() {
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .expect("the process-global lifecycle owner must release deleted Session admission");
    f.factory.globals.close().await.unwrap();
}

type NativeCall = (
    ycoding_core::platform::computer::types::Request,
    see::sync::Receiver<bool>,
    oneshot::Sender<ycoding_core::platform::computer::types::Success>,
);

struct NativeBoundary(async_channel::Sender<NativeCall>);
impl ycoding_core::platform::computer::service::Invoke for NativeBoundary {
    fn invoke<'a>(
        &'a self,
        request: ycoding_core::platform::computer::types::Request,
        signal: see::sync::Receiver<bool>,
    ) -> ycoding_core::platform::computer::Future<
        'a,
        Result<
            ycoding_core::platform::computer::types::Success,
            ycoding_core::platform::computer::types::NativeError,
        >,
    > {
        Box::pin(async move {
            let (send, receive) = oneshot::channel();
            self.0.try_send((request, signal, send)).unwrap();
            Ok(receive.await.unwrap())
        })
    }
}

#[compio::test]
async fn deleting_a_session_retires_only_its_shells_across_generations() {
    use ycoding_core::session::lifecycle::Change;
    use ycoding_core::ycoding_schema::shell::{CreateInput, Status};

    let f = fixture("{}", "{}");
    let locations = f.locations();
    let held = f.services(&locations);
    let platform = &held.production.as_ref().unwrap().platform;
    let shell = &platform.shell;
    let start = async |owner: &str| {
        let command = if cfg!(windows) {
            "ping -n 30 127.0.0.1"
        } else {
            "sleep 30"
        };
        let input = CreateInput::decode(&parse_json(&format!(
            r#"{{"command":"{command}","timeout":60000,"metadata":{{"sessionID":"{owner}","toolCallID":"call_{owner}"}}}}"#
        )).unwrap()).unwrap();
        let mut prepared = shell
            .prepare_with_execution(input, &platform.config, autonomy::ExecutionMode::FullAccess)
            .unwrap();
        shell.create(&mut prepared).await.unwrap().id
    };
    let id = session::Id::new("ses_one").unwrap();
    let own = start("ses_one").await;
    let other = start("ses_one_more").await;
    let ended = shell.wait(&own);
    #[cfg(unix)]
    let terminal = {
        let input = ycoding_core::ycoding_schema::pty::CreateInput::decode(
            &parse_json(&format!(
                r#"{{"sessionID":"ses_one","command":"/bin/sh","args":["-c","read x"],"cwd":"{}","maxRuntimeSeconds":60}}"#,
                f.directory().display()
            )).unwrap(),
        ).unwrap();
        platform
            .pty
            .create(input, Some(&platform.config))
            .await
            .unwrap()
            .id
    };
    locations.reload(&held.info).unwrap();
    let _current = f.services(&locations);
    let sessions = f.sessions();
    for action in [
        Change::Archive,
        Change::Unarchive,
        Change::RemoveFromWorkspace,
    ] {
        sessions.change(&id, action).await.unwrap();
        f.factory.globals.flush_controls().await.unwrap();
        assert_eq!(shell.get(&own).await.unwrap().status, Status::Running);
        #[cfg(unix)]
        assert_eq!(
            platform.pty.get(&terminal, &id).unwrap().status,
            ycoding_core::ycoding_schema::pty::Status::Running
        );
    }
    assert_eq!(
        sessions.remove(&id).await.unwrap().as_slice(),
        std::slice::from_ref(&id)
    );
    f.factory.globals.flush_controls().await.unwrap();
    let result = ycoding_core::exec::timeout(Duration::from_secs(5), ended).await;
    let kept = shell.get(&other).await.unwrap().status;
    shell.remove(&other).await.unwrap();
    if result.is_err() {
        shell.remove(&own).await.unwrap();
    }
    assert_eq!(kept, Status::Running);
    assert_eq!(
        result
            .expect("deleted Session left a shell running")
            .unwrap()
            .status,
        Status::Killed
    );
    assert_eq!(
        shell.get(&own).await.unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    #[cfg(unix)]
    assert!(platform.pty.list(&id).unwrap().is_empty());
    locations.close().unwrap();
    f.factory.globals.close().await.unwrap();
}

#[compio::test]
async fn ownership_end_cancels_held_generation_requests_and_native_work_without_late_effects() {
    use ycoding_core::platform::computer::{
        service::Coordinator,
        types::{Owner, Request, Success, Target},
    };
    use ycoding_core::ycoding_schema::{guardrail, permission};
    for cause in ["move", "archive", "delete", "agent", "evict"] {
        let mut f = fixture(
            r#"{"guardrails":{"decide_reviews":false}}"#,
            r#"{"agents":{"god":{"permissions":[{"action":"pending","resource":"*","effect":"ask"}]},"other":{"description":"Other agent"}}}"#,
        );
        let (native, calls) = async_channel::unbounded();
        let feed = f.feed.clone();
        let client = f.client();
        Arc::get_mut(&mut Arc::get_mut(&mut f.factory).unwrap().globals)
            .unwrap()
            .replace_computer(
                &client,
                Coordinator::new(Arc::new(NativeBoundary(native)), "darwin"),
                feed,
            )
            .await
            .unwrap();
        let mut foreign = catalog_fixture::record("ses_foreign");
        foreign.directory = f.directory().to_str().unwrap().into();
        f.store
            .submit(move |tx| SessionTable::insert(tx, &foreign))
            .unwrap()
            .await
            .unwrap();
        let locations = f.locations();
        let held = f.services(&locations);
        let id = session::Id::new("ses_one").unwrap();
        let requested = permission::Request::decode(&parse_json(r#"{"id":"per_pending","sessionID":"ses_one","action":"pending","resources":["asset"],"save":["asset"]}"#).unwrap()).unwrap();
        let mut permission = held
            .permissions
            .ask(requested.clone(), Some("god".into()))
            .unwrap()
            .wait
            .unwrap();
        let question = question::Request::decode(&parse_json(r#"{"id":"que_pending","sessionID":"ses_one","questions":[{"question":"Continue?","header":"Choose","options":[{"label":"Yes","description":"Continue"}]}]}"#).unwrap()).unwrap();
        let Admission::Pending(mut answer) = held.questions.ask(question.clone()).unwrap() else {
            panic!()
        };
        let form = form::Info::decode(&parse_json(r#"{"id":"frm_pending","sessionID":"ses_one","title":"Choose","fields":[{"key":"name","type":"string","required":true}]}"#).unwrap()).unwrap();
        let mut formed = held.forms.ask(form.clone()).unwrap();
        let foreign_form = form::Info::decode(&parse_json(r#"{"id":"frm_foreign","sessionID":"ses_foreign","title":"Other Session","fields":[{"key":"name","type":"string","required":true}]}"#).unwrap()).unwrap();
        held.forms.create(foreign_form.clone()).unwrap();
        let review = held
            .guardrails
            .assert(Input {
                session_id: id.clone(),
                action: "shell".into(),
                resources: vec!["git reset --hard".into()],
                metadata: None,
                skip_review: false,
                holder: None,
                source: None,
            })
            .unwrap();
        let request = review.request.unwrap();
        assert_eq!(request.rule_ids, vec!["destructive-git".into()]);
        let review_id = request.id;
        let mut reviewed = review.wait.unwrap();
        let computer = held.production.as_ref().unwrap().computer.clone();
        let target = Target::Desktop {
            bundle_id: "com.example.fixture".into(),
            pid: 101,
            window_id: 202,
        };
        let native_request = Request::inspect(
            Owner {
                session_id: "ses_one".into(),
                call_id: "held-native".into(),
            },
            target.clone(),
        )
        .unwrap();
        let executing = ycoding_core::exec::spawn({
            let computer = computer.clone();
            async move { computer.execute(native_request).await }
        });
        let (native_request, mut cancelled, late) =
            ycoding_core::exec::timeout(Duration::from_secs(5), calls.recv())
                .await
                .unwrap()
                .unwrap();
        locations.reload(&held.info).unwrap();
        let current = f.services(&locations);
        assert!(Arc::ptr_eq(
            &computer,
            &current.production.as_ref().unwrap().computer
        ));
        assert_eq!(
            locations
                .policy_sets(&current.info)
                .iter()
                .flat_map(|services| services.permissions.for_session(&id))
                .count(),
            1,
            "requests remain addressable in their held generation after reload"
        );
        match cause {
            "move" => {
                f.sessions()
                    .publish(ycoding_core::ycoding_store::session::NewEvent {
                        id: "evt_pending_move".into(),
                        aggregate_id: "ses_one".into(),
                        created: crate::ids::now_millis(),
                        type_: "session.moved.1".into(),
                        data: parse_json(&format!(
                            r#"{{"sessionID":"ses_one","location":{{"directory":"{}"}}}}"#,
                            f.directory().display()
                        ))
                        .unwrap(),
                    })
                    .await
                    .unwrap();
            }
            "archive" => {
                f.sessions()
                    .change(&id, ycoding_core::session::lifecycle::Change::Archive)
                    .await
                    .unwrap();
            }
            "delete" => {
                f.sessions().remove(&id).await.unwrap();
            }
            "agent" => {
                current
                    .production
                    .as_ref()
                    .unwrap()
                    .runner
                    .switch_agent(&id, &"other".into())
                    .await
                    .unwrap();
            }
            "evict" => {
                let evicting = locations.clone();
                let directory = held.info.directory.as_lossless().clone();
                ycoding_core::exec::spawn_blocking(move || evicting.evict(&directory, None))
                    .await
                    .unwrap()
                    .unwrap();
            }
            _ => unreachable!(),
        }
        let waited = ycoding_core::exec::timeout(
            Duration::from_secs(5),
            cancelled.wait_for(|cancelled| *cancelled),
        )
        .await
        .unwrap()
        .is_ok();
        assert!(waited || *cancelled.borrow_and_update());
        if cause == "archive" {
            assert!(
                f.sessions()
                    .get(&id)
                    .unwrap()
                    .unwrap()
                    .time
                    .archived
                    .is_some()
            );
            assert!(
                held.permissions
                    .for_session(&id)
                    .iter()
                    .any(|pending| pending.id == requested.id)
            );
            assert!(
                held.questions
                    .list()
                    .iter()
                    .any(|pending| pending.id == question.id)
            );
            assert_eq!(held.forms.state(&form.id).unwrap(), form::State::Pending);
            assert!(
                held.guardrails
                    .for_session(&id)
                    .unwrap()
                    .iter()
                    .any(|pending| pending.id == review_id)
            );
            assert!(futures_util::poll!(&mut permission).is_pending());
            assert!(futures_util::poll!(&mut answer).is_pending());
            assert!(futures_util::poll!(&mut formed).is_pending());
            assert!(futures_util::poll!(&mut reviewed).is_pending());
            locations.release_controls(&id).await.unwrap();
        }
        assert!(
            ycoding_core::exec::timeout(Duration::from_secs(5), permission)
                .await
                .expect(cause)
                .unwrap()
                .is_err(),
            "{cause}"
        );
        assert!(
            ycoding_core::exec::timeout(Duration::from_secs(5), answer)
                .await
                .unwrap()
                .unwrap()
                .is_err(),
            "{cause}"
        );
        assert_eq!(
            ycoding_core::exec::timeout(Duration::from_secs(5), formed)
                .await
                .unwrap()
                .unwrap(),
            form::State::Cancelled,
            "{cause}"
        );
        assert!(
            ycoding_core::exec::timeout(Duration::from_secs(5), reviewed)
                .await
                .unwrap()
                .unwrap()
                .is_err(),
            "{cause}"
        );
        assert!(
            held.permissions
                .reply(&requested.id, permission::Reply("always".into()), None)
                .is_err()
        );
        assert!(
            held.saved.list(None).unwrap().is_empty(),
            "cancelled approvals cannot persist a late grant"
        );
        assert!(
            held.questions
                .reply(&question.id, vec![vec!["Yes".into()]])
                .is_err()
        );
        assert!(
            held.forms
                .reply(
                    &form.id,
                    form::Answer::decode(&parse_json(r#"{"name":"late"}"#).unwrap()).unwrap()
                )
                .is_err()
        );
        assert!(
            held.guardrails
                .reply(&id, &review_id, guardrail::Reply::Once)
                .is_err()
        );
        assert_eq!(
            held.forms.state(&foreign_form.id).unwrap(),
            if cause == "evict" {
                form::State::Cancelled
            } else {
                form::State::Pending
            },
            "cancellation must preserve another Session unless its Location ends"
        );
        let other = Request::inspect(
            Owner {
                session_id: "ses_foreign".into(),
                call_id: "foreign-native".into(),
            },
            target,
        )
        .unwrap();
        assert!(
            computer.execute(other.clone()).await.is_err(),
            "native target stays locked until physical settlement"
        );
        late.send(Success {
            action: native_request.operation,
            revision: "late".into(),
            detail: Default::default(),
        })
        .unwrap();
        assert!(
            executing.await.unwrap().is_err(),
            "a cancelled native success cannot revive the claim"
        );
        let other = ycoding_core::exec::spawn({
            let computer = computer.clone();
            async move { computer.execute(other).await }
        });
        let (request, _, settled) = calls.recv().await.unwrap();
        settled
            .send(Success {
                action: request.operation,
                revision: "fresh".into(),
                detail: Default::default(),
            })
            .unwrap();
        assert!(other.await.unwrap().is_ok());
        locations.close().unwrap();
        f.factory.globals.close().await.unwrap();
    }
}

#[compio::test]
async fn control_lifecycle_keeps_processing_after_release_failure_and_reports_it_on_close() {
    let f = fixture("{}", "{}");
    let (send, received) = async_channel::unbounded();
    let owner = controls::Owner::start(
        &f.client(),
        f.feed.clone(),
        Arc::new(|_| {}),
        Arc::new(move |session, lifecycle| {
            send.try_send((session, lifecycle)).unwrap();
            Box::pin(async move {
                if matches!(
                    lifecycle,
                    ycoding_core::platform::browser::service::Lifecycle::Moved
                ) {
                    return Err(unavailable("test control release"));
                }
                Ok(())
            })
        }),
    )
    .unwrap();
    let store = f.sessions();
    for (index, kind, data) in [
        (
            0,
            "session.moved.1",
            format!(
                r#"{{"sessionID":"ses_one","location":{{"directory":"{}"}}}}"#,
                f.directory().display()
            ),
        ),
        (1, "session.archived.2", r#"{"sessionID":"ses_one"}"#.into()),
    ] {
        store
            .publish(ycoding_core::ycoding_store::session::NewEvent {
                id: format!("evt_control_{index}").into(),
                aggregate_id: "ses_one".into(),
                created: crate::ids::now_millis(),
                type_: kind.into(),
                data: parse_json(&data).unwrap(),
            })
            .await
            .unwrap();
    }
    store
        .remove(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    for kind in ["Moved", "Archived", "Deleted"] {
        let (session, lifecycle) =
            ycoding_core::exec::timeout(Duration::from_secs(5), received.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(session.as_lossless().as_str(), Some("ses_one"));
        assert_eq!(format!("{lifecycle:?}"), kind);
    }
    assert!(
        matches!(owner.close().await, Err(Failure::Unavailable(message)) if message == "test control release unavailable")
    );
}

fn description(services: &LocationServices) -> Option<String> {
    services
        .agents
        .snapshot()
        .get(&"god".into())
        .and_then(|agent| agent.description.as_ref())
        .and_then(|description| description.to_utf8().ok())
}

#[compio::test]
async fn legacy_plugin_edits_do_not_wake_the_location_configuration_watcher() {
    let f = fixture("{}", "{}");
    let project_config = f.directory().join(".ycoding");
    let mut legacy = Vec::new();
    for root in [&f.roots.config, &project_config] {
        for name in ["plugin", "plugins"] {
            let directory = root.join(name);
            std::fs::create_dir_all(&directory).unwrap();
            let file = directory.join("legacy.ts");
            std::fs::write(&file, "export default {}\n").unwrap();
            legacy.push(file);
        }
    }
    let locations = f.locations();
    let held = f.services(&locations);
    let generation = held.production.as_ref().unwrap().generation;
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let changed = f
        .feed
        .subscribe_types(
            ycoding_core::event_feed::Scope::Global,
            &["config.updated"],
            {
                let notify = notify.clone();
                move || notify.wake()
            },
        )
        .unwrap();
    for path in legacy {
        std::fs::write(path, "throw new Error('retired plugin')\n").unwrap();
    }
    let unexpected = ycoding_core::exec::timeout(Duration::from_secs(2), notify.wait()).await;
    assert!(
        unexpected.is_err(),
        "legacy files triggered a configuration rebuild"
    );
    assert!(changed.next().unwrap().is_none());
    assert_eq!(
        f.services(&locations)
            .production
            .as_ref()
            .unwrap()
            .generation,
        generation
    );

    std::fs::write(
        project_config.join("ycoding.json"),
        r#"{"agents":{"god":{"description":"native configuration"}}}"#,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(10), notify.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(changed.next().unwrap().is_some());
    let current = f.services(&locations);
    assert_ne!(current.production.as_ref().unwrap().generation, generation);
    assert_eq!(
        description(&current).as_deref(),
        Some("native configuration")
    );
    drop((held, current));
    locations.close().unwrap();
    assert_eq!(f.factory.globals.watcher.active_count().unwrap(), 0);
}

fn next_generation(f: &Fixture, locations: &Locations, after: u64) -> Arc<LocationServices> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let current = f.services(locations);
        if current.production.as_ref().unwrap().generation != after {
            return current;
        }
        drop(current);
        assert!(
            Instant::now() < deadline,
            "configuration change was not reloaded"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[compio::test]
async fn delayed_control_release_does_not_interrupt_the_next_execution() {
    use ycoding_core::{
        platform::browser::service::Lifecycle,
        session::run_coordinator::{
            Cancellation, Coordinator, Drain, DrainRequest, InterruptReason, RunFuture,
        },
        ycoding_store::session::NewEvent,
    };

    struct Running(async_channel::Sender<Cancellation>);

    impl Drain for Running {
        fn drain(&self, mut request: DrainRequest) -> RunFuture {
            self.0.try_send(request.cancellation.clone()).unwrap();
            Box::pin(async move {
                request.cancellation.cancelled().await;
                Ok(())
            })
        }
    }

    let f = fixture("{}", "{}");
    let id = session::Id::new("ses_one").unwrap();
    let (started, runs) = async_channel::unbounded();
    let coordinator = Coordinator::new(Arc::new(Running(started)));
    let owner = controls::Owner::start(
        &f.client(),
        f.feed.clone(),
        Arc::new(|_| {}),
        Arc::new({
            let coordinator = coordinator.clone();
            move |id, lifecycle| {
                assert!(matches!(lifecycle, Lifecycle::Moved));
                coordinator
                    .request_interrupt(&id, InterruptReason::User)
                    .unwrap();
                Box::pin(async { Ok(()) })
            }
        }),
    )
    .unwrap();
    let mut stale = Vec::new();
    for (index, kind, data) in [
        (
            0,
            "session.agent.selected.1",
            r#"{"sessionID":"ses_one","agent":"god"}"#.to_string(),
        ),
        (
            1,
            "session.moved.1",
            format!(
                r#"{{"sessionID":"ses_one","location":{{"directory":"{}"}}}}"#,
                f.directory().display()
            ),
        ),
    ] {
        let publish = |suffix: &str| NewEvent {
            id: format!("evt_control_{index}_{suffix}").into(),
            aggregate_id: "ses_one".into(),
            created: crate::ids::now_millis(),
            type_: kind.into(),
            data: parse_json(&data).unwrap(),
        };
        coordinator.request_resume(&id).await.unwrap();
        let before = runs.recv().await.unwrap();
        owner.hold_feed.store(true, Ordering::Release);
        owner.flush().await.unwrap();
        f.sessions().publish(publish("explicit")).await.unwrap();
        ycoding_core::exec::timeout(
            Duration::from_secs(5),
            owner.release(id.clone(), Lifecycle::Moved),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(before.reason(), Some(InterruptReason::User));
        coordinator.await_idle(&id).await;
        coordinator.request_resume(&id).await.unwrap();
        let next = runs.recv().await.unwrap();
        assert!(f.client().drain_observers(Duration::from_secs(5)));
        owner.hold_feed.store(false, Ordering::Release);
        owner.flush().await.unwrap();
        if next.reason().is_some() {
            stale.push(kind);
        }
        f.sessions().publish(publish("direct")).await.unwrap();
        assert!(f.client().drain_observers(Duration::from_secs(5)));
        owner.flush().await.unwrap();
        assert_eq!(next.reason(), Some(InterruptReason::User));
        coordinator.await_idle(&id).await;
    }
    owner.close().await.unwrap();
    coordinator.shutdown().await.unwrap();
    assert!(
        stale.is_empty(),
        "late lifecycle events interrupted the next execution: {stale:?}"
    );
}

#[compio::test]
async fn delayed_control_release_coalesces_commits_through_a_catalog_gap() {
    use ycoding_core::{
        event_feed::Data, platform::browser::service::Lifecycle, ycoding_store::session::NewEvent,
    };
    let f = fixture("{}", "{}");
    let feed = Feed::attach_with(&f.client(), 2, 1);
    let (entered, calls) = async_channel::unbounded();
    let (resume, blocked) = oneshot::channel();
    let blocked = Mutex::new(Some(blocked));
    let owner = controls::Owner::start(
        &f.client(),
        feed.clone(),
        Arc::new(|_| {}),
        Arc::new(move |session, lifecycle| {
            entered.try_send((session, lifecycle)).unwrap();
            let gate = blocked.lock().unwrap().take();
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate.await.unwrap();
                }
                Ok(())
            })
        }),
    )
    .unwrap();
    let id = session::Id::new("ses_one").unwrap();
    let event = |index: usize| NewEvent {
        id: format!("evt_control_gap_{index}").into(),
        aggregate_id: id.as_lossless().clone(),
        created: crate::ids::now_millis(),
        type_: "session.agent.selected.1".into(),
        data: parse_json(r#"{"sessionID":"ses_one","agent":"god"}"#).unwrap(),
    };
    f.sessions().publish(event(0)).await.unwrap();
    assert_eq!(
        ycoding_core::exec::timeout(Duration::from_secs(5), calls.recv())
            .await
            .unwrap()
            .unwrap(),
        (id.clone(), Lifecycle::Moved)
    );
    for index in 1..=8 {
        feed.emit(
            Data::CatalogUpdated(Box::new(ycoding_schema::catalog::Empty)),
            None,
        )
        .unwrap();
        f.sessions().publish(event(index)).await.unwrap();
    }
    f.sessions()
        .change(&id, ycoding_core::session::lifecycle::Change::Archive)
        .await
        .unwrap();
    assert!(calls.try_recv().is_err());
    assert_eq!(feed.subscribers(), 0);
    resume.send(()).unwrap();
    owner.flush().await.unwrap();
    assert_eq!(feed.subscribers(), 1);
    assert_eq!(calls.try_recv().unwrap(), (id.clone(), Lifecycle::Moved));
    assert_eq!(calls.try_recv().unwrap(), (id.clone(), Lifecycle::Archived));
    assert!(calls.try_recv().is_err());
    f.sessions().remove(&id).await.unwrap();
    owner.close().await.unwrap();
    assert_eq!(calls.try_recv().unwrap(), (id, Lifecycle::Deleted));
    assert!(calls.try_recv().is_err());
}

#[compio::test]
async fn durable_and_explicit_control_releases_share_one_serial_owner_and_flush_boundary() {
    let f = fixture("{}", "{}");
    let (entered, calls) = async_channel::unbounded();
    let (resume, blocked) = oneshot::channel();
    let blocked = Arc::new(Mutex::new(Some(blocked)));
    let owner = Arc::new(
        controls::Owner::start(
            &f.client(),
            f.feed.clone(),
            Arc::new(|_| {}),
            Arc::new(move |session, _| {
                let entered = entered.clone();
                let blocked = blocked.lock().unwrap().take();
                Box::pin(async move {
                    entered.try_send(session).unwrap();
                    if let Some(blocked) = blocked {
                        blocked.await.unwrap();
                    }
                    Ok(())
                })
            }),
        )
        .unwrap(),
    );
    let id = session::Id::new("ses_one").unwrap();
    f.sessions()
        .change(&id, ycoding_core::session::lifecycle::Change::Archive)
        .await
        .unwrap();
    assert_eq!(
        ycoding_core::exec::timeout(Duration::from_secs(5), calls.recv())
            .await
            .unwrap(),
        Ok(id.clone())
    );
    let second = ycoding_core::exec::spawn({
        let owner = owner.clone();
        let id = id.clone();
        async move {
            owner
                .release(
                    id,
                    ycoding_core::platform::browser::service::Lifecycle::Moved,
                )
                .await
        }
    });
    assert!(calls.try_recv().is_err());
    resume.send(()).unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(calls.try_recv().unwrap(), id);
    owner.flush().await.unwrap();
    Arc::try_unwrap(owner).ok().unwrap().close().await.unwrap();
}

#[test]
fn configuration_changes_replace_the_location_generation_and_failures_keep_the_current_one() {
    let f = fixture("{}", r#"{"agents":{"god":{"description":"first"}}}"#);
    let locations = f.locations();
    let _ = f.factory.locations.set(locations.downgrade());
    let held = f.services(&locations);
    let first = held.production.as_ref().unwrap().generation;
    assert_eq!(description(&held).as_deref(), Some("first"));
    std::fs::write(
        f.directory().join("ycoding.json"),
        r#"{"agents":{"god":{"description":"second"}}}"#,
    )
    .unwrap();
    let second = next_generation(&f, &locations, first);
    assert_eq!(description(&second).as_deref(), Some("second"));
    assert_eq!(
        description(&held).as_deref(),
        Some("first"),
        "a held lease keeps its generation's snapshot"
    );
    let generation = second.production.as_ref().unwrap().generation;
    drop(second);
    let file = f.directory().join("ycoding.json");
    let edit = |services: &LocationServices| {
        services
            .permissions
            .evaluate_effective(
                &session::Id::new("ses_one").unwrap(),
                Some(&"god".into()),
                &"edit".into(),
                &"asset".into(),
            )
            .unwrap()
    };
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let left_out = next_generation(&f, &locations, generation);
    assert_ne!(description(&left_out).as_deref(), Some("second"));
    assert_eq!(edit(&left_out), Effect::Ask);
    let generation = left_out.production.as_ref().unwrap().generation;
    drop(left_out);
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, r#"{"agents":{"god":{"description":"third"}}}"#).unwrap();
    let third = next_generation(&f, &locations, generation);
    assert_eq!(description(&third).as_deref(), Some("third"));
    assert_eq!(edit(&third), Effect::Allow);
    let generation = third.production.as_ref().unwrap().generation;
    drop(third);
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&file, &file).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let kept = f.services(&locations);
    assert_eq!(kept.production.as_ref().unwrap().generation, generation);
    assert_eq!(description(&kept).as_deref(), Some("third"));
    drop(kept);
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, r#"{"agents":{"god":{"description":"fourth"}}}"#).unwrap();
    let fourth = next_generation(&f, &locations, generation);
    assert_eq!(description(&fourth).as_deref(), Some("fourth"));
    drop((held, fourth));
    locations.close().unwrap();
}

#[compio::test]
async fn reload_preserves_location_process_and_ticket_owners() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let held = f.services(&locations);
    let old = held.production.as_ref().unwrap();
    let terminal = old.platform.pty.create(ycoding_core::ycoding_schema::pty::CreateInput::decode(&parse_json(&format!(r#"{{"sessionID":"ses_one","command":"/bin/sh","args":["-c","printf READY; read x; printf 'PTY:%s' \"$x\""],"cwd":"{}","maxRuntimeSeconds":10}}"#, f.directory().display())).unwrap()).unwrap(), Some(&old.configuration)).await.unwrap();
    let owner = session::Id::new("ses_one").unwrap();
    let mut attachment = old
        .platform
        .pty
        .attach(
            &terminal.id,
            &owner,
            Some(1),
            0,
            ycoding_core::ycoding_schema::pty::Access::Inspect,
            None,
        )
        .unwrap();
    attachment.activate();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        let mut text = String::from_utf8_lossy(&attachment.replay.data).into_owned();
        while !text.contains("READY") {
            let ycoding_core::platform::pty::Delivery::Chunk(chunk) =
                attachment.recv().await.unwrap()
            else {
                panic!("PTY ended before input");
            };
            text.push_str(&String::from_utf8_lossy(&chunk.data));
        }
    })
    .await
    .unwrap();
    let ticket_scope = ycoding_core::platform::pty::ticket::Scope {
        pty_id: terminal.id.clone(),
        session_id: session::Id::new("ses_one").unwrap(),
        access: ycoding_core::ycoding_schema::pty::Access::Inspect,
        generation: 1,
        fence: None,
        directory: Some(f.directory().to_str().unwrap().into()),
        workspace_id: None,
    };
    let ticket = old
        .platform
        .tickets
        .lock()
        .unwrap()
        .issue(ticket_scope.clone())
        .unwrap();
    locations.reload(&held.info).unwrap();
    let fresh = f.services(&locations);
    let current = fresh.production.as_ref().unwrap();
    assert!(
        Arc::ptr_eq(&old.platform.shell, &current.platform.shell),
        "reload must keep running shells"
    );
    assert!(
        Arc::ptr_eq(&old.platform.pty, &current.platform.pty),
        "reload must keep PTYs"
    );
    assert!(Arc::ptr_eq(&old.platform.copies, &current.platform.copies));
    let other = f.directory().join("other");
    std::fs::create_dir(&other).unwrap();
    let other = locations
        .location(&other.to_str().unwrap().into(), None)
        .unwrap();
    assert!(
        !other
            .production
            .as_ref()
            .unwrap()
            .platform
            .tickets
            .lock()
            .unwrap()
            .consume(ticket.ticket.as_str().unwrap(), &ticket_scope)
    );
    assert!(
        other
            .production
            .as_ref()
            .unwrap()
            .platform
            .pty
            .get(&terminal.id, &owner)
            .is_err()
    );
    assert!(
        current
            .platform
            .tickets
            .lock()
            .unwrap()
            .consume(ticket.ticket.as_str().unwrap(), &ticket_scope),
        "a pre-reload ticket belongs to the same Location owner"
    );
    assert!(
        !old.platform
            .tickets
            .lock()
            .unwrap()
            .consume(ticket.ticket.as_str().unwrap(), &ticket_scope),
        "tickets remain one-shot across generations"
    );
    current
        .platform
        .pty
        .write(
            &terminal.id,
            &owner,
            1,
            1,
            ycoding_core::ycoding_schema::pty::Actor::Agent,
            "after-reload\n",
        )
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        let mut text = String::new();
        while !text.contains("PTY:after-reload") {
            let ycoding_core::platform::pty::Delivery::Chunk(chunk) =
                attachment.recv().await.unwrap()
            else {
                panic!("PTY ended without the post-reload input");
            };
            text.push_str(&String::from_utf8_lossy(&chunk.data));
        }
    })
    .await
    .unwrap();
    let exited = current
        .platform
        .pty
        .wait(&terminal.id, &owner)
        .await
        .unwrap();
    assert_eq!(exited.exit_code.unwrap().get(), 0);
    assert!(!Arc::ptr_eq(
        &current.platform.shell,
        &other.production.as_ref().unwrap().platform.shell
    ));
    locations.close().unwrap();
}

fn auto_answer_question(id: &str) -> question::Request {
    question::Request {
        id: question::Id::decode(&JsonValue::String(id.into())).unwrap(),
        session_id: session::Id::new("ses_one").unwrap(),
        questions: vec![question::Info {
            question: "Which?".into(),
            header: "Pick".into(),
            options: vec![question::Option {
                label: "One (Recommended)".into(),
                description: "first".into(),
            }],
            multiple: None,
            custom: None,
        }],
        tool: None,
    }
}

#[compio::test]
async fn only_the_answers_category_answers_questions() {
    let f = fixture("{}", "{}");
    autonomy::Service::new(f.store.client())
        .set_decisions(
            &session::Id::new("ses_one").unwrap(),
            autonomy::DecisionChange::new(
                Some(autonomy::DecisionMode::Auto),
                Some(autonomy::DecisionMode::Auto),
                None,
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let locations = f.locations();
    let services = f.services(&locations);
    let request = auto_answer_question("que_auto_unset");
    let Admission::Pending(wait) = services.questions.ask(request.clone()).unwrap() else {
        panic!("permissions and guardrails modes without the answers mode must not answer")
    };
    services
        .questions
        .reply(&request.id, vec![vec!["One (Recommended)".into()]])
        .unwrap();
    wait.await.unwrap().unwrap();
    autonomy::Service::new(f.store.client())
        .set_decisions(
            &session::Id::new("ses_one").unwrap(),
            autonomy::DecisionChange::new(None, None, Some(autonomy::DecisionMode::Auto)).unwrap(),
        )
        .await
        .unwrap();
    let Admission::Answered(answers) = services
        .questions
        .ask(auto_answer_question("que_auto_session"))
        .unwrap()
    else {
        panic!("the answers mode answers an awake option question")
    };
    assert_eq!(
        answers,
        vec![vec![LosslessString::from("One (Recommended)")]]
    );
}

#[compio::test]
async fn guardrail_settings_compose_with_released_defaults() {
    let defaults = fixture("{}", "{}");
    let directory: LosslessString = defaults.directory().to_str().unwrap().into();
    let prepared = defaults.factory.prepare(&directory).unwrap();
    assert!(prepared.configuration.guardrails.enabled);
    let configured = fixture(r#"{"guardrails":{"max_pending_reviews":3}}"#, "{}");
    let directory: LosslessString = configured.directory().to_str().unwrap().into();
    let prepared = configured.factory.prepare(&directory).unwrap();
    assert!(prepared.configuration.guardrails.enabled);
    assert_eq!(prepared.configuration.guardrails.limits.reviews, 3);
}

fn fake_keep_awake() -> ycoding_core::platform::keep_awake::Service {
    use ycoding_core::platform::process::{Command, Input, Output};
    ycoding_core::platform::keep_awake::Service::with_command(
        true,
        Arc::new(|| {
            let mut command = Command::new("/bin/sleep", ["3600"]);
            command.stdin = Input::Ignore;
            command.stdout = Output::Ignore;
            command.stderr = Output::Ignore;
            command
        }),
    )
}

#[compio::test]
async fn startup_restores_keep_awake_holds_for_sleeping_roots_before_serving() {
    let awake_fixture = fixture("{}", "{}");
    let client = awake_fixture.store.client();
    let awake = fake_keep_awake();
    sleep_holds(&client, awake.clone()).await.unwrap();
    assert_eq!(
        awake.get().defer_hold,
        Some(false),
        "an awake store takes no hold"
    );
    awake.close().await;

    let f = fixture("{}", "{}");
    let client = f.store.client();
    autonomy::Service::new(client.clone())
        .set_defer(&session::Id::new("ses_one").unwrap(), true)
        .await
        .unwrap();
    let awake = fake_keep_awake();
    let restored = sleep_holds(&client, awake.clone()).await.unwrap();
    assert_eq!(
        awake.get().defer_hold,
        Some(true),
        "a durable sleeping root is held again before execution starts"
    );
    restored
        .set_defer(&session::Id::new("ses_one").unwrap(), false)
        .await
        .unwrap();
    assert_eq!(awake.get().defer_hold, Some(false));
    awake.close().await;
}

#[compio::test]
async fn fixture_composition_registers_the_project_tool_and_fails_closed_until_the_runtime_is_bound()
 {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let services = f.services(&locations);
    let tools = &services.production.as_ref().unwrap().tools;
    assert!(
        tools.available(&[]).contains("project"),
        "composition must register the Project tool whether or not the runtime is bound"
    );
    assert!(f.factory.globals.coordination_runtime.get().is_none());
    let settled = tools
        .materialize(&[])
        .invoke(
            "project",
            parse_json(r#"{"action":"list"}"#).unwrap(),
            Context::new("ses_one", "god", "msg_project", "call_project").unwrap(),
        )
        .await;
    assert!(
        !matches!(&settled, Ok(settlement) if settlement.error.is_none()),
        "{settled:?}"
    );
    drop(services);
    locations.close().unwrap();
}

#[cfg(target_os = "macos")]
mod shell_retry {
    use super::*;
    use ycoding_core::ycoding_store::{
        TableSpec,
        resources::{Shell, ShellTable},
    };

    async fn deferred(f: &Fixture, count: usize) -> Arc<Maintenance> {
        let blocker = Shell {
            id: "shl_blocked".into(),
            session_id: None,
            pid: 2_000_000_020,
            process_started: None,
            owner_pid: i64::from(std::process::id()),
            owner_started: "".into(),
            notice_pending: 0,
            time_created: 1,
            time_lost: None,
            start_seq: -1,
        };
        let key = ShellTable::primary_key(&blocker);
        f.store
            .submit(move |tx| {
                ShellTable::insert(tx, &blocker)?;
                for index in 0..count {
                    ShellTable::insert(
                        tx,
                        &Shell {
                            id: format!("shl_deferred_{index}").into(),
                            owner_pid: 2_000_000_021,
                            owner_started: "former".into(),
                            ..blocker.clone()
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let report = ledger::Ledger::new(f.client())
            .reconcile(Duration::ZERO)
            .await
            .unwrap();
        assert!(report.needs_retry());
        f.store
            .submit(move |tx| tx.delete::<ShellTable>(&key))
            .unwrap()
            .await
            .unwrap();
        let maintenance = Maintenance::new(&f.factory);
        *maintenance.shell_recovery.lock().unwrap() = Some(report);
        maintenance
    }

    fn remaining(f: &Fixture) -> usize {
        use std::ops::Bound;
        f.store
            .snapshot()
            .unwrap()
            .scan::<ShellTable>(Bound::Unbounded, Bound::Unbounded, 130)
            .unwrap()
            .len()
    }

    #[compio::test]
    async fn review_recovery_retries_unchanged_shells_after_snapshot_overload() {
        struct RetryLog(async_channel::Sender<()>);
        impl std::io::Write for RetryLog {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if String::from_utf8_lossy(bytes).contains("shell ledger retry") {
                    let _ = self.0.try_send(());
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let f = fixture("{}", "{}");
        let maintenance = deferred(&f, 1).await;
        let (failed, failure) = async_channel::bounded(1);
        let _logs = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || RetryLog(failed.clone()))
                .finish(),
        );
        let (settled, done) = async_channel::bounded(1);
        let _observation = f.store.observe_projections(move |tables, _, _, _| {
            if tables.contains(&ShellTable::NAME) {
                let _ = settled.try_send(());
            }
            true
        });
        maintenance
            .spawn(
                f.sessions(),
                f.locations(),
                f.factory.clone(),
                Arc::new(runner::WallClock),
                Arc::new(Vec::new),
            )
            .unwrap();
        let pins = std::iter::repeat_with(|| f.store.transcript_snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        ycoding_core::exec::timeout(Duration::from_secs(5), failure.recv())
            .await
            .expect("first retry did not encounter snapshot pressure")
            .unwrap();
        drop(pins);
        let recovered = ycoding_core::exec::timeout(Duration::from_secs(5), done.recv()).await;
        maintenance.stop().await.unwrap();
        assert!(
            matches!(recovered, Ok(Ok(()))),
            "snapshot overload abandoned the deferred shell"
        );
        assert_eq!(remaining(&f), 0);
    }

    #[compio::test]
    async fn review_recovery_shutdown_interrupts_shell_receipt_wait_before_next_batch() {
        let f = fixture("{}", "{}");
        let maintenance = deferred(&f, 129).await;
        let (started, first) = async_channel::bounded(1);
        let (release, gate) = std::sync::mpsc::channel();
        let gate = Mutex::new(gate);
        let _observation = f.store.observe_projections(move |tables, _, _, _| {
            if !tables.contains(&ShellTable::NAME) {
                return true;
            }
            let _ = started.try_send(());
            let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(10));
            false
        });
        maintenance
            .spawn(
                f.sessions(),
                f.locations(),
                f.factory.clone(),
                Arc::new(runner::WallClock),
                Arc::new(Vec::new),
            )
            .unwrap();
        ycoding_core::exec::timeout(Duration::from_secs(5), first.recv())
            .await
            .unwrap()
            .unwrap();
        let stopped = ycoding_core::exec::timeout(Duration::from_secs(1), maintenance.stop()).await;
        release.send(()).unwrap();
        maintenance.stop().await.unwrap();
        f.store.submit(|_| Ok(())).unwrap().await.unwrap();
        assert!(
            matches!(stopped, Ok(Ok(()))),
            "shutdown waited on the outstanding shell receipt"
        );
        assert_eq!(remaining(&f), 1, "shutdown allowed a second shell batch");
    }
}

#[test]
fn control_worker_leaves_composition_and_joins_from_the_owner_runtime() {
    use ycoding_core::{exec::CorePool, platform::browser::service::Lifecycle};
    if !isolated_startup("control_worker_leaves_composition_and_joins_from_the_owner_runtime") {
        return;
    }
    let fixture = fixture("{}", "{}");
    let pool = CorePool::new(2).unwrap();
    CorePool::install_global(pool.clone());
    let (send, received) = async_channel::bounded(1);
    let client = fixture.client();
    let feed = fixture.feed.clone();
    let owner = fixture
        .factory
        .globals
        .composition
        .run(async {
            controls::Owner::start(
                &client,
                feed,
                Arc::new(|_| {}),
                Arc::new(move |_, _| {
                    send.try_send(CorePool::current_core_id()).unwrap();
                    Box::pin(async { Ok(()) })
                }),
            )
        })
        .unwrap();
    let runtime = compio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        owner
            .release(session::Id::new("ses_one").unwrap(), Lifecycle::Moved)
            .await
            .unwrap();
        ycoding_core::exec::timeout(Duration::from_secs(5), owner.close())
            .await
            .unwrap()
            .unwrap();
    });
    CorePool::clear_global();
    pool.shutdown();
    assert!(
        received.try_recv().unwrap().is_some(),
        "control worker remained on the composition runtime"
    );
}

fn isolated_startup(name: &str) -> bool {
    const CHILD: &str = "YCODING_PRODUCTION_STARTUP_TEST";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return true;
    }
    let path = format!("{}::{name}", module_path!());
    let test = path.split_once("::").unwrap().1;
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, name)
        .output()
        .unwrap();
    assert!(
        result.status.success()
            && String::from_utf8_lossy(&result.stdout).contains("running 1 test"),
        "isolated startup failed:\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    false
}

#[test]
#[cfg(unix)]
fn startup_recovery_keeps_unverifiable_shell_claims_and_serves_independent_sessions() {
    use ycoding_core::ycoding_store::{
        TableSpec,
        resources::{Shell, ShellTable},
    };

    if !isolated_startup(
        "startup_recovery_keeps_unverifiable_shell_claims_and_serves_independent_sessions",
    ) {
        return;
    }
    let runtime = compio::runtime::Runtime::new().unwrap();
    let _engine = runtime.block_on(ANALYTICS_ENGINE.lock());
    let f = fixture("{}", "{}");
    let client = f.store.client();
    let shell = Shell {
        id: "shl_unverifiable".into(),
        session_id: Some("ses_unverifiable".into()),
        pid: 2_000_000_020,
        process_started: Some("leader".into()),
        owner_pid: i64::from(std::process::id()),
        owner_started: "".into(),
        notice_pending: 1,
        time_created: 1,
        time_lost: None,
        start_seq: -1,
    };
    let pending = shell.clone();
    client
        .submit(move |tx| {
            let mut session = catalog_fixture::record("ses_unverifiable");
            session.time_updated = crate::ids::now_millis();
            SessionTable::insert(tx, &session)?;
            ShellTable::insert(tx, &pending)
        })
        .unwrap()
        .wait()
        .unwrap();
    let result = owner::ProductionOwner::scope(&runtime, |owner| {
        runtime.block_on(async {
            let configuration = f.factory.options.clone();
            let core = Core::production(
                &owner,
                client.clone(),
                Production {
                    analytics: configuration.roots.data.join("analytics"),
                    configuration,
                    catalog: models_dev::Options {
                        source: "https://models.dev".into(),
                        cache: f.roots.cache.join("models.json"),
                        file: None,
                        bundled: Some(parse_json(MODELS).unwrap()),
                        fetch: false,
                        user_agent: "test".into(),
                    },
                    steer: None,
                    ripgrep: "rg".into(),
                    meeting: false,
                },
            )
            .await
            .unwrap();
            for id in ["ses_one", "ses_unverifiable"] {
                let id = session::Id::new(id).unwrap();
                assert!(core.sessions.get(&id).unwrap().is_some());
            }
            assert!(core.execution.active().is_empty());
            let after = client
                .snapshot()
                .unwrap()
                .get::<ShellTable>(&ShellTable::primary_key(&shell))
                .unwrap();
            core.shutdown().await.unwrap();
            assert_eq!(after, Some(shell));
        })
    });
    result.body.unwrap();
    result.cleanup.result().unwrap();
}

#[test]
fn startup_preserves_project_member_whose_location_is_missing() {
    if !isolated_startup("startup_preserves_project_member_whose_location_is_missing") {
        return;
    }
    let runtime = compio::runtime::Runtime::new().unwrap();
    let _engine = runtime.block_on(ANALYTICS_ENGINE.lock());
    let f = fixture("{}", "{}");
    let directory = f.factory.options.directory.join("removed-worktree");
    assert!(!directory.exists());
    let directory = directory.to_str().unwrap().to_owned();
    let mut row = catalog_fixture::record("ses_missing_location");
    row.directory = directory.clone().into();
    f.store
        .submit(move |tx| SessionTable::insert(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
    let member = session::Id::new("ses_missing_location").unwrap();
    let client = f.store.client();
    let project = ycoding_core::coordination::Service::new(client.clone(), f.feed.clone());
    let group = runtime
        .block_on(
            project.create(ycoding_core::ycoding_schema::coordination::CreateInput {
                name: "Retained work".into(),
                master_session_id: session::Id::new("ses_one").unwrap(),
                member_session_ids: vec![member.clone()],
                outcome: None,
            }),
        )
        .unwrap();
    let result = owner::ProductionOwner::scope(&runtime, |owner| {
        runtime.block_on(async {
            let configuration = f.factory.options.clone();
            let core = Core::production(
                &owner,
                client.clone(),
                Production {
                    analytics: configuration.roots.data.join("analytics"),
                    configuration,
                    catalog: models_dev::Options {
                        source: "https://models.dev".into(),
                        cache: f.roots.cache.join("models.json"),
                        file: None,
                        bundled: Some(parse_json(MODELS).unwrap()),
                        fetch: false,
                        user_agent: "test".into(),
                    },
                    steer: None,
                    ripgrep: "rg".into(),
                    meeting: false,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                project.member_of(&member).unwrap().unwrap().group_id,
                group.id
            );
            let session = Service::new(client.clone()).get(&member).unwrap().unwrap();
            assert!(core.locations.session(&member).is_err());
            assert_eq!(
                session.location.directory.as_lossless().as_str(),
                Some(directory.as_str())
            );
            assert!(!std::path::Path::new(&directory).exists());
            core.shutdown().await.unwrap();
        })
    });
    result.body.unwrap();
    result.cleanup.result().unwrap();
}

#[compio::test]
async fn repro_location_compose_with_removed_guardrail_and_provider_keys() {
    let config = r#"{
        "default_agent": "God",
        "skills": ["~/.agents/skills"],
        "compaction": {"context_safety_margin_tokens": 4096, "timeout_seconds": 120, "advisory": {"consider_percent": 80, "strongly_advised_percent": 95}},
        "memory": {"enabled": true, "max_concept_bytes": 65536, "max_bundle_bytes": 8388608, "max_concepts": 1000},
        "harness": {"mode": "adaptive"},
        "efficiency": {
            "openai_responses_continuation": "auto",
            "openai_responses_state": "stored",
            "prompt_cache": {"openai_mode": "auto"},
            "title": "model",
            "helper_models": {
                "title": "openai/gpt-6-luna#none",
                "decision": "openai/gpt-6-luna#medium"
            }
        },
        "image_analyzer": {"enabled": true, "model": "openai/gpt-6-luna#high"},
        "guardrails": {"enabled": true, "decide_reviews": true, "decide_hard_reviews": true, "max_concurrent_shells": 16},
        "plugins": [],
        "providers": {
            "openai": {"models": {"gpt-6-luna": {"limit": {"context": 128000, "output": 8192}}}},
            "anthropic": {"name": "Anthropic", "settings": {"baseURL": "https://example.test"}, "models": {"claude-sonnet-5-5": {"limit": {"context": 200000, "output": 8192}}}},
            "muse": {"models": {"muse-wonder-full-1.0-contributor": {"name": "Muse", "limit": {"context": 128000, "output": 8192}}}}
        },
        "autonomy": {"defaults": {"permissions": "auto", "guardrails": "auto", "answers": "auto"}}
    }"#;
    let f = fixture(config, "{}");
    std::fs::create_dir_all(f.roots.config.join("agents")).unwrap();
    std::fs::write(
        f.roots.config.join("agents/yolo-permission.md"),
        "---\nbuiltin_role: true\nid: yolo-permission\n---\nJudge the supplied state.\n",
    )
    .unwrap();
    let locations = f.locations();
    let directory: LosslessString = f.directory().to_str().unwrap().into();
    let services = locations.location(&directory, None).unwrap();
    assert!(services.production.is_some());
    assert!(
        services
            .agents
            .snapshot()
            .get(&"yolo-permission".into())
            .is_none(),
        "removed builtin_role agent file must not leak into active agents"
    );
}

#[cfg(unix)]
#[compio::test]
async fn codex_quota_command_comes_only_from_global_config() {
    let command =
        r#"{"provider_usage":{"codex_app_server":{"command":"/usr/bin/false","timeout_ms":200}}}"#;
    for (global, project, expected) in [("{}", command, false), (command, "{}", true)] {
        let f = fixture(global, project);
        let quota = &f.factory.globals.claude.quota;
        assert!(quota.auxiliary_errors().unwrap().is_empty());
        quota
            .list(
                &[ycoding_core::ycoding_schema::provider::Id("openai".into())],
                true,
                100,
            )
            .await;
        assert_eq!(
            quota
                .auxiliary_errors()
                .unwrap()
                .contains_key("codex-app-server"),
            expected
        );
        quota.shutdown().await.unwrap();
    }
}

#[test]
fn settled_history_overflow_wakes_one_reconciliation() {
    let mut deadlines = Deadlines::default();
    for n in 0..4096 {
        assert!(schedule_settled(
            &mut deadlines,
            10,
            session::Id::new(format!("ses_{n}")).unwrap()
        ));
    }
    assert!(
        schedule_settled(&mut deadlines, 11, session::Id::new("ses_gap").unwrap()),
        "missing reconciliation wake"
    );
    assert!(!schedule_settled(
        &mut deadlines,
        11,
        session::Id::new("ses_gap_2").unwrap()
    ));
    assert_eq!(deadlines.len(), 4096);
}

#[test]
fn settled_history_deadlines_coalesce_by_owner_and_bound_the_fast_path() {
    let mut deadlines = Deadlines::default();
    let owner = session::Id::new("ses_settled").unwrap();
    for created in 0..10_000 {
        schedule_settled(&mut deadlines, created, owner.clone());
    }
    assert_eq!(deadlines.len(), 1);
    assert_eq!(
        deadlines.first().unwrap().0,
        9_999 + history_pruning::SETTLE_GRACE_MS
    );
    for n in 0..5_000 {
        schedule_settled(
            &mut deadlines,
            n,
            session::Id::new(format!("ses_owner_{n}")).unwrap(),
        );
    }
    assert!(deadlines.len() <= 4_096);
}

struct NotificationExecution {
    fail_wakes: AtomicUsize,
    wakes: async_channel::Sender<(session::Id, bool)>,
}

impl orchestration::Execution for NotificationExecution {
    fn wake(&self, id: &session::Id) -> run_coordinator::Outcome {
        let overloaded = self
            .fail_wakes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok();
        let _ = self.wakes.try_send((id.clone(), !overloaded));
        if overloaded {
            return Err(run_coordinator::Error::Overloaded);
        }
        Ok(())
    }

    fn resume(&self, _: &session::Id) -> run_coordinator::RunFuture {
        Box::pin(async { Ok(()) })
    }

    fn interrupt(&self, _: &session::Id) -> run_coordinator::RunFuture {
        Box::pin(async { Ok(()) })
    }
}

async fn seed_subagent_task(f: &Fixture, child_id: &str, state: &str, notification: Option<&str>) {
    let directory = f.directory().to_str().unwrap().to_owned();
    let child_id: LosslessString = child_id.into();
    let state: LosslessString = state.into();
    let notification: Option<LosslessString> = notification.map(Into::into);
    let now = crate::ids::now_millis();
    f.client()
        .submit(move |tx| {
            let mut child = catalog_fixture::record(child_id.as_str().unwrap());
            child.parent_id = Some("ses_one".into());
            child.directory = directory.into();
            child.time_updated = now;
            SessionTable::insert(tx, &child)?;
            let invocation_id: LosslessString =
                format!("inv_{}", child_id.as_str().unwrap()).into();
            let source = ycoding_schema::tool_invocation::Source::External(
                ycoding_schema::tool_invocation::ExternalSource {
                    invocation_id: invocation_id.clone(),
                },
            );
            let model = ycoding_schema::model::Ref {
                id: "gpt-runtime".into(),
                provider_id: ycoding_schema::provider::Id("openai".into()),
                variant: None,
                profile: None,
            };
            ycoding_core::ycoding_store::session::TaskTable::insert(
                tx,
                &ycoding_core::ycoding_store::session::Task {
                    session_id: child_id.clone(),
                    parent_id: "ses_one".into(),
                    parent_assistant_message_id: None,
                    tool_call_id: None,
                    source: Some(Document::from_domain(&source)?),
                    invocation_id: Some(invocation_id),
                    input_id: format!("msg_input_{}", child_id.as_str().unwrap()).into(),
                    description: "Subagent task".into(),
                    agent: "explore".into(),
                    model: Document::from_domain(&model)?,
                    prompt_digest:
                        "0000000000000000000000000000000000000000000000000000000000000000".into(),
                    background: 1,
                    delivery: "steer".into(),
                    state,
                    progress: None,
                    progress_time: None,
                    question_id: None,
                    question: None,
                    question_data: None,
                    question_time: None,
                    attempt_started: 0,
                    owner_pid: None,
                    owner_started: None,
                    revision: 1,
                    time_created: now,
                    time_updated: now,
                    usage_anchor: None,
                },
            )?;
            if let Some(id) = notification {
                ycoding_core::ycoding_store::session::NotificationTable::insert(
                    tx,
                    &ycoding_core::ycoding_store::session::Notification {
                        id,
                        task_session_id: child_id,
                        parent_id: "ses_one".into(),
                        type_: "completed".into(),
                        revision: 1,
                        excerpt: Some("finished".into()),
                        delivered: 0,
                        time_created: now,
                        time_delivered: None,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

async fn wait_notification_delivered(client: &Client, notification_id: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let id: LosslessString = notification_id.into();
    loop {
        let client = client.clone();
        let id = id.clone();
        let delivered = ycoding_core::exec::spawn_blocking(move || {
            use ycoding_core::ycoding_store::{KeyPart, session::NotificationTable, tuple_key};
            let snapshot = client.snapshot()?;
            Ok::<_, ycoding_core::ycoding_store::Error>(
                snapshot
                    .get::<NotificationTable>(&tuple_key(&[KeyPart::String(&id)]))?
                    .is_some_and(|row| row.delivered == 1),
            )
        })
        .await
        .unwrap()
        .unwrap();
        if delivered {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "notification {notification_id} was not marked delivered before deadline"
        );
        ycoding_core::exec::sleep_local(Duration::from_millis(10)).await;
    }
}

#[compio::test]
async fn notifications_drains_undelivered_rows_on_startup_without_waiting_for_events() {
    let f = fixture("{}", "{}");
    seed_subagent_task(
        &f,
        "ses_child_startup",
        "completed",
        Some("ntf_ses_child_startup_1_completed"),
    )
    .await;
    let locations = f.locations();
    let (wakes_tx, wakes_rx) = async_channel::unbounded();
    let execution = Arc::new(NotificationExecution {
        fail_wakes: AtomicUsize::new(0),
        wakes: wakes_tx,
    });
    let orchestration = orchestration::Service::new(f.sessions(), execution);
    let (reviews, _) = crate::session_review::service(f.sessions());
    let autonomy_service = autonomy::Service::new(f.client());
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let notified = notify.clone();
    let subscriber = f
        .feed
        .subscribe_recovery(&["session.task.updated.1"], move || notified.wake())
        .unwrap();
    let (stop, stopped) = watch::channel(false);
    let task = ycoding_core::exec::spawn_local(notifications(
        stopped,
        f.client(),
        f.feed.clone(),
        subscriber,
        notify,
        autonomy_service.changes(),
        AutonomyConsumers {
            locations: locations.clone(),
            orchestration,
            reviews,
        },
    ));
    let (woken, ok) = ycoding_core::exec::timeout(Duration::from_secs(2), wakes_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(woken, session::Id::new("ses_one").unwrap());
    assert!(ok);
    wait_notification_delivered(
        &f.client(),
        "ntf_ses_child_startup_1_completed",
        Duration::from_secs(2),
    )
    .await;
    let _ = stop.send_replace(true);
    ycoding_core::exec::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    locations.close().unwrap();
}

#[compio::test]
async fn notifications_arms_retry_when_startup_drain_leaves_pending_row() {
    let f = fixture("{}", "{}");
    seed_subagent_task(
        &f,
        "ses_child_retry",
        "completed",
        Some("ntf_ses_child_retry_1_completed"),
    )
    .await;
    let locations = f.locations();
    let (wakes_tx, wakes_rx) = async_channel::unbounded();
    let execution = Arc::new(NotificationExecution {
        fail_wakes: AtomicUsize::new(1),
        wakes: wakes_tx,
    });
    let orchestration = orchestration::Service::new(f.sessions(), execution);
    let (reviews, _) = crate::session_review::service(f.sessions());
    let autonomy_service = autonomy::Service::new(f.client());
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let notified = notify.clone();
    let subscriber = f
        .feed
        .subscribe_recovery(&["session.task.updated.1"], move || notified.wake())
        .unwrap();
    let (stop, stopped) = watch::channel(false);
    let task = ycoding_core::exec::spawn_local(notifications(
        stopped,
        f.client(),
        f.feed.clone(),
        subscriber,
        notify,
        autonomy_service.changes(),
        AutonomyConsumers {
            locations: locations.clone(),
            orchestration,
            reviews,
        },
    ));
    let parent_id = session::Id::new("ses_one").unwrap();
    let (first_id, first_ok) = ycoding_core::exec::timeout(Duration::from_secs(2), wakes_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first_id, parent_id);
    assert!(!first_ok);
    let (second_id, second_ok) =
        ycoding_core::exec::timeout(Duration::from_secs(2), wakes_rx.recv())
            .await
            .unwrap()
            .unwrap();
    assert_eq!(second_id, parent_id);
    assert!(second_ok);
    wait_notification_delivered(
        &f.client(),
        "ntf_ses_child_retry_1_completed",
        Duration::from_secs(2),
    )
    .await;
    let _ = stop.send_replace(true);
    ycoding_core::exec::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    locations.close().unwrap();
}

#[compio::test]
async fn autonomy_notification_does_not_compose_a_cold_location() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let (wakes, _receiver) = async_channel::unbounded();
    let orchestration = orchestration::Service::new(
        f.sessions(),
        Arc::new(NotificationExecution {
            fail_wakes: AtomicUsize::new(0),
            wakes,
        }),
    );
    let (reviews, _) = crate::session_review::service(f.sessions());
    let id = session::Id::new("ses_one").unwrap();
    assert!(f.sessions().get_async(&id).await.unwrap().is_some());
    assert!(locations.current_sets().is_empty());
    reconcile_autonomy(
        &AutonomyConsumers {
            locations: locations.clone(),
            orchestration,
            reviews,
        },
        &id,
    )
    .await;
    assert!(
        locations.current_sets().is_empty(),
        "autonomy activated an idle Location"
    );
    locations.close().unwrap();
}

#[compio::test]
async fn notifications_drains_queued_task_update_after_autonomy_event() {
    let f = fixture("{}", "{}");
    seed_subagent_task(&f, "ses_child_autonomy", "running", None).await;
    let locations = f.locations();
    let (wakes_tx, wakes_rx) = async_channel::unbounded();
    let execution = Arc::new(NotificationExecution {
        fail_wakes: AtomicUsize::new(0),
        wakes: wakes_tx,
    });
    let orchestration = orchestration::Service::new(f.sessions(), execution);
    let (reviews, _) = crate::session_review::service(f.sessions());
    let autonomy_service = autonomy::Service::new(f.client());
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let subscriber = f
        .feed
        .subscribe_recovery(&["session.task.updated.1"], || {})
        .unwrap();
    let mut observed = autonomy_service.changes();
    let (stop, stopped) = watch::channel(false);
    let task = ycoding_core::exec::spawn_local(notifications(
        stopped,
        f.client(),
        f.feed.clone(),
        subscriber,
        notify,
        autonomy_service.changes(),
        AutonomyConsumers {
            locations: locations.clone(),
            orchestration,
            reviews,
        },
    ));
    let parent_id = session::Id::new("ses_one").unwrap();
    autonomy_service
        .set_execution(&parent_id, autonomy::ExecutionMode::FullAccess)
        .await
        .unwrap();
    assert_eq!(
        ycoding_core::exec::timeout(Duration::from_secs(2), observed.next())
            .await
            .unwrap(),
        Some(parent_id.clone())
    );
    assert!(locations.current_sets().is_empty());
    let child_id = session::Id::new("ses_child_autonomy").unwrap();
    f.sessions()
        .publish(ycoding_core::ycoding_store::session::NewEvent {
            id: "evt_task_autonomy_complete_1".into(),
            aggregate_id: child_id.as_lossless().clone(),
            created: crate::ids::now_millis(),
            type_: "session.task.updated.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", &child_id)
                .field(
                    "change",
                    &ycoding_schema::session_orchestration::Change::Completed {
                        excerpt: Some("finished after autonomy".into()),
                    },
                )
                .finish(),
        })
        .await
        .unwrap();
    let client = f.client();
    assert!(
        ycoding_core::exec::spawn_blocking(move || client.drain_observers(Duration::from_secs(2)))
            .await
            .unwrap()
    );
    autonomy_service
        .set_execution(&parent_id, autonomy::ExecutionMode::Sandboxed)
        .await
        .unwrap();
    let (woken, ok) = ycoding_core::exec::timeout(Duration::from_secs(2), wakes_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(woken, parent_id);
    assert!(ok);
    wait_notification_delivered(
        &f.client(),
        "ntf_ses_child_autonomy_2_completed",
        Duration::from_secs(2),
    )
    .await;
    let _ = stop.send_replace(true);
    ycoding_core::exec::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    locations.close().unwrap();
}

#[compio::test]
async fn upgraded_harness_configuration_with_removed_keys_still_boots() {
    let f = fixture(
        r#"{"harness":{"mode":"adaptive","steps":2,"max_concurrency":3,"max_depth":2,"max_tokens":1000,"max_latency_ms":1000,"min_signals":0,"recall_limit":9,"ceiling":{"skills":["a"],"agents":["b"],"plugins":["c"],"scripts":["d"],"max_item_bytes":10,"max_items":2}}}"#,
        "{}",
    );
    let directory = f.factory.options.roots.home.join("project");
    std::fs::create_dir_all(&directory).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&directory)
            .status()
            .unwrap()
            .success()
    );
    let services = f.services(&f.locations());
    assert!(services.production.is_some());
}
