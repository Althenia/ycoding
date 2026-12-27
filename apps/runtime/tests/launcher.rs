#[path = "launcher/clean_store.rs"]
mod clean_store;
#[path = "launcher/config_update.rs"]
mod config_update;
#[path = "launcher/damaged_records.rs"]
mod damaged_records;
#[path = "../../store/tests/common/historical.rs"]
mod historical_store;
#[path = "support/launcher_service.rs"]
mod launcher;
#[path = "support/process.rs"]
mod process;
#[path = "launcher/stable_sources.rs"]
mod stable_sources;
#[path = "launcher/store_recovery.rs"]
mod store_recovery;
mod support;
#[path = "launcher/unknown_event.rs"]
mod unknown_event;

use launcher::{Directory, Runtime, read, string};
use stable_sources::source_fixture;
use std::{
    io::{Read, Write},
    net::TcpStream,
    process::Command,
};
use ycoding_core::ycoding_store::{
    IndexDefinition, TableDeclaration, upgrade::before_read_projections,
};
use ycoding_runtime::launch::{
    LaunchError, Parsed, default_service_port, parse_launch, service_filename, sha1_hex,
};

trait Isolated {
    fn isolated(&self, version: &str, channel: &str) -> Command;
}

impl Isolated for Directory {
    fn isolated(&self, version: &str, channel: &str) -> Command {
        let mut command = self.command(version, channel);
        for key in ["YCODING_DB", "YCODING_DISABLE_CHANNEL_DB"] {
            command.env_remove(key);
        }
        command
    }
}

fn request(url: &str, path: &str, password: Option<&str>, body: Option<&str>) -> (u16, String) {
    let address = url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let auth = password
        .map(|password| {
            format!(
                "Authorization: Basic {}\r\n",
                base64(format!("ycoding:{password}").as_bytes())
            )
        })
        .unwrap_or_default();
    let content = body.unwrap_or("");
    write!(stream, "{} {path} HTTP/1.1\r\nHost: {address}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}", if body.is_some() { "POST" } else { "GET" }, content.len()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    (
        response.split_whitespace().nth(1).unwrap().parse().unwrap(),
        response.split_once("\r\n\r\n").unwrap().1.into(),
    )
}

fn base64(input: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    input
        .chunks(3)
        .flat_map(|chunk| {
            let value = chunk.iter().enumerate().fold(0u32, |value, (i, byte)| {
                value | (u32::from(*byte) << (16 - 8 * i))
            });
            (0..4).map(move |i| {
                if i > chunk.len() {
                    '='
                } else {
                    ABC[((value >> (18 - 6 * i)) & 63) as usize] as char
                }
            })
        })
        .collect()
}

fn service(directory: &Directory, channel: &str) -> (Runtime, String, String, String) {
    start(directory, directory.isolated("test-v1", channel), channel)
}

fn start(
    directory: &Directory,
    command: Command,
    channel: &str,
) -> (Runtime, String, String, String) {
    let runtime = Runtime::spawn(command, &["serve", "--service", "--port", "0"]);
    let line = runtime.ready();
    let registration = read(&directory.registration(channel));
    let url = string(&registration, "url");
    assert_eq!(line, format!("server listening on {url}"));
    (
        runtime,
        url,
        string(&registration, "password"),
        string(&registration, "id"),
    )
}

#[test]
fn parses_modes_flags_paths_and_channel_hashes() {
    assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(service_filename("latest"), "service.json");
    assert_eq!(service_filename("local"), "service-local.json");
    assert_eq!(
        service_filename("beta"),
        "service-a295e0bdde1938d1fbfd343e5a3e569e868e1465.json"
    );
    assert_eq!(default_service_port("beta"), 34393);
    for args in [
        vec!["--service", "--stdio"],
        vec!["--port", "70000"],
        vec!["--port", "-1"],
        vec!["--unknown"],
        vec!["--hostname"],
        vec!["--meeting=yes"],
    ] {
        let args = args.into_iter().map(str::to_string).collect::<Vec<_>>();
        assert!(matches!(
            parse_launch(&args, |key| (key == "HOME").then(|| "/synthetic".into())),
            Err(LaunchError::Usage(_))
        ));
        let directory = Directory::new();
        let output = directory
            .isolated("test-v1", "local")
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("Usage:"));
    }
    let Parsed::Run(config) = parse_launch(
        &["serve".into(), "--stdio".into(), "--port=0".into()],
        |key| match key {
            "HOME" => Some("/synthetic".into()),
            "YCODING_PASSWORD" => Some("secret".into()),
            _ => None,
        },
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(config.port, Some(0));
    assert_eq!(config.password, "secret");
    assert!(!config.meeting, "Meeting stays off unless requested");
    let Parsed::Run(meeting) = parse_launch(&["serve".into(), "--meeting".into()], |key| {
        (key == "HOME").then(|| "/synthetic".into())
    })
    .unwrap() else {
        panic!()
    };
    assert!(meeting.meeting);
}

#[test]
fn startup_upgrades_recognized_native_catalogs_and_preserves_the_first_copy() {
    use ycoding_core::ycoding_store::{Catalog, Metadata, Options, Store, backup, native};

    for removed in [
        &["mcp_event_subscription", "mcp_event_outbox"][..],
        &[
            "model_incident",
            "model_guidance_clear",
            "mcp_event_subscription",
            "mcp_event_outbox",
        ][..],
        &[
            "model_incident",
            "model_guidance_clear",
            "usage_analytics_request",
            "mcp_event_subscription",
            "mcp_event_outbox",
        ][..],
    ] {
        let directory = Directory::new();
        let file = directory.0.join("data/ycoding/core.redb");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let current = native::catalog(native::DatabaseKind::Core);
        let previous = Catalog::new(
            1,
            Box::leak(
                historical_store::predecessor_tables(current.tables())
                    .into_iter()
                    .filter(|table| {
                        !removed.contains(&table.name)
                            && ![
                                "usage_cell",
                                "usage_cell_leaf",
                                "usage_cell_sample",
                                "usage_cell_unpriced",
                                "usage_cell_backfill",
                                "coordination_group",
                                "coordination_member",
                            ]
                            .contains(&table.name)
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            ),
        );
        Store::initialize(&file, Options::core(), previous, Metadata::new([17; 16], 1))
            .unwrap()
            .shutdown()
            .unwrap();
        let mut original_copy = None;
        for _ in 0..2 {
            let command = directory.isolated("test-v1", "latest");
            let mut runtime = Runtime::spawn(command, &["--stdio", "--port", "0"]);
            runtime.ready();
            drop(runtime.child.stdin.take());
            assert!(runtime.wait().success());
            Store::open(&file, Options::core(), current)
                .unwrap()
                .shutdown()
                .unwrap();
            let copy = backup::upgrade_path(&file);
            let bytes = std::fs::read(&copy).unwrap();
            if let Some(original) = &original_copy {
                assert_eq!(&bytes, original);
            }
            // Store::open is writable, so inspect a disposable copy of the preserved backup.
            let inspection = directory.0.join("inspect-predecessor.redb");
            std::fs::copy(&copy, &inspection).unwrap();
            let inspected = Store::open(&inspection, Options::core(), previous).unwrap();
            assert_eq!(inspected.metadata(), &Metadata::new([17; 16], 1));
            inspected.shutdown().unwrap();
            assert_eq!(std::fs::read(&copy).unwrap(), bytes);
            original_copy = Some(bytes);
        }
    }
}

#[test]
fn startup_migrates_stored_approval_levels_once_across_restarts() {
    use ycoding_core::ycoding_schema::parse_json;
    use ycoding_core::ycoding_store::{
        KeyPart, Metadata, Options, Store, native, project, session::SessionTable, tuple_key,
    };
    let directory = Directory::new();
    let workspace = directory.0.join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    let file = directory.0.join("autonomy.redb");
    let store = Store::initialize(
        &file,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([13; 16], 1),
    )
    .unwrap();
    let placement = workspace.to_str().unwrap().to_owned();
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
            let mut row = support::record("ses_startup_migration");
            row.directory = placement.into();
            row.autonomy = Some(
                parse_json(r#"{"mode":"normal","yolo":3,"autoAnswer":true,"extra":{"kept":1}}"#)
                    .unwrap(),
            );
            row.autonomy_revision = 5;
            row.time_updated = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            SessionTable::insert(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    for _ in 0..2 {
        let mut command = directory.isolated("test-v1", "beta");
        command.env("YCODING_DB", &file);
        let mut runtime = Runtime::spawn(command, &["--stdio", "--port", "0"]);
        runtime.ready();
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());
        let store = Store::open(
            &file,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap();
        let row = store
            .snapshot()
            .unwrap()
            .get::<SessionTable>(&tuple_key(&[KeyPart::String(
                &"ses_startup_migration".into(),
            )]))
            .unwrap()
            .unwrap();
        assert_eq!(
            row.autonomy,
            Some(
                parse_json(r#"{"mode":"normal","extra":{"kept":1},"permissions":"auto","guardrails":"auto","answers":"auto"}"#)
                    .unwrap()
            )
        );
        assert_eq!(row.autonomy_revision, 7);
        store.shutdown().unwrap();
    }
}

#[test]
fn service_configuration_validation_and_cli_precedence_match_ts() {
    let directory = Directory::new();
    let config_dir = directory.0.join("config/ycoding");
    std::fs::create_dir_all(&config_dir).unwrap();
    let file = config_dir.join("service-local.json");
    let env = |key: &str| match key {
        "HOME" => Some(directory.0.join("home").to_string_lossy().into_owned()),
        "XDG_CONFIG_HOME" => Some(directory.0.join("config").to_string_lossy().into_owned()),
        _ => None,
    };
    std::fs::write(&file, "{\"port\":0,\"password\":\"invalid-config-secret\"}").unwrap();
    let Parsed::Run(invalid) = parse_launch(&["--service".into()], env).unwrap() else {
        panic!()
    };
    assert_eq!(invalid.port, Some(default_service_port("local")));
    assert!(invalid.password_generated);
    std::fs::write(
        &file,
        "{\"hostname\":\"localhost\",\"port\":12345,\"password\":\"configured-secret\"}",
    )
    .unwrap();
    let Parsed::Run(valid) = parse_launch(&["--service".into()], env).unwrap() else {
        panic!()
    };
    assert_eq!(valid.hostname, "localhost");
    assert_eq!(valid.port, Some(12345));
    assert_eq!(valid.password, "configured-secret");
    let Parsed::Run(overridden) = parse_launch(
        &[
            "--service".into(),
            "--hostname".into(),
            "127.0.0.1".into(),
            "--port=0".into(),
        ],
        env,
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(overridden.hostname, "127.0.0.1");
    assert_eq!(overridden.port, Some(0));
}

#[test]
fn stdio_readiness_authenticated_health_and_eof_shutdown() {
    let directory = Directory::new();
    let mut command = directory.isolated("test-v1", "local");
    command.env("YCODING_PASSWORD", "secret");
    let mut runtime = Runtime::spawn(command, &["--stdio", "--port", "0"]);
    let line = runtime.ready();
    let url = string(
        &ycoding_core::ycoding_schema::parse_json(&line).unwrap(),
        "url",
    );
    for path in ["/health", "/api/health"] {
        for password in [None, Some("wrong")] {
            let (status, body) = request(&url, path, password, None);
            assert_eq!(status, 401);
            let error = ycoding_core::ycoding_schema::parse_json(&body).unwrap();
            assert_eq!(string(&error, "_tag"), "UnauthorizedError");
            assert!(!string(&error, "message").is_empty());
        }
        let (status, body) = request(&url, path, Some("secret"), None);
        assert_eq!(status, 200);
        assert!(body.contains("\"healthy\":true"));
        assert!(body.contains("\"version\":\"test-v1\""));
        assert!(body.contains(&format!("\"pid\":{}", runtime.child.id())));
    }
    assert_eq!(
        request(
            &url,
            "/api/service/stop",
            Some("secret"),
            Some("{\"instanceID\":\"wrong\"}")
        )
        .1,
        "{\"accepted\":false}"
    );
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    assert!(TcpStream::connect(url.strip_prefix("http://").unwrap()).is_err());
    assert!(!directory.registration("local").exists());
}

#[test]
fn registration_is_private_atomic_and_password_is_persisted() {
    let directory = Directory::new();
    let (mut runtime, url, password, _) = service(&directory, "local");
    assert_eq!(request(&url, "/health", Some(&password), None).0, 200);
    let registration = directory.registration("local");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [
            &registration,
            &directory.0.join("config/ycoding/service-local.json"),
        ] {
            assert_eq!(
                std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    assert_eq!(
        string(
            &read(&directory.0.join("config/ycoding/service-local.json")),
            "password"
        ),
        password
    );
    assert!(
        std::fs::read_dir(registration.parent().unwrap())
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp"))
    );
    let value = read(&registration);
    std::fs::write(&registration, format!("{{ \"password\":\"{password}\", \"pid\":{}, \"version\":\"test-v1\", \"url\":\"{url}\", \"id\":\"{}\" }}\n", runtime.child.id(), string(&value, "id"))).unwrap();
    runtime.signal("-TERM");
    assert!(runtime.wait().success());
    assert!(!registration.exists());
    let (mut next, _, next_password, _) = service(&directory, "local");
    assert_eq!(next_password, password);
    next.signal("-TERM");
    assert!(next.wait().success());
}

#[test]
fn the_service_publishes_a_loopback_discovery_record_and_removes_it_on_shutdown() {
    let directory = Directory::new();
    let (mut runtime, url, password, _) = service(&directory, "local");
    assert_eq!(request(&url, "/health", Some(&password), None).0, 200);
    let discovery = directory
        .registration("local")
        .with_file_name(ycoding_runtime::launch::CHROME_DISCOVERY_FILENAME);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&discovery).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let record = read(&discovery);
    assert_eq!(string(&record, "address"), url);
    assert_eq!(string(&record, "channel"), "local");
    assert!(
        !std::fs::read_to_string(&discovery)
            .unwrap()
            .contains("password"),
        "the discovery record carries no credential"
    );
    runtime.signal("-TERM");
    assert!(runtime.wait().success());
    assert!(!discovery.exists());
}

#[test]
fn simultaneous_contenders_elect_one_owner_even_on_ephemeral_ports() {
    let directory = Directory::new();
    let mut contenders = (0..6)
        .map(|_| {
            Runtime::spawn(
                directory.isolated("test-v1", "local"),
                &["--service", "--port", "0"],
            )
        })
        .collect::<Vec<_>>();
    let file = directory.registration("local");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut observed = 0;
    while !file.exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    let value = read(&file);
    let url = string(&value, "url");
    let password = string(&value, "password");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut winner = None;
    for (index, contender) in contenders.iter_mut().enumerate() {
        if text.contains(&format!("\"pid\":{}", contender.child.id())) {
            winner = Some(index);
            continue;
        }
        assert!(contender.wait().success());
        observed += 1;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
    assert_eq!(observed, 5);
    assert_eq!(
        contenders[winner.unwrap()].ready(),
        format!("server listening on {url}")
    );
    assert_eq!(request(&url, "/api/health", Some(&password), None).0, 200);
    contenders[winner.unwrap()].signal("-TERM");
    assert!(contenders[winner.unwrap()].wait().success());
    assert!(!file.exists());
}

#[test]
fn managed_admission_reclaims_refused_exact_registration_but_preserves_malformed_registration() {
    let directory = Directory::new();
    let file = directory.registration("local");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    drop(socket);
    let malformed = format!(r#"{{"url":"{url}","password":"synthetic"}}"#);
    std::fs::write(&file, &malformed).unwrap();
    let mut refused = Runtime::spawn(
        directory.isolated("test-v1", "local"),
        &["serve", "--service", "--port", "0"],
    );
    assert!(!refused.wait().success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), malformed);

    let stale = format!(
        r#"{{"id":"retired-epoch","version":"test-v0","pid":101,"url":"{url}","password":"synthetic"}}"#
    );
    std::fs::write(&file, &stale).unwrap();
    let (mut runtime, url, password, id) = service(&directory, "local");
    assert_ne!(id, "retired-epoch");
    assert_eq!(request(&url, "/api/health", Some(&password), None).0, 200);
    assert_eq!(
        request(
            &url,
            "/api/service/stop",
            Some(&password),
            Some(&format!("{{\"instanceID\":\"{id}\"}}"))
        )
        .1,
        "{\"accepted\":true}"
    );
    assert!(runtime.wait().success());
    assert!(!file.exists());
}

#[test]
fn managed_contender_acquires_ownership_after_retiring_owner_releases_lock() {
    let directory = Directory::new();
    assert!(
        directory
            .isolated("test-v1", "local")
            .arg("--version")
            .output()
            .unwrap()
            .status
            .success()
    );
    let file = directory.registration("local");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let stale_url = format!("http://{}", socket.local_addr().unwrap());
    drop(socket);
    let stale = format!(
        r#"{{"id":"retiring-epoch","version":"test-v1","pid":99999,"url":"{stale_url}","password":"retiring-password"}}"#
    );
    std::fs::write(&file, &stale).unwrap();
    let lock_path = file.with_file_name("service-local.json.lock");
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .unwrap();
    lock_file.lock().unwrap();
    let retiring_file = file.clone();
    let retiring = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        std::fs::remove_file(&retiring_file).unwrap();
        drop(lock_file);
    });
    let mut contender = Runtime::spawn(
        directory.isolated("test-v1", "local"),
        &["serve", "--service", "--port", "0"],
    );
    let line = contender.ready();
    retiring.join().unwrap();
    let registration = read(&file);
    let url = string(&registration, "url");
    let password = string(&registration, "password");
    let id = string(&registration, "id");
    assert_eq!(line, format!("server listening on {url}"));
    assert_ne!(id, "retiring-epoch");
    assert_eq!(request(&url, "/api/health", Some(&password), None).0, 200);
    contender.signal("-TERM");
    assert!(contender.wait().success());
    assert!(!file.exists());
}

fn hold(path: &std::path::Path) -> std::fs::File {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .unwrap();
    file.lock().unwrap();
    file
}

#[test]
fn managed_contender_waits_for_a_retiring_owner_that_still_holds_the_store() {
    let directory = Directory::new();
    let file = directory.registration("local");
    // A retiring managed owner has withdrawn its registration and still holds
    // the store lease while Core shuts down; it releases the store before the
    // election lease.
    let election = hold(&file.with_file_name("service-local.json.lock"));
    let store = hold(&directory.0.join("data/ycoding/runtime-local.lock"));
    let retiring = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        drop(store);
        drop(election);
    });
    let mut contender = Runtime::spawn(
        directory.isolated("test-v1", "local"),
        &["serve", "--service", "--port", "0"],
    );
    let line = contender.ready();
    retiring.join().unwrap();
    let registration = read(&file);
    let url = string(&registration, "url");
    assert_eq!(line, format!("server listening on {url}"));
    assert_eq!(
        request(
            &url,
            "/api/health",
            Some(&string(&registration, "password")),
            None
        )
        .0,
        200
    );
    contender.signal("-TERM");
    assert!(contender.wait().success());
}

#[test]
fn managed_contender_outlasts_a_retiring_owner_that_releases_after_fifteen_seconds() {
    let directory = Directory::new();
    let file = directory.registration("local");
    // A wedged owner withdraws its registration but keeps the election lease until its
    // shutdown deadline ends the process; admission must not give up before that.
    let election = hold(&file.with_file_name("service-local.json.lock"));
    let retiring = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(17));
        drop(election);
    });
    let mut contender = Runtime::spawn(
        directory.isolated("test-v1", "local"),
        &["serve", "--service", "--port", "0"],
    );
    let line = contender.ready();
    retiring.join().unwrap();
    let registration = read(&file);
    let url = string(&registration, "url");
    assert_eq!(line, format!("server listening on {url}"));
    assert_eq!(
        request(
            &url,
            "/api/health",
            Some(&string(&registration, "password")),
            None
        )
        .0,
        200
    );
    contender.signal("-TERM");
    assert!(contender.wait().success());
}

#[test]
fn managed_service_yields_with_a_recorded_reason_when_a_private_runtime_owns_the_store() {
    let directory = Directory::new();
    let mut private = Runtime::spawn(
        directory.isolated("test-v1", "local"),
        &["serve", "--stdio", "--port", "0"],
    );
    private.ready();
    let error_file = directory.0.join("startup-error.txt");
    let mut command = directory.isolated("test-v1", "local");
    command.env("YCODING_SERVICE_STARTUP_ERROR_FILE", &error_file);
    let started = std::time::Instant::now();
    let mut service = Runtime::spawn(command, &["serve", "--service", "--port", "0"]);
    let status = service.wait();
    assert!(status.success(), "{status}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(
        std::fs::read_to_string(&error_file)
            .unwrap()
            .contains("Another runtime owns the selected store"),
    );
    assert!(!directory.registration("local").exists());
    drop(private.child.stdin.take());
    assert!(private.wait().success());
}

#[test]
fn retiring_service_withdraws_its_registration_before_it_refuses_connections() {
    for _ in 0..5 {
        let directory = Directory::new();
        let (mut runtime, url, password, _) = service(&directory, "local");
        let address = url.strip_prefix("http://").unwrap().to_owned();
        let file = directory.registration("local");
        let authorization = base64(format!("ycoding:{password}").as_bytes());
        runtime.signal("-TERM");
        while runtime.child.try_wait().unwrap().is_none() {
            let registered = file.exists();
            let refused = match TcpStream::connect(&address) {
                Ok(mut stream) => {
                    let _ = write!(
                        stream,
                        "GET /api/health HTTP/1.1\r\nHost: {address}\r\nAuthorization: Basic {authorization}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.read_to_end(&mut Vec::new());
                    false
                }
                Err(error) => error.kind() == std::io::ErrorKind::ConnectionRefused,
            };
            assert!(
                !(registered && refused && file.exists()),
                "the registration named an endpoint that refused connections"
            );
        }
        assert!(runtime.wait().success());
        assert!(!file.exists());
    }
}

#[test]
fn managed_contender_authenticates_new_registration_after_mid_probe_rotation() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    let pid = std::process::id();
    let password = "live-compatible-password";
    let expected_auth = format!("Basic {}", base64(format!("ycoding:{password}").as_bytes()));
    let live_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let live_address = live_listener.local_addr().unwrap();
    let live_url = format!("http://{live_address}");
    let live_registration = format!(
        r#"{{"id":"live-epoch","version":"test-v1","pid":{pid},"url":"{live_url}","password":"{password}"}}"#
    );
    let live_body =
        format!(r#"{{"healthy":true,"version":"test-v1","pid":{pid},"sourceEpoch":"live-epoch"}}"#);
    let live_stop = Arc::new(AtomicBool::new(false));
    let live_hits = Arc::new(AtomicUsize::new(0));
    let server_stop = live_stop.clone();
    let server_hits = live_hits.clone();
    let live_server = std::thread::spawn(move || {
        while !server_stop.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = live_listener.accept() else {
                break;
            };
            if server_stop.load(Ordering::Acquire) {
                break;
            }
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let read_bytes = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..read_bytes]);
            let authorized = req.lines().any(|line| {
                line.split_once(':').is_some_and(|(name, value)| {
                    name.eq_ignore_ascii_case("authorization") && value.trim() == expected_auth
                })
            });
            if !authorized {
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                continue;
            }
            server_hits.fetch_add(1, Ordering::AcqRel);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                live_body.len(),
                live_body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    for respond_with_old_health in [true, false] {
        let directory = Directory::new();
        let file = directory.registration("local");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(file.with_file_name("service-local.json.lock"))
            .unwrap();
        lock_file.lock().unwrap();

        let stale_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stale_url = format!("http://{}", stale_listener.local_addr().unwrap());
        let stale_registration = format!(
            r#"{{"id":"stale-epoch","version":"test-v1","pid":{pid},"url":"{stale_url}","password":"stale-password"}}"#
        );
        std::fs::write(&file, &stale_registration).unwrap();

        let rotated_file = file.clone();
        let next_registration = live_registration.clone();
        let stale_body = format!(
            r#"{{"healthy":true,"version":"test-v1","pid":{pid},"sourceEpoch":"stale-epoch"}}"#
        );
        let probe_rotator = std::thread::spawn(move || {
            let (mut stream, _) = stale_listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let tmp = rotated_file.with_file_name("service-local.json.next");
            std::fs::write(&tmp, &next_registration).unwrap();
            std::fs::rename(&tmp, &rotated_file).unwrap();
            if respond_with_old_health {
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    stale_body.len(),
                    stale_body
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let before = live_hits.load(Ordering::Acquire);
        let mut contender = Runtime::spawn(
            directory.isolated("test-v1", "local"),
            &["serve", "--service", "--port", "0"],
        );
        assert_eq!(
            contender.wait().code(),
            Some(0),
            "contender failed after mid-probe rotation (respond_with_old_health={respond_with_old_health})"
        );
        probe_rotator.join().unwrap();
        assert!(live_hits.load(Ordering::Acquire) > before);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), live_registration);
        drop(lock_file);
    }

    let directory = Directory::new();
    let file = directory.registration("local");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file.with_file_name("service-local.json.lock"))
        .unwrap();
    lock_file.lock().unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let refused_url = format!("http://{}", socket.local_addr().unwrap());
    drop(socket);
    std::fs::write(
        &file,
        format!(
            r#"{{"id":"refused-epoch","version":"test-v1","pid":{pid},"url":"{refused_url}","password":"stale-password"}}"#
        ),
    )
    .unwrap();
    let delayed_file = file.clone();
    let delayed_registration = live_registration.clone();
    let publisher = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let tmp = delayed_file.with_file_name("service-local.json.next");
        std::fs::write(&tmp, &delayed_registration).unwrap();
        std::fs::rename(&tmp, &delayed_file).unwrap();
    });
    let before = live_hits.load(Ordering::Acquire);
    let mut contender = Runtime::spawn(
        directory.isolated("test-v1", "local"),
        &["serve", "--service", "--port", "0"],
    );
    assert_eq!(contender.wait().code(), Some(0));
    publisher.join().unwrap();
    assert!(live_hits.load(Ordering::Acquire) > before);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), live_registration);
    drop(lock_file);

    live_stop.store(true, Ordering::Release);
    let _ = TcpStream::connect(live_address);
    live_server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn stdio_closed_stdout_exits_cleanly_without_panicking() {
    let directory = Directory::new();
    let mut child = directory
        .isolated("test-v1", "local")
        .args(["serve", "--stdio", "--port", "0"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        !stderr.contains("panicked at"),
        "expected clean BrokenPipe error without panic, got stderr: {stderr}"
    );
}

#[test]
fn stop_auth_and_exact_instance_identity() {
    let directory = Directory::new();
    let (mut runtime, url, password, id) = service(&directory, "local");
    assert_eq!(request(&url, "/api/service/stop", None, Some("{}")).0, 401);
    assert_eq!(
        request(&url, "/api/service/stop", Some(&password), Some("{}")).0,
        400
    );
    assert_eq!(
        request(
            &url,
            "/api/service/stop",
            Some(&password),
            Some("{\"instanceID\":\"stale\"}")
        )
        .1,
        "{\"accepted\":false}"
    );
    assert_eq!(request(&url, "/health", Some(&password), None).0, 200);
    assert_eq!(
        request(
            &url,
            "/api/service/stop",
            Some(&password),
            Some(&format!("{{\"instanceID\":\"{id}\"}}"))
        )
        .1,
        "{\"accepted\":true}"
    );
    assert!(runtime.wait().success());
    assert!(!directory.registration("local").exists());
}

#[test]
fn signals_shutdown_and_foreign_registration_is_preserved() {
    for signal in ["-TERM", "-INT"] {
        let directory = Directory::new();
        let (mut runtime, _, _, _) = service(&directory, "local");
        std::fs::write(directory.registration("local"), "{\"foreign\":true}").unwrap();
        runtime.signal(signal);
        assert!(runtime.wait().success());
        assert_eq!(
            std::fs::read_to_string(directory.registration("local")).unwrap(),
            "{\"foreign\":true}"
        );
    }
}

#[test]
fn registration_loss_shuts_down_without_signals() {
    let directory = Directory::new();
    let (mut runtime, _, _, _) = service(&directory, "local");
    std::fs::remove_file(directory.registration("local")).unwrap();
    assert!(runtime.wait().success());
}

#[cfg(unix)]
#[test]
fn antigravity_login_runs_only_interactive_auth() {
    use std::os::unix::fs::PermissionsExt;
    let directory = Directory::new();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .arg("--ycoding-internal-antigravity-login-v1")
            .env_clear()
            .env("HOME", &directory.0)
            .env("PATH", &directory.0)
            .env("YCODING_LOGIN_FIXTURE", "must-not-reach-cli")
            .output()
            .unwrap()
            .status
    };
    assert!(!run().success());
    let agy = directory.0.join("agy");
    std::fs::write(&agy, "#!/bin/sh\n[ \"$#\" -eq 2 ] && [ \"$1\" = acp ] && [ \"$2\" = --login ] && [ -z \"$YCODING_LOGIN_FIXTURE\" ] && [ -f agy ]\n").unwrap();
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(run().success());
    std::fs::write(&agy, "#!/bin/sh\nexit 7\n").unwrap();
    assert!(!run().success());
}

#[test]
fn beta_paths_are_resolved_without_adjacent_files() {
    let directory = Directory::new();
    let isolated = directory.0.join("extracted-runtime");
    std::fs::copy(env!("CARGO_BIN_EXE_ycoding-runtime"), &isolated).unwrap();
    let mut command = directory.isolated("test-v1", "beta");
    let env = command
        .get_envs()
        .map(|(key, value)| (key.to_owned(), value.map(ToOwned::to_owned)))
        .collect::<Vec<_>>();
    command = Command::new(&isolated);
    for (key, value) in &env {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    let output = command.arg("--paths").output().unwrap();
    assert!(output.status.success());
    let paths =
        ycoding_core::ycoding_schema::parse_json(std::str::from_utf8(&output.stdout).unwrap())
            .unwrap();
    assert_eq!(string(&paths, "namespace"), "ycoding-beta");
    for purpose in ["config", "state", "data", "cache"] {
        assert_eq!(
            string(&paths, purpose),
            directory
                .0
                .join(purpose)
                .join("ycoding-beta")
                .to_string_lossy()
        );
    }
    assert!(!directory.0.join("data/ycoding-beta").exists());
    let mut command = Command::new(&isolated);
    for (key, value) in env {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    let mut runtime = Runtime::spawn(command, &["--service", "--port", "0"]);
    assert!(
        runtime
            .ready()
            .starts_with("server listening on http://127.0.0.1:")
    );
    runtime.signal("-TERM");
    assert!(runtime.wait().success());
}

fn stable_fixture(directory: &Directory, wal: bool) -> std::process::Child {
    source_fixture(
        &directory.0.join("data/ycoding/ycoding.db"),
        if wal { "wal" } else { "plain" },
        "prj_imported",
        "",
    )
}

#[test]
fn default_startup_ignores_stable_sqlite_for_local_and_beta() {
    fn collect(root: &std::path::Path, directory: &std::path::Path, names: &mut Vec<String>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            names.push(
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
            if path.is_dir() {
                collect(root, &path, names);
            }
        }
    }
    for (channel, sqlite, native) in [
        (
            "local",
            "data/ycoding/ycoding-local.db",
            "data/ycoding/ycoding-local.redb",
        ),
        (
            "beta",
            "data/ycoding/ycoding.db",
            "data/ycoding-beta/ycoding.redb",
        ),
    ] {
        let directory = Directory::new();
        let source = directory.0.join(sqlite);
        let mut fixture = source_fixture(&source, "plain", "prj_imported", "");
        drop(fixture.stdin.take());
        assert!(fixture.wait().unwrap().success());
        let before = std::fs::read(&source).unwrap();
        let (mut runtime, _, _, _) = service(&directory, channel);
        runtime.signal("-TERM");
        assert!(runtime.wait().success(), "{channel} startup must succeed");
        assert_eq!(
            std::fs::read(&source).unwrap(),
            before,
            "{channel} startup must leave the SQLite file byte-identical"
        );
        let mut names = Vec::new();
        collect(&directory.0, &directory.0, &mut names);
        assert!(
            names.iter().all(|name| !name.contains("stable-import")
                && !name.ends_with(".stage-v2")
                && !name.ends_with(".import-lock")),
            "{channel} startup must not create import marker, journal or lock files: {names:?}"
        );
        let store = ycoding_core::ycoding_store::Store::open(
            directory.0.join(native),
            ycoding_core::ycoding_store::Options::core(),
            ycoding_core::ycoding_store::native::catalog(
                ycoding_core::ycoding_store::native::DatabaseKind::Core,
            ),
        )
        .unwrap();
        let snapshot = store.snapshot().unwrap();
        assert!(
            snapshot
                .scan::<ycoding_core::ycoding_store::project::ProjectTable>(
                    std::ops::Bound::Unbounded,
                    std::ops::Bound::Unbounded,
                    10,
                )
                .unwrap()
                .is_empty(),
            "{channel} startup must open an empty native store"
        );
        assert!(
            snapshot
                .get::<ycoding_core::ycoding_store::native::ProvenanceTable>(&[])
                .unwrap()
                .is_none(),
            "{channel} native store must carry no import provenance"
        );
        drop(snapshot);
        store.shutdown().unwrap();
    }
}

#[test]
fn invalid_stable_sqlite_at_the_default_path_is_ignored() {
    let directory = Directory::new();
    let file = directory.0.join("data/ycoding/ycoding.db");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"not SQLite").unwrap();
    let (mut runtime, _, _, _) = service(&directory, "beta");
    runtime.signal("-TERM");
    assert!(runtime.wait().success());
    assert_eq!(std::fs::read(&file).unwrap(), b"not SQLite");
    assert!(
        !directory
            .0
            .join("state/ycoding-beta/stable-import-v1.json")
            .exists()
    );
    assert!(directory.0.join("data/ycoding-beta/ycoding.redb").is_file());
}

#[compio::test]
async fn real_binary_v5_health_and_stop_identity() {
    use prost::Message;
    use ycoding_protocol::v5;
    let directory = Directory::new();
    let (mut runtime, url, password, id) = service(&directory, "local");
    let address = url.strip_prefix("http://").unwrap().parse().unwrap();
    let auth = format!("Basic {}", base64(format!("ycoding:{password}").as_bytes()));
    let mut client = support::Client::open(address, &[("Authorization", auth)])
        .await
        .unwrap();
    let scope = v5::Scope {
        target: Some(v5::scope::Target::Machine(v5::Empty {})),
    };
    let health: v5::HealthGetResult = support::success(
        client
            .call(
                "health.get",
                scope.clone(),
                v5::HealthGetRequest {}.encode_to_vec(),
            )
            .await,
    );
    assert_eq!(support::units(&health.data.version), "test-v1");
    let wrong: v5::HealthStopResult = support::success(
        client
            .call(
                "health.stop",
                scope.clone(),
                v5::HealthStopRequest {
                    payload: v5::ServiceStopRequest {
                        instance_id: support::text("wrong"),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert!(!wrong.data.accepted);
    let stopped: v5::HealthStopResult = support::success(
        client
            .call(
                "health.stop",
                scope,
                v5::HealthStopRequest {
                    payload: v5::ServiceStopRequest {
                        instance_id: support::text(&id),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert!(stopped.data.accepted);
    assert!(runtime.wait().success());
}

#[test]
#[ignore = "startup timing: YCODING_STARTUP_CYCLES cold and warm managed starts to authenticated health 200; YCODING_TEST_RUNTIME_BINARY selects an installed runtime"]
fn managed_service_cold_and_warm_starts_reach_authenticated_health() {
    let cycles = std::env::var("YCODING_STARTUP_CYCLES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(10usize);
    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    for _ in 0..cycles {
        let directory = Directory::new();
        for samples in [&mut cold, &mut warm] {
            let started = std::time::Instant::now();
            let (mut runtime, url, password, _) = service(&directory, "local");
            while request(&url, "/api/health", Some(&password), None).0 != 200 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            samples.push((started.elapsed(), process::sample(runtime.child.id())));
            runtime.signal("-TERM");
            assert!(runtime.wait().success());
        }
    }
    for (label, mut samples) in [("cold", cold), ("warm", warm)] {
        samples.sort_by_key(|sample| sample.0);
        let at = |quantile: f64| {
            samples[((samples.len() as f64 * quantile).ceil() as usize).saturating_sub(1)].0
        };
        eprintln!(
            "managed {label} start to health 200: n={} p50={:?} p95={:?} p99={:?} max={:?}; at health {}",
            samples.len(),
            at(0.50),
            at(0.95),
            at(0.99),
            samples.last().unwrap().0,
            samples.last().unwrap().1,
        );
    }
}

#[test]
fn beta_startup_ignores_an_existing_import_marker() {
    for contents in [
        "not JSON",
        "{\"complete\":true,\"version\":1,\"imported\":true}\n",
    ] {
        let directory = Directory::new();
        let marker = directory.0.join("state/ycoding-beta/stable-import-v1.json");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, contents).unwrap();
        let (mut runtime, _, _, _) = service(&directory, "beta");
        runtime.signal("-TERM");
        assert!(runtime.wait().success());
        assert!(directory.0.join("data/ycoding-beta/ycoding.redb").is_file());
        assert_eq!(std::fs::read_to_string(marker).unwrap(), contents);
    }
}

#[test]
fn beta_never_imports_a_stable_source_created_after_first_start() {
    let directory = Directory::new();
    let marker = directory.0.join("state/ycoding-beta/stable-import-v1.json");
    let (mut first, _, _, _) = service(&directory, "beta");
    first.signal("-TERM");
    assert!(first.wait().success());
    assert!(!marker.exists());
    let mut source = stable_fixture(&directory, false);
    let (mut runtime, _, _, _) = service(&directory, "beta");
    runtime.signal("-TERM");
    assert!(runtime.wait().success());
    assert!(!marker.exists());
    let store = ycoding_core::ycoding_store::Store::open(
        directory.0.join("data/ycoding-beta/ycoding.redb"),
        ycoding_core::ycoding_store::Options::core(),
        ycoding_core::ycoding_store::native::catalog(
            ycoding_core::ycoding_store::native::DatabaseKind::Core,
        ),
    )
    .unwrap();
    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .scan::<ycoding_core::ycoding_store::project::ProjectTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                10
            )
            .unwrap()
            .is_empty()
    );
    drop(snapshot);
    store.shutdown().unwrap();
    drop(source.stdin.take());
    assert!(source.wait().unwrap().success());
}

#[test]
fn unreadable_store_is_refused_with_a_sanitized_diagnostic_and_left_unchanged() {
    let directory = Directory::new();
    let data = directory.0.join("data/ycoding");
    std::fs::create_dir_all(&data).unwrap();
    let store = data.join("core.redb");
    std::fs::write(&store, b"not a ycoding store").unwrap();
    let errors = directory.0.join("startup-error");
    let output = directory
        .isolated("test-v1", "local")
        .env("YCODING_DISABLE_CHANNEL_DB", "1")
        .env("YCODING_SERVICE_STARTUP_ERROR_FILE", &errors)
        .args(["serve", "--service", "--port", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = std::fs::read_to_string(&errors).unwrap();
    assert!(
        diagnostic.contains("unreadable or uses an unsupported format"),
        "{diagnostic}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unreadable or uses an unsupported format"),
        "{stderr}"
    );
    for text in [&diagnostic, &stderr.to_string()] {
        assert!(!text.contains(store.to_str().unwrap()), "{text}");
    }
    assert_eq!(std::fs::read(&store).unwrap(), b"not a ycoding store");
    let stores = std::fs::read_dir(&data)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".redb"))
        .collect::<Vec<_>>();
    assert_eq!(
        stores,
        ["core.redb"],
        "no fresh or migrated store may appear"
    );
    assert!(!directory.registration("local").exists());
}

#[compio::test]
async fn managed_service_shutdown_suspends_sessions_still_running() {
    use prost::Message;
    use ycoding_core::ycoding_store::{
        KeyPart, Metadata, Options, Store, native, project, session::SessionTable, tuple_key,
    };
    use ycoding_protocol::v5;
    let directory = Directory::new();
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (started, attempts) = async_channel::unbounded::<()>();
    ycoding_core::exec::spawn_local(async move {
        cyper_axum::serve(
            listener,
            axum::Router::new().route(
                "/chat/completions",
                axum::routing::post(move || {
                    let started = started.clone();
                    async move {
                        started.try_send(()).unwrap();
                        std::future::pending::<String>().await
                    }
                }),
            ),
        )
        .await
        .unwrap();
    })
    .detach();
    let config = directory.0.join("config/ycoding");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("ycoding.json"),
        format!(r#"{{"model":{{"providerID":"openai","model":"gpt-runtime"}},"providers":{{"openai":{{"settings":{{"baseURL":"{endpoint}"}}}}}}}}"#),
    )
    .unwrap();
    let catalog = directory.0.join("models.json");
    std::fs::write(&catalog, r#"{"openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"npm":"@ai-sdk/openai-compatible","models":{"gpt-runtime":{"id":"gpt-runtime","name":"Runtime","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#).unwrap();
    let workspace = directory.0.join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    let data = directory.0.join("data/ycoding");
    std::fs::create_dir_all(&data).unwrap();
    let file = data.join("core.redb");
    let seeded = Store::initialize(
        &file,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    let placement = workspace.to_str().unwrap().to_owned();
    seeded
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
            let mut row = support::record("ses_suspend");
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
    seeded.shutdown().unwrap();
    let mut command = directory.isolated("test-v1", "local");
    command
        .env("YCODING_DISABLE_CHANNEL_DB", "1")
        .env("OPENAI_API_KEY", "synthetic-key")
        .env("YCODING_MODELS_PATH", &catalog);
    let mut runtime = Runtime::spawn(command, &["serve", "--service", "--port", "0"]);
    runtime.ready();
    let registration = read(&directory.registration("local"));
    let url = string(&registration, "url");
    let password = string(&registration, "password");
    let address = url.strip_prefix("http://").unwrap().parse().unwrap();
    let auth = format!("Basic {}", base64(format!("ycoding:{password}").as_bytes()));
    let mut client = support::Client::open(address, &[("Authorization", auth)])
        .await
        .unwrap();
    let _: v5::SessionPromptResult = support::success(
        client
            .call(
                "session.prompt",
                support::session_scope("ses_suspend"),
                v5::SessionPromptRequest {
                    params: v5::SessionPromptRequestParams {
                        session_id: support::text("ses_suspend"),
                    },
                    payload: v5::SessionPromptRequestPayload {
                        text_upload: None,
                        id: Some(support::text("msg_suspend")),
                        text: support::text("Keep working"),
                        files: None,
                        agents: None,
                        metadata: None,
                        delivery: Some(v5::SessionPromptRequestPayloadDelivery::Steer as i32),
                        resume: Some(true),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    ycoding_core::exec::timeout(std::time::Duration::from_secs(30), attempts.recv())
        .await
        .unwrap()
        .unwrap();
    runtime.signal("-TERM");
    assert!(runtime.wait().success());
    let store = Store::open(
        &file,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap();
    let row = store
        .client()
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_suspend".into())]))
        .unwrap()
        .unwrap();
    assert!(
        row.time_suspended.is_some(),
        "a graceful managed-service stop must suspend Sessions still running"
    );
    store.shutdown().unwrap();
}

#[cfg(unix)]
mod store_path {
    use super::*;
    use std::{
        collections::BTreeMap,
        ops::Bound,
        os::unix::fs::{PermissionsExt, symlink},
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };
    use ycoding_core::ycoding_store::{Metadata, Options, Store, native, project};
    use ycoding_protocol::v5;

    const SERVE: [&str; 3] = ["--service", "--port", "0"];

    fn utf8(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    fn mkdir(path: &Path, mode: u32) -> PathBuf {
        std::fs::create_dir_all(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        path.to_path_buf()
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn digest(path: &Path) -> Option<String> {
        std::fs::read(path).ok().map(|bytes| sha1_hex(&bytes))
    }

    fn source_set(source: &Path) -> Vec<Option<String>> {
        ["", "-wal", "-journal", "-shm"]
            .into_iter()
            .map(|suffix| digest(Path::new(&format!("{}{suffix}", utf8(source)))))
            .collect()
    }

    fn tree(root: &Path) -> BTreeMap<String, String> {
        let mut entries = BTreeMap::new();
        walk(root, root, &mut entries);
        entries
    }

    fn walk(root: &Path, directory: &Path, entries: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let info = std::fs::symlink_metadata(&path).unwrap();
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let mode = info.permissions().mode() & 0o7777;
            let value = if info.is_symlink() {
                format!("link {}", std::fs::read_link(&path).unwrap().display())
            } else if info.is_dir() {
                walk(root, &path, entries);
                format!("dir {mode:o}")
            } else {
                format!("file {mode:o} {}", sha1_hex(&std::fs::read(&path).unwrap()))
            };
            entries.insert(name, value);
        }
    }

    fn store_files(root: &Path) -> Vec<String> {
        tree(root)
            .into_keys()
            .filter(|name| {
                let path = Path::new(name);
                !path.parent().is_some_and(|parent| {
                    parent
                        .file_name()
                        .is_some_and(|component| component == "log")
                        && path
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .is_some_and(|stem| stem == "ycoding" || stem.starts_with("ycoding-"))
                        && path
                            .extension()
                            .is_some_and(|extension| extension == "lock")
                })
            })
            .filter(|name| {
                ["redb", "stable-import", ".lock", "pre-prune", "analytics"]
                    .iter()
                    .any(|pattern| name.contains(pattern))
            })
            .collect()
    }

    fn variables<'a>(
        database: Option<&'a str>,
        source: Option<&'a str>,
    ) -> Vec<(&'static str, &'a str)> {
        [
            ("YCODING_DB", database),
            ("YCODING_SQLITE_IMPORT_SOURCE", source),
        ]
        .into_iter()
        .filter_map(|(key, value)| value.map(|value| (key, value)))
        .collect()
    }

    fn configured(directory: &Directory, channel: &str, environment: &[(&str, &str)]) -> Command {
        let mut command = directory.isolated("test-v1", channel);
        for (key, value) in environment {
            command.env(key, value);
        }
        command
    }

    fn serve(
        directory: &Directory,
        channel: &str,
        environment: &[(&str, &str)],
    ) -> (Runtime, String, String, String) {
        start(
            directory,
            configured(directory, channel, environment),
            channel,
        )
    }

    fn stop(mut runtime: Runtime) {
        runtime.signal("-TERM");
        assert!(runtime.wait().success());
    }

    fn finish(directory: &Directory, channel: &str, command: Command) -> (Option<i32>, String) {
        let mut runtime = Runtime::spawn(command, &["--stdio", "--port", "0"]);
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = runtime.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                !directory.registration(channel).exists(),
                "the runtime started instead of refusing"
            );
            assert!(
                Instant::now() < deadline,
                "the runtime neither exited nor started"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut stderr = String::new();
        runtime
            .child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        (status.code(), stderr)
    }

    fn refused(directory: &Directory, channel: &str, environment: &[(&str, &str)]) -> String {
        let command = configured(directory, channel, environment);
        let before = tree(&directory.0);
        let (code, stderr) = finish(directory, channel, command);
        assert_eq!(code, Some(1), "{stderr}");
        assert_eq!(
            tree(&directory.0),
            before,
            "a refusal must leave every file, directory and mode unchanged"
        );
        stderr
    }

    fn open(file: &Path) -> Store {
        Store::open(
            file,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap()
    }

    fn projects(file: &Path) -> Vec<String> {
        let store = open(file);
        let snapshot = store.snapshot().unwrap();
        let ids = snapshot
            .scan::<project::ProjectTable>(Bound::Unbounded, Bound::Unbounded, 100)
            .unwrap()
            .iter()
            .map(|row| row.id.as_str().unwrap().to_owned())
            .collect();
        drop(snapshot);
        store.shutdown().unwrap();
        ids
    }

    fn provenance(file: &Path) -> bool {
        let store = open(file);
        let snapshot = store.snapshot().unwrap();
        let found = snapshot
            .get::<native::ProvenanceTable>(&[])
            .unwrap()
            .is_some();
        drop(snapshot);
        store.shutdown().unwrap();
        found
    }

    fn add_project(store: &Store, id: &str) {
        let id = id.to_owned();
        store
            .submit(move |tx| {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: id.clone().into(),
                        worktree: "/synthetic".into(),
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
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    fn native(file: &Path, id: &str) {
        let store = Store::initialize(
            file,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([9; 16], 1),
        )
        .unwrap();
        add_project(&store, id);
        store.shutdown().unwrap();
    }

    fn write_project(file: &Path, id: &str) {
        let store = open(file);
        add_project(&store, id);
        store.shutdown().unwrap();
    }

    fn closed(file: &Path, mode: &str, project: &str, sql: &str) {
        let mut child = source_fixture(file, mode, project, sql);
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }

    fn release(mut source: std::process::Child) {
        drop(source.stdin.take());
        assert!(source.wait().unwrap().success());
    }

    fn staging(directory: &Path) -> Vec<String> {
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(".stable-import-"))
            .collect()
    }

    async fn client(url: &str, password: &str) -> support::Client {
        let address = url.strip_prefix("http://").unwrap().parse().unwrap();
        let auth = format!("Basic {}", base64(format!("ycoding:{password}").as_bytes()));
        support::Client::open(address, &[("Authorization", auth)])
            .await
            .unwrap()
    }

    async fn create_session(url: &str, password: &str, directory: &Path) -> String {
        let mut client = client(url, password).await;
        let created: v5::SessionCreateResult = support::wire::ask(
            &mut client,
            "session.create",
            support::wire::location_scope(utf8(directory)),
            v5::SessionCreateRequest {
                payload: v5::SessionCreateRequestPayload {
                    id: None,
                    parent_id: None,
                    agent: None,
                    model: None,
                    location: Some(v5::LocationRef {
                        directory: support::text(utf8(directory)),
                        workspace_id: None,
                    }),
                    title: None,
                    scope: None,
                },
            },
        )
        .await;
        support::units(&created.data.id)
    }

    async fn session_is_unknown(url: &str, password: &str, id: &str) {
        let mut client = client(url, password).await;
        let missing: v5::SessionNotFoundError = support::wire::refuse(
            &mut client,
            "session.get",
            support::session_scope(id),
            v5::SessionGetRequest {
                params: v5::SessionGetRequestParams {
                    session_id: support::text(id),
                },
            },
        )
        .await;
        assert_eq!(support::units(&missing.session_id), id);
    }

    fn data(
        value: &ycoding_core::ycoding_schema::JsonValue,
    ) -> &ycoding_core::ycoding_schema::JsonValue {
        let ycoding_core::ycoding_schema::JsonValue::Object(fields) = value else {
            panic!("expected an object");
        };
        fields.get(&"data".into()).expect("expected data")
    }

    fn check_rename(value: &ycoding_core::ycoding_schema::JsonValue, id: &str, title: &str) {
        assert_eq!(string(value, "type"), "session.renamed");
        assert_eq!(string(data(value), "sessionID"), id);
        assert_eq!(string(data(value), "title"), title);
    }

    async fn held_readers(history: usize, rounds: usize) -> (u32, [Vec<u128>; 4]) {
        use ycoding_client::{Client, Endpoint, Scope, from_json, to_json};
        use ycoding_core::ycoding_schema::parse_json;

        let directory = Directory::new();
        let project = directory.0.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let (runtime, url, password, _) = service(&directory, "local");
        let id = create_session(&url, &password, &project).await;
        let endpoint = Endpoint::registered(&directory.registration("local")).unwrap();
        let client = Client::connect(endpoint).await.unwrap();
        assert!(client.supports_tracks());
        assert_eq!(client.pid(), runtime.child.id());
        let scope = || Scope::Session(id.clone());
        let params =
            from_json(parse_json(&format!(r#"{{"params":{{"sessionID":"{id}"}}}}"#)).unwrap());
        let rename = |n: usize| {
            let input = format!(
                r#"{{"params":{{"sessionID":"{id}"}},"payload":{{"title":"pressure-{n:03}"}}}}"#
            );
            client.call(
                "session.rename",
                scope(),
                from_json(parse_json(&input).unwrap()),
            )
        };
        let samples = ycoding_core::exec::timeout(Duration::from_secs(60), async {
            let mut slow = client.subscribe_session(&id).await.unwrap();
            for n in 0..history {
                rename(n).await.unwrap();
            }
            let mut replay = client.subscribe_session_log(&id).await.unwrap();
            let mut samples: [Vec<u128>; 4] = Default::default();
            for n in history..history + rounds {
                let started = Instant::now();
                let (health, read, write, dashboard) = futures_util::join!(
                    async {
                        client
                            .call(
                                "health.get",
                                Scope::Machine,
                                from_json(parse_json("{}").unwrap()),
                            )
                            .await
                            .unwrap();
                        started.elapsed()
                    },
                    async {
                        let result = client
                            .call("session.get", scope(), params.clone())
                            .await
                            .unwrap();
                        let elapsed = started.elapsed();
                        assert_eq!(string(data(&to_json(result).unwrap()), "id"), id);
                        elapsed
                    },
                    async {
                        rename(n).await.unwrap();
                        started.elapsed()
                    },
                    async {
                        client
                            .call(
                                "usage.dashboard",
                                Scope::Machine,
                                from_json(parse_json(r#"{"payload":{}}"#).unwrap()),
                            )
                            .await
                            .unwrap();
                        started.elapsed()
                    },
                );
                for (times, elapsed) in samples.iter_mut().zip([health, read, write, dashboard]) {
                    times.push(elapsed.as_micros());
                }
            }
            let mut count = 0;
            while let Some(item) = replay.next().await.unwrap() {
                let value = to_json(item).unwrap();
                if string(&value, "type") == "session.renamed" {
                    check_rename(&value, &id, &format!("pressure-{count:03}"));
                    count += 1;
                }
            }
            assert_eq!(count, history);
            assert!(replay.cursor().is_some());
            for n in 0..history + rounds {
                let item = slow.next().await.unwrap().unwrap();
                check_rename(&to_json(item).unwrap(), &id, &format!("pressure-{n:03}"));
            }
            samples
        })
        .await
        .expect("managed pressure stalled");
        client.shutdown().await.unwrap();
        stop(runtime);
        (client.pid(), samples)
    }

    #[compio::test]
    async fn held_live_and_replay_consumers_preserve_order_during_concurrent_calls() {
        let (_, samples) = held_readers(65, 2).await;
        assert!(samples.iter().all(|values| values.len() == 2));
    }

    #[compio::test]
    #[ignore = "release latency during unconsumed replay, live delivery, writes and analytics"]
    async fn managed_recovery_pressure() {
        let (pid, samples) = held_readers(96, 32).await;
        for (kind, mut times) in ["health", "get", "rename", "dashboard"]
            .into_iter()
            .zip(samples)
        {
            times.sort_unstable();
            let p = |pct: usize| times[(pct * times.len()).div_ceil(100) - 1];
            eprintln!(
                "managed_pressure_us pid={} kind={kind} count={} p50={} p95={} p99={} max={}",
                pid,
                times.len(),
                p(50),
                p(95),
                p(99),
                p(100)
            );
            if kind == "rename" {
                assert!(p(95) <= 50_000);
            }
        }
    }

    #[compio::test]
    async fn service_is_ready_while_a_previous_owner_runs_and_recovers_its_task_after_it_exits() {
        use ycoding_core::{
            ycoding_schema::{model, parse_json, tool_invocation},
            ycoding_store::session::{Document, Task, TaskTable},
        };
        let directory = Directory::new();
        let project = directory.0.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let (runtime, url, password, _) = service(&directory, "local");
        let parent = create_session(&url, &password, &project).await;
        let child = create_session(&url, &password, &project).await;
        stop(runtime);

        let mut previous = Command::new("/bin/sleep").arg("120").spawn().unwrap();
        let owner = ycoding_core::platform::shell::ledger::identify(previous.id())
            .await
            .unwrap();
        let file = directory.0.join("data/ycoding/ycoding-local.redb");
        let open = || {
            Store::open(
                &file,
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
            )
            .unwrap()
        };
        let store = open();
        let source = tool_invocation::Source::External(tool_invocation::ExternalSource {
            invocation_id: "inv_previous".into(),
        });
        let task = Task {
            session_id: child.as_str().into(),
            parent_id: parent.as_str().into(),
            parent_assistant_message_id: None,
            tool_call_id: None,
            source: Some(Document::from_domain(&source).unwrap()),
            invocation_id: Some("inv_previous".into()),
            input_id: "msg_previous".into(),
            description: "previous work".into(),
            agent: "build".into(),
            model: Document::<model::Ref>::new(
                parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            prompt_digest: "digest".into(),
            background: 1,
            delivery: "steer".into(),
            state: "running".into(),
            progress: None,
            progress_time: None,
            question_id: None,
            question: None,
            question_data: None,
            question_time: None,
            attempt_started: 0,
            owner_pid: Some(i64::from(owner.pid)),
            owner_started: Some(owner.started.clone().into()),
            revision: 1,
            time_created: 1,
            time_updated: 1,
            usage_anchor: None,
        };
        store
            .submit(move |tx| TaskTable::insert(tx, &task))
            .unwrap()
            .await
            .unwrap();
        store.shutdown().unwrap();

        let state = || {
            let store = open();
            let state = store
                .snapshot()
                .unwrap()
                .scan::<TaskTable>(Bound::Unbounded, Bound::Unbounded, 10)
                .unwrap()
                .remove(0)
                .state;
            store.shutdown().unwrap();
            state
        };
        let restarted = Instant::now();
        let (runtime, _, _, _) = service(&directory, "local");
        assert!(
            restarted.elapsed() < Duration::from_secs(30),
            "readiness waited for the previous owner: {:?}",
            restarted.elapsed()
        );
        stop(runtime);
        assert_eq!(state().as_str(), Some("running"));

        let (runtime, _, _, _) = service(&directory, "local");
        previous.kill().unwrap();
        previous.wait().unwrap();
        std::thread::sleep(Duration::from_secs(5));
        stop(runtime);
        assert_eq!(state().as_str(), Some("lost"));
    }

    #[compio::test]
    async fn restarted_runtime_recovers_session_events_after_the_saved_cursor() {
        use prost::Message;
        let directory = Directory::new();
        let project = directory.0.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let (runtime, url, password, _) = service(&directory, "local");
        let registration = directory.registration("local");
        let stale = ycoding_client::Endpoint::registered(&registration).unwrap();
        let session = create_session(&url, &password, &project).await;
        let scope = support::session_scope(&session);
        let mut live = client(&url, &password).await;
        let request = live
            .send(
                "event.subscribe",
                v5::Scope {
                    target: Some(v5::scope::Target::Global(v5::Empty {})),
                },
                v5::EventSubscribeRequest {
                    scope: scope.clone(),
                }
                .encode_to_vec(),
            )
            .await;
        let sub = live.subscribe_events(&request, scope.clone()).await;
        let mut positions = Vec::new();
        for title in ["cursor", "after-cursor"] {
            let _: v5::SessionRenameResult = support::wire::ask(
                &mut live,
                "session.rename",
                scope.clone(),
                v5::SessionRenameRequest {
                    params: v5::SessionRenameRequestParams {
                        session_id: support::text(&session),
                    },
                    payload: v5::SessionRenameRequestPayload {
                        title: support::text(title),
                    },
                },
            )
            .await;
            let position = ycoding_core::exec::timeout(Duration::from_secs(10), async {
                loop {
                    for batch in live.batches.drain(..) {
                        assert_eq!(batch.subscription_id, sub);
                        for record in batch.events {
                            let public =
                                v5::PublicEvent::decode(record.event.payload.as_slice()).unwrap();
                            if matches!(
                                public.kind,
                                Some(v5::public_event::Kind::SessionRenamed(_))
                            ) {
                                return (record.event_id, record.durable.unwrap().sequence);
                            }
                        }
                    }
                    live.step().await;
                    assert!(live.close.is_none());
                }
            })
            .await
            .unwrap();
            positions.push(position);
        }
        drop(live);
        stop(runtime);

        let (runtime, url, password, _) = service(&directory, "local");
        let reachable = std::time::Instant::now();
        assert!(matches!(
            ycoding_client::Client::connect(stale).await,
            Err(ycoding_client::Error::IdentityMismatch)
        ));
        let replacement = ycoding_client::Client::connect(
            ycoding_client::Endpoint::registered(&registration).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(replacement.pid(), runtime.child.id());
        assert!(replacement.supports_tracks());
        let handshake = reachable.elapsed();
        let mut current = replacement.subscribe_session(&session).await.unwrap();
        let mut restored = client(&url, &password).await;
        let cursor = positions[0].1;
        let request = restored
            .send(
                "session.log",
                scope.clone(),
                v5::SessionLogRequest {
                    params: v5::SessionLogRequestParams {
                        session_id: support::text(&session),
                    },
                    query: v5::SessionLogRequestQuery {
                        after: Some(cursor),
                        follow: Some(false),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let replay = restored.subscribe_log(&request, scope).await;
        ycoding_core::exec::timeout(Duration::from_secs(10), async {
            while !restored.ended.contains(&replay) {
                restored.step().await;
                assert!(restored.close.is_none());
            }
        })
        .await
        .unwrap();
        let (sync, records): (Vec<_>, Vec<_>) = restored
            .batches
            .drain(..)
            .filter(|batch| batch.subscription_id == replay)
            .flat_map(|batch| batch.events)
            .filter_map(|record| record.durable.map(|p| (record.event_id, p.sequence)))
            .partition(|(id, _)| id.starts_with("log-synced-"));
        assert_eq!(sync.len(), 1);
        assert_eq!(sync[0].1, records.last().unwrap().1);
        assert!(records.iter().all(|(_, seq)| *seq > cursor));
        assert!(records.windows(2).all(|pair| pair[0].1 < pair[1].1));
        assert_eq!(
            records
                .iter()
                .filter(|record| **record == positions[1])
                .count(),
            1
        );
        let replayed = reachable.elapsed();
        let _: v5::SessionRenameResult = support::wire::ask(
            &mut restored,
            "session.rename",
            support::session_scope(&session),
            v5::SessionRenameRequest {
                params: v5::SessionRenameRequestParams {
                    session_id: support::text(&session),
                },
                payload: v5::SessionRenameRequestPayload {
                    title: support::text("after-restart"),
                },
            },
        )
        .await;
        let event = ycoding_core::exec::timeout(std::time::Duration::from_secs(5), current.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let delivered = reachable.elapsed();
        check_rename(
            &ycoding_client::to_json(event).unwrap(),
            &session,
            "after-restart",
        );
        eprintln!(
            "managed_restart_us pid={} handshake={} replay={} live={}",
            runtime.child.id(),
            handshake.as_micros(),
            replayed.as_micros(),
            delivered.as_micros()
        );
        replacement.shutdown().await.unwrap();
        stop(runtime);
    }

    #[compio::test]
    async fn remove_with_missing_recorded_directory() {
        let directory = Directory::new();
        let location = mkdir(&directory.0.join("member"), 0o700);
        let (runtime, url, password, _) = serve(&directory, "local", &[]);
        let id = create_session(&url, &password, &location).await;
        stop(runtime);
        std::fs::remove_dir(&location).unwrap();
        let (runtime, url, password, _) = serve(&directory, "local", &[]);
        let mut client = client(&url, &password).await;
        let _: v5::SessionRemoveResult = support::wire::ask(
            &mut client,
            "session.remove",
            support::session_scope(&id),
            v5::SessionRemoveRequest {
                params: v5::SessionRemoveRequestParams {
                    command_id: None,
                    session_id: support::text(&id),
                },
            },
        )
        .await;
        assert!(!location.exists());
        drop(client);
        stop(runtime);
    }

    #[compio::test]
    async fn archive_with_missing_recorded_directory() {
        let directory = Directory::new();
        let location = mkdir(&directory.0.join("member"), 0o700);
        let (runtime, url, password, _) = serve(&directory, "local", &[]);
        let id = create_session(&url, &password, &location).await;
        stop(runtime);
        std::fs::remove_dir(&location).unwrap();
        let (runtime, url, password, _) = serve(&directory, "local", &[]);
        let mut client = client(&url, &password).await;
        let _: v5::SessionArchiveResult = support::wire::ask(
            &mut client,
            "session.archive",
            support::session_scope(&id),
            v5::SessionArchiveRequest {
                params: v5::SessionArchiveRequestParams {
                    session_id: support::text(&id),
                },
                payload: None,
            },
        )
        .await;
        let result: v5::SessionGetResult = support::wire::ask(
            &mut client,
            "session.get",
            support::session_scope(&id),
            v5::SessionGetRequest {
                params: v5::SessionGetRequestParams {
                    session_id: support::text(&id),
                },
            },
        )
        .await;
        assert!(result.data.time.archived.is_some());
        assert!(result.data.time.removed.is_none());
        assert!(!location.exists());
        let archived_at = result.data.time.archived;
        let _: v5::SessionArchiveResult = support::wire::ask(
            &mut client,
            "session.archive",
            support::session_scope(&id),
            v5::SessionArchiveRequest {
                params: v5::SessionArchiveRequestParams {
                    session_id: support::text(&id),
                },
                payload: Some(v5::SessionArchiveRequestPayload {
                    removed: Some(true),
                }),
            },
        )
        .await;
        let removed: v5::SessionGetResult = support::wire::ask(
            &mut client,
            "session.get",
            support::session_scope(&id),
            v5::SessionGetRequest {
                params: v5::SessionGetRequestParams {
                    session_id: support::text(&id),
                },
            },
        )
        .await;
        assert_eq!(removed.data.time.archived, archived_at);
        assert!(removed.data.time.removed.is_some());
        assert!(!location.exists());
        let _: v5::SessionUnarchiveResult = support::wire::ask(
            &mut client,
            "session.unarchive",
            support::session_scope(&id),
            v5::SessionUnarchiveRequest {
                params: v5::SessionUnarchiveRequestParams {
                    session_id: support::text(&id),
                },
            },
        )
        .await;
        let restored: v5::SessionGetResult = support::wire::ask(
            &mut client,
            "session.get",
            support::session_scope(&id),
            v5::SessionGetRequest {
                params: v5::SessionGetRequestParams {
                    session_id: support::text(&id),
                },
            },
        )
        .await;
        assert!(restored.data.time.archived.is_none());
        assert!(restored.data.time.removed.is_none());
        assert!(!location.exists());
        drop(client);
        stop(runtime);
    }

    #[test]
    fn paths_output_ignores_the_store_variables() {
        for channel in ["beta", "dev"] {
            let directory = Directory::new();
            let targets = mkdir(&directory.0.join("targets"), 0o755);
            let target = targets.join("custom.redb");
            let source = directory.0.join("sources/legacy.db");
            closed(&source, "plain", "prj_paths", "");
            let plain = configured(&directory, channel, &[])
                .arg("--paths")
                .output()
                .unwrap();
            let selected = configured(
                &directory,
                channel,
                &[
                    ("YCODING_DB", utf8(&target)),
                    ("YCODING_SQLITE_IMPORT_SOURCE", utf8(&source)),
                    ("YCODING_DISABLE_CHANNEL_DB", "1"),
                ],
            )
            .arg("--paths")
            .output()
            .unwrap();
            assert!(plain.status.success(), "{channel}");
            assert!(selected.status.success(), "{channel}");
            assert_eq!(plain.stdout, selected.stdout, "{channel}");
        }
    }

    fn location_case(directory: &Directory, case: &str) -> PathBuf {
        let targets = mkdir(&directory.0.join("targets"), 0o755);
        match case {
            "absent-parent" => targets.join("missing/custom.redb"),
            "parent-file" => {
                std::fs::write(targets.join("file"), b"synthetic").unwrap();
                targets.join("file/custom.redb")
            }
            "parent-symlink" => {
                let real = mkdir(&targets.join("real"), 0o755);
                symlink(&real, targets.join("link")).unwrap();
                targets.join("link/custom.redb")
            }
            "directory" => mkdir(&targets.join("custom.redb"), 0o755),
            "symlink" => {
                native(&targets.join("other.redb"), "prj_other");
                symlink(targets.join("other.redb"), targets.join("custom.redb")).unwrap();
                targets.join("custom.redb")
            }
            _ => panic!("unknown case {case}"),
        }
    }

    #[test]
    fn unusable_explicit_targets_are_refused_before_side_effects() {
        for case in [
            "absent-parent",
            "parent-file",
            "parent-symlink",
            "directory",
            "symlink",
        ] {
            for with_source in [false, true] {
                let directory = Directory::new();
                let target = location_case(&directory, case);
                let source = directory.0.join("sources/legacy.db");
                if with_source {
                    closed(&source, "plain", "prj_legacy", "");
                }
                let environment =
                    variables(Some(utf8(&target)), with_source.then(|| utf8(&source)));
                refused(&directory, "local", &environment);
                assert_eq!(mode(&directory.0.join("targets")), 0o755, "{case}");
            }
        }
    }

    #[test]
    fn sqlite_target_is_refused_with_a_dedicated_diagnostic_and_left_unchanged() {
        let directory = Directory::new();
        let targets = mkdir(&directory.0.join("targets"), 0o755);
        let target = targets.join("custom.redb");
        closed(&target, "plain", "prj_target_sentinel", "");
        let source = directory.0.join("sources/legacy.db");
        closed(&source, "plain", "prj_legacy", "");
        for with_source in [false, true] {
            let environment = variables(Some(utf8(&target)), with_source.then(|| utf8(&source)));
            let stderr = refused(&directory, "local", &environment).to_lowercase();
            assert!(stderr.contains("sqlite"), "{stderr}");
            assert!(!stderr.contains("prj_target_sentinel"), "{stderr}");
        }
    }

    #[compio::test]
    async fn memory_store_keeps_no_files_and_forgets_data_after_restart() {
        for (channel, data, state, tmp) in [
            ("local", "data/ycoding", "state/ycoding", "tmp/ycoding"),
            (
                "beta",
                "data/ycoding-beta",
                "state/ycoding-beta",
                "tmp/ycoding-beta",
            ),
        ] {
            let directory = Directory::new();
            let stable = directory.0.join("data/ycoding/ycoding.db");
            closed(&stable, "plain", "prj_stable", "");
            let hash = digest(&stable);
            let workspace = mkdir(&directory.0.join("project"), 0o755);
            let environment = [("YCODING_DB", ":memory:")];

            let (runtime, url, password, _) = serve(&directory, channel, &environment);
            let id = create_session(&url, &password, &workspace).await;
            assert_eq!(
                store_files(&directory.0.join(data)),
                Vec::<String>::new(),
                "{channel}: no store, lease, analytics, marker, journal or backup file"
            );
            assert_eq!(
                store_files(&directory.0.join(state)),
                vec![format!("{}.lock", service_filename(channel))]
            );
            stop(runtime);
            assert_eq!(store_files(&directory.0.join(data)), Vec::<String>::new());
            assert_eq!(
                store_files(&directory.0.join(state)),
                vec![format!("{}.lock", service_filename(channel))]
            );
            assert!(
                tree(&directory.0.join("tmp"))
                    .keys()
                    .all(|name| !name.contains('/')),
                "{channel}: the private analytics directory under {tmp} is removed after stop"
            );
            assert_eq!(
                digest(&stable),
                hash,
                "{channel}: the stable SQLite stays untouched"
            );

            let temporary = directory.0.join(tmp);
            std::fs::write(
                temporary.join("analytics-other.retained.json"),
                b"other run",
            )
            .unwrap();
            let neighbors = tree(&temporary);
            let (runtime, url, password, _) = serve(&directory, channel, &environment);
            session_is_unknown(&url, &password, &id).await;
            stop(runtime);
            assert_eq!(store_files(&directory.0.join(data)), Vec::<String>::new());
            assert_eq!(digest(&stable), hash);
            assert_eq!(tree(&temporary), neighbors, "{channel}: scratch isolation");
        }
    }

    #[test]
    fn absolute_target_hosts_the_store_with_companions_beside_it() {
        for channel in ["local", "beta"] {
            let directory = Directory::new();
            let stable = directory.0.join("data/ycoding/ycoding.db");
            closed(&stable, "plain", "prj_stable", "");
            let stable_hash = digest(&stable);
            let (slot, slot_name) = if channel == "beta" {
                (
                    directory.0.join("data/ycoding-beta/ycoding.redb"),
                    "ycoding-beta/ycoding.redb",
                )
            } else {
                (
                    directory.0.join("data/ycoding/ycoding-local.redb"),
                    "ycoding/ycoding-local.redb",
                )
            };
            mkdir(slot.parent().unwrap(), 0o700);
            native(&slot, "prj_slot");
            let targets = mkdir(&directory.0.join("targets"), 0o755);
            let target = targets.join("custom.redb");
            let environment = [("YCODING_DB", utf8(&target))];

            let (runtime, ..) = serve(&directory, channel, &environment);
            assert!(target.is_file(), "{channel}");
            assert!(
                targets.join("custom.redb.runtime.lock").is_file(),
                "{channel}: the lease sits beside the target"
            );
            stop(runtime);
            assert_eq!(projects(&target), Vec::<String>::new(), "{channel}");
            assert_eq!(
                store_files(&directory.0.join("data")),
                vec![
                    slot_name.to_string(),
                    format!("{slot_name}.storage-budget.lock"),
                ],
                "{channel}: no slot companion appears"
            );
            assert_eq!(
                store_files(&directory.0.join("state")),
                vec![format!(
                    "{}/{}.lock",
                    ycoding_runtime::launch::namespace(channel),
                    service_filename(channel)
                )]
            );
            assert_eq!(projects(&slot), ["prj_slot"], "{channel}");
            assert_eq!(digest(&stable), stable_hash, "{channel}");
            assert_eq!(mode(&targets), 0o755, "{channel}");

            write_project(&target, "prj_kept");
            let (runtime, ..) = serve(&directory, channel, &environment);
            stop(runtime);
            assert_eq!(projects(&target), ["prj_kept"], "{channel}");
            assert!(!targets.join("custom.redb.stable-import-v1.json").exists());
        }
    }

    #[test]
    fn existing_native_target_is_opened_and_never_imported_without_a_source() {
        let directory = Directory::new();
        let stable = directory.0.join("data/ycoding/ycoding.db");
        closed(&stable, "plain", "prj_stable", "");
        let stable_hash = digest(&stable);
        let targets = mkdir(&directory.0.join("targets"), 0o755);
        let target = targets.join("custom.redb");
        native(&target, "prj_existing");
        let (runtime, ..) = serve(&directory, "local", &[("YCODING_DB", utf8(&target))]);
        stop(runtime);
        assert_eq!(projects(&target), ["prj_existing"]);
        assert!(!targets.join("custom.redb.stable-import-v1.json").exists());
        assert_eq!(digest(&stable), stable_hash);
    }

    #[test]
    fn distinct_targets_run_side_by_side_and_one_target_has_one_lease() {
        let directory = Directory::new();
        let targets = mkdir(&directory.0.join("targets"), 0o755);
        let first = targets.join("first.redb");
        let second = targets.join("second.redb");
        let (one, ..) = serve(&directory, "local", &[("YCODING_DB", utf8(&first))]);
        let (two, ..) = serve(&directory, "dev", &[("YCODING_DB", utf8(&second))]);
        let (three, ..) = serve(&directory, "slot", &[]);
        assert!(first.is_file() && second.is_file());
        assert!(directory.0.join("data/ycoding/ycoding-slot.redb").is_file());
        assert!(directory.0.join("data/ycoding/runtime-slot.lock").is_file());
        assert!(!directory.0.join("data/ycoding/runtime.lock").exists());
        let mut contender = Runtime::spawn(
            configured(&directory, "contend", &[("YCODING_DB", utf8(&first))]),
            &SERVE,
        );
        assert!(
            contender.wait().success(),
            "the second runtime on one target yields"
        );
        assert!(!directory.registration("contend").exists());
        stop(three);
        stop(two);
        stop(one);
    }

    #[test]
    fn direct_child_targets_of_a_fresh_roots_data_are_accepted() {
        for (channel, data) in [
            ("latest", "data/ycoding"),
            ("local", "data/ycoding"),
            ("beta", "data/ycoding-beta"),
        ] {
            for absolute in [false, true] {
                let directory = Directory::new();
                if channel == "beta" {
                    closed(
                        &directory.0.join("data/ycoding/ycoding.db"),
                        "plain",
                        "prj_stable",
                        "",
                    );
                }
                let root = directory.0.join(data);
                let target = root.join("custom.redb");
                let value = if absolute {
                    utf8(&target)
                } else {
                    "custom.redb"
                };
                let (runtime, ..) = serve(&directory, channel, &[("YCODING_DB", value)]);
                stop(runtime);
                let label = format!("{channel} absolute={absolute}");
                assert!(target.is_file(), "{label}");
                assert!(root.join("custom.redb.runtime.lock").is_file(), "{label}");
                assert!(!root.join("core.redb").exists(), "{label}");
                assert!(!root.join("ycoding.redb").exists(), "{label}");
                assert!(!root.join("ycoding-local.redb").exists(), "{label}");
                assert!(!root.join("runtime.lock").exists(), "{label}");
                assert!(!root.join("runtime-local.lock").exists(), "{label}");
                assert!(!root.join("analytics").exists(), "{label}");
                assert_eq!(projects(&target), Vec::<String>::new(), "{label}");
                assert_eq!(
                    store_files(&directory.0.join("state")),
                    vec![format!(
                        "{}/{}.lock",
                        ycoding_runtime::launch::namespace(channel),
                        service_filename(channel)
                    )],
                    "{label}"
                );
            }
        }
    }

    #[test]
    fn other_missing_target_parents_are_refused_before_side_effects() {
        for (channel, data) in [("latest", "data/ycoding"), ("beta", "data/ycoding-beta")] {
            for case in [
                "sub/x.redb",
                "../x.redb",
                "sub/../x.redb",
                "ABSOLUTE-NESTED",
                "ABSOLUTE-DOTDOT",
                "ABSOLUTE-ELSEWHERE",
            ] {
                let directory = Directory::new();
                let nested = directory.0.join(data).join("sub/x.redb");
                let dotdot = directory.0.join(data).join("sub/../x.redb");
                let elsewhere = directory.0.join("elsewhere/x.redb");
                let value = match case {
                    "ABSOLUTE-NESTED" => utf8(&nested),
                    "ABSOLUTE-DOTDOT" => utf8(&dotdot),
                    "ABSOLUTE-ELSEWHERE" => utf8(&elsewhere),
                    relative => relative,
                };
                refused(&directory, channel, &[("YCODING_DB", value)]);
                assert!(!directory.0.join("data").exists(), "{channel} {case}");
                assert!(!directory.0.join("elsewhere").exists(), "{channel} {case}");
            }
        }
    }

    #[test]
    fn target_equal_to_the_slot_path_behaves_exactly_like_unset() {
        for aliased in [false, true] {
            let directory = Directory::new();
            let real = directory.0.join(if aliased { "realdata" } else { "data" });
            if aliased {
                mkdir(&real, 0o755);
                symlink(&real, directory.0.join("data")).unwrap();
            }
            closed(
                &directory.0.join("data/ycoding/ycoding.db"),
                "plain",
                "prj_imported",
                "",
            );
            let target = real.join("ycoding-beta/ycoding.redb");
            let (runtime, ..) = serve(&directory, "beta", &[("YCODING_DB", utf8(&target))]);
            stop(runtime);
            let slot = directory.0.join("data/ycoding-beta");
            assert_eq!(
                projects(&slot.join("ycoding.redb")),
                Vec::<String>::new(),
                "{aliased}"
            );
            assert!(!provenance(&slot.join("ycoding.redb")));
            assert!(
                !directory
                    .0
                    .join("state/ycoding-beta/stable-import-v1.json")
                    .exists(),
                "{aliased}: the slot never imports without an explicit source"
            );
            assert!(slot.join("runtime.lock").is_file(), "{aliased}");
            assert!(
                !slot.join("ycoding.redb.runtime.lock").exists(),
                "{aliased}"
            );
            assert!(!slot.join("ycoding.redb.stable-import-v1.json").exists());
        }
    }

    #[test]
    fn slot_path_identity_holds_for_stable_channels() {
        for channel in ["latest", "prod"] {
            for aliased in [false, true] {
                let directory = Directory::new();
                let real = directory.0.join(if aliased { "realdata" } else { "data" });
                if aliased {
                    mkdir(&real, 0o755);
                    symlink(&real, directory.0.join("data")).unwrap();
                }
                closed(
                    &directory.0.join("data/ycoding/ycoding.db"),
                    "plain",
                    "prj_stable",
                    "",
                );
                let target = real.join("ycoding/core.redb");
                let (runtime, ..) = serve(&directory, channel, &[("YCODING_DB", utf8(&target))]);
                stop(runtime);
                let root = directory.0.join("data/ycoding");
                assert!(target.is_file(), "{channel} {aliased}");
                assert!(root.join("runtime.lock").is_file(), "{channel} {aliased}");
                assert!(
                    !root.join("core.redb.runtime.lock").exists(),
                    "{channel} {aliased}"
                );
                assert!(!root.join("ycoding.redb").exists(), "{channel} {aliased}");
                assert!(!root.join(format!("ycoding-{channel}.redb")).exists());
                assert_eq!(
                    projects(&target),
                    Vec::<String>::new(),
                    "{channel} {aliased}"
                );
                assert!(
                    !directory
                        .0
                        .join("state/ycoding/stable-import-v1.json")
                        .exists(),
                    "{channel}: the stable slot has no import marker"
                );
            }
        }
    }

    #[test]
    fn stable_default_slot_is_native_and_preserves_an_existing_store() {
        for channel in ["latest", "prod"] {
            let directory = Directory::new();
            let stable = directory.0.join("data/ycoding/ycoding.db");
            closed(&stable, "plain", "prj_stable", "");
            let hash = source_set(&stable);
            let (runtime, ..) = serve(&directory, channel, &[]);
            stop(runtime);
            let root = directory.0.join("data/ycoding");
            assert_eq!(
                projects(&root.join("core.redb")),
                Vec::<String>::new(),
                "{channel}"
            );
            assert!(root.join("runtime.lock").is_file(), "{channel}");
            assert!(!root.join("core.redb.bun-import-v1").exists(), "{channel}");
            assert_eq!(source_set(&stable), hash, "{channel}");
        }
        let directory = Directory::new();
        let stable = directory.0.join("data/ycoding/ycoding.db");
        closed(&stable, "plain", "prj_stable", "");
        let store = directory.0.join("data/ycoding/core.redb");
        native(&store, "prj_stage");
        let previous = directory.0.join("data/ycoding/ycoding.redb");
        native(&previous, "prj_unpublished");
        let previous_hash = digest(&previous);
        let (runtime, ..) = serve(&directory, "latest", &[]);
        stop(runtime);
        assert_eq!(projects(&store), ["prj_stage"]);
        assert!(!store.with_file_name("core.redb.bun-import-v1").exists());
        assert_eq!(digest(&previous), previous_hash);
        let (runtime, ..) = serve(&directory, "latest", &[("YCODING_DB", utf8(&previous))]);
        stop(runtime);
        assert_eq!(projects(&previous), ["prj_unpublished"]);
        assert_eq!(projects(&store), ["prj_stage"]);
    }

    #[test]
    fn exact_selector_values_select_the_stable_slot_on_other_channels() {
        for value in ["1", "true"] {
            let directory = Directory::new();
            let channel_source = directory.0.join("data/ycoding/ycoding-dev.db");
            closed(&channel_source, "plain", "prj_dev", "");
            let stable = directory.0.join("data/ycoding/ycoding.db");
            closed(&stable, "plain", "prj_stable", "");
            let hash = (digest(&channel_source), digest(&stable));
            let (runtime, ..) = serve(&directory, "dev", &[("YCODING_DISABLE_CHANNEL_DB", value)]);
            stop(runtime);
            let root = directory.0.join("data/ycoding");
            assert!(!root.join("runtime-dev.lock").exists(), "{value}");
            assert!(!root.join("analytics-dev").exists(), "{value}");
            assert!(
                !directory
                    .0
                    .join("state/ycoding/stable-import-v1.json")
                    .exists(),
                "{value}: the stable slot never imports automatically"
            );
            assert_eq!(
                projects(&root.join("core.redb")),
                Vec::<String>::new(),
                "{value}"
            );
            assert!(root.join("runtime.lock").is_file(), "{value}");
            assert!(!root.join("ycoding-dev.redb").exists(), "{value}");
            assert!(
                !directory
                    .0
                    .join("state/ycoding/stable-import-dev-v1.json")
                    .exists(),
                "{value}"
            );
            assert_eq!((digest(&channel_source), digest(&stable)), hash, "{value}");
        }
    }

    #[test]
    fn other_selector_values_keep_the_channel_slot() {
        for value in ["TRUE", "yes", "0", ""] {
            let directory = Directory::new();
            closed(
                &directory.0.join("data/ycoding/ycoding-dev.db"),
                "plain",
                "prj_dev",
                "",
            );
            let (runtime, ..) = serve(&directory, "dev", &[("YCODING_DISABLE_CHANNEL_DB", value)]);
            stop(runtime);
            let root = directory.0.join("data/ycoding");
            assert_eq!(
                projects(&root.join("ycoding-dev.redb")),
                Vec::<String>::new(),
                "{value:?}"
            );
            assert!(!root.join("core.redb").exists(), "{value:?}");
            assert!(
                !directory
                    .0
                    .join("state/ycoding/stable-import-dev-v1.json")
                    .exists(),
                "{value:?}"
            );
        }
    }

    #[test]
    fn selector_does_not_change_beta_latest_or_prod() {
        let directory = Directory::new();
        closed(
            &directory.0.join("data/ycoding/ycoding.db"),
            "plain",
            "prj_stable",
            "",
        );
        let (runtime, ..) = serve(&directory, "beta", &[("YCODING_DISABLE_CHANNEL_DB", "1")]);
        stop(runtime);
        assert_eq!(
            projects(&directory.0.join("data/ycoding-beta/ycoding.redb")),
            Vec::<String>::new()
        );
        for channel in ["latest", "prod"] {
            let directory = Directory::new();
            let (runtime, ..) = serve(&directory, channel, &[("YCODING_DISABLE_CHANNEL_DB", "1")]);
            stop(runtime);
            let root = directory.0.join("data/ycoding");
            assert!(root.join("core.redb").is_file(), "{channel}");
            assert!(!root.join(format!("ycoding-{channel}.redb")).exists());
        }
    }

    #[test]
    fn explicit_database_wins_over_the_selector_and_empty_values_are_unset() {
        let directory = Directory::new();
        let targets = mkdir(&directory.0.join("targets"), 0o755);
        let target = targets.join("custom.redb");
        let (runtime, ..) = serve(
            &directory,
            "dev",
            &[
                ("YCODING_DB", utf8(&target)),
                ("YCODING_DISABLE_CHANNEL_DB", "1"),
            ],
        );
        stop(runtime);
        let root = directory.0.join("data/ycoding");
        assert!(target.is_file());
        assert!(!root.join("core.redb").exists());
        assert!(!root.join("ycoding-dev.redb").exists());

        let directory = Directory::new();
        let (runtime, ..) = serve(&directory, "dev", &[("YCODING_DB", "")]);
        stop(runtime);
        let root = directory.0.join("data/ycoding");
        assert!(root.join("ycoding-dev.redb").is_file());
        assert!(!root.join("core.redb").exists());

        let directory = Directory::new();
        let (runtime, ..) = serve(
            &directory,
            "dev",
            &[("YCODING_DB", ""), ("YCODING_DISABLE_CHANNEL_DB", "true")],
        );
        stop(runtime);
        let root = directory.0.join("data/ycoding");
        assert!(root.join("core.redb").is_file());
        assert!(!root.join("ycoding-dev.redb").exists());
    }

    #[test]
    fn other_channel_ignores_its_own_sqlite_and_preserves_the_source() {
        for wal in [false, true] {
            let directory = Directory::new();
            let source = directory.0.join("data/ycoding/ycoding-dev.db");
            let held = source_fixture(&source, if wal { "wal" } else { "plain" }, "prj_dev", "");
            let stable = directory.0.join("data/ycoding/ycoding.db");
            closed(&stable, "plain", "prj_stable", "");
            let before = (source_set(&source), source_set(&stable));
            let (runtime, ..) = serve(&directory, "dev", &[]);
            let root = directory.0.join("data/ycoding");
            let marker = directory.0.join("state/ycoding/stable-import-dev-v1.json");
            assert!(!marker.exists(), "{wal}");
            assert!(root.join("runtime-dev.lock").is_file(), "{wal}");
            assert!(!root.join("runtime.lock").exists(), "{wal}");
            stop(runtime);
            assert!(!root.join("analytics").exists(), "{wal}");
            assert_eq!(
                projects(&root.join("ycoding-dev.redb")),
                Vec::<String>::new(),
                "{wal}"
            );
            assert!(!provenance(&root.join("ycoding-dev.redb")));
            assert!(!root.join("core.redb").exists(), "{wal}");
            assert!(
                !directory
                    .0
                    .join("state/ycoding/stable-import-v1.json")
                    .exists(),
                "{wal}"
            );
            let (runtime, ..) = serve(&directory, "dev", &[]);
            stop(runtime);
            assert!(!marker.exists(), "{wal}: no marker on later starts either");
            assert_eq!(
                projects(&root.join("ycoding-dev.redb")),
                Vec::<String>::new(),
                "{wal}"
            );
            assert_eq!((source_set(&source), source_set(&stable)), before, "{wal}");
            release(held);
        }
    }

    #[test]
    fn channel_names_are_sanitized_in_slot_files() {
        let directory = Directory::new();
        closed(
            &directory.0.join("data/ycoding/ycoding-feat-x-y.db"),
            "plain",
            "prj_feature",
            "",
        );
        let (runtime, ..) = serve(&directory, "feat/x y", &[]);
        let root = directory.0.join("data/ycoding");
        assert!(root.join("runtime-feat-x-y.lock").is_file());
        stop(runtime);
        assert_eq!(
            projects(&root.join("ycoding-feat-x-y.redb")),
            Vec::<String>::new()
        );
        assert!(
            !directory
                .0
                .join("state/ycoding/stable-import-feat-x-y-v1.json")
                .exists()
        );
    }

    #[test]
    fn channels_that_sanitize_alike_share_one_slot() {
        let directory = Directory::new();
        closed(
            &directory.0.join("data/ycoding/ycoding-a-b.db"),
            "plain",
            "prj_shared",
            "",
        );
        let (first, ..) = serve(&directory, "a/b", &[]);
        let mut contender = Runtime::spawn(configured(&directory, "a-b", &[]), &SERVE);
        assert!(
            contender.wait().success(),
            "both channels contend on one lease"
        );
        assert!(!directory.registration("a-b").exists());
        stop(first);
        let (second, ..) = serve(&directory, "a-b", &[]);
        stop(second);
        let root = directory.0.join("data/ycoding");
        assert_eq!(
            projects(&root.join("ycoding-a-b.redb")),
            Vec::<String>::new()
        );
    }

    #[test]
    fn other_channel_slots_and_the_stable_slot_run_side_by_side_with_separate_leases() {
        let directory = Directory::new();
        let (dev, ..) = serve(&directory, "dev", &[]);
        let (local, ..) = serve(&directory, "local", &[]);
        let (stable, ..) = serve(&directory, "latest", &[]);
        let (beta, ..) = serve(&directory, "beta", &[]);
        let root = directory.0.join("data/ycoding");
        for lease in ["runtime-dev.lock", "runtime-local.lock", "runtime.lock"] {
            assert!(root.join(lease).is_file(), "{lease}");
        }
        assert!(directory.0.join("data/ycoding-beta/runtime.lock").is_file());
        assert!(root.join("ycoding-dev.redb").is_file());
        assert!(root.join("ycoding-local.redb").is_file());
        assert!(root.join("core.redb").is_file());
        assert!(directory.0.join("data/ycoding-beta/ycoding.redb").is_file());
        let registration = std::fs::read_to_string(directory.registration("dev")).unwrap();
        let mut contender = Runtime::spawn(configured(&directory, "dev", &[]), &SERVE);
        assert!(contender.wait().success(), "the same slot has one lease");
        assert_eq!(
            std::fs::read_to_string(directory.registration("dev")).unwrap(),
            registration
        );
        for runtime in [dev, local, stable, beta] {
            stop(runtime);
        }
    }

    #[test]
    fn other_channel_never_imports_a_source_created_after_first_start() {
        let directory = Directory::new();
        let marker = directory
            .0
            .join("state/ycoding/stable-import-local-v1.json");
        let (first, ..) = serve(&directory, "local", &[]);
        stop(first);
        assert!(!marker.exists());
        let source = source_fixture(
            &directory.0.join("data/ycoding/ycoding-local.db"),
            "plain",
            "prj_late",
            "",
        );
        let (second, ..) = serve(&directory, "local", &[]);
        stop(second);
        assert!(!marker.exists());
        assert_eq!(
            projects(&directory.0.join("data/ycoding/ycoding-local.redb")),
            Vec::<String>::new()
        );
        release(source);
    }

    #[test]
    fn invalid_other_channel_source_is_ignored() {
        let directory = Directory::new();
        let source = directory.0.join("data/ycoding/ycoding-dev.db");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"not SQLite").unwrap();
        let (runtime, ..) = serve(&directory, "dev", &[]);
        stop(runtime);
        assert_eq!(std::fs::read(&source).unwrap(), b"not SQLite");
        assert!(directory.0.join("data/ycoding/ycoding-dev.redb").is_file());
        assert!(
            !directory
                .0
                .join("state/ycoding/stable-import-dev-v1.json")
                .exists()
        );
    }

    #[test]
    fn explicit_database_target_opens_a_native_store_without_import_files() {
        let directory = Directory::new();
        let targets = mkdir(&directory.0.join("targets"), 0o755);
        let target = targets.join("custom.redb");
        let legacy = directory.0.join("sources/legacy.db");
        closed(&legacy, "plain", "prj_legacy", "");
        let legacy_hash = source_set(&legacy);
        let environment = variables(Some(utf8(&target)), Some(utf8(&legacy)));
        let (runtime, ..) = serve(&directory, "local", &environment);
        assert!(target.is_file());
        assert!(targets.join("custom.redb.runtime.lock").is_file());
        stop(runtime);
        assert_eq!(projects(&target), Vec::<String>::new());
        assert!(!provenance(&target));
        assert_eq!(source_set(&legacy), legacy_hash);
        assert_eq!(
            staging(&targets),
            Vec::<String>::new(),
            "no import staging beside the target"
        );
        assert!(
            store_files(&directory.0)
                .iter()
                .all(|name| !name.contains("stable-import")),
            "no marker, journal or import lock: {:?}",
            store_files(&directory.0)
        );
        write_project(&target, "prj_kept");
        let (runtime, ..) = serve(&directory, "local", &environment);
        stop(runtime);
        assert_eq!(projects(&target), ["prj_kept"]);
        assert_eq!(source_set(&legacy), legacy_hash);
    }

    #[test]
    fn blank_and_unset_channels_resolve_to_local_and_use_its_slot() {
        for variant in ["blank", "unset", "blank-with-selector"] {
            let directory = Directory::new();
            let stable = directory.0.join("data/ycoding/ycoding.db");
            let local = directory.0.join("data/ycoding/ycoding-local.db");
            closed(&stable, "plain", "prj_stable", "");
            closed(&local, "plain", "prj_local", "");
            let hashes = (source_set(&stable), source_set(&local));
            let mut command = configured(&directory, "", &[]);
            if variant == "unset" {
                command.env_remove("YCODING_CHANNEL");
            }
            if variant == "blank-with-selector" {
                command.env("YCODING_DISABLE_CHANNEL_DB", "1");
            }
            let (runtime, ..) = start(&directory, command, "local");
            stop(runtime);
            let root = directory.0.join("data/ycoding");
            let marker = directory
                .0
                .join("state/ycoding/stable-import-local-v1.json");
            if variant == "blank-with-selector" {
                assert_eq!(
                    projects(&root.join("core.redb")),
                    Vec::<String>::new(),
                    "{variant}"
                );
                assert!(root.join("runtime.lock").is_file(), "{variant}");
                assert!(!root.join("ycoding-local.redb").exists(), "{variant}");
                assert!(!root.join("runtime-local.lock").exists(), "{variant}");
                assert!(!marker.exists(), "{variant}");
            } else {
                assert_eq!(
                    projects(&root.join("ycoding-local.redb")),
                    Vec::<String>::new(),
                    "{variant}"
                );
                assert!(root.join("runtime-local.lock").is_file(), "{variant}");
                assert!(!marker.exists(), "{variant}");
                assert!(!root.join("core.redb").exists(), "{variant}");
                assert!(!root.join("runtime.lock").exists(), "{variant}");
            }
            assert_eq!(
                (source_set(&stable), source_set(&local)),
                hashes,
                "{variant}"
            );
        }
    }
}

#[compio::test]
async fn damaged_prepared_histogram_serves_session_inventory_and_recovers_dashboard() {
    use prost::Message;
    use std::ops::Bound;
    use support::{Client, basic, machine, success};
    use ycoding_core::ycoding_schema::parse_json;
    use ycoding_core::ycoding_store::{
        Error, IndexDefinition, Metadata, Options, Store, TableSpec, native, project,
        resources::Request,
        session::{Document, SessionTable},
        usage_cells::{self, Sample, SampleTable},
    };
    use ycoding_protocol::v5;
    struct DamagedSample;
    impl TableSpec for DamagedSample {
        type Record = Sample;
        const NAME: &'static str = SampleTable::NAME;
        const INDEXES: &'static [IndexDefinition] = SampleTable::INDEXES;
        fn primary_key(row: &Sample) -> Vec<u8> {
            SampleTable::primary_key(row)
        }
        fn encode(row: &Sample) -> Result<Vec<u8>, Error> {
            let encoded = SampleTable::encode(row)?;
            let (version, body) =
                ycoding_core::ycoding_store::compression::decode_framed(&encoded)?;
            let mut body = body.into_owned();
            let n = body.len();
            body[n - 8..].fill(0);
            ycoding_core::ycoding_store::compression::encode_framed(version, &body)
        }
        fn decode(bytes: &[u8]) -> Result<Sample, Error> {
            SampleTable::decode(bytes)
        }
        fn index_key(index: &IndexDefinition, row: &Sample) -> Result<Option<Vec<u8>>, Error> {
            SampleTable::index_key(index, row)
        }
    }
    let directory = Directory::new();
    let database = directory.0.join("data/ycoding/core.redb");
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    let store = Store::initialize(
        &database,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([68; 16], 1),
    )
    .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    store
        .submit(move |tx| {
            let mut session = support::record("ses_healthy");
            session.time_updated = now;
            session.time_created = now;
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
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            SessionTable::insert(tx, &session)?;
            support::usage::retained(
                tx,
                &Request {
                    id: "prq_retained".into(),
                    session_id: session.id,
                    input_id: None,
                    assistant_message_id: None,
                    connection_identity_digest: None,
                    source: "step".into(),
                    agent: "build".into(),
                    model: Document::new(
                        parse_json(r#"{"providerID":"fixture","id":"local"}"#).unwrap(),
                    )?,
                    usage_anchor: None,
                    route_id: "test".into(),
                    prompt_cache_key: "abcd1234".into(),
                    system_digest: "system".into(),
                    tool_digest: "tools".into(),
                    request: 1,
                    attempts: 1,
                    invalidation: "first-request".into(),
                    continuation: "full".into(),
                    usage_reported: Some(1),
                    cache_read_reported: None,
                    cache_write_reported: None,
                    timing: Some(Document::new(
                        parse_json(r#"{"generatedTokens":7,"generationDurationNs":1000000000}"#)
                            .unwrap(),
                    )?),
                    cost: Some(0.25),
                    tokens: Document::new(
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
    let client = store.client();
    while usage_cells::consume(&client).unwrap().position.behind() > 0 {}
    while !usage_cells::maintain(&client).unwrap() {}
    store
        .submit(|tx| {
            let samples = tx.scan::<SampleTable>(Bound::Unbounded, Bound::Unbounded, 32)?;
            tx.put::<DamagedSample>(samples.last().unwrap())
        })
        .unwrap()
        .wait()
        .unwrap();
    drop(client);
    store.shutdown().unwrap();
    let mut command = directory.isolated("test-v1", "latest");
    const PASSWORD: &str = "synthetic-recovery-fixture";
    command.env("YCODING_PASSWORD", PASSWORD);
    let mut runtime = Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let address = string(&ready, "url")
        .strip_prefix("http://")
        .unwrap()
        .parse()
        .unwrap();
    let mut client = Client::open(address, &[("authorization", basic(PASSWORD))])
        .await
        .unwrap();
    let listed: v5::SessionListResult = success(
        client
            .call(
                "session.list",
                machine(),
                v5::SessionListRequest {
                    query: Default::default(),
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert_eq!(
        listed
            .data
            .data
            .items
            .iter()
            .map(|s| support::units(&s.id))
            .collect::<Vec<_>>(),
        ["ses_healthy"]
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    loop {
        let report: v5::UsageDashboardResult = success(
            client
                .call(
                    "usage.dashboard",
                    machine(),
                    v5::UsageDashboardRequest {
                        payload: Default::default(),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        match report.data.kind.unwrap() {
            v5::usage_dashboard_info::Kind::Value3(ready) => {
                assert_eq!(ready.summary.logical, 1);
                assert_eq!(ready.summary.cost, Some(0.25));
                break;
            }
            v5::usage_dashboard_info::Kind::Value1(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "dashboard stayed preparing"
                );
                ycoding_core::exec::sleep(std::time::Duration::from_millis(20)).await;
            }
            state => panic!("unexpected dashboard state: {state:?}"),
        }
    }
    drop(client);
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

#[cfg(target_os = "macos")]
#[test]
fn only_the_ready_installed_runtime_retires_its_deferred_installer_backup() {
    use std::os::unix::fs::MetadataExt;
    use ycoding_core::session::prompt_cache::sha256;
    let directory = Directory::new();
    let install = directory.0.join("home/.ycoding/bin");
    std::fs::create_dir_all(&install).unwrap();
    let runtime = install.join("ycoding-runtime");
    std::fs::copy(launcher::runtime_binary(), &runtime).unwrap();
    let hash = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(&runtime)
        .output()
        .unwrap();
    assert!(hash.status.success());
    let runtime_hash = &std::str::from_utf8(&hash.stdout).unwrap()[..64];
    let cli_hash = sha256("frontend");
    std::fs::write(install.join("ycoding"), "frontend").unwrap();
    std::fs::write(
        install.join(".ycoding-native-release"),
        format!("1.0.0 {cli_hash} {runtime_hash}\n"),
    )
    .unwrap();
    let backup = install.join(".ycoding-backup.Abc123");
    std::fs::write(&backup, "rollback").unwrap();
    let meta = backup.metadata().unwrap();
    let identity = format!(
        "file:{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.ctime(),
        sha256("rollback")
    );
    let manifest = install.join(".ycoding-rollback-manifest");
    std::fs::write(&manifest,format!("schema=1\nowner=ycoding-installer\nstate=committed\ntarget_version=1.0.0\ntarget_cli_sha256={cli_hash}\ntarget_runtime_sha256={runtime_hash}\nentry={}\nentry_id={identity}\n",backup.display())).unwrap();
    for installed in [false, true] {
        let original = directory.isolated("1.0.0", "latest");
        let mut command = Command::new(if installed {
            runtime.clone()
        } else {
            launcher::runtime_binary()
        });
        for (key, value) in original.get_envs() {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
        let mut serving = Runtime::spawn(command, &["--stdio", "--port", "0"]);
        serving.ready();
        drop(serving.child.stdin.take());
        assert!(serving.wait().success());
        assert_eq!(backup.exists(), !installed);
        assert_eq!(manifest.exists(), !installed);
    }
}

#[cfg(unix)]
#[test]
fn a_service_stopped_or_killed_while_a_purge_is_owed_leaves_nothing_and_the_folder_finishes_it() {
    use std::time::{Duration, Instant};
    use ycoding_core::ycoding_store::{Options, Store, analytics, native};

    let directory = std::mem::ManuallyDrop::new(Directory::new());
    eprintln!("kept case folder: {}", directory.0.display());
    let open = || {
        let file = ["core.redb", "ycoding-local.redb"]
            .into_iter()
            .map(|name| directory.0.join("data/ycoding").join(name))
            .find(|file| file.is_file())
            .expect("the service store");
        Store::open(
            &file,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
    };
    let owe = || {
        let store = open().unwrap();
        store
            .submit(|tx| analytics::privacy_changed(tx, Vec::new(), true))
            .unwrap()
            .wait()
            .unwrap();
        store.shutdown().unwrap();
    };
    let owed = || {
        let store = open().expect("the stopped service still holds its store");
        let owed = store
            .snapshot()
            .unwrap()
            .get::<analytics::DeliveryTable>(&[])
            .unwrap()
            .is_some_and(|state| state.purge_all || state.purges.contains(&Vec::new()));
        store.shutdown().unwrap();
        owed
    };
    let stop = |label: &str, up: Duration| {
        let (mut runtime, url, _, _) = service(&directory, "local");
        std::thread::sleep(up);
        let began = Instant::now();
        runtime.signal("-TERM");
        let status = runtime.wait();
        let elapsed = began.elapsed();
        let port = TcpStream::connect(url.strip_prefix("http://").unwrap()).is_ok();
        let registered = directory.registration("local").exists();
        eprintln!("{label} elapsed: {elapsed:?}");
        eprintln!("{label} status: {status}");
        eprintln!("{label} residual: port open {port}, registration left {registered}");
        assert!(elapsed < Duration::from_secs(60), "{label}: {elapsed:?}");
        assert!(status.success(), "{label}: {status}");
        assert!(!port, "{label}: the port still answers");
        assert!(!registered, "{label}: the registration stayed");
    };
    let finish = |label: &str| {
        let began = Instant::now();
        while owed() {
            assert!(
                began.elapsed() < Duration::from_secs(60),
                "{label}: the owed purge never finished"
            );
            stop(label, Duration::from_secs(2));
        }
        eprintln!("{label} integrity: purge finished");
    };

    stop("first start", Duration::from_secs(2));
    owe();
    stop("stopped with a purge owed", Duration::from_millis(100));
    finish("after the stop");

    owe();
    let (mut runtime, url, _, _) = service(&directory, "local");
    runtime.signal("-KILL");
    assert!(!runtime.wait().success());
    assert!(TcpStream::connect(url.strip_prefix("http://").unwrap()).is_err());
    finish("after a killed service");
}
