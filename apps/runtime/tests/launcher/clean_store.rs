use super::{launcher, stable_sources, support};
use launcher::{Directory, Runtime};
use prost::Message;
use std::{fs, path::Path, process::Child};
use support::{Client, basic, machine, success};
use ycoding_core::ycoding_store::{Metadata, Options, Store, native};
use ycoding_protocol::v5;

const PASSWORD: &str = "synthetic-clean-store-fixture";

async fn open(directory: &Directory) -> (Runtime, Client) {
    let mut command = directory.command("test-v1", "latest");
    command.env("YCODING_PASSWORD", PASSWORD);
    let runtime = Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = ycoding_core::ycoding_schema::parse_json(&runtime.ready()).unwrap();
    let address = launcher::string(&ready, "url")
        .strip_prefix("http://")
        .unwrap()
        .parse()
        .unwrap();
    let client = Client::open(address, &[("authorization", basic(PASSWORD))])
        .await
        .unwrap();
    (runtime, client)
}

async fn assert_no_sessions(client: &mut Client) {
    let listed: v5::SessionListResult = success(
        client
            .call(
                "session.list",
                machine(),
                v5::SessionListRequest {
                    query: v5::SessionsQuery::default(),
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert!(listed.data.data.items.is_empty());
}

#[compio::test]
async fn startup_reports_readiness_and_recovery_durations_at_info() {
    let directory = Directory::new();
    let (runtime, client) = open(&directory).await;
    stop(runtime, client);
    let log = fs::read_to_string(directory.0.join("data/ycoding/log/ycoding.log")).unwrap();
    for stage in [
        "launch_admission",
        "store_prepare",
        "launch_inputs",
        "store_open",
        "session_index",
        "global_configuration",
        "model_catalog",
        "interrupted_steps",
        "shell_ledger",
        "managed_tasks",
        "project_notification_recovery",
        "project_admitted_inputs",
        "pending_forms",
        "service_composition",
        "listener_publication",
        "maintenance",
        "ready",
    ] {
        let field = format!("stage={stage}");
        assert!(
            log.lines().any(|line| {
                let fields = line.split_ascii_whitespace();
                fields.clone().any(|value| value == "level=INFO")
                    && fields.clone().any(|value| value == field)
                    && fields.clone().any(|value| value.starts_with("rss_status="))
                    && fields
                        .clone()
                        .any(|value| value.starts_with("peak_rss_status="))
                    && (!cfg!(target_os = "macos")
                        || fields
                            .clone()
                            .filter_map(|value| value.strip_prefix("rss_bytes="))
                            .any(|value| value.parse::<u64>().is_ok_and(|rss| rss > 0)))
                    && fields
                        .filter_map(|value| value.strip_prefix("duration_ms="))
                        .any(|value| value.parse::<u64>().is_ok())
            }),
            "missing INFO duration or memory sample for {stage}"
        );
    }
}

#[compio::test]
async fn ready_runtime_serves_session_inventory_before_optional_maintenance() {
    let directory = Directory::new();
    let (runtime, mut client) = open(&directory).await;
    assert_no_sessions(&mut client).await;
    let prompts = directory.0.join("config/ycoding/prompts");
    assert!(prompts.join("project.md").is_file());
    assert!(prompts.join("base.md").is_file());
    stop(runtime, client);
    let log = fs::read_to_string(directory.0.join("data/ycoding/log/ycoding.log")).unwrap();
    let stage = |name| {
        log.lines()
            .position(|line| {
                line.split_ascii_whitespace()
                    .any(|field| field.strip_prefix("stage=") == Some(name))
            })
            .unwrap_or_else(|| panic!("missing {name} stage"))
    };
    let ready = stage("ready");
    assert!(stage("store_prepare") < stage("store_open"));
    assert!(stage("store_open") < ready);
    assert!(stage("store_open") < stage("session_index"));
    assert!(stage("session_index") < stage("listener_publication"));
    assert!(ready < stage("maintenance"));
    assert!(
        !log.lines()
            .take(ready)
            .any(|line| line.contains("location services booted"))
    );
}

#[compio::test]
async fn pending_purge_prepares_local_inputs_during_open_and_keeps_the_same_store() {
    use ycoding_core::ycoding_store::analytics;

    let directory = std::mem::ManuallyDrop::new(Directory::new());
    let target = directory.0.join("data/ycoding/core.redb");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let store = Store::initialize(
        &target,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([37; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| analytics::privacy_changed(tx, Vec::new(), true))
        .unwrap()
        .wait()
        .unwrap();
    let delivery = store
        .snapshot()
        .unwrap()
        .get::<analytics::DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    assert!(delivery.purges.contains(&Vec::new()) && !delivery.valid);
    store.shutdown().unwrap();
    let log = directory.0.join("data/ycoding/log/ycoding.log");
    let cache = directory.0.join("cache/ycoding/models.json");
    for cached in [false, true] {
        if cached {
            fs::write(&cache, "{}").unwrap();
        }
        let offset = fs::metadata(&log).map_or(0, |metadata| metadata.len() as usize);
        let (runtime, mut client) = open(&directory).await;
        assert_no_sessions(&mut client).await;
        stop(runtime, client);
        assert_eq!(native_identity(&target), [37; 16]);
        let text = fs::read_to_string(&log).unwrap();
        let stages = text[offset..]
            .lines()
            .filter(|line| line.contains("message=\"server startup\""))
            .filter_map(|line| {
                line.split_ascii_whitespace()
                    .find_map(|field| field.strip_prefix("stage="))
            })
            .collect::<Vec<_>>();
        let stage = |name: &str| {
            let mut matches = stages
                .iter()
                .enumerate()
                .filter(|(_, value)| **value == name);
            let (index, _) = matches
                .next()
                .unwrap_or_else(|| panic!("missing {name}: {stages:?}"));
            assert!(matches.next().is_none(), "{name} repeated: {stages:?}");
            index
        };
        assert!(stage("store_prepare") < stage("launch_inputs"));
        assert!(stage("launch_inputs") < stage("store_open"));
        assert!(stage("store_open") < stage("global_services"));
        assert!(stage("global_configuration") < stage("global_services"));
        assert!(stage("model_catalog") < stage("ready"));
        assert!(stage("interrupted_steps") < stage("ready"));
        assert!(stage("store_open") < stage("session_index"));
        assert!(stage("session_index") < stage("listener_publication"));
        assert!(stage("listener_publication") < stage("ready"));
        assert!(stage("ready") < stage("maintenance"));
        if cached {
            assert_eq!(fs::read_to_string(&cache).unwrap(), "{}");
            assert!(stage("global_services") < stage("model_catalog"));
        } else {
            assert!(stage("model_catalog") < stage("global_services"));
            assert!(!cache.exists());
        }
    }
}

#[test]
fn unreadable_session_journal_does_not_announce_readiness_or_replace_the_store() {
    use ycoding_core::ycoding_schema::JsonValue;
    use ycoding_core::ycoding_store::{resources, session::Document};

    let directory = Directory::new();
    let target = directory.0.join("data/ycoding/core.redb");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let store = Store::initialize(
        &target,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([38; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            resources::set_kv(
                tx,
                &"proj.v1.meta".into(),
                &Document::new(JsonValue::Null)?,
                1,
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    let output = directory
        .command("test-v1", "latest")
        .env("YCODING_PASSWORD", PASSWORD)
        .args(["serve", "--stdio", "--port", "0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Session index:"));
    assert_eq!(native_identity(&target), [38; 16]);
}

#[compio::test]
async fn legacy_startup_fills_missing_canonical_prompts_without_replacing_customizations() {
    use ycoding_core::ycoding_store::{backup, project, session::SessionTable};

    let directory = Directory::new();
    let config = directory.0.join("config/ycoding");
    let prompts = config.join("prompts");
    fs::create_dir_all(&prompts).unwrap();
    let settings = config.join("ycoding.jsonc");
    let custom = prompts.join("main.md");
    let original_settings = b"{\n  // Retain this comment\n  \"default_agent\": \"god\"\n}\n";
    let custom_prompt = b"Use the synthetic installation's customized role prompt.\n";
    fs::write(&settings, original_settings).unwrap();
    fs::write(&custom, custom_prompt).unwrap();
    let legacy = prompts.join("base.txt");
    let legacy_prompt = b"Use the synthetic installation's provider prompt.\r\n";
    fs::write(&legacy, legacy_prompt).unwrap();

    let target = directory.0.join("data/ycoding/core.redb");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    #[cfg(unix)]
    let existing_directories = {
        use std::os::unix::fs::PermissionsExt;
        let log = target.with_file_name("log");
        fs::create_dir(&log).unwrap();
        let paths = [
            (config.clone(), 0o750),
            (prompts.clone(), 0o750),
            (log, 0o1700),
        ];
        for (path, mode) in &paths {
            fs::set_permissions(path, fs::Permissions::from_mode(*mode)).unwrap();
        }
        paths
    };
    let catalog = native::catalog(native::DatabaseKind::Core);
    let store = Store::initialize(
        &target,
        Options::core(),
        catalog,
        Metadata::new([41; 16], 1),
    )
    .unwrap();
    let placement = directory.0.to_string_lossy().into_owned();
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
                    time_created: 0,
                    time_updated: 0,
                    time_initialized: None,
                    sandboxes: Vec::new(),
                    commands: None,
                },
            )?;
            let mut row = support::record("ses_existing_install");
            row.directory = placement.into();
            row.time_updated = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            SessionTable::insert(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        store.prepare_pruning(0, |_| Ok(u64::MAX)).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    let backup_files = [backup::path(&target), backup::marker(&target)];
    let original_backup = backup_files.each_ref().map(|path| fs::read(path).unwrap());
    let location = directory.0.to_str().unwrap();
    let scope = support::wire::location_scope(location);
    let agents_request = v5::AgentListRequest {
        query: support::wire::query(location, None),
    }
    .encode_to_vec();

    for _ in 0..2 {
        let (runtime, mut client) = open(&directory).await;
        let listed: v5::SessionListResult = success(
            client
                .call(
                    "session.list",
                    machine(),
                    v5::SessionListRequest {
                        query: v5::SessionsQuery::default(),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert_eq!(listed.data.data.items.len(), 1);
        let agents: v5::AgentListResult = success(
            client
                .call("agent.list", scope.clone(), agents_request.clone())
                .await,
        );
        assert!(
            agents
                .data
                .items
                .iter()
                .any(|agent| support::units(&agent.id) == "god")
        );
        stop(runtime, client);
        assert_eq!(fs::read(&settings).unwrap(), original_settings);
        assert_eq!(fs::read(&custom).unwrap(), custom_prompt);
        assert!(prompts.join("project.md").is_file());
        assert!(prompts.join("base.md").is_file());
        assert_eq!(fs::read(&legacy).unwrap(), legacy_prompt);
        assert!(!config.join(".legacy-prompts-v1").exists());
        assert_eq!(native_identity(&target), [41; 16]);
        assert_eq!(
            backup_files.each_ref().map(|path| fs::read(path).unwrap()),
            original_backup
        );
    }

    let missing = prompts.join("project.md");
    let seed = fs::read(&missing).unwrap();
    fs::remove_file(&missing).unwrap();
    let commands = config.join("commands");
    fs::remove_dir(&commands).unwrap();
    let (mut runtime, url, password, instance) = super::service(&directory, "latest");
    let address = url.strip_prefix("http://").unwrap().parse().unwrap();
    let mut client = Client::open(address, &[("authorization", basic(&password))])
        .await
        .unwrap();
    let _: v5::AgentListResult = success(client.call("agent.list", scope, agents_request).await);
    drop(client);
    assert_eq!(
        super::request(
            &url,
            "/api/service/stop",
            Some(&password),
            Some(&format!("{{\"instanceID\":\"{instance}\"}}")),
        )
        .1,
        "{\"accepted\":true}",
    );
    assert!(runtime.wait().success());
    assert_eq!(fs::read(&missing).unwrap(), seed);
    assert_eq!(fs::read(&custom).unwrap(), custom_prompt);
    assert!(commands.is_dir());

    fs::remove_file(&missing).unwrap();
    fs::create_dir(&missing).unwrap();
    let output = directory
        .command("test-v1", "latest")
        .args(["serve", "--stdio", "--port", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("regular file") && diagnostic.contains("project.md"),
        "{diagnostic}"
    );
    assert!(missing.is_dir());
    #[cfg(unix)]
    for (path, mode) in existing_directories {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            mode
        );
    }
}

#[cfg(unix)]
#[test]
fn startup_succeeds_without_logging_to_an_unsafe_legacy_directory() {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt;

    let directory = Directory::new();
    let log = directory.0.join("data/ycoding/log");
    fs::create_dir_all(&log).unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o755)).unwrap();
    let existing = log.join("ycoding.log");
    fs::write(&existing, b"existing log fixture\n").unwrap();
    let config = directory.0.join("config/ycoding");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("ycoding.jsonc"), b"{}\n").unwrap();

    let mut command = directory.command("test-v1", "latest");
    command.env("YCODING_PRINT_LOGS", "1");
    let mut runtime = Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = ycoding_core::ycoding_schema::parse_json(&runtime.ready()).unwrap();
    assert!(launcher::string(&ready, "url").starts_with("http://"));
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    let mut diagnostic = String::new();
    runtime
        .child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut diagnostic)
        .unwrap();
    assert!(
        diagnostic.contains("diagnostic log directory")
            && diagnostic.contains("inaccessible to group and other users"),
        "{diagnostic}"
    );
    assert!(!diagnostic.contains("server startup"));
    assert!(config.join("prompts/project.md").is_file());
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o7777,
        0o755
    );
    assert_eq!(fs::read(&existing).unwrap(), b"existing log fixture\n");
}

fn bun_source(source: &Path) -> Child {
    stable_sources::source_fixture(
        source,
        "wal",
        "prj_legacy",
        "INSERT INTO migration VALUES('20261117061015_review-pinned-indexes',1);
         INSERT INTO session(id,project_id,directory,title,time_created,time_updated)
         VALUES('ses_legacy','prj_legacy','/synthetic','Bun session',unixepoch()*1000,unixepoch()*1000);",
    )
}

fn stop(mut runtime: Runtime, client: Client) {
    drop(client);
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

fn close_bun(mut child: Child) {
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}

fn native_identity(target: &Path) -> [u8; 16] {
    let store = Store::open(
        target,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap();
    let identity = store.metadata().database_identity;
    store.shutdown().unwrap();
    identity
}

#[compio::test]
async fn stable_first_run_keeps_bun_transcripts_and_sidecars_untouched() {
    let directory = Directory::new();
    let source = directory.0.join("data/ycoding/ycoding.db");
    let bun = bun_source(&source);
    let files = [
        source.clone(),
        source.with_file_name("ycoding.db-wal"),
        source.with_file_name("ycoding.db-shm"),
        source.with_file_name("ycoding.db-journal"),
    ];
    fs::write(&files[3], b"synthetic rollback sidecar").unwrap();
    let before = files.each_ref().map(|path| fs::read(path).unwrap());
    let target = source.with_file_name("core.redb");
    let (runtime, mut client) = open(&directory).await;
    assert_no_sessions(&mut client).await;
    stop(runtime, client);
    assert!(target.is_file());
    assert!(!source.with_extension("redb").exists());
    assert_eq!(files.each_ref().map(|path| fs::read(path).unwrap()), before);
    let identity = native_identity(&target);
    let (runtime, mut client) = open(&directory).await;
    assert_no_sessions(&mut client).await;
    stop(runtime, client);
    assert_eq!(native_identity(&target), identity);
    assert_eq!(files.each_ref().map(|path| fs::read(path).unwrap()), before);
    close_bun(bun);
}

#[compio::test]
async fn existing_empty_native_store_ignores_bun_data_added_after_startup() {
    let directory = Directory::new();
    let (runtime, mut client) = open(&directory).await;
    assert_no_sessions(&mut client).await;
    stop(runtime, client);
    let target = directory.0.join("data/ycoding/core.redb");
    let identity = native_identity(&target);
    let source = directory.0.join("data/ycoding/ycoding.db");
    let bun = bun_source(&source);
    let before = fs::read(&source).unwrap();
    let wal = source.with_file_name("ycoding.db-wal");
    let before_wal = fs::read(&wal).unwrap();
    let (runtime, mut client) = open(&directory).await;
    assert_no_sessions(&mut client).await;
    stop(runtime, client);
    assert_eq!(native_identity(&target), identity);
    assert_eq!(fs::read(&source).unwrap(), before);
    assert_eq!(fs::read(&wal).unwrap(), before_wal);
    close_bun(bun);
}

#[compio::test]
async fn stale_bun_import_staging_is_left_untouched() {
    let directory = Directory::new();
    let target = directory.0.join("data/ycoding/core.redb");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    Store::initialize(
        &target,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([9; 16], 1),
    )
    .unwrap()
    .shutdown()
    .unwrap();
    let stages = ["core.redb.bun-import-v1", "ycoding.redb.bun-import-v1"]
        .map(|name| target.with_file_name(name));
    for stage in &stages {
        fs::create_dir_all(stage).unwrap();
        fs::write(stage.join(".owned"), b"ycoding-bun-import-v1\n").unwrap();
        fs::write(stage.join("source.db"), b"unfinished private snapshot").unwrap();
    }
    let before = stages
        .each_ref()
        .map(|stage| [".owned", "source.db"].map(|name| fs::read(stage.join(name)).unwrap()));
    let (runtime, mut client) = open(&directory).await;
    assert_no_sessions(&mut client).await;
    stop(runtime, client);
    assert_eq!(native_identity(&target), [9; 16]);
    assert!(!target.with_file_name("ycoding.redb").exists());
    assert_eq!(
        stages.each_ref().map(|stage| {
            [".owned", "source.db"].map(|name| fs::read(stage.join(name)).unwrap())
        }),
        before
    );
}

#[cfg(unix)]
#[compio::test]
async fn startup_with_settings_links_that_lead_nowhere_is_healthy_names_them_and_leaves_them() {
    use support::{
        units,
        wire::{ask, location_scope, query},
    };

    let directory = Directory::new();
    let config = directory.0.join("config/ycoding");
    let project = directory.0.join("project");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&project).unwrap();
    let links = [
        (config.join("ycoding.json"), config.join("ycoding.json")),
        (config.join("ycoding.jsonc"), config.join("gone.jsonc")),
    ];
    for (link, target) in &links {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    let (runtime, mut client) = open(&directory).await;
    assert_no_sessions(&mut client).await;
    let location = project.to_str().unwrap();
    let diagnostics: v5::ConfigDiagnosticsResult = ask(
        &mut client,
        "config.diagnostics",
        location_scope(location),
        v5::ConfigDiagnosticsRequest {
            query: query(location, None),
        },
    )
    .await;

    for (link, target) in &links {
        let name = link.file_name().unwrap().to_str().unwrap();
        assert!(
            diagnostics
                .data
                .items
                .iter()
                .any(|item| units(&item.path).ends_with(&format!("/{name}"))),
            "{name} is not named"
        );
        assert_eq!(&fs::read_link(link).unwrap(), target, "{name}");
    }
    assert!(!config.join("gone.jsonc").exists());
    stop(runtime, client);
}
